//! D151: 人が集めた Indeed の一覧の口 (下調べの画面の中から使う)。どれもテスターと管理者だけで、
//! 取引の記録を入れられる人 ([`may_record`] と同じ) だけが使える。書き込みは CSRF を確かめる。
//!
//! - `GET /api/flow/indeed/{deal_id}`: この取引に出る調べものと、人が選ぶ一覧
//! - `POST /api/flow/indeed/{deal_id}/import`: CSV のファイルか表の貼り付け (`{ text, file_name }`)
//! - `POST /api/flow/indeed/{deal_id}/assign`・`/detach`: 人が選ぶ一覧の調べものを付ける・外す (`{ set_key }`)
//!
//! スイッチ `FLOW_MEETING_PREP_INDEED` が `button` でなければ、GET は `enabled: false` だけを返し、
//! ほかは 403 で断る (HubSpot も監査 DB も読まない)。HubSpot には書かない。

use super::*;
use crate::flow::indeed::{self, AssignOutcome, Importer, IndeedDealResponse};

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/flow/indeed/{deal_id}", routing::get(get_indeed))
        .route("/api/flow/indeed/{deal_id}/import", routing::post(import))
        .route("/api/flow/indeed/{deal_id}/assign", routing::post(assign))
        .route("/api/flow/indeed/{deal_id}/detach", routing::post(detach))
}

fn enabled() -> bool {
    indeed::SWITCH.mode() == FlowSwitchMode::Button
}

fn off() -> Response {
    err(
        StatusCode::FORBIDDEN,
        "indeed_off",
        "Indeed の一覧を入れる機能は、いまは止まっています",
    )
}

fn bad_id() -> Response {
    err(
        StatusCode::BAD_REQUEST,
        "invalid",
        "取引の番号が正しくありません",
    )
}

fn unavailable() -> Response {
    err(
        StatusCode::SERVICE_UNAVAILABLE,
        "indeed_unavailable",
        "Indeed の一覧を読み書きできませんでした。何も変わっていません。少し待ってからやり直してください",
    )
}

/// 取引の会社の番号と名前 (HubSpot を読むだけ)。名前は表の貼り付けで「相手の会社の求人」を見分けるときだけ読む。
async fn deal_companies(
    state: &Arc<AppState>,
    deal_id: &str,
    names: bool,
) -> Result<(Vec<String>, Vec<String>), Response> {
    let Some(client) = state.crm_hubspot() else {
        return Err(unavailable());
    };
    let failed = |e: HubSpotError| {
        tracing::warn!(
            error_kind = e.error_kind(),
            "flow: Indeed の一覧の前に取引の会社を読めませんでした"
        );
        unavailable()
    };
    let ids = client
        .batch_association_ids_complete("deals", "companies", &[deal_id.to_string()])
        .await
        .map_err(failed)?
        .remove(deal_id)
        .unwrap_or_default();
    let mut ids: Vec<String> = ids;
    ids.sort();
    ids.dedup();
    let mut found = Vec::new();
    if names && !ids.is_empty() {
        let recs = client
            .batch_read("companies", &ids, &["name"])
            .await
            .map_err(failed)?;
        found = recs
            .iter()
            .filter_map(|r| r.properties.get("name").cloned().flatten())
            .filter(|n| !n.trim().is_empty())
            .collect();
    }
    Ok((ids, found))
}

async fn importer(session: &Session, v: &Viewer) -> Importer {
    let w = records::Who::of(session, &v.email).await;
    Importer {
        email: w.email,
        account_id: w.account_id,
        session_id: w.session_id,
    }
}

/// この取引の下書きは、次に開いたときに作り直す
async fn forget(ctx: &Ctx, deal_id: &str) {
    let tasks = ctx.flow.snapshot().tasks;
    ctx.drafts
        .forget(
            tasks
                .iter()
                .filter(|t| t.object_id == deal_id)
                .map(|t| &t.key),
        )
        .await;
}

async fn get_indeed(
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
        return bad_id();
    }
    if !enabled() {
        return ok(IndeedDealResponse::default());
    }
    if let Err(r) = may_record(&state, &ctx, &v, &deal_id, "").await {
        return r;
    }
    let Some(audit) = state.audit.clone() else {
        return unavailable();
    };
    let (ids, _) = match deal_companies(&state, &deal_id, false).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let (sets, pending) = tokio::join!(
        indeed::for_deal(&audit, &deal_id, &ids),
        indeed::pending(&audit)
    );
    match (sets, pending) {
        (Ok(sets), Ok(pending)) => ok(IndeedDealResponse {
            enabled: true,
            sets,
            pending,
        }),
        _ => unavailable(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportBody {
    text: String,
    #[serde(default)]
    file_name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetBody {
    set_key: String,
}

async fn import(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Path(deal_id): Path<String>,
    request: axum::extract::Request,
) -> Response {
    if let Err(r) = csrf(&request) {
        return r;
    }
    let v = match who(&session, &state, &ctx, false).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !enabled() {
        return off();
    }
    if !records::is_id(&deal_id) {
        return bad_id();
    }
    let Ok(bytes) =
        axum::body::to_bytes(request.into_body(), indeed::MAX_TEXT_BYTES + 64 * 1024).await
    else {
        return err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            &indeed::IndeedParseError::TooBig.message(),
        );
    };
    let Ok(body) = serde_json::from_slice::<ImportBody>(&bytes) else {
        return err(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "送った内容を読めません",
        );
    };
    if let Err(r) = may_record(&state, &ctx, &v, &deal_id, "").await {
        return r;
    }
    let Some(audit) = state.audit.clone() else {
        return unavailable();
    };
    let (ids, names) = match deal_companies(&state, &deal_id, true).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let parsed = match tokio::task::spawn_blocking(move || indeed::parse(&body.text, &names)).await
    {
        Ok(Ok(p)) => (p, body.file_name),
        Ok(Err(e)) => return err(StatusCode::BAD_REQUEST, "invalid", &e.message()),
        Err(_) => return unavailable(),
    };
    let who = importer(&session, &v).await;
    match indeed::store(&audit, parsed.0, &deal_id, &ids, &parsed.1, &who).await {
        Ok(res) => {
            forget(&ctx, &deal_id).await;
            ok(res)
        }
        Err(e) => {
            tracing::warn!("flow: Indeed の一覧を置けませんでした: {e}");
            unavailable()
        }
    }
}

async fn change(
    state: Arc<AppState>,
    ctx: Arc<Ctx>,
    session: Session,
    deal_id: String,
    request: axum::extract::Request,
    attach: bool,
) -> Response {
    if let Err(r) = csrf(&request) {
        return r;
    }
    let v = match who(&session, &state, &ctx, false).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !enabled() {
        return off();
    }
    if !records::is_id(&deal_id) {
        return bad_id();
    }
    let body: SetBody = match read_json(request).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    if let Err(r) = may_record(&state, &ctx, &v, &deal_id, "").await {
        return r;
    }
    let Some(audit) = state.audit.clone() else {
        return unavailable();
    };
    let who = importer(&session, &v).await;
    let done = if attach {
        indeed::assign(&audit, &body.set_key, &deal_id, &who).await
    } else {
        // 人が選んで付けたものは一覧に戻し、貼り付けた表は消す
        match indeed::detach(&audit, &body.set_key, &deal_id, &who).await {
            Ok(AssignOutcome::Gone) => {
                indeed::remove_table(&audit, &body.set_key, &deal_id, &who).await
            }
            r => r,
        }
    };
    match done {
        Ok(AssignOutcome::Done) => {
            forget(&ctx, &deal_id).await;
            ok(json!({ "ok": true }))
        }
        Ok(AssignOutcome::Gone) => err(
            StatusCode::CONFLICT,
            "indeed_changed",
            if attach {
                "この調べものは、もうほかの取引に付いています。開き直してください。何も変わっていません"
            } else {
                "この調べものは外せません（会社の番号で付いているか、もう外れています）。何も変わっていません"
            },
        ),
        Err(e) => {
            tracing::warn!("flow: Indeed の一覧を付け替えられませんでした: {e}");
            unavailable()
        }
    }
}

async fn assign(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Path(deal_id): Path<String>,
    request: axum::extract::Request,
) -> Response {
    change(state, ctx, session, deal_id, request, true).await
}

async fn detach(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Path(deal_id): Path<String>,
    request: axum::extract::Request,
) -> Response {
    change(state, ctx, session, deal_id, request, false).await
}
