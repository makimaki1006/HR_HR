//! 明示操作だけが書く。HubSpotが正本、監査DBには再送・冪等性の台帳のみ置く。
use super::{authorized_user, Access, JobReadService, ReadError};
use crate::{
    audit::AuditDb,
    crm::{pending, record_lock, write::WriteRateLimiter},
    job_gen::drafts::{
        self, DraftSnapshot, ManualDraftRequest, ReviewDraftRequest, ReviewEvent, SaveDraftRequest,
    },
    AppState,
};
use axum::{
    extract::{DefaultBodyLimit, Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Extension, Json, Router,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, OnceLock},
    time::Duration,
};
use tower_sessions::Session;

fn wake_worker() -> &'static tokio::sync::Notify {
    static WAKE: OnceLock<tokio::sync::Notify> = OnceLock::new();
    WAKE.get_or_init(tokio::sync::Notify::new)
}

#[derive(Clone)]
pub(super) struct Writes {
    enabled: bool,
    allowlist: BTreeSet<String>,
    limiter: Arc<WriteRateLimiter>,
}
impl Writes {
    pub(super) fn from_env() -> Self {
        Self {
            enabled: std::env::var("JOB_COPY_DRAFT_WRITES_ENABLED").is_ok_and(|v| v == "true"),
            allowlist: std::env::var("JOB_COPY_DRAFT_WRITE_ALLOWLIST")
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                .map(str::to_owned)
                .collect(),
            limiter: Arc::new(WriteRateLimiter::new(200)),
        }
    }
    pub(super) fn allows(&self, id: &str) -> bool {
        self.enabled || self.allowlist.contains(id)
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Operation {
    id: String,
    actor: String,
    listing: String,
    fingerprint: String,
    base: String,
    snapshot: DraftSnapshot,
    status: String,
    attempts: i64,
    code: String,
    /// `/app/fix-from-mtg` から入れた手直しの操作か（確認状態の変更などは false）。古い行には無いので false。
    #[serde(default)]
    from_mtg: bool,
}
fn err(status: StatusCode, code: &'static str) -> ReadError {
    ReadError(status, code)
}
fn unavailable() -> ReadError {
    err(StatusCode::SERVICE_UNAVAILABLE, "draft_queue_unavailable")
}
fn operation_body(op: &Operation) -> drafts::DraftOperationResponse {
    drafts::DraftOperationResponse {
        status: match op.status.as_str() {
            "saved" => drafts::DraftOperationStatus::Saved,
            "failed" => drafts::DraftOperationStatus::Failed,
            _ => drafts::DraftOperationStatus::Pending,
        },
        code: op.code.clone(),
        operation_id: op.id.clone(),
        // 作った人は返さない（`/app/fix-from-mtg` の確かめる画面だけに出す）。revision は保存した中身から作る。
        draft: (op.status == "saved").then(|| op.snapshot.clone().without_author()),
        revision: (op.status == "saved")
            .then(|| drafts::revision(&op.snapshot.properties().expect("validated snapshot"))),
    }
}
fn operation_response(op: &Operation) -> Response {
    let status = match op.status.as_str() {
        "saved" => StatusCode::OK,
        "failed" => StatusCode::CONFLICT,
        _ => StatusCode::ACCEPTED,
    };
    let body = operation_body(op);
    (
        status,
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(body),
    )
        .into_response()
}
async fn find(audit: &AuditDb, id: String) -> Result<Option<Operation>, ReadError> {
    pending::blocking(audit, move |db| {
        let rows = db.query(
            "SELECT payload FROM job_copy_draft_operations WHERE operation_id=?1",
            &[&id],
        )?;
        rows.first()
            .map(|row| {
                serde_json::from_str::<Operation>(row["payload"].as_str().ok_or("invalid payload")?)
                    .map_err(|_| "invalid payload".to_owned())
            })
            .transpose()
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(|_| unavailable())
}
async fn persist(audit: &AuditDb, op: &Operation, insert: bool) -> Result<(), ReadError> {
    let op = op.clone();
    let payload = serde_json::to_string(&op).map_err(|_| unavailable())?;
    pending::blocking(audit,move |db| {
        let now = pending::now_iso();
        let next = pending::iso(Utc::now() + if op.status == "in_progress" { chrono::Duration::seconds(600) } else { pending::backoff_after(op.attempts) });
        if insert {
            let count = db.query("SELECT COUNT(*) AS n FROM job_copy_draft_operations WHERE status IN ('pending','in_progress')", &[])?;
            if count.first().and_then(|r|r["n"].as_i64()).unwrap_or(50_000) >= 50_000 { return Err("queue full".into()); }
            db.execute("INSERT INTO job_copy_draft_operations(operation_id,operator_email,listing_id,payload,status,next_retry_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7)", &[&op.id,&op.actor,&op.listing,&payload,&op.status,&next,&now])
        } else { db.execute("UPDATE job_copy_draft_operations SET payload=?1,status=?2,next_retry_at=?3,updated_at=?4 WHERE operation_id=?5", &[&payload,&op.status,&next,&now,&op.id]) }
    }).await.map_err(|_|unavailable())?.map_err(|_|unavailable())
}
pub(super) async fn current(
    service: &JobReadService,
    id: &str,
) -> Result<BTreeMap<String, Option<String>>, crate::hubspot::HubSpotError> {
    let mut properties = drafts::PROPERTIES.to_vec();
    properties.extend([
        "hs_name",
        "id_hrhakkaa",
        "id_shop_hrhakkaa",
        "hrh_kyuujinhyou_gazou",
        "baitai_genjoukyou_hrhakkaa",
        "id_airwork",
        "airwork_account_login_id",
        "hrh_kyuujinhyou_honbun",
        "shigotonaiyou",
    ]);
    Ok(service
        .hubspot()
        .get_listing_fresh(id, &properties)
        .await?
        .properties)
}
pub(super) fn known_listing(properties: &BTreeMap<String, Option<String>>) -> bool {
    let has = |p: &str| {
        properties
            .get(p)
            .and_then(|v| v.as_deref())
            .is_some_and(|v| !v.trim().is_empty())
    };
    (has("id_hrhakkaa") && !has("id_airwork"))
        || (!has("id_hrhakkaa") && has("id_airwork") && has("airwork_account_login_id"))
}
async fn disabled(state: &AppState, actor: &str) -> Result<bool, ReadError> {
    let actor = actor.to_owned();
    pending::blocking(state.audit.as_ref().ok_or_else(unavailable)?, move |db| {
        crate::audit::dao::is_email_disabled(db, &actor)
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(|_| unavailable())
}
async fn process(
    state: &AppState,
    access: &Access,
    writes: &Writes,
    op: &mut Operation,
) -> Result<(), ReadError> {
    let audit = state.audit.as_ref().ok_or_else(unavailable)?;
    op.attempts += 1;
    let allowed = crate::auth::validate_email_domain(&op.actor, &state.config.allowed_domains)
        && writes.allows(&op.listing)
        && !disabled(state, &op.actor).await?;
    let result = if !allowed {
        Err((false, "draft_forbidden"))
    } else {
        let service = access.service.as_ref().ok_or_else(unavailable)?;
        match current(service, &op.listing).await {
            Ok(properties) if !known_listing(&properties) => Err((false, "listing_media_unknown")),
            Ok(properties) => {
                let desired = op
                    .snapshot
                    .properties()
                    .map_err(|c| err(StatusCode::BAD_REQUEST, c))?;
                if drafts::revision(&properties) == drafts::revision(&desired) {
                    Ok(())
                } else if drafts::revision(&properties) != op.base
                    || op.snapshot.manual_edit.as_ref().is_some_and(|edit| {
                        super::manual_edit::published(&properties)
                            .is_none_or(|body| drafts::hash(body) != edit.published_hash)
                    })
                {
                    Err((false, "draft_conflict"))
                } else {
                    service
                        .hubspot()
                        .patch_listing_draft(&op.listing, &desired)
                        .await
                        .map(|_| ())
                        .map_err(|e| (e.is_transient(), "draft_write_failed"))
                }
            }
            Err(e) => Err((e.is_transient(), "draft_read_failed")),
        }
    };
    // HubSpot was (or may have been) written for this listing: never serve the older read.
    if let Some(service) = &access.service {
        service.detail_cache.forget_listing(&op.listing);
    }
    match result {
        Ok(()) => {
            op.status = "saved".into();
            op.code.clear();
            if let Some(service) = &access.service {
                super::listings::update_draft_state(
                    service,
                    &op.listing,
                    op.snapshot.review_status,
                )
                .await;
            }
        }
        Err((transient, code)) => {
            op.status = if transient && op.attempts < 8 {
                "pending"
            } else {
                "failed"
            }
            .into();
            op.code = code.into();
        }
    }
    persist(audit, op, false).await?;
    wake_worker().notify_one();
    tracing::info!(status=%op.status, code=%op.code, "job_copy_draft_write");
    Ok(())
}
/// 裏の再送で 1 回送る。MTG の修正案から入れた手直しの操作（`from_mtg`）が、
/// 保存済み・入らなかったに決まったら、その結果を監査の記録に足す（最初の記録は反映待ち・結果が分からないのまま残る）。
async fn retry_once(state: &AppState, access: &Access, writes: &Writes, op: &mut Operation) {
    if process(state, access, writes, op).await.is_err() {
        return;
    }
    // MTG から入れた手直しの操作だけ。MTG から入れた下書きの確認状態の変更（採用・見送り）は記録しない。
    if !op.from_mtg || !matches!(op.status.as_str(), "saved" | "failed") {
        return;
    }
    let Some(audit) = state.audit.clone() else {
        return;
    };
    let (actor, listing) = (op.actor.clone(), op.listing.clone());
    let meta = json!({
        "by": op.actor,
        "status": op.status,
        "code": op.code,
        "operation_id": op.id,
        "after_retry": true,
    })
    .to_string();
    let _ = tokio::task::spawn_blocking(move || {
        match crate::audit::dao::find_account_by_email(audit.turso(), &actor) {
            Some(account) => {
                crate::audit::dao::insert_activity(
                    &audit,
                    &account.id,
                    "",
                    "fix_from_mtg_draft",
                    "listing",
                    &listing,
                    &meta,
                );
            }
            None => tracing::warn!("fix_from_mtg_draft: 再送の結果を記録するアカウントが無い"),
        }
    })
    .await;
}
async fn authenticate(
    state: &AppState,
    access: &Access,
    writes: &Writes,
    session: &Session,
    headers: &HeaderMap,
    id: &str,
) -> Result<String, ReadError> {
    let actor = authorized_user(state, access, session)
        .await?
        .to_lowercase();
    super::valid_id(id)?;
    if id.len() > 20 {
        return Err(err(StatusCode::BAD_REQUEST, "invalid_record_id"));
    }
    if headers
        .get("x-requested-with")
        .and_then(|v| v.to_str().ok())
        != Some("fetch")
    {
        return Err(err(StatusCode::FORBIDDEN, "csrf_required"));
    }
    if !writes.allows(id) {
        return Err(err(StatusCode::FORBIDDEN, "draft_writes_disabled"));
    }
    if !writes.limiter.allow(&actor) {
        return Err(err(StatusCode::TOO_MANY_REQUESTS, "draft_rate_limited"));
    }
    if disabled(state, &actor).await? {
        return Err(err(StatusCode::FORBIDDEN, "account_disabled"));
    }
    access
        .service
        .as_ref()
        .ok_or_else(|| err(StatusCode::SERVICE_UNAVAILABLE, "hubspot_not_configured"))?;
    Ok(actor)
}
async fn save(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    Extension(writes): Extension<Writes>,
    session: Session,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<SaveDraftRequest>,
) -> Result<Response, ReadError> {
    let actor = authenticate(&state, &access, &writes, &session, &headers, &id).await?;
    let snapshot = DraftSnapshot::from_request(&req, Utc::now())
        .map_err(|c| err(StatusCode::BAD_REQUEST, c))?;
    accept(
        &state,
        &access,
        &writes,
        actor,
        id,
        req.operation_id.clone(),
        req.base_revision.clone(),
        drafts::hash(&serde_json::to_string(&req).expect("request serializes")),
        Some(snapshot),
        None,
        None,
        None,
    )
    .await
}
async fn review(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    Extension(writes): Extension<Writes>,
    session: Session,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<ReviewDraftRequest>,
) -> Result<Response, ReadError> {
    let actor = authenticate(&state, &access, &writes, &session, &headers, &id).await?;
    if !drafts::valid_operation(&req.operation_id, &req.base_revision) {
        return Err(err(StatusCode::BAD_REQUEST, "draft_invalid_input"));
    }
    accept(
        &state,
        &access,
        &writes,
        actor,
        id,
        req.operation_id.clone(),
        req.base_revision.clone(),
        drafts::hash(&serde_json::to_string(&req).expect("request serializes")),
        None,
        Some(req),
        None,
        None,
    )
    .await
}
async fn manual_save(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    Extension(writes): Extension<Writes>,
    session: Session,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<ManualDraftRequest>,
) -> Result<Response, ReadError> {
    let actor = authenticate(&state, &access, &writes, &session, &headers, &id).await?;
    if !drafts::valid_operation(&req.operation_id, &req.base_revision) {
        return Err(err(StatusCode::BAD_REQUEST, "draft_invalid_input"));
    }
    accept(
        &state,
        &access,
        &writes,
        actor,
        id,
        req.operation_id.clone(),
        req.base_revision.clone(),
        drafts::hash(&serde_json::to_string(&req).expect("request serializes")),
        None,
        None,
        Some(req),
        None,
    )
    .await
}
#[allow(clippy::too_many_arguments)]
async fn accept(
    state: &AppState,
    access: &Access,
    writes: &Writes,
    actor: String,
    listing: String,
    id: String,
    base: String,
    fingerprint: String,
    snapshot: Option<DraftSnapshot>,
    review: Option<ReviewDraftRequest>,
    manual: Option<ManualDraftRequest>,
    stamp: Option<&ManualStamp>,
) -> Result<Response, ReadError> {
    accept_op(
        state,
        access,
        writes,
        actor,
        listing,
        id,
        base,
        fingerprint,
        snapshot,
        review,
        manual,
        stamp,
    )
    .await
    .map(|(op, _)| operation_response(&op))
}
#[allow(clippy::too_many_arguments)]
async fn accept_op(
    state: &AppState,
    access: &Access,
    writes: &Writes,
    actor: String,
    listing: String,
    id: String,
    base: String,
    fingerprint: String,
    snapshot: Option<DraftSnapshot>,
    review: Option<ReviewDraftRequest>,
    manual: Option<ManualDraftRequest>,
    stamp: Option<&ManualStamp>,
) -> Result<(Operation, bool), ReadError> {
    let _lock = record_lock::shared()
        .acquire(
            [
                record_lock::key("0-420", &listing),
                record_lock::key("job-copy-operation", &id),
            ],
            Duration::from_secs(10),
        )
        .await
        .map_err(|_| err(StatusCode::SERVICE_UNAVAILABLE, "record_busy"))?;
    let audit = state.audit.as_ref().ok_or_else(unavailable)?;
    if let Some(op) = find(audit, id.clone()).await? {
        if op.actor != actor || op.listing != listing || op.fingerprint != fingerprint {
            return Err(err(StatusCode::CONFLICT, "operation_id_conflict"));
        }
        // 同じ操作の 2 回目（受け付け済み）。新しく受け付けたものではない。
        return Ok((op, false));
    }
    let snapshot = if let Some(req) = manual {
        let service = access.service.as_ref().ok_or_else(unavailable)?;
        let properties = current(service, &listing)
            .await
            .map_err(super::client_error)?;
        if drafts::revision(&properties) != base {
            return Err(err(StatusCode::CONFLICT, "draft_conflict"));
        }
        let mut bases = Vec::new();
        if req.base_draft_id.is_some() {
            let data = service
                .request(
                    &format!("/crm/v3/objects/0-420/{listing}"),
                    &[
                        ("properties", drafts::FACTS.into()),
                        ("propertiesWithHistory", drafts::FACTS.into()),
                    ],
                    None,
                )
                .await?;
            bases = drafts::history(&data).0;
        }
        let base_draft = req
            .base_draft_id
            .as_ref()
            .map(|id| {
                bases
                    .iter()
                    .find(|s| &s.draft_id == id)
                    .ok_or_else(|| err(StatusCode::CONFLICT, "draft_not_found"))
            })
            .transpose()?;
        let mut made =
            super::manual_edit::snapshot(&req, &properties, base_draft).map_err(|c| {
                err(
                    if c == "draft_conflict" {
                        StatusCode::CONFLICT
                    } else {
                        StatusCode::BAD_REQUEST
                    },
                    c,
                )
            })?;
        if let (Some(stamp), Some(edit)) = (stamp, made.manual_edit.as_mut()) {
            edit.author = Some(actor.clone());
            edit.mtg_date = Some(stamp.mtg_date.clone());
            made.properties()
                .map_err(|c| err(StatusCode::BAD_REQUEST, c))?;
        }
        made
    } else {
        match snapshot {
            Some(s) => s,
            None => {
                let properties =
                    current(access.service.as_ref().ok_or_else(unavailable)?, &listing)
                        .await
                        .map_err(super::client_error)?;
                if drafts::revision(&properties) != base {
                    return Err(err(StatusCode::CONFLICT, "draft_conflict"));
                }
                let mut s: DraftSnapshot = serde_json::from_str(
                    properties
                        .get(drafts::FACTS)
                        .and_then(|v| v.as_deref())
                        .unwrap_or(""),
                )
                .map_err(|_| err(StatusCode::CONFLICT, "draft_not_found"))?;
                let req =
                    review.ok_or_else(|| err(StatusCode::BAD_REQUEST, "draft_invalid_input"))?;
                if !s.valid() || s.draft_id != req.draft_id {
                    return Err(err(StatusCode::CONFLICT, "draft_conflict"));
                }
                s.review_status = req.status;
                s.review_events
                    .get_or_insert_with(Vec::new)
                    .push(ReviewEvent {
                        actor: actor.clone(),
                        at: Utc::now().to_rfc3339(),
                        status: req.status,
                    });
                s.properties()
                    .map_err(|c| err(StatusCode::BAD_REQUEST, c))?;
                s
            }
        }
    };
    let mut op = Operation {
        id,
        actor,
        listing,
        fingerprint,
        base,
        snapshot,
        status: "in_progress".into(),
        attempts: 0,
        code: String::new(),
        from_mtg: stamp.is_some(),
    };
    persist(audit, &op, true).await?;
    process(state, access, writes, &mut op).await?;
    Ok((op, true))
}

/// `/app/fix-from-mtg` が下書きに入れるときに、手直しの記録に足す MTG の日付（作った人は保存する人）。
pub(super) struct ManualStamp {
    pub(super) mtg_date: String,
}
/// MTG の修正案から、手で直した案を既存の保存の道（台帳・今の案と掲載文の確かめ・1 回の書き込み・反映待ちの再送）で保存する。
/// 認可・CSRF・書き込みの設定・速さの上限・無効化の確かめは、手で直した案の保存と同じ。
#[allow(clippy::too_many_arguments)]
pub(super) async fn save_manual_stamped(
    state: &AppState,
    access: &Access,
    writes: &Writes,
    session: &Session,
    headers: &HeaderMap,
    id: &str,
    req: ManualDraftRequest,
    stamp: ManualStamp,
) -> Result<(drafts::DraftOperationResponse, bool), ReadError> {
    let actor = authenticate(state, access, writes, session, headers, id).await?;
    if !drafts::valid_operation(&req.operation_id, &req.base_revision) {
        return Err(err(StatusCode::BAD_REQUEST, "draft_invalid_input"));
    }
    let fingerprint = drafts::hash(
        &json!({"manual": &req, "mtg_date": &stamp.mtg_date, "from": "fix-from-mtg"}).to_string(),
    );
    let (op, fresh) = accept_op(
        state,
        access,
        writes,
        actor,
        id.to_owned(),
        req.operation_id.clone(),
        req.base_revision.clone(),
        fingerprint,
        None,
        None,
        Some(req),
        Some(&stamp),
    )
    .await?;
    Ok((operation_body(&op), fresh))
}
/// MTG の修正案から入れる操作で、同じ番号がもう受け付けられていれば、その結果を返す（2 回目は保存しない）。
/// 今の下書きと比べる前に呼ぶ（自分の 1 回目で下書きが変わっていても「ほかの人が保存した」にしないため）。
/// 別の人・別の求人・MTG から入れたのでない操作の番号なら 409 `operation_id_conflict`。
pub(super) async fn accepted_from_mtg(
    state: &AppState,
    actor: &str,
    listing: &str,
    id: &str,
) -> Result<Option<drafts::DraftOperationResponse>, ReadError> {
    let audit = state.audit.as_ref().ok_or_else(unavailable)?;
    let Some(op) = find(audit, id.to_owned()).await? else {
        return Ok(None);
    };
    if op.actor != actor.to_lowercase() || op.listing != listing || !op.from_mtg {
        return Err(err(StatusCode::CONFLICT, "operation_id_conflict"));
    }
    Ok(Some(operation_body(&op)))
}
async fn operation(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Response, ReadError> {
    let actor = authorized_user(&state, &access, &session)
        .await?
        .to_lowercase();
    let op = find(state.audit.as_ref().ok_or_else(unavailable)?, id)
        .await?
        .filter(|op| op.actor == actor)
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "draft_operation_not_found"))?;
    Ok(operation_response(&op))
}
pub(super) fn router(state: Option<&Arc<AppState>>, access: Access) -> Router<Arc<AppState>> {
    router_with(state, access, Writes::from_env())
}
/// `writes` は下書きの書き込みの設定（試験は環境変数を変えずに渡す）。
pub(super) fn router_with(
    state: Option<&Arc<AppState>>,
    access: Access,
    writes: Writes,
) -> Router<Arc<AppState>> {
    if let Some(state) = state.filter(|s| s.audit.is_some() && access.service.is_some()) {
        let state = Arc::downgrade(state);
        let access = access.clone();
        let writes = writes.clone();
        tokio::spawn(async move {
            let mut last_purge: Option<tokio::time::Instant> = None;
            let mut wait = Duration::ZERO;
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {},
                    _ = wake_worker().notified() => {},
                }
                let Some(state) = state.upgrade() else { break };
                let Some(audit) = state.audit.as_ref() else {
                    break;
                };
                if last_purge.is_none_or(|at| at.elapsed() >= Duration::from_secs(86_400)) {
                    let purged = pending::blocking(audit, |db| {
                        db.execute("DELETE FROM job_copy_draft_operations WHERE status IN ('saved','failed') AND updated_at < ?1", &[&pending::iso(Utc::now()-chrono::Duration::days(7))])
                    }).await;
                    if matches!(purged, Ok(Ok(()))) {
                        last_purge = Some(tokio::time::Instant::now());
                    }
                }
                let rows = pending::blocking(audit, |db| {
                    db.query("SELECT payload FROM job_copy_draft_operations WHERE status IN ('pending','in_progress') AND next_retry_at <= ?1 ORDER BY next_retry_at LIMIT 10", &[&pending::now_iso()])
                }).await;
                wait = Duration::from_secs(30);
                if let Ok(Ok(rows)) = rows {
                    if rows.is_empty() {
                        let active = pending::blocking(audit, |db| db.query("SELECT COUNT(*) AS n FROM job_copy_draft_operations WHERE status IN ('pending','in_progress')", &[])).await;
                        if matches!(active, Ok(Ok(ref entries)) if entries.first().and_then(|entry| entry["n"].as_i64()) == Some(0))
                        {
                            wait = Duration::from_secs(600);
                        }
                    }
                    for row in rows {
                        if let Some(mut op) = row
                            .get("payload")
                            .and_then(Value::as_str)
                            .and_then(|raw| serde_json::from_str::<Operation>(raw).ok())
                        {
                            if let Ok(_lock) = record_lock::shared()
                                .acquire(
                                    [
                                        record_lock::key("0-420", &op.listing),
                                        record_lock::key("job-copy-operation", &op.id),
                                    ],
                                    Duration::from_secs(10),
                                )
                                .await
                            {
                                let Ok(Some(current)) = find(audit, op.id.clone()).await else {
                                    continue;
                                };
                                if !matches!(current.status.as_str(), "pending" | "in_progress") {
                                    continue;
                                }
                                op = current;
                                retry_once(&state, &access, &writes, &mut op).await;
                            }
                        }
                    }
                }
            }
        });
    }
    Router::new()
        .route(
            "/api/job-copy/listings/{id}/draft",
            post(save).patch(review),
        )
        .route(
            "/api/job-copy/listings/{id}/manual-draft",
            post(manual_save),
        )
        .route("/api/job-copy/draft-operations/{id}", get(operation))
        .layer(DefaultBodyLimit::max(2 * 1024 * 1024))
        .layer(Extension(writes))
}

#[cfg(test)]
#[path = "drafts_fix_from_mtg_e2e.rs"]
mod fix_from_mtg_e2e;
#[cfg(test)]
mod tests {
    use super::*;
    use crate::job_gen::drafts::tests::request;
    use axum::{extract::State as MockState, routing::get};
    use std::sync::Mutex;
    #[derive(Default)]
    struct Remote {
        properties: BTreeMap<String, Option<String>>,
        patches: Vec<Value>,
        transient: bool,
        permanent: bool,
    }
    async fn read_remote(MockState(remote): MockState<Arc<Mutex<Remote>>>) -> Json<Value> {
        Json(json!({"id":"30","properties":remote.lock().unwrap().properties}))
    }
    async fn write_remote(
        MockState(remote): MockState<Arc<Mutex<Remote>>>,
        Json(payload): Json<Value>,
    ) -> Response {
        let mut remote = remote.lock().unwrap();
        remote.patches.push(payload.clone());
        if remote.permanent {
            return (StatusCode::BAD_REQUEST, Json(json!({"status":"error"}))).into_response();
        }
        if remote.transient {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"status":"error"})),
            )
                .into_response();
        }
        for (k, v) in payload["properties"].as_object().unwrap() {
            remote
                .properties
                .insert(k.clone(), v.as_str().map(str::to_owned));
        }
        Json(json!({"id":"30","properties":remote.properties})).into_response()
    }
    async fn setup() -> (Arc<AppState>, Access, Writes, Session, Arc<Mutex<Remote>>) {
        let remote = Arc::new(Mutex::new(Remote {
            properties: BTreeMap::from([
                ("id_hrhakkaa".into(), Some("synthetic-job".into())),
                (
                    "hrh_kyuujinhyou_honbun".into(),
                    Some("掲載本文は変えない".into()),
                ),
            ]),
            ..Default::default()
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route(
                "/crm/v3/objects/0-420/30",
                get(read_remote).patch(write_remote),
            )
            .with_state(remote.clone());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let (audit, _) = crate::audit::fake_turso::start_sqlite_audit().await;
        let mut state = super::super::integration_tests::moc_state();
        Arc::get_mut(&mut state).unwrap().audit = Some(audit);
        let access = Access {
            service: Some(Arc::new(JobReadService::for_test(base))),
            images: None,
            drive_listings: BTreeSet::new(),
            drive_config_error: None,
            snapshot_reader: None,
            snapshot_cache: Arc::new(tokio::sync::Mutex::new(None)),
            resolved_jobs: Arc::new(tokio::sync::Mutex::new(BTreeMap::new())),
            moc_drive: Ok(None),
            moc_path: None,
        };
        let session = Session::new(None, Arc::new(tower_sessions::MemoryStore::default()), None);
        session
            .insert(crate::auth::SESSION_USER_KEY, "writer@example.test")
            .await
            .unwrap();
        session
            .insert(
                crate::auth::SESSION_LOGIN_METHOD_KEY,
                crate::auth::LOGIN_METHOD_GOOGLE_OIDC,
            )
            .await
            .unwrap();
        let writes = Writes {
            enabled: true,
            allowlist: BTreeSet::new(),
            limiter: Arc::new(WriteRateLimiter::new(200)),
        };
        (state, access, writes, session, remote)
    }
    fn headers() -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("x-requested-with", "fetch".parse().unwrap());
        h
    }
    async fn save_fixture(
        state: Arc<AppState>,
        access: Access,
        writes: Writes,
        session: Session,
        req: SaveDraftRequest,
    ) -> Result<Response, ReadError> {
        save(
            State(state),
            Extension(access),
            Extension(writes),
            session,
            Path("30".into()),
            headers(),
            Json(req),
        )
        .await
    }
    /// MTG の修正案から入れる保存は、既存の道のまま、作った人と MTG の日付だけを足す。手で直した案の保存には足さない。
    #[tokio::test]
    async fn stamped_save_adds_author_and_meeting_date_only_through_the_same_path() {
        let (state, access, writes, session, remote) = setup().await;
        let original = "案件名：架空配送\n仕事内容：日用品を配送\n給与形態：月給";
        remote
            .lock()
            .unwrap()
            .properties
            .insert("hrh_kyuujinhyou_honbun".into(), Some(original.into()));
        let properties = remote.lock().unwrap().properties.clone();
        let mut req = ManualDraftRequest {
            operation_id: uuid::Uuid::new_v4().to_string(),
            base_revision: drafts::revision(&properties),
            base_body_hash: drafts::hash(original),
            base_draft_id: None,
            row: super::super::manual_edit::current_row(&properties).unwrap(),
            reason: "MTG（2026-12-01）で決まったことから直す: 仕事内容".into(),
        };
        req.row
            .insert("仕事内容".into(), "日用品と食品を配送".into());
        // 書き込みの設定が止まっていれば、何も書かない
        let mut off = writes.clone();
        off.enabled = false;
        let stamp = || ManualStamp {
            mtg_date: "2026-12-01".into(),
        };
        let e = save_manual_stamped(
            &state,
            &access,
            &off,
            &session,
            &headers(),
            "30",
            req.clone(),
            stamp(),
        )
        .await
        .unwrap_err();
        assert_eq!(e.1, "draft_writes_disabled");
        assert!(remote.lock().unwrap().patches.is_empty());
        let (r, fresh) = save_manual_stamped(
            &state,
            &access,
            &writes,
            &session,
            &headers(),
            "30",
            req.clone(),
            stamp(),
        )
        .await
        .unwrap();
        assert!(matches!(r.status, drafts::DraftOperationStatus::Saved));
        assert!(fresh);
        // 返す写しには作った人を入れない（保存した中身には入る）
        assert!(r
            .draft
            .as_ref()
            .unwrap()
            .manual_edit
            .as_ref()
            .unwrap()
            .author
            .is_none());
        // 同じ操作の 2 回目は、受け付け済みの結果を返す（新しく受け付けたものではない）
        let (again, fresh) = save_manual_stamped(
            &state,
            &access,
            &writes,
            &session,
            &headers(),
            "30",
            req.clone(),
            stamp(),
        )
        .await
        .unwrap();
        assert!(matches!(again.status, drafts::DraftOperationStatus::Saved));
        assert!(!fresh);
        assert_eq!(remote.lock().unwrap().patches.len(), 1);
        let saved: DraftSnapshot = serde_json::from_str(
            remote.lock().unwrap().properties[drafts::FACTS]
                .as_deref()
                .unwrap(),
        )
        .unwrap();
        let edit = saved.manual_edit.unwrap();
        assert_eq!(edit.author.as_deref(), Some("writer@example.test"));
        assert_eq!(edit.mtg_date.as_deref(), Some("2026-12-01"));
        assert_eq!(edit.reason, req.reason);
        assert_eq!(saved.row["仕事内容"], "日用品と食品を配送");
        // 掲載中の本文は変えない（下書きの 5 項目だけを書く）
        assert_eq!(
            remote.lock().unwrap().properties["hrh_kyuujinhyou_honbun"].as_deref(),
            Some(original)
        );
        let patch = remote.lock().unwrap().patches[0].clone();
        assert_eq!(patch["properties"].as_object().unwrap().len(), 5);
        // 読んだあとにほかの人が保存していれば、上書きせずに 409
        let mut late = req.clone();
        late.operation_id = uuid::Uuid::new_v4().to_string();
        let e = save_manual_stamped(
            &state,
            &access,
            &writes,
            &session,
            &headers(),
            "30",
            late,
            stamp(),
        )
        .await
        .unwrap_err();
        assert_eq!((e.0, e.1), (StatusCode::CONFLICT, "draft_conflict"));
        assert_eq!(remote.lock().unwrap().patches.len(), 1);
    }
    #[tokio::test]
    async fn manual_save_reason_authorization_values_and_durable_retry() {
        let (state, access, writes, session, remote) = setup().await;
        let original = "案件名：架空配送\n仕事内容：日用品を配送\n給与形態：月給\n基本給与 最小：250000\n基本給与 最大：280000";
        remote
            .lock()
            .unwrap()
            .properties
            .insert("id_hrhakkaa".into(), Some("secret-job".into()));
        remote
            .lock()
            .unwrap()
            .properties
            .insert("hrh_kyuujinhyou_honbun".into(), Some(original.into()));
        let properties = remote.lock().unwrap().properties.clone();
        let mut req = ManualDraftRequest {
            operation_id: uuid::Uuid::new_v4().to_string(),
            base_revision: drafts::revision(&properties),
            base_body_hash: drafts::hash(original),
            base_draft_id: None,
            row: super::super::manual_edit::current_row(&properties).unwrap(),
            reason: String::new(),
        };
        req.row.insert("基本給与 最小".into(), "270000".into());
        let call = |req, session, writes| {
            manual_save(
                State(state.clone()),
                Extension(access.clone()),
                Extension(writes),
                session,
                Path("30".into()),
                headers(),
                Json(req),
            )
        };
        assert_eq!(
            call(req.clone(), session.clone(), writes.clone())
                .await
                .unwrap_err()
                .1,
            "draft_reason_required"
        );
        assert!(remote.lock().unwrap().patches.is_empty());
        req.reason = "募集担当者に金額の変更を確認したため".into();
        let anonymous = Session::new(None, Arc::new(tower_sessions::MemoryStore::default()), None);
        assert_eq!(
            call(req.clone(), anonymous, writes.clone())
                .await
                .unwrap_err()
                .0,
            StatusCode::UNAUTHORIZED
        );
        let mut disabled = writes.clone();
        disabled.enabled = false;
        assert_eq!(
            call(req.clone(), session.clone(), disabled)
                .await
                .unwrap_err()
                .0,
            StatusCode::FORBIDDEN
        );
        assert!(remote.lock().unwrap().patches.is_empty());
        remote.lock().unwrap().transient = true;
        assert_eq!(
            call(req.clone(), session.clone(), writes.clone())
                .await
                .unwrap()
                .status(),
            StatusCode::ACCEPTED
        );
        let mut op = find(state.audit.as_ref().unwrap(), req.operation_id.clone())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(op.actor, "writer@example.test");
        remote.lock().unwrap().transient = false;
        process(&state, &access, &writes, &mut op).await.unwrap();
        assert_eq!(op.status, "saved");
        let saved: DraftSnapshot = serde_json::from_str(
            remote.lock().unwrap().properties[drafts::FACTS]
                .as_deref()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(saved.row["基本給与 最小"], "270000");
        assert_eq!(saved.row.len(), 84);
        assert_eq!(saved.row["求人id"], "secret-job");
        assert_eq!(saved.manual_edit.unwrap().reason, req.reason);
        assert_eq!(
            remote.lock().unwrap().properties["hrh_kyuujinhyou_honbun"].as_deref(),
            Some(original)
        );
        call(req.clone(), session, writes).await.unwrap();
        assert_eq!(
            remote.lock().unwrap().patches.len(),
            2,
            "応答を再確認しても余分に書かない"
        );
    }
    #[tokio::test]
    async fn save_payload_author_audit_idempotency_and_review_only_touch_draft() {
        let (state, access, writes, session, remote) = setup().await;
        // An older read of this listing (and of another) is in the shared detail cache.
        let cache = &access.service.as_ref().unwrap().detail_cache;
        cache.detail.put("30", Arc::new(json!({"old":true})));
        cache.detail.put("31", Arc::new(json!({"other":true})));
        let r = save_fixture(
            state.clone(),
            access.clone(),
            writes.clone(),
            session.clone(),
            request(),
        )
        .await
        .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert!(
            cache.detail.get("30").is_none(),
            "a saved draft drops the cached read of that listing"
        );
        assert!(cache.detail.get("31").is_some(), "other listings stay");
        let p = remote.lock().unwrap().patches[0]["properties"].clone();
        assert_eq!(p.as_object().unwrap().len(), 5);
        assert_eq!(p[drafts::STATUS], "pending");
        assert!(p[drafts::BODY]
            .as_str()
            .unwrap()
            .contains("基本給与 最小：270000"));
        let op = find(state.audit.as_ref().unwrap(), request().operation_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(op.actor, "writer@example.test");
        assert_eq!(op.status, "saved");
        assert_eq!(
            save_fixture(
                state.clone(),
                access.clone(),
                writes.clone(),
                session.clone(),
                request()
            )
            .await
            .unwrap()
            .status(),
            StatusCode::OK
        );
        assert_eq!(remote.lock().unwrap().patches.len(), 1);
        let revision = drafts::revision(&remote.lock().unwrap().properties);
        let req = ReviewDraftRequest {
            operation_id: uuid::Uuid::new_v4().to_string(),
            base_revision: revision,
            draft_id: op.snapshot.draft_id.clone(),
            status: crate::job_gen::drafts::DraftStatus::Adopted,
        };
        let r = review(
            State(state),
            Extension(access),
            Extension(writes),
            session,
            Path("30".into()),
            headers(),
            Json(req),
        )
        .await
        .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let remote = remote.lock().unwrap();
        assert_eq!(remote.patches.len(), 2);
        let saved: DraftSnapshot =
            serde_json::from_str(remote.properties[drafts::FACTS].as_deref().unwrap()).unwrap();
        let event = saved.review_events.unwrap().pop().unwrap();
        assert_eq!(event.actor, "writer@example.test");
        assert_eq!(event.status, drafts::DraftStatus::Adopted);
        assert!(chrono::DateTime::parse_from_rfc3339(&event.at).is_ok());
        assert_eq!(
            remote.properties[drafts::STATUS].as_deref(),
            Some("adopted")
        );
        assert_eq!(
            remote.properties["hrh_kyuujinhyou_honbun"].as_deref(),
            Some("掲載本文は変えない")
        );
        let stored: DraftSnapshot =
            serde_json::from_str(remote.properties[drafts::FACTS].as_ref().unwrap()).unwrap();
        assert_eq!(stored.draft_id, op.snapshot.draft_id);
        assert_eq!(stored.created_at, op.snapshot.created_at);
    }
    #[tokio::test]
    async fn anonymous_password_disallowed_disabled_write_gate_and_csrf_never_patch() {
        let (state, access, writes, session, remote) = setup().await;
        let anonymous = Session::new(None, Arc::new(tower_sessions::MemoryStore::default()), None);
        assert_eq!(
            save_fixture(
                state.clone(),
                access.clone(),
                writes.clone(),
                anonymous,
                request()
            )
            .await
            .unwrap_err()
            .0,
            StatusCode::UNAUTHORIZED
        );
        session
            .insert(crate::auth::SESSION_LOGIN_METHOD_KEY, "password")
            .await
            .unwrap();
        assert_eq!(
            save_fixture(
                state.clone(),
                access.clone(),
                writes.clone(),
                session.clone(),
                request()
            )
            .await
            .unwrap_err()
            .0,
            StatusCode::FORBIDDEN
        );
        session
            .insert(
                crate::auth::SESSION_LOGIN_METHOD_KEY,
                crate::auth::LOGIN_METHOD_GOOGLE_OIDC,
            )
            .await
            .unwrap();
        session
            .insert(crate::auth::SESSION_USER_KEY, "outsider@other.test")
            .await
            .unwrap();
        assert_eq!(
            save_fixture(
                state.clone(),
                access.clone(),
                writes.clone(),
                session.clone(),
                request()
            )
            .await
            .unwrap_err()
            .0,
            StatusCode::FORBIDDEN
        );
        session
            .insert(crate::auth::SESSION_USER_KEY, "writer@example.test")
            .await
            .unwrap();
        let mut off = writes.clone();
        off.enabled = false;
        assert_eq!(
            save_fixture(
                state.clone(),
                access.clone(),
                off,
                session.clone(),
                request()
            )
            .await
            .unwrap_err()
            .1,
            "draft_writes_disabled"
        );
        assert_eq!(
            save(
                State(state),
                Extension(access),
                Extension(writes),
                session,
                Path("30".into()),
                HeaderMap::new(),
                Json(request())
            )
            .await
            .unwrap_err()
            .1,
            "csrf_required"
        );
        assert!(remote.lock().unwrap().patches.is_empty());
    }
    #[tokio::test]
    async fn disabled_user_missing_audit_and_permanent_failure_never_retry() {
        let (state, access, writes, session, remote) = setup().await;
        pending::blocking(state.audit.as_ref().unwrap(), |db| db.execute("INSERT INTO accounts(id,email,display_name,role,first_seen_at,disabled_at) VALUES('disabled','writer@example.test','合成利用者','consultant','2026-10-10','2026-10-10')", &[])).await.unwrap().unwrap();
        assert_eq!(
            save_fixture(
                state.clone(),
                access.clone(),
                writes.clone(),
                session.clone(),
                request()
            )
            .await
            .unwrap_err()
            .1,
            "account_disabled"
        );
        assert!(remote.lock().unwrap().patches.is_empty());
        let (state, access, writes, session, remote) = setup().await;
        remote.lock().unwrap().permanent = true;
        let response = save_fixture(
            state.clone(),
            access.clone(),
            writes.clone(),
            session.clone(),
            request(),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let op = find(state.audit.as_ref().unwrap(), request().operation_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(op.status, "failed");
        assert_eq!(op.attempts, 1);
        let raw = axum::body::to_bytes(response.into_body(), 100_000)
            .await
            .unwrap();
        let result: drafts::DraftOperationResponse = serde_json::from_slice(&raw).unwrap();
        assert!(result.draft.is_none());
        assert!(result.revision.is_none());
        save_fixture(
            state.clone(),
            access.clone(),
            writes.clone(),
            session.clone(),
            request(),
        )
        .await
        .unwrap();
        assert_eq!(remote.lock().unwrap().patches.len(), 1);
        let no_audit = super::super::integration_tests::moc_state();
        assert_eq!(
            save_fixture(no_audit, access, writes, session, request())
                .await
                .unwrap_err()
                .1,
            "draft_queue_unavailable"
        );
        assert_eq!(remote.lock().unwrap().patches.len(), 1);
    }
    #[tokio::test]
    async fn retry_detects_a_newer_draft_instead_of_overwriting_it() {
        let (state, access, writes, session, remote) = setup().await;
        remote.lock().unwrap().transient = true;
        save_fixture(
            state.clone(),
            access.clone(),
            writes.clone(),
            session,
            request(),
        )
        .await
        .unwrap();
        let mut op = find(state.audit.as_ref().unwrap(), request().operation_id)
            .await
            .unwrap()
            .unwrap();
        remote
            .lock()
            .unwrap()
            .properties
            .insert(drafts::BODY.into(), Some("別の利用者が保存した案".into()));
        remote.lock().unwrap().transient = false;
        process(&state, &access, &writes, &mut op).await.unwrap();
        assert_eq!(op.status, "failed");
        assert_eq!(op.code, "draft_conflict");
        assert_eq!(remote.lock().unwrap().patches.len(), 1);
        assert_eq!(
            remote.lock().unwrap().properties[drafts::BODY].as_deref(),
            Some("別の利用者が保存した案")
        );
    }
    #[tokio::test]
    async fn conflicts_and_reused_operation_ids_do_not_overwrite() {
        let (state, access, writes, session, remote) = setup().await;
        save_fixture(
            state.clone(),
            access.clone(),
            writes.clone(),
            session.clone(),
            request(),
        )
        .await
        .unwrap();
        let mut changed = request();
        changed.row.insert("仕事内容".into(), "別の案".into());
        assert_eq!(
            save_fixture(
                state.clone(),
                access.clone(),
                writes.clone(),
                session.clone(),
                changed
            )
            .await
            .unwrap_err()
            .1,
            "operation_id_conflict"
        );
        let mut stale = request();
        stale.operation_id = uuid::Uuid::new_v4().to_string();
        let r = save_fixture(state, access, writes, session, stale)
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::CONFLICT);
        assert_eq!(remote.lock().unwrap().patches.len(), 1);
    }
    #[tokio::test]
    async fn temporary_failure_is_durable_then_rechecks_before_retry_and_lost_reply_is_idempotent()
    {
        let (state, access, writes, session, remote) = setup().await;
        remote.lock().unwrap().transient = true;
        let response = save_fixture(
            state.clone(),
            access.clone(),
            writes.clone(),
            session.clone(),
            request(),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let mut op = find(state.audit.as_ref().unwrap(), request().operation_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(op.status, "pending");
        assert_eq!(op.attempts, 1);
        remote.lock().unwrap().transient = false;
        process(&state, &access, &writes, &mut op).await.unwrap();
        assert_eq!(op.status, "saved");
        assert_eq!(remote.lock().unwrap().patches.len(), 2);
        op.status = "in_progress".into();
        persist(state.audit.as_ref().unwrap(), &op, false)
            .await
            .unwrap();
        process(&state, &access, &writes, &mut op).await.unwrap();
        assert_eq!(op.status, "saved");
        assert_eq!(
            remote.lock().unwrap().patches.len(),
            2,
            "送信成功後の応答喪失でも再PATCHしない"
        );
        let mut pending_op = op.clone();
        pending_op.base = drafts::revision(&remote.lock().unwrap().properties);
        pending_op.snapshot.draft_id = uuid::Uuid::new_v4().to_string();
        let mut off = writes;
        off.enabled = false;
        process(&state, &access, &off, &mut pending_op)
            .await
            .unwrap();
        assert_eq!(pending_op.code, "draft_forbidden");
        assert_eq!(remote.lock().unwrap().patches.len(), 2);
    }
}
