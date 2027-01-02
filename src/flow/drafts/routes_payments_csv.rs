//! 口座の明細の CSV を照らす口 (`POST /api/flow/payments/check`、本文は CSV)。
//!
//! 使えるのは、入金の確かめの行 ([`PAYMENT_ROW`]) の担当と管理者だけ。CSV も結果も残さず、HubSpot は読むだけ。

use super::*;
use crate::flow::drafts::{payments, payments_csv};
use crate::flow::order::deposits_csv::{self, MAX_CSV_BYTES};
use crate::flow::order::payments::MatchSettings;
use crate::flow::order::settings::MATCH;
use crate::flow::receivables;

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new().route("/api/flow/payments/check", routing::post(check))
}

async fn check(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    request: axum::extract::Request,
) -> Response {
    if let Err(r) = csrf(&request) {
        return r;
    }
    let v = match who(&session, &state, &ctx, false).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !sees_payments(&state, &ctx, &v).await {
        return owner_only();
    }
    let invalid = |m: &str| err(StatusCode::BAD_REQUEST, "invalid", m);
    let Ok(csv) = axum::body::to_bytes(request.into_body(), MAX_CSV_BYTES).await else {
        return err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            "CSV が大きすぎます（5MB まで）。期間を分けて選んでください",
        );
    };
    let statement = match tokio::task::spawn_blocking(move || deposits_csv::read(&csv)).await {
        Ok(Ok(s)) => s,
        Ok(Err(m)) => return invalid(&m),
        Err(_) => return invalid("CSV を読めませんでした"),
    };
    let Some((from, _)) = statement.range else {
        return invalid("日付を読める行が 1 行もありません");
    };
    let Some(client) = state.crm_hubspot() else {
        return bills_unreadable(&HubSpotError::NotConfigured);
    };
    // 検索が続くので、画面の操作を先に通す
    let client = client.background();
    let today = Utc::now()
        .with_timezone(&crate::flow::detect::jst())
        .date_naive();
    let stages = match receivables::stages(&client).await {
        Ok(Some(s)) => s,
        Ok(None) => return bills_unreadable(&HubSpotError::NotFound),
        Err(e) => return bills_unreadable(&e),
    };
    let (bills, cut) = match payments_csv::bills(&client, &stages, from, today).await {
        Ok(b) => b,
        Err(e) => return bills_unreadable(&e),
    };
    let stored = ctx.drafts.stored(state.audit.as_ref()).await;
    let matching: MatchSettings =
        serde_json::from_value(settings::effective(&MATCH, stored.get(MATCH.key)))
            .unwrap_or_default();
    let billing = crate::flow::order::settings::billing_now(state.audit.as_ref()).await;
    let cfg =
        crate::flow::worker::FlowState::effective(&ctx.flow.settings(state.audit.as_ref()).await);
    let (days, yearly) = cfg.holiday_set();
    let cal = crate::flow::detect::BusinessCalendar::new(days, yearly);
    let done = payments::match_alone(payments::MATCH_LIMIT, move |until| {
        payments_csv::check(
            &statement, &bills, cut, today, &cal, &billing, &matching, until,
        )
    });
    match done.await {
        Ok(body) => ok(body),
        Err(m) => err(StatusCode::SERVICE_UNAVAILABLE, "not_matched", m),
    }
}

fn bills_unreadable(e: &HubSpotError) -> Response {
    tracing::warn!(
        error_kind = e.error_kind(),
        "flow: 明細を照らす請求を HubSpot から読めませんでした"
    );
    err(
        StatusCode::SERVICE_UNAVAILABLE,
        "hubspot_unavailable",
        "HubSpot の債権管理を読めなかったので、照らせません。少し待ってからもう一度選んでください",
    )
}
