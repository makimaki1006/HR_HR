//! 契約のキャンセルの流れ (J26〜J26g、D286)。相談の中身と、どこまで進んだかを 1 枚に並べる。
//!
//! - 承認・合意書の日・返金は、画面の専用の欄から HR_HR の記録に入れる (`flow::cancel`)
//! - 合意書・お客様への文は作らない。HubSpot には書かない
//! - 理由にはお客様の事情が入るので、担当と管理者だけに見せる (`access::view`)

use super::*;
use crate::flow::cancel;
use crate::flow::records::{self, CancelDecision, CancelRefunded, CancelRequest};
use crate::hubspot::{deep_link, RecordType};

pub static DRAFTER: CancelFlow = CancelFlow;

pub struct CancelFlow;

impl Drafter for CancelFlow {
    fn id(&self) -> &'static str {
        "cancel_flow"
    }
    fn label(&self) -> &'static str {
        "キャンセルの相談と進み具合"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J26", "J26b", "J26c", "J26d", "J26e", "J26f", "J26g"]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move { Ok(vec![assemble(task, &ctx.records, ctx.unread)]) })
    }
}

fn money(refund: bool, amount: Option<u64>) -> String {
    match amount {
        Some(n) if refund => format!("あり（{} 円）", crate::flow::cycle_log::comma(n)),
        _ => "なし".into(),
    }
}

fn assemble(task: &FlowTask, own: &[FlowRecordValue], unread: bool) -> FlowDraft {
    let find = |kind: &str| own.iter().find(|r| r.kind == kind && !r.value.is_empty());
    let mut warnings: Vec<String> = vec![];
    let mut fields: Vec<FlowDraftField> = vec![];
    let mut row = |label: &str, current: String| {
        fields.push(FlowDraftField {
            label: label.into(),
            current: Some(current),
            proposed: None,
            source: "HR_HR の記録（HubSpot には書きません）".into(),
        })
    };
    if unread {
        warnings.push(
            "HR_HR 側の記録を読めませんでした。相談や承認が無いとは限りません。開き直してください。"
                .into(),
        );
    }
    match find(records::CANCEL_REQUEST).map(|r| CancelRequest::parse(&r.value)) {
        Some(Some(q)) => {
            row("お客様の申し出の日", q.asked_on);
            row("理由", q.reason);
            row("返金", money(q.refund, q.amount));
            row(
                "お客様の希望",
                if q.wish.is_empty() {
                    "なし".into()
                } else {
                    q.wish
                },
            );
            for (kind, label) in [
                (records::CANCEL_OK_MANAGER, "CS マネージャーの答え"),
                (records::CANCEL_OK_HEAD, "事業部長の答え"),
            ] {
                if kind == records::CANCEL_OK_HEAD && !q.refund {
                    continue;
                }
                let text = match find(kind) {
                    Some(r) if cancel::is_stale(own, r) => {
                        "まだ（相談が直されたので、前の答えは使っていません）".into()
                    }
                    Some(r) => CancelDecision::parse(&r.value).map_or_else(
                        || "読めません。入れ直してください".into(),
                        |d| {
                            let a = if d.approved() { "承認" } else { "見送り" };
                            format!("{a} {}", d.note).trim_end().to_string()
                        },
                    ),
                    None => "まだ".into(),
                };
                row(label, text);
            }
        }
        Some(None) => {
            warnings.push("相談の記録が読めません。案件の記録で入れ直してください。".into())
        }
        None if !unread => warnings
            .push("キャンセルの相談は取り消されています。この行は次の更新で消えます。".into()),
        None => {}
    }
    for (kind, label) in [
        (records::CANCEL_DOC_SENT, "合意書を送った日"),
        (records::CANCEL_DOC_RETURNED, "合意書が返った日"),
        (records::CANCEL_REFUND_DUE, "合意書に書いた返金日"),
    ] {
        if let Some(r) = find(kind).filter(|r| !cancel::is_stale(own, r)) {
            row(label, r.value.clone());
        }
    }
    for (kind, label) in [
        (records::CANCEL_DOC_SKIPPED, "合意書は出さない"),
        (records::CANCEL_BOOKING, "この契約の計上の取引"),
        (records::CANCEL_KEPT, "納品管理を閉じない"),
    ] {
        if let Some(r) = find(kind).filter(|r| !cancel::is_stale(own, r)) {
            let day = crate::flow::detect::parse_hubspot_time(&r.at)
                .map_or(String::new(), |t| t.format("%Y-%m-%d ").to_string());
            row(label, format!("{}（{day}{}）", r.value, r.by));
        }
    }
    let refunded = find(records::CANCEL_REFUNDED).filter(|r| !cancel::is_stale(own, r));
    if let Some(r) = refunded.and_then(|r| CancelRefunded::parse(&r.value)) {
        let how = if r.how == "offset" {
            "相殺した"
        } else {
            "返金した"
        };
        row("返金・相殺", format!("{how}（{}）", r.on));
    }
    FlowDraft {
        id: "progress".into(),
        kind: FlowDraftKind::Fields,
        title: "キャンセルの相談と進み具合".into(),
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
