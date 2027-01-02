//! 4-4 (前半) 請求書の下書き (J16c、翌月の第 1 営業日)。
//!
//! HubSpot の債権管理で、請求日が前の月の請求 (支払い 1 回分ごと) から作る。金額 (税込)・期日・番号は債権管理の値を使う。
//! 送った・入金済みの請求は入れない。送ったか分からない請求は、下書きにせず「送ったか確かめる」に並べる。
//! 請求書は送らない・番号は振らない。前の月に計上したのに債権が 1 件も無い取引は、名前を並べて知らせる。
//! 分割払いの 2 回目からも漏れないよう、HubSpot の債権管理で、請求日が前の月までなのに「着金待ち」へ動いていない請求も並べる (D199)。

use super::settings::SettingSpec;
use super::*;
use crate::flow::order::billing::{self, yen_text, BillingSettings};
use crate::flow::order::{settings as order_settings, source};
use crate::flow::receivables::{self, By, Receivable, Sent};

pub static DRAFTER: Billing = Billing;
const STAGES: [&str; 2] = ["計上済み", "MF計上済み"];

pub struct Billing;

/// 送ったか分からない請求の一覧。無ければ None
fn unsure(list: &[Receivable], month: &str) -> Option<FlowDraft> {
    let lines: Vec<String> = (list.iter())
        .filter(|r| r.sent() == Sent::Unsure)
        .map(|r| {
            format!(
                "・{}　今のステージ「{}」　番号 {}",
                r.line(),
                r.stage,
                r.invoice_no.as_deref().unwrap_or("なし")
            )
        })
        .collect();
    (!lines.is_empty()).then(|| FlowDraft {
        id: "unsure".into(),
        kind: FlowDraftKind::Checklist,
        title: format!("送ったか確かめる請求（{} 件）", lines.len()),
        body_text: Some(format!(
            "請求日が {month} で、請求書をもう送ったか分からない請求です（「請求書発送」にいるか、請求書番号が入っています）。二重に送らないよう、下書きには入れていません。\n送ってあれば、HubSpot で「着金待ち」へ動かしてください。まだなら、送ってください。\n\n{}",
            lines.join("\n")
        )),
        ..Default::default()
    })
}

/// まだ送っていない請求だけを下書きにする
fn draft(
    all: &[Receivable],
    cut: bool,
    month: &str,
    settings: &BillingSettings,
) -> Result<FlowDraft, DraftError> {
    let of = |s: Sent| all.iter().filter(|r| r.sent() == s).cloned().collect();
    let (list, sent): (Vec<Receivable>, Vec<Receivable>) = (of(Sent::No), of(Sent::Yes));
    let (sources, skipped) = source::invoice_sources(&list);
    let made = billing::draft_invoices(&sources, settings);
    let total: i64 = made.drafts.iter().map(|d| d.total).sum();
    let mut warnings = Vec::new();
    if cut {
        warnings.push("請求が多く、読み取りの上限までしか読めていません".to_string());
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
    let mut body = format!("HubSpot の債権管理で、請求日が {month} の、まだ送っていない請求です。送るのは経理です（HR_HR からは送りません）。\n");
    if !sent.is_empty() {
        body.push_str(&format!(
            "もう送った・入金済みの {} 件（「着金待ち」「未入金」「着金済み」など）は入れていません。\n",
            sent.len()
        ));
    }
    body.push('\n');
    for d in &made.drafts {
        body.push_str(&format!(
            "・{}　{} 円（税込）　期日 {}　番号 {}\n",
            if d.company.trim().is_empty() {
                format!("取引 {}", d.deal_id)
            } else {
                d.company.clone()
            },
            yen_text(d.total),
            d.due_on.format("%Y-%m-%d"),
            d.invoice_no.as_deref().unwrap_or("未記入")
        ));
    }
    Ok(FlowDraft {
        id: "invoices".into(),
        kind: FlowDraftKind::Doc,
        title: format!(
            "まだ送っていない請求書の下書き（{} 件・合計 {} 円）",
            made.drafts.len(),
            yen_text(total)
        ),
        body_text: Some(body.trim_end().to_string()),
        files,
        warnings,
        ..Default::default()
    })
}

/// 計上したのに、債権管理に請求が 1 件も無い取引の知らせ
fn no_receivable(deals: &[source::Booked], has: impl Fn(&str) -> bool) -> Option<String> {
    let names: Vec<&str> = (deals.iter())
        .filter(|d| !has(&d.deal_id))
        .map(|d| d.company.as_str())
        .collect();
    let more = names.len().saturating_sub(10);
    (!names.is_empty()).then(|| {
        format!(
            "この月に計上したのに、債権管理に請求が 1 件も無い取引が {} 件あります（{}{}）。下書きに入っていません",
            names.len(),
            names[..names.len() - more].join("・"),
            if more > 0 { format!("・ほか {more} 件") } else { String::new() }
        )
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
            let Some(rs) = receivables::stages(hs).await? else {
                return Err(DraftError(
                    "HubSpot の「債権管理」のステージが見つからないため、請求書の下書きを作れません"
                        .into(),
                ));
            };
            let (list, cut) = receivables::billed_between(hs, &rs, (from, to)).await?;
            let mut first = draft(
                &list,
                cut,
                &from.format("%Y-%m").to_string(),
                &order_settings::billing(ctx),
            )?;
            // 計上したのに請求が作られていない取引 (HubSpot のワークフローが動いていないなど)
            let booked = source::booked_between(hs, &stages[0], &stages[1], (from, to)).await?;
            let ids: Vec<String> = booked.deals.iter().map(|d| d.deal_id.clone()).collect();
            match receivables::with_any(hs, &rs, &ids).await {
                Ok(there) => first
                    .warnings
                    .extend(no_receivable(&booked.deals, |id| there.contains(id))),
                Err(_) => first
                    .warnings
                    .push("計上したのに請求が無い取引があるかは、確かめられませんでした".into()),
            }
            let (left, cut) = receivables::before_billing(hs, &rs, By::Billed, to).await?;
            let month = from.format("%Y-%m").to_string();
            Ok(std::iter::once(first)
                .chain(unsure(&list, &month))
                .chain([to_send(&left, cut, to)?])
                .collect())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 前の月の分を_番号を振らずに下書きにする() {
        use crate::flow::receivables::tests::bill_of;
        // 請求金額 (税込)・期日は債権管理の値
        let list = [bill_of(
            "1",
            "株式会社架空",
            110_000,
            "52019780",
            "2026-12-31",
        )];
        let d = draft(&list, false, "2026-11", &BillingSettings::default()).unwrap();
        let text = String::from_utf8(d.files[0].content().to_vec()).unwrap();
        for want in [
            "小計（税抜）: 100,000 円",
            "合計（税込）: 110,000 円",
            "期日: 2026-12-31",
            "登録番号: （未記入）",
            "請求書番号: （未記入）",
        ] {
            assert!(text.contains(want), "{want}: {text}");
        }
        assert!(
            d.title.contains("1 件") && d.title.contains("110,000"),
            "{}",
            d.title
        );
        assert_eq!(d.files[0].name, "請求書の下書き_2026-11.txt");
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

    #[test]
    fn 送った請求は下書きに入れず_分からないものは分けて出す() {
        use crate::flow::receivables::tests::bill_of;
        let bill = |id: &str, company: &str, stage: &str| {
            bill_of(id, company, 110_000, stage, "2026-12-31")
        };
        let mut numbered = bill("7", "架空番号", "52019780");
        numbered.invoice_no = Some("900".into());
        let list = [
            bill("1", "架空日付", "52019780"),
            bill("2", "架空発行", "52019781"),
            bill("3", "架空発送", "52019782"),
            bill("4", "架空待ち", "52019783"),
            bill("5", "架空未入金", "52019784"),
            bill("6", "架空着金", "52019785"),
            numbered,
        ];
        let d = draft(&list, false, "2026-11", &BillingSettings::default()).unwrap();
        assert!(d.title.contains("2 件・合計 220,000 円"), "{}", d.title);
        let body = d.body_text.unwrap();
        assert!(body.contains("入金済みの 3 件"), "{body}");
        let file = String::from_utf8(d.files[0].content().to_vec()).unwrap();
        for text in [&body, &file] {
            assert!(
                text.contains("架空日付") && text.contains("架空発行"),
                "{text}"
            );
            for no in ["架空発送", "架空待ち", "架空未入金", "架空着金", "架空番号"]
            {
                assert!(!text.contains(no), "{no}: {text}");
            }
        }
        let u = unsure(&list, "2026-11").unwrap();
        assert!(u.title.contains("2 件"), "{}", u.title);
        let body = u.body_text.unwrap();
        assert!(
            body.contains("架空発送") && body.contains("番号 900"),
            "{body}"
        );
        assert!(unsure(&list[..2], "2026-11").is_none());
    }

    #[test]
    fn 計上したのに請求が無い取引だけを名前で知らせる() {
        let deal = |id: &str| source::Booked {
            deal_id: id.into(),
            company: format!("架空{id}"),
            plan: String::new(),
            amount: Some(1),
            entered: None,
            stage: "a".into(),
        };
        let deals: Vec<_> = (0..12).map(|i| deal(&i.to_string())).collect();
        assert_eq!(no_receivable(&deals, |_| true), None);
        let t = no_receivable(&deals, |id| id == "0").unwrap();
        assert!(
            t.contains("11 件") && t.contains("架空1・") && t.contains("ほか 1 件"),
            "{t}"
        );
    }
}
