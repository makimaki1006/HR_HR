//! 下書きの API。どれもテスターと管理者だけ (設定は管理者だけ)。書き込みは CSRF を確かめる。
//!
//! - `GET /api/flow/tasks/{key}/draft?fresh=1`: 下書き (30 分覚えて共有する)
//! - `POST /api/flow/tasks/{key}/draft/act`: 覚えている下書きの「書く・送る」を、押した人の名前で一度だけ実行する
//! - `PUT /api/flow/records/{deal_id}/{kind}`: HR_HR 側の記録
//! - `GET /api/flow/draft-settings`・`PUT /api/flow/draft-settings/{key}`: 部品の設定
//!
//! ## 押したときの順番
//! 1. 覚えている下書きと、見ていた下書きが同じか (違えば何もしない)
//! 2. スイッチが `button` か。下書きに入っている値だけでなく、環境変数もここで読み直す
//! 3. 予約 ([`actions::once`])。前に実行していれば、その結果を返す
//! 4. HubSpot なら今の値を読み直し、下書きを作ったときと違えば書かない → CRM の書き込みの経路で書く
//! 5. 結果を残し、覚えている下書きを捨てる

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{routing, Extension, Json, Router};
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tower_sessions::Session;

use super::settings::{self, SettingSpec, DRAFT_CACHE_MINUTES};
use super::switch::FlowSwitchMode;
use super::*;
use crate::crm::rbac::{self, CrmAccess};
use crate::flow::actions::{self, ActionId};
use crate::flow::detect::jst;
use crate::flow::records::{self, SaveError};
use crate::flow::worker::FlowState;

/// 部品 1 つが下書きを作るのを待つ最長 (仮)
const BUILD_LIMIT: Duration = Duration::from_secs(40);
/// 作れなかった部品があるときに覚える時間 (仮)
const ERROR_TTL: Duration = Duration::from_secs(60);
/// 保存された設定を覚える時間
const SETTINGS_TTL: Duration = Duration::from_secs(60);
/// 覚える「やること」の数
const CACHE_MAX: usize = 500;
/// 押しても書けない項目。取引の担当は、CRM の書き込みの決まり (`STAGE_ONLY_WRITABLE`) と同じく書かない
const NEVER_WRITE: &[&str] = &["hubspot_owner_id", "pipeline"];

/// 取引を書く口 (本番は CRM の書き込みの経路。試験で差し替える)
pub(crate) type DealWriter = Arc<
    dyn Fn(Session, Arc<AppState>, String, Bytes) -> DraftFuture<'static, Response> + Send + Sync,
>;

/// 覚えている下書き (作った時刻・覚える時間・中身)
type Entry = Option<(Instant, Duration, FlowDraftResponse)>;

struct Ctx {
    access: CrmAccess,
    flow: Arc<FlowState>,
    writer: DealWriter,
    /// 「やること」ごとに 1 つ。鍵を持ったまま作るので、同時に開いても 1 回しか作らない
    cache: Mutex<HashMap<String, Arc<tokio::sync::Mutex<Entry>>>>,
    settings: tokio::sync::Mutex<Option<(Instant, Arc<BTreeMap<String, Value>>)>>,
}

pub fn router(access: CrmAccess) -> Router<Arc<AppState>> {
    router_with(
        access,
        FlowState::global(),
        Arc::new(|s, st, id, b| Box::pin(crate::crm::write::patch_deal_for_flow(s, st, id, b))),
    )
}

pub(crate) fn router_with(
    access: CrmAccess,
    flow: Arc<FlowState>,
    writer: DealWriter,
) -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/flow/tasks/{key}/draft", routing::get(get_draft))
        .route("/api/flow/tasks/{key}/draft/act", routing::post(act))
        .route(
            "/api/flow/records/{deal_id}/{kind}",
            routing::put(put_record),
        )
        .route("/api/flow/draft-settings", routing::get(get_settings))
        .route("/api/flow/draft-settings/{key}", routing::put(put_setting))
        .layer(Extension(Arc::new(Ctx {
            access,
            flow,
            writer,
            cache: Mutex::default(),
            settings: tokio::sync::Mutex::default(),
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

/// テスターか管理者。`admin_only` なら管理者だけ。返すのはメール
#[allow(clippy::result_large_err)]
async fn who(
    session: &Session,
    state: &Arc<AppState>,
    ctx: &Ctx,
    admin_only: bool,
) -> Result<String, Response> {
    let p = rbac::authorize(session, state, &ctx.access, None)
        .await
        .map_err(IntoResponse::into_response)?;
    let email = p.email.clone().unwrap_or_default();
    let admin = p.role.is_some_and(|r| r.is_admin());
    if admin || (!admin_only && state.config.consulting_testers.contains(&email)) {
        return Ok(email);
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
        .find(|t| t.key == key && !ctx.flow.is_done(key))
        .ok_or_else(|| {
            err(
                StatusCode::NOT_FOUND,
                "not_found",
                "そのやることは今の一覧にありません。状態が進んで消えた可能性があります",
            )
        })
}

// ---------------------------------------------------------------------------
// 下書きを作る
// ---------------------------------------------------------------------------

impl Ctx {
    fn slot(&self, key: &str) -> Arc<tokio::sync::Mutex<Entry>> {
        let mut g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if g.len() >= CACHE_MAX && !g.contains_key(key) {
            // 使っていないものだけ捨てる (作っている途中のものは残す)
            g.retain(|_, v| Arc::strong_count(v) > 1);
        }
        g.entry(key.to_string()).or_default().clone()
    }

    /// 管理者が保存した設定 (60 秒覚える)。読めなければ前の値、それも無ければ既定
    async fn stored(&self, audit: Option<&AuditDb>) -> Arc<BTreeMap<String, Value>> {
        let mut g = self.settings.lock().await;
        if let Some((_, v)) = g.as_ref().filter(|(at, _)| at.elapsed() < SETTINGS_TTL) {
            return v.clone();
        }
        let loaded = match audit {
            Some(a) => settings::load(a).await.ok(),
            None => None,
        };
        match loaded {
            Some(v) => {
                let v = Arc::new(v);
                *g = Some((Instant::now(), v.clone()));
                v
            }
            None => g.as_ref().map(|(_, v)| v.clone()).unwrap_or_default(),
        }
    }

    async fn draft_ctx(&self, state: &Arc<AppState>, task: &FlowTask) -> DraftCtx {
        let audit = state.audit.clone();
        let now = Utc::now();
        let (mut done, mut own) = (vec![], vec![]);
        if let Some(a) = &audit {
            match actions::load(a, &task.key, now).await {
                Ok(v) => done = v,
                Err(_) => tracing::warn!("flow: 押した動きの記録を読めませんでした"),
            }
            if task.object_type == crate::flow::FlowObjectType::Deal && !task.object_id.is_empty() {
                match records::of_deal(a, &task.object_id).await {
                    Ok(v) => own = v,
                    Err(_) => tracing::warn!("flow: HR_HR 側の記録を読めませんでした"),
                }
            }
        }
        DraftCtx {
            state: state.clone(),
            hubspot: state.crm_hubspot(),
            stored_settings: self.stored(audit.as_ref()).await,
            audit,
            now: now.with_timezone(&jst()),
            actions: done,
            records: own,
            unread: false,
        }
    }

    async fn build(&self, state: &Arc<AppState>, task: &FlowTask) -> (Duration, FlowDraftResponse) {
        let dc = self.draft_ctx(state, task).await;
        let built_at = dc.now.to_rfc3339_opts(SecondsFormat::Millis, false);
        let groups = futures::future::join_all(for_junction(&task.junction).map(|d| {
            let (dc, built_at) = (&dc, &built_at);
            async move {
                let mut g = FlowDraftGroup {
                    drafter: d.id().into(),
                    label: d.label().into(),
                    actions: dc
                        .actions
                        .iter()
                        .filter(|a| a.drafter == d.id())
                        .cloned()
                        .collect(),
                    ..Default::default()
                };
                match tokio::time::timeout(BUILD_LIMIT, d.build(task, dc)).await {
                    Ok(Ok(mut drafts)) => {
                        for x in &mut drafts {
                            x.built_at = built_at.clone();
                        }
                        g.drafts = drafts;
                    }
                    Ok(Err(DraftError(m))) => g.error = Some(m),
                    Err(_) => {
                        g.error = Some(
                            "時間内に作れませんでした。少し待ってから作り直してください".into(),
                        )
                    }
                }
                g
            }
        }))
        .await;
        let ttl = if groups.iter().any(|g| g.error.is_some()) {
            ERROR_TTL
        } else {
            let m = dc.setting(&DRAFT_CACHE_MINUTES).as_u64().unwrap_or(30);
            Duration::from_secs(m * 60)
        };
        (
            ttl,
            FlowDraftResponse {
                key: task.key.clone(),
                built_at,
                groups,
                records: dc.records,
                problems: vec![],
                viewer_is_owner: true,
                viewer_can_settle: false,
            },
        )
    }
}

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
    if let Err(r) = who(&session, &state, &ctx, false).await {
        return r;
    }
    let task = match task_of(&ctx, &key) {
        Ok(t) => t,
        Err(r) => return r,
    };
    let slot = ctx.slot(&key);
    let mut entry = slot.lock().await;
    if q.fresh.as_deref() != Some("1") {
        if let Some((_, _, body)) = entry.as_ref().filter(|(at, ttl, _)| at.elapsed() < *ttl) {
            return ok(body);
        }
    }
    let (ttl, body) = ctx.build(&state, &task).await;
    *entry = Some((Instant::now(), ttl, body.clone()));
    ok(body)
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
        if w.property == "dealstage" && w.pipeline_id.is_none() {
            return Err("移す先のパイプラインが分かりません");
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
    let by = match who(&session, &state, &ctx, false).await {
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
    let slot = ctx.slot(&key);
    let shown = slot.lock().await.as_ref().and_then(|(_, _, b)| {
        let g = b.groups.iter().find(|g| g.drafter == req.drafter)?;
        let d = g.drafts.iter().find(|d| d.id == req.draft_id)?;
        (d.built_at == req.built_at).then(|| d.clone())
    });
    let Some(draft) = shown else {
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
                None => err(
                    StatusCode::CONFLICT,
                    "draft_changed",
                    "見ていた下書きは作り直されています。今の下書きを確かめてから押してください。何も変わっていません",
                ),
            },
            Err(_) => err(
                StatusCode::SERVICE_UNAVAILABLE,
                "audit_unavailable",
                "いまは押した記録を読めません。何も変わっていません",
            ),
        };
    };
    let task = match task_of(&ctx, &key) {
        Ok(t) => t,
        Err(r) => return r,
    };
    // 下書きの中の値と環境変数の両方が、いま「人が押す」になっているときだけ
    let open = draft.switch.as_ref().is_some_and(|s| {
        s.mode == FlowSwitchMode::Button
            && std::env::var(&s.name).is_ok_and(|v| v.trim() == "button")
    });
    if !open {
        return err(
            StatusCode::FORBIDDEN,
            "switch_off",
            "いまは見るだけの設定です。何も変わっていません",
        );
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
            let writer = ctx.writer.clone();
            actions::once_with_op(&audit, &id, &by, move |op| {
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
            let dc = ctx.draft_ctx(&state, &task).await;
            actions::once(&audit, &id, &by, move || async move {
                d.send(&task, &draft, &item, &dc).await
            })
            .await
        }
        _ => return bad("この下書きに押すものはありません"),
    };
    *slot.lock().await = None;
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
            body["stage"] = json!({ "pipeline_id": w.pipeline_id, "stage_id": w.to });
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

// ---------------------------------------------------------------------------
// 記録
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordBody {
    value: String,
    #[serde(default)]
    sub_id: String,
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
    let email = match who(&session, &state, &ctx, false).await {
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
    let Some(audit) = state.audit.clone() else {
        return unavailable();
    };
    let who = records::Who::of(&session, &email).await;
    match records::save(&audit, &deal_id, &kind, &body.sub_id, &body.value, &who).await {
        Ok(()) => {
            // この取引の「やること」の下書きは、次に開いたときに作り直す
            let slots: Vec<_> = {
                let g = ctx.cache.lock().unwrap_or_else(|e| e.into_inner());
                ctx.flow
                    .snapshot()
                    .tasks
                    .iter()
                    .filter(|t| t.object_id == deal_id)
                    .filter_map(|t| g.get(&t.key).cloned())
                    .collect()
            };
            for s in slots {
                *s.lock().await = None;
            }
            ok(json!({ "ok": true }))
        }
        Err(SaveError::Invalid(m)) => err(StatusCode::BAD_REQUEST, "invalid", &m),
        Err(SaveError::Unavailable(_)) => unavailable(),
    }
}

// ---------------------------------------------------------------------------
// 設定
// ---------------------------------------------------------------------------

/// 部品が出している設定の全部 (同じキーは 1 つにまとめる)
fn specs() -> BTreeMap<&'static str, &'static SettingSpec> {
    let mut out = BTreeMap::from([(DRAFT_CACHE_MINUTES.key, &DRAFT_CACHE_MINUTES)]);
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
    let stored = ctx.stored(state.audit.as_ref()).await;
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
        Ok(w) => w,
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
    *ctx.settings.lock().await = None;
    ctx.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
    ok(json!({ "ok": true }))
}
