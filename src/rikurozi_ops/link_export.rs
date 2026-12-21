//! 録画と取引の結び付けの結果を CSV に書き出す（RL07。管理用だけ）。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL07-recording-deal-linking.md` の「5. 書き出し」
//! 決定: 2026-12-21 オーナー（RL07 を 1 月に入れる。jan-mock-plan §5）。
//!       管理用のフォルダにだけ出す・メンバー用は作らない（RL38 と同じ決定）。
//!       ファイルの形・列・理由の言い方は設計役の案（オーナー未合意）。
//!
//! - 2 つのファイルとも `member_id`・`scope_type` の列を持たないので、`export-views`（RL21）は
//!   `all/`（管理）にだけ置く。メンバー・ユニットのフォルダには入らない。
//! - 件名・参加者名・宛名・文字起こし・取引名は出さない（ID と数だけ。jan-mock-plan §5 の項目 5）。
//! - DB には書かない（読み取り専用の接続で動く）。

use anyhow::{anyhow, bail, Result};
use chrono::{Datelike, NaiveDate};
use rusqlite::{params, Connection};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use super::db::sqlite_reason;
use super::summary_export::{csv_line, parse_month};

/// 書き出した結果（CLI の出力に使う数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkExport {
    /// その月の録画の区切りの数。
    pub segments: usize,
    /// 録画が結び付いた取引の数（`recording_links.csv` の行の数）。
    pub deals: usize,
}

/// 書くファイルの名前。途中で失敗したときに、この 2 つを消す。
pub const FILE_NAMES: [&str; 2] = ["recording_links.csv", "recording_link_reasons.csv"];

/// 表計算で文字化けしないよう、ファイルの先頭に付ける BOM。
const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

const LINKS_HEADER: &str =
    "deal_id,hubspot_deal_id,segments_linked,segments_manual,days,first_date,last_date";
const REASONS_HEADER: &str = "status,reason_code,segments,segments_shared_room,label";

/// 結び付けを流していない区切りの状態・理由コード（`ops_segment_links` に行が無い）。
const STATUS_NOT_RUN: &str = "not_run";
const REASON_NOT_RUN: &str = "not_run";

/// 理由の並びと、シートに出す説明（固定の順。0 件の行も出す）。
const REASONS: [(&str, &str, &str); 20] = [
    ("linked", "company", "件名・参加者の社名で決まった"),
    (
        "linked",
        "company_schedule",
        "同じ社名の取引のうち予定の時刻で決まった",
    ),
    (
        "linked",
        "schedule_recipient",
        "予定の時刻と案内の宛名で決まった",
    ),
    ("linked", "schedule", "予定の時刻で決まった"),
    (
        "linked",
        "same_day_recipient",
        "同じ日の案内と宛名で決まった",
    ),
    ("linked", "manual", "人が決めた"),
    ("pending", "no_invitation", "この部屋の案内が無い"),
    (
        "pending",
        "company_schedule_conflict",
        "社名と予定の時刻が別の取引を指す",
    ),
    (
        "pending",
        "company_multiple",
        "件名・参加者の社名が複数の会社に当たる",
    ),
    (
        "pending",
        "same_company_multiple",
        "同じ社名の取引が複数あり予定でも絞れない",
    ),
    (
        "pending",
        "company_not_in_candidates",
        "社名がこの部屋の案内の取引に無い",
    ),
    (
        "pending",
        "schedule_recipient_conflict",
        "予定の時刻と宛名が別の取引を指す",
    ),
    (
        "pending",
        "schedule_multiple",
        "同じ時刻の案内が複数あり宛名でも絞れない",
    ),
    (
        "pending",
        "no_decisive_clue",
        "同じ部屋の案内はあるが決め手が無い",
    ),
    (
        "pending",
        "same_day_duplicate",
        "同じ日の同じ取引により強い手がかりの録画がある",
    ),
    (
        "pending",
        "company_without_same_day_invitation",
        "社名は当たるがその日の案内が無い",
    ),
    (
        "pending",
        "participants_not_fetched",
        "参加者を取れていない",
    ),
    ("internal_only", "internal_only", "参加者が社内だけ"),
    ("internal_only", "manual_internal", "人が社内だけと決めた"),
    (STATUS_NOT_RUN, REASON_NOT_RUN, "まだ結び付けを流していない"),
];

/// 結び付いた取引 1 行。
#[derive(Debug, Clone, PartialEq, Eq)]
struct DealRow {
    deal_id: i64,
    hubspot_deal_id: String,
    segments_linked: i64,
    segments_manual: i64,
    days: i64,
    first_date: String,
    last_date: String,
}

/// 理由 1 行。
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReasonRow {
    status: String,
    reason_code: String,
    segments: i64,
    segments_shared_room: i64,
    label: String,
}

/// 月 `month`（`YYYY-MM`）に始まった録画の結び付けを、`out_dir` に 2 つの CSV として書き出す。
///
/// - `out_dir` は無いか空のディレクトリ（何かあればエラーで、何も書かない）。
/// - 月は録画の開始の業務日（`start_date`、日本時間）で決める。
/// - `recording_links.csv`: 録画が結び付いた取引ごとの区切りの数（多い順、同じなら deal_id の順）。
/// - `recording_link_reasons.csv`: 状態と理由ごとの区切りの数（固定の順、0 件も出す）。
///   `segments_shared_room` は、その録画の部屋の番号に 2 つ以上の取引の案内がある区切りの数
///   （同じミーティング ID を何社にも案内している部屋）。
pub fn export_links(conn: &Connection, month: &str, out_dir: &Path) -> Result<LinkExport> {
    let first = parse_month(month)?;
    let next = next_month(first)?;
    let from = first.format("%Y-%m-%d").to_string();
    let to = next.format("%Y-%m-%d").to_string();

    check_out_dir(out_dir)?;

    let segments = count_segments(conn, &from, &to)?;
    let deals = read_deal_rows(conn, &from, &to)?;
    let reasons = read_reason_rows(conn, &from, &to)?;

    let created_dir = !out_dir.exists();
    if let Err(e) = write_all(out_dir, &deals, &reasons) {
        for name in FILE_NAMES {
            let _ = fs::remove_file(out_dir.join(name));
        }
        if created_dir {
            let _ = fs::remove_dir(out_dir);
        }
        return Err(e);
    }
    Ok(LinkExport {
        segments,
        deals: deals.len(),
    })
}

/// 翌月の 1 日。
fn next_month(first: NaiveDate) -> Result<NaiveDate> {
    let (y, m) = if first.month() == 12 {
        (first.year() + 1, 1)
    } else {
        (first.year(), first.month() + 1)
    };
    NaiveDate::from_ymd_opt(y, m, 1).ok_or_else(|| anyhow!("月の形が違います"))
}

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

/// 月の区切りの数。
fn count_segments(conn: &Connection, from: &str, to: &str) -> Result<usize> {
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*)
               FROM ops_meeting_segments s
               JOIN ops_meeting_recordings r ON r.recording_id = s.recording_id
              WHERE r.start_date >= ?1 AND r.start_date < ?2",
            params![from, to],
            |row| row.get(0),
        )
        .map_err(|e| anyhow!("録画を数えられません（{}）", sqlite_reason(&e)))?;
    Ok(usize::try_from(n).unwrap_or(0))
}

/// 結び付いた取引ごとの数。
fn read_deal_rows(conn: &Connection, from: &str, to: &str) -> Result<Vec<DealRow>> {
    let mut stmt = conn
        .prepare(
            "SELECT l.deal_id, COALESCE(d.hubspot_deal_id, ''),
                    COUNT(*),
                    SUM(CASE WHEN l.method = 'manual' THEN 1 ELSE 0 END),
                    COUNT(DISTINCT r.start_date),
                    MIN(r.start_date), MAX(r.start_date)
               FROM ops_segment_links l
               JOIN ops_meeting_segments s ON s.segment_id = l.segment_id
               JOIN ops_meeting_recordings r ON r.recording_id = s.recording_id
               JOIN ops_deals d ON d.deal_id = l.deal_id
              WHERE l.status = 'linked' AND r.start_date >= ?1 AND r.start_date < ?2
              GROUP BY l.deal_id
              ORDER BY COUNT(*) DESC, l.deal_id",
        )
        .map_err(|e| anyhow!("結び付けを読めません（{}）", sqlite_reason(&e)))?;
    let rows = stmt
        .query_map(params![from, to], |row| {
            Ok(DealRow {
                deal_id: row.get(0)?,
                hubspot_deal_id: row.get(1)?,
                segments_linked: row.get(2)?,
                segments_manual: row.get(3)?,
                days: row.get(4)?,
                first_date: row.get(5)?,
                last_date: row.get(6)?,
            })
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(|e| anyhow!("結び付けを読めません（{}）", sqlite_reason(&e)))?;
    Ok(rows)
}

/// 状態と理由ごとの数（固定の順。表に無い理由が DB にあれば後ろに名前の順で足す）。
fn read_reason_rows(conn: &Connection, from: &str, to: &str) -> Result<Vec<ReasonRow>> {
    let mut stmt = conn
        .prepare(
            "WITH shared AS (
               SELECT zoom_meeting_id FROM ops_meeting_invitations
                GROUP BY zoom_meeting_id HAVING COUNT(DISTINCT deal_id) >= 2
             )
             SELECT COALESCE(l.status, ?3), COALESCE(l.reason_code, ?4),
                    COUNT(*),
                    SUM(CASE WHEN r.zoom_meeting_id IN (SELECT zoom_meeting_id FROM shared) THEN 1 ELSE 0 END)
               FROM ops_meeting_segments s
               JOIN ops_meeting_recordings r ON r.recording_id = s.recording_id
               LEFT JOIN ops_segment_links l ON l.segment_id = s.segment_id
              WHERE r.start_date >= ?1 AND r.start_date < ?2
              GROUP BY 1, 2",
        )
        .map_err(|e| anyhow!("結び付けの理由を読めません（{}）", sqlite_reason(&e)))?;
    let counted = stmt
        .query_map(params![from, to, STATUS_NOT_RUN, REASON_NOT_RUN], |row| {
            Ok((
                (row.get::<_, String>(0)?, row.get::<_, String>(1)?),
                (row.get::<_, i64>(2)?, row.get::<_, i64>(3)?),
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<BTreeMap<_, _>>>())
        .map_err(|e| anyhow!("結び付けの理由を読めません（{}）", sqlite_reason(&e)))?;
    Ok(build_reason_rows(&counted))
}

/// 数えた結果を固定の順の行にする（純粋な計算）。
fn build_reason_rows(counted: &BTreeMap<(String, String), (i64, i64)>) -> Vec<ReasonRow> {
    let mut rows: Vec<ReasonRow> = REASONS
        .iter()
        .map(|(status, reason, label)| {
            let (segments, shared) = counted
                .get(&(status.to_string(), reason.to_string()))
                .copied()
                .unwrap_or((0, 0));
            ReasonRow {
                status: status.to_string(),
                reason_code: reason.to_string(),
                segments,
                segments_shared_room: shared,
                label: label.to_string(),
            }
        })
        .collect();
    for ((status, reason), (segments, shared)) in counted {
        let known = REASONS.iter().any(|(s, r, _)| s == status && r == reason);
        if !known {
            rows.push(ReasonRow {
                status: status.clone(),
                reason_code: reason.clone(),
                segments: *segments,
                segments_shared_room: *shared,
                label: String::new(),
            });
        }
    }
    rows
}

/// 2 つのファイルを書く。
fn write_all(out_dir: &Path, deals: &[DealRow], reasons: &[ReasonRow]) -> Result<()> {
    fs::create_dir_all(out_dir).map_err(|_| anyhow!("出力先を作成できません"))?;
    let deal_lines: Vec<String> = deals
        .iter()
        .map(|d| {
            csv_line(&[
                &d.deal_id.to_string(),
                &d.hubspot_deal_id,
                &d.segments_linked.to_string(),
                &d.segments_manual.to_string(),
                &d.days.to_string(),
                &d.first_date,
                &d.last_date,
            ])
        })
        .collect();
    write_csv(&out_dir.join(FILE_NAMES[0]), LINKS_HEADER, &deal_lines)?;
    let reason_lines: Vec<String> = reasons
        .iter()
        .map(|r| {
            csv_line(&[
                &r.status,
                &r.reason_code,
                &r.segments.to_string(),
                &r.segments_shared_room.to_string(),
                &r.label,
            ])
        })
        .collect();
    write_csv(&out_dir.join(FILE_NAMES[1]), REASONS_HEADER, &reason_lines)?;
    Ok(())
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
