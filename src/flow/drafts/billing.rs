//! 4-4 (前半) 請求書の下書き (J16c、翌月の第 1 営業日)。
//!
//! 前の月に「計上済み」に入った取引から作る (今は「MF計上済み」に移っていてもよい)。請求書は送らない・番号は振らない。
//! 分割払いの 2 回目からも漏れないよう、HubSpot の債権管理で、請求日が前の月までなのに「着金待ち」へ動いていない請求も並べる (D199)。

use super::settings::SettingSpec;
use super::*;
use crate::flow::order::billing::{self, yen_text, BillingSettings};
use crate::flow::order::{settings as order_settings, source};
use crate::flow::receivables::{self, By, Receivable};

pub static DRAFTER: Billing = Billing;
const STAGES: [&str; 2] = ["計上済み", "MF計上済み"];

pub struct Billing;

fn draft(
    list: &source::BookedList,
    month: &str,
    settings: &BillingSettings,
) -> Result<FlowDraft, DraftError> {
    let (sources, skipped) = source::invoice_sources(&list.deals);
    let made = billing::draft_invoices(&sources, settings);
    let total: i64 = made.drafts.iter().map(|d| d.total).sum();
    let mut warnings = Vec::new();
    if list.truncated {
        warnings.push("取引が多く、読み取りの上限までしか読めていません".to_string());
    }
    warnings.extend(skipped);
    warnings.extend(made.skipped);
    // 全部の請求書に同じ注意が付くので、文ごとに 1 回だけ出す
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for w in made.drafts.iter().flat_map(|d| &d.warnings) {
        *counts.entry(w).or_default() += 1;
    }
    warnings.extend(counts.iter().map(|(w, n)| format!("{w}（{n} 件）")));
    let text = made
        .drafts
        .iter()
        .map(|d| d.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n----------------------------------------\n\n");
    let files = if text.is_empty() {
        vec![]
    } else {
        vec![FlowDraftFile::new(
            format!("請求書の下書き_{month}.txt"),
            FlowFileKind::Txt,
            text.into_bytes(),
        )?]
    };
    let mut body = format!("{month} に計上した取引の請求書の下書きです。送るのは経理です。\n\n");
    for d in &made.drafts {
        body.push_str(&format!(
            "・{}　{} 円（税込）　期日 {}\n",
            if d.company.trim().is_empty() {
                format!("取引 {}", d.deal_id)
            } else {
                d.company.clone()
            },
            yen_text(d.total),
            d.due_on.format("%Y-%m-%d")
        ));
    }
    Ok(FlowDraft {
        id: "invoices".into(),
        kind: FlowDraftKind::Doc,
        title: format!(
            "請求書の下書き（{} 件・合計 {} 円）",
            made.drafts.len(),
            yen_text(total)
        ),
        body_text: Some(body.trim_end().to_string()),
        files,
        warnings,
        ..Default::default()
    })
}

/// 本文に並べる数の上限 (仮)。全部はファイルに入れる
const SHOWN: usize = 100;

/// 請求日が `until` までの、まだ「着金待ち」へ動いていない請求
fn to_send(
    list: &[Receivable],
    cut: bool,
    until: chrono::NaiveDate,
) -> Result<FlowDraft, DraftError> {
    let line = |r: &Receivable| {
        format!(
            "・請求日 {}　{}",
            r.billed_on.map_or("（なし）".into(), |d| d.to_string()),
            r.line()
        )
    };
    let lines: Vec<String> = list.iter().map(line).collect();
    let mut body = format!(
        "HubSpot の債権管理で、請求日が {until} までなのに「請求書日付入力」「請求書発行」「請求書発送」のままの請求です（分割払いの 2 回目からも入っています）。\n請求書を送ったら、HubSpot で「着金待ち」へ動かしてください。動かさないと、期日を過ぎても「やること」に出ません。\n"
    );
    for l in lines.iter().take(SHOWN) {
        body.push_str(&format!("\n{l}"));
    }
    if lines.is_empty() {
        body.push_str("\n残っている請求はありません。");
    }
    if lines.len() > SHOWN {
        body.push_str(&format!(
            "\n（ほかに {} 件。全部はファイルに入れています）",
            lines.len() - SHOWN
        ));
    }
    Ok(FlowDraft {
        id: "to-send".into(),
        kind: FlowDraftKind::Checklist,
        title: format!("着金待ちへ動かす請求（{} 件）", list.len()),
        body_text: Some(body),
        files: if lines.len() > SHOWN {
            vec![FlowDraftFile::new(
                format!("着金待ちへ動かす請求_{until}.txt"),
                FlowFileKind::Txt,
                lines.join("\n").into_bytes(),
            )?]
        } else {
            vec![]
        },
        warnings: (cut.then(|| "請求が多く、読み取りの上限までしか読めていません".to_string()))
            .into_iter()
            .collect(),
        ..Default::default()
    })
}

impl Drafter for Billing {
    fn id(&self) -> &'static str {
        "billing"
    }
    fn label(&self) -> &'static str {
        "請求書の下書き"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J16c"]
    }
    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![&order_settings::MONEY, &order_settings::BILLING]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            let (from, to) = source::month_range(super::accounting_file::task_month(task)?, 1);
            let hs = ctx.hubspot()?;
            let stages = super::accounting_file::stage_ids(hs, &STAGES).await?;
            let list = source::booked_between(hs, &stages[0], &stages[1], (from, to)).await?;
            let mut out = vec![draft(
                &list,
                &from.format("%Y-%m").to_string(),
                &order_settings::billing(ctx),
            )?];
            let left = match receivables::stages(hs).await {
                Ok(Some(s)) => (receivables::before_billing(hs, &s, By::Billed, to).await).ok(),
                _ => None,
            };
            match left {
                Some((list, cut)) => out.push(to_send(&list, cut, to)?),
                None => out[0].warnings.push(
                    "HubSpot の債権管理を読めなかったので、「着金待ち」へ動かす請求を並べられません".into(),
                ),
            }
            Ok(out)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 前の月の分を_番号を振らずに下書きにする() {
        let list = source::BookedList {
            deals: vec![source::Booked {
                deal_id: "1".into(),
                company: "株式会社架空".into(),
                plan: "架空プラン".into(),
                amount: Some(110_000),
                entered: "2026-12-03".parse().ok(),
                stage: String::new(),
            }],
            truncated: false,
        };
        let d = draft(&list, "2026-12", &BillingSettings::default()).unwrap();
        assert!(
            d.title.contains("1 件") && d.title.contains("110,000"),
            "{}",
            d.title
        );
        assert_eq!(d.files[0].name, "請求書の下書き_2026-12.txt");
        assert!(d
            .warnings
            .iter()
            .any(|w| w.contains("請求書番号がありません")));
        assert!(d.would_send.is_empty() && d.mail.is_none());
        let (a, b) = source::month_range("2027-01-04".parse().unwrap(), 1);
        assert_eq!(
            (a.to_string(), b.to_string()),
            ("2026-12-01".into(), "2026-12-31".into())
        );
    }
}
