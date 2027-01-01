//! コンサルダッシュボード: ルーティングと集計の組み立て
//!
//! 🔴 既存の `handlers::consult`（商談準備レポート `/consult/brief`）とは**別物**。
//!    名前が似ているだけで、見る人もデータも違う。
//!
//! パスの規約は架電クオリティ・営業KPI に揃える（`/api/<領域>/<資源>`・
//! ハイフン区切り）。
//!   ページ `/consulting`
//!   API    `/api/consulting/renewal`
//!
//! サーバは画面の見た目（グラフの option）を組み立てない。返すのは
//! **集計済みの素の JSON** だけ。架電クオリティと同じ方針。
//!
//! ------------------------------------------------------------------
//! この画面が守る規律（モックから引き継ぐ）
//! ------------------------------------------------------------------
//! 1. **分母0の率は null。0% と書かない。** `tabs::rate()` を使う
//! 2. **母数(n)を全ての数字に添える。** 代表値は非空の値だけで作り、その n を返す
//! 3. **右側打ち切りを切り替えられる。** 直近契約は結果が確定しておらず低く出る
//!    （除くと応募数の中央値が 3→11 と変わる）
//! 4. **欠測の偏りを画面に出す。** うまくいかなかった契約ほど数字が
//!    記録されていない可能性があり、相関を押し上げる方向に効く。隠すと判断を誤る
//!
//! ------------------------------------------------------------------
//! 四分位のとり方
//! ------------------------------------------------------------------
//! モック（Python）と同じにしてある。`q(p) = 昇順[min(floor(n*p), n-1)]` の
//! nearest-rank、中央値だけ偶数個なら中2つの平均（`statistics.median`）。
//! 補間する方式に変えると**モックと数字が合わなくなる**ので、変えるときは
//! 両方そろえること。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use askama::Template;
use axum::extract::Query;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{FixedOffset, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tower_sessions::Session;

use crate::handlers::call_quality::routes::{cq_state, CqError};
use crate::handlers::call_quality::sheets::SheetData;
use crate::handlers::call_quality::tabs::rate;
use crate::AppState;
use crate::SESSION_USER_KEY;

use super::contact_trend::build_contact_trend;
use super::money::{build_money, build_renewal_pipe};
use super::stage_stay::build_stage_stay;
use super::{
    consultant_of, contacts_by_deal, cpa, customers_of, date10, deals_of, focus_of, latest_nps,
    load, opt_num, Deal, Outcome, Sheets,
};

pub fn router() -> Router<std::sync::Arc<AppState>> {
    Router::new()
        .route("/consulting", get(page))
        .route("/api/consulting/renewal", get(renewal))
        .route("/api/consulting/outcome", get(outcome))
        .route("/api/consulting/focus", get(focus))
        .route("/api/consulting/rampup", get(rampup))
        .route("/api/consulting/phone", get(phone))
        .route("/api/consulting/headquarters", get(headquarters))
        .route("/api/consulting/mtg-quality", get(mtg_quality))
        .route("/api/consulting/data-quality", get(data_quality))
        .route("/api/consulting/customer", get(customer_detail))
        .route("/api/consulting/consultants", get(consultants))
        .route("/api/consulting/handover", get(handover))
        .route("/api/consulting/contact-trend", get(contact_trend))
        .route("/api/consulting/deals", get(deal_board))
        .route("/api/consulting/stage-stay", get(stage_stay))
        .route("/api/consulting/today", get(today_board))
        .route("/api/consulting/first-contract", get(first_contract))
        .route("/api/consulting/deal-detail", get(deal_detail))
        .route("/api/consulting/team", get(team))
        .route("/api/consulting/results", get(results))
        // 満了と継続（09 の 5、段B）。今月・来月・再来月に満了する稼働中の契約の件数・金額・ステージ
        .route("/api/consulting/renewal-pipe", get(renewal_pipe))
        // 見ている人がいる間だけシートを取り直す (`super::note_view`、2026-11-16 ユーザー決定)
        .layer(axum::middleware::from_fn(note_view_layer))
}

/// コンサルKPI の要求を「見ている」に数え、シートが古ければ取り直してから答える
async fn note_view_layer(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    super::note_view(Some(super::VIEW_WAIT)).await;
    next.run(req).await
}

#[derive(Template)]
#[template(path = "tabs/cs_dashboard.html")]
struct ConsultingTemplate {
    user: String,
}

async fn page(session: Session) -> Result<Html<String>, CqError> {
    let user: String = session
        .get(SESSION_USER_KEY)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    ConsultingTemplate { user }.render().map(Html).map_err(|e| {
        CqError::from_anyhow("consulting", anyhow::anyhow!("画面の組み立てに失敗: {e}"))
    })
}

#[derive(Debug, Deserialize)]
struct RenewalQuery {
    /// `1` で右側打ち切り（結果が確定していない直近契約）を代表値から外す。
    exclude_right_censored: Option<String>,
    /// `1` でキャッシュを捨てて読み直す。
    refresh: Option<String>,
}

async fn renewal(Query(q): Query<RenewalQuery>, session: Session) -> Result<Response, CqError> {
    let _ = session;
    let state = cq_state()?;
    let sheets = super::load_with_refresh(
        &state.client,
        &state.store,
        requested_sheets(
            q.refresh.as_deref(),
            &[super::SHEET_DEAL, super::SHEET_META],
        ),
    )
    .await
    .map_err(|e| CqError::from_anyhow("consulting", e))?;
    let excl = q.exclude_right_censored.as_deref() == Some("1");
    Ok(Json(freshen(build_renewal(&sheets, excl), &sheets, today_jst())).into_response())
}

#[derive(Debug, Deserialize)]
struct OutcomeQuery {
    refresh: Option<String>,
}

async fn outcome(Query(q): Query<OutcomeQuery>, session: Session) -> Result<Response, CqError> {
    let _ = session;
    let state = cq_state()?;
    let sheets = super::load_with_refresh(
        &state.client,
        &state.store,
        requested_sheets(
            q.refresh.as_deref(),
            &[
                super::SHEET_DEAL,
                super::SHEET_CALL,
                super::SHEET_MTG,
                super::SHEET_ZOOM_MTG,
                super::SHEET_META,
            ],
        ),
    )
    .await
    .map_err(|e| CqError::from_anyhow("consulting", e))?;
    Ok(Json(freshen(
        build_outcome(&sheets, today_jst()),
        &sheets,
        today_jst(),
    ))
    .into_response())
}

/// 日本時間の今日。サーバのタイムゾーン設定に依存させない。
pub(super) fn today_jst() -> NaiveDate {
    Utc::now()
        .with_timezone(&FixedOffset::east_opt(9 * 3600).expect("JST"))
        .date_naive()
}

/// 先読み・定期更新でシートを取り直した後に、案件の行（`deal_rows`）と見方の突き合わせ（`act_view_diff`）を
/// 数えて覚えさせておく。`prefetch` がシートを取り終えるたびに呼ぶ。
///
/// 🔴 2026-09-30 検証の指摘: 覚えておく仕組み（`deal_rows` の説明）は2回目からしか効かず、シートを取り直した直後の
///    1回目の `/api/consulting/deals` は前と同じく1秒を超えていた。fixture の実測（debug ビルド・5回）で
///    1回目 約 2.2〜3.1 秒（行 約 1.3〜1.7 秒＋突き合わせ 約 0.7〜1.1 秒）、覚えた後 約 0.15〜0.25 秒。
///    定期更新は 45 分ごとにシートを差し替えるので、その直後に開いた人が毎回この 1 回目を引いていた。
///    取り直したのはサーバなので、数えるのもサーバが先に済ませる（開いた人に待たせない）。
/// 🔴 画面の「読み直す」（`?refresh=1`）は押した人のためにその場で取り直すので、その 1 回は今も数えてから返す。
///    日付が変わった直後も、次の定期更新まではその日の 1 回目が数える（鍵に基準日が入っているため）。
/// 🔴 数えるのは `spawn_blocking` の中（数秒かかる計算で、非同期の実行スレッドを止めない）。失敗してもログだけ。
pub(super) async fn warm_deal_rows() {
    let Ok(state) = cq_state() else {
        return;
    };
    let sheets = match load(&state.client, &state.store).await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("コンサル: 案件の行を先に数えられない（シートが読めない）: {e:#}");
            return;
        }
    };
    // メモリ計測: 案件の行の先読みの計算 1 回（数秒かかる）
    let _task = crate::mem_watch::task("cs_dashboard.warm_deal_rows");
    let started = std::time::Instant::now();
    let done = tokio::task::spawn_blocking(move || {
        // 行と突き合わせの両方を覚える（今日動く先・チームと担当なども同じ行を使う）
        let _ = build_deal_board(&sheets, today_jst());
    })
    .await;
    match done {
        Ok(()) => tracing::info!(
            "コンサル: 案件の行を先に数えた {:.1}秒",
            started.elapsed().as_secs_f64()
        ),
        Err(e) => tracing::warn!("コンサル: 案件の行を先に数えられなかった: {e}"),
    }
}

#[derive(Debug, Deserialize)]
struct FocusQuery {
    refresh: Option<String>,
}

const FOCUS_SHEETS: &[&str] = &[
    super::SHEET_DEAL,
    super::SHEET_CALL,
    super::SHEET_MTG,
    super::SHEET_HISTORY,
    super::SHEET_CUSTOMER,
    super::SHEET_MAIL_MTG,
    super::SHEET_ZOOM_MTG,
    super::SHEET_META,
];

fn requested_sheets<'a>(refresh: Option<&str>, names: &'a [&'a str]) -> &'a [&'a str] {
    if refresh == Some("1") {
        names
    } else {
        &[]
    }
}

async fn focus(Query(q): Query<FocusQuery>, session: Session) -> Result<Response, CqError> {
    let _ = session;
    let state = cq_state()?;
    let sheets = super::load_with_refresh(
        &state.client,
        &state.store,
        requested_sheets(q.refresh.as_deref(), FOCUS_SHEETS),
    )
    .await
    .map_err(|e| CqError::from_anyhow("consulting", e))?;
    Ok(Json(freshen(
        build_focus(&sheets, today_jst()),
        &sheets,
        today_jst(),
    ))
    .into_response())
}

macro_rules! simple_handler {
    ($name:ident, $build:ident) => {
        async fn $name(Query(q): Query<FocusQuery>, session: Session) -> Result<Response, CqError> {
            let _ = session;
            let state = cq_state()?;
            let sheets = super::load_with_refresh(
                &state.client,
                &state.store,
                requested_sheets(q.refresh.as_deref(), super::SHEETS),
            )
            .await
            .map_err(|e| CqError::from_anyhow("consulting", e))?;
            Ok(Json(freshen($build(&sheets, today_jst()), &sheets, today_jst())).into_response())
        }
    };
}

simple_handler!(phone, build_phone);
simple_handler!(headquarters, build_headquarters);
simple_handler!(mtg_quality, build_mtg_quality);
simple_handler!(data_quality, build_data_quality);
simple_handler!(consultants, build_consultants);
simple_handler!(handover, build_handover);
simple_handler!(contact_trend, build_contact_trend);
simple_handler!(stage_stay, build_stage_stay);
/// 売上回数（初回契約の判定）を読む画面。作りは `simple_handler!` と同じで、売上回数のスナップショットを渡す。
/// 🔴 売上回数は `first_contract::read_sales`（5分キャッシュ・100件ずつ・背景の優先度）を共用し、呼び出しを増やさない。
macro_rules! sales_handler {
    ($name:ident, $build:ident) => {
        async fn $name(
            axum::extract::State(app): axum::extract::State<std::sync::Arc<AppState>>,
            Query(q): Query<FocusQuery>,
            session: Session,
        ) -> Result<Response, CqError> {
            let _ = session;
            let state = cq_state()?;
            let sheets = super::load_with_refresh(
                &state.client,
                &state.store,
                requested_sheets(q.refresh.as_deref(), super::SHEETS),
            )
            .await
            .map_err(|e| CqError::from_anyhow("consulting", e))?;
            let client = app.crm_hubspot();
            let sales = super::first_contract::read_sales(&sheets, client.as_deref()).await;
            let today = today_jst();
            Ok(Json(freshen($build(&sheets, today, &sales), &sheets, today)).into_response())
        }
    };
}
sales_handler!(rampup, build_rampup_with_sales);
sales_handler!(deal_board, build_deal_board_with_sales);

async fn today_board(
    axum::extract::State(app): axum::extract::State<std::sync::Arc<AppState>>,
    session: Session,
    Query(q): Query<FocusQuery>,
) -> Result<Response, CqError> {
    let _ = session;
    let state = cq_state()?;
    let sheets = super::load_with_refresh(
        &state.client,
        &state.store,
        requested_sheets(q.refresh.as_deref(), super::SHEETS),
    )
    .await
    .map_err(|e| CqError::from_anyhow("consulting", e))?;
    let client = app.crm_hubspot();
    let sales = super::first_contract::read_sales(&sheets, client.as_deref()).await;
    let today = today_jst();
    Ok(Json(freshen(
        build_today_board_with_sales(&sheets, today, &sales),
        &sheets,
        today,
    ))
    .into_response())
}
async fn first_contract(
    axum::extract::State(app): axum::extract::State<std::sync::Arc<AppState>>,
    session: Session,
    Query(q): Query<FocusQuery>,
) -> Result<Response, CqError> {
    let authorization = crate::crm::rbac::authorize(
        &session,
        &app,
        &crate::crm::rbac::CrmAccess::from_env(),
        Some(crate::hubspot::RecordType::Deal),
    )
    .await
    .map(|_| ());
    let state = cq_state()?;
    let sheets = super::load_with_refresh(
        &state.client,
        &state.store,
        requested_sheets(q.refresh.as_deref(), super::SHEETS),
    )
    .await
    .map_err(|e| CqError::from_anyhow("consulting", e))?;
    let today = today_jst();
    let client = app.crm_hubspot();
    let sales = super::first_contract::read_sales(&sheets, client.as_deref()).await;
    let mut body = freshen(
        super::first_contract::build_first_contract(&sheets, today, &sales),
        &sheets,
        today,
    );
    super::first_contract::enrich_goals(&mut body, authorization, client.as_deref()).await;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(body),
    )
        .into_response())
}

async fn team(
    axum::extract::State(app): axum::extract::State<std::sync::Arc<AppState>>,
    Query(q): Query<FocusQuery>,
) -> Result<Response, CqError> {
    let state = cq_state()?;
    let sheets = super::load_with_refresh(
        &state.client,
        &state.store,
        requested_sheets(q.refresh.as_deref(), super::SHEETS),
    )
    .await
    .map_err(|e| CqError::from_anyhow("consulting", e))?;
    let (value, sheets) = tokio::task::spawn_blocking(move || {
        let today = today_jst();
        (freshen(build_team(&sheets, today), &sheets, today), sheets)
    })
    .await
    .map_err(|e| CqError::from_anyhow("consulting", e.into()))?;
    let value = super::team_history::enrich_response(value, sheets, app.audit.clone()).await;
    Ok(Json(value).into_response())
}
simple_handler!(renewal_pipe, build_renewal_pipe);

/// 「成果と継続」。継続回数 × 成果の右側打ち切りの切り替え（`exclude_right_censored`）を受け取るので
/// `simple_handler!` ではなく `renewal()` と同じ形にしている。読むシートは全部（束ねた6つの集計が全部を使う）
async fn results(
    axum::extract::State(app): axum::extract::State<std::sync::Arc<AppState>>,
    Query(q): Query<RenewalQuery>,
    session: Session,
) -> Result<Response, CqError> {
    let _ = session;
    let state = cq_state()?;
    let sheets = super::load_with_refresh(
        &state.client,
        &state.store,
        requested_sheets(q.refresh.as_deref(), super::SHEETS),
    )
    .await
    .map_err(|e| CqError::from_anyhow("consulting", e))?;
    let excl = q.exclude_right_censored.as_deref() == Some("1");
    let client = app.crm_hubspot();
    let sales = super::first_contract::read_sales(&sheets, client.as_deref()).await;
    let today = today_jst();
    Ok(Json(freshen(
        build_results_with_sales(&sheets, excl, today, &sales),
        &sheets,
        today,
    ))
    .into_response())
}

#[derive(Debug, Deserialize)]
struct CustomerQuery {
    refresh: Option<String>,
    /// 法人番号。**1社1つ。** 複数候補があるときは選ばない（突合情報が悪い）。
    houjin: Option<String>,
}

/// 顧客1件の縦串。法人を指定しなければ、対象になりうる法人の一覧だけ返す。
async fn customer_detail(
    axum::extract::State(app): axum::extract::State<std::sync::Arc<AppState>>,
    Query(q): Query<CustomerQuery>,
    session: Session,
) -> Result<Response, CqError> {
    let state = cq_state()?;
    let sheets = super::load_with_refresh(
        &state.client,
        &state.store,
        requested_sheets(q.refresh.as_deref(), super::SHEETS),
    )
    .await
    .map_err(|e| CqError::from_anyhow("consulting", e))?;
    let mut v = build_customer(&sheets, q.houjin.as_deref(), today_jst());
    if v.get("mtgs").is_some() {
        let scope = promise_scope_of(&app, &session).await;
        gate_customer_mtgs(&mut v, &scope);
    }
    Ok((
        [(axum::http::header::CACHE_CONTROL, "private, no-store")],
        Json(freshen(v, &sheets, today_jst())),
    )
        .into_response())
}

#[derive(Debug, Deserialize)]
struct DealDetailQuery {
    /// 取引ID。無ければ `q` で探す
    deal_id: Option<String>,
    /// 案件名・拠点名の一部（取引の指定が無いときに探す）
    q: Option<String>,
    /// `1` でキャッシュを捨てて読み直す。
    refresh: Option<String>,
    /// `1` で、ほかの案件の記録として「過去の連絡」に入っている出来事に印を付ける（案件管理の案件のページ）。
    contacts: Option<String>,
}

/// ①案件 →「案件の詳細」。作りは `simple_handler!` と同じ（認証の内側・`freshen` で母集団と鮮度）。
/// 違うのは、取引の指定を受け取ることと、`CS_通話要約` を読めなくても続けること。
async fn deal_detail(
    axum::extract::State(app): axum::extract::State<std::sync::Arc<AppState>>,
    Query(q): Query<DealDetailQuery>,
    session: Session,
) -> Result<Response, CqError> {
    let state = cq_state()?;
    let sheets = super::load_with_refresh(
        &state.client,
        &state.store,
        requested_sheets(q.refresh.as_deref(), super::SHEETS),
    )
    .await
    .map_err(|e| CqError::from_anyhow("consulting", e))?;
    let force = q.refresh.as_deref() == Some("1");
    let summary = super::load_call_summary(&state.client, &state.store, force).await;
    let mut v = super::deal_detail::build_deal_detail(
        &sheets,
        summary.as_deref(),
        q.deal_id.as_deref(),
        q.q.as_deref(),
        today_jst(),
    );
    // 初回契約（売上回数が1回）かどうか。読めなかった取引（終了した取引の多く）は null
    if let Some(id) = v["deal"]["deal_id"].as_str().map(str::to_string) {
        let client = app.crm_hubspot();
        let sales = super::first_contract::read_sales(&sheets, client.as_deref()).await;
        v["deal"]["first_sales"] = if sales.is_unread(&id) {
            Value::Null
        } else {
            json!(sales.is_first(&id))
        };
    }
    if q.contacts.as_deref() == Some("1") {
        crate::handlers::job_copy_live::contact_links::mark_elsewhere(&mut v).await;
    }
    Ok(detail_reply(&app, &session, v, &sheets, today_jst()).await)
}

/// 案件の詳細の応答の最後（見ている人で全文を外し、no-store を付ける）。ハンドラとテストが同じものを通る。
pub(crate) async fn detail_reply(
    app: &AppState,
    session: &Session,
    mut v: Value,
    sheets: &Sheets,
    today: NaiveDate,
) -> Response {
    // 電話の文字起こしの全文は、その案件の担当と管理者だけに返す（2026-12-24 の決定「本文は担当と管理者だけ」）。
    // 決められないとき（ログインが無い・担当の情報をまだ読めていない）も返さない。
    let access = transcript_access(app, session, v["deal"]["deal_id"].as_str()).await;
    super::deal_detail::gate_transcripts(&mut v, access);
    // メールの件名も同じ相手だけに返す（応募者あてのメールの件名は担当と管理者だけ）。
    super::deal_detail::gate_subjects(&mut v, access);
    // 議事の約束・発言の引用・電話の要約は、コンサル担当・取引の担当者・管理者だけ（D275）。ほかの人には件数だけ。
    let allowed = promise_viewer_allows(app, session, v["deal"]["deal_id"].as_str()).await;
    super::deal_detail::gate_promises(&mut v, allowed);
    // 顧客の話・名前を含むので、共用の端末で戻る操作をしても残さない。
    (
        [(axum::http::header::CACHE_CONTROL, "private, no-store")],
        Json(freshen(v, sheets, today)),
    )
        .into_response()
}

/// 見ている人に、この案件の議事の約束などを返してよいか（D275）。ログインが無い・取引が無いときは返さない。
pub(crate) async fn promise_viewer_allows(
    app: &AppState,
    session: &Session,
    deal_id: Option<&str>,
) -> bool {
    match transcript_viewer(session, deal_id).await {
        Some((deal, email)) => {
            crate::handlers::job_copy_live::deal_access::promise_scope(app, &email)
                .await
                .allows(&deal)
        }
        None => false,
    }
}

/// 見ている人の、議事の約束などを返してよい取引の集まり（D275）。ログインが無ければ、どの取引も返さない。
pub(crate) async fn promise_scope_of(
    app: &AppState,
    session: &Session,
) -> crate::handlers::job_copy_live::deal_access::PromiseScope {
    let email: Option<String> = session.get(SESSION_USER_KEY).await.ok().flatten();
    crate::handlers::job_copy_live::deal_access::promise_scope(app, email.as_deref().unwrap_or(""))
        .await
}

/// 見ている人が、この案件の文字起こしの全文を読めるか。ログインが無い・取引が無いときは読めない側に倒す。
pub(crate) async fn transcript_access(
    app: &AppState,
    session: &Session,
    deal_id: Option<&str>,
) -> crate::handlers::job_copy_live::deal_access::DealAccess {
    use crate::handlers::job_copy_live::deal_access::{deal_access, DealAccess};
    match transcript_viewer(session, deal_id).await {
        Some((deal, email)) => deal_access(app, &deal, &email).await,
        None => DealAccess::Unknown,
    }
}

/// 判定に使う (取引, 見ている人のメール)。ログインが無い・取引が無いときは None（読めない側）。
pub(crate) async fn transcript_viewer(
    session: &Session,
    deal_id: Option<&str>,
) -> Option<(String, String)> {
    let email: String = session.get(SESSION_USER_KEY).await.ok().flatten()?;
    let deal = deal_id.filter(|d| !d.trim().is_empty())?;
    (!email.trim().is_empty()).then(|| (deal.to_owned(), email))
}

/// 返す JSON の `meta` に「このデータをいつ作ったか」を足す。
///
/// 🔴 この画面は毎朝見るもの。**古いデータを新しいものと誤認させないのは画面の責任**。
/// `meta.today` は計算に使った基準日で、**シートを作り直した日時とは別物**。
/// シートは手で作り直しているので、基準日だけ今日になっていて中身は何日も前、
/// ということが実際に起きる。だから両方を返す。
///
/// 取れないときは `null` を返す。**推測で埋めない**（埋めると嘘になる）。
/// 集計側（`build_*`）ではなくここで足しているのは、集計は fixture でも
/// 同じ値を返してほしいのに対し、鮮度は取ってきたシートの性質だから。
///
/// 🔴 **母集団（`population`）もここで足す。** 画面ごとに数えると、タブによって
/// 母集団が違う画面に戻ってしまう（実測で②593件・③703件と食い違っていた）。
pub(crate) fn freshen(mut v: Value, sheets: &Sheets, today: NaiveDate) -> Value {
    // 🔴 母集団は**ここで1回だけ**作って全部の画面に載せる。
    //    画面ごとに数えると、タブによって数が違う画面に戻る。
    if let Some(o) = v.as_object_mut() {
        o.insert(
            "population".into(),
            serde_json::to_value(super::population_of(&sheets.deal)).unwrap_or(Value::Null),
        );
    }
    let at = super::generated_at(&sheets.meta);
    let age = super::generated_age_days(&sheets.meta, today);
    if let Some(m) = v.get_mut("meta").and_then(Value::as_object_mut) {
        super::freshness_watchdog::add_meta(m);
        // 日ごとの台帳 (応募・面接・採用) が止まっていないか
        crate::consulting_snapshot::add_meta(m);
        // 夜の更新 (CS_夜の記録) の直近の夜がうまくいかなかったときだけ 1 行
        if let Some(t) = super::night_issue() {
            m.insert("night_issue".into(), json!(t));
        }
        // 台帳 (Mac) が足す行が古いままのときだけ 1 行
        if let Some(t) = super::extras_note(&sheets.meta) {
            m.insert("extras_note".into(), json!(t));
        }
        // 依頼日を全画面で同じJSTの今日と比べられるようにする。
        m.insert("today".into(), json!(today.to_string()));
        m.insert("zoom_status".into(), json!(sheets.zoom_status()));
        m.insert(
            "zoom_last_success_at".into(),
            json!(sheets.zoom_last_success_at()),
        );
        m.insert(
            "generated_at".into(),
            at.map(Value::String).unwrap_or(Value::Null),
        );
        m.insert(
            "generated_age_days".into(),
            age.map(Value::from).unwrap_or(Value::Null),
        );
        // 🔴 元データを取った時刻。シートを作り直した時刻とは**別物**。
        //    古い JSON を詰め直すと generated_at だけ新しくなるので、
        //    「何日前のデータか」はこちらで数える。
        m.insert(
            "source_as_of".into(),
            super::data_as_of(&sheets.meta)
                .map(Value::String)
                .unwrap_or(Value::Null),
        );
        m.insert(
            "source_age_days".into(),
            super::data_age_days(&sheets.meta, today)
                .map(Value::from)
                .unwrap_or(Value::Null),
        );
        // 🔴 HubSpot へのリンク（表の案件名の横の「HS」・案件の詳細の「HubSpot で開く」）に使う
        //    portal_id。取引ID（deal_id）は HubSpot の取引IDそのものなので、これだけあれば
        //    取引ページへ飛べる（2026-09-28 UI/UX 改善 S-5）。全 API の meta に載せて、
        //    画面は最初に来た応答から覚える。
        m.insert(
            "hubspot_portal_id".into(),
            Value::String(hubspot_portal_id()),
        );
        // 自動更新の予定（例「毎日 21:30」）。CS_メタ か環境変数から。無ければ null で、
        // 画面は時刻を言わない（S-9。直書きすると、スケジューラを変えたときに画面が嘘をつく）
        m.insert(
            "update_schedule".into(),
            super::update_schedule(&sheets.meta)
                .map(Value::String)
                .unwrap_or(Value::Null),
        );
    }
    v
}

// HubSpot の portal_id（環境変数 `HUBSPOT_PORTAL_ID`、未設定・空白なら既定値 23708633）。
// 実装と経緯のコメントは共通モジュール `crate::hubspot::deep_link` に移した。
pub(crate) use crate::hubspot::deep_link::hubspot_portal_id;
#[cfg(test)]
pub(super) use crate::hubspot::deep_link::{hubspot_portal_id_from, HUBSPOT_PORTAL_ID_DEFAULT};

// ================================================================ 集計

/// 代表値ひとそろい。**n を必ず持つ**（母数を添えずに中央値だけ出さない）。
#[derive(Debug, Serialize)]
pub struct Box5 {
    pub n: usize,
    pub min: f64,
    pub q1: f64,
    pub median: f64,
    pub q3: f64,
    pub max: f64,
    pub mean: f64,
}

/// 中央値。**偶数個なら中2つの平均**（`box5` と同じ約束。モックの `statistics.median`）。
///
/// 🔴 `v[v.len() / 2]` と書かない。偶数個のとき上側の値になり、`box5` の中央値と
/// 食い違う（担当の交代・採用単価の進捗帯で実際にそうなっていた）。
/// 並べ替えてから渡すこと。空なら `None`。
fn median_sorted(vs: &[f64]) -> Option<f64> {
    let n = vs.len();
    if n == 0 {
        None
    } else if n.is_multiple_of(2) {
        Some((vs[n / 2 - 1] + vs[n / 2]) / 2.0)
    } else {
        Some(vs[n / 2])
    }
}

/// 並べ替えてから中央値を取る。
pub(super) fn median_of(mut vs: Vec<f64>) -> Option<f64> {
    vs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    median_sorted(&vs)
}

/// 非空の値だけから代表値を作る。1件も無ければ `None`（0 を返さない）。
fn box5(mut vs: Vec<f64>) -> Option<Box5> {
    if vs.is_empty() {
        return None;
    }
    vs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = vs.len();
    // モック(Python)と同じ nearest-rank。補間しない。
    let q = |p: f64| vs[(((n as f64) * p) as usize).min(n - 1)];
    Some(Box5 {
        n,
        min: vs[0],
        q1: q(0.25),
        median: median_sorted(&vs)?,
        q3: q(0.75),
        max: vs[n - 1],
        mean: vs.iter().sum::<f64>() / n as f64,
    })
}

/// 満了月ごとの継続率。
///
/// 定義は `call-quality-metrics` スキルで 2026-09-20 に確定済み。再導出しない。
///   - 母数 = 満了月が該当月 かつ 決着済み（継続／解約／充足）
///   - 充足は**分母に入れる**
///   - オプション契約は母数に入れない
///   - 結果待ちは分母に入れない（件数だけ別に返す）
fn monthly_retention(deals: &[Deal]) -> Value {
    #[derive(Default)]
    struct M {
        keep: usize,
        cancel: usize,
        fill: usize,
        pending: usize,
    }
    let mut by_month: BTreeMap<String, M> = BTreeMap::new();
    let mut no_expiry = 0usize;

    for d in deals {
        // オプションは `deals_of` の時点で落ちている。ここは保険。
        debug_assert!(
            !d.is_excluded(),
            "外すはずの取引が母数に残っている: {}",
            d.name
        );
        let Some(month) = d.manryou_month() else {
            no_expiry += 1;
            continue;
        };
        let e = by_month.entry(month.to_string()).or_default();
        match super::outcome_of(&d.stage) {
            Outcome::Keep => e.keep += 1,
            Outcome::Cancel => e.cancel += 1,
            Outcome::Fill => e.fill += 1,
            Outcome::Pending => e.pending += 1,
        }
    }

    let rows: Vec<Value> = by_month
        .iter()
        .map(|(month, m)| {
            let denom = m.keep + m.cancel + m.fill;
            json!({
                "month": month,
                "keep": m.keep,
                "cancel": m.cancel,
                "fill": m.fill,
                "denom": denom,
                "pending": m.pending,
                // 決着0件なら空。0% にしない。
                "rate": rate(m.keep as f64, denom as f64),
                // 充足（採れて終わった）を分母から外した継続率。**主の数字にはしない**（比較のためだけに返す）。
                // 主の `rate` は充足も分母に入れる（確定した定義）。ここは 継続 ÷（継続 ＋ 解約）
                "rate_excl_fill": rate(m.keep as f64, (m.keep + m.cancel) as f64),
            })
        })
        .collect();

    json!({
        "rows": rows,
        "no_expiry": no_expiry,
        // 外したオプションの件数は `population`（全画面共通）に入っている
        "denominator_label": "満了月が該当月で結果が出た（継続＋解約＋充足）。オプション契約は除く",
    })
}

/// 継続回数ごとの解約率と代表値。
///
/// 解約率の分子は **解約 + 充足**、分母は **決着済み（継続＋解約＋充足）**。
/// 充足を外さないのが確定した定義（外すと継続0回は 58.1%→46.9% に見える）。
/// 🔴 これは継続回数の軸。「初回契約」（売上回数が1回）とは別なので、継続0回を「初回」と書かない（2026-11-10）。
/// 充足を除いた値（`cancel_rate_excl_fill`）は 解約 ÷（継続＋解約）。充足は「採れて終わった」として別に数え、
/// 分子にも分母にも入れない（`rate_excl_fill` の 継続 ÷（継続＋解約）と同じ分母）。比べるためだけに返す。
fn by_renewal(deals: &[Deal], exclude_right_censored: bool) -> Vec<Value> {
    let mut groups: BTreeMap<i64, Vec<&Deal>> = BTreeMap::new();
    for d in deals {
        if let Some(r) = d.renewal_no {
            groups.entry(r).or_default().push(d);
        }
    }

    groups
        .iter()
        .map(|(no, ds)| {
            let n = ds.len();
            let n_active = ds.iter().filter(|d| d.is_active).count();
            let count = |o: Outcome| {
                ds.iter()
                    .filter(|d| super::outcome_of(&d.stage) == o)
                    .count()
            };
            let keep = count(Outcome::Keep);
            let cancel = count(Outcome::Cancel);
            let fill = count(Outcome::Fill);
            let pending = count(Outcome::Pending);
            // 🔴 解約率の分母は**決着済み（継続＋解約＋充足）**。結果待ちは入れない。
            //    以前は `n`（その継続回数の全取引）で割っていて、稼働中が分母に入っていた。
            //    実測（fixture・オプション除外後）で継続0回は n=1,914 のうち結果待ち 264件、
            //    解約＋充足 959件 → 50.1% と出ていたが、決着済み 1,650件で割ると 58.1%。
            let denom = keep + cancel + fill;

            // 代表値だけ右側打ち切りを外せる。解約率の母数は外さない
            // （解約したかどうかは打ち切りに関係なく確定している）。
            let stat_src: Vec<&Deal> = ds
                .iter()
                .copied()
                .filter(|d| !exclude_right_censored || !d.right_censored)
                .collect();
            let pick = |f: &dyn Fn(&Deal) -> Option<f64>| {
                box5(stat_src.iter().filter_map(|d| f(d)).collect())
            };

            json!({
                "renewal_no": no,
                "n": n,
                "n_active": n_active,
                "keep": keep,
                "cancel": cancel,
                "fill": fill,
                // 結果待ち。解約率の分母には入れない（件数だけ返す）
                "pending": pending,
                "denom": denom,
                // 分子は解約＋充足。母数は決着済み（継続＋解約＋充足）。
                "cancel_rate": rate((cancel + fill) as f64, denom as f64),
                // 充足（採れて終わった）を分子にも分母にも入れない値。**画面の主値にはしない**（比較のためだけに返す）。
                // 解約 ÷（継続＋解約）。月次の継続率の `rate_excl_fill`（継続 ÷（継続＋解約））と同じ分母にそろえてある
                "cancel_rate_excl_fill": rate(cancel as f64, (keep + cancel) as f64),
                "n_stats": stat_src.len(),
                "oubo": pick(&|d| d.oubo),
                "mensetu": pick(&|d| d.mensetu),
                "syoudaku": pick(&|d| d.syoudaku),
                "amount": pick(&|d| d.amount),
                "contract_period": pick(&|d| d.contract_period),
                "oubo_per_posting": pick(&|d| d.oubo_per_posting()),
                "rate_tassei": pick(&|d| d.rate_tassei()),
            })
        })
        .collect()
}

/// 欠測の偏り。
///
/// **これを隠すと判断を誤る。** うまくいかなかった契約ほど成果が記録されて
/// いない可能性があり、「継続するほど成果が良い」という相関を押し上げる方向に効く。
/// 結果（継続／解約／充足／結果待ち）ごとに記入率を出して、偏りを目で見えるようにする。
fn missingness(deals: &[Deal]) -> Vec<Value> {
    let fields: &[(&str, &dyn Fn(&Deal) -> Option<f64>)] = &[
        ("oubo", &|d: &Deal| d.oubo),
        ("mensetu", &|d: &Deal| d.mensetu),
        ("syoudaku", &|d: &Deal| d.syoudaku),
        ("saiyomokuhyou", &|d: &Deal| d.saiyomokuhyou),
        ("keisaisu", &|d: &Deal| d.keisaisu),
    ];
    let groups: &[(&str, Outcome)] = &[
        ("継続済", Outcome::Keep),
        ("解約", Outcome::Cancel),
        ("充足", Outcome::Fill),
        ("まだ結果が出ていない", Outcome::Pending),
    ];

    let mut out = Vec::new();
    for (glabel, g) in groups {
        let ds: Vec<&Deal> = deals
            .iter()
            .filter(|d| super::outcome_of(&d.stage) == *g)
            .collect();
        for (flabel, f) in fields {
            let filled = ds.iter().filter(|d| f(d).is_some()).count();
            out.push(json!({
                "group": glabel,
                "field": flabel,
                "n": ds.len(),
                "filled": filled,
                "fill_rate": rate(filled as f64, ds.len() as f64),
            }));
        }
    }
    out
}

/// タブ②「継続回数 × 成果」の中身をまるごと作る。
///
/// `renewal()` から切り出してあるのは、**実データのシートを読んで
/// モックの数字と突き合わせるテストを書くため**。
pub fn build_renewal(sheets: &Sheets, exclude_right_censored: bool) -> Value {
    let deals = deals_of(&sheets.deal);
    let right_censored_n = deals.iter().filter(|d| d.right_censored).count();

    json!({
        "meta": {
            "n_deals": deals.len(),
            "right_censored_n": right_censored_n,
            "exclude_right_censored": exclude_right_censored,
            "all_cached": sheets.all_cached,
        },
        "monthly_retention": monthly_retention(&deals),
        "by_renewal": by_renewal(&deals, exclude_right_censored),
        "missingness": missingness(&deals),
    })
}

// ================================================================ タブ8 成果

/// 目標に対する進捗。
///
/// 🔴 **目標が入っていない取引は「達成率0%」ではない。母数に入れない。**
/// 稼働中で `saiyomokuhyou` が入っているのは半分ほどしかない。
/// 出せる分だけ出し、出していない分の件数を必ず添える。
fn goal_of(pop: &[&Deal]) -> Value {
    let has: Vec<&&Deal> = pop
        .iter()
        .filter(|d| matches!(d.saiyomokuhyou, Some(v) if v > 0.0))
        .collect();
    let both: Vec<&&&Deal> = has.iter().filter(|d| d.syoudaku.is_some()).collect();
    let mut vs: Vec<f64> = both.iter().filter_map(|d| d.rate_tassei()).collect();
    vs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    let (mut b100, mut b50, mut b1, mut b0) = (0usize, 0usize, 0usize, 0usize);
    for v in &vs {
        if *v >= 1.0 {
            b100 += 1;
        } else if *v >= 0.5 {
            b50 += 1;
        } else if *v > 0.0 {
            b1 += 1;
        } else {
            b0 += 1;
        }
    }
    let median = median_sorted(&vs);

    // 🔴 目標はあるが採用数が空の取引。以前はどの帯にも入らず、帯を足しても
    //    見出しの母数（pop）にならなかった。「0%（実績ゼロ）」には落とさない
    //    （空は 0 ではない）。未記入として別の帯に置く。
    let no_result = has.len() - both.len();
    json!({
        "pop": pop.len(),
        "has_goal": has.len(),
        "both": both.len(),
        "no_result": no_result,
        "median": median,
        "fill_rate": rate(has.len() as f64, pop.len() as f64),
        // 帯の合計は必ず pop になる（tests.rs で固定）
        "bands": [
            {"label": "100%以上", "n": b100},
            {"label": "50〜100%", "n": b50},
            {"label": "1〜50%", "n": b1},
            {"label": "0%（実績ゼロ）", "n": b0},
            // 🔴 目標はあるが承諾数が空の取引。以前はどの帯にも入らず、帯の合計が pop に
            // 足りなかった（fixture 稼働中: 帯 345 + 未記入 253 = 598 / pop 604。6 件が消えていた）。
            // 達成率は出せないので 0% には入れず、別の帯で件数だけ出す。
            // rust / view の両チームが同じ帯を足していたので1本にまとめた。ラベルは画面
            // （goalBandColor / 注記の件数）が前方一致で読む「承諾数が空」を使う。
            // 件数は no_result（= has − both。rate_tassei は両方あれば必ず Some なので has − vs と同じ）
            {"label": "承諾数が空（目標はある）", "n": no_result},
            {"label": "未記入（目標が無い）", "n": pop.len() - has.len()},
        ],
    })
}

/// 求人票あたりの応募効率（`oubo / keisaisu`）を、結果の3群で比べる。
///
/// 🔴 **掲載数が空の取引はこの図に入れない。** 0件として扱うと、未入力が
/// 「効率が悪い」に化ける。
///
/// 🔴 資料の「失敗解約の最強識別子（per-posting 8.1 が 継続 14.5 を大きく下回る）」について。
/// 以前は「継続した / 稼働中」に結果待ちを混ぜていて、中央値の差がほとんど無く
/// 「再現しない」と書いていた。**結果待ちを外して決着の3群で比べ直すと差が出る**
/// （fixture: 継続 n=742 平均12.9 中央値7.5 ／ 解約 n=529 平均8.4 中央値5.0 ／
///   充足 n=142 平均16.5 中央値10.0。外した結果待ち 540件は平均6.7 中央値3.0、2026-09-23）。
/// 向きも大きさも資料に近いが、平均は外れ値に引かれる（中央値は 7.5 対 5.0）。
/// **単独で解約を見分けられるかは、ここからは言えない**（群の代表値を比べただけ）。
fn efficiency(deals: &[Deal], act: &[&Deal]) -> Value {
    let mut keizoku = Vec::new();
    let mut kaiyaku = Vec::new();
    let mut juusoku = Vec::new();
    // 🔴 結果待ちを「継続した」に混ぜない。以前は `_ => 継続` で、稼働中など
    //    結果がまだ出ていない取引が「継続した / 稼働中」の群に入っていた。
    //    決着の3群で比べ、結果待ちは件数だけ返す（未確定の点で比べない）。
    let mut pending = 0usize;
    for d in deals {
        let Some(v) = d.oubo_per_posting() else {
            continue;
        };
        match super::outcome_of(&d.stage) {
            Outcome::Keep => keizoku.push(v),
            Outcome::Fill => juusoku.push(v),
            Outcome::Cancel => kaiyaku.push(v),
            Outcome::Pending => pending += 1,
        }
    }
    json!({
        "groups": [
            {"label": "継続した", "box": box5(keizoku)},
            {"label": "解約した", "box": box5(kaiyaku)},
            {"label": "充足（採れて終わった）", "box": box5(juusoku)},
        ],
        "n_pending_excluded": pending,
        "has_keisaisu_all":
            deals.iter().filter(|d| matches!(d.keisaisu, Some(v) if v > 0.0)).count(),
        "has_keisaisu_act":
            act.iter().filter(|d| matches!(d.keisaisu, Some(v) if v > 0.0)).count(),
        "n_all": deals.len(),
        "n_act": act.len(),
        "caveat": "掲載数が空の取引は入っていません（0件として扱うと、未入力が「効率が悪い」に化けます）",
    })
}

/// リスクは2軸だけ。
///
/// 4軸のうち2つを**意図的に外している**（手抜きではない）:
///   1. 関係性（NPS）… 中身は「最新NPS 5以下」単独。NPS が稼働中の 46.4% にしか
///      無く、半分の顧客では構造的に発火しない。常に非赤の軸は「問題ない」と読まれる
///   2. モデル（churn予測）… 本番が StratifiedKFold のままで、同じ顧客が継続契約で
///      複数の取引を持つため AUC が上振れする。説明できない順位は現場に出せない
///
/// 🔴 **3軸目の「無い」を一括で扱わない。** 2つの状態を分ける:
///   - 接触の記録が1つも無い … 真の未測定 → **赤にしない**
///   - 記録はあるが契約後がゼロ … **赤のまま**（いちばん拾うべきもの）
pub(super) fn risk(
    act: &[&Deal],
    // 取引に付いている接触 (`contacts_by_deal`)。記録が 1 つも無いかを見る
    raw: &HashMap<String, Vec<NaiveDate>>,
    // その契約の接触 (`contract_contacts`)。最後の接触の日を見る
    contacts: &HashMap<String, Vec<NaiveDate>>,
    today: NaiveDate,
    contacts_known: bool,
) -> Value {
    let mut rows = Vec::new();
    // (白, 赤, 未測定)
    let mut a3 = (0usize, 0usize, 0usize);
    let mut a4 = (0usize, 0usize, 0usize);
    let mut band = [0usize; 3];

    for d in act {
        let start = date10(&d.contract_start_date);
        let all = contacts.get(&d.id);
        let n_contact = all
            .map_or(0, Vec::len)
            .max(raw.get(&d.id).map_or(0, Vec::len));
        let last_post = match (all, start) {
            (Some(v), Some(st)) => v.iter().filter(|x| **x >= st).max().copied(),
            _ => None,
        };

        let (ax3, ax3w) = if !contacts_known {
            a3.2 += 1;
            ("未測定", "Zoom の開催記録が未取得".to_string())
        } else if n_contact == 0 {
            a3.2 += 1;
            ("未測定", "接触の記録が1つも無い".to_string())
        } else if start.is_none() {
            // 🔴 開始日が空だと「契約後」を切り出せない。以前は下の「契約後に一度も接触していない」に
            //    落ちていて、表でも「接触の記録 N件・すべて契約前」と言い切っていた（2026-09-24 検証）。
            //    赤か未測定かは数え方の判断なので、ここでは赤のまま（件数を動かさない）で、文だけ本当のことにする
            a3.1 += 1;
            (
                "赤",
                "契約開始日が空で、契約後の接触を切り出せない".to_string(),
            )
        } else if last_post.is_none() {
            a3.1 += 1;
            ("赤", "契約後に一度も接触していない".to_string())
        } else {
            let dd = (today - last_post.expect("直前で None を除いている")).num_days();
            if dd > 30 {
                a3.1 += 1;
                ("赤", format!("契約後の最終接触から {dd}日"))
            } else {
                a3.0 += 1;
                ("白", format!("契約後の最終接触から {dd}日"))
            }
        };

        let expiry = date10(&d.contract_expiration_date);
        let (ax4, days_to_expiry) = match (expiry, d.amount) {
            (Some(ed), Some(amt)) => {
                let dte = (ed - today).num_days();
                // 満了60日以内 かつ 50万円以上。必要プロパティは100%入っている
                if (0..=60).contains(&dte) && amt >= 500_000.0 {
                    a4.1 += 1;
                    ("赤", Some(dte))
                } else {
                    a4.0 += 1;
                    ("白", Some(dte))
                }
            }
            _ => {
                a4.2 += 1;
                ("未測定", None)
            }
        };

        let b = usize::from(ax3 == "赤") + usize::from(ax4 == "赤");
        band[b] += 1;
        if b == 2 {
            rows.push(json!({
                "deal_id": d.id,
                "name": d.name,
                "stage": d.stage_label,
                "amount": d.amount,
                "days_to_expiry": days_to_expiry,
                "ax3w": ax3w,
                "n_contact": n_contact,
                // 契約後ゼロは別に立てる。いちばん拾うべきもの
                // 開始日が空の行は「契約後」を判定できないので立てない（no_start で別に立てる）
                "never_after_start": start.is_some() && last_post.is_none() && n_contact > 0,
                "no_start": start.is_none(),
            }));
        }
    }

    // 金額が大きい順。**機械が付けた順であって、優先順位そのものではない**
    rows.sort_by(|x, y| {
        y["amount"]
            .as_f64()
            .unwrap_or(-1.0)
            .partial_cmp(&x["amount"].as_f64().unwrap_or(-1.0))
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    json!({
        "n_act": act.len(),
        "ax3": {
            "白": a3.0, "赤": a3.1, "未測定": a3.2,
            "rule": "契約後の最終接触から30日超。接触＝MTG または60秒超の通話（メールは数えない）。その契約の期間の接触だけを数えます（前の契約の接触は前の契約に数えます）",
        },
        "ax4": {
            "白": a4.0, "赤": a4.1, "未測定": a4.2,
            "rule": "満了60日以内 かつ 50万円以上",
        },
        "bands": [
            {"label": "0＝安定", "n": band[0]},
            {"label": "1＝要注意", "n": band[1]},
            {"label": "2＝最優先", "n": band[2]},
        ],
        "top": rows,
        "order_note": "この並びは機械が付けた順（金額順）。手を打つかどうかは中身を読んで決めること",
    })
}

/// タブ8「成果」の中身。
///
/// `today` を引数で受けるのは、**同じ日で何度でも再現できるようにする**ため
/// （リスクの2軸はどちらも今日からの日数で決まる）。
pub fn build_outcome(sheets: &Sheets, today: NaiveDate) -> Value {
    let deals = deals_of(&sheets.deal);
    let act: Vec<&Deal> = deals.iter().filter(|d| d.is_active).collect();
    let all: Vec<&Deal> = deals.iter().collect();
    let (raw, n_call, n_mtg) = contacts_by_deal(&sheets.call, &sheets.factual_mtg());
    let contacts =
        super::contract_contacts(&sheets.deal, &sheets.call, &sheets.factual_mtg(), today);

    json!({
        "meta": {
            "today": today.to_string(),
            "n_deals": deals.len(),
            "n_active": act.len(),
            "all_cached": sheets.all_cached,
        },
        "contact_source": {
            "calls_over_threshold": n_call,
            "mtgs_linked": sheets.contact_count(n_mtg),
            "deals_with_contact": sheets.contact_count(raw.len()),
            "threshold_sec": super::CONTACT_SEC,
        },
        "goal_all": goal_of(&all),
        "goal_act": goal_of(&act),
        "efficiency": efficiency(&deals, &act),
        "risk": risk(&act, &raw, &contacts, today, sheets.contacts_known()),
    })
}

// ================================================================ タブ1 いま見るべき顧客

/// 顧客ぜんたいの形。**母数を必ず添える**。
fn shape(cust: &[super::Customer], hp: &super::HoujinPopulation) -> Value {
    let disp: Vec<&super::Customer> = cust.iter().filter(|c| c.is_display_target).collect();
    let mut ltv: Vec<f64> = disp.iter().filter_map(|c| c.ltv).collect();
    ltv.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let multi = disp
        .iter()
        .filter(|c| matches!(c.kyoten_unique, Some(k) if k >= 2.0))
        .count();
    json!({
        // `CS_顧客` の行数そのもの（データの点検で使う。画面の「法人 N」には使わない）
        "n_all": cust.len(),
        // 🔴 画面の「法人 N」。法人番号で見る・本部アプローチの「全 N 法人」と同じ母数
        //    （`houjin_population` の `main`。オプション契約しか持たない法人を外す）。
        //    以前は画面が `n_all`（1,649）を出していて、同じダッシュボードの 1,646 と合わなかった（F4）
        "n_houjin": hp.main.len(),
        "n_houjin_option_only": hp.option_only,
        "n_display": disp.len(),
        "display_label": "稼働中の取引を持つ法人",
        "ltv": box5(ltv),
        "multi_site": multi,
        "multi_site_note": "拠点が2つ以上ある法人。決裁は事業所単位なので、1本の線にまとめない",
    })
}

/// 定期NPSが低い顧客を名指しする。
///
/// 🔴 **リスクの軸には入れない。** NPS は稼働中の半分にしか無く、
/// 半分の顧客では構造的に発火しないため、軸に混ぜると「問題ない」と誤読される。
/// 独立した指標として、**母数（何件に入っているか）を必ず添えて**出す。
fn nps_low(
    act: &[&Deal],
    nps: &HashMap<String, (String, f64)>,
    contacts: &HashMap<String, Vec<NaiveDate>>,
    today: NaiveDate,
    sheets: &Sheets,
) -> Value {
    let mut rows = Vec::new();
    let mut have = 0usize;
    let mut dist: BTreeMap<i64, usize> = BTreeMap::new();
    for d in act {
        let Some((month, v)) = nps.get(&d.id) else {
            continue;
        };
        have += 1;
        dist.entry(*v as i64).and_modify(|x| *x += 1).or_insert(1);
        if *v > super::NPS_LOW {
            continue;
        }
        let n_contact = contacts.get(&d.id).map(|v| v.len()).unwrap_or(0);
        let days_to_expiry =
            super::date10(&d.contract_expiration_date).map(|ed| (ed - today).num_days());
        rows.push(json!({
            "deal_id": d.id,
            "name": d.name,
                "stage": d.stage_label,
            "nps": v,
            "nps_month": month,
            "amount": d.amount,
            "days_to_expiry": days_to_expiry,
            "n_contact": sheets.contact_count(n_contact),
            // 接触の記録が1つも無いものは別に立てる（赤ではなく未測定）
            "no_contact_record": sheets.contacts_known().then_some(n_contact == 0),
            "contact_early": super::contact_early(date10(&d.contract_start_date), today),
            "not_started": date10(&d.contract_start_date).is_some_and(|st| st > today),
        }));
    }
    rows.sort_by(|a, b| {
        a["nps"]
            .as_f64()
            .unwrap_or(99.0)
            .partial_cmp(&b["nps"].as_f64().unwrap_or(99.0))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                b["amount"]
                    .as_f64()
                    .unwrap_or(-1.0)
                    .partial_cmp(&a["amount"].as_f64().unwrap_or(-1.0))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    json!({
        "threshold": super::NPS_LOW,
        "n": rows.len(),
        "n_have_nps": have,
        "n_act": act.len(),
        // 🔴 率だけ出さない。何件に入っているかを必ず添える
        "coverage": rate(have as f64, act.len() as f64),
        "dist": dist.iter().map(|(v, n)| json!({"v": v, "n": n})).collect::<Vec<_>>(),
        "rows": rows,
        "note": "満足度（顧客に聞いた点数）はリスクの軸に入れていません。稼働中の半分にしか無く、半分の顧客では構造的に発火しないためです。独立した指標として出しています",
    })
}

/// 採用単価の悪化。
///
/// 🔴 **拠点ごとに見る。** 決裁は事業所単位で、9拠点ぶんを1本につなぐと
/// 拠点間のばらつきが「時間の悪化」に見えてしまう。
/// 🔴 **未確定（右側打ち切り）の点で悪化を判定しない。** 稼働中の契約は
/// 金額が丸ごと乗っているのに採用数がまだ伸びていないので、必ず高く出る。
fn cpa_worsening(deals: &[Deal]) -> Value {
    // 拠点キー → 契約開始順の採用単価
    let mut by_site: BTreeMap<String, Vec<(String, f64, bool)>> = BTreeMap::new();
    // 🔴 拠点キーが空の取引は判定に使わない（件数だけ返す）。以前は
    //    「(拠点不明) 法人番号」で1本にまとめていて、同じ法人の別々の拠点を
    //    1本の線で比べていた（決裁は事業所単位、の規律に反する）。
    //    法人番号まで空だと、全法人の拠点不明が1本になっていた。
    let mut no_site = 0usize;
    // 拠点キー → 表示名（照合用のキーは人が読む名前ではない）。
    // 表示名が空の拠点は入れない（キーで埋めない。行の `site_name` は null になる）
    let mut site_name: HashMap<String, String> = HashMap::new();
    for d in deals {
        let Some(v) = cpa(d) else { continue };
        if d.kyoten_key.is_empty() {
            no_site += 1;
            continue;
        }
        if let Some(nm) = d.site_name() {
            site_name
                .entry(d.kyoten_key.clone())
                .or_insert_with(|| nm.to_string());
        }
        by_site.entry(d.kyoten_key.clone()).or_default().push((
            d.contract_start_date.clone(),
            v,
            d.right_censored,
        ));
    }

    let mut worse = 0usize;
    let mut judged = 0usize;
    let mut skipped_censored = 0usize;
    let mut rows = Vec::new();
    for (site, mut pts) in by_site {
        pts.sort_by(|a, b| a.0.cmp(&b.0));
        // 判定に使うのは確定した点だけ
        let fixed: Vec<&(String, f64, bool)> = pts.iter().filter(|p| !p.2).collect();
        if fixed.len() < 2 {
            if pts.len() >= 2 {
                skipped_censored += 1;
            }
            continue;
        }
        judged += 1;
        let a = fixed[fixed.len() - 2].1;
        let b = fixed[fixed.len() - 1].1;
        if b > a {
            worse += 1;
            rows.push(json!({
                "site": site,
                "site_name": site_name.get(&site),
                "prev": a,
                "last": b,
                "ratio": if a > 0.0 { Some(b / a) } else { None },
                "n_points": fixed.len(),
            }));
        }
    }
    rows.sort_by(|x, y| {
        y["ratio"]
            .as_f64()
            .unwrap_or(0.0)
            .partial_cmp(&x["ratio"].as_f64().unwrap_or(0.0))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    rows.truncate(60);
    json!({
        "judged": judged,
        "worse": worse,
        "worse_rate": rate(worse as f64, judged as f64),
        "skipped_censored": skipped_censored,
        "skipped_no_site": no_site,
        "truncated": worse > rows.len(),
        "rows": rows,
        "note": "採用単価 ＝ 契約総額 ÷ 採用数。拠点ごとに、確定した直近2点で比べています。未確定（稼働中）の点は判定に使っていません（金額は丸ごと乗るのに採用数がまだ伸びず、必ず高く出るため）",
    })
}

/// MTG が「実施された事実」を2層に分けて出す。
///
/// 🔴 **同じ確かさで並べない。**
///   - Zoom 録画がある … **事実**。中身も読める
///   - メールから起こした日付 … **推定**（±1日で 83.3%・母数636件）
/// 1つの率にまとめると、推定が事実の顔をする。
fn mtg_layers(act: &[&Deal], mtg: &SheetData, mail: &SheetData) -> Value {
    let mut with_rec: HashSet<&str> = HashSet::new();
    for row in &mtg.rows {
        let d = mtg.get(row, "deal_id");
        if !d.is_empty() {
            with_rec.insert(d);
        }
    }
    let mut with_mail: HashSet<&str> = HashSet::new();
    let mut n_mail_rows = 0usize;
    for row in &mail.rows {
        let d = mail.get(row, "deal_id");
        // 「実施」だけを事実の層に寄せる。予定・候補は実施ではない
        if !d.is_empty() && mail.get(row, "kind") == "実施" {
            with_mail.insert(d);
            n_mail_rows += 1;
        }
    }
    let both = act
        .iter()
        .filter(|d| with_rec.contains(d.id.as_str()) && with_mail.contains(d.id.as_str()))
        .count();
    let only_rec = act
        .iter()
        .filter(|d| with_rec.contains(d.id.as_str()) && !with_mail.contains(d.id.as_str()))
        .count();
    let only_mail = act
        .iter()
        .filter(|d| !with_rec.contains(d.id.as_str()) && with_mail.contains(d.id.as_str()))
        .count();
    let neither = act.len() - both - only_rec - only_mail;
    json!({
        "n_act": act.len(),
        "fact_recording": {
            "label": "Zoom録画がある（事実・中身も読める）",
            "n": both + only_rec,
            "rate": rate((both + only_rec) as f64, act.len() as f64),
        },
        "estimated_mail": {
            "label": "メールから起こした実施日（推定・±1日で83.3%）",
            "n": both + only_mail,
            "rate": rate((both + only_mail) as f64, act.len() as f64),
            "rows": n_mail_rows,
        },
        "both": both,
        "only_recording": only_rec,
        "only_mail": only_mail,
        "neither": neither,
        "note": "2つを1つの率にまとめていません。録画は事実、メール由来は推定です",
    })
}

/// タブ1「いま見るべき顧客」の中身。
pub fn build_focus(sheets: &Sheets, today: NaiveDate) -> Value {
    let deals = deals_of(&sheets.deal);
    let act: Vec<&Deal> = deals.iter().filter(|d| d.is_active).collect();
    let cust = customers_of(&sheets.customer);
    let contacts =
        super::contract_contacts(&sheets.deal, &sheets.call, &sheets.factual_mtg(), today);
    let nps = latest_nps(&sheets.history);

    json!({
        "meta": {
            "today": today.to_string(),
            "n_deals": deals.len(),
            "n_active": act.len(),
            "all_cached": sheets.all_cached,
        },
        "shape": shape(&cust, &super::houjin_population(&sheets.deal)),
        "nps_low": nps_low(&act, &nps, &contacts, today, sheets),
        "cpa": cpa_worsening(&deals),
        "mtg_layers": mtg_layers(&act, &sheets.mtg, &sheets.mail_mtg),
    })
}

// ================================================================ タブ7 立ち上がり

/// 契約のどこにいるか。
///
/// 🔴 **経過月数ではなく、契約長に対する割合で見る。**
/// 同じ「3ヶ月目」でも、3ヶ月契約なら満了、12ヶ月契約なら序盤。
/// しきい値は検証済み: < 0.34 序盤 / < 0.67 中盤 / <= 1.05 終盤 / 超 満了超過。
/// 1.05 は満了直後の猶予。
fn phase_of(act: &[&Deal], today: NaiveDate) -> Value {
    // 🔴 並びは**時間の順**で返す。BTreeMap の文字コード順だと
    //    「中盤 → 出せない → 序盤 → 満了超過 → 終盤」になり、帯の図の並びと
    //    色の対応に意味が無くなっていた（画面は受け取った順に描く）。
    const ORDER: [&str; 5] = ["始めのほう", "半ば", "終わりのほう", "満了超過", "出せない"];
    let mut c: HashMap<&str, usize> = ORDER.iter().map(|l| (*l, 0)).collect();
    for d in act {
        let start = date10(&d.contract_start_date);
        let label = match (start, d.contract_period) {
            (Some(st), Some(p)) if p > 0.0 => {
                let elapsed = (today - st).num_days() as f64 / 30.4;
                let pct = elapsed / p;
                if pct < 0.34 {
                    "始めのほう"
                } else if pct < 0.67 {
                    "半ば"
                } else if pct <= 1.05 {
                    "終わりのほう"
                } else {
                    "満了超過"
                }
            }
            // 契約期間が空。**0 として「満了超過」に落とさない**
            _ => "出せない",
        };
        *c.get_mut(label).expect("label") += 1;
    }
    json!({
        "total": act.len(),
        "rows": ORDER.iter().map(|k| json!({"label": k, "n": c[k]})).collect::<Vec<_>>(),
        "rule": "契約長に対する割合。< 0.34 始めのほう / < 0.67 半ば / <= 1.05 終わりのほう / 超 満了超過。同じ3ヶ月目でも、3ヶ月契約なら満了・12ヶ月契約なら始めのほう",
    })
}

/// 契約開始から初回MTGまで。
///
/// 🔴 **この画面の初回MTGは MTG だけ。電話は入れていない**
/// （MTGと電話を束ねた「最終接触」はタブ8にある）。
/// 🔴 **単調ではない。** 相関であって因果ではない。
/// 🔴 解約率の分母を決着済みに直したら（2026-09-23）、以前の「遅い群が悪い」は読めなくなった。
///    fixture（基準日 2026-09-18）で 14日以内 49.7%（178/358）・15〜30日 36.7%（40/109）・
///    31〜60日 42.9%（63/147）・61日超 45.7%（91/199）。稼働中（結果待ち）を分母に入れていたとき
///    （32.7% / 26.5% / 36.6% / 42.3%）は、14日以内に若い契約が多く集まっていて低く見えていただけ。
fn first_mtg(deals: &[Deal], mtg_first: &HashMap<String, NaiveDate>) -> Value {
    let mut gaps: Vec<i64> = Vec::new();
    let mut pre = 0usize;
    // (n, 解約＋充足, 決着済み)
    // 🔴 解約率の分母は**決着済み（継続＋解約＋充足）**。以前は帯の全件（n）で割っていて、
    //    稼働中（結果待ち）が分母に入っていた。n は件数として別に返す。
    let mut buckets: BTreeMap<&str, (usize, usize, usize)> = BTreeMap::new();
    for label in ["14日以内", "15〜30日", "31〜60日", "61日超"] {
        buckets.insert(label, (0, 0, 0));
    }
    for d in deals {
        let (Some(st), Some(m)) = (date10(&d.contract_start_date), mtg_first.get(&d.id)) else {
            continue;
        };
        let g = (*m - st).num_days();
        if g < 0 {
            // 契約前のMTG。立ち上がりの速さには数えない（別に件数だけ出す）
            pre += 1;
            continue;
        }
        gaps.push(g);
        let label = if g <= 14 {
            "14日以内"
        } else if g <= 30 {
            "15〜30日"
        } else if g <= 60 {
            "31〜60日"
        } else {
            "61日超"
        };
        let e = buckets.get_mut(label).expect("label");
        e.0 += 1;
        match super::outcome_of(&d.stage) {
            Outcome::Cancel | Outcome::Fill => {
                e.1 += 1;
                e.2 += 1;
            }
            Outcome::Keep => e.2 += 1,
            Outcome::Pending => {}
        }
    }
    let stats = box5(gaps.iter().map(|x| *x as f64).collect());
    json!({
        "n": stats.as_ref().map(|s| s.n).unwrap_or(0),
        "pre_contract": pre,
        "stats": stats,
        "buckets": buckets.iter().map(|(k, (n, c, dn))| json!({
            "label": k, "n": n, "cancel": c,
            // 解約率の分母（決着済み）。結果待ち ＝ n − denom
            "denom": dn,
            // 決着0件なら空。0% にしない
            "cancel_rate": rate(*c as f64, *dn as f64),
        })).collect::<Vec<_>>(),
        "note": "MTG だけで、電話は入れていません。解約率は結果が出た（継続＋解約＋充足）を分母にしています。単調ではないので「早ければ良い」とも「遅ければ悪い」とも言えません（相関であって因果ではない）",
    })
}

/// 稼働中の初回契約で、MTG の記録がまだ見つからないもの（していないのではなく記録が欠けていると読む。2026-09-29 ユーザー。
/// 2026-10-01 に初回契約に限った判断であることを確かめた）。
/// 初回契約は HubSpot の取引の「売上回数」が 1 のもの（2026-11-10 ユーザー決定。前は継続回数 0 で見ていた）。
fn no_mtg(
    act: &[&Deal],
    mtg_first: &HashMap<String, NaiveDate>,
    today: NaiveDate,
    sales: &super::first_contract::SalesSnapshot,
) -> Value {
    // 紹介料の取引（マーケ関連・名前に「紹介料」）は、母集団（`deals_of`）の時点で外れている。
    // 外した件数は population の注記に出る。
    let first_time: Vec<&&Deal> = act.iter().filter(|d| sales.is_first(&d.id)).collect();
    // 売上回数を読めなかった稼働中の取引。初回契約に数えない（件数だけ出す）
    let unread = act.iter().filter(|d| sales.is_unread(&d.id)).count();
    let mut rows = Vec::new();
    for d in &first_time {
        if mtg_first.contains_key(&d.id) {
            continue;
        }
        let days = date10(&d.contract_start_date).map(|st| (today - st).num_days());
        rows.push(json!({
            "deal_id": d.id,
            "name": d.name,
                "stage": d.stage_label,
            "amount": d.amount,
            "days_since_start": days,
        }));
    }
    rows.sort_by(|a, b| {
        b["days_since_start"]
            .as_i64()
            .unwrap_or(-1)
            .cmp(&a["days_since_start"].as_i64().unwrap_or(-1))
    });
    json!({
        "first_active": first_time.len(),
        "sales_unread": unread,
        "n": rows.len(),
        "rate": rate(rows.len() as f64, first_time.len() as f64),
        "rows": rows,
        // 🔴 2026-09-29 ユーザーの判断（2026-10-01 再確認）: 初回契約で MTG をしないことは実務上ありえない。「していない」と読ませない。
        //    初回契約に限った判断（継続契約も含む MTG途絶の帯の no_record_note までは広げない）
        "note": "稼働中の初回契約（売上回数が1回）のうち、MTG の記録が1件も見つからないもの。初回契約で MTG をしないことは実務上ありません。\
    MTG はしていて、記録が欠けていると読みます\
    （欠ける理由の候補: MTG 台帳への反映の遅れ・録画なし・録画が取引に紐づいていない・メールに残っていない）",
    })
}

/// 取引ごとの初回MTG日（Zoom録画がある実データだけ）。
fn first_mtg_by_deal(mtg: &SheetData) -> HashMap<String, NaiveDate> {
    let mut out: HashMap<String, NaiveDate> = HashMap::new();
    for row in &mtg.rows {
        let deal = mtg.get(row, "deal_id");
        if deal.is_empty() {
            continue;
        }
        if let Some(d) = date10(mtg.get(row, "開催日")) {
            out.entry(deal.to_string())
                .and_modify(|x| {
                    if d < *x {
                        *x = d;
                    }
                })
                .or_insert(d);
        }
    }
    out
}

/// タブ7「立ち上がり」の中身。
///
/// 継続率と継続回数ごとの解約率は `build_renewal` が持っている
/// （画面側で同じ payload から描く。**同じ数字の作り方を2つ持たない**）。
pub fn build_rampup(sheets: &Sheets, today: NaiveDate) -> Value {
    build_rampup_with_sales(sheets, today, &Default::default())
}

/// 初回契約（売上回数が1回）の判定に `sales` を使う版。画面の API はこちら。
pub(super) fn build_rampup_with_sales(
    sheets: &Sheets,
    today: NaiveDate,
    sales: &super::first_contract::SalesSnapshot,
) -> Value {
    let deals = deals_of(&sheets.deal);
    let act: Vec<&Deal> = deals.iter().filter(|d| d.is_active).collect();
    let mf = first_mtg_by_deal(&sheets.mtg);

    json!({
        "meta": {
            "today": today.to_string(),
            "n_deals": deals.len(),
            "n_active": act.len(),
            "all_cached": sheets.all_cached,
        },
        "phase": phase_of(&act, today),
        "first_mtg": first_mtg(&deals, &mf),
        "no_mtg": no_mtg(&act, &mf, today, sales),
        "launch": launch_trend(sheets, &deals, today, sales),
    })
}

/// 初回契約の開始月ごとの、契約開始からの月別の応募数（立ち上がりの節の図）。
///
/// 元は `CS_プロパティ履歴` の `oubo`（取引の応募数の**累計**。月末の値が月ごとに入る）。
/// 月の応募数は、その月の累計から前の月の累計を引いて出す。HubSpot は呼ばない。
/// 🔴 横軸は暦の月（開始月を 1 か月目。顧客詳細の月次推移と同じ `month_index`）。同じ開始月の取引は
///    同じ暦の月に並ぶので、開始月ごとの線ならずれない。
/// 🔴 まだ終わっていない月（今月以降）は出さない。0 にもしない。
/// 🔴 取引の満了月より後は数えない。累計が持ち越されて 0 件の月に見えるのを避ける。
/// 🔴 記録が無い取引は母数に入れない（0 件の取引にしない）。最初の記録が開始月より後なら、
///    その記録の月の増えた分は分からないので、次の月から数える。
const LAUNCH_COHORTS: usize = 6;

/// 立ち上がりの図の開始月（直近 LAUNCH_COHORTS か月。古い順で、最後が一番新しい「終わった月」）。
/// 売上回数を読む取引の範囲（`first_contract::read_sales`）もこれで決める。
pub(super) fn launch_starts(today: NaiveDate) -> Vec<String> {
    let this_month = today.format("%Y-%m").to_string();
    // 一番新しい「終わった月」
    let last_full = {
        let (y, m) = super::ym_of(&this_month).expect("今月");
        if m == 1 {
            format!("{:04}-12", y - 1)
        } else {
            format!("{y:04}-{:02}", m - 1)
        }
    };
    let mut starts: Vec<String> = vec![last_full];
    while starts.len() < LAUNCH_COHORTS {
        let (y, m) = super::ym_of(&starts[0]).expect("開始月");
        starts.insert(
            0,
            if m == 1 {
                format!("{:04}-12", y - 1)
            } else {
                format!("{y:04}-{:02}", m - 1)
            },
        );
    }
    starts
}

fn launch_trend(
    sheets: &Sheets,
    deals: &[Deal],
    today: NaiveDate,
    sales: &super::first_contract::SalesSnapshot,
) -> Value {
    let series = super::series_of(&sheets.history);
    let starts = launch_starts(today);
    let last_full = starts.last().expect("開始月").clone();
    let mut out = Vec::new();
    let mut n_first_all = 0usize;
    // 対象の開始月に始まった取引のうち、売上回数を読めなかったもの（初回契約に数えない）
    let mut n_sales_unread = 0usize;
    let mut n_no_series = 0usize;
    let mut n_decrease = 0usize;
    for s in &starts {
        let in_month: Vec<&Deal> = deals
            .iter()
            .filter(|d| d.contract_start_date.get(..7) == Some(s.as_str()))
            .collect();
        n_sales_unread += in_month.iter().filter(|d| sales.is_unread(&d.id)).count();
        // 初回契約 = 売上回数が1回（2026-11-10 ユーザー決定。前は継続回数 0）
        let members: Vec<&Deal> = in_month
            .into_iter()
            .filter(|d| sales.is_first(&d.id))
            .collect();
        n_first_all += members.len();
        // 開始月から数えて、終わった月は何か月目まで
        let max_m = month_index(&format!("{s}-01"), &last_full).unwrap_or(0);
        // m ごとの (取引数, 応募数の合計)
        let mut acc: Vec<(usize, f64)> = vec![(0, 0.0); max_m.max(0) as usize];
        for d in &members {
            let Some(pts) = series.get(&(d.id.clone(), "oubo".to_string())) else {
                n_no_series += 1;
                continue;
            };
            if pts.is_empty() {
                n_no_series += 1;
                continue;
            }
            let until = match d.manryou_month() {
                Some(m) if m < last_full.as_str() => m.to_string(),
                _ => last_full.clone(),
            };
            let filled = super::fill_forward(pts, &until);
            let mut prev: Option<f64> = None;
            for mv in &filled {
                let Some(mi) = month_index(&d.contract_start_date, &mv.month) else {
                    continue;
                };
                if mi < 1 || mi > max_m {
                    continue;
                }
                // 前の月の累計。1 か月目は 0 から（最初の記録が開始月のときだけ）
                let base = if mi == 1 { Some(0.0) } else { prev };
                prev = Some(mv.v);
                let Some(b) = base else { continue };
                let delta = mv.v - b;
                if delta < 0.0 {
                    n_decrease += 1;
                    continue;
                }
                let e = &mut acc[(mi - 1) as usize];
                e.0 += 1;
                e.1 += delta;
            }
        }
        out.push(json!({
            "start": s,
            "n_deals": members.len(),
            "points": acc.iter().enumerate().map(|(i, (n, sum))| json!({
                "m": i + 1,
                "n": n,
                "mean": if *n > 0 { Some(sum / *n as f64) } else { None },
            })).collect::<Vec<_>>(),
        }));
    }
    json!({
        "cohorts": out,
        "n_first": n_first_all,
        "n_no_series": n_no_series,
        "n_decrease": n_decrease,
        "last_full": last_full,
        "n_sales_unread": n_sales_unread,
        "note": "初回契約（売上回数が1回）の応募数を、契約を始めた月ごとに分けて、開始の月を 1 か月目として並べています。\
    月の応募数は、取引の応募数（累計）の月ごとの増え方です。まだ終わっていない月は線を伸ばしていません。",
    })
}

// ================================================================ タブ6 電話

/// タブ6「電話」の中身。
///
/// 🔴 **接触は60秒超。** 実測で F1 0.671 が最良。`>300秒` は1人1時間あたり
/// 80.4% が0件になり使えない。`result=canceled` はほぼ全部0秒なのでこの閾値で落ちる。
pub fn build_phone(sheets: &Sheets, today: NaiveDate) -> Value {
    let deals = deals_of(&sheets.deal);
    let act: Vec<&Deal> = deals.iter().filter(|d| d.is_active).collect();
    let call = &sheets.call;
    // 🔴 通話はオプション契約に付いたものを数えない。画面の母集団（`deals_of`）と揃える。
    //    以前は通話明細の全行を数えていて、行数・月次・文字起こしの率に
    //    オプション契約の通話（fixture で 20,843行中 2,218行）が混ざっていた。
    let option_ids: HashSet<String> = super::deals_all_of(&sheets.deal)
        .into_iter()
        .filter(|d| d.is_excluded())
        .map(|d| d.id)
        .collect();

    // 取引ごとの通話（全部 / 接触）と、文字起こしの有無
    let mut all_by: HashMap<&str, usize> = HashMap::new();
    let mut hit_by: HashMap<&str, Vec<NaiveDate>> = HashMap::new();
    let mut monthly: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut n_transcript = 0usize;
    let mut n_rows = 0usize;
    let mut n_option_rows = 0usize;
    for row in &call.rows {
        let deal = call.get(row, "deal_id");
        if deal.is_empty() {
            continue;
        }
        if option_ids.contains(deal) {
            n_option_rows += 1;
            continue;
        }
        n_rows += 1;
        *all_by.entry(deal).or_insert(0) += 1;
        let secs = opt_num(call.get(row, "duration_sec")).unwrap_or(0.0);
        // 🔴 ts は UTC。日本時間の日付にしてから月・日を取る（0〜9時の通話が前日に入らないように）
        let day = super::call_date_jst(call.get(row, "ts"));
        if let Some(d) = day {
            let e = monthly
                .entry(d.format("%Y-%m").to_string())
                .or_insert((0, 0));
            e.0 += 1;
            if secs > super::CONTACT_SEC {
                e.1 += 1;
            }
        }
        if super::flag_true(call.get(row, "has_transcript")) {
            n_transcript += 1;
        }
        if secs > super::CONTACT_SEC {
            if let Some(d) = day {
                hit_by.entry(deal).or_default().push(d);
            }
        }
    }

    // 稼働中の取引ごとに「最後に話してから何日」
    let mut silent = Vec::new();
    let mut days: Vec<f64> = Vec::new();
    let mut no_call = 0usize;
    let mut no_contact = 0usize;
    for d in &act {
        let n_all = all_by.get(d.id.as_str()).copied().unwrap_or(0);
        let hits = hit_by.get(d.id.as_str());
        if n_all == 0 {
            no_call += 1;
        }
        let last = hits.and_then(|v| v.iter().max().copied());
        let dd = last.map(|l| (today - l).num_days());
        match dd {
            Some(x) => days.push(x as f64),
            None => no_contact += 1,
        }
        // 接触が1本も無い、または最後の接触から90日超
        if !matches!(dd, None | Some(91..)) {
            continue;
        }
        silent.push(json!({
            "deal_id": d.id, "name": d.name,
            "stage": d.stage_label, "amount": d.amount,
            "n_calls": n_all,
            "n_contact": hits.map(|v| v.len()).unwrap_or(0),
            // 🔴 「接触が1本も無い」は日数が出せない。0日として混ぜない
            "last_contact": last.map(|l| l.to_string()),
            "days_since": dd,
        }));
    }
    silent.sort_by(|a, b| {
        // 日数が無いもの（接触ゼロ）を先に出す。いちばん拾うべきもの
        let ka = a["days_since"].as_i64().unwrap_or(i64::MAX);
        let kb = b["days_since"].as_i64().unwrap_or(i64::MAX);
        kb.cmp(&ka)
    });

    json!({
        "meta": {
            "today": today.to_string(),
            "n_active": act.len(),
            "all_cached": sheets.all_cached,
            "threshold_sec": super::CONTACT_SEC,
        },
        "reach": {
            "rows": n_rows,
            // 数えなかったオプション契約の通話の行数（黙って消さない）
            "option_rows_excluded": n_option_rows,
            "deals_with_call": all_by.len(),
            "no_call": no_call,
            "no_contact": no_contact,
            "no_call_rate": rate(no_call as f64, act.len() as f64),
            "no_contact_rate": rate(no_contact as f64, act.len() as f64),
            // 🔴 画面にそのまま出る文。英語の内部名（Call / Deal / 多対多）で書かない（2026-09-23 実機）
            "note": "1本の通話が複数の取引に結び付いていることがあります。同じ通話を取引ごとに数えるので、行数は実際の通話の本数より多くなります",
        },
        "days_since": box5(days),
        "silent": {
            "n": silent.len(),
            "rule": "接触が1本も無い、または最後の接触から90日超",
            "rows": silent,
        },
        "transcript": {
            "n": n_transcript,
            "rows": n_rows,
            "rate": rate(n_transcript as f64, n_rows as f64),
            "note": "電話の中身はまだ読めていません。文字起こしを取れているのはごく一部です",
        },
        "monthly": monthly.iter().map(|(m, (a, h))| json!({
            "month": m, "calls": a, "contacts": h,
            "contact_rate": rate(*h as f64, *a as f64),
        })).collect::<Vec<_>>(),
    })
}

// ================================================================ タブ4 本部アプローチ

/// 拠点が複数ある法人で、事業所ごとの成果を並べる。
///
/// 🔴 **親法人へロールアップしない。** 決裁は事業所単位で、
/// 9拠点ぶんを1つの数字にまとめると、どの事業所に行けばよいかが消える。
/// 本部に持っていくのは「事業所どうしの差」そのもの。
pub fn build_headquarters(sheets: &Sheets, today: NaiveDate) -> Value {
    let deals = deals_of(&sheets.deal);
    let hp = super::houjin_population(&sheets.deal);
    let mut by_houjin: HashMap<&str, Vec<&Deal>> = HashMap::new();
    for d in &deals {
        if !d.houjin_resolved.is_empty() {
            by_houjin
                .entry(d.houjin_resolved.as_str())
                .or_default()
                .push(d);
        }
    }

    let cust = customers_of(&sheets.customer);
    let names: HashMap<&str, &str> = cust
        .iter()
        .filter(|c| !c.name.trim().is_empty())
        .map(|c| (c.houjin.as_str(), c.name.as_str()))
        .collect();

    let mut rows = Vec::new();
    let mut multi = 0usize;
    for (houjin, ds) in &by_houjin {
        let sites: BTreeMap<&str, Vec<&&Deal>> = ds.iter().fold(BTreeMap::new(), |mut acc, d| {
            let k = if d.kyoten_key.is_empty() {
                "(拠点不明)"
            } else {
                d.kyoten_key.as_str()
            };
            acc.entry(k).or_default().push(d);
            acc
        });
        if sites.len() < 2 {
            continue;
        }
        multi += 1;
        let site_rows: Vec<Value> = sites
            .iter()
            .map(|(k, ds)| {
                let active = ds.iter().filter(|d| d.is_active).count();
                let out = |o: Outcome| {
                    ds.iter()
                        .filter(|d| super::outcome_of(&d.stage) == o)
                        .count()
                };
                let (keep, cancel, fill) =
                    (out(Outcome::Keep), out(Outcome::Cancel), out(Outcome::Fill));
                // 🔴 解約率は継続率と同じ定義: 分子 解約＋充足 ／ 分母 決着済み（継続＋解約＋充足）。
                //    以前は分子に充足が入らず、分母に稼働中（結果待ち）が入っていた。
                let denom = keep + cancel + fill;
                let amount: f64 = ds.iter().filter_map(|d| d.amount).sum();
                let syoudaku: f64 = ds.iter().filter_map(|d| d.syoudaku).sum();
                // 🔴 採用単価は**金額と採用数の両方が入っている取引だけ**で作る。
                //    以前は「金額がある取引の合計 ÷ 採用数がある取引の合計」で、
                //    割る側と割られる側の取引の集合が違っていた。
                //    （`amount` / `syoudaku` の列は表示用に今までどおり全件の合計を返す）
                // 🔴 さらに**稼働中（未確定）の取引は入れない**（未確定の点で比べない、の規律）。
                //    稼働中は金額が丸ごと乗っているのに採用がまだ伸びていないので単価が高く出て、
                //    法人の並び順（`spread` ＝ 拠点間の最大÷最小）をそのまま動かす。
                //    実測（fixture・オプション除外、2拠点以上の法人194社・548拠点）で、
                //    稼働中が採用単価に入っていた拠点が167、外すと単価が20%超動く拠点が61、
                //    稼働中でしか採用が無く単価が出なくなる拠点が33（2026-09-23）。
                //    外した件数は `cpa_n_active` で返す（黙って消さない）。
                let (cpa_amt, cpa_sy, cpa_n) = ds
                    .iter()
                    .filter(|d| !d.is_active)
                    .filter_map(|d| d.amount.zip(d.syoudaku))
                    .fold((0.0, 0.0, 0usize), |acc, (a, s)| {
                        (acc.0 + a, acc.1 + s, acc.2 + 1)
                    });
                let cpa_n_active = ds
                    .iter()
                    .filter(|d| d.is_active && d.amount.is_some() && d.syoudaku.is_some())
                    .count();
                // 表示名。同じ拠点キーで名前が違うときは最初の1つ。
                // 🔴 空なら null。照合用のキーで埋めない（人が読む名前ではない）
                let name = ds.iter().find_map(|d| d.site_name());
                json!({
                    "site": k,
                    "site_name": name,
                    "deals": ds.len(),
                    "active": active,
                    "keep": keep,
                    "cancel": cancel,
                    "fill": fill,
                    "denom": denom,
                    "cancel_rate": rate((cancel + fill) as f64, denom as f64),
                    "amount": amount,
                    "syoudaku": syoudaku,
                    // 採用単価の元になった取引の件数（決着済みで、金額と採用数が両方ある）
                    "cpa_n": cpa_n,
                    // 稼働中なので採用単価から外した取引の件数（金額と採用数は両方ある）
                    "cpa_n_active": cpa_n_active,
                    // 採用単価。**採用0では出さない**（0で割った値を単価にしない）
                    "cpa": if cpa_sy > 0.0 { Some(cpa_amt / cpa_sy) } else { None },
                })
            })
            .collect();
        // 拠点間の差がいちばん大きい法人を上に出す
        let cpas: Vec<f64> = site_rows.iter().filter_map(|r| r["cpa"].as_f64()).collect();
        let spread = match (
            cpas.iter().cloned().fold(f64::NAN, f64::min),
            cpas.iter().cloned().fold(f64::NAN, f64::max),
        ) {
            (lo, hi) if lo.is_finite() && hi.is_finite() && lo > 0.0 => Some(hi / lo),
            _ => None,
        };
        rows.push(json!({
            "houjin": houjin,
            // 会社名。🔴 13桁の法人番号だけでは現場は誰のことか分からない。
            //    `CS_顧客` の代表社名。見つからなければ null（番号で埋めない）
            "name": names.get(houjin).copied(),
            "sites": sites.len(),
            "deals": ds.len(),
            "active": ds.iter().filter(|d| d.is_active).count(),
            "spread": spread,
            "rows": site_rows,
        }));
    }
    rows.sort_by(|a, b| {
        b["spread"]
            .as_f64()
            .unwrap_or(-1.0)
            .partial_cmp(&a["spread"].as_f64().unwrap_or(-1.0))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let truncated = rows.len() > 80;
    rows.truncate(80);

    json!({
        "meta": {
            "today": today.to_string(),
            // 🔴 法人番号で見る画面の注力の注記と同じ母数（`houjin_population`）。
            //    `by_houjin` もオプション契約を外した取引から作るので同じ数になる（テストで見張る）
            "n_houjin": hp.main.len(),
            "n_houjin_option_only": hp.option_only,
            "all_cached": sheets.all_cached,
            // 画面の注記に使う。拠点の行の数字どうしで検算できるように、定義を1か所で持つ
            "cpa_rule": "採用単価は結果が出た取引のうち、金額と採用数が両方入っているものだけで出しています。稼働中は採用がまだ伸びきっておらず高く出るので外しています（外した件数は拠点ごとに出しています）",
            "cancel_rule": "解約率 ＝（解約＋充足）÷ 結果が出た（継続＋解約＋充足）。稼働中は分母に入れていません",
        },
        "multi_site": multi,
        "truncated": truncated,
        "rows": rows,
    })
}

// ================================================================ タブ5 MTGの品質

/// MTG の記録がどれだけ埋まっているか。
///
/// 🔴 **埋まっていないのは「悪い」ではなく「まだ抽出していない」。**
/// 抽出は Gemini の日次枠で止まっており、全 MTG のうち一部しか通っていない。
/// 率だけ出すと「記録していない現場が悪い」に読めるので、必ず理由を添える。
pub fn build_mtg_quality(sheets: &Sheets, today: NaiveDate) -> Value {
    let mtg = &sheets.mtg;
    // 🔴 オプション契約に結ばれた MTG は数えない。画面の母集団（`deals_of`）と揃える。
    //    取引に結べていない MTG は、オプションかどうか決められないので残す
    //    （「取引に結べた率」の分母に要る）。fixture では 3,133行中 9行が外れる。
    let option_ids: HashSet<String> = super::deals_all_of(&sheets.deal)
        .into_iter()
        .filter(|d| d.is_excluded())
        .map(|d| d.id)
        .collect();
    let rows: Vec<&Vec<std::sync::Arc<str>>> = mtg
        .rows
        .iter()
        .filter(|r| !option_ids.contains(mtg.get(r, "deal_id")))
        .collect();
    let total = rows.len();

    // 分析項目の埋まり具合
    let fields = [
        "議題",
        "決定事項",
        "やること",
        "顧客の懸念",
        "前向きシグナル",
        "次回予定",
        "リスク判定",
        "リスク理由",
        "商談フェーズ",
    ];
    let filled: Vec<Value> = fields
        .iter()
        .map(|f| {
            let n = rows
                .iter()
                .filter(|r| !mtg.get(r, f).trim().is_empty())
                .count();
            json!({"field": f, "n": n, "rate": rate(n as f64, total as f64)})
        })
        .collect();

    // リスク判定の分布
    let mut risk: BTreeMap<String, usize> = BTreeMap::new();
    let mut host: BTreeMap<String, usize> = BTreeMap::new();
    let mut linked = 0usize;
    let mut monthly: BTreeMap<String, usize> = BTreeMap::new();
    for r in &rows {
        let v = mtg.get(r, "リスク判定").trim();
        let key = if v.is_empty() {
            "（未判定）".to_string()
        } else {
            v.to_string()
        };
        *risk.entry(key).or_insert(0) += 1;
        let h = mtg.get(r, "ホスト氏名").trim();
        if !h.is_empty() {
            *host.entry(h.to_string()).or_insert(0) += 1;
        }
        if !mtg.get(r, "deal_id").is_empty() {
            linked += 1;
        }
        // バイト位置で切らない（日付でない値で panic させない）
        if let Some(m) = mtg.get(r, "開催日").get(..7) {
            *monthly.entry(m.to_string()).or_insert(0) += 1;
        }
    }
    // 🔴 リスク判定は**意味の順**（高 → 中 → 低 → 判定不可 → 未判定）で返す。
    //    BTreeMap の文字コード順だと「中 → 低 → 判定不可 → 高」になり、
    //    帯の図の並びに意味が無くなっていた。想定外の値は後ろに文字コード順で付ける。
    const RISK_ORDER: [&str; 5] = ["高", "中", "低", "判定不可", "（未判定）"];
    let rank = |k: &str| {
        RISK_ORDER
            .iter()
            .position(|x| *x == k)
            .unwrap_or(RISK_ORDER.len())
    };
    let mut risk_rows: Vec<(&String, &usize)> = risk.iter().collect();
    risk_rows.sort_by(|a, b| rank(a.0).cmp(&rank(b.0)).then_with(|| a.0.cmp(b.0)));
    let mut hosts: Vec<Value> = host
        .iter()
        .map(|(k, v)| json!({"host": k, "n": v}))
        .collect();
    hosts.sort_by(|a, b| {
        b["n"]
            .as_i64()
            .unwrap_or(0)
            .cmp(&a["n"].as_i64().unwrap_or(0))
    });

    json!({
        "meta": {
            "today": today.to_string(),
            "n_mtg": total,
            // 数えなかったオプション契約の MTG の行数
            "option_rows_excluded": mtg.rows.len() - total,
            "all_cached": sheets.all_cached,
        },
        "linked": {
            "n": linked,
            "rate": rate(linked as f64, total as f64),
            "note": "取引に紐づいた MTG。紐づかないものは接触の計算にも入りません",
        },
        "filled": filled,
        "filled_note": "埋まっていないのは「記録していない」ではなく「まだ抽出を通していない」です。抽出は日次の枠で止まっており、全件には届いていません",
        "risk_dist": risk_rows.iter().map(|(k, v)| json!({"label": k, "n": v})).collect::<Vec<_>>(),
        "hosts": hosts,
        "monthly": monthly.iter().map(|(m, n)| json!({"month": m, "n": n})).collect::<Vec<_>>(),
    })
}

// ================================================================ タブ9 データ品質

/// この画面の数字をどこまで信じてよいか。
pub fn build_data_quality(sheets: &Sheets, today: NaiveDate) -> Value {
    let deals = deals_of(&sheets.deal);
    let act: Vec<&Deal> = deals.iter().filter(|d| d.is_active).collect();

    // 法人番号の出どころ。
    // 🔴 生の行ではなく `deals` を数える。生の行だとオプション契約が混ざり、
    //    同じ画面の中で母数（n_deals）と内訳の合計が食い違う。
    let mut src: BTreeMap<String, usize> = BTreeMap::new();
    for d in &deals {
        let v = d.houjin_source.trim();
        let k = if v.is_empty() {
            "（無し）".to_string()
        } else {
            v.to_string()
        };
        *src.entry(k).or_insert(0) += 1;
    }

    // 成果系の記入率を、結果の区分ごとに
    let groups: &[(&str, Outcome)] = &[
        ("継続済", Outcome::Keep),
        ("解約", Outcome::Cancel),
        ("充足", Outcome::Fill),
        ("まだ結果が出ていない", Outcome::Pending),
    ];
    let fields: &[(&str, &dyn Fn(&Deal) -> Option<f64>)] = &[
        ("oubo", &|d: &Deal| d.oubo),
        ("mensetu", &|d: &Deal| d.mensetu),
        ("syoudaku", &|d: &Deal| d.syoudaku),
        ("saiyomokuhyou", &|d: &Deal| d.saiyomokuhyou),
        ("keisaisu", &|d: &Deal| d.keisaisu),
    ];
    let mut bias = Vec::new();
    for (gl, g) in groups {
        let ds: Vec<&Deal> = deals
            .iter()
            .filter(|d| super::outcome_of(&d.stage) == *g)
            .collect();
        for (fl, f) in fields {
            let n = ds.iter().filter(|d| f(d).is_some()).count();
            bias.push(json!({"group": gl, "field": fl, "n": ds.len(), "filled": n,
                             "fill_rate": rate(n as f64, ds.len() as f64)}));
        }
    }

    let censored = deals.iter().filter(|d| d.right_censored).count();
    let no_expiry = deals
        .iter()
        .filter(|d| d.contract_expiration_date.is_empty())
        .count();
    let no_period = deals.iter().filter(|d| d.contract_period.is_none()).count();
    let no_start = deals
        .iter()
        .filter(|d| d.contract_start_date.is_empty())
        .count();

    json!({
        "meta": {
            "today": today.to_string(),
            "n_deals": deals.len(),
            "n_active": act.len(),
            "all_cached": sheets.all_cached,
        },
        "houjin_source": {
            "rows": src.iter().map(|(k, v)| json!({"label": k, "n": v})).collect::<Vec<_>>(),
            "note": "法人番号は1社1つ。候補が複数あるときは選んでいません（突合情報が悪いということなので、最小値を採って別法人に解決した事故があります）。法人番号は就業場所を表しません。事業所の特定には使えません",
        },
        "outcome_bias": {
            "rows": bias,
            "note": "うまくいかなかった契約ほど数字が記録されていない可能性があります。「継続するほど成果が良い」という見え方を押し上げる方向に効きます",
        },
        "missing": [
            {"label": "結果がまだ出ていない最近の契約", "n": censored,
             "rate": rate(censored as f64, deals.len() as f64),
             "note": "外すと応募数の代表値が動きます。画面で切り替えられます"},
            {"label": "満了日が空", "n": no_expiry,
             "rate": rate(no_expiry as f64, deals.len() as f64),
             "note": "継続率の対象に入りません"},
            {"label": "契約期間が空", "n": no_period,
             "rate": rate(no_period as f64, deals.len() as f64),
             "note": "フェーズを出せません。0 として満了超過に落としていません"},
            {"label": "契約開始日が空", "n": no_start,
             "rate": rate(no_start as f64, deals.len() as f64),
             "note": "「契約後の接触」を切り出せません"},
        ],
        // 先読み(`cs_dashboard::SHEETS`)と同じ順・同じ顔ぶれ（9枚）。
        // 片方だけ増えると「先読みしていないシートがある」状態に気づけない。
        // 🔴 以前は7枚で、担当履歴とメタが抜けていた（tests.rs で SHEETS と突き合わせる）
        "sheets": [
            {"name": super::SHEET_DEAL, "rows": sheets.deal.rows.len()},
            {"name": super::SHEET_CUSTOMER, "rows": sheets.customer.rows.len()},
            {"name": super::SHEET_MTG, "rows": sheets.mtg.rows.len()},
            {"name": super::SHEET_CALL, "rows": sheets.call.rows.len()},
            {"name": super::SHEET_HISTORY, "rows": sheets.history.rows.len()},
            {"name": super::SHEET_MAIL_MTG, "rows": sheets.mail_mtg.rows.len()},
            {"name": super::SHEET_HANDOVER, "rows": sheets.handover.rows.len()},
            {"name": super::SHEET_OWNER_HIST, "rows": sheets.owner_hist.rows.len()},
            {"name": super::SHEET_META, "rows": sheets.meta.rows.len()},
            {"name": super::SHEET_PENDING_RECORDINGS, "rows": sheets.pending_recordings.as_ref().filter(|s| s.header == PENDING_RECORDING_HEADER).map(|s| s.rows.len())},
            {"name": super::SHEET_MAIL_HISTORY, "rows": sheets.mail_history.rows.len()},
            {"name": super::SHEET_ZOOM_MTG, "rows": sheets.zoom_mtg.rows.len()},
        ],
    })
}

// ================================================================ 担当の交代

/// 担当が替わった記録の一覧。
///
/// 🔴 **新しい指標を作らない。** `CS_担当交代` に既に入っている列を並べるだけ。
/// あの列は `scripts/consulting_owner/analyze_handover_reality.py` が作っていて、
/// 「MTG のホストが替わった日」を実際の交代日としている。
/// HubSpot の担当者欄が直された日は交代日ではない（遅れの中央値 73日）ので、
/// **そのずれ（`record_gap_days`）も並べて見えるようにする**。
///
/// 🔴 **誰から誰へ、の組ではまとめない。** `from` / `to` は取引名と同じ「読めば分かる列」で、
/// テスト用データでは1行1人の連番に伏せてある。fixture でまとめを確かめると、拠点キー・担当者・
/// ホスト氏名で踏んだのと同じ穴（1行1グループ）にはまる。
/// 例外は 2026-09-24 に足した「交代の前後の接触」の担当者ごとのまとめ（`handover_contact::summarize`）で、
/// ユーザーの要望で from / to それぞれの人ごとに数える。まとめ方の正しさは fixture ではなく
/// tests.rs の合成データで見ている。
pub fn build_handover(sheets: &Sheets, today: NaiveDate) -> Value {
    // 🔴 引き当ては**オプション込みの全取引**で行い、オプション契約の行は外す。
    //    以前は `deals_of`（オプション除外）で引いていたので、オプション契約の交代が
    //    「取引名なし・決着済」として表に残っていた（fixture 385行中 27行）。
    //    外すのは画面の母集団（オプション除外）と揃えるため。外した件数は meta に出す。
    let all = super::deals_all_of(&sheets.deal);
    let by_id: HashMap<&str, &Deal> = all.iter().map(|d| (d.id.as_str(), d)).collect();
    let who = consultant_of(&sheets.owner_hist);
    let hv = &sheets.handover;
    // 交代の前後の接触（`handover_contact`）。数える先は「担当者ごとの接触」と同じ付け直し
    let mains = super::deals_of(&sheets.deal);
    let mut cx = super::handover_contact::Ctx::new(sheets, today, &mains, &all);
    // 🔴 窓は「一つ前の交代〜次の交代」で区切るので、先に比べる交代を全部入れる
    //    （下の行ごとの判定と同じ条件: オプション契約でない・取引がある・契約期間と交代日が読める）
    let evs: Vec<(&str, NaiveDate)> = hv
        .rows
        .iter()
        .filter_map(|r| {
            let deal_id = hv.get(r, "deal_id");
            let d = by_id.get(deal_id)?;
            if d.is_excluded() || !cx.has_span(deal_id) {
                return None;
            }
            Some((deal_id, super::date10(hv.get(r, "date"))?))
        })
        .collect();
    cx.set_events(evs);
    let mut items: Vec<super::handover_contact::Item> = Vec::new();
    let mut cmp_unavailable = 0usize;
    // 氏名の分からない担当（メールアドレスのまま書かれた人）の番号。表・引き継いだ側・引き継がれた側で共通
    let unresolved_no = unresolved_numbers(hv, &by_id);

    let mut rows: Vec<Value> = Vec::new();
    let mut reflected: BTreeMap<String, usize> = BTreeMap::new();
    let mut to_retired = 0usize;
    let mut gaps: Vec<f64> = Vec::new();
    let mut active = 0usize;
    let mut option_excluded = 0usize;
    let mut unknown_deal = 0usize;

    for r in &hv.rows {
        let deal_id = hv.get(r, "deal_id");
        let d = by_id.get(deal_id);
        if d.is_some_and(|x| x.is_excluded()) {
            option_excluded += 1;
            continue;
        }
        if d.is_none() {
            unknown_deal += 1;
        }
        let is_active = d.map(|x| x.is_active).unwrap_or(false);
        if is_active {
            active += 1;
        }
        let rf = hv.get(r, "reflected").trim();
        let rf = if rf.is_empty() {
            "（記録なし）"
        } else {
            rf
        };
        *reflected.entry(rf.to_string()).or_insert(0) += 1;

        // 🔴 文字列の "TRUE"/"FALSE"。真偽値として入っていない
        let retired = hv.get(r, "to_retired").trim().eq_ignore_ascii_case("true");
        if retired {
            to_retired += 1;
        }
        let gap = opt_num(hv.get(r, "record_gap_days"));
        if let Some(g) = gap {
            gaps.push(g);
        }
        let (from, to) = (hv.get(r, "from"), hv.get(r, "to"));
        // 🔴 取引が見つからない・契約期間が読めない・交代日が読めない行は前後を数えられない（null）。
        //    0 回として並べない
        let cmp = match super::date10(hv.get(r, "date")) {
            Some(day) if d.is_some() && cx.has_span(deal_id) => {
                let c = cx.compare(deal_id, day);
                let event = cx.event_key(deal_id, day);
                let mut j = c.json();
                j["event"] = json!(event);
                items.push(super::handover_contact::Item {
                    event,
                    cmp: c,
                    from,
                    to,
                });
                j
            }
            _ => {
                cmp_unavailable += 1;
                Value::Null
            }
        };
        rows.push(json!({
            "deal_id": deal_id,
            "name": d.map(|x| x.name.as_str()).unwrap_or(""),
            "date": hv.get(r, "date"),
            // 🔴 シートの値そのまま。担当者一覧に無い人はメールアドレスが入っている
            "from": from,
            "to": to,
            // 画面に出す名前。メールアドレスは人の名前ではないので出さない（`person_label`）
            "from_label": person_label(from),
            "to_label": person_label(to),
            "from_unresolved": is_mail(from),
            "to_unresolved": is_mail(to),
            // 氏名の分からない担当の番号（`unresolved_numbers`。担当者のまとめと同じ番号）
            "from_unresolved_no": unresolved_no.get(from.trim()),
            "to_unresolved_no": unresolved_no.get(to.trim()),
            "to_retired": retired,
            "reflected": rf,
            "record_gap_days": gap,
            "is_active": is_active,
            // 状態の言葉。取引が見つからないものを「決着済」と書かないため
            "state_label": match d {
                None => "取引が見つからない",
                Some(x) if x.is_active => "稼働中",
                Some(_) => "決着済",
            },
            // いまの担当。交代の相手と食い違っていたら、その後さらに動いている
            "consultant": who.get(deal_id).map(|(n, _)| n.as_str()).unwrap_or(""),
            // 交代の前後の接触（同じ交代の行には同じ値が入る）
            "contact": cmp,
        }));
    }

    // 新しい順。日付が無い行は末尾（0 として並べない）
    rows.sort_by(|a, b| {
        let k = |v: &Value| v["date"].as_str().unwrap_or("").to_string();
        k(b).cmp(&k(a))
    });

    // 偶数個なら中2つの平均（`box5` と同じ約束）
    let median_gap = median_of(gaps.clone());

    json!({
        "meta": {
            "today": today.to_string(),
            "all_cached": sheets.all_cached,
            "n": rows.len(),
            "n_active": active,
            // 表から外したオプション契約の交代。黙って消さない
            "n_option_excluded": option_excluded,
            // 取引のシートに見つからなかった交代（表には残す）
            "n_unknown_deal": unknown_deal,
            // 氏名の分からない担当の人数（2人以上なら画面は「氏名不明 N」と番号で分ける）
            "n_unresolved_people": unresolved_no.len(),
        },
        "rows": rows,
        "reflected_dist": reflected.iter()
            .map(|(k, v)| json!({"label": k, "n": v})).collect::<Vec<_>>(),
        "to_retired": to_retired,
        "median_gap_days": median_gap,
        "n_gap": gaps.len(),
        "gap_rule": "「記録の遅れ」は、実際に替わった日（MTG のホストが替わった日）と HubSpot の担当者欄が直された日の差です。プラスなら HubSpot のほうが後。マイナスは、先に欄だけ直して実務の引き継ぎが後になったことを表します",
        "source_rule": "交代日は MTG のホストが替わった日で取っています。HubSpot の担当者欄が直された日は使っていません",
        // 交代の前後の接触（2026-09-24 ユーザーの要望。決まりごとは handover_contact.rs の頭）
        "contact_cmp": contact_cmp_json(&cx, &items, cmp_unavailable, &unresolved_no),
    })
}

/// 氏名の分からない担当（`is_mail`）に振る番号（1から）。
///
/// 🔴 検証の指摘（2026-09-24）: 以前は引き継いだ側・引き継がれた側のまとめで別々に、しかも
/// 比べられた件数の順に番号を振っていたので、2つの表の「氏名不明 1」が別の人になり得て、
/// データが増えると同じ人の番号も入れ替わった。交代の表は番号なしで、突き合わせられなかった。
/// いまは交代の記録全体（オプション契約の行は外す）で1回だけ振り、表とまとめで同じ番号を使う。
/// 順は**交代の記録に初めて出てきた日**の順（同じ日ならアドレスの順、日付の無い人は最後）。
/// 新しく出てきた人は後ろの番号になるので、データが増えても前からいる人の番号は変わらない
/// （古い記録が消えて出てくる日が変わったときだけ変わる）。
fn unresolved_numbers<'a>(
    hv: &'a SheetData,
    by_id: &HashMap<&str, &Deal>,
) -> HashMap<&'a str, usize> {
    let mut first: HashMap<&'a str, &'a str> = HashMap::new();
    for r in &hv.rows {
        if by_id
            .get(hv.get(r, "deal_id"))
            .is_some_and(|x| x.is_excluded())
        {
            continue;
        }
        let day = hv.get(r, "date").trim();
        for p in [hv.get(r, "from"), hv.get(r, "to")] {
            let p = p.trim();
            if !is_mail(p) {
                continue;
            }
            let e = first.entry(p).or_insert(day);
            // 日付の無い行より、日付のある行を先にとる
            if e.is_empty() || (!day.is_empty() && day < *e) {
                *e = day;
            }
        }
    }
    let mut v: Vec<(&str, &str)> = first.into_iter().collect();
    v.sort_by_key(|&(p, d)| (d.is_empty(), d, p));
    v.into_iter()
        .enumerate()
        .map(|(i, (p, _))| (p, i + 1))
        .collect()
}

/// 担当の交代 →「交代の前後の接触」のまとめと、画面に出す決まりごと。
fn contact_cmp_json(
    cx: &super::handover_contact::Ctx,
    items: &[super::handover_contact::Item],
    n_unavailable: usize,
    unresolved_no: &HashMap<&str, usize>,
) -> Value {
    use super::handover_contact::{MIN_PERSON_N, MIN_WINDOW_DAYS, PER_DAYS};
    let mut v = super::handover_contact::summarize(items, unresolved_no);
    v["meta"] = json!({
        // 窓はそれぞれの担当の期間の全体（通期）。日数は交代ごとに違う（rows[].contact の before / after）
        "window": "tenure",
        "min_window_days": MIN_WINDOW_DAYS,
        "per_days": PER_DAYS,
        "min_person_n": MIN_PERSON_N,
        // 通話の記録が始まった日。これより前の日は窓に入れない
        "call_from": cx.call_from.map(|d| d.to_string()),
        // 数えた最後の日（データを取った日の前日）
        "last_day": cx.last.to_string(),
        // 取引が見つからない・契約期間が読めない・交代日が読めず、前後を数えられなかった行
        "n_unavailable_rows": n_unavailable,
        // 同じ拠点で契約期間の重なる本体案件が2件以上あり、付け先を決められず数えなかった接触
        "n_ambiguous": cx.n_ambiguous,
    });
    v["not_causal"] = json!(
        "交代が接触を減らした・増やした証拠ではありません。危ない案件だから担当を替えた可能性もあり、向きは決まりません\
    （過去の検証で、同じ取引に偽の交代日を置いた比較対象と並べると、前の接触の量をそろえたところで差が消えました）。\
    接触は検知専用で、多いほど良いという評価でもありません"
    );
    v["rule"] = json!(format!(
        "交代ごとに、それぞれの担当期間の全体（通期）の接触を{PER_DAYS}日あたりに直して比べています。\
    前は、同じ拠点の一つ前の交代日（無ければ数えられる最初の日）から交代日の前日まで。\
    後は、交代日から、同じ拠点の次の交代日の前日（無ければデータを取った日の前日）までです。\
    後の担当はまだ担当中（締め日までの通期）の交代も、比べた日数が{MIN_WINDOW_DAYS}日以上あれば比べています。\
    区切りは交代の記録（MTG のホストが替わった日）で取り、HubSpot の担当者欄の履歴は使っていません（欄が直された日は実際に替わった日とずれるため）。\
    接触 ＝ MTG または60秒超の通話（メールは数えない。通話の日付は日本時間）。\
    数える先は「チームと担当」の接触の推移と同じで、付いている取引の契約期間の外の接触を、その日に動いていた同じ拠点の本体案件に付け直しています。同じ通話・同じ MTG が同じ拠点の複数の取引に付いているときは、1つの契約に1回だけ数えます。\
    窓に入れるのは、その日に同じ拠点で契約期間の中にある本体案件が1件だけの日です（オプション契約は除きます）。\
    通話の記録が始まる前の日と、データを取った日から先の日は窓に入れていません。\
    比べた日数（前 N日 / 後 M日）を添えています。どちらかが{MIN_WINDOW_DAYS}日未満の交代は「比べるには短い」として、まとめから外して別に数えています。\
    後の担当がまだ担当中で、後がまだ{MIN_WINDOW_DAYS}日に届かない交代は途中（未確定）として、同じくまとめから外しています。\
    まとめの数字は変化の平均と真ん中の値です。最頻値は出していません（{PER_DAYS}日あたりの回数は日数で割った値で、同じ値がほとんど重ならないため）"
    ));
    v["dedupe_rule"] = json!(
        "交代の記録は、同じ交代を拠点の取引ごとに1行ずつ書いています（前の契約・いまの契約・これからの継続の契約に同じ日の行があります）。\
    まとめでは、同じ拠点・同じ交代日の行を1件の交代と数えています。表の行には、その交代の値をそのまま出しています"
    );
    v["dir_rule"] = json!(format!(
        "増えた・減ったは、{PER_DAYS}日あたりの値を丸めずに比べています（わずかな差でも増えた・減ったに入ります）。\
    大きさは「変化（後−前）」で見てください。担当者ごとのまとめは、比べられた交代だけで作り、同じ人の同じ交代は1件と数えています。\
    比べられた交代が {MIN_PERSON_N} 件未満の人には印を付け、図には出していません"
    ));
    v
}

/// メールアドレスか。担当の交代シートは、HubSpot の担当者一覧に無い人
/// （退職してアーカイブされた担当など）を**メールアドレスのまま**書いてくる
/// （Hubspot リポジトリ `scripts/consulting_owner/analyze_handover_reality.py` の `who()`）。
pub(super) fn is_mail(s: &str) -> bool {
    let t = s.trim();
    t.contains('@') && !t.contains(char::is_whitespace)
}

/// 画面に出す担当の名前。
///
/// 🔴 **メールアドレスを人の名前として出さない。** 氏名に引き直す表がこの画面の
/// シートには無い（担当履歴は consultant 名と owner_id だけ、MTG はホスト氏名だけ）ので、
/// 推測で名前を作らず「担当者一覧に無い人」と出す。元の値は `from` / `to` に残してある。
/// 本当に直すなら、書き出し側（上の `who()`）がアーカイブ済みの担当も引けるようにする。
pub(super) fn person_label(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else if is_mail(t) {
        Some("氏名が分からない担当（HubSpotの担当者一覧に無い）".to_string())
    } else {
        Some(t.to_string())
    }
}

// ================================================================ タブ3 顧客詳細

/// 顧客1件の縦串。
///
/// 🔴 **契約は継続のたびに別の取引レコードになる。** 取引をまたいで並べないと
/// 履歴が分断される。ここは法人でまとめるが、**採用単価だけは拠点ごとに分ける**
/// （決裁が事業所単位なので、1本の線にすると拠点差が時間の悪化に見える）。

/// 契約のどこまで来たか（契約長に対する割合）。
///
/// 🔴 経過月数ではなく**割合**で見る。同じ「3ヶ月目」でも、3ヶ月契約なら満了、
/// 12ヶ月契約なら序盤。契約期間が無ければ `None`（0 にしない）。
fn progress(d: &Deal, today: NaiveDate) -> Option<f64> {
    let st = date10(&d.contract_start_date)?;
    let p = d.contract_period?;
    if p <= 0.0 {
        return None;
    }
    let elapsed = (today - st).num_days() as f64 / 30.4;
    Some(elapsed / p)
}

/// 採用単価を比べる進捗帯。**モック（build_mock.py の `CPA_BANDS`）と同じ区切り。**
///
/// ```text
///   0  契約の前半（0〜50%）       進捗 <= 0.5
///   1  後半にさしかかり（50〜75%） 0.5 < 進捗 <= 0.75
///   2  終盤（75〜100%）           0.75 < 進捗 <= 1.01
/// ```
/// 🔴 1.01 を超えたもの（満了超過）はどの帯にも入れない。
/// 🔴 画面の「序盤／中盤／終盤」（`phase_of`・0.34 / 0.67）とは**別の区切り**。
///    あちらはいまどのフェーズにいるかを見るためのもの、こちらは採用単価を
///    比べる相手をそろえるためのもの。0〜25% はモックの実測で n=10 と少なく、
///    0〜50% にまとめてある。
const CPA_BANDS: [(&str, f64, f64); 3] = [
    ("契約の前半（0〜50%）", 0.0, 0.5),
    ("後半にさしかかり（50〜75%）", 0.5, 0.75),
    ("終わりのほう（75〜100%）", 0.75, 1.01),
];

/// 採用単価の中央値を帯に載せてよい最小の件数（n<30 は比べる相手にしない）。
const CPA_BAND_MIN_N: usize = 30;

/// 🔴 契約開始が今日より先（進捗が負）の取引は「契約の前半」に入る（`lo == 0` の帯に下限が無い）。
/// これは**モックと同じ帯の割り当て**。モックは経過月数を `max(1, …)` で1か月に切り上げるので、
/// 開始前でも進捗は 1/契約期間になり、契約期間が2か月以上なら同じく前半に入る
/// （1か月契約だけはモックが終盤、こちらが前半で食い違う）。
/// fixture（オプション込みで数えた）で開始前・稼働中・採用数ありの取引は 5件で、契約期間は 3〜12か月（2026-09-18 時点）。
pub(crate) fn cpa_band_of(d: &Deal, today: NaiveDate) -> Option<usize> {
    let p = progress(d, today)?;
    CPA_BANDS
        .iter()
        .position(|(_, lo, hi)| (*lo == 0.0 || p > *lo) && p <= *hi)
}

/// 進捗帯ごとの採用単価の中央値と件数。
///
/// 🔴 **稼働中の本体契約だけ**で作る（モックと同じ）。以前は決着済みを含む全取引から
/// 作っていて、決着済みは進捗が 1 を超えて全部「終盤」に入っていた。
/// 採れる人数が出そろった決着済みの単価と、まだ採用が伸びていない稼働中の単価を
/// 同じ帯で比べると、稼働中が必ず高く見える（未確定の点で悪化を判定しない、の規律）。
/// 件数が `CPA_BAND_MIN_N` に満たない帯は中央値を出さない（名札も立たない）。
pub(crate) fn cpa_band_medians(deals: &[Deal], today: NaiveDate) -> [(Option<f64>, usize); 3] {
    let mut vals: [Vec<f64>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for d in deals.iter().filter(|d| d.is_active) {
        if let (Some(b), Some(v)) = (cpa_band_of(d, today), cpa(d)) {
            vals[b].push(v);
        }
    }
    vals.map(|v| {
        let n = v.len();
        let med = if n >= CPA_BAND_MIN_N {
            median_of(v)
        } else {
            None
        };
        (med, n)
    })
}

/// 契約開始からの「何ヶ月目か」。🔴 **始月を1ヶ月目と数える**（暦の月の差 + 1）。
///
/// 契約開始 7/23 なら、7月が1ヶ月目・8月が2ヶ月目・9月が3ヶ月目（日付は見ない）。
/// モックの `monthsBetween(start, t) + 1` と同じで、画面の `monthAdd(start, m)` も
/// m=1 を始月として読んでいる。
/// （以前ここに「始月は含めない（7/23→9/21 なら2ヶ月目）」と書いてあったが、
///   実装は上のとおり始月を含めていて、コメントのほうが誤りだった）
/// 数え方で率が振れるので1か所に閉じる。
/// 🔴 これは**暦の月**の番号。顧客詳細の月次推移（変更履歴が月単位）の横軸に使う。
///    案件一覧の「N / 期間 か月目」には使わない（`contract_month` を使う。理由はそちら）。
pub(super) fn month_index(start: &str, month: &str) -> Option<i64> {
    let (sy, sm) = super::ym_of(start)?;
    let (my, mm) = super::ym_of(month)?;
    Some((my as i64 - sy as i64) * 12 + (mm as i64 - sm as i64) + 1)
}

/// 契約の「何ヶ月目か」を**契約の日付で**数える（開始日から1か月ごとに区切る）。
///
/// 開始 3/19 なら 3/19〜4/18 が1ヶ月目、8/19〜9/18 が6ヶ月目。
/// 満了日（HubSpot では「開始 + 期間 − 1日」）の日までは期間を超えない。
///
/// 🔴 `month_index`（暦の月の差 + 1）を案件一覧の「N / 期間 か月目」に使っていたので、
///    **月の途中に始まった契約は最後の月に「7 / 6」と期間を1つ超えていた**。
///    6ヶ月契約 3/19〜9/18 は暦では 3月〜9月の7か月にまたがるため。
///    同じ理由で、まだ1か月残っている 10/20 開始の12ヶ月契約が 9/18 に「12 / 12」と出ていた。
///    実測（fixture・案件一覧の稼働中604件、2026-09-23）: 満了日が「開始 + 期間 − 1日」と
///    一致 583件（うち開始が1日なのは49件だけ、534件は月の途中の開始）、±3日 19件、
///    それ以外 1件、期間か日付が空 1件。
///    基準日 2026-09-18 で、暦の数え方だと期間を超える案件が62件（ほかに「6 / 6」なのに
///    実際はまだ5ヶ月目、と1か月先に出ていたものが59件）。この数え方だと期間を超えるのは
///    20件で、その20件は全部、満了日を過ぎてもまだ稼働中のもの。
///    つまり満了日が後ろにずれている取引ではなく、**暦の月と契約の月を取り違えた1ずれ**。
///    残る「満了を過ぎて稼働中」は画面が「満了後」と出す（`past_expiry`）。
/// 🔴 以前（N18）は顧客詳細の月次推移と数え方を揃えるために `month_index` にしていた。
///    推移の横軸は変更履歴が月単位なので暦の月でしか並べられない。
///    そちらは横軸を「暦の月」と書いて出し、「何ヶ月目」と名乗らせない。
///
/// 🔴 **月末の開始は「月末から月末まで」で区切る**（HubSpot の満了日の決め方に合わせる）。
///    以前は chrono の `開始 + k か月` をそのまま区切りにしていて、3/31 開始は 9/30 から
///    7ヶ月目になった。HubSpot の満了日は 9/30（3/31〜9/30）なので、**満了日の当日に**
///    「7 / 6 か月目」が出ていた（満了日の当日は days_left=0 で `past_expiry` にもならない）。
///    基準日 2026-09-18 の1日だけを見るテストでは出ず、行ごとに満了日を基準日にして数えて
///    見つかった（稼働中603件のうち20件。3/31・5/31・8/31 開始など）。
///    区切りは `month_boundary` の1か所で持つ（`std_expiration` も同じ区切りを使う）。
///
/// 開始日が読めない、または開始が `today` より後なら `None`。
pub(crate) fn contract_month(start: &str, today: NaiveDate) -> Option<i64> {
    use chrono::Datelike;
    let st = date10(start)?;
    if st > today {
        return None;
    }
    // 暦の月の差から始めて、k か月の区切りがまだ来ていなければ1つ戻す
    let mut k = (today.year() - st.year()) * 12 + (today.month() as i32 - st.month() as i32);
    while k > 0 {
        match month_boundary(st, k as u32) {
            Some(d) if d > today => k -= 1,
            _ => break,
        }
    }
    Some(k as i64 + 1)
}

/// 開始 `st` から k か月たって、**k+1 ヶ月目が始まる日**。
///
/// 「前日 + k か月」の翌日で数える。3/19 開始なら 3/18 + 6 か月 = 9/18 の翌日 9/19 から7ヶ月目。
/// 月末の開始はこれで「月末から月末まで」になる: 3/31 開始は 3/30 + 6 か月 = 9/30、
/// 翌日 10/1 から7ヶ月目。1/31 開始は 1/30 + 1 か月 = 2/28（月末に寄る）、3/1 から2ヶ月目。
/// 🔴 1日の開始だけは前日が前月の月末になり、2/28 + 6 か月 = 8/28 と寄ってしまうので
///    `開始 + k か月` をそのまま使う（3/1 開始なら 9/1 から7ヶ月目）。
/// 実測（fixture の CS_取引 全件、期間が整数で日付が読める取引）: 開始日が28日以降で
/// 満了日が「開始 + 期間 − 1日」（chrono）とだけ合う取引は 11件、この区切りの前日とだけ
/// 合う取引は 67件（うち31日の開始 55件）。1日の開始は 86件が chrono の式と合い、
/// 「前日 + 期間」と合うのは1件だけ。
fn month_boundary(st: NaiveDate, k: u32) -> Option<NaiveDate> {
    use chrono::Datelike;
    if st.day() == 1 {
        return st.checked_add_months(chrono::Months::new(k));
    }
    st.pred_opt()?
        .checked_add_months(chrono::Months::new(k))?
        .succ_opt()
}

/// 契約期間どおりなら満了する日（`month_boundary` で区切った期間の最後の日）。
/// 期間が空・整数でない・開始日が読めないなら `None`。
/// 画面は実際の満了日とこれを比べて、暦でまたがる月数が期間と違う理由を書く（`spanHint`）。
pub(super) fn std_expiration(start: &str, period: Option<f64>) -> Option<NaiveDate> {
    let p = period?;
    if p <= 0.0 || p.fract() != 0.0 {
        return None;
    }
    month_boundary(date10(start)?, p as u32)?.pred_opt()
}

/// 取引ごとの月次推移。🔴 **現在値を並べない。** プロパティの変更履歴を使う。
///
/// 実測で応募数の変更の 30.4% / 採用数の 35.2% が決着日より後に入っている。
/// 現在値を時系列に並べると「契約中に伸びた」ように見える。
///
/// 値が変わらなかった月はシートに行が無いので、**最後の値を持ち越す**。
/// 持ち越した月は `carry` を立てて、画面が中空・破線で描けるようにする。
fn monthly_of(
    series: &HashMap<(String, String), Vec<(String, f64)>>,
    deal: &Deal,
    props: &[&str],
    until: &str,
) -> Value {
    let mut out = serde_json::Map::new();
    for prop in props {
        let key = (deal.id.clone(), (*prop).to_string());
        let pts = match series.get(&key) {
            Some(v) if !v.is_empty() => v,
            // 🔴 記録が無い系列は 0 で描かない。空で返して「記録がありません」と出させる
            _ => {
                out.insert((*prop).to_string(), json!([]));
                continue;
            }
        };
        let filled = super::fill_forward(pts, until);
        let rows: Vec<Value> = filled
            .iter()
            .filter_map(|mv| {
                month_index(&deal.contract_start_date, &mv.month)
                    .map(|mi| json!({"m": mi, "month": mv.month, "v": mv.v, "carry": mv.carry}))
            })
            .filter(|r| r["m"].as_i64().unwrap_or(0) >= 1)
            .collect();
        out.insert((*prop).to_string(), Value::Array(rows));
    }
    Value::Object(out)
}

/// 注力の内訳。**法人単位**（大きさの話）。
///
/// 🔴 **MTG途絶の帯とは別物。** あちらは取引単位で日々変わる状態、こちらは
/// 法人の大きさで、日々は変わらない。GAS の Layer に当たるのは帯のほう。
///
/// 🔴 定義はシートの `focus_flags` をそのまま読んでいる。**ここで作り直さない。**
/// 条件は重なる（1社が2つ3つに当たる）ので、内訳の合計は注力の社数と一致しない。
fn focus_shape(
    cust: &[super::Customer],
    flags: &HashMap<String, super::FocusFlags>,
    hp: &super::HoujinPopulation,
) -> Value {
    let disp: Vec<&super::Customer> = cust.iter().filter(|c| c.is_display_target).collect();
    let f = |c: &super::Customer| flags.get(&c.houjin).copied().unwrap_or_default();
    let n = |pop: &[&super::Customer], g: fn(&super::FocusFlags) -> bool| -> usize {
        pop.iter().filter(|c| g(&f(c))).count()
    };
    // 🔴 「全 N 法人まで広げると」の母数は本部アプローチの「全 N 法人」と**同じ集合**
    //    （`houjin_population` の `main`・オプション契約しか持たない法人を外す）。
    //    以前は `CS_顧客` の全行（1,649）で、同じ画面の本部アプローチ（1,646）と合わなかった。
    //    さらに直した後も `CS_顧客 ∩ main` を数えていて、本部の `main.len()` とは式が違った
    //    （fixture では両方 1,646。取引にあって CS_顧客 に無い法人が出るとずれる）。
    //    `main` をそのまま数え、注力の旗は CS_顧客 から引く（無い法人は注力に当たらない）
    let n_focus_all = hp
        .main
        .iter()
        .filter(|h| flags.get(*h).is_some_and(|x| x.any))
        .count();
    // 図の母数（稼働中の取引を持つ法人）のうち、オプション契約しか持たない法人。
    // 🔴 図は選択肢と同じ集合で描く（モックの「517社のうち116社」とも同じ）ので、ここからは外さない。
    //    代わりに画面に「うち N 社はオプション契約だけ」と書く。書かないと、すぐ下の
    //    「オプション契約しか持たない法人は数えていません」が図にも掛かって読める（fixture 1社）
    let n_display_option_only = disp
        .iter()
        .filter(|c| !hp.main.contains(&c.houjin) && !hp.referral_only.contains(&c.houjin))
        .count();
    json!({
        // `CS_顧客` の行数そのもの（データの点検で使う。画面の「全 N 法人」には使わない）
        "n_all": cust.len(),
        // 画面の「全 N 法人」。オプション契約しか持たない法人を外した数（本部アプローチと同じ式）
        "n_houjin": hp.main.len(),
        "n_houjin_option_only": hp.option_only,
        "n_display": disp.len(),
        "n_display_option_only": n_display_option_only,
        "display_label": "稼働中の取引を持つ法人",
        // 図は表示対象（稼働中の取引を持つ法人）で描く。全法人だと点が多すぎて数えられない
        "n_focus": n(&disp, |x| x.any),
        "monthly_over_300k": n(&disp, |x| x.monthly_over_300k),
        "enterprise": n(&disp, |x| x.enterprise),
        "multi_site": n(&disp, |x| x.multi_site),
        // 全法人での件数も出す（表示対象だけを見ていると思われないように）
        "n_focus_all": n_focus_all,
        "rule": "月額30万以上 ／ 従業員1,000名以上 ／ 拠点3つ以上 のいずれかに当たる法人です。\
    条件は重なるので、内訳を足しても重点顧客の社数にはなりません。\
    この線引きはシートに入っている値をそのまま読んでいて、画面で決めていません",
        "not_layer": "これは法人の大きさの話で、法人ごとに決まります。日々は変わりません。\
    日々変わる状態は「今日」の MTGが空いている期間の区分のほうです。混ぜて読まないでください",
    })
}

/// 法人の詳細の MTG の履歴から、返してはいけない取引の議事の文を外す（D275）。件数（`promises`）とリスクの区分は残す。
pub(crate) fn gate_customer_mtgs(
    v: &mut Value,
    scope: &crate::handlers::job_copy_live::deal_access::PromiseScope,
) {
    let mut total = 0u64;
    for m in v["mtgs"].as_array_mut().into_iter().flatten() {
        if scope.allows(m["deal_id"].as_str().unwrap_or("")) {
            continue;
        }
        let had = ["todo", "concern", "positive", "next"]
            .iter()
            .any(|k| m[*k].as_str().is_some_and(|t| !t.trim().is_empty()));
        for k in ["todo", "concern", "positive", "next"] {
            m[k] = Value::Null;
        }
        if had {
            m["text_hidden"] = json!(true);
            total += m["promises"].as_u64().unwrap_or(0);
        }
    }
    if v.get("mtgs").is_some() {
        v["hidden_promises"] = json!(total);
    }
}

pub fn build_customer(sheets: &Sheets, houjin: Option<&str>, today: NaiveDate) -> Value {
    let deals = deals_of(&sheets.deal);
    let cust = customers_of(&sheets.customer);
    let fflags = super::focus_flags_of(&sheets.customer);
    let focus = focus_shape(&cust, &fflags, &super::houjin_population(&sheets.deal));

    let Some(h) = houjin.filter(|x| !x.is_empty()) else {
        // 法人ごとの稼働中の案件の段階（段階の鍵 → 件数）。重点顧客の一覧に重ねる
        let mut phases_by_houjin: HashMap<String, BTreeMap<&'static str, usize>> = HashMap::new();
        for r in deal_rows(sheets, today).0 {
            let (Some(h), Some(k)) = (r["houjin"].as_str(), r["phase_key"].as_str()) else {
                continue;
            };
            let key: &'static str = super::phase::KEYS
                .iter()
                .copied()
                .find(|x| *x == k)
                .unwrap_or("unknown");
            *phases_by_houjin
                .entry(h.to_string())
                .or_default()
                .entry(key)
                .or_insert(0) += 1;
        }
        // 法人の指定が無ければ一覧だけ返す（全部の明細を返すと巨大になる）
        let mut list: Vec<&super::Customer> = cust.iter().filter(|c| c.is_display_target).collect();
        list.sort_by(|a, b| {
            b.ltv
                .unwrap_or(0.0)
                .partial_cmp(&a.ltv.unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        // 🔴 開いた瞬間に空の画面を出さない。**取引がいちばん多い法人**を既定にする。
        //    ①今日動く先の1件目にしなかったのは、あちらが日によって変わるので
        //    「昨日と同じ顧客を続けて見る」ができなくなるため。
        //    取引数が多い法人は履歴が長く、この画面（1顧客を深く見る）の値打ちが出る。
        let default_houjin = list
            .iter()
            .max_by(|a, b| {
                a.deal_count
                    .unwrap_or(0.0)
                    .partial_cmp(&b.deal_count.unwrap_or(0.0))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|c| c.houjin.clone());
        return json!({
            "meta": {"today": today.to_string(), "all_cached": sheets.all_cached},
            "default_houjin": default_houjin,
            "default_reason": "取引がいちばん多い法人を既定で開いています。\
        「毎日 → 今日」の1件目にしていないのは、あちらが日によって変わるので\
        「昨日と同じ顧客を続けて見る」ができなくなるためです",
            "index": list.iter().map(|c| {
                let f = fflags.get(&c.houjin).copied().unwrap_or_default();
                json!({
                    "houjin": c.houjin, "name": c.name, "ltv": c.ltv,
                    "deals": c.deal_count, "sites": c.kyoten_unique,
                    "kigyouzentaininzuu": c.kigyouzentaininzuu,
                    "monthly_amount_max": c.monthly_amount_max,
                    "oubo_total": c.oubo_total,
                    "mensetu_total": c.mensetu_total,
                    "syoudaku_total": c.syoudaku_total,
                    "max_renewal_no": c.max_renewal_no,
                    "active": c.active_deal_count, "last_expiration": c.last_expiration,
                    // 注力かどうかと、**なぜ注力なのか**。理由を出さないと絞り込めない
                    "focus": f.any, "focus_why": f.reasons(),
                    // 稼働中の案件の段階ごとの件数 [{key, label, n}]（段階の順）
                    "phases": phases_by_houjin.get(&c.houjin).map(|m| super::phase::KEYS.iter()
                        .filter_map(|k| m.get(k).map(|n| json!({
                            "key": k, "label": super::phase::label_of_key(k), "n": n})))
                        .collect::<Vec<_>>()).unwrap_or_default(),
                })
            }).collect::<Vec<_>>(),
            "focus": focus,
            "note": "houjin を付けると1社の明細を返します",
        });
    };

    let c = cust.iter().find(|x| x.houjin == h);
    let mut ds: Vec<&Deal> = deals.iter().filter(|d| d.houjin_resolved == h).collect();
    ds.sort_by(|a, b| a.contract_start_date.cmp(&b.contract_start_date));

    // MTG の履歴
    let mut mtgs = Vec::new();
    let ids: HashSet<&str> = ds.iter().map(|d| d.id.as_str()).collect();
    for r in &sheets.mtg.rows {
        let did = sheets.mtg.get(r, "deal_id");
        if !ids.contains(did) {
            continue;
        }
        mtgs.push(json!({
            "deal_id": did,
            "date": sheets.mtg.get(r, "開催日"),
            "risk": sheets.mtg.get(r, "リスク判定"),
            "todo": sheets.mtg.get(r, "やること"),
            "concern": sheets.mtg.get(r, "顧客の懸念"),
            "positive": sheets.mtg.get(r, "前向きシグナル"),
            "next": sheets.mtg.get(r, "次回予定"),
            // 🔴 中身が空なのは「まだ抽出していない」。記録が無いのとは違う
            "extracted": !sheets.mtg.get(r, "やること").trim().is_empty(),
            // 約束の件数。中身を外したとき（[`gate_customer_mtgs`]）に残す
            "promises": super::deal_detail::promise_count(sheets.mtg.get(r, "抽出"), sheets.mtg.get(r, "やること")),
        }));
    }
    mtgs.sort_by(|a, b| {
        a["date"]
            .as_str()
            .unwrap_or("")
            .cmp(b["date"].as_str().unwrap_or(""))
    });

    /* ---- 採用単価を3つの出し方で ----
    🔴 1つの数字に見せない。出し方で値が変わることを画面に出す。
      (1) 総額 ÷ 採用数      … いちばん素直。ただし稼働中は金額が丸ごと乗る
      (2) 月割り             … 金額 ÷ 契約期間 × 経過月数 ÷ 採用数
      (3) 同じ進捗帯の中央値 … 進捗が近い契約どうしで比べる */
    // 同じ進捗帯（稼働中の本体契約だけ）の採用単価の中央値。`cpa_band_medians` 参照
    let band_med = cpa_band_medians(&deals, today);

    let cpa3: Vec<Value> = ds
        .iter()
        .map(|d| {
            let total = cpa(d);
            let monthly_cpa = match (d.amount, d.contract_period, d.syoudaku, progress(d, today)) {
                (Some(a), Some(p), Some(sy), Some(pg)) if p > 0.0 && sy > 0.0 => {
                    Some(a / p * (p * pg.min(1.0)).max(1.0) / sy)
                }
                _ => None,
            };
            json!({
                "deal_id": d.id, "name": d.name, "start": d.contract_start_date,
                "total": total, "monthly": monthly_cpa,
                // 🔴 帯と中央値は**稼働中の契約にだけ**付ける。決着済みの単価は
                //    稼働中の中央値と比べる相手ではない（採用数が出そろっている）
                "band": cpa_band_of(d, today).filter(|_| d.is_active).map(|b| CPA_BANDS[b].0),
                "band_median": cpa_band_of(d, today)
                    .filter(|_| d.is_active)
                    .and_then(|b| band_med[b].0),
                "syoudaku": d.syoudaku,
                "censored": d.right_censored, "active": d.is_active,
            })
        })
        .collect();

    /* ---- 月次推移（プロパティ履歴から）---- */
    let series = super::series_of(&sheets.history);
    let this_month = today.format("%Y-%m").to_string();
    let monthly: Vec<Value> = ds
        .iter()
        .map(|d| {
            // 🔴 埋めるのは**満了月まで**（今月のほうが早ければ今月まで）。
            //    以前は全取引を今月まで埋めていて、何年も前に満了した契約の線が
            //    今月まで平らに伸びていた（満了後に契約中の値が続いたように見える）。
            //    満了日が空なら今月まで（どこで終わったか分からないので切らない）。
            let until = match d.manryou_month() {
                Some(m) if m < this_month.as_str() => m.to_string(),
                _ => this_month.clone(),
            };
            json!({
                "deal_id": d.id, "name": d.name, "start": d.contract_start_date,
                "period": d.contract_period,
                // 🔴 横軸は**暦の月**（`month_index`、始月を1）。変更履歴が月単位なので。
                //    月の途中に始まった契約は、契約 6ヶ月でも暦では7か月にまたがる
                //    （案件一覧の稼働中604件のうち553件がこれ。`contract_month` の実測）。画面は横軸を
                //    「Nヶ月」ではなく暦の月で出し、期間とまたがる月数の違いを書く。
                "expiration": d.contract_expiration_date,
                // 契約期間どおりなら満了する日（`std_expiration`）。画面は実際の満了日と比べて、
                // 暦でまたがる月数が期間と違う理由を選ぶ。🔴 span_months だけで選ぶと、
                // 1日に始まって満了日が1か月後ろにずれた取引（fixture 2件）にも
                // 「月の途中に始まったので」と出ていた
                "std_expiration": std_expiration(&d.contract_start_date, d.contract_period)
                    .map(|x| x.to_string()),
                // 開始の月から満了の月まで、暦で何か月にまたがるか。満了日が空・読めなければ null
                "span_months": d
                    .manryou_month()
                    .and_then(|m| month_index(&d.contract_start_date, m)),
                "until": until,
                "series": monthly_of(&series, d, &["oubo", "mensetu", "syoudaku"], &until),
                "nps": monthly_of(&series, d, super::NPS_PROPS, &until),
            })
        })
        .collect();

    /* ---- 担当交代と接触（時系列に載せる）---- */
    let hv = &sheets.handover;
    let handover: Vec<Value> = hv
        .rows
        .iter()
        .filter(|r| ids.contains(hv.get(r, "deal_id")))
        .map(|r| {
            json!({
                "deal_id": hv.get(r, "deal_id"), "date": hv.get(r, "date"),
                "from": hv.get(r, "from"), "to": hv.get(r, "to"),
                "reflected": hv.get(r, "reflected"),
            })
        })
        .collect();

    let (cmap, _, _) = contacts_by_deal(&sheets.call, &sheets.factual_mtg());
    let contacts: Vec<Value> = ds
        .iter()
        .map(|d| {
            let dates = cmap.get(&d.id).map(Vec::as_slice).unwrap_or_default();
            json!({
                "deal_id": d.id,
                "dates": sheets.contact_count(dates.len()).map(|_| dates),
            })
        })
        .collect();

    // 拠点ごとの採用単価
    let mut by_site: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
    for d in &ds {
        let Some(v) = cpa(d) else { continue };
        let k = if d.kyoten_key.is_empty() {
            "(拠点不明)"
        } else {
            d.kyoten_key.as_str()
        };
        by_site.entry(k).or_default().push(json!({
            "deal_id": d.id, "start": d.contract_start_date, "cpa": v,
            "syoudaku": d.syoudaku, "amount": d.amount,
            "renewal_no": d.renewal_no,
            // 未確定の点。実線でつながない
            "censored": d.right_censored, "active": d.is_active,
        }));
    }

    json!({
        "meta": {
            "today": today.to_string(),
            "houjin": h,
            "found": c.is_some(),
            "all_cached": sheets.all_cached,
        },
        "customer": c.map(|c| {
            let f = fflags.get(&c.houjin).copied().unwrap_or_default();
            json!({
                "name": c.name, "ltv": c.ltv, "deals": c.deal_count,
                "sites": c.kyoten_unique, "active": c.active_deal_count,
                "max_renewal_no": c.max_renewal_no, "last_expiration": c.last_expiration,
                "focus": f.any, "focus_why": f.reasons(),
            })
        }),
        // 注力の内訳。🔴 明細を開いていても出す（一覧に戻らないと分からない、を作らない）
        "focus": focus,
        "deals": ds.iter().map(|d| json!({
            "deal_id": d.id, "name": d.name,
                "stage": d.stage_label, "kind": d.contract_kind,
            "start": d.contract_start_date, "expiration": d.contract_expiration_date,
            "renewal_no": d.renewal_no, "amount": d.amount,
            "oubo": d.oubo, "mensetu": d.mensetu, "syoudaku": d.syoudaku,
            "is_active": d.is_active, "right_censored": d.right_censored,
            "site": d.kyoten_key,
            // 拠点の表示名（顧客の画面の拠点の表・選択欄）。site は照合用の鍵で人が読む名前ではない（Deal::site_name）
            "site_name": d.site_name(),
        })).collect::<Vec<_>>(),
        "mtgs": mtgs,
        "cpa_by_site": by_site.iter().map(|(k, v)| json!({"site": k, "points": v}))
            .collect::<Vec<_>>(),
        // 応募 → 面接 → 採用 の落ち方。**0 と欠損を分ける**
        "funnel": {
            "oubo": sum_opt(&ds, |d| d.oubo),
            "mensetu": sum_opt(&ds, |d| d.mensetu),
            "syoudaku": sum_opt(&ds, |d| d.syoudaku),
        },
        // 採用単価を3つの出し方で。1つの数字に見せない
        "cpa3": cpa3,
        // 契約ごとの月次推移（プロパティ履歴から。現在値ではない）
        "monthly": monthly,
        // 担当の交代。時系列に載せる
        "handover": handover,
        "contacts": contacts,
    })
}

/// 非空だけ足す。1件も無ければ `None`（0 と「値が無い」を分ける）。
fn sum_opt(ds: &[&Deal], f: impl Fn(&Deal) -> Option<f64>) -> Option<f64> {
    let vs: Vec<f64> = ds.iter().filter_map(|d| f(d)).collect();
    if vs.is_empty() {
        None
    } else {
        Some(vs.iter().sum())
    }
}

// ================================================================ コンサルタント一覧

/// 1行1担当者。**毎朝これを見て、手が回っていない場所を探す画面**。
///
/// 🔴 **担当者の評価ではない。** 手が足りていない場所を見つけるためのもの。
/// 🔴 **接触率で見る。件数では見ない。** 件数だと持ち案件が多い人ほど大きく出て、
///    手が回っているかが分からなくなる。
///    接触率 ＝ 接触があった月 ÷ （案件 × 経過月）。**分母を必ず一緒に返す**。
/// 🔴 接触 ＝ MTG または60秒超の通話。**メールは数えない。**
pub fn build_consultants(sheets: &Sheets, today: NaiveDate) -> Value {
    let deals = deals_of(&sheets.deal);
    let act: Vec<&Deal> = deals.iter().filter(|d| d.is_active).collect();
    let who = consultant_of(&sheets.owner_hist);
    let focus = focus_of(&sheets.customer);
    let contacts =
        super::contract_contacts(&sheets.deal, &sheets.call, &sheets.factual_mtg(), today);
    let nps = latest_nps(&sheets.history);

    struct Agg {
        n: usize,
        months: usize,
        touched: usize,
        atv_max: Option<f64>,
        focus: usize,
        expiring: usize,
        nps_low: usize,
        no_contact: usize,
        retired: bool,
    }
    let mut by: BTreeMap<String, Agg> = BTreeMap::new();
    let mut unknown = 0usize;
    let mut retired_deals = 0usize;
    let active_ids: HashSet<&str> = act.iter().map(|d| d.id.as_str()).collect();
    let ties = super::consultant_ties(&sheets.owner_hist, &active_ids);

    for d in &act {
        let Some((name, retired)) = who.get(&d.id) else {
            // 担当が取れない取引。**「その他」に混ぜない**。件数だけ出す
            unknown += 1;
            continue;
        };
        let e = by.entry(name.clone()).or_insert(Agg {
            n: 0,
            months: 0,
            touched: 0,
            atv_max: None,
            focus: 0,
            expiring: 0,
            nps_low: 0,
            no_contact: 0,
            retired: false,
        });
        e.n += 1;
        e.retired |= *retired;
        if *retired {
            retired_deals += 1;
        }

        // 接触率の分母と分子。🔴 ③案件の立ち位置と同じ関数を使う
        let (touched, months) = super::contact_rate_of(d, &contacts, today);
        e.months += months;
        e.touched += touched;
        if !contacts.contains_key(&d.id) {
            e.no_contact += 1;
        }

        if let Some(a) = d.amount {
            e.atv_max = Some(e.atv_max.map_or(a, |x: f64| x.max(a)));
        }
        if *focus.get(&d.houjin_resolved).unwrap_or(&false) {
            e.focus += 1;
        }
        if let Some(ed) = date10(&d.contract_expiration_date) {
            let dte = (ed - today).num_days();
            if (0..=60).contains(&dte) {
                e.expiring += 1;
            }
        }
        if matches!(nps.get(&d.id), Some((_, v)) if *v <= super::NPS_LOW) {
            e.nps_low += 1;
        }
    }

    let rows: Vec<Value> = by
        .iter()
        .map(|(name, a)| {
            json!({
                "consultant": name,
                "n_active": a.n,
                // 🔴 率だけ出さない。分子と分母を必ず添える
                "contact_touched": sheets.contact_count(a.touched),
                "contact_months": a.months,
                "contact_rate": sheets.contact_count(a.touched).and_then(|n| rate(n as f64, a.months as f64)),
                "atv_max": a.atv_max,
                "focus": a.focus,
                "expiring": a.expiring,
                "nps_low": a.nps_low,
                "no_contact": sheets.contacts_known().then_some(a.no_contact),
                "retired": a.retired,
                // 🔴 母数（案件×経過月）が小さい担当者は、図に載せると誤読を生む。
                //    1案件・5か月で 0% の人が、33案件で 24.4% の人より「悪い」位置に並ぶ。
                //    画面はこの印を見て**図からだけ外す**。表には残す（接触ゼロは拾いたい）。
                "small_n": a.months < super::MIN_CONTACT_MONTHS,
            })
        })
        .collect();

    json!({
        "meta": {
            "today": today.to_string(),
            "n_active": act.len(),
            "n_consultant": rows.len(),
            "unknown_owner": unknown,
            // 🔴 案件の数と担当の人数を両方出す。片方だけだと画面が食い違って見える
            "retired_deals": retired_deals,
            "retired_people": by.values().filter(|a| a.retired).count(),
            // 同じ日に複数行あって、どちらを採るかで担当が変わる取引
            "owner_ties": ties,
            "all_cached": sheets.all_cached,
        },
        "contact_rule": "接触 ＝ MTG または60秒超の通話（メールは数えない）。\
    その契約の期間の接触だけを数えます（前の契約の接触は前の契約に数えます）。\
    接触率 ＝ 接触があった月 ÷（案件 × 経過月）。件数ではなく率で見るのは、\
    件数だと持ち案件が多い人ほど大きく出て、手が回っているかが分からなくなるため",
        "small_n_rule": format!(
            "接触率の図には、分母（案件 × 経過月）が {} か月未満の担当者を載せていません。\
    1案件・数か月の分母で 0% になった人が、何十案件も抱えて 20% 台の人より「悪い」位置に\
    並ぶと、実態とずれて読まれるためです。表には残しています（1案件でも接触ゼロなら拾いたいので）。",
            super::MIN_CONTACT_MONTHS),
        // 🔴 定義は `FocusFlags`（mod.rs）の実測どおり。以前ここだけ訂正前の
        //    「月額30万超 / 拠点が複数」が残っていた。画面の文字列に Markdown の ** を入れない
        "focus_rule": "重点顧客は、月額30万以上 ／ 従業員1,000名以上 ／ 拠点3つ以上 のいずれかに当たる法人です。\
    シートに入っている値をそのまま読んでいて、ここで作り直していません",
        "owner_rule": "担当は consultant が正本です（hubspot_owner_id ではありません）。\
    取引ごとに、担当履歴のいちばん新しい行を採っています。\
    同じ日に複数行ある取引では、シートで後に来る行（＝追記順で新しい方）を採っています",
        "rows": rows,
    })
}

// ================================================================ 見方の印（段B、09 の 10 章②）

/// 名札「接触が30日を超えて空いている」。文字は `deal_rows` の名札そのもの
const FLAG_CONTACT_GAP30: &str = "接触が30日を超えて空いている";
/// 接触の記録が無いのに注意を付けていない理由（`no_contact_due`）
const NO_CONTACT_EARLY: &str =
    "接触の記録は無いが、契約を始めて30日たっていない（か開始日が空の）ため注意を付けていない";
/// 見方「最優先」の金額の線。前の成果とリスクの軸（満了60日以内 かつ 50万円以上）と同じ
const ACT_TOP_MIN_AMOUNT: f64 = 500_000.0;
/// 見方「接触が90日を超えて無い」の日数。前の電話の「沈黙している取引」（最後の接触から90日超）と同じ
const ACT_SILENT_DAYS: i64 = 90;
/// MTG のリスク判定で「高」とする値（CS_MTG の `リスク判定` 列の値そのもの）
const MTG_RISK_HIGH: &str = "高";

/// 案件一覧の「見方」1つ。
pub(super) struct ActView {
    /// URL の `?view=` と行の `views` に入る鍵
    pub key: &'static str,
    /// 画面に出す名前
    pub label: &'static str,
    /// 定義の1行（画面にそのまま出る）
    pub rule: &'static str,
    /// 前の定義の出どころ（画面に出す）。前に一覧が無かったものは None
    pub old: Option<&'static str>,
}

/// 集計の「手を打つ先」の表4つを、名札（`deal_rows` の印）に寄せ直したもの。
///
/// 🔴 2026-09-29 ユーザーの判断（09 の 10 章②）: 表ごとに違っていた定義を、案件一覧の名札と帯に揃える。
///    前の定義で入っていて外れる案件は、`act_view_diff` が件数と理由つきで返す（黙って消さない）。
///    どれも名札・帯・行の値だけで決まる（行を見れば、なぜ入ったかが分かる）。
pub(super) const ACT_VIEWS: [ActView; 7] = [
    ActView {
        key: "top",
        label: "最優先（満了まで60日以内で、接触も空いている）",
        rule: "注意「満了まで60日以内」と、接触の注意（「接触の記録が無い」か「接触が30日を超えて空いている」）の\
両方がつき、金額が50万円以上の案件",
        old: Some("成果とリスクの「最優先（2軸とも赤）」"),
    },
    ActView {
        key: "silent",
        label: "接触が90日を超えて無い",
        rule: "注意「接触の記録が無い」、または注意「接触が30日を超えて空いている」のうち最後の接触から90日を超える案件。\
接触は MTG または60秒超の通話です（電話だけでは数えません）。契約開始前の案件と、契約を始めたばかりで接触の記録が無い案件は、注意と同じく入れていません",
        old: Some("電話の「沈黙している取引」（60秒超の通話だけで数え、マーケ関連を外していた）"),
    },
    ActView {
        key: "no_mtg",
        // 🔴 2026-09-29 ユーザーの判断（2026-10-01 再確認）: 初回契約で MTG をしないことは実務上ありえない。ここに残る案件は
        //    「していない」ではなく「記録が欠けている」と読む。名前・定義文とも「見つからない」にそろえる。
        //    初回契約に限った判断なので、定義文にもそう書く（継続契約まで広げて言い切らない）
        label: "初回契約で MTG の記録が見つからない",
        rule: "初回契約（HubSpot の売上回数が1回）で、MTGが空いている期間の区分が「MTGの記録が見つからない」の案件（録画とメール由来の実施日のどちらにも見つからない）。\
立ち上がり期（契約開始30日以内）と開始前は区分を付けないので入りません。売上回数を読めなかった案件も入りません。\
初回契約で MTG をしないことは実務上ないので、MTG はしていて記録が欠けていると読みます（初回契約に限った読み方です）。\
欠ける理由の候補は、MTG 台帳への反映の遅れ・録画なし・録画が取引に紐づいていない・メールに残っていない、です",
        // 🔴 前の表の名前は、画面に出ていたとおりに残す（書き換えると、覚えている人が照合できず、履歴として事実でなくなる）。
        //    いまの読み方（していないのではなく、記録が見つからない）は括弧の中に添える
        old: Some("立ち上がりの「MTG の記録がまだ無い初回契約」（当時の名前のまま。録画だけで数え、マーケ関連を外していた。\
いまは「していない」ではなく「記録が見つからない」と読みます）"),
    },
    ActView {
        key: "mtg_risk",
        label: "MTG でリスク高",
        rule: "リスク判定のある MTG のうち、いちばん新しいものの判定が「高」の案件。\
抽出を通していない MTG は判定が無いので、その前の判定を見ています",
        old: None,
    },
    // 2026-10-21 メニュー整理: 「滞留した案件」「いま見るべき顧客」の表を見方にした。
    // 件数は元の画面と同じ（滞留は stage_stay.rs の定義そのまま。NPS は名札「満足度が4以下」と同じ集合）
    ActView {
        key: "stay_esc",
        label: "満了日を過ぎた契約",
        rule: "満了日を過ぎたのに、まだ稼働中のステージにいる案件。滞留日数が45日未満でも入れます",
        old: None,
    },
    ActView {
        key: "stay_long",
        label: "同じステージに45日超",
        rule: "同じ稼働中のステージに45日を超えて止まっている案件（45日ちょうどは含めません）。\
入った日は、いまのステージに変わった最後の日（日本時間）です。満了日を過ぎた契約は「満了日を過ぎた契約」に入れ、こちらには入れません",
        old: None,
    },
    ActView {
        key: "nps_low",
        label: "満足度が4以下",
        rule: "最新の満足度（顧客に聞いた点数）が4以下の案件（満足度が入っている案件だけが対象です）",
        old: None,
    },
];

/// 見方の印を決める材料（`deal_rows` の1行ぶん）。
pub(super) struct ActFacts<'a> {
    pub flags: &'a [&'a str],
    pub amount: Option<f64>,
    pub not_started: bool,
    pub days_since_contact: Option<i64>,
    pub band: super::MtgBand,
    pub mtg_risk: Option<&'a str>,
    /// 「滞留した案件」画面の滞留（満了日を過ぎた契約は含めない）／満了日を過ぎた契約
    pub stay_long: bool,
    pub stay_esc: bool,
}

/// 1件の案件に立つ見方の鍵（`ACT_VIEWS` の順）。🔴 名札・帯・行の値だけで決める（別の数え方を持ち込まない）
pub(super) fn act_views_of(f: &ActFacts) -> Vec<&'static str> {
    let has = |x: &str| f.flags.contains(&x);
    let contact_flag = has(TEAM_FLAG_NO_CONTACT) || has(FLAG_CONTACT_GAP30);
    let mut out = Vec::new();
    if has(TEAM_FLAG_EXPIRY60)
        && contact_flag
        && matches!(f.amount, Some(a) if a >= ACT_TOP_MIN_AMOUNT)
    {
        out.push("top");
    }
    // 開始前は接触の名札が立たないので、ここも入らない（not_started は念のため明示）
    if !f.not_started
        && (has(TEAM_FLAG_NO_CONTACT)
            || (has(FLAG_CONTACT_GAP30)
                && matches!(f.days_since_contact, Some(x) if x > ACT_SILENT_DAYS)))
    {
        out.push("silent");
    }
    // 見方「初回契約で MTG の記録が見つからない」は売上回数（HubSpot）で決まるので、
    // シートだけで覚える行には付けず、`apply_first_sales` が後から付ける
    if f.mtg_risk == Some(MTG_RISK_HIGH) {
        out.push("mtg_risk");
    }
    if f.stay_esc {
        out.push("stay_esc");
    }
    if f.stay_long {
        out.push("stay_long");
    }
    if has(TEAM_FLAG_NPS_LOW) {
        out.push("nps_low");
    }
    out
}

/// 案件の行（`deal_rows`）に、売上回数で決まる「初回契約か」（`first_sales`）と見方 `no_mtg` を付ける。
///
/// 🔴 2026-11-10 ユーザー決定: 初回契約は HubSpot の取引の「売上回数」（number_of_sales）が 1 のもの。
///    売上回数はシートに無く 5 分で変わりうるので、シートと基準日で覚える行（`deal_rows`）の外で付ける（`attach_gates` と同じ）。
///    読めなかった取引は初回契約に数えず、`first_sales` を null にして件数を `meta.sales_unread` に出す。
pub(super) fn apply_first_sales(
    rows: &mut [Value],
    meta: &mut Value,
    sales: &super::first_contract::SalesSnapshot,
) {
    let mut n_view = 0usize;
    let mut unread = 0usize;
    for row in rows.iter_mut() {
        let id = row["deal_id"].as_str().unwrap_or("").to_string();
        let first = sales.is_first(&id);
        row["first_sales"] = if sales.is_unread(&id) {
            unread += 1;
            Value::Null
        } else {
            json!(first)
        };
        let hit = first && row["mtg_band"] == "no_record";
        let mut keys: Vec<&str> = row["views"]
            .as_array()
            .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
            .unwrap_or_default();
        keys.retain(|k| *k != "no_mtg");
        if hit {
            keys.push("no_mtg");
            n_view += 1;
        }
        // 並びは ACT_VIEWS の順に戻す
        let views: Vec<&str> = ACT_VIEWS
            .iter()
            .map(|v| v.key)
            .filter(|k| keys.contains(k))
            .collect();
        row["views"] = json!(views);
    }
    if let Some(m) = meta.as_object_mut() {
        m.insert("sales_unread".into(), json!(unread));
        if let Some(list) = m.get_mut("act_views").and_then(Value::as_array_mut) {
            for v in list.iter_mut().filter(|v| v["key"] == "no_mtg") {
                v["n"] = json!(n_view);
            }
        }
    }
}

/// 取引ごとに、リスク判定のある MTG のうちいちばん新しいものの（開催日, 判定）。
///
/// 🔴 判定が空の MTG は「まだ抽出を通していない」（`build_mtg_quality` の filled_note）ので飛ばす。
///    空を「判定なし＝リスクなし」にすると、抽出が遅れているだけの案件が前の「高」から外れる。
///    同じ日に複数ある取引は、重い方（高 ＞ 中 ＞ 低 ＞ その他）を採る（軽い方を採って見落とさない）。
pub(super) fn latest_mtg_risk_by_deal(mtg: &SheetData) -> HashMap<String, (NaiveDate, String)> {
    let weight = |v: &str| match v {
        "高" => 3,
        "中" => 2,
        "低" => 1,
        _ => 0,
    };
    let mut out: HashMap<String, (NaiveDate, String)> = HashMap::new();
    for row in &mtg.rows {
        let deal = mtg.get(row, "deal_id");
        let v = mtg.get(row, "リスク判定").trim();
        if deal.is_empty() || v.is_empty() {
            continue;
        }
        let Some(d) = date10(mtg.get(row, "開催日")) else {
            continue;
        };
        let e = out
            .entry(deal.to_string())
            .or_insert_with(|| (d, v.to_string()));
        if d > e.0 || (d == e.0 && weight(v) > weight(&e.1)) {
            *e = (d, v.to_string());
        }
    }
    out
}

/// 見方ごとに、前の定義の集合と新しい印の集合を deal_id で突き合わせる。
///
/// 🔴 寄せ直した最初の版では、前の定義で入っていて外れた案件を**件数と理由つきで**画面に出す（09 の 10 章②）。
///    前の集合は前の関数そのもの（`risk` / `build_phone` / `no_mtg`）から取る。ここで前の定義を書き直さない。
///    理由は、その案件の行（名札・帯・日数）から「新しい定義のどこに当たらなかったか」を言うだけにする（推定を足さない）。
///
/// `only` を渡すと、その見方だけを数える（`no_mtg` は売上回数で変わるので、覚えた結果を使わずにここだけ数え直す）。
pub(super) fn act_view_diff(
    sheets: &Sheets,
    today: NaiveDate,
    rows: &[Value],
    sales: &super::first_contract::SalesSnapshot,
    only: Option<&str>,
) -> Value {
    let want = |k: &str| only.is_none_or(|o| o == k);
    let deals = deals_of(&sheets.deal);
    let act: Vec<&Deal> = deals.iter().filter(|d| d.is_active).collect();
    let (raw, _, _) = contacts_by_deal(&sheets.call, &sheets.factual_mtg());
    let contacts =
        super::contract_contacts(&sheets.deal, &sheets.call, &sheets.factual_mtg(), today);
    let ids = |v: &Value| -> Vec<String> {
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|r| r["deal_id"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    let old_top = if want("top") {
        ids(&risk(&act, &raw, &contacts, today, sheets.contacts_known())["top"])
    } else {
        Vec::new()
    };
    let old_silent = if want("silent") {
        ids(&build_phone(sheets, today)["silent"]["rows"])
    } else {
        Vec::new()
    };
    let old_no_mtg = if want("no_mtg") {
        ids(&no_mtg(&act, &first_mtg_by_deal(&sheets.mtg), today, sales)["rows"])
    } else {
        Vec::new()
    };

    let by_id: HashMap<&str, &Value> = rows
        .iter()
        .filter_map(|r| r["deal_id"].as_str().map(|id| (id, r)))
        .collect();
    let has_flag = |r: &Value, f: &str| {
        r["flags"]
            .as_array()
            .is_some_and(|a| a.iter().any(|x| x == f))
    };
    // 外れた案件1件の理由。新しい定義のうち当たらなかった条件を並べる
    let reason = |key: &str, r: &Value| -> String {
        let mut why: Vec<String> = Vec::new();
        let days = r["days_since_contact"].as_i64();
        let contact_words = || match days {
            Some(x) => format!("最後の接触（MTG か60秒超の通話）から {x}日"),
            None => "接触の記録が無い".to_string(),
        };
        match key {
            "top" => {
                if !has_flag(r, TEAM_FLAG_EXPIRY60) {
                    why.push("注意「満了まで60日以内」が無い".into());
                }
                if r["not_started"] == true {
                    why.push("契約開始前（接触の注意を立てない）".into());
                } else if r["n_contact"] == 0 && !has_flag(r, TEAM_FLAG_NO_CONTACT) {
                    why.push(NO_CONTACT_EARLY.into());
                } else if !has_flag(r, TEAM_FLAG_NO_CONTACT) && !has_flag(r, FLAG_CONTACT_GAP30) {
                    why.push(format!("接触の注意が無い（{}）", contact_words()));
                }
                if !matches!(r["amount"].as_f64(), Some(a) if a >= ACT_TOP_MIN_AMOUNT) {
                    why.push("金額が50万円未満か空".into());
                }
            }
            "silent" => {
                if r["not_started"] == true {
                    why.push("契約開始前（接触の注意を立てない）".into());
                } else if r["n_contact"] == 0 {
                    why.push(NO_CONTACT_EARLY.into());
                } else {
                    why.push(format!("{}（90日以内）", contact_words()));
                }
            }
            "no_mtg" => {
                if r["first_sales"] != true {
                    why.push(if r["first_sales"].is_null() {
                        "売上回数を読めなかった（初回契約か分からない）".to_string()
                    } else {
                        "初回契約ではない（売上回数が1回でない）".to_string()
                    });
                }
                let band = r["mtg_band_label"].as_str().unwrap_or("");
                if r["mtg_band"] != "no_record" {
                    let src = r["mtg_source_label"].as_str().unwrap_or("");
                    why.push(if r["mtg_last"].is_null() {
                        format!("MTGが空いている期間の区分が「{band}」")
                    } else {
                        format!(
                            "MTGが空いている期間の区分が「{band}」（最終 MTG の出どころ: {src}）"
                        )
                    });
                }
            }
            _ => {}
        }
        if why.is_empty() {
            why.push("新しい定義の条件に当たらない".into());
        }
        why.join("・")
    };

    let out: Vec<Value> = ACT_VIEWS
        .iter()
        .filter(|v| want(v.key))
        .map(|v| {
            let now: Vec<&str> = rows
                .iter()
                .filter(|r| {
                    r["views"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|x| x == v.key))
                })
                .filter_map(|r| r["deal_id"].as_str())
                .collect();
            let old: Option<&Vec<String>> = match v.key {
                "top" => Some(&old_top),
                "silent" => Some(&old_silent),
                "no_mtg" => Some(&old_no_mtg),
                _ => None,
            };
            let Some(old) = old else {
                return json!({ "key": v.key, "label": v.label, "n": now.len(), "old": null });
            };
            let now_set: HashSet<&str> = now.iter().copied().collect();
            let old_set: HashSet<&str> = old.iter().map(String::as_str).collect();
            let dropped: Vec<Value> = old
                .iter()
                .filter(|id| !now_set.contains(id.as_str()))
                .map(|id| {
                    let r = by_id.get(id.as_str());
                    json!({
                        "deal_id": id,
                        "name": r.map(|r| r["name"].clone()).unwrap_or(Value::Null),
                        "consultant": r.map(|r| r["consultant"].clone()).unwrap_or(Value::Null),
                        "reason": r.map(|r| reason(v.key, r))
                            .unwrap_or_else(|| "案件一覧（稼働中）に無い".to_string()),
                    })
                })
                .collect();
            let added = now.iter().filter(|id| !old_set.contains(*id)).count();
            json!({
                "key": v.key, "label": v.label, "n": now.len(),
                "old": {
                    "where": v.old,
                    "n": old.len(),
                    "kept": old.len() - dropped.len(),
                    "dropped": dropped.len(),
                    // 前の定義には無く、新しい印で入った件数
                    "added": added,
                    "dropped_rows": dropped,
                },
            })
        })
        .collect();
    json!(out)
}

// ================================================================ 案件の立ち位置 / 今日動く先

/// 案件1件の「いまの立ち位置」。②と③で同じものを使う。
///
/// 🔴 **スコアや確率を出さない。** 契約開始時点の AUC は 0.583 で、順位付けの
/// 根拠にならない。代わりに**名札**（NPS4以下・満了が近い・接触が空いている等）を
/// 立てて、その**本数**で並べる。何で上に来たかが画面で説明できる形にする。
///
/// 🔴 2026-09-29 磨き込み: シートを取り直すか日が変わるまで覚えておく（鍵は `act_view_diff_memo` と同じシート9枚と基準日）。
///    行はシートと基準日だけで決まり、今日動く先・案件一覧・チームと担当・満了と継続・案件の詳細が同じ行を毎回数え直していた。
///    fixture の実測（debug ビルド、ほかのビルドと同時に走らせた値）で `deal_rows` 1 回 約 1.2〜1.7 秒、
///    案件一覧の応答（組み立て＋JSON 化、突き合わせは覚えた後）約 1.6〜1.9 秒のうちほとんどがここだった。
///    覚えた後は同じ条件で 約 0.17〜0.34 秒（5回）。シートを取り直した直後の1回目は、先読み・定期更新の後に
///    サーバが先に数えておく（`warm_deal_rows`）。画面の「読み直す」の1回だけは今もその場で数える
pub(crate) fn deal_rows(sheets: &Sheets, today: NaiveDate) -> (Vec<Value>, Value) {
    static MEMO: DiffMemo<(Vec<Value>, Value)> = std::sync::Mutex::new(None);
    let (rows, mut meta) =
        act_view_diff_memo_in(&MEMO, sheets, today, || deal_rows_uncached(sheets, today));
    // 🔴 all_cached だけはシートの中身でなく「今回キャッシュから返せたか」なので、覚えた値でなく今回の値にする
    //    （取り直した直後に覚えた false を、次の応答からもずっと返さない）
    if let Some(m) = meta.as_object_mut() {
        m.insert("all_cached".into(), json!(sheets.all_cached));
    }
    (rows, meta)
}

/// `deal_rows` の中身（覚えずに毎回数える）
pub(super) fn deal_rows_uncached(sheets: &Sheets, today: NaiveDate) -> (Vec<Value>, Value) {
    let deals = deals_of(&sheets.deal);
    let act: Vec<&Deal> = deals.iter().filter(|d| d.is_active).collect();
    let who = consultant_of(&sheets.owner_hist);
    let focus = focus_of(&sheets.customer);
    let contacts =
        super::contract_contacts(&sheets.deal, &sheets.call, &sheets.factual_mtg(), today);
    let nps = latest_nps(&sheets.history);
    let series = super::series_of(&sheets.history);
    let until = today.format("%Y-%m").to_string();
    // 🔴 MTG は**録画（事実）とメール由来（推定）の両方**を見る。
    //    録画だけだと記録が無いものが191件出るが、その多くは「していない」ではなく
    //    「取引に結べていない」。それをそのまま赤にしない（2026-09-23）。
    let last_mtg = super::last_mtg_by_deal(&sheets.factual_mtg(), &sheets.mail_mtg);

    let recorded_last = super::last_recorded_mtg_by_deal(&sheets.mtg);
    // Zoomの開催日を独立して持ち、録画の無い最終日を録画と呼ばない。
    let zoom_last = super::last_mtg_by_deal(
        &super::factual_mtg(&super::empty_history_sheet(), &sheets.zoom_mtg),
        &super::empty_history_sheet(),
    );

    // 表示用のフェーズ（序盤／中盤／終盤）。`phase_of` と同じ区切り
    let band_of = |d: &Deal| -> Option<usize> {
        let p = progress(d, today)?;
        Some(if p < 0.34 {
            0
        } else if p < 0.67 {
            1
        } else {
            2
        })
    };
    // 同じ進捗帯の採用単価の中央値。比べる相手をそろえる。
    // 🔴 稼働中の本体契約だけで作り、区切りはモックと同じ 0.5 / 0.75（`cpa_band_medians`）
    let band_med = cpa_band_medians(&deals, today);

    // 履歴の最新値。🔴 現在値ではない
    let hist_last = |d: &Deal, prop: &str| -> Option<(String, f64, bool)> {
        let pts = series.get(&(d.id.clone(), prop.to_string()))?;
        let f = super::fill_forward(pts, &until);
        f.last().map(|m| (m.month.clone(), m.v, m.carry))
    };

    let mut rows = Vec::new();
    let mut flag_count: BTreeMap<&str, usize> = BTreeMap::new();
    // MTG途絶の帯ごとの件数。帯・出どころ・強制引き上げを別々に数える
    let mut band_count: BTreeMap<&str, usize> = BTreeMap::new();
    let mut src_count: BTreeMap<&str, usize> = BTreeMap::new();
    let mut forced_n = 0usize;
    let mut cover_rec = 0usize;
    let mut cover_mail = 0usize;
    let mut cover_any = 0usize;
    let mut view_count: BTreeMap<&str, usize> = BTreeMap::new();
    let mut phase_count: BTreeMap<&str, usize> = BTreeMap::new();
    let mtg_risk = latest_mtg_risk_by_deal(&sheets.mtg);
    let unlinked_mtg =
        super::unlinked_mtg_deals(sheets.pending_recordings.as_deref(), &sheets.deal);
    let (stay_long, stay_esc) = super::stage_stay::view_ids(sheets, today);
    for d in &act {
        let (owner, retired) = who
            .get(&d.id)
            .map(|(o, r)| (o.clone(), *r))
            .unwrap_or_default();
        // 🔴 契約開始がまだ先の案件がある（実測115件）。
        //    そのまま計算すると「-1 / 6 か月目」と出て読めない。
        //    **開始前は経過月を出さない**（0ヶ月目でもない）。
        // 🔴 開始日が**空**のものは「開始前」ではない（分からない、であって先ではない）。
        //    以前は空も `started = false` に落ちて「開始がまだ先の契約」に数えられていた。
        let start = date10(&d.contract_start_date);
        let not_started = start.is_some_and(|st| st > today);
        let started = start.is_some_and(|st| st <= today);
        // 「契約の N ヶ月目」。🔴 契約の日付で数える（`contract_month`）。
        //    暦の月（`month_index`）で数えていたので、月の途中に始まった契約が
        //    最後の月に「7 / 6 か月目」と期間を超えていた（理由と実測は `contract_month`）。
        let months = if started {
            contract_month(&d.contract_start_date, today)
        } else {
            None
        };
        let days_left = date10(&d.contract_expiration_date).map(|e| (e - today).num_days());
        // 満了日を過ぎてもまだ稼働中。🔴 画面は「何ヶ月目」の代わりに「満了後」と出す。
        //    「15 / 6 か月目」のように期間を超えた数字は、数え間違いに見えて読めない。
        //    実測（fixture・基準日 2026-09-18）で案件一覧の稼働中604件のうち20件
        let past_expiry = matches!(days_left, Some(x) if x < 0);
        let last_contact = contacts.get(&d.id).and_then(|v| v.iter().max().copied());
        let days_since = sheets
            .contacts_known()
            .then_some(last_contact)
            .flatten()
            .map(|l| (today - l).num_days());
        let n_contact = contacts.get(&d.id).map(|v| v.len()).unwrap_or(0);
        // 接触率。🔴 ②コンサルタント一覧と同じ関数。計算を2つ持たない
        let (touched_m, elapsed_m) = super::contact_rate_of(d, &contacts, today);
        let np = nps.get(&d.id);
        // MTG途絶の帯。重大は 60 日（2026-10-21 ユーザー決定。GAS の 90 日とは違う）
        let gap = super::mtg_gap_of(d, &last_mtg, today);
        let source_label = if gap.last.is_some()
            && gap.last == zoom_last.get(&d.id).and_then(|(day, _)| *day)
            && gap.last != recorded_last.get(&d.id).and_then(|(day, _)| *day)
        {
            "Zoom 開催記録（事実）"
        } else {
            gap.source.label()
        };
        *band_count.entry(gap.band.label()).or_insert(0) += 1;
        if gap.band != super::MtgBand::Onboarding {
            let (r, m) = last_mtg.get(&d.id).copied().unwrap_or((None, None));
            if r.is_some() {
                cover_rec += 1;
            }
            if m.is_some() {
                cover_mail += 1;
            }
            if r.is_some() || m.is_some() {
                cover_any += 1;
            }
        }
        if gap.source != super::MtgSource::None {
            *src_count.entry(source_label).or_insert(0) += 1;
        }
        if gap.forced_by_expiry {
            forced_n += 1;
        }
        let band = band_of(d);
        let cband = cpa_band_of(d, today);
        let mycpa = cpa(d);
        let bmed = cband.and_then(|b| band_med[b].0);
        let vs_band = match (mycpa, bmed) {
            (Some(a), Some(b)) if b > 0.0 => Some(a / b),
            _ => None,
        };

        // ---- 名札。🔴 これの本数で並べる。スコアにしない ----
        let mut flags: Vec<&str> = Vec::new();
        // 🔴 満足度の名札は**必ず先頭**に立てる（一番前に出す合図。画面の並べ替えも同じ順を守る）。
        //    値は直近が 4 以下のときだけ（最低値ではない。直近が戻れば外れる）
        if super::low_nps(np.map(|(_, v)| *v)) {
            flags.push(TEAM_FLAG_NPS_LOW);
        }
        if matches!(days_left, Some(x) if (0..=60).contains(&x)) {
            flags.push("満了まで60日以内");
        }
        // 🔴 契約開始がまだ先なら「接触が無い」は当たり前。名札にしない
        // 🔴 接触の記録が1つも無いものには名札を立てる。ただし契約を始めて間もないもの（と開始日が空のもの）には
        //    立てない。案件管理の「接触」のタグと同じ `no_contact_due`（2026-12-25 オーナー決定）。
        //    ④成果とリスクの3軸目はこれを「未測定」として赤にしない。
        //    接触はその契約の期間のものだけを数える（`contract_contacts`）
        if not_started || !sheets.contacts_known() {
            // 開始前、または Zoom の開催記録が未取得。ここでは接触の名札を立てない
        } else if n_contact == 0 {
            if super::no_contact_due(start, today) {
                flags.push("接触の記録が無い");
            }
        } else if matches!(days_since, Some(x) if x > 30) {
            flags.push("接触が30日を超えて空いている");
        }
        if super::high_cpa(mycpa, bmed) {
            flags.push("採用単価が同じ進捗の区分の1.5倍以上");
        }
        if retired {
            flags.push("担当が退職者のまま");
        }
        // 🔴 MTG途絶の名札。**記録が無いものには立てない**（そのまま赤にしない）。
        //    接触の名札（MTG＋60秒超の通話）とは別に立つので、同じ案件に2本つくことがある。
        //    向いている先が違う（あちらは電話も含む「連絡そのもの」、こちらは MTG だけ）。
        if sheets.contacts_known() && gap.forced_by_expiry {
            flags.push("満了90日前でMTGが30日以上空いている");
        } else if sheets.contacts_known() && gap.band.is_alert() {
            flags.push(gap.band.label());
        }
        if super::below_half_target(d) {
            flags.push("採用目標の半分に届いていない");
        }
        for f in &flags {
            *flag_count.entry(f).or_insert(0) += 1;
        }

        // ---- 見方の印（段B、09 の 10 章②）。🔴 上の名札と帯から作る。名札の本数（n_flags）には入れない ----
        let mrisk = mtg_risk.get(d.id.as_str());
        let mut views = act_views_of(&ActFacts {
            flags: &flags,
            amount: d.amount,
            not_started,
            days_since_contact: days_since,
            band: gap.band,
            mtg_risk: mrisk.map(|(_, r)| r.as_str()),
            stay_long: stay_long.contains(&d.id),
            stay_esc: stay_esc.contains(&d.id),
        });
        if !sheets.contacts_known() {
            views.retain(|&view| view != "no_mtg");
        }
        for v in &views {
            *view_count.entry(v).or_insert(0) += 1;
        }

        let oubo = hist_last(d, "oubo");
        let mensetu = hist_last(d, "mensetu");
        let syoudaku = hist_last(d, "syoudaku");
        // 段階（2026-10-26）。面接数は HubSpot の取引の項目 mensetu。いずれ顧客ごとの別のデータから読む
        let phase = super::phase::phase_of_deal(
            start,
            date10(&d.contract_expiration_date),
            d.renewal_no,
            d.mensetu,
            today,
        );
        *phase_count.entry(phase.key()).or_insert(0) += 1;

        rows.push(json!({
            "houjin": d.houjin_resolved,
            "expiry": date10(&d.contract_expiration_date).map(|e| e.to_string()),
            "phase": phase.number(),
            "phase_key": phase.key(),
            "phase_label": phase.label(),
            "overdue_active": phase == super::phase::Phase::Overdue,
            "deal_id": d.id, "name": d.name, "stage": d.stage_label,
            "consultant": owner, "retired": retired,
            "amount": d.amount, "focus": focus.get(&d.houjin_resolved).copied().unwrap_or(false),
            // 契約の N ヶ月目（開始日から1か月ごと。`contract_month`）。開始前・開始日が空なら null
            "months": months,
            // 満了日を過ぎてもまだ稼働中。画面は「何ヶ月目」の代わりに「満了後」と出す
            "past_expiry": past_expiry,
            // 開始前かどうか。画面は「何ヶ月目」の代わりに「開始前」と出す
            "not_started": not_started,
            // 開始日が空。開始前ではない（分からない）
            "start_unknown": start.is_none(),
            "start": d.contract_start_date,
            "period": d.contract_period,
            "days_left": days_left,
            "progress": progress(d, today),
            "band": band.map(|b| ["始めのほう", "半ば", "終わりのほう"][b]),
            "nps": np.map(|(_, v)| *v),
            "nps_month": np.map(|(m, _)| m.clone()),
            "days_since_contact": days_since,
            "n_contact": sheets.contact_count(n_contact),
            // 始めて30日たっていない。接触が無くても画面は赤くせず「始まって30日未満」と出す
            "contact_early": super::contact_early(start, today),
            // 🔴 現在値ではなくプロパティ履歴の最新。carry は「その月に書き換えが無い」
            "oubo": oubo.as_ref().map(|x| x.1), "oubo_carry": oubo.as_ref().map(|x| x.2),
            "mensetu": mensetu.as_ref().map(|x| x.1),
            "mensetu_carry": mensetu.as_ref().map(|x| x.2),
            "syoudaku": syoudaku.as_ref().map(|x| x.1),
            "syoudaku_carry": syoudaku.as_ref().map(|x| x.2),
            // 接触率。🔴 ②と同じ定義・同じ関数。分子と分母を必ず一緒に返す
            "contact_touched": sheets.contact_count(touched_m),
            "contact_months": elapsed_m,
            "contact_rate": sheets.contact_count(touched_m).and_then(|n| rate(n as f64, elapsed_m as f64)),
            // MTG途絶。🔴 **出どころを行ごとに出す**（録画は事実、メールは推定）
            "mtg_band": gap.band,
            "mtg_band_label": gap.band.label(),
            "mtg_days": gap.days,
            "mtg_last": gap.last.map(|x| x.to_string()),
            "mtg_source": gap.source,
            "mtg_source_label": source_label,
            "mtg_forced_by_expiry": gap.forced_by_expiry,
            // MTGが60日以上空いている案件で、同じ会社に案件へ結び付いていないMTG録画がある
            "mtg_unlinked": gap.band == super::MtgBand::Critical && unlinked_mtg.contains(&d.id),
            "saiyomokuhyou": d.saiyomokuhyou,
            "rate_tassei": d.rate_tassei(),
            "cpa": mycpa, "cpa_band_median": bmed, "cpa_vs_band": vs_band,
            // 採用単価を比べた進捗帯（`band` の序盤／中盤／終盤とは区切りが違う）
            "cpa_band": cband.map(|b| CPA_BANDS[b].0),
            "flags": flags,
            "n_flags": flags.len(),
            // 継続回数（同じ契約の続き何回目か）。初回契約かどうかは売上回数で決める（`first_sales`）
            "renewal_no": d.renewal_no,
            // 初回契約（売上回数が1回）か。売上回数はシートに無いので `apply_first_sales` が入れる（読めなければ null）
            "first_sales": Value::Null,
            "first_contract": {"gates": [], "overdue_count": 0},
            // 判定のある MTG のうち、いちばん新しいもののリスク判定と開催日（無ければ null）
            "mtg_risk": mrisk.map(|(_, r)| r.clone()),
            "mtg_risk_date": mrisk.map(|(dt, _)| dt.to_string()),
            // 見方の印（ACT_VIEWS の key）。案件一覧の「見方」ボタンはこれで絞る
            "views": views,
        }));
    }

    // 名札の本数が多い順。同数なら金額の大きい順
    rows.sort_by(|a, b| {
        b["n_flags"]
            .as_u64()
            .unwrap_or(0)
            .cmp(&a["n_flags"].as_u64().unwrap_or(0))
            .then_with(|| {
                b["amount"]
                    .as_f64()
                    .unwrap_or(-1.0)
                    .partial_cmp(&a["amount"].as_f64().unwrap_or(-1.0))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });

    // 帯は決まった順に並べる（件数順にすると毎日入れ替わって読めない）
    let band_order = [
        super::MtgBand::Critical,
        super::MtgBand::Yellow,
        super::MtgBand::Recent,
        super::MtgBand::NoRecord,
        super::MtgBand::Onboarding,
    ];
    let n_judged = act.len()
        - band_count
            .get(super::MtgBand::Onboarding.label())
            .copied()
            .unwrap_or(0);
    let meta = json!({
        "today": today.to_string(),
        "n_active": act.len(),
        "all_cached": sheets.all_cached,
        // 段階ごとの件数（鍵は phase_key）
        "phase_counts": phase_count.iter().map(|(k, v)| json!({"key": k, "n": v}))
            .collect::<Vec<_>>(),
        "flag_counts": flag_count.iter().map(|(k, v)| json!({"label": k, "n": v}))
            .collect::<Vec<_>>(),
        // 開始前の契約には立てない名札（上の not_started）。案件一覧はこの名札で絞ったとき、開始前の件数を件数の行に添える。
        // 🔴 2026-09-30 検証: 今日の札は「開始済みの稼働中 545 件のうち 61 件」、押した先は「604 件中 61 件を表示」で、
        //    同じ 61 件の分母が 2 通りに見えた。どちらも正しいので、違いの 59 件（開始前）を行き先でも書く
        "started_only_flags": [TEAM_FLAG_NO_CONTACT, FLAG_CONTACT_GAP30],
        "mtg_gap": {
            "bands": band_order.iter().map(|b| json!({
                "band": b, "label": b.label(),
                "n": band_count.get(b.label()).copied().unwrap_or(0),
                "alert": b.is_alert(),
            })).collect::<Vec<_>>(),
            "forced_by_expiry": forced_n,
            "sources": src_count.iter().map(|(k, v)| json!({"label": k, "n": v}))
                .collect::<Vec<_>>(),
            // 帯を付けた母数（立ち上がり期を除いた稼働中）に対する被覆
            "n_judged": n_judged,
            "coverage": {
                "recording": cover_rec, "recording_rate": rate(cover_rec as f64, n_judged as f64),
                "mail": cover_mail, "mail_rate": rate(cover_mail as f64, n_judged as f64),
                "either": cover_any, "either_rate": rate(cover_any as f64, n_judged as f64),
            },
            // 🔴 画面にそのまま出る文。中の仕組みの名前（GAS・no_mtg_alerter）を書かない
            //    （2026-09-24 実機: today の図の注記に「GAS（no_mtg_alerter）」と出ていた）。
            //    現場が知っているのは、毎朝 Slack に届く MTG 途絶の警告のほう
            "rule": format!(
                "最終MTGからの経過日数で分けています。注意 {}〜{}日 ／ 重大 {}日以上。\
    契約開始から{}日以内は立ち上がり期として区分を付けていません。\
    満了まで{}日以内で{}日以上空いているものは、経過日数に関わらず重大にしています。\
    重大の線引きは 60 日で、案件管理の「アラート案件」と同じです",
                super::MTG_GAP_YELLOW_DAYS, super::MTG_GAP_CRITICAL_DAYS - 1,
                super::MTG_GAP_CRITICAL_DAYS, super::MTG_ONBOARDING_GRACE_DAYS,
                super::MTG_PRE_TERMINATION_DAYS, super::MTG_PRE_TERMINATION_GAP_DAYS),
            // 🔴 2026-09-29 ユーザーの判断: 初回契約で MTG をしないことは実務上ない。記録が欠ける理由の候補を添える。
            //    ただし判断は初回契約について。帯には初回契約でない案件も入る（fixture 2026-09-18: 帯 44 件のうち
            //    初回契約 21 件）。継続の期間まで「MTG はしていた」と言い切ると推定を事実のように書くので、分けて書く
            "no_record_note": "「記録が見つからない」は「MTGをしていない」とは限りません。\
    初回契約では MTG をしないことは実務上ないので、MTG はしていて、記録が欠けていると読みます\
    （欠ける理由の候補: MTG 台帳への反映の遅れ・録画なし・録画が取引に紐づいていない）。\
    初回契約でない案件は、MTG をしていない場合と記録が欠けている場合のどちらもありえ、このデータでは分けられません。\
    どちらか決められないので、注意は立てていません。\
    録画（事実）とメール由来の実施日（推定・±1日で83.3%）の両方を見たうえで、\
    それでも見つからなかったものだけがここに入ります",
            "source_note": "行ごとに、その日付をどちらから取ったかを出しています。\
    録画は事実、メール由来は推定です。1つの数字にまとめていません",
        },
        // 「採用単価が同じ進捗帯の1.5倍以上」の比べる相手。帯ごとの件数と中央値
        "cpa_bands": CPA_BANDS.iter().zip(band_med.iter()).map(|((label, lo, hi), (med, n))| json!({
            "label": label, "lo": lo, "hi": hi, "n": n, "median": med,
        })).collect::<Vec<_>>(),
        "cpa_band_rule": format!(
            "採用単価は、稼働中の契約どうしを契約の進み具合（前半 0〜50% ／ 50〜75% ／ 75〜100%）で\
    そろえて比べています。結果が出た契約とは比べていません（採用数が出そろっていて、必ず安く見えるため）。\
    件数が {CPA_BAND_MIN_N} 件に満たない区分は真ん中の値を出さず、注意も立てていません"),
        // 見方の印（段B）。定義の1行と件数。画面は並びをこの順に出す
        "act_views": ACT_VIEWS.iter().map(|v| json!({
            "key": v.key, "label": v.label, "rule": v.rule,
            "n": view_count.get(v.key).copied().unwrap_or(0),
        })).collect::<Vec<_>>(),
    });
    (rows, meta)
}

/// ②案件の立ち位置。稼働中の全件を返す（画面で並び替える）。
/// 🔴 見方の突き合わせ（`act_view_diff`）はここだけで返す（今日動く先・チームと担当には要らない）。
pub fn build_deal_board(sheets: &Sheets, today: NaiveDate) -> Value {
    build_deal_board_with_sales(sheets, today, &Default::default())
}

/// 初回契約（売上回数が1回）の判定に `sales` を使う版。画面の API はこちら。
/// 🔴 突き合わせはシートと基準日で覚える（重い `build_phone` を含むため）。売上回数で変わる `no_mtg` だけは毎回数え直して差し替える
pub(super) fn build_deal_board_with_sales(
    sheets: &Sheets,
    today: NaiveDate,
    sales: &super::first_contract::SalesSnapshot,
) -> Value {
    let (mut rows, mut meta) = deal_rows(sheets, today);
    apply_first_sales(&mut rows, &mut meta, sales);
    let mut diff = act_view_diff_memo(sheets, today, || {
        act_view_diff(sheets, today, &rows, sales, None)
    });
    let fresh = act_view_diff(sheets, today, &rows, sales, Some("no_mtg"));
    if let (Some(list), Some(entry)) = (diff.as_array_mut(), fresh.get(0)) {
        for v in list.iter_mut().filter(|v| v["key"] == "no_mtg") {
            *v = entry.clone();
        }
    }
    if let Some(m) = meta.as_object_mut() {
        m.insert("act_view_diff".into(), diff);
    }
    json!({"meta": meta, "rows": rows})
}

/// 見方の突き合わせを覚えておく鍵。読んだシート9枚（の置き場所）と基準日。
///
/// 🔴 シートは `SheetStore` がキャッシュした `Arc` をそのまま渡してくるので、取り直すまでは同じ `Arc` になる。
///    `Weak` で持つのは、覚えている間にシートの割り当てが解放されて同じ番地が別のシートに使われ、
///    違うデータを同じ鍵と見なすのを防ぐため（`Weak` は中身を持ち続けない。取り直した後の古い中身は解放される）。
pub(super) type DiffKey = (NaiveDate, [std::sync::Weak<SheetData>; 12]);

fn diff_key(sheets: &Sheets, today: NaiveDate) -> DiffKey {
    let w = std::sync::Arc::downgrade;
    (
        today,
        [
            w(&sheets.deal),
            w(&sheets.call),
            w(&sheets.mtg),
            w(&sheets.history),
            w(&sheets.customer),
            w(&sheets.mail_mtg),
            w(&sheets.handover),
            w(&sheets.owner_hist),
            w(&sheets.meta),
            w(&sheets.zoom_mtg),
            w(&sheets.mail_history),
            // 案件の行の「未連携のMTGあり」に使う。読めていないときは空の鍵どうしで同じと見なす
            sheets
                .pending_recordings
                .as_ref()
                .map(w)
                .unwrap_or_default(),
        ],
    )
}

/// `act_view_diff` を、シートを取り直すか日が変わるまで覚えておく。
///
/// 🔴 2026-09-29 検証の指摘: 前の定義の集合を取るのに電話の集計（`build_phone`）ごと回していて、案件一覧を開くたびに
///    重くなっていた。fixture の実測（debug ビルド・5回平均）で `deal_rows` 約 990ms に対し `act_view_diff` 約 580ms、
///    うち `build_phone` 約 350ms。前の定義は前の関数そのものから取る決まり（`act_view_diff` の説明）は変えず、
///    同じシートと基準日なら結果は同じなので、覚えておいて使い回す。
///    突き合わせは `deal_rows` の行から作るが、行もシートと基準日だけで決まるので、鍵はシートと基準日で足りる。
///    生成時刻のシートが読めなかったときは毎回新しい空のシートになるので、覚えたものは使われない（前と同じく毎回数える）。
fn act_view_diff_memo(sheets: &Sheets, today: NaiveDate, make: impl FnOnce() -> Value) -> Value {
    static MEMO: DiffMemo = std::sync::Mutex::new(None);
    act_view_diff_memo_in(&MEMO, sheets, today, make)
}

pub(super) type DiffMemo<T = Value> = std::sync::Mutex<Option<(DiffKey, T)>>;

/// 覚えておく場所を渡せる形（テストは自分の場所を使う。並んで走るほかのテストと取り合わない）
///
/// 案件の行（`deal_rows`）も同じ鍵で覚えるので、中身の型は選べる（`T`）
pub(super) fn act_view_diff_memo_in<T: Clone>(
    memo: &DiffMemo<T>,
    sheets: &Sheets,
    today: NaiveDate,
    make: impl FnOnce() -> T,
) -> T {
    let key = diff_key(sheets, today);
    let same = |a: &DiffKey, b: &DiffKey| {
        a.0 == b.0 && a.1.iter().zip(b.1.iter()).all(|(x, y)| x.ptr_eq(y))
    };
    if let Ok(g) = memo.lock() {
        if let Some((k, v)) = g.as_ref() {
            if same(k, &key) {
                return v.clone();
            }
        }
    }
    // 計算は鍵を放してから（重い計算の間、ほかの応答を待たせない）
    let v = make();
    if let Ok(mut g) = memo.lock() {
        *g = Some((key, v.clone()));
    }
    v
}

/// 今日動く先の候補か。名札2本以上・満足度4以下・初回契約の期限超過のいずれか。
/// 名札 1 本でも満足度が低い案件を落とさない。満足度が無い案件は名札が付かないので、
/// 「問題なし」ではなく「回答が無いだけ」。画面は値の欄に「満足度 未回答」と出す。
pub(crate) fn is_today_candidate(row: &Value) -> bool {
    row["n_flags"].as_u64().unwrap_or(0) >= 2
        || has_low_satisfaction(row)
        || has_missed_first_gate(row)
}

fn has_missed_first_gate(row: &Value) -> bool {
    row["first_contract"]["overdue_count"].as_u64().unwrap_or(0) > 0
}

fn has_low_satisfaction(row: &Value) -> bool {
    row["flags"]
        .as_array()
        .is_some_and(|fs| fs.iter().any(|f| f == TEAM_FLAG_NPS_LOW))
}

/// ③今日動く先。
///
/// 🔴 **件数が多すぎると使われない。** 上から順に潰せる長さに絞る。
/// 絞った条件は画面に出す。
#[cfg(test)]
pub fn build_today_board(sheets: &Sheets, today: NaiveDate) -> Value {
    build_today_board_with_sales(sheets, today, &Default::default())
}

pub(super) fn build_today_board_with_sales(
    sheets: &Sheets,
    today: NaiveDate,
    sales: &super::first_contract::SalesSnapshot,
) -> Value {
    let (mut rows, mut meta) = deal_rows(sheets, today);
    super::first_contract::attach_gates(&mut rows, sheets, today, sales);
    apply_first_sales(&mut rows, &mut meta, sales);

    // 名札2本以上・満足度4以下・初回契約の期限超過の候補。名札自体は増やさない。
    // そのうえで `deal_rows` の並び（名札の本数が多い順、同じ本数なら金額の大きい順）の上から 24件。
    // 🔴 並びと 24 件の切り方は変えていない。名札 1 本の満足度低は並びの後ろに来るので、
    //    担当を選ばない画面の 24 件は今までと同じで、担当を選んだとき（candidates 全件）に出てくる
    const KEEP: usize = 24;
    const MIN_FLAGS: u64 = 2;
    let picked: Vec<Value> = rows
        .iter()
        .filter(|r| is_today_candidate(r))
        .cloned()
        .collect();
    let n_hit = picked.len();
    // D-1a（2026-09-28 ユーザーの判断。08_UIUX改善案 M-4 の最小版）: 画面が担当で絞れるように、
    // 名札2本以上の全候補も `candidates` で返す。fixture では候補 243 件・23 名に対して、24 件に
    // 切った後は 11 名しか出ず、12 名は自分の案件が 1 件も 24 件に入らなかった（候補を 1 件も
    // 持たない 4 名を足すと 27 名中 16 名）。
    // `rows` は今までどおり上から KEEP 件（担当を選んでいないときの見え方は変えない）
    let candidates = picked.clone();
    // 注意2つ以上の件数と、満足度の名札 1 本だけで候補に入った件数（チームと担当の「注意2つ以上」との差の内訳）
    let n_flags2 = picked
        .iter()
        .filter(|r| r["n_flags"].as_u64().unwrap_or(0) >= MIN_FLAGS)
        .count();
    let n_low_only = picked
        .iter()
        .filter(|r| r["n_flags"].as_u64().unwrap_or(0) < MIN_FLAGS && has_low_satisfaction(r))
        .count();
    let n_first = picked.iter().filter(|r| has_missed_first_gate(r)).count();
    let mut top = picked;
    // 満足度4以下と初回契約の期限超過は、上位KEEP件から漏れても後ろに続けて出す。
    let extra_low: Vec<Value> = top
        .iter()
        .skip(KEEP)
        .filter(|r| has_low_satisfaction(r) || has_missed_first_gate(r))
        .cloned()
        .collect();
    top.truncate(KEEP);

    // 担当の選択欄に載せる名前（D-1a の検証、2026-09-28）。候補・今週満了・今週始まった から集めると、
    // 稼働中の案件を持っていても候補が 0 件の担当（fixture で 27 名中 3 名）が自分を選べず、
    // 「自分は今日 0 件」を確かめられない。稼働中の全件の担当を返す（08 の M-4 は案件そのものと
    // 同じ全担当を想定していた）。氏名が分からない担当（空）は選択肢にしない
    let consultants: Vec<&str> = rows
        .iter()
        .filter_map(|r| r["consultant"].as_str())
        .filter(|s| !s.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    // 担当を選んだときの KPI「MTGが60日以上空いている」の実数。候補（名札2本以上）の中で数えると、名札が
    // MTG途絶の 1 本だけの行が落ちて帯の件数と合わない（fixture: 帯 critical 102 件のうち名札 1 本の
    // 行が 5 件、担当 27 名中 5 名で 1 件ずれる）。稼働中の全件から担当ごとに数える
    let mut critical_by_consultant: BTreeMap<&str, usize> = BTreeMap::new();
    for r in rows.iter().filter(|r| r["mtg_band"] == "critical") {
        *critical_by_consultant
            .entry(r["consultant"].as_str().unwrap_or(""))
            .or_insert(0) += 1;
    }
    // 札「接触の記録が無い」（09 の 3章 1 の 2、2026-09-29 磨き込み）。名札（`deal_rows` の flags）と同じ集合を、
    // MTG途絶と同じ理由で稼働中の全件から数える（候補＝名札2本以上の中だと、名札がこの 1 本だけの行が落ちる）。
    // 🔴 母数は開始済みの稼働中。開始前は名札を立てない（`deal_rows` の not_started）ので、稼働中の全件で割ると
    //    「開始前なのに接触が無い」を数えていないのに数えたように読める。開始前の件数は別に返す
    let mut no_contact_by: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    let (mut no_contact_n, mut no_contact_base) = (0usize, 0usize);
    for r in rows.iter().filter(|r| r["not_started"] != true) {
        let hit = r["flags"]
            .as_array()
            .is_some_and(|fs| fs.iter().any(|f| f == TEAM_FLAG_NO_CONTACT));
        let e = no_contact_by
            .entry(r["consultant"].as_str().unwrap_or(""))
            .or_insert((0, 0));
        e.1 += 1;
        no_contact_base += 1;
        if hit {
            e.0 += 1;
            no_contact_n += 1;
        }
    }

    // 今週満了するもの（名札の本数に関わらず落とさない）
    let soon: Vec<Value> = rows
        .iter()
        .filter(|r| matches!(r["days_left"].as_i64(), Some(x) if (0..=7).contains(&x)))
        .cloned()
        .collect();

    // 今週始まった契約。🔴 **始まった日に気づけないと、立ち上がり期
    //    （開始30日以内は帯を付けない）がただの取りこぼしになる。**
    //    日数は GAS `new_deal_detector.gs` の 7日と同じ。
    //    GAS は `createdate` で数えているが、ここは契約の開始日で数える
    //    （立ち上がり期と同じ時計でないと、対にならない）。
    let started: Vec<Value> = rows
        .iter()
        .filter(|r| {
            r["start"]
                .as_str()
                .and_then(date10)
                .map(|st| {
                    let age = (today - st).num_days();
                    (0..=super::NEW_DEAL_LOOKBACK_DAYS).contains(&age)
                })
                .unwrap_or(false)
        })
        .cloned()
        .collect();
    // 開始がまだ先のもの。**「始まっていない」を「途絶」と読ませない**ために別に出す
    let not_started: Vec<Value> = rows
        .iter()
        .filter(|r| r["not_started"] == true)
        .cloned()
        .collect();

    if let Some(m) = meta.as_object_mut() {
        // 🔴 この文に画面名を書かない。前は「全件は「案件」の中の「案件の立ち位置」で見られます」と
        //    メニューに無い名前を案内していた（左は「案件そのもの」。2026-09-28 UI/UX 改善 S-6）。
        //    全件への行き先は画面側が MENUS の名前で添える（cs_dashboard.html todayFilterRule）。
        m.insert("filter_rule".into(), json!(format!(
            "候補は {n_hit} 件です。注意が2つ以上 {n_flags2} 件、注意が満足度だけで4以下 {n_low_only} 件、初回契約の関門が期限超過のいずれかで選びます（重複を含みます）。初回契約の期限超過は {n_first} 件です。注意の数が多い順、同じ数なら金額の大きい順に {KEEP} 件を出し、満足度が低い案件と初回契約の期限超過は、その後ろにも続けて出します。"
        )));
        m.insert("n_flags2".into(), json!(n_flags2));
        m.insert("n_low_only".into(), json!(n_low_only));
        m.insert("n_first_overdue".into(), json!(n_first));
        m.insert("n_extra_low".into(), json!(extra_low.len()));
        m.insert("n_hit".into(), json!(n_hit));
        m.insert("n_shown".into(), json!(top.len()));
        // 画面が「担当を選んでいないときは何件に切るか」を知るため（候補は candidates に全件ある）
        m.insert("keep".into(), json!(KEEP));
        if let Some(g) = m.get_mut("mtg_gap").and_then(Value::as_object_mut) {
            g.insert(
                "critical_by_consultant".into(),
                json!(critical_by_consultant),
            );
        }
        m.insert(
            "no_contact".into(),
            json!({
                "label": TEAM_FLAG_NO_CONTACT,
                "n": sheets.contacts_known().then_some(no_contact_n),
                "base": no_contact_base,
                "by_consultant": no_contact_by.iter()
                    .map(|(k, (n, base))| (k.to_string(), json!({"n": sheets.contacts_known().then_some(n), "base": base})))
                    .collect::<serde_json::Map<String, Value>>(),
            }),
        );
        m.insert("n_started_this_week".into(), json!(started.len()));
        m.insert("n_not_started".into(), json!(not_started.len()));
        m.insert(
            "new_deal_rule".into(),
            json!(format!(
                "契約開始日が{}日以内のものを「今週始まった契約」として出しています。\
注意の数に関わらず落としていません。始まったことに気づけないと、\
立ち上がり期（開始から{}日以内は MTGが空いている期間の区分を付けない）が\
ただの取りこぼしになるためです。開始がまだ先の契約は別に数えています",
                super::NEW_DEAL_LOOKBACK_DAYS,
                super::MTG_ONBOARDING_GRACE_DAYS
            )),
        );
    }
    json!({
        "meta": meta,
        "rows": top,
        "candidates": candidates,
        // 上位keep件から漏れた満足度4以下・初回契約の期限超過。既存の応答の鍵を維持する。
        "extra_low_satisfaction": extra_low,
        "consultants": consultants,
        "expiring_this_week": soon,
        "started_this_week": started,
        "not_started": not_started,
    })
}

// ================================================================ チームと担当 / 成果と継続（09 の組み替え）

/// 「名札2本以上」の線。🔴 今日動く先（`build_today_board` の `MIN_FLAGS`）と同じ値にする。
/// チームと担当の「名札2本以上」を押すと今日動く先をその担当で開くので、数がずれると押した先の件数と合わない
/// （見張り tests.rs `team_status_matches_today_and_board`）
const TEAM_MIN_FLAGS: u64 = 2;
/// 「今週満了」の日数。今日動く先の「今週満了」（`build_today_board` の 0..=7）と同じ
const TEAM_EXPIRY_WEEK_DAYS: i64 = 7;
/// 担当者 × 状態の表で数える名札。文字は `deal_rows` の名札そのもの（画面はこの文字で案件そのものを絞る）
const TEAM_FLAG_NO_CONTACT: &str = "接触の記録が無い";
const TEAM_FLAG_EXPIRY60: &str = "満了まで60日以内";
/// 満足度（顧客に聞いた点数。内部名は nps）の名札。直近の値が 4 以下のときだけ付く（最低値ではない。直近が戻れば外れる）。
/// 画面の文言を「NPS」から「満足度」に言い換えた（2026-10-26）。API のキー（nps_low など）は変えていない。
/// 名札の文字は `deal_rows` が立てる文字と画面の絞り込みが同じ文字で突き合わせるので、ここ 1 か所で決める。
const TEAM_FLAG_NPS_LOW: &str = "満足度が4以下";

pub const PENDING_RECORDING_HEADER: &[&str] = &[
    "録画UUID",
    "録画",
    "開催日",
    "件名",
    "ホスト氏名",
    "候補の取引",
    "理由",
];

fn pending_recordings(sheet: Option<&super::SheetData>) -> Value {
    let Some(sheet) = sheet.filter(|s| s.header == PENDING_RECORDING_HEADER) else {
        return Value::Null;
    };
    let mut rows: Vec<Value> = sheet
        .rows
        .iter()
        .filter(|r| !sheet.get(r, "録画UUID").trim().is_empty())
        .map(|r| {
            json!({
                "recording": sheet.get(r, "録画"), "date": sheet.get(r, "開催日"),
                "subject": sheet.get(r, "件名"), "host": sheet.get(r, "ホスト氏名"),
                "candidates": sheet.get(r, "候補の取引"), "reason": sheet.get(r, "理由"),
            })
        })
        .collect();
    rows.sort_by(|a, b| b["date"].as_str().cmp(&a["date"].as_str()));
    json!({ "rows": rows })
}

/// 「チームと担当」（09 の 6）。担当者の一覧・担当者ごとの接触・担当の交代を1画面にまとめる。
///
/// 🔴 中身は今までの集計をそのまま束ねる（`consultants` / `contact` / `handover`）。定義を作り直さない。
///    足したのは担当者 × 状態の表（`status`）だけで、数は `deal_rows`（案件そのもの・今日動く先と同じ行）から数える。
///    表の数を押すと案件そのもの・今日動く先をその担当と名札で開くので、同じ行から数えないと押した先の件数と合わない。
/// 🔴 「接触の記録なし」は名札（開始前は立てない）で数える。担当者の一覧の `no_contact`（開始前も数える）とは別の数なので、
///    画面は名札の方だけを出す（押した先の件数と合わせるため）。
/// 🔴 人ごとの金額は出さない（2026-09-29 ユーザーの判断④「金額は会社全体だけ」）。ATV 最大はここでは使わない。
pub fn build_team(sheets: &Sheets, today: NaiveDate) -> Value {
    let consultants = build_consultants(sheets, today);
    let (rows, _) = deal_rows(sheets, today);

    #[derive(Default)]
    struct S {
        n: usize,
        flags2: usize,
        unattended: usize,
        critical: usize,
        no_contact: usize,
        expiring60: usize,
        expiring_week: usize,
        nps_low: usize,
        retired: bool,
    }
    let mut by: BTreeMap<String, S> = BTreeMap::new();
    let mut unknown = S::default();
    let (mut flags2_all, mut week_all) = (0usize, 0usize);
    for r in &rows {
        let name = r["consultant"].as_str().unwrap_or("");
        let has = |f: &str| {
            r["flags"]
                .as_array()
                .is_some_and(|a| a.iter().any(|x| x == f))
        };
        let flags2 = r["n_flags"].as_u64().unwrap_or(0) >= TEAM_MIN_FLAGS;
        let week =
            matches!(r["days_left"].as_i64(), Some(x) if (0..=TEAM_EXPIRY_WEEK_DAYS).contains(&x));
        if flags2 {
            flags2_all += 1;
        }
        if week {
            week_all += 1;
        }
        // 担当が取れない行は人の行に混ぜない（担当者の一覧と同じ。件数は別に返す）
        let e = if name.is_empty() {
            &mut unknown
        } else {
            by.entry(name.to_string()).or_default()
        };
        e.n += 1;
        e.flags2 += usize::from(flags2);
        e.unattended += usize::from(
            r["mtg_band"] == "critical" || has(TEAM_FLAG_NO_CONTACT) || has(TEAM_FLAG_EXPIRY60),
        );
        e.critical += usize::from(r["mtg_band"] == "critical");
        e.no_contact += usize::from(has(TEAM_FLAG_NO_CONTACT));
        e.expiring60 += usize::from(has(TEAM_FLAG_EXPIRY60));
        e.expiring_week += usize::from(week);
        e.nps_low += usize::from(has(TEAM_FLAG_NPS_LOW));
        e.retired |= r["retired"] == true;
    }
    let status_rows: Vec<Value> = by
        .iter()
        .map(|(name, s)| {
            json!({
                "consultant": name,
                "n_active": s.n,
                "n_flags2": s.flags2,
                "unattended": s.unattended,
                "mtg_critical": s.critical,
                "no_contact": sheets.contacts_known().then_some(s.no_contact),
                "expiring60": s.expiring60,
                "expiring_week": s.expiring_week,
                "nps_low": s.nps_low,
                "retired": s.retired,
            })
        })
        .collect();

    json!({
        // 画面の頭（担当者の人数・退職者・担当が取れない件数）と末尾の基準日は担当者の一覧と同じ meta を使う
        "meta": consultants["meta"].clone(),
        "consultants": consultants,
        "status": {
            "rows": status_rows,
            "meta": {
                "n_active": rows.len(),
                "n_flags2": flags2_all,
                "expiring_week": week_all,
                "min_flags": TEAM_MIN_FLAGS,
                "week_days": TEAM_EXPIRY_WEEK_DAYS,
                "mtg_critical_days": super::MTG_GAP_CRITICAL_DAYS,
                // 担当が取れない行の数（人の行には入れていない）
                "unknown": { "n_active": unknown.n, "n_flags2": unknown.flags2, "unattended": unknown.unattended,
                             "mtg_critical": unknown.critical, "no_contact": sheets.contacts_known().then_some(unknown.no_contact),
                             "expiring60": unknown.expiring60, "expiring_week": unknown.expiring_week, "nps_low": unknown.nps_low },
                // 画面が案件そのものを絞るときの名札の文字（画面に直書きしない）
                "flag_labels": { "no_contact": TEAM_FLAG_NO_CONTACT, "expiring60": TEAM_FLAG_EXPIRY60,
                                 "nps_low": TEAM_FLAG_NPS_LOW },
            },
        },
        "contact": build_contact_trend(sheets, today),
    })
}

/// 「成果と継続」（09 の 7、月1）。継続回数 × 成果・成果とリスク・いま見るべき顧客の図・立ち上がり・
/// 本部アプローチを1画面に束ねる。🔴 中身は今までの集計そのまま（定義を作り直さない）。
/// 🔴 電話（`phone`）は外した（段B、2026-09-29）。「手を打つ先」の表（沈黙している取引）を畳んで残すためだけに
///    入れていたもので、手を打つ先は案件一覧の見方の印（`ACT_VIEWS`）に移った。電話の画面そのものは残っている（10 章⑤）。
pub fn build_results(sheets: &Sheets, exclude_right_censored: bool, today: NaiveDate) -> Value {
    build_results_with_sales(sheets, exclude_right_censored, today, &Default::default())
}

/// 初回契約（売上回数が1回）の判定に `sales` を使う版。画面の API はこちら。
pub(super) fn build_results_with_sales(
    sheets: &Sheets,
    exclude_right_censored: bool,
    today: NaiveDate,
    sales: &super::first_contract::SalesSnapshot,
) -> Value {
    json!({
        "meta": {
            "today": today.to_string(),
            "all_cached": sheets.all_cached,
            "exclude_right_censored": exclude_right_censored,
            // 定期NPS 4以下の表（focus.nps_low）は名札「満足度が4以下」と同じ集合（fixture で 41 件、deal_id 41/41 一致）。
            // 画面は表を畳みに入れず、この名札で絞った案件一覧へのリンクにする。名札の文字は正本（deal_rows）から渡す
            "nps_flag": TEAM_FLAG_NPS_LOW,
            // 手を打つ先は案件一覧の見方に移った（段B）。画面はこの鍵と名前で案件一覧へのリンクを作る（件数は案件一覧で数える）
            "act_views": ACT_VIEWS.iter().map(|v| json!({"key": v.key, "label": v.label, "old": v.old}))
                .collect::<Vec<_>>(),
        },
        // 2026-10-21 メニュー整理: チームと担当から移した（担当の交代・録画の未結び付き）
        "handover": build_handover(sheets, today),
        "pending_recordings": pending_recordings(sheets.pending_recordings.as_deref()),
        "renewal": build_renewal(sheets, exclude_right_censored),
        "outcome": build_outcome(sheets, today),
        "focus": build_focus(sheets, today),
        "rampup": build_rampup_with_sales(sheets, today, sales),
        "headquarters": build_headquarters(sheets, today),
        // 金額の札（稼働中の合計・今月〜再来月に満了する金額・金額で見た継続率）。会社全体だけ（10 章④。段B）
        "money": build_money(sheets, today),
    })
}

/// 取引ごとの「案件の詳細」の出来事（電話・メール・MTG。新しい順）を、画面を通さずに読む。
/// 求人チェックの「やり取りからの直し方」（`job_copy_live::listing_fix_hints`）が、コンサルKPI v2・案件管理と同じ元を使うため。
/// 取引 1 件の録画 MTG（`CS_MTG` の行で、取引の番号がそのまま一致するもの）。新しい順。
/// 「MTG から求人の修正案」（`job_copy_live::fix_from_mtg`）が、選べる MTG の一覧と、選ばれた録画がこの取引のものかの確かめに使う。
/// 付け直し（同じ拠点の別の取引の録画）は見ない。
pub(crate) async fn deal_recordings(deal_id: &str) -> Result<Vec<Value>, String> {
    let state = cq_state().map_err(|_| "コンサルKPIのシートが未設定".to_string())?;
    let sheets = load(&state.client, &state.store)
        .await
        .map_err(|e| format!("コンサルKPIのシートを読めない（{e:#}）"))?;
    let mtg = &sheets.mtg;
    let mut rows: Vec<Value> = mtg
        .rows
        .iter()
        .filter(|r| mtg.get(r, "deal_id").trim() == deal_id)
        .filter(|r| !mtg.get(r, "録画UUID").trim().is_empty())
        .map(|r| {
            let g = |c: &str| mtg.get(r, c).trim().to_string();
            json!({
                "uuid": g("録画UUID"), "date": g("開催日"), "at": g("開催日時(JST)"),
                "subject": g("件名"), "host": g("ホスト氏名"), "minutes": g("所要分"),
                "mtg_type": g("MTG種別"), "link_certainty": g("確度"),
            })
        })
        .collect();
    rows.sort_by(|a, b| {
        (b["date"].as_str(), b["at"].as_str()).cmp(&(a["date"].as_str(), a["at"].as_str()))
    });
    Ok(rows)
}

pub(crate) async fn deal_events(
    deal_ids: &[String],
) -> Result<HashMap<String, Vec<Value>>, String> {
    let state = cq_state().map_err(|_| "コンサルKPIのシートが未設定".to_string())?;
    let sheets = load(&state.client, &state.store)
        .await
        .map_err(|e| format!("コンサルKPIのシートを読めない（{e:#}）"))?;
    let summary = super::load_call_summary(&state.client, &state.store, false).await;
    Ok(events_for(
        &sheets,
        summary.as_deref(),
        deal_ids,
        today_jst(),
    ))
}

/// [`deal_events`] の中身（シートを読んだあと）。テストが同じものを通る。
pub(crate) fn events_for(
    sheets: &Sheets,
    summary: Option<&SheetData>,
    deal_ids: &[String],
    today: NaiveDate,
) -> HashMap<String, Vec<Value>> {
    deal_ids
        .iter()
        .map(|id| {
            let v = super::deal_detail::build_deal_detail(sheets, summary, Some(id), None, today);
            // 求人チェックは画面の外で読むので、文字起こしの全文は持ち出さない。
            let mut v = v;
            super::deal_detail::gate_transcripts(
                &mut v,
                crate::handlers::job_copy_live::deal_access::DealAccess::Unknown,
            );
            let found = v["meta"]["found"].as_bool() == Some(true)
                && v["deal"]["deal_id"].as_str() == Some(id.as_str());
            let events = if found {
                v["events"].as_array().cloned().unwrap_or_default()
            } else {
                vec![]
            };
            (id.clone(), events)
        })
        .collect()
}

#[cfg(test)]
mod refresh_tests {
    use super::*;
    #[test]
    fn customer_and_focus_force_their_contact_sources_and_meta() {
        let q: CustomerQuery =
            serde_json::from_value(json!({"houjin":"123","refresh":"1"})).unwrap();
        for list in [
            requested_sheets(q.refresh.as_deref(), super::super::SHEETS),
            requested_sheets(Some("1"), FOCUS_SHEETS),
        ] {
            for name in FOCUS_SHEETS {
                assert!(list.contains(name), "{name}");
            }
            assert!(
                list.contains(&super::super::SHEET_ZOOM_MTG)
                    && list.contains(&super::super::SHEET_META)
            );
        }
        assert!(requested_sheets(None, FOCUS_SHEETS).is_empty());
    }
}
