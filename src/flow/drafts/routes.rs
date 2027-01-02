//! 下書きの API。どれもテスターと管理者だけ (設定は管理者だけ)。書き込みは CSRF を確かめる。
//!
//! - `GET /api/flow/tasks/{key}/draft?fresh=1`: 下書き (30 分覚えて共有する)。担当でない人には、担当だけのものを外して返す
//! - `GET /api/flow/tasks/{key}/draft/file`: 下書きに付いたファイルのダウンロード
//! - `POST /api/flow/tasks/{key}/draft/act`: 覚えている下書きの「書く・送る」を、押した人の名前で一度だけ実行する
//! - `POST /api/flow/tasks/{key}/draft/settle`: 「分からない」の結果を、管理者が確かめて入れる
//! - `PUT /api/flow/records/{deal_id}/{kind}`: HR_HR 側の記録
//! - `GET /api/flow/records/{deal_id}`: 案件の記録の全部と、直した跡・作った会議 (担当と管理者だけ。行が消えた後でも開ける)
//! - `GET /api/flow/draft-settings`・`PUT /api/flow/draft-settings/{key}`: 部品の設定
//! - `POST /api/flow/order-form/{deal_id}/read`: 人が選んだ申込書の PDF を読む ([`order_form_routes`])
//! - `POST /api/flow/payments/check`: 人が選んだ口座の明細の CSV を照らす ([`payments_csv_routes`])
//! - `/api/flow/indeed/{deal_id}`: 人が集めた Indeed の一覧を入れる・付ける ([`indeed_routes`])
//!
//! ## 押したときの順番
//! 1. 担当か管理者か ([`access`])。覚えている下書きと見ていた下書きが同じで、期限 (30 分) が切れていないか
//! 2. スイッチが `button` か。下書きに入っている値だけでなく、環境変数もここで読み直す
//! 3. 予約 ([`actions::once`])。前に実行していれば、その結果を返す
//! 4. HubSpot なら今の値を読み直し、下書きを作ったときと違えば書かない → CRM の書き込みの経路で書く
//! 5. 結果を残し、覚えている下書きを捨てる

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{routing, Extension, Json, Router};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tower_sessions::Session;

use super::access::{self, Viewer};
use super::build::{Drafts, PREBUILD_CALLS};
use super::settings::{self, SettingSpec, DRAFT_CACHE_MINUTES};
use super::switch::FlowSwitchMode;
use super::*;
use crate::crm::rbac::{self, CrmAccess};
use crate::flow::actions::{self, ActionId, ActionKind, What};
use crate::flow::deal_records;
use crate::flow::records::{self, SaveError};
use crate::flow::worker::FlowState;

/// 押しても書けない項目。取引の担当は、CRM の書き込みの決まり (`STAGE_ONLY_WRITABLE`) と同じく書かない
const NEVER_WRITE: &[&str] = &["hubspot_owner_id", "pipeline"];

/// 取引を書く口 (本番は CRM の書き込みの経路。試験で差し替える)
pub(crate) type DealWriter = Arc<
    dyn Fn(Session, Arc<AppState>, String, Bytes) -> DraftFuture<'static, Response> + Send + Sync,
>;

#[path = "routes_indeed.rs"]
mod indeed_routes;
#[path = "routes_order_form.rs"]
mod order_form_routes;
#[path = "routes_payments_csv.rs"]
mod payments_csv_routes;

struct Ctx {
    access: CrmAccess,
    flow: Arc<FlowState>,
    writer: DealWriter,
    drafts: Arc<Drafts>,
}

pub fn router(access: CrmAccess) -> Router<Arc<AppState>> {
    router_with(
        access,
        FlowState::global(),
        Drafts::global(),
        Arc::new(|s, st, id, b| Box::pin(crate::crm::write::patch_deal_for_flow(s, st, id, b))),
    )
}

pub(crate) fn router_with(
    access: CrmAccess,
    flow: Arc<FlowState>,
    drafts: Arc<Drafts>,
    writer: DealWriter,
) -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/flow/tasks/{key}/draft", routing::get(get_draft))
        .route("/api/flow/tasks/{key}/draft/act", routing::post(act))
        .route("/api/flow/tasks/{key}/draft/settle", routing::post(settle))
        .route("/api/flow/tasks/{key}/draft/file", routing::get(file))
        .route("/api/flow/tasks/{key}/draft/ai", routing::post(ai_note))
        .route("/api/flow/records/{deal_id}", routing::get(get_records))
        .route(
            "/api/flow/records/{deal_id}/{kind}",
            routing::put(put_record),
        )
        .route("/api/flow/payment-marks", routing::put(put_payment_marks))
        .route("/api/flow/draft-settings", routing::get(get_settings))
        .route("/api/flow/draft-settings/{key}", routing::put(put_setting))
        .merge(indeed_routes::router())
        .merge(order_form_routes::router())
        .merge(payments_csv_routes::router())
        .layer(Extension(Arc::new(Ctx {
            access,
            flow,
            writer,
            drafts,
        })))
}

fn ok<T: Serialize>(body: T) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

fn err(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "error": code, "code": code, "message": message })),
    )
        .into_response()
}

/// テスターか管理者。`admin_only` なら管理者だけ
#[allow(clippy::result_large_err)]
async fn who(
    session: &Session,
    state: &Arc<AppState>,
    ctx: &Ctx,
    admin_only: bool,
) -> Result<Viewer, Response> {
    let p = rbac::authorize(session, state, &ctx.access, None)
        .await
        .map_err(IntoResponse::into_response)?;
    let email = p.email.clone().unwrap_or_default();
    let admin = p.role.is_some_and(|r| r.is_admin());
    if admin || (!admin_only && state.config.consulting_testers.contains(&email)) {
        let writer = state.config.flow_writers.contains(&email);
        return Ok(Viewer {
            email,
            admin,
            writer,
        });
    }
    Err(if admin_only {
        err(StatusCode::FORBIDDEN, "forbidden", "管理者だけが使えます")
    } else {
        err(
            StatusCode::FORBIDDEN,
            "consulting_tester_only",
            "この機能は、いまは決まったテスターと管理者だけが使えます",
        )
    })
}

/// 書き込みの確認 (`X-Requested-With: fetch` と Origin)
#[allow(clippy::result_large_err)]
fn csrf(request: &axum::extract::Request) -> Result<(), Response> {
    let h: &HeaderMap = request.headers();
    let fetch = h
        .get("x-requested-with")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.trim()
                .eq_ignore_ascii_case(crate::CSRF_REQUESTED_WITH_VALUE)
        });
    if fetch && crate::check_csrf(request).is_ok() {
        return Ok(());
    }
    Err(err(
        StatusCode::FORBIDDEN,
        "csrf",
        "書き込みの確認に失敗しました",
    ))
}

#[allow(clippy::result_large_err)]
async fn read_json<T: serde::de::DeserializeOwned>(
    request: axum::extract::Request,
) -> Result<T, Response> {
    let bytes = axum::body::to_bytes(request.into_body(), 64 * 1024)
        .await
        .unwrap_or_default();
    serde_json::from_slice(&bytes).map_err(|_| {
        err(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "送った内容を読めません",
        )
    })
}

/// 今の一覧にある「やること」
#[allow(clippy::result_large_err)]
fn task_of(ctx: &Ctx, key: &str) -> Result<FlowTask, Response> {
    if !ctx.flow.enabled {
        return Err(err(
            StatusCode::SERVICE_UNAVAILABLE,
            "disabled",
            "流れの見張り役は止めてあります",
        ));
    }
    ctx.flow
        .snapshot()
        .tasks
        .into_iter()
        .find(|t| t.key == key && !ctx.flow.is_hidden(t))
        .ok_or_else(|| {
            err(
                StatusCode::NOT_FOUND,
                "not_found",
                "そのやることは今の一覧にありません。状態が進んで消えた可能性があります",
            )
        })
}

// ---------------------------------------------------------------------------
// 下書き
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct DraftQuery {
    fresh: Option<String>,
}

async fn get_draft(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Path(key): Path<String>,
    Query(q): Query<DraftQuery>,
) -> Response {
    let v = match who(&session, &state, &ctx, false).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let task = match task_of(&ctx, &key) {
        Ok(t) => t,
        Err(r) => return r,
    };
    let owner = access::is_owner(&state, &ctx.flow, &task, &v).await;
    let body = ctx
        .drafts
        .get(&state, &task, q.fresh.as_deref() == Some("1"))
        .await;
    let deal_owner = access::is_deal_owner(&ctx.flow, &task, &v);
    ok(access::view(body, owner, deal_owner, &v))
}

fn draft_changed() -> Response {
    err(
        StatusCode::CONFLICT,
        "draft_changed",
        "見ていた下書きは作り直されたか、古くなっています。今の下書きを確かめてからもう一度押してください。何も変わっていません",
    )
}

/// 見ていた下書き (作り直されていたら・期限が切れていたら None)
async fn shown(ctx: &Ctx, key: &str, drafter: &str, id: &str, built_at: &str) -> Option<FlowDraft> {
    let slot = ctx.drafts.slot(key);
    let g = slot.lock().await;
    let e = g.as_ref().filter(|e| e.pressable())?;
    let group = e.body.groups.iter().find(|g| g.drafter == drafter)?;
    let d = group.drafts.iter().find(|d| d.id == id)?;
    (d.built_at == built_at).then(|| d.clone())
}

#[derive(Deserialize)]
struct FileQuery {
    drafter: String,
    draft_id: String,
    name: String,
    built_at: String,
}

async fn file(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Path(key): Path<String>,
    Query(q): Query<FileQuery>,
) -> Response {
    let v = match who(&session, &state, &ctx, false).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let task = match task_of(&ctx, &key) {
        Ok(t) => t,
        Err(r) => return r,
    };
    let owner = access::is_owner(&state, &ctx.flow, &task, &v).await;
    let Some(d) = shown(&ctx, &key, &q.drafter, &q.draft_id, &q.built_at).await else {
        return draft_changed();
    };
    if !owner && d.audience != FlowAudience::All {
        return owner_only();
    }
    let Some(f) = d.files.iter().find(|f| f.name == q.name) else {
        return err(
            StatusCode::NOT_FOUND,
            "not_found",
            "そのファイルはありません",
        );
    };
    let headers = [
        (header::CACHE_CONTROL, "no-store".to_string()),
        (header::CONTENT_TYPE, f.kind.spec().1.to_string()),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
        (
            header::CONTENT_DISPOSITION,
            format!(
                "attachment; filename*=UTF-8''{}",
                urlencoding::encode(&f.name)
            ),
        ),
    ];
    (headers, f.content().to_vec()).into_response()
}

/// 1on1 の材料で開いた 1 人分の AI のまとめ。見られるのは、その下書きの担当 (ユニット長) と管理者だけ
async fn ai_note(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Path(key): Path<String>,
    request: axum::extract::Request,
) -> Response {
    if let Err(r) = csrf(&request) {
        return r;
    }
    let v = match who(&session, &state, &ctx, false).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let task = match task_of(&ctx, &key) {
        Ok(t) => t,
        Err(r) => return r,
    };
    if !access::is_owner(&state, &ctx.flow, &task, &v).await {
        return owner_only();
    }
    let req: FlowAiRequest = match read_json(request).await {
        Ok(r) => r,
        Err(r) => return r,
    };
    match one_on_one::ai_for(&key, &req.draft_id).await {
        Some(note) => ok(note),
        None => draft_changed(),
    }
}

fn owner_only() -> Response {
    err(
        StatusCode::FORBIDDEN,
        "owner_only",
        "担当の人だけが使えます。何も変わっていません",
    )
}

// ---------------------------------------------------------------------------
// 押す
// ---------------------------------------------------------------------------

/// 選んだ 1 件か、全部
fn chosen<T: Clone>(items: &[T], choose: FlowChoose, choice: Option<u32>) -> Option<Vec<T>> {
    match (choose, choice) {
        (FlowChoose::All, None) => Some(items.to_vec()),
        (FlowChoose::One, Some(i)) => items.get(i as usize).map(|x| vec![x.clone()]),
        _ => None,
    }
}

/// 書いてよい組か (取引 1 件の、別々の項目。書かないと決めた項目が無い)
pub(crate) fn writable(items: &[WouldWrite]) -> Result<(), &'static str> {
    let first = items.first().ok_or("書くものがありません")?;
    let mut seen = std::collections::BTreeSet::new();
    for w in items {
        if w.object != "deals" {
            return Err("この記録には、この画面から書けません");
        }
        if w.id != first.id || !seen.insert(w.property.as_str()) {
            return Err("1 回で書けるのは、取引 1 件の別々の項目だけです");
        }
        if NEVER_WRITE.contains(&w.property.as_str()) {
            return Err("この項目はこの画面から書けません。HubSpot の取引を開いて直してください");
        }
        if w.property == "dealstage" && (w.pipeline_id.is_none() || w.from.is_none()) {
            return Err("今のステージか、移す先のパイプラインが分かりません");
        }
    }
    Ok(())
}

async fn act(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Path(key): Path<String>,
    request: axum::extract::Request,
) -> Response {
    if let Err(r) = csrf(&request) {
        return r;
    }
    let v = match who(&session, &state, &ctx, false).await {
        Ok(w) => w,
        Err(r) => return r,
    };
    let req: FlowActRequest = match read_json(request).await {
        Ok(r) => r,
        Err(r) => return r,
    };
    let Some(audit) = state.audit.clone() else {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "audit_unavailable",
            "いまは押した記録を残せないので、実行できません。何も変わっていません",
        );
    };
    let task = match task_of(&ctx, &key) {
        Ok(t) => t,
        Err(r) => return r,
    };
    if !access::is_owner(&state, &ctx.flow, &task, &v).await {
        return owner_only();
    }
    let v_writer = v.writer;
    let by = v.email;
    let Some(draft) = shown(&ctx, &key, &req.drafter, &req.draft_id, &req.built_at).await else {
        // 先に押した人がいて作り直された場合は、その結果を返す
        return match actions::load(&audit, &key, Utc::now()).await {
            Ok(v) => match v.into_iter().find(|a| {
                a.drafter == req.drafter
                    && a.draft_id == req.draft_id
                    && a.state != actions::FlowActionState::Failed
            }) {
                Some(action) => ok(actions::FlowActResponse {
                    action,
                    already: true,
                }),
                None => draft_changed(),
            },
            Err(_) => err(
                StatusCode::SERVICE_UNAVAILABLE,
                "audit_unavailable",
                "いまは押した記録を読めません。何も変わっていません",
            ),
        };
    };
    // 下書きの中の値と環境変数の両方が、いま「人が押す」になっているときだけ。
    // HubSpot への書き込みと会議は、押せる人の一覧 (`FLOW_WRITE_ALLOWED_EMAILS`) にいることも要る (管理者も)
    let open = draft.switch.as_ref().is_some_and(|s| {
        s.mode == FlowSwitchMode::Button
            && std::env::var(&s.name).is_ok_and(|v| v.trim() == "button")
    }) && (v_writer || !access::writers_only(&draft));
    if !open {
        return err(
            StatusCode::FORBIDDEN,
            "switch_off",
            "いまは見るだけの設定です。何も変わっていません",
        );
    }
    // 練習の取引の会議・投稿は、練習の門のほかから出さない (取引への書き込みは、CRM の経路で枠の記録に回る)
    if !draft.would_send.is_empty() {
        let env = crate::flow::practice::config::PracticeEnv::from_env();
        let deals = [task.object_id.as_str()];
        if let Err(m) = crate::flow::practice::refuse_other_ways(&env, &audit, &deals).await {
            return err(StatusCode::FORBIDDEN, "practice_only", m);
        }
    }
    let bad = |m: &str| err(StatusCode::BAD_REQUEST, "bad_request", m);
    let id = ActionId::new(&key, &req.drafter, &req.draft_id);
    let result = match (draft.would_write.is_empty(), draft.would_send.is_empty()) {
        (false, true) => {
            let Some(items) = chosen(&draft.would_write, draft.choose, req.choice) else {
                return bad("どれを書くかを選んでください");
            };
            if let Err(m) = writable(&items) {
                return bad(m);
            }
            let what = What {
                kind: ActionKind::Write,
                choice: req.choice.zip(items.first()).map(|(i, w)| {
                    let to = w.to_text.as_deref().unwrap_or(&w.to);
                    (i, format!("{}: {to}", w.label))
                }),
            };
            let writer = ctx.writer.clone();
            actions::once_with_op(&audit, &id, &by, what, move |op| {
                write_deal(state, session, writer, items, op)
            })
            .await
        }
        (true, false) => {
            let one = chosen(&draft.would_send, draft.choose, req.choice)
                .filter(|v| v.len() == 1)
                .and_then(|v| v.into_iter().next());
            let Some(item) = one else {
                return bad("どれを実行するかを選んでください");
            };
            let Some(d) = for_junction(&task.junction).find(|d| d.id() == req.drafter) else {
                return bad("この下書きを作った部品がありません");
            };
            let what = What {
                kind: ActionKind::Send,
                choice: req
                    .choice
                    .map(|i| (i, format!("{}: {}", item.to, item.summary))),
            };
            let dc = ctx
                .drafts
                .draft_ctx(&state, &task, state.crm_hubspot())
                .await;
            actions::once(&audit, &id, &by, what, move || async move {
                d.send(&task, &draft, &item, &dc).await
            })
            .await
        }
        _ => return bad("この下書きに押すものはありません"),
    };
    ctx.drafts.forget([&key]).await;
    match result {
        Ok(r) => {
            tracing::info!(
                drafter = %r.action.drafter,
                draft = %r.action.draft_id,
                state = ?r.action.state,
                already = r.already,
                "flow: 下書きの動き"
            );
            ok(r)
        }
        Err(_) => err(
            StatusCode::SERVICE_UNAVAILABLE,
            "reserve_failed",
            "押した記録を残せなかったので、実行していません。少し待ってからもう一度押してください",
        ),
    }
}

/// 今の値を読み直して比べ、同じなら CRM の書き込みの経路で 1 回書く
async fn write_deal(
    state: Arc<AppState>,
    session: Session,
    writer: DealWriter,
    items: Vec<WouldWrite>,
    operation_id: String,
) -> SendOutcome {
    let failed = |m: &str| SendOutcome::Failed(m.to_string());
    let Some(client) = state.crm_hubspot() else {
        return failed("HubSpot の鍵がありません");
    };
    let id = items[0].id.clone();
    let props: Vec<&str> = items.iter().map(|w| w.property.as_str()).collect();
    let now = match client.get_object_fresh("deals", &id, &props).await {
        Ok(r) => r,
        Err(e) => return SendOutcome::Failed(DraftError::from(e).0),
    };
    let same = |a: Option<&str>, b: Option<&str>| a.unwrap_or("").trim() == b.unwrap_or("").trim();
    let current = |p: &str| now.properties.get(p).cloned().flatten();
    if items
        .iter()
        .all(|w| same(current(&w.property).as_deref(), Some(&w.to)))
    {
        return SendOutcome::Done("HubSpot には、もう同じ値が入っていました".into());
    }
    let moved: Vec<&str> = items
        .iter()
        .filter(|w| !same(current(&w.property).as_deref(), w.from.as_deref()))
        .map(|w| w.label.as_str())
        .collect();
    if !moved.is_empty() {
        return SendOutcome::Failed(format!(
            "下書きを作った後で HubSpot の値が変わったため、書いていません（{}）",
            moved.join("、")
        ));
    }
    let mut body = json!({ "operation_id": operation_id, "base": {}, "set": {} });
    for w in &items {
        if w.property == "dealstage" {
            body["stage"] = json!({
                "pipeline_id": w.pipeline_id, "stage_id": w.to, "from_stage_id": w.from,
            });
        } else {
            body["base"][&w.property] = json!(w.from);
            body["set"][&w.property] = if w.to.is_empty() {
                Value::Null
            } else {
                json!(w.to)
            };
        }
    }
    let res = writer(session, state, id, Bytes::from(body.to_string())).await;
    let status = res.status().as_u16();
    let v: Value = axum::body::to_bytes(res.into_body(), 1024 * 1024)
        .await
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    crm_outcome(status, &v)
}

/// CRM の書き込みの応答を、動きの結果に直す
fn crm_outcome(status: u16, v: &Value) -> SendOutcome {
    let failed = |m: &str| SendOutcome::Failed(m.to_string());
    let missing = v
        .get("missing_required")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    match (
        status,
        v.get("error_kind").and_then(Value::as_str).unwrap_or(""),
    ) {
        (200, _) => SendOutcome::Done("HubSpot に書きました".into()),
        // 再送待ち。結果は CRM の台帳に残るので、次に開いたときに直す (`actions::load`)
        (202, _) => SendOutcome::Unknown(
            "HubSpot が混み合っているため、書けたかを確かめている途中です。少し待って作り直すと結果が出ます"
                .into(),
        ),
        (409, _) => failed("下書きを作った後で HubSpot の値が変わったため、書いていません"),
        (422, _) if missing > 0 => SendOutcome::Failed(format!(
            "移す先のステージで必須の項目が {missing} 件空です。CRM の画面で入れてから移してください"
        )),
        (422 | 400, _) => failed("HubSpot に書けない値か項目です"),
        (403, "writes_disabled") => failed("CRM の書き込みが止めてあります"),
        (403, "not_owner") => failed("自分の担当でない取引には書けません"),
        (403, "owner_not_found") => failed("HubSpot の担当者に、押した人が見つかりません"),
        (401 | 403, _) => failed("書き込む権限がありません"),
        (429, _) => failed("短時間に保存が多すぎます。少し待ってからもう一度押してください"),
        (504, _) | (503, "hubspot_busy" | "record_busy" | "queue_full" | "not_configured") => {
            failed("いまは混み合っていて書けませんでした。少し待ってからもう一度押してください")
        }
        _ => SendOutcome::Unknown("HubSpot に書けたかどうか分かりません".into()),
    }
}

/// 「分からない」の結果を入れる (管理者だけ)
async fn settle(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Path(key): Path<String>,
    request: axum::extract::Request,
) -> Response {
    if let Err(r) = csrf(&request) {
        return r;
    }
    let v = match who(&session, &state, &ctx, true).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let req: FlowSettleRequest = match read_json(request).await {
        Ok(r) => r,
        Err(r) => return r,
    };
    let Some(audit) = state.audit.clone() else {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "audit_unavailable",
            "いまは結果を残せません。何も変わっていません",
        );
    };
    let id = ActionId::new(&key, &req.drafter, &req.draft_id);
    let who = records::Who::of(&session, &v.email).await;
    let r = actions::settle(&audit, &id, req.done, &req.result, &who, Utc::now()).await;
    ctx.drafts.forget([&key]).await;
    match r {
        Ok(Some(action)) => ok(actions::FlowActResponse {
            action,
            already: false,
        }),
        Ok(None) => err(
            StatusCode::CONFLICT,
            "not_unknown",
            "いまは結果を入れられません（もう結果が出ているか、HubSpot への書き込みの記録で決まるのを待っています）。何も変わっていません",
        ),
        Err(_) => err(
            StatusCode::SERVICE_UNAVAILABLE,
            "save_failed",
            "結果を残せませんでした。開き直して確かめてください",
        ),
    }
}

// ---------------------------------------------------------------------------
// 記録
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordBody {
    value: String,
    #[serde(default)]
    sub_id: String,
    /// 画面で見ていた値 (無ければ空)。今の値と違えば書かずに 409
    #[serde(default)]
    base: Option<String>,
}

/// 入金の確かめの行。請求ごとの印 ([`records::PAYMENT_CHECK`]) はここから入れる
const PAYMENT_ROW: &str = "J16d";

/// 記録を見てよい・入れてよい範囲
struct MayRecord {
    deal_name: String,
    /// 納品管理の取引か (キャンセルの相談は、ここだけに入れる)
    delivery: bool,
    /// この種類だけ。None なら全部
    only: Option<Vec<&'static str>>,
}

/// キャンセルの流れの記録を入れてよい役割と、その「やること」の番号 (D286)。相談は案件の担当が入れるので None
fn cancel_writers(kind: &str) -> Option<(&'static [&'static str], &'static [&'static str])> {
    Some(match kind {
        records::CANCEL_OK_MANAGER => (&["マネージャー"], &["J26"]),
        records::CANCEL_OK_HEAD => (&["事業部長"], &["J26b"]),
        records::CANCEL_DOC_SENT
        | records::CANCEL_DOC_RETURNED
        | records::CANCEL_DOC_SKIPPED
        | records::CANCEL_BOOKING
        | records::CANCEL_REFUND_DUE => (&["業務管理部"], &["J26c", "J26d", "J26e"]),
        records::CANCEL_REFUNDED => (&["経理"], &["J26f"]),
        records::CANCEL_KEPT => (&["マネージャー"], &["J26g"]),
        _ => return None,
    })
}

/// キャンセルの流れのこの記録を入れてよいか (見てよいかは [`may_record`] が先に確かめる)。
/// 承認を、相談を入れた担当が自分で入れられないようにする
async fn may_write_cancel(
    state: &Arc<AppState>,
    ctx: &Ctx,
    v: &Viewer,
    deal_id: &str,
    kind: &str,
    clear: bool,
) -> bool {
    let Some((roles, rows)) = cancel_writers(kind) else {
        return true;
    };
    if v.admin {
        return true;
    }
    // 役割が決まるまでの代わりの宛先の人は、その行の担当として入れられる
    let row = (ctx.flow.snapshot().tasks.iter()).any(|t| {
        t.object_id == deal_id
            && rows.contains(&t.junction.as_str())
            && access::assignee_is(t, &v.email)
    });
    if row {
        return true;
    }
    // 「閉じない」と入れると行が消えるので、取り消しは行が無くても、入れた本人とコンサル担当ができる
    if clear && kind == records::CANCEL_KEPT {
        let own = match &state.audit {
            Some(a) => records::of_deal(a, deal_id).await.unwrap_or_default(),
            None => vec![],
        };
        let mine = (own.iter())
            .any(|r| r.kind == kind && r.by.trim().eq_ignore_ascii_case(v.email.trim()));
        if mine || access::consultant_of(state, deal_id, &v.email).await {
            return true;
        }
    }
    for role in roles {
        if ctx
            .flow
            .has_role_now(state.audit.as_ref(), role, &v.email)
            .await
        {
            return true;
        }
    }
    false
}

/// 入れた計上の番号が、この契約の分でないかもしれないときの注意。記録はもう残っている
async fn booking_notice(
    state: &Arc<AppState>,
    audit: &crate::audit::AuditDb,
    deal_id: &str,
) -> Option<String> {
    let client = state.crm_hubspot()?;
    let own = records::of_deal(audit, deal_id).await.ok()?;
    match crate::flow::cancel::booking_notice(&client, deal_id, &own).await {
        Ok(n) => n,
        Err(e) => {
            tracing::warn!(
                error_kind = e.error_kind(),
                "flow: 入れた計上を照らせませんでした"
            );
            Some(crate::flow::cancel::UNCHECKED.into())
        }
    }
}

/// 「申込書が返った日」を、いつでも入れられる役割 (D189)
const RETURNED_ROLE: &str = "業務管理部";

/// 記録を見てよいか・入れてよいか。取引が HubSpot にあり、見ている人が担当 (取引の担当・コンサル担当・この取引の「やること」の担当)
/// か管理者で、求人ごとの記録なら、その求人がこの取引に結び付いているとき。
/// 担当でなくても、確かめた [`RETURNED_ROLE`] の人は「申込書が返った日」だけを見て入れられる
#[allow(clippy::result_large_err)]
async fn may_record(
    state: &Arc<AppState>,
    ctx: &Ctx,
    v: &Viewer,
    deal_id: &str,
    sub_id: &str,
) -> Result<MayRecord, Response> {
    let unreadable = deal_unreadable;
    let Some(client) = state.crm_hubspot() else {
        return Err(unreadable(&HubSpotError::NotConfigured));
    };
    let deal = match client
        .get_object(
            "deals",
            deal_id,
            &["hubspot_owner_id", "dealname", "pipeline"],
        )
        .await
    {
        Ok(d) => d,
        Err(HubSpotError::NotFound) => {
            return Err(err(
                StatusCode::NOT_FOUND,
                "deal_not_found",
                "HubSpot にこの取引がありません。何も変わっていません",
            ))
        }
        Err(e) => return Err(unreadable(&e)),
    };
    let snap = ctx.flow.snapshot();
    let me = |e: Option<&str>| e.is_some_and(|e| e.trim().eq_ignore_ascii_case(v.email.trim()));
    let owner = deal
        .properties
        .get("hubspot_owner_id")
        .and_then(Option::as_deref)
        .and_then(|id| snap.owner_emails.get(id));
    let mut allowed = v.admin || me(owner.map(String::as_str));
    if !allowed {
        for t in snap
            .tasks
            .iter()
            .filter(|t| super::build::is_deal(t) && t.object_id == deal_id)
            .filter(|t| !ctx.flow.is_hidden(t))
        {
            if access::is_owner(state, &ctx.flow, t, v).await {
                allowed = true;
                break;
            }
        }
    }
    if !allowed {
        allowed = access::consultant_of(state, deal_id, &v.email).await;
    }
    let delivery = (deal.properties.get("pipeline").and_then(Option::as_deref))
        .is_some_and(crate::flow::cancel::is_delivery);
    let mut only = None;
    if !allowed {
        let audit = state.audit.as_ref();
        let mut kinds: Vec<&'static str> = vec![];
        if ctx.flow.has_role_now(audit, RETURNED_ROLE, &v.email).await {
            kinds.push(records::ORDER_RETURNED);
        }
        if delivery {
            // キャンセルの流れに関わる役割の人は、その流れの記録を見られる (D286)
            let mut part = !kinds.is_empty();
            for role in ["マネージャー", "事業部長", "経理"] {
                part = part || ctx.flow.has_role_now(audit, role, &v.email).await;
            }
            if part {
                kinds.extend(
                    (records::kinds().iter().map(|k| k.kind))
                        .filter(|k| records::is_cancel_kind(k)),
                );
            }
        }
        if kinds.is_empty() {
            return Err(owner_only());
        }
        only = Some(kinds);
    }
    if !sub_id.is_empty() {
        let linked = client
            .batch_association_ids_complete("deals", "0-420", &[deal_id.to_string()])
            .await
            .map_err(|e| unreadable(&e))?;
        if !linked
            .get(deal_id)
            .is_some_and(|l| l.iter().any(|x| x == sub_id))
        {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "invalid",
                "この求人は、この取引に結び付いていません。何も変わっていません",
            ));
        }
    }
    let name = deal.properties.get("dealname").cloned().flatten();
    Ok(MayRecord {
        deal_name: name.unwrap_or_default(),
        delivery,
        only,
    })
}

fn deal_unreadable(e: &HubSpotError) -> Response {
    tracing::warn!(
        error_kind = e.error_kind(),
        "flow: 記録の前の確認で HubSpot を読めませんでした"
    );
    err(
        StatusCode::SERVICE_UNAVAILABLE,
        "hubspot_unavailable",
        "HubSpot で取引を確かめられませんでした。何も変わっていません。少し待ってからやり直してください",
    )
}

/// 入金の確かめの行 ([`PAYMENT_ROW`]) の担当か管理者か
async fn sees_payments(state: &Arc<AppState>, ctx: &Ctx, v: &Viewer) -> bool {
    if v.admin {
        return true;
    }
    for t in &ctx.flow.snapshot().tasks {
        if t.junction == PAYMENT_ROW && access::is_owner(state, &ctx.flow, t, v).await {
            return true;
        }
    }
    false
}

/// 入金の印を入れてよいか。行は取引に付かないので、入金の確かめの行 ([`PAYMENT_ROW`]) の担当と管理者だけ
/// (取引の担当 (営業) は入れられない。D179・D185)。取引は計上のパイプラインのものだけ
#[allow(clippy::result_large_err)]
async fn may_mark_payment(
    state: &Arc<AppState>,
    ctx: &Ctx,
    v: &Viewer,
    deal_ids: &[String],
) -> Result<(), Response> {
    if !sees_payments(state, ctx, v).await {
        return Err(owner_only());
    }
    let Some(client) = state.crm_hubspot() else {
        return Err(deal_unreadable(&HubSpotError::NotConfigured));
    };
    let found = client.batch_read("deals", deal_ids, &["pipeline"]).await;
    let found = found.map_err(|e| deal_unreadable(&e))?;
    let booked: std::collections::HashSet<&str> = (found.iter())
        .filter(|d| {
            let pipeline = d.properties.get("pipeline").and_then(Option::as_deref);
            pipeline == Some(crate::flow::order::source::PIPELINE)
        })
        .map(|d| d.id.as_str())
        .collect();
    if deal_ids.iter().all(|id| booked.contains(id.as_str())) {
        return Ok(());
    }
    Err(err(
        StatusCode::BAD_REQUEST,
        "invalid",
        "計上の取引ではないものがあるので、入金の印を入れられません。何も変わっていません",
    ))
}

/// 1 回にまとめて入れられる入金の印の数 (仮)
const MAX_MARKS: usize = 200;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PaymentMarksBody {
    marks: Vec<records::PaymentMark>,
}

/// 入金の印をまとめて入れる・取り消す (D188)。見ていた値と違う請求には書かず、番号を返す
async fn put_payment_marks(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    request: axum::extract::Request,
) -> Response {
    if let Err(r) = csrf(&request) {
        return r;
    }
    let v = match who(&session, &state, &ctx, false).await {
        Ok(w) => w,
        Err(r) => return r,
    };
    let PaymentMarksBody { marks } = match read_json(request).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let invalid = |m: &str| err(StatusCode::BAD_REQUEST, "invalid", m);
    let ids: Vec<String> = marks.iter().map(|m| m.deal_id.clone()).collect();
    let unique: std::collections::HashSet<&String> = ids.iter().collect();
    if ids.is_empty() || ids.len() > MAX_MARKS || unique.len() != ids.len() {
        return invalid(&format!(
            "まとめて入れられるのは、別々の請求 {MAX_MARKS} 件までです。何も変わっていません"
        ));
    }
    for m in &marks {
        if let Err(SaveError::Invalid(m)) =
            records::validate(&m.deal_id, records::PAYMENT_CHECK, "", &m.value)
        {
            return invalid(&m);
        }
    }
    let unavailable = || {
        err(
            StatusCode::SERVICE_UNAVAILABLE,
            "save_failed",
            "印を残せたか確かめられませんでした。一覧を開き直して、今の印を確かめてください",
        )
    };
    if let Err(r) = may_mark_payment(&state, &ctx, &v, &ids).await {
        return r;
    }
    let Some(audit) = state.audit.clone() else {
        return unavailable();
    };
    let who = records::Who::of(&session, &v.email).await;
    let saved = match records::save_payment_marks(&audit, marks, &who).await {
        Ok(s) => s,
        Err(SaveError::Invalid(m)) => return invalid(&m),
        Err(_) => return unavailable(),
    };
    let tasks = ctx.flow.snapshot().tasks;
    let touched = (tasks.iter())
        .filter(|t| t.junction == PAYMENT_ROW || saved.contains(&t.object_id))
        .map(|t| &t.key);
    ctx.drafts.forget(touched).await;
    let changed = ids.into_iter().filter(|id| !saved.contains(id)).collect();
    ok(super::FlowPaymentMarksSaved { saved, changed })
}

async fn get_records(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Path(deal_id): Path<String>,
) -> Response {
    let v = match who(&session, &state, &ctx, false).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !records::is_id(&deal_id) {
        return err(
            StatusCode::BAD_REQUEST,
            "invalid",
            "取引の番号が正しくありません",
        );
    }
    let may = match may_record(&state, &ctx, &v, &deal_id, "").await {
        Ok(m) => m,
        Err(r) => return r,
    };
    let body = match state.audit.as_ref() {
        Some(a) => {
            deal_records::load(
                a,
                state.crm_hubspot().as_deref(),
                &deal_id,
                may.deal_name,
                Utc::now(),
                |r| ctx.flow.is_previous_contract(r),
            )
            .await
        }
        None => Err("audit".into()),
    };
    match body {
        Ok(mut b) => {
            if !may.delivery {
                b.kinds.retain(|k| !records::is_cancel_kind(&k.kind));
            }
            ok(match may.only {
                Some(kinds) => b.only(|k| kinds.contains(&k)),
                None => b,
            })
        }
        Err(_) => err(
            StatusCode::SERVICE_UNAVAILABLE,
            "records_unavailable",
            "記録を読めませんでした。記録が無いとは限りません。少し待ってから開き直してください",
        ),
    }
}

/// 初回 MTG の日時を変えたとき、記録済みの予定日も同じ日に合わせる (予定日がまだ無ければ何もしない)。
///
/// 続けて別の人が日時を直していたら何もしない (先の人の分が後から動いて、予定日を戻さないように)
pub(crate) async fn sync_first_mtg_date(
    audit: &AuditDb,
    deal_id: &str,
    at: &str,
    who: &records::Who,
    previous: impl Fn(&records::FlowRecordValue) -> bool,
) -> Result<(), SaveError> {
    let at = at.trim();
    let Some(day) = records::date_time(at).map(|t| t.format("%Y-%m-%d").to_string()) else {
        return Ok(());
    };
    // 予定日が同時に変わったら、日時から読み直す
    for _ in 0..3 {
        let now = records::of_deal(audit, deal_id)
            .await
            .map_err(SaveError::Unavailable)?;
        // 前の契約で入れた予定日は直さない (直すと、今の契約の案内を送った印になってしまう。D171)
        let value = |kind: &str| {
            (now.iter().filter(|r| !previous(r)))
                .find(|r| r.kind == kind)
                .map(|r| &r.value)
        };
        if value(records::FIRST_MTG_AT).is_none_or(|v| v != at) {
            return Ok(());
        }
        let old = match value(records::FIRST_MTG_DATE) {
            Some(old) if *old != day => old,
            _ => return Ok(()),
        };
        let kind = records::FIRST_MTG_DATE;
        match records::save(audit, deal_id, kind, "", &day, Some(old), who).await {
            Err(SaveError::Conflict) => {}
            r => return r,
        }
    }
    Err(SaveError::Conflict)
}

async fn put_record(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Path((deal_id, kind)): Path<(String, String)>,
    request: axum::extract::Request,
) -> Response {
    if let Err(r) = csrf(&request) {
        return r;
    }
    let v = match who(&session, &state, &ctx, false).await {
        Ok(w) => w,
        Err(r) => return r,
    };
    let body: RecordBody = match read_json(request).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let unavailable = || {
        err(
            StatusCode::SERVICE_UNAVAILABLE,
            "save_failed",
            "記録を残せませんでした。何も変わっていません",
        )
    };
    let record_changed = || {
        err(
            StatusCode::CONFLICT,
            "record_changed",
            "見ていた後で、ほかの人がこの記録を変えています。今の値を確かめてからもう一度入れてください。この記録は変わっていません",
        )
    };
    let Some(audit) = state.audit.clone() else {
        return unavailable();
    };
    if let Err(SaveError::Invalid(m)) =
        records::validate(&deal_id, &kind, &body.sub_id, &body.value)
    {
        return err(StatusCode::BAD_REQUEST, "invalid", &m);
    }
    let allowed = if kind == records::PAYMENT_CHECK {
        may_mark_payment(&state, &ctx, &v, std::slice::from_ref(&deal_id)).await
    } else {
        let r = may_record(&state, &ctx, &v, &deal_id, &body.sub_id).await;
        let cancel = records::is_cancel_kind(&kind);
        match r {
            Err(r) => Err(r),
            Ok(m) if m.only.as_ref().is_some_and(|k| !k.contains(&kind.as_str())) => {
                Err(owner_only())
            }
            Ok(m) if cancel && !m.delivery => Err(err(
                StatusCode::BAD_REQUEST,
                "invalid",
                "キャンセルの相談は、納品管理の案件にだけ入れられます。何も変わっていません",
            )),
            // 役割だけで見られる人は、相談そのものは入れられない
            Ok(m) if kind == records::CANCEL_REQUEST && m.only.is_some() => Err(owner_only()),
            Ok(_)
                if cancel
                    && !may_write_cancel(
                        &state,
                        &ctx,
                        &v,
                        &deal_id,
                        &kind,
                        body.value.trim().is_empty(),
                    )
                    .await =>
            {
                Err(err(
                    StatusCode::FORBIDDEN,
                    "role_only",
                    "この記録は、決まった担当（承認は CS マネージャーか事業部長、合意書と計上は業務管理部、返金は経理、閉じないことはコンサル担当かマネージャー）と管理者だけが入れられます。何も変わっていません",
                ))
            }
            Ok(_) => Ok(()),
        }
    };
    if let Err(r) = allowed {
        return r;
    }
    let who = records::Who::of(&session, &v.email).await;
    // 前の契約で入れた記録は画面に出していないので、残っていても入れ直せるようにする
    let previous = match records::of_deal(&audit, &deal_id).await {
        Ok(own) => {
            if let Some(m) = crate::flow::cancel::refuse(&own, &kind, body.value.trim()) {
                return err(StatusCode::CONFLICT, "record_changed", m);
            }
            // 相談を取り消すときは、付いている承認・日付も一緒に取り消す (入れ直した相談に、前の承認を効かせない)。
            // 途中で失敗しても承認だけが残らないよう、先に取り消す
            if kind == records::CANCEL_REQUEST && body.value.trim().is_empty() {
                let now = own.iter().find(|r| r.kind == kind).map_or("", |r| &r.value);
                if body.base.as_deref().is_some_and(|b| b.trim() != now) {
                    return record_changed();
                }
                for r in (own.iter()).filter(|r| r.kind != kind && records::is_cancel_kind(&r.kind))
                {
                    let base = Some(r.value.as_str());
                    match records::save(&audit, &deal_id, &r.kind, "", "", base, &who).await {
                        Ok(()) => {}
                        Err(SaveError::Conflict) => return record_changed(),
                        Err(_) => return unavailable(),
                    }
                }
            }
            // 相談が直されて効かなくなった承認・日付も、同じ値で入れ直せるようにする (D286)
            (own.iter())
                .find(|r| r.kind == kind && r.sub_id == body.sub_id)
                .filter(|r| {
                    ctx.flow.is_previous_contract(r) || crate::flow::cancel::is_stale(&own, r)
                })
                .map(|r| r.at.clone())
        }
        Err(_) => return unavailable(),
    };
    let saved = records::save_over(
        &audit,
        &deal_id,
        &kind,
        &body.sub_id,
        &body.value,
        body.base.as_deref(),
        &who,
        previous.as_deref(),
    )
    .await;
    match saved {
        Ok(()) => {
            // 掲載前の確認が OK になった求人の転載案を裏で用意する (A30。スイッチが auto のときだけ)
            if kind == records::PREPUBLISH_OK && !body.value.trim().is_empty() {
                super::listing_status::prepare_transfer(&state, &body.sub_id, &v.email);
                // 練習の取引なら、HRハッカーの練習の店舗に入れる CSV も作る (練習の枠の門を通る。既定は切)
                crate::flow::practice::hrhacker::prepare_on_ok(
                    &state,
                    &deal_id,
                    &body.sub_id,
                    &v.email,
                );
            }
            let synced = if kind == records::FIRST_MTG_AT {
                sync_first_mtg_date(&audit, &deal_id, &body.value, &who, |r| {
                    ctx.flow.is_previous_contract(r)
                })
                .await
            } else {
                Ok(())
            };
            // この取引の「やること」の下書きは、次に開いたときに作り直す
            let tasks = ctx.flow.snapshot().tasks;
            ctx.drafts
                .forget(
                    tasks
                        .iter()
                        .filter(|t| {
                            t.object_id == deal_id
                                || kind == records::PAYMENT_CHECK && t.junction == PAYMENT_ROW
                        })
                        .map(|t| &t.key),
                )
                .await;
            if synced.is_err() {
                return err(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "date_not_synced",
                    "日時は入りましたが、予定日を同じ日に直せませんでした。予定日の記録を確かめてください",
                );
            }
            let notice = if kind == records::CANCEL_BOOKING && !body.value.trim().is_empty() {
                booking_notice(&state, &audit, &deal_id).await
            } else {
                None
            };
            ok(json!({ "ok": true, "notice": notice }))
        }
        Err(SaveError::Conflict) => record_changed(),
        Err(SaveError::Invalid(m)) => err(StatusCode::BAD_REQUEST, "invalid", &m),
        Err(SaveError::Unavailable(_)) => unavailable(),
    }
}

// ---------------------------------------------------------------------------
// 設定
// ---------------------------------------------------------------------------

/// 部品が出している設定の全部 (同じキーは 1 つにまとめる)
fn specs() -> BTreeMap<&'static str, &'static SettingSpec> {
    let mut out = BTreeMap::from([
        (DRAFT_CACHE_MINUTES.key, &DRAFT_CACHE_MINUTES),
        (PREBUILD_CALLS.key, &PREBUILD_CALLS),
    ]);
    for s in all().iter().flat_map(|d| d.settings()) {
        out.entry(s.key).or_insert(s);
    }
    out
}

async fn get_settings(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
) -> Response {
    if let Err(r) = who(&session, &state, &ctx, true).await {
        return r;
    }
    let stored = ctx.drafts.stored(state.audit.as_ref()).await;
    let list: Vec<Value> = specs()
        .values()
        .map(|s| {
            json!({
                "key": s.key,
                "label": s.label,
                "value": settings::effective(s, stored.get(s.key)),
                "default": (s.default)(),
                "stored": stored.contains_key(s.key),
            })
        })
        .collect();
    ok(json!({ "settings": list }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingBody {
    value: Value,
}

async fn put_setting(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Path(key): Path<String>,
    request: axum::extract::Request,
) -> Response {
    if let Err(r) = csrf(&request) {
        return r;
    }
    let by = match who(&session, &state, &ctx, true).await {
        Ok(w) => w.email,
        Err(r) => return r,
    };
    let body: SettingBody = match read_json(request).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let Some(spec) = specs().get(key.as_str()).copied() else {
        return err(
            StatusCode::NOT_FOUND,
            "not_found",
            "その設定はありません。何も保存されていません",
        );
    };
    if let Err(m) = (spec.check)(&body.value) {
        return err(StatusCode::BAD_REQUEST, "invalid", &m);
    }
    let saved = match state.audit.clone() {
        Some(a) => settings::save(&a, spec, &body.value, &by).await,
        None => Err("audit".into()),
    };
    if saved.is_err() {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "save_failed",
            "保存できませんでした。何も変わっていません",
        );
    }
    // 次に読むときに保存した値を使う。覚えている下書きも作り直す
    ctx.drafts.settings_changed().await;
    ok(json!({ "ok": true }))
}
