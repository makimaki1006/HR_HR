//! 4-3 会計ソフトに取り込むファイル (J16b、月末の 3 営業日前)。
//!
//! 「計上待ち」「計上済み」にいる取引を HubSpot から読み、CSV にする。会計ソフトには登録しない (経理が取り込む)。

use super::settings::SettingSpec;
use super::*;
use crate::flow::order::accounting_file::{self, AccountingFile};
use crate::flow::order::{billing::yen_text, settings as order_settings, source};

pub static DRAFTER: Accounting = Accounting;
const STAGES: [&str; 2] = ["計上待ち", "計上済み"];

pub struct Accounting;

fn draft(
    list: &source::BookedList,
    settings: &accounting_file::AccountingSettings,
) -> Result<FlowDraft, DraftError> {
    let (entries, skipped) = source::accounting_entries(&list.deals);
    let file: AccountingFile = accounting_file::build(&entries, settings);
    let mut warnings = Vec::new();
    if list.truncated {
        warnings.push(
            "取引が多く、読み取りの上限までしか読めていません。このファイルは使わないでください"
                .to_string(),
        );
    }
    warnings.push(
        "計上月の項目が HubSpot に無いので、今のステージに入った日の月で代わりにしています".into(),
    );
    warnings.extend(skipped);
    warnings.extend(file.warnings.iter().cloned());
    let mut body = format!(
        "計上待ち・計上済みの取引 {} 件のうち、{} 件をファイルにしました。\n合計 {} 円（うち消費税 {} 円）\n\n列の形: {}\n",
        list.deals.len(),
        file.count,
        yen_text(file.total),
        yen_text(file.tax_total),
        file.format_source
    );
    if !file.undecided.is_empty() {
        body.push_str("\n空のままの列:\n");
        for u in &file.undecided {
            body.push_str(&format!("・{}: {}\n", u.column, u.reason));
        }
    }
    // 途中までしか読めていないファイルは渡さない
    let files = if file.count == 0 || list.truncated {
        vec![]
    } else {
        vec![FlowDraftFile::new(
            file.file_name.clone(),
            FlowFileKind::Csv,
            file.bytes(),
        )?]
    };
    Ok(FlowDraft {
        id: "file".into(),
        kind: FlowDraftKind::File,
        title: format!(
            "会計ソフトに取り込むファイル（{} 件・合計 {} 円）",
            file.count,
            yen_text(file.total)
        ),
        body_text: Some(body.trim_end().to_string()),
        files,
        warnings,
        ..Default::default()
    })
}

/// 名前のステージの ID。1 つでも見つからなければ断る (足りない一覧で合計を出さない)
pub(super) async fn stage_ids(
    hs: &crate::hubspot::HubSpotClient,
    names: &[&str],
) -> Result<Vec<String>, DraftError> {
    let all = source::stages(hs).await?;
    names
        .iter()
        .map(|n| {
            source::stage_id(&all, n).ok_or_else(|| {
                DraftError(format!(
                    "HubSpot の計上に「{n}」というステージが見つからないため、作れません"
                ))
            })
        })
        .collect()
}

impl Drafter for Accounting {
    fn id(&self) -> &'static str {
        "accounting_file"
    }
    fn label(&self) -> &'static str {
        "会計ソフトのファイル"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J16b"]
    }
    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![&order_settings::MONEY, &order_settings::ACCOUNTING]
    }
    fn build<'a>(
        &'a self,
        _task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            let hs = ctx.hubspot()?;
            let stages = stage_ids(hs, &STAGES).await?;
            let list = source::booked(hs, &stages, None).await?;
            Ok(vec![draft(&list, &order_settings::accounting(ctx))?])
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deal(id: &str, amount: Option<i64>, entered: &str) -> source::Booked {
        source::Booked {
            deal_id: id.into(),
            company: "株式会社架空".into(),
            plan: "架空プラン".into(),
            amount,
            entered: entered.parse().ok(),
        }
    }

    #[test]
    fn 件数と合計とファイルを出し_出せない取引は理由を出す() {
        let mut list = source::BookedList {
            deals: vec![
                deal("1", Some(110_000), "2026-12-03"),
                deal("2", Some(220_000), "2026-12-20"),
                deal("3", None, "2026-12-20"),
            ],
            truncated: false,
        };
        let d = draft(&list, &Default::default()).unwrap();
        assert!(
            d.title.contains("2 件") && d.title.contains("330,000"),
            "{}",
            d.title
        );
        assert_eq!(d.files.len(), 1);
        assert!(d
            .warnings
            .iter()
            .any(|w| w.starts_with("取引 3: 売上額が空")));
        assert_eq!(d.audience, FlowAudience::Owner);
        // 読み切れていないファイルは渡さない
        list.truncated = true;
        assert!(draft(&list, &Default::default()).unwrap().files.is_empty());
    }
}
