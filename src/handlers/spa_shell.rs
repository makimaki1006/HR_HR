//! React 画面の HTML シェル配信口 (Phase 0-3, 2026-09-29)
//!
//! `GET /app/{screen}` が `<div id="app-root">` と、Vite の manifest から解決した
//! ハッシュ付き JS (`/static/app/assets/<name>-<hash>.js`) を読む最小の HTML を返す。
//! JS/CSS 本体は既存の `/static` 配信 (immutable キャッシュ) がそのまま返す。
//!
//! - manifest (`static/app/.vite/manifest.json`) は **起動時 (`build_app()`) に実行時読み込み**する。
//!   `include_str!` にすると `cargo test` が Node のビルド成果物に依存するため使わない。
//! - manifest が無い / 壊れている / 画面のエントリが無い場合は、200 で
//!   「フロントエンド未ビルド」の注記ページを返す (graceful degradation)。
//! - 画面名は英小文字とハイフンだけを受け付け、さらに `KNOWN_SCREENS` に載っているものだけを通す。
//!   それ以外は 404。manifest の参照キーは `src/entries/{screen}.tsx` で、
//!   画面名がファイルパスとして使われることはない (パス操作をさせない)。
//! - 認証は `protected_routes` 側の `route_layer(auth_middleware)` に任せる (未ログインは 303 /login)。

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use axum::extract::Path as UrlPath;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde::Deserialize;

use super::helpers::escape_html;
use crate::AppState;

/// Vite `build.manifest: true` の出力先 (frontend/vite.config.ts の outDir = static/app)。
pub const MANIFEST_PATH: &str = "static/app/.vite/manifest.json";

/// Vite の `base` と同じ。manifest の `file` はこの下からの相対パス。
const ASSET_BASE: &str = "/static/app/";

/// React 化した画面の一覧。ここに無い名前は manifest の有無にかかわらず 404。
/// 追加するときは `frontend/src/entries/{screen}.tsx` と vite.config.ts の input も足す。
pub const KNOWN_SCREENS: &[&str] = &[
    "dummy",
    "jobgen",
    // W8 (2026-09-29): 管理 (/app/admin) と個人設定 (/app/my)。画面内は ?view= で切り替える
    "admin",
    "my",
    "guide",
    // Phase 1A (2026-10-01): 採用診断 (/app/recruitment-diag)。旧 /tab/recruitment_diag は並走
    "recruitment-diag",
    // Headless CRM (2026-10-02): 架電画面 (/app/crm)。既定は HubSpot の実データを読む架電キュー、
    // MOC・見本・単発は ?view=moc / reference / single。ナビは /api/crm/* を使える人に出す (nav.rs crm_visible)
    "crm",
    // React 移行 W2 (2026-09-30): 営業KPI (/app/sales-kpi)。旧 /sales-kpi は並走
    "sales-kpi",
    "job-copy",
    // React 移行 競合調査 (2026-10-06): /app/competitor。ナビは旧 /competitor のまま (PR-6 で切替)
    "competitor",
    // 2026-10-21: 顧客向け応募者画面の社内向けテスト版 (/app/portal-test)。ナビには出さない。
    // データは /api/portal-test/* が会社の Google ログインの人にだけ返す
    "portal-test",
    // 2026-10-26: 顧客向け応募者画面の社内の管理 (/app/portal-admin)。データは /api/admin/portal/* が管理者にだけ返す
    "portal-admin",
    // 2026-10-22: トークの振り返り (/app/talk)。Google ログインの社内の人なら誰でも。ナビは Feature::Crm と同じ条件で出す
    "talk",
    // 2026-10-29: 架電の練習 (/app/call-practice)。第 1 段は管理者だけ。ナビでは隠す (nav.rs)
    "call-practice",
    // 2026-11-02: コンサルKPI v2 (/app/consulting-v2)。今のコンサルKPI (/consulting) と並べて見比べる画面案。
    // データは今のコンサルKPIと同じ /api/consulting/* (ログインしていれば誰でも)。ナビは今のコンサルKPIの隣
    "consulting-v2",
    // 2026-11-21: 求人チェック (/app/listing-check)。データは /api/listing-check/salary が
    // 案件管理と同じ条件 (会社ドメインの Google ログイン) の人にだけ返す
    "listing-check",
    // 2026-12-24: 日本語の質問に答える画面 (/app/ask)。データは /api/ask/* がテスターにだけ返す
    "ask",
    // 2026-12-24: 応募が急に減った案件 (/app/proactive)。データは /api/job-copy/proactive がテスターにだけ返す
    "proactive",
    // 2026-12-24: MTG の文字起こしから求人の修正案 (/app/fix-from-mtg)。データは /api/fix-from-mtg/* がテスターにだけ返す
    "fix-from-mtg",
    // 2026-12-24: MTG の前に、前回までに決まったことを見る画面 (/app/mtg-reminder)。データは /api/mtg-reminder がテスターにだけ返す
    "mtg-reminder",
    // 2026-12-30: やること (/app/flow)。データは /api/flow/tasks がテスターと管理者にだけ返す (1-1)。ナビは Feature::Flow
    "flow",
    // 2026-12-30: リストの受け取りと配る案 (/app/list-intake、5-6)。データは /api/admin/flow/list-intake が管理者にだけ返す
    "list-intake",
];

/// 注記ページの見出し。テストと E2E が文言で判定する。
pub const NOT_BUILT_HEADING: &str = "フロントエンド未ビルド";

#[derive(Debug, Clone, Deserialize)]
struct ManifestEntry {
    file: String,
    #[serde(default)]
    css: Vec<String>,
    /// このチャンクが static import する他チャンクの manifest キー (`_shared-xxxx.js` 等)。
    /// 複数エントリが同じ CSS を import すると、CSS は共有チャンク側の `css` に載り、
    /// エントリ自身の `css` には出ない (Vite の backend integration ガイドどおり、
    /// imports を再帰的に辿って集める必要がある。W8 で admin / my が w8.css を共有して発覚)。
    #[serde(default)]
    imports: Vec<String>,
    #[serde(default, rename = "isEntry")]
    is_entry: bool,
}

/// 起動時に読み込んだ Vite manifest。
#[derive(Debug, Clone)]
pub struct AppManifest {
    entries: HashMap<String, ManifestEntry>,
}

impl AppManifest {
    /// manifest JSON 文字列を解釈する。形式が違えば `Err`。
    pub fn parse(json: &str) -> Result<Self, serde_json::Error> {
        let entries: HashMap<String, ManifestEntry> = serde_json::from_str(json)?;
        Ok(Self { entries })
    }

    /// 画面名 → エントリ。manifest のキーは `src/entries/{screen}.tsx`。
    fn entry_for(&self, screen: &str) -> Option<&ManifestEntry> {
        self.entries
            .get(&format!("src/entries/{screen}.tsx"))
            .filter(|e| e.is_entry)
    }

    /// エントリと、そこから static import で辿れる全チャンクの CSS (重複なし、依存が先)。
    /// 循環や欠落キーがあっても止まらない。
    fn css_for(&self, entry: &ManifestEntry) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        self.collect_css(entry, &mut out, &mut seen);
        out
    }

    fn collect_css<'a>(
        &'a self,
        entry: &'a ManifestEntry,
        out: &mut Vec<String>,
        seen: &mut std::collections::HashSet<&'a str>,
    ) {
        for key in &entry.imports {
            if !seen.insert(key.as_str()) {
                continue;
            }
            if let Some(dep) = self.entries.get(key) {
                self.collect_css(dep, out, seen);
            }
        }
        for c in &entry.css {
            if !out.contains(c) {
                out.push(c.clone());
            }
        }
    }
}

/// manifest をファイルから読む。無い・読めない・壊れている場合は `None` (起動は止めない)。
pub fn load_manifest(path: &Path) -> Option<AppManifest> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(
                "React manifest を読めない ({}): {e}。/app/* は「{NOT_BUILT_HEADING}」の注記を返す",
                path.display()
            );
            return None;
        }
    };
    match AppManifest::parse(&text) {
        Ok(m) => {
            tracing::info!(
                "React manifest 読み込み: {} ({} エントリ)",
                path.display(),
                m.entries.len()
            );
            Some(m)
        }
        Err(e) => {
            tracing::warn!("React manifest の形式が不正 ({}): {e}", path.display());
            None
        }
    }
}

/// 英小文字で始まり、英小文字・数字・ハイフンだけから成る 1〜64 文字 (`consulting-v2` のように版の数字を含む画面名がある)。
fn is_valid_screen_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.as_bytes()[0].is_ascii_lowercase()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// `/app/{screen}` のルータ。`manifest` は起動時に読み込んだもの (テストでは任意に渡す)。
pub fn router(manifest: Option<AppManifest>) -> Router<Arc<AppState>> {
    let manifest = Arc::new(manifest);
    Router::new().route(
        "/app/{screen}",
        get(move |UrlPath(screen): UrlPath<String>| {
            let manifest = Arc::clone(&manifest);
            async move { render_screen(manifest.as_ref().as_ref(), &screen) }
        }),
    )
}

fn render_screen(manifest: Option<&AppManifest>, screen: &str) -> Response {
    if !is_valid_screen_name(screen) || !KNOWN_SCREENS.contains(&screen) {
        return (StatusCode::NOT_FOUND, "Not Found").into_response();
    }
    match manifest.and_then(|m| m.entry_for(screen).map(|e| (m, e))) {
        Some((m, entry)) => {
            let mut html = shell_html(screen, entry, &m.css_for(entry));
            if screen == "crm" && crate::crm::email::EmailConfig::from_env().is_some() {
                html = html.replace(
                    "id=\"app-root\"",
                    "id=\"app-root\" data-crm-email-enabled=\"1\"",
                );
            }
            Html(html).into_response()
        }
        None => Html(not_built_html(screen)).into_response(),
    }
}

/// `/app/*` 以外の入口 (顧客向けの `/portal/*`) の HTML シェル。`KNOWN_SCREENS` を見ない。
/// エントリが無ければ「フロントエンド未ビルド」の注記。
pub fn entry_page(manifest: Option<&AppManifest>, entry: &str) -> Response {
    match manifest.and_then(|m| m.entry_for(entry).map(|e| (m, e))) {
        Some((m, e)) => Html(shell_html("portal", e, &m.css_for(e))).into_response(),
        None => Html(not_built_html(entry)).into_response(),
    }
}

/// 上のメニューを自分で描く画面 (`AppShell` を使う画面)。ほかの画面には差し込み口を置く。
const OWN_MENU: &[&str] = &["dummy", "flow", "job-copy", "recruitment-diag"];
/// ふだんはメニューを隠しておく画面 (縦いっぱいに使うので、高さを変えない)。
const AUTOHIDE_MENU: &[&str] = &["crm"];
/// 社内のメニューを出さない画面 (顧客の画面と、顧客の見え方を試す画面)。
const NO_MENU: &[&str] = &["portal", "portal-test"];

/// 上のメニューの見た目と開閉の補助 (`site_menu.js`)。独立ページと同じものを読む。
pub fn menu_assets() -> String {
    let v = crate::asset_version();
    format!(
        "<link rel=\"stylesheet\" href=\"/static/css/site_menu.css?v={v}\">\n\
<script src=\"/static/js/site_menu.js?v={v}\" defer></script>\n"
    )
}

/// メニューの差し込み口。中身は `site_menu.js` が `GET /api/nav/menu` から入れる。
pub const MENU_SLOT: &str = "<div id=\"site-menu-slot\"></div>\n";

fn shell_html(screen: &str, entry: &ManifestEntry, css: &[String]) -> String {
    let (menu, slot) = match screen {
        s if NO_MENU.contains(&s) => (String::new(), ""),
        s if OWN_MENU.contains(&s) => (menu_assets(), ""),
        s if AUTOHIDE_MENU.contains(&s) => (
            menu_assets(),
            "<div id=\"site-menu-slot\" class=\"sm-autohide\"></div>\n",
        ),
        _ => (menu_assets(), MENU_SLOT),
    };
    let css_links: String = css
        .iter()
        .map(|c| {
            format!(
                "<link rel=\"stylesheet\" href=\"{ASSET_BASE}{}\">\n",
                escape_html(c)
            )
        })
        .collect();
    format!(
        "<!DOCTYPE html>\n<html lang=\"ja\">\n<head>\n<meta charset=\"utf-8\">\n\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
<title>HR_HR</title>\n{css_links}{menu}\
<script type=\"module\" src=\"{ASSET_BASE}{}\"></script>\n\
</head>\n<body>\n{slot}<div id=\"app-root\"></div>\n</body>\n</html>\n",
        escape_html(&entry.file)
    )
}

fn not_built_html(screen: &str) -> String {
    format!(
        "<!DOCTYPE html>\n<html lang=\"ja\">\n<head>\n<meta charset=\"utf-8\">\n\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
<title>HR_HR</title>\n</head>\n<body>\n<main>\n<h1>{NOT_BUILT_HEADING}</h1>\n\
<p>画面「{}」のフロントエンド (React) がビルドされていないため表示できません。</p>\n\
<p>開発環境では <code>cd frontend &amp;&amp; npm run build</code> を実行してからサーバを再起動してください。</p>\n\
<p><a href=\"/\">ダッシュボードへ戻る</a></p>\n</main>\n</body>\n</html>\n",
        escape_html(screen)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use tower::ServiceExt;

    const SAMPLE_MANIFEST: &str = r#"{
  "src/entries/dummy.tsx": {
    "file": "assets/dummy-AbC123xy.js",
    "name": "dummy",
    "src": "src/entries/dummy.tsx",
    "isEntry": true
  }
}"#;

    /// 認証層を外した `/app/*` ルータ。`with_state` には AppState が要るが、
    /// このハンドラは State を読まないので `router()` の型だけ合わせて Router<()> にする。
    fn app(manifest: Option<AppManifest>) -> Router {
        Router::new().merge(router(manifest).with_state(test_state()))
    }

    fn test_state() -> Arc<AppState> {
        let config = crate::config::AppConfig::from_env();
        let cache = crate::db::cache::AppCache::new(60, 10);
        let rate_limiter = crate::auth::session::RateLimiter::new(5, 60);
        Arc::new(AppState {
            config,
            hw_db: None,
            indeed_db: None,
            turso_db: None,
            salesnow_db: None,
            scout_db: None,
            cache,
            rate_limiter,
            company_geo_cache: None,
            audit: None,
            google_oidc: None,
            crm_hubspot: None,
            hubspot: None,
        })
    }

    async fn get_path(app: Router, uri: &str) -> (StatusCode, String) {
        let res = app
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let body = to_bytes(res.into_body(), 1024 * 1024).await.unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn manifestありならハッシュ付きjsが1本だけ入る() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("manifest.json");
        std::fs::write(&path, SAMPLE_MANIFEST).unwrap();
        let manifest = load_manifest(&path).expect("一時 manifest を読めない");

        let (status, body) = get_path(app(Some(manifest)), "/app/dummy").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains(r#"<div id="app-root"></div>"#), "{body}");
        assert!(
            body.contains(
                r#"<script type="module" src="/static/app/assets/dummy-AbC123xy.js"></script>"#
            ),
            "{body}"
        );
        assert_eq!(body.matches("/static/app/assets/").count(), 1, "{body}");
        // 画面の JS のほかは、メニューの補助だけ
        assert_eq!(body.matches("<script").count(), 2, "{body}");
        assert!(body.contains("/static/js/site_menu.js?v="), "{body}");
        assert!(!body.contains(NOT_BUILT_HEADING));
    }

    #[tokio::test]
    async fn manifestのcssはlinkで入る() {
        let json = r#"{"src/entries/dummy.tsx":{"file":"assets/dummy-A1.js","isEntry":true,"css":["assets/dummy-B2.css"]}}"#;
        let (status, body) =
            get_path(app(Some(AppManifest::parse(json).unwrap())), "/app/dummy").await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            body.contains(r#"<link rel="stylesheet" href="/static/app/assets/dummy-B2.css">"#),
            "{body}"
        );
    }

    /// W8 (2026-09-29): 複数エントリが同じ CSS を import すると、Vite は CSS を共有チャンク
    /// (`_w8-xxxx.js`) の `css` に載せ、エントリの `css` には出さない。imports を辿って集めること。
    #[tokio::test]
    async fn 共有チャンクのcssもimports経由でlinkに入る() {
        let json = r#"{
  "_jsx-runtime-P.js": {"file": "assets/jsx-runtime-P.js", "name": "jsx-runtime"},
  "_w8-S.css": {"file": "assets/w8-S.css", "src": "_w8-S.css"},
  "_w8-C.js": {"file": "assets/w8-C.js", "name": "w8", "imports": ["_jsx-runtime-P.js"], "css": ["assets/w8-S.css"]},
  "src/entries/dummy.tsx": {"file": "assets/dummy-D.js", "isEntry": true,
     "imports": ["_jsx-runtime-P.js", "_w8-C.js"], "css": ["assets/dummy-own.css"]}
}"#;
        let m = AppManifest::parse(json).unwrap();
        let entry = m.entry_for("dummy").unwrap();
        assert_eq!(
            m.css_for(entry),
            vec![
                "assets/w8-S.css".to_string(),
                "assets/dummy-own.css".to_string()
            ],
            "依存チャンクの CSS が先、エントリ自身の CSS が後"
        );
        let (status, body) = get_path(app(Some(m)), "/app/dummy").await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            body.contains(r#"<link rel="stylesheet" href="/static/app/assets/w8-S.css">"#),
            "{body}"
        );
        assert!(
            body.contains(r#"<link rel="stylesheet" href="/static/app/assets/dummy-own.css">"#),
            "{body}"
        );
        assert_eq!(
            body.matches("<link rel=\"stylesheet\" href=\"/static/app/")
                .count(),
            2,
            "{body}"
        );
        // 循環参照や無いキーがあっても止まらない
        let cyc = AppManifest::parse(
            r#"{"_a.js":{"file":"a.js","imports":["_b.js"],"css":["a.css"]},
                "_b.js":{"file":"b.js","imports":["_a.js","_missing.js"],"css":["b.css"]},
                "src/entries/dummy.tsx":{"file":"d.js","isEntry":true,"imports":["_a.js"]}}"#,
        )
        .unwrap();
        let e = cyc.entry_for("dummy").unwrap();
        assert_eq!(
            cyc.css_for(e),
            vec!["b.css".to_string(), "a.css".to_string()]
        );
    }

    #[tokio::test]
    async fn manifestなしなら200で未ビルドの注記() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("no_such_manifest.json");
        assert!(load_manifest(&missing).is_none());

        let (status, body) = get_path(app(None), "/app/dummy").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("<h1>フロントエンド未ビルド</h1>"), "{body}");
        assert!(!body.contains("app-root"));
        assert!(!body.contains("<script"));
    }

    #[tokio::test]
    async fn 壊れたmanifestやエントリ欠落も注記になる() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("manifest.json");
        std::fs::write(&path, "{ not json").unwrap();
        assert!(load_manifest(&path).is_none());

        // manifest はあるが dummy のエントリが無い (古いビルド等)
        let other = AppManifest::parse(
            r#"{"src/entries/other.tsx":{"file":"assets/other-X.js","isEntry":true}}"#,
        )
        .unwrap();
        let (status, body) = get_path(app(Some(other)), "/app/dummy").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains(NOT_BUILT_HEADING), "{body}");
    }

    #[tokio::test]
    async fn コンサルkpi_v2は数字を含む名前でも開ける() {
        assert!(KNOWN_SCREENS.contains(&"consulting-v2"));
        let manifest = AppManifest::parse(SAMPLE_MANIFEST).unwrap();
        let (status, _) = get_path(app(Some(manifest)), "/app/consulting-v2").await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn 未知や不正な画面名は404() {
        let manifest = AppManifest::parse(SAMPLE_MANIFEST).unwrap();
        for uri in [
            "/app/unknown",   // 形式は正しいが KNOWN_SCREENS に無い
            "/app/Dummy",     // 大文字
            "/app/..%2Fx",    // デコード後 "../x"
            "/app/../x",      // セグメント数が合わずルートに当たらない
            "/app/dummy.tsx", // ドット
            "/app/-dummy",    // 先頭ハイフン
            "/app/2dummy",    // 先頭が数字
            "/app/",          // 空
            "/app",           // 画面名なし
        ] {
            let (status, body) = get_path(app(Some(manifest.clone())), uri).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri} -> {status} {body}");
            assert!(!body.contains("/static/app/assets/"), "{uri}");
        }
        // 数字を含む画面名でも、KNOWN_SCREENS に無ければ 404
        let (status, _) = get_path(app(Some(manifest.clone())), "/app/dummy2").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // manifest が無くても、未知の画面名は注記ではなく 404
        let (status, _) = get_path(app(None), "/app/unknown").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[test]
    fn 採用診断は既知の画面に載っている() {
        assert!(KNOWN_SCREENS.contains(&"recruitment-diag"));
    }

    #[test]
    fn 競合調査は既知の画面に載っている() {
        assert!(KNOWN_SCREENS.contains(&"competitor"));
        assert!(is_valid_screen_name("competitor"));
    }

    #[test]
    fn 画面名の検査() {
        assert!(is_valid_screen_name("dummy"));
        assert!(is_valid_screen_name("recruitment-diag"));
        assert!(is_valid_screen_name("consulting-v2"));
        for bad in ["", "Dummy", "../x", "a/b", "a.b", "-a", "a_b", "1a", "ａ"] {
            assert!(!is_valid_screen_name(bad), "{bad:?}");
        }
        assert!(!is_valid_screen_name(&"a".repeat(65)));
    }

    /// メニューは、自分で描く画面には差し込まず、顧客の画面には一切出さない。
    #[test]
    fn メニューの差し込み口は画面ごとに決まる() {
        let entry = ManifestEntry {
            file: "assets/x.js".into(),
            css: vec![],
            imports: vec![],
            is_entry: true,
        };
        for screen in KNOWN_SCREENS.iter().copied().chain(["portal"]) {
            let html = shell_html(screen, &entry, &[]);
            let customer = screen == "portal" || screen == "portal-test";
            let own = ["dummy", "flow", "job-copy", "recruitment-diag"].contains(&screen);
            assert_eq!(html.contains("site_menu.css"), !customer, "{screen}");
            assert_eq!(html.contains("sm-autohide"), screen == "crm", "{screen}");
            assert_eq!(
                html.contains("site-menu-slot"),
                !customer && !own,
                "{screen}"
            );
        }
    }

    #[test]
    fn manifestのファイル名はエスケープされる() {
        let entry = ManifestEntry {
            file: "assets/x\"><script>alert(1)</script>.js".into(),
            css: vec![],
            imports: vec![],
            is_entry: true,
        };
        let html = shell_html("dummy", &entry, &entry.css);
        assert!(!html.contains("<script>alert"), "{html}");
        assert!(html.contains("&quot;&gt;&lt;script&gt;"), "{html}");
    }
}
