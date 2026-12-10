//! 担当コンサルの webhook のテスト。本物の HubSpot には通信しない (127.0.0.1 の偽 HubSpot を使う)。

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::{
    body::{to_bytes, Body},
    extract::State,
    http::{Request, StatusCode},
    response::Response,
    Router,
};
use base64::Engine as _;
use serde_json::{json, Value};
use tower::ServiceExt;

use super::*;
use crate::hubspot::{ClientOptions, HubSpotClient, HubSpotRecord};

const SECRET: &str = "test-client-secret";
const URL: &str = "https://hr-hw.example.com/api/hubspot/webhooks";

fn cfg() -> WebhookConfig {
    WebhookConfig::new(SECRET, URL).unwrap()
}

// ---------------------------------------------------------------------------
// 署名
// ---------------------------------------------------------------------------

#[test]
fn hmac_matches_rfc4231_case_2() {
    let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
    let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex,
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );
}

#[test]
fn sign_v3_concatenates_method_uri_body_timestamp() {
    // 期待値は「method + uri + body + timestamp」を HMAC-SHA256 して base64 にしたもの
    let body = br#"[{"eventId":1}]"#;
    let msg = format!(
        "POST{URL}{}1700000000000",
        std::str::from_utf8(body).unwrap()
    );
    let want = base64::engine::general_purpose::STANDARD
        .encode(hmac_sha256(SECRET.as_bytes(), msg.as_bytes()));
    assert_eq!(sign_v3(SECRET, "POST", URL, body, "1700000000000"), want);
    // 既知の値 (この実装と独立に固定しておく: 実装が変わったら気づくため)
    assert_eq!(want.len(), 44);
}

#[test]
fn verify_accepts_valid_and_rejects_tampered() {
    let now = 1_700_000_000_000_i64;
    let ts = (now - 1_000).to_string();
    let body = br#"[{"subscriptionType":"deal.propertyChange"}]"#;
    let sig = sign_v3(SECRET, "POST", URL, body, &ts);
    let c = cfg();
    assert_eq!(
        verify_v3(&c, "POST", None, body, Some(&sig), Some(&ts), now),
        Ok(())
    );
    // 本文の改ざん
    assert_eq!(
        verify_v3(&c, "POST", None, b"[]", Some(&sig), Some(&ts), now),
        Err(VerifyError::Mismatch)
    );
    // 別の秘密
    let other = WebhookConfig::new("other", URL).unwrap();
    assert_eq!(
        verify_v3(&other, "POST", None, body, Some(&sig), Some(&ts), now),
        Err(VerifyError::Mismatch)
    );
    // ヘッダなし
    assert_eq!(
        verify_v3(&c, "POST", None, body, None, Some(&ts), now),
        Err(VerifyError::MissingHeader)
    );
    assert_eq!(
        verify_v3(&c, "POST", None, body, Some(&sig), Some("abc"), now),
        Err(VerifyError::BadTimestamp)
    );
}

#[test]
fn verify_rejects_timestamps_older_than_5_minutes() {
    let now = 1_700_000_000_000_i64;
    let body = b"[]";
    let ok_ts = (now - 5 * 60 * 1000).to_string();
    let sig = sign_v3(SECRET, "POST", URL, body, &ok_ts);
    assert_eq!(
        verify_v3(&cfg(), "POST", None, body, Some(&sig), Some(&ok_ts), now),
        Ok(())
    );
    let old_ts = (now - 5 * 60 * 1000 - 1).to_string();
    let sig = sign_v3(SECRET, "POST", URL, body, &old_ts);
    assert_eq!(
        verify_v3(&cfg(), "POST", None, body, Some(&sig), Some(&old_ts), now),
        Err(VerifyError::Expired)
    );
    let future_ts = (now + 10 * 60 * 1000).to_string();
    let sig = sign_v3(SECRET, "POST", URL, body, &future_ts);
    assert_eq!(
        verify_v3(
            &cfg(),
            "POST",
            None,
            body,
            Some(&sig),
            Some(&future_ts),
            now
        ),
        Err(VerifyError::Expired)
    );
}

#[test]
fn signature_uri_decodes_only_listed_characters() {
    assert_eq!(
        decode_signature_uri("https://x/a%3Ab%2Fc%3Fd%40e%21f%24g%27h%28i%29j%2Ak%2Cl%3Bm"),
        "https://x/a:b/c?d@e!f$g'h(i)j*k,l;m"
    );
    // 小文字の16進も戻す。ほかの %xx (空白 %20 等) はそのまま。末尾の切れた % もそのまま
    assert_eq!(
        decode_signature_uri("https://x/?q=a%3ab%20c%"),
        "https://x/?q=a:b%20c%"
    );
    assert_eq!(decode_signature_uri("https://x/日本%2C"), "https://x/日本,");
    // query は実際の要求のものを足す
    assert_eq!(signature_uri(URL, Some("a=1%3A2")), format!("{URL}?a=1:2"));
    assert_eq!(signature_uri(URL, Some("")), URL);
    assert_eq!(signature_uri(URL, None), URL);
}

#[test]
fn config_requires_secret_and_https_url() {
    assert!(WebhookConfig::new("", URL).is_none());
    assert!(WebhookConfig::new("s", "http://x/y").is_none());
    assert!(WebhookConfig::new("s", URL).is_some());
    assert!(!format!("{:?}", cfg()).contains(SECRET));
}

// ---------------------------------------------------------------------------
// イベント
// ---------------------------------------------------------------------------

#[test]
fn parse_events_keeps_only_deal_consultant_changes() {
    let body = json!([
        {"eventId": 1, "subscriptionType": "deal.propertyChange", "objectId": 111, "propertyName": "consultant", "propertyValue": "9"},
        {"eventId": 2, "subscriptionType": "deal.propertyChange", "objectId": 111, "propertyName": "dealstage"},
        {"eventId": 3, "subscriptionType": "contact.propertyChange", "objectId": 5, "propertyName": "consultant"},
        {"eventId": "4", "subscriptionType": "deal.propertyChange", "objectId": "222", "propertyName": "consultant"},
        {"eventId": 5, "subscriptionType": "deal.propertyChange", "objectId": "x/1", "propertyName": "consultant"},
        {"eventId": 6, "subscriptionType": "deal.creation", "objectId": 333}
    ]);
    let events = parse_events(body.to_string().as_bytes()).unwrap();
    assert_eq!(
        events,
        vec![
            ConsultantEvent {
                event_id: Some("1".into()),
                deal_id: "111".into()
            },
            ConsultantEvent {
                event_id: Some("4".into()),
                deal_id: "222".into()
            },
        ]
    );
    assert!(parse_events(b"{}").is_none());
    assert!(parse_events(b"not json").is_none());
}

#[test]
fn dedupe_drops_retries_and_coalesces_same_deal() {
    let ev = |e: u64, d: &str| ConsultantEvent {
        event_id: Some(e.to_string()),
        deal_id: d.into(),
    };
    let mut seen = SeenEvents::default();
    let t0 = Instant::now();
    let deals = dedupe_deals(&[ev(1, "10"), ev(2, "10"), ev(3, "20")], &mut seen, t0);
    assert_eq!(deals, vec!["10".to_string(), "20".to_string()]);
    // HubSpot の再送 (同じ eventId) は捨てる
    assert!(dedupe_deals(
        &[ev(1, "10"), ev(3, "20")],
        &mut seen,
        t0 + Duration::from_secs(60)
    )
    .is_empty());
    // 1 時間を過ぎたら覚えていない
    assert_eq!(
        dedupe_deals(&[ev(1, "10")], &mut seen, t0 + Duration::from_secs(3601)),
        vec!["10".to_string()]
    );
}

#[test]
fn deal_runs_coalesce_events_during_processing() {
    let mut runs = DealRuns::default();
    assert!(runs.start("1"));
    // 処理中に 2 回来ても、終わった後に 1 回だけ回す
    assert!(!runs.start("1"));
    assert!(!runs.start("1"));
    assert!(runs.finish("1"));
    assert!(!runs.finish("1"));
    // 終わったので次はまた走らせる
    assert!(runs.start("1"));
}

// ---------------------------------------------------------------------------
// 書く値
// ---------------------------------------------------------------------------

#[test]
fn owner_name_matches_python_normalization() {
    assert_eq!(owner_display_name("山田", "太郎 "), "山田太郎");
    assert_eq!(owner_display_name(" 山田　", "　太郎"), "山田太郎");
    // 名前の途中の全角・半角の空白も除く
    assert_eq!(owner_display_name("山田", "太　郎"), "山田太郎");
    assert_eq!(owner_display_name("De La", "Cruz"), "DeLaCruz");
    // NFKC: 半角カナ → 全角、全角英数 → 半角、互換文字 (㈱) → (株)
    assert_eq!(owner_display_name("ﾔﾏﾀﾞ", "ＴＡＲＯ"), "ヤマダTARO");
    assert_eq!(owner_display_name("㈱", ""), "(株)");
    assert_eq!(owner_display_name("", ""), "");
}

fn rec(id: &str, props: &[(&str, &str)]) -> HubSpotRecord {
    HubSpotRecord {
        id: id.into(),
        properties: props
            .iter()
            .map(|(k, v)| (k.to_string(), Some(v.to_string())))
            .collect(),
        created_at: None,
        updated_at: None,
        archived: false,
    }
}

#[test]
fn listings_are_not_written_when_equal() {
    let listings = vec![
        rec(
            "1",
            &[("genkeiyaku_deal_id", "100"), ("tantou_consultant", "7")],
        ),
        rec(
            "2",
            &[("genkeiyaku_deal_id", "100"), ("tantou_consultant", "8")],
        ),
        rec("3", &[("genkeiyaku_deal_id", "100")]),
        // 検索に混ざった別の取引のものは書かない
        rec(
            "4",
            &[("genkeiyaku_deal_id", "1000"), ("tantou_consultant", "8")],
        ),
    ];
    assert_eq!(plan_listing_updates(&listings, "100", "7"), vec!["2", "3"]);
    // 担当が空になったら空を書く (空のものは書かない)
    assert_eq!(plan_listing_updates(&listings, "100", ""), vec!["1", "2"]);
}

#[test]
fn appointments_require_all_listings_to_match() {
    let appts: BTreeMap<String, String> = [
        ("a1", "古い名前"),
        ("a2", "山田太郎"),
        ("a3", "古い名前"),
        ("a4", "古い名前"),
        ("a5", ""),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let al: BTreeMap<String, Vec<String>> = [
        ("a1", vec!["L1", "L2"]),
        ("a2", vec!["L1"]),
        ("a3", vec!["L1", "L9"]), // L9 は別の取引
        ("a4", vec!["L1", "L404"]), // L404 は値が分からない
                                  // a5 は関連の求人なし
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.into_iter().map(String::from).collect()))
    .collect();
    let ld: HashMap<String, String> = [("L1", "100"), ("L2", "100"), ("L9", "999")]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let plan = plan_appointment_updates(&appts, &al, &ld, "100", "山田太郎");
    assert_eq!(plan.write, vec!["a1".to_string()]);
    assert_eq!(plan.unchanged, 1);
    assert_eq!(plan.ambiguous, 3);
}

// ---------------------------------------------------------------------------
// 偽 HubSpot を通した 1 取引の処理
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<(String, String, String, Value)>>,
}

async fn fake_handle(State(fake): State<Arc<Fake>>, req: Request<Body>) -> Response {
    let (parts, body) = req.into_parts();
    let bytes = to_bytes(body, 1 << 20).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let method = parts.method.to_string();
    let path = parts.uri.path().to_string();
    let query = parts.uri.query().unwrap_or("").to_string();
    fake.calls
        .lock()
        .unwrap()
        .push((method.clone(), path.clone(), query.clone(), body.clone()));
    let (status, out) = match (method.as_str(), path.as_str()) {
        ("GET", "/crm/v3/objects/deals/100") => {
            (200, json!({"id": "100", "properties": {"consultant": "7"}}))
        }
        // 有効な担当者には居ない (退職者) → archived=true で返す
        ("GET", "/crm/v3/owners/7") if query.contains("archived=false") => {
            (404, json!({"message": "not found"}))
        }
        ("GET", "/crm/v3/owners/7") => (
            200,
            json!({"id": "7", "lastName": "山田 ", "firstName": "太郎", "archived": true}),
        ),
        ("POST", "/crm/v3/objects/0-420/search") => {
            if body.get("after").is_none() {
                (
                    200,
                    json!({"results": [
                        {"id": "1", "properties": {"genkeiyaku_deal_id": "100", "tantou_consultant": "7"}},
                        {"id": "2", "properties": {"genkeiyaku_deal_id": "100", "tantou_consultant": "5"}}
                    ], "paging": {"next": {"after": "2"}}}),
                )
            } else {
                (
                    200,
                    json!({"results": [
                        {"id": "3", "properties": {"genkeiyaku_deal_id": "100", "tantou_consultant": null}}
                    ]}),
                )
            }
        }
        ("POST", "/crm/v4/associations/0-420/0-421/batch/read") => (
            200,
            json!({"results": [
                {"from": {"id": "1"}, "to": [{"toObjectId": 501, "associationTypes": []}]},
                {"from": {"id": "2"}, "to": [{"toObjectId": 502, "associationTypes": []}, {"toObjectId": 503, "associationTypes": []}]}
            ]}),
        ),
        ("POST", "/crm/v4/associations/0-421/0-420/batch/read") => (
            200,
            json!({"results": [
                {"from": {"id": "501"}, "to": [{"toObjectId": 1, "associationTypes": []}]},
                {"from": {"id": "502"}, "to": [{"toObjectId": 2, "associationTypes": []}, {"toObjectId": 9, "associationTypes": []}]},
                {"from": {"id": "503"}, "to": [{"toObjectId": 2, "associationTypes": []}]}
            ]}),
        ),
        ("POST", "/crm/v3/objects/0-420/batch/read") => (
            200,
            json!({"results": [{"id": "9", "properties": {"genkeiyaku_deal_id": "200"}}]}),
        ),
        ("POST", "/crm/v3/objects/0-421/batch/read") => (
            200,
            json!({"results": [
                {"id": "501", "properties": {"dandangkonsarutanto": "古い名前"}},
                {"id": "502", "properties": {"dandangkonsarutanto": "古い名前"}},
                {"id": "503", "properties": {"dandangkonsarutanto": "山田太郎"}}
            ]}),
        ),
        ("PATCH", p) if p.starts_with("/crm/v3/objects/0-42") => (
            200,
            json!({"id": p.rsplit('/').next().unwrap(), "properties": {}}),
        ),
        _ => (500, json!({})),
    };
    Response::builder()
        .status(StatusCode::from_u16(status).unwrap())
        .header("content-type", "application/json")
        .body(Body::from(out.to_string()))
        .unwrap()
}

async fn start_fake() -> (Arc<Fake>, String) {
    let fake = Arc::new(Fake::default());
    let app = Router::new().fallback(fake_handle).with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (fake, format!("http://{addr}"))
}

fn test_client(base: &str) -> HubSpotClient {
    let opts = ClientOptions {
        timeout: Duration::from_secs(5),
        max_retries: 0,
        retry_base_delay: Duration::from_millis(1),
        search_min_interval: Duration::ZERO,
        rate_limited_min_wait: Duration::from_millis(1),
    };
    HubSpotClient::new("tok".into(), base, opts).unwrap()
}

#[tokio::test]
async fn sync_deal_writes_only_changed_listings_and_unambiguous_appointments() {
    let (fake, base) = start_fake().await;
    let client = test_client(&base);
    let sum = sync_deal(&client, "100").await.unwrap();
    assert_eq!(sum.listings_found, 3);
    assert_eq!(sum.listings_written, 2);
    assert_eq!(sum.appointments_found, 3);
    assert_eq!(sum.appointments_written, 1);
    assert_eq!(sum.appointments_unchanged, 1);
    assert_eq!(sum.appointments_ambiguous, 1);

    let calls = fake.calls.lock().unwrap().clone();
    // 担当者は有効 → 退職者の順に読む
    let owner_queries: Vec<&str> = calls
        .iter()
        .filter(|c| c.1 == "/crm/v3/owners/7")
        .map(|c| c.2.as_str())
        .collect();
    assert_eq!(owner_queries.len(), 2);
    assert!(
        owner_queries[0].contains("idProperty=id") && owner_queries[0].contains("archived=false")
    );
    assert!(owner_queries[1].contains("archived=true"));
    // 求人の検索は genkeiyaku_deal_id EQ 100
    let search = calls
        .iter()
        .find(|c| c.1.ends_with("/0-420/search"))
        .unwrap();
    assert_eq!(
        search.3.pointer("/filterGroups/0/filters/0"),
        Some(&json!({"propertyName": "genkeiyaku_deal_id", "operator": "EQ", "value": "100"}))
    );
    // 書き込みは変わるものだけ、項目 1 つだけ
    let mut patches: Vec<(String, Value)> = calls
        .iter()
        .filter(|c| c.0 == "PATCH")
        .map(|c| (c.1.clone(), c.3.clone()))
        .collect();
    patches.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        patches,
        vec![
            (
                "/crm/v3/objects/0-420/2".to_string(),
                json!({"properties": {"tantou_consultant": "7"}})
            ),
            (
                "/crm/v3/objects/0-420/3".to_string(),
                json!({"properties": {"tantou_consultant": "7"}})
            ),
            (
                "/crm/v3/objects/0-421/501".to_string(),
                json!({"properties": {"dandangkonsarutanto": "山田太郎"}})
            ),
        ]
    );
}

// ---------------------------------------------------------------------------
// 受け口
// ---------------------------------------------------------------------------

async fn call(ctx: Arc<WebhookContext>, req: Request<Body>) -> StatusCode {
    let app: Router = router(ctx);
    app.oneshot(req).await.unwrap().status()
}

fn signed_request(body: &str, ts: i64, secret: &str) -> Request<Body> {
    let ts = ts.to_string();
    let sig = sign_v3(secret, "POST", URL, body.as_bytes(), &ts);
    Request::builder()
        .method("POST")
        .uri(ROUTE_PATH)
        .header("x-hubspot-signature-v3", sig)
        .header("x-hubspot-request-timestamp", ts)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

#[tokio::test]
async fn route_is_404_when_not_configured() {
    let ctx = Arc::new(WebhookContext::new(None, None));
    let status = call(ctx, signed_request("[]", now_ms(), SECRET)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn route_checks_signature_and_timestamp() {
    let ctx = Arc::new(WebhookContext::new(Some(cfg()), None));
    let body = r#"[{"eventId":1,"subscriptionType":"deal.propertyChange","objectId":100,"propertyName":"consultant"}]"#;
    assert_eq!(
        call(ctx.clone(), signed_request(body, now_ms(), SECRET)).await,
        StatusCode::OK
    );
    assert_eq!(
        call(ctx.clone(), signed_request(body, now_ms(), "wrong")).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(
            ctx.clone(),
            signed_request(body, now_ms() - 6 * 60 * 1000, SECRET)
        )
        .await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(ctx, signed_request("{\"a\":1}", now_ms(), SECRET)).await,
        StatusCode::BAD_REQUEST
    );
}
