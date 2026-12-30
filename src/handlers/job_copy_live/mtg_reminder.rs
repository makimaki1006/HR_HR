//! MTG の前の知らせの画面 `/app/mtg-reminder` の API（読むだけ。送らない）。
//!
//! `GET /api/mtg-reminder?owner=me|all|<担当者ID（,で複数）>&days=7`。数え方は `listings::tools::mtg_reminder`。
//! 見られるのは案件管理の認可を通ったテスターだけ（`auth::consulting_testers`）。
use super::listings::tools::{
    mtg_reminder::{self, ReminderAnswer, ReminderQuery, ReminderStatus},
    ToolError,
};
use super::*;
#[cfg(test)]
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
        super::owner_todo::valid_ids(id)?;
    }
    let service = listings::service(&access)?;
    let started = Instant::now();
    let result = tokio::time::timeout(TIMEOUT, mtg_reminder::run(service, &query, &email))
        .await
        .map_err(|_| ReadError(StatusCode::GATEWAY_TIMEOUT, "reminder_timeout"))?;
    let mut body = match result {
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
    // メールの件名は、その案件の担当と管理者だけに出す（コンサルKPI の案件の詳細・過去の連絡と同じ判定）。
    // 決められないとき（担当の情報をまだ読めていない）も出さない。
    for card in &mut body.cards {
        if !super::deal_access::deal_access_with(&state, Some(service), &card.deal_id, &email)
            .await
            .is_full()
        {
            mtg_reminder::hide_mail_subjects(card);
        }
    }
    tracing::info!(
        elapsed_ms = started.elapsed().as_millis() as u64,
        cards = body.cards.len(),
        "mtg reminder answered"
    );
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(body)))
}
