//! MTG の前の知らせの画面 `/app/mtg-reminder` の API（読むだけ。送らない）。
//!
//! `GET /api/mtg-reminder?owner=me|all|<担当者ID（,で複数）>&days=7`。数え方は `listings::tools::mtg_reminder`。
//! 見られるのは案件管理の認可を通ったテスターだけ（`auth::consulting_testers`）。
use super::listings::tools::{
    mtg_reminder::{self, DealCard, ReminderAnswer, ReminderQuery, ReminderStatus},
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

/// 見ている人に合わせて、カードの中身を外す。決められないとき（担当の情報をまだ読めていない）も外す。
/// - 決まったこと（約束の文・発言の引用・電話の要約）と、議事の「次回の予定」の原文: コンサル担当・取引の担当者・管理者だけ（D146）。
/// - メールの件名: コンサル担当・管理者だけ（コンサルKPI の案件の詳細・過去の連絡と同じ判定）。
async fn gate(state: &AppState, service: &JobReadService, email: &str, cards: &mut [DealCard]) {
    for card in cards {
        let id = card.deal_id.clone();
        if deal_access::deal_access_with(state, Some(service), &id, email)
            .await
            .is_full()
        {
            continue;
        }
        mtg_reminder::hide_mail_subjects(card);
        if !deal_access::is_deal_owner(service, &id, email).await {
            mtg_reminder::hide_promises(card);
        }
    }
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
    gate(&state, service, &email, &mut body.cards).await;
    tracing::info!(
        elapsed_ms = started.elapsed().as_millis() as u64,
        cards = body.cards.len(),
        "mtg reminder answered"
    );
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(body)))
}

#[cfg(test)]
mod tests {
    use super::super::owner_todo;
    use super::*;

    /// 決まったことの中身は、コンサル担当・取引の担当者・管理者だけ。ほかの人には件数だけ（人・取引は作り物）。
    #[tokio::test(flavor = "multi_thread")]
    async fn promises_are_returned_only_to_the_owners_and_admins() {
        let mut state = super::super::integration_tests::moc_state();
        std::sync::Arc::get_mut(&mut state)
            .unwrap()
            .config
            .admin_emails = vec!["admin@example.test".into()];
        let service = JobReadService::for_test("http://127.0.0.1:1".into());
        let seen = |email: &'static str| {
            let (state, service) = (state.clone(), service.clone());
            async move {
                let mut cards = vec![mtg_reminder::sample_card("100")];
                gate(&state, &service, email, &mut cards).await;
                let card = cards.remove(0);
                let json = serde_json::to_string(&card).unwrap();
                let texts = [
                    "架空の約束",
                    "架空の発言",
                    "架空の要約",
                    "架空の次の一手",
                    "架空の用件",
                ]
                .iter()
                .filter(|t| json.contains(**t))
                .count();
                // 原文を外した人には「議事から」とだけ出す。Zoom の予定と日付は、だれにも同じ。
                let sources = &card.upcoming[0].sources;
                assert_eq!(sources[0].detail, "Zoom の予定「架空の会議」");
                assert_eq!(card.upcoming[0].date, "2026-12-25");
                assert_eq!(sources[1].detail == "議事から", texts == 0, "{email}");
                let subject = json.contains("架空の件名");
                (texts, card.hidden_items, subject)
            }
        };
        // 担当の情報をまだ読めていない間は、管理者だけ。
        assert_eq!(seen("consultant@example.test").await, (0, Some(2), false));
        assert_eq!(seen("admin@example.test").await, (5, None, true));
        owner_todo::set_snapshot_for_test(
            &service,
            &[
                ("11", "見本 花子", "consultant@example.test"),
                ("12", "見本 太郎", "sales@example.test"),
                ("13", "見本 次郎", "member@example.test"),
            ],
            &[("100", "11")],
        )
        .await;
        owner_todo::set_deal_owner_for_test(&service, "100", "12").await;
        assert_eq!(seen("consultant@example.test").await, (5, None, true));
        assert_eq!(seen("admin@example.test").await, (5, None, true));
        // 取引の担当者: 中身は見える。件名は今までどおり見えない。
        assert_eq!(seen("sales@example.test").await, (5, None, false));
        assert_eq!(seen("member@example.test").await, (0, Some(2), false));
        assert_eq!(seen("nobody@example.test").await, (0, Some(2), false));
    }
}
