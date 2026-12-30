//! 朝の知らせの「やること」の欄 (2-1)。
//!
//! - 入力は 1-1 の今の一覧 (周回の結果) だけ。HubSpot は読み直さない。
//! - 宛先の人の分だけ (`assignee_source` が confirmed か取引の項目で決まったもの)。
//!   オーナーには、候補・空の役割の分もまとめて「担当が確かめられていないやること N 件」と出す。
//! - 期限を過ぎたもの → 今日が期限のもの、の順。種類 (つなぎ目) ごとに件数と上から 10 件まで。
//! - 一覧が古い・まだ一度も確かめていない・`FLOW_ENABLED` が無い、の 3 つを分ける。
//!   `FLOW_ENABLED` が無いときは欄そのものを出さない (今の文面を 1 字も変えない)。
//! - 取引名は今の知らせと同じ範囲 (60 字まで・Slack の飾りを効かない形)。応募者の名前は出さない
//!   (1-1 の `title` が「応募」と番号だけ)。
use super::message::{escape, link};
use super::{Kind, Read, Role};
use crate::flow::detect::jst;
use crate::flow::worker::FlowState;
use crate::flow::{AssigneeSource, FlowTask};
use chrono::{DateTime, NaiveDate, Utc};
use std::collections::BTreeMap;

/// 1 種類 (つなぎ目) あたりに出す行数 (仕様の 10 件)。
const ROWS_PER_KIND: usize = 10;
/// 1 通に出す行数の上限 (仮)。
const MAX_ROWS: usize = 30;
/// 欄を止める設定 (`NOTICE_DM_FLOW_SECTION=0`)。
const SECTION_ENV: &str = "NOTICE_DM_FLOW_SECTION";
/// 行数の上限を変える設定 (仮)。
const MAX_ROWS_ENV: &str = "NOTICE_DM_FLOW_MAX_ROWS";
/// 画面へのリンク。
const SCREEN: &str = "/app/flow";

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

/// 欄の中身を作る材料。
pub(super) struct Input<'a> {
    /// `FLOW_ENABLED` が入っているか。
    pub(super) enabled: bool,
    /// 最後に回り終えた時刻 (ISO、JST)。まだ一度も回っていなければ空。
    pub(super) as_of: &'a str,
    /// 2 周回分より古い。
    pub(super) stale: bool,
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
/// オーナーと `manager` は全員分 (宛先の役割の決まりと同じ)、`cs` は自分が担当の分だけ。
fn mine(t: &FlowTask, role: Role, email: &str) -> bool {
    is_confirmed(t)
        && match role {
            Role::Owner | Role::Manager => true,
            Role::Cs => t
                .assignee_email
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(email)),
        }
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
fn row(t: &FlowTask) -> String {
    let days = if t.overdue_days > 0 {
        format!("{} 日超過", t.overdue_days)
    } else {
        "今日が期限".to_string()
    };
    let url = t
        .app_url
        .as_deref()
        .filter(|u| u.starts_with('/'))
        .unwrap_or(SCREEN);
    format!(
        "・{}／{}（{days}）　{}",
        escape(&t.junction_label),
        escape(&t.title),
        link(url, "開く")
    )
}

/// 最後に回り終えた時刻を「○時○分」に。
fn clock(as_of: &str) -> String {
    DateTime::parse_from_rfc3339(as_of)
        .map(|t| t.format("%H:%M").to_string())
        .unwrap_or_else(|_| as_of.to_string())
}

/// 欄の中身を作る (純粋関数)。出すことが無ければ空。
pub(super) fn lines(input: &Input) -> Vec<String> {
    // `FLOW_ENABLED` が無いときは欄そのものを出さない。
    if !input.enabled {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    // 一覧の状態を分ける (古い・まだ一度も確かめていない)。
    if input.as_of.trim().is_empty() {
        out.push("⚠ やることの一覧はまだ一度も確かめていません。".into());
    } else if input.stale {
        out.push(format!(
            "⚠ やることの一覧が {} から更新されていません。",
            clock(input.as_of)
        ));
    }
    let today = input.day.to_string();
    // 期限を過ぎた・今日が期限のものだけを数える (この欄に出す範囲と同じ。仮)
    let in_scope = |t: &&FlowTask| t.overdue_days > 0 || t.due_on == today;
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
            .filter(|t| t.overdue_days == 0 && t.due_on == today)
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
        let mut heading = false;
        for (label, rows) in kinds(&tasks) {
            // 1 通の上限に達したら、種類ごとに出さず残りの件数だけにする。
            if emitted >= input.max_rows {
                hidden += rows.len();
                continue;
            }
            if !heading {
                out.push(format!("*{title}*（{} 件）", tasks.len()));
                heading = true;
            }
            out.push(format!("{}（{} 件）", escape(&label), rows.len()));
            let mut shown = 0usize;
            for t in &rows {
                if shown >= ROWS_PER_KIND || emitted >= input.max_rows {
                    break;
                }
                out.push(row(*t));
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
    out
}

/// 欄を作って返す。欄を出さないときは `None`。
pub(super) fn read(
    day: NaiveDate,
    now: DateTime<Utc>,
    role: Role,
    email: &str,
) -> Option<(Kind, Read)> {
    let max_rows = max_rows()?;
    let flow = FlowState::global();
    // `FLOW_ENABLED` が無いときは欄そのものを出さない (今の文面を 1 字も変えない)。
    if !flow.enabled {
        return None;
    }
    let response = flow.response(now.with_timezone(&jst()), |_| true);
    let lines = lines(&Input {
        enabled: response.enabled,
        as_of: &response.as_of,
        stale: response.stale,
        tasks: &response.tasks,
        role,
        email,
        day,
        max_rows,
    });
    Some((
        Kind::Flow,
        Read::Daily {
            items: Vec::new(),
            about: String::new(),
            gaps: Vec::new(),
            notes: Vec::new(),
            rest: lines,
            uncertain: false,
            path: SCREEN.to_string(),
        },
    ))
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
            tasks,
            role,
            email,
            day: NaiveDate::from_ymd_opt(2026, 12, 30).unwrap(),
            max_rows: MAX_ROWS,
        }
    }

    #[test]
    fn overdue_first_then_today_and_ten_rows_per_kind() {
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
        assert_eq!(out[1], "BPO がアポを取った（12 件）");
        assert_eq!(out.len(), 1 + 1 + 10 + 1 + 1 + 1 + 1);
        assert!(out[2].starts_with("・BPO がアポを取った／架空の採用支援0（6 日超過）　<"));
        assert!(out[12].contains("ほか 2 件"), "{}", out[12]);
        assert_eq!(out[13], "*今日が期限のもの*（1 件）");
        assert_eq!(out[14], "満了 90 日前（1 件）");
        assert!(out[15].contains("架空の運輸（今日が期限）"), "{}", out[15]);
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
        // manager は全員分 (確かめられた分だけ)。候補の件数はオーナーにだけ出る
        let manager = lines(&input(&tasks, Role::Manager, "manager@example.test"));
        assert!(manager.iter().any(|l| l.contains("自分の案件")));
        assert!(manager.iter().any(|l| l.contains("他人の案件")));
        assert!(!manager.iter().any(|l| l.contains("候補の案件")));
        assert!(!manager.iter().any(|l| l.contains("確かめられていない")));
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
        let never = Input {
            as_of: "",
            ..input(&tasks, Role::Cs, ME)
        };
        assert_eq!(
            lines(&never)[0],
            "⚠ やることの一覧はまだ一度も確かめていません。"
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
            Read::Daily {
                items: Vec::new(),
                about: String::new(),
                gaps: Vec::new(),
                notes: Vec::new(),
                rest: lines(&input(&tasks, Role::Owner, "owner@example.test")),
                uncertain: false,
                path: SCREEN.to_string(),
            },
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
    fn the_section_can_be_turned_off_and_the_limit_changed() {
        assert_eq!(max_rows_from(Some("0"), None), None);
        assert_eq!(max_rows_from(None, None), Some(MAX_ROWS));
        assert_eq!(max_rows_from(Some("1"), Some("5")), Some(5));
        assert_eq!(max_rows_from(None, Some("0")), Some(MAX_ROWS));
        assert_eq!(max_rows_from(None, Some("あ")), Some(MAX_ROWS));
    }
}
