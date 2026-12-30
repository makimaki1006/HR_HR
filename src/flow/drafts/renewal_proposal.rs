//! 2-12 満了 60 日前で継続のヨミが無い案件に、継続の提案の 1 枚の下書きを添える。
//!
//! - 数は [`contract_numbers`]（2-11 と共有）。契約期間の応募・採用・費用だけを使う。
//! - **金額は提案しない**（取引の今の金額を書くだけ）。顧客には出さない。AI は呼ばない。
//! - 数が読めない項目は空にして「読めませんでした」と書く。0 件と読めなかったを必ず分ける。
//! - 費用が無い媒体・求人は合計に入れず、入れなかったことを書く。
//! - 応募 1 件あたりの費用は、**費用を全部の求人で読めたときだけ**出す（一部だけで割った数を出さない）。
//! - 議事の要点は応募者の名前が入ることがあるので、**貼る前に必ず伏せる**（[`mask_quote`]）。
//!
//! ## 画面
//! 共通の見せ方（`DraftPanel`）で足りるので、専用の画面は作らない。

use chrono::NaiveDate;
use serde_json::json;

use super::contract_numbers::{self, mask_quote, Cost, Count, DealFacts};
use super::settings::{check_text, fill, SettingSpec};
use super::*;

const QUOTE_CHARS: usize = 120;

pub static DRAFTER: RenewalProposal = RenewalProposal;
static PLAN_LINES: SettingSpec = SettingSpec {
    key: "renewal_proposal.plan_lines",
    label:
        "次の期間の計画の案（1 行 1 つ。{応募} {採用} {面接} {費用} {応募あたり費用} を差し込める）",
    default: || {
        json!(
            "今の求人と掲載の進め方を続ける（応募 {応募}・採用 {採用}・費用 {費用}）\n応募から面接・採用への歩留まりを上げる（面接 {面接}）\n次の期間の目標と金額は、CS とマネージャーが決める"
        )
    },
    check: check_text,
};

pub struct RenewalProposal;

impl Drafter for RenewalProposal {
    fn id(&self) -> &'static str {
        "renewal_proposal"
    }

    fn label(&self) -> &'static str {
        "継続の提案の下書き"
    }

    fn junctions(&self) -> &'static [&'static str] {
        &["J24"]
    }

    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![&PLAN_LINES]
    }

    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            let facts = contract_numbers::read(ctx, &task.object_id).await?;
            let today = ctx.now.date_naive();
            let mut warnings = facts.unread.clone();

            // 契約期間。読めなければ期間の数えない（推測で埋めない）。
            let period = match (facts.contract_start, facts.contract_end) {
                (Some(from), Some(to)) if from <= to => Some((from, to)),
                _ => {
                    warnings.push(
                        "契約開始日か契約満了日が読めなかったため、契約期間の数を数えられません"
                            .into(),
                    );
                    None
                }
            };
            let applications = match period {
                Some((from, to)) => facts.applications_between(from, to),
                None => Count::unread("契約期間が決まらないため"),
            };
            let cost = match period {
                Some((from, to)) => facts.cost_between(from, to),
                None => Cost {
                    total: None,
                    lines: Vec::new(),
                    notes: vec!["契約期間が決まらないため、費用は数えられません".into()],
                },
            };
            for line in &cost.lines {
                for why in &line.why {
                    warnings.push(format!("{} の費用: {why}", line.media.label()));
                }
            }
            let per_application = per_application(&cost, &applications);

            // 議事の要点（前回の MTG）。読めなかった・記録が無いを分けて書く。
            let (minutes, minutes_section) = match contract_numbers::mtg_events_of(&task.object_id)
                .await
            {
                Ok(events) => {
                    let usable = contract_numbers::usable_mtg_events(&events, today);
                    match usable.last() {
                        Some((date, event)) => {
                            let points = points_of(event);
                            let section = if points.is_empty() {
                                format!("（{date} の MTG）要点の記録がありません\n")
                            } else {
                                let mut text = format!("（{date} の MTG）\n");
                                for point in &points {
                                    text.push_str(&format!("・{point}\n"));
                                }
                                text
                            };
                            (Some((*date, points)), section)
                        }
                        None => (None, "前回の MTG の記録がありません\n".to_string()),
                    }
                }
                Err(reason) => {
                    tracing::warn!(%reason, "flow renewal_proposal: MTG の記録を読めませんでした");
                    warnings.push("議事の要点（コンサルKPI のシート）を読めませんでした".into());
                    (None, "読めませんでした\n".to_string())
                }
            };

            let plan = plan_lines(ctx, &applications, &facts, &cost, &per_application, today);
            let body = body_text(
                &facts,
                period,
                &applications,
                &cost,
                &per_application,
                &minutes_section,
                &plan,
                today,
            );
            let mut sources = vec![FlowDraftSource {
                label: "案件（HubSpot の取引）".into(),
                url: Some(task.hubspot_url.clone()),
                quote: facts.name.clone(),
                at: None,
                // 議事・取引名を含むので、担当と管理者だけ
                audience: FlowAudience::Owner,
            }];
            if let Some((date, points)) = &minutes {
                sources.push(FlowDraftSource {
                    label: format!("前回の MTG の議事（{date}）"),
                    url: None,
                    quote: points.first().cloned(),
                    at: Some(date.to_string()),
                    // 議事・取引名を含むので、担当と管理者だけ
                    audience: FlowAudience::Owner,
                });
            }

            Ok(vec![FlowDraft {
                id: "proposal".into(),
                kind: FlowDraftKind::Doc,
                title: "継続の提案の 1 枚".into(),
                body_text: Some(body),
                fields: fields(
                    &facts,
                    period,
                    &applications,
                    &cost,
                    &per_application,
                    today,
                ),
                sources,
                warnings,
                ..Default::default()
            }])
        })
    }
}

/// 応募 1 件あたりの費用。費用も応募も全部読めて、応募が 1 件以上あるときだけ出す。
fn per_application(cost: &Cost, applications: &Count) -> Result<i64, String> {
    let Some(total) = cost.total else {
        return Err("費用を読めなかったため".into());
    };
    if cost.lines.iter().any(|line| line.counted != line.listings) {
        return Err("費用を読めた求人が一部のため（一部だけで割った数は出しません）".into());
    }
    match applications.value {
        None => Err("応募数が読めなかったため".into()),
        Some(0) => Err("応募が 0 件のため".into()),
        Some(n) => Ok(total / n),
    }
}

/// 議事の要点（やること・顧客の懸念・前向きシグナル）。**伏せてから**使う。
fn points_of(event: &serde_json::Value) -> Vec<String> {
    [
        ("やること", "todo"),
        ("顧客の懸念", "concern"),
        ("前向きシグナル", "positive"),
    ]
    .iter()
    .filter_map(|(label, key)| {
        let text = event[*key]
            .as_str()
            .map(str::trim)
            .filter(|t| !t.is_empty())?;
        Some(format!("{label}: {}", mask_quote(text, QUOTE_CHARS)))
    })
    .collect()
}

fn plan_lines(
    ctx: &DraftCtx,
    applications: &Count,
    facts: &DealFacts,
    cost: &Cost,
    per_application: &Result<i64, String>,
    today: NaiveDate,
) -> Vec<String> {
    let template = ctx.setting(&PLAN_LINES);
    let template = template.as_str().unwrap_or_default();
    let values = [
        ("応募", applications.text("件")),
        ("採用", count_text(facts.hires, "件")),
        ("面接", count_text(facts.interviews, "件")),
        ("費用", yen_text(cost.total)),
        (
            "応募あたり費用",
            match per_application {
                Ok(v) => format!("{v} 円"),
                Err(why) => format!("出せません（{why}）"),
            },
        ),
    ];
    let filled: Vec<String> = template
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            fill(
                line,
                &values
                    .iter()
                    .map(|(k, v)| (*k, v.as_str()))
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    if filled.is_empty() {
        return vec![format!(
            "（計画の設定が空です。{today} 時点で人が書いてください）"
        )];
    }
    filled
}

fn count_text(value: Option<f64>, unit: &str) -> String {
    match value {
        Some(v) => format!("{} {unit}", v.round()),
        None => "読めませんでした".to_string(),
    }
}

fn yen_text(value: Option<i64>) -> String {
    match value {
        Some(v) => format!("{v} 円"),
        None => "読めませんでした".to_string(),
    }
}

fn period_text(period: Option<(NaiveDate, NaiveDate)>) -> String {
    match period {
        Some((from, to)) => format!("{from} 〜 {to}"),
        None => "読めませんでした".to_string(),
    }
}

fn fields(
    facts: &DealFacts,
    period: Option<(NaiveDate, NaiveDate)>,
    applications: &Count,
    cost: &Cost,
    per_application: &Result<i64, String>,
    today: NaiveDate,
) -> Vec<FlowDraftField> {
    let mut fields = vec![
        FlowDraftField {
            label: "契約期間".into(),
            current: None,
            proposed: Some(period_text(period)),
            source: "取引の契約開始日・契約満了日".into(),
        },
        FlowDraftField {
            label: "応募（契約期間）".into(),
            current: None,
            proposed: Some(applications.text("件")),
            source: format!(
                "案件の応募 計 {} 件（期間外も含む）を応募日で数える。求人票 {} 件",
                facts.applications.len(),
                facts.listing_count()
            ),
        },
        FlowDraftField {
            label: "採用（取引の累計）".into(),
            current: None,
            proposed: Some(count_text(facts.hires, "件")),
            source: format!("取引の項目（{today} 時点。期間の数ではありません）"),
        },
        FlowDraftField {
            label: "面接（取引の累計）".into(),
            current: None,
            proposed: Some(count_text(facts.interviews, "件")),
            source: format!("取引の項目（{today} 時点。期間の数ではありません）"),
        },
        FlowDraftField {
            label: "費用（契約期間）".into(),
            current: None,
            proposed: Some(yen_text(cost.total)),
            source: "求人票の週ごとの実績の合計。費用を記録していない求人・媒体は入れていません"
                .into(),
        },
        FlowDraftField {
            label: "応募 1 件あたりの費用".into(),
            current: None,
            proposed: Some(match per_application {
                Ok(v) => format!("{v} 円"),
                Err(why) => format!("出せません（{why}）"),
            }),
            source: "契約期間の費用 ÷ 契約期間の応募".into(),
        },
        FlowDraftField {
            label: "いまの金額（提案ではありません）".into(),
            current: None,
            proposed: Some(match facts.amount {
                Some(v) => format!("{} 円", v.round()),
                None => "読めませんでした".to_string(),
            }),
            source: "取引の項目".into(),
        },
    ];
    for line in &cost.lines {
        fields.push(FlowDraftField {
            label: format!("{} の費用", line.media.label()),
            current: None,
            proposed: Some(yen_text(line.yen)),
            source: format!(
                "求人 {} 件のうち {} 件を足した。足せなかった理由: {}",
                line.listings,
                line.counted,
                if line.why.is_empty() {
                    "なし".to_string()
                } else {
                    line.why.join("／")
                }
            ),
        });
    }
    fields
}

#[allow(clippy::too_many_arguments)]
fn body_text(
    facts: &DealFacts,
    period: Option<(NaiveDate, NaiveDate)>,
    applications: &Count,
    cost: &Cost,
    per_application: &Result<i64, String>,
    minutes_section: &str,
    plan: &[String],
    today: NaiveDate,
) -> String {
    let mut out = String::new();
    out.push_str("継続の提案の材料（1 枚）\n\n");
    out.push_str(&format!("■ 契約期間\n{}\n\n", period_text(period)));
    out.push_str("■ 契約期間の費用と成果\n");
    out.push_str(&format!("応募: {}\n", applications.text("件")));
    out.push_str(&format!(
        "採用: {}（取引の累計・{today} 時点）\n",
        count_text(facts.hires, "件")
    ));
    out.push_str(&format!(
        "面接: {}（取引の累計・{today} 時点）\n",
        count_text(facts.interviews, "件")
    ));
    out.push_str(&format!("費用: {}\n", yen_text(cost.total)));
    for line in &cost.lines {
        out.push_str(&format!(
            "  {}: {}（求人 {} 件のうち {} 件）\n",
            line.media.label(),
            yen_text(line.yen),
            line.listings,
            line.counted
        ));
    }
    for note in &cost.notes {
        out.push_str(&format!("  ※ {note}\n"));
    }
    out.push_str(&format!(
        "応募 1 件あたりの費用: {}\n\n",
        match per_application {
            Ok(v) => format!("{v} 円"),
            Err(why) => format!("出せません（{why}）"),
        }
    ));
    out.push_str("■ 議事の要点（前回の MTG）\n");
    out.push_str(minutes_section);
    out.push_str("\n■ 次の期間の計画の案（人が確かめて直してください。金額は提案しません）\n");
    for (index, line) in plan.iter().enumerate() {
        out.push_str(&format!("{}. {line}\n", index + 1));
    }
    out.push_str("\n■ いまの金額と満了日（提案ではありません）\n");
    out.push_str(&format!(
        "金額: {}\n",
        match facts.amount {
            Some(v) => format!("{} 円", v.round()),
            None => "読めませんでした".to_string(),
        }
    ));
    out.push_str(&format!(
        "満了日: {}\n",
        facts
            .contract_end
            .map(|d| d.to_string())
            .unwrap_or_else(|| "読めませんでした".to_string())
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn cost(lines: Vec<contract_numbers::CostLine>, total: Option<i64>) -> Cost {
        Cost {
            total,
            lines,
            notes: vec![],
        }
    }

    fn line(
        media: contract_numbers::Media,
        listings: usize,
        counted: usize,
    ) -> contract_numbers::CostLine {
        contract_numbers::CostLine {
            media,
            listings,
            counted,
            yen: (counted > 0).then_some(100_000),
            why: vec![],
        }
    }

    #[test]
    fn 応募1件あたりの費用は全部読めたときだけ出す() {
        let all = cost(
            vec![line(contract_numbers::Media::Hrh, 2, 2)],
            Some(200_000),
        );
        assert_eq!(
            per_application(
                &all,
                &Count {
                    value: Some(10),
                    why: None
                }
            ),
            Ok(20_000)
        );
        // 費用を読めた求人が一部なら出さない
        let part = cost(
            vec![line(contract_numbers::Media::Hrh, 2, 1)],
            Some(100_000),
        );
        assert!(per_application(
            &part,
            &Count {
                value: Some(10),
                why: None
            }
        )
        .is_err());
        // 応募が 0 件・読めないときは出さない
        assert!(per_application(
            &all,
            &Count {
                value: Some(0),
                why: None
            }
        )
        .is_err());
        assert!(per_application(
            &all,
            &Count {
                value: None,
                why: None
            }
        )
        .is_err());
        // 費用が無ければ出さない
        let none = cost(vec![], None);
        assert!(per_application(
            &none,
            &Count {
                value: Some(10),
                why: None
            }
        )
        .is_err());
    }

    #[test]
    fn 議事の要点は伏せてから並べる() {
        let event: Value = json!({
            "todo": "応募者（架空 太郎）様への連絡",
            "concern": "",
            "positive": "掲載を褒められた",
        });
        let points = points_of(&event);
        assert_eq!(points.len(), 2);
        assert!(!points[0].contains("架空 太郎"));
        assert!(points[1].contains("掲載を褒められた"));
    }
}
