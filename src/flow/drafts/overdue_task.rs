//! 6-5 入金の期日を過ぎた (J16e)。業務管理部と CS で 1 人 1 行。
//!
//! 行は番号 1 つのまま、key の末尾で分かれる (業務管理部 `:to:ops`、CS `:to:cs`。行の作り方は flow-watch)。
//! 経理の入金のシートを 4-4 (`payments`) と同じ決まりで照らし、この取引の期日を過ぎた請求を見る。
//!
//! - 業務管理部の行: 請求・入金の額と期日。D68・D93 の条件がそろうときだけ催促の案 (送らない)、
//!   そろわないときは「入金を確かめる」と、言い切れない理由
//! - CS の行: 額は出さない。催促の文も出さない。「未入金の知らせと、次の連絡で気をつけること」だけ
//! - 額を見せるのは、4-4 と同じく確かめた担当と管理者だけ (`access` の `COMPANY_WIDE` と同じ扱い)
//!
//! 経理の印 (D185、[`records::PAYMENT_CHECK`]) も並べ、シートの照らしと違えば両方を書く。
//! 印だけでは催促の案を作らない。「確かめた」の請求には、シートの照らしにかかわらず出さない (D188)。期日は仮なので、どの行にもそう書く。
//!
//! ## やらないこと
//! シート・HubSpot に書かない。顧客に送らない。AI を呼ばない。

use super::payments;
use super::*;
use crate::flow::order::billing::{yen_text, OverdueAction, OverdueNotice};
use crate::flow::records::{self, FlowRecordValue};
use crate::flow::FlowObjectType;

pub static DRAFTER: OverdueTask = OverdueTask;

/// 行の向き先
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum To {
    /// 業務管理部 (額を出す)
    Ops,
    /// CS (額を出さない)
    Cs,
}

/// key の末尾から行の向き先を読む
pub(super) fn to_of(key: &str) -> Option<To> {
    if key.ends_with(":to:ops") {
        Some(To::Ops)
    } else if key.ends_with(":to:cs") {
        Some(To::Cs)
    } else {
        None
    }
}

pub struct OverdueTask;

impl Drafter for OverdueTask {
    fn id(&self) -> &'static str {
        "overdue_task"
    }
    fn label(&self) -> &'static str {
        "入金の期日を過ぎた請求"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J16e"]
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
            let Some(to) = to_of(&task.key) else {
                return Err(DraftError(
                    "業務管理部と CS のどちら向けの行か分からないため、作っていません".into(),
                ));
            };
            let mut found = match payments::sheet() {
                Err(e) => Err(e.0),
                Ok(sheet) => match payments::checked(ctx, &sheet).await {
                    Ok((m, _)) => Ok(m.notices.into_iter().find(|n| n.deal_id == task.object_id)),
                    Err(e) => Err(e.0),
                },
            };
            let mark = (ctx.records.iter()).find(|r| r.kind == records::PAYMENT_CHECK);
            if let Ok(Some(n)) = &mut found {
                let paid = (mark.iter().filter(|m| m.value == records::PAID))
                    .map(|m| m.deal_id.clone())
                    .collect();
                payments::hold_paid(std::slice::from_mut(n), (!ctx.unread).then_some(&paid));
            }
            Ok(with_mark(assemble(task, to, &found), to, &found, mark))
        })
    }
}

/// 下書きを組み立てる (純粋)。`found` はこの取引の期日を過ぎた請求 (無ければ None、読めなければ理由)
pub(super) fn assemble(
    task: &FlowTask,
    to: To,
    found: &Result<Option<OverdueNotice>, String>,
) -> Vec<FlowDraft> {
    match to {
        To::Ops => ops(found),
        To::Cs => vec![cs(task, found)],
    }
}

/// 期日の数え方の注意 (どの行にも書く)
pub(super) const DUE_NOTE: &str =
    "期日は仮です（計上した月の翌月末で数えています）。実際の支払期日と合うか確かめてください";

/// 経理の印を添える。シートの照らしと違えば両方を書く
fn with_mark(
    mut out: Vec<FlowDraft>,
    to: To,
    found: &Result<Option<OverdueNotice>, String>,
    mark: Option<&FlowRecordValue>,
) -> Vec<FlowDraft> {
    let Some(d) = out.first_mut() else {
        return out;
    };
    d.warnings.push(DUE_NOTE.into());
    let Some(m) = mark else {
        return out;
    };
    let paid = m.value == records::PAID;
    let said = if paid {
        "確かめた"
    } else {
        "まだ入っていない"
    };
    let conflict = match found {
        Ok(Some(_)) => paid,
        Ok(None) => !paid,
        Err(_) => false,
    };
    if conflict {
        let sheet = match found {
            Ok(Some(_)) => "期日を過ぎた未入金がある",
            _ => "期日を過ぎた未入金は見つからない",
        };
        d.warnings.insert(
            0,
            format!("経理のシートの照らしは「{sheet}」、経理の印は「{said}」で、食い違っています。経理に確かめてください"),
        );
    }
    if to == To::Ops {
        d.sources.push(FlowDraftSource {
            label: "経理の印（HR_HR）".into(),
            quote: Some(format!("{said}（{}）", m.by)),
            at: Some(m.at.clone()),
            ..Default::default()
        });
        if found.is_err() && !paid {
            d.body_text = Some(
                "経理が、この請求は「まだ入っていない」と印を付けています。お客様に連絡する前に、口座で入金をもう一度確かめてください。\n経理のシートで照らせていないので、催促の案は出していません。".into(),
            );
        }
    }
    out
}

fn day(d: chrono::NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

fn ops(found: &Result<Option<OverdueNotice>, String>) -> Vec<FlowDraft> {
    let check = |body: String, fields: Vec<FlowDraftField>, warnings: Vec<String>| FlowDraft {
        id: "check".into(),
        kind: FlowDraftKind::Checklist,
        title: "入金を確かめる".into(),
        body_text: Some(body),
        fields,
        warnings,
        ..Default::default()
    };
    let n = match found {
        Err(why) => {
            return vec![check(
                "入金の記録を読めなかったため、入金が無いとは言い切れません。経理のシートと口座で入金を確かめてください。催促の案は出していません。".into(),
                vec![],
                vec![why.clone()],
            )]
        }
        Ok(None) => {
            return vec![check(
                "いまの照らしでは、この取引に期日を過ぎた未入金は見つかりません（入金済みになった・HubSpot のステージが回収前でなくなった、など）。経理のシートで確かめてください。".into(),
                vec![],
                vec![],
            )]
        }
        Ok(Some(n)) => n,
    };
    let fields = vec![
        field("会社", n.company.clone()),
        field("請求金額", format!("{} 円", yen_text(n.amount))),
        field("入金済み", format!("{} 円", yen_text(n.paid))),
        field("未入金", format!("{} 円", yen_text(n.remaining))),
        field(
            "期日",
            format!(
                "{}（{} 営業日過ぎ）",
                day(n.due_on),
                n.overdue_business_days
            ),
        ),
    ];
    match (&n.action, &n.reminder_text) {
        (OverdueAction::Reminder, Some(text)) => {
            let mut warnings = n.warnings.clone();
            warnings.push(
                "送る前に、口座の入金をもう一度確かめてください。HR_HR からは送りません".into(),
            );
            warnings.push(
                "ほかの会社の名義でまとめて払われた分は、見分けられないことがあります。グループ会社などの名義の入金も見てください".into(),
            );
            vec![FlowDraft {
                id: "remind".into(),
                kind: FlowDraftKind::Mail,
                title: format!(
                    "催促の案: {}（残り {} 円）",
                    n.company,
                    yen_text(n.remaining)
                ),
                body_text: Some(text.clone()),
                fields,
                warnings,
                ..Default::default()
            }]
        }
        _ => {
            let mut why = n.hold_reasons.clone();
            if why.is_empty() {
                why.push("入金が無いとは言い切れません".into());
            }
            vec![check(
                format!(
                    "期日を過ぎていますが、入金が無いとは言い切れないため、催促の案は出していません。催促の前に入金を確かめてください。\n理由: {}",
                    why.join("。")
                ),
                fields,
                n.warnings.clone(),
            )]
        }
    }
}

fn field(label: &str, v: String) -> FlowDraftField {
    FlowDraftField {
        label: label.into(),
        current: Some(v),
        proposed: None,
        source: "経理の入金突合のシート（4-4 と同じ照らし）".into(),
    }
}

/// CS の行: 額と催促の文を出さない
fn cs(task: &FlowTask, found: &Result<Option<OverdueNotice>, String>) -> FlowDraft {
    let (company, head) = match found {
        Ok(Some(n)) if n.action == OverdueAction::Reminder && n.reminder_text.is_some() => (
            n.company.clone(),
            format!(
                "{} の請求は、期日 {} を過ぎても入金が確かめられていません。お客様への連絡は業務管理部がします。",
                n.company,
                day(n.due_on)
            ),
        ),
        Ok(Some(n)) => (
            n.company.clone(),
            format!(
                "{} の請求の期日 {} を過ぎています。入金があるかどうかを業務管理部が確かめているところで、まだ未入金とは決まっていません。",
                n.company,
                day(n.due_on)
            ),
        ),
        _ => {
            // 題は「会社名（入金の期日 …）…」
            let company = task.title.split("（入金の期日").next().unwrap_or_default();
            (
                company.to_string(),
                format!("{company} の請求の期日を過ぎたと知らせが出ています。入金があるかどうかを業務管理部が確かめているところで、まだ未入金とは決まっていません。"),
            )
        }
    };
    let body = [
        head.as_str(),
        "",
        "次の連絡で気をつけること:",
        "・お客様に支払いの催促や、金額の話はしないでください（業務管理部が連絡します）",
        "・お客様から支払い・請求書の話が出たら、内容を聞いて業務管理部に伝えてください",
        "・求人・応募・MTG のいつもの連絡は、そのまま続けてください",
    ]
    .join("\n");
    FlowDraft {
        id: "notice".into(),
        kind: FlowDraftKind::Notice,
        title: format!("未入金の知らせ（{company}）"),
        body_text: Some(body),
        ..Default::default()
    }
}

#[cfg(test)]
#[path = "overdue_task_tests.rs"]
mod tests;
