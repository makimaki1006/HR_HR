//! 6-6 前日の確認で「確かめた」を入れる所 (J07、D112)。
//!
//! 今の商談日を下書きの `id` ([`draft_id`]) に入れて返し、画面 (`drafts/MeetingConfirm.tsx`) がその日を
//! HR_HR 側の記録 (`flow_records` の `meeting_confirmed`) に入れる。商談日が変われば前の確認は効かない。
//! 読むだけで、HubSpot に書かない・送らない。

use super::cs_facts::jp_day;
use super::meeting_followup::meeting_note::prop;
use super::*;
use crate::flow::detect::parse_hubspot_time;
use crate::flow::FlowObjectType;

pub static DRAFTER: MeetingConfirm = MeetingConfirm;

pub struct MeetingConfirm;

/// 商談の日を入れた名前 (画面はここから日を読む)
fn draft_id(day: chrono::NaiveDate) -> String {
    format!("day:{}", day.format("%Y-%m-%d"))
}

impl Drafter for MeetingConfirm {
    fn id(&self) -> &'static str {
        "meeting_confirm"
    }
    fn label(&self) -> &'static str {
        "前日の確認の記録"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J07"]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            if task.object_type != FlowObjectType::Deal || task.object_id.is_empty() {
                return Ok(vec![]);
            }
            const DAY: &str = "scheduled_business_meeting_date";
            let deal = ctx
                .hubspot()?
                .get_object("deals", &task.object_id, &[DAY])
                .await?;
            let Some(day) = prop(&deal, DAY)
                .and_then(parse_hubspot_time)
                .map(|t| t.date_naive())
            else {
                return Ok(vec![]);
            };
            Ok(vec![FlowDraft {
                id: draft_id(day),
                kind: FlowDraftKind::Checklist,
                audience: FlowAudience::All,
                title: format!("{} の商談の確認", jp_day(day)),
                body_text: Some(
                    "顧客に日時と参加の方法を確かめたら、下の「確かめた」を押してください。押すとこの行は消えます。商談の日が変わると、もう一度出ます。"
                        .into(),
                ),
                ..Default::default()
            }])
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 名前に商談の日が入る() {
        let day = chrono::NaiveDate::from_ymd_opt(2027, 1, 5).unwrap();
        assert_eq!(draft_id(day), "day:2027-01-05");
        assert_eq!(DRAFTER.junctions(), ["J07"]);
    }
}
