//! 2-12 満了 90 日前の継続の確かめ (J23) と、60 日前で継続のヨミが無い案件 (J24)・続け方を決める案件 (J24b) に、継続の提案の 1 枚の下書きを添える。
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
/// 満了日を過ぎた契約の下書きの先頭に添える。J24b は満了の前から出るので、行でなく満了日で決める。
const EXPIRED_NOTE: &str = "満了日を過ぎています。次の契約があるかを先に確かめてください";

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
        // J23 は満了の 90 日前 (継続の確かめ)、J24 は 60 日前でヨミが無い案件、
        // J24b は満了の前後で続け方を決める案件 (満了日を過ぎると J24 は消える)
        &["J23", "J24", "J24b"]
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
            let period = match contract_period(&facts) {
                Ok(period) => Some(period),
                Err(why) => {
                    warnings.push(format!("{why}。契約期間の数を数えられません"));
                    None
                }
            };
            let applications = match period {
                Some((from, to)) => facts.applications_between(from, to),
                None => Count::unread("契約期間が決まらないため"),
            };
            let cost = match period {
                Some((from, to)) => facts.cost_between(from, to, today),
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
                deal_owner_only: false,
            }];
            if let Some((date, points)) = &minutes {
                sources.push(FlowDraftSource {
                    label: format!("前回の MTG の議事（{date}）"),
                    url: None,
                    quote: points.first().cloned(),
                    at: Some(date.to_string()),
                    // 議事・取引名を含むので、担当と管理者だけ
                    audience: FlowAudience::Owner,
                    deal_owner_only: false,
                });
            }

            Ok(vec![FlowDraft {
                id: "proposal".into(),
                kind: FlowDraftKind::Doc,
                title: "継続の提案の 1 枚".into(),
                body_text: Some(body),
                fields: fields(&facts, &applications, &cost, &per_application, today),
                sources,
                warnings,
                ..Default::default()
            }])
        })
    }
}

/// 費用の額に、何週分の記録の額かを必ず添える（契約期間の全部の費用とは限らないため）。
fn cost_text(cost: &Cost) -> String {
    match cost.total {
        Some(_) => format!("{}（{}）", yen_text(cost.total), cost.weeks_text()),
        None => yen_text(cost.total),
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
    if cost.has_missing_weeks() {
        return Err(format!(
            "費用の記録が無い週があるため（{}。一部の週の費用で割った数は出しません）",
            cost.weeks_text()
        ));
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
        ("採用", count_text(facts, "syoudaku", facts.hires)),
        ("面接", count_text(facts, "mensetu", facts.interviews)),
        ("費用", cost_text(cost)),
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

fn count_text(facts: &DealFacts, property: &str, value: Option<f64>) -> String {
    match value {
        Some(v) => format!("{} 件", v.round()),
        None => facts.missing_text(property).to_string(),
    }
}

fn amount_text(facts: &DealFacts) -> String {
    match facts.amount {
        Some(v) => format!("{} 円", v.round()),
        None => facts.missing_text("amount").to_string(),
    }
}

fn yen_text(value: Option<i64>) -> String {
    match value {
        Some(v) => format!("{v} 円"),
        None => "出せません（費用の記録が無いか、読めませんでした）".to_string(),
    }
}

/// 契約期間。決まらなければ、その理由（空なのか、読めないのか、前後が逆なのか）。
fn contract_period(facts: &DealFacts) -> Result<(NaiveDate, NaiveDate), String> {
    match (facts.contract_start, facts.contract_end) {
        (Some(from), Some(to)) if from <= to => Ok((from, to)),
        (Some(from), Some(to)) => Err(format!("契約開始日 {from} が契約満了日 {to} より後です")),
        (from, to) => Err([
            ("契約開始日", "contract_start_date", from),
            ("契約満了日", "contract_expiration_date", to),
        ]
        .iter()
        .filter(|(_, _, day)| day.is_none())
        .map(|(label, key, _)| format!("{label}が{}", facts.missing_text(key)))
        .collect::<Vec<_>>()
        .join("・")),
    }
}

fn period_text(facts: &DealFacts) -> String {
    match contract_period(facts) {
        Ok((from, to)) => format!("{from} 〜 {to}"),
        Err(why) => why,
    }
}

fn fields(
    facts: &DealFacts,
    applications: &Count,
    cost: &Cost,
    per_application: &Result<i64, String>,
    today: NaiveDate,
) -> Vec<FlowDraftField> {
    let mut fields = vec![
        FlowDraftField {
            label: "契約期間".into(),
            current: None,
            proposed: Some(period_text(facts)),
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
            proposed: Some(count_text(facts, "syoudaku", facts.hires)),
            source: format!("取引の項目（{today} 時点。期間の数ではありません）"),
        },
        FlowDraftField {
            label: "面接（取引の累計）".into(),
            current: None,
            proposed: Some(count_text(facts, "mensetu", facts.interviews)),
            source: format!("取引の項目（{today} 時点。期間の数ではありません）"),
        },
        FlowDraftField {
            label: "費用（記録のある週の合計）".into(),
            current: None,
            proposed: Some(cost_text(cost)),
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
            proposed: Some(amount_text(facts)),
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
    applications: &Count,
    cost: &Cost,
    per_application: &Result<i64, String>,
    minutes_section: &str,
    plan: &[String],
    today: NaiveDate,
) -> String {
    let mut out = String::new();
    if facts.contract_end.is_some_and(|end| end < today) {
        out.push_str(&format!("{EXPIRED_NOTE}\n\n"));
    }
    out.push_str("継続の提案の材料（1 枚）\n\n");
    out.push_str(&format!("■ 契約期間\n{}\n\n", period_text(facts)));
    out.push_str("■ 契約期間の費用と成果\n");
    out.push_str(&format!("応募: {}\n", applications.text("件")));
    out.push_str(&format!(
        "採用: {}（取引の累計・{today} 時点）\n",
        count_text(facts, "syoudaku", facts.hires)
    ));
    out.push_str(&format!(
        "面接: {}（取引の累計・{today} 時点）\n",
        count_text(facts, "mensetu", facts.interviews)
    ));
    out.push_str(&format!("費用: {}\n", cost_text(cost)));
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
    out.push_str(&format!("金額: {}\n", amount_text(facts)));
    out.push_str(&format!(
        "満了日: {}\n",
        facts
            .contract_end
            .map(|d| d.to_string())
            .unwrap_or_else(|| facts.missing_text("contract_expiration_date").to_string())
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
            weeks_recorded: 4,
            weeks_expected: 4,
            weeks_missing: 0,
            broken_weeks: 0,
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

    fn day(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
    }

    /// 架空の案件: 契約は 2026-04-06〜2026-09-27、応募は 4 月から毎週 1 件。
    /// 費用の記録は `weeks` の週（月曜始まり）だけ。
    fn deal_with_cost_weeks(weeks: &[&str]) -> contract_numbers::DealFacts {
        let rows = weeks
            .iter()
            .map(|start| {
                let start = day(start);
                contract_numbers::Week {
                    start,
                    end: start + chrono::Days::new(6),
                    impressions: Some(100),
                    clicks: Some(10),
                    cost_yen: Some(10_000.0),
                }
            })
            .collect();
        let mut applications = Vec::new();
        let mut d = day("2026-04-07");
        while d <= day("2026-09-27") {
            applications.push((format!("a{d}"), Some(d)));
            d = d + chrono::Days::new(7);
        }
        contract_numbers::DealFacts {
            id: "1".into(),
            name: Some("架空の案件".into()),
            amount: None,
            contract_start: Some(day("2026-04-06")),
            contract_end: Some(day("2026-09-27")),
            interviews: None,
            hires: None,
            saved_report: None,
            listings: vec![contract_numbers::ListingFacts {
                id: "10".into(),
                media: contract_numbers::Media::Hrh,
                title: Some("架空の求人".into()),
                weeks: Some(contract_numbers::Weeks { rows, broken: 0 }),
            }],
            applications: applications.into_iter().collect(),
            blank: Default::default(),
            unread: Vec::new(),
        }
    }

    fn mondays(from: &str, to: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut d = day(from);
        while d <= day(to) {
            out.push(d.format("%Y-%m-%d").to_string());
            d = d + chrono::Days::new(7);
        }
        out
    }

    #[test]
    fn 満了日を過ぎた契約だけ先頭に次の契約を確かめる文を添える() {
        let text = |end: Option<NaiveDate>| {
            let mut facts = deal_with_cost_weeks(&[]);
            facts.contract_end = end;
            let none = Count::unread("理由");
            let cost = cost(vec![], None);
            let per = per_application(&cost, &none);
            body_text(&facts, &none, &cost, &per, "", &[], day("2026-09-28"))
        };
        assert!(text(Some(day("2026-09-27"))).starts_with(
            "満了日を過ぎています。次の契約があるかを先に確かめてください\n\n継続の提案の材料"
        ));
        // 満了日の当日・満了の前・満了日が分からないときは、過ぎたと書かない
        for end in [Some(day("2026-09-28")), Some(day("2026-10-09")), None] {
            assert!(text(end).starts_with("継続の提案の材料"), "{end:?}");
        }
    }

    #[test]
    fn 取引の項目が空のときと読めないときを書き分ける() {
        let show = |blank: &[&'static str]| {
            let mut facts = deal_with_cost_weeks(&[]);
            facts.contract_end = None;
            facts.blank = blank.iter().copied().collect();
            let none = Count::unread("理由");
            let cost = cost(vec![], None);
            let per = per_application(&cost, &none);
            let today = day("2026-12-30");
            let text = body_text(&facts, &none, &cost, &per, "", &[], today);
            let shown = fields(&facts, &none, &cost, &per, today);
            (text, shown)
        };
        let keys = ["amount", "mensetu", "syoudaku", "contract_expiration_date"];
        for (blank, want) in [(&keys[..], "入っていません"), (&[], "読めませんでした")]
        {
            let (body, fields) = show(blank);
            for line in [
                format!("契約満了日が{want}"),
                format!("採用: {want}"),
                format!("面接: {want}"),
                format!("金額: {want}"),
                format!("満了日: {want}"),
            ] {
                assert!(body.contains(&line), "{line} / {body}");
            }
            for label in ["採用（取引の累計）", "いまの金額（提案ではありません）"]
            {
                let f = fields.iter().find(|f| f.label == label).unwrap();
                assert_eq!(f.proposed.as_deref(), Some(want), "{label}");
            }
        }
    }

    #[test]
    fn 費用の記録が契約の途中からなら応募1件あたりは出さず何週分かを添える() {
        // 費用の記録は 9 月からだけ。応募は 4 月から。
        let weeks = mondays("2026-09-07", "2026-09-21");
        let refs: Vec<&str> = weeks.iter().map(String::as_str).collect();
        let facts = deal_with_cost_weeks(&refs);
        let (from, to, today) = (day("2026-04-06"), day("2026-09-27"), day("2026-12-30"));
        let cost = facts.cost_between(from, to, today);
        assert_eq!(cost.total, Some(30_000));
        let hrh = &cost.lines[0];
        assert_eq!((hrh.weeks_recorded, hrh.weeks_expected), (3, 25));
        let text = cost_text(&cost);
        assert!(text.contains("記録のある 3 週分"), "{text}");
        assert!(text.contains("25 週"), "{text}");
        let applications = facts.applications_between(from, to);
        let per = per_application(&cost, &applications);
        let why = per.expect_err("一部の週の費用で割った数を出している");
        assert!(why.contains("記録が無い週"), "{why}");
    }

    #[test]
    fn 費用の記録が1週でも抜けていれば応募1件あたりは出さない() {
        let mut weeks = mondays("2026-04-06", "2026-09-21");
        weeks.retain(|w| w != "2026-06-01");
        let refs: Vec<&str> = weeks.iter().map(String::as_str).collect();
        let facts = deal_with_cost_weeks(&refs);
        let (from, to, today) = (day("2026-04-06"), day("2026-09-27"), day("2026-12-30"));
        let cost = facts.cost_between(from, to, today);
        let hrh = &cost.lines[0];
        assert_eq!((hrh.weeks_recorded, hrh.weeks_expected), (24, 25));
        let applications = facts.applications_between(from, to);
        assert!(per_application(&cost, &applications).is_err());
        // 抜けが無ければ出す
        let all = mondays("2026-04-06", "2026-09-21");
        let refs: Vec<&str> = all.iter().map(String::as_str).collect();
        let full = deal_with_cost_weeks(&refs);
        let cost = full.cost_between(from, to, today);
        assert!(!cost.has_missing_weeks());
        let applications = full.applications_between(from, to);
        assert_eq!(per_application(&cost, &applications), Ok(250_000 / 25));
    }

    #[test]
    fn 媒体が2つなら_どちらかに記録の無い週があれば応募1件あたりは出さない() {
        let (from, to, today) = (day("2026-04-06"), day("2026-09-27"), day("2026-12-30"));
        let deal = |hrh: Vec<String>, airwork: Vec<String>| {
            let refs: Vec<&str> = airwork.iter().map(String::as_str).collect();
            let mut second = deal_with_cost_weeks(&refs).listings.remove(0);
            second.id = "11".into();
            second.media = contract_numbers::Media::Airwork;
            let refs: Vec<&str> = hrh.iter().map(String::as_str).collect();
            let mut facts = deal_with_cost_weeks(&refs);
            facts.listings.push(second);
            facts
        };
        let all = || mondays("2026-04-06", "2026-09-21");
        for (hrh, airwork, text) in [
            // HRハッカーは全部の週、AirWork は 9 月だけ
            (
                all(),
                mondays("2026-09-07", "2026-09-21"),
                "AirWorkは記録のある 3 週分（契約期間のうち今日までは 25 週。22 週の記録が無い）",
            ),
            // どちらも前半だけで、週の始まりの曜日が違う（足すと 26 週になる）
            (
                mondays("2026-04-06", "2026-06-29"),
                mondays("2026-04-12", "2026-07-05"),
                "HRハッカーは記録のある 13 週分（契約期間のうち今日までは 25 週。12 週の記録が無い）",
            ),
        ] {
            let facts = deal(hrh, airwork);
            let cost = facts.cost_between(from, to, today);
            let shown = cost_text(&cost);
            assert!(shown.contains(text), "{shown}");
            let applications = facts.applications_between(from, to);
            assert!(per_application(&cost, &applications).is_err(), "{shown}");
        }
        // 両方に全部の週があれば出す（週の始まりの曜日が媒体で違ってもよい）
        let facts = deal(all(), mondays("2026-04-12", "2026-09-20"));
        let cost = facts.cost_between(from, to, today);
        assert!(!cost.has_missing_weeks(), "{}", cost.weeks_text());
        let applications = facts.applications_between(from, to);
        assert_eq!(per_application(&cost, &applications), Ok(490_000 / 25));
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
