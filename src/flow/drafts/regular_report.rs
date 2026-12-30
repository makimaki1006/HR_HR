//! 2-11 定期 MTG の前に、報告書の下書きを先に作る。
//!
//! - 数は報告書の部品（案件管理）が使うものだけ。**新しい数は作らない**（[`contract_numbers`]）。
//! - 期間は**前回の MTG の日から今日**（報告書の画面と同じ決め方）。前回の MTG の記録が読めなければ
//!   期間を決められないので、参考の期間（設定の週数）を見せるだけにして**保存はしない**。
//! - 保存するはずの形（取引の `teiki_mtg_houkoku_data`、直近 3 件・数字は持たない）も見せる。
//! - 顧客には出さない。Google スライドは作らない（人が今の画面で押す）。
//! - 議事の文は応募者の名前が入ることがあるので、**貼る前に必ず伏せる**（[`mask_quote`]）。
//!
//! ## 画面
//! 共通の見せ方（`DraftPanel`）で足りるので、専用の画面は作らない。

use chrono::{Days, NaiveDate};
use serde_json::{json, Value};

use super::contract_numbers::{self, mask_quote, DealFacts};
use super::settings::{check_count, SettingSpec};
use super::switch::Switch;
use super::*;

/// 報告書の下書きを保存する取引の項目（画面の `reportSaveModel.ts` と同じ）。
const REPORT_PROP: &str = "teiki_mtg_houkoku_data";
/// 保存する件数（画面の `MAX_SAVED` と同じ）。
const MAX_SAVED: usize = 3;
/// HubSpot の複数行テキストの上限より少し小さい（画面の `MAX_SAVE_CHARS` と同じ）。
const MAX_SAVE_CHARS: usize = 65_000;
/// 議事の文を引用する長さ。
const QUOTE_CHARS: usize = 120;
/// 次の手の数。
const NEXT_ACTIONS: usize = 3;

pub static DRAFTER: RegularReport = RegularReport;
static WRITE_DRAFT: Switch = Switch::button("FLOW_WRITE_REPORT_DRAFT");
static DEFAULT_WEEKS: SettingSpec = SettingSpec {
    key: "regular_report.default_weeks",
    label: "MTG の記録が無いときに参考で出す期間（週）",
    default: || json!(4),
    check: check_count,
};

pub struct RegularReport;

/// 報告書の期間（両端を含む）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Periods {
    from: NaiveDate,
    to: NaiveDate,
    previous_from: NaiveDate,
    previous_to: NaiveDate,
    /// 期間の基準にした前回の MTG の日。読めなかった・記録が無ければ `None`。
    mtg: Option<NaiveDate>,
}

/// 前の MTG の記録 1 件（議事）。
#[derive(Debug, Clone)]
struct Minutes {
    date: NaiveDate,
    /// 「次回までの約束」（やること・だれ・期限の原文）。伏せてから使う。
    promises: Vec<String>,
    /// 約束の記録が無かった理由（人に見せる文）。
    missing: Option<String>,
}

impl Drafter for RegularReport {
    fn id(&self) -> &'static str {
        "regular_report"
    }

    fn label(&self) -> &'static str {
        "定期 MTG の報告書の下書き"
    }

    fn junctions(&self) -> &'static [&'static str] {
        &["J22"]
    }

    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![&DEFAULT_WEEKS]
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
            let (periods, minutes) = read_mtg(&task.object_id, today, ctx, &mut warnings).await;

            let now = facts.applications_between(periods.from, periods.to);
            let before = facts.applications_between(periods.previous_from, periods.previous_to);
            let perf = facts.perf_between(periods.from, periods.to);
            for line in &perf {
                for why in &line.why {
                    warnings.push(format!("{}: {why}", line.media.label()));
                }
            }
            if let Some(why) = &now.why {
                warnings.push(format!("今回の応募: {why}"));
            }
            if let Some(why) = &before.why {
                warnings.push(format!("前回の応募: {why}"));
            }

            let fields = fields(&facts, &periods, &now, &before, &perf, today);
            let body = body_text(
                &facts,
                &periods,
                &now,
                &before,
                &perf,
                minutes.as_ref(),
                today,
            );
            let mut sources = vec![
                FlowDraftSource {
                    label: "報告書の画面（開くだけ。Google スライドは作りません）".into(),
                    url: Some(format!(
                        "/app/job-copy?deal={}&report=deal:{}",
                        task.object_id, task.object_id
                    )),
                    quote: None,
                    at: None,
                },
                FlowDraftSource {
                    label: "案件（HubSpot の取引）".into(),
                    url: Some(task.hubspot_url.clone()),
                    quote: facts.name.clone(),
                    at: None,
                },
            ];
            if let Some(minutes) = &minutes {
                sources.push(FlowDraftSource {
                    label: format!("前回の MTG の議事（{}）", minutes.date),
                    url: None,
                    quote: minutes.promises.first().cloned(),
                    at: Some(minutes.date.to_string()),
                });
            }

            // 保存するはずの値。前回の MTG の日が読めていないときは期間を決めたくないので見せるだけ。
            let saved = if periods.mtg.is_some() {
                saved_value(
                    facts.saved_report.as_deref(),
                    &periods,
                    &ctx.now.to_rfc3339(),
                )
            } else {
                None
            };
            let mut would_write = Vec::new();
            match saved {
                Some(to) => would_write.push(WouldWrite {
                    label: "報告書の下書き（取引の項目）".into(),
                    object: "deals".into(),
                    id: task.object_id.clone(),
                    property: REPORT_PROP.into(),
                    from: facts.saved_report.clone(),
                    to,
                    ..Default::default()
                }),
                None if periods.mtg.is_none() => warnings.push(
                    "前回の MTG の記録が読めなかったため期間を決められません。取引には保存しません（画面で期間を選んでください）"
                        .into(),
                ),
                None => warnings.push(
                    "報告書の下書きが長すぎて取引の項目に入りません。取引には保存しません".into(),
                ),
            }
            let switch = (!would_write.is_empty()).then(|| WRITE_DRAFT.read());

            Ok(vec![FlowDraft {
                id: "report".into(),
                kind: FlowDraftKind::Doc,
                title: "報告書の下書き".into(),
                body_text: Some(body),
                fields,
                sources,
                warnings,
                would_write,
                switch,
                ..Default::default()
            }])
        })
    }
}

// ---------------------------------------------------------------------------
// 期間と前回の議事
// ---------------------------------------------------------------------------

/// 前回の MTG の記録（コンサルKPI のシート）を読む。読めなかったときは warnings に残す。
async fn read_mtg(
    deal: &str,
    today: NaiveDate,
    ctx: &DraftCtx,
    warnings: &mut Vec<String>,
) -> (Periods, Option<Minutes>) {
    let weeks = ctx
        .setting(&DEFAULT_WEEKS)
        .as_u64()
        .filter(|w| (1..=52).contains(w))
        .unwrap_or(4);
    let events = match contract_numbers::mtg_events_of(deal).await {
        Ok(events) => events,
        Err(reason) => {
            tracing::warn!(%reason, "flow regular_report: MTG の記録を読めませんでした");
            warnings.push("前回の MTG の記録（コンサルKPI のシート）を読めませんでした".into());
            Vec::new()
        }
    };
    let usable = contract_numbers::usable_mtg_events(&events, today);
    let mtg = usable.last().map(|(date, _)| *date);
    let earlier = usable.iter().rev().nth(1).map(|(date, _)| *date);

    let periods = match mtg {
        Some(mtg) => {
            let length = (today - mtg).num_days() + 1;
            Periods {
                from: mtg,
                to: today,
                previous_from: earlier
                    .filter(|e| *e < mtg)
                    .unwrap_or_else(|| mtg - Days::new(length.max(1) as u64)),
                previous_to: mtg - Days::new(1),
                mtg: Some(mtg),
            }
        }
        None => {
            let monday = contract_numbers::week_start(today);
            let to = if monday + Days::new(6) == today {
                today
            } else {
                monday - Days::new(1)
            };
            let from = to - Days::new(7 * weeks - 1);
            warnings.push(format!(
                "前回の MTG の記録が無いため、期間は参考で直近 {weeks} 週にしています"
            ));
            Periods {
                from,
                to,
                previous_from: from - Days::new(7 * weeks),
                previous_to: from - Days::new(1),
                mtg: None,
            }
        }
    };

    let minutes = usable.last().map(|(date, event)| minutes_of(*date, event));
    (periods, minutes)
}

/// 前回の議事から「次の手」を作る。**必ず伏せてから**使う。
fn minutes_of(date: NaiveDate, event: &Value) -> Minutes {
    let promises: Vec<String> = event["promises"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let task = p["task"]
                .as_str()
                .map(str::trim)
                .filter(|t| !t.is_empty())?;
            let owner = p["owner"].as_str().map(str::trim).unwrap_or("");
            let due = p["due"].as_str().map(str::trim).unwrap_or("");
            let mut line = mask_quote(task, QUOTE_CHARS);
            if !owner.is_empty() {
                line.push_str(&format!("（{}）", mask_quote(owner, 40)));
            }
            if !due.is_empty() {
                line.push_str(&format!("［期限: {}］", mask_quote(due, 40)));
            }
            Some(line)
        })
        .take(NEXT_ACTIONS)
        .collect();
    Minutes {
        date,
        missing: promises
            .is_empty()
            .then(|| "前回の議事に「次回までの約束」の記録がありません".to_string()),
        promises,
    }
}

// ---------------------------------------------------------------------------
// 下書きの中身
// ---------------------------------------------------------------------------

fn fields(
    facts: &DealFacts,
    periods: &Periods,
    now: &contract_numbers::Count,
    before: &contract_numbers::Count,
    perf: &[contract_numbers::PerfLine],
    today: NaiveDate,
) -> Vec<FlowDraftField> {
    let period_source = match periods.mtg {
        Some(mtg) => format!("前回の MTG の日（{mtg}）〜今日"),
        None => "前回の MTG の記録が無いため、参考の期間".to_string(),
    };
    let mut fields = vec![
        FlowDraftField {
            label: "今回の期間".into(),
            current: None,
            proposed: Some(format!("{} 〜 {}", periods.from, periods.to)),
            source: period_source,
        },
        FlowDraftField {
            label: "前回の期間".into(),
            current: None,
            proposed: Some(format!(
                "{} 〜 {}",
                periods.previous_from, periods.previous_to
            )),
            source: "その前の MTG の日〜今回の期間の前日".into(),
        },
        FlowDraftField {
            label: "応募（今回）".into(),
            current: None,
            proposed: Some(now.text("件")),
            source: format!(
                "案件の応募 計 {} 件（期間外も含む）を応募日で数える。求人票 {} 件",
                facts.applications.len(),
                facts.listing_count()
            ),
        },
        FlowDraftField {
            label: "応募（前回）".into(),
            current: None,
            proposed: Some(before.text("件")),
            source: "同じ数え方・前回の期間".into(),
        },
        FlowDraftField {
            label: "面接（取引の累計）".into(),
            current: None,
            proposed: Some(count_text(facts.interviews, "件")),
            source: format!("取引の項目（{today} 時点。期間の数ではありません）"),
        },
        FlowDraftField {
            label: "採用（取引の累計）".into(),
            current: None,
            proposed: Some(count_text(facts.hires, "件")),
            source: format!("取引の項目（{today} 時点。期間の数ではありません）"),
        },
    ];
    for line in perf {
        fields.push(FlowDraftField {
            label: format!("{} の実績（今回）", line.media.label()),
            current: None,
            proposed: Some(match (line.impressions, line.clicks) {
                (Some(i), Some(c)) => format!("表示 {i} 回・クリック {c} 回"),
                _ => "読めませんでした".to_string(),
            }),
            source: match (line.from, line.to) {
                (Some(from), Some(to)) => format!(
                    "期間にすっぽり入る週（{from}〜{to}）の合計。求人 {} 件のうち {} 件",
                    line.listings, line.counted
                ),
                _ => format!("求人 {} 件のうち読める週がありません", line.listings),
            },
        });
    }
    fields
}

fn count_text(value: Option<f64>, unit: &str) -> String {
    match value {
        Some(v) => format!("{} {unit}", v.round()),
        None => "読めませんでした（取引の項目が空です）".to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
fn body_text(
    facts: &DealFacts,
    periods: &Periods,
    now: &contract_numbers::Count,
    before: &contract_numbers::Count,
    perf: &[contract_numbers::PerfLine],
    minutes: Option<&Minutes>,
    today: NaiveDate,
) -> String {
    let mut out = String::new();
    out.push_str("定期 MTG の報告書の下書き\n\n");
    out.push_str(&format!(
        "■ 期間\n今回: {} 〜 {}\n前回: {} 〜 {}\n\n",
        periods.from, periods.to, periods.previous_from, periods.previous_to
    ));
    out.push_str("■ 数字（案件管理と同じ数え方）\n");
    out.push_str(&format!(
        "応募: 今回 {} / 前回 {}\n",
        now.text("件"),
        before.text("件")
    ));
    out.push_str(&format!(
        "面接: {}（取引の累計・{today} 時点）\n",
        count_text(facts.interviews, "件")
    ));
    out.push_str(&format!(
        "採用: {}（取引の累計・{today} 時点）\n",
        count_text(facts.hires, "件")
    ));
    out.push_str("媒体の実績（今回の期間にすっぽり入る週だけ）:\n");
    if perf.is_empty() {
        out.push_str("  求人票が無いためありません\n");
    }
    for line in perf {
        match (line.impressions, line.clicks) {
            (Some(i), Some(c)) => out.push_str(&format!(
                "  {}: 表示 {i} 回・クリック {c} 回（求人 {} 件のうち {} 件）\n",
                line.media.label(),
                line.listings,
                line.counted
            )),
            _ => out.push_str(&format!(
                "  {}: 読めませんでした（{}\n",
                line.media.label(),
                line.why.first().cloned().unwrap_or_default()
            )),
        }
    }
    out.push_str("\n■ 前回からの変化\n");
    out.push_str(&format!(
        "応募は前回 {} → 今回 {}。\n",
        before.text("件"),
        now.text("件")
    ));
    out.push_str("（判定の言葉は書きません。人が見て書きます）\n\n");
    out.push_str("■ 次の手（前回の議事の「次回までの約束」。人が確かめて書き写してください）\n");
    match minutes {
        Some(minutes) if !minutes.promises.is_empty() => {
            for (index, line) in minutes.promises.iter().enumerate() {
                out.push_str(&format!("{}. {line}\n", index + 1));
            }
            if minutes.promises.len() < NEXT_ACTIONS {
                out.push_str("（3 つに満たない分は人が足してください）\n");
            }
        }
        Some(minutes) => out.push_str(&format!(
            "{}\n",
            minutes
                .missing
                .clone()
                .unwrap_or_else(|| "前回の議事を読めませんでした".into())
        )),
        None => out.push_str("前回の MTG の記録が読めなかったため出せません\n"),
    }
    out.push_str("\n■ 報告書の画面\n/app/job-copy でこの案件を開き、報告書を作ります。\n");
    out.push_str("文章（総評・課題・対応方針・施策・行動計画）は人が書きます。\n");
    out
}

// ---------------------------------------------------------------------------
// 保存するはずの形（画面の reportSaveModel.ts と同じ）
// ---------------------------------------------------------------------------

/// 保存する下書きの形。数字は持たない（開くたびに集計から作り直す）。
fn report_draft(periods: &Periods) -> Value {
    json!({
        "from": periods.from.to_string(),
        "to": periods.to.to_string(),
        "previousFrom": periods.previous_from.to_string(),
        "previousTo": periods.previous_to.to_string(),
        "off": [],
        "texts": empty_texts(),
    })
}

fn empty_texts() -> Value {
    json!({
        "goals": [{"name": "", "goal": ""}, {"name": "", "goal": ""}, {"name": "", "goal": ""}, {"name": "", "goal": ""}],
        "mediaFree": "", "mediaPaid": "", "mediaOther": "",
        "overall": "", "outlook": "", "listings": {},
        "policyTitle": "",
        "policies": [{"when": "", "how": ""}, {"when": "", "how": ""}, {"when": "", "how": ""}],
        "commonGoal": "", "planOurs": "", "planClient": "", "planGoal": "",
        "survey": "", "nextMeeting": "", "memo": ""
    })
}

fn valid_draft(value: &Value) -> bool {
    value.get("from").is_some_and(Value::is_string)
        && value.get("to").is_some_and(Value::is_string)
        && value.get("previousFrom").is_some_and(Value::is_string)
        && value.get("previousTo").is_some_and(Value::is_string)
        && value.get("off").is_some_and(Value::is_array)
        && value.get("texts").is_some_and(Value::is_object)
}

/// 取引の項目の値から、保存した下書きを新しい順に読む。読めない値は捨てる。
fn read_saved(raw: Option<&str>) -> Vec<Value> {
    let Some(raw) = raw else { return Vec::new() };
    let Ok(parsed) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let mut items: Vec<Value> = parsed["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["savedAt"].is_string() && item.get("draft").is_some_and(valid_draft))
        .cloned()
        .collect();
    items.sort_by(|a, b| b["savedAt"].as_str().cmp(&a["savedAt"].as_str()));
    items.truncate(MAX_SAVED);
    items
}

/// 新しい下書きを先頭に足した値。文字数を超えるときは古いものから落とす。
/// 新しい 1 件だけでも超えるときは `None`（保存できない）。
fn saved_value(current: Option<&str>, periods: &Periods, saved_at: &str) -> Option<String> {
    let mut items = read_saved(current);
    items.insert(
        0,
        json!({"savedAt": saved_at, "savedBy": null, "draft": report_draft(periods)}),
    );
    items.truncate(MAX_SAVED);
    loop {
        let text = json!({"version": 1, "items": items.clone()}).to_string();
        if text.len() <= MAX_SAVE_CHARS {
            return Some(text);
        }
        items.pop()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
    }

    fn periods(from: &str, to: &str) -> Periods {
        Periods {
            from: day(from),
            to: day(to),
            previous_from: day("2026-11-01"),
            previous_to: day("2026-11-30"),
            mtg: Some(day(from)),
        }
    }

    #[test]
    fn 保存する値は既存の3件を保って先頭に足す() {
        let old = |at: &str| {
            json!({"savedAt": at, "savedBy": null, "draft": {
                "from": "2026-10-01", "to": "2026-10-31", "previousFrom": "2026-09-01",
                "previousTo": "2026-09-30", "off": [], "texts": {}}})
        };
        let current = json!({"version": 1, "items": [
            old("2026-10-01T00:00:00+09:00"),
            old("2026-11-01T00:00:00+09:00"),
            old("2026-12-01T00:00:00+09:00"),
            old("2026-09-01T00:00:00+09:00"),
        ]})
        .to_string();
        let value = saved_value(
            Some(&current),
            &periods("2026-12-01", "2026-12-30"),
            "2026-12-30T10:00:00+09:00",
        )
        .unwrap();
        let parsed: Value = serde_json::from_str(&value).unwrap();
        let items = parsed["items"].as_array().unwrap();
        assert_eq!(items.len(), MAX_SAVED);
        // 新しいものが先頭、古い 4 件目（9 月）は落ちる
        assert_eq!(items[0]["savedAt"], "2026-12-30T10:00:00+09:00");
        assert_eq!(items[0]["draft"]["from"], "2026-12-01");
        assert_eq!(items[0]["draft"]["to"], "2026-12-30");
        assert_eq!(items[2]["savedAt"], "2026-11-01T00:00:00+09:00");
        assert!(items
            .iter()
            .all(|i| i["savedAt"] != "2026-09-01T00:00:00+09:00"));
    }

    #[test]
    fn 読めない既存の値は捨てて_長すぎる下書きは落とす() {
        // 既存の値が壊れていても、新しい下書きは残る
        let value = saved_value(
            Some("{\"items\": 1}"),
            &periods("2026-12-01", "2026-12-30"),
            "t",
        )
        .unwrap();
        let parsed: Value = serde_json::from_str(&value).unwrap();
        assert_eq!(parsed["items"].as_array().unwrap().len(), 1);

        // 長すぎる既存の下書きは落として、新しいものを残す
        let huge = json!({"items": [{
            "savedAt": "2026-12-01T00:00:00+09:00", "savedBy": null,
            "draft": {"from": "x".repeat(MAX_SAVE_CHARS), "to": "a", "previousFrom": "a",
                      "previousTo": "a", "off": [], "texts": {}}}]})
        .to_string();
        let value = saved_value(Some(&huge), &periods("2026-12-01", "2026-12-30"), "t").unwrap();
        let parsed: Value = serde_json::from_str(&value).unwrap();
        let items = parsed["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["savedAt"], "t");
    }

    #[test]
    fn 議事の約束は伏せてから並べる() {
        let event = json!({
            "kind": "mtg", "date": "2026-12-01",
            "promises": [
                {"task": "応募者（架空 太郎）様への連絡", "owner": "自社", "due": "12/10"},
                {"task": "次回の日程を決める", "owner": "", "due": ""},
                {"task": "", "owner": "自社", "due": ""},
            ]
        });
        let minutes = minutes_of(day("2026-12-01"), &event);
        assert_eq!(minutes.promises.len(), 2);
        assert!(!minutes.promises[0].contains("架空 太郎"));
        assert!(minutes.promises[0].contains("期限: 12/10"));
        assert!(minutes.missing.is_none());
        // 約束が無ければ「無い」と書く
        let none = minutes_of(
            day("2026-12-01"),
            &json!({"kind": "mtg", "date": "2026-12-01"}),
        );
        assert!(none.promises.is_empty());
        assert!(none.missing.is_some());
    }

    #[test]
    fn 付け直された他契約のMTGは期間に入れない() {
        let events = vec![
            json!({"kind": "mtg", "date": "2026-12-01", "attach": {"state": "own"}}),
            json!({"kind": "zoom_mtg", "date": "2026-12-10", "attach": {"state": "moved_out"}}),
            json!({"kind": "call", "date": "2026-12-11"}),
        ];
        let usable = contract_numbers::usable_mtg_events(&events, day("2026-12-30"));
        assert_eq!(
            usable.iter().map(|(d, _)| *d).collect::<Vec<_>>(),
            [day("2026-12-01")]
        );
    }
}
