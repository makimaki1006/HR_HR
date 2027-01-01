//! 6-2 MTG のまとめのメールの文 (A27)。議事に残っている「決まったこと」と「次回までの約束」だけを並べる。
//!
//! - **一番新しい MTG の議事が読めないときは文を作らない** (前の回の議事で代わりにしない)。
//!   MTG の当日に出る行 (J20d。D216) だけは、議事が無くても空欄の型で出す
//! - AI は呼ばない。議事に無いことは書かない。顧客の懸念・温度感など、社内の見立ては入れない
//! - 応募者の名前が入ることがあるので、名前・連絡先・会議番号を伏せてから出す
//! - 送らない (表示とコピーだけ)

use chrono::{Duration, NaiveDate};
use serde_json::{json, Value};

use super::cs_facts::{self, jp_day, Customer};
use super::settings::{check_text, fill, SettingSpec};
use super::*;
use crate::flow::external;
use crate::handlers::job_copy_live::{
    applicant_reasons::{mask_personal_details, MASK},
    mask_names, MeetingInternal,
};

static SUBJECT: SettingSpec = SettingSpec {
    key: "mail_templates.mtg_summary_subject",
    label: "MTG のまとめのメールの件名",
    default: || json!("{MTG の日} のお打ち合わせのまとめ（{会社名}様）"),
    check: check_text,
};
static BODY: SettingSpec = SettingSpec {
    key: "mail_templates.mtg_summary",
    label: "MTG のまとめのメールの文面",
    default: || {
        json!(
            "{会社名}\nご担当者様\n\n\
             お世話になっております。{担当} です。\n\
             {MTG の日} はお打ち合わせのお時間をいただき、ありがとうございました。\n\
             お話しした内容をまとめましたので、相違がございましたらお知らせください。\n\n\
             {まとめ}\n\n\
             引き続きよろしくお願いいたします。"
        )
    },
    check: check_text,
};
/// この言葉がある行は、社内の話かもしれないのでメールに入れず、別の欄に出す
static HOLD_WORDS: SettingSpec = SettingSpec {
    key: "mtg_summary.hold_words",
    label: "まとめのメールに入れない行の言葉",
    default: || {
        json!([
            "社内",
            "上長",
            "上司",
            "値引",
            "割引",
            "原価",
            "利益",
            "粗利",
            "解約",
            "クレーム",
            "稟議"
        ])
    },
    check: |v| match v.as_array() {
        Some(a)
            if a.len() <= 100
                && a.iter()
                    .all(|w| w.as_str().is_some_and(|w| !w.trim().is_empty())) =>
        {
            Ok(())
        }
        _ => Err("空でない言葉の一覧（100 個まで）にしてください".into()),
    },
};
/// これより前の MTG のまとめは作らない
static MAX_DAYS: SettingSpec = SettingSpec {
    key: "mtg_summary.max_days",
    label: "まとめのメールを作る MTG の古さの上限（日）",
    default: || json!(7),
    check: |v| match v.as_u64() {
        Some(1..=60) => Ok(()),
        _ => Err("1〜60 の整数にしてください".into()),
    },
};

pub static DRAFTER: MtgSummary = MtgSummary;

pub struct MtgSummary;

/// MTG の当日に「まとめと宿題を送る」行 (D216)
const SAME_DAY: &str = "J20d";

impl Drafter for MtgSummary {
    fn id(&self) -> &'static str {
        "mtg_summary"
    }
    fn label(&self) -> &'static str {
        "MTG のまとめのメール"
    }
    fn junctions(&self) -> &'static [&'static str] {
        // MTG の当日の行、初回 MTG が済んだ行、MTG で約束したことの行 (定期 MTG の後にも出る)
        &[SAME_DAY, "J20", external::JUNCTION]
    }
    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![&SUBJECT, &BODY, &HOLD_WORDS, &MAX_DAYS]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            cs_facts::check_deal(task)?;
            let deal = task.object_id.clone();
            let events =
                crate::handlers::cs_dashboard::routes::deal_events(std::slice::from_ref(&deal))
                    .await
                    .map_err(|_| {
                        tracing::warn!("flow mtg_summary: MTG の記録を読めませんでした");
                        DraftError(
                    "議事（コンサルKPI のシート）を読めなかったため、まとめの文は作っていません"
                        .into(),
                )
                    })?
                    .remove(&deal)
                    .unwrap_or_default();
            let max_days = ctx.setting(&MAX_DAYS).as_i64().unwrap_or(7);
            let words = words_of(&ctx.setting(&HOLD_WORDS));
            let minutes = latest(&events, ctx.now.date_naive(), max_days, &words);
            let form = (task.junction == SAME_DAY)
                .then(|| super::cs_assigned::parse_day(&task.started_at))
                .flatten();
            let customer = match minutes {
                Err(_) if form.is_none() => Customer::default(),
                _ => cs_facts::customer(ctx, &deal).await?,
            };
            let text = |s: &SettingSpec| ctx.setting(s).as_str().unwrap_or_default().to_string();
            Ok(vec![assemble(
                task,
                &minutes,
                form,
                &customer,
                &text(&SUBJECT),
                &text(&BODY),
            )])
        })
    }
}

/// メールに書く、伏せた後の議事
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Minutes {
    day: Option<NaiveDate>,
    decided: Vec<String>,
    ours: Vec<String>,
    theirs: Vec<String>,
    /// 弊社とお客様のどちらがするか、記録から決められない約束
    unknown: Vec<String>,
    next: Option<String>,
    /// 社内の話かもしれないので、メールに入れない行
    held: Vec<String>,
    /// この取引の録画かが推定
    uncertain: bool,
    /// 同じ日に議事のある MTG が 2 つ以上ある
    several: bool,
    /// 同じ日に、議事の無い録画もある
    missing: bool,
}

/// 名前・連絡先・会議番号を伏せる (会議番号を先に。電話番号の伏せ方が番号の一部だけを変えないように)
fn mask(text: &str) -> String {
    let t = mask_names(text, &MeetingInternal::new(std::iter::empty()));
    mask_personal_details(&t)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn words_of(v: &Value) -> Vec<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|w| w.trim().to_string())
        .collect()
}

/// 一番新しい MTG の議事。文を作れないときは、その理由
fn latest(
    events: &[Value],
    today: NaiveDate,
    max_days: i64,
    words: &[String],
) -> Result<Minutes, String> {
    let internal = |t: &str| words.iter().any(|w| t.contains(w.as_str()));
    let text = |v: &Value| {
        v.as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let mut held: Vec<(NaiveDate, &Value)> = events
        .iter()
        .filter(|e| matches!(e["kind"].as_str(), Some("mtg" | "zoom_mtg")))
        .filter(|e| {
            e["attach"].is_null()
                || matches!(e["attach"]["state"].as_str(), Some("own" | "moved_in"))
        })
        .filter_map(|e| {
            let d = e["date"].as_str()?.get(..10)?;
            Some((NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()?, e))
        })
        .filter(|(d, _)| *d <= today)
        .collect();
    held.sort_by_key(|(d, e)| (*d, e["time"].as_str().unwrap_or("").to_string()));
    let Some(day) = held.last().map(|(d, _)| *d) else {
        return Err("MTG の記録がありません（オプションの契約など、コンサルKPI の対象に入らない案件も同じ表示になります）。まとめの文は作っていません。".into());
    };
    if today - day > Duration::days(max_days) {
        return Err(format!(
            "最後の MTG（{day}）から {max_days} 日を過ぎています。まとめの文は作っていません。"
        ));
    }
    let with_minutes: Vec<&Value> = held
        .iter()
        .filter(|(d, e)| *d == day && e["extracted"] == true)
        .map(|(_, e)| *e)
        .collect();
    let Some(e) = with_minutes.last() else {
        return Err(format!(
            "一番新しい MTG（{day}）の議事がまだありません。まとめの文は作っていません（前の回の議事では代わりにしません）。"
        ));
    };
    let mut m = Minutes {
        day: Some(day),
        uncertain: e["link_certainty"].as_str().is_some_and(|c| c != "高"),
        several: with_minutes.len() > 1,
        missing: held
            .iter()
            .any(|(d, e)| *d == day && e["kind"] == "mtg" && e["extracted"] != true),
        ..Default::default()
    };
    // 顧客の側の発言か約束が 1 つも無ければ、社内だけの打ち合わせかもしれない
    let mut customer_spoke = false;
    for d in e["decided"].as_array().into_iter().flatten() {
        customer_spoke |= d["side"] == "顧客";
        if let Some(t) = text(&d["point"]) {
            if internal(&t) {
                m.held.push(mask(&t));
            } else {
                m.decided.push(mask(&t));
            }
        }
    }
    if let Some(t) = text(&e["next"]) {
        if internal(&t) {
            m.held.push(mask(&t));
        } else {
            m.next = Some(mask(&t));
        }
    }
    for p in e["promises"].as_array().into_iter().flatten() {
        let Some(task) = text(&p["task"]) else {
            continue;
        };
        let mut line = mask(&task);
        let due = text(&p["due"]);
        if let Some(due) = &due {
            line.push_str(&format!("（期限：{}）", mask(due)));
        }
        let owner = p["owner"].as_str().unwrap_or("");
        let has = |words: &[&str]| words.iter().any(|w| owner.contains(w));
        let (ours, theirs) = (
            has(&["自社", "弊社"]),
            has(&["顧客", "お客様", "先方", "貴社"]),
        );
        customer_spoke |= theirs;
        // 期限の言葉 (「上長の確認後」など) も本文に出るので、同じに見る
        if internal(&task) || due.as_deref().is_some_and(internal) {
            m.held.push(line);
            continue;
        }
        match (ours, theirs) {
            (true, false) => m.ours.push(line),
            (false, true) => m.theirs.push(line),
            _ => m.unknown.push(line),
        }
    }
    if !customer_spoke {
        return Err(format!(
            "{day} の議事に、顧客の側の発言も約束もありません。社内だけの打ち合わせかもしれないので、まとめの文は作っていません。"
        ));
    }
    if m.decided.is_empty() && m.ours.is_empty() && m.theirs.is_empty() && m.unknown.is_empty() {
        return Err(format!(
            "{day} の議事に、メールに書ける決まったことと約束の記録がありません。まとめの文は作っていません。"
        ));
    }
    Ok(m)
}

/// 期限の欄 (人が日付を入れる)
const DUE_BLANK: &str = "（期限：　月　日）";

/// `form` は、MTG の当日の行の MTG の日。その日の議事が無ければ空欄の型で出し、宿題の期限・直す求人 (D267)・掲載の予定日の欄を置く
fn assemble(
    task: &FlowTask,
    minutes: &Result<Minutes, String>,
    form: Option<NaiveDate>,
    customer: &Customer,
    subject: &str,
    body: &str,
) -> FlowDraft {
    let mut draft = FlowDraft {
        id: "mail".into(),
        kind: FlowDraftKind::Mail,
        title: "MTG のまとめのメール（顧客あての下書き。表示とコピーだけ）".into(),
        sources: vec![
            FlowDraftSource {
                label: "案件管理（MTG の記録）".into(),
                url: Some(format!("/app/job-copy?deal={}", task.object_id)),
                ..Default::default()
            },
            cs_facts::deal_source(task),
        ],
        ..Default::default()
    };
    let blank = Minutes {
        day: form,
        ..Default::default()
    };
    let m = match (minutes, form) {
        (Ok(m), None) => m,
        (Ok(m), Some(day)) if m.day == Some(day) => m,
        (_, Some(day)) => {
            draft.warnings.push(format!(
                "{} の MTG の議事がまだ無いため、空欄の型で出しています。メモか録画を見て埋めてください（議事は夜に入るので、翌日に作り直すと入ることがあります）。",
                jp_day(day)
            ));
            &blank
        }
        (Err(why), None) => {
            draft.kind = FlowDraftKind::Doc;
            draft.title = "MTG のまとめのメール（文は作っていません）".into();
            draft.warnings.push(why.clone());
            return draft;
        }
    };
    let mut parts: Vec<String> = Vec::new();
    // 当日の行: 書くことの無い欄も残し、お願いには期限の欄を付ける (D216)
    let fill_in = |lines: &[String], due: bool| -> Vec<String> {
        if form.is_none() {
            return lines.to_vec();
        }
        if lines.is_empty() {
            return vec![format!("（　　　）{}", if due { DUE_BLANK } else { "" })];
        }
        (lines.iter())
            .map(|l| match due && !l.contains("（期限：") {
                true => format!("{l}{DUE_BLANK}"),
                false => l.clone(),
            })
            .collect()
    };
    for (head, lines) in [
        ("■ 決まったこと", &fill_in(&m.decided, false)),
        ("■ 弊社で進めること", &fill_in(&m.ours, true)),
        ("■ 貴社にお願いしたいこと", &fill_in(&m.theirs, true)),
        ("■ 進めること（どちらが行うか確認してください）", &m.unknown),
    ] {
        if !lines.is_empty() {
            let list: Vec<String> = lines.iter().map(|l| format!("・{l}")).collect();
            parts.push(format!("{head}\n{}", list.join("\n")));
        }
    }
    if form.is_some() {
        parts.push("■ 直す求人\n・（求人名：　　　）（直す所：　　　）".into());
        parts.push("■ 掲載の予定日\n・　月　日".into());
        draft.warnings.push(
            "空欄（期限・直す求人・掲載の予定日など）を埋めてから送ってください。要らない欄は消してください。"
                .into(),
        );
    }
    if let Some(next) = &m.next {
        parts.push(format!("■ 次回のお打ち合わせ\n・{next}"));
    }
    let summary = parts.join("\n\n");
    let from_minutes = *m != blank;
    if from_minutes {
        draft.warnings.push(
            "議事（AI が書いた記録）をそのまま並べています。送る前に、録画か記憶と照らしてください。"
                .into(),
        );
    }
    draft.warnings.push(
        "同じまとめが、この案件のほかの約束の行にも出ます。もう送っていないか確かめてください。"
            .into(),
    );
    draft.warnings.push(
        "応募者の名前が残っていないか確かめてください。敬称の無い名前は伏せられないことがあります。"
            .into(),
    );
    draft.warnings.push(
        "MTG の記録は夜に更新されます。きょうの MTG は、まだ入っていないことがあります。".into(),
    );
    if !m.held.is_empty() {
        draft.fields.push(FlowDraftField {
            label: "メールに入れていないもの".into(),
            current: Some(m.held.join("／")),
            proposed: None,
            source: "議事のうち、社内の話かもしれない行（送る前に確かめる）".into(),
        });
    }
    if !m.unknown.is_empty() {
        draft
            .warnings
            .push("弊社と顧客のどちらが行うか分からない約束があります。".into());
    }
    if summary.contains("期限：") {
        draft
            .warnings
            .push("期限は話したときの言葉のままです。「来週」などは日付に直してください。".into());
    }
    if summary.contains("（名前）") || summary.contains(MASK) {
        draft
            .warnings
            .push("名前などを伏せた所があります。要る所は直してください。".into());
    }
    if m.uncertain {
        draft.warnings.push(
            "この案件の録画かどうかは推定です。別の会社の話でないか確かめてください。".into(),
        );
    }
    if m.several {
        draft.warnings.push(
            "同じ日に議事のある MTG が 2 つ以上あります。最後のものだけを使っています。".into(),
        );
    }
    if m.missing {
        draft.warnings.push(
            "同じ日に、議事のまだ無い MTG の録画もあります。どちらのまとめか確かめてください。"
                .into(),
        );
    }
    draft.warnings.extend(customer.warnings());
    let day = m.day.map(jp_day).unwrap_or_default();
    let values = [
        ("会社名", customer.company_text()),
        ("担当", customer.owner_text()),
        ("MTG の日", day.as_str()),
        ("まとめ", summary.as_str()),
    ];
    draft.body_text = Some(fill(body, &values));
    draft.mail = Some(FlowMail {
        to: customer.to.clone(),
        cc: vec![],
        subject: fill(subject, &values),
    });
    draft
}

#[cfg(test)]
pub(super) fn draft_for_test(
    task: &FlowTask,
    events: &[Value],
    today: NaiveDate,
    customer: &Customer,
) -> FlowDraft {
    assemble(
        task,
        &latest(events, today, 7, &words_of(&(HOLD_WORDS.default)())),
        (task.junction == SAME_DAY)
            .then(|| super::cs_assigned::parse_day(&task.started_at))
            .flatten(),
        customer,
        (SUBJECT.default)().as_str().unwrap(),
        (BODY.default)().as_str().unwrap(),
    )
}
