//! ユニット長に出す行と、ほかの担当の行に添える件数 (D222〜D224)。純粋関数 (HubSpot も時計も読まない)。
//!
//! - [`attend_rows`]: 「同席するか決める」。ランク S・A のアポだけを、担当のユニットのユニット長ごとに 1 行にまとめる (D223)
//! - [`fill_people`]: 「今日声をかける人」。できている「やること」の期限切れを、ユニットの人ごとに数える (D224)
//! - [`mention`]: 別の担当に出した行を、取引の担当の行に件数で添える (D222)
//!
//! ユニット長と所属は、担当の対応表で確かめた分だけを使う ([`Units`])。

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, FixedOffset, NaiveDate};

use super::detect::{detect, jst, parse_hubspot_time, unit_of_key, DetectCtx, FlowRecord};
use super::members::FlowMember;
use super::rules::{ResolvedRule, CURRENT_STAGE_ENTERED, UNIT_LEAD};
use super::units::Units;
use super::worker::is_carried;
use super::{AssigneeSource, FlowTask};
use crate::crm::apo_judge::trial::{ApoTrial, Trials};

/// アポ 1 件ずつの行。アポの質の試しの判定を添える
pub(crate) const APO_ROWS: [&str; 4] = ["J06", "J06b", "J06c", "J07"];
/// 名前を並べる数 (残りは人数か件数で書く)
const NAMES: usize = 5;
/// 商談の時刻 (`11:00` などの文字)・アポのランクと、ランクを決めたアポの時刻
const TIME: &str = "jikan";
const RANK: &str = crate::crm::talk_review::hs_store::RANK_PROP;
const RANK_ENTERED: &str = crate::crm::talk_review::hs_store::RANK_ENTERED_PROP;

/// [`attend_rows`] の結果
#[derive(Debug, Default)]
pub(crate) struct AttendRows {
    pub tasks: Vec<FlowTask>,
    /// 行の key → 並べる商談
    pub lists: HashMap<String, Vec<FlowMember>>,
    /// 担当のユニットか、ユニット長が決まっていない商談の件数 (ランク S・A の分だけ)
    pub no_lead: u32,
}

/// 1 件の商談を、いつから並べられるようになったか (アポが入った時刻か、出す日の遅い方)
fn listed_from(t: &FlowTask, r: &FlowRecord) -> Option<DateTime<FixedOffset>> {
    let shown = DateTime::parse_from_rfc3339(&t.started_at).ok()?;
    let entered = r.prop(CURRENT_STAGE_ENTERED).and_then(parse_hubspot_time);
    Some(
        entered
            .map_or(shown, |e| e.max(shown))
            .with_timezone(&jst()),
    )
}

/// 今のアポのランク (S・A・B・C)。前のアポのランクが残っているだけなら無し
fn rank_of(r: &FlowRecord) -> Option<&str> {
    let rank = r.prop(RANK).filter(|v| ["S", "A", "B", "C"].contains(v))?;
    let at = |p: &str| r.prop(p).and_then(parse_hubspot_time);
    let gap = at(RANK_ENTERED)? - at(CURRENT_STAGE_ENTERED)?;
    (gap.num_seconds().abs() <= 1).then_some(rank)
}

/// 今のアポの試しの判定 (アポの質。HubSpot には書いていない)
fn trial_of<'a>(r: &FlowRecord, trials: &'a Trials) -> Option<&'a ApoTrial> {
    trials.of(
        &r.id,
        r.prop(CURRENT_STAGE_ENTERED).and_then(parse_hubspot_time)?,
    )
}

/// アポの行に、試しの判定が同席推奨・警告だったことを添える (通常と、判定の無いものには何も書かない)
pub(crate) fn note_trials(records: &[FlowRecord], trials: &Trials, tasks: &mut [FlowTask]) {
    if trials.is_empty() {
        return;
    }
    let by_id: HashMap<&str, &FlowRecord> = records.iter().map(|r| (r.id.as_str(), r)).collect();
    for t in tasks.iter_mut() {
        let trial = (by_id.get(t.object_id.as_str())).and_then(|r| trial_of(r, trials));
        let Some(text) = trial.filter(|x| !x.normal()).and_then(ApoTrial::short) else {
            continue;
        };
        t.action = format!("{}（{text}）", t.action);
    }
}

/// 済みを覚えるための、商談 1 件の印 (番号と商談の月日。短くするため番号は 36 進)
fn mark_of(t: &FlowTask) -> String {
    let mut n: u64 = t.object_id.parse().unwrap_or(0);
    let mut id = Vec::new();
    while n > 0 {
        id.push(char::from_digit((n % 36) as u32, 36).unwrap_or('0'));
        n /= 36;
    }
    let day = t.meeting_on.as_deref().unwrap_or("").replace('-', "");
    format!(
        "{}-{}",
        id.iter().rev().collect::<String>(),
        day.get(4..).unwrap_or("")
    )
}

/// 「同席するか決める」の行を、ユニット長ごとに 1 つ作る。
///
/// 「済み」は、その時に並んでいた商談の分だけに効く: key に並べた商談の番号と日付を入れ、次からはそこに無い商談
/// (後から入ったアポ・担当が移ってきたアポ・日を決め直した商談・出す日が来た商談) だけを並べる。
/// 並べるのは、今のアポのランクが S か A の商談だけ (オーナー決定 2027-01-02)。ランクの無い商談・B・C・
/// 前のアポのランクが残っているだけの商談は出さず、件数にも数えない。ランクが決まった次の周回から出る。
/// ユニット長が自分で担当する商談は並べない
pub(crate) fn attend_rows(
    rule: &ResolvedRule,
    records: &[FlowRecord],
    ctx: &DetectCtx,
    units: &Units,
    trials: &Trials,
) -> AttendRows {
    let mut out = AttendRows::default();
    let mut one = rule.clone();
    one.rule.aggregate = None;
    let prefix = format!("{}:unit:", rule.rule.id);
    // ユニット → 済みにした行に並んでいた商談 (番号と日付)
    let mut decided: HashSet<(&str, &str)> = HashSet::new();
    for key in ctx.marked.keys() {
        let Some((unit, list)) = (key.strip_prefix(&prefix)).and_then(|x| x.rsplit_once(':'))
        else {
            continue;
        };
        decided.extend(list.split(',').map(|m| (unit, m)));
    }
    let by_id: HashMap<&str, &FlowRecord> = records.iter().map(|r| (r.id.as_str(), r)).collect();
    struct Row<'a> {
        task: FlowTask,
        record: &'a FlowRecord,
        listed: DateTime<FixedOffset>,
        mark: String,
        owner: String,
    }
    let mut groups: BTreeMap<String, Vec<Row>> = BTreeMap::new();
    for task in detect(&one, records, ctx).tasks {
        let Some(record) = by_id.get(task.object_id.as_str()).copied() else {
            continue;
        };
        if !matches!(rank_of(record), Some("S" | "A")) {
            continue;
        }
        let owner = (record.prop("hubspot_owner_id")).and_then(|id| ctx.owners.get(id));
        let unit = owner.and_then(|o| units.unit_of(&o.email));
        let Some((unit, lead)) = unit.and_then(|u| Some((u, units.lead(u)?))) else {
            out.no_lead += 1;
            continue;
        };
        if owner.is_some_and(|o| o.email.trim().eq_ignore_ascii_case(lead.trim())) {
            continue;
        }
        let Some(listed) = listed_from(&task, record) else {
            continue;
        };
        let mark = mark_of(&task);
        if decided.contains(&(unit, mark.as_str())) {
            continue;
        }
        groups.entry(unit.to_string()).or_default().push(Row {
            task,
            record,
            listed,
            mark,
            owner: owner.map(|o| o.name.clone()).unwrap_or_default(),
        });
    }
    let today = ctx.today();
    for (unit, mut rows) in groups {
        let time = |r: &Row| r.record.prop(TIME).unwrap_or("").to_string();
        rows.sort_by_key(|r| (r.task.meeting_on.clone(), time(r), r.task.object_id.clone()));
        let marks: Vec<&str> = rows.iter().map(|r| r.mark.as_str()).collect();
        let key = format!("{prefix}{unit}:{}", marks.join(","));
        // 期限は商談の前営業日。その日を過ぎてから入ったアポは、入った日
        let due = (rows.iter())
            .filter_map(|r| {
                let due: NaiveDate = r.task.due_on.parse().ok()?;
                Some(due.max(ctx.cal.on_or_after(r.listed.date_naive())))
            })
            .min()
            .unwrap_or(today);
        let mut days: BTreeMap<String, usize> = BTreeMap::new();
        for r in &rows {
            *days.entry(md(r.task.meeting_on.as_deref())).or_default() += 1;
        }
        let days: Vec<String> = days.iter().map(|(d, n)| format!("{d} {n} 件")).collect();
        out.lists.insert(
            key.clone(),
            rows.iter()
                .map(|r| {
                    let mut about = vec![format!(
                        "{} {}",
                        md(r.task.meeting_on.as_deref()),
                        r.record.prop(TIME).unwrap_or("時刻なし")
                    )];
                    if !r.owner.trim().is_empty() {
                        about.push(format!("担当 {}", r.owner.trim()));
                    }
                    about.extend(rank_of(r.record).map(|x| format!("ランク {x}")));
                    about.extend(trial_of(r.record, trials).and_then(ApoTrial::short));
                    FlowMember {
                        id: r.task.object_id.clone(),
                        title: format!("{}（{}）", r.task.title, about.join("・")),
                        since: String::new(),
                        hubspot_url: r.task.hubspot_url.clone(),
                        note: String::new(),
                    }
                })
                .collect(),
        );
        let started = rows.iter().map(|r| r.task.started_at.clone()).min();
        let n = rows.len();
        let scored: Vec<&ApoTrial> = (rows.iter())
            .filter_map(|r| trial_of(r.record, trials).filter(|t| t.scored()))
            .collect();
        let attend = scored.iter().filter(|t| t.attend()).count();
        let unjudged = n - scored.len();
        let mut first = rows.swap_remove(0).task;
        // 判定が無い商談を「勧めない」と読ませないよう、件数を分けて書く
        if !trials.is_empty() {
            first.action = format!(
                "{}（試しの判定で同席推奨: {attend} 件・判定なし: {unjudged} 件）",
                first.action
            );
        }
        out.tasks.push(FlowTask {
            app_url: Some(super::links::row_url(&key)),
            key,
            object_id: String::new(),
            title: format!("{unit} の商談 {n} 件（{}）", days.join("・")),
            started_at: started.unwrap_or_default(),
            due_on: due.to_string(),
            overdue_days: ctx.cal.between(due, today),
            count: Some(n as u32),
            meeting_on: None,
            ends_on: None,
            can_mark_done: rule.rule.can_mark_done,
            ..for_lead(first, units.lead(&unit).unwrap_or_default())
        });
    }
    out
}

fn md(day: Option<&str>) -> String {
    day.and_then(|d| d.parse::<NaiveDate>().ok())
        .map(|d| d.format("%m/%d").to_string())
        .unwrap_or_else(|| "日付なし".into())
}

/// 確かめたユニット長の行にする
fn for_lead(t: FlowTask, lead: &str) -> FlowTask {
    FlowTask {
        assignee_email: Some(lead.trim().to_string()),
        assignee_name: Some(UNIT_LEAD.to_string()),
        assignee_missing: false,
        assignee_source: AssigneeSource::Confirmed,
        ..t
    }
}

/// 期限切れか (朝の知らせ・画面と同じ見方。休みの間に期限が来たものも入れる)
fn is_late(t: &FlowTask, today: &str) -> bool {
    t.overdue_days > 0 || (!t.due_on.is_empty() && t.due_on.as_str() < today)
}

/// 「今日声をかける人」の行 ([`super::rules::Rule::overdue_people`]) に、ユニットの人の期限切れの件数を多い順に書く。
/// 期限切れの人がいないユニットの行は外す。`tasks` は「済み」を除いた一覧。
/// 担当が確かまっている行だけを数える (朝の知らせのマネージャーの欄と同じ数)。戻り値は知らせる文
pub(crate) fn fill_people(
    rules: &[ResolvedRule],
    units: Option<&Units>,
    names: &HashMap<String, String>,
    today: NaiveDate,
    go_live: Option<NaiveDate>,
    tasks: &mut Vec<FlowTask>,
) -> Vec<String> {
    let mut problems = Vec::new();
    let today = today.to_string();
    for rule in rules.iter().filter(|r| r.rule.overdue_people) {
        let id = &rule.rule.id;
        let Some(units) = units else {
            tasks.retain(|t| t.junction != *id);
            problems.push(format!(
                "「{}」: ユニットの所属を読めないので出していません",
                rule.rule.label
            ));
            continue;
        };
        let mut late: HashMap<String, usize> = HashMap::new();
        for t in (tasks.iter()).filter(|t| {
            t.junction != *id
                && is_late(t, &today)
                && !is_carried(t, go_live)
                && !matches!(
                    t.assignee_source,
                    AssigneeSource::Candidate | AssigneeSource::Fallback
                )
        }) {
            if let Some(e) = &t.assignee_email {
                *late.entry(e.trim().to_ascii_lowercase()).or_default() += 1;
            }
        }
        tasks.retain_mut(|t| {
            if t.junction != *id {
                return true;
            }
            let Some(unit) = unit_of_key(id, &t.key) else {
                return false;
            };
            let lead = units.lead(unit).unwrap_or_default();
            let members = units.members(unit);
            let rechecks = units.rechecks(unit);
            if members.is_empty() && rechecks == 0 {
                problems.push(format!(
                    "「{}」: ユニット「{unit}」の人がまだ確かめられていないので出していません（担当の対応表で確かめると出ます）",
                    rule.rule.label
                ));
            }
            let mut people: Vec<(usize, String)> = members
                .into_iter()
                .filter(|m| !m.trim().eq_ignore_ascii_case(lead.trim()))
                .filter_map(|m| {
                    let m = m.trim().to_ascii_lowercase();
                    let n = *late.get(&m)?;
                    Some((n, names.get(&m).cloned().unwrap_or(m)))
                })
                .collect();
            if people.is_empty() {
                return false;
            }
            people.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            let mut list: Vec<String> = (people.iter().take(NAMES))
                .map(|(n, name)| format!("{name} {n} 件"))
                .collect();
            let rest = people.get(NAMES..).unwrap_or_default();
            if !rest.is_empty() {
                let n: usize = rest.iter().map(|(n, _)| n).sum();
                list.push(format!("ほか {} 人 {n} 件", rest.len()));
            }
            t.action = format!("{}（期限切れ: {}）", t.action, list.join("・"));
            if rechecks > 0 {
                t.action.push_str(&format!(
                    "。所属の確かめ直しが要る {rechecks} 人は入っていません"
                ));
            }
            true
        });
    }
    problems
}

/// 別の担当に出した行 ([`super::rules::Rule::mention_in`]) を、取引の担当の行に件数と名前で添える (D222)。
/// 取引の担当に相手の行が出ていなければ、どこにも添えない
pub(crate) fn mention(
    rules: &[ResolvedRule],
    deal_owners: &HashMap<String, String>,
    go_live: Option<NaiveDate>,
    tasks: &mut [FlowTask],
) {
    for rule in rules {
        let Some(spec) = &rule.rule.mention_in else {
            continue;
        };
        let mut by_owner: HashMap<String, Vec<String>> = HashMap::new();
        for t in (tasks.iter()).filter(|t| t.junction == rule.rule.id && !is_carried(t, go_live)) {
            if let Some(owner) = deal_owners.get(&t.key) {
                (by_owner.entry(owner.trim().to_ascii_lowercase()))
                    .or_default()
                    .push(t.title.clone());
            }
        }
        for t in tasks
            .iter_mut()
            .filter(|t| t.junction == spec.rule && !is_carried(t, go_live))
        {
            let Some(titles) = (t.assignee_email.as_ref())
                .and_then(|e| by_owner.get(&e.trim().to_ascii_lowercase()))
            else {
                continue;
            };
            let mut list: Vec<String> = titles
                .iter()
                .take(NAMES)
                .map(|x| format!("「{x}」"))
                .collect();
            if titles.len() > NAMES {
                list.push(format!("ほか {} 件", titles.len() - NAMES));
            }
            t.action = format!(
                "{}（{} {} 件: {}）",
                t.action,
                spec.note,
                titles.len(),
                list.join("・")
            );
        }
    }
}
