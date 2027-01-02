//! 人が選んだ口座の明細の CSV を、HubSpot の債権管理と照らす (J16d)。
//!
//! 入金が済んだかの正は HubSpot の債権管理 (D196)。CSV も結果もどこにも残さず、HubSpot にも書かない。
//! 出すのは一覧だけで、催促の案は作らない (CSV は一部の期間だけのことがあり、入金が無いと言い切れないため)。

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::flow::detect::BusinessCalendar;
use crate::flow::hand::is_overdue;
use crate::flow::order::billing::BillingSettings;
use crate::flow::order::deposits_csv::Statement;
use crate::flow::order::payments::{self, match_deposits_until, MatchSettings, Verdict};
use crate::flow::receivables::{self, By, Kind, Receivable, Stages};
use crate::hubspot::{HubSpotClient, HubSpotError};

/// 照らした入金 1 件がどれに当たるか
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum FlowDepositGroup {
    /// 請求と合っていて、HubSpot はまだ着金済みでない
    ToMove,
    /// 決めきれない (候補つき)
    Review,
    /// 合う請求が無い
    None,
    /// 請求と合っていて、HubSpot も着金済み
    Settled,
}

/// 債権管理の請求 1 件
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct FlowBill {
    pub company: String,
    /// 請求金額 (税込。表示の形)
    pub amount: String,
    pub stage: String,
    pub due_on: Option<String>,
    pub invoice_no: Option<String>,
    /// 入金 − 請求など、確かめる所 (無ければ空)
    pub note: String,
    pub hubspot_url: String,
}

/// 入金 1 件
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct FlowDepositRow {
    /// CSV の何行目か
    pub line: String,
    pub on: String,
    pub payer: String,
    pub amount: String,
    pub group: FlowDepositGroup,
    /// どう照らしたか
    pub reason: String,
    pub bills: Vec<FlowBill>,
}

/// 照らした結果
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct FlowDepositCheck {
    pub from: Option<String>,
    pub until: Option<String>,
    /// 使った列
    pub columns: String,
    pub rows: Vec<FlowDepositRow>,
    /// 期日を過ぎていて、この明細に入金が見つからない請求
    pub late: Vec<FlowBill>,
    /// 入金の行を読み切れていないため、`late` を出さない理由。出すときは None
    pub late_hidden: Option<String>,
    pub warnings: Vec<String>,
}

fn bill(r: &Receivable, note: String) -> FlowBill {
    FlowBill {
        company: r.company.clone(),
        amount: r.amount_text(),
        stage: r.stage.clone(),
        due_on: r.due_on.map(|d| d.to_string()),
        invoice_no: r.invoice_no.clone(),
        note,
        hubspot_url: crate::hubspot::deep_link::record_url(
            &crate::hubspot::deep_link::hubspot_portal_id(),
            crate::hubspot::RecordType::Deal,
            &r.id,
        ),
    }
}

/// 照らす相手の請求を読む: 着金待ち・未入金の全部、請求日が来ているのに動いていないもの、
/// 明細の期間に着金済みになったもの
pub(crate) async fn bills(
    hs: &HubSpotClient,
    stages: &Stages,
    from: NaiveDate,
    today: NaiveDate,
) -> Result<(Vec<Receivable>, bool), HubSpotError> {
    let (mut all, a) = receivables::open(hs, stages, &mut Default::default()).await?;
    let (before, b) = receivables::before_billing(hs, stages, By::Billed, today).await?;
    let (paid, c) = receivables::paid_since(hs, stages, from).await?;
    all.extend(before);
    all.extend(paid);
    let mut seen = HashSet::new();
    all.retain(|r| seen.insert(r.id.clone()));
    Ok((all, a || b || c))
}

/// 明細と請求を照らす (純粋)。`until` を過ぎたら計算をやめて None
#[allow(clippy::too_many_arguments)]
pub(crate) fn check(
    s: &Statement,
    bills: &[Receivable],
    cut: bool,
    today: NaiveDate,
    cal: &BusinessCalendar,
    settings: &BillingSettings,
    matching: &MatchSettings,
    until: Instant,
) -> Option<FlowDepositCheck> {
    let by_id: HashMap<&str, &Receivable> = bills.iter().map(|r| (r.id.as_str(), r)).collect();
    let no_amount = bills.iter().filter(|r| r.amount.is_none()).count();
    let list: Vec<payments::Receivable> = (bills.iter())
        .filter_map(|r| {
            Some(payments::Receivable {
                deal_id: r.id.clone(),
                company: r.company.clone(),
                amount: r.amount?,
                invoice_no: r.invoice_no.clone(),
                billing_month: r.billed_on.map(|d| d.format("%Y-%m").to_string()),
                due_on: r.due_on,
                issued_on: r.billed_on,
                ..Default::default()
            })
        })
        .collect();
    let rep = match_deposits_until(&s.deposits, &list, matching, until)?;
    let deposits: HashMap<&str, &payments::Deposit> =
        s.deposits.iter().map(|d| (d.id.as_str(), d)).collect();
    let mut rows: Vec<FlowDepositRow> = (rep.results.iter())
        .filter_map(|r| {
            let d = deposits.get(r.deposit_id.as_str())?;
            let of: Vec<&Receivable> = (r.deal_ids.iter())
                .filter_map(|id| by_id.get(id.as_str()).copied())
                .collect();
            let (group, bills) = match r.verdict {
                Verdict::Matched => {
                    let done = of.iter().all(|b| b.kind == Kind::Paid);
                    let group = if done {
                        FlowDepositGroup::Settled
                    } else {
                        FlowDepositGroup::ToMove
                    };
                    (group, of.iter().map(|b| bill(b, String::new())).collect())
                }
                Verdict::Review => {
                    let list = (r.candidates.iter().take(5))
                        .filter_map(|c| Some(bill(by_id.get(c.deal_id.as_str())?, c.note.clone())));
                    (FlowDepositGroup::Review, list.collect())
                }
                Verdict::Unmatched => (FlowDepositGroup::None, vec![]),
            };
            Some(FlowDepositRow {
                line: d.id.clone(),
                on: d.date.to_string(),
                payer: d.payer_name.clone(),
                amount: format!("{} 円", crate::flow::order::billing::yen_text(d.amount)),
                group,
                reason: r.kind.label().into(),
                bills,
            })
        })
        .collect();
    let order = |g: FlowDepositGroup| match g {
        FlowDepositGroup::ToMove => 0,
        FlowDepositGroup::Review => 1,
        FlowDepositGroup::None => 2,
        FlowDepositGroup::Settled => 3,
    };
    rows.sort_by(|a, b| (order(a.group), &a.on).cmp(&(order(b.group), &b.on)));

    // 期日までを明細が含む請求だけ「見つからない」と言う
    let mut late: Vec<(&Receivable, String)> = (rep.unpaid.iter())
        .filter_map(|u| Some((by_id.get(u.deal_id.as_str()).copied()?, u)))
        .filter(|(r, _)| r.kind != Kind::Paid)
        .filter(|(r, _)| {
            r.due_on.is_some_and(|d| {
                is_overdue(d, today, cal, settings) && s.range.is_some_and(|(_, to)| d < to)
            })
        })
        .map(|(r, u)| {
            let mut notes = Vec::new();
            if !u.pending_deposit_ids.is_empty() {
                notes.push("入金の候補があります（上の「決めきれない入金」）".to_string());
            }
            if let Some(d) = r.waits_until(today) {
                notes.push(format!("約束日 {d} まで待つ"));
            }
            if (r.billed_on.zip(s.range)).is_none_or(|(b, (from, _))| b < from) {
                notes.push(
                    "明細の始まりより前に請求しているので、その前に払われているかもしれません"
                        .into(),
                );
            }
            (r, notes.join("。"))
        })
        .collect();
    late.sort_by_key(|(r, _)| (r.due_on, r.company.clone()));
    let late_hidden = if s.unknown > 0 {
        Some(format!(
            "入金か出金か分からない行が {} 行あるので、入金が無い請求は出していません",
            s.unknown
        ))
    } else if s.unread > 0 {
        Some(format!(
            "日付か金額を読めない行が {} 行あるので、入金が無い請求は出していません",
            s.unread
        ))
    } else if s.deposits.is_empty() {
        Some("入金の行が 1 行も読めていないので、入金が無い請求は出していません".to_string())
    } else {
        None
    };
    if late_hidden.is_some() {
        late.clear();
    }

    let mut warnings = s.warnings.clone();
    warnings.extend(rep.notes);
    if cut {
        warnings.push("請求が多く、読み取りの上限までしか照らしていません".into());
    }
    if no_amount > 0 {
        warnings.push(format!(
            "請求金額を読めない請求が {no_amount} 件あり、照らしていません"
        ));
    }
    Some(FlowDepositCheck {
        from: s.range.map(|(a, _)| a.to_string()),
        until: s.range.map(|(_, b)| b.to_string()),
        columns: s.columns.clone(),
        rows,
        late: late.into_iter().map(|(r, n)| bill(r, n)).collect(),
        late_hidden,
        warnings,
    })
}

pub(crate) fn export_ts(cfg: &ts_rs::Config) {
    FlowDepositCheck::export_all(cfg).expect("export FlowDepositCheck");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::receivables::tests::bill_of;

    #[test]
    fn 合った入金はhubspotがまだかで分け_期日を過ぎて見つからない請求を並べる() {
        let csv = "取引日,入金額,取引内容\n\
                   2026-12-25,110000,カ)カクウミドリ\n2026-12-25,220000,カ)カクウソラ\n2026-12-26,999,ナゾ\n2027-01-10,1,ナゾ\n";
        let s = crate::flow::order::deposits_csv::read(csv.as_bytes()).unwrap();
        // (番号, 会社, 金額, ステージ, 期日)
        let bills = [
            bill_of(
                "1",
                "株式会社カクウミドリ",
                110_000,
                "52019783",
                "2026-12-31",
            ),
            bill_of("2", "株式会社カクウソラ", 220_000, "52019785", "2026-12-31"),
            bill_of("3", "株式会社カクウウミ", 330_000, "52019783", "2026-12-31"),
            bill_of("4", "株式会社カクウヤマ", 440_000, "52019783", "2027-01-31"),
        ];
        let run = |s: &Statement| {
            check(
                s,
                &bills,
                false,
                "2027-02-10".parse().unwrap(),
                &BusinessCalendar::default(),
                &BillingSettings::default(),
                &MatchSettings::default(),
                Instant::now() + std::time::Duration::from_secs(60),
            )
            .unwrap()
        };
        let c = run(&s);
        let of = |line: &str| c.rows.iter().find(|r| r.line == line).unwrap();
        assert_eq!(of("2 行目").group, FlowDepositGroup::ToMove);
        assert_eq!(of("2 行目").bills[0].company, "株式会社カクウミドリ");
        assert_eq!(of("3 行目").group, FlowDepositGroup::Settled);
        assert_eq!(of("4 行目").group, FlowDepositGroup::None);
        // 着金済みの請求と、明細が期日まで届いていない請求は「見つからない」に入れない
        let late: Vec<&str> = c.late.iter().map(|b| b.company.as_str()).collect();
        assert_eq!(late, ["株式会社カクウウミ"]);
        assert_eq!(c.late_hidden, None);
        // 区分が読めない行がある・入金が 1 行も無いときは、入金が無いと言い切らない
        let odd = run(&Statement {
            unknown: 1,
            ..s.clone()
        });
        assert!(odd.late.is_empty() && odd.late_hidden.is_some());
        let unread = run(&Statement {
            unread: 2,
            ..s.clone()
        });
        assert!(unread.late.is_empty());
        assert!(unread.late_hidden.unwrap().contains("2 行"));
        let none = run(&Statement {
            deposits: vec![],
            ..s
        });
        assert!(none.late.is_empty() && none.late_hidden.is_some());
    }
}
