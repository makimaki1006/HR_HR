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
//! 行が HubSpot の債権管理の取引なら (D196)、請求金額・期日・約束日・今のステージを HubSpot から読んで出す。
//! 催促の案の条件は変えない (シートで照らせないときは出さない。約束日が先なら出さない)。
//!
//! ## やらないこと
//! シート・HubSpot に書かない。顧客に送らない。AI を呼ばない。

use super::payments;
use super::*;
use crate::flow::order::billing::{yen_text, OverdueAction, OverdueNotice};
use crate::flow::receivables::{self, Kind, Receivable};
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
            let sheet = payments::sheet();
            let has_sheet = sheet.is_ok();
            let read = async {
                let sheet = sheet?;
                let read = payments::checked(ctx, &sheet, payments::DRAFT_WAIT);
                let (m, _) = payments::in_time(payments::DRAFT_CHECK, read).await?;
                Ok(m.notices.into_iter().find(|n| n.deal_id == task.object_id))
            };
            let (found, hub) = tokio::join!(read, of_hubspot(ctx, &task.object_id));
            let mut found = found.map_err(|e: DraftError| e.0);
            // シートの設定が無いのは、作り直しても変わらない
            let retry = (has_sheet && found.is_err()) || hub.is_err();
            let own = (ctx.records.iter()).find(|r| r.kind == records::PAYMENT_CHECK);
            let (receivable, booked_mark, unread) = match hub {
                Ok(Some((r, m))) => (Some(r), m, false),
                Ok(None) => (None, None, false),
                Err(_) => (None, None, true),
            };
            let mark = own.or(booked_mark.as_ref());
            if let Ok(Some(n)) = &mut found {
                // 印は計上の取引に付くので、この取引の番号に読み替える。印か債権を読めなければ、催促の案を出さない
                let paid = (mark.iter().filter(|m| m.value == records::PAID))
                    .map(|_| task.object_id.clone())
                    .collect();
                let known = !ctx.unread && !unread;
                payments::hold_paid(std::slice::from_mut(n), known.then_some(&paid));
            }
            let out = with_mark(assemble(task, to, &found), to, &found, mark);
            let mut out = match receivable {
                Some(r) => with_receivable(out, to, &r, mark, ctx.now.date_naive()),
                None => out,
            };
            if let Some(d) = out.first_mut() {
                d.retry = retry;
            }
            Ok(out)
        })
    }
}

/// この取引が債権管理のものなら、今の中身と、計上の取引に付いた入金の印。債権管理のものでなければ None
async fn of_hubspot(
    ctx: &DraftCtx,
    id: &str,
) -> Result<Option<(Receivable, Option<FlowRecordValue>)>, DraftError> {
    let failed = |_| DraftError("HubSpot の債権管理を読めませんでした".into());
    let hs = ctx.hubspot()?;
    let Some(stages) = receivables::stages(hs).await.map_err(failed)? else {
        return Ok(None);
    };
    let ids = [id.to_string()];
    let read = (receivables::by_ids(hs, &stages, &ids).await).map_err(failed)?;
    let Some(r) = read.into_iter().next() else {
        return Ok(None);
    };
    let linked = (hs
        .batch_association_ids_complete("deals", "deals", &ids)
        .await)
        .map_err(failed)?;
    let mut marks = payments::read_marks(ctx).await?;
    // 計上の取引が 2 つ以上なら、「確かめた」を先に拾う (催促を止める側)
    let mut found: Vec<FlowRecordValue> = (linked.into_values().flatten())
        .filter_map(|b| marks.remove(&b))
        .collect();
    found.sort_by_key(|m| m.value != records::PAID);
    Ok(Some((r, found.into_iter().next())))
}

/// 債権管理の今の中身を添える。CS には額を出さない
fn with_receivable(
    mut out: Vec<FlowDraft>,
    to: To,
    r: &Receivable,
    mark: Option<&FlowRecordValue>,
    today: chrono::NaiveDate,
) -> Vec<FlowDraft> {
    let Some(d) = out.first_mut() else {
        return out;
    };
    if r.due_on.is_some() {
        // 期日は HubSpot の入金日で、数えた仮の日ではない
        d.warnings.retain(|w| w != DUE_NOTE);
    }
    let promise = match r.promised_on {
        Some(p) if p >= today => Some(format!(
            "お客様から聞いた入金予定日は {} です。その日まで待ちます。",
            day(p)
        )),
        Some(p) => Some(format!(
            "お客様から聞いた入金予定日 {} を過ぎています。",
            day(p)
        )),
        None => None,
    };
    let said = |v: &str| mark.is_some_and(|m| m.value == v);
    if r.kind == Kind::Unpaid && said(records::PAID) {
        d.warnings.insert(
            0,
            "HubSpot の債権管理は「未入金」、経理の印は「確かめた」で、食い違っています。経理に確かめてください".into(),
        );
    }
    let state = match r.kind {
        // 月末にまとめて「未入金」に入り、数日で着金済みへ移る請求も多いので、CS には言い切らない (D206)
        Kind::Unpaid if to == To::Cs => "HubSpot の債権管理で「未入金」のステージに入っています。",
        Kind::Unpaid => "HubSpot の債権管理は「未入金」です。",
        Kind::Waiting => "HubSpot の債権管理は「着金待ち」のままです。",
        Kind::Paid => {
            "HubSpot の債権管理は、いま「着金済み」です。お客様への連絡は要りません。この行は次の読み取りで消えます。"
        }
        Kind::Before | Kind::Other => {
            "HubSpot の債権管理は、いま「未入金」ではありません。HubSpot で今のステージを確かめてください。"
        }
    };
    let head = match &promise {
        Some(p) => format!("{state}{p}"),
        None => state.to_string(),
    };
    if d.kind != FlowDraftKind::Mail {
        let mut body = d.body_text.take().unwrap_or_default();
        if to == To::Cs && r.kind == Kind::Unpaid {
            // 言い切るのは、経理が「まだ入っていない」と印を付けたときだけ。印を読めないときも残す
            if said(records::NOT_PAID) {
                body = body.replace(UNSETTLED, OPS_CONTACTS);
            } else if !body.contains(UNSETTLED) {
                body = body.replace(OPS_CONTACTS, &format!("{UNSETTLED}{OPS_CONTACTS}"));
            }
        }
        d.body_text = Some(format!("{head}\n\n{body}"));
    }
    if to == To::Cs {
        return out;
    }
    let source = "HubSpot の債権管理";
    let f = |label: &str, v: String| FlowDraftField {
        label: label.into(),
        current: Some(v),
        proposed: None,
        source: source.into(),
    };
    let none = || "（入っていません）".to_string();
    d.fields.extend([
        f("会社（HubSpot）", r.company.clone()),
        f("請求金額（税込、HubSpot）", r.amount_text()),
        f("期日（HubSpot）", r.due_on.map_or_else(none, day)),
        f("入金予定日（約束日）", r.promised_on.map_or_else(none, day)),
        f("請求書番号", r.invoice_no.clone().unwrap_or_else(none)),
    ]);
    out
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

/// 未入金と言い切れないときの、CS への文
const UNSETTLED: &str =
    "入金があるかどうかを業務管理部が確かめているところで、まだ未入金とは決まっていません。";

const OPS_CONTACTS: &str = "お客様への連絡は業務管理部がします。";

/// CS の行: 額と催促の文を出さない
fn cs(task: &FlowTask, found: &Result<Option<OverdueNotice>, String>) -> FlowDraft {
    let (company, head) = match found {
        Ok(Some(n)) if n.action == OverdueAction::Reminder && n.reminder_text.is_some() => (
            n.company.clone(),
            format!(
                "{} の請求は、期日 {} を過ぎても入金が確かめられていません。{OPS_CONTACTS}",
                n.company,
                day(n.due_on)
            ),
        ),
        Ok(Some(n)) => (
            n.company.clone(),
            format!(
                "{} の請求の期日 {} を過ぎています。{UNSETTLED}",
                n.company,
                day(n.due_on)
            ),
        ),
        _ => {
            // 題は「会社名（入金の期日 …）…」
            let company = task.title.split("（入金の期日").next().unwrap_or_default();
            (
                company.to_string(),
                format!("{company} の請求の期日を過ぎたと知らせが出ています。{UNSETTLED}"),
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
