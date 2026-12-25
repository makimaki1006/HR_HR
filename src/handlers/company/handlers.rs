use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use serde::Deserialize;
use std::sync::Arc;
use tower_sessions::Session;

use super::{fetch, render};
use crate::AppState;

#[derive(Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    pub q: String,
}

#[derive(Deserialize)]
pub struct BulkCsvQuery {
    /// カンマ区切りの corporate_number（最大100件）
    #[serde(default)]
    pub corps: String,
}

/// タブ: 企業検索（検索ボックスを表示）
pub async fn tab_company(State(_state): State<Arc<AppState>>, _session: Session) -> Html<String> {
    Html(render::render_search_page())
}

/// HTMX は通常 5xx の本文を差し込まない。画面には再試行可能なパーシャルを返す。
fn read_failure(headers: &HeaderMap, message: &str, retry_url: &str) -> Response {
    let status = if headers.get("hx-request").and_then(|v| v.to_str().ok()) == Some("true") {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    let html = format!(
        r#"<div role="alert" class="stat-card"><p>{message}</p><a class="text-blue-400 underline"
        href="{retry_url}" hx-get="{retry_url}" hx-target="closest [role='alert']" hx-swap="outerHTML">再試行</a></div>"#
    );
    (
        status,
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::VARY, "HX-Request"),
        ],
        Html(html),
    )
        .into_response()
}

/// API: 企業名タイプアヘッド検索
pub async fn company_search(
    State(state): State<Arc<AppState>>,
    _session: Session,
    headers: HeaderMap,
    Query(params): Query<SearchQuery>,
) -> Response {
    let query = params.q.trim().to_string();
    if !fetch::valid_search_query(&query) {
        return Html(r#"<p class="text-slate-500 text-sm py-2">2文字以上入力してください</p>"#)
            .into_response();
    }
    let retry = format!("/api/company/search?q={}", urlencoding::encode(&query));
    let Some(sn_db) = state.salesnow_db.clone() else {
        return read_failure(&headers, "企業データベース未接続です。", &retry);
    };
    match fetch::read(move || fetch::search_companies(&sn_db, &query)).await {
        Ok(results) => Html(render::render_search_results(&results)).into_response(),
        Err(()) => read_failure(
            &headers,
            "企業データベースから検索結果を取得できませんでした。",
            &retry,
        ),
    }
}

/// プロフィールと印刷レポートは同じ企業基本情報を必要とする。
async fn company_context(
    state: &AppState,
    corp: String,
) -> Result<Option<fetch::CompanyContext>, &'static str> {
    let sn_db = state
        .salesnow_db
        .clone()
        .ok_or("企業データベース未接続です。")?;
    let db = state
        .hw_db
        .clone()
        .ok_or("求人データベースが読み込まれていません。")?;
    let ext_db = state.turso_db.clone();
    fetch::read(move || fetch::build_company_context(&sn_db, ext_db.as_ref(), &db, &corp))
        .await
        .map_err(|()| "企業データベースからプロフィールを取得できませんでした。")
}

/// API: 企業プロフィール（HTMXパーシャル）
/// キャッシュ: build_company_context は 15+ 個の Turso/SQLite クエリを直列実行するため
/// 初回生成に 30〜100秒かかるケースがある。同じ corporate_number への再アクセスは
/// 高速化のため生成済み HTML を AppCache の TTL まで保持する。
pub async fn company_profile(
    State(state): State<Arc<AppState>>,
    session: Session,
    headers: HeaderMap,
    Path(corporate_number): Path<String>,
) -> Response {
    // 監査: 企業プロフィール閲覧を記録
    crate::audit::record_event(
        &state.audit,
        &session,
        "view_company_profile",
        "company",
        &corporate_number,
        "",
    )
    .await;

    let cache_key = format!("company_profile_html_{}", corporate_number);
    if let Some(cached) = state.cache.get(&cache_key) {
        if let Some(s) = cached.as_str() {
            return Html(s.to_string()).into_response();
        }
    }

    match company_context(&state, corporate_number.clone()).await {
        Ok(Some(ctx)) => {
            let html = render::render_company_profile(&ctx);
            state.cache.set(cache_key, serde_json::Value::String(html.clone()));
            Html(html).into_response()
        }
        Ok(None) => Html(format!(
            r#"<div class="stat-card"><p class="text-slate-400 text-center py-8">企業が見つかりません: {}</p></div>"#,
            crate::handlers::helpers::escape_html(&corporate_number)
        )).into_response(),
        Err(message) => read_failure(&headers, message, &format!("/api/company/profile/{}", urlencoding::encode(&corporate_number))),
    }
}

/// レポート: 印刷用フルHTML
pub async fn company_report(
    State(state): State<Arc<AppState>>,
    _session: Session,
    headers: HeaderMap,
    Path(corporate_number): Path<String>,
) -> Response {
    match company_context(&state, corporate_number.clone()).await {
        Ok(Some(ctx)) => Html(render::render_company_report(&ctx)).into_response(),
        Ok(None) => Html(format!(
            "<html><body><h1>企業が見つかりません: {}</h1></body></html>",
            crate::handlers::helpers::escape_html(&corporate_number)
        ))
        .into_response(),
        Err(message) => read_failure(
            &headers,
            message,
            &format!("/report/company/{}", urlencoding::encode(&corporate_number)),
        ),
    }
}

/// API: 選択した企業のサマリーCSVダウンロード（複数比較用）
/// 最大100件までの corporate_number を受け取り、SalesNow基本情報をCSV化する。
/// build_company_context は使わず単一Tursoクエリで取得（高速）。
pub async fn bulk_csv(
    State(state): State<Arc<AppState>>,
    session: Session,
    Query(query): Query<BulkCsvQuery>,
) -> Response {
    let corps_raw = query.corps.trim();
    if corps_raw.is_empty() {
        return (StatusCode::BAD_REQUEST, "corps is required").into_response();
    }

    // corporate_number は数字のみ想定。安全のため英数字のみに絞る。
    let corp_list: Vec<String> = corps_raw
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric()))
        .take(100)
        .collect();
    if corp_list.is_empty() {
        return (StatusCode::BAD_REQUEST, "no valid corps").into_response();
    }

    // 監査: CSVダウンロードを記録 (何社DLしたか target_id に)
    crate::audit::record_event(
        &state.audit,
        &session,
        "download_csv",
        "csv",
        &format!("{}社", corp_list.len()),
        "",
    )
    .await;

    let sn_db = match &state.salesnow_db {
        Some(t) => t.clone(),
        None => {
            return (StatusCode::SERVICE_UNAVAILABLE, "企業DB未接続").into_response();
        }
    };

    let rows = fetch::read(move || {
        // IN句生成: ?1, ?2, ... （パラメータ化で安全）
        let placeholders: Vec<String> = (1..=corp_list.len()).map(|i| format!("?{i}")).collect();
        let sql = format!(
            "SELECT corporate_number, company_name, prefecture, address, \
             sn_industry, employee_count, employee_delta_1y, employee_delta_3m, \
             employee_delta_1m, sales_range, capital_stock_range, credit_score, \
             established_date, listing_category, company_url, tob_toc \
             FROM v2_salesnow_companies WHERE corporate_number IN ({})",
            placeholders.join(",")
        );
        let params: Vec<Box<dyn crate::db::turso_http::ToSqlTurso>> = corp_list
            .iter()
            .map(|s| Box::new(s.clone()) as Box<dyn crate::db::turso_http::ToSqlTurso>)
            .collect();
        let param_refs: Vec<&dyn crate::db::turso_http::ToSqlTurso> =
            params.iter().map(|p| p.as_ref()).collect();
        sn_db.query(&sql, &param_refs)
    })
    .await;
    let rows = match rows {
        Ok(rows) if rows.is_empty() => {
            return (StatusCode::NOT_FOUND, "選択した企業が見つかりません。").into_response()
        }
        Ok(rows) => rows,
        Err(()) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                "企業データベースからCSVのデータを取得できませんでした。",
            )
                .into_response()
        }
    };

    // UTF-8 BOM 付きCSV（Excel互換）
    use crate::handlers::helpers::{get_f64, get_i64, get_str};
    let mut csv = String::from("\u{FEFF}");
    csv.push_str("法人番号,企業名,都道府県,住所,業種,従業員数,従業員増減率(1年),従業員増減率(3ヶ月),従業員増減率(1ヶ月),売上レンジ,資本金レンジ,信用スコア,設立年月日,上場区分,URL,BtoB/BtoC\n");
    for r in rows.iter() {
        let line = format!(
            "\"{}\",\"{}\",\"{}\",\"{}\",\"{}\",{},{:.1},{:.1},{:.1},\"{}\",\"{}\",{:.0},\"{}\",\"{}\",\"{}\",\"{}\"\n",
            csv_esc(&get_str(r, "corporate_number")),
            csv_esc(&get_str(r, "company_name")),
            csv_esc(&get_str(r, "prefecture")),
            csv_esc(&get_str(r, "address")),
            csv_esc(&get_str(r, "sn_industry")),
            get_i64(r, "employee_count"),
            get_f64(r, "employee_delta_1y"),
            get_f64(r, "employee_delta_3m"),
            get_f64(r, "employee_delta_1m"),
            csv_esc(&get_str(r, "sales_range")),
            csv_esc(&get_str(r, "capital_stock_range")),
            get_f64(r, "credit_score"),
            csv_esc(&get_str(r, "established_date")),
            csv_esc(&get_str(r, "listing_category")),
            csv_esc(&get_str(r, "company_url")),
            csv_esc(&get_str(r, "tob_toc")),
        );
        csv.push_str(&line);
    }

    let mut headers = HeaderMap::new();
    // 2026-05-15: HeaderValue::from_static で panic を排除 (静的文字列なら絶対安全)
    headers.insert(
        header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        axum::http::HeaderValue::from_static("attachment; filename=\"companies_compare.csv\""),
    );
    (headers, csv).into_response()
}

/// CSVセル内のダブルクォートをエスケープ（"  → "" ）
fn csv_esc(s: &str) -> String {
    s.replace('"', "\"\"")
}

// ============================================================
// 外部統計ドリルダウン handlers (2026-06-03 追加)
// ============================================================
//
// 設計:
// - 各 endpoint は `?pref=...&muni=...` (任意) で region を受け取る
// - DB 未接続 / pref 空 / 結果 0 行はそれぞれ別 HTML を返す
//   (silent fallback 禁止)
// - render は同モジュール `external` に集約 (handlers.rs はルーティング/IO のみ)

#[derive(Deserialize)]
pub struct ExternalDrilldownQuery {
    #[serde(default)]
    pub pref: String,
    #[serde(default)]
    pub muni: String,
}

/// 産業構造パネル (国勢調査 v2_external_industry_structure)
pub async fn ext_industry_structure(
    State(state): State<Arc<AppState>>,
    _session: Session,
    Query(params): Query<ExternalDrilldownQuery>,
) -> Html<String> {
    let pref = params.pref.trim().to_string();
    let muni = params.muni.trim().to_string();

    if pref.is_empty() {
        // skeleton 側で都道府県選択を促す表示を返す
        return Html(super::external::render_industry_structure_panel(
            "",
            "",
            &[],
        ));
    }

    let turso = match &state.turso_db {
        Some(t) => t.clone(),
        None => {
            return Html(
                r#"<div class="stat-card"><p class="text-red-300 text-sm">外部統計データベース未接続</p></div>"#
                    .to_string(),
            );
        }
    };

    let pref_clone = pref.clone();
    let muni_clone = muni.clone();
    let rows = tokio::task::spawn_blocking(move || {
        super::external::fetch_industry_structure(&turso, &pref_clone, &muni_clone)
    })
    .await
    .unwrap_or_default();

    Html(super::external::render_industry_structure_panel(
        &pref, &muni, &rows,
    ))
}

/// 事業所構造パネル (経済センサス v2_external_establishments)
pub async fn ext_establishments(
    State(state): State<Arc<AppState>>,
    _session: Session,
    Query(params): Query<ExternalDrilldownQuery>,
) -> Html<String> {
    let pref = params.pref.trim().to_string();
    let muni = params.muni.trim().to_string();

    if pref.is_empty() {
        return Html(super::external::render_establishments_panel("", "", &[]));
    }

    let turso = match &state.turso_db {
        Some(t) => t.clone(),
        None => {
            return Html(
                r#"<div class="stat-card"><p class="text-red-300 text-sm">外部統計データベース未接続</p></div>"#
                    .to_string(),
            );
        }
    };

    let pref_clone = pref.clone();
    let rows = tokio::task::spawn_blocking(move || {
        super::external::fetch_establishments(&turso, &pref_clone)
    })
    .await
    .unwrap_or_default();

    Html(super::external::render_establishments_panel(
        &pref, &muni, &rows,
    ))
}

/// 企業セグメントパネル (外部企業データベース由来)
///
/// 4 セグメント (大手 / 中堅 / 急成長 / 採用基盤候補) で代表企業を返す。
/// UI 出力文字列および URL には外部データ提供元の固有名を含めない。
pub async fn ext_company_segments(
    State(state): State<Arc<AppState>>,
    _session: Session,
    Query(params): Query<ExternalDrilldownQuery>,
) -> Html<String> {
    let pref = params.pref.trim().to_string();
    let muni = params.muni.trim().to_string();

    if pref.is_empty() {
        return Html(super::external::render_segments_panel("", "", &[]));
    }

    let sn_db = match &state.salesnow_db {
        Some(t) => t.clone(),
        None => {
            return Html(
                r#"<div class="stat-card"><p class="text-red-300 text-sm">企業データベース未接続</p></div>"#
                    .to_string(),
            );
        }
    };

    let pref_clone = pref.clone();
    let muni_clone = muni.clone();
    let rows = tokio::task::spawn_blocking(move || {
        super::external::fetch_company_segments(&sn_db, &pref_clone, &muni_clone)
    })
    .await
    .unwrap_or_default();

    Html(super::external::render_segments_panel(&pref, &muni, &rows))
}

// ============================================================
// 地域経済・環境補足 5 テーブル handlers (2026-06-05 Wave1-D 移植)
// ============================================================
//
// 設計:
// - business_dynamics / car_ownership / land_price / climate は都道府県粒度
//   (pref 必須・muni 無関係)。boj_tankan は全国粒度 (pref 不要)。
// - fetch は内部で Turso 優先 → ローカル DB フォールバックのため
//   db (hw_db) と turso (turso_db) の両方を渡す (karte.rs と同パターン)。
// - DB 未接続 / pref 空 / データ無しはそれぞれ別 HTML を返す (silent fallback 禁止)。

/// 採用市場動態パネル (開廃業率 v2_external_business_dynamics、都道府県粒度)
pub async fn ext_business_dynamics(
    State(state): State<Arc<AppState>>,
    _session: Session,
    Query(params): Query<ExternalDrilldownQuery>,
) -> Html<String> {
    let pref = params.pref.trim().to_string();
    if pref.is_empty() {
        return Html(super::external::render_business_dynamics_panel("", None));
    }

    let db = match &state.hw_db {
        Some(db) => db.clone(),
        None => {
            return Html(
                r#"<div class="stat-card"><p class="text-red-300 text-sm">求人データベース未接続</p></div>"#
                    .to_string(),
            );
        }
    };
    let turso = state.turso_db.clone();

    let pref_clone = pref.clone();
    let d = tokio::task::spawn_blocking(move || {
        super::external::fetch_company_business_dynamics(&db, turso.as_ref(), &pref_clone)
    })
    .await
    .unwrap_or(None);

    Html(super::external::render_business_dynamics_panel(
        &pref,
        d.as_ref(),
    ))
}

/// 通勤圏パネル (車保有率 v2_external_car_ownership、都道府県粒度)
pub async fn ext_car_ownership(
    State(state): State<Arc<AppState>>,
    _session: Session,
    Query(params): Query<ExternalDrilldownQuery>,
) -> Html<String> {
    let pref = params.pref.trim().to_string();
    if pref.is_empty() {
        return Html(super::external::render_car_ownership_panel("", None));
    }

    let db = match &state.hw_db {
        Some(db) => db.clone(),
        None => {
            return Html(
                r#"<div class="stat-card"><p class="text-red-300 text-sm">求人データベース未接続</p></div>"#
                    .to_string(),
            );
        }
    };
    let turso = state.turso_db.clone();

    let pref_clone = pref.clone();
    let d = tokio::task::spawn_blocking(move || {
        super::external::fetch_company_car_ownership(&db, turso.as_ref(), &pref_clone)
    })
    .await
    .unwrap_or(None);

    Html(super::external::render_car_ownership_panel(
        &pref,
        d.as_ref(),
    ))
}

/// 生活コストパネル (地価 v2_external_land_price、都道府県粒度)
pub async fn ext_land_price(
    State(state): State<Arc<AppState>>,
    _session: Session,
    Query(params): Query<ExternalDrilldownQuery>,
) -> Html<String> {
    let pref = params.pref.trim().to_string();
    if pref.is_empty() {
        return Html(super::external::render_land_price_panel("", &[]));
    }

    let db = match &state.hw_db {
        Some(db) => db.clone(),
        None => {
            return Html(
                r#"<div class="stat-card"><p class="text-red-300 text-sm">求人データベース未接続</p></div>"#
                    .to_string(),
            );
        }
    };
    let turso = state.turso_db.clone();

    let pref_clone = pref.clone();
    let items = tokio::task::spawn_blocking(move || {
        super::external::fetch_company_land_price(&db, turso.as_ref(), &pref_clone)
    })
    .await
    .unwrap_or_default();

    Html(super::external::render_land_price_panel(&pref, &items))
}

/// 全国景況パネル (業況DI v2_external_boj_tankan、全国粒度・pref 不要)
pub async fn ext_boj_tankan(
    State(state): State<Arc<AppState>>,
    _session: Session,
    Query(_params): Query<ExternalDrilldownQuery>,
) -> Html<String> {
    let db = match &state.hw_db {
        Some(db) => db.clone(),
        None => {
            return Html(
                r#"<div class="stat-card"><p class="text-red-300 text-sm">求人データベース未接続</p></div>"#
                    .to_string(),
            );
        }
    };
    let turso = state.turso_db.clone();

    let items = tokio::task::spawn_blocking(move || {
        super::external::fetch_company_boj_tankan(&db, turso.as_ref())
    })
    .await
    .unwrap_or_default();

    Html(super::external::render_boj_tankan_panel(&items))
}

/// 環境補足パネル (気候 v2_external_climate、都道府県粒度)
pub async fn ext_climate(
    State(state): State<Arc<AppState>>,
    _session: Session,
    Query(params): Query<ExternalDrilldownQuery>,
) -> Html<String> {
    let pref = params.pref.trim().to_string();
    if pref.is_empty() {
        return Html(super::external::render_climate_panel("", None));
    }

    let db = match &state.hw_db {
        Some(db) => db.clone(),
        None => {
            return Html(
                r#"<div class="stat-card"><p class="text-red-300 text-sm">求人データベース未接続</p></div>"#
                    .to_string(),
            );
        }
    };
    let turso = state.turso_db.clone();

    let pref_clone = pref.clone();
    let d = tokio::task::spawn_blocking(move || {
        super::external::fetch_company_climate(&db, turso.as_ref(), &pref_clone)
    })
    .await
    .unwrap_or(None);

    Html(super::external::render_climate_panel(&pref, d.as_ref()))
}
