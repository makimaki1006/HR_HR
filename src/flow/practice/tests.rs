//! 練習の門の試験。偽の HubSpot と SQLite の監査 DB を使う。値はすべて架空。

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::extract::State;
use axum::http::{header, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{routing, Json, Router};
use serde_json::{json, Value};
use tower::ServiceExt;
use tower_sessions::{MemoryStore, Session, SessionManagerLayer};

use super::config::PracticeEnv;
use super::gate::{stage_route, Act, Change, Gate, Out, Pass, StageRoute, StageTo, Stopped};
use super::{refuse_other_ways, store};
use crate::audit::fake_turso::{start_sqlite_audit, SharedConn};
use crate::audit::AuditDb;
use crate::crm::rbac::{CrmAccess, CrmRole};
use crate::flow::actions::FlowActionState;
use crate::hubspot::{ClientOptions, HubSpotClient};

#[path = "create_tests.rs"]
mod create;

pub(super) const DEAL: &str = "7001";
/// 一覧に入れない取引
pub(super) const OTHER_DEAL: &str = "7002";
/// 一覧には入るが、名前に【練習】の無い取引
const REAL_DEAL: &str = "7003";
pub(super) const BOSS: &str = "boss@f-a-c.co.jp";
pub(super) const ADMIN: &str = "admin@f-a-c.co.jp";
pub(super) const CUSTOMER: &str = "boss+kokyaku@f-a-c.co.jp";
const APPLICANT: &str = "boss+oubo@f-a-c.co.jp";
const STRANGER: &str = "someone@f-a-c.co.jp";

type Shared<T> = Arc<Mutex<T>>;

pub(super) fn penv() -> PracticeEnv {
    let list = format!("{CUSTOMER},{APPLICANT}");
    PracticeEnv::from_values(Some("1"), Some(&list), Some(BOSS), Some("501"), Some(BOSS))
}

#[derive(Default)]
struct Hs {
    deals: HashMap<String, String>,
    /// 求人票 (番号 → HRハッカーの本文)
    listings: HashMap<String, String>,
    /// 求人票 → 結び付いた取引
    links: HashMap<String, Vec<String>>,
    down: bool,
    /// GET のほかに届いたもの
    writes: usize,
}

async fn hs_any(State(hs): State<Shared<Hs>>, req: Request<Body>) -> Response {
    let path = req.uri().path().to_string();
    // 求人票と取引の結び付き (読み取り)
    if path == "/crm/v4/associations/0-420/deals/batch/read" {
        let body = to_bytes(req.into_body(), 1 << 16).await.unwrap();
        let v: Value = serde_json::from_slice(&body).unwrap();
        let h = hs.lock().unwrap();
        if h.down {
            return StatusCode::BAD_GATEWAY.into_response();
        }
        let results: Vec<Value> = (v["inputs"].as_array().unwrap().iter())
            .filter_map(|i| {
                let id = i["id"].as_str()?;
                let to: Vec<Value> = (h.links.get(id)?.iter())
                    .map(|d| json!({"toObjectId": d, "associationTypes": []}))
                    .collect();
                Some(json!({"from": {"id": id}, "to": to}))
            })
            .collect();
        return Json(json!({"status": "COMPLETE", "results": results})).into_response();
    }
    let mut h = hs.lock().unwrap();
    if req.method() != "GET" {
        h.writes += 1;
    }
    let id = path.rsplit('/').next().unwrap().to_string();
    if path.contains("/objects/0-420/") {
        return match h.listings.get(&id) {
            _ if h.down => StatusCode::BAD_GATEWAY.into_response(),
            Some(body) => Json(json!({"id": id, "properties": {"hrh_kyuujinhyou_honbun": body}}))
                .into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        };
    }
    match h.deals.get(&id) {
        _ if h.down => StatusCode::BAD_GATEWAY.into_response(),
        Some(name) => {
            Json(json!({"id": id, "properties": {"dealname": name, "dealstage": "1095387442"}}))
                .into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn hubspot(hs: Shared<Hs>) -> Arc<HubSpotClient> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().fallback(hs_any).with_state(hs);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let options = ClientOptions {
        timeout: Duration::from_secs(5),
        max_retries: 0,
        retry_base_delay: Duration::from_millis(1),
        search_min_interval: Duration::from_millis(1),
        rate_limited_min_wait: Duration::from_millis(1),
    };
    Arc::new(HubSpotClient::new("fake-key".into(), &base, options).unwrap())
}

pub(super) struct Kit {
    pub(super) audit: AuditDb,
    conn: SharedConn,
    hs: Shared<Hs>,
    pub(super) client: Arc<HubSpotClient>,
    /// 外へ出す所に届いた動作
    did: Shared<Vec<Act>>,
    answer: Shared<Out>,
}

pub(super) async fn kit() -> Kit {
    let (audit, conn) = start_sqlite_audit().await;
    let hs: Shared<Hs> = Arc::default();
    hs.lock().unwrap().deals = HashMap::from([
        (DEAL.to_string(), "【練習】架空運輸".to_string()),
        (OTHER_DEAL.to_string(), "【練習】架空倉庫".to_string()),
        (REAL_DEAL.to_string(), "架空商事".to_string()),
    ]);
    for id in [DEAL, REAL_DEAL] {
        assert!(store::add(&audit, id, BOSS).await.unwrap());
    }
    let client = hubspot(hs.clone()).await;
    let done = Out::Done {
        text: "できました".into(),
        made: "m-1".into(),
    };
    Kit {
        audit,
        conn,
        hs,
        client,
        did: Arc::default(),
        answer: Arc::new(Mutex::new(done)),
    }
}

impl Kit {
    pub(super) fn gate_of(
        &self,
        env: PracticeEnv,
        audit: Option<AuditDb>,
        hubspot: Option<Arc<HubSpotClient>>,
    ) -> Gate {
        let (did, answer) = (self.did.clone(), self.answer.clone());
        Gate::for_test(
            env,
            audit,
            hubspot,
            Arc::new(move |p: Pass| {
                let (did, answer) = (did.clone(), answer.clone());
                Box::pin(async move {
                    did.lock().unwrap().push(p.act().clone());
                    answer.lock().unwrap().clone()
                })
            }),
        )
    }

    /// 本物の外へ出す所 (out.rs) を通る門
    fn real_gate(&self, env: PracticeEnv) -> Gate {
        Gate::for_test_real(env, Some(self.audit.clone()), Some(self.client.clone()))
    }

    pub(super) fn gate(&self, env: PracticeEnv) -> Gate {
        self.gate_of(env, Some(self.audit.clone()), Some(self.client.clone()))
    }

    /// 止まって、外へは 1 つも出ず、予約も残らない
    pub(super) async fn stops(&self, gate: &Gate, deal: &str, act: Act, why: &str) {
        let r = gate.run(deal, "t", act.clone(), BOSS).await;
        let Err(Stopped(m)) = r else {
            panic!("止まらなかった: {act:?}")
        };
        assert!(m.contains(why), "{m} に「{why}」が無い");
        assert_eq!(self.did.lock().unwrap().len(), 0, "{act:?}");
        assert_eq!(self.count("flow_actions"), 0);
    }

    pub(super) fn count(&self, table: &str) -> i64 {
        let conn = self.conn.lock().unwrap();
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    pub(super) fn set(&self, key: &str, value: &str) {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO flow_settings (key, value, updated_by, updated_at) VALUES (?1, ?2, '', '') \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [key, value],
        )
        .unwrap();
    }

    pub(super) async fn log(&self) -> Vec<store::LogRow> {
        store::log(&self.audit, chrono::Utc::now()).await.unwrap()
    }
}

pub(super) fn mail(to: &[&str], cc: &[&str], bcc: &[&str]) -> Act {
    let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect();
    Act::Mail {
        from: BOSS.into(),
        to: v(to),
        cc: v(cc),
        bcc: v(bcc),
        subject: "架空の件名".into(),
        body: "架空の本文".into(),
    }
}

pub(super) fn event(host: &str, guests: &[&str]) -> Act {
    Act::Event {
        host: host.into(),
        guests: guests.iter().map(|s| s.to_string()).collect(),
        title: "架空の商談".into(),
        starts_at: "2027-01-05T14:00".into(),
        body: String::new(),
    }
}

pub(super) fn meeting(host: &str, guests: &[&str]) -> Act {
    Act::Meeting {
        host: host.into(),
        guests: guests.iter().map(|s| s.to_string()).collect(),
        topic: "架空の商談".into(),
        starts_at: "2027-01-05T14:00".into(),
        minutes: 60,
    }
}

pub(super) fn change(property: &str, to: &str) -> Act {
    Act::HubSpotWrite(vec![Change {
        property: property.into(),
        label: "担当者".into(),
        to: to.into(),
        to_text: "架空 太郎".into(),
    }])
}

pub(super) fn stage(id: &str) -> StageTo {
    StageTo {
        pipeline_id: "753186575".into(),
        stage_id: id.into(),
        label: "架空のステージ".into(),
    }
}

#[test]
fn 設定は_決まった形のほかは通さない() {
    for on in [None, Some(""), Some("0"), Some("true"), Some("on")] {
        assert!(
            !PracticeEnv::from_values(on, None, None, None, None).on,
            "{on:?}"
        );
    }
    for bad in [
        None,
        Some(""),
        Some(" , "),
        Some("a@x.jp,誤り"),
        Some("a@x.jp b@x.jp"),
        Some("@x.jp"),
    ] {
        let e = PracticeEnv::from_values(Some("1"), bad, bad, bad, bad);
        assert!(
            e.addresses.is_none() && e.hosts.is_none() && e.owners.is_none(),
            "{bad:?}"
        );
        assert!(!e.is_boss(""), "{bad:?}");
        assert_eq!(e.problems().len(), 3, "{bad:?}");
    }
    assert!(
        PracticeEnv::from_values(Some("1"), None, None, Some("501,x"), None)
            .owners
            .is_none()
    );
    assert!(penv().problems().is_empty() && penv().is_boss(BOSS) && !penv().is_boss(ADMIN));
    // 届いてよいのは + の付いた別名だけ。1 つでも本人のアドレスが混ざれば全部止まる
    for bad in [
        BOSS.to_string(),
        format!("{CUSTOMER},{BOSS}"),
        "boss@x+y.jp".into(),
    ] {
        let e = PracticeEnv::from_values(Some("1"), Some(&bad), Some(&bad), None, None);
        assert!(e.addresses.is_none(), "{bad}");
    }
    assert!(penv().hosts.is_some_and(|h| h.contains(BOSS)));
    // 値をログに出さない
    assert!(!format!("{:?}", penv()).contains('@'));
}

#[tokio::test(flavor = "multi_thread")]
async fn 全部そろったときだけ1回通り_2回目は動かさない() {
    let k = kit().await;
    let g = k.gate(penv());
    let act = mail(&[CUSTOMER], &[APPLICANT], &[]);
    let r = g
        .run(DEAL, "前日の知らせ", act.clone(), BOSS)
        .await
        .unwrap();
    assert_eq!((r.action.state, r.already), (FlowActionState::Done, false));
    assert!(r.action.result.contains("m-1"));
    let r = g
        .run(DEAL, "前日の知らせ", act.clone(), BOSS)
        .await
        .unwrap();
    assert!(r.already);
    assert_eq!(*k.did.lock().unwrap(), vec![act]);
    // 記録: 相手・内容・結果・できた物の番号
    let log = k.log().await;
    assert_eq!(log.len(), 1);
    let l = &log[0];
    assert_eq!((l.deal_id.as_str(), l.by.as_str()), (DEAL, BOSS));
    assert!(
        l.to.contains(CUSTOMER) && l.to.contains(APPLICANT),
        "{}",
        l.to
    );
    assert!(l.summary.contains("架空の件名") && l.summary.contains("架空の本文"));
    assert_eq!((l.made.as_str(), l.state), ("m-1", FlowActionState::Done));
    // 許した形は、ほかの動作も通る
    for (name, act) in [
        ("招待", event(BOSS, &[CUSTOMER])),
        ("会議", meeting(BOSS, &[])),
        ("担当", change("hubspot_owner_id", "501")),
        ("CS の担当", change("consultant", "501")),
    ] {
        let n = k.did.lock().unwrap().len();
        g.run(DEAL, name, act, BOSS).await.unwrap();
        assert_eq!(k.did.lock().unwrap().len(), n + 1);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn 断った動作も_理由つきで記録に残る() {
    let k = kit().await;
    let g = k.gate(penv());
    let act = || mail(&[STRANGER], &[], &[]);
    k.stops(&g, DEAL, act(), "許していない送り先").await;
    k.stops(&g, OTHER_DEAL, mail(&[CUSTOMER], &[], &[]), "一覧に無い")
        .await;
    g.run(DEAL, "t", mail(&[CUSTOMER], &[], &[]), BOSS)
        .await
        .unwrap();
    let log = k.log().await;
    let seen: Vec<(&str, FlowActionState, bool)> = (log.iter())
        .map(|l| (l.deal_id.as_str(), l.state, l.can_settle))
        .collect();
    use FlowActionState::{Done, Failed};
    assert_eq!(
        seen,
        vec![
            (DEAL, Done, false),
            (OTHER_DEAL, Failed, false),
            (DEAL, Failed, false)
        ]
    );
    assert!(log[2]
        .result
        .contains("動かしていません: 許していない送り先"));
    assert!(log[2].to.contains(STRANGER) && log[2].by == BOSS);
    // スイッチが切なら、何も残さない
    let off = PracticeEnv {
        on: false,
        ..penv()
    };
    k.gate(off).run(DEAL, "u", act(), BOSS).await.unwrap_err();
    assert_eq!(k.log().await.len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn 同時に押しても動くのは1回() {
    let k = kit().await;
    let g = k.gate(penv());
    let run = || g.run(DEAL, "同時", mail(&[CUSTOMER], &[], &[]), BOSS);
    futures::future::join_all([run(), run(), run(), run()]).await;
    assert_eq!(k.did.lock().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn 一覧に無い取引と_練習の印の無い名前は止まる() {
    let k = kit().await;
    let g = k.gate(penv());
    let act = || mail(&[CUSTOMER], &[], &[]);
    k.stops(&g, OTHER_DEAL, act(), "一覧に無い").await;
    k.stops(&g, REAL_DEAL, act(), "【練習】が入っていません")
        .await;
    for id in ["", "7001 ", "7001/x"] {
        k.stops(&g, id, act(), "一覧に無い").await;
    }
    // 一覧に足した後で名前が変わっても止まる (名前は毎回読む)
    k.hs.lock()
        .unwrap()
        .deals
        .insert(DEAL.into(), "架空運輸".into());
    k.stops(&g, DEAL, act(), "【練習】が入っていません").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn 許していない相手は_どの欄に入っても止まる() {
    let k = kit().await;
    let g = k.gate(penv());
    let mut acts = vec![
        mail(&[STRANGER], &[], &[]),
        mail(&[CUSTOMER, STRANGER], &[], &[]),
        mail(&[CUSTOMER], &[STRANGER], &[]),
        mail(&[CUSTOMER], &[], &[STRANGER]),
        event(BOSS, &[CUSTOMER, STRANGER]),
        meeting(BOSS, &[STRANGER]),
        // 持ち主になってよい人でも、宛先にはできない
        mail(&[BOSS], &[], &[]),
        event(BOSS, &[BOSS]),
    ];
    // 1 文字でも違えば止まる (大文字・空白・別名・名前つき・1 つの欄に 2 つ)
    let named = format!("架空 <{CUSTOMER}>");
    let two = format!("{CUSTOMER},{STRANGER}");
    for a in [
        "Boss+kokyaku@f-a-c.co.jp",
        " boss+kokyaku@f-a-c.co.jp",
        "boss+x@f-a-c.co.jp",
        "",
        &named,
        &two,
    ] {
        acts.push(mail(&[a], &[], &[]));
        acts.push(event(BOSS, &[a]));
    }
    let Act::Mail {
        to,
        cc,
        bcc,
        subject,
        body,
        ..
    } = mail(&[CUSTOMER], &[], &[])
    else {
        unreachable!()
    };
    for act in acts {
        k.stops(&g, DEAL, act, "許していない送り先").await;
    }
    // 宛先になってよいアドレスでも、持ち主・送り主にはできない
    for from in [STRANGER, CUSTOMER, ""] {
        for act in [
            event(from, &[CUSTOMER]),
            meeting(from, &[]),
            Act::Mail {
                from: from.into(),
                to: to.clone(),
                cc: cc.clone(),
                bcc: bcc.clone(),
                subject: subject.clone(),
                body: body.clone(),
            },
        ] {
            k.stops(&g, DEAL, act, "許していない持ち主・送り主").await;
        }
    }
    k.stops(&g, DEAL, mail(&[], &[CUSTOMER], &[]), "宛先が空")
        .await;
    k.stops(&g, DEAL, event(BOSS, &[]), "相手が空").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn 許していない担当_項目_ステージは止まる() {
    let k = kit().await;
    let g = k.gate(penv());
    for to in ["502", "", "501 ", "5010"] {
        k.stops(&g, DEAL, change("hubspot_owner_id", to), "許していない担当")
            .await;
    }
    // シートに出る 2 つの項目も、ほかの項目も書かない
    for p in ["bpo_51", "nitteigiri", "dealname", "dealstage", "amount"] {
        k.stops(&g, DEAL, change(p, "501"), "書いてよい項目ではありません")
            .await;
    }
    // 許した項目と混ぜても止まる
    let Act::HubSpotWrite(mut v) = change("hubspot_owner_id", "501") else {
        unreachable!()
    };
    let Act::HubSpotWrite(more) = change("amount", "501") else {
        unreachable!()
    };
    v.extend(more);
    k.stops(
        &g,
        DEAL,
        Act::HubSpotWrite(v),
        "書いてよい項目ではありません",
    )
    .await;
    k.stops(
        &g,
        DEAL,
        Act::HubSpotWrite(vec![]),
        "書いてよい項目ではありません",
    )
    .await;
    // アポ日確定・商談実施処理・A ヨミ・成約・1 次チェック待ちは、HubSpot では動かさない
    for id in [
        "1095457875",
        "1325086466",
        "52035891",
        "52017683",
        "53282375",
    ] {
        assert_eq!(stage_route("753186575", id), StageRoute::FrameOnly);
        k.stops(
            &g,
            DEAL,
            Act::HubSpotStage(stage(id)),
            "HubSpot では動かさない",
        )
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn 設定が1つでも欠けたら止まる() {
    let k = kit().await;
    let (to, host, owner) = (Some(CUSTOMER), Some(BOSS), Some("501"));
    for (on, a, h, o, why) in [
        (None, to, host, owner, "スイッチ"),
        (Some("0"), to, host, owner, "スイッチ"),
        (Some("1"), None, host, owner, "設定が足りません"),
        (Some("1"), Some("誤り"), host, owner, "設定が足りません"),
        (Some("1"), to, None, owner, "設定が足りません"),
        (Some("1"), to, Some("誤り"), owner, "設定が足りません"),
        (Some("1"), to, host, None, "設定が足りません"),
        (Some("1"), to, host, Some("x"), "設定が足りません"),
    ] {
        let g = k.gate(PracticeEnv::from_values(on, a, h, o, Some(BOSS)));
        k.stops(&g, DEAL, mail(&[CUSTOMER], &[], &[]), why).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn 読めなかったときは止まる() {
    let k = kit().await;
    let act = || mail(&[CUSTOMER], &[], &[]);
    // HubSpot が落ちている・取引が無い・鍵が無い
    k.hs.lock().unwrap().down = true;
    k.stops(&k.gate(penv()), DEAL, act(), "読めませんでした")
        .await;
    k.hs.lock().unwrap().down = false;
    let name = k.hs.lock().unwrap().deals.remove(DEAL).unwrap();
    k.stops(&k.gate(penv()), DEAL, act(), "読めませんでした")
        .await;
    k.hs.lock().unwrap().deals.insert(DEAL.into(), name);
    let no_key = k.gate_of(penv(), Some(k.audit.clone()), None);
    k.stops(&no_key, DEAL, act(), "鍵がありません").await;
    // 記録を残せない
    let no_audit = k.gate_of(penv(), None, Some(k.client.clone()));
    k.stops(&no_audit, DEAL, act(), "記録を残せない").await;
    // 一覧・止めるボタンの形が違う
    k.set("practice_stop", "こわれた値");
    k.stops(&k.gate(penv()), DEAL, act(), "止めています").await;
    k.set("practice_stop", "running");
    for bad in ["", "こわれた値", "{}"] {
        k.set("practice_deals", bad);
        k.stops(&k.gate(penv()), DEAL, act(), "一覧を読めません")
            .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn 止めるボタンの後は動かず_再開すると動く() {
    let k = kit().await;
    let g = k.gate(penv());
    store::set_stopped(&k.audit, true, BOSS).await.unwrap();
    for act in [
        mail(&[CUSTOMER], &[], &[]),
        event(BOSS, &[CUSTOMER]),
        meeting(BOSS, &[]),
        change("hubspot_owner_id", "501"),
    ] {
        k.stops(&g, DEAL, act, "止めています").await;
    }
    store::set_stopped(&k.audit, false, BOSS).await.unwrap();
    g.run(DEAL, "t", mail(&[CUSTOMER], &[], &[]), BOSS)
        .await
        .unwrap();
    assert_eq!(k.did.lock().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn 確かめた後に止めても_動かす直前に止まる() {
    let k = kit().await;
    // 記録の 1 行を入れた瞬間に「止める」が押されたことにする
    k.conn
        .lock()
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER stop_now AFTER INSERT ON flow_practice_log BEGIN \
             INSERT INTO flow_settings (key, value, updated_by, updated_at) VALUES ('practice_stop','stopped','',''); END;",
        )
        .unwrap();
    let g = k.gate(penv());
    let r = g
        .run(DEAL, "t", mail(&[CUSTOMER], &[], &[]), BOSS)
        .await
        .unwrap();
    assert_eq!(r.action.state, FlowActionState::Failed);
    assert!(r.action.result.contains("止めています"));
    assert_eq!(k.did.lock().unwrap().len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn 分からないは自動でやり直さず_できなかったはもう一度押せる() {
    let k = kit().await;
    let g = k.gate(penv());
    let run = |n: &'static str| g.run(DEAL, n, mail(&[CUSTOMER], &[], &[]), BOSS);
    *k.answer.lock().unwrap() = Out::Unknown("時間切れ".into());
    assert_eq!(
        run("a").await.unwrap().action.state,
        FlowActionState::Unknown
    );
    assert!(run("a").await.unwrap().already);
    assert_eq!(k.did.lock().unwrap().len(), 1);
    assert!(k.log().await[0].can_settle);
    *k.answer.lock().unwrap() = Out::Failed("断られた".into());
    assert_eq!(
        run("b").await.unwrap().action.state,
        FlowActionState::Failed
    );
    *k.answer.lock().unwrap() = Out::Done {
        text: "できました".into(),
        made: String::new(),
    };
    assert_eq!(run("b").await.unwrap().action.state, FlowActionState::Done);
    assert_eq!(k.did.lock().unwrap().len(), 3);
    // 記録は 1 回ごとに 1 行。前の行は「できなかった」のまま
    let log = k.log().await;
    let b: Vec<_> = (log.iter().filter(|l| l.draft_id == "b"))
        .map(|l| (l.state, l.result.as_str()))
        .collect();
    assert_eq!(
        b,
        [
            (FlowActionState::Done, "できました"),
            (FlowActionState::Failed, "断られた")
        ]
    );
}

// ---------------------------------------------------------------------------
// 画面の API
// ---------------------------------------------------------------------------

async fn inject(session: Session, Json(v): Json<Value>) -> StatusCode {
    let email = v["email"].as_str().unwrap();
    for (k, v) in [
        (crate::auth::SESSION_USER_KEY, email),
        (
            crate::auth::SESSION_LOGIN_METHOD_KEY,
            crate::auth::LOGIN_METHOD_GOOGLE_OIDC,
        ),
    ] {
        session.insert(k, v).await.unwrap();
    }
    StatusCode::NO_CONTENT
}

fn state_of(k: &Kit) -> Arc<crate::AppState> {
    let mut state = crate::handlers::admin::contract_tests::test_state(Some(k.audit.clone()));
    Arc::get_mut(&mut state).unwrap().hubspot = Some(k.client.clone());
    state
}

pub(super) fn app(k: &Kit, env: fn() -> PracticeEnv) -> Router {
    let access = CrmAccess::from_list("")
        .with_test_role(BOSS, CrmRole::Admin)
        .with_test_role(ADMIN, CrmRole::Admin)
        .with_test_role(STRANGER, CrmRole::Consultant);
    Router::new()
        .merge(super::routes::router_with(access, env, Arc::default()))
        .route("/__test/session", routing::post(inject))
        .with_state(state_of(k))
        .layer(SessionManagerLayer::new(MemoryStore::default()))
}

pub(super) async fn send(
    app: &Router,
    method: &str,
    path: &str,
    cookie: &str,
    csrf: bool,
    body: Value,
) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(method)
        .uri(format!("/api/flow/practice{path}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookie);
    if csrf {
        b = b.header("x-requested-with", "fetch");
    }
    let req = b.body(Body::from(body.to_string())).unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

pub(super) async fn login(app: &Router, email: &str) -> String {
    let req = Request::post("/__test/session")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "email": email }).to_string()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let c = resp.headers()[header::SET_COOKIE].to_str().unwrap();
    c.split(';').next().unwrap().to_string()
}

const WRITES: [(&str, &str); 16] = [
    ("PUT", "/clock"),
    ("POST", "/handover"),
    ("POST", "/tasks/done"),
    ("POST", "/deals"),
    ("POST", "/deals/remove"),
    ("POST", "/make"),
    ("PUT", "/stop"),
    ("POST", "/settle"),
    ("POST", "/recordings"),
    ("POST", "/recordings/words"),
    ("POST", "/recordings/read"),
    ("POST", "/recordings/ok"),
    ("POST", "/recordings/make"),
    ("POST", "/recordings/note"),
    ("POST", "/recordings/clear"),
    ("POST", "/recordings/forget"),
];

#[tokio::test(flavor = "multi_thread")]
async fn 画面はオーナーだけ() {
    let k = kit().await;
    let app = app(&k, penv);
    let body = json!({"deal_id": OTHER_DEAL, "kind": "delivery", "stopped": true, "drafter": "practice_mail", "draft_id": "a", "done": true});
    for who in [ADMIN, STRANGER] {
        let c = login(&app, who).await;
        let (s, v) = send(&app, "GET", "", &c, false, Value::Null).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{who}");
        assert!(v.get("deals").is_none() && v.get("log").is_none());
        for p in [
            "/recordings?deal_id=7001",
            "/recordings/text?deal_id=7001&part=deal",
        ] {
            let (s, _) = send(&app, "GET", p, &c, false, Value::Null).await;
            assert_eq!(s, StatusCode::FORBIDDEN, "{who} {p}");
        }
        for (m, p) in WRITES {
            let (s, _) = send(&app, m, p, &c, true, body.clone()).await;
            assert_eq!(s, StatusCode::FORBIDDEN, "{who} {p}");
        }
    }
    let (s, _) = send(&app, "GET", "", "", false, Value::Null).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // CSRF の確かめ
    let c = login(&app, BOSS).await;
    for (m, p) in WRITES {
        let (s, v) = send(&app, m, p, &c, false, body.clone()).await;
        assert_eq!((s, &v["code"]), (StatusCode::FORBIDDEN, &json!("csrf")));
    }
    let s = store::load(&k.audit).await.unwrap();
    assert!(!s.stopped && s.deals.len() == 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn 足す_外す_止める_結果を入れる() {
    let k = kit().await;
    let app = app(&k, penv);
    let c = login(&app, BOSS).await;
    let (s, v) = send(&app, "GET", "", &c, false, Value::Null).await;
    assert_eq!((s, &v["ready"]), (StatusCode::OK, &json!(true)), "{v}");
    assert_eq!(v["deals"][0]["name"], "【練習】架空運輸");
    // 名前に【練習】が無い取引は、動かせない理由を出す
    assert!(v["deals"][1]["blocked"]
        .as_str()
        .unwrap()
        .contains("【練習】"));
    let (_, v) = send(
        &app,
        "POST",
        "/deals/remove",
        &c,
        true,
        json!({"deal_id": REAL_DEAL}),
    )
    .await;
    assert_eq!(v["deals"].as_array().unwrap().len(), 1);
    // 【練習】の無い取引・読めない取引は足せない
    for id in [REAL_DEAL, "9999", "abc", ""] {
        let (s, _) = send(&app, "POST", "/deals", &c, true, json!({ "deal_id": id })).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{id}");
    }
    let (_, v) = send(
        &app,
        "POST",
        "/deals",
        &c,
        true,
        json!({"deal_id": OTHER_DEAL}),
    )
    .await;
    assert_eq!(v["deals"].as_array().unwrap().len(), 2);
    let (_, v) = send(&app, "PUT", "/stop", &c, true, json!({"stopped": true})).await;
    assert_eq!((&v["stopped"], &v["ready"]), (&json!(true), &json!(false)));
    assert_eq!(v["stop_by"], BOSS);
    send(&app, "PUT", "/stop", &c, true, json!({"stopped": false})).await;

    // 「分からない」に、確かめた結果と番号を入れる
    *k.answer.lock().unwrap() = Out::Unknown("時間切れ".into());
    (k.gate(penv())
        .run(DEAL, "会議@2027-01-05T14:00", meeting(BOSS, &[]), BOSS))
    .await
    .unwrap();
    let (_, v) = send(&app, "GET", "", &c, false, Value::Null).await;
    let l = &v["log"][0];
    assert_eq!(
        (&l["state"], &l["can_settle"]),
        (&json!("unknown"), &json!(true))
    );
    let mut body = json!({"deal_id": DEAL, "drafter": l["drafter"], "draft_id": l["draft_id"], "done": true, "result": "作られていた", "made": "m-9"});
    // 会議は、次の段で使う参加の URL が要る
    let (s, _) = send(&app, "POST", "/settle", &c, true, body.clone()).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    body["made"] = json!("https://zoom.example/j/9");
    let (s, v) = send(&app, "POST", "/settle", &c, true, body.clone()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let l = &v["log"][0];
    assert_eq!(
        (&l["state"], &l["made"]),
        (&json!("done"), &json!("https://zoom.example/j/9"))
    );
    assert_eq!(l["can_settle"], false);
    let (s, _) = send(&app, "POST", "/settle", &c, true, body.clone()).await;
    assert_eq!(s, StatusCode::CONFLICT, "2 回は入れられない");
    // ほかの下書きの記録は、この口から変えられない
    body["drafter"] = json!("apo_handover");
    let (s, _) = send(&app, "POST", "/settle", &c, true, body).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn スイッチが切なら_足せず_何も読まない() {
    let k = kit().await;
    let app = app(&k, || {
        PracticeEnv::from_values(None, None, None, None, Some(BOSS))
    });
    let c = login(&app, BOSS).await;
    let (_, v) = send(&app, "GET", "", &c, false, Value::Null).await;
    assert_eq!((&v["on"], &v["ready"]), (&json!(false), &json!(false)));
    assert_eq!(v["problems"].as_array().unwrap().len(), 4);
    let (s, _) = send(
        &app,
        "POST",
        "/deals",
        &c,
        true,
        json!({"deal_id": OTHER_DEAL}),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    // ほかの処理: 一覧が壊れていても、切なら今までどおり通る
    k.set("practice_deals", "こわれた値");
    let off = PracticeEnv::default();
    assert!(refuse_other_ways(&off, &k.audit, &[DEAL]).await.is_ok());
    assert!(refuse_other_ways(&penv(), &k.audit, &[DEAL]).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn 練習の取引は_ほかのボタンから送れない() {
    let k = kit().await;
    assert!(refuse_other_ways(&penv(), &k.audit, &[DEAL]).await.is_err());
    assert!(refuse_other_ways(&penv(), &k.audit, &[OTHER_DEAL])
        .await
        .is_ok());
}

// ---------------------------------------------------------------------------
// 枠の中だけで進める
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn 枠の中で進めても_hubspot_には書かず_値は重ねて見える() {
    let k = kit().await;
    let g = Gate::with_env(&state_of(&k), penv());
    let act = |id: &str| Act::Frame {
        applicant: None,
        stage: Some(stage(id)),
        values: BTreeMap::from([("bpo_16".to_string(), Some("架空のメモ".to_string()))]),
    };
    let r = g.run(DEAL, "op-1", act("1095457875"), BOSS).await.unwrap();
    assert_eq!(r.action.state, FlowActionState::Done, "{r:?}");
    assert_eq!(k.hs.lock().unwrap().writes, 0);
    let s = store::load(&k.audit).await.unwrap();
    let d = s.deals.iter().find(|d| d.id == DEAL).unwrap();
    assert_eq!(d.stage_label, "架空のステージ");
    let mut p = BTreeMap::from(
        [
            "dealstage",
            "bpo_16",
            "amount",
            "hs_v2_date_entered_1095457875",
        ]
        .map(|k| (k.to_string(), Some("元".to_string()))),
    );
    d.overlay(&mut p);
    assert_eq!(p["dealstage"].as_deref(), Some("1095457875"));
    assert_eq!(p["bpo_16"].as_deref(), Some("架空のメモ"));
    assert_eq!(p["amount"].as_deref(), Some("元"));
    assert_ne!(p["hs_v2_date_entered_1095457875"].as_deref(), Some("元"));
    assert!(!p.contains_key("pipeline"), "読んでいない項目は足さない");
    // ほかの動作は、作るまで「できなかった」で終わる
    let r = (g.run(DEAL, "x", event(BOSS, &[CUSTOMER]), BOSS))
        .await
        .unwrap();
    assert_eq!(r.action.state, FlowActionState::Failed);
}

// ---------------------------------------------------------------------------
// メールを 1 通だけ送る (偽の Gmail)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Gm {
    /// 署名。None は読めない
    signature: Option<String>,
    /// 送信への答え
    status: u16,
    /// 送信済みに出るか
    listed: bool,
    sent: Vec<String>,
}

async fn gm_any(State(g): State<Shared<Gm>>, req: Request<Body>) -> Response {
    let path = req.uri().path().to_string();
    let bytes = to_bytes(req.into_body(), 1 << 20).await.unwrap();
    let mut g = g.lock().unwrap();
    match path.as_str() {
        "/token" => Json(json!({"access_token": "access-test"})).into_response(),
        "/gmail/users/me/settings/sendAs/boss%40f-a-c.co.jp" => match &g.signature {
            Some(s) => Json(json!({ "signature": s })).into_response(),
            None => StatusCode::FORBIDDEN.into_response(),
        },
        "/gmail/users/me/messages/send" => {
            let v: Value = serde_json::from_slice(&bytes).unwrap();
            g.sent.push(v["raw"].as_str().unwrap().into());
            (
                StatusCode::from_u16(g.status).unwrap(),
                Json(json!({"id": "gm-1", "threadId": "t-1"})),
            )
                .into_response()
        }
        "/gmail/users/me/messages" if g.listed => {
            Json(json!({"messages": [{"id": "gm-1", "threadId": "t-1"}]})).into_response()
        }
        "/gmail/users/me/messages" => Json(json!({})).into_response(),
        _ => panic!("{path}"),
    }
}

async fn gmail_gate(k: &Kit, gm: Shared<Gm>, granted: bool) -> Gate {
    use crate::crm::email::{grants, EmailConfig, EmailService, SCOPES};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().fallback(gm_any).with_state(gm);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    if granted {
        let enc = grants::encrypt(&[7; 32], BOSS, "refresh-test").unwrap();
        crate::crm::pending::blocking(&k.audit, move |t| {
            grants::save(t, BOSS, &enc, &SCOPES.join(" "))
        })
        .await
        .unwrap()
        .unwrap();
    }
    let svc = move || {
        EmailService::new(EmailConfig {
            key: [7; 32],
            google: crate::config::GoogleOidcConfig {
                client_id: "c".into(),
                client_secret: "s".into(),
                redirect_url: String::new(),
                hosted_domain: String::new(),
            },
            redirect_url: String::new(),
            base_url: String::new(),
            authorization_url: String::new(),
            token_url: format!("{base}/token"),
            revoke_url: String::new(),
            gmail_url: format!("{base}/gmail"),
        })
    };
    let audit = k.audit.clone();
    Gate::for_test(
        penv(),
        Some(k.audit.clone()),
        Some(k.client.clone()),
        Arc::new(move |p: Pass| {
            let (audit, svc) = (audit.clone(), svc());
            Box::pin(async move { super::out::mail(&p, Some(audit), Some(svc)).await })
        }),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn メールは署名つきで1通だけ送る() {
    use super::mail::{send, Errand, Letter};
    use base64::{engine::general_purpose as b64, Engine};
    let k = kit().await;
    let gm = Arc::new(Mutex::new(Gm {
        signature: Some("<b>架空の署名</b>".into()),
        status: 200,
        ..Default::default()
    }));
    let g = gmail_gate(&k, gm.clone(), true).await;
    let at = |d| {
        chrono::NaiveDate::from_ymd_opt(2027, 1, d)
            .unwrap()
            .and_hms_opt(14, 0, 0)
            .unwrap()
    };
    let letter = Letter {
        from: BOSS.into(),
        to: CUSTOMER.into(),
        subject: "架空の件名".into(),
        body: "架空 <様>\nURL：https://example.invalid/j/1?a=1&b=2。\n以上".into(),
    };
    let r = send(&g, DEAL, &Errand::Invite(at(5)), letter.clone(), BOSS).await;
    let a = r.unwrap().action;
    assert_eq!(a.state, FlowActionState::Done, "{a:?}");
    assert!(a.result.contains("gm-1"));
    let raw = b64::URL_SAFE_NO_PAD
        .decode(&gm.lock().unwrap().sent[0])
        .unwrap();
    let raw = String::from_utf8(raw).unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap();
    assert!(head.contains(&format!(
        "From: {BOSS}\r\nTo: {CUSTOMER}\r\nSubject: =?UTF-8?B?"
    )));
    let html = b64::STANDARD.decode(body.replace("\r\n", "")).unwrap();
    assert_eq!(
        String::from_utf8(html).unwrap(),
        "<div>架空 &lt;様&gt;<br>\nURL：<a href=\"https://example.invalid/j/1?a=1&amp;b=2\">\
         https://example.invalid/j/1?a=1&amp;b=2</a>。<br>\n以上</div><br><div><b>架空の署名</b></div>"
    );
    // 同じ用件は送らず、別の用件・別の日時は送る
    let again = send(&g, DEAL, &Errand::Invite(at(5)), letter.clone(), BOSS).await;
    assert!(again.unwrap().already);
    assert_eq!(gm.lock().unwrap().sent.len(), 1);
    for (n, e) in [
        (2, Errand::Invite(at(6))),
        (3, Errand::DayBefore(at(5))),
        (4, Errand::Assigned),
        (5, Errand::Applied("1".into())),
        (6, Errand::Applied("2".into())),
        (7, Errand::FirstMtg(at(5))),
    ] {
        send(&g, DEAL, &e, letter.clone(), BOSS).await.unwrap();
        assert_eq!(gm.lock().unwrap().sent.len(), n, "{e:?}");
    }
    for (subject, body) in [("", "b"), ("s", " "), ("s\r\nBcc: x@x.jp", "b")] {
        let l = Letter {
            subject: subject.into(),
            body: body.into(),
            ..letter.clone()
        };
        let r = send(&g, DEAL, &Errand::Invite(at(7)), l, BOSS).await;
        assert!(r.unwrap_err().0.contains("件名か本文"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn 送れないとき_分からないときは送り直さない() {
    let k = kit().await;
    let gm: Shared<Gm> = Arc::default();
    let act = || mail(&[CUSTOMER], &[], &[]);
    // 許可が無い・署名が読めない・署名が空: 送っていない
    let g = gmail_gate(&k, gm.clone(), false).await;
    let a = g.run(DEAL, "a", act(), BOSS).await.unwrap().action;
    assert_eq!(a.state, FlowActionState::Failed);
    assert!(a.result.contains("許可"), "{a:?}");
    let g = gmail_gate(&k, gm.clone(), true).await;
    for (sig, why) in [(None, "読めません"), (Some(" "), "署名がありません")] {
        gm.lock().unwrap().signature = sig.map(String::from);
        let a = g.run(DEAL, "a", act(), BOSS).await.unwrap().action;
        assert_eq!(a.state, FlowActionState::Failed);
        assert!(a.result.contains(why), "{a:?}");
    }
    assert!(gm.lock().unwrap().sent.is_empty());
    // 断られた (4xx) は送っていない
    gm.lock().unwrap().signature = Some("架空の署名".into());
    gm.lock().unwrap().status = 403;
    let a = g.run(DEAL, "a", act(), BOSS).await.unwrap().action;
    assert_eq!(a.state, FlowActionState::Failed);
    // 5xx は分からない。もう一度呼んでも送らない
    gm.lock().unwrap().status = 500;
    let a = g.run(DEAL, "a", act(), BOSS).await.unwrap().action;
    assert_eq!(a.state, FlowActionState::Unknown);
    assert!(g.run(DEAL, "a", act(), BOSS).await.unwrap().already);
    assert_eq!(gm.lock().unwrap().sent.len(), 2);
    // 送信済みにあれば、送れたと分かる
    gm.lock().unwrap().listed = true;
    let a = g.run(DEAL, "b", act(), BOSS).await.unwrap().action;
    assert_eq!(a.state, FlowActionState::Done);
}

// ---------------------------------------------------------------------------
// 門を通らずに外へ出す道が無いこと (ソースを調べる)
// ---------------------------------------------------------------------------

/// 試験を除いた Rust のソース (`#[cfg(test)]` の付いた `mod tests` から後ろは見ない)
fn sources(dir: &Path, out: &mut Vec<(String, String)>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p: PathBuf = e.unwrap().path();
        let name = p.file_name().unwrap().to_str().unwrap().to_string();
        if p.is_dir() {
            sources(&p, out);
        } else if name.ends_with(".rs") && !name.ends_with("tests.rs") {
            let text = std::fs::read_to_string(&p).unwrap();
            let body = text.split("#[cfg(test)]\nmod tests {").next().unwrap();
            // 説明の行は見ない
            let code: Vec<&str> = (body.lines())
                .filter(|l| !l.trim_start().starts_with("//"))
                .collect();
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
            let rel = p.strip_prefix(&root).unwrap().to_str().unwrap();
            out.push((rel.replace('\\', "/"), code.join("\n")));
        }
    }
}

/// 外へ送る・書く呼び出しの形
const OUTWARD: &[&str] = &[
    ".post(",
    ".put(",
    ".patch(",
    ".delete(",
    "patch_deal",
    "patch_object",
    "patch_call",
    "create_object",
    "create_deal",
    "create_note",
    "create_email",
    "associate_email",
    "chat_post",
    "send_raw",
    "send_once",
    "send_gmail",
    "create_meeting",
];

#[test]
fn 門を通らずに外へ出す道が無い() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/flow");
    let mut files = Vec::new();
    sources(&root, &mut files);
    for (name, _) in &mut files {
        *name = name.trim_start_matches("flow/").to_string();
    }
    assert!(files.len() > 50, "{}", files.len());
    let hits = |code: &str| -> usize {
        let code = code.replace("routing::", "");
        OUTWARD.iter().map(|w| code.matches(w).count()).sum()
    };
    let mut outward: Vec<(&str, usize)> = Vec::new();
    for (name, code) in &files {
        if let Some(practice) = name.strip_prefix("practice/") {
            // 練習の枠で外へ出してよいのは out.rs だけ
            if practice != "out.rs" {
                assert_eq!(hits(code), 0, "{name}");
                assert!(!code.contains("reqwest::"), "{name}");
            }
            // 通った印を作るのも、外へ出す所を呼ぶのも、門だけ
            if practice != "gate.rs" {
                assert!(!code.contains("Pass {"), "{name}");
                assert!(!code.contains("out::"), "{name}");
            }
        } else {
            // 枠の外からは、中身の関数を呼べない
            assert!(!code.contains("practice::out"), "{name}");
            if hits(code) > 0 {
                outward.push((name, hits(code)));
            }
        }
    }
    outward.sort_unstable();
    // ここに足すときは、練習の取引がそこを通らないこと (`refuse_other_ways` か門) を確かめる
    assert_eq!(outward, KNOWN_OUTWARD, "外へ出す所が増えています");
    let gate = &files
        .iter()
        .find(|(n, _)| n == "practice/gate.rs")
        .unwrap()
        .1;
    assert_eq!(gate.matches("out::perform(").count(), 1);
    assert_eq!(gate.matches("= Pass {").count(), 1);
    assert_eq!(gate.matches("(me.hands)(pass)").count(), 1);
    // 送るボタンは、実行の前に練習の取引を断る
    let act = &files
        .iter()
        .find(|(n, _)| n == "drafts/routes.rs")
        .unwrap()
        .1;
    let refuse = act.find("refuse_other_ways(").unwrap();
    assert!(refuse < act.find("actions::once(").unwrap());
}

/// 練習の枠より前からある、外へ出す所と、その呼び出しの数
const KNOWN_OUTWARD: &[(&str, usize)] = &[
    // 社内の Slack へのまとめ (HubSpot のアポ日確定を読む。練習の取引は HubSpot ではそこに入らない)
    ("drafts/premeeting_morning.rs", 2),
    // CRM の書き込みの経路 (練習の取引は枠の記録に回る)
    ("drafts/routes.rs", 1),
    // 申込書を読む鍵の取得
    ("order/cloudsign.rs", 1),
    // 画面の口の登録 (`.put(`)
    ("routes.rs", 1),
    ("units.rs", 1),
    // 鍵の取得と、会議の作成 (「やること」のボタンからだけ。押す前に練習の取引を断る)
    ("zoom_meeting.rs", 2),
];

/// 顧客・社員・HubSpot へ出る呼び出しの形 (`src/flow` の外も見る)
const OUTWARD_ANYWHERE: &[&str] = &[
    "raw_once_with(",
    ".patch_object(",
    ".patch_deal_own(",
    ".patch_call(",
    ".patch_listing",
    ".create_email(",
    ".create_note(",
    ".create_rikurozi_listing(",
    ".associate_email(",
    ".associate_listing_deal(",
    ".send_gmail(",
    ".send_once(",
    "/messages/send",
    "chat.postMessage",
    "conversations.open",
    "https://hooks.slack.com",
    "calendar/v3",
];

#[test]
fn flow_の外で外へ出す所が増えていない() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&root, &mut files);
    let text = |name: &str| &files.iter().find(|(n, _)| n == name).unwrap().1;
    let mut found: Vec<(&str, usize)> = (files.iter())
        .filter(|(n, _)| !n.starts_with("flow/"))
        .map(|(n, c)| {
            let all = OUTWARD_ANYWHERE.iter().map(|w| c.matches(w).count());
            (n.as_str(), all.sum())
        })
        .filter(|(_, n)| *n > 0)
        .collect();
    found.sort_unstable();
    let known: Vec<(&str, usize)> = KNOWN_ANYWHERE.iter().map(|(n, c, _)| (*n, *c)).collect();
    // ここに足すときは、練習の取引がそこを通るかを確かめ、通るなら門か枠に回す
    assert_eq!(found, known, "外へ出す所が増えています");
    // CRM のメール: Gmail の許可を読む前と、送る直前に門を見る
    let mail = text("crm/email/routes.rs");
    let at = |w: &str| mail.find(w).unwrap();
    assert!(at("practice_check().await") < at("service.refresh_token("));
    assert!(mail.rfind("practice_check().await").unwrap() < at(".send_gmail("));
    assert!(at("is_marked(") < at(".send_gmail("));
    // メールの再送: HubSpot に記録する前に門を見る
    let m = text("crm/email/mod.rs");
    let again = &m[m.find("fn process_pending(").unwrap()..];
    assert!(again.find("mail_record_waits(").unwrap() < again.find(" record(audit").unwrap());
    // CRM の保存: 台帳に積む前に枠へ回し、送る前の確かめで名前の印を見る
    let w = text("crm/write.rs");
    let run = &w[w.find("async fn run_patch(").unwrap()..];
    assert!(run.find("practice::crm::frame(").unwrap() < run.find("pending::insert_op(").unwrap());
    let prepare = &w[w.find("pub async fn prepare_owned(").unwrap()..];
    assert!(prepare.find("is_marked(").unwrap() < prepare.find("async fn send(").unwrap());
}

/// (ファイル, 呼び出しの数, 練習の取引が通るか)
const KNOWN_ANYWHERE: &[(&str, usize, &str)] = &[
    (
        "crm/apo_judge/worker.rs",
        1,
        "アポの判定を取引に書く。練習の取引は HubSpot ではアポ日確定に入らないので通らない",
    ),
    (
        "crm/applicant_calendar/google.rs",
        1,
        "応募の日付を社内のカレンダーへ。招待メールは送らない。練習の応募に日付を入れると載る",
    ),
    (
        "crm/email/gmail.rs",
        3,
        "Gmail を送る部品。CRM からは routes.rs、練習の枠からは out.rs、もう 1 つは顧客画面の確認コード (取引は通らない)",
    ),
    (
        "crm/email/mod.rs",
        3,
        "送ったメールの記録。process_pending が門を見る",
    ),
    (
        "crm/email/replies.rs",
        3,
        "HR_HR から送ったメールへの返信を、その取引に記録する。練習の取引も通る (送信はしない)",
    ),
    ("crm/email/routes.rs", 1, "CRM のメール。送る直前に門を見る"),
    (
        "crm/talk_review/hs_store.rs",
        3,
        "通話の文字起こしとアポのランク。練習の取引に電話すれば通る (送信はしない)",
    ),
    (
        "crm/talk_review/progress.rs",
        1,
        "社内の Slack。件数だけで、取引は通らない",
    ),
    (
        "crm/talk_review/slack.rs",
        1,
        "社内の Slack。アポ日確定に入った取引だけなので、練習の取引は通らない",
    ),
    ("crm/talk_review/slack_bot.rs", 1, "同上"),
    (
        "crm/write.rs",
        1,
        "CRM の保存。練習の取引は枠へ回し、名前に印があれば断る",
    ),
    (
        "deal_note/worker.rs",
        1,
        "録画からの商談メモ。練習の商談を録画すれば通る (社内の記録だけ)",
    ),
    (
        "handlers/job_copy_live/competitor_record.rs",
        1,
        "求人票だけに書く",
    ),
    ("handlers/job_copy_live/drafts.rs", 1, "求人票だけに書く"),
    (
        "handlers/job_copy_live/indeed_title.rs",
        1,
        "求人票だけに書く",
    ),
    (
        "handlers/job_copy_live/rikurozi_listing.rs",
        3,
        "求人票を作って取引に結ぶ。人が押したときだけ",
    ),
    (
        "hubspot/client.rs",
        10,
        "HubSpot を呼ぶ部品（取引を作る 1 つは、練習の枠の out.rs だけが使う）。上と下の所だけが使う",
    ),
    (
        "hubspot/consultant_webhook.rs",
        1,
        "担当コンサルを求人と応募へ写す。練習の取引も通る (送信はしない)",
    ),
];

// ---------------------------------------------------------------------------
// HRハッカーに入れる CSV (練習の店舗・1 行・非公開)
// ---------------------------------------------------------------------------

const STORE: &str = "store-practice";
const LISTING: &str = "8001";
/// 練習の取引に結び付いていない求人
const OTHER_LISTING: &str = "8002";

fn csv_env() -> PracticeEnv {
    penv().with_hrhacker_store(Some(STORE))
}

/// 架空の原稿 (求人id・店舗id・公開は、わざと本物らしい値にしておく)
fn manuscript() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("求人id".to_string(), "123456".to_string()),
        ("店舗id".to_string(), "store-customer".to_string()),
        ("公開".to_string(), "公開".to_string()),
        ("公開開始日時".to_string(), "2027-01-05 09:00".to_string()),
        ("案件名".to_string(), "架空の倉庫スタッフ".to_string()),
        ("仕事内容".to_string(), "架空の仕事\n2 行目".to_string()),
    ])
}

fn csv_act(listing: &str) -> Act {
    Act::HrhackerCsv {
        listing_id: listing.into(),
        csv: super::hrhacker::build(&manuscript(), STORE).unwrap(),
    }
}

async fn csv_kit() -> Kit {
    let k = kit().await;
    {
        let mut h = k.hs.lock().unwrap();
        h.links.insert(LISTING.into(), vec![DEAL.into()]);
        h.links
            .insert(OTHER_LISTING.into(), vec![OTHER_DEAL.into()]);
        h.listings.insert(
            LISTING.into(),
            crate::job_gen::drafts::compose_body(&manuscript()),
        );
    }
    k.ok(LISTING);
    k
}

impl Kit {
    /// 掲載前の確認で OK を入れた記録
    fn ok(&self, listing: &str) {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO flow_records (deal_id, kind, sub_id, value, by_email, at) VALUES (?1, ?2, ?3, '2027-01-05', ?4, '2027-01-05T00:00:00Z')",
            [DEAL, crate::flow::records::PREPUBLISH_OK, listing, BOSS],
        )
        .unwrap();
    }
}

#[tokio::test]
async fn csv_は練習の取引に結び付いた求人だけ_門を通して作る() {
    let k = csv_kit().await;
    let g = k.gate(csv_env());
    let r = g.run(DEAL, "t", csv_act(LISTING), BOSS).await.unwrap();
    assert_eq!(r.action.state, FlowActionState::Done);
    let did = k.did.lock().unwrap().clone();
    let [Act::HrhackerCsv { listing_id, csv }] = did.as_slice() else {
        panic!("{did:?}")
    };
    assert_eq!(listing_id, LISTING);
    assert!(super::hrhacker::check(csv, STORE, &Default::default()).is_ok());
    // HubSpot へは 1 回も書かない
    assert_eq!(k.hs.lock().unwrap().writes, 0);
}

#[tokio::test]
async fn csv_は_結び付いていない求人_一覧に無い取引_店舗の設定なしでは作らない() {
    let k = csv_kit().await;
    k.stops(
        &k.gate(csv_env()),
        DEAL,
        csv_act(OTHER_LISTING),
        "結び付いていません",
    )
    .await;
    k.stops(
        &k.gate(csv_env()),
        OTHER_DEAL,
        csv_act(OTHER_LISTING),
        "一覧に無い",
    )
    .await;
    k.stops(&k.gate(csv_env()), REAL_DEAL, csv_act(LISTING), "【練習】")
        .await;
    k.stops(
        &k.gate(penv()),
        DEAL,
        csv_act(LISTING),
        "FLOW_PRACTICE_HRHACKER_STORE",
    )
    .await;
    // 店舗を別の番号にした CSV は、門が読み直して止める
    let other = Act::HrhackerCsv {
        listing_id: LISTING.into(),
        csv: super::hrhacker::build(&manuscript(), "store-other").unwrap(),
    };
    k.stops(&k.gate(csv_env()), DEAL, other, "練習の店舗ではありません")
        .await;
    // 本物の顧客の取引にも付いた求人は、その顧客の原稿なので通さない
    k.hs.lock()
        .unwrap()
        .links
        .insert(LISTING.into(), vec![DEAL.into(), "7999".into()]);
    k.stops(
        &k.gate(csv_env()),
        DEAL,
        csv_act(LISTING),
        "練習でない取引にも",
    )
    .await;
    k.hs.lock()
        .unwrap()
        .links
        .insert(LISTING.into(), vec![DEAL.into()]);
    k.hs.lock().unwrap().down = true;
    k.stops(
        &k.gate(csv_env()),
        DEAL,
        csv_act(LISTING),
        "読めませんでした",
    )
    .await;
}

#[tokio::test]
async fn csv_は_4_つの確かめのどれが外れても門を通らない() {
    let k = csv_kit().await;
    let built = super::hrhacker::build(&manuscript(), STORE).unwrap();
    let good = encoding_rs::SHIFT_JIS.decode(&built).0.into_owned();
    let (header, row) = good.split_once("\r\n").unwrap();
    let sjis = |t: &str| encoding_rs::SHIFT_JIS.encode(t).0.into_owned();
    let bad = [
        (format!("{header}\r\n{row}{row}"), "1 つではありません"),
        (format!("{header}\r\n"), "1 つではありません"),
        (
            good.replacen("\"\",\"store-practice\"", "\"9\",\"store-practice\"", 1),
            "求人id",
        ),
        (good.replace("\"非公開\"", "\"公開\""), "非公開"),
    ];
    for (csv, why) in bad {
        let act = Act::HrhackerCsv {
            listing_id: LISTING.into(),
            csv: sjis(&csv),
        };
        k.stops(&k.gate(csv_env()), DEAL, act, why).await;
    }
}

/// CSV を作った後に元の顧客の言葉を足したら、その CSV は渡さず、作り直しもしない
#[tokio::test]
async fn 作った後に足した元の顧客の言葉が入った_csv_は渡さない() {
    use super::recording::{edit_words, save_borrow, Borrow};
    let k = csv_kit().await;
    let g = k.real_gate(csv_env());
    let borrow = Borrow {
        source_deal: "7999".into(),
        company: "架空運輸".into(),
        recs: BTreeMap::new(),
        words: vec![],
        short: vec![],
        notes: vec![],
    };
    save_borrow(&k.audit, DEAL, borrow, BOSS).await.unwrap();
    let r = g.run(DEAL, "t", csv_act(LISTING), BOSS).await.unwrap();
    assert_eq!(r.action.state, FlowActionState::Done);
    assert!(g.hand_hrhacker_csv(DEAL, LISTING).await.is_ok());
    edit_words(&k.audit, DEAL, Some(("倉庫スタッフ", "")), None, BOSS)
        .await
        .unwrap();
    let why = g.hand_hrhacker_csv(DEAL, LISTING).await.unwrap_err().0;
    assert!(why.contains("元の顧客の言葉"), "{why}");
    let again = g.run(DEAL, "t2", csv_act(LISTING), BOSS).await;
    assert!(again.unwrap_err().0.contains("元の顧客の言葉"));
}

#[tokio::test]
async fn 作った_csv_は_渡す前にも門と_4_つの確かめを通す() {
    let k = csv_kit().await;
    let g = k.gate(csv_env());
    let csv = super::hrhacker::build(&manuscript(), STORE).unwrap();
    let got = g.hand_hrhacker_csv(DEAL, LISTING).await;
    assert!(got.unwrap_err().0.contains("まだ作っていません"));
    store::save_hrhacker_csv(&k.audit, DEAL, LISTING, &csv, BOSS)
        .await
        .unwrap();
    assert_eq!(g.hand_hrhacker_csv(DEAL, LISTING).await.unwrap(), csv);
    // 店舗の設定を変えた後・止めた後は渡さない
    let moved = k.gate(penv().with_hrhacker_store(Some("store-other")));
    assert!(moved
        .hand_hrhacker_csv(DEAL, LISTING)
        .await
        .unwrap_err()
        .0
        .contains("練習の店舗"));
    store::set_stopped(&k.audit, true, BOSS).await.unwrap();
    assert!(g
        .hand_hrhacker_csv(DEAL, LISTING)
        .await
        .unwrap_err()
        .0
        .contains("止めています"));
    store::set_stopped(&k.audit, false, BOSS).await.unwrap();
    // 残した中身が後から変わっていれば渡さない
    let rows = encoding_rs::SHIFT_JIS
        .decode(&csv)
        .0
        .replace("\"\",\"store-practice\"", "\"777\",\"store-practice\"");
    store::save_hrhacker_csv(
        &k.audit,
        DEAL,
        LISTING,
        &encoding_rs::SHIFT_JIS.encode(&rows).0,
        BOSS,
    )
    .await
    .unwrap();
    assert!(g
        .hand_hrhacker_csv(DEAL, LISTING)
        .await
        .unwrap_err()
        .0
        .contains("求人id"));
    // 練習の取引に結び付いていない求人は渡さない
    store::save_hrhacker_csv(&k.audit, DEAL, OTHER_LISTING, &csv, BOSS)
        .await
        .unwrap();
    assert!(g
        .hand_hrhacker_csv(DEAL, OTHER_LISTING)
        .await
        .unwrap_err()
        .0
        .contains("結び付いていません"));
    let list = store::hrhacker_csvs(&k.audit).await.unwrap();
    assert_eq!(list.len(), 2);
}

#[tokio::test]
async fn 原稿から作ると_求人id_店舗_公開は決めた値になり_中身は原稿のまま() {
    let k = csv_kit().await;
    let g = k.gate(csv_env());
    super::hrhacker::make(&g, DEAL, LISTING, BOSS)
        .await
        .unwrap();
    let did = k.did.lock().unwrap().clone();
    let [Act::HrhackerCsv { csv, .. }] = did.as_slice() else {
        panic!("{did:?}")
    };
    let text = encoding_rs::SHIFT_JIS.decode(csv).0.into_owned();
    assert!(text.contains("\"架空の倉庫スタッフ\""), "{text}");
    assert!(
        !text.contains("123456") && !text.contains("store-customer"),
        "{text}"
    );
    // 同じ原稿なら、もう一度押しても外へは 1 回だけ
    super::hrhacker::make(&g, DEAL, LISTING, BOSS)
        .await
        .unwrap();
    assert_eq!(k.did.lock().unwrap().len(), 1);
    // 原稿の無い求人は作らない
    k.ok(OTHER_LISTING);
    let r = super::hrhacker::make(&g, DEAL, OTHER_LISTING, BOSS).await;
    assert!(r.is_err());
    assert_eq!(k.did.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn 掲載前の確認で_ok_になっていない求人は_作り直しでも作らず_理由を記録に残す() {
    let k = csv_kit().await;
    k.conn
        .lock()
        .unwrap()
        .execute("DELETE FROM flow_records", [])
        .unwrap();
    let g = k.gate(csv_env());
    let e = super::hrhacker::make(&g, DEAL, LISTING, BOSS)
        .await
        .unwrap_err();
    assert!(e.0.contains("OK になっていません"), "{}", e.0);
    assert!(k.did.lock().unwrap().is_empty());
    // 場で OK を押しても何も起きないように見えないよう、理由を練習の画面の記録に残す
    let log = k.log().await;
    assert!(
        log.iter().any(|r| r.result.contains("OK になっていません")),
        "{log:?}"
    );
}

#[tokio::test]
async fn 書けない字は_字と場所を記録に残し_波ダッシュは置き換えて作る() {
    let k = csv_kit().await;
    let mut m = manuscript();
    m.insert("勤務時間".into(), "9時〜18時".into());
    m.insert("キャッチコピー".into(), "架空の寿司🍣".into());
    k.hs.lock()
        .unwrap()
        .listings
        .insert(LISTING.into(), crate::job_gen::drafts::compose_body(&m));
    let g = k.gate(csv_env());
    let e = super::hrhacker::make(&g, DEAL, LISTING, BOSS)
        .await
        .unwrap_err();
    assert!(
        e.0.contains("「キャッチコピー」の 6 文字目の「🍣」"),
        "{}",
        e.0
    );
    assert!(!e.0.contains("勤務時間"), "{}", e.0);
    assert!(k.log().await.iter().any(|r| r.result.contains("🍣")));
    m.remove("キャッチコピー");
    k.hs.lock()
        .unwrap()
        .listings
        .insert(LISTING.into(), crate::job_gen::drafts::compose_body(&m));
    super::hrhacker::make(&g, DEAL, LISTING, BOSS)
        .await
        .unwrap();
    let did = k.did.lock().unwrap().clone();
    let [Act::HrhackerCsv { csv, .. }] = did.as_slice() else {
        panic!("{did:?}")
    };
    assert!(encoding_rs::SHIFT_JIS.decode(csv).0.contains("9時～18時"));
}

#[tokio::test]
async fn 原稿を直して元に戻すと_戻した版の_csv_に入れ替わる() {
    let k = csv_kit().await;
    // 本物の out.rs (CSV を残す) を通す
    let g = k.real_gate(csv_env());
    let body = |title: &str| {
        let mut m = manuscript();
        m.insert("案件名".into(), title.into());
        crate::job_gen::drafts::compose_body(&m)
    };
    let kept = || async {
        let csv = store::hrhacker_csv(&k.audit, DEAL, LISTING)
            .await
            .unwrap()
            .unwrap();
        encoding_rs::SHIFT_JIS.decode(&csv).0.into_owned()
    };
    for title in ["架空の版A", "架空の版B", "架空の版A"] {
        k.hs.lock()
            .unwrap()
            .listings
            .insert(LISTING.into(), body(title));
        super::hrhacker::make(&g, DEAL, LISTING, BOSS)
            .await
            .unwrap();
        assert!(kept().await.contains(title), "{title}");
        // 残した時刻が変わるよう、秒をまたぐ
        tokio::time::sleep(Duration::from_millis(1100)).await;
    }
    // 同じ中身で続けて押しても、残すのは多くて 1 回
    let before = k.count("flow_actions");
    for _ in 0..3 {
        super::hrhacker::make(&g, DEAL, LISTING, BOSS)
            .await
            .unwrap();
    }
    assert!(k.count("flow_actions") <= before + 1);
}
