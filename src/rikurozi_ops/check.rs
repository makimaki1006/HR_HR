//! 取り込んだデータの点検（欠けと食い違いの件数と一覧）。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL13-data-check.md`
//! 決定: `docs/architecture/rikurozi-ops-jan-mock-plan.md` §3・§5（2026-12-18 オーナー: おすすめどおり）
//!
//! 目的: 1 月のモック版で数を見せる前に、本物のデータの欠け（担当の分からない発信・出来事、
//! 定義の消えたステージ、HubSpot と Zoom の件数のずれ、取り込めなかった行）を数えて、
//! 人が直す所を一覧にする。数を直すのはこのモジュールではしない（判断は人がする）。
//! 欠けがあってもエラーにせず、件数として出す。
//!
//! 構成:
//! - 純粋な計算（業務日の形・印の判定・行の並び）: DB を使わない。単体テストで確かめる。
//! - DB からは読むだけ（書き込まない）。
//! - 出力は、全部の検査と計算が終わってから書く（途中で失敗したら `out_dir` に何も書かない）。
//!
//! エラーに、入力の本文や個人情報は出さない（理由だけ）。

use anyhow::{anyhow, bail, Result};
use chrono::{Duration, NaiveDate};
use rusqlite::{params, Connection};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use super::db;
use super::derive;

/// ステージの一覧の見出し（`data-request.md` 3.2）。
const STAGES_HEADER: [&str; 3] = ["pipeline", "stage", "label"];

/// 出力するファイル名。
const SUMMARY_FILE: &str = "summary.csv";
const MEMBER_DAY_CALLS_FILE: &str = "member_day_calls.csv";
const UNMAPPED_IDS_FILE: &str = "unmapped_ids.csv";
const UNKNOWN_STAGES_FILE: &str = "unknown_stages.csv";
const BULK_CONTACT_MINUTES_FILE: &str = "bulk_contact_minutes.csv";
const SKIPPED_BATCHES_FILE: &str = "skipped_batches.csv";

/// 点検の条件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckOptions {
    /// 期間の始め（日本時間の業務日 `YYYY-MM-DD`。含む）。
    pub from: String,
    /// 期間の終わり（日本時間の業務日 `YYYY-MM-DD`。含む）。
    pub to: String,
    /// 印を付ける境目（1 以上）。
    pub min_calls: i64,
    /// ステージの一覧（見出し `pipeline,stage,label`）。無ければ定義の消えたステージは調べない。
    pub stages_file: Option<PathBuf>,
}

/// 点検の結果（`summary.csv` と同じ項目）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckSummary {
    pub from: String,
    pub to: String,
    /// Zoom Phone の外向きの発信の数。
    pub zoom_calls: i64,
    /// そのうち、担当が分からない（`member_id` が NULL）数。
    pub zoom_calls_unmapped: i64,
    /// そのうち、`call_result = 'connected'`（営業KPI の架電数と同じ定義）の数。
    pub zoom_connected: i64,
    /// `zoom_connected` のうち、担当が分からない数。
    pub zoom_connected_unmapped: i64,
    /// HubSpot の外向きの通話の数。
    pub hubspot_calls: i64,
    /// そのうち、担当が分からない数。
    pub hubspot_calls_unmapped: i64,
    /// 出来事の数（どの版・どのキーも）。
    pub events: i64,
    /// そのうち、担当が分からない数。
    pub events_unmapped: i64,
    /// そのうち、商談（`meeting_held`）の数。
    pub meeting_held: i64,
    /// `meeting_held` のうち、商談の区分（`decision_level`）が分からない数。
    pub meeting_held_unknown_level: i64,
    /// ステージの履歴の行の数。
    pub stage_rows: i64,
    /// そのうち、ステージの一覧に無い (pipeline, stage) の行の数。一覧が無いときは `None`。
    pub unknown_stage_rows: Option<i64>,
    /// その (pipeline, stage) の種類の数。一覧が無いときは `None`。
    pub unknown_stages: Option<i64>,
    /// `member_day_calls.csv` の行の数。
    pub member_days: i64,
    /// そのうち、印（`flag`）が付いた行の数。
    pub member_days_flagged: i64,
    /// `unmapped_ids.csv` の行の数。
    pub unmapped_ids: i64,
    /// そのうち、除外の表（`ops_identity_exclusions`）にある行の数。
    pub unmapped_ids_excluded: i64,
    /// 取り込めなかった行の数（`ops_raw_records` の `status = 'rejected'`。期間に関係なく全部）。
    pub raw_rejected: i64,
    /// 参照待ちの版の数（`ops_raw_pending` の行。全部）。
    pub raw_pending: i64,
    /// 期間の各日のうち、暦（`ops_calendar_days`）に行が無い日の数。
    pub calendar_days_missing: i64,
    /// 期間の中の業務日（日本時間）に当たる、一斉の更新として外れる `bpo_51` の記録の数（RL18）。
    pub bulk_contact_marks: i64,
    /// `ops_list_batch_skips` の行のうち `day` が期間の中のものの数（RL18）。
    pub list_batch_skips: i64,
}

impl CheckSummary {
    /// `summary.csv` の行（見出しの次の行から。`item`・`value` の順。値が無い項目は空）。
    pub fn items(&self) -> Vec<(&'static str, String)> {
        vec![
            ("from", self.from.clone()),
            ("to", self.to.clone()),
            ("zoom_calls", self.zoom_calls.to_string()),
            ("zoom_calls_unmapped", self.zoom_calls_unmapped.to_string()),
            ("zoom_connected", self.zoom_connected.to_string()),
            (
                "zoom_connected_unmapped",
                self.zoom_connected_unmapped.to_string(),
            ),
            ("hubspot_calls", self.hubspot_calls.to_string()),
            (
                "hubspot_calls_unmapped",
                self.hubspot_calls_unmapped.to_string(),
            ),
            ("events", self.events.to_string()),
            ("events_unmapped", self.events_unmapped.to_string()),
            ("meeting_held", self.meeting_held.to_string()),
            (
                "meeting_held_unknown_level",
                self.meeting_held_unknown_level.to_string(),
            ),
            ("stage_rows", self.stage_rows.to_string()),
            (
                "unknown_stage_rows",
                optional_number(self.unknown_stage_rows),
            ),
            ("unknown_stages", optional_number(self.unknown_stages)),
            ("member_days", self.member_days.to_string()),
            ("member_days_flagged", self.member_days_flagged.to_string()),
            ("unmapped_ids", self.unmapped_ids.to_string()),
            (
                "unmapped_ids_excluded",
                self.unmapped_ids_excluded.to_string(),
            ),
            ("raw_rejected", self.raw_rejected.to_string()),
            ("raw_pending", self.raw_pending.to_string()),
            (
                "calendar_days_missing",
                self.calendar_days_missing.to_string(),
            ),
            ("bulk_contact_marks", self.bulk_contact_marks.to_string()),
            ("list_batch_skips", self.list_batch_skips.to_string()),
        ]
    }

    /// CLI の出力（`summary.csv` の 1 行ずつを `item=value` にしたもの）。
    ///
    /// 質問: 仕様書は「`summary.csv` の中身（`item=value` を 1 行ずつ）をそのまま出す」と書き、
    /// CLI の期待値は「出力の 4 行目が `zoom_calls=34`」です。見出しの行を `item=value` として
    /// 1 行目に出すと両方がそのまま通るので、そうしました（見出しを出さないと 3 行目になります）。
    /// 見出しを出さない読みが正なら、`to_lines` の最初の 1 行を削るだけで直せます。
    pub fn to_lines(&self) -> Vec<String> {
        let mut lines = Vec::with_capacity(self.items().len() + 1);
        lines.push("item=value".to_string());
        for (item, value) in self.items() {
            lines.push(format!("{item}={value}"));
        }
        lines
    }
}

// ---------------------------------------------------------------------------
// 公開する関数
// ---------------------------------------------------------------------------

/// 期間の中のデータを点検して、`out_dir` に CSV を書く。
///
/// - `from`・`to` は日本時間の業務日 `YYYY-MM-DD`（両端を含む）。`from > to` はエラー。
/// - `min_calls` は 1 以上。
/// - `out_dir` は無いか空のディレクトリ。ファイルがあればエラーで、何も書かない。
/// - DB には書き込まない（読むだけ）。
pub fn run_check(conn: &Connection, opts: &CheckOptions, out_dir: &Path) -> Result<CheckSummary> {
    // 1. 検査（ここでも `out_dir` には何も書かない）。
    let from = parse_business_date(&opts.from)?;
    let to = parse_business_date(&opts.to)?;
    if from > to {
        bail!("期間の始めが終わりより後です（--from は --to 以前にしてください）");
    }
    if opts.min_calls < 1 {
        bail!("min_calls は 1 以上にしてください");
    }
    check_out_dir(out_dir)?;
    let known_stages = match &opts.stages_file {
        Some(path) => Some(read_stages(path)?),
        None => None,
    };

    // 2. 読むだけ。
    let zoom = load_call_counts(conn, "zoom_phone", &opts.from, &opts.to)?;
    let hubspot = load_call_counts(conn, "hubspot", &opts.from, &opts.to)?;
    let events = load_event_counts(conn, &opts.from, &opts.to)?;
    let stage_groups = load_stage_groups(conn, &opts.from, &opts.to)?;
    let member_days = load_member_days(conn, &opts.from, &opts.to, opts.min_calls)?;
    let unmapped_ids = load_unmapped_ids(conn, &opts.from, &opts.to)?;
    let raw_rejected = count(
        conn,
        "SELECT COUNT(*) FROM ops_raw_records WHERE status = 'rejected'",
    )?;
    let raw_pending = count(conn, "SELECT COUNT(*) FROM ops_raw_pending")?;
    let calendar_days_missing = count_missing_calendar_days(conn, from, to)?;
    let bulk_minutes = load_bulk_contact_minutes(conn, &opts.from, &opts.to)?;
    let skipped_batches = load_skipped_batches(conn, &opts.from, &opts.to)?;

    let stage_rows: i64 = stage_groups.iter().map(|group| group.rows).sum();
    let unknown: Vec<&StageGroup> = stage_groups
        .iter()
        .filter(|group| match &known_stages {
            Some(known) => !known.contains(&(group.pipeline.clone(), group.stage.clone())),
            None => false,
        })
        .collect();
    let (unknown_stage_rows, unknown_stages) = match &known_stages {
        Some(_) => (
            Some(unknown.iter().map(|group| group.rows).sum()),
            Some(unknown.len() as i64),
        ),
        None => (None, None),
    };

    let summary = CheckSummary {
        from: opts.from.clone(),
        to: opts.to.clone(),
        zoom_calls: zoom.calls,
        zoom_calls_unmapped: zoom.unmapped,
        zoom_connected: zoom.connected,
        zoom_connected_unmapped: zoom.connected_unmapped,
        hubspot_calls: hubspot.calls,
        hubspot_calls_unmapped: hubspot.unmapped,
        events: events.events,
        events_unmapped: events.unmapped,
        meeting_held: events.meeting_held,
        meeting_held_unknown_level: events.meeting_held_unknown_level,
        stage_rows,
        unknown_stage_rows,
        unknown_stages,
        member_days: member_days.len() as i64,
        member_days_flagged: member_days
            .iter()
            .filter(|row| !row.flag.is_empty())
            .count() as i64,
        unmapped_ids: unmapped_ids.len() as i64,
        unmapped_ids_excluded: unmapped_ids.iter().filter(|row| row.excluded).count() as i64,
        raw_rejected,
        raw_pending,
        calendar_days_missing,
        bulk_contact_marks: bulk_minutes.iter().map(|minute| minute.marks).sum(),
        list_batch_skips: skipped_batches.len() as i64,
    };

    // 3. 出力（全部の計算が終わってから書く）。
    let outputs = Outputs {
        summary: summary_csv(&summary),
        member_day_calls: member_day_calls_csv(&member_days),
        unmapped_ids: unmapped_ids_csv(&unmapped_ids),
        unknown_stages: known_stages.as_ref().map(|_| unknown_stages_csv(&unknown)),
        bulk_contact_minutes: bulk_contact_minutes_csv(&bulk_minutes),
        skipped_batches: skipped_batches_csv(&skipped_batches),
    };
    write_outputs(out_dir, &outputs)?;

    Ok(summary)
}

// ---------------------------------------------------------------------------
// 純粋な計算（DB を使わない）
// ---------------------------------------------------------------------------

/// 業務日 `YYYY-MM-DD` の形と値。形が違えばエラー（エラーに本文は出さない）。
fn parse_business_date(text: &str) -> Result<NaiveDate> {
    let bytes = text.as_bytes();
    let shape = bytes.len() == 10
        && [0, 1, 2, 3, 5, 6, 8, 9]
            .iter()
            .all(|&i| bytes[i].is_ascii_digit())
        && bytes[4] == b'-'
        && bytes[7] == b'-';
    if !shape {
        return Err(anyhow!(
            "業務日の形が違います（YYYY-MM-DD で指定してください）"
        ));
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .map_err(|_| anyhow!("業務日の形が違います（YYYY-MM-DD で指定してください）"))
}

/// `member_day_calls.csv` の印。最初に当たるものを返す（当たらなければ空）。
///
/// - `unmapped`: 担当が分からない。
/// - `hubspot_missing`: Zoom の発信が `min_calls` 以上なのに、HubSpot の通話が 0。
/// - `zoom_missing`: HubSpot の通話が `min_calls` 以上なのに、Zoom の発信が 0。
/// - `hubspot_low`: Zoom の発信が `min_calls` 以上で、HubSpot が 9 割未満。
/// - `hubspot_high`: Zoom の発信が `min_calls` 以上で、HubSpot が 1.1 倍より多い。
///
/// 境目は人が見て変える前提で、コードには書かない（引数の `min_calls` だけ）。
///
/// RL22 の `calls_check_export` が同じ印を使う（RL22 で `pub(crate)` にした。中身は変えていない）。
pub(crate) fn flag_of(
    member_id: Option<&str>,
    zoom_calls: i64,
    hubspot_calls: i64,
    min_calls: i64,
) -> &'static str {
    if member_id.is_none() {
        return "unmapped";
    }
    if zoom_calls >= min_calls && hubspot_calls == 0 {
        return "hubspot_missing";
    }
    if hubspot_calls >= min_calls && zoom_calls == 0 {
        return "zoom_missing";
    }
    if zoom_calls >= min_calls && hubspot_calls * 10 < zoom_calls * 9 {
        return "hubspot_low";
    }
    if zoom_calls >= min_calls && hubspot_calls * 10 > zoom_calls * 11 {
        return "hubspot_high";
    }
    ""
}

/// 値が無い項目は空。
fn optional_number(value: Option<i64>) -> String {
    value.map(|n| n.to_string()).unwrap_or_default()
}

/// ステージの一覧（`pipeline,stage,label`）を読む。`label` は読まない。
///
/// - 文字コードは UTF-8。先頭の BOM は外す。
/// - 見出しが `pipeline,stage,label` でなければエラー。
/// - 欄の数が違う行・空の ID はエラー（黙って落とさない）。
fn read_stages(path: &Path) -> Result<HashSet<(String, String)>> {
    let bytes = std::fs::read(path).map_err(|_| anyhow!("ステージの一覧を読めません"))?;
    let text =
        String::from_utf8(bytes).map_err(|_| anyhow!("ステージの一覧が UTF-8 ではありません"))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text.as_str());

    let mut reader = csv::ReaderBuilder::new()
        .has_headers(true)
        .flexible(true)
        .from_reader(text.as_bytes());

    let headers = reader
        .headers()
        .map_err(|_| anyhow!("ステージの一覧の見出しが読めません"))?;
    let actual: Vec<&str> = headers.iter().map(str::trim).collect();
    if actual.as_slice() != STAGES_HEADER {
        bail!("ステージの一覧の見出しが違います（pipeline,stage,label の順で指定してください）");
    }

    let mut stages = HashSet::new();
    let mut record = csv::StringRecord::new();
    loop {
        match reader.read_record(&mut record) {
            Ok(false) => break,
            Ok(true) => {
                // 空行（空白だけの行）は読み飛ばす。
                if record.len() <= 1 && record.iter().all(|cell| cell.trim().is_empty()) {
                    continue;
                }
                if record.len() != STAGES_HEADER.len() {
                    bail!("ステージの一覧の行の欄数が違います");
                }
                let pipeline = record[0].trim();
                let stage = record[1].trim();
                if pipeline.is_empty() || stage.is_empty() {
                    bail!("ステージの一覧に空のパイプライン ID・ステージ ID があります");
                }
                stages.insert((pipeline.to_string(), stage.to_string()));
            }
            Err(_) => bail!("ステージの一覧の行を読めません"),
        }
    }
    Ok(stages)
}

/// `out_dir` が無いか、空のディレクトリであることを確かめる（何も書かない）。
fn check_out_dir(out_dir: &Path) -> Result<()> {
    let meta = match std::fs::metadata(out_dir) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => bail!("出力先を確認できません"),
    };
    if !meta.is_dir() {
        bail!("出力先がディレクトリではありません");
    }
    let mut entries = std::fs::read_dir(out_dir).map_err(|_| anyhow!("出力先を読めません"))?;
    if entries.next().is_some() {
        bail!("出力先が空ではありません（すでにあるファイルは上書きしません）");
    }
    Ok(())
}

/// CSV の本文（UTF-8・見出しあり・カンマ区切り・改行は LF）。
fn to_csv(header: &[&str], rows: &[Vec<String>]) -> Vec<u8> {
    let mut buffer: Vec<u8> = Vec::new();
    {
        let mut writer = csv::WriterBuilder::new()
            .terminator(csv::Terminator::Any(b'\n'))
            .from_writer(&mut buffer);
        // 書き込みの失敗はメモリ不足のときだけなので、呼び出し側で気にしない。
        let _ = writer.write_record(header);
        for row in rows {
            let _ = writer.write_record(row);
        }
        let _ = writer.flush();
    }
    buffer
}

fn summary_csv(summary: &CheckSummary) -> Vec<u8> {
    let rows: Vec<Vec<String>> = summary
        .items()
        .into_iter()
        .map(|(item, value)| vec![item.to_string(), value])
        .collect();
    to_csv(&["item", "value"], &rows)
}

fn member_day_calls_csv(rows: &[MemberDay]) -> Vec<u8> {
    let records: Vec<Vec<String>> = rows
        .iter()
        .map(|row| {
            vec![
                row.day.clone(),
                row.member_id.clone().unwrap_or_default(),
                row.zoom_calls.to_string(),
                row.hubspot_calls.to_string(),
                row.matched.to_string(),
                row.zoom_only.to_string(),
                row.hubspot_only.to_string(),
                row.flag.to_string(),
            ]
        })
        .collect();
    to_csv(
        &[
            "day",
            "member_id",
            "zoom_calls",
            "hubspot_calls",
            "matched",
            "zoom_only",
            "hubspot_only",
            "flag",
        ],
        &records,
    )
}

fn unmapped_ids_csv(rows: &[UnmappedId]) -> Vec<u8> {
    let records: Vec<Vec<String>> = rows
        .iter()
        .map(|row| {
            vec![
                row.source.clone(),
                row.external_id.clone().unwrap_or_default(),
                row.where_.to_string(),
                row.rows.to_string(),
                i32::from(row.excluded).to_string(),
            ]
        })
        .collect();
    to_csv(
        &["source", "external_id", "where", "rows", "excluded"],
        &records,
    )
}

fn unknown_stages_csv(rows: &[&StageGroup]) -> Vec<u8> {
    let records: Vec<Vec<String>> = rows
        .iter()
        .map(|row| {
            vec![
                row.pipeline.clone(),
                row.stage.clone(),
                row.rows.to_string(),
                row.first_entered_date.clone(),
                row.last_entered_date.clone(),
            ]
        })
        .collect();
    to_csv(
        &[
            "pipeline",
            "stage",
            "rows",
            "first_entered_date",
            "last_entered_date",
        ],
        &records,
    )
}

fn bulk_contact_minutes_csv(rows: &[BulkMinute]) -> Vec<u8> {
    let records: Vec<Vec<String>> = rows
        .iter()
        .map(|row| vec![row.minute_utc.clone(), row.marks.to_string()])
        .collect();
    to_csv(&["minute_utc", "marks"], &records)
}

fn skipped_batches_csv(rows: &[SkippedBatch]) -> Vec<u8> {
    let records: Vec<Vec<String>> = rows
        .iter()
        .map(|row| {
            vec![
                row.day.clone(),
                row.member_id.clone(),
                row.list_key.clone(),
                row.deals.to_string(),
                row.reason.clone(),
            ]
        })
        .collect();
    to_csv(
        &["day", "member_id", "list_key", "deals", "reason"],
        &records,
    )
}

// ---------------------------------------------------------------------------
// DB からの読み込み（読むだけ）
// ---------------------------------------------------------------------------

/// `member_day_calls.csv` の 1 行。
#[derive(Debug, Clone, PartialEq, Eq)]
struct MemberDay {
    day: String,
    member_id: Option<String>,
    zoom_calls: i64,
    hubspot_calls: i64,
    matched: i64,
    zoom_only: i64,
    hubspot_only: i64,
    flag: &'static str,
}

/// `unmapped_ids.csv` の 1 行。
#[derive(Debug, Clone, PartialEq, Eq)]
struct UnmappedId {
    source: String,
    external_id: Option<String>,
    where_: &'static str,
    rows: i64,
    excluded: bool,
}

/// ステージの履歴を (pipeline, stage) ごとにまとめたもの。
#[derive(Debug, Clone, PartialEq, Eq)]
struct StageGroup {
    pipeline: String,
    stage: String,
    rows: i64,
    first_entered_date: String,
    last_entered_date: String,
}

/// `bulk_contact_minutes.csv` の 1 行（RL18）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct BulkMinute {
    /// 一斉の更新とみなした 1 分（UTC の `YYYY-MM-DDTHH:MM`）。
    minute_utc: String,
    /// その 1 分のうち、期間の中の業務日に当たる記録の数。
    marks: i64,
}

/// `skipped_batches.csv` の 1 行（RL18）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct SkippedBatch {
    day: String,
    member_id: String,
    list_key: String,
    deals: i64,
    reason: String,
}

/// 外向きの通話の件数（`source` ごと）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct CallCounts {
    calls: i64,
    unmapped: i64,
    connected: i64,
    connected_unmapped: i64,
}

/// 出来事の件数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct EventCounts {
    events: i64,
    unmapped: i64,
    meeting_held: i64,
    meeting_held_unknown_level: i64,
}

/// rusqlite のエラーを定型の理由にする（SQL の本文やパスは出さない）。
fn db_error(e: rusqlite::Error) -> anyhow::Error {
    anyhow!("DB を読めません（{}）", db::sqlite_reason(&e))
}

fn count(conn: &Connection, sql: &str) -> Result<i64> {
    conn.query_row(sql, [], |row| row.get(0)).map_err(db_error)
}

/// 期間の中の外向きの通話の件数。
fn load_call_counts(conn: &Connection, source: &str, from: &str, to: &str) -> Result<CallCounts> {
    conn.query_row(
        "SELECT COUNT(*),
                COALESCE(SUM(CASE WHEN member_id IS NULL THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN call_result = 'connected' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN call_result = 'connected' AND member_id IS NULL THEN 1 ELSE 0 END), 0)
           FROM ops_activities
          WHERE source = ?1
            AND activity_type = 'call'
            AND direction = 'outbound'
            AND occurred_date >= ?2
            AND occurred_date <= ?3",
        params![source, from, to],
        |row| {
            Ok(CallCounts {
                calls: row.get(0)?,
                unmapped: row.get(1)?,
                connected: row.get(2)?,
                connected_unmapped: row.get(3)?,
            })
        },
    )
    .map_err(db_error)
}

/// 期間の中の出来事の件数（どの版・どのキーも）。
fn load_event_counts(conn: &Connection, from: &str, to: &str) -> Result<EventCounts> {
    conn.query_row(
        "SELECT COUNT(*),
                COALESCE(SUM(CASE WHEN member_id IS NULL THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN event_type = 'meeting_held' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN event_type = 'meeting_held' AND decision_level IS NULL THEN 1 ELSE 0 END), 0)
           FROM ops_funnel_events
          WHERE occurred_date >= ?1
            AND occurred_date <= ?2",
        params![from, to],
        |row| {
            Ok(EventCounts {
                events: row.get(0)?,
                unmapped: row.get(1)?,
                meeting_held: row.get(2)?,
                meeting_held_unknown_level: row.get(3)?,
            })
        },
    )
    .map_err(db_error)
}

/// 期間の中のステージの履歴を (pipeline, stage) ごとにまとめる。並びは `pipeline`、`stage`。
fn load_stage_groups(conn: &Connection, from: &str, to: &str) -> Result<Vec<StageGroup>> {
    let mut stmt = conn
        .prepare(
            "SELECT pipeline, stage, COUNT(*), MIN(entered_date), MAX(entered_date)
               FROM ops_deal_stage_history
              WHERE entered_date >= ?1
                AND entered_date <= ?2
              GROUP BY pipeline, stage",
        )
        .map_err(db_error)?;
    let rows = stmt
        .query_map(params![from, to], |row| {
            Ok(StageGroup {
                pipeline: row.get(0)?,
                stage: row.get(1)?,
                rows: row.get(2)?,
                first_entered_date: row.get(3)?,
                last_entered_date: row.get(4)?,
            })
        })
        .map_err(db_error)?;

    let mut groups = Vec::new();
    for row in rows {
        groups.push(row.map_err(db_error)?);
    }
    groups
        .sort_by(|left, right| (&left.pipeline, &left.stage).cmp(&(&right.pipeline, &right.stage)));
    Ok(groups)
}

/// 期間の中の `ops_v_call_reconciliation` の行。並びは `day`、`member_id`（NULL を先に）。
fn load_member_days(
    conn: &Connection,
    from: &str,
    to: &str,
    min_calls: i64,
) -> Result<Vec<MemberDay>> {
    let mut stmt = conn
        .prepare(
            "SELECT day, member_id, zoom_calls, hubspot_calls, matched, zoom_only, hubspot_only
               FROM ops_v_call_reconciliation
              WHERE day >= ?1
                AND day <= ?2",
        )
        .map_err(db_error)?;
    let rows = stmt
        .query_map(params![from, to], |row| {
            let member_id: Option<String> = row.get(1)?;
            let zoom_calls: i64 = row.get(2)?;
            let hubspot_calls: i64 = row.get(3)?;
            Ok(MemberDay {
                day: row.get(0)?,
                flag: flag_of(member_id.as_deref(), zoom_calls, hubspot_calls, min_calls),
                member_id,
                zoom_calls,
                hubspot_calls,
                matched: row.get(4)?,
                zoom_only: row.get(5)?,
                hubspot_only: row.get(6)?,
            })
        })
        .map_err(db_error)?;

    let mut days = Vec::new();
    for row in rows {
        days.push(row.map_err(db_error)?);
    }
    days.sort_by(|left, right| {
        left.day
            .cmp(&right.day)
            .then_with(|| match (&left.member_id, &right.member_id) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, Some(_)) => std::cmp::Ordering::Less,
                (Some(_), None) => std::cmp::Ordering::Greater,
                (Some(left), Some(right)) => left.cmp(right),
            })
    });
    Ok(days)
}

/// 担当の分からない ID。並びは `source`、`external_id`（NULL を先に）、`where`。
fn load_unmapped_ids(conn: &Connection, from: &str, to: &str) -> Result<Vec<UnmappedId>> {
    // (source, external_id, where) → 行数。並びはキーの順（NULL が先）。
    let mut counted: BTreeMap<(String, Option<String>, &'static str), i64> = BTreeMap::new();

    // 期間の中の外向きの発信のうち、担当が分からないもの。
    // external_id は取り込み元の行（raw_id）の `$.data.user_id`（Zoom）・`$.data.owner_id`（HubSpot）。
    // 値が空文字のものも「値が無い」として NULL にまとめる（CSV では同じ空の欄で、
    // 同じ行が 2 つに分かれて見えるため）。
    {
        let mut stmt = conn
            .prepare(
                "SELECT CASE WHEN a.source = 'zoom_phone' THEN 'zoom_phone_user' ELSE 'hubspot_owner' END,
                        NULLIF(CAST(CASE WHEN a.source = 'zoom_phone'
                                         THEN json_extract(r.payload_json, '$.data.user_id')
                                         ELSE json_extract(r.payload_json, '$.data.owner_id') END AS TEXT), '')
                   FROM ops_activities a
                   LEFT JOIN ops_raw_records r ON r.raw_id = a.raw_id
                  WHERE a.activity_type = 'call'
                    AND a.direction = 'outbound'
                    AND a.member_id IS NULL
                    AND a.source IN ('zoom_phone', 'hubspot')
                    AND a.occurred_date >= ?1
                    AND a.occurred_date <= ?2",
            )
            .map_err(db_error)?;
        let rows = stmt
            .query_map(params![from, to], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            })
            .map_err(db_error)?;
        for row in rows {
            let (source, external_id) = row.map_err(db_error)?;
            *counted
                .entry((source, external_id, "activity"))
                .or_insert(0) += 1;
        }
    }

    // 取引の役割のうち、担当が分からないもの（期間に関係なく全部）。
    {
        let mut stmt = conn
            .prepare(
                "SELECT external_owner_id
                   FROM ops_deal_roles
                  WHERE member_id IS NULL
                    AND external_owner_id IS NOT NULL",
            )
            .map_err(db_error)?;
        let rows = stmt
            .query_map(params![], |row| row.get::<_, String>(0))
            .map_err(db_error)?;
        for row in rows {
            let external_id = row.map_err(db_error)?;
            *counted
                .entry(("hubspot_owner".to_string(), Some(external_id), "deal_role"))
                .or_insert(0) += 1;
        }
    }

    let mut out = Vec::with_capacity(counted.len());
    for ((source, external_id, where_), rows) in counted {
        let excluded = match &external_id {
            Some(external_id) => is_excluded(conn, &source, external_id)?,
            // 取り込み元の行が無く ID が分からないものは、除外の表と突き合わせられない。
            None => false,
        };
        out.push(UnmappedId {
            source,
            external_id,
            where_,
            rows,
            excluded,
        });
    }
    Ok(out)
}

/// (source, external_id) が RL10 の `ops_identity_exclusions` にあるか。
fn is_excluded(conn: &Connection, source: &str, external_id: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS (
           SELECT 1 FROM ops_identity_exclusions WHERE source = ?1 AND external_id = ?2
         )",
        params![source, external_id],
        |row| row.get(0),
    )
    .map_err(db_error)
}

/// 一斉の更新として外れる `bpo_51` の記録を、1 分ごとに数える（RL18）。
///
/// - 外すかどうかの判定は、期間に関係なく 1 分の記録の件数で行う（`derive-events` と同じ）。
///   期間の中かどうかで絞るのは数の側（業務日が期間の中の記録だけを数える）。
/// - 設定 `funnel.bulk_contact_min_per_minute` が無い・0 以上の整数でないときはエラー
///   （黙って 0 件にしない）。`0` なら外さないので 0 行。
fn load_bulk_contact_minutes(conn: &Connection, from: &str, to: &str) -> Result<Vec<BulkMinute>> {
    let min = derive::bulk_contact_min_per_minute_setting(conn)?;
    if min <= 0 {
        return Ok(Vec::new());
    }

    let mut stmt = conn
        .prepare(
            "SELECT substr(changed_at, 1, 16) AS minute_utc, COUNT(*)
               FROM ops_deal_property_history
              WHERE name = 'bpo_51' AND value = 'true'
                AND substr(changed_at, 1, 16) IN (
                  SELECT substr(changed_at, 1, 16)
                    FROM ops_deal_property_history
                   WHERE name = 'bpo_51' AND value = 'true'
                   GROUP BY substr(changed_at, 1, 16)
                  HAVING COUNT(*) >= ?1
                )
                AND date(changed_at, '+9 hours') >= ?2
                AND date(changed_at, '+9 hours') <= ?3
              GROUP BY minute_utc
              ORDER BY minute_utc",
        )
        .map_err(db_error)?;
    let rows = stmt
        .query_map(params![min, from, to], |row| {
            Ok(BulkMinute {
                minute_utc: row.get(0)?,
                marks: row.get(1)?,
            })
        })
        .map_err(db_error)?;

    let mut minutes = Vec::new();
    for row in rows {
        minutes.push(row.map_err(db_error)?);
    }
    Ok(minutes)
}

/// 期間の中の `ops_list_batch_skips` の行（`day`・`member_id`・`list_key` の順）。
fn load_skipped_batches(conn: &Connection, from: &str, to: &str) -> Result<Vec<SkippedBatch>> {
    let mut stmt = conn
        .prepare(
            "SELECT day, member_id, list_key, deals, reason
               FROM ops_list_batch_skips
              WHERE day >= ?1
                AND day <= ?2
              ORDER BY day, member_id, list_key",
        )
        .map_err(db_error)?;
    let rows = stmt
        .query_map(params![from, to], |row| {
            Ok(SkippedBatch {
                day: row.get(0)?,
                member_id: row.get(1)?,
                list_key: row.get(2)?,
                deals: row.get(3)?,
                reason: row.get(4)?,
            })
        })
        .map_err(db_error)?;

    let mut batches = Vec::new();
    for row in rows {
        batches.push(row.map_err(db_error)?);
    }
    Ok(batches)
}

/// 期間の各日のうち、暦に行が無い日の数。
fn count_missing_calendar_days(conn: &Connection, from: NaiveDate, to: NaiveDate) -> Result<i64> {
    let from_text = from.format("%Y-%m-%d").to_string();
    let to_text = to.format("%Y-%m-%d").to_string();

    let mut stmt = conn
        .prepare("SELECT day FROM ops_calendar_days WHERE day >= ?1 AND day <= ?2")
        .map_err(db_error)?;
    let rows = stmt
        .query_map(params![from_text, to_text], |row| row.get::<_, String>(0))
        .map_err(db_error)?;
    let mut existing = HashSet::new();
    for row in rows {
        existing.insert(row.map_err(db_error)?);
    }

    let mut missing = 0i64;
    let mut day = from;
    loop {
        if !existing.contains(&day.format("%Y-%m-%d").to_string()) {
            missing += 1;
        }
        // 最後の日の次の日は作らない（9999-12-31 で範囲外に出ない）。
        if day >= to {
            break;
        }
        day += Duration::days(1);
    }
    Ok(missing)
}

// ---------------------------------------------------------------------------
// 出力
// ---------------------------------------------------------------------------

/// 書き込む前の CSV の本文。
struct Outputs {
    summary: Vec<u8>,
    member_day_calls: Vec<u8>,
    unmapped_ids: Vec<u8>,
    unknown_stages: Option<Vec<u8>>,
    bulk_contact_minutes: Vec<u8>,
    skipped_batches: Vec<u8>,
}

/// `out_dir` を作って、CSV を書く。途中で失敗したら、書いたファイルを消してエラーを返す。
fn write_outputs(out_dir: &Path, outputs: &Outputs) -> Result<()> {
    std::fs::create_dir_all(out_dir)
        .map_err(|_| anyhow!("出力先のディレクトリを作成できません"))?;

    let mut files: Vec<(&str, &Vec<u8>)> = vec![
        (SUMMARY_FILE, &outputs.summary),
        (MEMBER_DAY_CALLS_FILE, &outputs.member_day_calls),
        (UNMAPPED_IDS_FILE, &outputs.unmapped_ids),
        (BULK_CONTACT_MINUTES_FILE, &outputs.bulk_contact_minutes),
        (SKIPPED_BATCHES_FILE, &outputs.skipped_batches),
    ];
    if let Some(bytes) = &outputs.unknown_stages {
        files.push((UNKNOWN_STAGES_FILE, bytes));
    }

    let mut written: Vec<PathBuf> = Vec::with_capacity(files.len());
    for (name, bytes) in files {
        let path = out_dir.join(name);
        if std::fs::write(&path, bytes).is_err() {
            for path in &written {
                let _ = std::fs::remove_file(path);
            }
            bail!("出力先に書けません");
        }
        written.push(path);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 単体テスト（DB を使わない）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 業務日の形を検査する() {
        assert!(parse_business_date("2027-01-01").is_ok());
        assert!(parse_business_date("2027-1-01").is_err());
        assert!(parse_business_date("2027-01-01T00:00:00Z").is_err());
        assert!(parse_business_date("2027-02-30").is_err());
        assert!(parse_business_date("").is_err());
    }

    #[test]
    fn 印は最初に当たるものを返す() {
        // 担当が分からない行は、ほかの印より先。
        assert_eq!(flag_of(None, 100, 0, 5), "unmapped");
        assert_eq!(flag_of(Some("m-001"), 10, 0, 5), "hubspot_missing");
        assert_eq!(flag_of(Some("m-001"), 0, 10, 5), "zoom_missing");
        // 9 割未満・1.1 倍より多い（境目は含まない）。
        assert_eq!(flag_of(Some("m-001"), 10, 8, 5), "hubspot_low");
        assert_eq!(flag_of(Some("m-001"), 10, 9, 5), "");
        assert_eq!(flag_of(Some("m-001"), 10, 11, 5), "");
        assert_eq!(flag_of(Some("m-001"), 10, 12, 5), "hubspot_high");
        assert_eq!(flag_of(Some("m-001"), 10, 10, 5), "");
        // 境目未満の日は印を付けない。
        assert_eq!(flag_of(Some("m-001"), 4, 0, 5), "");
        assert_eq!(flag_of(Some("m-001"), 0, 4, 5), "");
    }

    #[test]
    fn ステージの一覧の見出しを検査する() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, body: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, body).unwrap();
            path
        };

        let ok = write(
            "ok.csv",
            "pipeline,stage,label\n21596025,52016153,サンプル1\n",
        );
        let stages = read_stages(&ok).unwrap();
        assert_eq!(stages.len(), 1);
        assert!(stages.contains(&("21596025".to_string(), "52016153".to_string())));

        // 見出しが足りない・順番が違う・空の ID はエラー。
        assert!(read_stages(&write("short.csv", "pipeline,stage\n1,2\n")).is_err());
        assert!(read_stages(&write("order.csv", "stage,pipeline,label\n2,1,x\n")).is_err());
        assert!(read_stages(&write("empty.csv", "pipeline,stage,label\n,2,x\n")).is_err());
        assert!(read_stages(&write("columns.csv", "pipeline,stage,label\n1,2\n")).is_err());
    }

    #[test]
    fn 出力先が空でなければエラー() {
        let dir = tempfile::tempdir().unwrap();
        assert!(check_out_dir(&dir.path().join("まだ無い")).is_ok());
        assert!(check_out_dir(dir.path()).is_ok());

        let file = dir.path().join("file.txt");
        std::fs::write(&file, "x").unwrap();
        assert!(check_out_dir(&file).is_err());

        let not_empty = dir.path().join("not-empty");
        std::fs::create_dir(&not_empty).unwrap();
        std::fs::write(not_empty.join("a.csv"), "x").unwrap();
        assert!(check_out_dir(&not_empty).is_err());
    }
}
