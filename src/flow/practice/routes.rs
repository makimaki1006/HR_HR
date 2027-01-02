//! 練習の画面の API。**オーナーだけ** (管理者のうち `NOTICE_DM_OWNER_EMAIL` の 1 人)。
//!
//! - `GET /api/flow/practice`: 今の状態・練習の取引・実行の記録
//! - `POST /api/flow/practice/deals`・`POST /api/flow/practice/deals/remove`: 練習の取引を足す・外す
//! - `PUT /api/flow/practice/stop`: 止める・再開する
//! - `POST /api/flow/practice/settle`: 「分からない」の結果を、相手の画面で確かめて入れる
//! - `POST /api/flow/practice/hrhacker`: 求人の原稿から、HRハッカーの練習の店舗に入れる CSV を作る (門を通る)
//! - `GET /api/flow/practice/hrhacker-csv?deal=&listing=`: 作った CSV を渡す。渡す前に門と 4 つの確かめをもう一度通す
//!
//! どの口も、変えた後の全体を返す。

use std::sync::Arc;

use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{routing, Extension, Json, Router};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tower_sessions::Session;
use ts_rs::TS;

use super::config::PracticeEnv;
use super::gate::{action_id, Act, Gate};
use super::store;
use super::MARK;
use crate::audit::AuditDb;
use crate::crm::rbac::{self, CrmAccess};
use crate::flow::actions::{self, FlowActionState};
use crate::flow::records::Who;
use crate::flow::roles::csrf_ok;
use crate::AppState;

type EnvOf = fn() -> PracticeEnv;

struct Ctx {
    access: CrmAccess,
    env: EnvOf,
}

pub fn router(access: CrmAccess) -> Router<Arc<AppState>> {
    router_with(access, PracticeEnv::from_env)
}

pub(crate) fn router_with(access: CrmAccess, env: EnvOf) -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/flow/practice", routing::get(get))
        .route("/api/flow/practice/deals", routing::post(add))
        .route("/api/flow/practice/deals/remove", routing::post(remove))
        .route("/api/flow/practice/stop", routing::put(stop))
        .route("/api/flow/practice/settle", routing::post(settle))
        .route("/api/flow/practice/hrhacker", routing::post(make_csv))
        .route("/api/flow/practice/hrhacker-csv", routing::get(hand_csv))
        .layer(Extension(Arc::new(Ctx { access, env })))
}

/// 練習の画面の全部
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
pub struct FlowPractice {
    /// 全体のスイッチと設定がそろい、止めていない
    pub ready: bool,
    /// 全体のスイッチ
    pub on: bool,
    pub stopped: bool,
    /// 最後に止めた・再開した人と時刻 (まだ無ければ空)
    pub stop_by: String,
    pub stop_at: String,
    /// 足りない設定・読めなかったもの
    pub problems: Vec<String>,
    pub deals: Vec<FlowPracticeDeal>,
    /// 新しい順
    pub log: Vec<FlowPracticeLog>,
    /// HRハッカーに入れる CSV (作った物。新しい順)
    pub csvs: Vec<FlowPracticeCsv>,
}

/// HRハッカーの練習の店舗に入れる CSV 1 つ (1 行・非公開)
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
pub struct FlowPracticeCsv {
    pub deal_id: String,
    pub listing_id: String,
    pub by: String,
    pub at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
pub struct FlowPracticeDeal {
    pub id: String,
    /// 今の取引名。読めないか【練習】が無ければ空
    pub name: String,
    /// 動かせない理由 (動かせるなら空)
    pub blocked: String,
    /// 練習の枠の中でいるステージ。空なら HubSpot のまま
    pub frame_stage: String,
    /// HubSpot で今いるステージ
    pub hubspot_stage: String,
    pub added_by: String,
    pub added_at: String,
    pub hubspot_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct FlowPracticeLog {
    pub at: String,
    pub deal_id: String,
    /// 動作の名前 (画面に出す文)
    pub act: String,
    pub to: String,
    pub summary: String,
    pub by: String,
    pub state: FlowActionState,
    pub result: String,
    /// できた物の番号
    pub made: String,
    /// 結果を入れるときに送り返す 2 つ
    pub drafter: String,
    pub draft_id: String,
    pub can_settle: bool,
}

pub(crate) fn export_ts(cfg: &ts_rs::Config) {
    FlowPractice::export_all(cfg).expect("FlowPractice");
}

fn err(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "error": code, "code": code, "message": message })),
    )
        .into_response()
}

const UNAVAILABLE: StatusCode = StatusCode::SERVICE_UNAVAILABLE;

/// オーナーか (管理者でもあること)。監査 DB が要る
#[allow(clippy::result_large_err)]
async fn boss(
    session: &Session,
    state: &Arc<AppState>,
    ctx: &Ctx,
) -> Result<(String, AuditDb), Response> {
    let p = rbac::authorize(session, state, &ctx.access, None)
        .await
        .map_err(IntoResponse::into_response)?;
    let email = p.email.clone().unwrap_or_default();
    if !p.role.is_some_and(|r| r.is_admin()) || !(ctx.env)().is_boss(&email) {
        return Err(err(
            StatusCode::FORBIDDEN,
            "owner_only",
            "この画面は、オーナーだけが使えます",
        ));
    }
    let audit = (state.audit.clone())
        .ok_or_else(|| err(UNAVAILABLE, "audit_unavailable", "いまは記録を読めません"))?;
    Ok((email, audit))
}

/// 書き込みの前の確かめと、本文
#[allow(clippy::result_large_err)]
async fn write<T: serde::de::DeserializeOwned>(
    session: &Session,
    state: &Arc<AppState>,
    ctx: &Ctx,
    request: axum::extract::Request,
) -> Result<(String, AuditDb, T), Response> {
    if !csrf_ok(&request) {
        return Err(err(
            StatusCode::FORBIDDEN,
            "csrf",
            "書き込みの確認に失敗しました",
        ));
    }
    let (email, audit) = boss(session, state, ctx).await?;
    let body = axum::body::to_bytes(request.into_body(), 16 * 1024)
        .await
        .unwrap_or_default();
    let v = serde_json::from_slice(&body).map_err(|_| {
        err(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "送った内容を読めません",
        )
    })?;
    Ok((email, audit, v))
}

async fn view(state: &Arc<AppState>, ctx: &Ctx, audit: &AuditDb) -> Response {
    let env = (ctx.env)();
    let mut v = FlowPractice {
        on: env.on,
        problems: env.problems(),
        ..Default::default()
    };
    match store::load(audit).await {
        Ok(s) => {
            (v.stopped, v.stop_by, v.stop_at) = (s.stopped, s.stop_by, s.stop_at);
            v.ready = v.problems.is_empty() && !v.stopped;
            let gate = Gate::with_env(state, env.clone());
            let portal = crate::hubspot::deep_link::hubspot_portal_id();
            for d in s.deals {
                let (name, hubspot_stage, blocked) = match gate.practice_deal(&d.id).await {
                    Ok((n, s)) => (n, s, String::new()),
                    Err(e) => (String::new(), String::new(), e.0),
                };
                v.deals.push(FlowPracticeDeal {
                    hubspot_url: format!(
                        "https://app.hubspot.com/contacts/{portal}/record/0-3/{}",
                        d.id
                    ),
                    id: d.id,
                    name,
                    hubspot_stage,
                    blocked,
                    frame_stage: d.stage_label,
                    added_by: d.added_by,
                    added_at: d.added_at,
                });
            }
        }
        // 読めないときは何も動かない (門も同じ読み方をする)
        Err(_) => v
            .problems
            .push("練習の一覧を読めませんでした。何も動きません".into()),
    }
    match store::log(audit, Utc::now()).await {
        Ok(rows) => {
            v.log = (rows.into_iter())
                .map(|r| FlowPracticeLog {
                    at: r.started_at,
                    deal_id: r.deal_id,
                    act: Act::kind_label(&r.drafter).into(),
                    to: r.to,
                    summary: r.summary,
                    by: r.by,
                    state: r.state,
                    result: r.result,
                    made: r.made,
                    drafter: r.drafter,
                    draft_id: r.draft_id,
                    can_settle: r.can_settle,
                })
                .collect();
        }
        Err(_) => v.problems.push("実行の記録を読めませんでした".into()),
    }
    match store::hrhacker_csvs(audit).await {
        Ok(rows) => {
            v.csvs = (rows.into_iter())
                .map(|r| FlowPracticeCsv {
                    deal_id: r.deal_id,
                    listing_id: r.listing_id,
                    by: r.by,
                    at: r.at,
                })
                .collect();
        }
        Err(_) => v
            .problems
            .push("HRハッカーの CSV の一覧を読めませんでした".into()),
    }
    ([(header::CACHE_CONTROL, "no-store")], Json(v)).into_response()
}

async fn get(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
) -> Response {
    match boss(&session, &state, &ctx).await {
        Ok((_, audit)) => view(&state, &ctx, &audit).await,
        Err(r) => r,
    }
}

/// 保存の結果を、全体か誤りにする
async fn saved(
    r: Result<bool, String>,
    state: &Arc<AppState>,
    ctx: &Ctx,
    audit: &AuditDb,
) -> Response {
    match r {
        Ok(true) => view(state, ctx, audit).await,
        Ok(false) => err(
            StatusCode::CONFLICT,
            "changed",
            "ほかの操作と重なったため、保存していません。もう一度押してください",
        ),
        Err(_) => err(
            UNAVAILABLE,
            "save_failed",
            "保存できたか確かめられません。画面を開き直して確かめてください",
        ),
    }
}

#[derive(Deserialize)]
struct DealBody {
    deal_id: String,
}

async fn add(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    request: axum::extract::Request,
) -> Response {
    let (email, audit, b) = match write::<DealBody>(&session, &state, &ctx, request).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let refuse = |m: &str| {
        err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "not_practice",
            &format!("{m}。足していません"),
        )
    };
    let env = (ctx.env)();
    if !env.on {
        return refuse("練習のスイッチが切れています");
    }
    let id = b.deal_id.trim();
    if let Err(e) = Gate::with_env(&state, env).practice_deal(id).await {
        return refuse(&e.0);
    }
    match store::load(&audit).await {
        Ok(s) if s.deals.len() >= store::MAX_DEALS => {
            return refuse(&format!("{MARK}の取引は {} 件までです", store::MAX_DEALS))
        }
        _ => {}
    }
    saved(store::add(&audit, id, &email).await, &state, &ctx, &audit).await
}

async fn remove(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    request: axum::extract::Request,
) -> Response {
    let (email, audit, b) = match write::<DealBody>(&session, &state, &ctx, request).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    saved(
        store::remove(&audit, &b.deal_id, &email).await,
        &state,
        &ctx,
        &audit,
    )
    .await
}

#[derive(Deserialize)]
struct StopBody {
    stopped: bool,
}

async fn stop(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    request: axum::extract::Request,
) -> Response {
    let (email, audit, b) = match write::<StopBody>(&session, &state, &ctx, request).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let r = store::set_stopped(&audit, b.stopped, &email).await;
    saved(r.map(|()| true), &state, &ctx, &audit).await
}

#[derive(Deserialize)]
struct SettleBody {
    deal_id: String,
    drafter: String,
    draft_id: String,
    done: bool,
    #[serde(default)]
    result: String,
    /// できた物の番号 (分かれば)
    #[serde(default)]
    made: String,
}

async fn settle(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    request: axum::extract::Request,
) -> Response {
    let (email, audit, b) = match write::<SettleBody>(&session, &state, &ctx, request).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    // 練習の動作だけ (ほかの下書きの記録を、この口から変えない)
    if !b.drafter.starts_with("practice_") {
        return err(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "練習の動作ではありません",
        );
    }
    let id = action_id(&b.deal_id, &b.drafter, &b.draft_id);
    let who = Who::of(&session, &email).await;
    match actions::settle(&audit, &id, b.done, &b.result, &who, Utc::now()).await {
        Ok(Some(_)) => {
            let made: String = b.made.trim().chars().take(200).collect();
            let r = if b.done && !made.is_empty() {
                store::log_made(&audit, &id, &made).await
            } else {
                Ok(())
            };
            saved(r.map(|()| true), &state, &ctx, &audit).await
        }
        Ok(None) => err(
            StatusCode::CONFLICT,
            "not_unknown",
            "いまは結果を入れられません（もう結果が出ています）。何も変わっていません",
        ),
        Err(_) => err(
            UNAVAILABLE,
            "save_failed",
            "結果を残せませんでした。開き直して確かめてください",
        ),
    }
}

#[derive(Deserialize)]
struct CsvBody {
    deal_id: String,
    listing_id: String,
}

/// 求人の原稿から CSV を作る (OK を入れたときにも裏で作る。これは作り直し・入れ直し用)
async fn make_csv(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    request: axum::extract::Request,
) -> Response {
    let (email, audit, b) = match write::<CsvBody>(&session, &state, &ctx, request).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let gate = Gate::with_env(&state, (ctx.env)());
    match super::hrhacker::make(&gate, b.deal_id.trim(), b.listing_id.trim(), &email).await {
        Ok(r) if r.action.state == crate::flow::actions::FlowActionState::Done => {
            view(&state, &ctx, &audit).await
        }
        // 残せなかった・分からないときは、成功と同じ応答にしない
        Ok(r) => err(
            StatusCode::CONFLICT,
            "not_made",
            &format!("{}（記録の表で確かめてください）", r.action.result),
        ),
        Err(e) => err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "not_made",
            &format!("{}。CSV は作っていません", e.0),
        ),
    }
}

#[derive(Deserialize)]
struct CsvQuery {
    deal: String,
    listing: String,
}

/// 作った CSV を渡す。門と 4 つの確かめを通らなければ渡さない
async fn hand_csv(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    axum::extract::Query(q): axum::extract::Query<CsvQuery>,
) -> Response {
    if let Err(r) = boss(&session, &state, &ctx).await {
        return r;
    }
    let gate = Gate::with_env(&state, (ctx.env)());
    match gate
        .hand_hrhacker_csv(q.deal.trim(), q.listing.trim())
        .await
    {
        Ok(bytes) => (
            [
                (header::CACHE_CONTROL, "no-store".to_string()),
                (
                    header::CONTENT_TYPE,
                    "text/csv; charset=Shift_JIS".to_string(),
                ),
                (
                    header::CONTENT_DISPOSITION,
                    format!(
                        "attachment; filename=\"practice_hrhacker_{}.csv\"",
                        q.listing.trim()
                    ),
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(e) => err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "not_handed",
            &format!("{}。CSV は渡していません", e.0),
        ),
    }
}
