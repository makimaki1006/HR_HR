//! 朝の知らせの「やること」の欄 (2-1)。
//!
//! - 入力は 1-1 の今の一覧 (周回の結果) だけ。HubSpot は読み直さない。
//! - `manager` には、自分の分と、自分がユニット長のユニットの人ごとの期限切れの件数だけ
//!   (取引の名前は出さない。D96)。所属の確かめ直しが要る人は入れず、人数だけを出す (D106)。
//! - 宛先の人の分だけ (`assignee_source` が confirmed か取引の項目で決まったもの)。
//!   オーナーには、候補・空の役割の分もまとめて「担当が確かめられていないやること N 件」と出す。
//! - 期限を過ぎたもの → 今日が期限のもの、の順。種類 (つなぎ目) ごとに並べ、同じ種類が 5 件を超えたら
//!   「○○ が N 件」の 1 行にまとめる (画面のたたみ方と同じ数。D117)。
//! - 一覧が古い・まだ一度も確かめていない・`FLOW_ENABLED` が無い、の 3 つを分ける。
//!   `FLOW_ENABLED` が無いときは欄そのものを出さない (今の文面を 1 字も変えない)。
//! - 数えるのは応答の `tasks` だけ。動かし始める日より前から残っているもの (`carried`) は入れない
//!   (分けるのは見張り役の側。日は決まりの表の `go_live_date`)。
//! - 月曜だけ、週 1 の見直しで理由のある案件の件数を添える (画面と同じ計算)。
//! - 取引名は今の知らせと同じ範囲 (60 字まで・Slack の飾りを効かない形)。応募者の名前は出さない
//!   (1-1 の `title` が「応募」と番号だけ)。
use super::message::{escape, link, md};
use super::{Audience, Kind, Read, Role};
use crate::audit::AuditDb;
use crate::flow::detect::jst;
use crate::flow::rules::{NAME_MISMATCH, NO_PROPERTY};
use crate::flow::units::{self, Units};
use crate::flow::worker::{FlowState, CUT_SHORT, NEVER_JUDGED, NOT_COUNTED, NOT_VERIFIED};
use crate::flow::{AssigneeSource, FlowTask};
use crate::handlers::job_copy_live::weekly_review::Flagged;
use chrono::{DateTime, Datelike, NaiveDate, Utc, Weekday};
use std::collections::BTreeMap;

/// 同じ種類 (つなぎ目) がこの数を超えたら、1 件ずつ並べず 1 行にまとめる (D117)。
const FOLD_OVER: usize = 5;
/// 1 通に出す行数の上限 (仮)。
const MAX_ROWS: usize = 30;
/// 欄を止める設定 (`NOTICE_DM_FLOW_SECTION=0`)。
const SECTION_ENV: &str = "NOTICE_DM_FLOW_SECTION";
/// 行数の上限を変える設定 (仮)。
const MAX_ROWS_ENV: &str = "NOTICE_DM_FLOW_MAX_ROWS";
/// 画面へのリンク。
const SCREEN: &str = "/app/flow";
/// 週 1 の見直しの画面。
const WEEKLY_SCREEN: &str = "/app/job-copy?view=weekly";

/// 設定を読む (**ここ 1 か所だけ**)。欄を止める設定のときは `None`。
fn max_rows_from(section: Option<&str>, max_rows: Option<&str>) -> Option<usize> {
    if section.map(str::trim) == Some("0") {
        return None;
    }
    Some(
        max_rows
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|n| *n > 0)
            .unwrap_or(MAX_ROWS),
    )
}

fn max_rows() -> Option<usize> {
    max_rows_from(
        std::env::var(SECTION_ENV).ok().as_deref(),
        std::env::var(MAX_ROWS_ENV).ok().as_deref(),
    )
}

/// この欄を出す設定か。
pub(super) fn on() -> bool {
    FlowState::global().enabled && max_rows().is_some()
}

/// 確かめたユニットの所属を読む (監査 Turso の SELECT 1 回)。担当者の一覧は見張り役が最後に読んだもの。
/// 読めなければ `None` (その日のマネージャーには自分の分だけを出す)。
pub(super) async fn read_units(audit: AuditDb, now: DateTime<Utc>) -> Option<Units> {
    let owners = FlowState::global()
        .snapshot()
        .fresh_owners(now.with_timezone(&jst()));
    let read = match owners {
        Some(owners) => tokio::task::spawn_blocking(move || units::load(&audit, &owners))
            .await
            .unwrap_or_else(|_| Err("途中で止まりました".into())),
        None => Err("担当者の一覧がまだ無いか、古い".into()),
    };
    read.map_err(|reason| tracing::warn!(%reason, "知らせの DM: ユニットの所属を読めませんでした"))
        .ok()
}

/// 週 1 の見直しの件数を読む日か (月曜で、欄を出すとき)。ほかの日は計算もしない。
pub(super) fn wants_weekly(day: NaiveDate) -> bool {
    day.weekday() == Weekday::Mon && on()
}

/// 月曜に添える 1 行。`only` があれば、その取引だけを数える。
fn weekly_line(weekly: Option<&Flagged>, who: &Audience) -> Option<String> {
    let owner = if who.role == Role::Cs { "me" } else { "all" };
    let open = link(&format!("{WEEKLY_SCREEN}&owner={owner}"), "開く");
    let Some(weekly) = weekly else {
        return Some(format!(
            "⚠ 今日は、週 1 の見直しの件数は読めませんでした。　{open}"
        ));
    };
    let n = weekly
        .deal_ids
        .iter()
        .filter(|id| who.only.as_ref().is_none_or(|only| only.contains(*id)))
        .count();
    let missing = if weekly.missing.is_empty() {
        String::new()
    } else {
        format!("（{}はまだ入っていません）", weekly.missing.join("・"))
    };
    if n == 0 && weekly.missing.is_empty() {
        return None;
    }
    Some(format!(
        "*週 1 の見直し*: 理由のある案件 {n} 件{missing}　{open}"
    ))
}

/// 欄の中身を作る材料。
pub(super) struct Input<'a> {
    /// `FLOW_ENABLED` が入っているか。
    pub(super) enabled: bool,
    /// 最後に回り終えた時刻 (ISO、JST)。まだ一度も回っていなければ空。
    pub(super) as_of: &'a str,
    /// 2 周回分より古い。
    pub(super) stale: bool,
    /// 最後の周回で読めなかった決まりがある (その分は前に読めた内容)。
    pub(super) partial: bool,
    /// 見張り役が出している「うまくいっていないこと」。
    pub(super) problems: &'a [String],
    /// まだ一度も読めていない決まりの数。
    pub(super) unread_rules: u32,
    /// 確かめたユニットの所属。`manager` にだけ使う。読めなかったら `None`。
    pub(super) units: Option<&'a Units>,
    pub(super) tasks: &'a [FlowTask],
    pub(super) role: Role,
    /// 宛先のメール。
    pub(super) email: &'a str,
    /// 今日 (今日が期限の判定に使う)。
    pub(super) day: NaiveDate,
    /// 1 通に出す行数の上限。
    pub(super) max_rows: usize,
}

/// 担当が確かまっているか (役割の対応を確かめたか、取引の項目で決まった)。
fn is_confirmed(t: &FlowTask) -> bool {
    matches!(
        t.assignee_source,
        AssigneeSource::Confirmed | AssigneeSource::DealField
    )
}

/// その宛先に出す行か。担当でない人には送らない。
/// オーナーは全員分、`cs` と `manager` は自分が担当の分だけ (`manager` のユニットの人は [`unit_lines`])。
fn mine(t: &FlowTask, role: Role, email: &str) -> bool {
    is_confirmed(t)
        && match role {
            Role::Owner => true,
            Role::Cs | Role::Manager => t
                .assignee_email
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(email)),
        }
}

/// 期限の日が過ぎたか。休みの間に期限が来たもの (過ぎた日数は営業日で数えるので 0) も入れる。
fn is_late(t: &FlowTask, today: &str) -> bool {
    t.overdue_days > 0 || (!t.due_on.is_empty() && t.due_on.as_str() < today)
}

/// 担当の名前。HubSpot に姓名が無い人は、名前の欄にメールの @ より前が入っているので出さない。
fn person_name<'a>(t: &'a FlowTask, email: &str) -> &'a str {
    let local = email.split('@').next().unwrap_or(email);
    t.assignee_name
        .as_deref()
        .map(str::trim)
        .filter(|n| {
            !n.is_empty() && !n.eq_ignore_ascii_case(email) && !n.eq_ignore_ascii_case(local)
        })
        .unwrap_or("名前の分からない担当")
}

/// `manager` に添える、自分がユニット長のユニットの人ごとの期限切れの件数 (取引の名前は出さない。D96)。
/// ユニット長でなければ何も出さない。
fn unit_lines(input: &Input) -> Vec<String> {
    if input.role != Role::Manager {
        return Vec::new();
    }
    let Some(units) = input.units else {
        return vec!["⚠ ユニットの所属を読めなかったため、自分の分だけを出しています。".into()];
    };
    let today = input.day.to_string();
    let mut people: Vec<(String, usize)> = units
        .people_of_lead(input.email)
        .into_iter()
        .filter_map(|email| {
            let late: Vec<&FlowTask> = input
                .tasks
                .iter()
                .filter(|t| is_late(t, &today) && mine(t, Role::Manager, email))
                .collect();
            let name = person_name(late.first()?, email);
            Some((name.to_string(), late.len()))
        })
        .collect();
    let rechecks: usize = units
        .units_of_lead(input.email)
        .iter()
        .map(|unit| units.rechecks(unit))
        .sum();
    if people.is_empty() && rechecks == 0 {
        return Vec::new();
    }
    people.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut out = vec!["*ユニットの人の期限切れ*".to_string()];
    out.extend(
        people
            .iter()
            .map(|(name, n)| format!("・{} {n} 件", escape(name))),
    );
    if rechecks > 0 {
        out.push(format!(
            "所属の確かめ直しが {rechecks} 人（件数に入っていません）"
        ));
    }
    out
}

/// つなぎ目ごとに束ねる (並んだ順を保つ)。
fn kinds<'a>(tasks: &[&'a FlowTask]) -> Vec<(String, Vec<&'a FlowTask>)> {
    let mut order: Vec<String> = Vec::new();
    let mut map: BTreeMap<String, Vec<&'a FlowTask>> = BTreeMap::new();
    for t in tasks {
        if !map.contains_key(&t.junction) {
            order.push(t.junction.clone());
        }
        map.entry(t.junction.clone()).or_default().push(*t);
    }
    order
        .into_iter()
        .filter_map(|junction| {
            let rows = map.remove(&junction)?;
            let label = rows
                .first()
                .map(|r| r.junction_label.clone())
                .unwrap_or(junction);
            Some((label, rows))
        })
        .collect()
}

/// 上から並べる (過ぎた日数の多い順 → 期限の近い順 → 鍵の順)。
fn sorted<'a>(mut tasks: Vec<&'a FlowTask>) -> Vec<&'a FlowTask> {
    tasks.sort_by(|a, b| {
        b.overdue_days
            .cmp(&a.overdue_days)
            .then_with(|| a.due_on.cmp(&b.due_on))
            .then_with(|| a.key.cmp(&b.key))
    });
    tasks
}

/// 1 行 = つなぎ目の見出し・取引名・過ぎた日数・画面へのリンク。
fn row(t: &FlowTask, today: &str) -> String {
    let days = if t.overdue_days > 0 {
        format!("{} 日超過", t.overdue_days)
    } else if t.due_on.as_str() < today {
        // 休みの間に期限が来たもの (過ぎた日数は営業日で数えるので 0)
        t.due_on
            .parse::<NaiveDate>()
            .map(|d| format!("期限は {}", md(d)))
            .unwrap_or_else(|_| "期限切れ".into())
    } else {
        "今日が期限".to_string()
    };
    let count = t.count.map(|n| format!(" {n} 件")).unwrap_or_default();
    let url = t
        .app_url
        .as_deref()
        .filter(|u| u.starts_with('/'))
        .unwrap_or(SCREEN);
    format!(
        "・{}／{}{count}（{days}）　{}",
        escape(&t.junction_label),
        escape(&t.title),
        link(url, "開く")
    )
}

/// 同じ種類が多いときの 1 行。担当ごとに件数をまとめた行は、中の件数の合計も添える。
fn folded_row(label: &str, rows: &[&FlowTask]) -> String {
    let inside = if rows.iter().any(|t| t.count.is_some()) {
        let total: u32 = rows.iter().map(|t| t.count.unwrap_or(1)).sum();
        format!("（中の件数の合計 {total} 件）")
    } else {
        String::new()
    };
    format!(
        "・{} が {} 件{inside}　{}",
        escape(label),
        rows.len(),
        link(SCREEN, "開く")
    )
}

/// 最後に回り終えた時刻。今日なら時刻だけ、前の日なら日付も。
fn clock(as_of: &str, day: NaiveDate) -> String {
    let Ok(at) = DateTime::parse_from_rfc3339(as_of) else {
        return as_of.to_string();
    };
    let at = at.with_timezone(&jst());
    if at.date_naive() == day {
        at.format("%H:%M").to_string()
    } else {
        format!("{} {}", md(at.date_naive()), at.format("%H:%M"))
    }
}

/// 欄の中身を作る (純粋関数)。出すことが無ければ空。
pub(super) fn lines(input: &Input) -> Vec<String> {
    // `FLOW_ENABLED` が無いときは欄そのものを出さない。
    if !input.enabled {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    let unread = input.unread_rules > 0
        || (input.problems.iter()).any(|p| p.contains(NEVER_JUDGED) || p.contains(NOT_VERIFIED));
    // 一覧の状態を分ける (古い・まだ一度も確かめていない)。
    if input.as_of.trim().is_empty() {
        out.push("⚠ やることの一覧は、まだ全部を確かめ終えていません。".into());
    } else if input.stale {
        out.push(format!(
            "⚠ やることの一覧が {} から更新されていません。",
            clock(input.as_of, input.day)
        ));
    } else if input.partial && !unread {
        // まだ一度も読めていない決まりがあるときは、下でそう書く
        out.push("⚠ 一部を読めなかったため、その分は前に読めた内容です。".into());
    }
    // 数えられていない決まりがあるときは、件数が足りないことを書く (0 件と読ませない)
    let labels = |what: &str| {
        let names: Vec<String> = input
            .problems
            .iter()
            .filter(|p| p.contains(what))
            .map(|p| escape(p.split('」').next().unwrap_or(p).trim_start_matches('「')))
            .collect();
        (!names.is_empty()).then(|| names.join("・"))
    };
    let not_verified = labels(NOT_VERIFIED);
    if let Some(names) = labels(NEVER_JUDGED) {
        out.push(format!(
            "⚠ まだ一度も確かめられていないものがあり、下に入っていません: {names}"
        ));
    } else if unread && not_verified.is_none() && !input.as_of.trim().is_empty() {
        // 名前が分からなくても、足りないことは書く (as_of が空のときは上の 1 行で足りる)
        out.push("⚠ まだ読めていない決まりがあり、下に入っていません。".into());
    }
    if let Some(names) = not_verified {
        out.push(format!(
            "⚠ 確かめ終わっていない取引があり、その分は下に入っていません: {names}"
        ));
    }
    let stopped: Vec<String> = [NAME_MISMATCH, NO_PROPERTY]
        .into_iter()
        .filter_map(labels)
        .collect();
    if !stopped.is_empty() {
        out.push(format!(
            "⚠ 判定を止めていて、下に入っていないもの: {}",
            stopped.join("・")
        ));
    }
    if let Some(names) = labels(CUT_SHORT) {
        out.push(format!("⚠ 件数が多く途中までしか数えていないもの: {names}"));
    }
    if let Some(names) = labels(NOT_COUNTED) {
        out.push(format!("⚠ まだ数え終わっていないもの: {names}"));
    }
    let today = input.day.to_string();
    // 期限を過ぎた・今日が期限のものだけを数える (この欄に出す範囲と同じ。仮)
    // 日付は YYYY-MM-DD なので、文字のまま比べられる
    let in_scope =
        |t: &&FlowTask| t.overdue_days > 0 || (!t.due_on.is_empty() && t.due_on <= today);
    if input.role == Role::Owner {
        let unconfirmed = input
            .tasks
            .iter()
            .filter(in_scope)
            .filter(|t| !is_confirmed(t))
            .count();
        if unconfirmed > 0 {
            out.push(format!("担当が確かめられていないやること {unconfirmed} 件"));
        }
    }
    let mine: Vec<&FlowTask> = input
        .tasks
        .iter()
        .filter(in_scope)
        .filter(|t| mine(t, input.role, input.email))
        .collect();
    let overdue = sorted(
        mine.iter()
            .copied()
            .filter(|t| t.overdue_days > 0)
            .collect(),
    );
    let due_today = sorted(
        mine.iter()
            .copied()
            .filter(|t| t.overdue_days == 0)
            .collect(),
    );
    let mut emitted = 0usize;
    let mut hidden = 0usize;
    for (title, tasks) in [
        ("期限を過ぎたもの", overdue),
        ("今日が期限のもの", due_today),
    ] {
        if tasks.is_empty() {
            continue;
        }
        // 上限で行が出ないまとまりも、見出しと件数は出す。
        out.push(format!("*{title}*（{} 件）", tasks.len()));
        for (label, rows) in kinds(&tasks) {
            // 1 通の上限に達したら、種類ごとに出さず残りの件数だけにする。
            if emitted >= input.max_rows {
                hidden += rows.len();
                continue;
            }
            if rows.len() > FOLD_OVER {
                out.push(folded_row(&label, &rows));
                emitted += 1;
                continue;
            }
            out.push(format!("{}（{} 件）", escape(&label), rows.len()));
            let mut shown = 0usize;
            for t in &rows {
                if emitted >= input.max_rows {
                    break;
                }
                out.push(row(t, &today));
                shown += 1;
                emitted += 1;
            }
            if rows.len() > shown {
                out.push(format!(
                    "　{} は ほか {} 件",
                    escape(&label),
                    rows.len() - shown
                ));
            }
        }
    }
    if hidden > 0 {
        out.push(format!("ほか {hidden} 件は画面で見られます。"));
    }
    out.extend(unit_lines(input));
    out
}

/// 欄を作って返す。欄を出さないときは `None`。
/// `weekly` は週 1 の見直しの件数 (月曜だけ `Some`。中が `None` なら読めなかった)。
pub(super) fn read(
    day: NaiveDate,
    now: DateTime<Utc>,
    who: &Audience,
    email: &str,
    weekly: Option<&Option<Flagged>>,
    units: Option<&Units>,
) -> Option<(Kind, Read)> {
    let max_rows = max_rows()?;
    let flow = FlowState::global();
    // `FLOW_ENABLED` が無いときは欄そのものを出さない (今の文面を 1 字も変えない)。
    if !flow.enabled {
        return None;
    }
    let now = now.with_timezone(&jst());
    let response = flow.response(now, |_| true);
    // `response.stale` は「一部を読めなかった」も含むので、分けて見る。
    let snapshot = flow.snapshot();
    let (partial, stale) = (snapshot.failed, snapshot.is_old(now));
    let input = Input {
        enabled: response.enabled,
        as_of: &response.as_of,
        stale,
        partial,
        problems: &response.problems,
        unread_rules: response.unread_rules,
        units,
        tasks: &response.tasks,
        role: who.role,
        email,
        day,
        max_rows,
    };
    let mut lines = lines(&input);
    if let Some(weekly) = weekly {
        lines.extend(weekly_line(weekly.as_ref(), who));
    }
    Some((Kind::Flow, section(lines, about(&input))))
}

/// 試しの見本に出す件数 (取引名は入れない)。数に入っていない決まりがあれば、それも添える。
fn about(input: &Input) -> String {
    let today = input.day.to_string();
    let (mut overdue, mut due) = (0, 0);
    for t in input
        .tasks
        .iter()
        .filter(|t| mine(t, input.role, input.email))
    {
        if t.overdue_days > 0 {
            overdue += 1;
        } else if !t.due_on.is_empty() && t.due_on <= today {
            due += 1;
        }
    }
    let missing = input.as_of.trim().is_empty()
        || input.unread_rules > 0
        || input.problems.iter().any(|p| {
            [
                NEVER_JUDGED,
                NAME_MISMATCH,
                NO_PROPERTY,
                CUT_SHORT,
                NOT_VERIFIED,
            ]
            .iter()
            .any(|what| p.contains(what))
        });
    let note = if missing {
        "（読めていない決まりがあり、件数は足りません）"
    } else {
        ""
    };
    format!("期限を過ぎたもの {overdue} 件・今日が期限のもの {due} 件{note}")
}

fn section(lines: Vec<String>, about: String) -> Read {
    Read::Daily {
        items: Vec::new(),
        about,
        gaps: Vec::new(),
        notes: Vec::new(),
        rest: lines,
        uncertain: false,
        path: SCREEN.to_string(),
        weekly: BTreeMap::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::FlowObjectType;

    const DAY: &str = "2026-12-30";
    const ME: &str = "me@example.test";
    const OTHER: &str = "other@example.test";

    fn task(
        junction: &str,
        label: &str,
        title: &str,
        due_on: &str,
        overdue_days: u32,
        email: Option<&str>,
        source: AssigneeSource,
    ) -> FlowTask {
        FlowTask {
            key: format!("{junction}-{title}"),
            junction: junction.into(),
            junction_label: label.into(),
            step_from: "前の工程".into(),
            action: "やること".into(),
            assignee_email: email.map(str::to_owned),
            assignee_name: None,
            assignee_missing: false,
            assignee_source: source,
            has_draft: false,
            object_type: FlowObjectType::Deal,
            object_id: "101".into(),
            title: title.into(),
            started_at: "2026-12-01T09:00:00+09:00".into(),
            due_on: due_on.into(),
            overdue_days,
            count: None,
            carried_count: None,
            meeting_on: None,
            can_mark_done: false,
            hubspot_url: "https://app.hubspot.com/contacts/1/record/0-3/101".into(),
            app_url: Some("/app/job-copy?deal=101".into()),
        }
    }

    fn input<'a>(tasks: &'a [FlowTask], role: Role, email: &'a str) -> Input<'a> {
        Input {
            enabled: true,
            as_of: "2026-12-30T08:30:00+09:00",
            stale: false,
            partial: false,
            problems: &[],
            unread_rules: 0,
            units: None,
            tasks,
            role,
            email,
            day: NaiveDate::from_ymd_opt(2026, 12, 30).unwrap(),
            max_rows: MAX_ROWS,
        }
    }

    #[test]
    fn overdue_first_then_today_and_a_kind_over_five_is_one_line() {
        let mut tasks: Vec<FlowTask> = (0..12)
            .map(|i| {
                task(
                    "J06",
                    "BPO がアポを取った",
                    &format!("架空の採用支援{i}"),
                    "2026-12-22",
                    6,
                    Some(ME),
                    AssigneeSource::DealField,
                )
            })
            .collect();
        tasks.push(task(
            "J23",
            "満了 90 日前",
            "架空の運輸",
            DAY,
            0,
            Some(ME),
            AssigneeSource::Confirmed,
        ));
        let out = lines(&input(&tasks, Role::Cs, ME));
        assert_eq!(out[0], "*期限を過ぎたもの*（12 件）");
        // 同じ種類が 5 件を超えたら、取引名を並べず 1 行にする (D117)
        assert!(
            out[1].starts_with("・BPO がアポを取った が 12 件　<"),
            "{}",
            out[1]
        );
        assert_eq!(out[2], "*今日が期限のもの*（1 件）");
        assert_eq!(out[3], "満了 90 日前（1 件）");
        assert!(out[4].contains("架空の運輸（今日が期限）"), "{}", out[4]);
        assert_eq!(out.len(), 5);
        // 5 件ちょうどなら 1 件ずつ
        let five = lines(&input(&tasks[..5], Role::Cs, ME));
        assert_eq!(five[1], "BPO がアポを取った（5 件）");
        assert!(five[2].starts_with("・BPO がアポを取った／架空の採用支援0（6 日超過）　<"));
        assert_eq!(five.len(), 1 + 1 + 5);
        // 担当ごとに件数をまとめた行が多いときは、中の件数の合計も出す
        for t in &mut tasks[..6] {
            t.count = Some(10);
        }
        let folded = lines(&input(&tasks[..6], Role::Owner, ME));
        assert!(
            folded[1].starts_with("・BPO がアポを取った が 6 件（中の件数の合計 60 件）　<"),
            "{}",
            folded[1]
        );
    }

    #[test]
    fn each_recipient_gets_only_their_own_confirmed_tasks() {
        let tasks = vec![
            task(
                "J06",
                "BPO がアポを取った",
                "自分の案件",
                "2026-12-22",
                6,
                Some(ME),
                AssigneeSource::DealField,
            ),
            task(
                "J06",
                "BPO がアポを取った",
                "他人の案件",
                "2026-12-22",
                6,
                Some(OTHER),
                AssigneeSource::DealField,
            ),
            task(
                "J06",
                "BPO がアポを取った",
                "候補の案件",
                "2026-12-22",
                6,
                Some(ME),
                AssigneeSource::Candidate,
            ),
            task(
                "J06",
                "BPO がアポを取った",
                "行き先なしの案件",
                "2026-12-22",
                6,
                None,
                AssigneeSource::Fallback,
            ),
        ];
        let mine = lines(&input(&tasks, Role::Cs, ME));
        assert!(mine.iter().any(|l| l.contains("自分の案件")));
        assert!(!mine.iter().any(|l| l.contains("他人の案件")));
        assert!(!mine.iter().any(|l| l.contains("候補の案件")));
        assert!(!mine.iter().any(|l| l.contains("行き先なしの案件")));
        // オーナーには、候補・空の役割の分の件数が出る。
        let owner = lines(&input(&tasks, Role::Owner, "owner@example.test"));
        assert_eq!(owner[0], "担当が確かめられていないやること 2 件");
        assert!(owner.iter().any(|l| l.contains("自分の案件")));
        assert!(owner.iter().any(|l| l.contains("他人の案件")));
        // manager は、ユニット長でなければ自分の分だけ
        let manager = |units: Option<&Units>| {
            lines(&Input {
                units,
                ..input(&tasks, Role::Manager, ME)
            })
            .join("\n")
        };
        let people = [(ME, "A"), (OTHER, "A")];
        let got = manager(Some(&Units::for_test(&people, &[("A", OTHER)], &[])));
        assert!(got.contains("自分の案件") && !got.contains("他人の案件"));
        assert!(!got.contains("ユニット") && !got.contains("確かめられていない"));
        // ユニット長には、ユニットの人の件数だけ (取引の名前は出さない)
        let got = manager(Some(&Units::for_test(&people, &[("A", ME)], &[("A", 2)])));
        assert!(
            got.ends_with(
                "*ユニットの人の期限切れ*\n・名前の分からない担当 1 件\n所属の確かめ直しが 2 人（件数に入っていません）"
            ),
            "{got}"
        );
        assert!(!got.contains("他人の案件"), "{got}");
        // 別のユニットの人は出さない。読めなかった日はそう書く
        let apart = Units::for_test(&[(OTHER, "B")], &[("A", ME)], &[("B", 1)]);
        assert!(!manager(Some(&apart)).contains("ユニット"));
        assert!(manager(None).contains("所属を読めなかった"));
    }

    #[test]
    fn unconfirmed_count_is_only_for_overdue_or_today() {
        let tasks = vec![
            task(
                "J06",
                "BPO がアポを取った",
                "候補の過ぎた案件",
                "2026-12-22",
                6,
                Some(ME),
                AssigneeSource::Candidate,
            ),
            task(
                "J06",
                "BPO がアポを取った",
                "候補の先の案件",
                "2027-01-10",
                0,
                Some(ME),
                AssigneeSource::Candidate,
            ),
        ];
        let owner = lines(&input(&tasks, Role::Owner, "owner@example.test"));
        assert_eq!(owner, ["担当が確かめられていないやること 1 件"]);
    }

    #[test]
    fn stale_never_checked_and_disabled_are_told_apart() {
        let tasks = vec![task(
            "J06",
            "BPO がアポを取った",
            "架空の採用支援",
            "2026-12-22",
            6,
            Some(ME),
            AssigneeSource::DealField,
        )];
        let stale = Input {
            stale: true,
            ..input(&tasks, Role::Cs, ME)
        };
        assert_eq!(
            lines(&stale)[0],
            "⚠ やることの一覧が 08:30 から更新されていません。"
        );
        let old = Input {
            stale: true,
            as_of: "2026-12-29T18:00:00+09:00",
            ..input(&tasks, Role::Cs, ME)
        };
        assert!(lines(&old)[0].contains("12/29 18:00 から"));
        let partial = Input {
            partial: true,
            ..input(&tasks, Role::Cs, ME)
        };
        assert!(lines(&partial)[0].contains("一部を読めなかった"));
        let never = Input {
            as_of: "",
            ..input(&tasks, Role::Cs, ME)
        };
        assert_eq!(
            lines(&never)[0],
            "⚠ やることの一覧は、まだ全部を確かめ終えていません。"
        );
        // `FLOW_ENABLED` が無いときは欄そのものを出さない。
        let off = Input {
            enabled: false,
            ..input(&tasks, Role::Cs, ME)
        };
        assert!(lines(&off).is_empty());
    }

    #[test]
    fn the_whole_message_is_capped() {
        let tasks: Vec<FlowTask> = (0..8)
            .map(|i| {
                task(
                    &format!("J{:02}", i),
                    &format!("つなぎ目{i}"),
                    &format!("架空の採用支援{i}"),
                    "2026-12-22",
                    6,
                    Some(ME),
                    AssigneeSource::DealField,
                )
            })
            .collect();
        let capped = Input {
            max_rows: 3,
            ..input(&tasks, Role::Cs, ME)
        };
        let out = lines(&capped);
        let rows = out.iter().filter(|l| l.starts_with("・")).count();
        assert_eq!(rows, 3, "{}", out.join("\n"));
        assert!(
            out.iter().any(|l| l.contains("ほか 5 件")),
            "{}",
            out.join("\n")
        );
    }

    #[test]
    fn the_section_comes_first_and_nothing_is_added_without_it() {
        let tasks = vec![task(
            "J06",
            "BPO がアポを取った",
            "架空の採用支援",
            "2026-12-22",
            6,
            Some(ME),
            AssigneeSource::DealField,
        )];
        let day = NaiveDate::from_ymd_opt(2026, 12, 30).unwrap();
        let before = super::super::store::Before::default();
        let flow = (
            Kind::Flow,
            section(
                lines(&input(&tasks, Role::Owner, "owner@example.test")),
                String::new(),
            ),
        );
        let mtg = (Kind::Mtg, Read::Unread("今日の MTG".into()));
        let with = super::super::message::compose(
            day,
            Role::Owner,
            &[flow, mtg.clone()],
            &before,
            "https://app.example",
        )
        .text
        .expect("知らせがある")
        .plain();
        let flow_at = with.find("*やること*").expect("欄の見出し");
        let mtg_at = with.find("今日の MTG").expect("MTG の欄");
        assert!(flow_at < mtg_at, "やことの欄が先頭: {with}");
        // 欄を足さなければ、昔と同じ文面（1 字も変えない）。
        let without = super::super::message::compose(
            day,
            Role::Owner,
            &[mtg],
            &before,
            "https://app.example",
        )
        .text
        .expect("知らせがある")
        .plain();
        assert!(!without.contains("やること"), "{without}");
    }

    #[test]
    fn rules_that_are_not_counted_are_named() {
        let problems = vec![
            format!("「架空のつなぎ目」: HubSpot を読めず、{NEVER_JUDGED}"),
            format!("「別のつなぎ目」: 件数が多く、{CUT_SHORT}"),
            format!("「数える前のつなぎ目」: 担当者 5 人のうち 2 人は{NOT_COUNTED}"),
            format!("「止めたつなぎ目」: {NO_PROPERTY}（HubSpot に無い項目が 1 個あります）"),
            "「関係の無いこと」: 範囲より前が 3 件あります".to_string(),
            // 古い応募の件数 (D131) は、知らせに混ぜない
            "「応募の一次対応」: 一次対応のまま 7 日を過ぎた応募が 3 件あります".to_string(),
            "「応募の一次対応」: 7 日を過ぎた応募の件数はまだ確かめられていません".to_string(),
        ];
        let i = Input {
            problems: &problems,
            ..input(&[], Role::Cs, ME)
        };
        let out = lines(&i);
        assert_eq!(out.len(), 4, "{out:?}");
        assert!(out[0].ends_with(": 架空のつなぎ目"));
        assert!(out[1].ends_with(": 止めたつなぎ目"));
        assert!(out[2].ends_with(": 別のつなぎ目"));
        assert_eq!(out[3], "⚠ まだ数え終わっていないもの: 数える前のつなぎ目");
    }

    #[test]
    fn unread_rules_without_a_name_are_still_written() {
        let i = Input {
            partial: true,
            unread_rules: 2,
            ..input(&[], Role::Cs, ME)
        };
        assert_eq!(
            lines(&i),
            ["⚠ まだ読めていない決まりがあり、下に入っていません。"]
        );
        assert!(about(&i).ends_with("（読めていない決まりがあり、件数は足りません）"));
        assert!(about(&input(&[], Role::Cs, ME)).ends_with("今日が期限のもの 0 件"));
    }

    /// 同じ会社の取引を確かめられず外した取引がある回は、「前に読めた内容」とは書かず、抜けていることを書く
    #[test]
    fn deals_left_out_for_unverified_companies_are_written() {
        let problems = vec![format!(
            "「次の契約の取引を作る」: 同じ会社の取引を{NOT_VERIFIED}が 3 件あります（やることには出していません。次の周回で確かめます）"
        )];
        let i = Input {
            partial: true,
            problems: &problems,
            ..input(&[], Role::Cs, ME)
        };
        assert_eq!(
            lines(&i),
            ["⚠ 確かめ終わっていない取引があり、その分は下に入っていません: 次の契約の取引を作る"]
        );
        assert!(about(&i).ends_with("（読めていない決まりがあり、件数は足りません）"));
    }

    #[test]
    fn a_unit_count_includes_a_day_off_and_never_shows_an_address() {
        // 期限は休みの日 (12/27) で、過ぎた日数は 0。今日が期限のものは入れない
        let row = |title: &str, due: &str, email: &str, name: &str| {
            let mut t = task(
                "J23",
                "満了 90 日前",
                title,
                due,
                0,
                Some(email),
                AssigneeSource::Confirmed,
            );
            t.assignee_name = Some(name.into());
            t
        };
        let tasks = vec![
            row("休みの間", "2026-12-27", OTHER, "架空 花子"),
            row("今日", DAY, OTHER, "架空 花子"),
            row("名前なし", "2026-12-27", "noname@example.test", "noname"),
        ];
        let units = Units::for_test(
            &[(OTHER, "A"), ("noname@example.test", "A")],
            &[("A", ME)],
            &[],
        );
        let out = lines(&Input {
            units: Some(&units),
            ..input(&tasks, Role::Manager, ME)
        })
        .join("\n");
        assert!(out.contains("・架空 花子 1 件"), "{out}");
        assert!(out.contains("・名前の分からない担当 1 件"), "{out}");
        assert!(!out.contains("noname"), "{out}");
    }

    #[test]
    fn a_due_date_on_a_day_off_and_a_hidden_group_still_show() {
        let mut off = task(
            "J23",
            "満了 90 日前",
            "休みの間の案件",
            "2026-12-27",
            0,
            Some(ME),
            AssigneeSource::Confirmed,
        );
        off.count = Some(3);
        let late = task(
            "J06",
            "BPO がアポを取った",
            "過ぎた案件",
            "2026-12-22",
            6,
            Some(ME),
            AssigneeSource::Confirmed,
        );
        let tasks = vec![off, late];
        let out = lines(&input(&tasks, Role::Cs, ME)).join("\n");
        assert!(out.contains("休みの間の案件 3 件（期限は 12/27）"), "{out}");
        let capped = Input {
            max_rows: 1,
            ..input(&tasks, Role::Cs, ME)
        };
        let out = lines(&capped).join("\n");
        assert!(out.contains("*今日が期限のもの*（1 件）"), "{out}");
        assert!(!out.contains("休みの間の案件"), "{out}");
    }

    #[test]
    fn the_weekly_count_is_narrowed_and_failure_is_not_zero() {
        let weekly = Flagged {
            deal_ids: vec!["11".into(), "12".into()],
            missing: vec![],
        };
        let all = Audience {
            role: Role::Owner,
            only: None,
        };
        let one = |id: &str| Audience {
            role: Role::Cs,
            only: Some([id.to_string()].into()),
        };
        assert!(weekly_line(Some(&weekly), &all).unwrap().contains(" 2 件"));
        let cs = weekly_line(Some(&weekly), &one("11")).unwrap();
        assert!(cs.contains(" 1 件") && cs.contains("owner=me"), "{cs}");
        assert_eq!(weekly_line(Some(&weekly), &one("99")), None);
        assert!(weekly_line(None, &one("99"))
            .unwrap()
            .contains("読めませんでした"));
        let part = Flagged {
            missing: vec!["応募の減り方"],
            ..weekly
        };
        assert!(weekly_line(Some(&part), &all)
            .unwrap()
            .contains("応募の減り方はまだ入っていません"));
    }

    #[test]
    fn the_section_can_be_turned_off_and_the_limit_changed() {
        assert_eq!(max_rows_from(Some("0"), None), None);
        assert_eq!(max_rows_from(None, None), Some(MAX_ROWS));
        assert_eq!(max_rows_from(Some("1"), Some("5")), Some(5));
        assert_eq!(max_rows_from(None, Some("0")), Some(MAX_ROWS));
        assert_eq!(max_rows_from(None, Some("あ")), Some(MAX_ROWS));
    }
}
