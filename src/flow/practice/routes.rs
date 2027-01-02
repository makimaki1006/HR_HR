//! 練習の画面の API。**オーナーだけ** (管理者のうち `NOTICE_DM_OWNER_EMAIL` の 1 人)。
//!
//! - `GET /api/flow/practice`: 今の状態・練習の取引・実行の記録
//! - `POST /api/flow/practice/deals`・`POST /api/flow/practice/deals/remove`: 練習の取引を足す・外す (外すと、借りた録画の文と言葉の一覧も消える)
//! - `POST /api/flow/practice/make`: 納品管理・計上・次の契約の取引を、HubSpot に 1 件作る
//! - `PUT /api/flow/practice/stop`: 止める・再開する
//! - `GET /api/flow/practice/tasks?fresh=1`: 練習の取引だけの「やること」([`super::cycle`])
//! - `POST /api/flow/practice/tasks/done`: その行を「済み」にする・戻す (HR_HR の印だけ。HubSpot には書かない)
//! - `PUT /api/flow/practice/clock`: 練習の日付を進める・実際の日付に戻す
//! - `POST /api/flow/practice/settle`: 「分からない」の結果を、相手の画面で確かめて入れる
//! - `GET /api/flow/practice/calendar/authorize`: オーナー本人のカレンダーの許可を取りに Google へ移る
//! - `GET`・`POST /api/flow/practice/handover`: アポの引き渡しの今と、FS を選ぶ・続きを動かす
//! - `GET`・`POST /api/flow/practice/first-mtg`: 初回 MTG の今と、担当の CS と日時を決める・続きを動かす
//! - `POST /api/flow/practice/resend`: 「できなかった」文を、今の材料でもう一度送る
//! - `POST /api/flow/practice/hrhacker`: 求人の原稿から、HRハッカーの練習の店舗に入れる CSV を作る (門を通る)
//! - `GET /api/flow/practice/hrhacker-csv?deal=&listing=`: 作った CSV を渡す。渡す前に門と 4 つの確かめをもう一度通す
//!
//! 録画を借りる口は [`super::recording_routes`]。
//!
//! 書く口は、変えた後の全体 (「やること」の口は一覧) を返す。

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{routing, Extension, Json, Router};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tower_sessions::Session;
use ts_rs::TS;

use super::config::PracticeEnv;
use super::create::{can_make, plan, NewKind};
use super::cycle::{FlowPracticeStep, PracticeFlow};
use super::gate::{action_id, stage_label, Act, Gate, Stopped, KIND_NEW_DEAL};
use super::letters::Us;
use super::{auto, calendar, first_mtg, handover, recording, store, MARK};
use crate::audit::AuditDb;
use crate::crm::applicant_calendar::google::SCOPE;
use crate::crm::applicant_calendar::routes::tx_cookie;
use crate::crm::rbac::{self, CrmAccess};
use crate::flow::actions::{self, FlowActionState};
use crate::flow::records::Who;
use crate::flow::roles::csrf_ok;
use crate::flow::worker::Undo;
use crate::flow::{FlowTask, FlowTasksResponse};
use crate::AppState;

type EnvOf = fn() -> PracticeEnv;

pub(super) struct Ctx {
    access: CrmAccess,
    pub(super) env: EnvOf,
    tasks: Arc<PracticeFlow>,
}

pub fn router(access: CrmAccess) -> Router<Arc<AppState>> {
    router_with(access, PracticeEnv::from_env, PracticeFlow::global())
}

pub(crate) fn router_with(
    access: CrmAccess,
    env: EnvOf,
    tasks: Arc<PracticeFlow>,
) -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/flow/practice", routing::get(get))
        .route("/api/flow/practice/deals", routing::post(add))
        .route("/api/flow/practice/deals/remove", routing::post(remove))
        .route("/api/flow/practice/make", routing::post(make))
        .route("/api/flow/practice/stop", routing::put(stop))
        .route("/api/flow/practice/settle", routing::post(settle))
        .route(
            "/api/flow/practice/calendar/authorize",
            routing::get(calendar_authorize),
        )
        .route("/api/flow/practice/handover", routing::get(handover_get))
        .route("/api/flow/practice/handover", routing::post(handover_run))
        .route("/api/flow/practice/first-mtg", routing::get(first_mtg_get))
        .route("/api/flow/practice/first-mtg", routing::post(first_mtg_run))
        .route("/api/flow/practice/resend", routing::post(resend))
        .route("/api/flow/practice/clock", routing::put(put_clock))
        .route("/api/flow/practice/tasks", routing::get(get_tasks))
        .route("/api/flow/practice/tasks/done", routing::post(mark_task))
        .route("/api/flow/practice/hrhacker", routing::post(make_csv))
        .route("/api/flow/practice/hrhacker-csv", routing::get(hand_csv))
        .merge(super::recording_routes::router())
        .layer(Extension(Arc::new(Ctx { access, env, tasks })))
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
    /// オーナー本人のカレンダーの許可。`granted` / `none` / `expired` / `unknown` (読めない) / `unset` (設定が無い)
    pub calendar: String,
    pub deals: Vec<FlowPracticeDeal>,
    /// 借りた録画の文か言葉の一覧が残っている取引の番号 (一覧から外した取引も入る)
    pub borrowed: Vec<String>,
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
    /// HR_HR が作った取引なら、その種類 (画面に出す文)。人が足したものは空
    pub made: String,
    /// この取引から、いま作れる取引
    pub can_make: Vec<FlowPracticeMake>,
}

/// 新しく作れる取引の種類
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
pub struct FlowPracticeMake {
    pub kind: String,
    pub label: String,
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
    /// 「もう一度送る」を押せる
    pub can_resend: bool,
}

/// アポの引き渡し (担当替え → Zoom の会議 → カレンダー → 案内のメール) の今
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
pub struct FlowPracticeHandover {
    pub deal_id: String,
    /// 商談の日時 (取引に無ければ空)
    pub when: String,
    /// いまの担当の名前
    pub fs: String,
    /// FS を選ぶのを待っている
    pub needs_pick: bool,
    /// 選べる FS (BPO のアポだけ。自分で取ったアポは空)
    pub candidates: Vec<FlowPracticeFs>,
    pub steps: Vec<FlowPracticeHandoverStep>,
    /// 前の会議が残っている、など
    pub notes: Vec<String>,
    /// 止まっている理由・次にすること
    pub message: String,
    /// 「続ける」を押すと動くものがある
    pub can_run: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct FlowPracticeFs {
    pub id: String,
    pub name: String,
    /// その日の商談の件数 (読めなければ null)
    pub meetings: Option<u32>,
    /// 練習で替えてよい担当か
    pub allowed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct FlowPracticeHandoverStep {
    pub label: String,
    /// まだ動かしていなければ null
    pub state: Option<FlowActionState>,
    pub text: String,
    pub url: String,
}

/// 練習の取引だけの「やること」
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
pub struct FlowPracticeTasks {
    pub list: FlowTasksResponse,
    /// 「済み」にした行 (戻せる)
    pub done: Vec<FlowTask>,
    /// 練習の日付 (YYYY-MM-DD)。実際の日付のままなら空
    pub clock: String,
    /// 実際の今日 (YYYY-MM-DD)
    pub today: String,
    /// 「次へ進める」の行き先 (近い順)
    pub next: Vec<FlowPracticeStep>,
}

pub(crate) fn export_ts(cfg: &ts_rs::Config) {
    FlowPracticeHandover::export_all(cfg).expect("FlowPracticeHandover");
    FlowPractice::export_all(cfg).expect("FlowPractice");
    FlowPracticeTasks::export_all(cfg).expect("FlowPracticeTasks");
    super::recording_routes::export_ts(cfg);
}

pub(super) fn err(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "error": code, "code": code, "message": message })),
    )
        .into_response()
}

pub(super) const UNAVAILABLE: StatusCode = StatusCode::SERVICE_UNAVAILABLE;

/// オーナーか (管理者でもあること)。監査 DB が要る
#[allow(clippy::result_large_err)]
pub(super) async fn boss(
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
pub(super) async fn write<T: serde::de::DeserializeOwned>(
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

async fn calendar_state(env: &PracticeEnv, audit: &AuditDb) -> &'static str {
    let Some(svc) = calendar::service(env, Some(audit.clone())) else {
        return "unset";
    };
    match svc.grant_row().await {
        Ok(Some(_)) if svc.expired() => "expired",
        Ok(Some(_)) => "granted",
        Ok(None) => "none",
        Err(_) => "unknown",
    }
}

/// オーナー本人のカレンダーに予定を書く許可を取りに、Google へ移る。戻り先は応募のカレンダーと同じ
async fn calendar_authorize(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
) -> Response {
    let (_, audit) = match boss(&session, &state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let svc = calendar::service(&(ctx.env)(), Some(audit)).filter(|_| state.google_oidc.is_some());
    let go = svc.and_then(|s| {
        (s.service())
            .authorization_for(s.account().to_string(), &[SCOPE])
            .ok()
    });
    match go {
        Some((url, tx)) => (
            StatusCode::SEE_OTHER,
            [
                (header::LOCATION, url),
                (
                    header::SET_COOKIE,
                    tx_cookie(&tx, 300).to_str().unwrap_or_default().into(),
                ),
            ],
        )
            .into_response(),
        None => err(
            UNAVAILABLE,
            "calendar_not_configured",
            "カレンダーの許可の設定がそろっていません",
        ),
    }
}

async fn view(state: &Arc<AppState>, ctx: &Ctx, audit: &AuditDb) -> Response {
    let env = (ctx.env)();
    let mut v = FlowPractice {
        on: env.on,
        problems: env.problems(),
        calendar: calendar_state(&env, audit).await.into(),
        ..Default::default()
    };
    match store::load(audit).await {
        Ok(s) => {
            (v.stopped, v.stop_by, v.stop_at) = (s.stopped, s.stop_by.clone(), s.stop_at.clone());
            v.ready = v.problems.is_empty() && !v.stopped;
            let gate = Gate::with_env(state, env.clone());
            let portal = crate::hubspot::deep_link::hubspot_portal_id();
            for d in &s.deals {
                let (name, stage_id, blocked) = match gate.practice_deal(&d.id).await {
                    Ok((n, s)) => (n, s, String::new()),
                    Err(e) => (String::new(), String::new(), e.0),
                };
                let frame = d.values.get("dealstage").cloned().flatten();
                let now_in = frame.unwrap_or_else(|| stage_id.clone());
                let can_make = if name.is_empty() {
                    vec![]
                } else {
                    can_make(&s, d, &now_in)
                };
                v.deals.push(FlowPracticeDeal {
                    made: NewKind::of(&d.made_kind).map_or_else(String::new, |k| k.label().into()),
                    can_make: (can_make.into_iter())
                        .map(|k| FlowPracticeMake {
                            kind: k.id().into(),
                            label: k.label().into(),
                        })
                        .collect(),
                    hubspot_url: format!(
                        "https://app.hubspot.com/contacts/{portal}/record/0-3/{}",
                        d.id
                    ),
                    id: d.id.clone(),
                    name,
                    hubspot_stage: if stage_id.is_empty() {
                        stage_id
                    } else {
                        stage_label(&stage_id)
                    },
                    blocked,
                    frame_stage: d.stage_label.clone(),
                    added_by: d.added_by.clone(),
                    added_at: d.added_at.clone(),
                });
            }
        }
        // 読めないときは何も動かない (門も同じ読み方をする)
        Err(_) => v
            .problems
            .push("練習の一覧を読めませんでした。何も動きません".into()),
    }
    match recording::left(audit).await {
        Ok(ids) => v.borrowed = ids,
        Err(_) => v
            .problems
            .push("借りた録画が残っているかを読めませんでした".into()),
    }
    match store::log(audit, Utc::now()).await {
        Ok(rows) => {
            // 押せるのは、同じ文の一番新しい行だけ
            let mut seen = std::collections::HashSet::new();
            v.log = (rows.into_iter())
                .map(|r| FlowPracticeLog {
                    can_resend: r.drafter == "practice_mail"
                        && seen.insert((r.deal_id.clone(), r.draft_id.clone()))
                        && r.state == FlowActionState::Failed
                        && auto::can_resend(&r.draft_id),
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
    let r = store::remove(&audit, &b.deal_id, &email).await;
    // 外した取引の文と言葉を残さない。先に消すと、外せなかったときに文だけ失う
    if matches!(r, Ok(true)) && recording::forget(&audit, &b.deal_id).await.is_err() {
        return err(
            UNAVAILABLE,
            "save_failed",
            "一覧からは外しました。借りた録画の文と言葉の一覧は、消せたか確かめられません。画面を開き直して「全部消す」を押してください",
        );
    }
    saved(r, &state, &ctx, &audit).await
}

#[derive(Deserialize)]
struct MakeBody {
    deal_id: String,
    kind: String,
}

/// 取引を 1 件作る。結果 (できた・できなかった・分からない) は実行の記録に残る
async fn make(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    request: axum::extract::Request,
) -> Response {
    let (email, audit, b) = match write::<MakeBody>(&session, &state, &ctx, request).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(kind) = NewKind::of(&b.kind) else {
        return err(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "作る取引の種類が違います",
        );
    };
    let env = (ctx.env)();
    let r = async {
        if !env.on {
            return Err(Stopped::from("練習のスイッチが切れています"));
        }
        let hs = state.crm_hubspot().ok_or("HubSpot の鍵がありません")?;
        let d = plan(&hs, &audit, &b.deal_id, kind).await?;
        (Gate::with_env(&state, env.clone()))
            .run(&b.deal_id, kind.id(), Act::NewDeal(d), &email)
            .await
    }
    .await;
    match r {
        Ok(r) if r.already => err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "already",
            "この取引からは、もう一度押されています。実行の記録を見てください",
        ),
        Ok(_) => view(&state, &ctx, &audit).await,
        Err(Stopped(m)) => err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "not_made",
            &format!("{m}。取引は作っていません"),
        ),
    }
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
    // 会議の URL は、次の段 (案内) で使う
    if b.done && b.drafter == "practice_meeting" && !b.made.trim().starts_with("https://") {
        return err(
            StatusCode::BAD_REQUEST,
            "url_needed",
            "会議ができていたときは、「できた物の番号」に参加の URL（https:// から）を入れてください。何も変わっていません",
        );
    }
    // できていた取引は、確かめてから先に練習の一覧へ足す (足さないと枠の外の取引になる)
    if b.drafter == KIND_NEW_DEAL && b.done {
        let (made, kind) = (b.made.trim(), NewKind::of(&b.draft_id));
        let found = Gate::with_env(&state, (ctx.env)())
            .practice_deal(made)
            .await;
        let (Some(kind), Ok(_), true) = (kind, found, made != b.deal_id) else {
            return err(
                StatusCode::UNPROCESSABLE_ENTITY,
                "made_needed",
                "できた取引の番号を入れてください（取引名に【練習】が入っているもの）。何も変わっていません",
            );
        };
        match store::add_made(&audit, made, &b.deal_id, kind, &email).await {
            Ok(true) => {}
            _ => return saved(Ok(false), &state, &ctx, &audit).await,
        }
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

// ---------------------------------------------------------------------------
// アポの引き渡し
// ---------------------------------------------------------------------------

/// 今の状態。`stopped` は、いま動かそうとして止まった理由
async fn handover_view(gate: &Gate, deal_id: &str, stopped: Option<Stopped>) -> Response {
    let p = match handover::view(gate, deal_id).await {
        Ok(p) => p,
        Err(Stopped(m)) => return err(StatusCode::UNPROCESSABLE_ENTITY, "stopped", &m),
    };
    let candidates = if p.bpo {
        handover::candidates(gate, &p).await
    } else {
        vec![]
    };
    plan_reply(deal_id, p, candidates, stopped)
}

fn plan_reply(
    deal_id: &str,
    p: handover::Plan,
    candidates: Vec<handover::Candidate>,
    stopped: Option<Stopped>,
) -> Response {
    let v = FlowPracticeHandover {
        deal_id: deal_id.into(),
        can_run: p.can_run(),
        when: p.when,
        fs: p.fs,
        needs_pick: p.needs_pick,
        candidates: (candidates.into_iter())
            .map(|c| FlowPracticeFs {
                id: c.id,
                name: c.name,
                meetings: c.meetings,
                allowed: c.allowed,
            })
            .collect(),
        steps: (p.steps.into_iter())
            .map(|s| FlowPracticeHandoverStep {
                label: s.label.into(),
                state: s.state,
                text: s.text,
                url: s.url,
            })
            .collect(),
        notes: p.notes,
        message: stopped.map_or(p.message, |s| s.0),
    };
    ([(header::CACHE_CONTROL, "no-store")], Json(v)).into_response()
}

#[derive(Deserialize)]
struct HandoverQuery {
    deal: String,
}

async fn handover_get(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Query(q): Query<HandoverQuery>,
) -> Response {
    if let Err(r) = boss(&session, &state, &ctx).await {
        return r;
    }
    handover_view(&Gate::with_env(&state, (ctx.env)()), &q.deal, None).await
}

#[derive(Deserialize)]
struct HandoverBody {
    deal_id: String,
    /// 選んだ FS (担当者の番号)。無ければ続きを動かす
    #[serde(default)]
    owner_id: Option<String>,
}

async fn handover_run(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    request: axum::extract::Request,
) -> Response {
    let (email, _, b) = match write::<HandoverBody>(&session, &state, &ctx, request).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let gate = Gate::with_env(&state, (ctx.env)());
    let (g, deal) = (gate.clone(), b.deal_id.clone());
    // 画面を閉じても、始めた分は最後まで動かす
    let run =
        tokio::spawn(
            async move { handover::advance(&g, &deal, b.owner_id.as_deref(), &email).await },
        );
    let stopped = match run.await {
        Ok(r) => r.err(),
        Err(_) => Some("途中で止まりました。開き直して確かめてください".into()),
    };
    handover_view(&gate, &b.deal_id, stopped).await
}

// ---------------------------------------------------------------------------
// 初回 MTG (返事の形は、アポの引き渡しと同じ)
// ---------------------------------------------------------------------------

async fn first_mtg_view(gate: &Gate, deal_id: &str, stopped: Option<Stopped>) -> Response {
    match first_mtg::view(gate, deal_id).await {
        Ok(p) => plan_reply(deal_id, p, vec![], stopped),
        Err(Stopped(m)) => err(StatusCode::UNPROCESSABLE_ENTITY, "stopped", &m),
    }
}

async fn first_mtg_get(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Query(q): Query<HandoverQuery>,
) -> Response {
    if let Err(r) = boss(&session, &state, &ctx).await {
        return r;
    }
    first_mtg_view(&Gate::with_env(&state, (ctx.env)()), &q.deal, None).await
}

#[derive(Deserialize)]
struct FirstMtgBody {
    deal_id: String,
    /// 担当の CS (担当者の番号) と日時 (`YYYY-MM-DDTHH:MM`)。両方とも無ければ続きを動かす
    #[serde(default)]
    cs_id: Option<String>,
    #[serde(default)]
    at: Option<String>,
}

async fn first_mtg_run(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    request: axum::extract::Request,
) -> Response {
    let (email, _, b) = match write::<FirstMtgBody>(&session, &state, &ctx, request).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let who = Who::of(&session, &email).await;
    let gate = Gate::with_env(&state, (ctx.env)());
    let (g, deal) = (gate.clone(), b.deal_id.clone());
    // 画面を閉じても、始めた分は最後まで動かす。外側の `Err` は、選べなかった (成功に見せない)
    let run = tokio::spawn(async move {
        match (b.cs_id, b.at) {
            (Some(cs), Some(at)) => first_mtg::choose(&g, &deal, &cs, &at, &who).await?,
            (None, None) => {}
            _ => return Err("担当の CS と日時は、一緒に選んでください".into()),
        }
        Ok::<_, Stopped>(first_mtg::advance(&g, &deal, &who.email).await.err())
    });
    match run.await {
        Ok(Ok(stopped)) => first_mtg_view(&gate, &b.deal_id, stopped).await,
        Ok(Err(Stopped(m))) => err(StatusCode::UNPROCESSABLE_ENTITY, "stopped", &m),
        Err(_) => {
            let m = "途中で止まりました。開き直して確かめてください";
            first_mtg_view(&gate, &b.deal_id, Some(m.into())).await
        }
    }
}

/// 今の枠に合わせた一覧
async fn task_list(
    state: &Arc<AppState>,
    ctx: &Ctx,
    audit: &AuditDb,
    force: bool,
) -> Result<FlowPracticeTasks, Response> {
    if !(ctx.env)().on {
        return Ok(FlowPracticeTasks::default());
    }
    let client = (state.crm_hubspot()).ok_or_else(|| {
        err(
            UNAVAILABLE,
            "hubspot_unavailable",
            "いまは HubSpot を読めません",
        )
    })?;
    let s = store::load(audit).await.map_err(|_| {
        err(
            UNAVAILABLE,
            "practice_unreadable",
            "練習の一覧を読めないため、やることを作れません",
        )
    })?;
    let domains = &state.config.allowed_domains;
    (ctx.tasks.refresh(&client, audit, &s, domains, force)).await;
    let flow = ctx.tasks.flow();
    let mut list = flow.response(store::now_at(s.clock), |_| true);
    let next = (ctx.tasks.steps(&client, audit, &s).await).unwrap_or_else(|why| {
        list.problems.push(why);
        Vec::new()
    });
    Ok(FlowPracticeTasks {
        clock: s.clock.map(|d| d.to_string()).unwrap_or_default(),
        today: store::now_at(None).date_naive().to_string(),
        next,
        list,
        done: (flow.snapshot().tasks.into_iter())
            .filter(|t| flow.is_hidden(t))
            .collect(),
    })
}

fn tasks_reply(r: Result<FlowPracticeTasks, Response>) -> Response {
    match r {
        Ok(v) => ([(header::CACHE_CONTROL, "no-store")], Json(v)).into_response(),
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct TasksQuery {
    #[serde(default)]
    fresh: String,
}

async fn get_tasks(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Query(q): Query<TasksQuery>,
) -> Response {
    match boss(&session, &state, &ctx).await {
        Ok((_, audit)) => tasks_reply(task_list(&state, &ctx, &audit, q.fresh == "1").await),
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct MarkBody {
    key: String,
    done: bool,
}

async fn mark_task(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    request: axum::extract::Request,
) -> Response {
    let (email, audit, b) = match write::<MarkBody>(&session, &state, &ctx, request).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    // 練習の一覧に今ある行だけ (ほかの行の印を、この口から変えない)
    let flow = ctx.tasks.flow().clone();
    let snap = flow.snapshot();
    let task = (snap.tasks.iter()).find(|t| t.key == b.key && flow.is_hidden(t) != b.done);
    if !(ctx.env)().on || !task.is_some_and(|t| t.can_mark_done) {
        return err(
            StatusCode::CONFLICT,
            "not_found",
            "その行は今の一覧にありません。読み直してください。何も変わっていません",
        );
    }
    // 出し直しの日数は練習の時計で数えるので、印も練習の時刻で付ける
    let at = match store::load(&audit).await {
        Ok(s) => store::now_at(s.clock),
        Err(_) => {
            return err(
                UNAVAILABLE,
                "practice_unreadable",
                "練習の日付を読めないため、止めました。何も変わっていません",
            )
        }
    };
    let (db, key, done) = (audit.clone(), b.key.clone(), b.done);
    let again = flow.is_done(&key);
    let marks = flow.clone();
    let saved = tokio::task::spawn_blocking(move || {
        if done {
            (marks.save_mark(&db, &key, &email, again, at.with_timezone(&Utc))).is_ok()
        } else {
            matches!(marks.undo_mark(&db, &key, &email, true), Ok(Undo::Undone))
        }
    })
    .await;
    if !matches!(saved, Ok(true)) {
        return err(
            UNAVAILABLE,
            "save_failed",
            "残せたか確かめられません。読み直して確かめてください",
        );
    }
    if done {
        flow.mark_done_at(&b.key, at);
    } else {
        flow.unmark_done_local(&b.key);
    }
    tasks_reply(task_list(&state, &ctx, &audit, true).await)
}

#[derive(Deserialize)]
struct ClockBody {
    /// YYYY-MM-DD。空なら実際の日付に戻す
    date: String,
}

async fn put_clock(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    request: axum::extract::Request,
) -> Response {
    let (email, audit, b) = match write::<ClockBody>(&session, &state, &ctx, request).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let refuse = |m: &str| err(StatusCode::UNPROCESSABLE_ENTITY, "bad_date", m);
    if !(ctx.env)().on {
        return refuse("練習のスイッチが切れています。何も変わっていません");
    }
    let day = match b.date.trim() {
        "" => None,
        d => match d.parse() {
            Ok(d) => Some(d),
            Err(_) => return refuse("日付を読めません。何も変わっていません"),
        },
    };
    if let Err(why) = store::set_clock(&audit, day, &email).await {
        return refuse(why);
    }
    tasks_reply(task_list(&state, &ctx, &audit, true).await)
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
