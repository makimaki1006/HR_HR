//! 偽の HubSpot で、周回・読み取り・API を試す。値はすべて架空。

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

use super::read::{plan, SEARCH_CAP};
use super::rules::{resolve, FlowConfig, Pipelines};
use super::tests::{at, config, pipelines, NOW};
use super::worker::{start_worker, FlowState, StoredSettings};
use crate::crm::rbac::{CrmAccess, CrmRole};
use crate::hubspot::{ClientOptions, HubSpotClient};

#[derive(Default)]
struct Fake {
    /// (メソッド, パス, 本文)
    requests: Vec<(String, String, String)>,
    /// Search の本文にこの文字があれば、その記録を返す
    results: Vec<(String, Value)>,
    /// Search の本文にこの文字があれば 500
    fail: Option<String>,
    /// 時刻の窓がこれ (ミリ秒) より広い Search は total を 20,000 にする
    big_wider_than: Option<i64>,
    /// Search の本文にこの文字があれば、total をこの数にする (担当ごとの件数)
    totals: Vec<(String, u64)>,
    /// 項目の一覧から外す項目 (HubSpot に無い項目)
    missing_props: Vec<String>,
    /// 関連 ((元の種類, 先の種類, 元の ID) → 先の ID)。無い ID は「関連が無い」と答える
    links: Vec<((String, String, String), Vec<i64>)>,
    /// パスにこの文字がある関連の読み取りは 500
    fail_links: Option<String>,
    /// batch read (オブジェクト) が返す記録 ((種類, ID) → 項目)
    objects: Vec<((String, String), Value)>,
    /// Search の本文にこの文字があれば 429
    rate_limited: Option<String>,
    /// Search の本文にこの文字があれば、このページ数に分けて返す (件数の多い決まり)
    pages: Vec<(String, u32)>,
}

/// 偽の HubSpot の項目の一覧: 決まりの表が使う項目全部 (`missing` を除く)
fn properties_json(object: super::rules::ObjectKind, missing: &[String]) -> Value {
    let (rules, _) = resolve(&config(), &real_like());
    let mut names: std::collections::BTreeSet<String> = rules
        .iter()
        .filter(|r| r.rule.object == object)
        .flat_map(|r| r.properties())
        .collect();
    names.insert(super::rules::CURRENT_STAGE_ENTERED.into());
    names.insert(object.created_property().into());
    json!({ "results": names
        .into_iter()
        .filter(|n| !missing.contains(n))
        .map(|n| json!({ "name": n }))
        .collect::<Vec<_>>() })
}

type Shared = Arc<Mutex<Fake>>;

/// 偽の HubSpot が返すパイプライン定義 (試験の見本と同じ、本物の表示名)
pub(super) fn real_like() -> Pipelines {
    pipelines()
}

fn pipelines_json(defs: &[super::rules::PipelineDef]) -> Value {
    json!({ "results": defs.iter().enumerate().map(|(i, p)| json!({
        "id": p.id, "label": p.label, "displayOrder": i,
        "stages": p.stages.iter().enumerate().map(|(j, (id, l))| json!({"id": id, "label": l, "displayOrder": j})).collect::<Vec<_>>()
    })).collect::<Vec<_>>() })
}

fn window_width(body: &Value) -> i64 {
    let filters = body["filterGroups"][0]["filters"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let get = |op: &str| {
        filters
            .iter()
            .find(|f| f["operator"] == op)
            .and_then(|f| f["value"].as_str())
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0)
    };
    get("LTE") - get("GTE")
}

async fn fake(State(st): State<Shared>, req: Request<Body>) -> Response {
    let method = req.method().to_string();
    let path = req.uri().path().to_string();
    let body =
        String::from_utf8(to_bytes(req.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
    let mut f = st.lock().unwrap();
    f.requests
        .push((method.clone(), path.clone(), body.clone()));
    assert!(
        method == "GET" || path.ends_with("/search") || path.ends_with("/batch/read"),
        "書き込みは認めない: {method} {path}"
    );
    let defs = real_like();
    let v = match path.as_str() {
        "/crm/v3/pipelines/deals" => pipelines_json(&defs.deals),
        "/crm/v3/pipelines/0-421" => pipelines_json(&defs.applicants),
        "/crm/v3/properties/deals" => {
            properties_json(super::rules::ObjectKind::Deal, &f.missing_props)
        }
        "/crm/v3/properties/0-421" => {
            properties_json(super::rules::ObjectKind::Applicant, &f.missing_props)
        }
        "/crm/v3/owners" | "/crm/v3/owners/" => {
            if req_archived(&body) {
                json!({"results": []})
            } else {
                json!({"results": [
                    {"id": "101", "email": "fs1@example.com", "lastName": "架空", "firstName": "一郎"},
                    {"id": "201", "email": "cs1@example.com", "lastName": "架空", "firstName": "二郎"}
                ]})
            }
        }
        p if p.ends_with("/search") => {
            if f.fail.as_ref().is_some_and(|n| body.contains(n.as_str())) {
                return (StatusCode::INTERNAL_SERVER_ERROR, "boom").into_response();
            }
            if f.rate_limited
                .as_ref()
                .is_some_and(|n| body.contains(n.as_str()))
            {
                return (StatusCode::TOO_MANY_REQUESTS, "slow down").into_response();
            }
            let b: Value = serde_json::from_str(&body).unwrap();
            if f.big_wider_than.is_some_and(|w| window_width(&b) > w) {
                return Json(json!({"total": 20_000, "results": []})).into_response();
            }
            let rs: Vec<Value> = f
                .results
                .iter()
                .filter(|(n, _)| body.contains(n.as_str()))
                .map(|(_, r)| r.clone())
                .collect();
            let total = f
                .totals
                .iter()
                .find(|(n, _)| body.contains(n.as_str()))
                .map(|(_, t)| *t)
                .unwrap_or(rs.len() as u64);
            let mut v = json!({"total": total, "results": rs});
            if let Some((_, n)) = f.pages.iter().find(|(m, _)| body.contains(m.as_str())) {
                let page: u32 = b["after"]
                    .as_str()
                    .and_then(|a| a.parse().ok())
                    .unwrap_or(0);
                if page + 1 < *n {
                    v["paging"] = json!({"next": {"after": (page + 1).to_string()}});
                }
            }
            v
        }
        p if p.starts_with("/crm/v4/associations/") => {
            if f.fail_links
                .as_ref()
                .is_some_and(|n| p.contains(n.as_str()))
            {
                return (StatusCode::INTERNAL_SERVER_ERROR, "boom").into_response();
            }
            let parts: Vec<&str> = p.split('/').collect();
            let (from, to) = (parts[4].to_string(), parts[5].to_string());
            let b: Value = serde_json::from_str(&body).unwrap();
            let ids: Vec<String> = (b["inputs"].as_array().into_iter().flatten())
                .filter_map(|i| i["id"].as_str().map(str::to_string))
                .collect();
            let mut results = Vec::new();
            let mut none = Vec::new();
            for id in ids {
                let key = (from.clone(), to.clone(), id.clone());
                match f.links.iter().find(|(k, _)| *k == key) {
                    Some((_, tos)) => results.push(json!({
                        "from": {"id": id},
                        "to": tos.iter().map(|t| json!({"toObjectId": t})).collect::<Vec<_>>()
                    })),
                    None => none.push(id),
                }
            }
            json!({"results": results, "errors": [{
                "subCategory": "crm.associations.NO_ASSOCIATIONS_FOUND",
                "context": {"fromObjectId": none}
            }]})
        }
        p if p.ends_with("/batch/read") => {
            let object = p.split('/').nth(4).unwrap_or("").to_string();
            let b: Value = serde_json::from_str(&body).unwrap();
            let rs: Vec<Value> = (b["inputs"].as_array().into_iter().flatten())
                .filter_map(|i| i["id"].as_str())
                .filter_map(|id| {
                    (f.objects.iter())
                        .find(|((o, i), _)| *o == object && i == id)
                        .map(|(_, props)| json!({"id": id, "properties": props}))
                })
                .collect();
            json!({"results": rs})
        }
        _ => panic!("想定外: {method} {path}"),
    };
    Json(v).into_response()
}

fn req_archived(_body: &str) -> bool {
    false
}

async fn spawn(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    format!("http://{addr}")
}

async fn start_fake(fake_state: Fake) -> (Arc<HubSpotClient>, Shared) {
    let st: Shared = Arc::new(Mutex::new(fake_state));
    let base = spawn(Router::new().fallback(fake).with_state(st.clone())).await;
    let client = HubSpotClient::new(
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
    .unwrap();
    (Arc::new(client), st)
}

fn searches(st: &Shared) -> usize {
    st.lock()
        .unwrap()
        .requests
        .iter()
        .filter(|(_, p, _)| p.ends_with("/search"))
        .count()
}

/// 役割の対応を入れた設定で周回する状態
async fn flow_with_config() -> Arc<FlowState> {
    let flow = Arc::new(FlowState::new(true));
    // HR_HR 側の記録を使う決まり (J07・J15b・J17b・J20b・J10c・J19b・J19d) は監査 DB の無いこの試験では判定できないので止める
    // (記録を使う決まりは「周回はhr_hr側の記録を日付の元に使い…」の試験で見る)
    let mut cfg = config();
    for r in &mut cfg.rules {
        if matches!(
            r.id.as_str(),
            "J07" | "J15b" | "J17b" | "J20b" | "J10c" | "J19b" | "J19d"
        ) {
            r.enabled = false;
        }
    }
    flow.set_settings(StoredSettings {
        config: Some(cfg),
        ..Default::default()
    })
    .await;
    flow
}

fn aomi(id: &str, entered: &str) -> Value {
    json!({"id": id, "properties": {
        "dealname": format!("架空取引{id}"), "pipeline": "21724969", "dealstage": "52035891",
        "hs_v2_date_entered_current_stage": entered
    }})
}

/// 件数だけの行 (担当ごと) の「やること」
fn count_row(key: &str, junction: &str, email: &str) -> super::FlowTask {
    super::FlowTask {
        key: key.into(),
        junction: junction.into(),
        junction_label: junction.into(),
        step_from: String::new(),
        action: String::new(),
        assignee_email: Some(email.into()),
        assignee_name: None,
        assignee_missing: false,
        assignee_source: super::AssigneeSource::DealField,
        has_draft: false,
        object_type: super::FlowObjectType::Deal,
        object_id: String::new(),
        title: "架空さんの担当分".into(),
        started_at: "2026-12-01T09:00:00+09:00".into(),
        due_on: "2026-12-08".into(),
        overdue_days: 0,
        count: Some(120),
        carried_count: Some(0),
        meeting_on: None,
        ends_on: None,
        can_mark_done: false,
        hubspot_url: String::new(),
        app_url: None,
    }
}

fn bpo_apo(id: &str) -> Value {
    json!({"id": id, "properties": {
        "dealname": format!("架空取引{id}"), "pipeline": "753186575", "dealstage": "1095457875",
        "hs_v2_date_entered_current_stage": "2026-12-15T03:00:00Z",
        "hubspot_owner_id": "101", "bpo_26": "101"
    }})
}

// ---------------------------------------------------------------------------

#[tokio::test]
async fn flow_enabledが無ければhubspotを1回も読まない() {
    let (client, st) = start_fake(Fake::default()).await;
    let mut state = crate::handlers::admin::contract_tests::test_state(None);
    Arc::get_mut(&mut state).unwrap().hubspot = Some(client);
    let flow = Arc::new(FlowState::new(false));
    assert!(!start_worker(flow.clone(), state));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(st.lock().unwrap().requests.is_empty());
    let r = flow.response(at(NOW), |_| true);
    assert!(!r.enabled);
    assert!(r.tasks.is_empty());
    // 動くのは 1 だけ (docs・.env.example と同じ)
    for v in [
        None,
        Some(""),
        Some("0"),
        Some("off"),
        Some("true"),
        Some("yes"),
    ] {
        assert!(!super::worker::enabled_from(v));
    }
    assert!(super::worker::enabled_from(Some(" 1 ")));
}

/// D198 の 6: 1 つで 15 回の検索が要る決まり (J11b) も、上限を超えて後に回し続けず、数時間のうちに必ず読む
#[tokio::test]
async fn 検索の多い決まりも後に回し続けず数時間のうちに読む() {
    let cfg = config();
    let (rules, _) = resolve(&cfg, &real_like());
    let today = at(NOW).date_naive();
    let (d, y) = cfg.holiday_set();
    let cal = super::detect::BusinessCalendar::new(d, y);
    let j11b = rules.iter().find(|r| r.rule.id == "J11b").expect("J11b");
    let lo = plan(j11b, &real_like(), today, &cal, 90, false)
        .expect("J11b の読み方")
        .lo_ms
        .to_string();
    let marker = format!("\"{lo}\"");
    let (client, st) = start_fake(Fake {
        pages: vec![(marker.clone(), 15)],
        ..Default::default()
    })
    .await;
    let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    let flow = Arc::new(FlowState::new(true));
    flow.set_settings(StoredSettings {
        config: Some(cfg),
        ..Default::default()
    })
    .await;
    // 15 分おきに 8 時間ぶん回す (日をまたがない)
    let start = at(NOW);
    let mut reads = Vec::new();
    let mut per_cycle = Vec::new();
    for i in 0..32 {
        let before = st.lock().unwrap().requests.len();
        let t = start + chrono::Duration::minutes(15 * i);
        let s = flow.run_cycle(&client, Some(&audit), t, "1234").await;
        per_cycle.push(s.searches - s.range_searches);
        let first_pages = (st.lock().unwrap().requests[before..].iter())
            .filter(|(_, p, b)| {
                p.ends_with("/search") && b.contains(&marker) && !b.contains("\"after\"")
            })
            .count();
        if first_pages > 0 {
            reads.push(i);
        }
        let r = flow.response(t, |_| true);
        assert!(
            !r.problems
                .iter()
                .any(|p| p.contains(super::worker::STALE_NOTE)),
            "{i}: {:?}",
            r.problems
        );
    }
    // 1 周目のほかにも読み、読む間が 3 時間 (12 周) を超えない
    assert!(reads.len() >= 3, "{reads:?} / {per_cycle:?}");
    let gaps: Vec<i64> = reads.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(gaps.iter().all(|g| *g <= 12), "{reads:?}");
    assert!(32 - reads.last().copied().unwrap_or(0) <= 12, "{reads:?}");
    // 上限を超えるのは、上限を超えて読む 1 つの分まで
    use super::worker::CYCLE_SEARCH_BUDGET;
    assert!(
        per_cycle
            .iter()
            .skip(1)
            .all(|n| *n <= CYCLE_SEARCH_BUDGET + 15),
        "{per_cycle:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn 周回1回のsearchの回数を数える() {
    let (client, st) = start_fake(Fake::default()).await;
    // HR_HR 側の記録を使う決まりも含めて、全部の決まりで数える
    let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    let flow = Arc::new(FlowState::new(true));
    flow.set_settings(StoredSettings {
        config: Some(config()),
        ..Default::default()
    })
    .await;
    // 15 分おきに 4 時間ぶん回す
    let start = at(NOW);
    let mut per_cycle = Vec::new();
    let mut ranges = Vec::new();
    let mut others = Vec::new();
    for i in 0..17 {
        let before = searches(&st);
        let s = flow
            .run_cycle(
                &client,
                Some(&audit),
                start + chrono::Duration::minutes(15 * i),
                "1234",
            )
            .await;
        assert_eq!(s.searches as usize, searches(&st) - before);
        per_cycle.push(s.searches);
        ranges.push(s.range_searches);
        others.push(s.other_calls);
    }
    // 決まりの Search (担当ごとの件数の決まり J04 は除く)
    let rules_only = {
        let cfg = config();
        let (rules, _) = resolve(&cfg, &real_like());
        let today = at(NOW).date_naive();
        let (d, y) = cfg.holiday_set();
        let cal = super::detect::BusinessCalendar::new(d, y);
        rules
            .iter()
            .filter(|r| r.rule.aggregate != Some(super::rules::Aggregate::Owner))
            .filter_map(|r| plan(r, &real_like(), today, &cal, 90, false))
            .map(|p| p.searches.len())
            .sum::<usize>()
    };
    println!("flow: 決まりの Search {rules_only} 回 / 周回ごとの Search {per_cycle:?} / その他 {others:?}");
    // どの周回も、普段の分は目安の上限 (30 回) 以内、範囲より前の件数は別の枠 (6 回) 以内 (D135)
    use super::worker::{CYCLE_SEARCH_BUDGET, RANGE_SEARCH_BUDGET};
    assert!(
        per_cycle
            .iter()
            .zip(&ranges)
            .all(|(n, r)| n - r <= CYCLE_SEARCH_BUDGET && *r <= RANGE_SEARCH_BUDGET),
        "{per_cycle:?} / {ranges:?}"
    );
    // 範囲より前の件数も数えられている (普段の分で枠を使い切っても数える)
    assert!(ranges.iter().any(|r| *r > 0), "{ranges:?}");
    // 1 周目は定義 2 回 + 項目の一覧 2 回 + 担当者 2 回。担当者は 30 分ごとに読み直す
    assert_eq!(others[0], 6);
    assert_eq!(others[2], 2);
    assert_eq!(others[1], 0);
    // 60 分おきの決まり (J03・J11・J25) は別々の周回に分かれる: 2 時間目からは、どの周回も普段の分が 30 回の山にならない
    assert!(
        per_cycle[8..]
            .iter()
            .zip(&ranges[8..])
            .all(|(n, r)| n - r < 30),
        "{per_cycle:?} / {ranges:?}"
    );
}

fn churned_deal(id: &str) -> Value {
    json!({"id": id, "properties": {
        "dealname": format!("架空取引{id}"), "pipeline": "21596025", "dealstage": "52016159",
        "hs_v2_date_entered_current_stage": "2026-09-10T01:00:00Z"
    }})
}

fn link(from: &str, to: &str, id: &str, tos: &[i64]) -> ((String, String, String), Vec<i64>) {
    ((from.into(), to.into(), id.into()), tos.to_vec())
}

/// 同じ検索をする決まり (J17b・J18) は 1 周に 1 回だけ読む。項目は両方の分を読み、判定は別々にする
#[tokio::test]
async fn 同じ検索をする決まりは1周に1回だけ読む() {
    let deal = json!({"id": "60", "properties": {
        "dealname": "架空取引60", "pipeline": "21596025", "dealstage": "52016153",
        "hs_v2_date_entered_current_stage": "2026-12-15T03:00:00Z",
        "hubspot_owner_id": "101", "consultant": "201", "contract_start_date": "2026-12-20"
    }});
    let (client, st) = start_fake(Fake {
        results: vec![("52016153".into(), deal)],
        ..Default::default()
    })
    .await;
    let flow = Arc::new(FlowState::new(true));
    let mut cfg = config();
    for r in &mut cfg.rules {
        r.enabled = r.id == "J17b" || r.id == "J18";
    }
    flow.set_settings(StoredSettings {
        config: Some(cfg),
        ..Default::default()
    })
    .await;
    // J17b は初回 MTG の予定日の記録も見るので、監査 DB を渡す
    let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    let s = flow.run_cycle(&client, Some(&audit), at(NOW), "1234").await;
    assert_eq!(s.searches as usize, searches(&st));
    assert_eq!(s.searches - s.range_searches, 1);
    let mut rows: Vec<String> = (flow.snapshot().tasks.iter())
        .map(|t| t.junction.clone())
        .collect();
    rows.sort();
    assert_eq!(rows, ["J17b", "J18"]);
}

/// ステージだけが違う検索 (J08c・J08d・J09b) は、起動した直後の周回では 1 回にまとめ、行は決まりごとに分ける
#[tokio::test]
async fn ステージだけが違う検索は1回にまとめて_自分のステージの分だけを使う() {
    let deal = |id: &str, pipeline: &str, stage: &str| {
        json!({"id": id, "properties": {
            "dealname": format!("架空取引{id}"), "pipeline": pipeline, "dealstage": stage,
            "hs_v2_date_entered_current_stage": "2026-11-20T03:00:00Z", "hubspot_owner_id": "101"
        }})
    };
    let (client, st) = start_fake(Fake {
        results: vec![
            ("52035889".into(), deal("60", "21724969", "52035889")),
            ("1422048803".into(), deal("61", "21724969", "1422048803")),
            ("1330563334".into(), deal("62", "753186575", "1330563334")),
        ],
        ..Default::default()
    })
    .await;
    let flow = Arc::new(FlowState::new(true));
    let mut cfg = config();
    for r in &mut cfg.rules {
        r.enabled = ["J08c", "J08d", "J09b"].contains(&r.id.as_str());
    }
    flow.set_settings(StoredSettings {
        config: Some(cfg),
        ..Default::default()
    })
    .await;
    flow.run_cycle(&client, None, at("2026-12-21T10:00:00+09:00"), "1234")
        .await;
    assert_eq!(searches(&st), 1);
    let mut rows: Vec<(String, Option<u32>)> = (flow.snapshot().tasks.iter())
        .map(|t| (t.junction.clone(), t.count))
        .collect();
    rows.sort();
    let want = ["J08c", "J08d", "J09b"].map(|j| (j.to_string(), Some(1)));
    assert_eq!(rows, want);
}

/// D202: 日の取り直し (J08d・J09b) は、その取引か同じ会社の取引に架電禁止・ブロックの理由・架電禁止先の印があれば
/// 出さず、件数だけを知らせる。契約が続いている会社は外さない。止まっている商談 (J08c) は、同じ会社の別の取引だけに
/// あるときは出して、かける前に確かめるよう添える。確かめられない間は、どれも出さない
#[tokio::test]
async fn かけ直す行は架電禁止の会社を出さず件数だけを知らせ_止まっている商談は同じ会社の印を添える()
{
    for (rule, pipeline, stage) in [
        ("J08d", "21724969", "1422048803"),
        ("J09b", "753186575", "1330563334"),
        ("J08c", "21724969", "52035889"),
    ] {
        let deal = |id: &str, extra: Value| {
            let mut p = json!({
                "dealname": format!("架空取引{id}"), "pipeline": pipeline, "dealstage": stage,
                "hs_v2_date_entered_current_stage": "2026-11-20T03:00:00Z", "hubspot_owner_id": "101"
            });
            for (k, v) in extra.as_object().unwrap() {
                p[k] = v.clone();
            }
            (stage.to_string(), json!({"id": id, "properties": p}))
        };
        let other = |id: &str, props: Value| (("deals".to_string(), id.to_string()), props);
        let (client, st) = start_fake(Fake {
            results: vec![
                deal("1", json!({})),
                // その取引に印
                deal("2", json!({"forbidden_destination_of_call": "はい"})),
                // 同じ会社の別の取引に、印・ブロックの理由
                deal("3", json!({})),
                deal("4", json!({})),
                // 同じ会社に契約中の取引
                deal("5", json!({})),
                // 同じ会社の別の取引の理由が、本部一括だけ (D204)・本部一括と印
                deal("6", json!({})),
                deal("7", json!({})),
                // その取引が本部一括
                deal("8", json!({"bpo_4": "本部一括"})),
            ],
            links: vec![
                link("deals", "companies", "1", &[901]),
                link("companies", "deals", "901", &[1]),
                link("deals", "companies", "3", &[903]),
                link("companies", "deals", "903", &[3, 13]),
                link("deals", "companies", "4", &[904]),
                link("companies", "deals", "904", &[4, 14]),
                link("deals", "companies", "5", &[905]),
                link("companies", "deals", "905", &[5, 15]),
                link("deals", "companies", "6", &[906]),
                link("companies", "deals", "906", &[6, 16, 26]),
                link("deals", "companies", "7", &[907]),
                link("companies", "deals", "907", &[7, 17, 27]),
            ],
            objects: vec![
                other("16", json!({"bpo_4": "本部一括"})),
                other("26", json!({"bpo_4": "リスト被り"})),
                other("17", json!({"bpo_4": "本部一括"})),
                other(
                    "27",
                    json!({"bpo_4": "リスト被り", "forbidden_destination_of_call": "はい"}),
                ),
                other("13", json!({"forbidden_destination_of_call": "はい"})),
                other("14", json!({"bpo_4": "架空の理由"})),
                other(
                    "15",
                    json!({"pipeline": "21596025", "dealstage": "52016155"}),
                ),
            ],
            fail_links: Some("companies".into()),
            ..Default::default()
        })
        .await;
        let flow = only(rule).await;
        let t0 = at("2026-12-21T10:00:00+09:00");
        flow.run_cycle(&client, None, t0, "1234").await;
        let r = flow.response(t0, |_| true);
        assert!(r.tasks.is_empty(), "{rule}: {:?}", r.tasks);
        assert!(
            r.problems
                .iter()
                .any(|p| p.contains("確かめられなかった取引が 6 件")),
            "{rule}: {:?}",
            r.problems
        );
        // 読めるようになったら、次の周回で続きを確かめる
        st.lock().unwrap().fail_links = None;
        let t1 = t0 + chrono::Duration::minutes(15);
        flow.run_cycle(&client, None, t1, "1234").await;
        let r = flow.response(t1, |_| true);
        let note = rule == "J08c";
        assert_eq!(r.tasks.len(), 1, "{rule}: {:?}", r.problems);
        assert_eq!(r.tasks[0].count, Some(if note { 6 } else { 3 }), "{rule}");
        let noted = format!("うち {} 件は、かける前に", if note { 4 } else { 1 });
        assert!(r.tasks[0].action.contains(&noted), "{rule}");
        let hidden = format!("印がある {} 件を出していません", if note { 2 } else { 5 });
        assert!(
            r.problems.iter().any(|p| p.contains(&hidden)),
            "{rule}: {:?}",
            r.problems
        );
        // 行を開いた一覧も同じ
        let pipelines = flow.pipelines().await.unwrap();
        let m = super::members::read(
            &client,
            &config(),
            &pipelines,
            &r.tasks[0].key,
            "1234",
            t1,
            flow.rule_records(rule),
            &[],
        )
        .await
        .unwrap();
        let notes: std::collections::BTreeMap<&str, &str> = (m.items.iter())
            .map(|i| (i.id.as_str(), i.note.as_str()))
            .collect();
        let same = super::worker::COMPANY_NO_CALL_NOTE;
        let soft = "同じ会社の別の取引が「リスト被り」「本部一括」です。かける前に確かめる";
        let want = if note {
            std::collections::BTreeMap::from([
                ("1", ""),
                ("3", same),
                ("4", same),
                ("5", ""),
                ("6", soft),
                ("7", same),
            ])
        } else {
            std::collections::BTreeMap::from([("1", ""), ("5", ""), ("6", soft)])
        };
        assert_eq!(notes, want, "{rule}");
    }
}

/// D272: 失注の後に電話した取引 (J04k) は、同じ会社の別の取引の本部一括・リスト被りだけなら、理由を添えて出す。
/// ほかの理由・その取引自身の理由・契約が続いている会社は外す。J11c は J11 と同じで、本部一括でも外す
#[tokio::test]
async fn 失注の後に電話した取引は_別の取引の本部一括だけなら添えて出す() {
    for (rule, next, shown, marker) in [
        ("J04k", "", 2, "155012224"),
        ("J11c", "2026-10-01", 1, "62583420"),
    ] {
        let deal = |id: &str, extra: Value| {
            let mut p = json!({
                "hs_v2_date_entered_current_stage": "2026-01-10T01:00:00Z",
                "risuto_kadennbi": "2026-09-16", "risuto_saikadennbi": next
            });
            for (k, v) in extra.as_object().unwrap() {
                p[k] = v.clone();
            }
            (marker.to_string(), lost_deal(id, "101", p))
        };
        let other = |id: &str, props: Value| (("deals".to_string(), id.to_string()), props);
        let (client, _st) = start_fake(Fake {
            results: vec![
                deal("1", json!({})),
                deal("2", json!({})),
                deal("3", json!({})),
                deal("4", json!({})),
                deal("5", json!({"bpo_4": "本部一括"})),
            ],
            links: (1..=5)
                .flat_map(|n: i64| {
                    let (id, company) = (n.to_string(), 900 + n);
                    [
                        link("deals", "companies", &id, &[company]),
                        link("companies", "deals", &company.to_string(), &[n, 10 + n]),
                    ]
                })
                .collect(),
            objects: vec![
                other("11", json!({})),
                other("12", json!({"bpo_4": "本部一括"})),
                other("13", json!({"bpo_4": "対象外企業"})),
                // 本部一括の取引が、契約中
                other(
                    "14",
                    json!({"bpo_4": "本部一括", "pipeline": "21596025", "dealstage": "52016155"}),
                ),
                other("15", json!({})),
            ],
            ..Default::default()
        })
        .await;
        let flow = only(rule).await;
        let now = at("2026-12-21T10:00:00+09:00");
        flow.run_cycle(&client, None, now, "1234").await;
        let r = flow.response(now, |_| true);
        assert_eq!(r.tasks.len(), 1, "{rule}: {:?}", r.problems);
        let t = &r.tasks[0];
        assert_eq!(t.count, Some(shown), "{rule}");
        let noted = t.action.contains("うち 1 件は、かける前に確かめる");
        assert_eq!(noted, rule == "J04k", "{rule}: {}", t.action);
        // 行を開いた一覧にも理由が出る
        let m = super::members::read(
            &client,
            &config(),
            &flow.pipelines().await.unwrap(),
            &t.key,
            "1234",
            now,
            flow.rule_records(rule),
            &[],
        )
        .await
        .unwrap();
        let notes: Vec<(&str, bool)> = (m.items.iter())
            .map(|i| (i.id.as_str(), i.note.contains("「本部一括」です")))
            .collect();
        let want = [("1", false), ("2", true)];
        assert_eq!(notes, want[..shown as usize], "{rule}");
    }
}

/// D271: 1 日 1 回しか読まない決まりでも、会社の確かめの答えは期限の前に少しずつ確かめ直し、朝の件数が減らない
#[tokio::test]
async fn 一日一回読む決まりの件数は_答えの期限が切れて減らない() {
    use super::worker::WINBACK_CHECKS_PER_CYCLE;
    // 1 周で確かめられる数の 2 倍を超えると、後の分の答えが次の次の朝にまとめて切れていた
    let n = 2 * WINBACK_CHECKS_PER_CYCLE + 1;
    let p = json!({
        "hs_v2_date_entered_current_stage": "2026-01-10T01:00:00Z",
        "risuto_kadennbi": "2026-09-16", "risuto_saikadennbi": "2026-10-01"
    });
    let (client, _st) = start_fake(Fake {
        results: (1..=n)
            .map(|i| {
                let d = lost_deal(&i.to_string(), "101", p.clone());
                ("62583420".to_string(), d)
            })
            .collect(),
        ..Default::default()
    })
    .await;
    let flow = only("J11c").await;
    let run = async |t: &str| {
        let t = at(&format!("2026-12-{t}:00+09:00"));
        flow.run_cycle(&client, None, t, "1234").await;
        let r = flow.response(t, |_| true);
        r.tasks.iter().filter_map(|t| t.count).sum::<u32>() as usize
    };
    assert_eq!(run("21T10:00").await, WINBACK_CHECKS_PER_CYCLE);
    assert_eq!(run("21T10:15").await, 2 * WINBACK_CHECKS_PER_CYCLE);
    assert_eq!(run("21T10:30").await, n);
    for day in [22, 23, 24] {
        for time in ["06:35", "06:50", "07:05", "10:05"] {
            assert_eq!(run(&format!("{day}T{time}")).await, n, "{day}日 {time}");
        }
    }
}

/// D203: 始めていない決まり (J14c) は行を出さず、当てはまる件数だけを知らせる
#[tokio::test]
async fn 始めていない決まりは件数だけを知らせる() {
    let deal = |id: &str, owner: &str| {
        let p = json!({
            "dealname": format!("架空取引{id}"), "pipeline": "681393283", "dealstage": "4766236380",
            "hs_v2_date_entered_current_stage": "2026-11-02T03:00:00Z", "hubspot_owner_id": owner
        });
        ("4766236380".to_string(), json!({"id": id, "properties": p}))
    };
    let (client, _st) = start_fake(Fake {
        results: vec![deal("1", "101"), deal("2", "101"), deal("3", "102")],
        ..Default::default()
    })
    .await;
    let flow = only("J14c").await;
    let t0 = at("2026-12-21T10:00:00+09:00");
    flow.run_cycle(&client, None, t0, "1234").await;
    let r = flow.response(t0, |_| true);
    assert!(r.tasks.is_empty(), "{:?}", r.tasks);
    assert!(
        r.problems
            .iter()
            .any(|p| p.contains("当てはまる取引が 3 件あります")),
        "{:?}",
        r.problems
    );
}

async fn only(rule: &str) -> Arc<FlowState> {
    let flow = Arc::new(FlowState::new(true));
    let mut cfg = config();
    for r in &mut cfg.rules {
        r.enabled = r.id == rule;
    }
    flow.set_settings(StoredSettings {
        config: Some(cfg),
        ..Default::default()
    })
    .await;
    flow
}

/// D136: 同じ会社の取引を読めなければ、確かめずに出さない。読み取りごと失敗にし、次の周回 (15 分後) で読み直す。
/// 一度出した行は、後の 1 回の失敗で消えない
#[tokio::test]
async fn j25は会社の取引を読めなければ確かめずに出さず_前に出した行は残す() {
    let (client, st) = start_fake(Fake {
        results: vec![("52016159".into(), churned_deal("94"))],
        links: vec![
            link("deals", "companies", "94", &[701]),
            link("companies", "deals", "701", &[94, 95]),
        ],
        // 95 は解約より後に作られた取引
        objects: vec![(
            ("deals".into(), "95".into()),
            json!({"createdate": "2026-10-01T00:00:00Z"}),
        )],
        fail_links: Some("deals/companies".into()),
        ..Default::default()
    })
    .await;
    let flow = only("J25").await;
    let rows = |t: chrono::DateTime<chrono::FixedOffset>| {
        flow.response(t, |_| true)
            .tasks
            .iter()
            .filter(|t| t.junction == "J25")
            .count()
    };
    let t0 = at(NOW);
    flow.run_cycle(&client, None, t0, "1234").await;
    assert_eq!(rows(t0), 0, "確かめずに出さない");
    // 15 分後 (60 分おきの決まりでも、失敗した決まりは次の周回で読み直す): 新しい取引があるので出ない
    st.lock().unwrap().fail_links = None;
    let t1 = t0 + chrono::Duration::minutes(15);
    flow.run_cycle(&client, None, t1, "1234").await;
    assert_eq!(rows(t1), 0);
    // 新しい取引が別の会社に移った: 出る
    {
        let mut f = st.lock().unwrap();
        f.links = vec![
            link("deals", "companies", "94", &[701]),
            link("companies", "deals", "701", &[94]),
        ];
    }
    let t2 = t1 + chrono::Duration::minutes(61);
    flow.run_cycle(&client, None, t2, "1234").await;
    assert_eq!(rows(t2), 1);
    // 次の読み直しで会社の取引を読めない: 前に出した行を残す
    st.lock().unwrap().fail_links = Some("deals/companies".into());
    let t3 = t2 + chrono::Duration::minutes(61);
    flow.run_cycle(&client, None, t3, "1234").await;
    assert_eq!(rows(t3), 1);
    let r = flow.response(t3, |_| true);
    assert!(
        r.problems
            .iter()
            .any(|p| p.contains("HubSpot を読めなかったので、前に読めた結果を出しています")),
        "{:?}",
        r.problems
    );
}

/// D150: J25 は「再契約の先」の一覧と同じ決まりで、架電禁止の会社 (同じ会社のほかの取引を含む) を出さず、件数を出す。
/// 答えは 24 時間使い、架電禁止が後から付いた会社は、次に確かめたときに行が消える
#[tokio::test]
async fn j25は架電禁止の会社を出さず_後から付いた架電禁止は次に確かめたときに消える() {
    let old = |extra: Value| {
        let mut v = json!({"createdate": "2026-01-01T00:00:00Z"});
        if let Some(m) = extra.as_object() {
            for (k, x) in m {
                v[k] = x.clone();
            }
        }
        v
    };
    let (client, st) = start_fake(Fake {
        results: vec![
            ("52016159".into(), churned_deal("94")),
            ("52016159".into(), churned_deal("96")),
        ],
        links: vec![
            link("deals", "companies", "94", &[701]),
            link("deals", "companies", "96", &[702]),
            link("companies", "deals", "701", &[94, 95]),
            link("companies", "deals", "702", &[96, 97]),
        ],
        // 95 は架電禁止。97 は今は何も無い
        objects: vec![
            (
                ("deals".into(), "95".into()),
                old(json!({"bpo_3": "架空の理由"})),
            ),
            (("deals".into(), "97".into()), old(json!({}))),
        ],
        ..Default::default()
    })
    .await;
    let flow = only("J25").await;
    let rows = |t: chrono::DateTime<chrono::FixedOffset>| {
        let r = flow.response(t, |_| true);
        let ids: Vec<String> = (r.tasks.iter())
            .filter(|t| t.junction == "J25")
            .map(|t| t.object_id.clone())
            .collect();
        (ids, r.problems)
    };
    let t0 = at(NOW);
    flow.run_cycle(&client, None, t0, "1234").await;
    let (ids, p) = rows(t0);
    assert_eq!(ids, ["96"]);
    assert!(
        p.iter()
            .any(|p| p.contains("架電禁止・担当者ブロック・着信拒否の会社 1 件")),
        "{p:?}"
    );
    // 97 に後から架電禁止が付いた: 24 時間は前の答えを使う
    st.lock().unwrap().objects[1] = (
        ("deals".into(), "97".into()),
        old(json!({"bpo_3": "架空の理由"})),
    );
    let t1 = t0 + chrono::Duration::minutes(61);
    flow.run_cycle(&client, None, t1, "1234").await;
    assert_eq!(rows(t1).0, ["96"]);
    // 24 時間を過ぎて確かめ直したら消える
    let t2 = t0 + chrono::Duration::hours(25);
    flow.run_cycle(&client, None, t2, "1234").await;
    let (ids, p) = rows(t2);
    assert!(ids.is_empty(), "{ids:?}");
    assert!(
        p.iter()
            .any(|p| p.contains("架電禁止・担当者ブロック・着信拒否の会社 2 件")),
        "{p:?}"
    );
}

/// #829 の確認: その取引そのものに架電禁止理由が付いたら、前の答えがあっても次の読み直し (60 分後) で消える
#[tokio::test]
async fn j25はその取引に架電禁止が付いたら前の答えによらず次の読み直しで消える() {
    let (client, st) = start_fake(Fake {
        results: vec![("52016159".into(), churned_deal("96"))],
        links: vec![
            link("deals", "companies", "96", &[702]),
            link("companies", "deals", "702", &[96]),
        ],
        ..Default::default()
    })
    .await;
    let flow = only("J25").await;
    let rows = |t: chrono::DateTime<chrono::FixedOffset>| {
        let r = flow.response(t, |_| true);
        let n = r.tasks.iter().filter(|t| t.junction == "J25").count();
        (n, r.problems)
    };
    let t0 = at(NOW);
    flow.run_cycle(&client, None, t0, "1234").await;
    assert_eq!(rows(t0).0, 1);
    let mut d = churned_deal("96");
    d["properties"]["bpo_3"] = json!("架空の理由");
    st.lock().unwrap().results = vec![("52016159".into(), d)];
    let t1 = t0 + chrono::Duration::minutes(61);
    flow.run_cycle(&client, None, t1, "1234").await;
    let (n, p) = rows(t1);
    assert_eq!(n, 0, "{p:?}");
    assert!(
        p.iter()
            .any(|p| p.contains("架電禁止・担当者ブロック・着信拒否の会社 1 件")),
        "{p:?}"
    );
}

/// #829 の確認: 一覧で付く「かける前に確かめること」を J25 の行にも添える (会社が付いていない取引)
#[tokio::test]
async fn j25の行に一覧と同じかける前に確かめることを添える() {
    let (client, _st) = start_fake(Fake {
        results: vec![("52016159".into(), churned_deal("96"))],
        ..Default::default()
    })
    .await;
    let flow = only("J25").await;
    let t0 = at(NOW);
    flow.run_cycle(&client, None, t0, "1234").await;
    let r = flow.response(t0, |_| true);
    let t: Vec<_> = r.tasks.iter().filter(|t| t.junction == "J25").collect();
    assert_eq!(t.len(), 1, "{:?}", r.problems);
    assert!(
        t[0].action
            .contains("同じ会社の取引が架電禁止でないかは確かめていません"),
        "{}",
        t[0].action
    );
}

/// #829 の確認: 枠が余れば、24 時間の期限の前 (20 時間を過ぎた答え) から確かめ直す。
/// 後から付いた架電禁止が、期限を待たずに消え、期限がまとめて切れて行が減ることも無い
#[tokio::test]
async fn j25は期限の前から確かめ直す() {
    let (client, st) = start_fake(Fake {
        results: vec![("52016159".into(), churned_deal("96"))],
        links: vec![
            link("deals", "companies", "96", &[702]),
            link("companies", "deals", "702", &[96, 97]),
        ],
        objects: vec![(
            ("deals".into(), "97".into()),
            json!({"createdate": "2026-01-01T00:00:00Z"}),
        )],
        ..Default::default()
    })
    .await;
    let flow = only("J25").await;
    let rows = |t: chrono::DateTime<chrono::FixedOffset>| {
        flow.response(t, |_| true)
            .tasks
            .iter()
            .filter(|t| t.junction == "J25")
            .count()
    };
    let t0 = at(NOW);
    flow.run_cycle(&client, None, t0, "1234").await;
    assert_eq!(rows(t0), 1);
    st.lock().unwrap().objects = vec![(
        ("deals".into(), "97".into()),
        json!({"createdate": "2026-01-01T00:00:00Z", "bpo_3": "架空の理由"}),
    )];
    // 20 時間前は前の答えのまま
    let t1 = t0 + chrono::Duration::hours(19);
    flow.run_cycle(&client, None, t1, "1234").await;
    assert_eq!(rows(t1), 1);
    // 20 時間を過ぎた読み直しで確かめ直して消える (24 時間を待たない)
    let t2 = t0 + chrono::Duration::hours(21);
    flow.run_cycle(&client, None, t2, "1234").await;
    assert_eq!(rows(t2), 0);
}

/// D150: 1 周に確かめるのは上限まで。残りは「まだ確かめられていない」に数えて行を出さず、次の周回で確かめる
#[tokio::test]
async fn j25は1周の上限を超えた分を出さず_次の周回で確かめる() {
    use super::worker::{NOT_VERIFIED, WINBACK_CHECKS_PER_CYCLE};
    let n = WINBACK_CHECKS_PER_CYCLE + 1;
    let ids: Vec<String> = (0..n).map(|i| (9000 + i).to_string()).collect();
    let mut links = Vec::new();
    for (i, id) in ids.iter().enumerate() {
        let c = 80_000 + i as i64;
        links.push(link("deals", "companies", id, &[c]));
        links.push(link(
            "companies",
            "deals",
            &c.to_string(),
            &[id.parse().unwrap()],
        ));
    }
    let (client, _st) = start_fake(Fake {
        results: ids
            .iter()
            .map(|id| ("52016159".to_string(), churned_deal(id)))
            .collect(),
        links,
        ..Default::default()
    })
    .await;
    let flow = only("J25").await;
    let rows = |t: chrono::DateTime<chrono::FixedOffset>| {
        let r = flow.response(t, |_| true);
        let n = r.tasks.iter().filter(|t| t.junction == "J25").count();
        (n, r.problems)
    };
    let t0 = at(NOW);
    flow.run_cycle(&client, None, t0, "1234").await;
    let (shown, p) = rows(t0);
    assert_eq!(shown, WINBACK_CHECKS_PER_CYCLE);
    assert!(
        p.iter()
            .any(|p| p.contains(NOT_VERIFIED) && p.contains("1 件")),
        "{p:?}"
    );
    // 60 分おきの決まりでも、残りがあれば次の周回 (15 分後) で確かめる
    let t1 = t0 + chrono::Duration::minutes(15);
    flow.run_cycle(&client, None, t1, "1234").await;
    let (shown, p) = rows(t1);
    assert_eq!(shown, n);
    assert!(!p.iter().any(|p| p.contains(NOT_VERIFIED)), "{p:?}");
}

fn lost_deal(id: &str, owner: &str, extra: Value) -> Value {
    let mut p = json!({
        "dealname": format!("架空取引{id}"), "pipeline": "62583420", "dealstage": "155012224",
        "hubspot_owner_id": owner, "hs_v2_date_entered_current_stage": "2026-09-10T01:00:00Z"
    });
    if let (Some(p), Value::Object(e)) = (p.as_object_mut(), extra) {
        p.extend(e);
    }
    json!({"id": id, "properties": p})
}

/// D152: J11 (失注から 90 日で架電に戻す) も「再契約の先」の一覧と同じ決まりで、担当ごとに数える前に外す。
/// その取引の架電禁止・同じ会社のほかの取引の架電禁止・契約が続いている会社は数えない
#[tokio::test]
async fn j11は架電禁止と契約が続いている会社を担当ごとに数える前に外す() {
    let mut many_deals: Vec<i64> = vec![68];
    many_deals.extend(2000..2099);
    assert_eq!(many_deals.len(), super::detect::COMPANY_DEALS_LIMIT);
    let (client, st) = start_fake(Fake {
        results: vec![
            ("62583420".into(), lost_deal("61", "101", json!({}))),
            ("62583420".into(), lost_deal("62", "101", json!({}))),
            // その取引に架電禁止の理由
            (
                "62583420".into(),
                lost_deal("63", "101", json!({"bpo_3": "架空の理由"})),
            ),
            // 同じ会社のほかの取引に架電禁止の理由
            ("62583420".into(), lost_deal("64", "101", json!({}))),
            // 同じ会社に契約中の取引
            ("62583420".into(), lost_deal("65", "101", json!({}))),
            // 失注より後に同じ会社の取引ができた
            ("62583420".into(), lost_deal("66", "101", json!({}))),
            // 失注のあとに架電した (会社を確かめる前に外す)
            (
                "62583420".into(),
                lost_deal("67", "101", json!({"bpo_20": "2026-12-10"})),
            ),
            // 取引の多い会社 (契約中・新しい取引では外さず、注意を添える。D147)
            ("62583420".into(), lost_deal("68", "101", json!({}))),
        ],
        links: vec![
            link("deals", "companies", "64", &[904]),
            link("companies", "deals", "904", &[64, 74]),
            link("deals", "companies", "65", &[905]),
            link("companies", "deals", "905", &[65, 75]),
            link("deals", "companies", "66", &[906]),
            link("companies", "deals", "906", &[66, 76]),
            link("deals", "companies", "67", &[907]),
            link("companies", "deals", "907", &[67]),
            link("deals", "companies", "68", &[908]),
            link("companies", "deals", "908", &many_deals),
        ],
        objects: vec![
            (
                ("deals".into(), "74".into()),
                json!({"createdate": "2025-01-01T00:00:00Z", "bpo_4": "架空の理由"}),
            ),
            (
                ("deals".into(), "75".into()),
                json!({"createdate": "2025-01-01T00:00:00Z", "pipeline": "21596025", "dealstage": "52016155"}),
            ),
            (
                ("deals".into(), "76".into()),
                json!({"createdate": "2026-11-01T00:00:00Z"}),
            ),
        ]
        .into_iter()
        .chain((2000..2099).map(|i| {
            (
                ("deals".into(), i.to_string()),
                json!({"createdate": "2026-11-01T00:00:00Z", "pipeline": "21596025", "dealstage": "52016155"}),
            )
        }))
        .collect(),
        ..Default::default()
    })
    .await;
    let flow = only("J11").await;
    let t0 = at(NOW);
    flow.run_cycle(&client, None, t0, "1234").await;
    let r = flow.response(t0, |_| true);
    let rows: Vec<_> = r.tasks.iter().filter(|t| t.junction == "J11").collect();
    assert_eq!(rows.len(), 1, "{:?} {:?}", rows, r.problems);
    // 出るのは 61・62 (会社が付いていない) と 68 (取引の多い会社)。どれも注意つき
    assert_eq!(rows[0].count, Some(3), "{:?}", r.problems);
    assert!(
        rows[0]
            .action
            .contains("うち 3 件は、かける前に確かめることがあります"),
        "{}",
        rows[0].action
    );
    assert!(
        r.problems.iter().any(
            |p| p.contains("架電禁止・担当者ブロック・着信拒否の会社 2 件")
                && p.contains("契約が続いている会社 1 件")
                && p.contains("あとから同じ会社の取引ができた会社 1 件")
        ),
        "{:?}",
        r.problems
    );
    // 失注のあとに架電した取引は、会社を確かめない
    let asked: Vec<String> = (st.lock().unwrap().requests.iter())
        .filter(|(_, p, _)| p.contains("/associations/") && p.contains("companies"))
        .map(|(_, _, b)| b.clone())
        .collect();
    assert!(asked.iter().any(|b| b.contains("\"61\"")), "{asked:?}");
    assert!(!asked.iter().any(|b| b.contains("\"67\"")), "{asked:?}");
    // 行を開いた一覧も、周回と同じ答えで外す
    let cfg = FlowState::effective(&flow.settings(None).await);
    let pipelines = flow.pipelines().await.unwrap();
    let key = &rows[0].key;
    let m = super::members::read(
        &client,
        &cfg,
        &pipelines,
        key,
        "1234",
        t0,
        flow.rule_records("J11"),
        &[],
    )
    .await
    .unwrap();
    let ids: Vec<&str> = m.items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!((m.total, ids), (3, vec!["61", "62", "68"]));
    assert!(
        m.items[0].note.contains("取引に会社が付いていない"),
        "{:?}",
        m.items[0]
    );
    assert!(
        m.items[2]
            .note
            .contains(super::detect::MANY_COMPANY_DEALS_NOTE),
        "{:?}",
        m.items[2]
    );
    assert_eq!(m.unverified, 0);
    // 1 件だけ周回の答えが無く、その場の確かめも失敗した: 確かめられた分は並べ、残りは件数だけ返す
    // (確かめていない会社は並べない)
    st.lock().unwrap().fail_links = Some("companies".into());
    let mut prev = (*flow.rule_records("J11").unwrap()).clone();
    for r in prev.iter_mut().filter(|r| r.id == "61") {
        r.props.remove(super::detect::WINBACK);
        r.props.remove(super::detect::WINBACK_CHECKED_AT);
    }
    let m = super::members::read(
        &client,
        &cfg,
        &pipelines,
        key,
        "1234",
        t0,
        Some(Arc::new(prev)),
        &[],
    )
    .await
    .unwrap();
    let ids: Vec<&str> = m.items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!((m.total, ids, m.unverified), (2, vec!["62", "68"], 1));
}

/// D152: 1 周の上限を超えた確かめの続きは、検索を読み直さず、覚えている記録で確かめる (Search は増えない)
#[tokio::test]
async fn j11の確かめの続きは検索を読み直さない() {
    use super::worker::{NOT_VERIFIED, WINBACK_CHECKS_PER_CYCLE};
    let n = WINBACK_CHECKS_PER_CYCLE + 3;
    let ids: Vec<String> = (0..n).map(|i| (7000 + i).to_string()).collect();
    let (client, st) = start_fake(Fake {
        results: ids
            .iter()
            .map(|id| ("62583420".to_string(), lost_deal(id, "101", json!({}))))
            .collect(),
        ..Default::default()
    })
    .await;
    let flow = only("J11").await;
    let count = |t: chrono::DateTime<chrono::FixedOffset>| {
        let r = flow.response(t, |_| true);
        let c: u32 = (r.tasks.iter().filter(|t| t.junction == "J11"))
            .filter_map(|t| t.count)
            .sum();
        (c, r.problems)
    };
    let t0 = at(NOW);
    flow.run_cycle(&client, None, t0, "1234").await;
    let (c, p) = count(t0);
    assert_eq!(c as usize, WINBACK_CHECKS_PER_CYCLE);
    assert!(
        p.iter()
            .any(|p| p.contains(NOT_VERIFIED) && p.contains("3 件")),
        "{p:?}"
    );
    st.lock().unwrap().requests.clear();
    let t1 = t0 + chrono::Duration::minutes(15);
    flow.run_cycle(&client, None, t1, "1234").await;
    let (c, p) = count(t1);
    assert_eq!(c as usize, n, "{p:?}");
    assert!(!p.iter().any(|p| p.contains(NOT_VERIFIED)), "{p:?}");
    let sent: Vec<_> = (st.lock().unwrap().requests.iter())
        .filter(|(_, p, _)| p.ends_with("/search") && p.contains("deals"))
        .map(|(_, p, b)| (p.clone(), b.clone()))
        .collect();
    assert!(
        !sent.iter().any(|(_, b)| b.contains("62583420")),
        "続きで J11 の検索を読み直している: {sent:?}"
    );
}

/// D136: 同じ会社のほかの取引の一部だけが返らない回は、その取引を外して数え (朝の知らせが拾う言葉で)、
/// 次の周回で読み直す。前に確かめた結果があれば、それで出し続ける
#[tokio::test]
async fn j25は一部の取引が返らなければ外して数え_前に確かめた結果があれば使う() {
    use super::worker::NOT_VERIFIED;
    let (client, st) = start_fake(Fake {
        results: vec![("52016159".into(), churned_deal("94"))],
        links: vec![
            link("deals", "companies", "94", &[701]),
            link("companies", "deals", "701", &[94, 95]),
        ],
        // 95 は関連には残っているが、読み取りで返らない
        ..Default::default()
    })
    .await;
    let flow = only("J25").await;
    let rows = |t: chrono::DateTime<chrono::FixedOffset>| {
        let r = flow.response(t, |_| true);
        let n = r.tasks.iter().filter(|t| t.junction == "J25").count();
        (n, r.problems)
    };
    let t0 = at(NOW);
    flow.run_cycle(&client, None, t0, "1234").await;
    let (n, p) = rows(t0);
    assert_eq!(n, 0);
    assert!(
        p.iter()
            .any(|p| p.contains(NOT_VERIFIED) && p.contains("1 件")),
        "{p:?}"
    );
    // 15 分後に読み直す (60 分おきの決まりでも)。95 は解約より前に作られた取引: 出る
    st.lock().unwrap().objects = vec![(
        ("deals".into(), "95".into()),
        json!({"createdate": "2026-01-01T00:00:00Z"}),
    )];
    let t1 = t0 + chrono::Duration::minutes(15);
    flow.run_cycle(&client, None, t1, "1234").await;
    assert_eq!(rows(t1).0, 1);
    // 次の読み直しでまた返らない: 前に確かめた結果で出し続ける
    st.lock().unwrap().objects.clear();
    let t2 = t1 + chrono::Duration::minutes(61);
    flow.run_cycle(&client, None, t2, "1234").await;
    let (n, p) = rows(t2);
    assert_eq!(n, 1, "{p:?}");
    assert!(!p.iter().any(|p| p.contains(NOT_VERIFIED)), "{p:?}");
    assert!(
        p.iter().any(|p| p.contains(super::worker::CARRIED_NOTE)),
        "前の結果を使っている間も件数を出す: {p:?}"
    );
}

/// D136: 確かめた後に、返らない取引と新しい取引が同時に増えた会社は、返った新しい取引で答えを決めて消す。
/// 返らない取引が残り続けるときは、前の結果を 24 時間まで使い (件数を出す)、過ぎたら外して数える
#[tokio::test]
async fn j25は返った取引で答えが決まれば使い_前の結果は24時間まで() {
    use super::worker::{CARRIED_NOTE, NOT_VERIFIED};
    let (client, st) = start_fake(Fake {
        results: vec![("52016159".into(), churned_deal("94"))],
        links: vec![
            link("deals", "companies", "94", &[701]),
            link("companies", "deals", "701", &[94]),
        ],
        ..Default::default()
    })
    .await;
    let flow = only("J25").await;
    let rows = |t: chrono::DateTime<chrono::FixedOffset>| {
        let r = flow.response(t, |_| true);
        let n = r.tasks.iter().filter(|t| t.junction == "J25").count();
        (n, r.problems)
    };
    let t0 = at(NOW);
    flow.run_cycle(&client, None, t0, "1234").await;
    assert_eq!(rows(t0).0, 1, "新しい取引は無い");
    // 返らない取引 96 が増えた: 前の結果で出し、件数を出す
    st.lock().unwrap().links[1] = link("companies", "deals", "701", &[94, 96]);
    let t1 = t0 + chrono::Duration::minutes(61);
    flow.run_cycle(&client, None, t1, "1234").await;
    let (n, p) = rows(t1);
    assert_eq!(n, 1);
    assert!(p.iter().any(|p| p.contains(CARRIED_NOTE)), "{p:?}");
    // 24 時間を過ぎても 96 が返らない: 外して数える
    let t2 = t0 + chrono::Duration::hours(25);
    flow.run_cycle(&client, None, t2, "1234").await;
    let (n, p) = rows(t2);
    assert_eq!(n, 0);
    assert!(p.iter().any(|p| p.contains(NOT_VERIFIED)), "{p:?}");
    // 返らない 96 のほかに、解約より後に作られた 97 が読めた: 新しい取引があると決まって出ない
    {
        let mut f = st.lock().unwrap();
        f.links[1] = link("companies", "deals", "701", &[94, 96, 97]);
        f.objects = vec![(
            ("deals".into(), "97".into()),
            json!({"createdate": "2026-11-01T00:00:00Z"}),
        )];
    }
    let t3 = t2 + chrono::Duration::minutes(15);
    flow.run_cycle(&client, None, t3, "1234").await;
    let (n, p) = rows(t3);
    assert_eq!(n, 0);
    assert!(
        !p.iter()
            .any(|p| p.contains(NOT_VERIFIED) || p.contains(CARRIED_NOTE)),
        "{p:?}"
    );
}

/// D136: 次の契約 (J24c) も、返った取引に次の契約があれば、返らない取引が残っていても消す。
/// 決まらなければ前の結果を 24 時間まで使い、過ぎたら外して数える
#[tokio::test]
async fn j24cは返った取引に次の契約があれば消し_前の結果は24時間まで() {
    use super::worker::{CARRIED_NOTE, NOT_VERIFIED};
    let renewed = json!({"id": "80", "properties": {
        "dealname": "架空取引80", "pipeline": "21596025", "dealstage": "66848546",
        "hs_v2_date_entered_current_stage": "2026-12-11T01:00:00Z", "contract_start_date": "2026-09-20"
    }});
    let (client, st) = start_fake(Fake {
        results: vec![("66848546".into(), renewed)],
        links: vec![
            link("deals", "companies", "80", &[702]),
            link("companies", "deals", "702", &[80]),
        ],
        ..Default::default()
    })
    .await;
    let flow = only("J24c").await;
    let rows = |t: chrono::DateTime<chrono::FixedOffset>| {
        let r = flow.response(t, |_| true);
        (r.tasks.len(), r.problems)
    };
    let t0 = at(NOW);
    flow.run_cycle(&client, None, t0, "1234").await;
    assert_eq!(rows(t0).0, 1, "次の契約は無い");
    // 返らない取引 81 が増えた: 前の結果で出し、件数を出す
    st.lock().unwrap().links[1] = link("companies", "deals", "702", &[80, 81]);
    let t1 = t0 + chrono::Duration::minutes(61);
    flow.run_cycle(&client, None, t1, "1234").await;
    let (n, p) = rows(t1);
    assert_eq!(n, 1);
    assert!(p.iter().any(|p| p.contains(CARRIED_NOTE)), "{p:?}");
    // 返らない 81 のほかに、次の契約 82 が読めた: 消える
    {
        let mut f = st.lock().unwrap();
        f.links[1] = link("companies", "deals", "702", &[80, 81, 82]);
        f.objects = vec![(
            ("deals".into(), "82".into()),
            json!({"pipeline": "21596025", "dealstage": "52016155", "contract_start_date": "2026-12-20"}),
        )];
    }
    let t2 = t1 + chrono::Duration::minutes(61);
    flow.run_cycle(&client, None, t2, "1234").await;
    let (n, p) = rows(t2);
    assert_eq!(n, 0, "{p:?}");
    // 次の契約が消え、返らない 81 だけが残ったまま 24 時間を過ぎた: 外して数える
    {
        let mut f = st.lock().unwrap();
        f.links[1] = link("companies", "deals", "702", &[80, 81]);
        f.objects.clear();
    }
    let t3 = t0 + chrono::Duration::hours(25);
    flow.run_cycle(&client, None, t3, "1234").await;
    let (n, p) = rows(t3);
    assert_eq!(n, 0);
    assert!(p.iter().any(|p| p.contains(NOT_VERIFIED)), "{p:?}");
}

/// D136: キャンセルは返った取引だけでは決めない (返らない取引が計上し直しの契約なら答えが逆になる)。
/// 前に全部を確かめた結果を 24 時間まで使い (件数を出す)、過ぎたら外して数える。外した取引は次の周回で読み直す
#[tokio::test]
async fn j17のキャンセルは返った取引だけで決めず_前の結果を24時間まで使う() {
    use super::worker::{CARRIED_NOTE, NOT_VERIFIED};
    let fresh = json!({"id": "70", "properties": {
        "dealname": "架空取引70", "pipeline": "21596025", "dealstage": "52016153",
        "hs_v2_date_entered_current_stage": "2026-12-08T01:00:00Z", "contract_start_date": "2026-12-10"
    }});
    let booking = |id: &str, stage: &str, created: &str| {
        (
            ("deals".to_string(), id.to_string()),
            json!({"pipeline": "22417753", "dealstage": stage, "contract_start_date": "2026-12-10", "createdate": created}),
        )
    };
    // 計上 71 → キャンセル 72 → 計上し直し 73 (契約は続いている)
    let all = vec![
        booking("71", "900002", "2026-12-01T00:00:00Z"),
        booking("72", "53282380", "2026-12-02T00:00:00Z"),
        booking("73", "900002", "2026-12-03T00:00:00Z"),
    ];
    let (client, st) = start_fake(Fake {
        results: vec![("52016153".into(), fresh)],
        links: vec![
            link("deals", "companies", "70", &[703]),
            link("companies", "deals", "703", &[70, 71, 72, 73]),
        ],
        objects: all.clone(),
        ..Default::default()
    })
    .await;
    let flow = only("J17").await;
    let rows = |t: chrono::DateTime<chrono::FixedOffset>| {
        let r = flow.response(t, |_| true);
        (r.tasks.len(), r.problems)
    };
    let t0 = at(NOW);
    flow.run_cycle(&client, None, t0, "1234").await;
    assert_eq!(rows(t0).0, 1, "計上し直したので出る");
    // 73 が返らない: 返った 71・72 だけならキャンセルに見えるが、決めずに前の結果で出す
    st.lock().unwrap().objects = all[..2].to_vec();
    let t1 = t0 + chrono::Duration::minutes(61);
    flow.run_cycle(&client, None, t1, "1234").await;
    let (n, p) = rows(t1);
    assert_eq!(n, 1, "{p:?}");
    assert!(p.iter().any(|p| p.contains(CARRIED_NOTE)), "{p:?}");
    // 外した取引は次の周回 (15 分後) で読み直す
    let before = st.lock().unwrap().requests.len();
    let t2 = t1 + chrono::Duration::minutes(15);
    flow.run_cycle(&client, None, t2, "1234").await;
    assert!(
        st.lock().unwrap().requests[before..]
            .iter()
            .any(|(_, p, _)| p == "/crm/v4/associations/companies/deals/batch/read"),
        "次の周回で読み直す"
    );
    // 26 時間後も返らない: 外して数える
    let t3 = t0 + chrono::Duration::hours(26);
    flow.run_cycle(&client, None, t3, "1234").await;
    let (n, p) = rows(t3);
    assert_eq!(n, 0);
    assert!(p.iter().any(|p| p.contains(NOT_VERIFIED)), "{p:?}");
}

/// D136: キャンセル・次の契約を見る決まりは、同じ会社の取引を一度も確かめていない取引を出さない。
/// 一部だけ返らない回の結果は覚えに入れず、前に確かめた結果で出し続ける
#[tokio::test]
async fn 次の契約とキャンセルは一度も確かめていない取引を出さず_前に確かめた結果は残す() {
    use super::worker::NOT_VERIFIED;
    let renewed = json!({"id": "80", "properties": {
        "dealname": "架空取引80", "pipeline": "21596025", "dealstage": "66848546",
        "hs_v2_date_entered_current_stage": "2026-12-11T01:00:00Z", "contract_start_date": "2026-09-20"
    }});
    let fresh = json!({"id": "70", "properties": {
        "dealname": "架空取引70", "pipeline": "21596025", "dealstage": "52016153",
        "hs_v2_date_entered_current_stage": "2026-12-08T01:00:00Z", "contract_start_date": "2026-12-10"
    }});
    let (client, st) = start_fake(Fake {
        results: vec![
            ("66848546".into(), renewed),
            ("52016153".into(), fresh),
        ],
        links: vec![
            link("deals", "companies", "80", &[702]),
            link("deals", "companies", "70", &[703]),
            link("companies", "deals", "702", &[80]),
            link("companies", "deals", "703", &[70, 71]),
        ],
        // 71 は同じ会社の計上の取引 (キャンセルでない)
        objects: vec![(
            ("deals".into(), "71".into()),
            json!({"pipeline": "22417753", "dealstage": "900002", "contract_start_date": "2026-12-10"}),
        )],
        fail_links: Some("deals/companies".into()),
        ..Default::default()
    })
    .await;
    let flow = Arc::new(FlowState::new(true));
    let mut cfg = config();
    for r in &mut cfg.rules {
        r.enabled = r.id == "J24c" || r.id == "J17";
    }
    flow.set_settings(StoredSettings {
        config: Some(cfg),
        ..Default::default()
    })
    .await;
    let rows = |t: chrono::DateTime<chrono::FixedOffset>| {
        let r = flow.response(t, |_| true);
        let mut v: Vec<String> = r.tasks.iter().map(|t| t.junction.clone()).collect();
        v.sort();
        (v, r.problems)
    };
    // 会社の取引を一度も読めていない: どちらも出さず、件数を出す
    let t0 = at(NOW);
    flow.run_cycle(&client, None, t0, "1234").await;
    let (v, p) = rows(t0);
    assert!(v.is_empty(), "{v:?}");
    assert_eq!(
        p.iter().filter(|p| p.contains(NOT_VERIFIED)).count(),
        2,
        "{p:?}"
    );
    // 読めた: 次の契約が無い・キャンセルでないので、両方出る
    st.lock().unwrap().fail_links = None;
    let t1 = t0 + chrono::Duration::minutes(15);
    flow.run_cycle(&client, None, t1, "1234").await;
    assert_eq!(rows(t1).0, ["J17", "J24c"]);
    // 61 分後に読み直す: 会社の関連を読めない・71 が返らない。前に確かめた結果で両方出し続ける
    st.lock().unwrap().objects.clear();
    let t2 = t1 + chrono::Duration::minutes(61);
    flow.run_cycle(&client, None, t2, "1234").await;
    assert_eq!(rows(t2).0, ["J17", "J24c"]);
    st.lock().unwrap().fail_links = Some("deals/companies".into());
    let t3 = t2 + chrono::Duration::minutes(61);
    flow.run_cycle(&client, None, t3, "1234").await;
    let (v, p) = rows(t3);
    assert_eq!(v, ["J17", "J24c"], "{p:?}");
    assert!(!p.iter().any(|p| p.contains(NOT_VERIFIED)), "{p:?}");
}

/// D134: 取引が 100 件以上付いた会社では、同じ会社の新しい取引で消さず、注意を添えて出す
#[tokio::test]
async fn j25は取引の多い会社では新しい取引で消さず注意を添える() {
    let mut deals: Vec<i64> = vec![94, 95];
    deals.extend(1000..1098);
    assert_eq!(deals.len(), super::detect::COMPANY_DEALS_LIMIT);
    let (client, st) = start_fake(Fake {
        results: vec![("52016159".into(), churned_deal("94"))],
        links: vec![
            link("deals", "companies", "94", &[701]),
            link("companies", "deals", "701", &deals),
        ],
        // 取引の多い会社は、架電禁止を確かめるために全部読む (D150)
        objects: std::iter::once((
            ("deals".into(), "95".into()),
            json!({"createdate": "2026-10-01T00:00:00Z"}),
        ))
        .chain((1000..1098).map(|i| {
            (
                ("deals".into(), i.to_string()),
                json!({"createdate": "2026-01-01T00:00:00Z"}),
            )
        }))
        .collect(),
        ..Default::default()
    })
    .await;
    let flow = only("J25").await;
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    let r = flow.response(at(NOW), |_| true);
    let t: Vec<_> = r.tasks.iter().filter(|t| t.junction == "J25").collect();
    assert_eq!(t.len(), 1, "{:?}", r.problems);
    assert!(
        t[0].action.contains(super::detect::MANY_COMPANY_DEALS_NOTE),
        "{}",
        t[0].action
    );
    // 新しい取引の見分けでは取引の多い会社の取引を読まず、読むのは架電禁止を確かめる 1 回だけ (D150。100 件ずつ)
    let reads: Vec<String> = (st.lock().unwrap().requests.iter())
        .filter(|(_, p, _)| p == "/crm/v3/objects/deals/batch/read")
        .map(|(_, _, b)| b.clone())
        .collect();
    assert_eq!(reads.len(), 1, "{reads:?}");
    assert!(reads[0].contains("bpo_3"), "{}", reads[0]);
}

/// D134: 同じ会社の取引 (キャンセル・次の契約) も、取引の多い会社では見分けに使わない
#[tokio::test]
async fn 同じ会社の取引は取引の多い会社では読まずに印を付ける() {
    let mut deals: Vec<i64> = vec![1];
    deals.extend(1000..1099);
    let (client, st) = start_fake(Fake {
        links: vec![
            link("deals", "companies", "1", &[701]),
            link("deals", "companies", "2", &[702]),
            link("companies", "deals", "701", &deals),
            link("companies", "deals", "702", &[2, 21]),
        ],
        objects: vec![(
            ("deals".into(), "21".into()),
            json!({"pipeline": "21596025"}),
        )],
        ..Default::default()
    })
    .await;
    let ids = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let mut stats = Default::default();
    let got = super::read::company_deals(&client, &ids(&["1", "2"]), &mut stats)
        .await
        .unwrap();
    assert!(got["1"].many && got["1"].deals.is_none());
    assert!(!got["2"].many);
    assert_eq!(got["2"].deals.as_ref().map(|d| d.len()), Some(1));
    let read: Vec<String> = (st.lock().unwrap().requests.iter())
        .filter(|(_, p, _)| p == "/crm/v3/objects/deals/batch/read")
        .map(|(_, _, b)| b.clone())
        .collect();
    assert!(read.iter().all(|b| !b.contains("\"1000\"")), "{read:?}");
}

/// D133: J20 は結び付いた求人の公開の状態を読み、公開中の求人があれば出さない (D241)。
/// 求人を読めなければ今の形のまま出し、画面に知らせる
#[tokio::test]
async fn j20は公開中の求人を読み_読めなければ今の形で出す() {
    let deal = json!({"id": "92", "properties": {
        "dealname": "架空取引92", "pipeline": "21596025", "dealstage": "52016154",
        "hs_v2_date_entered_current_stage": "2026-12-10T01:00:00Z", "consultant": "201"
    }});
    let listing = |id: &str, status: &str| {
        (
            ("0-420".to_string(), id.to_string()),
            json!({"kyuujin_status": status}),
        )
    };
    let (client, st) = start_fake(Fake {
        results: vec![("52016154".into(), deal)],
        links: vec![link("deals", "0-420", "92", &[11, 12])],
        objects: vec![listing("11", "公開中"), listing("12", "公開終了")],
        ..Default::default()
    })
    .await;
    let flow = only("J20").await;
    let action = |t: chrono::DateTime<chrono::FixedOffset>| {
        let r = flow.response(t, |_| true);
        let a: Vec<String> = r.tasks.iter().map(|t| t.action.clone()).collect();
        (a, r.problems)
    };
    let t0 = at(NOW);
    flow.run_cycle(&client, None, t0, "1234").await;
    let (a, _) = action(t0);
    assert!(a.is_empty(), "{a:?}");
    // 求人を読めない: 前に読めた状態で出す (揺れない)
    st.lock().unwrap().fail_links = Some("deals/0-420".into());
    let t1 = t0 + chrono::Duration::minutes(15);
    flow.run_cycle(&client, None, t1, "1234").await;
    let (a, problems) = action(t1);
    assert!(a.is_empty(), "{a:?}");
    assert!(
        problems
            .iter()
            .any(|p| p.contains("求人の公開の状態を読めなかった")),
        "{problems:?}"
    );
    // 一度も読めていない取引は今の形のまま出す
    let deal = st.lock().unwrap().results[0].1.clone();
    let (client, st) = start_fake(Fake {
        results: vec![("52016154".into(), deal)],
        fail_links: Some("deals/0-420".into()),
        ..Default::default()
    })
    .await;
    let flow = only("J20").await;
    flow.run_cycle(&client, None, t0, "1234").await;
    let a: Vec<String> = (flow.response(t0, |_| true).tasks.iter())
        .map(|t| t.action.clone())
        .collect();
    assert_eq!(a, ["求人の初稿・レビューを済ませて掲載する"]);
    drop(st);
}

/// D135: 普段の周回で Search の目安の上限 (30 回) を使い切っても、範囲より前の件数は別の枠 (1 周 6 回) で数える。
/// 混んでいる (429) ときは、その周回の残りを数えない
#[tokio::test]
async fn 範囲より前の件数は普段とは別の枠で数え_429ならその周回の残りを数えない() {
    use super::worker::{CYCLE_SEARCH_BUDGET, RANGE_SEARCH_BUDGET};
    // 窓の広い Search は total を 20,000 にして割らせ、普段の周回の Search を増やす
    let (client, st) = start_fake(Fake {
        big_wider_than: Some(20 * 24 * 3600 * 1000),
        ..Default::default()
    })
    .await;
    let flow = flow_with_config().await;
    let s = flow.run_cycle(&client, None, at(NOW), "1234").await;
    assert!(
        s.searches - s.range_searches > CYCLE_SEARCH_BUDGET,
        "普段の分が上限を超える見本にする: {s:?}"
    );
    assert!(
        (1..=RANGE_SEARCH_BUDGET).contains(&s.range_searches),
        "{s:?}"
    );
    // 記録を読んで数える決まりは、枠で止めたら「途中まで」と出す
    let r = flow.response(at(NOW), |_| true);
    let cut = |p: &String| p.contains("古い取引は件数が多く") && p.contains("途中まで");
    let label = "続きの契約の条件を確かめる";
    // 次の周回からは、ほかの決まりが枠を使い終わっているので、枠の全部で読む
    let mut told = r.problems.iter().any(|p| cut(p));
    for i in 1..8 {
        let t = at(NOW) + chrono::Duration::minutes(15 * i);
        let s = flow.run_cycle(&client, None, t, "1234").await;
        assert!(s.range_searches <= RANGE_SEARCH_BUDGET, "{s:?}");
        let r = flow.response(t, |_| true);
        told |= r.problems.iter().any(|p| cut(p) && p.contains(label));
    }
    assert!(told);
    // 429: 数え始めた 1 回目で止め、残りの決まりは次の周回に回す
    let (client, st2) = start_fake(Fake {
        rate_limited: Some("\"limit\":1}".into()),
        ..Default::default()
    })
    .await;
    let flow = flow_with_config().await;
    let s = flow.run_cycle(&client, None, at(NOW), "1234").await;
    // (記録を読んで数える決まりの 1 回が、先に入ることがある)
    assert!(s.range_searches <= 2, "{s:?}");
    let limited = st2
        .lock()
        .unwrap()
        .requests
        .iter()
        .filter(|(_, _, b)| b.contains("\"limit\":1}"))
        .count();
    assert_eq!(limited, 1);
    drop(st);
}

/// 応募の報告 (J21b) は HubSpot を読まず、渡された記録で出す。読めない間は理由を出し、1 時間で出すのをやめる
#[tokio::test]
async fn hr_hrの中の計算から受け取る決まりは渡された記録で出し_読めなければ理由を出す() {
    use super::detect::FlowRecord;
    use super::rules::RecordSource::ApplicantReports as REPORTS;
    let (client, st) = start_fake(Fake::default()).await;
    let flow = flow_with_config().await;
    assert!(flow.uses(REPORTS, None).await);
    let rows =
        |r: &super::FlowTasksResponse| r.tasks.iter().filter(|t| t.junction == "J21b").count();
    let told = |r: &super::FlowTasksResponse| {
        r.problems
            .iter()
            .find(|p| p.contains("「応募の報告」"))
            .cloned()
    };
    let t0 = at(NOW);
    // まだ確かめていない: 0 件と読ませない。ほかの決まりは待たせない
    flow.run_cycle(&client, None, t0, "1234").await;
    let r = flow.response(t0, |_| true);
    assert_eq!(rows(&r), 0);
    assert!(told(&r).unwrap().contains("まだ確かめていません"));
    assert!(!r.as_of.is_empty());

    let since = (t0.date_naive() - chrono::Duration::days(5)).to_string();
    let rec = FlowRecord {
        id: "11".into(),
        title: "架空の取引".into(),
        props: [
            ("unreported_since".to_string(), since),
            ("consultant".to_string(), "201".to_string()),
        ]
        .into(),
        ..Default::default()
    };
    flow.feed(REPORTS, Ok((vec![rec.clone()], vec![])));
    flow.run_cycle(&client, None, t0 + chrono::Duration::minutes(15), "1234")
        .await;
    let r = flow.response(t0, |_| true);
    assert_eq!((rows(&r), told(&r)), (1, None));
    // 読めない周回: 前の結果と理由。1 時間を過ぎたら出さない
    for (min, want) in [(30, 1), (80, 0)] {
        flow.feed(REPORTS, Err("読めません".into()));
        flow.run_cycle(&client, None, t0 + chrono::Duration::minutes(min), "1234")
            .await;
        let r = flow.response(t0, |_| true);
        assert_eq!(rows(&r), want, "{min}");
        assert!(told(&r).unwrap().contains("読めません"));
    }
    // 記録が見つかれば消える
    flow.feed(
        REPORTS,
        Ok((vec![rec], vec!["集計は 12/16 の分です".into()])),
    );
    flow.run_cycle(&client, None, t0 + chrono::Duration::minutes(90), "1234")
        .await;
    let r = flow.response(t0, |_| true);
    assert_eq!(
        (rows(&r), told(&r).as_deref()),
        (1, Some("「応募の報告」: 集計は 12/16 の分です"))
    );
    flow.feed(REPORTS, Ok((vec![], vec![])));
    flow.run_cycle(&client, None, t0 + chrono::Duration::minutes(95), "1234")
        .await;
    let r = flow.response(t0, |_| true);
    assert_eq!((rows(&r), told(&r)), (0, None));
    // この決まりのために HubSpot は読まない
    assert!(!st
        .lock()
        .unwrap()
        .requests
        .iter()
        .any(|(_, _, b)| b.contains("unreported_since")));
}

/// D182: 申込書の計算ができないこと・計算の注意は、商談の担当に出す「成約へ移す」の名前でも出す
#[tokio::test]
async fn 申込書の計算の注意は成約へ移すの担当にも見える() {
    use super::rules::RecordSource::OrderReturned;
    let (client, _st) = start_fake(Fake::default()).await;
    let flow = flow_with_config().await;
    let told = |label: &str, why: &str| {
        (flow.response(at(NOW), |_| true).problems.iter())
            .any(|p| p.starts_with(&format!("「{label}」")) && p.contains(why))
    };
    for (fed, why) in [
        (Err("読めません".to_string()), "読めません"),
        (
            Ok((vec![], vec!["一部だけです".to_string()])),
            "一部だけです",
        ),
    ] {
        flow.feed(OrderReturned, fed);
        flow.run_cycle(&client, None, at(NOW), "1234").await;
        assert!(told("申込書が返ってきた", why), "{why}");
        assert!(told("成約へ移す", why), "{why}");
    }
}

#[tokio::test]
async fn 担当ごとの件数は周回のあとに全員をまとめて数え_次の周回で出す() {
    let owner_deal = json!({"id": "70", "properties": {
        "dealname": "架空取引70", "pipeline": "753186575", "dealstage": "1095387442",
        "hubspot_owner_id": "101", "hubspot_owner_assigneddate": "2026-12-01T01:00:00Z"
    }});
    let (client, st) = start_fake(Fake {
        results: vec![("\"101\"".into(), owner_deal)],
        // 預かり (J03) の 1,000 件より少ない
        totals: vec![("\"101\"".into(), 234)],
        ..Default::default()
    })
    .await;
    let flow = flow_with_config().await;
    let told = |r: &super::FlowTasksResponse| {
        r.problems
            .iter()
            .any(|p| p.contains("2 人のうち 2 人はまだ数えていません"))
    };
    // 1 周目: まだ数えていないことを画面に書く
    let mut t = at(NOW);
    flow.run_cycle(&client, None, t, "1234").await;
    let r = flow.response(t, |x| x.junction == "J04");
    assert!(r.tasks.is_empty() && told(&r), "{:?}", r.problems);
    // この件数から預かりを見つける決まり (J03) も、まだ分からないと書く
    assert!(
        r.problems.iter().any(|p| {
            p.contains("取り込んだリストを配る") && p.contains(super::worker::NOT_COUNTED)
        }),
        "{:?}",
        r.problems
    );
    // 途中で読めなければ、次の周回にそう書き、周回のあとに数え直す
    st.lock().unwrap().fail = Some("hubspot_owner_assigneddate".into());
    flow.count_owners(&client, t).await;
    st.lock().unwrap().fail = None;
    t += chrono::Duration::minutes(15);
    flow.run_cycle(&client, None, t, "1234").await;
    let r = flow.response(t, |_| true);
    assert!(told(&r), "{:?}", r.problems);
    assert!(
        r.problems
            .iter()
            .any(|p| p.contains("配ったリストに架電する") && p.contains("読めなかった")),
        "{:?}",
        r.problems
    );
    // 全員を 1 回で数え、次の周回で出る (担当者 2 人と、退職した人の名前のまま・担当が空の取引の分。
    // 偽物に退職した人はいないので、担当が空の分の 1 回だけ。D193)。
    // 前の回で読めなかったのは J04 だけ (ほかは数え終えている) なので、J04 の 3 回
    assert_eq!(flow.count_owners(&client, t).await.searches, 3);
    t += chrono::Duration::minutes(15);
    flow.run_cycle(&client, None, t, "1234").await;
    let r = flow.response(t, |x| x.junction == "J04");
    assert!(
        !r.problems
            .iter()
            .any(|p| p.contains(super::worker::NOT_COUNTED)
            || p.contains("配ったリストに架電する")),
        "{:?}",
        r.problems
    );
    // その日はもう数えず、次の日の 7 時を過ぎたら数え直す
    assert_eq!(flow.count_owners(&client, t).await.searches, 0);
    for (next, searches) in [
        ("2026-12-17T06:50:00+09:00", 0),
        // 次の日は、担当ごとに数える決まり (J04・J04d・J04e) を 3 回ずつと、再架電日が来た取引のまとめ読み 1 回 (D247)、
        // 全部で 1 行の決まり (J04h・J04j は 1 回ずつ、J04i は空の分と日付が過ぎた分を、ほかのステージ・電話済みの未済 (項目 2 つ) ごとに 6 回、
        // 応募と会計ソフトへの計上の前から残っている分は 1 回ずつ)。会計ソフトへの計上のほかは、
        // 半年より前の件数も出すので 2 倍 (9 回増える。D273)
        ("2026-12-17T07:05:00+09:00", 29),
    ] {
        flow.run_cycle(&client, None, at(next), "1234").await;
        assert_eq!(
            flow.count_owners(&client, at(next)).await.searches,
            searches
        );
    }
    let task = r.tasks.into_iter().next().expect("J04 が出ない");
    assert_eq!(task.key, "J04:owner:101");
    assert_eq!(task.count, Some(234));
    assert_eq!(task.assignee_email.as_deref(), Some("fs1@example.com"));
    // 記録は担当者 1 人につき 1 件だけ読む (limit 1)
    let bodies: Vec<String> = st
        .lock()
        .unwrap()
        .requests
        .iter()
        .filter(|(_, p, b)| {
            p.ends_with("/search")
                && b.contains("hubspot_owner_assigneddate")
                && b.contains("\"101\"")
        })
        .map(|(_, _, b)| b.clone())
        .collect();
    assert!(!bodies.is_empty());
    for b in &bodies {
        let v: Value = serde_json::from_str(b).unwrap();
        assert_eq!(v["limit"], 1);
        assert_eq!(v["sorts"][0]["propertyName"], "hubspot_owner_assigneddate");
    }
    // 件数が 0 の担当者 (201) の行は出さない
    let r = flow.response(t, |x| x.junction == "J04");
    assert_eq!(r.tasks.len(), 1);
}

/// 検索の、担当の条件の比べ方 (段階の条件も IN なので、文字の有無では見分けられない)
fn owner_op(body: &Value) -> String {
    (body["filterGroups"][0]["filters"]
        .as_array()
        .unwrap()
        .iter())
    .find(|f| f["propertyName"] == "hubspot_owner_id")
    .and_then(|f| f["operator"].as_str())
    .unwrap()
    .to_string()
}

/// D193: 退職した人の名前のまま・担当が空の未架電の取引を、J04 と同じ条件で数える。
/// 担当の「空でない」を「退職した人のどれか (100 人ずつ)」と「空」に置き換えるだけなので、条件の数は担当 1 人の数え方と同じ
#[tokio::test]
async fn 退職した人と担当が空の取引をj04と同じ条件で数える() {
    let deal = json!({"id": "71", "properties": {
        "dealname": "架空取引71", "pipeline": "753186575", "dealstage": "1095387442",
        "hubspot_owner_id": "401", "hubspot_owner_assigneddate": "2026-12-01T01:00:00Z",
        "createdate": "2026-11-20T01:00:00Z"
    }});
    let (client, st) = start_fake(Fake {
        results: vec![("\"filterGroups\"".into(), deal)],
        // 先に当たったものを使う: 401 を含む回は 3 件、ほかの退職した人の回は 0 件、担当が空の回は 2 件
        totals: vec![
            ("\"401\"".into(), 3),
            ("\"300\"".into(), 0),
            ("NOT_HAS_PROPERTY".into(), 2),
        ],
        ..Default::default()
    })
    .await;
    let cfg = config();
    let (rules, _) = resolve(&cfg, &real_like());
    let j04 = rules.iter().find(|r| r.rule.id == "J04").unwrap();
    let (d, y) = cfg.holiday_set();
    let cal = super::detect::BusinessCalendar::new(d, y);
    let mut stats = super::read::ReadStats::default();
    // 退職した人が 101 人 (100 人ずつなので 2 回に分かれる)
    let mut retired: Vec<String> = (300..400).map(|i| i.to_string()).collect();
    retired.push("401".into());
    let recs = super::read::count_orphans(
        &client,
        j04,
        &real_like(),
        at(NOW).date_naive(),
        &cal,
        cfg.lookback_days,
        "hubspot_owner_id",
        &retired,
        None,
        &mut stats,
    )
    .await
    .unwrap();
    // 退職した人の分 (100 人の分は 0 件、401 の分は 3 件) と、担当が空の分 (2 件)
    let kinds: Vec<(Option<&str>, Option<u32>, Option<&str>)> = recs
        .iter()
        .map(|r| {
            (
                r.prop(super::read::ORPHAN_KIND),
                r.weight,
                r.prop("hubspot_owner_id"),
            )
        })
        .collect();
    assert_eq!(
        kinds,
        [
            (Some(super::read::ORPHAN_RETIRED), Some(3), None),
            (Some(super::read::ORPHAN_EMPTY), Some(2), None)
        ]
    );
    let bodies: Vec<Value> = (st.lock().unwrap().requests.iter())
        .filter(|(_, p, _)| p.ends_with("/search"))
        .map(|(_, _, b)| serde_json::from_str(b).unwrap())
        .collect();
    assert_eq!(bodies.len() as u32, stats.searches);
    // 退職した人の分は、見る範囲より前と後に分けて数える (範囲より前の件数から外すため)
    assert_eq!(
        bodies.len(),
        4,
        "退職した人の 1 回目は 0 件なので 1 回だけ + 2 回目は範囲の前後 + 担当が空 1 回"
    );
    // 担当が空の分は、担当が付いたことの無い取引も数えるので、始まりを作成日にする (判定には始まりの項目で渡す)
    assert_eq!(
        recs[1].prop("hubspot_owner_assigneddate"),
        Some("2026-11-20T01:00:00Z")
    );
    assert_eq!(
        recs[0].prop("hubspot_owner_assigneddate"),
        Some("2026-12-01T01:00:00Z")
    );
    // 範囲より前の分の検索 (退職した人の 2 回と、担当が空の 1 回) は、下限が 2000 年
    let mut old_bodies = 0;
    for b in &bodies {
        let empty = owner_op(b) == "NOT_HAS_PROPERTY";
        let time = if empty {
            "createdate"
        } else {
            "hubspot_owner_assigneddate"
        };
        assert_eq!(b["sorts"][0]["propertyName"], time);
        // 退職した人の分も担当が空の分も、古い取引を数える (下限は 2000 年)
        let lo: i64 = (b["filterGroups"][0]["filters"].as_array().unwrap().iter())
            .find(|f| f["operator"] == "GTE")
            .and_then(|f| f["value"].as_str()?.parse().ok())
            .unwrap();
        let cutoff = at("2016-12-17T00:00:00+09:00").timestamp_millis();
        if lo < cutoff {
            old_bodies += 1;
        }
        for g in b["filterGroups"].as_array().unwrap() {
            let filters = g["filters"].as_array().unwrap();
            assert!(filters.len() <= 6, "{filters:?}");
            let ranges: Vec<&Value> = filters
                .iter()
                .filter(|f| f["operator"] == "GTE" || f["operator"] == "LTE")
                .collect();
            assert!(
                ranges.len() == 2 && ranges.iter().all(|f| f["propertyName"] == time),
                "{filters:?}"
            );
            let owner: Vec<&Value> = filters
                .iter()
                .filter(|f| f["propertyName"] == "hubspot_owner_id")
                .collect();
            assert_eq!(owner.len(), 1, "{filters:?}");
            assert_ne!(owner[0]["operator"], "HAS_PROPERTY");
            if owner[0]["operator"] == "IN" {
                assert!(owner[0]["values"].as_array().unwrap().len() <= 100);
            } else {
                assert_eq!(owner[0]["operator"], "NOT_HAS_PROPERTY");
            }
        }
    }
    assert_eq!(old_bodies, 3);
}

/// D193: 退職・空の件数の行を開くと (「取引を並べる」)、退職した人の分 (担当が付いた日から) と
/// 担当が空の分 (作成日から) を、数えたときと同じ条件で並べる
#[tokio::test]
async fn 退職と空の行を開くと退職した人の分も並ぶ() {
    let deal = |id: &str, owner: &str| {
        json!({"id": id, "properties": {
            "dealname": format!("架空取引{id}"), "pipeline": "753186575", "dealstage": "1095387442",
            "hubspot_owner_id": owner, "hubspot_owner_assigneddate": "2026-12-01T01:00:00Z",
            "createdate": "2026-11-20T01:00:00Z"
        }})
    };
    let (client, st) = start_fake(Fake {
        results: vec![
            ("\"401\"".into(), deal("81", "401")),
            ("\"createdate\",\"operator\":\"GTE\"".into(), deal("82", "")),
        ],
        ..Default::default()
    })
    .await;
    let mut cfg = config();
    for r in &mut cfg.rules {
        r.enabled = true;
    }
    let m = super::members::read(
        &client,
        &cfg,
        &real_like(),
        "J04:owner:none",
        "1234",
        at(NOW),
        None,
        &["401".to_string()],
    )
    .await
    .unwrap();
    let ids: Vec<&str> = m.items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, ["82", "81"], "作成日の早い順");
    assert_eq!(m.items[0].since, "2026-11-20");
    let bodies: Vec<Value> = (st.lock().unwrap().requests.iter())
        .filter(|(_, p, _)| p.ends_with("/search"))
        .map(|(_, _, b)| serde_json::from_str(b).unwrap())
        .collect();
    let ops: Vec<String> = bodies.iter().map(owner_op).collect();
    assert_eq!(ops, ["IN", "NOT_HAS_PROPERTY"], "{bodies:?}");
    assert!(bodies[0].to_string().contains("hubspot_owner_assigneddate"));
    // どちらも、数えたときと同じく古い取引まで並べる (下限は 2000 年)
    let year_ago = at("2025-12-16T00:00:00+09:00").timestamp_millis();
    for b in &bodies {
        let lo: i64 = (b["filterGroups"][0]["filters"].as_array().unwrap().iter())
            .find(|f| f["operator"] == "GTE")
            .and_then(|f| f["value"].as_str()?.parse().ok())
            .unwrap();
        assert!(lo < year_ago, "{b}");
    }
}

#[tokio::test]
async fn 確かめた役割は決まりの表の役割より先に使い_読めなければproblemsに出す() {
    let mut s = StoredSettings {
        config: Some(config()),
        confirmed_roles: Some(
            [("SV".to_string(), "sv2@example.com".to_string())]
                .into_iter()
                .collect(),
        ),
        ..Default::default()
    };
    let cfg = FlowState::effective(&s);
    assert_eq!(
        cfg.roles.get("SV").map(String::as_str),
        Some("sv2@example.com")
    );
    // ほかの役割は決まりの表のまま
    assert_eq!(
        cfg.roles.get("経理").map(String::as_str),
        Some("acct@example.com")
    );
    // 画面に返す決まりの表には重ねない
    assert_eq!(
        FlowState::base_config(&s)
            .roles
            .get("SV")
            .map(String::as_str),
        Some("sv@example.com")
    );
    let (client, _) = start_fake(Fake {
        results: vec![("1095457875".into(), bpo_apo("60"))],
        ..Default::default()
    })
    .await;
    let flow = Arc::new(FlowState::new(true));
    flow.set_settings(s.clone()).await;
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    let r = flow.response(at(NOW), |t| t.junction == "J06");
    assert_eq!(
        r.tasks[0].assignee_email.as_deref(),
        Some("sv2@example.com")
    );
    assert_eq!(r.tasks[0].assignee_source, super::AssigneeSource::Confirmed);
    // 読めなければ決まりの表の役割を使い、problems に出す
    s.confirmed_roles = None;
    s.roles_unreadable = true;
    flow.set_settings(s).await;
    let later = at("2026-12-16T10:15:00+09:00");
    flow.run_cycle(&client, None, later, "1234").await;
    let r = flow.response(later, |t| t.junction == "J06");
    assert_eq!(r.tasks[0].assignee_email.as_deref(), Some("sv@example.com"));
    assert!(
        r.problems.iter().any(|p| p.contains("確かめた役割")),
        "{:?}",
        r.problems
    );
}

#[tokio::test]
async fn 保存した決まりの表に期限の新しい欄が無ければ_値を足さずにproblemsに出す() {
    let (client, _) = start_fake(Fake::default()).await;
    let mut cfg = config();
    cfg.go_live_date = chrono::NaiveDate::from_ymd_opt(2027, 1, 4);
    let warned = |r: &super::FlowTasksResponse| {
        r.problems
            .iter()
            .filter(|p| p.contains("期限の新しい欄が無い"))
            .cloned()
            .collect::<Vec<_>>()
    };
    let run = |cfg: super::rules::FlowConfig| {
        let client = &client;
        async move {
            let flow = Arc::new(FlowState::new(true));
            flow.set_settings(StoredSettings {
                config: Some(cfg),
                ..Default::default()
            })
            .await;
            flow.run_cycle(client, None, at(NOW), "1234").await;
            flow.response(at(NOW), |_| true)
        }
    };
    // 欄がある表では出さない
    assert!(warned(&run(cfg.clone()).await).is_empty());
    // 前に保存した表 (欄が無い)。番号は出さず、見出しで書く
    cfg.rules
        .iter_mut()
        .find(|r| r.id == "J06b")
        .unwrap()
        .keep_due_business_days_before = None;
    let got = warned(&run(cfg).await);
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(got[0].starts_with("「BPO のアポを受け取る」"), "{got:?}");
    assert!(!got[0].contains("J06b"), "{got:?}");
}

#[tokio::test]
async fn 読み取りに失敗した決まりは前の結果を残しstaleとproblemsに出す() {
    let (client, st) = start_fake(Fake {
        results: vec![
            ("52035891".into(), aomi("50", "2026-12-14T01:00:00Z")),
            ("1095457875".into(), bpo_apo("60")),
        ],
        ..Default::default()
    })
    .await;
    let flow = flow_with_config().await;
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    let r = flow.response(at(NOW), |_| true);
    assert!(!r.stale, "{:?}", r.problems);
    let keys: Vec<String> = r.tasks.iter().map(|t| t.junction.clone()).collect();
    assert!(keys.contains(&"J10".to_string()), "{keys:?}");
    assert!(keys.contains(&"J06".to_string()), "{keys:?}");
    // 2 周目: A ヨミ (J10) の Search だけ失敗する。ほかの決まりは読み直す
    {
        let mut f = st.lock().unwrap();
        f.fail = Some("52035891".into());
        f.results.retain(|(n, _)| n != "1095457875"); // J06 の取引は付け替わった
    }
    let later = at("2026-12-16T10:15:00+09:00");
    flow.run_cycle(&client, None, later, "1234").await;
    let r = flow.response(later, |_| true);
    assert!(r.stale);
    assert!(
        r.problems
            .iter()
            .any(|p| p.starts_with("「申込書を作って送る」") && p.contains("前に読めた結果")),
        "{:?}",
        r.problems
    );
    let keys: Vec<&str> = r.tasks.iter().map(|t| t.junction.as_str()).collect();
    assert!(keys.contains(&"J10"), "前の結果が消えた: {keys:?}");
    assert!(!keys.contains(&"J06"), "読めた決まりは新しい結果: {keys:?}");
}

#[tokio::test]
async fn 最初の周回で読めない決まりがあっても_ほかの結果とas_ofを出し_番号を出さない() {
    let (client, st) = start_fake(Fake {
        results: vec![("1095457875".into(), bpo_apo("60"))],
        fail: Some("52035891".into()),
        ..Default::default()
    })
    .await;
    let flow = flow_with_config().await;
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    let r = flow.response(at(NOW), |_| true);
    // 1 つ読めなくても、ほかの決まりの結果と as_of は出す (読めなかったことは stale と problems で出す)
    assert!(!r.as_of.is_empty());
    assert!(r.stale);
    assert!(r.problems.iter().any(
        |p| p.contains("「申込書を作って送る」") && p.contains("まだ一度も判定できていません")
    ));
    // 問題の文に決まりの番号を出さない
    assert!(
        r.problems
            .iter()
            .all(|p| !p.contains("J10") && !p.contains("J06")),
        "{:?}",
        r.problems
    );
    // 読めた決まりの「やること」は返す
    assert!(r.tasks.iter().any(|t| t.junction == "J06"));
    // 読めるようになれば as_of が入る
    st.lock().unwrap().fail = None;
    let later = at("2026-12-16T10:15:00+09:00");
    flow.run_cycle(&client, None, later, "1234").await;
    let r = flow.response(later, |_| true);
    assert!(!r.as_of.is_empty());
    assert!(!r.stale, "{:?}", r.problems);
}

#[tokio::test]
async fn 最初の周回で全部の決まりが読めなければas_ofを空にし_読めていない数を出す() {
    let (client, st) = start_fake(Fake {
        results: vec![("1095457875".into(), bpo_apo("60"))],
        // Search はどれも filterGroups を持つので、全部 500 にする
        fail: Some("filterGroups".into()),
        ..Default::default()
    })
    .await;
    let flow = flow_with_config().await;
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    let r = flow.response(at(NOW), |_| true);
    // 1 つも読めていないうちは、「0 件」と読ませない
    assert!(r.as_of.is_empty(), "{:?}", r.problems);
    assert!(r.unread_rules > 0);
    // 1 つでも読めれば as_of を出し、読めていない数も減る
    st.lock().unwrap().fail = None;
    let later = at("2026-12-16T10:15:00+09:00");
    flow.run_cycle(&client, None, later, "1234").await;
    let r = flow.response(later, |_| true);
    assert!(!r.as_of.is_empty());
    assert_eq!(r.unread_rules, 0, "{:?}", r.problems);
}

#[tokio::test]
async fn 一度の条件で10000件を超えたら窓を割って読む_割れなければ途中までと出す() {
    // 30 日より広い窓は多すぎる、と答える偽物
    let (client, st) = start_fake(Fake {
        results: vec![("52035891".into(), aomi("50", "2026-12-14T01:00:00Z"))],
        big_wider_than: Some(30 * 86_400_000),
        ..Default::default()
    })
    .await;
    let mut cfg = config();
    for r in cfg.rules.iter_mut().filter(|r| r.id == "J10") {
        r.lookback_days = Some(90);
    }
    let (rules, _) = resolve(&cfg, &real_like());
    let j10 = rules.iter().find(|r| r.rule.id == "J10").unwrap();
    let (d, y) = cfg.holiday_set();
    let cal = super::detect::BusinessCalendar::new(d, y);
    let mut stats = super::read::ReadStats::default();
    let r = super::read::read_rule(
        &client,
        j10,
        &real_like(),
        at(NOW).date_naive(),
        &cal,
        90,
        &mut stats,
    )
    .await
    .unwrap();
    // 30 日の窓まで割れたので、途中で切れていない
    assert!(!r.truncated);
    assert_eq!(r.records.len(), 1);
    let widths: Vec<i64> = st
        .lock()
        .unwrap()
        .requests
        .iter()
        .filter(|(_, p, _)| p.ends_with("/search"))
        .map(|(_, _, b)| window_width(&serde_json::from_str(b).unwrap()))
        .collect();
    assert!(widths.iter().any(|w| *w <= 30 * 86_400_000));
    assert!(widths[0] > 30 * 86_400_000);
    // 割っても多すぎる (どの窓でも多い) なら、途中までと分かるように返す
    let (client, _) = start_fake(Fake {
        big_wider_than: Some(0),
        ..Default::default()
    })
    .await;
    let mut stats = super::read::ReadStats::default();
    let r = super::read::read_rule(
        &client,
        j10,
        &real_like(),
        at(NOW).date_naive(),
        &cal,
        90,
        &mut stats,
    )
    .await
    .unwrap();
    assert!(r.truncated);
    assert!(stats.searches <= super::read::MAX_PAGES_PER_RULE);
    let _ = SEARCH_CAP;
}

#[tokio::test]
async fn 範囲より前の件数はproblemsに数だけ出す() {
    let (client, st) = start_fake(Fake::default()).await;
    // 範囲より前を数える Search (窓の下の端が 2000 年) にだけ 7 件と答える
    st.lock().unwrap().results = (0..7)
        .map(|i| {
            (
                "\"946".to_string(),
                json!({"id": format!("{i}"), "properties": {}}),
            )
        })
        .collect();
    let flow = flow_with_config().await;
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    let r = flow.response(at(NOW), |_| true);
    assert!(
        r.problems
            .iter()
            .any(|p| p.contains("90 日より前から止まっている取引が全社で 7 件")),
        "{:?}",
        r.problems
    );
    // 範囲より前の記録は「やること」にしない
    // (出るのは暦の決まりだけ)
    assert!(
        r.tasks.iter().all(|t| t.key.contains(":cal:")),
        "{:?}",
        r.tasks
    );
}

// ---------------------------------------------------------------------------
// API
// ---------------------------------------------------------------------------

const ADMIN: &str = "admin@example.com";
const TESTER: &str = "tester@example.com";
const OTHER: &str = "other@example.com";

async fn inject(session: Session, Json(v): Json<Value>) -> StatusCode {
    session
        .insert(crate::auth::SESSION_USER_KEY, v["email"].as_str().unwrap())
        .await
        .unwrap();
    session
        .insert(
            crate::auth::SESSION_LOGIN_METHOD_KEY,
            crate::auth::LOGIN_METHOD_GOOGLE_OIDC,
        )
        .await
        .unwrap();
    StatusCode::NO_CONTENT
}

fn app(flow: Arc<FlowState>) -> Router {
    app_with(flow, None)
}

fn app_with(flow: Arc<FlowState>, hubspot: Option<Arc<HubSpotClient>>) -> Router {
    app_with_audit(flow, hubspot, None)
}

fn app_with_audit(
    flow: Arc<FlowState>,
    hubspot: Option<Arc<HubSpotClient>>,
    audit: Option<crate::audit::AuditDb>,
) -> Router {
    let mut state = crate::handlers::admin::contract_tests::test_state(None);
    let st = Arc::get_mut(&mut state).unwrap();
    st.hubspot = hubspot;
    st.audit = audit;
    st.config.consulting_testers =
        crate::auth::consulting_testers::ConsultingTesters::from_list(TESTER);
    st.config.allowed_domains = vec!["example.com".into()];
    let access = CrmAccess::from_list("")
        .with_test_role(ADMIN, CrmRole::Admin)
        .with_test_role(TESTER, CrmRole::Consultant)
        .with_test_role(OTHER, CrmRole::Consultant);
    Router::new()
        .merge(super::routes::router_with(access, flow))
        .route("/__test/session", routing::post(inject))
        .with_state(state)
        .layer(SessionManagerLayer::new(MemoryStore::default()))
}

async fn login(app: &Router, email: &str) -> String {
    let resp = app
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

async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    csrf: bool,
    body: &str,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    if csrf {
        // Origin の無い fetch (React の要求と同じ印)
        b = b.header("x-requested-with", "fetch");
    }
    let resp = app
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

/// 件数だけの行を開くと、その担当の取引が並ぶ。見られるのは行の担当と管理者だけ
#[tokio::test]
async fn 件数の行の取引は担当と管理者だけに並べる() {
    let entered = (chrono::Utc::now() - chrono::Duration::days(100)).to_rfc3339();
    let (client, st) = start_fake(Fake {
        results: vec![
            (
                "hubspot_owner_assigneddate".into(),
                json!({"id": "71", "properties": {
                    "dealname": "架空取引71", "hubspot_owner_assigneddate": "2026-12-01T00:00:00Z"
                }}),
            ),
            (
                "62583420".into(),
                json!({"id": "72", "properties": {
                    "dealname": "架空取引72", "pipeline": "62583420", "dealstage": "1",
                    "hubspot_owner_id": "101", "hs_v2_date_entered_current_stage": entered
                }}),
            ),
        ],
        totals: vec![("hubspot_owner_assigneddate".into(), 120)],
        ..Default::default()
    })
    .await;
    let flow = flow_with_config().await;
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    flow.set_tasks_for_test(vec![
        count_row("J04:owner:101", "J04", TESTER),
        count_row("J11:owner:101", "J11", TESTER),
        count_row("J03:holding:102", "J03", "fs1@example.com"),
    ]);
    st.lock().unwrap().requests.clear();
    let app = app_with(flow, Some(client));
    let tester = login(&app, TESTER).await;
    let admin = login(&app, ADMIN).await;
    // ほかの人の番号 (101 = fs1) を指しても、試しの人には自分の分だけを返す
    for (who, junctions) in [(&tester, vec!["J04", "J11"]), (&admin, vec!["J03"])] {
        let uri = "/api/flow/tasks?owner=101";
        let (_, v) = call(&app, "GET", uri, Some(who), false, "").await;
        let got: Vec<&str> = (v["tasks"].as_array().unwrap().iter())
            .map(|t| t["junction"].as_str().unwrap())
            .collect();
        assert_eq!(got, junctions, "{v}");
    }
    let get = |key: &'static str, who: &String| {
        let (app, who) = (app.clone(), who.clone());
        async move {
            let uri = format!("/api/flow/tasks/{key}/members");
            call(&app, "GET", &uri, Some(&who), false, "").await
        }
    };

    // 担当ごとの件数 (J04): 検索 1 回で、全部の件数と先の 50 件だけを読む
    let (s, v) = get("J04:owner:101", &tester).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["total"], 120);
    assert_eq!(v["items"][0]["id"], "71");
    assert_eq!(v["items"][0]["title"], "架空取引71");
    assert_eq!(v["items"][0]["since"], "2026-12-01");
    assert!(v["items"][0]["hubspot_url"]
        .as_str()
        .unwrap()
        .contains("/record/0-3/71/"));
    let sent = st.lock().unwrap().requests.clone();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let body: Value = serde_json::from_str(&sent[0].2).unwrap();
    assert_eq!(body["limit"], 50);
    let filters = body["filterGroups"][0]["filters"].as_array().unwrap();
    assert!(filters.len() <= 6, "{filters:?}");
    assert!(filters
        .iter()
        .any(|f| f["propertyName"] == "hubspot_owner_id" && f["value"] == "101"));

    // 1 件ずつ読んでまとめる決まり (J11) は、周回と同じ判定を通す
    let (s, v) = get("J11:owner:101", &tester).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        (&v["total"], &v["items"][0]["id"]),
        (&json!(1), &json!("72"))
    );

    // ほかの人の行は無いのと同じ。管理者は、預かり (J03) の人の取引を J04 の決まりで読む
    let (s, _) = get("J03:holding:102", &tester).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    st.lock().unwrap().requests.clear();
    let (s, v) = get("J03:holding:102", &admin).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["total"], 120);
    let sent = st.lock().unwrap().requests.clone();
    assert!(sent[0].2.contains("\"102\""), "{}", sent[0].2);
}

/// 注意書きは、管理者には全部、ほかの人には自分の仕事の種類の分だけ
#[tokio::test]
async fn 注意書きは本人の仕事の種類の分だけ返す() {
    let (client, _) = start_fake(Fake::default()).await;
    let flow = flow_with_config().await;
    // 計算から受け取る決まり (二重に配られた会社・7 日応募なし など) が「まだ確かめていません」になる
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    let problems = |email: &'static str| {
        let app = app(flow.clone());
        async move {
            let c = login(&app, email).await;
            let (_, v) = call(&app, "GET", "/api/flow/tasks", Some(&c), false, "").await;
            v["problems"].to_string()
        }
    };
    let (cs, sales, head) = (
        "「7 日応募なし」",
        "「配ったリストに架電する」",
        "「二重に配られた会社」",
    );

    let all = problems(ADMIN).await;
    assert!(
        all.contains(cs) && all.contains(sales) && all.contains(head),
        "{all}"
    );

    // 架電の行を持つ人: 架電の注意は出し、ほかの役割の注意は出さない。
    // コンサル担当かをまだ確かめられない (試験では案件管理の控えが無い) 間は、コンサル担当の注意も隠さない
    flow.set_tasks_for_test(vec![count_row("J11:owner:101", "J11", TESTER)]);
    let mine = problems(TESTER).await;
    assert!(mine.contains(sales), "{mine}");
    assert!(mine.contains(cs) && !mine.contains(head), "{mine}");

    // コンサルの行を持つ人
    let mut row = count_row("J22:9:1", "J22", TESTER);
    row.can_mark_done = true;
    flow.set_tasks_for_test(vec![row]);
    let mine = problems(TESTER).await;
    assert!(mine.contains(cs), "{mine}");
    assert!(!mine.contains(sales) && !mine.contains(head), "{mine}");

    // その行を「済み」にして出す行が 0 件になったら、取引の担当の注意も返す
    flow.mark_done_local("J22:9:1");
    let mine = problems(TESTER).await;
    assert!(mine.contains(cs) && mine.contains(sales), "{mine}");
    assert!(!mine.contains(head), "{mine}");

    // 行も役割も無い人は仕事の種類が分からないので、役割だけの決まりのほかは出す
    flow.set_tasks_for_test(vec![]);
    let mine = problems(TESTER).await;
    assert!(mine.contains(cs) && mine.contains(sales), "{mine}");
    assert!(!mine.contains(head), "{mine}");
    // 管理者には全部のまま
    assert!(problems(ADMIN).await.contains(head));
}

#[tokio::test]
async fn 役割を持つ人は自分の行が無くても読めていない決まりの注意を受け取る() {
    let (client, _) = start_fake(Fake::default()).await;
    let flow = flow_with_config().await;
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    let mut cfg = config();
    cfg.roles.insert("ユニット長:第1".into(), TESTER.into());
    let concerns = |mine: Vec<crate::flow::FlowTask>, consultant: Option<bool>| {
        let mine: Vec<&crate::flow::FlowTask> = mine.iter().collect();
        super::routes::concerns(
            "「7 日応募なし」: まだ確かめていません",
            &cfg,
            &mine,
            TESTER,
            consultant,
        )
    };
    // コンサル担当の行がたまたま 0 件
    assert!(concerns(vec![], Some(false)));
    // 役割だけで担当が決まる行しか無いとき (項目が 1 つも分からない)
    let role_only = cfg
        .rules
        .iter()
        .find(|r| {
            !r.assignee.is_empty()
                && r.assignee
                    .iter()
                    .all(|a| matches!(a, super::rules::Assignee::Role(_)))
        })
        .expect("役割だけの決まり");
    assert!(concerns(
        vec![count_row("role:1", &role_only.id, TESTER)],
        Some(false)
    ));
    // 架電の行だけを持ち、コンサル担当でないと分かっている人には、今までどおり出さない
    let sales = || vec![count_row("J11:owner:101", "J11", TESTER)];
    assert!(!concerns(sales(), Some(false)));
    // 両方の仕事を持つ人と、コンサル担当かまだ分からない人には出す
    assert!(concerns(sales(), Some(true)));
    assert!(concerns(sales(), None));
}

#[tokio::test]
async fn apiはテスターと管理者だけ_担当で絞れて済みを押せる() {
    let (client, _) = start_fake(Fake {
        results: vec![
            ("52035891".into(), aomi("50", "2026-12-14T01:00:00Z")),
            ("1095457875".into(), bpo_apo("60")),
        ],
        ..Default::default()
    })
    .await;
    let flow = flow_with_config().await;
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    let app = app(flow.clone());

    // 未ログインは 401、テスターでない人は 403
    let (s, _) = call(&app, "GET", "/api/flow/tasks", None, false, "").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let other = login(&app, OTHER).await;
    let (s, v) = call(
        &app,
        "GET",
        "/api/flow/tasks?owner=all",
        Some(&other),
        false,
        "",
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");

    // 全員分は管理者だけ。試しの人が求めても、自分の分 (0 件) だけを返す
    let tester = login(&app, TESTER).await;
    let (s, v) = call(
        &app,
        "GET",
        "/api/flow/tasks?owner=all",
        Some(&tester),
        false,
        "",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["enabled"], true);
    assert_eq!(v["tasks"], json!([]), "{v}");
    assert_eq!(v["carried"], json!([]), "{v}");
    let unconfirmed = |v: &Value| v["problems"].to_string().contains("ユニット長が未確認");
    assert!(!unconfirmed(&v), "{v}");
    let admin = login(&app, ADMIN).await;
    let (_, v) = call(
        &app,
        "GET",
        "/api/flow/tasks?owner=all",
        Some(&admin),
        false,
        "",
    )
    .await;
    assert!(v["tasks"].as_array().unwrap().len() >= 3, "{v}");
    // ユニット長が未確認なことは、管理者にだけ出す
    let (_, v) = call(&app, "GET", "/api/flow/tasks", Some(&admin), false, "").await;
    assert!(unconfirmed(&v), "{v}");
    let mut s = StoredSettings {
        config: Some(config()),
        units: ["第1".to_string(), "第2".to_string()].into(),
        ..Default::default()
    };
    s.confirmed_roles = Some([("ユニット長:第1".to_string(), "l@example.com".to_string())].into());
    let p = super::worker::unconfirmed_units(&s);
    assert_eq!(p.len(), 1, "{p:?}");
    assert!(p[0].contains("ユニット「第2」"));
    // 担当者で絞る (J10 は業務管理部 = ops@example.com)
    let (_, v) = call(
        &app,
        "GET",
        "/api/flow/tasks?owner=all&junction=J10",
        Some(&admin),
        false,
        "",
    )
    .await;
    assert_eq!(v["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(v["tasks"][0]["assignee_email"], "ops@example.com");
    // 自分の分 (テスターに割り当ては無い)
    let (_, v) = call(&app, "GET", "/api/flow/tasks", Some(&tester), false, "").await;
    assert_eq!(v["tasks"].as_array().unwrap().len(), 0);
    // owner の番号 (101 = fs1)
    let (_, v) = call(
        &app,
        "GET",
        "/api/flow/tasks?owner=999",
        Some(&tester),
        false,
        "",
    )
    .await;
    assert_eq!(v["tasks"].as_array().unwrap().len(), 0);
    let (s, _) = call(
        &app,
        "GET",
        "/api/flow/tasks?owner=abc",
        Some(&tester),
        false,
        "",
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // 「済み」: CSRF が無ければ断る、押せない行は断る、監査 DB が無ければ 503
    let key = v_key(&flow, "J01");
    let uri = format!("/api/flow/tasks/{}/done", key);
    let (s, _) = call(&app, "POST", &uri, Some(&tester), false, "").await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let j10 = v_key(&flow, "J10");
    let (s, _) = call(
        &app,
        "POST",
        &format!("/api/flow/tasks/{j10}/done"),
        Some(&admin),
        true,
        "",
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = call(&app, "POST", &uri, Some(&admin), true, "").await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    // 担当でない人が口を直接叩いても、行があることも知らせない
    let (s, _) = call(&app, "POST", &uri, Some(&tester), true, "").await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // 決まりの表: 管理者だけ
    let (s, _) = call(&app, "GET", "/api/flow/rules", Some(&tester), false, "").await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let admin = login(&app, ADMIN).await;
    let (s, v) = call(&app, "GET", "/api/flow/rules", Some(&admin), false, "").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["config"]["rules"].as_array().unwrap().len(), 87);
    assert_eq!(v["problems"].as_array().unwrap().len(), 0, "{v}");
    // 保存: 形が違えば 400、ステージ名が HubSpot に無ければ 400 (何も保存しない)
    let (s, v) = call(
        &app,
        "PUT",
        "/api/flow/rules",
        Some(&admin),
        true,
        "{\"rules\": 1}",
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let mut cfg = FlowConfig::default_rules();
    cfg.rules.iter_mut().find(|r| r.id == "J10").unwrap().stages[0].stage = "架空のステージ".into();
    let (s, v) = call(
        &app,
        "PUT",
        "/api/flow/rules",
        Some(&admin),
        true,
        &serde_json::to_string(&cfg).unwrap(),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["error"], "unknown_stages");
    // 足した側のステージが無いだけなら断らない (この試験は監査 DB が無いので、保存の手前で止まる。D203)
    let mut cfg = FlowConfig::default_rules();
    let j08 = cfg.rules.iter_mut().find(|r| r.id == "J08").unwrap();
    j08.stages.iter_mut().find(|s| s.optional).unwrap().stage_id = "1".into();
    let (_, v) = call(
        &app,
        "PUT",
        "/api/flow/rules",
        Some(&admin),
        true,
        &serde_json::to_string(&cfg).unwrap(),
    )
    .await;
    assert_eq!(v["error"], "audit_unavailable", "{v}");
    // 検索の条件が多すぎる → 400 (担当を名指しする分も数える。日付の窓は BETWEEN 1 つにまとめても 7 個になるよう 2 つ足す)
    let mut cfg = FlowConfig::default_rules();
    let j04 = cfg.rules.iter_mut().find(|r| r.id == "J04").unwrap();
    for property in ["dealname", "amount"] {
        j04.conditions.push(super::rules::Condition::NotEmpty {
            property: property.into(),
        });
    }
    let (s, v) = call(
        &app,
        "PUT",
        "/api/flow/rules",
        Some(&admin),
        true,
        &serde_json::to_string(&cfg).unwrap(),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["error"], "too_many_conditions");
    assert_eq!(v["problems"].as_array().unwrap().len(), 1, "{v}");
    // 形もステージ名も正しいが監査 DB が無い → 503
    let (s, v) = call(
        &app,
        "PUT",
        "/api/flow/rules",
        Some(&admin),
        true,
        &serde_json::to_string(&FlowConfig::default_rules()).unwrap(),
    )
    .await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{v}");
}

fn v_key(flow: &FlowState, junction: &str) -> String {
    flow.snapshot()
        .tasks
        .iter()
        .find(|t| t.junction == junction)
        .unwrap_or_else(|| panic!("{junction}"))
        .key
        .clone()
}

/// J01 (役割「管理」) の行を、`email` に出す。`fallback` なら役割を空にして代わりの宛先に出す
async fn flow_j01_to(email: &str, fallback: bool) -> Arc<FlowState> {
    let flow = flow_with_config().await;
    let mut cfg = config();
    if fallback {
        cfg.roles.remove("管理");
        cfg.fallback_email = email.into();
    } else {
        cfg.roles.insert("管理".into(), email.into());
    }
    flow.set_settings(StoredSettings {
        config: Some(cfg),
        ..Default::default()
    })
    .await;
    flow
}

/// 管理者がほかの人の行を済みにしたら、担当の一覧にもだれが済みにしたかと一緒に出て、担当も戻せる。
/// 代わりの宛先に出した行は、その宛先の人が担当と同じに扱われる
#[tokio::test(flavor = "multi_thread")]
async fn 管理者が済みにした行は担当にも見えて戻せる() {
    for fallback in [false, true] {
        let (audit, conn) = crate::audit::fake_turso::start_sqlite_audit().await;
        let flow = flow_j01_to(TESTER, fallback).await;
        let (client, _) = start_fake(Fake::default()).await;
        let app = app_with_audit(flow.clone(), None, Some(audit.clone()));
        let tester = login(&app, TESTER).await;
        let admin = login(&app, ADMIN).await;
        // 起動の直後は、ほかの人が済みにした分が分からないことを伝える
        let (_, v) = call(&app, "GET", "/api/flow/done", Some(&tester), false, "").await;
        assert_eq!(v["others_unread"], true, "{v}");
        flow.run_cycle(&client, Some(&audit), at(NOW), "1234").await;
        let key = v_key(&flow, "J01");
        let (done, undo) = (
            format!("/api/flow/tasks/{key}/done"),
            format!("/api/flow/tasks/{key}/undo"),
        );
        // 担当 (代わりの宛先の人) は自分で押せる。戻してから、管理者が押す
        for (uri, who) in [(&done, &tester), (&undo, &tester), (&done, &admin)] {
            let (s, v) = call(&app, "POST", uri, Some(who), true, "").await;
            assert_eq!(s, StatusCode::OK, "{fallback} {uri} {v}");
        }
        let (_, v) = call(&app, "GET", "/api/flow/done", Some(&tester), false, "").await;
        assert_eq!(v["items"].as_array().unwrap().len(), 1, "{v}");
        assert_eq!(v["items"][0]["key"], key.as_str());
        assert_eq!(v["items"][0]["marked_by"], ADMIN);
        assert_eq!(v["items"][0]["assignee"], "");
        assert_eq!(v["others_unread"], false);
        // 管理者の一覧には、だれの行かを添える
        let (_, v) = call(&app, "GET", "/api/flow/done", Some(&admin), false, "").await;
        assert_eq!(v["items"][0]["marked_by"], "");
        assert_ne!(v["items"][0]["assignee"], "", "{v}");
        // 担当が戻すと行が戻り、済みにした人と戻した人の両方が残る
        let (s, v) = call(&app, "POST", &undo, Some(&tester), true, "").await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert!(!flow.is_done(&key));
        let (_, v) = call(&app, "GET", "/api/flow/done", Some(&admin), false, "").await;
        assert_eq!(v["items"], json!([]));
        let kept: i64 = conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM flow_task_marks WHERE key LIKE ?1 AND marked_by = ?2",
                [format!("undone|%|{TESTER}|{key}"), ADMIN.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(kept, 1);
    }
}

/// 済みにした行を戻す: 次の周回を待たずに行が戻り、だれが・いつ戻したかが印と同じ表に残る
#[tokio::test(flavor = "multi_thread")]
async fn 済みは自分の分だけ戻せて行がすぐ戻る() {
    let (audit, conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    let flow = flow_j01_to(TESTER, false).await;
    let (client, _) = start_fake(Fake::default()).await;
    flow.run_cycle(&client, Some(&audit), at(NOW), "1234").await;
    let app = app_with_audit(flow.clone(), None, Some(audit.clone()));
    let tester = login(&app, TESTER).await;
    let admin = login(&app, ADMIN).await;
    let key = v_key(&flow, "J01");
    let (done, undo) = (
        format!("/api/flow/tasks/{key}/done"),
        format!("/api/flow/tasks/{key}/undo"),
    );
    let shown = || {
        let r = flow.response(at(NOW), |_| true);
        r.tasks.iter().chain(&r.carried).any(|t| t.key == key)
    };
    assert_eq!(
        call(&app, "POST", &done, Some(&tester), true, "").await.0,
        StatusCode::OK
    );
    assert!(!shown());
    // 済みにした後の周回をはさんでも、一覧から戻せる
    let later = at("2026-12-16T10:15:00+09:00");
    flow.run_cycle(&client, Some(&audit), later, "1234").await;
    assert!(!shown());
    let (s, v) = call(&app, "GET", "/api/flow/done", Some(&tester), false, "").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["items"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["items"][0]["key"], key.as_str());
    assert_eq!(v["items"][0]["listed"], true);
    // ほかの人が自分の行を済みにした分は、管理者にも見せず、戻させない。CSRF の印が無い要求も断る
    let (_, v) = call(&app, "GET", "/api/flow/done", Some(&admin), false, "").await;
    assert_eq!(v["items"], json!([]));
    let (s, v) = call(&app, "POST", &undo, Some(&admin), true, "").await;
    assert_eq!(
        (s, &v["error"]),
        (StatusCode::FORBIDDEN, &json!("not_yours"))
    );
    let (s, _) = call(&app, "POST", &undo, Some(&tester), false, "").await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert!(!shown());

    // 戻すと、行がすぐ戻る。2 回押しても同じ
    for _ in 0..2 {
        let (s, v) = call(&app, "POST", &undo, Some(&tester), true, "").await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert!(shown() && !flow.is_done(&key));
    }
    let (_, v) = call(&app, "GET", "/api/flow/done", Some(&tester), false, "").await;
    assert_eq!(v["items"], json!([]));
    let rows: Vec<(String, String)> = {
        let c = conn.lock().unwrap();
        let mut q = c
            .prepare("SELECT key, marked_by FROM flow_task_marks")
            .unwrap();
        let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        rows.map(Result::unwrap).collect()
    };
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(rows[0].0.starts_with("undone|20"), "{rows:?}");
    assert!(rows[0].0.ends_with(&format!("|{TESTER}|{key}")), "{rows:?}");
    assert_eq!(rows[0].1, TESTER);
    // 再起動して印を読み直しても、戻したまま
    let again = flow_with_config().await;
    assert!(again.load_marks(&audit).await && !again.is_done(&key));
    // もう一度済みにできる
    assert_eq!(
        call(&app, "POST", &done, Some(&tester), true, "").await.0,
        StatusCode::OK
    );
    assert!(!shown());
}

/// 出し直した行 (D191) をもう一度済みにすると、前の印の人と時刻を置き換える。ふつうの 2 回押しでは変えない
#[tokio::test(flavor = "multi_thread")]
async fn 出し直した行の済みは前の印を置き換える() {
    let (audit, conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    let save = |by: &'static str, again: bool| {
        let audit = audit.clone();
        async move {
            tokio::task::spawn_blocking(move || {
                FlowState::new(true).save_mark(&audit, "J24c:1:1", by, again, chrono::Utc::now())
            })
            .await
            .unwrap()
            .unwrap()
        }
    };
    let by = || -> Vec<String> {
        let c = conn.lock().unwrap();
        let mut q = c.prepare("SELECT marked_by FROM flow_task_marks").unwrap();
        let rows = q.query_map([], |r| r.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    };
    save(TESTER, false).await;
    save(ADMIN, false).await;
    assert_eq!(by(), [TESTER]);
    save(ADMIN, true).await;
    assert_eq!(by(), [ADMIN]);
}

/// 今の一覧の対象に無い済みは、番号から分かることだけを出す。印を読み終える前は戻さない
#[tokio::test(flavor = "multi_thread")]
async fn 対象から外れた済みも一覧に出し_印を読む前は戻さない() {
    let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    let flow = flow_with_config().await;
    for key in ["J23:41:1796000000", "J20c:42:2026-12-01:abc"] {
        let audit = audit.clone();
        tokio::task::spawn_blocking(move || {
            FlowState::new(true).save_mark(&audit, key, TESTER, false, chrono::Utc::now())
        })
        .await
        .unwrap()
        .unwrap();
    }
    let app = app_with_audit(flow, None, Some(audit));
    let tester = login(&app, TESTER).await;
    let (_, v) = call(&app, "GET", "/api/flow/done", Some(&tester), false, "").await;
    let items = v["items"].as_array().unwrap();
    let mut titles: Vec<&str> = items.iter().map(|i| i["title"].as_str().unwrap()).collect();
    titles.sort_unstable();
    assert_eq!(titles, ["取引 41", "取引 42"]);
    assert!(items
        .iter()
        .all(|i| i["listed"] == false && i["junction_label"] != ""));
    let uri = "/api/flow/tasks/J23:41:1796000000/undo";
    let (s, _) = call(&app, "POST", uri, Some(&tester), true, "").await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn 済みの印は応答から外れる() {
    let flow = flow_with_config().await;
    let (client, _) = start_fake(Fake::default()).await;
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    let key = v_key(&flow, "J01");
    flow.mark_done_local(&key);
    let r = flow.response(at(NOW), |_| true);
    assert!(r.tasks.iter().all(|t| t.key != key));
}

#[tokio::test(flavor = "multi_thread")]
async fn 周回はhr_hr側の記録を日付の元に使い_読めなければその決まりだけ判定しない() {
    use super::records::{self, Who};
    let mut cfg = config();
    let j = cfg.rules.iter_mut().find(|r| r.id == "J19").unwrap();
    let mut v = serde_json::to_value(&*j).unwrap();
    v["date"] = json!({"from": "property", "property": "record:first_mtg_date"});
    v["offset"] = json!({"days": 1, "business": true});
    // 記録の入った取引を外す欄は、この試験では使わない (記録を日付の元にする所だけを見る)
    v.as_object_mut().unwrap().remove("hide_when_recorded");
    *j = serde_json::from_value(v).unwrap();
    cfg.validate().unwrap();
    let deal = |id: &str| {
        json!({"id": id, "properties": {
            "dealname": format!("架空取引{id}"), "pipeline": "21596025", "dealstage": "52016153",
            "consultant": "201"
        }})
    };
    let (client, st) = start_fake(Fake {
        results: vec![
            ("52016153".into(), deal("90")),
            ("52016153".into(), deal("91")),
        ],
        ..Default::default()
    })
    .await;
    let flow = Arc::new(FlowState::new(true));
    flow.set_settings(StoredSettings {
        config: Some(cfg),
        ..Default::default()
    })
    .await;
    let j19 = |flow: &FlowState| -> Vec<String> {
        flow.response(at(NOW), |t| t.junction == "J19")
            .tasks
            .iter()
            .filter(|t| t.junction == "J19")
            .map(|t| format!("{} {}", t.object_id, &t.started_at[..10]))
            .collect()
    };

    // 監査 DB が無い: 空とみなさず、判定しない
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    assert!(j19(&flow).is_empty());
    let problems = flow.response(at(NOW), |_| true).problems;
    assert!(
        problems.iter().any(|p| p.contains("HR_HR 側の記録")),
        "{problems:?}"
    );

    let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    records::save(
        &audit,
        "90",
        "first_mtg_date",
        "",
        "2026-12-15",
        None,
        &Who::default(),
    )
    .await
    .unwrap();
    flow.run_cycle(
        &client,
        Some(&audit),
        at("2026-12-16T10:20:00+09:00"),
        "1234",
    )
    .await;
    assert_eq!(j19(&flow), ["90 2026-12-16"]);
    // HubSpot には記録の名前を渡さない
    assert!(st
        .lock()
        .unwrap()
        .requests
        .iter()
        .all(|(_, _, b)| !b.contains("record:")));
}

#[tokio::test(flavor = "multi_thread")]
async fn 申込書を送った記録の入った取引はj10から外し_記録を読めなければ外さない() {
    use super::records::{self, Who};
    let (client, _st) = start_fake(Fake {
        results: vec![
            ("52035891".into(), aomi("50", "2026-12-14T01:00:00Z")),
            ("52035891".into(), aomi("51", "2026-12-14T01:00:00Z")),
        ],
        ..Default::default()
    })
    .await;
    let flow = flow_with_config().await;
    let j10 = |flow: &FlowState| -> Vec<String> {
        let mut v: Vec<String> = flow
            .response(at(NOW), |t| t.junction == "J10")
            .tasks
            .iter()
            .map(|t| t.object_id.clone())
            .collect();
        v.sort();
        v
    };
    // 監査 DB が無い: 外さずに出し、失敗にもしない
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    assert_eq!(j10(&flow), ["50", "51"]);
    let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    records::save(
        &audit,
        "50",
        "order_sent",
        "",
        "2026-12-15",
        None,
        &Who::default(),
    )
    .await
    .unwrap();
    flow.run_cycle(
        &client,
        Some(&audit),
        at("2026-12-16T10:20:00+09:00"),
        "1234",
    )
    .await;
    assert_eq!(j10(&flow), ["51"]);
}

/// 記録を読めない間: 前日の確認は出し (D125)、「キャンセル計上済」の分は出さない (D124)。どちらも画面に書く
#[tokio::test(flavor = "multi_thread")]
async fn 記録を読めない間もj07は出し_キャンセル計上済は出さない() {
    use super::records::{self, Who};
    let deal = |id: &str, pipeline: &str, stage: &str, more: Value| {
        let mut v = json!({"id": id, "properties": {
            "dealname": format!("架空取引{id}"), "pipeline": pipeline, "dealstage": stage,
            "hs_v2_date_entered_current_stage": "2026-12-15T03:00:00Z", "hubspot_owner_id": "101"
        }});
        for (k, x) in more.as_object().unwrap() {
            v["properties"][k] = x.clone();
        }
        v
    };
    let meeting = json!({"scheduled_business_meeting_date": "2026-12-17"});
    let (client, _st) = start_fake(Fake {
        results: vec![
            (
                "52035886".into(),
                deal("60", "21724969", "52035886", meeting),
            ),
            (
                "53282380".into(),
                deal("61", "22417753", "53282380", json!({})),
            ),
            (
                "53292313".into(),
                deal("62", "22417753", "53292313", json!({})),
            ),
        ],
        ..Default::default()
    })
    .await;
    let flow = Arc::new(FlowState::new(true));
    let mut cfg = config();
    for r in &mut cfg.rules {
        r.enabled = matches!(r.id.as_str(), "J07" | "J15b");
    }
    flow.set_settings(StoredSettings {
        config: Some(cfg),
        ..Default::default()
    })
    .await;
    let rows = |now: &str| {
        let r = flow.response(at(now), |_| true);
        let mut v: Vec<String> = r
            .tasks
            .iter()
            .map(|t| format!("{} {}", t.junction, t.object_id))
            .collect();
        v.sort();
        (v, r.problems)
    };
    let told = |p: &[String], label: &str| {
        p.iter()
            .any(|x| x.contains(label) && x.contains("記録を読めない"))
    };
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    let (v, p) = rows(NOW);
    assert_eq!(v, ["J07 60", "J15b 62"]);
    assert!(told(&p, "「商談の前日の確認」"), "{p:?}");
    assert!(told(&p, "「キャンセルの計上と承認の記録」"), "{p:?}");
    assert!(!p.iter().any(|x| x.contains("判定できません")), "{p:?}");
    // 読めたら、記録の無い計上済も出る
    let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    let later = "2026-12-16T10:20:00+09:00";
    flow.run_cycle(&client, Some(&audit), at(later), "1234")
        .await;
    let (v, p) = rows(later);
    assert_eq!(v, ["J07 60", "J15b 61", "J15b 62"]);
    assert!(!told(&p, "「"), "{p:?}");
    // 記録を入れたら消える
    for (deal, kind, value) in [
        ("60", "meeting_confirmed", "2026-12-17"),
        (
            "61",
            "cancel_approval",
            r#"{"approver":"架空部長","approved_on":"2026-12-15","reason":"契約の取り消し"}"#,
        ),
    ] {
        records::save(&audit, deal, kind, "", value, None, &Who::default())
            .await
            .unwrap_or_else(|_| panic!("{kind} を残せない"));
    }
    let later = "2026-12-16T10:40:00+09:00";
    flow.run_cycle(&client, Some(&audit), at(later), "1234")
        .await;
    assert_eq!(rows(later).0, ["J15b 62"]);
    // 一度読めた後に読めなくなったら、計上済はまた出さず、確かめた商談は前の記録で消したまま
    let later = "2026-12-16T11:00:00+09:00";
    flow.run_cycle(&client, None, at(later), "1234").await;
    let (v, p) = rows(later);
    assert_eq!(v, ["J15b 62"]);
    assert!(told(&p, "「キャンセルの計上と承認の記録」"), "{p:?}");
}

#[tokio::test]
async fn 全部の決まりを動かしても_起動した直後の1周の検索は枠の中() {
    let (client, st) = start_fake(Fake::default()).await;
    let flow = Arc::new(FlowState::new(true));
    let mut cfg = config();
    for r in &mut cfg.rules {
        r.enabled = true;
    }
    flow.set_settings(StoredSettings {
        config: Some(cfg),
        ..Default::default()
    })
    .await;
    let stats = flow.run_cycle(&client, None, at(NOW), "1234").await;
    let searches = st
        .lock()
        .unwrap()
        .requests
        .iter()
        .filter(|(_, p, _)| p.ends_with("/search"))
        .count() as u32;
    assert_eq!(stats.searches, searches);
    // 普段の分は目安の上限以内、範囲より前の件数は別の枠以内 (D135)。合計の上限は 2 つの和
    use super::worker::{CYCLE_SEARCH_BUDGET, RANGE_SEARCH_BUDGET};
    assert!(
        searches - stats.range_searches <= CYCLE_SEARCH_BUDGET
            && stats.range_searches <= RANGE_SEARCH_BUDGET,
        "1 周の Search が {searches} 回 (範囲より前の件数 {} 回)",
        stats.range_searches
    );
    assert!(searches <= CYCLE_SEARCH_BUDGET + RANGE_SEARCH_BUDGET);
}

/// 求人の結び付きと状態だけを返す偽の HubSpot
async fn listings_fake(req: Request<Body>) -> Json<Value> {
    let link = |from: &str, to: &[&str]| json!({"from": {"id": from}, "to": to.iter().map(|l| json!({"toObjectId": l.parse::<i64>().unwrap()})).collect::<Vec<_>>()});
    // 求人の番号の終わりが 2 の公開中の求人は前からのもの、3 は契約の後に登録されたもの
    let listing = |id: &str, status: &str| {
        let created = if id.ends_with('3') {
            "2026-12-10T01:00:00Z"
        } else {
            "2026-10-01T01:00:00Z"
        };
        json!({"id": id, "properties": {"kyuujin_status": status, "hs_createdate": created}})
    };
    Json(match req.uri().path() {
        "/crm/v4/associations/deals/0-420/batch/read" => json!({"results": [
            link("1", &["11", "12"]),
            link("2", &["21", "22"]),
            link("3", &["31", "32"]),
            link("4", &[]),
            link("5", &["51", "52"]),
            link("6", &["61", "63"]),
        ]}),
        "/crm/v3/objects/0-420/batch/read" => json!({"results": [
            listing("22", "公開中"),
            listing("32", "公開終了"),
            listing("52", "公開前"),
            listing("63", "公開中"),
        ]}),
        p => panic!("想定外: {p}"),
    })
}

#[tokio::test]
async fn 求人ごとの記録は_確かめる求人の全部にあるときだけそろう() {
    let base = spawn(Router::new().fallback(listings_fake)).await;
    let client = HubSpotClient::new("fake-key".into(), &base, ClientOptions::default()).unwrap();
    let has = |ids: &[&'static str]| {
        ids.iter()
            .copied()
            .collect::<std::collections::HashSet<_>>()
    };
    // 6 = 契約の後に登録された公開中の求人に無い (D318)
    // 1 = 全部にある / 2 = 無いのは前から公開中の求人だけ (D148) / 3 = 無いのは終わった求人だけ /
    // 4 = 求人が結び付いていない / 5 = これから公開する求人 (公開前) に無い
    let recorded = std::collections::HashMap::from([
        ("1", has(&["11", "12"])),
        ("2", has(&["21"])),
        ("3", has(&["31"])),
        ("4", has(&["41"])),
        ("5", has(&["51"])),
        ("6", has(&["61"])),
    ]);
    let day = |s: &str| s.parse::<chrono::NaiveDate>().unwrap();
    let froms = ["1", "2", "3", "4", "5", "6"].map(|d| (d.to_string(), day("2026-12-01")));
    let froms = std::collections::HashMap::from(froms);
    let mut stats = Default::default();
    let done = super::read::complete_listing_records(&client, &recorded, &froms, &mut stats)
        .await
        .unwrap();
    let mut done: Vec<_> = done.into_iter().collect();
    done.sort();
    assert_eq!(done, ["1", "2", "3"]);
    assert_eq!(stats.other_calls, 2);
}

/// D322: 前の契約が始まりの直前に終わっていれば、その翌日から。読むのは、始まりの前に公開した求人がある取引だけ
#[tokio::test]
async fn 前の契約の終わりは_要る取引だけ会社をたどって見る() {
    let app = Router::new().fallback(|req: Request<Body>| async move {
        let link = |from: &str, to: &[i64]| json!({"from": {"id": from}, "to": to.iter().map(|t| json!({"toObjectId": t})).collect::<Vec<_>>()});
        let path = req.uri().path().to_string();
        let body = to_bytes(req.into_body(), 1 << 20).await.unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(!body.contains("\"2\""), "要らない取引まで読んだ: {body}");
        let deal = |id: &str, pipeline: &str, start: &str, end: &str| {
            json!({"id": id, "properties": {"pipeline": pipeline, "dealname": "見本",
                "contract_start_date": start, "contract_expiration_date": end}})
        };
        Json(match path.as_str() {
            "/crm/v4/associations/deals/companies/batch/read" => {
                json!({"results": [link("1", &[701])]})
            }
            "/crm/v4/associations/companies/deals/batch/read" => {
                json!({"results": [link("701", &[1, 11, 12, 13])]})
            }
            "/crm/v3/objects/deals/batch/read" => json!({"results": [
                deal("1", "21596025", "2026-12-10", "2027-06-09"),
                deal("11", "21596025", "2026-06-01", "2026-12-01"),
                // 並んで動く別の契約と、納品管理でない取引は見ない
                deal("12", "21596025", "2026-06-01", "2027-05-31"),
                deal("13", "default", "2026-06-01", "2026-12-05"),
            ]}),
            p => panic!("想定外: {p}"),
        })
    });
    let base = spawn(app).await;
    let client = HubSpotClient::new("fake-key".into(), &base, ClientOptions::default()).unwrap();
    let day = |s: &str| s.parse::<chrono::NaiveDate>().unwrap();
    let start = Some(day("2026-12-10"));
    let deals = [
        ("1".to_string(), start, vec![day("2026-12-05")]),
        ("2".to_string(), start, vec![day("2026-12-11")]),
    ];
    let mut stats = Default::default();
    let got = super::read::check_froms(&client, &deals, day("2026-12-31"), &mut stats)
        .await
        .unwrap();
    assert_eq!(got["1"], (day("2026-12-02"), true));
    assert_eq!(got["2"], (day("2026-11-26"), true));
    assert_eq!(stats.searches, 0);
}

/// 同じ会社の取引: 1 = 全部読めた / 2 = 返らない取引がある / 3 = 会社が無い / 9 = 関連を読めない
async fn company_fake(req: Request<Body>) -> Response {
    let path = req.uri().path().to_string();
    let body = to_bytes(req.into_body(), 1 << 20).await.unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    let link = |from: &str, to: &[i64]| json!({"from": {"id": from}, "to": to.iter().map(|t| json!({"toObjectId": t})).collect::<Vec<_>>()});
    if body.contains("\"9\"") {
        return (StatusCode::INTERNAL_SERVER_ERROR, "boom").into_response();
    }
    let v = match path.as_str() {
        "/crm/v4/associations/deals/companies/batch/read" => json!({
            "results": [link("1", &[701]), link("2", &[702])],
            "errors": [{
                "subCategory": "crm.associations.NO_ASSOCIATIONS_FOUND",
                "context": {"fromObjectId": ["3"]}
            }]
        }),
        "/crm/v4/associations/companies/deals/batch/read" => json!({
            "results": [link("701", &[1, 11]), link("702", &[2, 21])]
        }),
        // 21 は返らない
        "/crm/v3/objects/deals/batch/read" => json!({"results": [
            {"id": "1", "properties": {}},
            {"id": "2", "properties": {}},
            {"id": "11", "properties": {"pipeline": "21596025", "dealstage": "52016153", "contract_start_date": "2027-01-01"}}
        ]}),
        p => panic!("想定外: {p}"),
    };
    Json(v).into_response()
}

#[tokio::test]
async fn 同じ会社の取引は_全部読めたものだけ確かめたとみなす() {
    let base = spawn(Router::new().fallback(company_fake)).await;
    let options = ClientOptions {
        max_retries: 0,
        ..Default::default()
    };
    let client = HubSpotClient::new("fake-key".into(), &base, options).unwrap();
    let ids = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let mut stats = Default::default();
    let got = super::read::company_deals(&client, &ids(&["1", "2", "3"]), &mut stats)
        .await
        .unwrap();
    let others: Vec<&str> = got["1"]
        .deals
        .as_ref()
        .expect("全部読めた")
        .iter()
        .map(|d| d.id.as_str())
        .collect();
    assert_eq!(others, ["11"]);
    assert!(got["2"].deals.is_none());
    assert!(got["3"].deals.is_none());
    assert!(!got["1"].many && !got["2"].many && !got["3"].many);
    // 返らない取引がある (2) は、この回は確かめられていない。会社が無い (3) は確かめた結果
    assert!(!got["1"].unverified && got["2"].unverified && !got["3"].unverified);
    assert_eq!(stats.searches, 0);
    // 関連の読み取りの失敗は、呼んだ側が次の周回でやり直す
    assert!(
        super::read::company_deals(&client, &ids(&["9"]), &mut stats)
            .await
            .is_err()
    );
}

/// 今のステージを全部読む決まりは、範囲より前に始まった取引の件数を画面に出す (Search で数えない)
#[tokio::test]
async fn 範囲より前の未実施の商談は件数を画面に出す() {
    let deal = |id: &str, entered: &str| {
        json!({"id": id, "properties": {
            "dealname": format!("架空取引{id}"), "pipeline": "753186575", "dealstage": "1330563334",
            "hs_v2_date_entered_current_stage": entered, "hubspot_owner_id": "101"
        }})
    };
    let (client, _st) = start_fake(Fake {
        results: vec![
            ("1330563334".into(), deal("70", "2026-12-01T03:00:00Z")),
            ("1330563334".into(), deal("71", "2026-08-01T03:00:00Z")),
        ],
        ..Default::default()
    })
    .await;
    let flow = Arc::new(FlowState::new(true));
    let mut cfg = config();
    for r in &mut cfg.rules {
        r.enabled = r.id == "J09b";
        // 既定の表では 10 年前まで見る (D236)。ここでは範囲のある決まりの出し方を見る
        r.lookback_days = None;
    }
    flow.set_settings(StoredSettings {
        config: Some(cfg),
        ..Default::default()
    })
    .await;
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    let r = flow.response(at(NOW), |_| true);
    assert_eq!(r.tasks.len(), 1);
    assert_eq!(r.tasks[0].count, Some(1));
    assert!(
        r.problems
            .iter()
            .any(|p| p.contains("90 日より前から止まっている取引が全社で 1 件")),
        "{:?}",
        r.problems
    );
}

/// J21: 7 日を過ぎた応募は、同じ担当に「前から残っている分」の件数の 1 行で残す (D236)。中身は読まず、検索の合計だけ
#[tokio::test]
async fn 古い応募は件数の1行で残す() {
    let app = json!({"id": "500", "properties": {
        "hs_pipeline": "t_3c8f8179ebedb62c890f1cf2c73ff9c8", "hs_pipeline_stage": "1343099551",
        "ichijitaiounoumu": "必要", "hs_createdate": "2026-12-15T01:00:00Z"
    }});
    // 7 日の範囲の前の日まで
    let end = at("2026-12-08T23:59:59.999+09:00")
        .timestamp_millis()
        .to_string();
    let mut old = app.clone();
    old["id"] = json!("400");
    old["properties"]["hs_createdate"] = json!("2026-10-01T01:00:00Z");
    let (client, st) = start_fake(Fake {
        results: vec![(end.clone(), old), ("1343099551".into(), app)],
        // 件数だけを数える検索 (limit 1) の合計
        totals: vec![("\"limit\":1}".into(), 3037)],
        ..Default::default()
    })
    .await;
    let flow = Arc::new(FlowState::new(true));
    let mut cfg = config();
    // 今日が動かし始める日。前の日の応募も普通の行に出す
    cfg.go_live_date = chrono::NaiveDate::from_ymd_opt(2026, 12, 16);
    for r in &mut cfg.rules {
        r.enabled = r.id == "J21";
    }
    flow.set_settings(StoredSettings {
        config: Some(cfg),
        ..Default::default()
    })
    .await;
    // まだ数えていない・数えられなかった間は、無いとは読ませない
    use super::worker::NOT_COUNTED;
    let waits = |r: &super::FlowTasksResponse| {
        (r.problems.iter())
            .any(|p| p.contains("応募の一次対応（前から残っている分）") && p.contains(NOT_COUNTED))
    };
    st.lock().unwrap().fail = Some("\"limit\":1}".into());
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    flow.count_owners(&client, at(NOW)).await;
    let r = flow.response(at(NOW), |_| true);
    assert_eq!((r.tasks.len(), r.carried.len()), (1, 0));
    assert!(waits(&r), "{:?}", r.problems);
    // 数えられたら、次の周回で同じ担当に 1 行。応募の中身は読まない
    {
        let mut f = st.lock().unwrap();
        f.fail = None;
        f.requests.clear();
    }
    let later = at("2026-12-16T10:15:00+09:00");
    flow.run_cycle(&client, None, later, "1234").await;
    // 全部の件数と、半年より前を除いた件数 (D273)
    assert_eq!(flow.count_owners(&client, later).await.searches, 2);
    let later = at("2026-12-16T10:30:00+09:00");
    flow.run_cycle(&client, None, later, "1234").await;
    let r = flow.response(later, |_| true);
    assert_eq!((r.tasks.len(), r.carried.len()), (1, 1));
    assert!(!waits(&r), "{:?}", r.problems);
    let old = &r.carried[0];
    assert_eq!(old.key, "J21old:owner:all");
    assert_eq!((old.junction.as_str(), old.count), ("J21", Some(3037)));
    assert_eq!(old.assignee_email, r.tasks[0].assignee_email);
    assert_eq!((old.due_on.as_str(), old.overdue_days), ("", 0));
    assert!(!old.can_mark_done);
    assert!(st
        .lock()
        .unwrap()
        .requests
        .iter()
        .any(|(_, _, b)| b.contains("\"limit\":1}") && b.contains(&end)));
}

/// 朝の数え直しが時間の上限で切れたら、前に数えた件数のまま行が出ている人数を知らせる。数え終われば消える
#[tokio::test]
async fn 数え直しが上限で切れたら前に数えた件数だと知らせる() {
    let deal = json!({"id": "70", "properties": {
        "dealname": "架空取引70", "pipeline": "753186575", "dealstage": "1095387442",
        "hubspot_owner_id": "101", "hubspot_owner_assigneddate": "2026-12-01T01:00:00Z"
    }});
    let (client, _) = start_fake(Fake {
        results: vec![("\"101\"".into(), deal)],
        totals: vec![("\"101\"".into(), 234)],
        ..Default::default()
    })
    .await;
    let flow = flow_with_config().await;
    let note = |r: &super::FlowTasksResponse| -> Vec<String> {
        (r.problems.iter())
            .filter(|p| p.contains("前に数えた件数のままです"))
            .cloned()
            .collect()
    };
    let cycle = |t: &'static str| {
        let (flow, client) = (flow.clone(), client.clone());
        async move {
            flow.run_cycle(&client, None, at(t), "1234").await;
            flow.response(at(t), |_| true)
        }
    };
    cycle(NOW).await;
    flow.count_owners(&client, at(NOW)).await;
    // 次の日の朝。数え直す前は、いつもの順番待ちなので知らせない
    let morning = "2026-12-17T07:05:00+09:00";
    assert!(note(&cycle(morning).await).is_empty());
    let s = flow
        .count_owners_within(&client, at(morning), Duration::ZERO)
        .await;
    assert_eq!(s.searches, 1); // 再架電日のまとめ読みだけ
    let r = cycle("2026-12-17T07:20:00+09:00").await;
    let told = note(&r);
    assert!(
        told.iter().any(|p| p.contains("配ったリストに架電する")
            && p.contains("担当者 1 人分は、前に数えた件数のままです")),
        "{:?}",
        r.problems
    );
    assert!(r
        .tasks
        .iter()
        .any(|t| t.key == "J04:owner:101" && t.count == Some(234)));
    // 続きを数え終われば消える
    flow.count_owners(&client, at("2026-12-17T07:20:00+09:00"))
        .await;
    assert!(note(&cycle("2026-12-17T07:35:00+09:00").await).is_empty());
}

/// 前に数えた人とまだ数えていない人が混ざったら、2 つの文に分ける
#[tokio::test]
async fn 数え残しは前に数えた人とまだの人を分けて知らせる() {
    let deal = json!({"id": "70", "properties": {
        "dealname": "架空取引70", "pipeline": "753186575", "dealstage": "1095387442",
        "hubspot_owner_id": "101", "hubspot_owner_assigneddate": "2026-12-01T01:00:00Z"
    }});
    let (client, _) = start_fake(Fake {
        results: vec![("\"101\"".into(), deal)],
        totals: vec![("\"101\"".into(), 234)],
        // 2 人目で読めなくなる
        fail: Some("\"201\"".into()),
        ..Default::default()
    })
    .await;
    let flow = flow_with_config().await;
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    flow.count_owners(&client, at(NOW)).await;
    let morning = at("2026-12-17T07:05:00+09:00");
    flow.run_cycle(&client, None, morning, "1234").await;
    flow.count_owners_within(&client, morning, Duration::ZERO)
        .await;
    let later = at("2026-12-17T07:20:00+09:00");
    flow.run_cycle(&client, None, later, "1234").await;
    let r = flow.response(later, |_| true);
    for want in [
        "担当者 1 人分は、前に数えた件数のままです",
        "2 人のうち 1 人はまだ数えていません",
    ] {
        let found =
            (r.problems.iter()).any(|p| p.contains("配ったリストに架電する") && p.contains(want));
        assert!(found, "{want}: {:?}", r.problems);
    }
}

/// D273: 最後の動きが半年より前の分は件数に入れず、外した件数を行に書く。開いた一覧も同じ条件で読む
#[tokio::test]
async fn 半年より前の不通は数えず_一覧も同じ条件で読む() {
    let deal = json!({"id": "700", "properties": {
        "dealname": "架空取引700", "pipeline": "753186575", "dealstage": "1095387443",
        "hs_v2_date_entered_current_stage": "2026-12-01T01:00:00Z"
    }});
    // 線の条件が入った検索
    let line = at("2026-06-16T00:00:00+09:00")
        .timestamp_millis()
        .to_string();
    let (client, st) = start_fake(Fake {
        results: vec![("1095387443".into(), deal)],
        totals: vec![(line.clone(), 40), ("\"limit\":1}".into(), 1240)],
        ..Default::default()
    })
    .await;
    let flow = Arc::new(FlowState::new(true));
    let mut cfg = config();
    for r in &mut cfg.rules {
        r.enabled = r.id == "J04j";
    }
    flow.set_settings(StoredSettings {
        config: Some(cfg.clone()),
        ..Default::default()
    })
    .await;
    let read = |t: &'static str| {
        let (flow, client) = (flow.clone(), client.clone());
        async move {
            flow.run_cycle(&client, None, at(t), "1234").await;
            let s = flow.count_owners(&client, at(t)).await.searches;
            (s, flow.response(at(t), |_| true))
        }
    };
    assert_eq!(read(NOW).await.0, 2);
    // 1 日 1 回なので、次の周回では数え直さない
    let (searches, r) = read("2026-12-16T10:15:00+09:00").await;
    assert_eq!((searches, r.tasks.len()), (0, 1));
    let t = &r.tasks[0];
    assert_eq!(t.count, Some(40));
    let note = "最後の動きが半年より前の 1,200 件は数えていません";
    assert!(t.action.contains(note), "{}", t.action);

    let groups = |limit: &str| -> Value {
        let f = st.lock().unwrap();
        let (_, _, b) = (f.requests.iter().rev())
            .find(|(_, p, b)| p.ends_with("/search") && b.contains(limit) && b.contains(&line))
            .expect("検索");
        serde_json::from_str::<Value>(b).unwrap()["filterGroups"].clone()
    };
    let counted = groups("\"limit\":1}");
    let list = super::members::read(
        &client,
        &cfg,
        &real_like(),
        &t.key,
        "1234",
        at("2026-12-16T10:15:00+09:00"),
        None,
        &[],
    )
    .await
    .unwrap();
    assert_eq!((list.total, list.items.len()), (40, 1));
    let shown = format!("\"limit\":{}", super::members::SHOWN);
    assert_eq!(groups(&shown), counted);

    // 全部が半年より前になったら行は出さず、外した件数だけを知らせる
    let next = at("2026-06-17T00:00:00+09:00").timestamp_millis();
    st.lock().unwrap().totals[0] = (next.to_string(), 0);
    read("2026-12-17T10:00:00+09:00").await;
    let (_, r) = read("2026-12-17T10:15:00+09:00").await;
    assert!(r.tasks.is_empty(), "{:?}", r.tasks);
    assert!(
        r.problems
            .iter()
            .any(|p| p.contains("最後の動きが半年より前の 1,240 件は数えていません")),
        "{:?}",
        r.problems
    );
}

#[test]
fn 範囲の外はsearchに入れられる条件だけの決まりで数える() {
    let cfg = config();
    let (rules, _) = resolve(&cfg, &real_like());
    let counted: Vec<&str> = rules
        .iter()
        .filter(|r| super::worker::counts_out_of_range(r))
        .map(|r| r.rule.id.as_str())
        .collect();
    // 消えるはずの取引まで数えてしまう決まり (架電・同じ会社・同じ値・チーム・日付の条件) は数えない
    for id in ["J03", "J06", "J07", "J08c", "J09b", "J11", "J18", "J25"] {
        assert!(!counted.contains(&id), "{id}: {counted:?}");
    }
    for id in ["J10", "J15", "J17", "J19", "J21"] {
        assert!(counted.contains(&id), "{id}: {counted:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn 済みの印は読めるまで周回ごとに読み直す() {
    let (audit, conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    // 起動の直後は印の表が読めない
    conn.lock()
        .unwrap()
        .execute_batch("DROP TABLE flow_task_marks")
        .unwrap();
    let (client, _) = start_fake(Fake::default()).await;
    let flow = flow_with_config().await;
    flow.run_cycle(&client, Some(&audit), at(NOW), "1234").await;
    let r = flow.response(at(NOW), |_| true);
    assert!(
        r.problems
            .iter()
            .any(|p| p.contains("「済み」の印をまだ読めていません")),
        "{:?}",
        r.problems
    );
    let key = r
        .tasks
        .iter()
        .find(|t| t.junction == "J01")
        .expect("J01")
        .key
        .clone();
    // 読めるようになったら、次の周回で読み、前に済みにした行は出ない
    {
        let c = conn.lock().unwrap();
        c.execute_batch(
            "CREATE TABLE flow_task_marks (key TEXT PRIMARY KEY, marked_by TEXT NOT NULL, marked_at TEXT NOT NULL)",
        )
        .unwrap();
        c.execute(
            "INSERT INTO flow_task_marks (key, marked_by, marked_at) VALUES (?1, 'x@example.com', ?2)",
            rusqlite::params![key, chrono::Utc::now().to_rfc3339()],
        )
        .unwrap();
    }
    let later = at("2026-12-16T10:15:00+09:00");
    flow.run_cycle(&client, Some(&audit), later, "1234").await;
    let r = flow.response(later, |_| true);
    assert!(
        !r.problems.iter().any(|p| p.contains("「済み」の印")),
        "{:?}",
        r.problems
    );
    assert!(r.tasks.iter().all(|t| t.key != key));
}

#[tokio::test]
async fn 議事の約束をやることに足し_読めなくなっても前の分を残して知らせる() {
    use super::external::{ExternalPromise, ExternalWho, PhoneRead, PromiseRead};
    let promise = |who| ExternalPromise {
        deal_id: "7001".into(),
        deal_name: "架空取引".into(),
        text: "求人票を直す".into(),
        who,
        due: Some("2026-12-14".into()),
        said_on: "2026-12-10".into(),
        from_minutes: true,
        evidence: None,
        event: false,
        due_next_mtg: false,
        old: false,
        mark: "abc".into(),
        quote: None,
        link: None,
        link_label: String::new(),
        stale: None,
        assignee: Some(("cs1@example.com".into(), "架空 二郎".into())),
        as_of: Some("12/16 07:10".into()),
    };
    let day = at(NOW).date_naive();
    let read = |list, phone, has_phone| {
        Ok(Some(PromiseRead {
            list,
            stamp: None,
            phone,
            has_phone,
            days: Default::default(),
        }))
    };
    let (client, st) = start_fake(Fake::default()).await;
    let flow = flow_with_config().await;
    let own = |flow: &FlowState| -> Vec<super::FlowTask> {
        flow.snapshot()
            .tasks
            .into_iter()
            .filter(|t| t.junction == super::external::JUNCTION)
            .collect()
    };
    // まだ読めていないとき: 「無い」とは言わない
    flow.set_promises(Err("案件の一覧を準備しています".into()), day);
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    let problems = flow.snapshot().problems.join("／");
    assert!(own(&flow).is_empty());
    assert!(
        problems.contains("準備しています（まだ出せていません）"),
        "{problems}"
    );
    // 読めた: 弊社の分だけが、担当つきで出る。文は一覧に出ない
    let before = searches(&st);
    flow.set_promises(
        read(
            vec![promise(ExternalWho::Ours), promise(ExternalWho::Customer)],
            PhoneRead::Read,
            true,
        ),
        day,
    );
    assert_eq!(searches(&st), before);
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    let tasks = own(&flow);
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].assignee_email.as_deref(), Some("cs1@example.com"));
    assert!(tasks[0].action.contains("12/16 07:10 に読んだ記録"));
    assert!(!serde_json::to_string(&tasks)
        .unwrap()
        .contains("求人票を直す"));
    // 「済み」を押すと消える
    let shown = |flow: &FlowState| {
        flow.response(at(NOW), |t| t.junction == super::external::JUNCTION)
            .tasks
            .len()
    };
    assert_eq!(shown(&flow), 1);
    flow.mark_done_local(&tasks[0].key);
    assert_eq!(shown(&flow), 0);
    // 次の引き直しが失敗しても、前に読めた分を残す
    flow.set_promises(Err("案件の記録を読めませんでした".into()), day);
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    assert_eq!(own(&flow).len(), 1);
    assert!(flow
        .snapshot()
        .problems
        .iter()
        .any(|p| p.contains("前に読めた分を出しています")));

    // 電話の要約だけ読めない: 議事の分は新しくし、前の電話の約束は残して知らせる
    let phone = |said_on: &str, mark: &str| ExternalPromise {
        from_minutes: false,
        said_on: said_on.into(),
        mark: mark.into(),
        ..promise(ExternalWho::Ours)
    };
    let unread = |flow: &FlowState| {
        flow.snapshot()
            .problems
            .iter()
            .any(|p| p.contains("電話の約束を読めていません"))
    };
    flow.set_promises(
        read(
            vec![phone("2026-12-11", "p1"), phone("2026-11-01", "p2")],
            PhoneRead::Read,
            true,
        ),
        day,
    );
    for (phone, has_phone) in [(PhoneRead::Failed, false), (PhoneRead::Held, false)] {
        flow.set_promises(
            read(vec![promise(ExternalWho::Ours)], phone, has_phone),
            day,
        );
        flow.run_cycle(&client, None, at(NOW), "1234").await;
        let mut keys: Vec<String> = own(&flow).into_iter().map(|t| t.key).collect();
        keys.sort();
        assert_eq!(
            keys,
            ["J20c:7001:2026-12-10:abc", "J20c:7001:2026-12-11:p1"]
        );
        assert!(unread(&flow));
    }
    // 読めたら、注意は消える
    flow.set_promises(read(vec![], PhoneRead::Read, true), day);
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    assert!(own(&flow).is_empty() && !unread(&flow));
}

#[tokio::test]
async fn 電話の約束は_まだ読んでいない_読めない_読めたが無い_を分けて知らせる() {
    use super::external::{PhoneRead, PromiseRead};
    use super::worker::{PHONE_EMPTY, PHONE_NOT_YET, PHONE_UNREAD};
    let (client, _st) = start_fake(Fake::default()).await;
    let flow = flow_with_config().await;
    let day = at(NOW).date_naive();
    // (直前の読み方, 手元にあるか, 要約の入った電話があるか, 出る注意)。上から順に続けて起きる
    let steps = [
        (PhoneRead::Held, false, false, Some(PHONE_NOT_YET)),
        (PhoneRead::Failed, false, false, Some(PHONE_UNREAD)),
        (PhoneRead::Held, false, false, Some(PHONE_UNREAD)),
        (PhoneRead::Read, true, false, Some(PHONE_EMPTY)),
        (PhoneRead::Held, true, false, Some(PHONE_EMPTY)),
        (PhoneRead::Read, true, true, None),
        (PhoneRead::Held, true, true, None),
    ];
    for (i, (phone, has_phone, filled, want)) in steps.into_iter().enumerate() {
        flow.set_promises(
            Ok(Some(PromiseRead {
                list: vec![],
                stamp: None,
                phone,
                has_phone,
                days: crate::handlers::job_copy_live::SourceDays {
                    summary: filled.then_some(day),
                    minutes: Some(day),
                },
            })),
            day,
        );
        flow.run_cycle(&client, None, at(NOW), "1234").await;
        let problems = flow.snapshot().problems.join("／");
        for word in [PHONE_NOT_YET, PHONE_UNREAD, PHONE_EMPTY] {
            assert_eq!(
                problems.contains(word),
                want == Some(word),
                "{i}: {problems}"
            );
        }
    }
}

#[tokio::test]
async fn 議事の約束の元を取り直すのは営業日の朝1回_失敗したら9時までに2回まで() {
    let (hd, hy) = super::rules::FlowConfig::default_rules().holiday_set();
    let cal = super::detect::BusinessCalendar::new(hd, hy);
    let long = Duration::from_secs(3600);
    // (時刻, 起動してからの時間, 読むか, 読んだら全部読めたか)
    let run = |flow: Arc<FlowState>, steps: &[(&str, Duration, bool, bool)]| {
        for (now, uptime, due, ok) in steps {
            assert_eq!(
                flow.promises_refresh_due(at(now), *uptime, &cal),
                *due,
                "{now}"
            );
            if *due && *ok {
                flow.promises_refreshed();
            }
        }
    };
    // 読めた日は 1 回だけ。休みの日と夜は読まない
    run(
        flow_with_config().await,
        &[
            ("2026-12-14T06:59:00+09:00", long, false, true),
            ("2026-12-14T07:05:00+09:00", long, true, true),
            ("2026-12-14T07:20:00+09:00", long, false, true),
            ("2026-12-14T09:00:00+09:00", long, false, true),
            ("2026-12-15T07:00:00+09:00", long, true, true),
            ("2026-12-19T07:10:00+09:00", long, false, true),
            ("2026-12-30T07:10:00+09:00", long, false, true),
            // 周回の間隔が長くて 7 時台を飛ばしても、その日の分は読む
            ("2027-01-04T10:30:00+09:00", long, true, true),
        ],
    );
    // 失敗したら 15 分以上空けて 2 回まで
    run(
        flow_with_config().await,
        &[
            ("2026-12-14T07:00:00+09:00", long, true, false),
            ("2026-12-14T07:10:00+09:00", long, false, false),
            ("2026-12-14T07:15:00+09:00", long, true, false),
            ("2026-12-14T07:30:00+09:00", long, true, false),
            ("2026-12-14T07:45:00+09:00", long, false, false),
            // 次の日はまた最初から。9 時を過ぎたらやり直さない
            ("2026-12-15T08:50:00+09:00", long, true, false),
            ("2026-12-15T09:05:00+09:00", long, false, false),
        ],
    );
    // 再起動: 5 分たってから、営業日の 7〜19 時だけ 1 回
    let min = |m: u64| Duration::from_secs(m * 60);
    run(
        flow_with_config().await,
        &[
            ("2026-12-14T14:00:00+09:00", min(2), false, false),
            ("2026-12-14T14:03:00+09:00", min(5), true, false),
            ("2026-12-14T14:20:00+09:00", min(22), false, false),
        ],
    );
    run(
        flow_with_config().await,
        &[
            ("2026-12-14T19:00:00+09:00", min(5), false, false),
            ("2026-12-19T14:00:00+09:00", min(5), false, false),
        ],
    );
}

#[tokio::test]
async fn 使う項目が無い決まりは検索に入れず_ほかの結果とas_ofを出す() {
    let (client, st) = start_fake(Fake {
        results: vec![("1095457875".into(), bpo_apo("60"))],
        missing_props: vec!["risuto_kadennbi".into()],
        ..Default::default()
    })
    .await;
    let flow = flow_with_config().await;
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    let r = flow.response(at(NOW), |_| true);
    // 止めた決まりの項目は検索に入らない (入れると検索ごと断られる)
    let bodies: Vec<String> = st
        .lock()
        .unwrap()
        .requests
        .iter()
        .filter(|(_, p, _)| p.ends_with("/search"))
        .map(|(_, _, b)| b.clone())
        .collect();
    assert!(!bodies.is_empty());
    assert!(
        bodies.iter().all(|b| !b.contains("risuto_kadennbi")),
        "無い項目を検索に入れた"
    );
    assert!(
        r.problems
            .iter()
            .any(|p| p.contains("「失注から期間を空けて架電に戻す」")
                && p.contains("項目が無いため判定できません")),
        "{:?}",
        r.problems
    );
    // ほかの決まりの結果と as_of は出す
    assert!(!r.as_of.is_empty(), "{:?}", r.problems);
    assert!(r.tasks.iter().any(|t| t.junction == "J06"));
}

#[tokio::test]
async fn 応募に今のステージに入った日が無ければ作成日で検索する() {
    let (client, st) = start_fake(Fake {
        missing_props: vec![super::rules::CURRENT_STAGE_ENTERED.into()],
        ..Default::default()
    })
    .await;
    let flow = Arc::new(FlowState::new(true));
    let mut cfg = config();
    for r in &mut cfg.rules {
        r.enabled = r.id == "J21";
        // 既定の J21 は作成日から数えるので、ステージに入った日から数える形にして確かめる
        r.start_property = None;
    }
    flow.set_settings(StoredSettings {
        config: Some(cfg),
        ..Default::default()
    })
    .await;
    flow.run_cycle(&client, None, at(NOW), "1234").await;
    let r = flow.response(at(NOW), |_| true);
    let app_bodies: Vec<String> = st
        .lock()
        .unwrap()
        .requests
        .iter()
        .filter(|(_, p, _)| p.contains("0-421") && p.ends_with("/search"))
        .map(|(_, _, b)| b.clone())
        .collect();
    assert!(!app_bodies.is_empty(), "応募を読んでいない");
    assert!(app_bodies
        .iter()
        .all(|b| !b.contains(super::rules::CURRENT_STAGE_ENTERED) && b.contains("hs_createdate")));
    assert!(r
        .problems
        .iter()
        .any(|p| p.contains("「応募の一次対応」") && p.contains("作成日から数えています")));
}

/// 議事の約束の材料が 3 営業日より長く増えていなければ、いつの分までかを出す (日付は架空)
#[test]
fn source_days_note_after_three_business_days() {
    use crate::handlers::job_copy_live::SourceDays;
    let d = |s: &str| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
    let cal = super::detect::BusinessCalendar::new(Default::default(), Default::default());
    let days = SourceDays {
        summary: Some(d("2030-03-04")),
        minutes: Some(d("2030-01-15")),
    };
    // 03-04 (月) の 3 営業日後の 03-07 (木) はまだ出さない。議事だけが古い
    assert_eq!(
        super::worker::source_days_note(&days, &cal, d("2030-03-07")).as_deref(),
        Some("MTG の議事は 01/15 の分までです（そのあとの分が増えていないので、約束が出ないことがあります）")
    );
    // 4 営業日後の 03-08 (金) は両方を出す
    assert_eq!(
        super::worker::source_days_note(&days, &cal, d("2030-03-08")).as_deref(),
        Some("電話の要約は 03/04 の分まで、MTG の議事は 01/15 の分までです（そのあとの分が増えていないので、約束が出ないことがあります）")
    );
    // 材料が読めていないときは何も言わない (別の注意が出る)
    assert_eq!(
        super::worker::source_days_note(&SourceDays::default(), &cal, d("2030-03-08")),
        None
    );
}

/// D238: 周回は MTG の記録を定期 MTG に渡し、読めない回は前に読めた記録を使い続ける
#[tokio::test]
async fn 定期mtgは周回で渡されたmtgの記録から数え_読めない回も前の記録を使う() {
    let deal = json!({"id": "92", "properties": {
        "dealname": "架空取引92", "pipeline": "21596025", "dealstage": "121846961",
        "contract_start_date": "2026-10-01", "consultant": "201",
        "hs_v2_date_entered_current_stage": "2026-11-11T01:00:00Z"
    }});
    let (client, _st) = start_fake(Fake {
        results: vec![("121846961".into(), deal)],
        ..Default::default()
    })
    .await;
    let flow = only("J22").await;
    let shown = |t| flow.response(t, |_| true).tasks.len();
    let held = |d: &str| Some([("92".to_string(), d.parse().unwrap())].into());
    // 一度も読めていなければ、ステージに入った 11/11 から 31 日
    let t0 = at(NOW);
    flow.run_cycle(&client, None, t0, "1234").await;
    assert_eq!(shown(t0), 1);
    // 11/20 に MTG をしていれば、12/21 まで出ない
    let t1 = t0 + chrono::Duration::minutes(15);
    flow.set_mtg_dates(held("2026-11-20"));
    flow.run_cycle(&client, None, t1, "1234").await;
    assert_eq!(shown(t1), 0);
    // 読めない回も同じ
    let t2 = t1 + chrono::Duration::minutes(15);
    flow.set_mtg_dates(None);
    flow.run_cycle(&client, None, t2, "1234").await;
    assert_eq!(shown(t2), 0);
}

/// PR #889 の続き: 「閉じない」と入れたか、続きの契約が計上にある契約だけ、計上のキャンセルで隠れていたふだんの行が戻る
#[tokio::test(flavor = "multi_thread")]
async fn 閉じないと入れれば続きの計上が無くてもふだんの行が戻る() {
    let now = at("2027-01-20T10:00:00+09:00");
    let contract = json!({
        "dealname": "架空取引", "pipeline": "21596025", "dealstage": "52016153",
        "contract_start_date": "2026-12-20", "contract_expiration_date": "2027-06-19",
        "hs_v2_date_entered_current_stage": "2026-12-18T01:00:00Z"
    });
    let booked = json!({
        "dealname": "架空取引 キャンセル", "pipeline": "22417753", "dealstage": "53282380",
        "createdate": "2027-01-12T01:00:00Z", "contract_start_date": "2026-12-20",
        "hs_v2_date_entered_current_stage": "2027-01-12T01:00:00Z"
    });
    // 92 は、開始日の違う「継続契約」が計上にある
    let next = json!({
        "dealname": "架空取引 続き", "pipeline": "22417753", "dealstage": "53282375",
        "createdate": "2027-01-15T01:00:00Z", "contract_start_date": "2027-03-01",
        "contract_type": "継続契約"
    });
    // 90 と 91 は別の会社の、同じ形の契約。「閉じない」と入れるのは 90 だけ
    let all = [
        ("92", &contract),
        ("53", &booked),
        ("60", &next),
        ("90", &contract),
        ("91", &contract),
        ("51", &booked),
        ("52", &booked),
    ];
    let (client, _st) = start_fake(Fake {
        results: (all.iter())
            .map(|(id, p)| {
                let stage = p["dealstage"].as_str().unwrap().to_string();
                (stage, json!({"id": id, "properties": p}))
            })
            .collect(),
        links: vec![
            link("deals", "companies", "90", &[700]),
            link("deals", "companies", "51", &[700]),
            link("deals", "companies", "91", &[800]),
            link("deals", "companies", "52", &[800]),
            link("deals", "companies", "92", &[900]),
            link("deals", "companies", "53", &[900]),
            link("companies", "deals", "900", &[92, 53, 60]),
            link("companies", "deals", "700", &[90, 51]),
            link("companies", "deals", "800", &[91, 52]),
        ],
        objects: (all.iter())
            .map(|(id, p)| (("deals".into(), id.to_string()), (*p).clone()))
            .collect(),
        ..Default::default()
    })
    .await;
    let mut cfg = config();
    for r in &mut cfg.rules {
        r.enabled = r.id.starts_with("J26") || r.id == "J17";
    }
    let (audit, conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    let put = |kind: &str, value: String, at: &str| {
        conn.lock()
            .unwrap()
            .execute(
                "INSERT INTO flow_records (deal_id, kind, sub_id, value, by_email, at) VALUES ('90', ?1, '', ?2, 'cs@example.com', ?3)",
                [kind, &value, at],
            )
            .unwrap();
    };
    let rows = || {
        let (cfg, client, audit) = (cfg.clone(), client.clone(), audit.clone());
        async move {
            let flow = Arc::new(FlowState::new(true));
            flow.set_settings(StoredSettings {
                config: Some(cfg),
                ..Default::default()
            })
            .await;
            flow.run_cycle(&client, Some(&audit), now, "1234").await;
            let mut v: Vec<String> = (flow.response(now, |_| true).tasks.iter())
                .map(|t| format!("{} {}", t.junction, t.object_id))
                .collect();
            v.sort();
            v
        }
    };
    let q = json!({"reason": "架空の理由", "refund": false, "amount": null, "asked_on": "2027-01-05", "wish": ""});
    put("cancel_request", q.to_string(), "2027-01-05T01:00:00Z");
    let a = json!({"decision": "approve", "note": "", "asked_on": "2027-01-05", "refund": false, "amount": null});
    put("cancel_ok_manager", a.to_string(), "2027-01-06T01:00:00Z");
    put(
        "cancel_doc_skipped",
        "架空の理由".into(),
        "2027-01-07T01:00:00Z",
    );
    assert_eq!(rows().await, ["J26g 90"]);
    put("cancel_kept", "架空の続き".into(), "2027-01-18T01:00:00Z");
    assert_eq!(rows().await, ["J17 90"]);
    // 92 も同じ相談をする。続きの計上があるので、「閉じない」を入れなくても戻る
    conn.lock()
        .unwrap()
        .execute(
            "INSERT INTO flow_records (deal_id, kind, sub_id, value, by_email, at) SELECT '92', kind, sub_id, value, by_email, at FROM flow_records WHERE kind <> 'cancel_kept'",
            [],
        )
        .unwrap();
    assert_eq!(rows().await, ["J17 90", "J17 92"]);
}

/// D286: 相談が入ると承認の行が出て、担当決めの行が止まる。役割がまだ無くても代わりの宛先に出る。
/// Search の回数は変わらない。相談で承認したキャンセルの計上は、J15b で聞かれない
#[tokio::test(flavor = "multi_thread")]
async fn キャンセルの相談で行が入れ替わり_役割が無くても代わりの宛先に出る() {
    let now = at("2027-01-20T10:00:00+09:00");
    let booked = |id: &str| {
        json!({"id": id, "properties": {
            "dealname": format!("架空取引{id} キャンセル"), "pipeline": "22417753", "dealstage": "53282380",
            "createdate": "2027-01-12T01:00:00Z", "contract_start_date": "2027-02-20",
            "hs_v2_date_entered_current_stage": "2027-01-12T01:00:00Z"
        }})
    };
    let contract = json!({
        "dealname": "架空取引90", "pipeline": "21596025", "dealstage": "52016153",
        "contract_start_date": "2026-12-20", "contract_expiration_date": "2027-06-19",
        "hs_v2_date_entered_current_stage": "2026-12-18T01:00:00Z"
    });
    let (client, st) = start_fake(Fake {
        results: vec![
            (
                "52016153".into(),
                json!({"id": "90", "properties": contract}),
            ),
            ("53282380".into(), booked("51")),
            ("53282380".into(), booked("52")),
        ],
        links: vec![
            link("deals", "companies", "90", &[700]),
            link("deals", "companies", "51", &[700]),
            link("deals", "companies", "52", &[800]),
            link("companies", "deals", "700", &[90, 51]),
            link("companies", "deals", "800", &[52]),
        ],
        objects: vec![
            (("deals".into(), "90".into()), contract.clone()),
            (
                ("deals".into(), "51".into()),
                booked("51")["properties"].clone(),
            ),
            (
                ("deals".into(), "52".into()),
                booked("52")["properties"].clone(),
            ),
        ],
        ..Default::default()
    })
    .await;
    let mut cfg = config();
    cfg.roles.values_mut().for_each(String::clear);
    cfg.fallback_email = "desk@example.com".into();
    for r in &mut cfg.rules {
        r.enabled = r.id.starts_with("J26") || matches!(r.id.as_str(), "J17" | "J15b");
    }
    let (audit, conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    let put = |kind: &str, value: String, at: &str| {
        conn.lock()
            .unwrap()
            .execute(
                "INSERT INTO flow_records (deal_id, kind, sub_id, value, by_email, at) VALUES ('90', ?1, '', ?2, 'cs@example.com', ?3)",
                [kind, &value, at],
            )
            .unwrap();
    };
    let cycle = |cfg: FlowConfig| {
        let (client, audit) = (client.clone(), audit.clone());
        async move {
            let flow = Arc::new(FlowState::new(true));
            flow.set_settings(StoredSettings {
                config: Some(cfg),
                ..Default::default()
            })
            .await;
            flow.run_cycle(&client, Some(&audit), now, "1234").await;
            flow
        }
    };
    let rows = |flow: &FlowState| -> Vec<String> {
        let mut v: Vec<String> = (flow.response(now, |_| true).tasks.iter())
            .map(|t| {
                let who = t.assignee_email.clone().unwrap_or_default();
                format!(
                    "{} {} {who} {}",
                    t.junction, t.object_id, t.assignee_missing
                )
            })
            .collect();
        v.sort();
        v
    };
    let desk = |s: &str| format!("{s} desk@example.com true");
    let flow = cycle(cfg.clone()).await;
    assert_eq!(
        rows(&flow),
        [desk("J15b 51"), desk("J15b 52"), desk("J17 90")]
    );
    let before = searches(&st);

    let q = json!({"reason": "架空の理由", "refund": false, "amount": null, "asked_on": "2027-01-05", "wish": ""});
    put("cancel_request", q.to_string(), "2027-01-05T01:00:00Z");
    let flow = cycle(cfg.clone()).await;
    assert_eq!(
        rows(&flow),
        [desk("J15b 51"), desk("J15b 52"), desk("J26 90")]
    );
    assert_eq!(searches(&st), before * 2, "Search は増えない");
    let title = |flow: &FlowState, id: &str| {
        let tasks = flow.response(now, |_| true).tasks;
        tasks.into_iter().find(|t| t.object_id == id).unwrap().title
    };
    assert!(title(&flow, "51").contains("承認を待っています"));
    assert!(title(&flow, "52").contains("元の契約が見つかりません"));

    // 承認された: 相談の付いた計上は J15b から消え、下書きに承認が写る。相談の無い計上は今までどおり出る
    let a = json!({"decision": "approve", "note": "", "asked_on": "2027-01-05", "refund": false, "amount": null});
    put("cancel_ok_manager", a.to_string(), "2027-01-06T01:00:00Z");
    let flow = cycle(cfg).await;
    assert_eq!(
        rows(&flow),
        [desk("J15b 52"), desk("J26c 90"), desk("J26g 90")]
    );
    assert!(flow.cancel_approval_of("51").is_some() && flow.cancel_approval_of("52").is_none());
}

// ---------------------------------------------------------------------------
// 練習の枠の「やること」 (practice::cycle)
// ---------------------------------------------------------------------------

/// 練習の取引は HubSpot では「未済」のまま。枠の中でアポ日確定へ進めると、SV の行が出る。
/// 印の無い取引は一覧に入っていても出さず、取引の検索は 1 回も HubSpot に送らない
#[tokio::test(flavor = "multi_thread")]
async fn 練習の行は枠の中のステージから出て_hubspotの取引は検索しない() {
    use super::practice::cycle::PracticeFlow;
    use super::practice::store;
    let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    let now = chrono::Utc::now();
    let deal = |name: &str| {
        json!({
            "dealname": name, "pipeline": "753186575", "dealstage": "1095387442",
            "createdate": now.to_rfc3339(), "hubspot_owner_id": "101", "bpo_26": "101",
            "hs_v2_date_entered_current_stage": now.to_rfc3339()
        })
    };
    let objects = [("7001", "【練習】架空運輸"), ("7002", "架空商事")];
    let (client, st) = start_fake(Fake {
        objects: objects
            .map(|(id, n)| (("deals".to_string(), id.to_string()), deal(n)))
            .into(),
        // 検索を HubSpot に送ったら、本物の取引が混ざる形にしておく
        results: vec![("dealstage".into(), bpo_apo("9001"))],
        ..Default::default()
    })
    .await;
    for (id, _) in objects {
        assert!(store::add(&audit, id, "boss@example.com").await.unwrap());
    }
    let pf = PracticeFlow::default();
    let stored = StoredSettings {
        config: Some(config()),
        ..Default::default()
    };
    pf.flow().set_settings(stored).await;
    let sv = config().roles["SV"].clone();
    let rows = |junction: &str| -> Vec<super::FlowTask> {
        (pf.flow().snapshot().tasks.into_iter())
            .filter(|t| t.junction == junction)
            .collect()
    };

    let s = store::load(&audit).await.unwrap();
    pf.refresh(&client, &audit, &s, &[], false).await;
    let snap = pf.flow().snapshot();
    assert!(snap.as_of.is_some(), "{:?}", snap.problems);
    assert!(rows("J06").is_empty(), "HubSpot では未済のまま");

    // 枠の中だけでアポ日確定へ
    let to = super::practice::gate::StageTo {
        pipeline_id: "753186575".into(),
        stage_id: "1095457875".into(),
        label: "アポ日確定".into(),
    };
    let none = Default::default();
    assert!(store::advance(&audit, "7001", None, Some(&to), &none)
        .await
        .unwrap());
    let before = st.lock().unwrap().requests.len();
    let s = store::load(&audit).await.unwrap();
    pf.refresh(&client, &audit, &s, &[], false).await;
    let j06 = rows("J06");
    assert_eq!(j06.len(), 1, "{:?}", pf.flow().snapshot().problems);
    assert_eq!(j06[0].object_id, "7001");
    assert_eq!(j06[0].title, "【練習】架空運輸");
    assert_eq!(j06[0].assignee_email.as_deref(), Some(sv.as_str()));
    let calls = st.lock().unwrap().requests.len() - before;
    assert!(calls <= 15, "2 回目は項目をまとめて読む: {calls}");

    // 枠が変わらなければ回さない
    let before = st.lock().unwrap().requests.len();
    pf.refresh(&client, &audit, &s, &[], false).await;
    assert_eq!(st.lock().unwrap().requests.len(), before);

    let titles: Vec<String> = (pf.flow().snapshot().tasks.iter())
        .map(|t| format!("{}{}", t.object_id, t.title))
        .collect();
    assert!(
        !titles
            .iter()
            .any(|t| t.contains("7002") || t.contains("9001")),
        "{titles:?}"
    );
    let asked: Vec<String> = (st.lock().unwrap().requests.iter())
        .filter(|(_, p, _)| p.starts_with("/crm/v3/objects/deals/search"))
        .map(|(_, _, b)| b.clone())
        .collect();
    assert!(asked.is_empty(), "{asked:?}");
    // 本物の見張り役の一覧には何も入らない
    assert!(FlowState::global().snapshot().tasks.is_empty());
}

/// 見え方を付けた複製からは、HubSpot に書けない
#[tokio::test]
async fn 見え方を付けた複製は書き込みを断る() {
    use crate::hubspot::lens::DealLens;
    let (client, st) = start_fake(Fake::default()).await;
    let lens = DealLens::new(vec![], "【練習】", Default::default());
    let seen = client.with_lens(Arc::new(lens));
    let change = [("dealstage".to_string(), Some("1".to_string()))].into();
    let r = seen.patch_object("deals", "7001", &change).await;
    assert!(r.is_err());
    assert!(st.lock().unwrap().requests.is_empty());
    assert!(client.sees_deal("7001") && !seen.sees_deal("7001"));
}

/// 練習の一覧の取引は、本物の一覧にも件数にも入らない。スイッチが切・一覧が空なら、今までと同じ読み方
#[tokio::test(flavor = "multi_thread")]
async fn 練習の取引は本物の一覧と件数から外れる() {
    use super::practice::config::PracticeEnv;
    use super::practice::{cycle::real_only_with, store};
    use crate::hubspot::lens::DealLens;
    let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    let found = |id: &str| ("1095457875".to_string(), bpo_apo(id));
    let (client, st) = start_fake(Fake {
        results: vec![found("7001"), found("9001")],
        totals: vec![("担当".into(), 40)],
        objects: vec![(
            ("deals".into(), "7001".into()),
            bpo_apo("7001")["properties"].clone(),
        )],
        ..Default::default()
    })
    .await;
    let (on, off) = (
        PracticeEnv {
            on: true,
            ..Default::default()
        },
        PracticeEnv::default(),
    );
    let held = Default::default();
    let j06 = |flow: &FlowState| -> Vec<String> {
        (flow.snapshot().tasks.iter())
            .filter(|t| t.junction == "J06")
            .map(|t| t.object_id.clone())
            .collect()
    };

    // 一覧が空なら、読む回数も結果も変わらない
    let flow = flow_with_config().await;
    flow.run_cycle(&client, Some(&audit), at(NOW), "1").await;
    let plain = st.lock().unwrap().requests.len();
    let seen = real_only_with(&on, &client, Some(&audit), &held).await;
    let flow = flow_with_config().await;
    flow.run_cycle(&seen, Some(&audit), at(NOW), "1").await;
    assert_eq!(st.lock().unwrap().requests.len(), plain * 2);
    assert_eq!(j06(&flow).len(), 2);

    assert!(store::add(&audit, "7001", "boss@example.com")
        .await
        .unwrap());
    // スイッチが切なら、一覧に入っていても今までどおり
    let seen = real_only_with(&off, &client, Some(&audit), &held).await;
    assert!(!seen.hides_deal("7001", "架空取引7001"));
    // 名前に【練習】があれば、スイッチが切でも・一覧に無くても除く
    assert!(seen.hides_deal("7009", "【練習】架空"));
    // 前に読んだ記録に残っていても、次の周回で消える
    let seen = real_only_with(&on, &client, Some(&audit), &held).await;
    let later = at(NOW) + chrono::Duration::minutes(1);
    flow.run_cycle(&seen, Some(&audit), later, "1").await;
    assert_eq!(j06(&flow), ["9001"]);
    // 読み直しても入らない
    let flow = flow_with_config().await;
    flow.run_cycle(&seen, Some(&audit), at(NOW), "1").await;
    assert_eq!(j06(&flow), ["9001"]);
    // 一覧を読めなければ、前に読めた一覧で外す
    let seen = real_only_with(&on, &client, None, &held).await;
    assert!(seen.hides_deal("7001", "") && !seen.hides_deal("9001", ""));

    // 件数は、条件に合う練習の取引の分だけ引く。1 件だけ読む検索でも、残りの 1 件が返る
    let lens = DealLens::hiding(&["7001".into()], "【練習】", Default::default());
    let seen = client.with_lens(Arc::new(lens));
    let body = |stage: &str, name: &str| {
        json!({ "filterGroups": [{ "filters": [
            { "propertyName": "dealstage", "operator": "EQ", "value": stage }] }],
            "properties": [name], "limit": 1 })
    };
    let v = (seen.search("deals", body("1095457875", "担当")).await).unwrap();
    assert_eq!(v["total"], 39);
    assert_eq!(v["results"].as_array().unwrap().len(), 1);
    assert_eq!(v["results"][0]["id"], "9001");
    let v = (seen.search("deals", body("10", "担当")).await).unwrap();
    assert_eq!(v["total"], 40, "条件に合わない練習の取引は引かない");

    // 一覧を一度も読めていなくても、名前に【練習】のある取引は出ず、件数を見る検索では次の 1 件が返る
    let mut named = bpo_apo("7005");
    named["properties"]["dealname"] = json!("【練習】架空運輸");
    st.lock().unwrap().results = vec![("1095457875".into(), named), found("9001")];
    for seen in [
        real_only_with(&on, &client, None, &Default::default()).await,
        real_only_with(&off, &client, Some(&audit), &held).await,
    ] {
        let flow = flow_with_config().await;
        flow.run_cycle(&seen, Some(&audit), at(NOW), "1").await;
        assert_eq!(j06(&flow), ["9001"]);
        let v = (seen.search("deals", body("1095457875", "担当")).await).unwrap();
        assert_eq!(
            (&v["total"], &v["results"][0]["id"]),
            (&json!(39), &json!("9001"))
        );
    }
}

/// 契約日は変えず、練習の日付だけを満了の 60 日前へ進めると継続の行が出る。戻すと消える
#[tokio::test(flavor = "multi_thread")]
async fn 練習の日付を満了の60日前へ進めると継続の行が出る() {
    use super::practice::cycle::PracticeFlow;
    use super::practice::{gate::StageTo, store};
    let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    let today = store::now_at(None).date_naive();
    let end = today + chrono::Duration::days(180);
    let props = json!({
        "dealname": "【練習】架空運輸", "pipeline": "21596025", "dealstage": "52016155",
        "consultant": "201", "hubspot_owner_id": "101",
        "contract_start_date": today.to_string(), "contract_expiration_date": end.to_string(),
        "hs_v2_date_entered_current_stage": chrono::Utc::now().to_rfc3339()
    });
    let (client, _st) = start_fake(Fake {
        objects: vec![(("deals".into(), "7001".into()), props)],
        ..Default::default()
    })
    .await;
    assert!(store::add(&audit, "7001", "boss@example.com")
        .await
        .unwrap());
    let pf = PracticeFlow::default();
    let stored = StoredSettings {
        config: Some(config()),
        ..Default::default()
    };
    pf.flow().set_settings(stored).await;
    let j24 = || {
        let snap = pf.flow().snapshot();
        assert!(snap.as_of.is_some(), "{:?}", snap.problems);
        (snap.tasks.iter()).any(|t| t.junction == "J24" && t.object_id == "7001")
    };

    let s = store::load(&audit).await.unwrap();
    pf.refresh(&client, &audit, &s, &[], false).await;
    assert!(!j24());
    let steps = pf.steps(&client, &audit, &s).await.unwrap();
    assert!(steps.windows(2).all(|w| w[0].date <= w[1].date));
    let to = (steps.iter().find(|x| x.label == "満了の 60 日前")).unwrap();
    assert_eq!(to.date, (end - chrono::Duration::days(60)).to_string());

    // 進める: 枠の中で入ったステージの時刻も、練習の日付になる
    let day = to.date.parse().unwrap();
    store::set_clock(&audit, Some(day), "boss@example.com")
        .await
        .unwrap();
    let s = store::load(&audit).await.unwrap();
    pf.refresh(&client, &audit, &s, &[], false).await;
    assert!(j24(), "{:?}", pf.flow().snapshot().problems);
    let steps = pf.steps(&client, &audit, &s).await.unwrap();
    assert!(steps.iter().all(|x| x.date > to.date), "過ぎた日は出さない");
    let stage = StageTo {
        pipeline_id: "21596025".into(),
        stage_id: "52016155".into(),
        label: "架空".into(),
    };
    let none = Default::default();
    assert!(store::advance(&audit, "7001", None, Some(&stage), &none)
        .await
        .unwrap());
    let s = store::load(&audit).await.unwrap();
    let at = s.deals[0].values["hs_v2_date_entered_current_stage"].clone();
    let at = super::detect::parse_hubspot_time(&at.unwrap()).unwrap();
    assert_eq!(
        at.with_timezone(&super::detect::jst()).date_naive(),
        s.clock.unwrap()
    );

    // 戻す
    assert!(
        store::set_clock(&audit, Some(today - chrono::Duration::days(1)), "b")
            .await
            .is_err()
    );
    store::set_clock(&audit, None, "boss@example.com")
        .await
        .unwrap();
    let s = store::load(&audit).await.unwrap();
    pf.refresh(&client, &audit, &s, &[], false).await;
    assert!(!j24());
}

/// 月に 1 回の行は、行の番号に取引の番号が入らず、練習と本物で同じになる。
/// 練習の画面で押せる行を全部済みにしても、残す番号は全部分かれ、本物の側には何も付かない
#[tokio::test(flavor = "multi_thread")]
async fn 練習で付けた済みは_どの行でも本物と分かれる() {
    use super::practice::{config::PracticeEnv, routes::router_with, store};
    use super::worker::{recent_marks, Undo, PRACTICE_MARK};
    use chrono::Datelike;
    let (audit, conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    let (now, old) = (chrono::Utc::now(), chrono::Duration::days(20));
    let entered = (now - old).to_rfc3339();
    // 止めている先 (月に 1 回の行) と、満了の前の契約 (取引ごとの行)
    let blocked = json!({
        "dealname": "【練習】架空運輸", "pipeline": "753186575", "dealstage": "1095387444",
        "createdate": entered, "hubspot_owner_id": "101",
        "hs_v2_date_entered_current_stage": entered
    });
    let (start, end) = (
        store::now_at(None).date_naive() - chrono::Duration::days(60),
        store::now_at(None).date_naive() + chrono::Duration::days(70),
    );
    let running = json!({
        "dealname": "【練習】架空倉庫", "pipeline": "21596025", "dealstage": "52016155",
        "consultant": "201", "hubspot_owner_id": "101", "createdate": entered,
        "contract_start_date": start.to_string(), "contract_expiration_date": end.to_string(),
        "hs_v2_date_entered_current_stage": entered
    });
    let (client, _st) = start_fake(Fake {
        objects: vec![
            (("deals".into(), "7001".into()), blocked),
            (("deals".into(), "7002".into()), running),
        ],
        ..Default::default()
    })
    .await;
    for id in ["7001", "7002"] {
        assert!(store::add(&audit, id, ADMIN).await.unwrap());
    }
    // 月の行が必ず出ている日 (来月の 20 日) まで進める
    let day = store::now_at(None).date_naive().with_day(1).unwrap() + chrono::Months::new(1);
    store::set_clock(&audit, day.with_day(20), ADMIN)
        .await
        .unwrap();

    let pf: Arc<super::practice::cycle::PracticeFlow> = Arc::default();
    let stored = StoredSettings {
        config: Some(config()),
        ..Default::default()
    };
    pf.flow().set_settings(stored).await;
    let env: fn() -> PracticeEnv = || {
        PracticeEnv::from_values(
            Some("1"),
            Some("x+1@example.com"),
            Some(ADMIN),
            None,
            Some(ADMIN),
        )
    };
    let mut state = crate::handlers::admin::contract_tests::test_state(Some(audit.clone()));
    let inner = Arc::get_mut(&mut state).unwrap();
    inner.hubspot = Some(client);
    inner.config.allowed_domains = vec!["example.com".into()];
    let access = CrmAccess::from_list("").with_test_role(ADMIN, CrmRole::Admin);
    let app = Router::new()
        .merge(router_with(access, env, pf.clone()))
        .route("/__test/session", routing::post(inject))
        .with_state(state)
        .layer(SessionManagerLayer::new(MemoryStore::default()));
    let boss = login(&app, ADMIN).await;
    let uri = "/api/flow/practice/tasks";
    let (s, v) = call(&app, "GET", uri, Some(&boss), false, "").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let keys: Vec<String> = (v["list"]["tasks"].as_array().unwrap().iter())
        .filter(|t| t["can_mark_done"] == true)
        .map(|t| t["key"].as_str().unwrap().to_string())
        .collect();
    let monthly = (keys.iter().find(|k| k.starts_with("J04h:owner:all:month:")))
        .unwrap_or_else(|| panic!("月に 1 回の行が出ていない: {keys:?}"))
        .clone();
    assert!(keys.iter().any(|k| k.contains("7002")), "{keys:?}");

    // 本物で先に済みにした月の行は、練習の画面では済みにならない
    let real = Arc::new(FlowState::new(true));
    let (r, a, k) = (real.clone(), audit.clone(), monthly.clone());
    tokio::task::spawn_blocking(move || r.save_mark(&a, &k, TESTER, false, now))
        .await
        .unwrap()
        .unwrap();
    let again = FlowState::for_practice();
    assert!(again.load_marks(&audit).await && !again.is_done(&monthly));

    let post = |key: String, done: bool| {
        let (app, boss) = (app.clone(), boss.clone());
        async move {
            let body = json!({ "key": key, "done": done }).to_string();
            let uri = "/api/flow/practice/tasks/done";
            let (s, v) = call(&app, "POST", uri, Some(&boss), true, &body).await;
            assert_eq!(s, StatusCode::OK, "{key}: {v}");
        }
    };
    for k in &keys {
        post(k.clone(), true).await;
    }
    let saved = || -> Vec<String> {
        let c = conn.lock().unwrap();
        let mut q = c
            .prepare("SELECT key FROM flow_task_marks WHERE marked_by <> ?1")
            .unwrap();
        let rows = q.query_map([TESTER], |r| r.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    };
    assert_eq!(saved().len(), keys.len());
    assert!(
        saved().iter().all(|k| k.starts_with(PRACTICE_MARK)),
        "{:?}",
        saved()
    );
    // 本物の側: 再起動しても、済みなのは本物で付けた 1 行だけ。「済みにしたもの」にも出ない
    let after = FlowState::new(true);
    assert!(after.load_marks(&audit).await);
    for k in &keys {
        assert_eq!(after.is_done(k), *k == monthly, "{k}");
    }
    let (a, old) = (audit.clone(), now - old);
    let seen = tokio::task::spawn_blocking(move || recent_marks(&a, ADMIN, &[], old, 50))
        .await
        .unwrap()
        .unwrap();
    assert!(seen.is_empty(), "{seen:?}");
    // 練習の側: 再起動しても済みのまま
    let again = FlowState::for_practice();
    assert!(again.load_marks(&audit).await && keys.iter().all(|k| again.is_done(k)));

    // 本物の口からは、練習の印を戻せない。練習で戻しても、本物の印は残る
    let (r, a, k) = (real, audit.clone(), format!("{PRACTICE_MARK}{monthly}"));
    let undo = tokio::task::spawn_blocking(move || r.undo_mark(&a, &k, ADMIN, true));
    assert_eq!(undo.await.unwrap(), Ok(Undo::NotYours));
    post(monthly.clone(), false).await;
    let after = FlowState::new(true);
    assert!(after.load_marks(&audit).await && after.is_done(&monthly));
    let again = FlowState::for_practice();
    assert!(again.load_marks(&audit).await && !again.is_done(&monthly));
}

/// 「済み」の表に書くのは、番号を分ける [`FlowState::save_mark`]・[`FlowState::undo_mark`] だけ。
/// 直接書く所が増えると、練習の分け忘れになる
#[test]
fn 済みの表に直接書く所が増えていない() {
    fn walk(dir: &std::path::Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") && !p.ends_with("worker_tests.rs") {
                let text = std::fs::read_to_string(&p).unwrap();
                let words: Vec<&str> = text.split_whitespace().collect();
                for w in words.windows(3) {
                    let w = w.join(" ").to_uppercase();
                    if w.contains("INTO FLOW_TASK_MARKS") || w.contains("UPDATE FLOW_TASK_MARKS") {
                        out.push(p.file_name().unwrap().to_string_lossy().into_owned());
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut out,
    );
    out.sort();
    out.dedup();
    assert_eq!(out, ["worker.rs"]);
    let worker = include_str!("worker.rs");
    assert_eq!(worker.matches("INTO flow_task_marks").count(), 1);
    assert_eq!(worker.matches("UPDATE flow_task_marks").count(), 1);
}
