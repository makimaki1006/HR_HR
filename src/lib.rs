// json! マクロの深いネスト (journey の prepare スキーマ) が既定の上限を超えるため引き上げる
#![recursion_limit = "256"]
pub mod app_commit;
pub mod audit;
pub mod auth;
pub mod bg_retry;
pub mod call_practice;
pub mod config;
pub mod consulting_snapshot;
pub mod consulting_sync;
pub mod crm;
pub mod db;
pub mod deal_note;
pub mod flow;
pub mod gemini;
pub mod geo;
pub mod handlers;
pub mod hubspot;
/// Indeed 採用市場データ。社内タブと顧客レポートが同じ集計を使う
pub mod indeed;
pub mod job_copy_date;
pub mod job_gen;
pub mod listing_airwork_check;
pub mod listing_bruru;
pub mod listing_jobgear;
pub mod listing_salary_check;
pub mod listing_text_check;
pub mod media_engine;
pub mod mem_watch;
pub mod minimum_wage;
pub mod models;
pub mod portal;
pub mod rikurozi_ops;
pub mod sales_kpi_sync;
pub mod scheduled_deploy;
pub mod scout;
pub mod sheet_sync; // 2026-12-04: 顧客の採用管理表 → HubSpot の応募の同期 (応募者画面の段階 2)
pub mod startup_queue;
pub mod text_util;

use axum::{
    extract::{DefaultBodyLimit, Form, FromRequest, State},
    middleware,
    response::{Html, IntoResponse, Redirect},
    routing::{get, post},
    Router,
};
use std::sync::Arc;
use tower_http::compression::CompressionLayer;
use tower_http::services::ServeDir;
use tower_http::set_header::SetResponseHeaderLayer;
use tower_sessions::{Expiry, MemoryStore, Session, SessionManagerLayer};

use auth::{
    require_auth, SESSION_INDUSTRY_RAWS_KEY, SESSION_JOB_TYPES_KEY, SESSION_JOB_TYPE_KEY,
    SESSION_MUNICIPALITY_KEY, SESSION_PREFECTURE_KEY, SESSION_USER_KEY,
};

/// 監査: Cookie セッションに保持する account_id / login_session_id のキー
pub const SESSION_ACCOUNT_ID_KEY: &str = "audit_account_id";
pub const SESSION_LOGIN_SESSION_ID_KEY: &str = "audit_login_session_id";
use config::AppConfig;
use db::cache::AppCache;
use models::job_seeker::PREFECTURE_ORDER;

/// アップロード上限（ボディサイズ）: 20MB
/// - CSVは通常 数MB 以下。20MBで常用範囲を大幅にカバーしつつ、
///   意図しない巨大アップロード(50MB/100MB 等)は 413 で即拒否。
/// - 将来、allowlisted なルートで 100MB 等へ拡張するため定数で定義。
pub const UPLOAD_BODY_LIMIT_BYTES: usize = 20 * 1024 * 1024;

/// 求人票生成の入力取り込み (/api/jobgen/normalize) 専用のボディ上限: 24MB
/// - PDF/Excel は JSON ボディ内の base64 で届くため、実ファイル上限 15MB
///   (job_gen::inputs::MAX_UPLOAD_BYTES) の 4/3 倍 (=20MB) + JSON 外皮分が必要。
/// - axum 既定の 2MB のままだと大きめの PDF が route 層で切断され、
///   inputs.rs 側の丁寧なサイズエラーに到達しない (2026-07-28 実測)。
pub const JOBGEN_NORMALIZE_BODY_LIMIT_BYTES: usize = 24 * 1024 * 1024;
/// 顧客求人本文 + 競合求人CSV + 口コミCSVを1リクエストで受ける診断専用上限。
/// CSVは各15MBまでで、base64化による約4/3倍の増加を含める。
/// 2026-08-05: 顧客求人のPDF添付 (client_pdf_base64) を追加したため 48MB → 68MB。
/// base64を伴う添付が CSV2本 + PDF1本の計3本になり、各15MB×4/3=20MB で 60MB。
/// 従来と同じ 8MB のJSON外皮分を足した値。ここが不足すると route 層で切断され、
/// inputs.rs 側の丁寧なサイズエラーに到達しない (normalize 側の 2026-07-28 実測と同型)。
pub const JOBGEN_JOURNEY_BODY_LIMIT_BYTES: usize = 68 * 1024 * 1024;

/// アプリケーション共有状態
pub struct AppState {
    pub config: AppConfig,
    pub hw_db: Option<db::local_sqlite::LocalDb>,
    /// Indeed 採用市場データ（分析層）。未同梱なら None で、
    /// タブは「データがありません」と出して他の機能は動き続ける
    pub indeed_db: Option<db::local_sqlite::LocalDb>,
    pub turso_db: Option<db::turso_http::TursoDb>,
    pub salesnow_db: Option<db::turso_http::TursoDb>,
    /// Scout(スカウト自動化) 専用 Turso DB。HR_HR 本体のDBとは別物。
    pub scout_db: Option<db::turso_http::TursoDb>,
    pub cache: AppCache,
    pub rate_limiter: auth::session::RateLimiter,
    /// SalesNow企業の座標キャッシュ（起動時にTursoからロード）
    pub company_geo_cache: Option<Vec<handlers::jobmap::company_markers::CompanyGeoEntry>>,
    /// 監査DB (アカウント自動登録 + ログイン履歴 + 操作ログ)。
    /// AUDIT_TURSO_URL が未設定なら None (監査機能無効)
    pub audit: Option<audit::AuditDb>,
    /// Google Workspace OIDC ログイン (ADR-017)。GOOGLE_OIDC_* が 4 つ揃っていなければ None で、
    /// ログイン画面にボタンを出さず /auth/google/* は 404。
    pub google_oidc: Option<Arc<auth::google_oidc::GoogleOidc>>,
    /// 従来の共通 HubSpot クライアント。CRM 専用鍵がなければ CRM もこれを使う。
    pub hubspot: Option<Arc<hubspot::HubSpotClient>>,
    /// CRM 専用。未設定時は既存の hubspot を共用する。
    pub crm_hubspot: Option<Arc<hubspot::HubSpotClient>>,
}

impl AppState {
    /// CRM の画面・保存・返信巡回は同じクライアントを使う。
    pub fn crm_hubspot(&self) -> Option<Arc<hubspot::HubSpotClient>> {
        self.crm_hubspot.clone().or_else(|| self.hubspot.clone())
    }
}

/// アプリケーションRouter構築
// Router を組み立てられることの確認。ここが落ちたら本番は起動できない。
// 2026-09-07: マージで同じルートが2回登録され、cargo test は全部通るのに
// 起動だけできない状態で main に入り、本番が21時間出せなかった。
#[cfg(test)]
mod router_startup_test;
// 2026-09-30: 共通基盤 (/api/nav, /api/filters/current, /api/* の 401 JSON, CSRF) を
// 本物の build_app() + ログイン済み cookie で通す結合テスト。
#[cfg(test)]
mod platform_api_tests;
// 2026-12-24: ログイン無しで中身を返す口の棚卸し (わざと公開している口の一覧と照らす)。
#[cfg(test)]
mod public_routes_audit_test;

pub fn build_app(state: Arc<AppState>) -> Router {
    let login_cookie = auth::login_cookie::CookieState::from_env(state.clone());
    let session_store = MemoryStore::default();
    // 2026-05-22 セキュリティ修正 (Agent A3 H1): 本番 (RENDER env 等) で
    // Secure=true / SameSite=Strict を強制。Render 環境変数 `RENDER` が
    // 設定されていれば本番判定 (Render 標準)。dev は従来通り Secure=false。
    let is_production = config::is_production_env();
    let session_layer = SessionManagerLayer::new(session_store)
        .with_secure(is_production)
        .with_same_site(if is_production {
            tower_sessions::cookie::SameSite::Strict
        } else {
            tower_sessions::cookie::SameSite::Lax
        })
        .with_expiry(Expiry::OnInactivity(time::Duration::hours(24)));

    let protected_routes = Router::new()
        .route("/", get(dashboard_page))
        .route("/tab/market", get(handlers::market::tab_market))
        .route(
            "/api/market/population",
            get(handlers::market::market_population),
        )
        .route(
            "/api/market/workstyle",
            get(handlers::market::market_workstyle),
        )
        .route("/api/market/balance", get(handlers::market::market_balance))
        .route(
            "/api/market/demographics",
            get(handlers::market::market_demographics),
        )
        .route("/tab/overview", get(handlers::overview::tab_overview))
        .route(
            "/tab/demographics",
            get(handlers::demographics::tab_demographics),
        )
        .route("/tab/balance", get(handlers::balance::tab_balance))
        .route("/tab/workstyle", get(handlers::workstyle::tab_workstyle))
        .route("/tab/analysis", get(handlers::analysis::tab_analysis))
        .route(
            "/api/analysis/subtab/{id}",
            get(handlers::analysis::analysis_subtab),
        )
        .route("/tab/diagnostic", get(handlers::diagnostic::tab_diagnostic))
        .route(
            "/api/diagnostic/evaluate",
            get(handlers::diagnostic::evaluate_diagnostic),
        )
        .route(
            "/api/diagnostic/reset",
            get(handlers::diagnostic::reset_diagnostic),
        )
        // ======== 採用診断タブ (Recruitment Diagnostics) ========
        .route(
            "/tab/recruitment_diag",
            get(handlers::recruitment_diag::tab_recruitment_diag),
        )
        .route(
            "/api/recruitment_diag/difficulty",
            get(handlers::recruitment_diag::api_difficulty_score),
        )
        .route(
            "/api/recruitment_diag/talent_pool",
            get(handlers::recruitment_diag::api_talent_pool),
        )
        .route(
            "/api/recruitment_diag/inflow",
            get(handlers::recruitment_diag::api_inflow_analysis),
        )
        .route(
            "/api/recruitment_diag/competitors",
            get(handlers::recruitment_diag::api_competitors),
        )
        .route(
            "/api/recruitment_diag/condition_gap",
            get(handlers::recruitment_diag::api_condition_gap),
        )
        .route(
            "/api/recruitment_diag/market_trend",
            get(handlers::recruitment_diag::api_market_trend),
        )
        .route(
            "/api/recruitment_diag/opportunity_map",
            get(handlers::recruitment_diag::api_opportunity_map),
        )
        .route(
            "/api/recruitment_diag/insights",
            get(handlers::recruitment_diag::api_insights),
        )
        .route(
            "/api/recruitment_diag/talent_pool_expansion",
            get(handlers::recruitment_diag::api_talent_pool_expansion),
        )
        .route("/tab/jobmap", get(handlers::jobmap::tab_jobmap))
        .route("/api/jobmap/markers", get(handlers::jobmap::jobmap_markers))
        .route(
            "/api/jobmap/detail/{id}",
            get(handlers::jobmap::jobmap_detail),
        )
        .route(
            "/api/jobmap/detail-json/{id}",
            get(handlers::jobmap::jobmap_detail_json),
        )
        .route("/api/jobmap/stats", post(handlers::jobmap::jobmap_stats))
        .route(
            "/api/jobmap/municipalities",
            get(handlers::jobmap::jobmap_municipalities),
        )
        .route("/api/jobmap/seekers", get(handlers::jobmap::jobmap_seekers))
        .route(
            "/api/jobmap/seeker-detail",
            get(handlers::jobmap::jobmap_seeker_detail),
        )
        .route(
            "/api/jobmap/choropleth",
            get(handlers::jobmap::jobmap_choropleth),
        )
        .route(
            "/api/jobmap/region/summary",
            get(handlers::jobmap::region_summary),
        )
        .route(
            "/api/jobmap/region/age_gender",
            get(handlers::jobmap::region_age_gender),
        )
        .route(
            "/api/jobmap/region/posting_stats",
            get(handlers::jobmap::region_posting_stats),
        )
        .route(
            "/api/jobmap/region/segments",
            get(handlers::jobmap::region_segments),
        )
        // ======== Phase 6: Agoop 人流 API（Round 2） ========
        .route(
            "/api/flow/karte/profile",
            get(handlers::jobmap::flow_karte_profile),
        )
        .route(
            "/api/flow/karte/monthly",
            get(handlers::jobmap::flow_karte_monthly),
        )
        .route(
            "/api/flow/karte/daynight_ratio",
            get(handlers::jobmap::flow_karte_daynight_ratio),
        )
        .route(
            "/api/flow/karte/inflow_breakdown",
            get(handlers::jobmap::flow_karte_inflow_breakdown),
        )
        .route("/api/flow/city_agg", get(handlers::jobmap::flow_city_agg))
        .route("/api/jobmap/heatmap", get(handlers::jobmap::jobmap_heatmap))
        .route(
            "/api/jobmap/inflow",
            get(handlers::jobmap::jobmap_inflow_sankey),
        )
        // ======== Round 3: 地域カルテ ========
        .route("/tab/region_karte", get(handlers::region::tab_region_karte))
        .route(
            "/api/region/karte/{citycode}",
            get(handlers::region::api_region_karte),
        )
        .route(
            "/api/jobmap/company-markers",
            get(handlers::jobmap::jobmap_company_markers),
        )
        .route(
            "/api/jobmap/labor-flow",
            get(handlers::jobmap::jobmap_labor_flow),
        )
        .route(
            "/api/jobmap/industry-companies",
            get(handlers::jobmap::jobmap_industry_companies),
        )
        .route(
            "/api/jobmap/correlation",
            get(handlers::jobmap::jobmap_correlation),
        )
        // ======== 2026-06-03: 外部統計ドリルダウンパネル (7 datasource MECE) ========
        // HW 以外の外部データを地図タブ末尾の accordion で個別 lazy load
        .route(
            "/api/jobmap/external/geography",
            get(handlers::jobmap::external_geography),
        )
        .route(
            "/api/jobmap/external/commute",
            get(handlers::jobmap::external_commute),
        )
        .route(
            "/api/jobmap/external/rental",
            get(handlers::jobmap::external_rental),
        )
        .route(
            "/api/jobmap/external/pyramid",
            get(handlers::jobmap::external_pyramid),
        )
        .route(
            "/api/jobmap/external/education",
            get(handlers::jobmap::external_education),
        )
        .route(
            "/api/jobmap/external/natural_change",
            get(handlers::jobmap::external_natural_change),
        )
        .route(
            "/api/jobmap/external/migration",
            get(handlers::jobmap::external_migration),
        )
        .route(
            "/tab/competitive",
            get(handlers::competitive::tab_competitive),
        )
        // 地域×業界分析タブ (Phase1): tab + 3 endpoint + 2 カスケード endpoint
        .route(
            "/tab/regional_analysis",
            get(handlers::regional_analysis::tab_regional_analysis),
        )
        .route(
            "/api/regional/municipalities",
            get(handlers::regional_analysis::regional_municipalities),
        )
        // 外部統計 3 系 (e-Stat)
        .route(
            "/api/regional/job_openings_ratio",
            get(handlers::regional_analysis::regional_job_openings_ratio),
        )
        .route(
            "/api/regional/labor_stats",
            get(handlers::regional_analysis::regional_labor_stats),
        )
        .route(
            "/api/regional/industry_structure",
            get(handlers::regional_analysis::regional_industry_structure),
        )
        .route(
            "/api/regional/population_pyramid",
            get(handlers::regional_analysis::regional_population_pyramid),
        )
        .route(
            "/api/regional/wage_comparison",
            get(handlers::regional_analysis::regional_wage_comparison),
        )
        .route(
            "/api/regional/company_matrix",
            get(handlers::regional_analysis::regional_company_matrix),
        )
        .route(
            "/api/regional/foreign_residents",
            get(handlers::regional_analysis::regional_foreign_residents),
        )
        .route(
            "/api/regional/internet_usage",
            get(handlers::regional_analysis::regional_internet_usage),
        )
        .route(
            "/api/regional/occupation",
            get(handlers::regional_analysis::regional_occupation),
        )
        .route("/tab/trend", get(handlers::trend::tab_trend))
        .route("/api/trend/subtab/{id}", get(handlers::trend::trend_subtab))
        .route("/tab/insight", get(handlers::insight::tab_insight))
        .route(
            "/api/insight/subtab/{id}",
            get(handlers::insight::insight_subtab),
        )
        .route(
            "/api/insight/widget/{tab}",
            get(handlers::insight::insight_widget),
        )
        .route(
            "/api/insight/report",
            get(handlers::insight::insight_report_json),
        )
        .route(
            "/api/insight/report/xlsx",
            get(handlers::insight::insight_report_xlsx),
        )
        .route(
            "/report/insight",
            get(handlers::insight::insight_report_html),
        )
        // ======== P1-03: 統合 PDF レポート（採用コンサル A 決定打）========
        .route(
            "/report/integrated",
            get(handlers::integrated_report::integrated_report),
        )
        // ======== P1-04: 47 都道府県横断比較ビュー（リサーチャー C 決定打）========
        .route("/tab/comparison", get(handlers::comparison::tab_comparison))
        .route("/tab/survey", get(handlers::survey::tab_survey))
        .route("/competitor", get(handlers::competitor::page))
        .route(
            "/report/competitor",
            post(handlers::competitor::report)
                .layer(DefaultBodyLimit::max(UPLOAD_BODY_LIMIT_BYTES)),
        )
        // 2026-10-05 (React 移行 PR-2): 競合調査の JSON API。旧 /report/competitor と同じ入力・同じ集計。
        .route(
            "/api/competitor/options",
            get(handlers::competitor::api_options),
        )
        .route(
            "/api/competitor/report",
            post(handlers::competitor::api_report)
                .layer(DefaultBodyLimit::max(UPLOAD_BODY_LIMIT_BYTES)),
        )
        .route(
            "/api/competitor/progress/{id}",
            get(handlers::competitor::api_progress),
        )
        // 2026-10-06 (React 移行 PR-3): 保持中のレポート (report_id) から PDF を作る。本文は小さな JSON だけ。
        .route(
            "/api/competitor/pdf",
            post(handlers::competitor::api_pdf).layer(DefaultBodyLimit::max(4 * 1024)),
        )
        // 2026-08-04: 求人系ツールとキーワード需要のアプリ内タブ (iframe 統合)
        .route(
            "/tab/jobgen_tools",
            get(job_gen::handlers::tab_jobgen_tools),
        )
        .route(
            "/tab/keyword_tools",
            get(media_engine::handlers::tab_keyword_tools),
        )
        .route(
            "/api/survey/upload",
            post(handlers::survey::upload_csv)
                // 20MB超のアップロードは 413 Payload Too Large で即拒否。
                // Render無料プランのタイムアウト(502)より前にアプリ層で明示拒否する。
                .layer(DefaultBodyLimit::max(UPLOAD_BODY_LIMIT_BYTES)),
        )
        // 2026-07-22: アップロードのジョブ化版 (即時 job_id 返却 + 段階進捗)。
        // 同期版と同じボディ上限を適用する。
        .route(
            "/api/survey/upload/start",
            post(handlers::survey::upload_csv_start)
                .layer(DefaultBodyLimit::max(UPLOAD_BODY_LIMIT_BYTES)),
        )
        .route("/api/survey/analyze", get(handlers::survey::analyze_survey))
        .route(
            "/api/survey/integrate",
            get(handlers::survey::integrate_report),
        )
        .route("/api/survey/report", get(handlers::survey::report_json))
        .route("/report/survey", get(handlers::survey::survey_report_html))
        .route(
            "/report/survey/download",
            get(handlers::survey::survey_report_download),
        )
        // 2026-07-22: 解説資料 AI 版のジョブ化 (レート制限待機を進捗表示で吸収)
        .route(
            "/api/survey/guide/start",
            get(handlers::survey::survey_guide_start),
        )
        .route(
            "/api/survey/guide/status/{job_id}",
            get(handlers::survey::survey_guide_status),
        )
        .route(
            "/report/survey/guide/result/{job_id}",
            get(handlers::survey::survey_guide_result),
        )
        // 2026-07-22: レポート本体もジョブ化 (中立の status/result エンドポイントを共用)
        .route(
            "/api/survey/report/start",
            get(handlers::survey::survey_report_start),
        )
        .route(
            "/api/survey/job/status/{job_id}",
            get(handlers::survey::survey_guide_status),
        )
        .route(
            "/report/survey/job/result/{job_id}",
            get(handlers::survey::survey_guide_result),
        )
        // 採用提案パッケージの試作モック (2026-07-25)。静的HTML・API消費ゼロ。
        // 既存3機能 (レポート/キーワード需要/求人票生成) を統合した場合の完成イメージ。
        .route("/proposal-mock", get(ui_proposal_mock))
        // ======== キーワード需要ビューア (検索エンジン部) 2026-07-24 ========
        // job_media_engine_rs からの移植。protected_routes 内 = 要ログイン。
        // Google Ads 資格情報未設定の環境では各 API が missing_credentials を返し、
        // ナビのリンク自体も出さない (handlers::media_engine_enabled)。
        .route("/keywords-ui", get(media_engine::handlers::ui_keywords))
        .route(
            "/api/keyword-seed-compare",
            get(media_engine::handlers::seed_compare_endpoint),
        )
        .route(
            "/api/url-visibility-check",
            get(media_engine::handlers::url_visibility_endpoint),
        )
        .route(
            "/api/keywords",
            get(media_engine::handlers::keywords_endpoint),
        )
        .route(
            "/api/suggest",
            get(media_engine::handlers::suggest_endpoint),
        )
        .route(
            "/api/regions",
            get(media_engine::handlers::regions_endpoint),
        )
        .route(
            "/api/forecast",
            get(media_engine::handlers::forecast_endpoint),
        )
        .route("/api/serp", get(media_engine::handlers::serp_endpoint))
        .route(
            "/api/cluster",
            get(media_engine::handlers::cluster_endpoint),
        )
        // ======== コンサル支援 (商談準備レポート、社内用) 2026-07-10 ========
        // protected_routes 内のため auth_middleware の保護下に置かれる
        .route("/consult/brief", get(handlers::consult::consult_brief))
        .route(
            "/consult/evidence_pack.json",
            get(handlers::consult::consult_evidence_pack_json),
        )
        // フェーズC (2026-07-11): ヒアリングシート (印刷用) + Web 入力フォーム + 回答保存
        .route(
            "/consult/hearing_sheet",
            get(handlers::consult::consult_hearing_sheet),
        )
        .route(
            "/consult/hearing",
            get(handlers::consult::consult_hearing_form)
                .post(handlers::consult::consult_hearing_save),
        )
        // フェーズD (2026-07-11): ヒアリング後の仮説更新 + 個社別アクションメモ
        .route(
            "/consult/hypothesis_review",
            get(handlers::consult::consult_hypothesis_review_form)
                .post(handlers::consult::consult_hypothesis_review_save),
        )
        .route(
            "/consult/action_memo",
            get(handlers::consult::consult_action_memo),
        )
        .route("/tab/company", get(handlers::company::tab_company))
        .route(
            "/api/company/search",
            get(handlers::company::company_search),
        )
        .route(
            "/api/company/profile/{corporate_number}",
            get(handlers::company::company_profile),
        )
        .route("/api/company/bulk-csv", get(handlers::company::bulk_csv))
        // ======== 企業検索タブ 外部統計ドリルダウン (2026-06-03) ========
        // 各 endpoint は ?pref=...&muni=... を取り、HTML パーシャルを返す。
        // pref 必須 / muni 任意 / DB 未接続は別 HTML で明示 (silent fallback 禁止)。
        .route(
            "/api/company/external/industry_structure",
            get(handlers::company::ext_industry_structure),
        )
        .route(
            "/api/company/external/establishments",
            get(handlers::company::ext_establishments),
        )
        // segments: 外部企業データベース由来の 4 セグメント
        // (URL に固有名を含めないため "segments" に簡略化)
        .route(
            "/api/company/external/segments",
            get(handlers::company::ext_company_segments),
        )
        // Wave1-D 移植: 未活用5テーブルを企業検索タブのドリルダウンで表示
        .route(
            "/api/company/external/business_dynamics",
            get(handlers::company::ext_business_dynamics),
        )
        .route(
            "/api/company/external/car_ownership",
            get(handlers::company::ext_car_ownership),
        )
        .route(
            "/api/company/external/land_price",
            get(handlers::company::ext_land_price),
        )
        .route(
            "/api/company/external/boj_tankan",
            get(handlers::company::ext_boj_tankan),
        )
        .route(
            "/api/company/external/climate",
            get(handlers::company::ext_climate),
        )
        .route(
            "/report/company/{corporate_number}",
            get(handlers::company::company_report),
        )
        .route("/tab/guide", get(handlers::guide::tab_guide))
        .route("/api/guide", get(handlers::guide::api_guide))
        .route("/api/geojson/{filename}", get(handlers::api::get_geojson))
        .route("/api/markers", get(handlers::api::get_markers))
        .route("/api/set_job_type", post(set_job_type))
        .route("/api/set_prefecture", post(set_prefecture))
        .route("/api/set_municipality", post(set_municipality))
        .route("/api/prefectures", get(handlers::api::get_prefectures))
        .route(
            "/api/municipalities_cascade",
            get(handlers::api::get_municipalities_cascade),
        )
        .route("/api/industries", get(handlers::api::get_industries))
        .route("/api/industry_tree", get(handlers::api::get_industry_tree))
        .route("/api/set_industry_filter", post(set_industry_filter))
        .route(
            "/api/competitive/filter",
            get(handlers::competitive::comp_filter),
        )
        .route(
            "/api/competitive/municipalities",
            get(handlers::competitive::comp_municipalities),
        )
        .route(
            "/api/competitive/facility_types",
            get(handlers::competitive::comp_facility_types),
        )
        .route(
            "/api/competitive/service_types",
            get(handlers::competitive::comp_service_types),
        )
        .route("/api/report", get(handlers::competitive::comp_report))
        .route(
            "/api/competitive/analysis",
            get(handlers::competitive::comp_analysis),
        )
        .route(
            "/api/competitive/analysis/filter",
            get(handlers::competitive::comp_analysis_filtered),
        )
        // ======== 求人検索 外部統計ドリルダウン (10 sources MECE) ========
        // HW以外の公的統計を都道府県粒度で個別表示。求人検索タブのアコーディオン展開用。
        .route(
            "/api/competitive/external/min_wage",
            get(handlers::competitive::ext_min_wage),
        )
        .route(
            "/api/competitive/external/job_ratio",
            get(handlers::competitive::ext_job_ratio),
        )
        .route(
            "/api/competitive/external/labor_force",
            get(handlers::competitive::ext_labor_force),
        )
        .route(
            "/api/competitive/external/turnover",
            get(handlers::competitive::ext_turnover),
        )
        .route(
            "/api/competitive/external/education",
            get(handlers::competitive::ext_education),
        )
        .route(
            "/api/competitive/external/industry_employees",
            get(handlers::competitive::ext_industry_employees),
        )
        .route(
            "/api/competitive/external/household_spending",
            get(handlers::competitive::ext_household_spending),
        )
        .route(
            "/api/competitive/external/daytime_population",
            get(handlers::competitive::ext_daytime_population),
        )
        .route(
            "/api/competitive/external/households",
            get(handlers::competitive::ext_households),
        )
        .route(
            "/api/competitive/external/social_life",
            get(handlers::competitive::ext_social_life),
        )
        // Wave1-A 移植: 給与・市場構造の営業仮説(So What)を求人検索タブで表示
        .route(
            "/api/competitive/external/market_forecast",
            get(handlers::competitive::ext_market_forecast),
        )
        .route("/api/status", get(api_status))
        // Phase 3: 自己サービス画面（ログイン済なら誰でも可）
        .route(
            "/my/profile",
            get(handlers::my::my_profile_get).post(handlers::my::my_profile_post),
        )
        .route("/my/activity", get(handlers::my::my_activity))
        // W8 (2026-09-29): React 個人設定画面 (/app/my) 用 JSON。POST は旧 /my/profile と同じ書き込み経路
        .route(
            "/api/my/profile",
            get(handlers::my::api_profile).post(handlers::my::api_profile_post),
        )
        .route("/api/my/activity", get(handlers::my::api_activity))
        // ======== 職種カルテタブ (driver / 職業情報) ========
        // 出典: 賃金構造基本統計調査 令和7年 + JILPT 職業情報データベース
        .merge(handlers::driver::router())
        // ======== 資格カルテタブ (license / 免許・資格情報) ========
        // 出典: JILPT 職業情報データベース 資格情報 ver.7.01
        .merge(handlers::license::router())
        // ======== Indeed 採用市場（社内タブ + 顧客レポート） ========
        // /tab/indeed は社内用。/report/indeed は INDEED_PUBLIC=on まで 404。
        // 認証の route_layer より前に置くこと（後ろだと認証が掛からない）。
        .merge(handlers::indeed::router())
        // ======== 辞書カード API (ジャーニーマップのホバー用、2026-08-05) ========
        // 資格辞書 / 職種辞典と同じテーブルの読み取り専用・軽量 JSON。
        // GET /api/dict/license_card?name=... / GET /api/dict/occupation_card?name=...
        .merge(handlers::dict_cards::router())
        // 2026-08-16: 架電クオリティ（GAS版ダッシュボードの移植先）。
        // ページ /call-quality + API /api/call-quality/*。
        // **route_layer(auth_middleware) より前に merge すること**。
        // 後ろに置くと認証が掛からない（route_layer は後に足した方が外側になる）。
        .merge(handlers::call_quality::routes::router())
        // 営業KPI（現場版）。架電クオリティと同じ SheetStore を借りる。
        .merge(handlers::sales_kpi::routes::router())
        // コンサルダッシュボード（納品管理PL）。同じ SheetStore を借りる。
        .merge(handlers::cs_dashboard::routes::router())
        // 2026-09-29: React 画面の HTML シェル (/app/{screen})。manifest はここ (起動時) で読む。
        // 未ビルドなら「フロントエンド未ビルド」の注記を返す。要ログイン。
        .merge(handlers::spa_shell::router(
            handlers::spa_shell::load_manifest(std::path::Path::new(
                handlers::spa_shell::MANIFEST_PATH,
            )),
        ))
        // 2026-09-29: React 画面用の JSON API (/api/app/*)。応答型は ts-rs で TS に生成。要ログイン。
        .merge(handlers::app_api::router())
        // 2026-09-30: 共通基盤 (platform-team)。ナビ定義 /api/nav と ヘッダーフィルタ /api/filters/current。
        // どちらも旧シェル (dashboard_page) と同じ定義・同じ session キーを読む。要ログイン。
        .merge(handlers::nav::router())
        .merge(handlers::filters::router())
        // 2026-08-10: 「意味のある操作」を activity_logs に記録する層。
        // auth_middleware より内側に置く (route_layer は後に足した方が外側)。
        // 各ハンドラのシグネチャを変えずに済むよう middleware で一括記録する。
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            activity_log_mw,
        ))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ));

    // Phase 3: 管理者専用画面。require_auth(auth_middleware) + require_admin を重ねがけ
    let admin_routes = Router::new()
        .route("/admin/users", get(handlers::admin::admin_users_list))
        .route(
            "/admin/users/{account_id}",
            get(handlers::admin::admin_user_detail),
        )
        .route(
            "/admin/login-failures",
            get(handlers::admin::admin_login_failures),
        )
        // 2026-08-10: 利用状況（誰が・どの機能を・どれだけ使ったか）
        .route("/admin/usage", get(handlers::admin::admin_usage))
        // W8 (2026-09-29): React 管理画面 (/app/admin) 用 JSON。同じ require_admin の内側 (読み取りのみ)
        .route("/api/admin/users", get(handlers::admin::api_users))
        .route(
            "/api/admin/users/{account_id}",
            get(handlers::admin::api_user_detail),
        )
        .route(
            "/api/admin/login-failures",
            get(handlers::admin::api_login_failures),
        )
        .route("/api/admin/usage", get(handlers::admin::api_usage))
        // 2026-10-06: 役割の変更 (admin / consultant / bpo / user)。管理者だけ (require_admin_mw の内側)
        .route(
            "/api/admin/users/{account_id}/role",
            post(handlers::admin::api_change_role),
        )
        // 営業KPI の HubSpot 直読みを有効にする前の鍵の診断 (scope の有無だけ。鍵は返さない)
        .route(
            "/api/admin/hubspot-check",
            get(handlers::admin::api_hubspot_check),
        )
        // HubSpot 呼び出しの関所の観測値 (レート制限の残り・回数・キャッシュ・待ち行列。鍵は返さない)
        .route(
            "/api/admin/hubspot-usage",
            get(handlers::admin::api_hubspot_usage),
        )
        // Headless CRM の書き込み台帳 (失敗した操作の一覧・再試行・破棄)と、ステージ必須項目の設定のずれ
        .route("/api/admin/crm-operations", get(crm::write::api_admin_list))
        .route(
            "/api/admin/crm-operations/failed-count",
            get(crm::write::api_admin_failed_count),
        )
        .route(
            "/api/admin/crm-operations/{id}/retry",
            post(crm::write::api_admin_retry),
        )
        .route(
            "/api/admin/crm-operations/{id}/discard",
            post(crm::write::api_admin_discard),
        )
        .route(
            "/api/admin/crm-stage-rules-drift",
            get(crm::stage_rules::api_stage_rules_drift),
        )
        // 裏の処理の起動時の読み取りが、やり直している最中・止まっていないか (`bg_retry`。エラーの文は返さない)
        .route(
            "/api/admin/background-tasks",
            get(bg_retry::api_admin_background_tasks),
        )
        // リストの受け取りと配る案 (5-6)。管理者だけ。読むだけ・HubSpot には書かない (CSV まで)。
        // 大きさの上限は `flow::list_intake` が自分で確かめる (全体の上限はここで張る)
        .route(
            "/api/admin/flow/list-intake",
            post(flow::list_intake::api_admin_list_intake)
                .get(flow::list_intake::hubspot::api_admin_list_intake_check)
                .layer(DefaultBodyLimit::max(flow::list_intake::BODY_LIMIT_BYTES)),
        )
        // 電話番号の無い会社の、番号の候補 (A04)。押したときだけ読む。HubSpot には書かない
        .route(
            "/api/admin/flow/phone-candidates",
            post(flow::phone_candidates::api_start).get(flow::phone_candidates::api_status),
        )
        .route(
            "/api/admin/flow/phone-candidates/check",
            post(flow::phone_candidates::api_check),
        )
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            require_admin_mw,
        ))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ));

    // ======== 求人票生成パイプライン (jobgen) 2026-07-24 ========
    // job_media_engine_rs からの移植。認証は二段 (jobgen_auth_middleware):
    // API_AUTH_TOKEN 一致 → 通す (掲載点検スクリプト等) / それ以外 → セッション認証。
    // ユーザー決定 2026-07-24: 生成系もトークン併用。パスは点検スクリプト・UI が依存
    // するため変更しない (引き継ぎ資料 §2)。
    let jobgen_routes = Router::new()
        .route("/jobgen", get(job_gen::handlers::ui_jobgen))
        .route(
            "/jobgen/competitive-beta",
            get(job_gen::handlers::ui_jobgen_competitive_beta),
        )
        .route(
            "/jobgen/applicant-journey-beta",
            get(job_gen::handlers::ui_jobgen_applicant_journey_beta),
        )
        .route(
            "/api/jobgen/normalize",
            post(job_gen::handlers::jobgen_normalize)
                // PDF/Excel の base64 JSON を受けるため専用上限 (既定2MBでは切断される)
                .layer(DefaultBodyLimit::max(JOBGEN_NORMALIZE_BODY_LIMIT_BYTES)),
        )
        .route(
            "/api/jobgen/auto/runs",
            get(job_gen::auto::api_list).post(job_gen::auto::api_start),
        )
        .route("/api/jobgen/auto/runs/{id}", get(job_gen::auto::api_get))
        .route(
            "/api/jobgen/mtg_digest",
            post(job_gen::handlers::jobgen_mtg_digest),
        )
        .route(
            "/api/jobgen/extract",
            post(job_gen::handlers::jobgen_extract),
        )
        .route(
            "/api/jobgen/analyze",
            post(job_gen::handlers::jobgen_analyze),
        )
        .route(
            "/api/jobgen/personas",
            post(job_gen::handlers::jobgen_personas),
        )
        .route(
            "/api/jobgen/competitive-analyze",
            post(job_gen::handlers::jobgen_competitive_analyze),
        )
        .route(
            "/api/jobgen/competitive-generate",
            post(job_gen::handlers::jobgen_competitive_generate),
        )
        .route(
            "/api/jobgen/journey-diagnose",
            post(job_gen::handlers::jobgen_journey_diagnose)
                // 顧客求人HTML + 競合CSV + 口コミCSVの base64 JSON を受ける。
                .layer(DefaultBodyLimit::max(JOBGEN_JOURNEY_BODY_LIMIT_BYTES)),
        )
        .route(
            "/api/jobgen/journey-persona-detail",
            post(job_gen::handlers::jobgen_journey_persona_detail),
        )
        .route(
            "/api/jobgen/journey-keywords",
            post(job_gen::handlers::jobgen_journey_keywords),
        )
        .route(
            "/api/jobgen/journey-note-draft",
            post(job_gen::handlers::jobgen_journey_note_draft),
        )
        .route(
            "/api/jobgen/journey-posting-draft",
            post(job_gen::handlers::jobgen_journey_posting_draft),
        )
        .route(
            "/api/jobgen/journey-customer-report",
            post(job_gen::handlers::jobgen_journey_customer_report),
        )
        .route("/api/jobgen/copy", post(job_gen::handlers::jobgen_copy))
        .route("/api/jobgen/images", post(job_gen::handlers::jobgen_images))
        .route(
            "/api/jobgen/image_prompts",
            post(job_gen::handlers::jobgen_image_prompts),
        )
        .route("/api/jobgen/mobile", post(job_gen::handlers::jobgen_mobile))
        .route(
            "/api/jobgen/hrhacker",
            post(job_gen::handlers::jobgen_hrhacker),
        )
        .route("/api/jobgen/ab", post(job_gen::handlers::jobgen_ab))
        .route(
            "/api/jobgen/ng_check",
            post(job_gen::handlers::jobgen_ng_check),
        )
        .route_layer(middleware::from_fn(
            job_gen::handlers::jobgen_auth_middleware,
        ));

    // 静的ファイル配信
    //
    // Cache-Control に immutable を付けているので、ブラウザは有効期限内に
    // 再取得も再確認もしない。URL にバージョンが無いままだと、CSS/JS を更新しても
    // 既存ユーザーには最大 7 日間反映されず、新しい HTML に古い CSS が当たって
    // 画面が崩れる（2026-08-11 に絞り込み欄が素の見た目になった事故）。
    // asset_version() をクエリに付けてキャッシュを破棄する。
    let static_router = Router::new()
        .nest_service("/static", ServeDir::new("static").precompressed_gzip())
        .layer(SetResponseHeaderLayer::if_not_present(
            http::header::CACHE_CONTROL,
            http::HeaderValue::from_static("public, max-age=604800, immutable"),
        ));

    // JSON REST API v1（旧 MCP/AI 連携用。ログイン無しで SalesNow の会社データを返していた）。
    // 2026-12-24 に止めた。どの口も 410 と「終わりました」だけを返す (handlers::api_v1)。
    let api_v1 = handlers::api_v1::router();

    // 2026-05-22 セキュリティ修正 (Agent A3 H5): セキュリティヘッダ追加。
    // CSP / X-Frame-Options / X-Content-Type-Options / HSTS / Referrer-Policy を
    // 全エンドポイントに付与。クリックジャッキング・MIME sniffing・XSS escalation 防止。
    // CSP は cdn.tailwindcss.com / cdn.jsdelivr.net 等の inline cdn を許可しないと
    // 既存 UI が壊れるため、必要 origin のみ allowlist。
    use http::HeaderValue;
    // 2026-08-04: ここにあった csp_value ローカル変数は参照ゼロのデッドコードだった
    // ため削除 (実際に配信される CSP は下の SetResponseHeaderLayer 内の文字列のみ)。
    // 重複定義が残っていると「テストは通るのに本物のヘッダだけ古い」事故の温床になる。

    Router::new()
        .route("/health", get(health_check))
        .route("/login", get(login_page).post(login_submit))
        .route("/logout", get(logout))
        // Google Workspace OIDC (/auth/google/login, /auth/google/callback)。未ログインで到達する必要がある
        .merge(auth::google_oidc::router())
        // Only the two opaque email measurement GETs are public. The summary handler
        // applies CRM OIDC/RBAC itself, like the other JSON CRM endpoints.
        .merge(crm::email::tracking::router_for_state(&state))
        // HubSpot の webhook (取引の担当コンサル → 求人・アポ、ADR-039)。HubSpot から呼ばれるのでログイン・CSRF の外。
        // 署名 v3 で確かめる。HUBSPOT_WEBHOOK_CLIENT_SECRET / _PUBLIC_URL が無ければ 404
        .merge(hubspot::consultant_webhook::router_from_env(state.hubspot.clone()))
        // Job-copy private reads return JSON401; OIDC/allowlist authorization stays in Rust.
        .merge(handlers::job_copy_live::router_for_state(&state))
        .merge(api_v1)
        // Headless CRM (/api/crm/metadata と /api/crm/{contacts|companies|deals}/{id}、HubSpot 読み取りのみ)。
        // auth_middleware の外に置く: 未ログインを /login への 303 でなく JSON の 401 で返すため
        // (認可は各ハンドラの先頭 = crm::rbac。Google OIDC + CRM_METADATA_ALLOWED_EMAILS)。
        // レコードの閲覧記録 (誰がどのレコードを見たか) は activity_log_mw をこのルーターだけに掛けて残す。
        .merge(
            crm::router(crm::rbac::CrmAccess::from_env()).route_layer(
                middleware::from_fn_with_state(state.clone(), activity_log_mw),
            ),
        )
        // 架電の練習 (/api/call-practice/*)。管理者だけ。未ログインは JSON の 401 で返すため auth_middleware の外に置く
        .merge(call_practice::routes::router(crm::rbac::CrmAccess::from_env()))
        // 顧客向け応募者画面の社内向けテスト版 (/api/portal-test/*)。CRM と同じく auth_middleware の外に置き、
        // 認可 (会社の Google ログイン) と書き込みの CSRF は各ハンドラ・ルートで行う。読み書きできるシートは 1 枚だけ。
        .merge(handlers::portal_test::router())
        // 顧客向け応募者画面のログイン (/portal/*, /api/portal/*, /api/admin/portal/*)。顧客の Cookie だけを見る。
        // auth_middleware の外に置き、社内の管理 API の認可は各ハンドラ (CRM と同じ + 管理者だけ) で行う。
        .merge(portal::router(state.audit.clone()))
        // 応募の日付を載せる管理用カレンダーの許可 (/api/admin/applicant-calendar/*、ADR-037)。管理者だけ。
        // callback は Google からの移動で Strict のログイン Cookie が届かないので auth_middleware の外に置く
        .merge(crm::applicant_calendar::routes::router(
            crm::applicant_calendar::ApplicantCalendar::global(state.audit.clone()),
            crm::rbac::CrmAccess::from_env(),
        ))
        // 商談メモの保留の録画の取引を人が選ぶ (/api/admin/deal-note/holds*)。管理者だけ。
        // 認可は各ハンドラ (CRM と同じ + 管理者だけ)、書き込みの CSRF も各ハンドラで行う
        .merge(deal_note::holds::router(crm::rbac::CrmAccess::from_env()))
        // 流れの見張り役 (/api/flow/*)。テスターと管理者だけ。認可と書き込みの CSRF は各ハンドラで行う
        .merge(flow::routes::router(crm::rbac::CrmAccess::from_env()))
        // 「やること」の下書き・押した動き・HR_HR 側の記録。認可と CSRF は各ハンドラで行う
        .merge(flow::drafts::routes::router(
            crm::rbac::CrmAccess::from_env(),
        ))
        // 担当の対応表の候補と確かめる画面 (/api/flow/roles/*)。オーナーと管理者だけ。
        // 認可と書き込みの CSRF は各ハンドラで行う
        .merge(flow::roles::router(crm::rbac::CrmAccess::from_env()))
        // 練習の枠 (/api/flow/practice*)。オーナーだけ。認可と書き込みの CSRF は各ハンドラで行う
        .merge(flow::practice::routes::router(
            crm::rbac::CrmAccess::from_env(),
        ))
        .merge(protected_routes)
        .merge(admin_routes)
        .merge(jobgen_routes)
        // Scout 中央バックエンド(/scout/*)。独自トークン認証のため HR_HR の require_auth 配下ではない。
        .merge(scout::router())
        .with_state(state)
        .merge(static_router)
        .layer(SetResponseHeaderLayer::if_not_present(
            http::header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(
                // const にできないので static 文字列で
                "default-src 'self'; \
                 script-src 'self' 'unsafe-inline' https://cdn.tailwindcss.com https://cdn.jsdelivr.net https://unpkg.com; \
                 style-src 'self' 'unsafe-inline' https://cdn.jsdelivr.net https://unpkg.com; \
                 img-src 'self' data: blob: https:; \
                 font-src 'self' data: https:; \
                 connect-src 'self'; \
                 frame-src 'self' https://applications.zoom.us https:; \
                 frame-ancestors 'self'; \
                 base-uri 'self'; \
                 form-action 'self'",
            ),
        ))
        // frame-src (2026-10-06): 架電ワークスペースの Zoom Phone Smart Embed (iframe) のため、
        // 自分自身と https://applications.zoom.us を許可する。
        // 2026-10-08: 架電画面の中央の列で、案件のリンク (求人検索の Google 検索・会社のホームページ・
        // 求人媒体の求人ページ) を枠の中に開くため `https:` を足した。ホームページや媒体のページは
        // 行き先が案件ごとに違い、許可するサイトを列挙できないため。`*` にはしない (http: と
        // data: / blob: / javascript: は引き続き遮断)。枠は画面側で sandbox と referrerpolicy=no-referrer を付け、
        // http(s) の URL だけを開く (frontend/src/screens/crm/centerLinks.ts)。
        // Zoom を `https:` と別に書いているのは、Zoom の枠が要ることを残すため (意味は `https:` に含まれる)。
        // frame-ancestors 'self' (2026-08-04): 求人票生成・ジャーニー診断等を
        // ダッシュボードのタブ内 iframe (同一オリジン) として統合するため。
        // 外部サイトからの埋め込み (クリックジャッキング) は引き続き遮断。
        // 下の X-Frame-Options: DENY は据え置き — CSP frame-ancestors を解釈する
        // ブラウザでは CSP が優先されるため同一オリジン埋め込みは機能し、
        // CSP 未対応の旧ブラウザでは枠内表示だけが失敗する (外部リンクで代替可)。
        .layer(SetResponseHeaderLayer::if_not_present(
            http::header::X_FRAME_OPTIONS,
            HeaderValue::from_static("DENY"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            http::header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            http::header::REFERRER_POLICY,
            HeaderValue::from_static("strict-origin-when-cross-origin"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            http::header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000; includeSubDomains"),
        ))
        .layer(
            tower::ServiceBuilder::new()
                .layer(session_layer)
                .layer(middleware::from_fn_with_state(login_cookie, auth::login_cookie::restore_login))
                .layer(CompressionLayer::new()),
        )
        // メモリの急増を記録するときに、処理中の要求を一緒に出すため (mem_watch)
        .layer(middleware::from_fn(mem_watch::track))
}

/// 採用提案パッケージの試作モック (2026-07-25)。
/// 既存3機能を統合した場合の完成イメージを示す静的ページ。全数値ダミー・API消費ゼロ。
async fn ui_proposal_mock() -> Html<&'static str> {
    Html(include_str!("../static/proposal_mock.html"))
}

// --- ミドルウェア ---

/// 許可されたOriginのリスト（本番ドメインとローカル開発）
const ALLOWED_ORIGINS: &[&str] = &[
    "https://hr-hw.onrender.com",
    "http://localhost:3000",
    "http://localhost:8080",
    "http://127.0.0.1:3000",
    "http://127.0.0.1:8080",
];

/// `ALLOWED_ORIGINS` に載っているか。debug ビルドに限り、環境変数 `CSRF_EXTRA_ORIGINS_DEBUG`
/// (カンマ区切り、例 `http://localhost:9217`) の Origin も許可する (PR 時 E2E が 9217 で debug
/// ビルドを起動して POST を通すため)。`GOOGLE_OIDC_DISCOVERY_URL_DEBUG` と同じ方式で、
/// release ビルドにはこの分岐自体が入らない (`#[cfg(debug_assertions)]`)。
fn origin_allowed(origin: &str) -> bool {
    if ALLOWED_ORIGINS.contains(&origin) {
        return true;
    }
    #[cfg(debug_assertions)]
    if let Ok(extra) = std::env::var("CSRF_EXTRA_ORIGINS_DEBUG") {
        if extra
            .split(',')
            .map(str::trim)
            .any(|o| !o.is_empty() && o == origin)
        {
            return true;
        }
    }
    false
}

/// Origin も Referer も付けずに書き込みできる「機械向け経路」 (パスの前方一致)。
///
/// 2026-09-30 の棚卸しでは該当が無かった。理由:
/// - `/scout/*` (独自トークン)・`/login`・`/auth/google/*`・`/api/v1/*` (2026-12-24 に止めた口、常に 410) は
///   そもそも `auth_middleware` の外にあり、この検査を通らない。
/// - `/api/jobgen/*` の掲載点検スクリプト (`scripts/journey_smoke.py`、`X-Api-Token`) は
///   `jobgen_auth_middleware` がトークン一致で先に通すので、この検査に来ない。
/// - Python の `scripts/` が POST する先は Turso / e-Stat で、このアプリの書き込み API ではない。
/// - 手元の検証スクリプト (`e2e_api_excel.py` / `e2e_final_verification.py` / `e2e_security.py`) は
///   curl / `page.request` で Cookie だけを付けて `/api/survey/upload` 等へ POST しており、
///   Origin 無しの書き込みはこの変更で 403 になる (本番の呼び出し元ではなく手動検証用。
///   使うときは `-H "X-Requested-With: fetch"` を足す)。
///
/// 空のまま置いておくのは、今後トークン認証の機械経路を足すときに
/// 「Origin 無しを通す条件」をここに書かせるため (`check_csrf_with` のテストが規則を押さえる)。
pub(crate) const CSRF_HEADERLESS_ALLOWLIST: &[&str] = &[];

/// React (`frontend/src/api/client.ts`) と `filterApi.ts` が全リクエストに付けるヘッダー。
/// クロスサイトのフォーム送信では付けられない (カスタムヘッダーは CORS preflight が要る) ので、
/// Origin / Referer が無い書き込みでもこれがあれば同一オリジンの JS からと判断できる。
pub(crate) const CSRF_REQUESTED_WITH_VALUE: &str = "fetch";

/// CSRF保護: 書き込み系リクエストに対して Origin / Referer ヘッダーを検証する。
///
/// 規則 (2026-09-30、F-5):
/// 1. GET / HEAD / OPTIONS は対象外。
/// 2. Origin (無ければ Referer の origin 部分) があれば `ALLOWED_ORIGINS` と照合。
///    一致 → 通す、不一致 → 403。**ここは従来と同じ**。
/// 3. Origin も Referer も無い書き込みは、`X-Requested-With: fetch` (React) か
///    `HX-Request` (HTMX) が付いているときだけ通す。どちらも無ければ 403。
///    (従来は無条件で通していた = curl 等で cookie さえあれば書けた穴)
/// 4. `CSRF_HEADERLESS_ALLOWLIST` に載る機械向け経路だけは 3 の例外。
pub(crate) fn check_csrf(request: &axum::extract::Request) -> Result<(), &'static str> {
    check_csrf_with(request, CSRF_HEADERLESS_ALLOWLIST)
}

/// `check_csrf` の本体。allowlist を差し替えられるようにしてテストで規則を押さえる。
pub(crate) fn check_csrf_with(
    request: &axum::extract::Request,
    headerless_allowlist: &[&str],
) -> Result<(), &'static str> {
    // GET/HEAD/OPTIONSは安全メソッドなのでスキップ
    let method = request.method();
    if method == axum::http::Method::GET
        || method == axum::http::Method::HEAD
        || method == axum::http::Method::OPTIONS
    {
        return Ok(());
    }

    let headers = request.headers();

    // Originヘッダー優先、なければRefererフォールバック
    let origin = headers
        .get("origin")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    let referer_origin = headers
        .get("referer")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| {
            // refererから origin部分（scheme://host[:port]）を手動抽出
            // 例: "https://hr-hw.onrender.com/tab/market" → "https://hr-hw.onrender.com"
            let after_scheme = if let Some(pos) = s.find("://") {
                let scheme = &s[..pos];
                let rest = &s[pos + 3..];
                let host_end = rest.find('/').unwrap_or(rest.len());
                Some(format!("{}://{}", scheme, &rest[..host_end]))
            } else {
                None
            };
            after_scheme
        });

    let check_origin = origin.as_deref().or(referer_origin.as_deref());

    match check_origin {
        Some(o) if origin_allowed(o) => Ok(()),
        Some(o) => {
            // 明示的に別オリジンを指定された場合のみ拒否（ブラウザからのCSRF攻撃対策）
            tracing::warn!("CSRF: rejected origin/referer: {}", o);
            Err("CSRF: invalid origin")
        }
        None => {
            // Origin/Referer 無し。ブラウザの same-origin な書き込みには Origin が付くので、
            // ここに来るのは (a) JS の fetch/XHR が Referrer-Policy 等で両方落とした場合、
            // (b) curl / スクリプト等の非ブラウザ。(a) は React / HTMX が付ける
            // カスタムヘッダーで見分け、(b) は allowlist に載せた機械向け経路だけ通す。
            // 2026-09-30 まではここを無条件で通していた (F-5 で閉じた)。
            let requested_with_fetch = headers
                .get("x-requested-with")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.trim().eq_ignore_ascii_case(CSRF_REQUESTED_WITH_VALUE));
            let hx_request = headers.contains_key("hx-request");
            if requested_with_fetch || hx_request {
                return Ok(());
            }
            let path = request.uri().path();
            if headerless_allowlist.iter().any(|p| path.starts_with(p)) {
                return Ok(());
            }
            tracing::warn!(
                "CSRF: rejected headerless write: {} {} (no Origin/Referer, no X-Requested-With: fetch / HX-Request)",
                method,
                path
            );
            Err("CSRF: missing origin")
        }
    }
}

async fn auth_middleware(
    session: Session,
    State(_state): State<Arc<AppState>>,
    request: axum::extract::Request,
    next: middleware::Next,
) -> axum::response::Response {
    let path = request.uri().path().to_string();
    // /scout/* は独自トークン認証(cookie/CSRF非依存)のため HR_HR 認証・CSRFを素通りさせる。
    if path == "/login"
        || path == "/logout"
        || path.starts_with("/auth/google/")
        || path == "/health"
        || path.starts_with("/static")
        || path.starts_with("/scout")
    {
        return next.run(request).await;
    }

    // CSRF保護: 書き込み系リクエストに対してOrigin/Referer検証
    if let Err(msg) = check_csrf(&request) {
        return (
            axum::http::StatusCode::FORBIDDEN,
            format!("Forbidden: {}", msg),
        )
            .into_response();
    }

    require_auth(session, request, next).await
}

/// 管理者専用ミドルウェア (require_auth 配下で動作)。
/// Cookie セッションの account_id を accounts.role と照合。
/// 記録対象にする「意味のある操作」の対応表 (2026-08-10)。
///
/// ユーザー決定 (2026-08-10): 全リクエストではなく、タブ切替・検索実行・
/// レポート生成・CSV取込といった意味のある操作だけを記録する。
/// 打鍵ごとに走るタイプアヘッド (`/api/company/search`) や、チャート再描画用の
/// 細かい API は意図的に対象外 (書き込み量が跳ね上がるため)。
///
/// Returns: `(event_type, target_type)`
fn meaningful_activity(
    method: &axum::http::Method,
    path: &str,
) -> Option<(&'static str, &'static str)> {
    if method != axum::http::Method::GET {
        return None;
    }
    if path.starts_with("/tab/") {
        return Some(("view_tab", "tab"));
    }
    // 2026-09-30 (React 移行 W2): React 画面 `/app/{screen}` も記録する。旧 URL (`/tab/*`) と
    // 新 URL の利用件数を同じ物差しで比べるため、event_type は同じ `view_tab` にし、
    // どちらを見たかは target_id (path) で区別する。
    if path.starts_with("/app/") {
        return Some(("view_tab", "tab"));
    }
    // HubSpot レコードの閲覧記録 (誰がどのレコードを見たか = 個人情報の閲覧記録)。
    // path は id 込みでそのまま記録される。成功応答だけ記録 (下の activity_log_mw)。
    // 記録は fire-and-forget のため記録漏れはありうる。
    if let Some(rest) = path.strip_prefix("/api/crm/") {
        let mut it = rest.split('/');
        if let (Some(kind), Some(id), None) = (it.next(), it.next(), it.next()) {
            if !id.is_empty() {
                match kind {
                    "contacts" => return Some(("crm_view_contact", "hubspot_contact")),
                    "companies" => return Some(("crm_view_company", "hubspot_company")),
                    "deals" => return Some(("crm_view_deal", "hubspot_deal")),
                    _ => {}
                }
            }
        }
    }
    match path {
        "/api/keywords" => Some(("keyword_search", "keyword")),
        "/api/url-visibility-check" => Some(("visibility_check", "url")),
        "/api/keyword-seed-compare" => Some(("keyword_seed_compare", "url")),
        "/api/serp" => Some(("serp_search", "keyword")),
        "/report/survey" => Some(("view_survey_report", "report")),
        "/report/integrated" => Some(("view_integrated_report", "report")),
        "/api/survey/integrate" => Some(("compare_public_jobs", "survey")),
        _ => None,
    }
}

/// 意味のある操作を activity_logs に記録するミドルウェア (2026-08-10)。
///
/// 記録は fire-and-forget (`audit::record_event` が spawn_blocking で detach)。
/// 成功応答のときだけ記録するので、認証エラーや 404 は数に入らない。
async fn activity_log_mw(
    session: Session,
    State(state): State<Arc<AppState>>,
    request: axum::extract::Request,
    next: middleware::Next,
) -> axum::response::Response {
    let hit = meaningful_activity(request.method(), request.uri().path())
        .map(|(ev, tt)| (ev, tt, request.uri().path().to_string()));
    let response = next.run(request).await;
    if let Some((event_type, target_type, path)) = hit {
        if response.status().is_success() {
            audit::record_event(&state.audit, &session, event_type, target_type, &path, "").await;
        }
    }
    response
}

async fn require_admin_mw(
    session: Session,
    State(state): State<Arc<AppState>>,
    request: axum::extract::Request,
    next: middleware::Next,
) -> axum::response::Response {
    let Some(audit) = &state.audit else {
        return (
            axum::http::StatusCode::FORBIDDEN,
            "管理者権限が必要です (監査DB未接続)",
        )
            .into_response();
    };
    let account_id: Option<String> = session.get(SESSION_ACCOUNT_ID_KEY).await.unwrap_or(None);
    let Some(account_id) = account_id else {
        return (axum::http::StatusCode::FORBIDDEN, "管理者権限が必要です").into_response();
    };
    // AUDIT E P0-1: spawn_blocking で worker thread 解放
    let audit_clone = audit.clone();
    let aid_clone = account_id.clone();
    let is_admin = match tokio::task::spawn_blocking(move || {
        audit::dao::find_account_by_id(audit_clone.turso(), &aid_clone)
            .map(|a| a.role == "admin")
            .unwrap_or(false)
    })
    .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("require_admin_mw spawn_blocking join failed: {e}");
            false
        }
    };
    if is_admin {
        next.run(request).await
    } else {
        (axum::http::StatusCode::FORBIDDEN, "管理者権限が必要です").into_response()
    }
}

// --- ログイン ---

#[derive(serde::Deserialize)]
struct LoginForm {
    email: String,
    password: String,
}

async fn login_page(State(state): State<Arc<AppState>>) -> Html<String> {
    render_login(&state, None)
}

async fn login_submit(
    State(state): State<Arc<AppState>>,
    session: Session,
    req: axum::extract::Request,
) -> impl IntoResponse {
    let client_ip = request_client_ip(&req);
    let req_ua = request_user_agent(&req);

    let Form(form) = match axum::extract::Form::<LoginForm>::from_request(req, &()).await {
        Ok(f) => f,
        Err(_) => {
            return render_login_pw(&state, Some("無効なリクエストです".to_string()))
                .into_response();
        }
    };

    if !state.rate_limiter.is_allowed(&client_ip) {
        return render_login_pw(
            &state,
            Some("ログイン試行回数超過。しばらく待ってください。".to_string()),
        )
        .into_response();
    }

    // パスワードのログインは、保守用のアドレス (AUTH_PASSWORD_LOGIN_EMAILS) と
    // 専用のハッシュ (AUTH_MAINTENANCE_PASSWORD_HASH) の組だけ。
    // 例外でないアドレスも同じ照合を空打ちして、文言と応答時間で見分けられないようにする。
    let email_norm = form.email.trim().to_lowercase();
    let listed = state
        .config
        .password_login_emails
        .iter()
        .any(|e| *e == email_norm);
    let password_ok = verify_maintenance_password(&form.password, &state.config.auth_password_hash);
    if !(listed && password_ok) {
        tracing::warn!(
            "LOGIN_FAILED: email={}, ip={}, reason={}",
            email_norm,
            client_ip,
            if listed {
                "wrong_password"
            } else {
                "password_login_not_allowed"
            },
        );
        state.rate_limiter.record_failure(&client_ip);
        record_failed_login(
            &state,
            &email_norm,
            &client_ip,
            &req_ua,
            auth::LOGIN_METHOD_PASSWORD,
            if listed {
                "wrong_password"
            } else {
                "password_login_not_allowed"
            },
        )
        .await;
        return render_login_pw(
            &state,
            Some(
                "メールアドレスかパスワードが違います。社員の方は Google でログインしてください。"
                    .to_string(),
            ),
        )
        .into_response();
    }
    let login_method = auth::LOGIN_METHOD_PASSWORD_INTERNAL;

    // 無効化されたアカウント (accounts.disabled_at に値あり) はパスワードが合っていても拒否
    if account_is_disabled_fresh(&state, &email_norm).await {
        tracing::warn!("LOGIN_REJECTED_DISABLED: email={}", form.email);
        record_failed_login(
            &state,
            &email_norm,
            &client_ip,
            &req_ua,
            login_method,
            "account_disabled",
        )
        .await;
        return (
            axum::http::StatusCode::FORBIDDEN,
            render_login_pw(
                &state,
                Some(
                    "このアカウントは無効化されています。管理者にお問い合わせください。"
                        .to_string(),
                ),
            ),
        )
            .into_response();
    }

    state.rate_limiter.record_success(&client_ip);
    tracing::info!(
        "LOGIN_SUCCESS: email={}, ip={}, user_agent={}, method={}",
        email_norm,
        client_ip,
        req_ua,
        login_method,
    );
    complete_login(
        &state,
        &session,
        &email_norm,
        login_method,
        &client_ip,
        &req_ua,
    )
    .await;

    Redirect::to("/").into_response()
}

/// 保守用パスワードの照合。ハッシュが未設定でも bcrypt の計算を 1 回行い、応答時間を揃える。
fn verify_maintenance_password(input: &str, hash: &str) -> bool {
    // 照合先が無いときの空打ち用。乱数から作った誰も知らない値のハッシュで、照合の結果は必ず捨てる。
    const DUMMY_HASH: &str = "$2y$10$L6nWFxOh6BbGudAHSyH3h.Xtim52cE4.BXHjDhpe8kS90zM5mOqC6";
    if hash.is_empty() {
        let _ = bcrypt::verify(input, DUMMY_HASH);
        false
    } else {
        bcrypt::verify(input, hash).unwrap_or(false)
    }
}

/// ログイン要求の送信元 IP (X-Forwarded-For の先頭、無ければ接続元)
pub(crate) fn request_client_ip(req: &axum::extract::Request) -> String {
    let socket_ip = req
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|ci| ci.0.ip().to_string());
    req.headers()
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(|s| s.trim().to_string())
        .or(socket_ip)
        .unwrap_or_else(|| "unknown".to_string())
}

pub(crate) fn request_user_agent(req: &axum::extract::Request) -> String {
    req.headers()
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("unknown")
        .to_string()
}

/// ログイン失敗を監査 DB の login_sessions に残す (監査無効なら何もしない)。
/// 失敗しても本番動作に影響させない。
pub(crate) async fn record_failed_login(
    state: &AppState,
    email: &str,
    client_ip: &str,
    ua: &str,
    login_method: &str,
    reason: &str,
) {
    let Some(audit) = &state.audit else { return };
    let ip_hash = audit.hash_ip(client_ip);
    // AUDIT E P0-1: spawn_blocking で worker thread 解放
    let audit_clone = audit.clone();
    let email = email.to_string();
    let ua = ua.to_string();
    let method = login_method.to_string();
    let reason = reason.to_string();
    match tokio::task::spawn_blocking(move || {
        audit::log_failed_login(&audit_clone, &email, &ip_hash, &ua, &method, &reason)
    })
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::warn!("log_failed_login failed: {e}"),
        Err(e) => tracing::warn!("log_failed_login spawn_blocking join failed: {e}"),
    }
}

/// `accounts.disabled_at` が入っているアカウントか。
///
/// 監査 DB 未接続、または照会に失敗したときは false (ログインを止めない)。
/// 監査 DB の障害で全員がログインできなくなるのを避けるための選択で、
/// その間は無効化も効かない。
///
/// 照会できた結果はプロセス内で 5 分覚え、その間は監査 DB を読まない (2026-11-16 ユーザー決定。
/// 無効にした人が最大 5 分使える)。失敗は覚えない。ログインの瞬間は [`account_is_disabled_fresh`]。
pub(crate) async fn account_is_disabled(state: &AppState, email: &str) -> bool {
    let Some(audit) = &state.audit else {
        return false;
    };
    if let Some(disabled) = audit.disabled_cache().get(email, std::time::Instant::now()) {
        return disabled;
    }
    account_is_disabled_fresh(state, email).await
}

/// [`account_is_disabled`] と同じだが、覚えた値を使わず必ず監査 DB に照会する。
///
/// ログインの瞬間 (パスワード・Google) と、Gmail などの長く使える許可を保存する瞬間に使う。
/// ログインは 24 時間のセッションを作るので、その瞬間は最新の値で決める (ログイン 1 回につき SELECT 1 回で、数は少ない)。
/// 照会できた結果は覚え直す (このあとの要求はその値を使う)。
pub(crate) async fn account_is_disabled_fresh(state: &AppState, email: &str) -> bool {
    let Some(audit) = &state.audit else {
        return false;
    };
    let audit_clone = audit.clone();
    let email_owned = email.to_string();
    match tokio::task::spawn_blocking(move || {
        audit::dao::is_email_disabled(audit_clone.turso(), &email_owned)
    })
    .await
    {
        Ok(Ok(disabled)) => {
            audit
                .disabled_cache()
                .put(email, std::time::Instant::now(), disabled);
            disabled
        }
        Ok(Err(e)) => {
            tracing::warn!("is_email_disabled failed (ログインは止めない): {e}");
            false
        }
        Err(e) => {
            tracing::warn!("is_email_disabled spawn_blocking join failed: {e}");
            false
        }
    }
}

/// 認証に通ったあとのセッション確立 (パスワード・OIDC 共通)。
///
/// session fixation 対策の `cycle_id()` → user_email / login_method / 絞り込み初期値 →
/// 監査 (アカウント自動登録 + login_session + 'login' イベント)。
pub(crate) async fn complete_login(
    state: &AppState,
    session: &Session,
    email: &str,
    login_method: &str,
    client_ip: &str,
    ua: &str,
) {
    // 2026-05-22 セキュリティ修正 (Agent A3 M1): session fixation 対策。
    // login 成功後に session id を再発行する。pre-login で attacker が取得した
    // session id を victim ログイン後も使い回せる脆弱性を防ぐ。
    let _ = session
        .remove::<String>(auth::login_cookie::EXTERNAL_EXPIRY_KEY)
        .await;
    let _ = session
        .remove::<bool>(auth::login_cookie::COOKIE_ISSUED_KEY)
        .await;
    let _ = session.remove::<String>(SESSION_LOGIN_SESSION_ID_KEY).await;
    let _ = session.remove::<String>(SESSION_ACCOUNT_ID_KEY).await;
    let _ = session.cycle_id().await;
    let _ = session.insert(SESSION_USER_KEY, email).await;
    let _ = session
        .insert(auth::SESSION_LOGIN_METHOD_KEY, login_method)
        .await;
    // デフォルト産業: 空（全産業）
    let _ = session.insert(SESSION_JOB_TYPE_KEY, "").await;
    let _ = session.insert(SESSION_PREFECTURE_KEY, "").await;
    let _ = session.insert(SESSION_MUNICIPALITY_KEY, "").await;

    // 監査: アカウント自動登録 + login_session 作成 + 'login' イベント記録
    // 失敗しても本番動作に影響させないため _ で ignore する
    // AUDIT E P0-1: 同期 DAO 群を spawn_blocking に閉じ込めて worker thread を解放
    // セマンティクス保持のため session.insert(..).await を挟む箇所は 2 つに分割
    if let Some(audit) = &state.audit {
        let ip_hash = audit.hash_ip(client_ip);

        // 1) upsert_account + insert_login_session (依存連鎖) を 1 spawn_blocking でまとめる
        let audit_clone = audit.clone();
        let email = email.to_string();
        let admin_emails = state.config.admin_emails.clone();
        let ua = ua.to_string();
        let method = login_method.to_string();
        let upsert_res = tokio::task::spawn_blocking(move || {
            match audit::upsert_account(&audit_clone, &email, &admin_emails) {
                Ok(account_id) => {
                    let session_id_str = audit::insert_login_session(
                        &audit_clone,
                        &account_id,
                        &ip_hash,
                        &ua,
                        &method,
                    )
                    .unwrap_or_default();
                    Ok((account_id, session_id_str))
                }
                Err(e) => Err(e),
            }
        })
        .await;

        match upsert_res {
            Ok(Ok((account_id, session_id_str))) => {
                let _ = session.insert(SESSION_ACCOUNT_ID_KEY, &account_id).await;
                if !session_id_str.is_empty() {
                    let _ = session
                        .insert(SESSION_LOGIN_SESSION_ID_KEY, &session_id_str)
                        .await;
                    // 2) 'login' イベント INSERT を spawn_blocking でラップ
                    let audit_clone2 = audit.clone();
                    let aid_owned = account_id.clone();
                    let sid_owned = session_id_str.clone();
                    if let Err(e) = tokio::task::spawn_blocking(move || {
                        audit::insert_activity(
                            &audit_clone2,
                            &aid_owned,
                            &sid_owned,
                            "login",
                            "",
                            "",
                            "",
                        );
                    })
                    .await
                    {
                        tracing::warn!("login insert_activity spawn_blocking join failed: {e}");
                    }
                }
            }
            Ok(Err(e)) => tracing::warn!("audit upsert_account failed: {e}"),
            Err(e) => tracing::warn!("audit upsert spawn_blocking join failed: {e}"),
        }
    }
}

async fn logout(State(state): State<Arc<AppState>>, session: Session) -> axum::response::Response {
    // 暗号化 Cookie がある場合は、失効の保存までログアウトを完了させない。
    let durable_login = session
        .get::<bool>(auth::login_cookie::COOKIE_ISSUED_KEY)
        .await
        .unwrap_or(None)
        == Some(true);
    // 監査: ログイン履歴の ended_at を埋める + 'logout' イベント記録
    if let Some(audit) = &state.audit {
        let account_id: Option<String> = session.get(SESSION_ACCOUNT_ID_KEY).await.unwrap_or(None);
        let login_session_id: Option<String> = session
            .get(SESSION_LOGIN_SESSION_ID_KEY)
            .await
            .unwrap_or(None);
        if let Some(sid) = login_session_id {
            // AUDIT E P0-1: mark_session_ended + insert_activity を 1 spawn_blocking に集約
            let audit_clone = audit.clone();
            let sid_owned = sid.clone();
            let aid_owned = account_id.clone();
            let ended = tokio::task::spawn_blocking(move || {
                audit::dao::mark_session_ended(&audit_clone, &sid_owned)?;
                if let Some(ref aid) = aid_owned {
                    audit::insert_activity(&audit_clone, aid, &sid_owned, "logout", "", "", "");
                }
                Ok::<(), String>(())
            })
            .await;
            if !matches!(ended, Ok(Ok(()))) {
                tracing::warn!("ログアウト履歴の保存に失敗しました");
                if durable_login {
                    return auth::login_cookie::unavailable();
                }
            }
        }
    }
    session.flush().await.ok();
    Redirect::to("/login").into_response()
}

// --- ダッシュボード ---

async fn dashboard_page(State(state): State<Arc<AppState>>, session: Session) -> impl IntoResponse {
    let user_email: String = session
        .get(SESSION_USER_KEY)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| "unknown".to_string());

    // current_job_type は産業ツリードロップダウン移行により不要（JS側で動的ロード）

    // 複数選択フィルタ（JSON配列文字列）
    let selected_job_types_json: String = session
        .get::<String>(SESSION_JOB_TYPES_KEY)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| "[]".to_string());
    let selected_industry_raws_json: String = session
        .get::<String>(SESSION_INDUSTRY_RAWS_KEY)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| "[]".to_string());

    let current_prefecture: String = session
        .get(SESSION_PREFECTURE_KEY)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();

    let current_municipality: String = session
        .get(SESSION_MUNICIPALITY_KEY)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();

    // 都道府県オプション（PREFECTURE_ORDER定数から、DBクエリ不要）
    let pref_options: String = PREFECTURE_ORDER
        .iter()
        .map(|&p| {
            let selected = if p == current_prefecture {
                " selected"
            } else {
                ""
            };
            format!(r#"<option value="{p}"{selected}>{p}</option>"#)
        })
        .collect::<Vec<_>>()
        .join("\n");

    // 市区町村オプション(都道府県選択時のみ)
    // 2026-05-22 セキュリティ修正 (Agent A3 M3): m (DB 由来文字列) を
    // escape_html 経由で出力。DB 改変経路の場合の stored XSS 防止。
    let muni_options = if !current_prefecture.is_empty() {
        let muni_list = fetch_municipality_list(&state, &current_prefecture).await;
        muni_list
            .iter()
            .map(|m| {
                let selected = if *m == current_municipality {
                    " selected"
                } else {
                    ""
                };
                let safe = crate::handlers::helpers::escape_html(m);
                format!(r#"<option value="{safe}"{selected}>{safe}</option>"#)
            })
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        String::new()
    };

    // 読み込みを止めている (HELLOWORK_DB_ENABLED 未設定) ときは接続エラーではないので出さない
    let db_warning = if state.hw_db.is_none() && state.config.hellowork_db_enabled {
        r#"<div id="db-warning" class="bg-red-900/80 border border-red-600 text-red-200 px-4 py-3 text-sm flex items-center gap-2">
            <span class="text-lg">⚠️</span>
            <div>
                <strong>データベース接続エラー:</strong> hellowork.db に接続できません。
                <a href="/api/status" target="_blank" class="underline text-red-300 hover:text-white ml-2">詳細ステータス →</a>
            </div>
        </div>"#
            .to_string()
    } else {
        String::new()
    };

    // 2026-05-22 セキュリティ修正 (Agent A3 M2): user_email を escape_html 通過。
    // session 由来だが email validation が緩い経路で stored XSS のリスク。
    let user_email_safe = crate::handlers::helpers::escape_html(&user_email);
    // 2026-09-30: ナビは handlers::nav の定義 (NAV_DEFS) から組み立てる。React シェルの
    // /api/nav も同じ定義を返す。キーワード需要 (Google Ads 資格情報がある環境のみ) と
    // 求人票作成 (Gemini キーがある環境のみ) の出し分けは NavFeatures::from_env() が行う。
    // 非表示タブは定義の hidden で隠し、hidden を外せば旧新両方のナビに戻る。
    // CRM は利用者の認可 (/api/crm/* と同じ rbac) で決まるので、/api/nav と同じ関数でフラグを作る。
    let nav_features = handlers::nav::features_for_session(&session, &state).await;
    let nav_items = handlers::nav::nav_items(handlers::nav::NAV_DEFS, &nav_features);
    let legacy_nav = handlers::nav::render_legacy_nav(&nav_items);
    // 2026-08-10: 「履歴」(自分の操作履歴だけが見える画面) はヘッダーから外し、
    // 管理者にだけ「管理」リンクを出す。他ユーザーを含む利用状況は /admin/usage で見る。
    // 管理者判定は handlers::nav::is_admin_user (/api/nav と共通)。
    let admin_link = handlers::nav::render_legacy_admin_link(
        handlers::nav::is_admin_user(&state, &user_email).await,
    );

    let html = include_str!("../templates/dashboard_inline.html")
        .replace("{{ASSET_V}}", asset_version())
        .replace("{{NAV_TOP_ITEMS}}", &legacy_nav.top)
        .replace("{{NAV_EXPLORE_ITEMS}}", &legacy_nav.explore)
        .replace("{{ADMIN_LINK}}", &admin_link)
        .replace("{{PREF_OPTIONS}}", &pref_options)
        .replace("{{MUNI_OPTIONS}}", &muni_options)
        .replace("{{SELECTED_JOB_TYPES_JSON}}", &selected_job_types_json)
        .replace(
            "{{SELECTED_INDUSTRY_RAWS_JSON}}",
            &selected_industry_raws_json,
        )
        .replace("{{USER_EMAIL}}", &user_email_safe)
        .replace("{{TURSO_WARNING}}", &db_warning);

    Html(html)
}

// --- セッション更新API ---

#[derive(serde::Deserialize)]
struct SetJobTypeForm {
    job_type: String,
}

async fn set_job_type(
    State(_state): State<Arc<AppState>>,
    session: Session,
    Form(form): Form<SetJobTypeForm>,
) -> impl IntoResponse {
    let _ = session.insert(SESSION_JOB_TYPE_KEY, &form.job_type).await;
    // キャッシュキーにフィルタ条件が含まれるため、フィルタ変更時は
    // 自動的にキャッシュミスとなる。古いエントリはTTLで自然失効。
    // cache.clear() は他ユーザーのキャッシュまで破棄してしまうため削除。
    Html("OK".to_string())
}

#[derive(serde::Deserialize)]
struct SetIndustryFilterForm {
    #[serde(default)]
    job_types: String,
    #[serde(default)]
    industry_raws: String,
}

async fn set_industry_filter(
    State(_state): State<Arc<AppState>>,
    session: Session,
    Form(form): Form<SetIndustryFilterForm>,
) -> impl IntoResponse {
    // カンマ区切り → JSON配列に変換してセッション保存
    let jt_list: Vec<String> = form
        .job_types
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let ir_list: Vec<String> = form
        .industry_raws
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let jt_json = serde_json::to_string(&jt_list).unwrap_or_else(|_| "[]".to_string());
    let ir_json = serde_json::to_string(&ir_list).unwrap_or_else(|_| "[]".to_string());

    let _ = session.insert(SESSION_JOB_TYPES_KEY, &jt_json).await;
    let _ = session.insert(SESSION_INDUSTRY_RAWS_KEY, &ir_json).await;
    // 旧キーをクリア（後方互換のフォールバック用）
    let _ = session.insert(SESSION_JOB_TYPE_KEY, "").await;
    Html("OK".to_string())
}

#[derive(serde::Deserialize)]
struct SetPrefectureForm {
    prefecture: String,
}

async fn set_prefecture(
    State(_state): State<Arc<AppState>>,
    session: Session,
    Form(form): Form<SetPrefectureForm>,
) -> impl IntoResponse {
    let _ = session
        .insert(SESSION_PREFECTURE_KEY, &form.prefecture)
        .await;
    // 都道府県変更時、市区町村をリセット（job_typeはリセットしない）
    let _ = session.insert(SESSION_MUNICIPALITY_KEY, "").await;
    Html("OK".to_string())
}

#[derive(serde::Deserialize)]
struct SetMunicipalityForm {
    municipality: String,
}

async fn set_municipality(
    State(_state): State<Arc<AppState>>,
    session: Session,
    Form(form): Form<SetMunicipalityForm>,
) -> impl IntoResponse {
    let _ = session
        .insert(SESSION_MUNICIPALITY_KEY, &form.municipality)
        .await;
    Html("OK".to_string())
}

// --- ヘルパー ---

/// 市区町村一覧取得（job_typeフィルタなし）
async fn fetch_municipality_list(state: &AppState, pref: &str) -> Vec<String> {
    let db = match &state.hw_db {
        Some(db) => db.clone(),
        None => return Vec::new(),
    };
    let pref_owned = pref.to_string();
    tokio::task::spawn_blocking(move || {
        if let Ok(rows) = db.query(
            "SELECT DISTINCT municipality FROM postings WHERE prefecture = ?1 AND municipality IS NOT NULL AND municipality != '' ORDER BY municipality",
            &[&pref_owned as &dyn rusqlite::types::ToSql],
        ) {
            rows.iter()
                .filter_map(|r| r.get("municipality").and_then(|v| v.as_str()).map(|s| s.to_string()))
                .collect()
        } else {
            Vec::new()
        }
    }).await.unwrap_or_default()
}

/// ヘルスチェック（DB接続+キャッシュ状態をJSON返却）
/// /health endpoint
///
/// SQLite 接続に加え、Turso 系 (external / SalesNow / Audit) の到達性を
/// `SELECT 1` でチェックする。MEMORY `feedback_silent_fallback_audit` に従い、
/// 各 DB の状態を明示的にフィールド化する (silent fallback 禁止)。
///
/// status 判定:
/// - "unhealthy": HW SQLite 未接続 (この場合のみ Render の auto-restart を期待)
/// - "degraded" : SQLite OK だが Turso 系で 1 つ以上失敗 (設定済かつ ping 失敗)
/// - "healthy"  : SQLite OK かつ 設定済の全 Turso DB が ping 成功
///
/// HTTP は常に 200 を返す。これは Render の healthCheckPath が 200 のみで
/// 判定するため、外部 DB 障害で worker 全体を auto-restart させない方針
/// (J-P0-B 改善)。Render 側で degraded を検知したい場合は body の status を
/// 監視する別レイヤ (UptimeRobot 等) を併用する。
async fn health_check(
    State(state): State<Arc<AppState>>,
) -> axum::response::Json<serde_json::Value> {
    let db_ok = state.hw_db.is_some();
    let db_rows = if let Some(db) = &state.hw_db {
        let db = db.clone();
        tokio::task::spawn_blocking(move || {
            db.query_scalar::<i64>("SELECT COUNT(*) FROM postings", &[])
                .unwrap_or(-1)
        })
        .await
        .unwrap_or(-1)
    } else {
        -1
    };

    // Turso 系の到達性チェック。各 DB は Option (未設定なら None)。
    // 状態は 3 値: "ok" / "error" / "not_configured" (silent fallback 禁止)
    let turso_external_status = ping_turso_optional(state.turso_db.as_ref()).await;
    let salesnow_status = ping_turso_optional(state.salesnow_db.as_ref()).await;
    let audit_status = match &state.audit {
        Some(audit) => {
            let turso = audit.turso().clone();
            tokio::task::spawn_blocking(move || match turso.query("SELECT 1", &[]) {
                Ok(_) => "ok",
                Err(_) => "error",
            })
            .await
            .unwrap_or("error")
        }
        None => "not_configured",
    };

    // 設定済の DB のうち 1 つでも "error" があれば degraded
    let externals_ok = [turso_external_status, salesnow_status, audit_status]
        .iter()
        .all(|s| *s != "error");

    // 読み込みを止めているときは DB 無しでも unhealthy にしない
    let status = if !db_ok && state.config.hellowork_db_enabled {
        "unhealthy"
    } else if externals_ok {
        "healthy"
    } else {
        "degraded"
    };

    // 2026-08-04: デプロイ監視用にコミットSHAを載せる。画像に書いてある番号 (`app_commit`)。
    // 手元や、番号の無い画像では "unknown"。
    // push→デプロイ完了の検証を「/health の commit が一致するまで待つ」で
    // 自動化できるようにする (認証不要の既存公開エンドポイントのため追加リスクなし)。
    axum::response::Json(serde_json::json!({
        "status": status,
        "commit": app_commit::label(),
        "db_connected": db_ok,
        "db_enabled": state.config.hellowork_db_enabled,
        "db_rows": db_rows,
        "cache_entries": state.cache.len(),
        "turso_external": turso_external_status,
        "salesnow": salesnow_status,
        "audit": audit_status,
        // 夜だけ別の機械で動かすコンサルKPI の夜の更新が、アプリと版・書き先が合っているかを見る値
        "consulting_sync": crate::consulting_sync::nightly::health_fields(),
    }))
}

/// Turso DB を `SELECT 1` で軽量 ping。未設定なら "not_configured" を返す。
async fn ping_turso_optional(db: Option<&db::turso_http::TursoDb>) -> &'static str {
    let Some(db) = db else {
        return "not_configured";
    };
    let db = db.clone();
    tokio::task::spawn_blocking(move || match db.query("SELECT 1", &[]) {
        Ok(_) => "ok",
        Err(_) => "error",
    })
    .await
    .unwrap_or("error")
}

/// ステータスAPI
async fn api_status(State(state): State<Arc<AppState>>) -> axum::response::Json<serde_json::Value> {
    let db_ok = state.hw_db.is_some();
    let db_count = if let Some(db) = &state.hw_db {
        let db = db.clone();
        tokio::task::spawn_blocking(move || {
            db.query_scalar::<i64>("SELECT COUNT(*) FROM postings", &[])
                .unwrap_or(0)
        })
        .await
        .unwrap_or(0)
    } else {
        0
    };

    axum::response::Json(serde_json::json!({
        "hellowork_db_loaded": db_ok,
        "hellowork_db_rows": db_count,
        "status": if db_ok { "healthy" } else { "degraded" }
    }))
}

/// 静的ファイル URL に付けるバージョン文字列 (2026-08-11)。
///
/// `/static` は `Cache-Control: immutable` で配信しているため、URL が変わらない限り
/// ブラウザは更新を取りに来ない。デプロイごとに変わる値をクエリに付けて破棄させる。
///
/// - 本番: 動いている版 (`app_commit`) の先頭 12 文字（デプロイ単位で変わる）
/// - ローカル (版が分からないとき): プロセス起動時刻の秒（再起動すれば変わるので開発中も詰まらない）
pub fn asset_version() -> &'static str {
    static V: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    V.get_or_init(|| match app_commit::get() {
        Some(sha) => sha.chars().take(12).collect(),
        None => std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs().to_string())
            .unwrap_or_else(|_| "dev".to_string()),
    })
}

/// ログイン画面をステータス付きで返す (OIDC の失敗や無効化アカウントの拒否用)
pub(crate) fn render_login_status(
    state: &AppState,
    status: axum::http::StatusCode,
    message: &str,
) -> axum::response::Response {
    (status, render_login(state, Some(message.to_string()))).into_response()
}

fn render_login(state: &AppState, error_message: Option<String>) -> Html<String> {
    render_login_inner(state, error_message, false)
}

/// パスワード側の失敗を出すとき。保守用の欄を開いたままにする。
fn render_login_pw(state: &AppState, error_message: Option<String>) -> Html<String> {
    render_login_inner(state, error_message, true)
}

fn render_login_inner(
    state: &AppState,
    error_message: Option<String>,
    password_error: bool,
) -> Html<String> {
    let domains = state
        .config
        .allowed_domains
        .iter()
        .map(|d| format!("@{d}"))
        .collect::<Vec<_>>()
        .join(", ");

    let error_html = error_message
        .map(|msg| {
            format!(
                r#"<div class="bg-red-900/50 border border-red-700 text-red-300 px-4 py-3 rounded-lg mb-4 text-sm">{msg}</div>"#
            )
        })
        .unwrap_or_default();

    // Google ログインのボタンは OIDC が設定されているときだけ出す。
    // 開始は GET リンク (form POST → 302 だと CSP form-action 'self' で止まりうるため)
    let google_html = match &state.google_oidc {
        Some(oidc) => format!(
            r#"<a href="{login}" id="google-login"
            class="flex w-full items-center justify-center bg-blue-600 hover:bg-blue-700 text-white font-medium
                   py-2.5 rounded-lg transition duration-200">
            Google アカウント (@{domain}) でログイン
        </a>
        <div class="flex items-center gap-3 mt-6 mb-6 text-slate-500 text-xs">
            <div class="flex-1 border-t border-slate-700"></div>または<div class="flex-1 border-t border-slate-700"></div>
        </div>"#,
            login = auth::google_oidc::LOGIN_PATH,
            domain = handlers::helpers::escape_html(&oidc.config().hosted_domain),
        ),
        None => String::new(),
    };

    // パスワード欄は保守用。Google ログインがあれば畳んでおき、無ければ開いておく。
    // パスワード側の失敗の直後だけ開いておく。
    let password_open = if state.google_oidc.is_none() || password_error {
        " open"
    } else {
        ""
    };

    // 2026-08-10: ログイン前の取扱説明書表示を廃止したため build_guide_html() は
    // 呼ばない（/tab/guide 側では引き続き使用）。
    let html = include_str!("../templates/login_inline.html")
        .replace("{{ASSET_V}}", asset_version())
        .replace("{{ERROR_HTML}}", &error_html)
        .replace("{{GOOGLE_LOGIN_HTML}}", &google_html)
        .replace("{{PASSWORD_OPEN}}", password_open)
        .replace("{{DOMAINS}}", &domains);

    Html(html)
}

// --- ファイル解凍 ---

/// data/geojson_gz/*.json.gz → static/geojson/*.json に解凍
pub fn decompress_geojson_if_needed() {
    use std::path::Path;

    let gz_dir = Path::new("data/geojson_gz");
    let out_dir = Path::new("static/geojson");

    if !gz_dir.exists() {
        tracing::info!("No geojson_gz directory found, skipping GeoJSON decompression");
        return;
    }

    let _ = std::fs::create_dir_all(out_dir);

    let entries = match std::fs::read_dir(gz_dir) {
        Ok(e) => e,
        Err(e) => {
            tracing::warn!("Cannot read geojson_gz dir: {e}");
            return;
        }
    };

    let mut count = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let fname = match path.file_name().and_then(|n| n.to_str()) {
            Some(n) if n.ends_with(".json.gz") => n.to_string(),
            _ => continue,
        };
        let json_name = fname.trim_end_matches(".gz");
        let out_path = out_dir.join(json_name);

        if out_path.exists() {
            continue;
        }

        decompress_gz_file(
            path.to_str().unwrap_or_default(),
            out_path.to_str().unwrap_or_default(),
        );
        count += 1;
    }
    if count > 0 {
        tracing::info!("Decompressed {count} GeoJSON files");
    }
}

/// gzip圧縮DBファイルを解凍
/// 実体が無ければ gz から作る。あるときは触らない。
///
/// # なぜ [`decompress_db_if_needed`] と分けるのか
/// あちらは「gz があれば毎回作り直す」作りで、デプロイのたびに新しい gz を
/// 確実に反映させるためにそうなっている。実体を **削除してから** 展開するので、
/// 別のスレッドがその DB を開いている最中に呼ぶと壊れる。
///
/// # なぜ一時ファイルに書いて改名するのか
/// テストは複数スレッド、かつ複数のテストバイナリ（別プロセス）で同時に走る。
/// 展開先へ直接書くと、書きかけのファイルが「もう在る」と見えてしまい、
/// 別のスレッドがそれを開いて壊れた DB を読む。実際、DB を消した状態から
/// 繰り返し走らせると 6 回に 1 回、10 件が同時に落ちた。
/// 一時ファイルに書き切ってから改名すれば、他から見えるのは完成品だけになる。
/// ミューテックスは同じプロセス内の重複展開を省くためのもので、
/// プロセスをまたぐ安全性は改名が担保する。
pub fn ensure_db_from_gz(db_path: &str) {
    use flate2::read::GzDecoder;
    use std::fs::File;
    use std::io::{Read, Write};
    use std::path::Path;
    use std::sync::Mutex;

    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());

    if Path::new(db_path).exists() {
        return;
    }
    let gz_path = format!("{db_path}.gz");
    if !Path::new(&gz_path).exists() {
        tracing::error!("{gz_path} がありません");
        return;
    }
    // 同じ場所に置く（別ドライブだと改名が失敗する）。プロセスごとに名前を変える
    let tmp = format!("{db_path}.tmp{}", std::process::id());
    let res = (|| -> std::io::Result<()> {
        let mut decoder = GzDecoder::new(File::open(&gz_path)?);
        let mut out = File::create(&tmp)?;
        let mut buf = vec![0u8; 1024 * 1024];
        loop {
            let n = decoder.read(&mut buf)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
        }
        out.flush()?;
        drop(out);
        // 先に別プロセスが置いていれば、こちらは捨てる
        if Path::new(db_path).exists() {
            let _ = std::fs::remove_file(&tmp);
            return Ok(());
        }
        std::fs::rename(&tmp, db_path)
    })();
    if let Err(e) = res {
        tracing::error!("{gz_path} を展開できませんでした: {e}");
        let _ = std::fs::remove_file(&tmp);
    }
}

pub fn decompress_db_if_needed(db_path: &str) {
    use flate2::read::GzDecoder;
    use std::fs::File;
    use std::io::{self, Read, Write};
    use std::path::Path;

    let db_file = Path::new(db_path);
    let gz_path = format!("{}.gz", db_path);
    let gz_file = Path::new(&gz_path);

    // gzが存在する場合は常にgzから再解凍（DB更新を確実に反映）
    if db_file.exists() && gz_file.exists() {
        tracing::info!("Both {db_path} and {gz_path} exist, removing old DB to re-decompress");
        let _ = std::fs::remove_file(db_path);
    }

    if db_file.exists() {
        return;
    }

    if !gz_file.exists() {
        tracing::info!("No gzip DB found at {gz_path}, skipping decompression");
        return;
    }

    tracing::info!("Decompressing {gz_path} -> {db_path}...");

    match (|| -> io::Result<u64> {
        let f = File::open(&gz_path)?;
        let mut decoder = GzDecoder::new(f);
        let mut out = File::create(db_path)?;
        let mut buf = vec![0u8; 1024 * 1024];
        let mut total: u64 = 0;
        loop {
            let n = decoder.read(&mut buf)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
            total += n as u64;
        }
        out.flush()?;
        Ok(total)
    })() {
        Ok(bytes) => {
            tracing::info!("Decompressed {} bytes -> {db_path}", bytes);
        }
        Err(e) => {
            tracing::error!("Failed to decompress {gz_path}: {e}");
            let _ = std::fs::remove_file(db_path);
        }
    }
}

fn decompress_gz_file(gz_path: &str, out_path: &str) {
    use flate2::read::GzDecoder;
    use std::fs::File;
    use std::io::{Read, Write};

    let f = match File::open(gz_path) {
        Ok(f) => f,
        Err(e) => {
            tracing::warn!("Cannot open {gz_path}: {e}");
            return;
        }
    };
    let mut decoder = GzDecoder::new(f);
    let mut out = match File::create(out_path) {
        Ok(f) => f,
        Err(e) => {
            tracing::warn!("Cannot create {out_path}: {e}");
            return;
        }
    };
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        match decoder.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if out.write_all(&buf[..n]).is_err() {
                    let _ = std::fs::remove_file(out_path);
                    return;
                }
            }
            Err(_) => {
                let _ = std::fs::remove_file(out_path);
                return;
            }
        }
    }
    let _ = out.flush();
}

/// GeoJSON事前圧縮: static/geojson/*.json → *.json.gz
/// precompressed_gzip() (ServeDir) が .gz を自動配信する
///
/// **deprecated since 2026-05-24 (I-P0-2)**:
/// 起動時に呼ばないでください。理由:
/// - 生成物 (`*.json.gz`) は現在どこからも参照されていない (dead I/O)
/// - GeoJSON は `/api/geojson/{filename}` (handlers/api.rs) が `static/geojson/{filename}`
///   の生 JSON を読み込んで返す経路のみ。`/static/geojson/*` 直接アクセスは未使用。
/// - `Compression::best()` × 47 ファイルが Render cold start に 5-20s を浪費していた。
///
/// 将来 ServeDir 経由で `.gz` を配信する設計に戻す場合は本関数を再活用できます。
#[allow(clippy::deprecated_semver)]
#[deprecated(
    since = "2026-05-24",
    note = "I-P0-2: dead I/O. /api/geojson/* handler reads raw .json directly. Do not call from startup."
)]
pub fn precompress_geojson() {
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;
    use std::path::Path;

    let geojson_dir = Path::new("static/geojson");
    if !geojson_dir.exists() {
        return;
    }

    let entries = match std::fs::read_dir(geojson_dir) {
        Ok(e) => e,
        Err(_) => return,
    };

    let mut count = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let gz_path_str = format!("{}.gz", path.display());
        let gz_path = Path::new(&gz_path_str);
        if gz_path.exists() {
            continue;
        }
        let data = match std::fs::read(&path) {
            Ok(d) => d,
            Err(_) => continue,
        };
        let gz_file = match std::fs::File::create(&gz_path_str) {
            Ok(f) => f,
            Err(_) => continue,
        };
        let mut encoder = GzEncoder::new(gz_file, Compression::best());
        if encoder.write_all(&data).is_ok() && encoder.finish().is_ok() {
            count += 1;
        }
    }
    if count > 0 {
        tracing::info!("Pre-compressed {count} GeoJSON files to .gz");
    }
}

// 「使っているクラスが CSS に本当に定義されているか」の検査は
// tests/css_classes_exist.rs に移した（2026-09-11）。
//
// ■ ここに何があったか
//   `css_utility_tests::utility_classes_used_for_layout_are_actually_defined` が
//   5 個のクラス（min-h-[44px] / mt-0.5 / gap-1.5 / text-[10px] / text-[11px]）を
//   配列にベタ書きし、その 5 個だけ CSS に在るかを見ていた。
//
// ■ なぜ置き換えたか
//   ベタ書きの配列は、そこに書いたものしか守らない。
//   2026-09-10 に見た目の修正が軒並み無効になった件（sky-* と rose-* が CSS に
//   1 件も無く、text-rose-400 / bg-sky-900/30 / z-20 / backdrop-blur が素通り）
//   では、このテストは緑のままだった。1 つも入っていなかったからで、
//   「テストがあるから大丈夫」が成立していなかった。
//
//   移した先は、ソース（src/**/*.rs の文字列リテラルと templates/**/*.html）から
//   使っているクラスを総当たりで集め、配っている CSS と突き合わせる。
//   手で並べる必要が無いので、新しく足したクラスも自動で対象に入る。
//   旧テストが見ていた 5 個は tests/css_classes_exist.rs の
//   `旧lib_rsのベタ書き5個を今も見ている` で明示的に押さえてある。
//
// ■ 動かし方
//   cargo test --test css_classes_exist        （段 1 / 静的・数秒）
//   node scripts/audit_css_classes.js          （段 2 / 実 DOM・nightly）
//
//   注: cargo test --lib は tests/ 配下を走らせない。CI では
//   .github/workflows/ci.yml の lint-css-classes ジョブが明示的に呼んでいる。

#[cfg(test)]
mod asset_version_tests {
    use super::asset_version;

    /// 逆証明: 自前の CSS/JS は必ず ?v= 付きで参照すること。
    ///
    /// /static は Cache-Control: immutable で配信しているので、バージョンの無い
    /// URL を 1 本でも足すと、そのファイルの更新が既存ユーザーに最大 7 日届かず、
    /// 新しい HTML に古い CSS が当たって画面が崩れる (2026-08-11 の事故)。
    #[test]
    fn every_local_asset_url_is_versioned() {
        let templates = [
            (
                "dashboard_inline.html",
                include_str!("../templates/dashboard_inline.html"),
            ),
            (
                "login_inline.html",
                include_str!("../templates/login_inline.html"),
            ),
        ];
        let mut checked = 0usize;
        for (name, html) in templates {
            for (attr, _) in [("href=\"", ""), ("src=\"", "")] {
                let needle = format!("{attr}/static/");
                let mut rest = html;
                while let Some(i) = rest.find(&needle) {
                    let tail = &rest[i + needle.len()..];
                    let url_end = tail.find('"').unwrap_or(tail.len());
                    let url = &tail[..url_end];
                    assert!(
                        url.contains("?v={{ASSET_V}}"),
                        "{name}: /static/{url} に ?v={{{{ASSET_V}}}} が必要                          (immutable キャッシュで更新が届かなくなる)"
                    );
                    checked += 1;
                    rest = &tail[url_end..];
                }
            }
        }
        // 検査対象を 1 つも拾えていないと、このテストは何も守らずに通ってしまう
        assert!(
            checked >= 9,
            "検査した /static URL が {checked} 本しかない（走査が壊れている可能性）"
        );
    }

    /// バージョンは空にならない（空だと ?v= だけになりキャッシュを破棄できない）
    #[test]
    fn asset_version_is_not_empty() {
        let v = asset_version();
        assert!(!v.is_empty(), "asset_version が空");
        assert!(!v.contains(' '), "asset_version に空白は入らない: {v}");
    }
}

#[cfg(test)]
mod activity_log_tests {
    use super::meaningful_activity;
    use axum::http::Method;

    /// 記録対象になる操作（ユーザー決定 2026-08-10「意味のある操作だけ」）
    #[test]
    fn logs_tab_views_and_explicit_actions() {
        let cases = [
            ("/tab/survey", "view_tab"),
            ("/tab/jobmap", "view_tab"),
            ("/tab/company", "view_tab"),
            // React 画面 (2026-09-30)。旧 URL と同じ event_type で数える
            ("/app/sales-kpi", "view_tab"),
            ("/app/dummy", "view_tab"),
            ("/api/keywords", "keyword_search"),
            ("/api/url-visibility-check", "visibility_check"),
            ("/api/keyword-seed-compare", "keyword_seed_compare"),
            ("/api/serp", "serp_search"),
            ("/report/survey", "view_survey_report"),
            ("/report/integrated", "view_integrated_report"),
            ("/api/survey/integrate", "compare_public_jobs"),
        ];
        for (path, expected) in cases {
            let got = meaningful_activity(&Method::GET, path);
            assert_eq!(
                got.map(|(ev, _)| ev),
                Some(expected),
                "{path} は {expected} として記録されるべき"
            );
        }
    }

    /// HubSpot レコードの閲覧は event_type / target_type まで具体値で記録される
    #[test]
    fn logs_crm_record_views() {
        let cases = [
            (
                "/api/crm/contacts/55",
                "crm_view_contact",
                "hubspot_contact",
            ),
            (
                "/api/crm/companies/300",
                "crm_view_company",
                "hubspot_company",
            ),
            ("/api/crm/deals/900", "crm_view_deal", "hubspot_deal"),
        ];
        for (path, ev, tt) in cases {
            assert_eq!(
                meaningful_activity(&Method::GET, path),
                Some((ev, tt)),
                "{path}"
            );
            // GET 以外は記録しない
            assert!(meaningful_activity(&Method::POST, path).is_none(), "{path}");
        }
        // 逆証明: 未知の種別・id 無し・余計なパスは記録しない
        for path in [
            "/api/crm/deals",
            "/api/crm/deals/",
            "/api/crm/owners/1",
            "/api/crm/deals/900/extra",
        ] {
            assert!(meaningful_activity(&Method::GET, path).is_none(), "{path}");
        }
    }

    /// 逆証明: 打鍵ごとに走る API や細かい描画 API は記録しない。
    /// ここが漏れると Turso への書き込みが跳ね上がる（過去に課金事故あり）。
    #[test]
    fn does_not_log_typeahead_or_chart_apis() {
        let excluded = [
            "/api/company/search", // 2文字目から打鍵ごとに発火するタイプアヘッド
            "/api/jobmap/markers", // 地図のパン/ズームで繰り返し呼ばれる
            "/api/regions",        // プルダウン補完
            "/api/status",
            "/api/dict/license_card",
            "/static/js/app.js",
            "/",
            "/api/app/ping",       // React 画面の JSON API は画面の描画ごとに呼ばれる
            "/api/sales-kpi/data", // 同上。画面 (/app/sales-kpi) の方で 1 回だけ数える
            "/static/app/assets/sales-kpi-abc123.js",
        ];
        for path in excluded {
            assert!(
                meaningful_activity(&Method::GET, path).is_none(),
                "{path} は記録対象にしてはいけない（書き込み量が跳ね上がる）"
            );
        }
    }

    /// GET 以外は記録しない（フォーム POST は個別ハンドラ側で記録済み）
    #[test]
    fn ignores_non_get_methods() {
        for m in [Method::POST, Method::PUT, Method::DELETE] {
            assert!(
                meaningful_activity(&m, "/tab/survey").is_none(),
                "{m} は記録対象外"
            );
        }
    }
}
