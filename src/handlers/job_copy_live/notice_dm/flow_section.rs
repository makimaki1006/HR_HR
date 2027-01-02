//! 朝の知らせの「やること」の欄 (2-1)。
//!
//! - 入力は 1-1 の今の一覧 (周回の結果) だけ。HubSpot は読み直さない。
//! - `manager` には、自分の分と、自分がユニット長のユニットの人ごとの期限切れの件数だけ
//!   (取引の名前は出さない。D96)。所属の確かめ直しが要る人は入れず、人数だけを出す (D106)。
//! - オーナーには件数だけ (D142。[`owner_lines`]): 期限切れ・今日が期限・担当が決まっていない、の 3 行、
//!   多い種類の上から 5 つ (担当が決まっているものだけ。足すと先頭の 2 行と合う)、担当が決まっていないものの種類、期限切れの多い人の上から 5 人。会社名は並べず、画面で見る。
//! - ほかの宛先には、その人の分だけ (`assignee_source` が confirmed か取引の項目で決まったもの)。
//!   期限を過ぎたもの → 今日が期限のもの、の順。種類 (つなぎ目) ごとに並べ、同じ種類が 5 件を超えたら
//!   「○○ が N 件」の 1 行にまとめる (画面のたたみ方と同じ数。D117)。
//! - 一覧が古い・まだ一度も確かめていない・`FLOW_ENABLED` が無い、の 3 つを分ける。
//!   `FLOW_ENABLED` が無いときは欄そのものを出さない (今の文面を 1 字も変えない)。
//! - 数えるのは応答の `tasks` だけ。動かし始める日より前から残っているもの (`carried`) は入れず、
//!   オーナーにだけ件数を 1 行で書く (分けるのは見張り役の側。日は決まりの表の `go_live_date`)。
//! - 週の最初の営業日だけ、今週の見直しで理由のある案件の件数を添える (画面と同じ計算)。
//!   担当には、同じ用件の行が「やること」にある分 (満了など) だけを省き、接触の空き・MTG の空きなど
//!   行の無い用件は残す (D159・D177)。
//! - 今日 MTG がある案件の約束と準備は「今日の MTG」の欄に出るので、ここには並べない (D159)。オーナーの件数は変えない。
//! - 取引名は今の知らせと同じ範囲 (60 字まで・Slack の飾りを効かない形)。応募者の名前は出さない
//!   (1-1 の `title` が「応募」と番号だけ)。
use super::message::{escape, link, md, InMtg};
use super::{Audience, Read, Role};
use crate::audit::AuditDb;
use crate::flow::detect::{jst, BusinessCalendar};
use crate::flow::rules::{NAME_MISMATCH, NO_PROPERTY, STAGE_DROPPED};
use crate::flow::units::{self, Units};
use crate::flow::worker::{
    FlowState, CARRIED_NOTE, CUT_SHORT, NEVER_JUDGED, NOT_COUNTED, NOT_VERIFIED, PHONE_NOT_YET,
    PHONE_UNREAD,
};
use crate::flow::{AssigneeSource, FlowTask};
use crate::handlers::job_copy_live::weekly_review::{Flagged, Topic};
use chrono::{DateTime, NaiveDate, Utc};
use std::collections::{BTreeMap, HashMap, HashSet};

/// 見張り役の「うまくいっていないこと」のうち、その決まり・約束の行がまだ 1 件も出ていないことを表す言葉。
/// 見張り役の側の文が変わったら試験で気づく (`the_watch_words_are_still_used_by_the_worker`)。
const NOT_SHOWN: [&str; 4] = [
    NEVER_JUDGED,
    // 同じ会社の取引を確かめられず、外した取引がある (前の内容も無い)
    NOT_VERIFIED,
    "まだ出せていません",
    "この決まりのやることは出していません",
];
/// ステージの一覧か HR_HR の記録を読めず、一部の決まりを判定していない。
const NO_JUDGE: &str = "決まりを判定できません";

/// 同じ種類 (つなぎ目) がこの数を超えたら、1 件ずつ並べず 1 行にまとめる (D117)。
const FOLD_OVER: usize = 5;
/// 今日 MTG がある案件なら「今日の MTG」の欄にまとめる行 (議事の約束・定期 MTG の準備)。
const PROMISE: &str = crate::flow::external::JUNCTION;
const PREPARE: &str = "J22d";
/// ユニット長に出す「今日声をかける人」の行。同じ件数を、下の「ユニットの人の期限切れ」に書く。
const PEOPLE: &str = "J05c";
/// 応募の減りの行。名前を出した案件は「応募が急に減った案件」に並べない。
const QUIET: [&str; 2] = ["J22b", "J22c"];
/// 契約の満了の行。
const RENEWAL: [&str; 3] = ["J23", "J24", "J24b"];
/// 1 通に出す行数の上限 (仮)。
const MAX_ROWS: usize = 30;
/// 入金の期日を過ぎた (1 つの請求が業務管理部と CS の 2 行になる)。
const OVERDUE_PAYMENT: &str = "J16e";
/// 多い種類・期限切れの多い人を、上から何行出すか (D142)。
const TOP: usize = 5;
/// 欄を止める設定 (`NOTICE_DM_FLOW_SECTION=0`)。
const SECTION_ENV: &str = "NOTICE_DM_FLOW_SECTION";
/// 行数の上限を変える設定 (仮)。
const MAX_ROWS_ENV: &str = "NOTICE_DM_FLOW_MAX_ROWS";
/// 画面へのリンク。
const SCREEN: &str = "/app/flow";
/// 今週の見直しの画面。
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

/// 見張り役が動いているか (動いていなければ、担当者の一覧が無いので所属は読めない)。
pub(super) fn watching() -> bool {
    FlowState::global().enabled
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

/// 今週の見直しの件数を読む日か (週の最初の営業日で、欄を出すとき)。ほかの日は計算もしない。
/// 月曜が休みなら次の営業日 (D158)。
pub(super) fn wants_weekly(day: NaiveDate, cal: &BusinessCalendar) -> bool {
    cal.is_first_of_week(day) && on()
}

/// 週の最初の営業日に添える 1 行。`only` があれば、その取引だけを数える。
/// 担当 (`cs`) には、`told` (同じ用件が「やること」にある) の用件を省き、残りの用件の内訳を書く (D177)。
fn weekly_line(
    weekly: Option<&Flagged>,
    who: &Audience,
    told: impl Fn(&str, Topic) -> bool,
) -> Option<String> {
    let cs = who.role == Role::Cs;
    let owner = if cs { "me" } else { "all" };
    let open = link(&format!("{WEEKLY_SCREEN}&owner={owner}"), "開く");
    let Some(weekly) = weekly else {
        return Some(format!(
            "⚠ 今日は、今週の見直しの件数は読めませんでした。　{open}"
        ));
    };
    let (mut n, mut left_out) = (0usize, 0usize);
    let mut kinds: BTreeMap<Topic, usize> = BTreeMap::new();
    for (id, topics) in weekly
        .deals
        .iter()
        .filter(|(id, _)| who.only.as_ref().is_none_or(|only| only.contains(*id)))
    {
        let kept: Vec<Topic> = topics
            .iter()
            .copied()
            .filter(|t| !(cs && told(id, *t)))
            .collect();
        if kept.is_empty() {
            left_out += 1;
            continue;
        }
        n += 1;
        for t in kept {
            *kinds.entry(t).or_default() += 1;
        }
    }
    let missing = if weekly.missing.is_empty() {
        String::new()
    } else {
        format!("（{}はまだ入っていません）", weekly.missing.join("・"))
    };
    if n == 0 && weekly.missing.is_empty() {
        return None;
    }
    let mut detail = String::new();
    if cs && n > 0 {
        let kinds: Vec<String> = kinds
            .iter()
            .map(|(t, n)| format!("{} {n}", t.label()))
            .collect();
        detail = format!("（{}）", kinds.join("・"));
    }
    if left_out > 0 {
        detail += &format!("。ほかの {left_out} 件は「やること」にあるため入れていません");
    }
    Some(format!(
        "*今週の見直し*: 理由のある案件 {n} 件{detail}{missing}　{open}"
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
    /// 同じ 1 通の「今日の MTG」の欄に出る行の番号 (この欄には並べない)。
    pub(super) moved: &'a HashSet<String>,
    /// メール (小文字) → 人の名前。
    pub(super) names: &'a HashMap<String, String>,
    /// 動かし始める日より前から残っているものの件数 (数え方は画面と同じ)。オーナーにだけ書く。
    pub(super) carried: u32,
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
        AssigneeSource::Confirmed | AssigneeSource::DealField | AssigneeSource::Instead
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
/// 画面 (`flowModel.ts` の `isOverdue`) と同じ。この欄の期限切れは、全部ここで決める。
fn is_late(t: &FlowTask, today: &str) -> bool {
    t.overdue_days > 0 || (!t.due_on.is_empty() && t.due_on.as_str() < today)
}

/// この欄に出す範囲か (期限を過ぎたか、今日が期限)。
fn is_due(t: &FlowTask, today: &str) -> bool {
    is_late(t, today) || t.due_on == today
}

/// 担当の名前。`rows` はその人の行。役割で決まった行の名前の欄には役割の名前が入っているので、
/// 人の名前が分からないときだけ「○○（役割）」と出す。
/// HubSpot に姓名が無い人は、名前の欄にメールの @ より前が入っているので出さない。
fn person_name(rows: &[&FlowTask], email: &str, names: &HashMap<String, String>) -> String {
    let email = email.trim().to_lowercase();
    let local = email.split('@').next().unwrap_or(&email);
    let real = |n: &str| {
        let n = n.trim();
        (!n.is_empty() && !n.eq_ignore_ascii_case(&email) && !n.eq_ignore_ascii_case(local))
            .then(|| n.to_string())
    };
    let of = |source: AssigneeSource| {
        rows.iter()
            .filter(|t| t.assignee_source == source)
            .find_map(|t| real(t.assignee_name.as_deref()?))
    };
    names
        .get(&email)
        .and_then(|n| real(n))
        .or_else(|| of(AssigneeSource::DealField))
        .or_else(|| of(AssigneeSource::Confirmed).map(|role| format!("{role}（役割）")))
        .or_else(|| of(AssigneeSource::Instead).map(|role| format!("{role}（役割）")))
        .unwrap_or_else(|| "名前の分からない担当".into())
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
    let people: Vec<(String, usize)> = units
        .people_of_lead(input.email)
        .into_iter()
        .filter_map(|email| {
            let late: Vec<&FlowTask> = input
                .tasks
                .iter()
                .filter(|t| is_late(t, &today) && mine(t, Role::Manager, email))
                .collect();
            (!late.is_empty()).then(|| (person_name(&late, email, input.names), late.len()))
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
    let mut out = vec!["*ユニットの人の期限切れ*".to_string()];
    out.extend(top_people(people));
    if rechecks > 0 {
        out.push(format!(
            "所属の確かめ直しが {rechecks} 人（件数にも、MTG・応募の欄にも入っていません）"
        ));
    }
    out
}

/// 期限切れの多い人を上から [`TOP`] 人と、残りの人数。
fn top_people(mut people: Vec<(String, usize)>) -> Vec<String> {
    people.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut out: Vec<String> = people
        .iter()
        .take(TOP)
        .map(|(name, n)| format!("・{} {n} 件", escape(name)))
        .collect();
    let rest = people.get(TOP..).unwrap_or_default();
    if !rest.is_empty() {
        let n: usize = rest.iter().map(|(_, n)| n).sum();
        out.push(format!("ほか {} 人（{n} 件）", rest.len()));
    }
    out
}

/// 読めていない・止めている・途中までの決まりがあり、件数が足りないか (数えている途中のものは別に見る)。
fn is_short(input: &Input) -> bool {
    input.as_of.trim().is_empty()
        || input.unread_rules > 0
        || input.problems.iter().any(|p| {
            [
                NAME_MISMATCH,
                NO_PROPERTY,
                CUT_SHORT,
                PHONE_UNREAD,
                PHONE_NOT_YET,
                NO_JUDGE,
            ]
            .iter()
            .chain(&NOT_SHOWN)
            .any(|what| p.contains(what))
        })
}

/// オーナーの欄 (D142)。先頭 3 行は件数、次に多い種類と多い人。会社名は出さない。
/// 期限切れの数え方は画面と同じ (休みの間に期限が来たものも入れる)。
fn owner_lines(input: &Input) -> Vec<String> {
    let today = input.day.to_string();
    let scope: Vec<&FlowTask> = input.tasks.iter().filter(|t| is_due(t, &today)).collect();
    // 1 行目には短いことわりだけを付け、何が足りないかは件数の後ろに書く
    let short = is_short(input) || input.partial;
    let counting = input.problems.iter().any(|p| p.contains(NOT_COUNTED));
    if scope.is_empty() && !short && !counting {
        return Vec::new();
    }
    let late = |rows: &[&FlowTask]| rows.iter().filter(|t| is_late(t, &today)).count();
    let (known, unknown): (Vec<&FlowTask>, Vec<&FlowTask>) =
        scope.iter().copied().partition(|t| is_confirmed(t));
    let overdue = late(&known);
    let mut out = vec![
        format!(
            "期限切れ {overdue} 件{}",
            match (short, counting) {
                (true, true) => "（読めていないもの・数えている途中のものがあります）",
                (true, false) => "（読めていないものがあります）",
                (false, true) => "（数えている途中のものがあります）",
                (false, false) => "",
            }
        ),
        format!("今日が期限 {} 件", known.len() - overdue),
        format!(
            "担当が決まっていない {} 件{}",
            unknown.len(),
            match (unknown.len(), late(&unknown)) {
                (0, _) => String::new(),
                (_, 0) => "（上の 2 つには入れていません）".into(),
                (_, n) => format!("（うち期限切れ {n} 件。上の 2 つには入れていません）"),
            }
        ),
    ];
    // 種類の件数は、足すと「期限切れ + 今日が期限」・「担当が決まっていない」のそれぞれと同じになる
    for (head, rows) in [
        ("*多い種類*", &known),
        ("*担当が決まっていないものの種類*", &unknown),
    ] {
        if !rows.is_empty() {
            out.push(head.into());
            out.extend(top_kinds(rows, &today));
        }
    }
    let mut people: BTreeMap<String, Vec<&FlowTask>> = BTreeMap::new();
    for t in known.iter().filter(|t| is_late(t, &today)) {
        let email = t.assignee_email.as_deref().unwrap_or("").to_lowercase();
        people.entry(email).or_default().push(t);
    }
    if !people.is_empty() {
        out.push("*期限切れの多い人*".into());
        out.extend(top_people(
            people
                .iter()
                .map(|(email, rows)| (person_name(rows, email, input.names), rows.len()))
                .collect(),
        ));
    }
    if input.carried > 0 {
        out.push(format!(
            "このほか、見張り役を動かし始める前から残っているものが {} 件あります（上の件数には入れていません）。",
            input.carried
        ));
    }
    out
}

/// 多い種類を上から [`TOP`] 個と、残りの種類の数。
fn top_kinds(tasks: &[&FlowTask], today: &str) -> Vec<String> {
    let mut kinds: Vec<(String, usize, usize, String)> = kinds(tasks)
        .into_iter()
        .map(|(label, rows)| {
            let late = rows.iter().filter(|t| is_late(t, today)).count();
            (label, rows.len(), late, invoices(&rows))
        })
        .collect();
    kinds.sort_by(|a, b| (b.1, b.2).cmp(&(a.1, a.2)).then_with(|| a.0.cmp(&b.0)));
    let mut out: Vec<String> = (kinds.iter().take(TOP))
        .map(|(label, n, late, invoices)| {
            let late = match late {
                0 => String::new(),
                late => format!("（うち期限切れ {late} 件）"),
            };
            format!("・{} {n} 件{late}{invoices}", escape(label))
        })
        .collect();
    let rest = kinds.get(TOP..).unwrap_or_default();
    if !rest.is_empty() {
        let n: usize = rest.iter().map(|k| k.1).sum();
        out.push(format!("ほか {} 種類（{n} 件）", rest.len()));
    }
    out
}

/// 入金の期日を過ぎた請求は、1 件が業務管理部と CS の 2 行になる。行の数を請求の数と読まれないよう、請求の数を添える。
fn invoices(rows: &[&FlowTask]) -> String {
    if rows.iter().any(|t| t.junction != OVERDUE_PAYMENT) {
        return String::new();
    }
    let deals: HashSet<&str> = rows.iter().map(|t| t.object_id.as_str()).collect();
    if deals.len() == rows.len() {
        return String::new();
    }
    format!(
        "（請求は {} 件。業務管理部と CS に分けて出しています）",
        deals.len()
    )
}

/// つなぎ目ごとに束ねる (並んだ順を保つ)。
fn kinds<'a>(tasks: &[&'a FlowTask]) -> Vec<(String, Vec<&'a FlowTask>)> {
    let mut order: Vec<String> = Vec::new();
    let mut map: BTreeMap<String, Vec<&'a FlowTask>> = BTreeMap::new();
    // 同じつなぎ目でも種類の名前が違う行 (MTG が済んでいる行など。D181) は分ける
    for t in tasks {
        let key = format!("{}\u{0}{}", t.junction, t.junction_label);
        if !map.contains_key(&key) {
            order.push(key.clone());
        }
        map.entry(key).or_default().push(*t);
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

/// 1 行 = 取引名・過ぎた日数・画面へのリンク。種類の名前と「今日が期限」は、すぐ上の見出しにある。
fn row(t: &FlowTask, today: &str) -> String {
    let days = if t.overdue_days > 0 {
        format!("（{} 日超過）", t.overdue_days)
    } else if is_late(t, today) {
        // 休みの間に期限が来たもの (過ぎた日数は営業日で数えるので 0)
        t.due_on
            .parse::<NaiveDate>()
            .map(|d| format!("（期限は {}）", md(d)))
            .unwrap_or_else(|_| "（期限切れ）".into())
    } else {
        String::new()
    };
    // 件数でまとめた行。見出しの件数 (やることの数) と取り違えないよう、中の件数だと書く
    let count = (t.count.map(|n| format!("（中の件数 {n} 件）"))).unwrap_or_default();
    let url = t
        .app_url
        .as_deref()
        .filter(|u| u.starts_with('/'))
        .unwrap_or(SCREEN);
    format!(
        "・{}{count}{days}　{}",
        escape(&t.title),
        link(&crate::flow::links::with_back(url), "開く")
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
#[cfg(test)]
pub(super) fn lines(input: &Input) -> Vec<String> {
    lines_and_quiet(input).0
}

/// 欄の中身と、応募の減りの行で名前を出した取引 (たたんだ行・上限で出なかった行は入れない)。
fn lines_and_quiet(input: &Input) -> (Vec<String>, HashSet<String>) {
    let mut quiet = HashSet::new();
    // `FLOW_ENABLED` が無いときは欄そのものを出さない。
    if !input.enabled {
        return (Vec::new(), quiet);
    }
    let mut out: Vec<String> = Vec::new();
    let owner = input.role == Role::Owner;
    // 件数に入っていないもののことわり。オーナーには件数の後ろ、ほかの宛先には前に置く
    let mut notes: Vec<String> = Vec::new();
    let place = if owner { "上の件数" } else { "下" };
    let has = |what: &str| input.problems.iter().any(|p| p.contains(what));
    let unread = input.unread_rules > 0 || has(NO_JUDGE) || NOT_SHOWN.iter().any(|w| has(w));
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
        notes.push("⚠ 一部を読めなかったため、その分は前に読めた内容です。".into());
    }
    // 数えられていない決まりがあるときは、件数が足りないことを書く (0 件と読ませない)
    let labels = |what: &[&str]| {
        let names: Vec<String> = input
            .problems
            .iter()
            .filter(|p| what.iter().any(|w| p.contains(w)))
            .map(|p| escape(p.split('」').next().unwrap_or(p).trim_start_matches('「')))
            .collect();
        (!names.is_empty()).then(|| names.join("・"))
    };
    if let Some(names) = labels(&NOT_SHOWN) {
        notes.push(format!(
            "⚠ まだ確かめられていないものがあり、{place}に入っていません: {names}"
        ));
    } else if unread && !input.as_of.trim().is_empty() {
        // 名前が分からなくても、足りないことは書く (as_of が空のときは上の 1 行で足りる)
        notes.push(format!(
            "⚠ まだ読めていない決まりがあり、{place}に入っていません。"
        ));
    }
    let stopped: Vec<String> = [NAME_MISMATCH, NO_PROPERTY]
        .into_iter()
        .filter_map(|what| labels(&[what]))
        .collect();
    if !stopped.is_empty() {
        notes.push(format!(
            "⚠ 判定を止めていて、{place}に入っていないもの: {}",
            stopped.join("・")
        ));
    }
    if let Some(names) = labels(&[CARRIED_NOTE]) {
        notes.push(format!(
            "⚠ 同じ会社の取引の一部を読めず、前に確かめた結果（24 時間まで）で出しているもの: {names}"
        ));
    }
    if let Some(names) = labels(&[CUT_SHORT]) {
        notes.push(format!("⚠ 件数が多く途中までしか数えていないもの: {names}"));
    }
    if let Some(names) = labels(&[PHONE_UNREAD, PHONE_NOT_YET]) {
        notes.push(format!(
            "⚠ 電話の約束を読めていないため、入っていないか、前に読めた分です: {names}"
        ));
    }
    // 担当ごとの件数は、起動の直後など数分だけ数え終わっていない。何が途中かは、最後に書く
    let counting = labels(&[NOT_COUNTED]).map(|names| {
        format!("⚠ 担当ごとの件数をまだ数えている途中で、上の件数に入っていないもの: {names}")
    });
    if owner {
        // 決まりは動いているので件数の不足には数えず、直す人にだけ知らせる (D203)
        if let Some(names) = labels(&[STAGE_DROPPED]) {
            notes.push(format!(
                "⚠ HubSpot に見つからないステージを外して動かしているもの（決まりの表を確かめてください）: {names}"
            ));
        }
        out.extend(owner_lines(input));
        out.extend(notes);
        out.extend(counting);
        return (out, quiet);
    }
    out.extend(notes);
    let today = input.day.to_string();
    // 期限を過ぎた・今日が期限のものだけを数える (この欄に出す範囲と同じ。仮)
    let (overdue, due_today): (Vec<&FlowTask>, Vec<&FlowTask>) = input
        .tasks
        .iter()
        .filter(|t| is_due(t, &today) && mine(t, input.role, input.email))
        .filter(|t| !input.moved.contains(&t.key))
        .filter(|t| !(t.junction == PEOPLE && input.role == Role::Manager && input.units.is_some()))
        .partition(|t| is_late(t, &today));
    let (overdue, due_today) = (sorted(overdue), sorted(due_today));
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
                if QUIET.contains(&t.junction.as_str()) {
                    quiet.insert(t.object_id.clone());
                }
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
    if !input.moved.is_empty() && (!out.is_empty() || counting.is_some()) {
        out.push(format!(
            "今日 MTG がある案件の約束と準備 {} 件は、「今日の MTG」に入れています。",
            input.moved.len()
        ));
    }
    out.extend(unit_lines(input));
    if let Some(counting) = counting {
        if out.iter().all(|l| l.starts_with('⚠')) {
            out.push("いま分かっている分には、期限切れ・今日が期限のものはありません。".into());
        }
        out.push(counting);
    }
    (out, quiet)
}

/// 「やること」の欄と、ほかの欄が同じ用件を重ねないための材料。
pub(super) struct Section {
    pub(super) read: Read,
    /// 「定期 MTG の準備」がまだ済みになっていない、今日 MTG がある案件 (「今日の MTG」に書く)。
    pub(super) prep: HashSet<String>,
    /// 応募の減りの行で、名前を出した案件。
    pub(super) quiet: HashSet<String>,
}

/// その宛先の行のうち「今日の MTG」の欄に出るもの (行の番号) と、そのうち準備の残っている案件。
/// 「今日の MTG」に出ない約束 (記録に手がかりがあるもの・その欄を読めなかったとき) は入れない。
fn in_today_mtg(
    tasks: &[FlowTask],
    role: Role,
    email: &str,
    in_mtg: &InMtg,
    today: &str,
) -> (HashSet<String>, HashSet<String>) {
    let (mut moved, mut prep) = (HashSet::new(), HashSet::new());
    if role == Role::Owner {
        return (moved, prep);
    }
    for t in tasks
        .iter()
        .filter(|t| is_due(t, today) && mine(t, role, email))
    {
        if t.junction == PROMISE && in_mtg.promises.contains(&t.key) {
            moved.insert(t.key.clone());
        } else if t.junction == PREPARE && in_mtg.deals.contains(&t.object_id) {
            moved.insert(t.key.clone());
            prep.insert(t.object_id.clone());
        }
    }
    (moved, prep)
}

/// 満了の行が「やること」にある取引 (期限がまだ先の行も入れる。期限の日にこの欄へ出る)。
/// 決まりを止めているとき・読めていないときは行が無いので、入らない。
fn renewal_rows(tasks: &[FlowTask], role: Role, email: &str) -> HashSet<String> {
    tasks
        .iter()
        .filter(|t| RENEWAL.contains(&t.junction.as_str()) && mine(t, role, email))
        .map(|t| t.object_id.clone())
        .collect()
}

/// 今週の見直しの 1 行。担当から省くのは、今の一覧に自分の行がある満了と、この欄に名前を出した応募の減りだけ。
/// 済みにしただけの満了は省かない (材料をそろえる行を済みにしても、継続はまだ決まっていない)。
fn weekly_line_for(
    weekly: Option<&Flagged>,
    who: &Audience,
    tasks: &[FlowTask],
    email: &str,
    quiet: &HashSet<String>,
) -> Option<String> {
    let renewal = renewal_rows(tasks, who.role, email);
    weekly_line(weekly, who, |deal, topic| match topic {
        Topic::Expiry => renewal.contains(deal),
        Topic::ApplicationsDrop => quiet.contains(deal),
        _ => false,
    })
}

/// 欄を作って返す。欄を出さないときは `None`。
/// `weekly` は今週の見直しの件数 (週の最初の営業日だけ `Some`。中が `None` なら読めなかった)。
/// `in_mtg` は、同じ 1 通の「今日の MTG」の欄に出るもの。
pub(super) fn read(
    day: NaiveDate,
    now: DateTime<Utc>,
    who: &Audience,
    email: &str,
    weekly: Option<&Option<Flagged>>,
    units: Option<&Units>,
    in_mtg: &InMtg,
) -> Option<Section> {
    let max_rows = max_rows()?;
    let flow = FlowState::global();
    // `FLOW_ENABLED` が無いときは欄そのものを出さない (今の文面を 1 字も変えない)。
    if !flow.enabled {
        return None;
    }
    let now = now.with_timezone(&jst());
    let mut response = flow.response(now, |_| true);
    // 練習の取引の行は、画面には出すが、知らせには数えない
    let real = |t: &FlowTask| !crate::flow::practice::exclude::is_out(&t.object_id);
    response.tasks.retain(real);
    response.carried.retain(real);
    // `response.stale` は「一部を読めなかった」も含むので、分けて見る。
    let snapshot = flow.snapshot();
    let (partial, stale) = (snapshot.failed, snapshot.is_old(now));
    let names: HashMap<String, String> = snapshot
        .fresh_owners(now)
        .unwrap_or_default()
        .values()
        .map(|o| (o.email.trim().to_lowercase(), o.name.clone()))
        .collect();
    let (moved, prep) = in_today_mtg(&response.tasks, who.role, email, in_mtg, &day.to_string());
    let input = Input {
        names: &names,
        enabled: response.enabled,
        as_of: &response.as_of,
        stale,
        partial,
        problems: &response.problems,
        unread_rules: response.unread_rules,
        units,
        tasks: &response.tasks,
        moved: &moved,
        carried: response.carried.iter().map(|t| t.count.unwrap_or(1)).sum(),
        role: who.role,
        email,
        day,
        max_rows,
    };
    let (mut lines, quiet) = lines_and_quiet(&input);
    if let Some(weekly) = weekly {
        lines.extend(weekly_line_for(
            weekly.as_ref(),
            who,
            &response.tasks,
            email,
            &quiet,
        ));
    }
    Some(Section {
        read: section(lines, about(&input)),
        prep,
        quiet,
    })
}

/// 試しの見本に出す件数 (取引名は入れない)。数に入っていない決まりがあれば、それも添える。
fn about(input: &Input) -> String {
    let today = input.day.to_string();
    let (mut overdue, mut due) = (0, 0);
    for t in input
        .tasks
        .iter()
        .filter(|t| mine(t, input.role, input.email) && !input.moved.contains(&t.key))
    {
        if is_late(t, &today) {
            overdue += 1;
        } else if t.due_on == today {
            due += 1;
        }
    }
    let note = if is_short(input) {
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
    use super::super::Kind;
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
            ends_on: None,
            can_mark_done: false,
            hubspot_url: "https://app.hubspot.com/contacts/1/record/0-3/101".into(),
            app_url: Some("/app/job-copy?deal=101".into()),
        }
    }

    fn no_names() -> &'static HashMap<String, String> {
        static NONE: std::sync::LazyLock<HashMap<String, String>> =
            std::sync::LazyLock::new(HashMap::new);
        &NONE
    }

    fn none_moved() -> &'static HashSet<String> {
        static NONE: std::sync::LazyLock<HashSet<String>> = std::sync::LazyLock::new(HashSet::new);
        &NONE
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
            moved: none_moved(),
            names: no_names(),
            carried: 0,
            role,
            email,
            day: NaiveDate::from_ymd_opt(2026, 12, 30).unwrap(),
            max_rows: MAX_ROWS,
        }
    }

    /// 同じ用件は 1 通に 1 回 (D159): 今日 MTG がある案件の約束と準備は「今日の MTG」の欄だけに出す。
    #[test]
    fn promises_and_preparation_of_todays_mtg_are_listed_once() {
        const TODAY: &str = "2026-12-30";
        let own = |junction: &str, key: &str, deal: &str, due: &str| {
            let mut t = task(
                junction,
                junction,
                key,
                due,
                0,
                Some(ME),
                AssigneeSource::DealField,
            );
            (t.key, t.object_id) = (key.into(), deal.into());
            t
        };
        let mut lead = own(PROMISE, "p-other", "1", "2026-12-28");
        lead.assignee_email = Some(OTHER.into());
        let tasks = [
            own(PROMISE, "p-in", "1", "2026-12-28"),
            // 記録に手がかりがあり、「今日の MTG」の件数に入っていない約束は残す
            own(PROMISE, "p-kept", "1", "2026-12-28"),
            own(PREPARE, "prep", "1", TODAY),
            // 今日 MTG が無い案件の準備・まだ先の約束は動かさない
            own(PREPARE, "prep-far", "2", TODAY),
            own(PROMISE, "p-far", "1", "2027-01-20"),
            lead,
        ];
        let today = InMtg {
            deals: ["1".to_string()].into(),
            promises: ["p-in", "p-far", "p-other"].map(String::from).into(),
        };
        let set = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<HashSet<_>>();
        let (moved, prep) = in_today_mtg(&tasks, Role::Cs, ME, &today, TODAY);
        assert_eq!((&moved, &prep), (&set(&["p-in", "prep"]), &set(&["1"])));
        let i = Input {
            moved: &moved,
            ..input(&tasks, Role::Cs, ME)
        };
        let text = lines(&i).join("\n");
        for (key, shown) in [
            ("・p-in", false),
            ("・prep　", false),
            ("・p-kept", true),
            ("・prep-far", true),
        ] {
            assert_eq!(text.contains(key), shown, "{key}: {text}");
        }
        assert!(text.contains("約束と準備 2 件は、「今日の MTG」"), "{text}");
        assert_eq!(about(&i), "期限を過ぎたもの 1 件・今日が期限のもの 1 件");
        // ほかに出すことが無ければ、欄ごと出さない
        let only = Input {
            tasks: &tasks[..1],
            ..i
        };
        assert!(lines(&only).is_empty());
        // MTG の欄が読めなかった日は、「やること」に残す
        let none = in_today_mtg(&tasks, Role::Cs, ME, &InMtg::default(), TODAY);
        assert!(none.0.is_empty() && none.1.is_empty());
        // オーナーの件数は画面と同じまま (D142)
        assert!(in_today_mtg(&tasks, Role::Owner, ME, &today, TODAY)
            .0
            .is_empty());
        // 名前を出した応募の減りの案件だけを返す (たたんだ行は返さない)
        let few = [own("J22c", "q", "7", TODAY)];
        assert_eq!(lines_and_quiet(&input(&few, Role::Cs, ME)).1, set(&["7"]));
        let many: Vec<_> = (0..6)
            .map(|i| own("J22c", &format!("q{i}"), &i.to_string(), TODAY))
            .collect();
        assert!(lines_and_quiet(&input(&many, Role::Cs, ME)).1.is_empty());
    }

    /// 点がまだ無いときも一覧が出るよう、行の URL に「やることから開いた」印を付ける (印があると今の順に戻る)
    #[test]
    fn a_row_opens_its_screen_with_the_mark_to_fall_back_and_return() {
        let mut t = task(
            "J04",
            "配ったリストに架電する",
            "架空 花子 さんの担当分",
            DAY,
            0,
            Some(ME),
            AssigneeSource::DealField,
        );
        t.count = Some(12);
        t.app_url = Some("/app/crm?owner=301&sort=contact_score_desc".into());
        let text = row(&t, DAY);
        assert!(
            text.contains("</app/crm?owner=301&amp;sort=contact_score_desc&amp;back=flow|開く>"),
            "{text}"
        );
        // 「やること」自身を開く行には付けない
        t.app_url = Some("/app/flow?task=J01%3Acal".into());
        assert!(row(&t, DAY).contains("</app/flow?task=J01%3Acal|開く>"));
    }

    /// D181: MTG の記録があってステージが前のままの行は、同じつなぎ目でも別の見出しにする
    #[test]
    fn mtgが済んでいる行は別の見出しにする() {
        let tasks = vec![
            task(
                "J19",
                "初回 MTG",
                "架空の運輸",
                DAY,
                0,
                Some(ME),
                AssigneeSource::Confirmed,
            ),
            task(
                "J19",
                "初回 MTG（結果を入れる）",
                "架空の倉庫",
                DAY,
                0,
                Some(ME),
                AssigneeSource::Confirmed,
            ),
        ];
        let out = lines(&input(&tasks, Role::Cs, ME));
        assert!(out.iter().any(|l| l == "初回 MTG（1 件）"), "{out:?}");
        assert!(
            out.iter().any(|l| l == "初回 MTG（結果を入れる）（1 件）"),
            "{out:?}"
        );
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
        // 種類の名前と「今日が期限」は、見出しにあるので繰り返さない
        assert!(out[4].starts_with("・架空の運輸　<"), "{}", out[4]);
        assert_eq!(out.len(), 5);
        // 5 件ちょうどなら 1 件ずつ
        let five = lines(&input(&tasks[..5], Role::Cs, ME));
        assert_eq!(five[1], "BPO がアポを取った（5 件）");
        assert!(five[2].starts_with("・架空の採用支援0（6 日超過）　<"));
        assert_eq!(five.len(), 1 + 1 + 5);
        // 担当ごとに件数をまとめた行が多いときは、中の件数の合計も出す
        for t in &mut tasks[..6] {
            t.count = Some(10);
        }
        let folded = lines(&input(&tasks[..6], Role::Cs, ME));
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
        assert_eq!(
            owner[..3],
            [
                "期限切れ 2 件",
                "今日が期限 0 件",
                "担当が決まっていない 2 件（うち期限切れ 2 件。上の 2 つには入れていません）"
            ]
        );
        // 取引の名前は出さない (D142)
        assert!(!owner.iter().any(|l| l.contains("案件")), "{owner:?}");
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
                "*ユニットの人の期限切れ*\n・名前の分からない担当 1 件\n所属の確かめ直しが 2 人（件数にも、MTG・応募の欄にも入っていません）"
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
        assert_eq!(
            owner,
            [
                "期限切れ 0 件",
                "今日が期限 0 件",
                "担当が決まっていない 1 件（うち期限切れ 1 件。上の 2 つには入れていません）",
                "*担当が決まっていないものの種類*",
                "・BPO がアポを取った 1 件（うち期限切れ 1 件）",
            ]
        );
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
        assert_eq!(out.len(), 5, "{out:?}");
        assert!(out[0].ends_with(": 架空のつなぎ目"));
        assert!(out[1].ends_with(": 止めたつなぎ目"));
        assert!(out[2].ends_with(": 別のつなぎ目"));
        assert!(out[4].starts_with("⚠ 担当ごとの件数をまだ数えている途中"));
        assert!(out[4].ends_with(": 数える前のつなぎ目"), "{}", out[4]);
    }

    /// 足した側のステージだけを外して動いている決まりは、オーナーにだけ 1 行で知らせる (D203)。
    /// 始めていない決まりの件数 (J14c) は載せない
    #[test]
    fn dropped_stages_are_told_only_to_the_owner() {
        let problems = vec![
            format!("「架空のつなぎ目」: {STAGE_DROPPED}: ステージ「1」（架空）"),
            "「始めていないつなぎ目」: 当てはまる取引が 3 件あります（この行は始めていないので、やることには出していません）"
                .to_string(),
        ];
        let told = |role| {
            lines(&Input {
                problems: &problems,
                ..input(&[], role, ME)
            })
        };
        let out = told(Role::Owner);
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(out[0].contains("ステージを外して"), "{out:?}");
        assert!(out[0].ends_with(": 架空のつなぎ目"), "{out:?}");
        let out = told(Role::Cs);
        assert!(!out.iter().any(|l| l.contains("架空")), "{out:?}");
    }

    /// 同じ会社の取引を確かめられず外した取引がある回は、「前に読めた内容」とは書かず、抜けていることを書く
    /// 前に確かめた結果で出している取引がある回は、朝の知らせにもそう書く
    #[test]
    fn deals_judged_with_an_earlier_result_are_written() {
        let problems = vec![format!("「CS の担当を決める」: {CARRIED_NOTE} 2 件")];
        let i = Input {
            problems: &problems,
            ..input(&[], Role::Cs, ME)
        };
        assert_eq!(
            lines(&i),
            ["⚠ 同じ会社の取引の一部を読めず、前に確かめた結果（24 時間まで）で出しているもの: CS の担当を決める"]
        );
    }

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
            ["⚠ まだ確かめられていないものがあり、下に入っていません: 次の契約の取引を作る"]
        );
        assert!(about(&i).ends_with("（読めていない決まりがあり、件数は足りません）"));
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
                AssigneeSource::DealField,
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
        assert!(
            out.contains("休みの間の案件（中の件数 3 件）（期限は 12/27）"),
            "{out}"
        );
        let capped = Input {
            max_rows: 1,
            ..input(&tasks, Role::Cs, ME)
        };
        let out = lines(&capped).join("\n");
        // 休みの間に期限が来たものも、画面と同じく「期限を過ぎたもの」に入る
        assert!(out.contains("*期限を過ぎたもの*（2 件）"), "{out}");
        assert!(!out.contains("*今日が期限のもの*"), "{out}");
        assert!(!out.contains("休みの間の案件"), "{out}");
        // 試しの見本の 1 行も同じ数え方
        let about = about(&input(&tasks, Role::Cs, ME));
        assert!(
            about.starts_with("期限を過ぎたもの 2 件・今日が期限のもの 0 件"),
            "{about}"
        );
    }

    #[test]
    fn the_weekly_count_is_narrowed_and_failure_is_not_zero() {
        let weekly = Flagged {
            deals: [
                ("11".to_string(), [Topic::Expiry].into()),
                ("12".to_string(), [Topic::Mtg].into()),
            ]
            .into(),
            missing: vec![],
        };
        let all = Audience {
            role: Role::Owner,
            only: None,
        };
        let one = |id: &str, role: Role| Audience {
            role,
            only: Some([id.to_string()].into()),
        };
        // マネージャーとオーナーには、「やること」に行があっても今までどおり全部を数える
        let told = |_: &str, _: Topic| true;
        assert!(weekly_line(Some(&weekly), &all, told)
            .unwrap()
            .contains(" 2 件　"));
        let unit = weekly_line(Some(&weekly), &one("11", Role::Manager), told).unwrap();
        assert!(unit.contains(" 1 件　"), "{unit}");
        for role in [Role::Cs, Role::Manager] {
            assert_eq!(weekly_line(Some(&weekly), &one("99", role), told), None);
            assert!(weekly_line(None, &one("99", role), told)
                .unwrap()
                .contains("読めませんでした"));
        }
        let part = Flagged {
            missing: vec!["応募の減り方"],
            ..weekly
        };
        assert!(weekly_line(Some(&part), &all, told)
            .unwrap()
            .contains("応募の減り方はまだ入っていません"));
    }

    /// 担当には、「やること」に行がある用件だけを省く。接触の空き・MTG の空きは残す (D177)。
    #[test]
    fn the_weekly_line_keeps_what_the_task_list_does_not_have() {
        let weekly = Flagged {
            deals: [
                ("11".to_string(), [Topic::Expiry].into()),
                ("12".to_string(), [Topic::Expiry, Topic::Contact].into()),
                ("13".to_string(), [Topic::Mtg].into()),
                // 満了だが「やること」に行が無い (オプションの契約など)
                ("14".to_string(), [Topic::Expiry].into()),
                ("99".to_string(), [Topic::Mtg].into()),
            ]
            .into(),
            missing: vec![],
        };
        let me = Audience {
            role: Role::Cs,
            only: Some(["11", "12", "13", "14"].map(String::from).into()),
        };
        let row = |junction: &str, deal: &str, email: &str| {
            let mut t = task(
                junction,
                "満了",
                deal,
                "2027-01-20",
                0,
                Some(email),
                AssigneeSource::DealField,
            );
            t.object_id = deal.into();
            t
        };
        let tasks = [
            row("J23", "11", ME),
            row("J24", "12", ME),
            // ほかの種類の行・ほかの人の行では省かない
            row("J22", "13", ME),
            row("J24", "14", OTHER),
        ];
        let rows = renewal_rows(&tasks, Role::Cs, ME);
        let told = |deal: &str, t: Topic| t == Topic::Expiry && rows.contains(deal);
        let line = weekly_line(Some(&weekly), &me, told).unwrap();
        assert!(
            line.contains(
                "理由のある案件 3 件（MTG の空き 1・接触の空き 1・満了 1）。ほかの 1 件は"
            ),
            "{line}"
        );
        assert!(line.contains("view=weekly&amp;owner=me|"), "{line}");
        // 行が 1 つも無い (決まりを止めている・まだ読めていない) ときは全部出す
        let line = weekly_line(Some(&weekly), &me, |_, _| false).unwrap();
        assert!(
            line.contains("理由のある案件 4 件（MTG の空き 1・接触の空き 1・満了 3）　"),
            "{line}"
        );
        // 残る用件が無ければ出さない
        assert_eq!(weekly_line(Some(&weekly), &me, |_, _| true), None);
    }

    /// J23 を済みにしただけの満了は、担当の今週の見直しに残す (J24 の行が一覧に無ければ、ほかのどこにも出ないため)。
    #[test]
    fn an_expiry_with_only_a_done_mark_stays_in_the_weekly_line() {
        let flow = FlowState::new(true);
        let mut t = task(
            "J23",
            "満了 90 日前の継続の情報",
            "架空の会社",
            "2026-12-28",
            2,
            Some(ME),
            AssigneeSource::DealField,
        );
        (t.key, t.object_id) = ("J23:11:1796000000".into(), "11".into());
        t.can_mark_done = true;
        flow.set_tasks_for_test(vec![t]);
        let weekly = Flagged {
            deals: [("11".to_string(), [Topic::Expiry].into())].into(),
            missing: vec![],
        };
        let me = Audience {
            role: Role::Cs,
            only: Some(["11".to_string()].into()),
        };
        let line = || {
            let tasks = flow
                .response(Utc::now().with_timezone(&jst()), |_| true)
                .tasks;
            weekly_line_for(Some(&weekly), &me, &tasks, ME, &HashSet::new())
        };
        assert_eq!(line(), None, "自分の行がある間は省く");
        flow.mark_done_local("J23:11:1796000000");
        let shown = line().expect("済みにした後は残す");
        assert!(shown.contains("理由のある案件 1 件（満了 1）　"), "{shown}");
    }

    /// `n` 件。担当は `email`、期限は 12/22 (6 日超過) か今日。
    fn many(junction: &str, label: &str, n: usize, late: bool, email: &str) -> Vec<FlowTask> {
        (0..n)
            .map(|i| {
                let (due, over) = if late { ("2026-12-22", 6) } else { (DAY, 0) };
                let title = format!("架空の会社{email}{i}");
                let source = AssigneeSource::DealField;
                let mut t = task(junction, label, &title, due, over, Some(email), source);
                t.assignee_name = Some(format!("担当 {}", email.split('@').next().unwrap()));
                t
            })
            .collect()
    }

    #[test]
    fn the_owner_gets_counts_and_the_top_five_and_no_company_names() {
        let mut tasks = Vec::new();
        for (i, n) in [9, 8, 7, 6, 5, 4, 3].into_iter().enumerate() {
            let (junction, label) = (format!("J{i}"), format!("種類{i}"));
            tasks.extend(many(
                &junction,
                &label,
                n,
                i % 2 == 0,
                &format!("p{i}@example.test"),
            ));
        }
        tasks.extend(many("J0", "種類0", 1, true, "p1@example.test"));
        tasks.extend(many("J0", "種類0", 1, true, "p3@example.test"));
        tasks.extend(many("J0", "種類0", 1, true, "p5@example.test"));
        // 先の期限のものは数えない
        let mut later = many("J9", "種類9", 30, false, ME);
        later
            .iter_mut()
            .for_each(|t| t.due_on = "2027-01-10".into());
        tasks.extend(later);
        let i = Input {
            carried: 12,
            ..input(&tasks, Role::Owner, "owner@example.test")
        };
        let out = lines(&i);
        assert_eq!(
            out,
            [
                "期限切れ 27 件",
                "今日が期限 18 件",
                "担当が決まっていない 0 件",
                "*多い種類*",
                "・種類0 12 件（うち期限切れ 12 件）",
                "・種類1 8 件",
                "・種類2 7 件（うち期限切れ 7 件）",
                "・種類3 6 件",
                "・種類4 5 件（うち期限切れ 5 件）",
                "ほか 2 種類（7 件）",
                "*期限切れの多い人*",
                "・担当 p0 9 件",
                "・担当 p2 7 件",
                "・担当 p4 5 件",
                "・担当 p6 3 件",
                "・担当 p1 1 件",
                "ほか 2 人（2 件）",
                "このほか、見張り役を動かし始める前から残っているものが 12 件あります（上の件数には入れていません）。",
            ]
        );
        // 出すことが無い日は、前から残っているものだけで知らせない
        let quiet = Input { tasks: &[], ..i };
        assert!(lines(&quiet).is_empty());
    }

    /// 種類の件数を足すと、先頭の 3 行と合う。入金の行は請求の数も添え、件数でまとめた行は中の件数だと書く
    #[test]
    fn kinds_add_up_to_the_counts_on_top() {
        let mut tasks = many("J1", "種類1", 4, false, ME);
        tasks.extend(many("J16e", "入金の期日を過ぎた", 2, true, ME));
        for t in tasks.iter_mut().filter(|t| t.junction == "J16e") {
            t.object_id = "900".into();
        }
        let mut waiting = many("J16f", "着金したかの確かめ", 1, false, ME);
        waiting[0].title = "全員の分".into();
        waiting[0].count = Some(1234);
        tasks.extend(waiting);
        let mut nobody = many("J1", "種類1", 3, false, OTHER);
        nobody[0].due_on = "2026-12-22".into();
        (nobody.iter_mut()).for_each(|t| t.assignee_source = AssigneeSource::Fallback);
        tasks.extend(nobody);
        let out = lines(&input(&tasks, Role::Owner, "owner@example.test"));
        assert_eq!(
            out[..9],
            [
                "期限切れ 2 件",
                "今日が期限 5 件",
                "担当が決まっていない 3 件（うち期限切れ 1 件。上の 2 つには入れていません）",
                "*多い種類*",
                "・種類1 4 件",
                "・入金の期日を過ぎた 2 件（うち期限切れ 2 件）（請求は 1 件。業務管理部と CS に分けて出しています）",
                "・着金したかの確かめ 1 件",
                "*担当が決まっていないものの種類*",
                "・種類1 3 件（うち期限切れ 1 件）",
            ]
        );
        let mine = lines(&input(&tasks, Role::Cs, ME)).join("\n");
        assert!(
            mine.contains("着金したかの確かめ（1 件）\n・全員の分（中の件数 1234 件）　"),
            "{mine}"
        );
        // 桁の区切りは、1 通を組み立てるときに入れる
        let sent = crate::handlers::helpers::group_counts(&mine);
        assert!(sent.contains("（中の件数 1,234 件）"), "{sent}");
        let same = "2026 年・J1234・A-1234 件・/app/x?n=1234 件・999 件・1,234 件";
        assert_eq!(crate::handlers::helpers::group_counts(same), same);
    }

    #[test]
    fn a_holiday_due_date_is_late_for_the_owner_like_on_the_screen() {
        let mut tasks = many("J1", "種類1", 2, false, ME);
        tasks[0].due_on = "2026-12-27".into();
        let out = lines(&input(&tasks, Role::Owner, "owner@example.test"));
        assert_eq!(out[..2], ["期限切れ 1 件", "今日が期限 1 件"]);
    }

    #[test]
    fn unfinished_counts_never_come_first() {
        let problems = vec![format!(
            "「架空の架電」: 担当者 5 人のうち 2 人は{NOT_COUNTED}"
        )];
        let tasks = many("J1", "種類1", 1, true, ME);
        for role in [Role::Owner, Role::Manager, Role::Cs] {
            for tasks in [&tasks[..], &[]] {
                let out = lines(&Input {
                    problems: &problems,
                    ..input(tasks, role, ME)
                });
                assert!(!out[0].contains("担当ごとの件数"), "{role:?} {out:?}");
                assert!(out.len() > 1, "{role:?} {out:?}");
                assert!(out.last().unwrap().ends_with(": 架空の架電"), "{out:?}");
            }
        }
        // 0 件の日も、オーナーの 1 行目に数えている途中だと書く
        let out = lines(&Input {
            problems: &problems,
            ..input(&[], Role::Owner, ME)
        });
        assert_eq!(out[0], "期限切れ 0 件（数えている途中のものがあります）");
        // 一度も読めていない決まりがある日も、オーナーの 1 行目に書く
        let problems = vec![format!("「架空のつなぎ目」: {NEVER_JUDGED}")];
        let out = lines(&Input {
            problems: &problems,
            ..input(&tasks, Role::Owner, ME)
        });
        assert_eq!(out[0], "期限切れ 1 件（読めていないものがあります）");
    }

    #[test]
    fn unread_promises_are_written_on_the_first_line_and_named() {
        let cases = [
            ("「議事の約束」: シートを読めません（まだ出せていません）", "議事の約束"),
            (
                "「議事の約束」: 電話の約束を読めていません（前に読めた分があれば、それを出しています）",
                "議事の約束",
            ),
            (
                "「議事の約束」: 電話の約束をまだ読んでいません（次の見直しで読みます）",
                "議事の約束",
            ),
            (
                "「架空の入金」: 読めません（この決まりのやることは出していません）",
                "架空の入金",
            ),
            (
                "HubSpot のパイプライン定義を読めないため、ステージの決まりを判定できません",
                "上の件数に入っていません。",
            ),
        ];
        for (problem, name) in cases {
            let problems = vec![problem.to_string()];
            let i = Input {
                problems: &problems,
                ..input(&[], Role::Owner, ME)
            };
            let out = lines(&i);
            assert_eq!(
                out[0], "期限切れ 0 件（読めていないものがあります）",
                "{problem}"
            );
            assert!(out.last().unwrap().ends_with(name), "{out:?}");
            // 担当・マネージャーにも、足りないものの名前を出す
            let own = lines(&Input {
                role: Role::Cs,
                ..i
            });
            assert!(own[0].starts_with('⚠'), "{own:?}");
        }
        // 読めなかった分を、前に読めた内容で出している日
        let out = lines(&Input {
            partial: true,
            ..input(&many("J1", "種類1", 1, true, ME), Role::Owner, ME)
        });
        assert_eq!(out[0], "期限切れ 1 件（読めていないものがあります）");
        // 両方の日
        let problems = vec![
            format!("「架空の架電」: {NOT_COUNTED}"),
            format!("「架空のつなぎ目」: {NEVER_JUDGED}"),
        ];
        let out = lines(&Input {
            problems: &problems,
            ..input(&[], Role::Owner, ME)
        });
        assert_eq!(
            out[0],
            "期限切れ 0 件（読めていないもの・数えている途中のものがあります）"
        );
    }

    /// 見張り役の文から拾う言葉が、見張り役の側で変わっていないか。
    #[test]
    fn the_watch_words_are_still_used_by_the_worker() {
        let worker = include_str!("../../../flow/worker.rs");
        for word in NOT_SHOWN.iter().chain([&NO_JUDGE]) {
            assert!(worker.contains(word), "{word}");
        }
    }

    #[test]
    fn a_row_decided_by_a_role_shows_the_person_or_says_it_is_a_role() {
        let by_role = |email: &str| {
            let mut t = many("J1", "種類1", 1, true, email).remove(0);
            t.assignee_source = AssigneeSource::Confirmed;
            t.assignee_name = Some("架空の係".into());
            t
        };
        let names: HashMap<String, String> = [
            (OTHER.to_string(), "架空 花子".to_string()),
            // HubSpot に姓名が無い人は、メールの @ より前が名前になっている
            ("noname@example.test".to_string(), "noname".to_string()),
        ]
        .into();
        // 名簿に無くても、取引の項目で決まった行があれば、その行の名前を使う
        let mut tasks = vec![
            by_role("Other@example.test"),
            by_role("noname@example.test"),
        ];
        tasks.push(by_role(ME));
        tasks.extend(many("J1", "種類1", 1, true, ME));
        let people = [(OTHER, "A"), ("noname@example.test", "A"), (ME, "A")];
        let units = Units::for_test(&people, &[("A", "lead@example.test")], &[]);
        for (role, email) in [
            (Role::Owner, "owner@example.test"),
            (Role::Manager, "lead@example.test"),
        ] {
            let out = lines(&Input {
                names: &names,
                units: Some(&units),
                ..input(&tasks, role, email)
            });
            for want in [
                "・担当 me 2 件",
                "・架空 花子 1 件",
                "・架空の係（役割） 1 件",
            ] {
                assert!(out.iter().any(|l| l == want), "{want} {out:?}");
            }
            assert!(!out.iter().any(|l| l.contains("noname")), "{out:?}");
        }
    }

    #[test]
    fn a_unit_lead_sees_five_people_and_the_rest_as_a_number() {
        let mut tasks = Vec::new();
        let mails: Vec<String> = (1..=7).map(|i| format!("p{i}@example.test")).collect();
        for (i, mail) in mails.iter().enumerate() {
            tasks.extend(many("J1", "種類1", i + 1, true, mail));
        }
        let people: Vec<(&str, &str)> = mails.iter().map(|m| (m.as_str(), "A")).collect();
        let units = Units::for_test(&people, &[("A", ME)], &[]);
        let out = lines(&Input {
            units: Some(&units),
            ..input(&tasks, Role::Manager, ME)
        });
        assert_eq!(
            out,
            [
                "*ユニットの人の期限切れ*",
                "・担当 p7 7 件",
                "・担当 p6 6 件",
                "・担当 p5 5 件",
                "・担当 p4 4 件",
                "・担当 p3 3 件",
                "ほか 2 人（3 件）",
            ]
        );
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
