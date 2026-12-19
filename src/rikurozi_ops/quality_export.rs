//! アポとヨミの質の内訳を CSV に書き出す（RL34）。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL34-apo-yomi-quality.md`
//! 案（オーナー未合意）: ファイルと列の形・不明の数え方・注記の文は設計役の案。
//!
//! - 数え方は `0023` のビュー 2 本（`ops_v_member_daily_yomi_levels`・
//!   `ops_v_member_daily_appointment_quality`）をそのまま合計する（ここで新しい定義を作らない）。
//! - 人・ユニット・部署の決め方は `meetings_level.csv`（RL25）・`calls_source.csv`（RL18）と同じ。
//! - 受け渡しのファイルにアポのランク・アポの自動判定の項目が無いときは、全部を「不明」で数え、
//!   各行の `note` にそのことを書く（行を落とさない）。
//! - DB には書かない。途中で失敗したら書きかけのファイルを消す。
//! - 列 `scope_type`/`scope_id` があるので、`export-views`（RL21）がそのまま見る人ごとに分ける。

use anyhow::{anyhow, bail, Result};
use rusqlite::{params, Connection};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use super::consumption::parse_day;
use super::db::sqlite_reason;
use super::summary_export::{csv_line, parse_month};

/// 書き出した結果（CLI の出力に使う数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QualityExport {
    /// `yomi_level.csv` の行の数（見出しを除く）。
    pub yomi_rows: usize,
    /// `appointments_quality.csv` の行の数（見出しを除く）。
    pub appointment_rows: usize,
    /// DB に取引の項目 `talk_apo_rank` の行が 1 つでもあるか（受け渡しに項目があったか）。
    pub rank_present: bool,
    /// DB に取引の項目 `apo_ai_grade` の行が 1 つでもあるか。
    pub grade_present: bool,
}

/// 書くファイルの名前。途中で失敗したときに、この 2 つを消す。
pub const FILE_NAMES: [&str; 2] = ["yomi_level.csv", "appointments_quality.csv"];

/// 表計算で文字化けしないよう、ファイルの先頭に付ける BOM。
const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

/// ヨミの区分の列（ビューの列名と同じ。この順で見出しに出す）。
const YOMI_COLUMNS: [&str; 7] = [
    "yomi",
    "yomi_a",
    "yomi_b",
    "yomi_c",
    "yomi_d",
    "yomi_unknown",
    "decision_maker",
];

/// アポのランク・自動判定の区分の列（ビューの列名と同じ。この順で見出しに出す）。
const APPOINTMENT_COLUMNS: [&str; 14] = [
    "appointments",
    "rank_s",
    "rank_a",
    "rank_b",
    "rank_c",
    "rank_no_call",
    "rank_unavailable",
    "rank_unknown",
    "ai_attend",
    "ai_normal",
    "ai_warning",
    "ai_no_transcript",
    "ai_judge_failed",
    "ai_unknown",
];

/// 取引の項目の名前（HubSpot の内部名）。
pub const PROPERTY_RANK: &str = "talk_apo_rank";
pub const PROPERTY_GRADE: &str = "apo_ai_grade";

/// ヨミの注記（どの行も同じ）。文に `,` を含めない。
pub const YOMI_NOTE: &str = "その月にヨミのステージに入った数（今ヨミにいる数ではない）。同じ取引が D から C へ進むと両方に数える。区分は決まりの表の版 1: A と B は決裁者・C は決定者・D は担当者との合意。decision_maker は決定者以上（A・B・C）";

/// アポのランクの注記（項目があるとき）。
///
/// 受け渡しは差分で出すので、項目を足してしばらくは、まだ項目を読んでいない取引（行が無い）が残る。
pub const RANK_NOTE_PRESENT: &str = "アポのランクは取引の今の値（同じ取引の前のアポにも今のランクが付く）。空の取引と、まだ受け渡しで項目を読んでいない取引は rank_unknown";
/// アポのランクの注記（受け渡しに項目が無いとき）。
pub const RANK_NOTE_MISSING: &str =
    "アポのランク（talk_apo_rank）が受け渡しに無いため全部 rank_unknown";
/// 自動判定の注記（項目があるとき）。
pub const GRADE_NOTE_PRESENT: &str = "アポの自動判定の区分は取引の今の値。空の取引と、まだ受け渡しで項目を読んでいない取引は ai_unknown";
/// 自動判定の注記（受け渡しに項目が無いとき）。
pub const GRADE_NOTE_MISSING: &str =
    "アポの自動判定の区分（apo_ai_grade）が受け渡しに無いため全部 ai_unknown";

/// 1 行（範囲 × 列の値）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct ScopeRow {
    scope_type: &'static str,
    /// 決まらないときは NULL（CSV では空。並びでは先頭）。
    scope_id: Option<String>,
    values: Vec<i64>,
}

/// アポとヨミの質の内訳を、`out_dir` に 2 つの CSV として書き出す。
///
/// - `month` は `YYYY-MM`、`as_of` は `YYYY-MM-DD`。`as_of` が `month` の中でなければエラー。
/// - `out_dir` は無いか空のディレクトリ（何かあればエラーで、何も書かない）。
/// - DB には書かない。途中でエラーになったら、書きかけのファイルを消す。
/// - 2 つのファイルは UTF-8・見出しあり・カンマ区切り。先頭に BOM を付ける。
pub fn export_quality(
    conn: &Connection,
    month: &str,
    as_of: &str,
    out_dir: &Path,
) -> Result<QualityExport> {
    let month_day = parse_month(month)?;
    let month = month_day.format("%Y-%m").to_string();
    let as_of_day = parse_day(as_of)?;
    let as_of = as_of_day.format("%Y-%m-%d").to_string();
    if as_of_day.format("%Y-%m").to_string() != month {
        bail!("as_of（{as_of}）が month（{month}）の中にありません");
    }

    check_out_dir(out_dir)?;

    // 読む（ここでエラーになっても、まだ何も書いていない）。
    let from = format!("{month}-01");
    let yomi = read_scope_rows(
        conn,
        "ops_v_member_daily_yomi_levels",
        &YOMI_COLUMNS,
        &from,
        &as_of,
    )?;
    let appointments = read_scope_rows(
        conn,
        "ops_v_member_daily_appointment_quality",
        &APPOINTMENT_COLUMNS,
        &from,
        &as_of,
    )?;
    let rank_present = property_present(conn, PROPERTY_RANK)?;
    let grade_present = property_present(conn, PROPERTY_GRADE)?;
    let appointment_note = appointment_note(rank_present, grade_present);

    let created_dir = !out_dir.exists();
    let written = (|| -> Result<()> {
        fs::create_dir_all(out_dir).map_err(|_| anyhow!("出力先を作成できません"))?;
        write_csv(
            &out_dir.join(FILE_NAMES[0]),
            &header(&YOMI_COLUMNS),
            &yomi
                .iter()
                .map(|row| scope_line(row, YOMI_NOTE))
                .collect::<Vec<_>>(),
        )?;
        write_csv(
            &out_dir.join(FILE_NAMES[1]),
            &header(&APPOINTMENT_COLUMNS),
            &appointments
                .iter()
                .map(|row| scope_line(row, &appointment_note))
                .collect::<Vec<_>>(),
        )
    })();
    if let Err(e) = written {
        for name in FILE_NAMES {
            let _ = fs::remove_file(out_dir.join(name));
        }
        if created_dir {
            let _ = fs::remove_dir(out_dir);
        }
        return Err(e);
    }

    Ok(QualityExport {
        yomi_rows: yomi.len(),
        appointment_rows: appointments.len(),
        rank_present,
        grade_present,
    })
}

// ---------------------------------------------------------------------------
// 純粋な計算（DB を使わない）
// ---------------------------------------------------------------------------

/// アポの行の注記（ランクと自動判定のそれぞれに、項目があったかで文を選ぶ）。
pub(crate) fn appointment_note(rank_present: bool, grade_present: bool) -> String {
    let rank = if rank_present {
        RANK_NOTE_PRESENT
    } else {
        RANK_NOTE_MISSING
    };
    let grade = if grade_present {
        GRADE_NOTE_PRESENT
    } else {
        GRADE_NOTE_MISSING
    };
    format!("{rank}。{grade}")
}

/// 見出し: `scope_type,scope_id,<列…>,note`。
fn header(columns: &[&str]) -> String {
    let mut fields = vec!["scope_type", "scope_id"];
    fields.extend_from_slice(columns);
    fields.push("note");
    fields.join(",")
}

fn scope_line(row: &ScopeRow, note: &str) -> String {
    let values: Vec<String> = row.values.iter().map(|v| v.to_string()).collect();
    let mut fields: Vec<&str> = vec![row.scope_type, row.scope_id.as_deref().unwrap_or("")];
    fields.extend(values.iter().map(String::as_str));
    fields.push(note);
    csv_line(&fields)
}

fn scope_rank(scope_type: &str) -> usize {
    match scope_type {
        "member" => 0,
        "unit" => 1,
        _ => 2,
    }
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

/// DB に取引の項目 `name` の行が 1 つでもあるか（受け渡しのファイルにその項目があったか）。
fn property_present(conn: &Connection, name: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM ops_deal_properties WHERE name = ?1)",
        params![name],
        |row| row.get(0),
    )
    .map_err(|e| anyhow!("取引の項目を読めません（{}）", sqlite_reason(&e)))
}

/// 業務日 × メンバーのビューを、`from`〜`to` の人・ユニット・部署ごとに合計する。
///
/// - unit はその日の所属、department は unit の `department`（所属が無ければメンバーの
///   `department`）。`meetings_level.csv`（RL25）と同じ決め方。
/// - 所属の無い人は member と department の行だけに入る。
/// - 並びは `scope_type`（member → unit → department）→ `scope_id`。1 行も無ければ空。
///
/// `view` と `columns` はこのファイルの定数だけを渡す（外からの文字列を SQL に入れない）。
fn read_scope_rows(
    conn: &Connection,
    view: &str,
    columns: &[&str],
    from: &str,
    to: &str,
) -> Result<Vec<ScopeRow>> {
    let sums: Vec<String> = columns
        .iter()
        .map(|c| format!("COALESCE(SUM(daily.{c}), 0)"))
        .collect();
    let picks: Vec<String> = columns.iter().map(|c| format!("d.{c} AS {c}")).collect();
    let sql = format!(
        "WITH daily AS (
           SELECT
             d.member_id AS member_id,
             {picks},
             (
               SELECT m.unit_id
               FROM ops_unit_memberships m
               WHERE m.member_id = d.member_id
                 AND m.valid_from <= d.day
                 AND (m.valid_to IS NULL OR d.day < m.valid_to)
               ORDER BY m.valid_from DESC
               LIMIT 1
             ) AS unit_id
           FROM {view} d
           WHERE d.day >= ?1
             AND d.day <= ?2
         )
         SELECT
           daily.member_id,
           daily.unit_id,
           COALESCE(u.department, mb.department),
           {sums}
         FROM daily
         LEFT JOIN ops_units u ON u.unit_id = daily.unit_id
         LEFT JOIN ops_members mb ON mb.member_id = daily.member_id
         GROUP BY daily.member_id, daily.unit_id, COALESCE(u.department, mb.department)",
        picks = picks.join(", "),
        sums = sums.join(", "),
    );
    let read_error = |e: rusqlite::Error| anyhow!("質の内訳を読めません（{}）", sqlite_reason(&e));
    let mut stmt = conn.prepare(&sql).map_err(read_error)?;
    let n = columns.len();
    let found = stmt
        .query_map(params![from, to], |row| {
            let mut values = Vec::with_capacity(n);
            for i in 0..n {
                values.push(row.get::<_, i64>(3 + i)?);
            }
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                values,
            ))
        })
        .map_err(read_error)?;

    let mut totals: BTreeMap<(&'static str, Option<String>), Vec<i64>> = BTreeMap::new();
    for row in found {
        let (member_id, unit_id, department, values) = row.map_err(read_error)?;
        let mut add = |scope_type: &'static str, scope_id: Option<String>| {
            let entry = totals
                .entry((scope_type, scope_id))
                .or_insert_with(|| vec![0; n]);
            for (total, value) in entry.iter_mut().zip(&values) {
                *total += value;
            }
        };
        add("member", member_id);
        if unit_id.is_some() {
            add("unit", unit_id);
        }
        add("department", department);
    }

    let mut rows: Vec<ScopeRow> = totals
        .into_iter()
        .map(|((scope_type, scope_id), values)| ScopeRow {
            scope_type,
            scope_id,
            values,
        })
        .collect();
    rows.sort_by(|a, b| {
        scope_rank(a.scope_type)
            .cmp(&scope_rank(b.scope_type))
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
