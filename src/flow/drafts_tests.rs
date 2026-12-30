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

use super::actions::{self, ActionId, FlowActionState};
use super::detect::{detect, BusinessCalendar, DetectCtx, FlowRecord};
use super::drafts::routes::{router_with, DealWriter};
use super::drafts::switch::{FlowSwitchMode, Switch};
use super::drafts::{SendOutcome, WouldWrite};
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

/// 見本の部品 (`drafts/sample.rs`) が出る「やること」
pub(crate) fn task(deal: &str) -> FlowTask {
    FlowTask {
        key: KEY.into(),
        junction: "TEST1".into(),
        junction_label: "試験".into(),
        step_from: "前".into(),
        action: "次".into(),
        assignee_email: None,
        assignee_name: None,
        assignee_missing: true,
        assignee_source: AssigneeSource::Fallback,
        has_draft: true,
        object_type: FlowObjectType::Deal,
        object_id: deal.into(),
        title: "架空取引".into(),
        started_at: NOW.into(),
        due_on: "2026-12-16".into(),
        overdue_days: 0,
        count: None,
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
    reads: usize,
}

struct Env {
    app: Router,
    hs: Arc<Mutex<Hs>>,
    /// 書く口に届いた本文
    writes: Arc<Mutex<Vec<(String, Value)>>>,
    /// 書く口が返す応答 (状態・本文)
    answer: Arc<Mutex<(u16, Value)>>,
    audit: AuditDb,
    conn: SharedConn,
}

async fn hs_get(State(hs): State<Arc<Mutex<Hs>>>, req: Request<Body>) -> Response {
    assert_eq!(req.method(), "GET", "HubSpot に直接書かない");
    let mut h = hs.lock().unwrap();
    h.reads += 1;
    Json(json!({"id": DEAL, "properties": {"bpo_16": h.memo}})).into_response()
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

/// 同じ監査 DB・同じ HubSpot で作れば「再起動の後」になる
async fn env_on(audit: AuditDb, conn: SharedConn, hs: Arc<Mutex<Hs>>, with_audit: bool) -> Env {
    let mut state =
        crate::handlers::admin::contract_tests::test_state(with_audit.then(|| audit.clone()));
    let st = Arc::get_mut(&mut state).unwrap();
    st.config.consulting_testers = crate::auth::consulting_testers::ConsultingTesters::from_list(
        &format!("{TESTER},{TESTER2}"),
    );
    st.hubspot = Some(hubspot(hs.clone()).await);
    let access = CrmAccess::from_list("")
        .with_test_role(ADMIN, CrmRole::Admin)
        .with_test_role(TESTER, CrmRole::Consultant)
        .with_test_role(TESTER2, CrmRole::Consultant)
        .with_test_role(OTHER, CrmRole::Consultant);
    let flow = Arc::new(FlowState::new(true));
    flow.set_tasks_for_test(vec![task(DEAL)]);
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
        .merge(router_with(access, flow, writer))
        .route("/__test/session", routing::post(inject))
        .with_state(state)
        .layer(SessionManagerLayer::new(MemoryStore::default()));
    Env {
        app,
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
        for id in ["memo", "zoom"] {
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
            "INSERT INTO flow_actions VALUES (?1, ?2, 'sample', 'zoom', 'reserved', 'c', ?3, ?4, ?4, '')",
            rusqlite::params![format!("{KEY}|sample|zoom"), KEY, TESTER, old],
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
    let (_, r) = e2.press(&t, "zoom").await;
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
    let (_, r) = e.press(&t, "zoom").await;
    assert_eq!(r["action"]["result"], "https://example.com/meeting", "{r}");
    let d = e.draft(&t, false).await;
    let body = d["groups"][0]["drafts"][2]["body_text"].as_str().unwrap();
    assert!(body.ends_with("https://example.com/meeting"), "{body}");
    let (_, r) = e.press(&t, "zoom").await;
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
    let r = actions::once(&audit, &id, actions::BY_AUTO, || async {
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
            actions::once(&audit, &id, actions::BY_AUTO, move || async move {
                c.fetch_add(1, Ordering::SeqCst);
                SendOutcome::Done("送りました".into())
            })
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
    let r = actions::once(&audit, &id, TESTER, move || async move {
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
    ] {
        let r = records::save(&audit, deal, kind, sub, value, &who).await;
        assert!(
            matches!(r, Err(SaveError::Invalid(_))),
            "{deal} {kind} {sub} {value}"
        );
    }
    records::save(&audit, "7001", "prepublish_ok", "88", "2026-12-16", &who)
        .await
        .unwrap();
    assert_eq!(records::all(&audit).await.unwrap().len(), 1);
}

/// J19 を「予定日があれば翌営業日、無ければ契約開始日から」の 2 行にした決まりの表
fn j19_with_record() -> FlowConfig {
    let mut cfg = config();
    let i = cfg.rules.iter().position(|r| r.id == "J19").unwrap();
    let mut v = serde_json::to_value(&cfg.rules[i]).unwrap();
    v["conditions"] = json!([{"op": "empty", "property": "record:first_mtg_date"}]);
    let base: super::rules::Rule = serde_json::from_value(v.clone()).unwrap();
    v["id"] = json!("J19b");
    v["conditions"] = json!([]);
    v["date"] = json!({"from": "property", "property": "record:first_mtg_date"});
    v["offset"] = json!({"days": 1, "business": true});
    cfg.rules[i] = base;
    cfg.rules.insert(i + 1, serde_json::from_value(v).unwrap());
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
        default_lookback_days: cfg.lookback_days,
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
        records::attach(&mut recs, &own);
        rules
            .iter()
            .filter(|r| r.rule.id.starts_with("J19"))
            .flat_map(|r| detect(r, &recs, &ctx).tasks)
            .map(|t| (t.junction, t.started_at[..10].to_string()))
            .collect()
    };
    let one = |j: &str, d: &str| vec![(j.to_string(), d.to_string())];
    // 記録が無い間は契約開始日から
    assert_eq!(run("52016153", None), one("J19", "2026-12-16"));
    // 予定日 (火) の翌営業日 = 今日に始まり、契約開始日の方は消える
    assert_eq!(
        run("52016153", Some("2026-12-15")),
        one("J19b", "2026-12-16")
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
