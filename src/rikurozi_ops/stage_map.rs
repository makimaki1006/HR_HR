//! 決まりの表（`ops_stage_event_map`）の新しい版を作る。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL16-ingest-gap-fixes.md` §3
//!
//! 定義の消えたステージ ID の対応（何の段階だったか）は人から聞いてから CSV にする
//! （推測で作らない）。このモジュールは「`base` の版を写して、CSV の行を足す」だけを行う。
//! 出来事を作り直すのは別に `derive-events --rule-version N` を流す。
//!
//! 構成:
//! - 純粋な計算（CSV の見出し・列数の検査、行への分解）: DB を使わない。
//! - DB への読み書き: 1 トランザクション。エラーなら何も変えない。
//!
//! エラーに、入力の本文や個人情報は出さない（出すのは CSV の行番号と SQLite の理由だけ）。

use anyhow::{anyhow, bail, Result};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, Connection, Transaction};
use std::path::Path;

use super::db::sqlite_reason;

/// CSV の見出し（この順でなければエラー）。
pub(crate) const HEADER: [&str; 10] = [
    "pipeline",
    "stage",
    "from_pipeline",
    "event_type",
    "decision_level",
    "agreed",
    "detail",
    "credit_role",
    "credit_date_property",
    "once_per",
];

/// 作った版の結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageMapSummary {
    /// `base` の版から写した行の数。
    pub copied: i64,
    /// CSV から足した行の数。
    pub added: i64,
    /// `ops_settings` の `funnel.rule_version` を新しい版にしたか。
    pub activated: bool,
}

/// CSV の 1 行（行番号は 1 から。見出しが 1 行目）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CsvRow {
    pub(crate) line: usize,
    pub(crate) cells: Vec<String>,
}

// ---------------------------------------------------------------------------
// 公開する関数
// ---------------------------------------------------------------------------

/// 決まりの表の新しい版を作る。
///
/// - `base` の版の行を全部 `rule_version = new` で写し（`copied`）、
///   CSV の行を `rule_version = new` で足す（`added`）。
/// - `base` の版の行が無い・`new` の版の行が既にある・`new <= base` はエラー。
/// - 写した行と足した行で `(pipeline, stage, from_pipeline, event_type)` が同じもの
///   （NULL どうしも同じとみなす）があればエラー（`duplicate_rule`、CSV の行番号付き）。
/// - 値の検査は表の CHECK に任せる（エラーの文は CSV の行番号と SQLite の理由だけ）。
/// - `activate` なら `ops_settings` の `funnel.rule_version` を `new` にする。
/// - 1 トランザクション。途中でエラーになったら何も変えない。
pub fn new_rule_version(
    conn: &mut Connection,
    base: i64,
    new: i64,
    csv_path: &Path,
    activate: bool,
) -> Result<StageMapSummary> {
    // ファイルはトランザクションの外で読む（読めなければ DB に触らない）。
    let bytes = std::fs::read(csv_path).map_err(|_| anyhow!("決まりの表の CSV を開けません"))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| anyhow!("決まりの表の CSV が UTF-8 ではありません"))?;
    let rows = parse_csv(&text)?;

    let tx = conn.transaction()?;

    let base_rows: i64 = tx.query_row(
        "SELECT COUNT(*) FROM ops_stage_event_map WHERE rule_version = ?1",
        params![base],
        |row| row.get(0),
    )?;
    if base_rows == 0 {
        bail!("決まりの表に版 {base} の行がありません");
    }
    let new_rows: i64 = tx.query_row(
        "SELECT COUNT(*) FROM ops_stage_event_map WHERE rule_version = ?1",
        params![new],
        |row| row.get(0),
    )?;
    if new_rows > 0 {
        bail!("決まりの表に版 {new} の行が既にあります");
    }
    if new <= base {
        bail!("新しい版は元の版より大きい番号にしてください（base={base} new={new}）");
    }

    // base の版を写す（行の値は変えない）。
    let copied = tx.execute(
        "INSERT INTO ops_stage_event_map
           (rule_version, pipeline, stage, from_pipeline, event_type, decision_level, agreed,
            detail, credit_role, credit_date_property, once_per)
         SELECT ?1, pipeline, stage, from_pipeline, event_type, decision_level, agreed,
                detail, credit_role, credit_date_property, once_per
           FROM ops_stage_event_map
          WHERE rule_version = ?2",
        params![new, base],
    )?;

    // CSV の行を足す（写した行・すでに足した行と重複しないものだけ）。
    let mut added = 0i64;
    for row in &rows {
        if rule_exists(&tx, new, row)? {
            bail!(
                "CSV {} 行目が同じ決まりと重複します（duplicate_rule）",
                row.line
            );
        }
        tx.execute(
            "INSERT INTO ops_stage_event_map
               (rule_version, pipeline, stage, from_pipeline, event_type, decision_level, agreed,
                detail, credit_role, credit_date_property, once_per)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                new,
                cell(row, 0),
                cell(row, 1),
                cell(row, 2),
                cell(row, 3),
                cell(row, 4),
                agreed(row, 5),
                cell(row, 6),
                cell(row, 7),
                cell(row, 8),
                cell(row, 9),
            ],
        )
        .map_err(|e| anyhow!("CSV {} 行目を足せません（{}）", row.line, sqlite_reason(&e)))?;
        added += 1;
    }

    if activate {
        // 行が無いとき（設定を消していたとき）は作る。note は 0001 と同じ文面。
        tx.execute(
            "INSERT INTO ops_settings (key, value, note)
             VALUES ('funnel.rule_version', ?1, '集計に使う出来事の決まりの版')
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![new.to_string()],
        )?;
    }

    tx.commit()?;
    Ok(StageMapSummary {
        copied: copied as i64,
        added,
        activated: activate,
    })
}

// ---------------------------------------------------------------------------
// 純粋な計算（DB を使わない）
// ---------------------------------------------------------------------------

/// CSV の本文を行にする。
///
/// - UTF-8 の BOM は外す。行末の `\r` は外す。空行は飛ばす。
/// - 1 行目は見出し。`HEADER` と同じ順でなければエラー。
/// - 2 行目以降は 10 列。列数が違えばエラー。
/// - 引用符は扱わない（値に `,` は書けない）。
pub(crate) fn parse_csv(text: &str) -> Result<Vec<CsvRow>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.split('\n').enumerate();
    let (index, header) = lines
        .next()
        .ok_or_else(|| anyhow!("CSV の見出しがありません"))?;
    if strip_cr(header).split(',').collect::<Vec<_>>() != HEADER {
        bail!("CSV の見出しが違います（{} 行目）", index + 1);
    }

    let mut rows = Vec::new();
    for (index, line) in lines {
        let line = strip_cr(line);
        if line.is_empty() {
            continue;
        }
        let cells: Vec<String> = line.split(',').map(str::to_string).collect();
        if cells.len() != HEADER.len() {
            bail!("CSV の列数が違います（{} 行目）", index + 1);
        }
        rows.push(CsvRow {
            line: index + 1,
            cells,
        });
    }
    Ok(rows)
}

/// 行末の `\r`（CRLF のファイル）を外す。
fn strip_cr(line: &str) -> &str {
    line.strip_suffix('\r').unwrap_or(line)
}

/// CSV の欄の値（空の欄は NULL。`stage` が空なら NULL＝そのパイプラインのどのステージでも）。
///
/// 値の形は表の CHECK に任せる（STRICT なので、型が違う値も SQLite が弾く）。
fn cell(row: &CsvRow, index: usize) -> SqlValue {
    match row.cells[index].as_str() {
        "" => SqlValue::Null,
        text => SqlValue::Text(text.to_string()),
    }
}

/// CSV の `agreed` の値（空の欄は NULL。整数でなければ SQLite に弾かせる）。
fn agreed(row: &CsvRow, index: usize) -> SqlValue {
    match row.cells[index].as_str() {
        "" => SqlValue::Null,
        text => match text.parse::<i64>() {
            Ok(number) => SqlValue::Integer(number),
            Err(_) => SqlValue::Text(text.to_string()),
        },
    }
}

// ---------------------------------------------------------------------------
// DB への読み書き
// ---------------------------------------------------------------------------

/// その版に同じ決まり `(pipeline, stage, from_pipeline, event_type)` があるか
/// （NULL どうしも同じとみなす）。
fn rule_exists(tx: &Transaction, version: i64, row: &CsvRow) -> Result<bool> {
    let exists: bool = tx.query_row(
        "SELECT EXISTS (
           SELECT 1 FROM ops_stage_event_map
            WHERE rule_version = ?1
              AND pipeline IS ?2
              AND stage IS ?3
              AND from_pipeline IS ?4
              AND event_type IS ?5
         )",
        params![
            version,
            cell(row, 0),
            cell(row, 1),
            cell(row, 2),
            cell(row, 3)
        ],
        |found| found.get(0),
    )?;
    Ok(exists)
}
