//! D151: 人が集めた Indeed の一覧の口 (下調べの画面の中から使う)。どれもテスターと管理者だけで、
//! 取引の記録を入れられる人 ([`may_record`] と同じ) だけが使える。書き込みは CSRF を確かめる。
//!
//! - `GET /api/flow/indeed/{deal_id}`: この取引に出る調べものと、人が選ぶ一覧
//! - `POST /api/flow/indeed/{deal_id}/import`: CSV のファイルか表の貼り付け (`{ text, file_name }`)
//! - `POST /api/flow/indeed/{deal_id}/assign`: 人が選ぶ一覧の調べものを、この取引に付ける (`{ set_key }`)
//! - `POST /api/flow/indeed/{deal_id}/detach`: この取引から外す (人が付けたものは一覧に戻し、貼り付けた表は消し、
//!   会社の番号で出ているものは「この取引に出さない」印を残す。入れ直しても戻らない)
//! - `POST /api/flow/indeed/{deal_id}/restore`: 外した印を消して、また出す
//!
//! スイッチ `FLOW_MEETING_PREP_INDEED` が `button` でなければ、GET は `enabled: false` と空だけを返し
//! (画面の欄を隠すため)、書く口は 403 で断る。どちらも HubSpot も監査 DB も読まない。HubSpot には書かない。

use super::*;
use crate::flow::indeed::{self, AssignOutcome, Importer, IndeedDealResponse};

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/flow/indeed/{deal_id}", routing::get(get_indeed))
        .route("/api/flow/indeed/{deal_id}/import", routing::post(import))
        .route("/api/flow/indeed/{deal_id}/assign", routing::post(assign))
        .route("/api/flow/indeed/{deal_id}/detach", routing::post(detach))
        .route("/api/flow/indeed/{deal_id}/restore", routing::post(restore))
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

/// 書けたかどうか分からないときの文 (画面の待ちが切れたときも同じ文を出す)
pub(crate) const UNKNOWN: &str = "入ったか確かめられません。開き直して確かめてください。CSV の分は、もう一度入れても二重になりません（貼り付けた表だけは二重になることがあります）";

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
        indeed::for_deal_with_hidden(&audit, &deal_id, &ids),
        indeed::pending(&audit)
    );
    match (sets, pending) {
        (Ok((sets, hidden)), Ok((pending, pending_more))) => {
            // 職種×地域は付けた後も一覧に残るので、この取引に出ているものは一覧から除く
            let pending = pending
                .into_iter()
                .filter(|p| !sets.iter().chain(hidden.iter()).any(|s| s.key == p.key))
                .collect();
            ok(IndeedDealResponse {
                enabled: true,
                sets,
                hidden,
                pending,
                pending_more,
            })
        }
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
            tracing::warn!("flow: Indeed の一覧を置けませんでした: {}", e.0);
            if e.surely_not_written() {
                // 1 つの文で書き、その文が断られたので、何も入っていない
                unavailable()
            } else {
                // 送れなかった・返事が無いときは、書けたかどうか分からない
                err(StatusCode::SERVICE_UNAVAILABLE, "indeed_unknown", UNKNOWN)
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Assign,
    Detach,
    Restore,
}

async fn change(
    state: Arc<AppState>,
    ctx: Arc<Ctx>,
    session: Session,
    deal_id: String,
    request: axum::extract::Request,
    op: Op,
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
    let done = match op {
        Op::Assign => indeed::assign(&audit, &body.set_key, &deal_id, &who).await,
        Op::Detach => {
            // 会社の番号で出ているかを確かめるため、取引の会社を読む
            let (ids, _) = match deal_companies(&state, &deal_id, false).await {
                Ok(c) => c,
                Err(r) => return r,
            };
            indeed::remove_from_deal(&audit, &body.set_key, &deal_id, &ids, &who).await
        }
        Op::Restore => indeed::restore(&audit, &body.set_key, &deal_id, &who).await,
    };
    match done {
        Ok(AssignOutcome::Done) => {
            forget(&ctx, &deal_id).await;
            ok(json!({ "ok": true }))
        }
        Ok(AssignOutcome::Gone) => err(
            StatusCode::CONFLICT,
            "indeed_changed",
            match op {
                Op::Assign => "この調べものは、もうほかの取引に付いています。開き直してください。何も変わっていません",
                Op::Detach => "この調べものは、もうこの取引に出ていません。開き直してください。何も変わっていません",
                Op::Restore => "この調べものは、もう戻っています。開き直してください。何も変わっていません",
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
    change(state, ctx, session, deal_id, request, Op::Assign).await
}

async fn detach(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Path(deal_id): Path<String>,
    request: axum::extract::Request,
) -> Response {
    change(state, ctx, session, deal_id, request, Op::Detach).await
}

async fn restore(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Path(deal_id): Path<String>,
    request: axum::extract::Request,
) -> Response {
    change(state, ctx, session, deal_id, request, Op::Restore).await
}
