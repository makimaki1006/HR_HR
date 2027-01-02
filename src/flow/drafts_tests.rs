//! 下書きの共通の口・一度だけの記録・HR_HR 側の記録の試験。偽の HubSpot と SQLite の監査 DB を使う。値はすべて架空。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{to_bytes, Body, Bytes};
use axum::extract::State;
use axum::http::{header, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{routing, Json, Router};
use serde_json::{json, Value};
use tower::ServiceExt;
use tower_sessions::{MemoryStore, Session, SessionManagerLayer};

use super::actions::{self, ActionId, FlowActionState, What};
use super::detect::{detect, BusinessCalendar, DetectCtx, FlowRecord};
use super::drafts::build::{check, Drafts};
use super::drafts::routes::{router_with, DealWriter};
use super::drafts::switch::{FlowSwitchMode, Switch};
use super::drafts::{
    FlowDraft, FlowDraftFile, FlowFileKind, SendOutcome, WouldSend, WouldWrite, FILE_MAX_BYTES,
};
use super::records::{self, FlowRecordValue, SaveError, Who};
use super::rules::{resolve, FlowConfig};
use super::tests::{at, config, pipelines, NOW};
use super::worker::FlowState;
use super::{AssigneeSource, FlowObjectType, FlowTask};
use crate::audit::fake_turso::{start_sqlite_audit, SharedConn};
use crate::audit::AuditDb;
use crate::crm::rbac::{CrmAccess, CrmRole};
use crate::hubspot::{ClientOptions, HubSpotClient};

pub(crate) const KEY: &str = "TEST1-7001-1";
const DEAL: &str = "7001";
const ADMIN: &str = "admin@f-a-c.co.jp";
const TESTER: &str = "tester@f-a-c.co.jp";
const TESTER2: &str = "tester2@f-a-c.co.jp";
const OTHER: &str = "other@f-a-c.co.jp";
/// 担当でないテスター
const BYSTANDER: &str = "bystander@f-a-c.co.jp";
/// 見本の会議の下書きの名前 (日時は `drafts/sample.rs` の既定)
const ZOOM: &str = "zoom@2026-12-20T14:00";

/// 見本の部品 (`drafts/sample.rs`) が出る「やること」
pub(crate) fn task(deal: &str) -> FlowTask {
    FlowTask {
        key: KEY.into(),
        junction: "TEST1".into(),
        junction_label: "試験".into(),
        step_from: "前".into(),
        action: "次".into(),
        assignee_email: Some(TESTER.into()),
        assignee_name: None,
        assignee_missing: false,
        assignee_source: AssigneeSource::Confirmed,
        has_draft: true,
        object_type: FlowObjectType::Deal,
        object_id: deal.into(),
        title: "架空取引".into(),
        started_at: NOW.into(),
        due_on: "2026-12-16".into(),
        overdue_days: 0,
        count: None,
        carried_count: None,
        meeting_on: None,
        ends_on: None,
        can_mark_done: false,
        hubspot_url: String::new(),
        app_url: None,
    }
}

/// 見本のスイッチの環境変数。プロセスで 1 つなので、使う試験は 1 本ずつ動かす
pub(crate) struct Switches(#[allow(dead_code)] tokio::sync::MutexGuard<'static, ()>);

const SWITCHES: [&str; 2] = ["FLOW_TEST_WRITE_OWNER", "FLOW_TEST_ZOOM_CREATE"];

impl Switches {
    pub(crate) async fn set(v: Option<&str>) -> Self {
        static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let s = Self(LOCK.lock().await);
        s.change(v);
        s
    }
    fn change(&self, v: Option<&str>) {
        for k in SWITCHES {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
    }
}

impl Drop for Switches {
    fn drop(&mut self) {
        self.change(None);
    }
}

// ---------------------------------------------------------------------------
// 偽の HubSpot と、書く口
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Hs {
    memo: Option<String>,
    /// 商談の日時 (会議の下書きの名前に入る)
    meeting: Option<String>,
    pipeline: Option<String>,
    /// まとめ読みで返す取引 (番号 → 項目)。1 つでもあれば、全部を同じ会社の取引とする
    deals: std::collections::BTreeMap<String, Value>,
    reads: usize,
}

struct Env {
    app: Router,
    flow: Arc<FlowState>,
    drafts: Arc<Drafts>,
    state: Arc<crate::AppState>,
    hs: Arc<Mutex<Hs>>,
    /// 書く口に届いた本文
    writes: Arc<Mutex<Vec<(String, Value)>>>,
    /// 書く口が返す応答 (状態・本文)
    answer: Arc<Mutex<(u16, Value)>>,
    audit: AuditDb,
    conn: SharedConn,
}

async fn hs_get(State(hs): State<Arc<Mutex<Hs>>>, req: Request<Body>) -> Response {
    let path = req.uri().path().to_string();
    if path.ends_with("/associations/deals/0-420/batch/read") {
        return Json(json!({"results": [{"from": {"id": DEAL}, "to": [
            {"toObjectId": 88, "associationTypes": []}
        ]}]}))
        .into_response();
    }
    let company = (path.ends_with("/associations/deals/companies/batch/read"))
        .then(|| (DEAL.to_string(), vec!["700".to_string()]))
        .or_else(|| {
            let all = hs.lock().unwrap().deals.keys().cloned().collect();
            (path.ends_with("/associations/companies/deals/batch/read"))
                .then(|| ("700".to_string(), all))
        });
    if let Some((from, to)) = company {
        let to: Vec<Value> = (to.iter().filter(|_| !hs.lock().unwrap().deals.is_empty()))
            .map(|t| json!({"toObjectId": t.parse::<u64>().unwrap(), "associationTypes": []}))
            .collect();
        return Json(json!({"results": [{"from": {"id": from}, "to": to}]})).into_response();
    }
    if path.ends_with("/objects/deals/batch/read") {
        let (pipeline, deals) = {
            let h = hs.lock().unwrap();
            (h.pipeline.clone(), h.deals.clone())
        };
        let body: Value =
            serde_json::from_slice(&to_bytes(req.into_body(), 1 << 20).await.unwrap()).unwrap();
        let rows: Vec<Value> = (body["inputs"].as_array().unwrap().iter())
            .map(|i| {
                let own = deals.get(i["id"].as_str().unwrap_or_default()).cloned();
                let props = own.unwrap_or_else(|| json!({ "pipeline": pipeline }));
                json!({"id": i["id"], "properties": props})
            })
            .collect();
        return Json(json!({ "results": rows })).into_response();
    }
    assert_eq!(req.method(), "GET", "HubSpot に直接書かない");
    if !path.ends_with(DEAL) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut h = hs.lock().unwrap();
    h.reads += 1;
    Json(json!({"id": DEAL, "properties": {"bpo_16": h.memo, "scheduled_business_meeting_date": h.meeting, "pipeline": h.pipeline}})).into_response()
}

async fn hubspot(hs: Arc<Mutex<Hs>>) -> Arc<HubSpotClient> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().fallback(hs_get).with_state(hs);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Arc::new(
        HubSpotClient::new(
            "fake-key".into(),
            &base,
            ClientOptions {
                timeout: Duration::from_secs(5),
                max_retries: 0,
                retry_base_delay: Duration::from_millis(1),
                search_min_interval: Duration::from_millis(1),
                rate_limited_min_wait: Duration::from_millis(1),
            },
        )
        .unwrap(),
    )
}

async fn inject(session: Session, Json(v): Json<Value>) -> StatusCode {
    for (k, v) in [
        (crate::auth::SESSION_USER_KEY, v["email"].as_str().unwrap()),
        (
            crate::auth::SESSION_LOGIN_METHOD_KEY,
            crate::auth::LOGIN_METHOD_GOOGLE_OIDC,
        ),
    ] {
        session.insert(k, v).await.unwrap();
    }
    StatusCode::NO_CONTENT
}

async fn env() -> Env {
    let (audit, conn) = start_sqlite_audit().await;
    env_on(audit, conn, Arc::default(), true).await
}

/// 同じ監査 DB・同じ HubSpot で作れば「再起動の後」になる。押せる人の一覧には全員を入れておく
async fn env_on(audit: AuditDb, conn: SharedConn, hs: Arc<Mutex<Hs>>, with_audit: bool) -> Env {
    let all = format!("{TESTER},{TESTER2},{BYSTANDER},{ADMIN},{OTHER}");
    env_for(audit, conn, hs, with_audit, &all).await
}

async fn env_for(
    audit: AuditDb,
    conn: SharedConn,
    hs: Arc<Mutex<Hs>>,
    with_audit: bool,
    writers: &str,
) -> Env {
    let mut state =
        crate::handlers::admin::contract_tests::test_state(with_audit.then(|| audit.clone()));
    let st = Arc::get_mut(&mut state).unwrap();
    st.config.consulting_testers = crate::auth::consulting_testers::ConsultingTesters::from_list(
        &format!("{TESTER},{TESTER2},{BYSTANDER}"),
    );
    st.config.flow_writers = crate::auth::flow_writers::FlowWriters::from_list(writers);
    st.hubspot = Some(hubspot(hs.clone()).await);
    let access = CrmAccess::from_list("")
        .with_test_role(ADMIN, CrmRole::Admin)
        .with_test_role(TESTER, CrmRole::Consultant)
        .with_test_role(TESTER2, CrmRole::Consultant)
        .with_test_role(BYSTANDER, CrmRole::Consultant)
        .with_test_role(OTHER, CrmRole::Consultant);
    let flow = Arc::new(FlowState::new(true));
    flow.set_tasks_for_test(vec![task(DEAL)]);
    // 取引の担当 (営業) は 2 人目のテスター
    flow.set_deal_owner_for_test(KEY, TESTER2);
    let drafts: Arc<Drafts> = Arc::default();
    let writes: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
    let answer = Arc::new(Mutex::new((200u16, json!({"status": "saved"}))));
    let (w, a, h) = (writes.clone(), answer.clone(), hs.clone());
    let writer: DealWriter = Arc::new(move |session, _state, id, body: Bytes| {
        let (w, a, h) = (w.clone(), a.clone(), h.clone());
        Box::pin(async move {
            let by: String = session
                .get(crate::auth::SESSION_USER_KEY)
                .await
                .unwrap()
                .unwrap();
            // 二重押しが重なるように少し待つ
            tokio::time::sleep(Duration::from_millis(80)).await;
            let mut v: Value = serde_json::from_slice(&body).unwrap();
            v["deal"] = json!(id);
            let (code, answer) = a.lock().unwrap().clone();
            if code == 200 {
                h.lock().unwrap().memo = v["set"]["bpo_16"].as_str().map(String::from);
            }
            w.lock().unwrap().push((by, v));
            (StatusCode::from_u16(code).unwrap(), Json(answer)).into_response()
        })
    });
    let app = Router::new()
        .merge(router_with(access, flow.clone(), drafts.clone(), writer))
        .route("/__test/session", routing::post(inject))
        .with_state(state.clone())
        .layer(SessionManagerLayer::new(MemoryStore::default()));
    Env {
        app,
        flow,
        drafts,
        state,
        hs,
        writes,
        answer,
        audit,
        conn,
    }
}

impl Env {
    async fn send(
        &self,
        method: &str,
        uri: &str,
        cookie: Option<&str>,
        csrf: bool,
        body: Value,
    ) -> (StatusCode, Value) {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(c) = cookie {
            b = b.header(header::COOKIE, c);
        }
        if csrf {
            b = b.header("x-requested-with", "fetch");
        }
        let resp = self
            .app
            .clone()
            .oneshot(b.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn login(&self, email: &str) -> String {
        let resp = self
            .app
            .clone()
            .oneshot(
                Request::post("/__test/session")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(json!({"email": email}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        resp.headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap().to_string())
            .find(|c| c.starts_with("id="))
            .map(|c| c.split(';').next().unwrap().to_string())
            .unwrap()
    }

    async fn draft(&self, who: &str, fresh: bool) -> Value {
        let q = if fresh { "?fresh=1" } else { "" };
        let (s, v) = self
            .send(
                "GET",
                &format!("/api/flow/tasks/{KEY}/draft{q}"),
                Some(who),
                false,
                Value::Null,
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v
    }

    async fn act(&self, who: &str, draft_id: &str, built_at: &Value) -> (StatusCode, Value) {
        self.send(
            "POST",
            &format!("/api/flow/tasks/{KEY}/draft/act"),
            Some(who),
            true,
            json!({"drafter": "sample", "draft_id": draft_id, "built_at": built_at, "choice": null}),
        )
        .await
    }

    /// 開き直して押す
    async fn press(&self, who: &str, draft_id: &str) -> (StatusCode, Value) {
        let d = self.draft(who, false).await;
        self.act(who, draft_id, &d["built_at"]).await
    }

    fn write_count(&self) -> usize {
        self.writes.lock().unwrap().len()
    }
}

// ---------------------------------------------------------------------------
// スイッチ
// ---------------------------------------------------------------------------

#[test]
fn スイッチは決まった値のほかは全部off() {
    use FlowSwitchMode::*;
    let (closed, button, auto) = (
        Switch::off_only("X"),
        Switch::button("X"),
        Switch::up_to_auto("X"),
    );
    for v in [
        None,
        Some(""),
        Some("off"),
        Some("on"),
        Some("1"),
        Some("true"),
        Some("BUTTON"),
        Some("Auto"),
    ] {
        for s in [closed, button, auto] {
            assert_eq!(s.mode_from(v), Off, "{v:?}");
        }
    }
    assert_eq!(closed.mode_from(Some("button")), Off);
    assert_eq!(button.mode_from(Some(" button ")), Button);
    assert_eq!(auto.mode_from(Some("button")), Button);
    assert_eq!(closed.mode_from(Some("auto")), Off);
    assert_eq!(button.mode_from(Some("auto")), Off);
    assert_eq!(auto.mode_from(Some("auto")), Auto);
}

#[tokio::test(flavor = "multi_thread")]
async fn offと未知の値では書くはずのものだけ見せて何も書かない() {
    let sw = Switches::set(None).await;
    let e = env().await;
    let t = e.login(TESTER).await;
    for v in [None, Some("off"), Some("on"), Some("true"), Some("auto")] {
        sw.change(v);
        let d = e.draft(&t, true).await;
        let drafts = &d["groups"][0]["drafts"];
        assert_eq!(drafts[0]["would_write"][0]["to"], "新しいメモ", "{v:?}");
        assert_eq!(drafts[0]["switch"]["mode"], "off", "{v:?}");
        assert_eq!(drafts[1]["would_send"][0]["summary"], "商談の会議");
        for id in ["memo", ZOOM] {
            let (s, r) = e.act(&t, id, &d["built_at"]).await;
            assert_eq!(
                (s, &r["code"]),
                (StatusCode::FORBIDDEN, &json!("switch_off"))
            );
        }
    }
    // 下書きを作った後で閉じたときも書かない
    sw.change(Some("button"));
    let d = e.draft(&t, true).await;
    assert_eq!(d["groups"][0]["drafts"][0]["switch"]["mode"], "button");
    sw.change(Some("off"));
    let (s, _) = e.act(&t, "memo", &d["built_at"]).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(e.write_count(), 0);
    let n: i64 = e
        .conn
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM flow_actions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}

// ---------------------------------------------------------------------------
// 押す
// ---------------------------------------------------------------------------

/// 押せる人の一覧 (`FLOW_WRITE_ALLOWED_EMAILS`)。担当・管理者に加えて絞る
#[tokio::test(flavor = "multi_thread")]
async fn 一覧に無い人は管理者でもボタンが切に見え_直接呼んでも書かない() {
    let _sw = Switches::set(Some("button")).await;
    let env_with = |list: String| async move {
        let (audit, conn) = start_sqlite_audit().await;
        env_for(audit, conn, Arc::default(), true, &list).await
    };
    let modes = |d: &Value| -> Vec<Value> {
        let drafts = d["groups"][0]["drafts"].as_array().unwrap();
        (drafts.iter().filter(|x| !x["switch"].is_null()))
            .map(|x| x["switch"]["mode"].clone())
            .collect()
    };

    // 空・誤り・別の人だけの一覧では、担当も管理者も押せない
    for list in [
        String::new(),
        format!("{TESTER},{ADMIN},oops"),
        "someone@example.com".to_string(),
    ] {
        let e = env_with(list.clone()).await;
        for who in [TESTER, TESTER2, ADMIN] {
            let c = e.login(who).await;
            let d = e.draft(&c, false).await;
            assert_eq!(d["viewer_is_owner"], true);
            assert_eq!(modes(&d), [json!("off"), json!("off")], "{list:?} {who}");
            assert_eq!(
                d["groups"][0]["drafts"][0]["would_write"][0]["to"], "新しいメモ",
                "中身は今までどおり見せる"
            );
            let reads = e.hs.lock().unwrap().reads;
            for id in ["memo", ZOOM] {
                let (s, r) = e.act(&c, id, &d["built_at"]).await;
                assert_eq!(
                    (s, &r["code"]),
                    (StatusCode::FORBIDDEN, &json!("switch_off")),
                    "{list:?} {who} {id}"
                );
            }
            assert_eq!(e.hs.lock().unwrap().reads, reads, "HubSpot も触らない");
        }
        assert_eq!(e.write_count(), 0);
        assert!(actions::load(&e.audit, KEY, chrono::Utc::now())
            .await
            .unwrap()
            .is_empty());
    }

    // 一覧にいるのは管理者だけ。下書きは人をまたいで覚えるので、どの順に開いても混ざらない
    let e = env_with(ADMIN.to_uppercase()).await;
    let (admin, tester) = (e.login(ADMIN).await, e.login(TESTER).await);
    let first = e.draft(&tester, false).await;
    let second = e.draft(&admin, false).await;
    let third = e.draft(&tester, false).await;
    assert_eq!(
        first["built_at"], second["built_at"],
        "同じ下書きを共有する"
    );
    assert_eq!(third["built_at"], second["built_at"]);
    assert_eq!(modes(&first), [json!("off"), json!("off")]);
    assert_eq!(modes(&second), [json!("button"), json!("button")]);
    assert_eq!(modes(&third), [json!("off"), json!("off")]);
    let (s, _) = e.act(&tester, "memo", &third["built_at"]).await;
    assert_eq!((s, e.write_count()), (StatusCode::FORBIDDEN, 0));
    let (s, r) = e.act(&admin, "memo", &third["built_at"]).await;
    assert_eq!((s, e.write_count()), (StatusCode::OK, 1), "{r}");

    // 一覧にいても、担当でない人・テスターでない人は今までどおり押せない
    let e = env_with(format!("{BYSTANDER},{OTHER}")).await;
    let bystander = e.login(BYSTANDER).await;
    let d = e.draft(&bystander, false).await;
    let (s, r) = e.act(&bystander, "memo", &d["built_at"]).await;
    assert_eq!(
        (s, &r["code"]),
        (StatusCode::FORBIDDEN, &json!("owner_only"))
    );
    let other = e.login(OTHER).await;
    let (s, _) = e.act(&other, "memo", &d["built_at"]).await;
    assert_eq!((s, e.write_count()), (StatusCode::FORBIDDEN, 0));
}

/// 絞るのは HubSpot への書き込みと会議だけ。社内の Slack への投稿は今までどおり
#[test]
fn 一覧で絞るボタンは決まったものだけ() {
    use super::drafts::access::writers_only;
    use super::drafts::switch::FlowSwitch;
    use super::drafts::{FlowChannel, FlowDraft, WouldSend};
    let d = |name: &str, channel: Option<FlowChannel>| FlowDraft {
        switch: Some(FlowSwitch {
            name: name.into(),
            mode: FlowSwitchMode::Button,
        }),
        would_send: (channel.into_iter())
            .map(|channel| WouldSend {
                channel,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    for name in [
        "FLOW_WRITE_REPORT_DRAFT",
        "FLOW_WRITE_YOMI",
        "FLOW_WRITE_STAGES",
        "FLOW_ZOOM_CREATE",
        "FLOW_ZOOM_CREATE_FIRST_MTG",
    ] {
        assert!(writers_only(&d(name, None)), "{name}");
    }
    assert!(writers_only(&d("NEW", Some(FlowChannel::Zoom))));
    assert!(!writers_only(&d(
        "FLOW_MAEKAKU_SLACK",
        Some(FlowChannel::Slack)
    )));
}

#[tokio::test(flavor = "multi_thread")]
async fn 押した人の名前で1回だけ書き_2回目は前の結果を返す() {
    let _sw = Switches::set(Some("button")).await;
    let e = env().await;
    let t = e.login(TESTER).await;
    let (s, r) = e.press(&t, "memo").await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["action"]["state"], "done");
    assert_eq!(r["action"]["by"], TESTER);
    {
        let w = e.writes.lock().unwrap();
        assert_eq!(w.len(), 1);
        let (by, body) = &w[0];
        assert_eq!(by, TESTER);
        assert_eq!(body["deal"], DEAL);
        assert_eq!(body["base"], json!({"bpo_16": null}));
        assert_eq!(body["set"], json!({"bpo_16": "新しいメモ"}));
        assert!(body.get("stage").is_none());
    }
    // 別の人が開き直して押しても、最初の人の結果
    let t2 = e.login(TESTER2).await;
    let d = e.draft(&t2, false).await;
    assert_eq!(d["groups"][0]["actions"][0]["state"], "done");
    let (_, r) = e.act(&t2, "memo", &d["built_at"]).await;
    assert_eq!(r["already"], true);
    assert_eq!(r["action"]["by"], TESTER);
    assert_eq!(e.write_count(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn 二重押しと2人同時でも書くのは1回() {
    let _sw = Switches::set(Some("button")).await;
    let e = env().await;
    let (a, b) = (e.login(TESTER).await, e.login(TESTER2).await);
    let d = e.draft(&a, false).await;
    let at = &d["built_at"];
    let rs = futures::future::join_all([
        e.act(&a, "memo", at),
        e.act(&a, "memo", at),
        e.act(&b, "memo", at),
        e.act(&b, "memo", at),
        e.act(&b, "memo", at),
    ])
    .await;
    assert_eq!(e.write_count(), 1);
    assert!(rs.iter().all(|(s, _)| *s == StatusCode::OK), "{rs:?}");
    assert_eq!(rs.iter().filter(|(_, r)| r["already"] == false).count(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn 再起動しても二度目はしない_途中で落ちたものは分からないにする() {
    let _sw = Switches::set(Some("button")).await;
    let e = env().await;
    let t = e.login(TESTER).await;
    assert_eq!(e.press(&t, "memo").await.1["action"]["state"], "done");
    // 会議の作成の途中で落ちた (予約だけ残っている)
    let old = (chrono::Utc::now() - chrono::Duration::minutes(actions::STALE_MINUTES + 1))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    e.conn
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO flow_actions VALUES (?1, ?2, 'sample', ?5, 'reserved', 'c', ?3, ?4, ?4, '', 'send', '', '', '', '')",
            rusqlite::params![format!("{KEY}|sample|{ZOOM}"), KEY, TESTER, old, ZOOM],
        )
        .unwrap();
    // 再起動
    let e2 = env_on(e.audit.clone(), e.conn.clone(), e.hs.clone(), true).await;
    let t = e2.login(TESTER).await;
    let (_, r) = e2.press(&t, "memo").await;
    assert_eq!(
        (&r["already"], &r["action"]["state"]),
        (&json!(true), &json!("done"))
    );
    let (_, r) = e2.press(&t, ZOOM).await;
    assert_eq!(
        (&r["already"], &r["action"]["state"]),
        (&json!(true), &json!("unknown")),
        "{r}"
    );
    assert_eq!(e2.write_count(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn 下書きの後でhubspotの値が変わったら書かずに知らせ_作り直せば押せる() {
    let _sw = Switches::set(Some("button")).await;
    let e = env().await;
    let t = e.login(TESTER).await;
    let d = e.draft(&t, false).await;
    e.hs.lock().unwrap().memo = Some("人が書いたメモ".into());
    let (_, r) = e.act(&t, "memo", &d["built_at"]).await;
    assert_eq!(r["action"]["state"], "failed", "{r}");
    let msg = r["action"]["result"].as_str().unwrap();
    assert!(
        msg.contains("値が変わった") && msg.contains("タスクメモ"),
        "{msg}"
    );
    assert_eq!(e.write_count(), 0);
    // 作り直すと今の値が from になり、押せる
    let d = e.draft(&t, false).await;
    assert_eq!(
        d["groups"][0]["drafts"][0]["would_write"][0]["from"],
        "人が書いたメモ"
    );
    let (_, r) = e.act(&t, "memo", &d["built_at"]).await;
    assert_eq!(r["action"]["state"], "done", "{r}");
    assert_eq!(e.write_count(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn 作り直された下書きは押せない() {
    let _sw = Switches::set(Some("button")).await;
    let e = env().await;
    let t = e.login(TESTER).await;
    let old = e.draft(&t, false).await;
    // 覚えている間は同じもの (HubSpot も読み直さない)
    let again = e.draft(&t, false).await;
    assert_eq!(old["built_at"], again["built_at"]);
    assert_eq!(e.hs.lock().unwrap().reads, 1);
    tokio::time::sleep(Duration::from_millis(5)).await;
    e.draft(&t, true).await;
    let (s, r) = e.act(&t, "memo", &old["built_at"]).await;
    assert_eq!(
        (s, &r["code"]),
        (StatusCode::CONFLICT, &json!("draft_changed"))
    );
    assert_eq!(e.write_count(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn 書き込みの応答ごとの結果() {
    let _sw = Switches::set(Some("button")).await;
    for (code, body, want) in [
        (202, json!({"status": "queued"}), "unknown"),
        (409, json!({"error_kind": "conflict"}), "failed"),
        (422, json!({"missing_required": [{"name": "x"}]}), "failed"),
        (403, json!({"error_kind": "writes_disabled"}), "failed"),
        (403, json!({"error_kind": "not_owner"}), "failed"),
        (503, json!({"error_kind": "hubspot_busy"}), "failed"),
        (503, json!({"error_kind": "queue_unavailable"}), "unknown"),
        (500, json!({}), "unknown"),
    ] {
        let e = env().await;
        let t = e.login(TESTER).await;
        *e.answer.lock().unwrap() = (code, body.clone());
        let (_, r) = e.press(&t, "memo").await;
        assert_eq!(r["action"]["state"], want, "{code} {body}: {r}");
        // 「できなかった」だけが押し直せる
        let (_, r) = e.press(&t, "memo").await;
        assert_eq!(r["already"], want == "unknown", "{code} {body}: {r}");
        assert_eq!(e.write_count(), if want == "unknown" { 1 } else { 2 });
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn 会議の作成は1回で_urlが次の下書きに入る() {
    let _sw = Switches::set(Some("button")).await;
    let e = env().await;
    let t = e.login(TESTER).await;
    let (_, r) = e.press(&t, ZOOM).await;
    assert_eq!(r["action"]["result"], "https://example.com/meeting", "{r}");
    let d = e.draft(&t, false).await;
    let body = d["groups"][0]["drafts"][2]["body_text"].as_str().unwrap();
    assert!(body.ends_with("https://example.com/meeting"), "{body}");
    let (_, r) = e.press(&t, ZOOM).await;
    assert_eq!(r["already"], true);
    // 押す所の無い下書き (メール) は押せない
    let (s, _) = e.press(&t, "mail").await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(e.write_count(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn テスターだけ_csrfが要る_監査dbが無ければ実行しない() {
    let _sw = Switches::set(Some("button")).await;
    let e = env().await;
    let path = format!("/api/flow/tasks/{KEY}/draft");
    let act = format!("{path}/act");
    let (s, _) = e.send("GET", &path, None, false, Value::Null).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let o = e.login(OTHER).await;
    let (s, _) = e.send("GET", &path, Some(&o), false, Value::Null).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = e.act(&o, "memo", &json!("x")).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let t = e.login(TESTER).await;
    let d = e.draft(&t, false).await;
    let body =
        json!({"drafter": "sample", "draft_id": "memo", "built_at": d["built_at"], "choice": null});
    let (s, _) = e.send("POST", &act, Some(&t), false, body).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = e
        .send(
            "GET",
            "/api/flow/tasks/none/draft",
            Some(&t),
            false,
            Value::Null,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(e.write_count(), 0);

    let e = env_on(e.audit.clone(), e.conn.clone(), Arc::default(), false).await;
    let t = e.login(TESTER).await;
    let (s, r) = e.press(&t, "memo").await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{r}");
    assert_eq!(e.write_count(), 0);
}

#[test]
fn 書けるのは取引1件の別々の項目だけ_担当は書けない() {
    let w = |object: &str, id: &str, property: &str| WouldWrite {
        object: object.into(),
        id: id.into(),
        property: property.into(),
        ..Default::default()
    };
    let ok = super::drafts::routes::writable;
    assert!(ok(&[w("deals", "1", "bpo_16"), w("deals", "1", "bpo_13")]).is_ok());
    for bad in [
        vec![],
        vec![w("contacts", "1", "jobtitle")],
        vec![w("0-421", "1", "x")],
        vec![w("deals", "1", "a"), w("deals", "2", "b")],
        vec![w("deals", "1", "a"), w("deals", "1", "a")],
        vec![w("deals", "1", "hubspot_owner_id")],
        vec![w("deals", "1", "pipeline")],
        vec![w("deals", "1", "dealstage")],
        vec![WouldWrite {
            pipeline_id: Some("p".into()),
            ..w("deals", "1", "dealstage")
        }],
    ] {
        assert!(ok(&bad).is_err(), "{bad:?}");
    }
}

// ---------------------------------------------------------------------------
// 一度だけの記録
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn 実行が落ちても分からないとして残り_周回から呼んでも一度だけ() {
    let (audit, _conn) = start_sqlite_audit().await;
    let id = ActionId::new("J07-1-1", "sample", "post");
    let r = actions::once(&audit, &id, actions::BY_AUTO, What::send(), || async {
        panic!("途中で落ちた")
    })
    .await
    .unwrap();
    assert_eq!(r.action.state, FlowActionState::Unknown);
    let calls = Arc::new(AtomicUsize::new(0));
    for (draft, want) in [("post", 0), ("post2", 1)] {
        let id = ActionId::new("J07-1-1", "sample", draft);
        for _ in 0..3 {
            let c = calls.clone();
            actions::once(
                &audit,
                &id,
                actions::BY_AUTO,
                What::send(),
                move || async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    SendOutcome::Done("送りました".into())
                },
            )
            .await
            .unwrap();
        }
        assert_eq!(calls.load(Ordering::SeqCst), want, "{draft}");
    }
    let all = actions::load(&audit, "J07-1-1", chrono::Utc::now())
        .await
        .unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.iter().all(|a| a.by == "auto"));
}

#[tokio::test(flavor = "multi_thread")]
async fn 予約を残せなければ実行しない() {
    let (audit, conn) = start_sqlite_audit().await;
    conn.lock()
        .unwrap()
        .execute("DROP TABLE flow_actions", [])
        .unwrap();
    let ran = Arc::new(AtomicUsize::new(0));
    let c = ran.clone();
    let id = ActionId::new("k", "sample", "memo");
    let r = actions::once(&audit, &id, TESTER, What::send(), move || async move {
        c.fetch_add(1, Ordering::SeqCst);
        SendOutcome::Done(String::new())
    })
    .await;
    assert!(r.is_err());
    assert_eq!(ran.load(Ordering::SeqCst), 0);
}

// ---------------------------------------------------------------------------
// 設定
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn 設定は管理者だけが変えられ_次の下書きに効く() {
    let _sw = Switches::set(None).await;
    let e = env().await;
    let (t, a) = (e.login(TESTER).await, e.login(ADMIN).await);
    let uri = "/api/flow/draft-settings/test.sample_text";
    let body = json!({"value": "{担当} の新しい文面。"});
    let (s, _) = e.send("PUT", uri, Some(&t), true, body.clone()).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let mail = |d: &Value| d["groups"][0]["drafts"][2]["body_text"].to_string();
    assert!(mail(&e.draft(&t, false).await).contains("担当1 です。"));
    let (s, r) = e.send("PUT", uri, Some(&a), true, body).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert!(mail(&e.draft(&t, false).await).contains("担当1 の新しい文面。"));
    for (uri, v) in [
        (uri, json!({"value": ""})),
        (
            "/api/flow/draft-settings/draft_cache_minutes",
            json!({"value": 0}),
        ),
    ] {
        let (s, _) = e.send("PUT", uri, Some(&a), true, v).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }
    let (s, _) = e
        .send(
            "PUT",
            "/api/flow/draft-settings/nothing",
            Some(&a),
            true,
            json!({"value": 1}),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (_, v) = e
        .send(
            "GET",
            "/api/flow/draft-settings",
            Some(&a),
            false,
            Value::Null,
        )
        .await;
    let text = v["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["key"] == "test.sample_text")
        .unwrap()
        .clone();
    assert_eq!(text["stored"], true);
}

// ---------------------------------------------------------------------------
// HR_HR 側の記録
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn 記録は人が入れて直せて消せる_変えた跡が残る() {
    let _sw = Switches::set(None).await;
    let e = env().await;
    let t = e.login(TESTER).await;
    let uri = format!("/api/flow/records/{DEAL}/first_mtg_date");
    assert_eq!(e.draft(&t, false).await["records"], json!([]));
    let (s, _) = e
        .send("PUT", &uri, Some(&t), false, json!({"value": "2026-12-16"}))
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    for v in ["2026-12-16", "2026-12-17", "2026-12-17"] {
        let (s, r) = e
            .send("PUT", &uri, Some(&t), true, json!({"value": v}))
            .await;
        assert_eq!(s, StatusCode::OK, "{r}");
    }
    let d = e.draft(&t, false).await;
    assert_eq!(d["records"][0]["value"], "2026-12-17");
    assert_eq!(d["records"][0]["by"], TESTER);
    let (s, _) = e
        .send("PUT", &uri, Some(&t), true, json!({"value": ""}))
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(e.draft(&t, false).await["records"], json!([]));
    // 同じ値の保存は跡を足さない (入れた・直した・消した の 3 行)
    let n: i64 = e
        .conn
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM activity_logs WHERE event_type = 'flow_record'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn 行が消えた後でも案件の記録を開いて直せ_直した人と前の値と残った会議が出る() {
    let _sw = Switches::set(None).await;
    let e = env().await;
    // 「やること」が 1 つも無い。入れるのは管理者 (行が無いので、行の担当では通らない)
    e.flow.set_tasks_for_test(vec![]);
    let (a, b) = (e.login(ADMIN).await, e.login(BYSTANDER).await);
    let uri = format!("/api/flow/records/{DEAL}");
    let put = |kind: &'static str, v: String, base: &'static str| {
        let (e, a, uri) = (&e, &a, format!("{uri}/{kind}"));
        async move {
            let body = json!({"value": v, "base": base});
            let (s, r) = e.send("PUT", &uri, Some(a), true, body).await;
            assert_eq!(s, StatusCode::OK, "{r}");
        }
    };
    e.conn
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO accounts (id, email, first_seen_at) VALUES ('acc-1', ?1, '')",
            [ADMIN],
        )
        .unwrap();
    put("first_mtg_at", "2099-12-20T14:00".into(), "").await;
    put("first_mtg_date", "2099-12-20".into(), "").await;
    // 日時を変えると、記録済みの予定日も合う (J19 などの日付の元)
    put(
        "first_mtg_at",
        "2099-12-22T10:30".into(),
        "2099-12-20T14:00",
    )
    .await;
    {
        let c = e.conn.lock().unwrap();
        // 前の日時の会議 (別の行から作った)・ほかの取引の会議・できなかった会議
        for (task, id, state) in [
            ("J17b:7001:2099-12-01", "zoom@2099-12-20T14:00", "done"),
            ("J19:7001:2099-12-02", "zoom@2099-12-22T10:30", "done"),
            ("J19:7001:2099-12-02", "zoom@2099-12-21T09:00", "failed"),
            ("J19:7002:2099-12-02", "zoom@2099-12-23T09:00", "done"),
        ] {
            c.execute(
                "INSERT INTO flow_actions VALUES (?1, ?2, 'first_meeting', ?3, ?4, 'c', ?5, '', '', 'https://example.com/m', 'send', '', '', '', '')",
                rusqlite::params![format!("{task}|{id}"), task, id, state, ADMIN],
            )
            .unwrap();
        }
        // 番号で入った行は、アカウントのメールで出す
        c.execute(
            "UPDATE activity_logs SET account_id = 'acc-1' WHERE account_id = ?1",
            [ADMIN],
        )
        .unwrap();
        // 跡だけ残り、実際には書けなかった分
        c.execute(
            "INSERT INTO activity_logs (id, account_id, at, event_type, target_type, target_id, meta) \
             VALUES ('x', 'other', '9999', 'flow_record', 'deal', '7001', ?1)",
            [json!({"kind": "first_mtg_date", "sub_id": "", "before": "2099-12-20", "after": "2099-12-31"}).to_string()],
        )
        .unwrap();
    }

    let (s, d) = e.send("GET", &uri, Some(&a), false, Value::Null).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    let value = |kind: &str| {
        let list = d["records"].as_array().unwrap();
        list.iter().find(|r| r["kind"] == kind).unwrap()["value"].clone()
    };
    assert_eq!(value("first_mtg_at"), "2099-12-22T10:30");
    assert_eq!(value("first_mtg_date"), "2099-12-22");
    let trail: Vec<String> = d["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            assert_eq!(c["by"], ADMIN);
            let t = |k: &str| c[k].as_str().unwrap().to_string();
            format!("{} {}>{}", t("kind"), t("before"), t("after"))
        })
        .collect();
    assert_eq!(
        trail,
        [
            "first_mtg_date 2099-12-20>2099-12-22",
            "first_mtg_at 2099-12-20T14:00>2099-12-22T10:30",
            "first_mtg_date >2099-12-20",
            "first_mtg_at >2099-12-20T14:00",
        ]
    );
    let starts: Vec<(&str, bool)> = d["meetings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["start"].as_str().unwrap(), m["current"] == true))
        .collect();
    assert_eq!(
        starts,
        [("2099-12-22T10:30", true), ("2099-12-20T14:00", false)]
    );
    assert_eq!(
        d["problems"],
        json!(["前の会議が残っています（2099-12-20 14:00）。要らなければ Zoom で消してください"])
    );
    // 記録の種類は全部並ぶ (キャンセルの相談は納品管理の取引だけ)
    let want = (records::kinds().iter()).filter(|k| !records::is_cancel_kind(k.kind));
    assert_eq!(d["kinds"].as_array().unwrap().len(), want.count());

    // 担当でないテスターには、何も見せない。無い取引・番号でないものも断る
    let (s, r) = e.send("GET", &uri, Some(&b), false, Value::Null).await;
    assert_eq!(
        (s, &r["code"]),
        (StatusCode::FORBIDDEN, &json!("owner_only"))
    );
    assert!(!r.to_string().contains("2099"));
    for (id, want) in [
        ("7999", StatusCode::NOT_FOUND),
        ("abc", StatusCode::BAD_REQUEST),
    ] {
        let uri = format!("/api/flow/records/{id}");
        let (s, _) = e.send("GET", &uri, Some(&a), false, Value::Null).await;
        assert_eq!(s, want);
    }
    // 読めないときは「記録なし」と言わない
    e.conn
        .lock()
        .unwrap()
        .execute("DROP TABLE flow_records", [])
        .unwrap();
    let (s, _) = e.send("GET", &uri, Some(&a), false, Value::Null).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test(flavor = "multi_thread")]
async fn 同時に同じ値へ直したら_跡には書けた人だけが出る() {
    let _sw = Switches::set(None).await;
    let e = env().await;
    let a = e.login(ADMIN).await;
    let who = |n: &str| Who {
        email: format!("{n}@example.com"),
        account_id: format!("{n}@example.com"),
        ..Default::default()
    };
    let save = |v: &'static str, base: &'static str, n: &'static str| {
        let (audit, who) = (e.audit.clone(), who(n));
        async move { records::save(&audit, DEAL, "first_mtg_date", "", v, Some(base), &who).await }
    };
    save("2099-12-20", "", "first").await.unwrap();
    // late が跡を残してから書くまでの間に、first が同じ値へ直し終えた
    e.conn
        .lock()
        .unwrap()
        .execute_batch(
            r#"CREATE TRIGGER race AFTER INSERT ON activity_logs WHEN NEW.account_id = 'late@example.com'
               BEGIN
                 INSERT INTO activity_logs (id, account_id, at, event_type, target_type, target_id, meta)
                 VALUES ('race', 'first@example.com', NEW.at, 'flow_record', 'deal', NEW.target_id,
                   '{"kind":"first_mtg_date","sub_id":"","before":"2099-12-20","after":"2099-12-22"}');
                 UPDATE activity_logs SET at = '9999' WHERE id = NEW.id;
                 UPDATE flow_records SET value = '2099-12-22', by_email = 'first@example.com';
               END;"#,
        )
        .unwrap();
    assert_eq!(
        save("2099-12-22", "2099-12-20", "late").await,
        Err(SaveError::Conflict)
    );
    let uri = format!("/api/flow/records/{DEAL}");
    let (_, d) = e.send("GET", &uri, Some(&a), false, Value::Null).await;
    assert_eq!(d["records"][0]["by"], "first@example.com");
    let by: Vec<&str> = d["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["by"].as_str().unwrap())
        .collect();
    assert_eq!(by, ["first@example.com", "first@example.com"], "{d}");
}

#[tokio::test(flavor = "multi_thread")]
async fn 先に直した人の予定日の合わせは_後の人の日時を戻さない() {
    let (audit, _conn) = start_sqlite_audit().await;
    let who = Who::default();
    for (kind, v) in [
        ("first_mtg_date", "2099-12-20"),
        ("first_mtg_at", "2099-12-23T10:00"),
    ] {
        records::save(&audit, DEAL, kind, "", v, None, &who)
            .await
            .unwrap();
    }
    let day = || async {
        records::of_deal(&audit, DEAL).await.unwrap()[1]
            .value
            .clone()
    };
    use super::drafts::routes::sync_first_mtg_date as sync;
    sync(&audit, DEAL, "2099-12-22T10:00", &who, |_| false)
        .await
        .unwrap();
    assert_eq!(day().await, "2099-12-20");
    sync(&audit, DEAL, "2099-12-23T10:00", &who, |_| false)
        .await
        .unwrap();
    assert_eq!(day().await, "2099-12-23");
    // 前の契約で入れた予定日は、今の契約の日時に合わせない (D171)
    records::save(
        &audit,
        DEAL,
        "first_mtg_at",
        "",
        "2099-12-24T10:00",
        None,
        &who,
    )
    .await
    .unwrap();
    let old = |r: &records::FlowRecordValue| r.kind == "first_mtg_date";
    sync(&audit, DEAL, "2099-12-24T10:00", &who, old)
        .await
        .unwrap();
    assert_eq!(day().await, "2099-12-23");
    // 案件の記録でも、日が違うと言うのは同じ契約の記録どうしだけ (D182)
    let differs = |old: bool| {
        let (audit, now) = (&audit, chrono::Utc::now());
        async move {
            let r = super::deal_records::load(audit, None, DEAL, String::new(), now, |r| {
                old && r.kind == "first_mtg_date"
            })
            .await
            .unwrap();
            r.problems.iter().any(|p| p.contains("日が違います"))
        }
    };
    assert!(differs(false).await);
    assert!(!differs(true).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn 担当でない人の下書きの応答には記録の値と入れた人が入らない() {
    let _sw = Switches::set(None).await;
    let e = env().await;
    let (t, b) = (e.login(TESTER).await, e.login(BYSTANDER).await);
    let uri = format!("/api/flow/records/{DEAL}/first_mtg_date");
    let body = json!({"value": "2026-12-16"});
    let (s, _) = e.send("PUT", &uri, Some(&t), true, body).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(e.draft(&t, true).await["records"][0]["by"], TESTER);
    assert_eq!(e.draft(&b, false).await["records"], json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn 記録の形が違えば断る() {
    let (audit, _conn) = start_sqlite_audit().await;
    let who = Who {
        email: TESTER.into(),
        ..Default::default()
    };
    for (deal, kind, sub, value) in [
        ("7001", "first_mtg_date", "", "12/16"),
        ("7001", "first_mtg_date", "", "2026-13-01"),
        ("7001", "first_mtg_date", "88", "2026-12-16"),
        ("7001", "prepublish_ok", "", "2026-12-16"),
        ("7001", "nothing", "", "2026-12-16"),
        ("abc", "first_mtg_date", "", "2026-12-16"),
        ("7001", "first_mtg_at", "", "2026-12-16"),
        ("7001", "first_mtg_at", "", "2026-12-16T25:00"),
        ("7001", "cancel_approval", "", "承認した"),
        (
            "7001",
            "cancel_approval",
            "",
            r#"{"approver":"架空","approved_on":"2026-12-16","reason":" "}"#,
        ),
        (
            "7001",
            "cancel_approval",
            "",
            r#"{"approver":"架空","approved_on":"9999-12-31","reason":"先の日付"}"#,
        ),
    ] {
        let r = records::save(&audit, deal, kind, sub, value, None, &who).await;
        assert!(
            matches!(r, Err(SaveError::Invalid(_))),
            "{deal} {kind} {sub} {value}"
        );
    }
    records::save(
        &audit,
        "7001",
        "prepublish_ok",
        "88",
        "2026-12-16",
        None,
        &who,
    )
    .await
    .unwrap();
    assert_eq!(records::all(&audit).await.unwrap().len(), 1);
}

/// J19 (契約開始日から) と J19b (初回 MTG の予定日の記録があれば翌営業日から) の決まりの表。
/// どちらも既定の表にある (J19 は予定日の記録の入った取引には出さない)
fn j19_with_record() -> FlowConfig {
    let cfg = config();
    assert!(cfg.rules.iter().any(|r| r.id == "J19b"));
    cfg.validate().unwrap();
    cfg
}

#[test]
fn 記録を日付の元にした決まりが始まり_記録とステージで消える() {
    let cfg = j19_with_record();
    let (rules, problems) = resolve(&cfg, &pipelines());
    assert!(problems.is_empty(), "{problems:?}");
    let (d, y) = cfg.holiday_set();
    let cal = BusinessCalendar::new(d, y);
    let (owners, done) = Default::default();
    let ctx = DetectCtx {
        now: at(NOW),
        cal: &cal,
        roles: &cfg.roles,
        role_candidates: &cfg.role_candidates,
        owners: &owners,
        fallback_email: "fallback@example.com",
        portal_id: "1234",
        done: &done,
        marked: &Default::default(),
        default_lookback_days: cfg.lookback_days,
        go_live: cfg.go_live_date,
    };
    let run = |stage: &str, date: Option<&str>| -> Vec<(String, String)> {
        let mut recs = vec![FlowRecord {
            id: "90".into(),
            title: "架空取引".into(),
            pipeline: "21596025".into(),
            stage: stage.into(),
            props: [("contract_start_date".to_string(), "2026-12-11".to_string())]
                .into_iter()
                .collect(),
            newer_company_deal: None,
            company_deals: None,
            weight: None,
            key_suffix: String::new(),
        }];
        let own: Vec<FlowRecordValue> = date
            .map(|d| FlowRecordValue {
                deal_id: "90".into(),
                kind: "first_mtg_date".into(),
                sub_id: String::new(),
                value: d.into(),
                by: String::new(),
                at: String::new(),
            })
            .into_iter()
            .collect();
        records::attach(&mut recs, &own, &Default::default());
        rules
            .iter()
            .filter(|r| ["J19", "J19b"].contains(&r.rule.id.as_str()))
            .flat_map(|r| detect(r, &recs, &ctx).tasks)
            .map(|t| (t.junction, t.started_at[..10].to_string()))
            .collect()
    };
    let one = |j: &str, d: &str| vec![(j.to_string(), d.to_string())];
    // 記録が無い間は契約開始日から
    assert_eq!(run("52016153", None), one("J19", "2026-12-15"));
    // 予定日 (火) に始まり、契約開始日の方は消える
    assert_eq!(
        run("52016153", Some("2026-12-15")),
        one("J19b", "2026-12-15")
    );
    // 予定日を直せば、始まりも新しい日に合う
    assert_eq!(
        run("52016153", Some("2026-12-14")),
        one("J19b", "2026-12-14")
    );
    // まだ来ていない予定日なら、どちらも出ない
    assert!(run("52016153", Some("2026-12-18")).is_empty());
    // ステージが進めば消える
    assert!(run("52016154", Some("2026-12-15")).is_empty());
}

#[test]
fn 決まりの表に書けるのは決まった記録だけ() {
    let mut cfg = j19_with_record();
    let r = cfg.rules.iter_mut().find(|r| r.id == "J19b").unwrap();
    let mut v = serde_json::to_value(&*r).unwrap();
    v["date"]["property"] = json!("record:nothing");
    *r = serde_json::from_value(v).unwrap();
    assert!(cfg.validate().is_err());
}

// ---------------------------------------------------------------------------
// だれに見せるか
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn 担当でない人には担当だけの下書きと根拠を外し_押させない() {
    let _sw = Switches::set(Some("button")).await;
    let e = env().await;
    // やることの担当・取引の担当・管理者は全部見える
    for who in [TESTER, TESTER2, ADMIN] {
        let c = e.login(who).await;
        let d = e.draft(&c, false).await;
        assert_eq!(d["viewer_is_owner"], true, "{who}");
        assert_eq!(d["viewer_can_settle"], who == ADMIN);
        assert_eq!(d["groups"][0]["drafts"].as_array().unwrap().len(), 3);
        assert_eq!(d["groups"][0]["hidden_drafts"], 0);
        // お客様の発言は、取引の担当 (TESTER2) と管理者だけ。「やること」の担当でも、取引の担当でなければ出ない
        let sees = who != TESTER;
        let memo = &d["groups"][0]["drafts"][0];
        assert_eq!(memo["sources"].as_array().unwrap().len(), 2 + sees as usize);
        assert_eq!(memo["hidden_sources"], !sees as u32);
        assert_eq!(d.to_string().contains("架空の発言"), sees, "{who}");
    }
    let b = e.login(BYSTANDER).await;
    let d = e.draft(&b, false).await;
    assert_eq!(d["viewer_is_owner"], false);
    // 見本で印を付けてあるのはメモだけ。付け忘れ (会議・メール) は見せない
    let g = &d["groups"][0];
    assert_eq!(g["drafts"].as_array().unwrap().len(), 1);
    assert_eq!(
        (&g["drafts"][0]["id"], &g["hidden_drafts"]),
        (&json!("memo"), &json!(2))
    );
    assert_eq!(g["drafts"][0]["hidden_sources"], 2);
    assert_eq!(g["drafts"][0]["sources"].as_array().unwrap().len(), 1);
    assert!(!d.to_string().contains("架空の発言") && !d.to_string().contains("deal_owner_only"));
    // 取引の担当が替わったら、前の担当にはすぐ出さない (覚えている下書きのままでも)
    e.flow.set_deal_owner_for_test(KEY, OTHER);
    for who in [TESTER, TESTER2, ADMIN] {
        let c = e.login(who).await;
        let v = e.draft(&c, false).await;
        assert_eq!(v.to_string().contains("架空の発言"), who == ADMIN, "{who}");
    }
    e.flow.set_deal_owner_for_test(KEY, TESTER2);
    assert!(!d.to_string().contains("customer@example.com"), "{d}");
    // 見えている下書きも押せず、ファイルも担当だけ
    let (s, r) = e.act(&b, "memo", &d["built_at"]).await;
    assert_eq!(
        (s, &r["code"]),
        (StatusCode::FORBIDDEN, &json!("owner_only"))
    );
    let file = |id: &str| {
        format!(
            "/api/flow/tasks/{KEY}/draft/file?drafter=sample&draft_id={id}&name=%E6%9E%B6%E7%A9%BA.csv&built_at={}",
            urlencoding::encode(d["built_at"].as_str().unwrap())
        )
    };
    let (s, _) = e
        .send("GET", &file("mail"), Some(&b), false, Value::Null)
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let t = e.login(TESTER).await;
    let resp = e
        .app
        .clone()
        .oneshot(
            Request::get(file("mail"))
                .header(header::COOKIE, &t)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let h = resp.headers()[header::CONTENT_DISPOSITION]
        .to_str()
        .unwrap();
    assert_eq!(h, "attachment; filename*=UTF-8''%E6%9E%B6%E7%A9%BA.csv");
    let body = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    assert_eq!(&body[..], "項目,値\n".as_bytes());
    assert_eq!(e.write_count(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn 役割の候補の人は担当とみなさない() {
    let _sw = Switches::set(None).await;
    let e = env().await;
    let mut t = task(DEAL);
    t.assignee_source = AssigneeSource::Candidate;
    e.flow.set_tasks_for_test(vec![t]);
    let c = e.login(TESTER).await;
    assert_eq!(e.draft(&c, false).await["viewer_is_owner"], false);
    // 全社の請求・入金の行は、確かめた担当だけ (担当が決まらず回った先の人には見せない)
    for (source, want) in [
        (AssigneeSource::Fallback, false),
        (AssigneeSource::Confirmed, true),
    ] {
        for junction in ["J16b", "J16c", "J16d"] {
            let mut t = task("");
            t.junction = junction.into();
            t.assignee_source = source;
            e.flow.set_tasks_for_test(vec![t]);
            assert_eq!(
                e.draft(&c, true).await["viewer_is_owner"],
                want,
                "{junction} {source:?}"
            );
        }
    }
    // 入金の期日を過ぎた行 (J16e): 業務管理部向け (額が並ぶ) は確かめた担当だけ。CS 向け (額なし) はいつもどおり
    for (to, source, want) in [
        ("ops", AssigneeSource::Fallback, false),
        ("ops", AssigneeSource::Confirmed, true),
        ("cs", AssigneeSource::Fallback, true),
    ] {
        let mut t = task(DEAL);
        t.junction = "J16e".into();
        t.key = format!("J16e-{DEAL}-1:to:{to}");
        t.assignee_source = source;
        let key = t.key.clone();
        e.flow.set_tasks_for_test(vec![t]);
        let (s, v) = e
            .send(
                "GET",
                &format!("/api/flow/tasks/{key}/draft?fresh=1"),
                Some(c.as_str()),
                false,
                Value::Null,
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["viewer_is_owner"], want, "{to} {source:?}");
    }
    // コンサル側の行は、取引の担当 (営業) では見られない
    let mut t = task(DEAL);
    t.junction = "J20".into();
    e.flow.set_tasks_for_test(vec![t]);
    let c = e.login(TESTER2).await;
    assert_eq!(e.draft(&c, true).await["viewer_is_owner"], false);
}

/// ユニット長を替えたら、一覧と覚えている下書きが前のままでも、前の人には見せず、新しい人には自分のユニットだけ見せる
#[tokio::test(flavor = "multi_thread")]
async fn ユニットごとの下書きは今のユニット長だけが見られ_担当が替われば作り直す() {
    let e = env().await;
    let unit_task = |unit: &str, email: &str| FlowTask {
        key: format!("J05b:cal:{unit}:2026-12-18"),
        junction: "J05b".into(),
        object_id: String::new(),
        assignee_email: Some(email.into()),
        ..task(DEAL)
    };
    let lead = |unit: &str, email: &str| {
        let roles = json!({ format!("ユニット長:{unit}"): email }).to_string();
        e.conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO flow_settings VALUES ('roles', ?1, 'x', 'x')
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [roles],
            )
            .unwrap();
    };
    let (one, two) = (e.login(TESTER).await, e.login(TESTER2).await);
    let open = |who: String, unit: &str| {
        let uri = format!(
            "/api/flow/tasks/{}/draft",
            urlencoding::encode(&format!("J05b:cal:{unit}:2026-12-18"))
        );
        let e = &e;
        async move {
            let (s, v) = e.send("GET", &uri, Some(&who), false, Value::Null).await;
            assert_eq!(s, StatusCode::OK, "{v}");
            v
        }
    };
    e.flow
        .set_tasks_for_test(vec![unit_task("第1", TESTER), unit_task("第2", TESTER2)]);
    lead("第1", TESTER);
    let d = open(one.clone(), "第1").await;
    assert_eq!(d["viewer_is_owner"], true, "{d}");
    // 一覧の担当でも、今の対応で確かめていないユニットは見られない
    assert_eq!(open(two.clone(), "第2").await["viewer_is_owner"], false);
    // AI のまとめの口も同じ範囲
    let ai = |who: String| {
        let uri = format!(
            "/api/flow/tasks/{}/draft/ai",
            urlencoding::encode("J05b:cal:第1:2026-12-18")
        );
        let e = &e;
        async move {
            e.send(
                "POST",
                &uri,
                Some(&who),
                true,
                json!({"draft_id": "person_1"}),
            )
            .await
            .0
        }
    };
    assert_eq!(ai(one.clone()).await, StatusCode::OK);
    assert_eq!(ai(two.clone()).await, StatusCode::FORBIDDEN);
    // 第1 のユニット長を替えた (一覧はまだ前の人のまま)
    lead("第1", TESTER2);
    let d = open(one.clone(), "第1").await;
    assert_eq!(d["viewer_is_owner"], false);
    assert_eq!(d["groups"][0]["drafts"], json!([]));
    assert_eq!(open(two.clone(), "第1").await["viewer_is_owner"], true);
    // 一覧の担当が替わったら、覚えている下書きを使わずに作り直す
    let before = open(two.clone(), "第1").await["built_at"].clone();
    assert_eq!(open(two.clone(), "第1").await["built_at"], before);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    e.flow.set_tasks_for_test(vec![unit_task("第1", TESTER2)]);
    assert_ne!(open(two.clone(), "第1").await["built_at"], before);
    // 役割の表が読めなければ見せない
    lead("", TESTER2);
    assert_eq!(open(two, "第1").await["viewer_is_owner"], false);
}

// ---------------------------------------------------------------------------
// 「分からない」の後
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn 会議の分からないは管理者だけが結果を入れられ_だれが入れたかが残る() {
    let _sw = Switches::set(Some("button")).await;
    let e = env().await;
    let (t, a) = (e.login(TESTER).await, e.login(ADMIN).await);
    let put = |minutes: i64| {
        let at = (chrono::Utc::now() - chrono::Duration::minutes(minutes))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        e.conn
            .lock()
            .unwrap()
            .execute(
                "INSERT OR REPLACE INTO flow_actions VALUES (?1, ?2, 'sample', ?5, 'reserved', 'c', ?3, ?4, ?4, '', 'send', '', '', '', '')",
                rusqlite::params![format!("{KEY}|sample|{ZOOM}"), KEY, TESTER, at, ZOOM],
            )
            .unwrap();
    };
    let uri = format!("/api/flow/tasks/{KEY}/draft/settle");
    let body = |done: bool| json!({"drafter": "sample", "draft_id": ZOOM, "done": done, "result": "https://example.com/found"});
    // 実行の途中は入れられない
    put(1);
    let (s, r) = e.send("POST", &uri, Some(&a), true, body(true)).await;
    assert_eq!(
        (s, &r["code"]),
        (StatusCode::CONFLICT, &json!("not_unknown"))
    );
    put(11);
    let d = e.draft(&t, true).await;
    assert_eq!(d["groups"][0]["actions"][0]["can_settle"], true);
    let (s, _) = e.send("POST", &uri, Some(&t), true, body(true)).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = e.send("POST", &uri, Some(&a), false, body(true)).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, r) = e.send("POST", &uri, Some(&a), true, body(true)).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["action"]["state"], "done");
    assert_eq!(r["action"]["settled_by"], ADMIN);
    // 次の下書きに URL が入る
    let d = e.draft(&t, false).await;
    assert!(d["groups"][0]["drafts"][2]["body_text"]
        .as_str()
        .unwrap()
        .ends_with("https://example.com/found"));
    // 2 回目は入れられない
    let (s, _) = e.send("POST", &uri, Some(&a), true, body(false)).await;
    assert_eq!(s, StatusCode::CONFLICT);
    // できていなかったなら、もう一度押せる
    put(11);
    let (s, _) = e.send("POST", &uri, Some(&a), true, body(false)).await;
    assert_eq!(s, StatusCode::OK);
    let (_, r) = e.press(&t, ZOOM).await;
    assert_eq!(
        (&r["action"]["state"], &r["already"]),
        (&json!("done"), &json!(false))
    );
    let n: i64 = e
        .conn
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM activity_logs WHERE event_type = 'flow_action_settle'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn 書き込みの分からないは台帳に行が無ければ書いていないと言える() {
    let (audit, conn) = start_sqlite_audit().await;
    let now = chrono::Utc::now();
    let put = |draft: &str, at: chrono::DateTime<chrono::Utc>| {
        conn.lock()
            .unwrap()
            .execute(
                "INSERT INTO flow_actions VALUES (?1, ?2, 'sample', ?3, 'unknown', 'c', 'x', ?4, ?4, '', 'write', '', '', '', '')",
                rusqlite::params![
                    format!("{KEY}|sample|{draft}"),
                    KEY,
                    draft,
                    at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
                ],
            )
            .unwrap();
    };
    put("a_new", now - chrono::Duration::minutes(5));
    put("b_mid", now - chrono::Duration::minutes(11));
    put("c_old", now - chrono::Duration::days(8));
    let v = actions::load(&audit, KEY, now).await.unwrap();
    let got: Vec<_> = v.iter().map(|a| (a.state, a.can_settle)).collect();
    use FlowActionState::*;
    assert_eq!(got, [(Unknown, false), (Failed, false), (Unknown, true)]);
}

// ---------------------------------------------------------------------------
// 部品の誤り・期限・会議の日時・選んだ案
// ---------------------------------------------------------------------------

/// 同じ商談の会議は、別の行 (J06b で作って J07 を開いたときなど) からも 1 回だけ
#[tokio::test(flavor = "multi_thread")]
async fn 会議は取引と日時で1回だけ作り_別の行からも結果が見える() {
    let (audit, _conn) = start_sqlite_audit().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let once = |task: &'static str, draft: &'static str| {
        let (audit, calls) = (audit.clone(), calls.clone());
        async move {
            let id = ActionId::new(task, "apo_handover", draft);
            actions::once(&audit, &id, TESTER, What::send(), move || async move {
                let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
                SendOutcome::Done(format!("https://example.zoom.us/j/{n}"))
            })
            .await
            .unwrap()
        }
    };
    const AT: &str = "zoom@2026-12-20T10:00";
    let first = once("J06b:900:1", AT).await;
    assert!(!first.already);
    // 同じ取引・同じ日時なら、行が違っても前の結果を返す
    let again = once("J07:900:2", AT).await;
    assert!(again.already);
    assert_eq!(again.action.result, first.action.result);
    let now = chrono::Utc::now();
    let seen = actions::load(&audit, "J07:900:2", now).await.unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].result, first.action.result);
    // 日時が違う・取引が違うなら別の会議
    assert!(!once("J07:900:2", "zoom@2026-12-21T10:00").await.already);
    assert!(!once("J07:9001:2", AT).await.already);
    assert_eq!(
        actions::load(&audit, "J07:9001:2", now)
            .await
            .unwrap()
            .len(),
        1
    );
    // 会議でない下書きは、これまでどおり「やること」ごと
    assert!(!once("J06b:900:1", "memo").await.already);
    assert!(!once("J07:900:2", "memo").await.already);
    assert_eq!(calls.load(Ordering::SeqCst), 5);
}

#[test]
fn 部品の誤りは作った直後に止める() {
    let t = task(DEAL);
    let write = |id: &str| WouldWrite {
        object: "deals".into(),
        id: id.into(),
        property: "bpo_16".into(),
        ..Default::default()
    };
    let d = |id: &str, writes: Vec<WouldWrite>, sends: usize| FlowDraft {
        id: id.into(),
        would_write: writes,
        would_send: vec![WouldSend::default(); sends],
        ..Default::default()
    };
    assert!(check(&t, &[d("a", vec![write(DEAL)], 0), d("b", vec![], 1)]).is_ok());
    for bad in [
        vec![d("", vec![], 0)],
        vec![d("a", vec![], 0), d("a", vec![], 0)],
        vec![d("a", vec![write("7002")], 0)],
        vec![d("a", vec![write(DEAL)], 1)],
    ] {
        assert!(check(&t, &bad).is_err(), "{bad:?}");
    }
    // 取引が 1 件に決まらない行・応募の行からは、取引に書けない
    assert!(check(&task(""), &[d("a", vec![write("")], 0)]).is_err());
    let mut ap = task(DEAL);
    ap.object_type = FlowObjectType::Applicant;
    assert!(check(&ap, &[d("a", vec![write(DEAL)], 0)]).is_err());
    // 会議は日時の入った名前だけ
    let mut z = d("zoom", vec![], 1);
    z.would_send[0].channel = super::drafts::FlowChannel::Zoom;
    assert!(check(&t, std::slice::from_ref(&z)).is_err());
    z.id = ZOOM.into();
    assert!(check(&t, &[z]).is_ok());
}

#[test]
fn ファイルは名前と大きさを確かめる() {
    let f = |n: &str, size: usize| FlowDraftFile::new(n, FlowFileKind::Csv, vec![b'a'; size]);
    assert_eq!(f("架空.csv", 3).unwrap().size, 3);
    assert!(f("架空.csv", FILE_MAX_BYTES).is_ok());
    for (n, size) in [
        ("架空.csv", FILE_MAX_BYTES + 1),
        ("架空.csv", 0),
        ("架空.exe", 1),
        (".csv", 1),
        ("a/b.csv", 1),
        ("a\\b.csv", 1),
        ("a\n.csv", 1),
    ] {
        assert!(f(n, size).is_err(), "{n} {size}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn 期限の切れた下書きは押せない() {
    let _sw = Switches::set(Some("button")).await;
    let e = env().await;
    let t = e.login(TESTER).await;
    let d = e.draft(&t, false).await;
    e.drafts
        .age_for_test(KEY, Duration::from_secs(31 * 60))
        .await;
    for id in ["memo", ZOOM] {
        let (s, r) = e.act(&t, id, &d["built_at"]).await;
        assert_eq!(
            (s, &r["code"]),
            (StatusCode::CONFLICT, &json!("draft_changed"))
        );
    }
    assert_eq!(e.write_count(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn 商談の日時が変わったら会議を作り直せて_前の会議が残っていると出す() {
    let _sw = Switches::set(Some("button")).await;
    let e = env().await;
    let t = e.login(TESTER).await;
    assert_eq!(e.press(&t, ZOOM).await.1["action"]["state"], "done");
    e.hs.lock().unwrap().meeting = Some("2026-12-21T01:00:00Z".into());
    let d = e.draft(&t, true).await;
    let z = &d["groups"][0]["drafts"][1];
    assert_eq!(z["id"], "zoom@2026-12-21T10:00");
    let w = z["warnings"][0].as_str().unwrap();
    assert!(
        w.contains("前の会議が残っています") && w.contains("2026-12-20 14:00"),
        "{w}"
    );
    let (_, r) = e.act(&t, "zoom@2026-12-21T10:00", &d["built_at"]).await;
    assert_eq!(
        (&r["action"]["state"], &r["already"]),
        (&json!("done"), &json!(false))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn 選んだ案が残る() {
    let (audit, _conn) = start_sqlite_audit().await;
    let id = ActionId::new("k", "sample", "memo");
    let what = What {
        choice: Some((2, "担当: 架空 花子".into())),
        ..What::send()
    };
    actions::once(&audit, &id, TESTER, what, || async {
        SendOutcome::Done(String::new())
    })
    .await
    .unwrap();
    let a = &actions::load(&audit, "k", chrono::Utc::now())
        .await
        .unwrap()[0];
    assert_eq!(
        (a.choice, a.choice_label.as_str()),
        (Some(2), "担当: 架空 花子")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn 周回からの送信はスイッチがautoのときだけ予約する() {
    let sw = Switches::set(Some("button")).await;
    let (audit, _conn) = start_sqlite_audit().await;
    let s = Switch::up_to_auto("FLOW_TEST_ZOOM_CREATE");
    let id = ActionId::new("k", "sample", "post");
    let run = || async { SendOutcome::Done("送りました".into()) };
    assert_eq!(
        actions::once_auto(&audit, &id, &s, run).await.unwrap(),
        None
    );
    assert!(actions::load(&audit, "k", chrono::Utc::now())
        .await
        .unwrap()
        .is_empty());
    sw.change(Some("auto"));
    let r = actions::once_auto(&audit, &id, &s, run)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((r.action.state, r.already), (FlowActionState::Done, false));
}

// ---------------------------------------------------------------------------
// 記録を読めない・だれが入れられるか
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn 記録を読めないときは読めなかったと出し_空とは言わない() {
    let _sw = Switches::set(None).await;
    let e = env().await;
    let t = e.login(TESTER).await;
    assert_eq!(e.draft(&t, false).await["problems"], json!([]));
    e.conn
        .lock()
        .unwrap()
        .execute("DROP TABLE flow_records", [])
        .unwrap();
    let d = e.draft(&t, true).await;
    assert!(
        d["problems"][0]
            .as_str()
            .unwrap()
            .contains("読めませんでした"),
        "{d}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn 記録は担当だけが実在する取引と求人に入れられ_同時に直すと後の人に知らせる() {
    let _sw = Switches::set(None).await;
    let e = env().await;
    let (t, b) = (e.login(TESTER).await, e.login(BYSTANDER).await);
    let uri = |deal: &str, kind: &str| format!("/api/flow/records/{deal}/{kind}");
    let day = |v: &str, base: &str| json!({"value": v, "base": base});
    let first = uri(DEAL, "first_mtg_date");
    let (s, r) = e
        .send("PUT", &first, Some(&b), true, day("2026-12-16", ""))
        .await;
    assert_eq!(
        (s, &r["code"]),
        (StatusCode::FORBIDDEN, &json!("owner_only"))
    );
    let (s, _) = e
        .send(
            "PUT",
            &uri("7999", "first_mtg_date"),
            Some(&t),
            true,
            day("2026-12-16", ""),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, r) = e
        .send("PUT", &first, Some(&t), true, day("2026-12-16", ""))
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let (s, r) = e
        .send("PUT", &first, Some(&t), true, day("2026-12-18", ""))
        .await;
    assert_eq!(
        (s, &r["code"]),
        (StatusCode::CONFLICT, &json!("record_changed"))
    );
    // 結び付いていない求人には入れられない
    for (sub, want) in [("88", StatusCode::OK), ("89", StatusCode::BAD_REQUEST)] {
        let (s, r) = e
            .send(
                "PUT",
                &uri(DEAL, "prepublish_ok"),
                Some(&t),
                true,
                json!({"value": "2026-12-16", "sub_id": sub}),
            )
            .await;
        assert_eq!(s, want, "{r}");
    }
    // 跡を残せなければ何も変えない
    e.conn
        .lock()
        .unwrap()
        .execute("DROP TABLE activity_logs", [])
        .unwrap();
    let (s, _) = e
        .send("PUT", &first, Some(&t), true, day("", "2026-12-16"))
        .await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(e.draft(&t, true).await["records"][0]["value"], "2026-12-16");
}

/// 入金の印を入れられるのは、入金の確かめの行 (J16d) の確かめた担当と管理者だけ。計上の取引にだけ入れられる (D179・D185)
#[tokio::test(flavor = "multi_thread")]
async fn 入金の印は入金の確かめの行の担当と管理者だけが入れて取り消せる() {
    let _sw = Switches::set(None).await;
    let e = env().await;
    // 経理は TESTER。TESTER2 は取引の担当 (営業)
    let mut acct = task("");
    acct.junction = "J16d".into();
    acct.key = "J16d:cal:2026-12-14".into();
    let mut row = task(DEAL);
    row.junction = "J16".into();
    row.assignee_email = Some(TESTER2.into());
    e.flow.set_tasks_for_test(vec![acct, row]);
    e.flow.set_deal_owner_for_test(KEY, TESTER2);
    let uri = format!("/api/flow/records/{DEAL}/payment_check");
    let put = |c: String, v: &str, base: &str| {
        let body = json!({"value": v, "base": base});
        let (e, uri) = (&e, &uri);
        async move { e.send("PUT", uri, Some(&c), true, body).await }
    };
    let (owner, me, admin) = (
        e.login(TESTER2).await,
        e.login(TESTER).await,
        e.login(ADMIN).await,
    );
    // 計上の取引でなければ断る
    let (s, _) = put(me.clone(), "paid", "").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    e.hs.lock().unwrap().pipeline = Some("22417753".into());
    let (s, r) = put(owner, "paid", "").await;
    assert_eq!(
        (s, &r["code"]),
        (StatusCode::FORBIDDEN, &json!("owner_only"))
    );
    let (s, _) = put(me.clone(), "maybe", "").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, r) = put(me.clone(), "not_paid", "").await;
    assert_eq!(s, StatusCode::OK, "{r}");
    // ほかの人が先に変えていたら書かない
    let (s, _) = put(admin.clone(), "paid", "").await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, _) = put(admin, "", "not_paid").await;
    assert_eq!(s, StatusCode::OK);
}

/// まとめて印を入れ、まとめて元の印に戻す。ほかの人が先に変えた請求は変えず、番号を返す (D188)
#[tokio::test(flavor = "multi_thread")]
async fn 入金の印はまとめて入れて元の印に戻せる() {
    let _sw = Switches::set(None).await;
    let e = env().await;
    let mut acct = task("");
    acct.junction = "J16d".into();
    acct.key = "J16d:cal:2026-12-14".into();
    e.flow.set_tasks_for_test(vec![acct]);
    e.hs.lock().unwrap().pipeline = Some("22417753".into());
    let me = e.login(TESTER).await;
    let put = |c: String, marks: Vec<(&str, &str, &str)>| {
        let marks: Vec<Value> = (marks.iter())
            .map(|(id, value, base)| json!({"deal_id": id, "value": value, "base": base}))
            .collect();
        let e = &e;
        async move {
            let body = json!({ "marks": marks });
            e.send("PUT", "/api/flow/payment-marks", Some(&c), true, body)
                .await
        }
    };
    let now = || async {
        let all = records::of_kind(&e.audit, records::PAYMENT_CHECK).await;
        let mut all: Vec<(String, String)> = (all.unwrap().into_iter())
            .map(|r| (r.deal_id, r.value))
            .collect();
        all.sort();
        all
    };
    let pairs = |l: &[(&str, &str)]| -> Vec<(String, String)> {
        l.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    };
    let other = e.login(TESTER2).await;
    let (s, _) = put(other, vec![("1", "paid", "")]).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = put(me.clone(), vec![("1", "paid", ""), ("1", "paid", "")]).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, r) = put(me.clone(), vec![("2", "not_paid", "")]).await;
    assert_eq!((s, &r["saved"]), (StatusCode::OK, &json!(["2"])));
    // 3 は、見ていた後でほかの人が「まだ」にした
    put(me.clone(), vec![("3", "not_paid", "")]).await;
    let marks = vec![
        ("1", "paid", ""),
        ("2", "paid", "not_paid"),
        ("3", "paid", ""),
    ];
    let (s, r) = put(me.clone(), marks).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r, json!({"saved": ["1", "2"], "changed": ["3"]}));
    assert_eq!(
        now().await,
        pairs(&[("1", "paid"), ("2", "paid"), ("3", "not_paid")])
    );
    // 元の印に戻す
    let (_, r) = put(me, vec![("1", "", "paid"), ("2", "not_paid", "paid")]).await;
    assert_eq!(r["saved"], json!(["1", "2"]));
    assert_eq!(now().await, pairs(&[("2", "not_paid"), ("3", "not_paid")]));
    // 変えた分だけ跡が残る
    let n: i64 = (e.conn.lock().unwrap())
        .query_row(
            "SELECT COUNT(*) FROM activity_logs WHERE event_type = 'flow_record'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 6);
}

/// 業務管理部の役割の人は、担当の行が無くても「申込書が返った日」だけを入れられる (D189)
#[tokio::test(flavor = "multi_thread")]
async fn 業務管理部はいつでも申込書が返った日だけを入れられる() {
    let _sw = Switches::set(None).await;
    let e = env().await;
    let ops = e.login(BYSTANDER).await;
    let uri = |kind: &str| format!("/api/flow/records/{DEAL}{kind}");
    let day = || json!({"value": "2026-12-10", "base": ""});
    let put = |kind: &'static str| {
        let (e, ops) = (&e, &ops);
        async move { e.send("PUT", &uri(kind), Some(ops), true, day()).await.0 }
    };
    assert_eq!(put("/order_returned").await, StatusCode::FORBIDDEN);
    (e.conn.lock().unwrap())
        .execute(
            "INSERT INTO flow_settings VALUES ('roles', ?1, 'x', 'x')",
            [json!({ "業務管理部": BYSTANDER }).to_string()],
        )
        .unwrap();
    assert_eq!(put("/order_returned").await, StatusCode::OK);
    assert_eq!(put("/order_sent").await, StatusCode::FORBIDDEN);
    // 開いて見えるのも、その記録だけ
    let t = e.login(TESTER).await;
    let (s, _) = e
        .send("PUT", &uri("/order_sent"), Some(&t), true, day())
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, r) = e
        .send("GET", &uri(""), Some(&ops), false, Value::Null)
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    for list in ["kinds", "records", "history"] {
        let kinds: Vec<&Value> = (r[list].as_array().unwrap().iter())
            .map(|x| &x["kind"])
            .collect();
        assert_eq!(kinds, [&json!("order_returned")], "{list}");
    }
}

/// 前の契約の記録は画面に出ないので、同じ日付でも違う日付でも入れ直せる。先に入れ直した人がいれば知らせる
#[tokio::test(flavor = "multi_thread")]
async fn 前の契約の記録があっても_同じ日付で入れ直せる() {
    let (audit, conn) = start_sqlite_audit().await;
    let who = Who::default();
    let day = "2026-12-10";
    records::save(&audit, DEAL, "order_returned", "", day, None, &who)
        .await
        .unwrap();
    let old = "2026-12-10T01:00:00Z";
    conn.lock()
        .unwrap()
        .execute("UPDATE flow_records SET at = ?1", [old])
        .unwrap();
    let save = |previous: Option<&'static str>, value: &'static str| {
        let (audit, who) = (&audit, &who);
        async move {
            let kind = "order_returned";
            records::save_over(audit, DEAL, kind, "", value, Some(""), who, previous).await
        }
    };
    save(Some(old), day).await.unwrap();
    let now = records::of_deal(&audit, DEAL).await.unwrap();
    assert!(now[0].value == day && now[0].at != old, "{now:?}");
    // もう入れ直されている
    assert!(matches!(
        save(Some(old), "2026-12-11").await,
        Err(SaveError::Conflict)
    ));
}

// ---------------------------------------------------------------------------
// 周回で先に作る
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn 周回で作る下書きはhubspotの読み取りの上限で止め_残りを次の周回で作る() {
    let _sw = Switches::set(None).await;
    let e = env().await;
    // 見本の部品は「TEST1」の 1 件につき HubSpot を 1 回読む
    let tasks: Vec<FlowTask> = (0..5)
        .map(|i| FlowTask {
            key: format!("TEST1-{i}"),
            ..task(DEAL)
        })
        .collect();
    e.flow.set_tasks_for_test(tasks.clone());
    let limit = super::drafts::build::PREBUILD_CALLS.key;
    super::drafts::settings::save(
        &e.audit,
        &super::drafts::build::PREBUILD_CALLS,
        &json!(2),
        ADMIN,
    )
    .await
    .unwrap();
    assert_eq!(limit, "prebuild_calls_per_cycle");
    let run = || async {
        let s = e.drafts.prebuild(&e.state, &e.flow).await;
        (s.built, s.carried, s.calls)
    };
    assert_eq!(run().await, (2, 3, 2));
    assert_eq!(run().await, (2, 1, 2));
    assert_eq!(run().await, (1, 0, 1));
    assert_eq!(e.hs.lock().unwrap().reads, 5);
    // 作ったばかりのものは作り直さない
    assert_eq!(run().await, (0, 0, 0));
    assert!(e.drafts.latest("TEST1-4").await.is_some());
    // 一覧から消えた分は捨てる
    e.flow.set_tasks_for_test(tasks[..1].to_vec());
    run().await;
    assert!(e.drafts.latest("TEST1-4").await.is_none());
    assert!(e.drafts.latest("TEST1-0").await.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn 部品が落ちてもその1件だけエラーにして_次の分を作る() {
    let _sw = Switches::set(None).await;
    let e = env().await;
    let one = |key: &str, title: &str| FlowTask {
        key: key.into(),
        title: title.into(),
        ..task(DEAL)
    };
    e.flow.set_tasks_for_test(vec![
        one("TEST1-a", super::drafts::sample::PANIC_TITLE),
        one("TEST1-b", "合成案件"),
    ]);
    let s = e.drafts.prebuild(&e.state, &e.flow).await;
    assert_eq!((s.built, s.carried), (2, 0));
    let a = e.drafts.latest("TEST1-a").await.unwrap();
    assert!(a.groups[0]
        .error
        .as_deref()
        .unwrap()
        .contains("途中で止まりました"));
    assert!(a.groups[0].drafts.is_empty());
    let b = e.drafts.latest("TEST1-b").await.unwrap();
    assert_eq!(
        (b.groups[0].error.as_ref(), b.groups[0].drafts.len()),
        (None, 3)
    );
}

#[test]
fn 求人の記録は_今読んだ取引の分だけを調べる() {
    let v = |deal: &str, kind: &str, sub: &str| super::records::FlowRecordValue {
        deal_id: deal.into(),
        kind: kind.into(),
        sub_id: sub.into(),
        value: "2026-12-16".into(),
        by: String::new(),
        at: String::new(),
    };
    let own = [
        v("1", "prepublish_ok", "11"),
        v("1", "first_mtg_date", ""),
        v("2", "prepublish_ok", "21"),
    ];
    let got = super::records::listings_with_records(&own, &["1", "3"].into());
    assert_eq!(got, [("1", ["11"].into())].into());
}

// ---------------------------------------------------------------------------
// 期限に記録を使う・求人の全部に確認があるか
// ---------------------------------------------------------------------------

#[test]
fn 期限に記録を書いた決まりも記録を読む() {
    let mut cfg = config();
    let r = cfg.rules.iter_mut().find(|r| r.id == "J18").unwrap();
    r.due.property = Some("record:first_mtg_date".into());
    cfg.validate().unwrap();
    let (rules, _) = resolve(&cfg, &pipelines());
    let r = rules.iter().find(|r| r.rule.id == "J18").unwrap();
    assert!(r.uses_records() && !r.uses_listing_records() && !r.record_dated());
    assert!(r.properties().iter().all(|p| !p.starts_with("record:")));
}

#[test]
fn 求人ごとの確認は対象の全部にそろったときだけ取引に入れる() {
    let v = |sub: &str, day: &str| FlowRecordValue {
        deal_id: "90".into(),
        kind: "prepublish_ok".into(),
        sub_id: sub.into(),
        value: day.into(),
        by: String::new(),
        at: String::new(),
    };
    let own = [v("1", "2026-12-15"), v("2", "2026-12-16")];
    let mut recs = vec![FlowRecord {
        id: "90".into(),
        title: String::new(),
        pipeline: String::new(),
        stage: String::new(),
        props: Default::default(),
        newer_company_deal: None,
        company_deals: None,
        weight: None,
        key_suffix: String::new(),
    }];
    records::attach(&mut recs, &own, &Default::default());
    assert_eq!(recs[0].prop("record:prepublish_ok"), None);
    records::attach(&mut recs, &own, &["90".to_string()].into());
    assert_eq!(recs[0].prop("record:prepublish_ok"), Some("2026-12-16"));
}

/// D286: 相談は案件の担当が入れ、承認はその役割の行の担当か管理者だけが入れる。納品管理でない取引には入れられない
#[tokio::test(flavor = "multi_thread")]
async fn キャンセルの相談は担当が入れ_自分では承認できない() {
    let _sw = Switches::set(None).await;
    let e = env().await;
    // TESTER2 は取引の担当。TESTER は承認の行の担当
    let mut row = task(DEAL);
    row.junction = "J26".into();
    e.flow.set_tasks_for_test(vec![row]);
    e.flow.set_deal_owner_for_test(KEY, TESTER2);
    let (cs, boss) = (e.login(TESTER2).await, e.login(TESTER).await);
    let put = |who: String, kind: &'static str, v: Value| {
        let uri = format!("/api/flow/records/{DEAL}/{kind}");
        let e = &e;
        async move {
            let body = json!({"value": v.to_string(), "base": ""});
            let (s, r) = e.send("PUT", &uri, Some(&who), true, body).await;
            (s, r["code"].as_str().unwrap_or_default().to_string())
        }
    };
    let ask = json!({"reason": "架空の理由", "refund": false, "amount": null, "asked_on": "2026-12-10", "wish": ""});
    let ok = json!({"decision": "approve", "note": "", "asked_on": "2026-12-10", "refund": false, "amount": null});
    e.hs.lock().unwrap().pipeline = Some("21724969".into());
    let (s, _) = put(cs.clone(), "cancel_request", ask.clone()).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    e.hs.lock().unwrap().pipeline = Some("21596025".into());
    let (s, _) = put(boss.clone(), "cancel_ok_manager", ok.clone()).await;
    assert_eq!(s, StatusCode::CONFLICT, "相談の無い承認");
    let (s, c) = put(cs.clone(), "cancel_request", ask).await;
    assert_eq!(s, StatusCode::OK, "{c}");
    let (s, c) = put(cs.clone(), "cancel_ok_manager", ok.clone()).await;
    assert_eq!((s, c.as_str()), (StatusCode::FORBIDDEN, "role_only"));
    let (s, c) = put(boss, "cancel_ok_manager", ok).await;
    assert_eq!(s, StatusCode::OK, "{c}");
    let uri = format!("/api/flow/records/{DEAL}");
    let (_, r) = e.send("GET", &uri, Some(&cs), false, json!({})).await;
    assert_eq!(r["records"].as_array().unwrap().len(), 2, "{r}");
    // 相談を取り消すと、付いていた承認も消える (同じ申し出の日で入れ直しても、前の承認は効かない)
    let now = r["records"].as_array().unwrap().iter();
    let now = now.clone().find(|r| r["kind"] == "cancel_request").unwrap();
    let clear = |base: Value| json!({"value": "", "base": base});
    let ask_uri = format!("{uri}/cancel_request");
    let (s, _) = e
        .send("PUT", &ask_uri, Some(&cs), true, clear(json!("古い値")))
        .await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (_, r) = e.send("GET", &uri, Some(&cs), false, json!({})).await;
    assert_eq!(r["records"].as_array().unwrap().len(), 2, "{r}");
    let (s, r) = e
        .send(
            "PUT",
            &ask_uri,
            Some(&cs),
            true,
            clear(now["value"].clone()),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let (_, r) = e.send("GET", &uri, Some(&cs), false, json!({})).await;
    assert!(r["records"].as_array().unwrap().is_empty(), "{r}");
}

/// PR #889 の続き: 「閉じない」は行が消えた後も、入れた本人が取り消せる。
/// 番号の入れ間違いかもしれない計上は、断らずに理由を返す
#[tokio::test(flavor = "multi_thread")]
async fn 閉じないは入れた本人が取り消せ_番号の入れ間違いは断らずに知らせる() {
    let _sw = Switches::set(None).await;
    let e = env().await;
    let row = |junction: &str| {
        let mut r = task(DEAL);
        r.junction = junction.into();
        e.flow.set_tasks_for_test(vec![r]);
        e.flow.set_deal_owner_for_test(KEY, TESTER2);
    };
    let contract = |start: &str, end: &str| {
        json!({"pipeline": "21596025", "dealstage": "52016153", "createdate": "2026-01-01T01:00:00Z",
            "contract_start_date": start, "contract_expiration_date": end})
    };
    let cancel = |start: &str, created: &str| {
        json!({"pipeline": "22417753", "dealstage": "53282380", "dealname": "架空取引 キャンセル",
            "createdate": created, "hs_v2_date_entered_current_stage": created, "contract_start_date": start})
    };
    {
        let mut h = e.hs.lock().unwrap();
        h.pipeline = Some("21596025".into());
        h.deals = [
            (DEAL.to_string(), contract("2026-12-01", "2027-05-31")),
            ("9002".into(), contract("2026-02-01", "2026-07-31")),
            ("51".into(), cancel("2026-12-01", "2026-12-12T01:00:00Z")),
            ("52".into(), cancel("2026-02-01", "2026-03-01T01:00:00Z")),
        ]
        .into();
    }
    let (cs, boss) = (e.login(TESTER2).await, e.login(TESTER).await);
    let admin = e.login(ADMIN).await;
    let put = |who: String, kind: &'static str, v: String, base: &'static str| {
        let uri = format!("/api/flow/records/{DEAL}/{kind}");
        let e = &e;
        async move {
            let body = json!({"value": v, "base": base});
            e.send("PUT", &uri, Some(&who), true, body).await
        }
    };
    let ask = json!({"reason": "架空の理由", "refund": false, "amount": null, "asked_on": "2026-12-10", "wish": ""});
    let ok = json!({"decision": "approve", "note": "", "asked_on": "2026-12-10", "refund": false, "amount": null});
    row("J26");
    put(cs.clone(), "cancel_request", ask.to_string(), "").await;
    let (s, r) = put(admin.clone(), "cancel_ok_manager", ok.to_string(), "").await;
    assert_eq!(s, StatusCode::OK, "{r}");

    // 番号: 合っていれば注意は無い。別の契約の、申し出より前の計上なら、残したうえで理由を返す
    let (s, r) = put(admin.clone(), "cancel_booking", "51".into(), "").await;
    assert_eq!((s, &r["notice"]), (StatusCode::OK, &Value::Null), "{r}");
    let (s, r) = put(admin.clone(), "cancel_booking", "52".into(), "51").await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let notice = r["notice"].as_str().unwrap();
    for part in [
        "52",
        "別の契約の期間",
        "申し出の日より前",
        "この契約の分か確かめてください",
    ] {
        assert!(notice.contains(part), "{notice}");
    }

    // 1 件でも見つからなければ、その番号を名指しする
    let (_, r) = put(admin.clone(), "cancel_booking", "51,77".into(), "52").await;
    let notice = r["notice"].as_str().unwrap();
    assert!(
        notice.contains("番号 77 の取引") && !notice.contains("51"),
        "{notice}"
    );

    // 行の担当 (TESTER) が入れる。行が消えた後、ほかの人は取り消せず、入れた本人は取り消せる
    row("J26g");
    let (s, r) = put(boss.clone(), "cancel_kept", "契約し直した".into(), "").await;
    assert_eq!(s, StatusCode::OK, "{r}");
    row("J18");
    let (s, r) = put(cs, "cancel_kept", String::new(), "契約し直した").await;
    assert_eq!(
        (s, r["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("role_only"))
    );
    // 行が無いときに新しい理由を入れることは、本人でもできない
    let (s, _) = put(
        boss.clone(),
        "cancel_kept",
        "別の理由".into(),
        "契約し直した",
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, r) = put(boss, "cancel_kept", String::new(), "契約し直した").await;
    assert_eq!(s, StatusCode::OK, "{r}");
}

/// 申込書の PDF と口座の CSV を読む口。担当と管理者だけが使え、形の違うものは断り、どこにも残さない
#[tokio::test(flavor = "multi_thread")]
async fn 選んだファイルを読む口は担当だけが使え_形の違うものは断る() {
    let _sw = Switches::set(None).await;
    let e = env().await;
    let mut j13 = task(DEAL);
    j13.junction = "J13".into();
    let mut acct = task("");
    acct.junction = "J16d".into();
    acct.key = "J16d:cal:2026-12-14".into();
    acct.assignee_email = Some(TESTER2.into());
    e.flow.set_tasks_for_test(vec![j13, acct]);
    let (me, acct) = (e.login(TESTER).await, e.login(TESTER2).await);
    let pdf = format!("/api/flow/order-form/{DEAL}/read");
    let csv = "/api/flow/payments/check";
    let body = || json!("not a pdf");
    let (s, v) = e.send("POST", &pdf, Some(&me), true, body()).await;
    assert_eq!(
        (s, &v["message"]),
        (
            StatusCode::BAD_REQUEST,
            &json!("PDF のファイルを選んでください")
        )
    );
    let (s, _) = e.send("POST", &pdf, Some(&me), false, body()).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, v) = e.send("POST", csv, Some(&me), true, body()).await;
    assert_eq!(
        (s, &v["code"]),
        (StatusCode::FORBIDDEN, &json!("owner_only"))
    );
    let (s, v) = e.send("POST", csv, Some(&acct), true, body()).await;
    assert_eq!(
        (s, &v["code"]),
        (StatusCode::BAD_REQUEST, &json!("invalid"))
    );
    // 確かめた値だけを記録に残す。形の違う値は残さない
    let uri = format!("/api/flow/records/{DEAL}/order_form");
    let values = crate::flow::order::form_record::FlowOrderFormValues {
        company: Some("株式会社架空".into()),
        subtotal: Some(450_000),
        ..Default::default()
    };
    let put = |v: String| {
        let (e, uri, me) = (&e, &uri, me.clone());
        async move {
            let b = json!({"value": v, "base": ""});
            e.send("PUT", uri, Some(&me), true, b).await.0
        }
    };
    assert_eq!(put("{}".into()).await, StatusCode::BAD_REQUEST);
    let empty =
        serde_json::to_string(&crate::flow::order::form_record::FlowOrderFormValues::default());
    assert_eq!(put(empty.unwrap()).await, StatusCode::BAD_REQUEST);
    assert_eq!(
        put(serde_json::to_string(&values).unwrap()).await,
        StatusCode::OK
    );
}
