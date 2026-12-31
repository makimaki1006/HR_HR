//! 4-4 (後半) 入金の確かめと、未入金の催促の案 (J16d)。
//!
//! 経理の入金突合のシートを読むだけ (シートにも顧客にも書かない・送らない)。催促の文面は、
//! **入金が無いと言い切れる請求にだけ**出し、それ以外は「入金を確かめる」に並べる。
//! シートが無くても、計上の取引ごとに「確かめた」「まだ入っていない」の印を入れられる (D185。HR_HR の記録)。

use super::overdue_task::DUE_NOTE;
use super::settings::SettingSpec;
use super::*;
use crate::crm::talk_review::slack_bot::SheetSource;
use crate::db::sheets_client::SheetsClient;
use crate::flow::detect::BusinessCalendar;
use crate::flow::hand;
use crate::flow::order::billing::{
    effective_due_on, overdue_notices, yen_text, BillingSettings, OverdueAction, OverdueNotice,
};
use crate::flow::order::payments::{match_deposits, MatchReport, MatchSettings, Verdict};
use crate::flow::order::{settings as order_settings, source};
use crate::flow::records::{self, FlowRecordValue};
use std::collections::BTreeSet;

pub static DRAFTER: Payments = Payments;
/// 催促の文面を並べる数の上限 (仮)
const MAX_REMINDERS: usize = 20;
/// 一覧に並べる行の上限 (仮)
const MAX_ROWS: usize = 100;

pub struct Payments;

/// 照らした結果
pub(super) struct Matched {
    pub(super) data: source::PaymentData,
    pub(super) rep: MatchReport,
    pub(super) read_until: Option<chrono::NaiveDate>,
    pub(super) notices: Vec<OverdueNotice>,
}

impl Matched {
    /// この請求の入金が合っているか。シートの請求に無ければ None
    fn settled(&self, deal_id: &str) -> Option<bool> {
        if self.rep.unpaid.iter().any(|u| u.deal_id == deal_id) {
            return Some(false);
        }
        (self.data.receivables.iter().any(|r| r.deal_id == deal_id)
            || self.data.settled_ids.contains(deal_id))
        .then_some(true)
    }
}

fn work(
    data: source::PaymentData,
    today: chrono::NaiveDate,
    cal: &BusinessCalendar,
    settings: &BillingSettings,
    matching: &MatchSettings,
) -> Matched {
    let rep = match_deposits(&data.deposits, &data.receivables, matching);
    let mut state = rep.deposit_state(None);
    // 部品は、渡さなければ「見つかった入金の一番新しい日」で代わりにする。それは仕訳の済んだ分だけのことが
    // あるので使わず、銀行の明細の最後の日だけを使う (明細が無ければ「分からない」= 催促しない)
    state.read_until = data.range.map(|(_, last)| last);
    if data.unread_deposits > 0 {
        // 読めない入金があるうちは、どの請求も「入金が無い」と言えない
        state
            .unmatched_deposit_ids
            .push(format!("読めない行 {} 件", data.unread_deposits));
    }
    let mut notices = overdue_notices(
        &source::receivables_of(&rep.unpaid),
        today,
        cal,
        settings,
        &state,
    );
    // 明細の始まりより前に請求した分は、読んだ範囲より前に払っているかもしれない
    let first = data
        .range
        .map(|(first, _)| first.format("%Y-%m").to_string());
    for n in &mut notices {
        if n.reminder_text.is_some() && first.as_ref().is_none_or(|f| n.billing_month <= *f) {
            n.action = OverdueAction::CheckDeposits;
            n.reminder_text = None;
            n.hold_reasons.push(
                "請求した月より前からの明細を読めていないため、すでに払われているかもしれません"
                    .into(),
            );
        }
    }

    Matched {
        read_until: state.read_until,
        data,
        rep,
        notices,
    }
}

/// 経理が入金を「確かめた」とした請求には、シートの照らしにかかわらず催促の案を出さない。
/// 「入金を確かめる」に回す (D188)。`paid` は確かめた請求の取引 ID (印を読めなければ None = どれにも出さない)
pub(super) fn hold_paid(notices: &mut [OverdueNotice], paid: Option<&BTreeSet<String>>) {
    for n in notices.iter_mut().filter(|n| n.reminder_text.is_some()) {
        let why = match paid {
            None => "経理が付けた入金の印を読めなかったので、すでに確かめてあるかもしれません",
            Some(p) if p.contains(&n.deal_id) => {
                "経理が入金を「確かめた」と印を付けています（シートの照らしと食い違っています）"
            }
            Some(_) => continue,
        };
        n.action = OverdueAction::CheckDeposits;
        n.reminder_text = None;
        n.hold_reasons.push(why.into());
    }
}

/// 催促の案を出す請求だけ、HubSpot の今のステージで確かめる (シートのステージは、同期が止まっていると古いまま)。
/// 回収前でなくなっていれば外し、確かめられなければ「入金を確かめる」に回す。返すのは外した数
fn confirm(
    notices: &mut Vec<OverdueNotice>,
    stages: Option<&std::collections::BTreeMap<String, String>>,
) -> usize {
    let before = notices.len();
    notices.retain(|n| {
        n.reminder_text.is_none()
            || stages
                .and_then(|s| s.get(&n.deal_id))
                .is_none_or(|s| source::is_waiting(s))
    });
    for n in notices.iter_mut().filter(|n| n.reminder_text.is_some()) {
        if stages.and_then(|s| s.get(&n.deal_id)).is_none() {
            n.action = OverdueAction::CheckDeposits;
            n.reminder_text = None;
            n.hold_reasons.push(
                "HubSpot の今のステージを読めなかったので、すでに入金済みになっているかもしれません"
                    .into(),
            );
        }
    }
    before - notices.len()
}

fn dropped_note(n: usize) -> String {
    format!("シートでは未入金でも、HubSpot では回収前でなくなっていた請求 {n} 件を外しました（シートの同期が古いようです）")
}

fn drafts(m: &Matched, dropped: usize) -> Vec<FlowDraft> {
    let Matched {
        data,
        rep,
        read_until,
        notices,
    } = m;
    let mut body = format!(
        "読んだ入金 {} 件: 合った {} 件・要確認 {} 件・合わない {} 件\n明細は {} まで読めています。\n",
        rep.results.len(),
        rep.count(Verdict::Matched),
        rep.count(Verdict::Review),
        rep.count(Verdict::Unmatched),
        read_until
            .map_or("（分かりません）".into(), |d| d.format("%Y-%m-%d").to_string()),
    );
    let open: Vec<_> = rep
        .results
        .iter()
        .filter(|r| r.verdict != Verdict::Matched)
        .collect();
    if !open.is_empty() {
        body.push_str("\n決まっていない入金:\n");
        for r in open.iter().take(MAX_ROWS) {
            let names: Vec<&str> = r
                .candidates
                .iter()
                .take(3)
                .map(|c| c.company.as_str())
                .collect();
            body.push_str(&format!(
                "・入金 {}　{} 円　{}{}\n",
                r.deposit_id,
                yen_text(r.deposit_amount),
                r.kind.label(),
                if names.is_empty() {
                    String::new()
                } else {
                    format!("（候補 {}）", names.join("・"))
                }
            ));
        }
    }
    let mut warnings = data.warnings.clone();
    warnings.extend(rep.notes.iter().cloned());
    if dropped > 0 {
        warnings.push(dropped_note(dropped));
    }
    warnings.push(
        "期日の列が無いので、請求日から設定の決まりで数えています。実際の期日と合うか確かめてください"
            .into(),
    );
    if open.len() > MAX_ROWS {
        warnings.push(format!(
            "決まっていない入金は {MAX_ROWS} 件まで並べています"
        ));
    }
    let mut out = vec![FlowDraft {
        id: "deposits".into(),
        kind: FlowDraftKind::Checklist,
        title: format!("入金の照らし（決まっていない入金 {} 件）", open.len()),
        body_text: Some(body.trim_end().to_string()),
        warnings,
        ..Default::default()
    }];

    let hold: Vec<_> = notices
        .iter()
        .filter(|n| n.action == OverdueAction::CheckDeposits)
        .collect();
    if !hold.is_empty() {
        let mut t = String::from("期日を過ぎていますが、入金が無いとは言い切れません。催促の前に入金を確かめてください。\n\n");
        for n in hold.iter().take(MAX_ROWS) {
            t.push_str(&format!(
                "・{}　残り {} 円　期日 {}（{} 営業日過ぎ）\n　{}\n",
                n.company,
                yen_text(n.remaining),
                n.due_on.format("%Y-%m-%d"),
                n.overdue_business_days,
                n.hold_reasons.join("。")
            ));
        }
        out.push(FlowDraft {
            id: "hold".into(),
            kind: FlowDraftKind::Checklist,
            title: format!("入金を確かめる請求（{} 件）", hold.len()),
            body_text: Some(t.trim_end().to_string()),
            ..Default::default()
        });
    }
    let remind: Vec<_> = notices
        .iter()
        .filter(|n| n.reminder_text.is_some())
        .collect();
    for n in remind.iter().take(MAX_REMINDERS) {
        let mut warnings = n.warnings.clone();
        warnings
            .push("送る前に、口座の入金をもう一度確かめてください。HR_HR からは送りません".into());
        warnings.push(
            "ほかの会社の名義でまとめて払われた分は、見分けられないことがあります。グループ会社などの名義の入金も見てください".into(),
        );
        out.push(FlowDraft {
            id: format!("remind-{}", n.deal_id),
            kind: FlowDraftKind::Mail,
            title: format!(
                "催促の案: {}（残り {} 円）",
                n.company,
                yen_text(n.remaining)
            ),
            body_text: n.reminder_text.clone(),
            warnings,
            ..Default::default()
        });
    }
    if remind.len() > MAX_REMINDERS {
        out[0].warnings.push(format!(
            "催促の案は、過ぎた日数の多い {MAX_REMINDERS} 件だけを出しています（ほかに {} 件）",
            remind.len() - MAX_REMINDERS
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// 請求ごとの入金の印 (D185)。シートが無くても、経理が 1 件ずつ入れられる
// ---------------------------------------------------------------------------

/// 一覧に出す計上の月の範囲の上限 (仮)
const MAX_MONTHS: u32 = 12;

/// 一覧に出すのは、いつ計上した分からか (D188)。休みを直した後の期日が、動かし始める日以降になる月から。
/// 長くても [`MAX_MONTHS`]。それより前の分は、今までのやり方で見る
fn list_from(
    go_live: Option<chrono::NaiveDate>,
    today: chrono::NaiveDate,
    cal: &BusinessCalendar,
    settings: &BillingSettings,
) -> chrono::NaiveDate {
    let from = go_live.unwrap_or(today).min(today);
    (0..MAX_MONTHS)
        .rev()
        .map(|n| source::month_range(today, n).0)
        .find(|m| {
            let due = source::due_on(*m, settings);
            effective_due_on(due, cal, settings.due_on_holiday) >= from
        })
        .unwrap_or(source::month_range(today, 0).0)
}

/// 計上の取引と印を並べる。印の無いもの・「まだ」を先に、期日の古い順 (同じ会社の中は計上した日の古い順)
fn rows(
    deals: &[source::Booked],
    marks: &BTreeMap<String, FlowRecordValue>,
    sheet: Option<&Matched>,
    today: chrono::NaiveDate,
    cal: &BusinessCalendar,
    settings: &BillingSettings,
) -> Vec<FlowPaymentRow> {
    let portal = crate::hubspot::deep_link::hubspot_portal_id();
    let mut out: Vec<FlowPaymentRow> = deals
        .iter()
        .map(|d| {
            let due = d.entered.map(|e| source::due_on(e, settings));
            let mark = marks.get(&d.deal_id);
            let value = mark.map_or("", |m| m.value.as_str());
            // シートの照らし: Some(true) = 入金が合っている、Some(false) = まだ合っていない
            let settled = sheet.and_then(|m| m.settled(&d.deal_id));
            FlowPaymentRow {
                deal_id: d.deal_id.clone(),
                company: d.company.clone(),
                plan: d.plan.clone(),
                amount: d.amount.map(|a| format!("{} 円", yen_text(a))),
                booked_on: d.entered.map(|e| e.to_string()),
                due_on: due.map(|e| e.to_string()),
                overdue: due.is_some_and(|e| hand::is_overdue(e, today, cal, settings)),
                mark: value.into(),
                mark_by: mark.map(|m| m.by.clone()).unwrap_or_default(),
                mark_at: mark.map(|m| m.at.clone()).unwrap_or_default(),
                sheet: sheet.map(|_| {
                    match settled {
                        Some(true) => "入金と合っている",
                        Some(false) => "入金がまだ合っていない",
                        None => "シートの請求に無い",
                    }
                    .into()
                }),
                conflict: match settled {
                    Some(true) => value == records::NOT_PAID,
                    Some(false) => value == records::PAID,
                    None => false,
                },
                hubspot_url: crate::hubspot::deep_link::record_url(
                    &portal,
                    crate::hubspot::RecordType::Deal,
                    &d.deal_id,
                ),
            }
        })
        .collect();
    out.sort_by(|a, b| {
        let key = |r: &FlowPaymentRow| {
            (
                !r.conflict,
                r.mark == records::PAID,
                r.due_on.clone(),
                r.company.clone(),
                r.booked_on.clone(),
                r.deal_id.clone(),
            )
        };
        key(a).cmp(&key(b))
    });
    out
}

type Marks = BTreeMap<String, FlowRecordValue>;

/// 請求ごとの入金の印の全部 (取引 ID → 印)
async fn read_marks(ctx: &DraftCtx) -> Result<Marks, DraftError> {
    let unread = || DraftError("HR_HR の記録を読めないため、入金の印を出せません".into());
    let audit = ctx.audit.as_ref().ok_or_else(unread)?;
    let list = records::of_kind(audit, records::PAYMENT_CHECK).await;
    let list = list.map_err(|_| unread())?.into_iter();
    Ok(list.map(|m| (m.deal_id.clone(), m)).collect())
}

/// 請求ごとの印の下書き。`sheet` は照らせたときの結果、`why` は照らせなかった理由
async fn marks_draft(
    ctx: &DraftCtx,
    marks: &Marks,
    sheet: Option<&Matched>,
    why: Option<String>,
) -> Result<FlowDraft, DraftError> {
    let hs = ctx.hubspot()?;
    let stages = super::accounting_file::stage_ids(hs, &["計上済み", "MF計上済み"]).await?;
    let (cfg, cal) = ctx.flow_rules().await;
    let (settings, today) = (order_settings::billing(ctx), ctx.now.date_naive());
    let from = list_from(cfg.go_live_date, today, &cal, &settings);
    let mut list = source::booked_newest(hs, &stages[0], &stages[1], (from, today)).await?;
    // 「まだ」と入れた請求は、範囲より前でも出し続ける
    let had: std::collections::HashSet<&str> =
        list.deals.iter().map(|d| d.deal_id.as_str()).collect();
    let older: Vec<String> = (marks.values())
        .filter(|m| m.value == records::NOT_PAID && !had.contains(m.deal_id.as_str()))
        .map(|m| m.deal_id.clone())
        .collect();
    let older = source::booked_by_ids(hs, &stages[0], &stages[1], &older).await?;
    list.deals.extend(older.into_iter().map(|(d, _)| d));
    let rows = rows(&list.deals, marks, sheet, today, &cal, &settings);
    let count = |v: &str| rows.iter().filter(|r| r.mark == v).count();
    let mut warnings: Vec<String> = why.into_iter().collect();
    warnings.push(DUE_NOTE.into());
    if list.truncated {
        warnings
            .push("取引が多く、新しく計上した分から読み取りの上限までしか並べていません".into());
    }
    let clash = rows.iter().filter(|r| r.conflict).count();
    if clash > 0 {
        warnings.push(format!(
            "シートの照らしと印が食い違う請求が {clash} 件あります（一覧の先頭）。「確かめた」の請求には催促の案を出していません"
        ));
    }
    Ok(FlowDraft {
        id: "marks".into(),
        kind: FlowDraftKind::Checklist,
        title: format!(
            "請求ごとの入金の印（印なし {} 件・まだ入っていない {} 件・確かめた {} 件）",
            count(""),
            count(records::NOT_PAID),
            count(records::PAID)
        ),
        body_text: Some(format!(
            "{} から後に計上した取引です。口座で入金を見て、印を付けてください。選んでまとめて「確かめた」にもできます（HR_HR の記録。HubSpot・シートには書きません）。\n「まだ入っていない」で支払期日を過ぎた分は、業務管理部と CS の「やること」に出ます。印の無い分は、未入金とは扱いません。",
            from.format("%Y-%m-%d")
        )),
        payments: Some(rows),
        warnings,
        ..Default::default()
    })
}

/// シートを読んで照らし、催促の案を出す請求は HubSpot の今のステージで確かめる (D68・D93)。
/// 返すのは (照らした結果, HubSpot で回収前でなくなっていて外した数)。期日を過ぎた入金の行 (J16e) も使う
pub(super) async fn checked(
    ctx: &DraftCtx,
    sheet: &dyn SheetSource,
) -> Result<(Matched, usize), DraftError> {
    let settings = order_settings::billing(ctx);
    let data = source::read_payments(sheet, &settings)
        .await
        .map_err(DraftError)?;
    let matching: MatchSettings = order_settings::read(ctx, &order_settings::MATCH);
    let (cal, today) = (ctx.flow_rules().await.1, ctx.now.date_naive());
    // 組み合わせの探索は重いことがあるので、ほかの処理を止めない所で行う
    let mut m = tokio::task::spawn_blocking(move || work(data, today, &cal, &settings, &matching))
        .await
        .map_err(|_| DraftError("入金を照らせませんでした".into()))?;
    let ids: Vec<String> = m
        .notices
        .iter()
        .filter(|n| n.reminder_text.is_some())
        .map(|n| n.deal_id.clone())
        .collect();
    let stages = match ctx.hubspot() {
        Ok(hs) => source::stage_names(hs, &ids).await.ok(),
        Err(_) => None,
    };
    let dropped = confirm(&mut m.notices, stages.as_ref());
    Ok((m, dropped))
}

/// 期日を過ぎた請求 (J16e の行にする)
pub(crate) struct Overdue {
    /// 入金が無いと言い切れるもの (D68・D93 の条件がそろい、催促の案を出せる)
    pub(crate) ready: Vec<OverdueNotice>,
    /// 言い切れないものの数
    pub(crate) held: usize,
    /// シートで読めなかった行など (件数だけの文。額・会社名は無い)
    pub(crate) warnings: Vec<String>,
}

pub(crate) async fn overdue(
    ctx: &DraftCtx,
    sheet: &dyn SheetSource,
) -> Result<Overdue, DraftError> {
    let (m, dropped) = checked(ctx, sheet).await?;
    to_overdue(m, dropped)
}

fn to_overdue(m: Matched, dropped: usize) -> Result<Overdue, DraftError> {
    if m.data.receivable_rows == 0 {
        // 見出しだけのときに「期日を過ぎた請求は無い」と言わない
        return Err(DraftError(
            "経理のシートの「HubSpot債権」が 0 行で、請求を読めていません".into(),
        ));
    }
    let mut warnings = m.data.warnings;
    if dropped > 0 {
        warnings.push(dropped_note(dropped));
    }
    let (ready, held): (Vec<_>, Vec<_>) = (m.notices.into_iter())
        .partition(|n| n.action == OverdueAction::Reminder && n.reminder_text.is_some());
    Ok(Overdue {
        ready,
        held: held.len(),
        warnings,
    })
}

/// 経理の入金のシート (設定が無い・鍵が無いときは理由の文)
pub(crate) fn sheet() -> Result<SheetsClient, DraftError> {
    let id = std::env::var(source::PAYMENTS_SHEET_ENV)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            DraftError(
                "経理の入金のシートがまだ設定されていないため、入金を確かめられません。催促の案も出していません"
                    .into(),
            )
        })?;
    SheetsClient::from_env_for(id)
        .map_err(|_| DraftError("経理のシートを読む鍵がありません".into()))
}

impl Drafter for Payments {
    fn id(&self) -> &'static str {
        "payments"
    }
    fn label(&self) -> &'static str {
        "入金の確かめと未入金"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J16d"]
    }
    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![&order_settings::BILLING, &order_settings::MATCH]
    }
    fn build<'a>(
        &'a self,
        _task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            let read = match sheet() {
                Ok(sheet) => checked(ctx, &sheet).await,
                Err(e) => Err(e),
            };
            let marks = read_marks(ctx).await;
            match read {
                Ok((mut m, dropped)) => {
                    let paid = marks.as_ref().ok().map(|marks| {
                        (marks.values().filter(|r| r.value == records::PAID))
                            .map(|r| r.deal_id.clone())
                            .collect()
                    });
                    hold_paid(&mut m.notices, paid.as_ref());
                    let mut out = drafts(&m, dropped);
                    let top = match &marks {
                        Ok(marks) => marks_draft(ctx, marks, Some(&m), None).await,
                        Err(e) => Err(DraftError(e.0.clone())),
                    };
                    match top {
                        Ok(d) => out.insert(0, d),
                        Err(e) => out[0].warnings.push(e.0),
                    }
                    Ok(out)
                }
                // シートで照らせなくても、請求ごとの印は入れられる
                Err(e) => Ok(vec![marks_draft(ctx, &marks?, None, Some(e.0)).await?]),
            }
        })
    }
}

#[cfg(test)]
#[path = "payments_tests.rs"]
mod tests;
