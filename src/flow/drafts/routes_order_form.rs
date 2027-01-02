//! 人が選んだ申込書の PDF を読む口 (`POST /api/flow/order-form/{deal_id}/read`、本文は PDF)。
//!
//! 読んだ値を返すだけで、PDF も値もどこにも残さない。残すのは、人が画面で直して確かめた値を
//! `PUT /api/flow/records/{deal_id}/order_form` に入れたときだけ。
//! 使えるのは、取引の記録を入れられる人 ([`may_record`]) だけ。

use super::*;
use crate::flow::order::form_record::{FlowOrderFormRead, MAX_PDF_BYTES};
use crate::flow::order::read_form::{read_form_pdf, FormLabels};
use crate::flow::order::settings::FORM;

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new().route("/api/flow/order-form/{deal_id}/read", routing::post(read))
}

async fn read(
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
    let invalid = |m: &str| err(StatusCode::BAD_REQUEST, "invalid", m);
    if !records::is_id(&deal_id) {
        return invalid("取引の番号が正しくありません");
    }
    match may_record(&state, &ctx, &v, &deal_id, "").await {
        Ok(m) if m.only.is_some() => return owner_only(),
        Ok(_) => {}
        Err(r) => return r,
    }
    let Ok(pdf) = axum::body::to_bytes(request.into_body(), MAX_PDF_BYTES).await else {
        return err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            "PDF が大きすぎます（10MB まで）",
        );
    };
    if !pdf.starts_with(b"%PDF-") {
        return invalid("PDF のファイルを選んでください");
    }
    let stored = ctx.drafts.stored(state.audit.as_ref()).await;
    let labels: FormLabels =
        serde_json::from_value(settings::effective(&FORM, stored.get(FORM.key)))
            .unwrap_or_default();
    match tokio::task::spawn_blocking(move || read_form_pdf(&pdf, &labels)).await {
        Ok(Ok(form)) => ok(FlowOrderFormRead::of(form)),
        _ => invalid("この PDF から文字を読めませんでした。値を手で入れてください"),
    }
}
