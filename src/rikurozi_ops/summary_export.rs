//! 月の予実・配布の回・CS の割り振りを CSV に書き出す（RL14）。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL14-summary-export.md`
//! 決定: `docs/architecture/rikurozi-ops-jan-mock-plan.md` §2.2・§5（2026-12-18 オーナー: おすすめどおり）
//!
//! - 数え方は RL02・RL02a・RL05・RL16 のビューと関数をそのまま使う（ここで新しい定義を作らない）。
//! - データの欠け（担当の分からない発信など）は RL13 の点検で別に出す。ここは数えられた分だけを出す。
//! - DB には書かない。書き出したファイルは手元にだけ置く（`data/rikurozi_ops/` の下。コミットしない）。
//! - DB を読む処理と、純粋な計算（ペースの目標・平均・CSV の 1 行）を分ける。

use anyhow::{anyhow, bail, Result};
use chrono::NaiveDate;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

use super::consumption::{self, parse_day};
use super::cs::{self, AssignmentState};
use super::db::sqlite_reason;

/// 書き出した結果（CLI の出力に使う数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SummaryExport {
    /// `progress.csv` の行の数（見出しを除く）。
    pub progress_rows: usize,
    /// `batches.csv` の行の数（見出しを除く）。
    pub batches: usize,
    /// `cs.csv` の `received`（その月に受けた案件の数）。
    pub cs_received: usize,
}

/// 書くファイルの名前。途中で失敗したときに、この 3 つを消す。
const FILE_NAMES: [&str; 3] = ["progress.csv", "batches.csv", "cs.csv"];

/// 表計算で文字化けしないよう、ファイルの先頭に付ける BOM。
const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

const PROGRESS_HEADER: &str = "scope_type,scope_id,metric,metric_label,actual,target,pace_target,business_day_seq,business_days_in_month";
const BATCHES_HEADER: &str = "batch_id,distributed_on,closes_on,deals_total,deals_called,deals_contact_only,appointments,meetings_held,won";
const CS_HEADER: &str =
    "received,assigned,unmapped,unassigned,first_assigned,avg_days_to_first_assign";

/// 予実の 3 つの範囲（`scope_type` の並びの順）。ビューの名前と、範囲の ID の列。
///
/// ビューと列の名前はここで決めた固定の値だけ（入力は束縛変数で渡す）。
const SCOPES: [(&str, &str, &str); 3] = [
    ("member", "ops_v_member_monthly_progress", "member_id"),
    ("unit", "ops_v_unit_monthly_progress", "unit_id"),
    (
        "department",
        "ops_v_department_monthly_progress",
        "department",
    ),
];

/// 指標の並び（RL02 の `report.rs` の `METRICS` と同じ順）。
///
/// 質問: 仕様書は「`METRICS` を `pub` にして使ってよい」とするが、`report.rs` は「触るファイル」に
/// 入っていない（受け入れ条件 3 が `git diff --stat` で確かめる）。ここでは同じ順を並べ直し、
/// テストで `report::period_totals` の返す指標の順と一致することを確かめる。
/// `pub` にしてよいなら、ここの定数をやめて `report::METRICS` を直接読める。
pub(crate) const METRIC_ORDER: [&str; 9] = [
    "calls",
    "connected_calls",
    "contacts",
    "decision_maker_contacts",
    "appointments",
    "meetings_held",
    "yomi",
    "won",
    "lost",
];

/// `progress.csv` の 1 行。
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProgressRow {
    scope_type: String,
    /// 決まらないときは NULL（CSV では空。並びでは先頭）。
    scope_id: Option<String>,
    metric: String,
    metric_label: String,
    actual: i64,
    target: Option<i64>,
    pace_target: Option<i64>,
    business_day_seq: i64,
    business_days_in_month: i64,
}

/// `batches.csv` の 1 行。
#[derive(Debug, Clone, PartialEq, Eq)]
struct BatchRow {
    batch_id: i64,
    distributed_on: String,
    closes_on: Option<String>,
    deals_total: i64,
    deals_called: i64,
    deals_contact_only: i64,
    appointments: i64,
    meetings_held: i64,
    won: i64,
}

/// `cs.csv` の 1 行。
#[derive(Debug, Clone, PartialEq, Eq)]
struct CsSummary {
    received: usize,
    assigned: usize,
    unmapped: usize,
    unassigned: usize,
    first_assigned: usize,
    /// 小数 1 桁に四捨五入した平均（`first_assigned` が 0 なら `None`＝CSV では空）。
    avg_days_to_first_assign: Option<String>,
}

/// 月の予実・配布の回・CS の割り振りを、`out_dir` に 3 つの CSV として書き出す。
///
/// - `month` は `YYYY-MM`、`as_of` は `YYYY-MM-DD`。`as_of` が `month` の中でなければエラー。
///   `as_of` が `ops_calendar_days` に無ければエラー。形が違えばエラー。
/// - `out_dir` は無いか空のディレクトリ（何かあればエラーで、何も書かない）。
/// - DB には書かない。途中でエラーになったら、書きかけのファイルを消す。
/// - 3 つのファイルは UTF-8・見出しあり・カンマ区切り。先頭に BOM を付ける。
pub fn export_summary(
    conn: &Connection,
    month: &str,
    as_of: &str,
    out_dir: &Path,
) -> Result<SummaryExport> {
    let month_day = parse_month(month)?;
    let month = month_day.format("%Y-%m").to_string();
    let as_of_day = parse_day(as_of)?;
    let as_of = as_of_day.format("%Y-%m-%d").to_string();
    if as_of_day.format("%Y-%m").to_string() != month {
        bail!("as_of（{as_of}）が month（{month}）の中にありません");
    }

    // 暦に無い日は、月次の進捗の行も営業日進捗の行もできない。
    let in_calendar: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM ops_calendar_days WHERE day = ?1)",
            params![as_of],
            |row| row.get(0),
        )
        .map_err(|e| anyhow!("暦を読めません（{}）", sqlite_reason(&e)))?;
    if !in_calendar {
        bail!("暦に {as_of} がありません");
    }

    // 出力先は何か書く前に確かめる（何かあればエラーで、何も書かない）。
    check_out_dir(out_dir)?;

    // 読む（ここでエラーになっても、まだ何も書いていない）。
    let (business_day_seq, business_days_in_month) = business_day_progress(conn, &as_of)?;
    let progress = read_progress(conn, &as_of, business_day_seq, business_days_in_month)?;
    let month_first = month_day.format("%Y-%m-%d").to_string();
    let batches = read_batches(conn, &as_of, &month_first)?;
    let cs_summary = read_cs(conn, &as_of, &month)?;

    // 書く。途中で失敗したら、書きかけのファイルを消す（自分で作ったディレクトリも消す）。
    let created_dir = !out_dir.exists();
    if let Err(e) = write_all(out_dir, &progress, &batches, &cs_summary) {
        for name in FILE_NAMES {
            let _ = fs::remove_file(out_dir.join(name));
        }
        if created_dir {
            let _ = fs::remove_dir(out_dir);
        }
        return Err(e);
    }

    Ok(SummaryExport {
        progress_rows: progress.len(),
        batches: batches.len(),
        cs_received: cs_summary.received,
    })
}

// ---------------------------------------------------------------------------
// 純粋な計算（DB を使わない）
// ---------------------------------------------------------------------------

/// 月 `YYYY-MM` の形だけを受け付ける。それ以外はエラー。
///
/// Chrono の `parse_from_str` は桁がそろっていない値も読むので、先に桁と区切りを確かめる。
/// エラーに入力の本文は出さない（理由だけ）。返すのはその月の 1 日。
pub(crate) fn parse_month(s: &str) -> Result<NaiveDate> {
    let bytes = s.as_bytes();
    let shape_ok = bytes.len() == 7
        && [0, 1, 2, 3, 5, 6]
            .iter()
            .all(|&i| bytes[i].is_ascii_digit())
        && bytes[4] == b'-';
    if !shape_ok {
        bail!("月の形が違います（YYYY-MM で指定してください）");
    }
    NaiveDate::parse_from_str(&format!("{s}-01"), "%Y-%m-%d")
        .map_err(|_| anyhow!("月の形が違います（YYYY-MM で指定してください）"))
}

/// その日までに届いていたい数 = `target × business_day_seq ÷ business_days_in_month`（端数は切り捨て）。
///
/// `target` が無い・`business_days_in_month` が 0 以下なら `None`（CSV では空）。
pub(crate) fn pace_target(
    target: Option<i64>,
    business_day_seq: i64,
    business_days_in_month: i64,
) -> Option<i64> {
    let target = target?;
    if business_days_in_month <= 0 {
        return None;
    }
    // 途中の掛け算が あふれないよう i128 で計算する（business_day_seq <= business_days_in_month なので
    // 結果は target 以下になり、i64 に戻る）。
    let pace =
        i128::from(target) * i128::from(business_day_seq) / i128::from(business_days_in_month);
    i64::try_from(pace).ok()
}

/// `days` の平均を小数 1 桁に四捨五入した文字列にする（空なら `None`）。
pub(crate) fn average_to_one_decimal(days: &[i64]) -> Option<String> {
    if days.is_empty() {
        return None;
    }
    let sum: i128 = days.iter().map(|d| i128::from(*d)).sum();
    let average = sum as f64 / days.len() as f64;
    let rounded = (average * 10.0).round() / 10.0;
    // -0.0 を出さない。
    let rounded = if rounded == 0.0 { 0.0 } else { rounded };
    Some(format!("{rounded:.1}"))
}

/// 0 以上の整数（数字だけ。空は含まない）か。
///
/// `ops_v_batch_outcomes` の `settings_guard`（`value GLOB '[0-9]*' AND value NOT GLOB '*[^0-9]*'`）
/// と同じ形。
pub(crate) fn is_non_negative_integer(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
}

/// CSV の 1 つの欄（カンマ・引用符・改行を含むときは引用符で囲み、引用符は 2 つにする）。
pub(crate) fn csv_field(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

/// CSV の 1 行。
pub(crate) fn csv_line(fields: &[&str]) -> String {
    fields
        .iter()
        .map(|field| csv_field(field))
        .collect::<Vec<_>>()
        .join(",")
}

/// `scope_type` の並びの順（`member` → `unit` → `department`）。
fn scope_rank(scope_type: &str) -> usize {
    SCOPES
        .iter()
        .position(|(name, _, _)| *name == scope_type)
        .unwrap_or(SCOPES.len())
}

/// 指標の並びの順（`METRIC_ORDER` の順。知らない指標は後ろに、名前の順）。
fn metric_rank(metric: &str) -> usize {
    METRIC_ORDER
        .iter()
        .position(|name| *name == metric)
        .unwrap_or(METRIC_ORDER.len())
}

/// `progress.csv` の行を、`scope_type` → `scope_id` → `metric` の順に並べ替える。
fn sort_progress(rows: &mut [ProgressRow]) {
    rows.sort_by(|a, b| {
        scope_rank(&a.scope_type)
            .cmp(&scope_rank(&b.scope_type))
            .then_with(|| {
                a.scope_id
                    .as_deref()
                    .unwrap_or("")
                    .cmp(b.scope_id.as_deref().unwrap_or(""))
            })
            .then_with(|| metric_rank(&a.metric).cmp(&metric_rank(&b.metric)))
            .then_with(|| a.metric.cmp(&b.metric))
    });
}

fn progress_line(row: &ProgressRow) -> String {
    let scope_id = row.scope_id.as_deref().unwrap_or("");
    let actual = row.actual.to_string();
    let target = row.target.map(|v| v.to_string()).unwrap_or_default();
    let pace_target = row.pace_target.map(|v| v.to_string()).unwrap_or_default();
    let business_day_seq = row.business_day_seq.to_string();
    let business_days_in_month = row.business_days_in_month.to_string();
    csv_line(&[
        &row.scope_type,
        scope_id,
        &row.metric,
        &row.metric_label,
        &actual,
        &target,
        &pace_target,
        &business_day_seq,
        &business_days_in_month,
    ])
}

fn batch_line(row: &BatchRow) -> String {
    let batch_id = row.batch_id.to_string();
    let closes_on = row.closes_on.as_deref().unwrap_or("");
    let deals_total = row.deals_total.to_string();
    let deals_called = row.deals_called.to_string();
    let deals_contact_only = row.deals_contact_only.to_string();
    let appointments = row.appointments.to_string();
    let meetings_held = row.meetings_held.to_string();
    let won = row.won.to_string();
    csv_line(&[
        &batch_id,
        &row.distributed_on,
        closes_on,
        &deals_total,
        &deals_called,
        &deals_contact_only,
        &appointments,
        &meetings_held,
        &won,
    ])
}

fn cs_line(row: &CsSummary) -> String {
    let received = row.received.to_string();
    let assigned = row.assigned.to_string();
    let unmapped = row.unmapped.to_string();
    let unassigned = row.unassigned.to_string();
    let first_assigned = row.first_assigned.to_string();
    let average = row.avg_days_to_first_assign.as_deref().unwrap_or("");
    csv_line(&[
        &received,
        &assigned,
        &unmapped,
        &unassigned,
        &first_assigned,
        average,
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

/// `as_of` の営業日進捗（その月の中の営業日数と、その日までの営業日数）。
fn business_day_progress(conn: &Connection, as_of: &str) -> Result<(i64, i64)> {
    conn.query_row(
        "SELECT business_day_seq, business_days_in_month
           FROM ops_v_business_day_progress WHERE day = ?1",
        params![as_of],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .map_err(|e| anyhow!("営業日進捗を読めません（{}）", sqlite_reason(&e)))
}

/// 指標の名前（`ops_metrics.label`）。
fn metric_labels(conn: &Connection) -> Result<HashMap<String, String>> {
    let mut stmt = conn
        .prepare("SELECT metric, label FROM ops_metrics")
        .map_err(|e| anyhow!("指標の名前を読めません（{}）", sqlite_reason(&e)))?;
    let rows = stmt
        .query_map(params![], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|e| anyhow!("指標の名前を読めません（{}）", sqlite_reason(&e)))?;
    let mut labels = HashMap::new();
    for row in rows {
        let (metric, label) =
            row.map_err(|e| anyhow!("指標の名前を読めません（{}）", sqlite_reason(&e)))?;
        labels.insert(metric, label);
    }
    Ok(labels)
}

/// 3 つの月次進捗のビューの `day = as_of` の行（並べ替えたもの）。
fn read_progress(
    conn: &Connection,
    as_of: &str,
    business_day_seq: i64,
    business_days_in_month: i64,
) -> Result<Vec<ProgressRow>> {
    let labels = metric_labels(conn)?;
    let mut rows = Vec::new();

    for (scope_type, view, id_column) in SCOPES {
        let sql = format!("SELECT {id_column}, metric, actual, target FROM {view} WHERE day = ?1");
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| anyhow!("月次の予実を読めません（{}）", sqlite_reason(&e)))?;
        let found = stmt
            .query_map(params![as_of], |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                ))
            })
            .map_err(|e| anyhow!("月次の予実を読めません（{}）", sqlite_reason(&e)))?;

        for row in found {
            let (scope_id, metric, actual, target) =
                row.map_err(|e| anyhow!("月次の予実を読めません（{}）", sqlite_reason(&e)))?;
            // ビューの行は ops_metrics を掛け合わせたものなので、ここに無い指標は本来出ない。
            let metric_label = labels.get(&metric).cloned().ok_or_else(|| {
                anyhow!("指標の名前が ops_metrics にありません（metric = {metric}）")
            })?;
            rows.push(ProgressRow {
                scope_type: scope_type.to_string(),
                scope_id,
                metric,
                metric_label,
                actual,
                target,
                pace_target: pace_target(target, business_day_seq, business_days_in_month),
                business_day_seq,
                business_days_in_month,
            });
        }
    }

    sort_progress(&mut rows);
    Ok(rows)
}

/// 設定 `list_batch.outcome_days` の値（RL02 の設定。[仮] の値）を読む。
///
/// 行が無い・形が違う（0 以上の整数でない）ときはエラー。RL02 のビューと同じく、
/// ここで止まったら何も書かない（呼び出し元の `export_summary` は、読む処理が全部終わってから書く）。
fn read_outcome_days(conn: &Connection) -> Result<String> {
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM ops_settings WHERE key = 'list_batch.outcome_days'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| {
            anyhow!(
                "設定 list_batch.outcome_days を読めません（{}）",
                sqlite_reason(&e)
            )
        })?;
    match value {
        Some(value) if is_non_negative_integer(&value) => Ok(value),
        _ => bail!(
            "設定 list_batch.outcome_days が無い、または形が違います（0 以上の整数で指定してください）"
        ),
    }
}

/// 配布の回のうち `batches.csv` に出す回（`batch_id` の順）。
///
/// - 行は `distributed_on <= as_of` で、次のどれかに当たる回だけ（M = `month_first`、`month` の 1 日）。
///   - `distributed_on >= M − list_batch.outcome_days 日`（結果を見る期間が月に重なる。
///     `appointments`・`meetings_held`・`won` が月の中で増えうる）
///   - `closes_on IS NULL` または `closes_on > M`（架電を数える期間が月に重なる。
///     `deals_called`・`deals_contact_only` が月の中で増えうる）
///
/// どれにも当たらない回は、その月の書き出しでは 9 列とも数が変わらないので外す
/// （2026-12-19 RL17 で絞った。本物のデータで回が多く、書き出しが終わらなかったため）。
/// - `list_batch.outcome_days` は RL02 の設定をそのまま読む。行が無い・形が違うときは、
///   RL02 のビューと同じくエラーで何も書かない（新しい設定は足さない）。
/// - `deals_*` は RL02（と RL02a）の `consumption` の、その回・`as_of` の `total` の行。
/// - `appointments`・`meetings_held`・`won` は RL02 の `ops_v_batch_outcomes` の行のうち、
///   それぞれの日が NULL でなく `as_of` 以下のものの数。
fn read_batches(conn: &Connection, as_of: &str, month_first: &str) -> Result<Vec<BatchRow>> {
    let outcome_days = read_outcome_days(conn)?;
    let mut stmt = conn
        .prepare(
            "SELECT batch_id, distributed_on, closes_on
               FROM ops_list_batches
              WHERE distributed_on <= ?1
                AND (
                  distributed_on >= date(?2, '-' || CAST(?3 AS INTEGER) || ' days')
                  OR closes_on IS NULL
                  OR closes_on > ?2
                )
              ORDER BY batch_id",
        )
        .map_err(|e| anyhow!("配布の回を読めません（{}）", sqlite_reason(&e)))?;
    let found = stmt
        .query_map(params![as_of, month_first, outcome_days], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .map_err(|e| anyhow!("配布の回を読めません（{}）", sqlite_reason(&e)))?;

    let mut rows = Vec::new();
    for row in found {
        let (batch_id, distributed_on, closes_on) =
            row.map_err(|e| anyhow!("配布の回を読めません（{}）", sqlite_reason(&e)))?;

        let consumption_rows = consumption::list_consumption(conn, batch_id, as_of)?;
        let total = consumption_rows
            .iter()
            .find(|row| row.scope == "total")
            .ok_or_else(|| {
                anyhow!("配布の回の消化に total の行がありません（batch_id = {batch_id}）")
            })?;

        let (appointments, meetings_held, won) = batch_outcomes(conn, batch_id, as_of)?;
        rows.push(BatchRow {
            batch_id,
            distributed_on,
            closes_on,
            deals_total: total.deals_total,
            deals_called: total.deals_called,
            deals_contact_only: total.deals_contact_only,
            appointments,
            meetings_held,
            won,
        });
    }
    Ok(rows)
}

/// その回の結果のうち、`as_of` までに起きたアポ・商談・成約の数。
fn batch_outcomes(conn: &Connection, batch_id: i64, as_of: &str) -> Result<(i64, i64, i64)> {
    conn.query_row(
        "SELECT
           COUNT(CASE WHEN appointment_date IS NOT NULL AND appointment_date <= ?2 THEN 1 END),
           COUNT(CASE WHEN meeting_held_date IS NOT NULL AND meeting_held_date <= ?2 THEN 1 END),
           COUNT(CASE WHEN won_date IS NOT NULL AND won_date <= ?2 THEN 1 END)
         FROM ops_v_batch_outcomes
         WHERE batch_id = ?1",
        params![batch_id, as_of],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .map_err(|e| anyhow!("配布の回の結果を読めません（{}）", sqlite_reason(&e)))
}

/// CS の割り振りの状態（RL05 の `assignment_status` の行のうち、`received_date` が `month` の中のもの）。
fn read_cs(conn: &Connection, as_of: &str, month: &str) -> Result<CsSummary> {
    let prefix = format!("{month}-");
    let status = cs::assignment_status(conn, as_of)?;
    let rows: Vec<_> = status
        .into_iter()
        .filter(|row| row.received_date.starts_with(&prefix))
        .collect();

    let assigned = rows
        .iter()
        .filter(|row| row.state == AssignmentState::Assigned)
        .count();
    let unmapped = rows
        .iter()
        .filter(|row| row.state == AssignmentState::Unmapped)
        .count();
    let unassigned = rows
        .iter()
        .filter(|row| row.state == AssignmentState::Unassigned)
        .count();
    let days: Vec<i64> = rows
        .iter()
        .filter_map(|row| row.days_to_first_assign)
        .collect();

    Ok(CsSummary {
        received: rows.len(),
        assigned,
        unmapped,
        unassigned,
        first_assigned: days.len(),
        avg_days_to_first_assign: average_to_one_decimal(&days),
    })
}

// ---------------------------------------------------------------------------
// ファイルを書く
// ---------------------------------------------------------------------------

/// 3 つのファイルを書く（見出し → 行の順。行の区切りは `\n`）。
fn write_all(
    out_dir: &Path,
    progress: &[ProgressRow],
    batches: &[BatchRow],
    cs_summary: &CsSummary,
) -> Result<()> {
    fs::create_dir_all(out_dir).map_err(|_| anyhow!("出力先を作成できません"))?;

    let progress_lines: Vec<String> = progress.iter().map(progress_line).collect();
    write_csv(
        &out_dir.join(FILE_NAMES[0]),
        PROGRESS_HEADER,
        &progress_lines,
    )?;

    let batch_lines: Vec<String> = batches.iter().map(batch_line).collect();
    write_csv(&out_dir.join(FILE_NAMES[1]), BATCHES_HEADER, &batch_lines)?;

    let cs_lines = vec![cs_line(cs_summary)];
    write_csv(&out_dir.join(FILE_NAMES[2]), CS_HEADER, &cs_lines)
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
