//! ログイン無しで中身を返す口の棚卸し (2026-12-24)。
//!
//! src/ の `.route("...")` を全部読み、Cookie も鍵も付けずに GET と POST で叩く。
//! 2xx か、/login 以外への移動が返った口を「ログイン無しで返る口」として集め、
//! わざと公開している口の一覧 (`INTENDED_PUBLIC`) と一致することを確かめる。
//! 新しい口が増えたら、公開してよいかを決めてからこの一覧に足す。
//!
//! 限界: DB・Turso・HubSpot・環境変数は全部「無い」状態で叩く。認可より先に設定の有無を見て
//! 503 などを返す口は、ここでは「返らない」側に数えてしまう (コードを読んで補う)。

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request};
use tower::ServiceExt;

use crate::{build_app, AppState};

/// わざとログイン無しで返す口 (パスの前方一致)。理由は右のとおり。
const INTENDED_PUBLIC: &[(&str, &str)] = &[
    ("/health", "生存確認 (Render)"),
    ("/login", "ログイン画面"),
    ("/logout", "ログアウト"),
    ("/auth/google/", "Google ログインの入口と戻り先"),
    ("/t/o/", "送ったメールの開封の計測 (ADR-023)"),
    ("/t/c/", "送ったメールのリンクの計測 (ADR-023)"),
    ("/portal", "顧客向け応募者画面 (顧客の Cookie で別に認可)"),
    (
        "/api/portal/",
        "顧客向け応募者画面のログイン (顧客の Cookie で別に認可)",
    ),
    (
        "/scout/",
        "スカウトの中央バックエンド (独自のトークンで認可)",
    ),
];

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

fn all_route_paths() -> BTreeSet<String> {
    let mut paths = BTreeSet::new();
    let mut stack = vec![std::path::PathBuf::from("src")];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                let name = p.to_string_lossy().to_string();
                // テストの中だけで組むルート (/__test/... 等) は本物のアプリに無い
                if name.contains("test") {
                    continue;
                }
                let text = std::fs::read_to_string(&p).unwrap();
                // rustfmt で `.route(` の後に改行が入る書き方も拾う
                for part in text.split(".route(").skip(1) {
                    let Some(rest) = part.trim_start().strip_prefix('"') else {
                        continue;
                    };
                    if let Some(path) = rest.split('"').next() {
                        if path.starts_with('/') {
                            paths.insert(path.to_string());
                        }
                    }
                }
            }
        }
    }
    paths
}

fn concrete(path: &str) -> String {
    path.split('/')
        .map(|seg| {
            if seg.starts_with("{*") {
                "x"
            } else if seg.starts_with('{') {
                "1"
            } else {
                seg
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[tokio::test]
async fn ログイン無しで中身が返る口は決めた一覧だけ() {
    let paths = all_route_paths();
    assert!(paths.len() > 150, "ルートを読めていない: {}", paths.len());
    let app = build_app(state());
    let mut open = Vec::new();
    for path in &paths {
        let uri = concrete(path);
        for method in ["GET", "POST"] {
            let req = Request::builder()
                .method(method)
                .uri(&uri)
                .header("accept", "application/json")
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{}"))
                .unwrap();
            let res = app.clone().oneshot(req).await.unwrap();
            let s = res.status();
            let to_login = s.is_redirection()
                && res
                    .headers()
                    .get(header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|l| l.starts_with("/login") || l.starts_with("/portal"));
            if s.is_success() || (s.is_redirection() && !to_login) {
                open.push(format!("{method} {path} → {s}"));
            }
        }
    }
    let unexpected: Vec<&String> = open
        .iter()
        .filter(|line| {
            let path = line.split(' ').nth(1).unwrap_or("");
            !INTENDED_PUBLIC
                .iter()
                .any(|(prefix, _)| path == prefix.trim_end_matches('/') || path.starts_with(prefix))
        })
        .collect();
    eprintln!("ログイン無しで返った口: {open:#?}");
    assert!(
        unexpected.is_empty(),
        "公開してよいか決めていない口がログイン無しで返った: {unexpected:#?}"
    );
}
