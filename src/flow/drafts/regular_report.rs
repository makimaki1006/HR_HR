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

use chrono::{Datelike, Days, NaiveDate};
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
        // J22d は、定期 MTG の予定日が分かる案件の行 (2 営業日前。6-2)
        &["J22", "J22d"]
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

            let mut fields = fields(&facts, &periods, &now, &before, &perf, today);
            // D151: 下調べと同じ、人が入れた Indeed の一覧 (スイッチが止まっていれば読まない)
            let (indeed_read, indeed_note) = crate::flow::indeed::read_with_companies(
                ctx.hubspot.as_deref(),
                ctx.audit.as_ref(),
                crate::flow::indeed::SWITCH.mode(),
                &task.object_id,
            )
            .await;
            warnings.extend(indeed_note);
            fields.extend(indeed_fields(indeed_read.as_ref()));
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
                    // 議事・取引名を含むので、担当と管理者だけ
                    audience: FlowAudience::Owner,
                    deal_owner_only: false,
                },
                FlowDraftSource {
                    label: "案件（HubSpot の取引）".into(),
                    url: Some(task.hubspot_url.clone()),
                    quote: facts.name.clone(),
                    at: None,
                    // 議事・取引名を含むので、担当と管理者だけ
                    audience: FlowAudience::Owner,
                    deal_owner_only: false,
                },
            ];
            if let Some(minutes) = &minutes {
                sources.push(FlowDraftSource {
                    label: format!("前回の MTG の議事（{}）", minutes.date),
                    url: None,
                    quote: minutes.promises.first().cloned(),
                    at: Some(minutes.date.to_string()),
                    // 議事・取引名を含むので、担当と管理者だけ
                    audience: FlowAudience::Owner,
                    deal_owner_only: false,
                });
            }

            // 保存するはずの値。前回の MTG の日が読めていないときは期間を決めたくないので見せるだけ。
            let saved = periods.mtg.map(|_| {
                saved_value(
                    facts.saved_report.as_deref(),
                    &periods,
                    &ctx.now.to_rfc3339(),
                    today,
                )
            });
            let mut would_write = Vec::new();
            match saved {
                Some(Ok(to)) => would_write.push(WouldWrite {
                    label: "報告書の下書き（取引の項目）".into(),
                    object: "deals".into(),
                    id: task.object_id.clone(),
                    property: REPORT_PROP.into(),
                    from: facts.saved_report.clone(),
                    to,
                    from_text: saved_text(facts.saved_report.as_deref()),
                    to_text: Some(new_text(facts.saved_report.as_deref(), &periods)),
                    ..Default::default()
                }),
                None => warnings.push(
                    "前回の MTG の記録が読めなかったため期間を決められません。取引には保存しません（画面で期間を選んでください）"
                        .into(),
                ),
                Some(Err(NotSaved::TooLong)) => warnings.push(
                    "報告書の下書きが長すぎて取引の項目に入りません。取引には保存しません".into(),
                ),
            }
            let switch = (!would_write.is_empty()).then(|| WRITE_DRAFT.read());

            Ok(vec![
                FlowDraft {
                    id: "ask".into(),
                    kind: FlowDraftKind::Doc,
                    title: "MTG で聞くこと（社内用。顧客に渡さない）".into(),
                    body_text: Some(ask_text(&facts, task.action.contains("継続の情報"))),
                    ..Default::default()
                },
                FlowDraft {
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
                },
            ])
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
    let mut unread = false;
    let events = match contract_numbers::mtg_events_of(deal).await {
        Ok(events) => events,
        Err(reason) => {
            unread = true;
            tracing::warn!(%reason, "flow regular_report: MTG の記録を読めませんでした");
            warnings.push("前回の MTG の記録（コンサルKPI のシート）を読めませんでした".into());
            Vec::new()
        }
    };
    let usable = contract_numbers::usable_mtg_events(&events, today);
    let dates: Vec<NaiveDate> = usable.iter().map(|(date, _)| *date).collect();
    let periods = periods_of(&dates, today, weeks);
    if periods.mtg.is_none() {
        warnings.push(if unread {
            format!("前回の MTG の日が分からないため、期間は参考で直近 {weeks} 週にしています")
        } else {
            format!("前回の MTG の記録が無いため、期間は参考で直近 {weeks} 週にしています")
        });
    }

    let minutes = usable.last().map(|(date, event)| minutes_of(*date, event));
    (periods, minutes)
}

/// 期間を決める（報告書の画面の `initialPeriods` と同じ決め方）。`dates` は MTG の日（古い順。同じ日が並んでもよい）。
/// 前回の MTG の日から今日まで。その前の期間は「その前の MTG の日」から（同じ日は 1 回に数える）、無ければ同じ長さの直前。
/// MTG の日が無ければ、直近の丸い `weeks` 週と、その前の `weeks` 週。
fn periods_of(dates: &[NaiveDate], today: NaiveDate, weeks: u64) -> Periods {
    match dates.iter().max().copied() {
        Some(mtg) => {
            let length = (today - mtg).num_days() + 1;
            Periods {
                from: mtg,
                to: today,
                previous_from: dates
                    .iter()
                    .copied()
                    .filter(|d| *d < mtg)
                    .max()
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
            Periods {
                from,
                to,
                previous_from: from - Days::new(7 * weeks),
                previous_to: from - Days::new(1),
                mtg: None,
            }
        }
    }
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
            proposed: Some(count_text(facts, "mensetu", facts.interviews)),
            source: format!("取引の項目（{today} 時点。期間の数ではありません）"),
        },
        FlowDraftField {
            label: "採用（取引の累計）".into(),
            current: None,
            proposed: Some(count_text(facts, "syoudaku", facts.hires)),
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

/// 人が入れた Indeed の一覧の欄。止まっていれば何も出さない (今までどおり)。
fn indeed_fields(
    read: Option<&Result<Vec<crate::flow::indeed::IndeedSet>, String>>,
) -> Vec<FlowDraftField> {
    read.map(crate::flow::indeed::fields)
        .unwrap_or_default()
        .into_iter()
        .map(|(label, current, source)| FlowDraftField {
            label,
            current: Some(current),
            proposed: None,
            source,
        })
        .collect()
}

fn count_text(facts: &DealFacts, property: &str, value: Option<f64>) -> String {
    match value {
        Some(v) => format!("{} 件", v.round()),
        None => facts.missing_text(property).to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
/// MTG で聞くこと (D219)。報告書の本文とは別の枠に出し、顧客に渡す文に混ぜない (D252)。
/// `renewal` は、短い契約の、初回の次の定期 MTG (D240)
fn ask_text(facts: &DealFacts, renewal: bool) -> String {
    let mut out = format!(
        "□ 採用は何名になったか（取引の記録は {}）\n\
         □ 面接した人の結果（取引の記録は面接 {}）\n\
         □ 採用した人の入社日と、いまの様子\n\
         □ 見送った人の理由",
        count_text(facts, "syoudaku", facts.hires),
        count_text(facts, "mensetu", facts.interviews)
    );
    if renewal {
        out.push_str(
            "\n\n継続の情報\n□ いまの満足度と、足りないと思っていること\n\
             □ 契約を続ける気持ちと、決める人・決める時期\n□ 次の採用の予定（職種・人数・時期）",
        );
    }
    out
}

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
        count_text(facts, "mensetu", facts.interviews)
    ));
    out.push_str(&format!(
        "採用: {}（取引の累計・{today} 時点）\n",
        count_text(facts, "syoudaku", facts.hires)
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

/// 見張り役が作った下書きの印（`savedBy`）。画面の保存の一覧に「だれが保存したか」として出る。
/// 取引ごとに 1 件だけ持ち、次に作るときはこれを置き換える（D67）。
const AUTO_BY: &str = "流れの見張り役（自動の下書き）";
/// 画面が既定で外す補足のスライド（`reportSlidesModel.ts` の `SUPPLEMENT_SLIDES` から `trend` を除いたもの）。
const DEFAULT_OFF: [&str; 4] = ["changes", "applicants", "reasons", "around"];

/// 保存する下書きの形。報告書の画面の初めの値（`ReportSlides.tsx` の既定）と同じ項目を持つ。
/// 数字は持たない（開くたびに集計から作り直す）。宛名・件名・作成者は人が入れる。
fn report_draft(periods: &Periods, today: NaiveDate) -> Value {
    json!({
        "from": periods.from.to_string(),
        "to": periods.to.to_string(),
        "previousFrom": periods.previous_from.to_string(),
        "previousTo": periods.previous_to.to_string(),
        "mtg": periods.mtg.map(|d| d.to_string()),
        "addressee": "",
        "subject": "",
        "owner": "",
        "meetingOn": today.to_string(),
        "off": DEFAULT_OFF,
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
    keep(items)
}

fn is_auto(item: &Value) -> bool {
    item["savedBy"].as_str() == Some(AUTO_BY)
}

/// 人の分は新しい `MAX_SAVED` 件、見張り役の分は新しい 1 件だけ残す（新しい順のまま。D67。画面の `keep` と同じ）。
fn keep(sorted: Vec<Value>) -> Vec<Value> {
    let (mut humans, mut autos) = (0, 0);
    sorted
        .into_iter()
        .filter(|item| {
            let (count, max) = if is_auto(item) {
                (&mut autos, 1)
            } else {
                (&mut humans, MAX_SAVED)
            };
            *count += 1;
            *count <= max
        })
        .collect()
}

/// 保存しない理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NotSaved {
    /// 文字数が取引の項目に入らない
    TooLong,
}

/// 新しい下書きを足した値。直近 `MAX_SAVED` 件の枠は人が保存した分だけで数え、見張り役の分は枠の外に
/// 1 件だけ持つ（前の見張り役の分は置き換える。D67）。人の分は押し出さない。
fn saved_value(
    current: Option<&str>,
    periods: &Periods,
    saved_at: &str,
    today: NaiveDate,
) -> Result<String, NotSaved> {
    let mut items: Vec<Value> = read_saved(current)
        .into_iter()
        .filter(|item| !is_auto(item))
        .collect();
    items.insert(
        0,
        json!({"savedAt": saved_at, "savedBy": AUTO_BY, "draft": report_draft(periods, today)}),
    );
    let text = json!({"version": 1, "items": items}).to_string();
    if text.chars().count() > MAX_SAVE_CHARS {
        return Err(NotSaved::TooLong);
    }
    Ok(text)
}

/// 期間の表示（例「2026/12/02〜2027/01/02」。年が同じなら終わりの年を省く）。
fn period_text(from: NaiveDate, to: NaiveDate) -> String {
    let end = if from.year() == to.year() {
        to.format("%m/%d")
    } else {
        to.format("%Y/%m/%d")
    };
    format!("{}〜{end}", from.format("%Y/%m/%d"))
}

/// 書く値（JSON）の代わりに画面に出す文。
fn new_text(current: Option<&str>, periods: &Periods) -> String {
    let mut text = format!(
        "今回の期間 {}、前回の期間 {}",
        period_text(periods.from, periods.to),
        period_text(periods.previous_from, periods.previous_to)
    );
    if let Some(mtg) = periods.mtg {
        text.push_str(&format!("、前回の MTG {}", mtg.format("%Y/%m/%d")));
    }
    text.push_str("。文章と数字は空のまま");
    let humans = read_saved(current).iter().filter(|i| !is_auto(i)).count();
    if humans > 0 {
        text.push_str(&format!("。人が保存した {humans} 件は残ります"));
    }
    text
}

/// 今の値（JSON）の代わりに画面に出す文（保存した日と件数）。項目が空なら `None`。
fn saved_text(raw: Option<&str>) -> Option<String> {
    let raw = raw.filter(|r| !r.trim().is_empty())?;
    let Some(all) = serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|v| v["items"].as_array().map(Vec::len))
    else {
        return Some("中身を読めない値が入っています（書くと消えます）".into());
    };
    let readable = read_saved(Some(raw));
    let days = |auto: bool| -> Vec<String> {
        readable
            .iter()
            .filter(|i| is_auto(i) == auto)
            .map(|i| {
                chrono::DateTime::parse_from_rfc3339(i["savedAt"].as_str().unwrap_or_default())
                    .map(|t| {
                        t.with_timezone(&crate::flow::detect::jst())
                            .format("%Y/%m/%d")
                            .to_string()
                    })
                    .unwrap_or_else(|_| "日付が読めない".into())
            })
            .collect()
    };
    let mut parts = Vec::new();
    for (name, days) in [("人が保存", days(false)), ("自動の下書き", days(true))] {
        if !days.is_empty() {
            parts.push(format!("{name} {} 件（{}）", days.len(), days.join("、")));
        }
    }
    // 読めない分・枠を超えた分は、書く値に入らない
    if all > readable.len() {
        parts.push(format!(
            "ほかに読めないか古い {} 件（書くと消えます）",
            all - readable.len()
        ));
    }
    if parts.is_empty() {
        return Some("保存した下書きは 0 件".into());
    }
    Some(parts.join("、"))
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

    fn saved(at: &str, by: Option<&str>) -> Value {
        json!({"savedAt": at, "savedBy": by, "draft": {
            "from": "2026-10-01", "to": "2026-10-31", "previousFrom": "2026-09-01",
            "previousTo": "2026-09-30", "off": [], "texts": {}}})
    }

    #[test]
    fn 保存する下書きは画面の初めの値と同じ項目を持つ() {
        let value = saved_value(
            None,
            &periods("2026-12-01", "2026-12-30"),
            "2026-12-30T10:00:00+09:00",
            day("2026-12-30"),
        )
        .unwrap();
        let parsed: Value = serde_json::from_str(&value).unwrap();
        let draft = &parsed["items"][0]["draft"];
        // 画面は開いた下書きの owner などをそのまま使うので、文字列で入っていないと落ちる
        for key in ["addressee", "subject", "owner", "meetingOn"] {
            assert!(draft[key].is_string(), "{key}: {draft}");
        }
        assert_eq!(draft["mtg"], "2026-12-01");
        assert_eq!(draft["meetingOn"], "2026-12-30");
        assert_eq!(
            draft["off"],
            json!(["changes", "applicants", "reasons", "around"])
        );
        assert_eq!(parsed["items"][0]["savedBy"], AUTO_BY);
    }

    #[test]
    fn 書く値は期間を読める文で出す() {
        let mut p = periods("2026-12-02", "2027-01-02");
        p.previous_from = day("2026-11-04");
        p.previous_to = day("2026-12-01");
        assert_eq!(
            new_text(None, &p),
            "今回の期間 2026/12/02〜2027/01/02、前回の期間 2026/11/04〜12/01、前回の MTG 2026/12/02。文章と数字は空のまま"
        );
        let current = json!({"items": [
            saved("2026-11-01T00:00:00+09:00", Some("担当")),
            saved("2026-12-01T00:00:00+09:00", Some(AUTO_BY)),
        ]})
        .to_string();
        assert!(new_text(Some(&current), &p).ends_with("。人が保存した 1 件は残ります"));
    }

    #[test]
    fn 今の値は保存した日と件数で出す() {
        assert_eq!(saved_text(None), None);
        assert_eq!(saved_text(Some(" ")), None);
        assert_eq!(
            saved_text(Some("{\"items\": []}")).as_deref(),
            Some("保存した下書きは 0 件")
        );
        for broken in ["{", "{\"items\": 1}"] {
            assert_eq!(
                saved_text(Some(broken)).as_deref(),
                Some("中身を読めない値が入っています（書くと消えます）")
            );
        }
        // 画面は UTC で保存する。日付は日本時間で出す
        let current = json!({"items": [
            saved("2026-11-30T16:00:00.000Z", Some("担当")),
            saved("2026-10-05T01:00:00.000Z", None),
            saved("2026-12-02T09:00:00+09:00", Some(AUTO_BY)),
            {"savedAt": "2026-09-01T00:00:00Z"},
        ]})
        .to_string();
        assert_eq!(
            saved_text(Some(&current)).as_deref(),
            Some("人が保存 2 件（2026/12/01、2026/10/05）、自動の下書き 1 件（2026/12/02）、ほかに読めないか古い 1 件（書くと消えます）")
        );
    }

    #[test]
    fn 見張り役の下書きは置き換え_人の報告書は押し出さない() {
        // 人の 2 件 + 前の見張り役の 1 件 → 見張り役の分だけ置き換える
        let current = json!({"version": 1, "items": [
            saved("2026-11-01T00:00:00+09:00", Some("担当")),
            saved("2026-12-01T00:00:00+09:00", Some(AUTO_BY)),
            saved("2026-10-01T00:00:00+09:00", None),
        ]})
        .to_string();
        let value = saved_value(
            Some(&current),
            &periods("2026-12-01", "2026-12-30"),
            "2026-12-30T10:00:00+09:00",
            day("2026-12-30"),
        )
        .unwrap();
        let parsed: Value = serde_json::from_str(&value).unwrap();
        let items = parsed["items"].as_array().unwrap();
        let at: Vec<&str> = items
            .iter()
            .map(|i| i["savedAt"].as_str().unwrap())
            .collect();
        assert_eq!(
            at,
            [
                "2026-12-30T10:00:00+09:00",
                "2026-11-01T00:00:00+09:00",
                "2026-10-01T00:00:00+09:00"
            ]
        );
        assert_eq!(items.iter().filter(|i| i["savedBy"] == AUTO_BY).count(), 1);

        // 人の報告書が 3 件あっても、人の分は消さず、見張り役の分を枠の外に 1 件足す
        let full = json!({"version": 1, "items": [
            saved("2026-10-01T00:00:00+09:00", Some("担当")),
            saved("2026-11-01T00:00:00+09:00", None),
            saved("2026-12-01T00:00:00+09:00", Some("担当")),
        ]})
        .to_string();
        let value = saved_value(
            Some(&full),
            &periods("2026-12-01", "2026-12-30"),
            "2026-12-30T10:00:00+09:00",
            day("2026-12-30"),
        )
        .unwrap();
        let items = read_saved(Some(&value));
        assert_eq!(items.len(), MAX_SAVED + 1);
        assert_eq!(items.iter().filter(|i| !is_auto(i)).count(), MAX_SAVED);
    }

    #[test]
    fn 見張り役が保存したあとに人が保存しても人の古い報告書は消えない() {
        // 人2・人1 → 見張り役が保存 → 人が画面で保存（画面の savedValue と同じ決まりで読む）
        let human = json!({"version": 1, "items": [
            saved("2026-11-01T00:00:00+09:00", Some("担当")),
            saved("2026-10-01T00:00:00+09:00", None),
        ]})
        .to_string();
        let after_auto = saved_value(
            Some(&human),
            &periods("2026-12-01", "2026-12-30"),
            "2026-12-30T10:00:00+09:00",
            day("2026-12-30"),
        )
        .unwrap();
        let mut items = read_saved(Some(&after_auto));
        items.insert(0, saved("2026-12-31T10:00:00+09:00", Some("担当")));
        let at: Vec<String> = keep(items)
            .iter()
            .filter(|i| !is_auto(i))
            .map(|i| i["savedAt"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            at,
            [
                "2026-12-31T10:00:00+09:00",
                "2026-11-01T00:00:00+09:00",
                "2026-10-01T00:00:00+09:00"
            ]
        );
    }

    #[test]
    fn 見張り役の印は画面と同じ文字() {
        let screen = include_str!("../../../frontend/src/screens/job-copy/reportSaveModel.ts");
        assert!(
            screen.contains(&format!("export const AUTO_SAVED_BY = '{AUTO_BY}';")),
            "画面の AUTO_SAVED_BY と Rust の AUTO_BY が違う"
        );
        assert!(screen.contains(&format!("export const MAX_SAVED = {MAX_SAVED};")));
    }

    #[test]
    fn 読めない既存の値は捨て_長すぎるときは人の報告書を落とさずに保存しない() {
        // 既存の値が壊れていても、新しい下書きは残る
        let value = saved_value(
            Some("{\"items\": 1}"),
            &periods("2026-12-01", "2026-12-30"),
            "t",
            day("2026-12-30"),
        )
        .unwrap();
        let parsed: Value = serde_json::from_str(&value).unwrap();
        assert_eq!(parsed["items"].as_array().unwrap().len(), 1);
        // 人の長い報告書があって入りきらないときは、落とさずに保存しない
        let huge = json!({"items": [{
            "savedAt": "2026-12-01T00:00:00+09:00", "savedBy": "担当",
            "draft": {"from": "x".repeat(MAX_SAVE_CHARS), "to": "a", "previousFrom": "a",
                      "previousTo": "a", "off": [], "texts": {}}}]})
        .to_string();
        assert_eq!(
            saved_value(
                Some(&huge),
                &periods("2026-12-01", "2026-12-30"),
                "t",
                day("2026-12-30")
            ),
            Err(NotSaved::TooLong)
        );
    }

    #[test]
    fn 同じ日のmtgの記録が重なっても前回の期間は前のmtgの日から() {
        // 12/01 に録画と Zoom の開催記録の両方がある。その前の MTG は 11/10
        let dates = [day("2026-11-10"), day("2026-12-01"), day("2026-12-01")];
        let p = periods_of(&dates, day("2026-12-30"), 4);
        assert_eq!(p.from, day("2026-12-01"));
        assert_eq!(p.to, day("2026-12-30"));
        assert_eq!(p.previous_from, day("2026-11-10"));
        assert_eq!(p.previous_to, day("2026-11-30"));
        // MTG が 1 回だけなら、同じ長さの直前
        let p = periods_of(
            &[day("2026-12-01"), day("2026-12-01")],
            day("2026-12-30"),
            4,
        );
        assert_eq!(p.previous_from, day("2026-11-01"));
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

    #[test]
    fn indeedの欄はスイッチが止まっていれば出さない() {
        assert!(indeed_fields(None).is_empty());
        let f = indeed_fields(Some(&Ok(Vec::new())));
        assert_eq!(f.len(), 1);
        assert_eq!(
            f[0].current.as_deref(),
            Some("まだありません（無くても進められます）")
        );
    }

    #[test]
    fn 予定日の分かる行と継続の確かめの行にも付く() {
        for j in ["J22", "J22d"] {
            assert!(for_junction(j).any(|d| d.id() == "regular_report"), "{j}");
        }
        for j in ["J23", "J24"] {
            assert!(for_junction(j).any(|d| d.id() == "renewal_proposal"), "{j}");
        }
    }
}
