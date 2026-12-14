//! 担当コンサルの定期読み取りのテスト。本物の HubSpot には通信しない (127.0.0.1 の偽 HubSpot を使う)。

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::{
    body::{to_bytes, Body},
    extract::State,
    http::{Request, StatusCode},
    response::Response,
    Router,
};
use serde_json::{json, Value};

use super::*;
use crate::hubspot::{ClientOptions, HubSpotClient};

// ---------------------------------------------------------------------------
// 設定
// ---------------------------------------------------------------------------

#[test]
fn kill_switch_and_interval_parsing() {
    let on = PollConfig::from_values(None, None);
    assert!(on.enabled);
    assert_eq!(on.interval, Duration::from_secs(60));
    for off in ["0", "false", "OFF", " off ", "no", "False"] {
        assert!(!PollConfig::from_values(Some(off), None).enabled, "{off:?}");
    }
    for v in ["1", "true", "on", ""] {
        assert!(PollConfig::from_values(Some(v), None).enabled, "{v:?}");
    }
    // 最小 30 秒、数でなければ既定
    assert_eq!(
        PollConfig::from_values(None, Some("10")).interval,
        Duration::from_secs(30)
    );
    assert_eq!(
        PollConfig::from_values(None, Some("30")).interval,
        Duration::from_secs(30)
    );
    assert_eq!(
        PollConfig::from_values(None, Some(" 120 ")).interval,
        Duration::from_secs(120)
    );
    assert_eq!(
        PollConfig::from_values(None, Some("abc")).interval,
        Duration::from_secs(60)
    );
    assert_eq!(
        PollConfig::from_values(None, Some("-5")).interval,
        Duration::from_secs(60)
    );
}

// ---------------------------------------------------------------------------
// 位置
// ---------------------------------------------------------------------------

#[test]
fn initial_cursor_and_overlap() {
    let now = 1_700_000_000_000;
    let s = PollState::new(now);
    assert_eq!(s.cursor_ms, now - 10 * 60 * 1000);
    assert_eq!(s.since_ms(), now - 12 * 60 * 1000);
    let exact = PollState {
        resume_exact: true,
        ..s.clone()
    };
    assert_eq!(exact.since_ms(), s.cursor_ms);
}

#[test]
fn next_cursor_never_skips() {
    // 打ち切っていなければ周回を始めた時刻
    assert_eq!(next_cursor(1_000, 5_000, false, Some(4_000)), 5_000);
    // 打ち切ったら処理した最後の更新時刻まで
    assert_eq!(next_cursor(1_000, 5_000, true, Some(3_000)), 3_000);
    // 後ろへは戻らない
    assert_eq!(next_cursor(1_000, 500, false, None), 1_000);
    assert_eq!(next_cursor(1_000, 5_000, true, None), 1_000);
    assert_eq!(next_cursor(1_000, 5_000, true, Some(900)), 1_000);
}

#[test]
fn parse_time_accepts_iso_and_millis() {
    assert_eq!(
        parse_time_ms(&json!("2023-11-14T22:13:20.000Z")),
        Some(1_700_000_000_000)
    );
    assert_eq!(
        parse_time_ms(&json!("1700000000000")),
        Some(1_700_000_000_000)
    );
    assert_eq!(parse_time_ms(&json!(5)), Some(5));
    assert_eq!(parse_time_ms(&json!("x")), None);
    assert_eq!(parse_time_ms(&Value::Null), None);
}

fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn hist(id: &str, ts: &[i64]) -> Value {
    json!({
        "id": id,
        "properties": {"consultant": "7"},
        "propertiesWithHistory": {"consultant": ts.iter().map(|t| json!({"value": "7", "timestamp": iso(*t)})).collect::<Vec<_>>()}
    })
}

#[test]
fn pick_changed_uses_latest_history_timestamp() {
    let since = 1_000_000;
    let results = vec![
        hist("1", &[since + 10, since - 500]),  // 最新が後 → 選ぶ
        hist("2", &[since - 1, since - 9_000]), // 古い変更だけ → 選ばない
        hist("3", &[since]),                    // ちょうど since は選ばない
        hist("4", &[since - 5, since + 99]),    // 順不同でも最新で判断
        json!({"id": "5", "properties": {}}),   // 履歴なし
    ];
    let picked = pick_changed(&results, since, &HashSet::new());
    assert_eq!(
        picked,
        vec![("1".to_string(), since + 10), ("4".to_string(), since + 99)]
    );
    // 処理済みの (ID, 時刻) は選ばない。同じ ID でも新しい変更なら選ぶ
    let handled: HashSet<(String, i64)> = [("1".to_string(), since + 10)].into_iter().collect();
    assert_eq!(
        pick_changed(&results, since, &handled),
        vec![("4".to_string(), since + 99)]
    );
    let newer = vec![hist("1", &[since + 20])];
    assert_eq!(
        pick_changed(&newer, since, &handled),
        vec![("1".to_string(), since + 20)]
    );
}

// ---------------------------------------------------------------------------
// 偽 HubSpot を通した周回
// ---------------------------------------------------------------------------

type Responder = Box<dyn Fn(&str, &str, &Value) -> (u16, Value) + Send + Sync>;

struct Fake {
    calls: Mutex<Vec<(String, String, Value)>>,
    respond: Mutex<Responder>,
}

impl Fake {
    fn set(&self, r: Responder) {
        *self.respond.lock().unwrap() = r;
    }
    fn take_calls(&self) -> Vec<(String, String, Value)> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }
}

async fn fake_handle(State(fake): State<Arc<Fake>>, req: Request<Body>) -> Response {
    let (parts, body) = req.into_parts();
    let bytes = to_bytes(body, 1 << 20).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let method = parts.method.to_string();
    let path = parts.uri.path().to_string();
    fake.calls
        .lock()
        .unwrap()
        .push((method.clone(), path.clone(), body.clone()));
    let (status, out) = {
        let respond = fake.respond.lock().unwrap();
        (*respond)(&method, &path, &body)
    };
    Response::builder()
        .status(StatusCode::from_u16(status).unwrap())
        .header("content-type", "application/json")
        .body(Body::from(out.to_string()))
        .unwrap()
}

async fn start_fake(r: Responder) -> (Arc<Fake>, HubSpotClient) {
    let fake = Arc::new(Fake {
        calls: Mutex::default(),
        respond: Mutex::new(r),
    });
    let app = Router::new().fallback(fake_handle).with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let opts = ClientOptions {
        timeout: Duration::from_secs(5),
        max_retries: 0,
        retry_base_delay: Duration::from_millis(1),
        search_min_interval: Duration::ZERO,
        rate_limited_min_wait: Duration::from_millis(1),
    };
    let client = HubSpotClient::new("tok".into(), &format!("http://{addr}"), opts).unwrap();
    (fake, client)
}

const NOW: i64 = 1_700_000_000_000;

/// 取引 1〜3 を返す。1 と 3 は担当が最近変わった、2 は別の項目だけ変わった
fn normal_responder() -> Responder {
    Box::new(|method, path, _body| match (method, path) {
        ("POST", "/crm/v3/objects/deals/search") => (
            200,
            json!({"results": [
                {"id": "1", "properties": {"hs_lastmodifieddate": iso(NOW - 60_000)}},
                {"id": "2", "properties": {"hs_lastmodifieddate": iso(NOW - 50_000)}},
                {"id": "3", "properties": {"hs_lastmodifieddate": iso(NOW - 40_000)}}
            ]}),
        ),
        ("POST", "/crm/v3/objects/deals/batch/read") => (
            200,
            json!({"results": [
                hist("1", &[NOW - 60_000]),
                hist("2", &[NOW - 86_400_000]),
                hist("3", &[NOW - 40_000, NOW - 99_999_999])
            ]}),
        ),
        _ => (500, json!({})),
    })
}

#[tokio::test]
async fn tick_picks_consultant_changes_and_dedupes_within_overlap() {
    let (fake, client) = start_fake(normal_responder()).await;
    let mut state = PollState::new(NOW);
    let since = state.since_ms();
    let r = tick(&client, &mut state, NOW).await.unwrap();
    assert_eq!(r.modified, 3);
    assert!(!r.truncated);
    assert_eq!(r.changed, vec!["1".to_string(), "3".to_string()]);
    assert_eq!(state.cursor_ms, NOW);

    let calls = fake.take_calls();
    assert_eq!(calls.len(), 2);
    let search = &calls[0].2;
    assert_eq!(
        search.pointer("/filterGroups/0/filters/0"),
        Some(
            &json!({"propertyName": "hs_lastmodifieddate", "operator": "GTE", "value": since.to_string()})
        )
    );
    assert_eq!(
        search.pointer("/sorts/0"),
        Some(&json!({"propertyName": "hs_lastmodifieddate", "direction": "ASCENDING"}))
    );
    assert_eq!(search.get("limit"), Some(&json!(100)));
    assert_eq!(
        calls[1].2.get("propertiesWithHistory"),
        Some(&json!(["consultant"]))
    );

    // 次の周回は 前回の位置 - 2 分 から。同じ変更は重なりの中でも 2 度処理しない
    let r = tick(&client, &mut state, NOW + 60_000).await.unwrap();
    assert!(r.changed.is_empty());
    let calls = fake.take_calls();
    assert_eq!(
        calls[0].2.pointer("/filterGroups/0/filters/0/value"),
        Some(&json!((NOW - 120_000).to_string()))
    );
    assert_eq!(state.cursor_ms, NOW + 60_000);
}

#[tokio::test]
async fn errors_do_not_advance_cursor() {
    let (fake, client) = start_fake(Box::new(|_, _, _| (500, json!({})))).await;
    let mut state = PollState::new(NOW);
    state.handled.insert(("9".to_string(), NOW - 1));
    let before = state.clone();
    assert!(tick(&client, &mut state, NOW).await.is_err());
    assert_eq!(state, before);

    // Search は通っても、履歴の読み取りで失敗したら進めない
    fake.set(Box::new(|method, path, _| match (method, path) {
        ("POST", "/crm/v3/objects/deals/search") => (
            200,
            json!({"results": [{"id": "1", "properties": {"hs_lastmodifieddate": iso(NOW)}}]}),
        ),
        _ => (503, json!({})),
    }));
    assert!(tick(&client, &mut state, NOW).await.is_err());
    assert_eq!(state, before);

    // 直ったら同じ位置から読み直して拾う
    fake.set(normal_responder());
    fake.take_calls();
    let r = tick(&client, &mut state, NOW).await.unwrap();
    assert_eq!(r.changed, vec!["1".to_string(), "3".to_string()]);
    let calls = fake.take_calls();
    assert_eq!(
        calls[0].2.pointer("/filterGroups/0/filters/0/value"),
        Some(&json!(before.since_ms().to_string()))
    );
}

#[tokio::test]
async fn truncated_tick_advances_only_to_last_processed() {
    // 毎ページ 100 件・次ページありを返し続ける (更新時刻は ID ごとに 1 秒ずつ増える)
    let base = NOW - 5 * 60 * 1000;
    let (fake, client) = start_fake(Box::new(move |method, path, body| match (method, path) {
        ("POST", "/crm/v3/objects/deals/search") => {
            let start: i64 = body
                .get("after")
                .and_then(Value::as_str)
                .map_or(0, |a| a.parse().unwrap());
            let results: Vec<Value> = (start..start + 100)
                .map(|i| json!({"id": (i + 1).to_string(), "properties": {"hs_lastmodifieddate": iso(base + i * 10)}}))
                .collect();
            (200, json!({"results": results, "paging": {"next": {"after": (start + 100).to_string()}}}))
        }
        ("POST", "/crm/v3/objects/deals/batch/read") => (200, json!({"results": []})),
        _ => (500, json!({})),
    }))
    .await;
    let mut state = PollState::new(NOW);
    let r = tick(&client, &mut state, NOW).await.unwrap();
    assert!(r.truncated);
    assert_eq!(r.modified, MAX_PER_TICK);
    // 処理した最後 (2,000 件目) の更新時刻まで。周回を始めた時刻 (NOW) までは進めない
    assert_eq!(state.cursor_ms, base + (MAX_PER_TICK as i64 - 1) * 10);
    assert!(state.resume_exact);
    let calls = fake.take_calls();
    let searches = calls.iter().filter(|c| c.1.ends_with("/search")).count();
    assert_eq!(searches, MAX_PER_TICK / 100);
    // 履歴の読み取りは 50 件ずつ
    let reads: Vec<&Value> = calls
        .iter()
        .filter(|c| c.1.ends_with("/batch/read"))
        .map(|c| &c.2)
        .collect();
    assert_eq!(reads.len(), MAX_PER_TICK / 50);
    assert!(reads
        .iter()
        .all(|b| b.get("inputs").and_then(Value::as_array).unwrap().len() == 50));

    // 次の周回は重なりを付けずに位置から読む
    tick(&client, &mut state, NOW + 60_000).await.unwrap();
    let calls = fake.take_calls();
    assert_eq!(
        calls[0].2.pointer("/filterGroups/0/filters/0/value"),
        Some(&json!((base + (MAX_PER_TICK as i64 - 1) * 10).to_string()))
    );
}
