//! 3-4 議事の約束の中身。
//!
//! 「やること」の一覧はテスター全員に見えるので、約束の文は一覧に出さず、ここで担当と管理者だけに見せる
//! (D53。見せる範囲は書かなければ「担当と管理者だけ」)。書く・送る動きは無い。
//!
//! 文は MTG の前の知らせ (ADR-048) と同じ記録・同じ伏せ方のもの (`mtg_reminder::promises`)。

use super::*;
use crate::flow::external::{ExternalPromise, JUNCTION};
use crate::flow::FlowObjectType;
use crate::handlers::job_copy_live::{deal_access, mtg_promises, ToolError};

pub static DRAFTER: MtgPromise = MtgPromise;

pub struct MtgPromise;

impl Drafter for MtgPromise {
    fn id(&self) -> &'static str {
        "mtg_promise"
    }
    fn label(&self) -> &'static str {
        "約束の中身"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &[JUNCTION]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        _ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            if task.object_type != FlowObjectType::Deal || task.object_id.is_empty() {
                return Ok(vec![]);
            }
            let service = deal_access::registered()
                .ok_or_else(|| DraftError("案件管理の読み取りがまだ始まっていません".into()))?;
            let read = mtg_promises(&service, Some(&task.object_id), None)
                .await
                .map_err(|e| {
                    DraftError(match e {
                        ToolError::Preparing => {
                            "案件の一覧を準備しています。少し待ってから作り直してください".into()
                        }
                        ToolError::Cannot(m) => m,
                        ToolError::Read(_) => {
                            "案件の記録を読めませんでした。少し待ってから作り直してください".into()
                        }
                    })
                })?;
            let (promises, stamp) =
                read.ok_or_else(|| DraftError("記録を読めませんでした".into()))?;
            Ok(vec![draft_of(&promises, stamp.summary.is_some(), task)])
        })
    }
}

/// `phone_read` は、電話の要約が手元にあるか
fn draft_of(promises: &[ExternalPromise], phone_read: bool, task: &FlowTask) -> FlowDraft {
    let page = FlowDraftSource {
        label: "MTG の前に".into(),
        url: Some("/app/mtg-reminder".into()),
        ..Default::default()
    };
    let Some(p) = promises.iter().find(|p| p.key() == task.key) else {
        return FlowDraft {
            id: "promise".into(),
            title: "約束の中身".into(),
            warnings: vec![if phone_read {
                "この約束が、いまの記録に見つかりません（新しい議事が入ったか、文が直された可能性があります）"
                    .into()
            } else {
                "この約束の中身を出せません。電話の約束を読めていないため、記録に無いとは限りません"
                    .into()
            }],
            sources: vec![page],
            ..Default::default()
        };
    };
    let mut warnings: Vec<String> = p.stale.iter().cloned().collect();
    if let Some(e) = &p.evidence {
        warnings.push(format!(
            "{e}。約束の中身が終わったかは、確かめてから「済み」を押してください"
        ));
    }
    if !p.from_minutes {
        warnings.push("電話の要約（AI が書いた文）から拾ったものです".into());
    }
    FlowDraft {
        id: "promise".into(),
        title: format!("約束の中身（{}）", p.origin()),
        body_text: Some(p.text.clone()),
        fields: vec![FlowDraftField {
            label: "期限".into(),
            current: p.due.clone(),
            proposed: None,
            source: p.origin(),
        }],
        sources: vec![
            FlowDraftSource {
                label: if p.link_label.is_empty() {
                    p.origin()
                } else {
                    p.link_label.clone()
                },
                url: p.link.clone().filter(|u| u.starts_with("https://")),
                quote: p.quote.clone(),
                at: Some(p.said_on.clone()),
                ..Default::default()
            },
            page,
        ],
        warnings,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    //! 値はすべて架空。

    use chrono::NaiveDate;

    use super::*;
    use crate::flow::detect::BusinessCalendar;
    use crate::flow::external::{tasks_from, ExternalCtx, ExternalWho};

    #[test]
    fn 一覧に出さない約束の文を_担当だけの下書きに出す() {
        let p = ExternalPromise {
            deal_id: "7001".into(),
            deal_name: "架空取引".into(),
            text: "求人票を直す".into(),
            who: ExternalWho::Ours,
            due: Some("2026-12-14".into()),
            said_on: "2026-12-10".into(),
            from_minutes: true,
            evidence: Some("12/11 に電話をかけた記録があります（60 秒）".into()),
            event: false,
            due_next_mtg: false,
            old: false,
            mark: "abc".into(),
            quote: Some("直しておきます".into()),
            link: Some("https://example.test/rec".into()),
            link_label: "Zoom の録画".into(),
            stale: None,
            assignee: None,
            as_of: None,
        };
        let cal = BusinessCalendar::default();
        let tasks = tasks_from(
            std::slice::from_ref(&p),
            &ExternalCtx {
                today: NaiveDate::from_ymd_opt(2026, 12, 16).unwrap(),
                cal: &cal,
                junction_label: "議事の約束",
                portal_id: "0",
                fallback_email: "",
                instead_email: "",
            },
        );
        let d = draft_of(std::slice::from_ref(&p), true, &tasks[0]);
        assert_eq!(d.body_text.as_deref(), Some("求人票を直す"));
        assert_eq!(d.audience, FlowAudience::Owner);
        assert!(d.sources.iter().all(|s| s.audience == FlowAudience::Owner));
        assert_eq!(d.sources[0].quote.as_deref(), Some("直しておきます"));
        assert!(d.warnings[0].contains("確かめてから"));
        assert!(d.would_write.is_empty() && d.would_send.is_empty());
        // 記録が変わって見つからないときは、推測で別の約束を出さない
        let gone = draft_of(&[], true, &tasks[0]);
        assert!(gone.body_text.is_none());
        assert!(gone.warnings[0].contains("見つかりません"));
        let unread = draft_of(&[], false, &tasks[0]);
        assert!(unread.warnings[0].contains("電話の約束を読めていない"));
    }
}
