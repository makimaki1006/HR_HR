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
use std::collections::{BTreeMap, HashMap};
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

/// 書くファイルの名前。途中で失敗したときに、この 8 つを消す。
const FILE_NAMES: [&str; 8] = [
    "progress.csv",
    "batches.csv",
    "cs.csv",
    "metrics.csv",
    "calls_source.csv",
    "meetings_level.csv",
    "batches_old.csv",
    "won_renewal.csv",
];

/// 表計算で文字化けしないよう、ファイルの先頭に付ける BOM。
const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

const PROGRESS_HEADER: &str = "scope_type,scope_id,metric,metric_label,actual,target,pace_target,business_day_seq,business_days_in_month";
const BATCHES_HEADER: &str = "batch_id,distributed_on,closes_on,deals_total,deals_called,deals_contact_only,appointments,meetings_held,won,member_id,list_key";
const BATCHES_OLD_HEADER: &str = "batch_id,distributed_on,closes_on,deals_total,deals_called,deals_called_in_month,member_id,list_key";
const CS_HEADER: &str =
    "received,assigned,unmapped,unassigned,first_assigned,avg_days_to_first_assign";
const METRICS_HEADER: &str = "metric,label,source,fallback_source,note";
const CALLS_SOURCE_HEADER: &str = "scope_type,scope_id,calls,calls_from_zoom,calls_from_fallback";
const MEETINGS_LEVEL_HEADER: &str =
    "scope_type,scope_id,meetings_held,decision_maker,non_decision_maker,unknown_level";
const WON_RENEWAL_HEADER: &str = "scope_type,scope_id,won_renewal";

/// 設定 `metrics.calls_fallback_source` のキー（RL18）。
const KEY_CALLS_FALLBACK_SOURCE: &str = "metrics.calls_fallback_source";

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

/// `metrics.csv` の 9 指標の行のあとに足す行（RL25・RL26）。`metric`・`label`・元の指標・`note`。
///
/// - 元の指標がある行の `source` は、その指標の `month` に有効な版の `source`。無い行（`batches.deals_total`）は空。
/// - `fallback_source` はどの行も空（HubSpot の通話では補わない。2026-12-19 仮決定）。
/// - `note` の文は設計役の案（仕様書 `RL25-meeting-levels-and-notes.md`・`RL26-old-batches-breakdown.md` の表と同じ文）。
///   商談の 3 行は、RL29 で「商談属性の入力は 2026-10 から。それより前は不明が多い。」を足した
///   （`docs/rikurozi_ops/tasks/RL29-meeting-level-input-note.md`。どの月の書き出しにも同じ文を出す）。
///   配った回の 4 行は RL30 で範囲と合わない理由を足した（`docs/rikurozi_ops/tasks/RL30-batches-mismatch-note.md`）。
///   `,` を含まないので、引用符で囲まずに CSV の 1 行になる。
const EXTRA_METRIC_ROWS: [(&str, &str, Option<&str>, &str); 11] = [
    (
        "meetings_held.decision_maker",
        "商談（決裁者）",
        Some("meetings_held"),
        "商談属性が「決定者商談」か「決裁者商談」の商談。接触の「決定者以上」と同じ分け方。商談属性の入力は 2026-10 から。それより前は不明が多い。meetings_level.csv",
    ),
    (
        "meetings_held.non_decision_maker",
        "商談（決裁者以外）",
        Some("meetings_held"),
        "商談属性が「担当者商談」の商談。商談属性の入力は 2026-10 から。それより前は不明が多い。meetings_level.csv",
    ),
    (
        "meetings_held.unknown_level",
        "商談（役職不明）",
        Some("meetings_held"),
        "商談属性が空か、上の 3 つのどれでもない商談。別に数える（2026-12-19 仮決定）。商談属性の入力は 2026-10 から。それより前は不明が多い。meetings_level.csv",
    ),
    (
        "batches.deals_total",
        "配った取引",
        None,
        "batches.csv の行は list_batch.export_from（既定 2026-09-01）から見る日までに配った回のうち、今月に数が動きうる回（配った日が今月 1 日の list_batch.outcome_days 日前以後か、締め日が無いか今月 1 日より後の回）。締め日を過ぎた回も入る（今月配った回だけではない）。この列は回で配った時点の取引の数で、後から増えた取引は入れない。batches.csv",
    ),
    (
        "batches.deals_called",
        "架電した取引",
        Some("calls"),
        "配った取引のうち、配った日から、締め日の前日と見る日の早い方までに Zoom Phone の外向きの架電があった取引の数。HubSpot の通話では補わない。Zoom の通話の記録が無い日・人の架電は入らない（2026-12-19 仮決定）。batches.csv",
    ),
    (
        "batches.deals_contact_only",
        "うちコンタクト経由だけ",
        Some("calls"),
        "架電した取引のうち、コンタクトを通してだけ結び付いた取引の数。batches.csv",
    ),
    (
        "batches.appointments",
        "回のアポ",
        Some("appointments"),
        "回の取引のうち、配った日から list_batch.outcome_days 日以内にアポのステージに入った取引の数（ステージの記録から数え、架電の記録は使わない）。同じ取引を後の回でも配ったときは、アポの日以前で最も新しい回に付く。progress.csv のアポの数（今月アポのステージに入った取引）とは合わない。理由は 3 つ: 配った日から数えるので前の月に入ったアポも入る・回で配っていない取引のアポは入らない・list_batch.export_from より前に配った回のアポは入らない。batches.csv",
    ),
    (
        "batches.meetings_held",
        "回の商談",
        Some("meetings_held"),
        "同じく商談をした取引の数（付く回の決め方も同じ）。同じ理由で progress.csv の商談の数とは合わない。batches.csv",
    ),
    (
        "batches.won",
        "回の成約",
        Some("won"),
        "同じく成約した取引の数（付く回の決め方も同じ）。同じ理由で progress.csv の成約の数とは合わない。batches.csv",
    ),
    (
        "batches_old.deals_called",
        "古い回の架電した取引",
        Some("calls"),
        "list_batch.export_from より前に配った回（消化の割合からは外す）の、配った取引のうち Zoom Phone の外向きの架電があった取引の数。架電はデータのある期間の分だけ。batches_old.csv",
    ),
    (
        "batches_old.deals_called_in_month",
        "古い回のその月に架電した取引",
        Some("calls"),
        "同じ回の、その月の 1 日から見る日までに架電があった取引の数。その月にこのリストを使ったことを示す。batches_old.csv",
    ),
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
    /// 配った相手（RL20 で追加）。`ops_list_batch_deals.member_id` のうち NULL でない値が
    /// 1 種類だけならその値、0 種類・2 種類以上なら空。
    member_id: String,
    /// リストのキー（RL20 で追加）。`ops_list_batches.list_id` → `ops_lists.list_key`。
    list_key: String,
}

/// `batches_old.csv` の 1 行（RL26）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct BatchOldRow {
    batch_id: i64,
    distributed_on: String,
    closes_on: Option<String>,
    deals_total: i64,
    deals_called: i64,
    /// その月の 1 日から `as_of` までに架電があった取引の数。
    deals_called_in_month: i64,
    /// 配った相手（`batches.csv` と同じ決め方）。
    member_id: String,
    /// リストのキー（`batches.csv` と同じ決め方）。
    list_key: String,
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

/// `metrics.csv` の 1 行（RL18）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct MetricRow {
    metric: String,
    label: String,
    source: String,
    /// `calls` の行だけ設定 `metrics.calls_fallback_source` の値。ほかは空。
    fallback_source: String,
    note: String,
}

/// `calls_source.csv` の 1 行（RL18）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct CallsSourceRow {
    scope_type: String,
    /// 決まらないときは NULL（CSV では空。並びでは先頭）。
    scope_id: Option<String>,
    calls: i64,
    calls_from_zoom: i64,
    calls_from_fallback: i64,
}

/// `meetings_level.csv` の 1 行（RL25）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct MeetingsLevelRow {
    scope_type: String,
    /// 決まらないときは NULL（CSV では空。並びでは先頭）。
    scope_id: Option<String>,
    meetings_held: i64,
    decision_maker: i64,
    non_decision_maker: i64,
    unknown_level: i64,
}

/// `won_renewal.csv` の 1 行（RL39）。FS の成約から外した継続契約・再契約の成約の数。
#[derive(Debug, Clone, PartialEq, Eq)]
struct WonRenewalRow {
    scope_type: String,
    /// 決まらないときは NULL（CSV では空。並びでは先頭）。
    scope_id: Option<String>,
    won_renewal: i64,
}

/// 月の予実・配布の回・CS の割り振りを、`out_dir` に 8 つの CSV として書き出す。
///
/// - `month` は `YYYY-MM`、`as_of` は `YYYY-MM-DD`。`as_of` が `month` の中でなければエラー。
///   `as_of` が `ops_calendar_days` に無ければエラー。形が違えばエラー。
/// - `out_dir` は無いか空のディレクトリ（何かあればエラーで、何も書かない）。
/// - DB には書かない。途中でエラーになったら、書きかけのファイルを消す。
/// - 8 つのファイルは UTF-8・見出しあり・カンマ区切り。先頭に BOM を付ける。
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
    let batches_old = read_batches_old(conn, &as_of, &month_first)?;
    let cs_summary = read_cs(conn, &as_of, &month)?;
    let metrics = read_metrics(conn, &month)?;
    let calls_source = read_calls_source(conn, &month, &as_of)?;
    let meetings_level = read_meetings_level(conn, &month, &as_of)?;
    let won_renewal = read_won_renewal(conn, &month, &as_of)?;

    // 書く。途中で失敗したら、書きかけのファイルを消す（自分で作ったディレクトリも消す）。
    let created_dir = !out_dir.exists();
    if let Err(e) = write_all(
        out_dir,
        &progress,
        &batches,
        &batches_old,
        &cs_summary,
        &metrics,
        &calls_source,
        &meetings_level,
        &won_renewal,
    ) {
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
        &row.member_id,
        &row.list_key,
    ])
}

fn batch_old_line(row: &BatchOldRow) -> String {
    let batch_id = row.batch_id.to_string();
    let closes_on = row.closes_on.as_deref().unwrap_or("");
    let deals_total = row.deals_total.to_string();
    let deals_called = row.deals_called.to_string();
    let deals_called_in_month = row.deals_called_in_month.to_string();
    csv_line(&[
        &batch_id,
        &row.distributed_on,
        closes_on,
        &deals_total,
        &deals_called,
        &deals_called_in_month,
        &row.member_id,
        &row.list_key,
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

fn metric_line(row: &MetricRow) -> String {
    csv_line(&[
        &row.metric,
        &row.label,
        &row.source,
        &row.fallback_source,
        &row.note,
    ])
}

fn calls_source_line(row: &CallsSourceRow) -> String {
    let scope_id = row.scope_id.as_deref().unwrap_or("");
    let calls = row.calls.to_string();
    let from_zoom = row.calls_from_zoom.to_string();
    let from_fallback = row.calls_from_fallback.to_string();
    csv_line(&[
        &row.scope_type,
        scope_id,
        &calls,
        &from_zoom,
        &from_fallback,
    ])
}

fn meetings_level_line(row: &MeetingsLevelRow) -> String {
    let scope_id = row.scope_id.as_deref().unwrap_or("");
    let meetings_held = row.meetings_held.to_string();
    let decision_maker = row.decision_maker.to_string();
    let non_decision_maker = row.non_decision_maker.to_string();
    let unknown_level = row.unknown_level.to_string();
    csv_line(&[
        &row.scope_type,
        scope_id,
        &meetings_held,
        &decision_maker,
        &non_decision_maker,
        &unknown_level,
    ])
}

fn won_renewal_line(row: &WonRenewalRow) -> String {
    let scope_id = row.scope_id.as_deref().unwrap_or("");
    let won_renewal = row.won_renewal.to_string();
    csv_line(&[&row.scope_type, scope_id, &won_renewal])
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
/// 形の確かめは `readonly::is_non_negative_integer`（`check_settings` と同じ）を使い回す。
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
        Some(value) if super::readonly::is_non_negative_integer(&value) => Ok(value),
        _ => bail!(
            "設定 list_batch.outcome_days が無い、または形が違います（0 以上の整数で指定してください）"
        ),
    }
}

/// 設定 `list_batch.export_from` の値（RL20 の [仮] の設定）を読む。
///
/// - 空なら `None`（回を外さない。今と同じ）。
/// - `YYYY-MM-DD` ならその値（`distributed_on >= 値` の回だけを書く）。
/// - 行が無い・値が空でも `YYYY-MM-DD` でもないときはエラー（`list_batch.outcome_days` と同じ扱い。
///   ここで止まったら何も書かない。呼び出し元の `export_summary` は、読む処理が全部終わってから書く）。
///
/// 形の確かめは `consumption::parse_day`（`as_of` と同じ）を使い回す。
fn read_export_from(conn: &Connection) -> Result<Option<String>> {
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM ops_settings WHERE key = 'list_batch.export_from'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| {
            anyhow!(
                "設定 list_batch.export_from を読めません（{}）",
                sqlite_reason(&e)
            )
        })?;
    match value {
        Some(value) if value.is_empty() => Ok(None),
        Some(value) if parse_day(&value).is_ok() => Ok(Some(value)),
        _ => bail!(
            "設定 list_batch.export_from が無い、または形が違います（空か YYYY-MM-DD で指定してください）"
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
/// - 設定 `list_batch.export_from`（RL20 の [仮] の設定）が `YYYY-MM-DD` なら、
///   上の決まりに加えて `distributed_on >= 値` の回だけを書く（架電のデータが無い時期に配った回を外す。
///   空なら外さない。行が無い・形が違うときはエラーで何も書かない。外した回は DB から消さない）。
/// - `deals_*` は RL02（と RL02a）の `consumption` の、その回・`as_of` の `total` の行。
/// - `appointments`・`meetings_held`・`won` は RL02 の `ops_v_batch_outcomes` の行のうち、
///   それぞれの日が NULL でなく `as_of` 以下のものの数。
/// - `member_id`（RL20 で追加）は、その回の `ops_list_batch_deals.member_id` のうち NULL でない値が
///   1 種類だけならその値（NULL の取引が混ざっていても、NULL でない値が 1 種類ならその値）、
///   0 種類・2 種類以上なら空。`list_key`（RL20 で追加）は `ops_list_batches.list_id` → `ops_lists.list_key`。
fn read_batches(conn: &Connection, as_of: &str, month_first: &str) -> Result<Vec<BatchRow>> {
    let outcome_days = read_outcome_days(conn)?;
    let export_from = read_export_from(conn)?;
    let mut stmt = conn
        .prepare(
            "SELECT
               b.batch_id,
               b.distributed_on,
               b.closes_on,
               l.list_key,
               (
                 SELECT CASE WHEN COUNT(DISTINCT bd.member_id) = 1 THEN MIN(bd.member_id) END
                   FROM ops_list_batch_deals bd
                  WHERE bd.batch_id = b.batch_id
                    AND bd.member_id IS NOT NULL
               ) AS member_id
               FROM ops_list_batches b
               JOIN ops_lists l ON l.list_id = b.list_id
              WHERE b.distributed_on <= ?1
                AND (
                  b.distributed_on >= date(?2, '-' || CAST(?3 AS INTEGER) || ' days')
                  OR b.closes_on IS NULL
                  OR b.closes_on > ?2
                )
                AND (?4 = '' OR b.distributed_on >= ?4)
              ORDER BY b.batch_id",
        )
        .map_err(|e| anyhow!("配布の回を読めません（{}）", sqlite_reason(&e)))?;
    let found = stmt
        .query_map(
            params![
                as_of,
                month_first,
                outcome_days,
                export_from.as_deref().unwrap_or("")
            ],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            },
        )
        .map_err(|e| anyhow!("配布の回を読めません（{}）", sqlite_reason(&e)))?;

    let mut rows = Vec::new();
    for row in found {
        let (batch_id, distributed_on, closes_on, list_key, member_id) =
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
            member_id: member_id.unwrap_or_default(),
            list_key,
        });
    }
    Ok(rows)
}

/// 主の表（`batches.csv`）から外した古い回のうち、その月に架電した回（`batches_old.csv`。RL26）。
/// `batch_id` の順。
///
/// - 設定 `list_batch.export_from` が空なら外した回が無いので、行なし（見出しだけ）。
///   行が無い・形が違うときは `batches.csv` と同じくエラーで何も書かない。
/// - 行は `ops_list_batches` のうち次の全部に当たる回（M = `month` の 1 日）。
///   - `distributed_on < 設定の値`（主の表から外れた回）
///   - `distributed_on <= as_of`
///   - `closes_on IS NULL` または `closes_on > M`（月に架電を数える期間がある。
///     先に SQL で絞り、消化を数える回を減らす）
///   - `deals_called_in_month >= 1`（その月に架電した回だけ）
/// - 締め日のある古い回（`closes_on > M`）も入る（オーナー確認済み、2026-12-19、仮）。
/// - 数える順番（本物のデータでは候補が数年分の付け替えの回になるので、消化を 2 回数えるのは当たった回だけにする）:
///   1. SQL で上の最初の 3 つに当たる回を読む。
///   2. 各回で `consumption::list_consumption_from(conn, batch_id, M, as_of)` だけを数え、
///      `total` の行の `deals_called` を `deals_called_in_month` とする。0 の回はここで捨てる。
///   3. 残った回にだけ `consumption::list_consumption(conn, batch_id, as_of)` を数え、
///      `total` の行の `deals_total`・`deals_called` を使う（`batches.csv` と同じ数え方。
///      架電はデータのある期間の分だけ）。
/// - `member_id`・`list_key` は `batches.csv`（RL20）と同じ決め方。`csv_field` を通す。
/// - 回の結果（アポ・商談・成約）の列は置かない（結果は配った日から `list_batch.outcome_days` 日以内だけを
///   数えるので、古い回ではいつも 0 になる）。
fn read_batches_old(conn: &Connection, as_of: &str, month_first: &str) -> Result<Vec<BatchOldRow>> {
    let Some(export_from) = read_export_from(conn)? else {
        return Ok(Vec::new());
    };

    let mut stmt = conn
        .prepare(
            "SELECT
               b.batch_id,
               b.distributed_on,
               b.closes_on,
               l.list_key,
               (
                 SELECT CASE WHEN COUNT(DISTINCT bd.member_id) = 1 THEN MIN(bd.member_id) END
                   FROM ops_list_batch_deals bd
                  WHERE bd.batch_id = b.batch_id
                    AND bd.member_id IS NOT NULL
               ) AS member_id
               FROM ops_list_batches b
               JOIN ops_lists l ON l.list_id = b.list_id
              WHERE b.distributed_on < ?1
                AND b.distributed_on <= ?2
                AND (b.closes_on IS NULL OR b.closes_on > ?3)
              ORDER BY b.batch_id",
        )
        .map_err(|e| anyhow!("配布の回を読めません（{}）", sqlite_reason(&e)))?;
    let found = stmt
        .query_map(params![export_from, as_of, month_first], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        })
        .map_err(|e| anyhow!("配布の回を読めません（{}）", sqlite_reason(&e)))?;

    let mut rows = Vec::new();
    for row in found {
        let (batch_id, distributed_on, closes_on, list_key, member_id) =
            row.map_err(|e| anyhow!("配布の回を読めません（{}）", sqlite_reason(&e)))?;

        // その月の 1 日から見る日までの架電だけを先に数え、0 の回はここで捨てる
        // （消化を 2 回数えるのは、当たった回だけにする）。
        let in_month = consumption::list_consumption_from(conn, batch_id, month_first, as_of)?;
        let deals_called_in_month = in_month
            .iter()
            .find(|row| row.scope == "total")
            .ok_or_else(|| {
                anyhow!("配布の回の消化に total の行がありません（batch_id = {batch_id}）")
            })?
            .deals_called;
        if deals_called_in_month < 1 {
            continue;
        }

        let total = consumption::list_consumption(conn, batch_id, as_of)?;
        let total = total
            .iter()
            .find(|row| row.scope == "total")
            .ok_or_else(|| {
                anyhow!("配布の回の消化に total の行がありません（batch_id = {batch_id}）")
            })?;
        rows.push(BatchOldRow {
            batch_id,
            distributed_on,
            closes_on,
            deals_total: total.deals_total,
            deals_called: total.deals_called,
            deals_called_in_month,
            member_id: member_id.unwrap_or_default(),
            list_key,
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

/// 指標ごとの数え方（`metrics.csv`）。9 指標を `METRIC_ORDER` の順に 1 行ずつ、そのあとに
/// `EXTRA_METRIC_ROWS` の 11 行（RL25・RL26）。
///
/// - `source` と `note` は `month` に有効な版の値（`note` が NULL なら空）。
/// - `fallback_source` は `calls` の行だけ設定 `metrics.calls_fallback_source` の値。
///   `EXTRA_METRIC_ROWS` の行はどれも空（HubSpot の通話では補わない。2026-12-19 仮決定）。
fn read_metrics(conn: &Connection, month: &str) -> Result<Vec<MetricRow>> {
    let labels = metric_labels(conn)?;
    let fallback_source: String = conn
        .query_row(
            "SELECT value FROM ops_settings WHERE key = ?1",
            params![KEY_CALLS_FALLBACK_SOURCE],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| anyhow!("設定を読めません（{}）", sqlite_reason(&e)))?
        .ok_or_else(|| anyhow!("設定 {KEY_CALLS_FALLBACK_SOURCE} がありません"))?;

    let mut rows = Vec::with_capacity(METRIC_ORDER.len() + EXTRA_METRIC_ROWS.len());
    for metric in METRIC_ORDER {
        let label = labels
            .get(metric)
            .cloned()
            .ok_or_else(|| anyhow!("指標の名前が ops_metrics にありません（metric = {metric}）"))?;
        let (source, note) = metric_definition(conn, metric, month)?;
        rows.push(MetricRow {
            metric: metric.to_string(),
            label,
            source,
            fallback_source: if metric == "calls" {
                fallback_source.clone()
            } else {
                String::new()
            },
            note: note.unwrap_or_default(),
        });
    }

    // 9 指標の行のあとに、回数え方の説明の行を足す（RL25・RL26）。
    for (metric, label, base_metric, note) in EXTRA_METRIC_ROWS {
        let source = match base_metric {
            Some(base) => metric_definition(conn, base, month)?.0,
            None => String::new(),
        };
        rows.push(MetricRow {
            metric: metric.to_string(),
            label: label.to_string(),
            source,
            fallback_source: String::new(),
            note: note.to_string(),
        });
    }
    Ok(rows)
}

/// `month` に有効な指標の定義（`source` と `note`）。有効な版が無ければエラー。
fn metric_definition(
    conn: &Connection,
    metric: &str,
    month: &str,
) -> Result<(String, Option<String>)> {
    let definition: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT source, note FROM ops_metric_definitions
              WHERE metric = ?1
                AND valid_from_month <= ?2
                AND (valid_to_month IS NULL OR ?2 < valid_to_month)",
            params![metric, month],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|e| anyhow!("指標の定義を読めません（{}）", sqlite_reason(&e)))?;
    match definition {
        Some(definition) => Ok(definition),
        None => bail!("指標の定義が {month} に有効な版がありません（metric = {metric}）"),
    }
}

/// 発信数の元の内訳（`calls_source.csv`）。
///
/// `month` の 1 日から `as_of` までの `ops_v_member_daily_calls_source` を合計する。
/// - `calls_from_zoom` = `calls_source = 'zoom'` の行の `calls`、
///   `calls_from_fallback` = `'fallback'` の行の `calls`、`calls` = その和。
/// - unit はその日の所属（`ops_v_member_daily_metrics` の `unit_id` と同じ決め方）、
///   department は RL02 の `ops_v_department_monthly_progress` と同じ決め方
///   （unit の `department`、所属が無ければメンバーの `department`）。
/// - 所属の無い人は member と department の行だけに入る。
/// - 並びは `progress.csv` と同じ（`scope_type` → `scope_id`）。
fn read_calls_source(conn: &Connection, month: &str, as_of: &str) -> Result<Vec<CallsSourceRow>> {
    let from = format!("{month}-01");

    let mut stmt = conn
        .prepare(
            "WITH daily AS (
               SELECT
                 d.day AS day,
                 d.member_id AS member_id,
                 d.calls AS calls,
                 d.calls_source AS calls_source,
                 (
                   SELECT m.unit_id
                   FROM ops_unit_memberships m
                   WHERE m.member_id = d.member_id
                     AND m.valid_from <= d.day
                     AND (m.valid_to IS NULL OR d.day < m.valid_to)
                   ORDER BY m.valid_from DESC
                   LIMIT 1
                 ) AS unit_id
               FROM ops_v_member_daily_calls_source d
               WHERE d.day >= ?1
                 AND d.day <= ?2
             )
             SELECT
               daily.member_id,
               daily.unit_id,
               COALESCE(u.department, mb.department),
               COALESCE(SUM(daily.calls), 0),
               COALESCE(SUM(CASE WHEN daily.calls_source = 'zoom' THEN daily.calls END), 0),
               COALESCE(SUM(CASE WHEN daily.calls_source = 'fallback' THEN daily.calls END), 0)
             FROM daily
             LEFT JOIN ops_units u ON u.unit_id = daily.unit_id
             LEFT JOIN ops_members mb ON mb.member_id = daily.member_id
             GROUP BY daily.member_id, daily.unit_id, COALESCE(u.department, mb.department)",
        )
        .map_err(|e| anyhow!("発信数の内訳を読めません（{}）", sqlite_reason(&e)))?;
    let found = stmt
        .query_map(params![from, as_of], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
            ))
        })
        .map_err(|e| anyhow!("発信数の内訳を読めません（{}）", sqlite_reason(&e)))?;

    // (scope_type, scope_id) → (calls, zoom, fallback)。
    let mut totals: BTreeMap<(&'static str, Option<String>), (i64, i64, i64)> = BTreeMap::new();
    for row in found {
        let (member_id, unit_id, department, calls, from_zoom, from_fallback) =
            row.map_err(|e| anyhow!("発信数の内訳を読めません（{}）", sqlite_reason(&e)))?;
        let mut add = |scope_type: &'static str, scope_id: Option<String>| {
            let entry = totals.entry((scope_type, scope_id)).or_insert((0, 0, 0));
            entry.0 += calls;
            entry.1 += from_zoom;
            entry.2 += from_fallback;
        };
        add("member", member_id);
        if unit_id.is_some() {
            add("unit", unit_id);
        }
        add("department", department);
    }

    let mut rows: Vec<CallsSourceRow> = totals
        .into_iter()
        .map(
            |((scope_type, scope_id), (calls, from_zoom, from_fallback))| CallsSourceRow {
                scope_type: scope_type.to_string(),
                scope_id,
                calls,
                calls_from_zoom: from_zoom,
                calls_from_fallback: from_fallback,
            },
        )
        .collect();
    rows.sort_by(|a, b| {
        scope_rank(&a.scope_type)
            .cmp(&scope_rank(&b.scope_type))
            .then_with(|| {
                a.scope_id
                    .as_deref()
                    .unwrap_or("")
                    .cmp(b.scope_id.as_deref().unwrap_or(""))
            })
    });
    Ok(rows)
}

/// 商談の役職の内訳（`meetings_level.csv`。RL25）。
///
/// `month` の 1 日から `as_of` までの `ops_v_member_daily_meeting_levels` を合計する。
/// - `meetings_held`・`decision_maker`・`non_decision_maker`・`unknown_level` は、
///   それぞれビューの列の合計（どの行も `meetings_held` = 3 つの和）。
/// - unit はその日の所属（`ops_v_member_daily_metrics` の `unit_id` と同じ決め方）、
///   department は RL02 の `ops_v_department_monthly_progress` と同じ決め方
///   （unit の `department`、所属が無ければメンバーの `department`）。`calls_source.csv` と同じ。
/// - 所属の無い人は member と department の行だけに入る。
/// - 並びは `progress.csv` と同じ（`scope_type` → `scope_id`）。1 行も無ければ見出しだけ。
fn read_meetings_level(
    conn: &Connection,
    month: &str,
    as_of: &str,
) -> Result<Vec<MeetingsLevelRow>> {
    let from = format!("{month}-01");

    let mut stmt = conn
        .prepare(
            "WITH daily AS (
               SELECT
                 d.day AS day,
                 d.member_id AS member_id,
                 d.meetings_held AS meetings_held,
                 d.decision_maker AS decision_maker,
                 d.non_decision_maker AS non_decision_maker,
                 d.unknown_level AS unknown_level,
                 (
                   SELECT m.unit_id
                   FROM ops_unit_memberships m
                   WHERE m.member_id = d.member_id
                     AND m.valid_from <= d.day
                     AND (m.valid_to IS NULL OR d.day < m.valid_to)
                   ORDER BY m.valid_from DESC
                   LIMIT 1
                 ) AS unit_id
               FROM ops_v_member_daily_meeting_levels d
               WHERE d.day >= ?1
                 AND d.day <= ?2
             )
             SELECT
               daily.member_id,
               daily.unit_id,
               COALESCE(u.department, mb.department),
               COALESCE(SUM(daily.meetings_held), 0),
               COALESCE(SUM(daily.decision_maker), 0),
               COALESCE(SUM(daily.non_decision_maker), 0),
               COALESCE(SUM(daily.unknown_level), 0)
             FROM daily
             LEFT JOIN ops_units u ON u.unit_id = daily.unit_id
             LEFT JOIN ops_members mb ON mb.member_id = daily.member_id
             GROUP BY daily.member_id, daily.unit_id, COALESCE(u.department, mb.department)",
        )
        .map_err(|e| anyhow!("商談の役職の内訳を読めません（{}）", sqlite_reason(&e)))?;
    let found = stmt
        .query_map(params![from, as_of], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
            ))
        })
        .map_err(|e| anyhow!("商談の役職の内訳を読めません（{}）", sqlite_reason(&e)))?;

    // (scope_type, scope_id) → 4 つの列の合計。
    let mut totals: BTreeMap<(&'static str, Option<String>), MeetingsLevelRow> = BTreeMap::new();
    for row in found {
        let (
            member_id,
            unit_id,
            department,
            meetings_held,
            decision_maker,
            non_decision_maker,
            unknown_level,
        ) = row.map_err(|e| anyhow!("商談の役職の内訳を読めません（{}）", sqlite_reason(&e)))?;
        let mut add = |scope_type: &'static str, scope_id: Option<String>| {
            let entry = totals
                .entry((scope_type, scope_id))
                .or_insert(MeetingsLevelRow {
                    scope_type: scope_type.to_string(),
                    scope_id: None,
                    meetings_held: 0,
                    decision_maker: 0,
                    non_decision_maker: 0,
                    unknown_level: 0,
                });
            entry.meetings_held += meetings_held;
            entry.decision_maker += decision_maker;
            entry.non_decision_maker += non_decision_maker;
            entry.unknown_level += unknown_level;
        };
        add("member", member_id);
        if unit_id.is_some() {
            add("unit", unit_id);
        }
        add("department", department);
    }

    let mut rows: Vec<MeetingsLevelRow> = totals
        .into_iter()
        .map(|((scope_type, scope_id), mut row)| {
            row.scope_type = scope_type.to_string();
            row.scope_id = scope_id;
            row
        })
        .collect();
    rows.sort_by(|a, b| {
        scope_rank(&a.scope_type)
            .cmp(&scope_rank(&b.scope_type))
            .then_with(|| {
                a.scope_id
                    .as_deref()
                    .unwrap_or("")
                    .cmp(b.scope_id.as_deref().unwrap_or(""))
            })
    });
    Ok(rows)
}

/// 継続契約・再契約の成約（`won_renewal.csv`。RL39）。
///
/// `month` の 1 日から `as_of` までの `ops_v_member_daily_won_renewals` を合計する。
/// 人・ユニット・部署の決め方と並びは `meetings_level.csv`（`read_meetings_level`）と同じ。
/// 所属の無い人は member と department の行だけに入る。1 行も無ければ見出しだけ。
fn read_won_renewal(conn: &Connection, month: &str, as_of: &str) -> Result<Vec<WonRenewalRow>> {
    let from = format!("{month}-01");

    let mut stmt = conn
        .prepare(
            "WITH daily AS (
               SELECT
                 d.day AS day,
                 d.member_id AS member_id,
                 d.won_renewal AS won_renewal,
                 (
                   SELECT m.unit_id
                   FROM ops_unit_memberships m
                   WHERE m.member_id = d.member_id
                     AND m.valid_from <= d.day
                     AND (m.valid_to IS NULL OR d.day < m.valid_to)
                   ORDER BY m.valid_from DESC
                   LIMIT 1
                 ) AS unit_id
               FROM ops_v_member_daily_won_renewals d
               WHERE d.day >= ?1
                 AND d.day <= ?2
             )
             SELECT
               daily.member_id,
               daily.unit_id,
               COALESCE(u.department, mb.department),
               COALESCE(SUM(daily.won_renewal), 0)
             FROM daily
             LEFT JOIN ops_units u ON u.unit_id = daily.unit_id
             LEFT JOIN ops_members mb ON mb.member_id = daily.member_id
             GROUP BY daily.member_id, daily.unit_id, COALESCE(u.department, mb.department)",
        )
        .map_err(|e| anyhow!("継続・再契約の成約を読めません（{}）", sqlite_reason(&e)))?;
    let found = stmt
        .query_map(params![from, as_of], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })
        .map_err(|e| anyhow!("継続・再契約の成約を読めません（{}）", sqlite_reason(&e)))?;

    // (scope_type, scope_id) → 合計。
    let mut totals: BTreeMap<(&'static str, Option<String>), i64> = BTreeMap::new();
    for row in found {
        let (member_id, unit_id, department, won_renewal) =
            row.map_err(|e| anyhow!("継続・再契約の成約を読めません（{}）", sqlite_reason(&e)))?;
        *totals.entry(("member", member_id)).or_insert(0) += won_renewal;
        if unit_id.is_some() {
            *totals.entry(("unit", unit_id)).or_insert(0) += won_renewal;
        }
        *totals.entry(("department", department)).or_insert(0) += won_renewal;
    }

    let mut rows: Vec<WonRenewalRow> = totals
        .into_iter()
        .map(|((scope_type, scope_id), won_renewal)| WonRenewalRow {
            scope_type: scope_type.to_string(),
            scope_id,
            won_renewal,
        })
        .collect();
    rows.sort_by(|a, b| {
        scope_rank(&a.scope_type)
            .cmp(&scope_rank(&b.scope_type))
            .then_with(|| {
                a.scope_id
                    .as_deref()
                    .unwrap_or("")
                    .cmp(b.scope_id.as_deref().unwrap_or(""))
            })
    });
    Ok(rows)
}

// ---------------------------------------------------------------------------
// ファイルを書く
// ---------------------------------------------------------------------------

/// 8 つのファイルを書く（見出し → 行の順。行の区切りは `\n`）。
// 引数の数は書き出すファイルの数で決まっている（RL26 で batches_old.csv を足して 8 個、RL39 で won_renewal.csv を足して 9 個になった）。
#[allow(clippy::too_many_arguments)]
fn write_all(
    out_dir: &Path,
    progress: &[ProgressRow],
    batches: &[BatchRow],
    batches_old: &[BatchOldRow],
    cs_summary: &CsSummary,
    metrics: &[MetricRow],
    calls_source: &[CallsSourceRow],
    meetings_level: &[MeetingsLevelRow],
    won_renewal: &[WonRenewalRow],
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
    write_csv(&out_dir.join(FILE_NAMES[2]), CS_HEADER, &cs_lines)?;

    let metric_lines: Vec<String> = metrics.iter().map(metric_line).collect();
    write_csv(&out_dir.join(FILE_NAMES[3]), METRICS_HEADER, &metric_lines)?;

    let calls_source_lines: Vec<String> = calls_source.iter().map(calls_source_line).collect();
    write_csv(
        &out_dir.join(FILE_NAMES[4]),
        CALLS_SOURCE_HEADER,
        &calls_source_lines,
    )?;

    let meetings_level_lines: Vec<String> =
        meetings_level.iter().map(meetings_level_line).collect();
    write_csv(
        &out_dir.join(FILE_NAMES[5]),
        MEETINGS_LEVEL_HEADER,
        &meetings_level_lines,
    )?;

    let batch_old_lines: Vec<String> = batches_old.iter().map(batch_old_line).collect();
    write_csv(
        &out_dir.join(FILE_NAMES[6]),
        BATCHES_OLD_HEADER,
        &batch_old_lines,
    )?;

    let won_renewal_lines: Vec<String> = won_renewal.iter().map(won_renewal_line).collect();
    write_csv(
        &out_dir.join(FILE_NAMES[7]),
        WON_RENEWAL_HEADER,
        &won_renewal_lines,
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
