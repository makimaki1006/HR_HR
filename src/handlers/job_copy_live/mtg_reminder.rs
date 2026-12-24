//! MTG の前の知らせの画面 `/app/mtg-reminder` の API（読むだけ。送らない）。
//!
//! `GET /api/mtg-reminder?owner=me|all|<担当者ID>&days=7`。数え方は `listings::tools::mtg_reminder`。
//! 見られるのは案件管理の認可を通ったテスターだけ（`auth::consulting_testers`）。
use super::listings::tools::{
    mtg_reminder::{self, ReminderAnswer, ReminderQuery, ReminderStatus},
    ToolError,
};
use super::*;
use ts_rs::TS;

const TIMEOUT: Duration = Duration::from_secs(110);

/// TS の型を書き出す（`app_api` のテストから呼ぶ）。
#[cfg(test)]
pub(crate) fn export_ts(cfg: &ts_rs::Config) {
    ReminderAnswer::export_all(cfg).expect("ReminderAnswer");
    ReminderQuery::export_all(cfg).expect("ReminderQuery");
}

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new().route("/api/mtg-reminder", get(read))
}

async fn read(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Query(query): Query<ReminderQuery>,
) -> Result<impl IntoResponse, ReadError> {
    let email = authorized_user(&state, &access, &session).await?;
    crate::auth::consulting_testers::require(&session, &state).await?;
    if let Some(id) = query
        .owner
        .as_deref()
        .filter(|v| !["me", "all"].contains(v))
    {
        valid_id(id)?;
    }
    let service = listings::service(&access)?;
    let started = Instant::now();
    let result = tokio::time::timeout(TIMEOUT, mtg_reminder::run(service, &query, &email))
        .await
        .map_err(|_| ReadError(StatusCode::GATEWAY_TIMEOUT, "reminder_timeout"))?;
    let body = match result {
        Ok(body) => body,
        Err(ToolError::Preparing) => ReminderAnswer {
            status: ReminderStatus::Preparing,
            notes: vec!["取引の一覧を準備しています。数分かかることがあります。".into()],
            ..Default::default()
        },
        Err(ToolError::Cannot(reason)) => ReminderAnswer {
            status: ReminderStatus::Cannot,
            notes: vec![reason],
            ..Default::default()
        },
        Err(ToolError::Read(error)) => return Err(error),
    };
    tracing::info!(
        elapsed_ms = started.elapsed().as_millis() as u64,
        cards = body.cards.len(),
        "mtg reminder answered"
    );
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(body)))
}
