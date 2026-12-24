//! `/api/v1/*` (旧: ログイン無しで SalesNow の会社データを返す MCP/AI 連携用の口)。
//!
//! 2026-12-24 に止めた。SalesNow のデータはもう更新しておらず使わない (オーナー判断)。
//! 4 つの口はどれも SalesNow の会社データを返していた (検索・会社の詳細・近くの会社・
//! 会社に結び付けたハローワーク求人) ので、全部止めて、ログインの有無によらず
//! **410 Gone** と「この口は終わりました」だけを返す。会社データは一切読まない・返さない。
//!
//! 呼ばれたことはログに残す (どの口か・ログインした人ならそのメール・この起動から何回目か)。
//! 残っている呼び手を見つけるため。検索語や法人番号は残さない。
//!
//! 道筋を残すのは、古いブックマークや道具から呼ばれたときに 404 (道を間違えた) でなく
//! 「終わった口」と分かるようにするため。

use axum::extract::MatchedPath;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use axum::Router;
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tower_sessions::Session;

use crate::AppState;

/// 止めた口 (ルートの型)。どれも SalesNow の会社データを返していた。
pub const RETIRED_ROUTES: &[&str] = &[
    "/api/v1/companies",
    "/api/v1/companies/{corporate_number}",
    "/api/v1/companies/{corporate_number}/nearby",
    "/api/v1/companies/{corporate_number}/postings",
];

/// 返す文 (画面や道具にそのまま出してよい言葉)
pub const RETIRED_MESSAGE: &str =
    "この口は 2026-12-24 に終わりました。SalesNow の会社データはもう返しません。";

/// この起動からの呼び出し回数 (だれが × どの口)。
static CALLS: Mutex<Option<HashMap<(String, String), u64>>> = Mutex::new(None);

fn count_call(caller: &str, route: &str) -> u64 {
    let mut guard = CALLS.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    let n = map
        .entry((caller.to_string(), route.to_string()))
        .or_insert(0);
    *n += 1;
    *n
}

/// 止めた口の応答。410 と決まった JSON だけを返し、DB には触れない。
pub async fn retired(matched: Option<MatchedPath>, session: Session) -> Response {
    let route = matched
        .map(|m| m.as_str().to_string())
        .unwrap_or_else(|| "/api/v1".to_string());
    let caller = match session
        .get::<String>(crate::auth::SESSION_USER_KEY)
        .await
        .ok()
        .flatten()
    {
        Some(email) if !email.trim().is_empty() => email.trim().to_lowercase(),
        _ => "未ログイン".to_string(),
    };
    let n = count_call(&caller, &route);
    tracing::info!(
        caller = %caller,
        route = %route,
        count = n,
        "api_v1: 止めた口が呼ばれた (410)"
    );
    let mut resp = (
        StatusCode::GONE,
        Json(json!({ "error_kind": "retired", "message": RETIRED_MESSAGE })),
    )
        .into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// `/api/v1/*` のルーター。止めた口だけを持つ。
/// 道筋は [`RETIRED_ROUTES`] と同じ (棚卸しのテストが `.route("...")` を読むので書き並べる)。
pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/v1/companies", get(retired))
        .route("/api/v1/companies/{corporate_number}", get(retired))
        .route("/api/v1/companies/{corporate_number}/nearby", get(retired))
        .route(
            "/api/v1/companies/{corporate_number}/postings",
            get(retired),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use axum::routing::post;
    use serde_json::Value;
    use tower::ServiceExt;

    fn state() -> Arc<AppState> {
        Arc::new(AppState {
            config: crate::config::AppConfig::from_env(),
            hw_db: None,
            indeed_db: None,
            turso_db: None,
            salesnow_db: None,
            scout_db: None,
            cache: crate::db::cache::AppCache::new(60, 10),
            rate_limiter: crate::auth::session::RateLimiter::new(50, 60),
            company_geo_cache: None,
            audit: None,
            google_oidc: None,
            crm_hubspot: None,
            hubspot: None,
        })
    }

    async fn inject(session: Session) -> StatusCode {
        session
            .insert(crate::auth::SESSION_USER_KEY, "taro@example.co.jp")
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

    fn app() -> Router {
        Router::new()
            .route("/__test/session", post(inject))
            .merge(router())
            .with_state(state())
            .layer(
                tower_sessions::SessionManagerLayer::new(tower_sessions::MemoryStore::default())
                    .with_secure(false),
            )
    }

    const URIS: &[&str] = &[
        "/api/v1/companies?q=%E3%83%86%E3%82%B9%E3%83%88&limit=5",
        "/api/v1/companies/1234567890123",
        "/api/v1/companies/1234567890123/nearby",
        "/api/v1/companies/1234567890123/postings",
    ];

    async fn get(app: &Router, uri: &str, headers: &[(&str, &str)]) -> (StatusCode, Value, String) {
        let mut b = Request::builder().method("GET").uri(uri);
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let res = app
            .clone()
            .oneshot(b.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let s = res.status();
        let cc = res
            .headers()
            .get(header::CACHE_CONTROL)
            .map(|v| v.to_str().unwrap().to_string())
            .unwrap_or_default();
        let bytes = to_bytes(res.into_body(), 1 << 20).await.unwrap();
        (s, serde_json::from_slice(&bytes).unwrap(), cc)
    }

    /// 返すのは決まった 2 つの項目だけ (会社データの項目が混ざらない)
    fn only_retired(body: &Value) -> bool {
        body.as_object().is_some_and(|o| {
            o.len() == 2 && o["error_kind"] == "retired" && o["message"] == RETIRED_MESSAGE
        })
    }

    #[tokio::test]
    async fn 未ログインでも4つの口は410で会社データを返さない() {
        let app = app();
        for uri in URIS {
            let (s, body, cc) = get(&app, uri, &[("accept", "application/json")]).await;
            assert_eq!(s, StatusCode::GONE, "{uri}");
            assert!(only_retired(&body), "{uri}: {body}");
            assert_eq!(cc, "no-store");
        }
    }

    #[tokio::test]
    async fn ログインしていても410で会社データを返さない() {
        let app = app();
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/__test/session")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let cookie = res.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        for uri in URIS {
            let (s, body, _) = get(&app, uri, &[("cookie", &cookie)]).await;
            assert_eq!(s, StatusCode::GONE, "{uri}");
            assert!(only_retired(&body), "{uri}: {body}");
        }
    }

    #[tokio::test]
    async fn 鍵らしいヘッダーを付けても410() {
        let app = app();
        for uri in URIS {
            let (s, body, _) = get(
                &app,
                uri,
                &[("authorization", "Bearer x"), ("x-api-key", "x")],
            )
            .await;
            assert_eq!(s, StatusCode::GONE, "{uri}");
            assert!(only_retired(&body), "{uri}: {body}");
        }
    }

    #[test]
    fn 呼び出しの回数はだれがとどの口で数える() {
        let a = count_call("test-counter@example.co.jp", RETIRED_ROUTES[0]);
        let b = count_call("test-counter@example.co.jp", RETIRED_ROUTES[0]);
        let c = count_call("test-counter@example.co.jp", RETIRED_ROUTES[1]);
        assert_eq!(b, a + 1);
        assert_eq!(c, 1);
    }
}
