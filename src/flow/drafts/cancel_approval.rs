//! 6-2 キャンセルの承認の記録 (J15b、D102)。誰が・いつ・理由を HR_HR の記録に残す。
//!
//! - HubSpot は変えない (項目を作らない・ステージを動かさない)
//! - 記録は [`CancelApproval`] の JSON 1 つ。入れた人と時刻は記録の `by` / `at`、前後の値は操作の記録に残る
//! - 理由には顧客の事情が入るので、担当でない人の応答からは記録ごと外す (`access::view`)

use super::*;
use crate::flow::records::{CancelApproval, CANCEL_APPROVAL};
use crate::hubspot::{deep_link, RecordType};

pub static DRAFTER: CancelApprovalDraft = CancelApprovalDraft;

pub struct CancelApprovalDraft;

impl Drafter for CancelApprovalDraft {
    fn id(&self) -> &'static str {
        "cancel_approval"
    }
    fn label(&self) -> &'static str {
        "キャンセルの承認の記録"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J15b"]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            if task.object_type != super::super::FlowObjectType::Deal || task.object_id.is_empty() {
                return Err(DraftError(
                    "この下書きは取引の「やること」にだけ出せます".into(),
                ));
            }
            let record = ctx.records.iter().find(|r| r.kind == CANCEL_APPROVAL);
            Ok(vec![assemble(task, record, ctx.unread)])
        })
    }
}

fn assemble(task: &FlowTask, record: Option<&FlowRecordValue>, unread: bool) -> FlowDraft {
    let row = |label: &str, current: String| FlowDraftField {
        label: label.into(),
        current: Some(current),
        proposed: None,
        source: "HR_HR の記録（HubSpot には書きません）".into(),
    };
    let mut warnings = vec![];
    let fields = match record.map(|r| (r, CancelApproval::parse(&r.value))) {
        _ if unread => {
            warnings
                .push("HR_HR 側の記録を読めませんでした。承認の記録が無いとは限りません。".into());
            vec![row("承認", "読めませんでした".into())]
        }
        None => vec![row("承認", "記録なし".into())],
        Some((_, None)) => {
            warnings.push("承認の記録が読めません。入れ直してください。".into());
            vec![row("承認", "記録が読めません".into())]
        }
        Some((_, Some(a))) => vec![
            row("承認した人", a.approver),
            row("承認した日", a.approved_on),
            row("理由", a.reason),
        ],
    };
    if record.is_some_and(|r| r.sub_id == crate::flow::cancel::FROM_REQUEST) {
        warnings.push("案件の「キャンセルの相談」で入った承認です。ここで入れ直さなくて大丈夫です。直すときは、納品管理の案件の記録で直します。".into());
    }
    FlowDraft {
        id: "approval".into(),
        kind: FlowDraftKind::Fields,
        title: "キャンセルの承認（誰が・いつ・理由）".into(),
        fields,
        warnings,
        sources: vec![FlowDraftSource {
            label: "取引（HubSpot）".into(),
            url: Some(deep_link::record_url(
                &deep_link::hubspot_portal_id(),
                RecordType::Deal,
                &task.object_id,
            )),
            ..Default::default()
        }],
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::super::listing_status::tests::task;
    use super::*;

    fn record(value: &str) -> FlowRecordValue {
        FlowRecordValue {
            deal_id: "9001".into(),
            kind: CANCEL_APPROVAL.into(),
            sub_id: String::new(),
            value: value.into(),
            by: "keiri@example.com".into(),
            at: "2026-12-15T01:00:00Z".into(),
        }
    }

    #[test]
    fn 承認の三つを出し_読めないときと無いときを分ける() {
        let r = record(
            r#"{"approver":"架空部長","approved_on":"2026-12-14","reason":"契約の取り消し"}"#,
        );
        let d = assemble(&task(), Some(&r), false);
        let shown: Vec<_> = d
            .fields
            .iter()
            .filter_map(|f| f.current.as_deref())
            .collect();
        assert_eq!(shown, ["架空部長", "2026-12-14", "契約の取り消し"]);
        assert!(d.would_write.is_empty() && d.would_send.is_empty());
        for (rec, unread, want) in [
            (None, false, "記録なし"),
            (Some(record("壊れた")), false, "記録が読めません"),
            (None, true, "読めませんでした"),
        ] {
            let d = assemble(&task(), rec.as_ref(), unread);
            assert_eq!(d.fields[0].current.as_deref(), Some(want));
        }
    }

    #[test]
    fn 担当でない人には記録を返さない() {
        let mut other = record("2026-12-20");
        other.kind = "first_mtg_date".into();
        let body = FlowDraftResponse {
            records: vec![record("{}"), other],
            ..Default::default()
        };
        let viewer = super::super::access::Viewer {
            email: String::new(),
            admin: false,
            writer: false,
        };
        assert_eq!(
            super::super::access::view(body.clone(), true, true, &viewer)
                .records
                .len(),
            2
        );
        // ほかの記録も、値と入れた人のメールが入るので返さない
        assert!(super::super::access::view(body, false, false, &viewer)
            .records
            .is_empty());
    }
}
