//! CS の流れを CSV に書き出す（RL33）。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL33-cs-flow-export.md`
//! 決定: 2026-12-19 オーナー:「まずはこの流れが成立するのか、フローを完成できるかが大事」。
//!       書き出しの形・列・日数（`cs_export.recent_days`）・見せ分けの置き場所は設計役の案（オーナー未合意）。
//!
//! CS の流れ（受注 → 案件分類 → CS 割り振り → 進め方 → 準備 → MTG 実施 → 議事 → 宿題）を、
//! 既にある表と関数（RL05 の `assignment_status`・RL06 の `open_followups`・RL09 の `step_board`）から
//! 2 つの CSV にする。ここで新しい数え方は作らない（段階の済み・期限・期限切れは RL09 のまま）。
//!
//! - `cs_engagements.csv`: 案件 1 件 1 行（受注日・契約開始日・分類・担当・割り振りまでの日数・
//!   今いる段階・準備・MTG・議事・宿題の状態）。
//! - `cs_steps.csv`: 案件 × 段階のうち、まだ済んでいない（`todo`）行（`cs-steps --open` 相当）。
//!
//! どちらも `member_id`（今の CS の担当。割り振り済みのときだけ）の列を持つので、
//! `export-views`（RL21・RL28）で担当本人・そのユニット・全体に分かれる。担当のいない行は全体だけ。
//! 取引名・会社名は出さない（ID と数だけ。jan-mock-plan §5 の項目 5）。
//! DB には書かない。書き出したファイルは手元にだけ置く（コミットしない）。
//!
//! RL38（2026-12-21 オーナー決定: CS の段の期限・期限切れの印は 1 月の書き出しに出さない。CS は割り振り・
//! 初回 MTG の有無・MTG の数だけ出す）: 設定 `cs_export.step_deadlines` が `0`（既定）なら、
//! `cs_engagements.csv` を 13 列（`ENGAGEMENTS_BASIC_HEADER`）にし、`cs_steps.csv` を書かない。
//! `1` で RL33 の作りに戻る（仕組みは消さない）。設定の名前と残す列は設計役の案（オーナー未合意）。
//!
//! RL41（2026-12-21 オーナー決定: 応募の数を取引の項目から取り込む）: どちらの見出しにも、末尾に
//! 取引の項目 `oubo`・`mensetu`・`naite`・`syoudaku` の今の値（応募・面接・内定・採用の数）を 4 列足す。
//! 数として読めない値・負の値・項目が無い取引は空（0 と見せない）。列の名前・今の値だけを出すことは
//! 設計役の案（オーナー未合意）。
//!
//! RL42（2026-12-21 オーナー決定: 契約満了日を取り込む。読むだけで、満了前の継続 MTG の抜けを見るのに使う）:
//! どちらの見出しにも、末尾に取引の項目 `contract_expiration_date` の今の値（契約満了日、`YYYY-MM-DD`）を
//! 1 列足す。日付として読めない値・項目が無い取引は空。列の名前・位置は設計役の案（オーナー未合意）。

use anyhow::{anyhow, bail, Result};
use chrono::{Duration, NaiveDate};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

use super::consumption::parse_day;
use super::cs::{self, AssignmentState, AssignmentStatusRow};
use super::cs_meetings;
use super::cs_steps::{self, StepRow};
use super::db::sqlite_reason;
use super::readonly::is_non_negative_integer;
use super::summary_export::csv_line;

/// 書き出した結果（CLI の出力に使う数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CsExport {
    /// `cs_engagements.csv` の行の数（見出しを除く）。
    pub engagements: usize,
    /// `cs_steps.csv` の行の数（見出しを除く）。段の期限を出さないとき（RL38）は数えないので `None`。
    pub open_steps: Option<usize>,
}

/// 書くファイルの名前。途中で失敗したときに、この 2 つを消す。
pub(crate) const FILE_NAMES: [&str; 2] = ["cs_engagements.csv", "cs_steps.csv"];

/// 表計算で文字化けしないよう、ファイルの先頭に付ける BOM。
const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

pub(crate) const ENGAGEMENTS_HEADER: &str = "engagement_id,hubspot_deal_id,received_date,contract_start_date,contract_type,contract_round,support_pattern,member_id,assignment_state,first_assigned_date,days_to_first_assign,current_phase,next_step,next_due_date,steps_total,steps_done,steps_todo,steps_overdue,prep_ready,prep_total,kickoff_held_date,meetings_held,minutes_confirmed,minutes_unconfirmed,followups_open,followups_overdue,applications,interviews,offers,hires,contract_expiration_date";
/// 段の期限を出さないとき（RL38）の `cs_engagements.csv` の見出し。`ENGAGEMENTS_HEADER` の先頭 11 列と、
/// `kickoff_held_date`・`meetings_held`（列の値は RL33 と同じ）と、末尾の応募〜採用の 4 列（RL41）と
/// 契約満了日（RL42）。
pub(crate) const ENGAGEMENTS_BASIC_HEADER: &str = "engagement_id,hubspot_deal_id,received_date,contract_start_date,contract_type,contract_round,support_pattern,member_id,assignment_state,first_assigned_date,days_to_first_assign,kickoff_held_date,meetings_held,applications,interviews,offers,hires,contract_expiration_date";
pub(crate) const STEPS_HEADER: &str = "engagement_id,hubspot_deal_id,member_id,step_key,step_label,phase,actor,scope_ref,due_date,overdue,days_overdue,source";

/// 設定 `cs_export.recent_days` のキー（[仮] の値。RL33）。
const KEY_RECENT_DAYS: &str = "cs_export.recent_days";
/// 設定 `cs_export.step_deadlines` のキー（RL38）。`1` で段の期限などを出す・`0` で出さない。
const KEY_STEP_DEADLINES: &str = "cs_export.step_deadlines";

/// 一覧に出す分類の軸（列の順）。値は `ops_cs_class_values.value` のまま出す。
const CLASS_AXES: [&str; 3] = ["contract_type", "contract_round", "support_pattern"];

/// 応募〜採用の数の取引の項目（RL41。列 `applications`・`interviews`・`offers`・`hires` の順）。
pub(crate) const RESULT_PROPERTIES: [&str; 4] = ["oubo", "mensetu", "naite", "syoudaku"];

/// 契約満了日の取引の項目（RL42。列 `contract_expiration_date`）。
pub(crate) const EXPIRATION_PROPERTY: &str = "contract_expiration_date";

/// 週ごとの段階（運用）の `scope`。今いる段階を決めるときは見ない（毎週増えるため）。
const SCOPE_WEEK: &str = "week";
/// 週ごとの段階より前の段階がすべて済んだ案件の `current_phase`。
const PHASE_OPERATION: &str = "operation";

// ---------------------------------------------------------------------------
// 型
// ---------------------------------------------------------------------------

/// 段階の定義のうち、書き出しに使う所。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StepInfo {
    pub label: String,
    pub scope: String,
}

/// 案件 1 件の MTG・準備・議事・宿題の数（DB から読んだもの）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct EngagementFacts {
    pub hubspot_deal_id: String,
    pub contract_start_date: Option<String>,
    /// 軸 → 値（今の分類。RL05 の `ops_v_cs_current_classification`）。
    pub classes: HashMap<String, String>,
    pub prep_ready: i64,
    pub prep_total: i64,
    pub kickoff_held_date: Option<String>,
    pub meetings_held: i64,
    pub minutes_confirmed: i64,
    pub minutes_unconfirmed: i64,
    pub followups_open: i64,
    pub followups_overdue: i64,
    /// 応募・面接・内定・採用の数（`RESULT_PROPERTIES` の順。書き出す文字。読めなければ空）。RL41。
    pub results: [String; 4],
    /// 契約満了日（`YYYY-MM-DD`。読めなければ空）。RL42。
    pub contract_expiration_date: String,
}

/// 段階の行から数えた、案件 1 件の進み。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StepProgress {
    pub current_phase: String,
    pub next_step: String,
    pub next_due_date: String,
    pub total: usize,
    pub done: usize,
    pub todo: usize,
    pub overdue: usize,
}

// ---------------------------------------------------------------------------
// 公開する関数
// ---------------------------------------------------------------------------

/// CS の流れを `out_dir` に 2 つの CSV として書き出す。
///
/// - `as_of` は `YYYY-MM-DD`（形が違えばエラー）。DB には書かない（読み取り専用の接続で動く）。
/// - 対象: RL05 の `assignment_status(as_of)` の案件（`active` で受注日が `as_of` 以前）のうち、
///   受注日が `as_of` の `cs_export.recent_days` 日前以降のもの。受注日 → `engagement_id` の順。
/// - `out_dir` は無いか空のディレクトリ（何かあればエラーで、何も書かない）。
///   途中でエラーになったら、書きかけのファイルを消す。
pub fn export_cs(conn: &Connection, as_of: &str, out_dir: &Path) -> Result<CsExport> {
    let as_of_day = parse_day(as_of)?;
    let as_of = as_of_day.format("%Y-%m-%d").to_string();
    let recent_days = read_non_negative_integer(conn, KEY_RECENT_DAYS)?;
    let from_day = as_of_day
        .checked_sub_signed(
            Duration::try_days(recent_days)
                .ok_or_else(|| anyhow!("設定 {KEY_RECENT_DAYS} が大きすぎます"))?,
        )
        .ok_or_else(|| anyhow!("設定 {KEY_RECENT_DAYS} が大きすぎます"))?;
    let from = from_day.format("%Y-%m-%d").to_string();
    let step_deadlines = read_step_deadlines(conn)?;

    check_out_dir(out_dir)?;

    // 読む（ここでエラーになっても、まだ何も書いていない）。
    let end = format!("{as_of}T15:00:00Z");
    let mut status: Vec<AssignmentStatusRow> = cs::assignment_status(conn, &as_of)?
        .into_iter()
        .filter(|row| row.received_date.as_str() >= from.as_str())
        .collect();
    status.sort_by(|a, b| {
        a.received_date
            .cmp(&b.received_date)
            .then(a.engagement_id.cmp(&b.engagement_id))
    });

    let infos = read_step_infos(conn)?;
    let mut steps_by_engagement: HashMap<i64, Vec<StepRow>> = HashMap::new();
    if !status.is_empty() {
        for row in cs_steps::step_board(conn, &as_of, None)? {
            steps_by_engagement
                .entry(row.engagement_id)
                .or_default()
                .push(row);
        }
    }
    let followups = followup_counts(conn, &as_of)?;

    let mut engagement_lines = Vec::with_capacity(status.len());
    let mut step_lines = Vec::new();
    for row in &status {
        let mut facts = read_facts(conn, row.engagement_id, row.deal_id, &as_of, &end)?;
        if let Some((open, overdue)) = followups.get(&row.engagement_id) {
            facts.followups_open = *open;
            facts.followups_overdue = *overdue;
        }
        let steps = steps_by_engagement
            .get(&row.engagement_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let progress = step_progress(steps, &infos);
        let member_id = member_of(row);
        if !step_deadlines {
            // 段の期限を出さない（RL38）。段の行も書かない。
            engagement_lines.push(engagement_basic_line(row, &facts, member_id));
            continue;
        }
        engagement_lines.push(engagement_line(row, &facts, &progress, member_id));
        for step in steps.iter().filter(|step| step.state == "todo") {
            step_lines.push(step_line(
                step,
                &facts.hubspot_deal_id,
                member_id,
                &infos,
                as_of_day,
            ));
        }
    }

    let created_dir = !out_dir.exists();
    let written = if step_deadlines {
        write_all(out_dir, &engagement_lines, &step_lines)
    } else {
        write_basic(out_dir, &engagement_lines)
    };
    if let Err(e) = written {
        for name in FILE_NAMES {
            let _ = fs::remove_file(out_dir.join(name));
        }
        if created_dir {
            let _ = fs::remove_dir(out_dir);
        }
        return Err(e);
    }

    Ok(CsExport {
        engagements: engagement_lines.len(),
        open_steps: step_deadlines.then_some(step_lines.len()),
    })
}

// ---------------------------------------------------------------------------
// 純粋な計算（DB を使わない）
// ---------------------------------------------------------------------------

/// 取引の項目の応募〜採用の数を、書き出す文字にする（RL41）。
///
/// 前後の空白を除き、0 以上の整数として読めればその整数（`"3.0"` は `3`）、整数でない 0 以上の数は
/// そのまま、それ以外（空・数でない・負・無限）は空。
pub(crate) fn result_count(value: Option<&str>) -> String {
    let Some(text) = value.map(str::trim).filter(|text| !text.is_empty()) else {
        return String::new();
    };
    let Ok(number) = text.parse::<f64>() else {
        return String::new();
    };
    if !number.is_finite() || number < 0.0 {
        return String::new();
    }
    if number.fract() == 0.0 && number < 1e15 {
        return format!("{}", number as i64);
    }
    text.to_string()
}

/// 契約満了日の書き出す文字（RL42）。前後の空白を除いた先頭 10 文字が `YYYY-MM-DD` の正しい日付なら
/// その日付、それ以外（空・形が違う・項目が無い）は空。HubSpot の日付の項目は `YYYY-MM-DD` で返る
/// （時刻付きで返っても先頭の日付を使う）。
pub(crate) fn expiration_date(value: Option<&str>) -> String {
    let Some(text) = value.map(str::trim) else {
        return String::new();
    };
    let head: String = text.chars().take(10).collect();
    let bytes = head.as_bytes();
    let shape = bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit());
    if shape && NaiveDate::parse_from_str(&head, "%Y-%m-%d").is_ok() {
        head
    } else {
        String::new()
    }
}

/// 一覧と段階の行に出す `member_id`（割り振り済み `assigned` のときの担当だけ。ほかは空）。
///
/// `unmapped`（HubSpot に担当はいるが対応表に無い）と `unassigned` は空にして、全体（`all/`）にだけ出す。
pub(crate) fn member_of(row: &AssignmentStatusRow) -> &str {
    match row.state {
        AssignmentState::Assigned => row.consultant_member_id.as_deref().unwrap_or(""),
        AssignmentState::Unmapped | AssignmentState::Unassigned => "",
    }
}

/// 1 案件の段階の行（RL09 の `step_board` の並び）から進みを数える。
///
/// - `done` は `done` と `skipped`（対象外）、`todo` はそれ以外、`overdue` は RL09 の印のまま。
/// - 次の段階（`next_step`・`next_due_date`）: 週ごとの段階でない `todo` の行のうち、並びの最初の行。
///   その行の `phase` が `current_phase`。週ごとの段階でない `todo` が無ければ `current_phase` は
///   `operation`（行が 1 つも無ければ空）。
pub(crate) fn step_progress(steps: &[StepRow], infos: &HashMap<String, StepInfo>) -> StepProgress {
    let mut progress = StepProgress {
        total: steps.len(),
        ..StepProgress::default()
    };
    for step in steps {
        if step.state == "todo" {
            progress.todo += 1;
        } else {
            progress.done += 1;
        }
        if step.overdue {
            progress.overdue += 1;
        }
    }
    let next = steps.iter().find(|step| {
        step.state == "todo"
            && infos
                .get(&step.step_key)
                .is_none_or(|info| info.scope != SCOPE_WEEK)
    });
    match next {
        Some(step) => {
            progress.current_phase = step.phase.clone();
            progress.next_step = infos
                .get(&step.step_key)
                .map(|info| info.label.clone())
                .unwrap_or_else(|| step.step_key.clone());
            progress.next_due_date = step.due_date.clone().unwrap_or_default();
        }
        None if !steps.is_empty() => progress.current_phase = PHASE_OPERATION.to_string(),
        None => {}
    }
    progress
}

/// 期限を何日過ぎたか（`as_of` − 期限。期限切れでなければ `None`）。
pub(crate) fn days_overdue(step: &StepRow, as_of: NaiveDate) -> Option<i64> {
    if !step.overdue {
        return None;
    }
    let due = NaiveDate::parse_from_str(step.due_date.as_deref()?, "%Y-%m-%d").ok()?;
    Some((as_of - due).num_days())
}

fn opt(value: &Option<String>) -> &str {
    value.as_deref().unwrap_or("")
}

fn engagement_line(
    row: &AssignmentStatusRow,
    facts: &EngagementFacts,
    progress: &StepProgress,
    member_id: &str,
) -> String {
    let engagement_id = row.engagement_id.to_string();
    let days = row
        .days_to_first_assign
        .map(|d| d.to_string())
        .unwrap_or_default();
    let class = |axis: &str| facts.classes.get(axis).map(String::as_str).unwrap_or("");
    let numbers = [
        progress.total.to_string(),
        progress.done.to_string(),
        progress.todo.to_string(),
        progress.overdue.to_string(),
        facts.prep_ready.to_string(),
        facts.prep_total.to_string(),
    ];
    let meetings_held = facts.meetings_held.to_string();
    let minutes_confirmed = facts.minutes_confirmed.to_string();
    let minutes_unconfirmed = facts.minutes_unconfirmed.to_string();
    let followups_open = facts.followups_open.to_string();
    let followups_overdue = facts.followups_overdue.to_string();
    csv_line(&[
        &engagement_id,
        &facts.hubspot_deal_id,
        &row.received_date,
        opt(&facts.contract_start_date),
        class(CLASS_AXES[0]),
        class(CLASS_AXES[1]),
        class(CLASS_AXES[2]),
        member_id,
        row.state.as_str(),
        opt(&row.first_assigned_date),
        &days,
        &progress.current_phase,
        &progress.next_step,
        &progress.next_due_date,
        &numbers[0],
        &numbers[1],
        &numbers[2],
        &numbers[3],
        &numbers[4],
        &numbers[5],
        opt(&facts.kickoff_held_date),
        &meetings_held,
        &minutes_confirmed,
        &minutes_unconfirmed,
        &followups_open,
        &followups_overdue,
        &facts.results[0],
        &facts.results[1],
        &facts.results[2],
        &facts.results[3],
        &facts.contract_expiration_date,
    ])
}

/// 段の期限を出さないとき（RL38）の `cs_engagements.csv` の 1 行（`ENGAGEMENTS_BASIC_HEADER` の順）。
/// 値は `engagement_line` の同じ列と同じ。
fn engagement_basic_line(
    row: &AssignmentStatusRow,
    facts: &EngagementFacts,
    member_id: &str,
) -> String {
    let engagement_id = row.engagement_id.to_string();
    let days = row
        .days_to_first_assign
        .map(|d| d.to_string())
        .unwrap_or_default();
    let class = |axis: &str| facts.classes.get(axis).map(String::as_str).unwrap_or("");
    let meetings_held = facts.meetings_held.to_string();
    csv_line(&[
        &engagement_id,
        &facts.hubspot_deal_id,
        &row.received_date,
        opt(&facts.contract_start_date),
        class(CLASS_AXES[0]),
        class(CLASS_AXES[1]),
        class(CLASS_AXES[2]),
        member_id,
        row.state.as_str(),
        opt(&row.first_assigned_date),
        &days,
        opt(&facts.kickoff_held_date),
        &meetings_held,
        &facts.results[0],
        &facts.results[1],
        &facts.results[2],
        &facts.results[3],
        &facts.contract_expiration_date,
    ])
}

fn step_line(
    step: &StepRow,
    hubspot_deal_id: &str,
    member_id: &str,
    infos: &HashMap<String, StepInfo>,
    as_of: NaiveDate,
) -> String {
    let engagement_id = step.engagement_id.to_string();
    let label = infos
        .get(&step.step_key)
        .map(|info| info.label.as_str())
        .unwrap_or(&step.step_key);
    let overdue = if step.overdue { "1" } else { "0" };
    let days = days_overdue(step, as_of)
        .map(|d| d.to_string())
        .unwrap_or_default();
    csv_line(&[
        &engagement_id,
        hubspot_deal_id,
        member_id,
        &step.step_key,
        label,
        &step.phase,
        &step.actor,
        &step.scope_ref,
        opt(&step.due_date),
        overdue,
        &days,
        &step.source,
    ])
}

// ---------------------------------------------------------------------------
// DB を読む
// ---------------------------------------------------------------------------

/// 出力先の検査。存在しないか、空のディレクトリなら良い。何かあればエラー。
fn check_out_dir(out_dir: &Path) -> Result<()> {
    if !out_dir.exists() {
        return Ok(());
    }
    if !out_dir.is_dir() {
        bail!("出力先がディレクトリではありません");
    }
    let mut entries = fs::read_dir(out_dir).map_err(|_| anyhow!("出力先を読めません"))?;
    if entries.next().is_some() {
        bail!("出力先が空ではありません");
    }
    Ok(())
}

/// 設定 `key` の値（0 以上の整数）。行が無い・形が違うときはエラー。
fn read_non_negative_integer(conn: &Connection, key: &str) -> Result<i64> {
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM ops_settings WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| anyhow!("設定 {key} を読めません（{}）", sqlite_reason(&e)))?;
    match value
        .as_deref()
        .filter(|value| is_non_negative_integer(value))
        .and_then(|value| value.parse::<i64>().ok())
    {
        Some(number) => Ok(number),
        None => bail!(
            "設定 {key} が無い、または形が違います（0 以上の整数で指定してください。init-db を流すと既定の行が入ります）"
        ),
    }
}

/// 設定 `cs_export.step_deadlines` の値（RL38）。行が無い・`0`/`1` でなければエラー。
fn read_step_deadlines(conn: &Connection) -> Result<bool> {
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM ops_settings WHERE key = ?1",
            params![KEY_STEP_DEADLINES],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| {
            anyhow!(
                "設定 {KEY_STEP_DEADLINES} を読めません（{}）",
                sqlite_reason(&e)
            )
        })?;
    match value.as_deref() {
        Some("1") => Ok(true),
        Some("0") => Ok(false),
        Some(_) => bail!("設定 {KEY_STEP_DEADLINES} の形が違います（0 か 1 で指定してください）"),
        None => bail!("設定 {KEY_STEP_DEADLINES} がありません。init-db を流してください"),
    }
}

/// 段階の定義（`active` を問わず全部）: `step_key` → 名前と `scope`。
fn read_step_infos(conn: &Connection) -> Result<HashMap<String, StepInfo>> {
    let mut stmt = conn
        .prepare("SELECT step_key, label, scope FROM ops_cs_step_defs")
        .map_err(|e| anyhow!("段階の定義を読めません（{}）", sqlite_reason(&e)))?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            StepInfo {
                label: row.get(1)?,
                scope: row.get(2)?,
            },
        ))
    })?;
    let mut out = HashMap::new();
    for row in rows {
        let (key, info) = row?;
        out.insert(key, info);
    }
    Ok(out)
}

/// 未完了の宿題の数（案件ごと: (未完了, うち期限切れ)）。RL06 の `open_followups` の今の状態。
fn followup_counts(conn: &Connection, as_of: &str) -> Result<HashMap<i64, (i64, i64)>> {
    let mut out: HashMap<i64, (i64, i64)> = HashMap::new();
    for item in cs_meetings::open_followups(conn, as_of)? {
        let entry = out.entry(item.engagement_id).or_default();
        entry.0 += 1;
        if item.overdue {
            entry.1 += 1;
        }
    }
    Ok(out)
}

/// 案件 1 件の取引 ID・契約開始日・分類・準備・MTG・議事を読む（宿題は別に数える）。
fn read_facts(
    conn: &Connection,
    engagement_id: i64,
    deal_id: i64,
    as_of: &str,
    end: &str,
) -> Result<EngagementFacts> {
    let reason = |e: rusqlite::Error| anyhow!("CS の案件を読めません（{}）", sqlite_reason(&e));
    let hubspot_deal_id: Option<String> = conn
        .query_row(
            "SELECT hubspot_deal_id FROM ops_deals WHERE deal_id = ?1",
            params![deal_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(reason)?
        .flatten();

    // 分類: 今の分類（RL05 のビュー。見る日では絞らない）。
    // 自動の分類（`cs-classify`）は流した時刻で記録されるので、受け渡しの最後の日を `as_of` にした
    // 書き出しで見る日の終わりより前に絞ると、自動の分類が 1 件も出ない（2026-12-19 本物のデータで確認）。
    let mut classes = HashMap::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT axis, value FROM ops_v_cs_current_classification
                  WHERE engagement_id = ?1",
            )
            .map_err(reason)?;
        let rows = stmt
            .query_map(params![engagement_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(reason)?;
        for row in rows {
            let (axis, value) = row.map_err(reason)?;
            if CLASS_AXES.contains(&axis.as_str()) {
                classes.insert(axis, value);
            }
        }
    }

    // 準備は履歴を持たないので今の状態（RL09 と同じ）。
    let (prep_ready, prep_total): (i64, i64) = conn
        .query_row(
            "SELECT COALESCE(SUM(status IN ('ready', 'used')), 0), COUNT(*)
               FROM ops_cs_prep_items WHERE engagement_id = ?1",
            params![engagement_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(reason)?;

    let (kickoff_held_date, meetings_held): (Option<String>, i64) = conn
        .query_row(
            "SELECT MIN(CASE WHEN kind = 'kickoff' THEN held_date END), COUNT(held_date)
               FROM ops_cs_meetings
              WHERE engagement_id = ?1 AND held_date IS NOT NULL AND held_date <= ?2",
            params![engagement_id, as_of],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(reason)?;

    // 議事: `as_of` の終わりより前に確定したものと、それ以外（下書き）。
    let (minutes_confirmed, minutes_unconfirmed): (i64, i64) = conn
        .query_row(
            "SELECT COALESCE(SUM(n.confirmed_at IS NOT NULL AND n.confirmed_at < ?2), 0),
                    COALESCE(SUM(NOT (n.confirmed_at IS NOT NULL AND n.confirmed_at < ?2)), 0)
               FROM ops_cs_minutes n
               JOIN ops_cs_meetings m ON m.cs_meeting_id = n.cs_meeting_id
              WHERE m.engagement_id = ?1",
            params![engagement_id, end],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(reason)?;

    // 応募〜採用の数: 取引の項目の今の値（RL41。見る日では絞らない。履歴は ops_deal_property_history）。
    let mut results: [String; 4] = Default::default();
    for (slot, name) in results.iter_mut().zip(RESULT_PROPERTIES) {
        let value: Option<String> = conn
            .query_row(
                "SELECT value FROM ops_deal_properties WHERE deal_id = ?1 AND name = ?2",
                params![deal_id, name],
                |row| row.get(0),
            )
            .optional()
            .map_err(reason)?
            .flatten();
        *slot = result_count(value.as_deref());
    }

    // 契約満了日: 取引の項目の今の値（RL42。見る日では絞らない）。
    let expiration: Option<String> = conn
        .query_row(
            "SELECT value FROM ops_deal_properties WHERE deal_id = ?1 AND name = ?2",
            params![deal_id, EXPIRATION_PROPERTY],
            |row| row.get(0),
        )
        .optional()
        .map_err(reason)?
        .flatten();

    Ok(EngagementFacts {
        hubspot_deal_id: hubspot_deal_id.unwrap_or_default(),
        contract_start_date: cs_steps::contract_start_date(conn, deal_id)?,
        classes,
        prep_ready,
        prep_total,
        kickoff_held_date,
        meetings_held,
        minutes_confirmed,
        minutes_unconfirmed,
        followups_open: 0,
        followups_overdue: 0,
        results,
        contract_expiration_date: expiration_date(expiration.as_deref()),
    })
}

// ---------------------------------------------------------------------------
// ファイルを書く
// ---------------------------------------------------------------------------

fn write_all(out_dir: &Path, engagements: &[String], steps: &[String]) -> Result<()> {
    fs::create_dir_all(out_dir).map_err(|_| anyhow!("出力先を作成できません"))?;
    write_csv(
        &out_dir.join(FILE_NAMES[0]),
        ENGAGEMENTS_HEADER,
        engagements,
    )?;
    write_csv(&out_dir.join(FILE_NAMES[1]), STEPS_HEADER, steps)
}

/// 段の期限を出さないとき（RL38）: `cs_engagements.csv` だけを書く。
fn write_basic(out_dir: &Path, engagements: &[String]) -> Result<()> {
    fs::create_dir_all(out_dir).map_err(|_| anyhow!("出力先を作成できません"))?;
    write_csv(
        &out_dir.join(FILE_NAMES[0]),
        ENGAGEMENTS_BASIC_HEADER,
        engagements,
    )
}

/// BOM + 見出し + 行を 1 つのファイルに書く。エラーにパス（入力）は出さない。
fn write_csv(path: &Path, header: &str, lines: &[String]) -> Result<()> {
    let mut body = String::with_capacity(header.len() + 1);
    body.push_str(header);
    body.push('\n');
    for line in lines {
        body.push_str(line);
        body.push('\n');
    }
    let mut bytes = Vec::with_capacity(BOM.len() + body.len());
    bytes.extend_from_slice(BOM);
    bytes.extend_from_slice(body.as_bytes());
    fs::write(path, bytes).map_err(|_| anyhow!("ファイルを書き込めません"))
}
