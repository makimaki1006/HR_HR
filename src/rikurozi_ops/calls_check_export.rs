//! 架電数の照合（Zoom Phone と HubSpot の差）を、人・ユニット・部署ごとに CSV に書き出す（RL22）。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL22-export-calls-check.md`
//! 決定: `docs/architecture/rikurozi-ops-jan-mock-plan.md` §1.1（「事業部の管理」の中身。
//!       書き出しの形・印の境目は設計役の案。オーナー未合意）
//!
//! - 元の数は RL04 の `ops_v_call_reconciliation`（日 × 人）。照合の決まり（`match-calls`）は変えない。
//! - 印の決まりは RL13 の `check::flag_of` をそのまま使う（割合の境目 0.9・1.1 も RL13 のまま）。
//! - unit はその日の所属、department は unit の `department`（所属が無ければメンバーの `department`）。
//!   どちらも RL18 の `calls_source.csv` と同じ決め方。
//! - DB には書かない。書き出したファイルは手元にだけ置く（`data/rikurozi_ops/` の下。コミットしない）。
//! - DB を読む処理と、純粋な計算（印の判定・割合・行の並び・CSV の 1 行）を分ける。

use anyhow::{anyhow, bail, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use super::check::flag_of;
use super::consumption::parse_day;
use super::db::sqlite_reason;
use super::summary_export::{csv_line, parse_month};

/// 書き出した結果（CLI の出力に使う数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallsCheckExport {
    /// `calls_check.csv` の行の数（見出しを除く）。
    pub rows: usize,
    /// `calls_check_days.csv` の行の数（見出しを除く）。
    pub flagged_days: usize,
}

/// 書くファイルの名前。途中で失敗したときに、この 2 つを消す。
const FILE_NAMES: [&str; 2] = ["calls_check.csv", "calls_check_days.csv"];

/// 表計算で文字化けしないよう、ファイルの先頭に付ける BOM。
const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

const CALLS_CHECK_HEADER: &str = "scope_type,scope_id,zoom_calls,hubspot_calls,matched,zoom_only,hubspot_only,hubspot_per_zoom_pct,member_days,member_days_flagged";
const CALLS_CHECK_DAYS_HEADER: &str =
    "day,member_id,zoom_calls,hubspot_calls,matched,zoom_only,hubspot_only,flag";

/// 設定 `calls_check.min_calls` のキー（[仮] の設定）。
const KEY_MIN_CALLS: &str = "calls_check.min_calls";

/// 設定 `calls_check.min_calls` が無い・形が違うときのエラー。
const MIN_CALLS_MESSAGE: &str =
    "設定 calls_check.min_calls が無い、または形が違います（1 以上の整数で指定してください）";

/// `scope_type` の並びの順（`member` → `unit` → `department` → `unmapped`）。
const SCOPE_TYPES: [&str; 4] = ["member", "unit", "department", "unmapped"];

/// 期間の中の `ops_v_call_reconciliation` の 1 行（日 × 人）。その日の所属も一緒に読む。
#[derive(Debug, Clone, PartialEq, Eq)]
struct MemberDay {
    day: String,
    /// 担当が分からないときは NULL。
    member_id: Option<String>,
    /// その日の所属ユニット。所属が無ければ NULL。
    unit_id: Option<String>,
    /// unit の `department`、所属が無ければメンバーの `department`。
    department: Option<String>,
    zoom_calls: i64,
    hubspot_calls: i64,
    matched: i64,
    zoom_only: i64,
    hubspot_only: i64,
}

/// `calls_check.csv` の 1 行。
#[derive(Debug, Clone, PartialEq, Eq)]
struct CheckRow {
    scope_type: &'static str,
    /// 決まらないときは NULL（CSV では空。並びでは先頭）。
    scope_id: Option<String>,
    zoom_calls: i64,
    hubspot_calls: i64,
    matched: i64,
    zoom_only: i64,
    hubspot_only: i64,
    member_days: i64,
    member_days_flagged: i64,
}

/// `calls_check_days.csv` の 1 行（印の付いた日 × 人）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct FlaggedDay {
    day: String,
    /// 担当が分からないときは NULL（CSV では空。並びでは先頭）。
    member_id: Option<String>,
    zoom_calls: i64,
    hubspot_calls: i64,
    matched: i64,
    zoom_only: i64,
    hubspot_only: i64,
    flag: &'static str,
}

/// 1 つの範囲（人・ユニット・部署・担当不明）の合計。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Totals {
    zoom_calls: i64,
    hubspot_calls: i64,
    matched: i64,
    zoom_only: i64,
    hubspot_only: i64,
    member_days: i64,
    member_days_flagged: i64,
}

impl Totals {
    /// 日 × 人の 1 行を足す。印が付いた行なら `member_days_flagged` も 1 足す。
    fn add(&mut self, row: &MemberDay, flagged: bool) {
        self.zoom_calls += row.zoom_calls;
        self.hubspot_calls += row.hubspot_calls;
        self.matched += row.matched;
        self.zoom_only += row.zoom_only;
        self.hubspot_only += row.hubspot_only;
        self.member_days += 1;
        if flagged {
            self.member_days_flagged += 1;
        }
    }
}

/// 架電数の照合を、`out_dir` に 2 つの CSV として書き出す。
///
/// - `month` は `YYYY-MM`、`as_of` は `YYYY-MM-DD`。`as_of` が `month` の中でなければエラー。
///   `as_of` が `ops_calendar_days` に無ければエラー。形が違えばエラー（RL14 の `export_summary` と同じ）。
/// - 期間は `month` の 1 日から `as_of` まで（両端を含む）。
/// - `out_dir` は無いか空のディレクトリ（何かあればエラーで、何も書かない）。
/// - 設定 `calls_check.min_calls` が無い・1 以上の整数でなければエラーで、何も書かない。
/// - DB には書かない。途中でエラーになったら、書きかけのファイルを消す。
/// - 2 つのファイルは UTF-8・見出しあり・カンマ区切り。先頭に BOM を付ける。
pub fn export_calls_check(
    conn: &Connection,
    month: &str,
    as_of: &str,
    out_dir: &Path,
) -> Result<CallsCheckExport> {
    // 1. 検査（ここでも `out_dir` には何も書かない）。
    let month_day = parse_month(month)?;
    let month = month_day.format("%Y-%m").to_string();
    let as_of_day = parse_day(as_of)?;
    let as_of = as_of_day.format("%Y-%m-%d").to_string();
    if as_of_day.format("%Y-%m").to_string() != month {
        bail!("as_of（{as_of}）が month（{month}）の中にありません");
    }

    // 暦に無い日は、照合の行もできない（RL14 と同じ）。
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

    // 2. 読む（ここでエラーになっても、まだ何も書いていない）。
    let min_calls = read_min_calls(conn)?;
    let month_first = month_day.format("%Y-%m-%d").to_string();
    let days = read_member_days(conn, &month_first, &as_of)?;

    // 3. 純粋な計算。
    let (rows, flagged) = summarize(&days, min_calls);

    // 4. 書く。途中で失敗したら、書きかけのファイルを消す（自分で作ったディレクトリも消す）。
    let created_dir = !out_dir.exists();
    if let Err(e) = write_all(out_dir, &rows, &flagged) {
        for name in FILE_NAMES {
            let _ = fs::remove_file(out_dir.join(name));
        }
        if created_dir {
            let _ = fs::remove_dir(out_dir);
        }
        return Err(e);
    }

    Ok(CallsCheckExport {
        rows: rows.len(),
        flagged_days: flagged.len(),
    })
}

// ---------------------------------------------------------------------------
// 純粋な計算（DB を使わない）
// ---------------------------------------------------------------------------

/// `scope_type` の並びの順（`SCOPE_TYPES` の順。知らない値は後ろ）。
fn scope_rank(scope_type: &str) -> usize {
    SCOPE_TYPES
        .iter()
        .position(|name| *name == scope_type)
        .unwrap_or(SCOPE_TYPES.len())
}

/// `hubspot_calls × 100 ÷ zoom_calls` を小数 1 桁に四捨五入した文字列（`zoom_calls` が 0 なら `None`）。
///
/// 四捨五入は整数で計算する（小数の誤差で境目の値が変わらないように）。
/// 10 倍した値 `hubspot_calls × 1000 ÷ zoom_calls` を四捨五入してから、10 で割る。
pub(crate) fn hubspot_per_zoom_pct(zoom_calls: i64, hubspot_calls: i64) -> Option<String> {
    if zoom_calls == 0 {
        return None;
    }
    let zoom = i128::from(zoom_calls);
    let tenths = (2 * i128::from(hubspot_calls) * 1000 + zoom) / (2 * zoom);
    Some(format!("{}.{}", tenths / 10, tenths % 10))
}

/// 日 × 人の行を範囲ごとに合計し、印の付いた行だけを取り出す。
///
/// - `member`: `member_id` ごと。`unit`: その日の所属ごと（所属の無い人は入らない）。
///   `department`: unit の `department`、所属が無ければメンバーの `department`。
///   `unmapped`: `member_id` が NULL の行の合計を 1 行（`scope_id` は空。無ければ行を作らない）。
/// - 印は RL13 の `check::flag_of`（`min_calls` は設定の値）。
/// - 並びは `scope_type`（`member` → `unit` → `department` → `unmapped`）→ `scope_id`。
///   `calls_check_days.csv` の並びは `day` → `member_id`（NULL を先に）。
fn summarize(days: &[MemberDay], min_calls: i64) -> (Vec<CheckRow>, Vec<FlaggedDay>) {
    let mut totals: BTreeMap<(&'static str, Option<String>), Totals> = BTreeMap::new();
    let mut flagged = Vec::new();

    for row in days {
        let flag = flag_of(
            row.member_id.as_deref(),
            row.zoom_calls,
            row.hubspot_calls,
            min_calls,
        );
        let is_flagged = !flag.is_empty();
        if is_flagged {
            flagged.push(FlaggedDay {
                day: row.day.clone(),
                member_id: row.member_id.clone(),
                zoom_calls: row.zoom_calls,
                hubspot_calls: row.hubspot_calls,
                matched: row.matched,
                zoom_only: row.zoom_only,
                hubspot_only: row.hubspot_only,
                flag,
            });
        }

        let mut add = |scope_type: &'static str, scope_id: Option<String>| {
            totals
                .entry((scope_type, scope_id))
                .or_default()
                .add(row, is_flagged);
        };
        match &row.member_id {
            Some(member_id) => {
                add("member", Some(member_id.clone()));
                if row.unit_id.is_some() {
                    add("unit", row.unit_id.clone());
                }
                add("department", row.department.clone());
            }
            // 担当が分からない行は、member・unit・department のどれにも入れない。
            None => add("unmapped", None),
        }
    }

    let mut rows: Vec<CheckRow> = totals
        .into_iter()
        .map(|((scope_type, scope_id), total)| CheckRow {
            scope_type,
            scope_id,
            zoom_calls: total.zoom_calls,
            hubspot_calls: total.hubspot_calls,
            matched: total.matched,
            zoom_only: total.zoom_only,
            hubspot_only: total.hubspot_only,
            member_days: total.member_days,
            member_days_flagged: total.member_days_flagged,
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

    flagged.sort_by(|a, b| {
        a.day.cmp(&b.day).then_with(|| {
            a.member_id
                .as_deref()
                .unwrap_or("")
                .cmp(b.member_id.as_deref().unwrap_or(""))
        })
    });

    (rows, flagged)
}

fn check_line(row: &CheckRow) -> String {
    let scope_id = row.scope_id.as_deref().unwrap_or("");
    let zoom_calls = row.zoom_calls.to_string();
    let hubspot_calls = row.hubspot_calls.to_string();
    let matched = row.matched.to_string();
    let zoom_only = row.zoom_only.to_string();
    let hubspot_only = row.hubspot_only.to_string();
    let percent = hubspot_per_zoom_pct(row.zoom_calls, row.hubspot_calls).unwrap_or_default();
    let member_days = row.member_days.to_string();
    let member_days_flagged = row.member_days_flagged.to_string();
    csv_line(&[
        row.scope_type,
        scope_id,
        &zoom_calls,
        &hubspot_calls,
        &matched,
        &zoom_only,
        &hubspot_only,
        &percent,
        &member_days,
        &member_days_flagged,
    ])
}

fn flagged_day_line(row: &FlaggedDay) -> String {
    let member_id = row.member_id.as_deref().unwrap_or("");
    let zoom_calls = row.zoom_calls.to_string();
    let hubspot_calls = row.hubspot_calls.to_string();
    let matched = row.matched.to_string();
    let zoom_only = row.zoom_only.to_string();
    let hubspot_only = row.hubspot_only.to_string();
    csv_line(&[
        &row.day,
        member_id,
        &zoom_calls,
        &hubspot_calls,
        &matched,
        &zoom_only,
        &hubspot_only,
        row.flag,
    ])
}

// ---------------------------------------------------------------------------
// DB を読む
// ---------------------------------------------------------------------------

/// 出力先の検査。存在しないか、空のディレクトリなら良い。何かあればエラー（RL14 と同じ）。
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

/// 設定 `calls_check.min_calls` の値（[仮] の設定）を読む。
///
/// 行が無い・1 以上の整数でないときはエラー（`ops-check` の `--min-calls` と同じく 1 以上）。
/// ここで止まったら何も書かない（呼び出し元の `export_calls_check` は、読む処理が全部終わってから書く）。
/// 形の確かめは `readonly::is_non_negative_integer`（`check_settings` と同じ）を使い回す。
///
/// この設定は `readonly::check_settings` には足さない（`readonly.rs` は触らない。
/// RL20 の `list_batch.export_from` と同じ扱い）。
fn read_min_calls(conn: &Connection) -> Result<i64> {
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM ops_settings WHERE key = ?1",
            params![KEY_MIN_CALLS],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| anyhow!("設定 {KEY_MIN_CALLS} を読めません（{}）", sqlite_reason(&e)))?;
    match value {
        Some(value) if super::readonly::is_non_negative_integer(&value) => {
            match value.parse::<i64>() {
                Ok(min_calls) if min_calls >= 1 => Ok(min_calls),
                _ => bail!(MIN_CALLS_MESSAGE),
            }
        }
        _ => bail!(MIN_CALLS_MESSAGE),
    }
}

/// 期間の中の `ops_v_call_reconciliation` の行（その日の所属つき）。並びは `day`、`member_id`（NULL を先に）。
///
/// unit はその日の所属（`valid_from <= day` かつ `valid_to` が NULL か `day < valid_to`）、
/// department は unit の `department`、所属が無ければメンバーの `department`（RL18 の `calls_source.csv` と同じ）。
fn read_member_days(conn: &Connection, from: &str, to: &str) -> Result<Vec<MemberDay>> {
    let mut stmt = conn
        .prepare(
            "WITH daily AS (
               SELECT
                 r.day AS day,
                 r.member_id AS member_id,
                 r.zoom_calls AS zoom_calls,
                 r.hubspot_calls AS hubspot_calls,
                 r.matched AS matched,
                 r.zoom_only AS zoom_only,
                 r.hubspot_only AS hubspot_only,
                 (
                   SELECT m.unit_id
                   FROM ops_unit_memberships m
                   WHERE m.member_id = r.member_id
                     AND m.valid_from <= r.day
                     AND (m.valid_to IS NULL OR r.day < m.valid_to)
                   ORDER BY m.valid_from DESC
                   LIMIT 1
                 ) AS unit_id
               FROM ops_v_call_reconciliation r
               WHERE r.day >= ?1
                 AND r.day <= ?2
             )
             SELECT
               daily.day,
               daily.member_id,
               daily.unit_id,
               COALESCE(u.department, mb.department),
               daily.zoom_calls,
               daily.hubspot_calls,
               daily.matched,
               daily.zoom_only,
               daily.hubspot_only
             FROM daily
             LEFT JOIN ops_units u ON u.unit_id = daily.unit_id
             LEFT JOIN ops_members mb ON mb.member_id = daily.member_id",
        )
        .map_err(|e| anyhow!("架電数の照合を読めません（{}）", sqlite_reason(&e)))?;
    let found = stmt
        .query_map(params![from, to], |row| {
            Ok(MemberDay {
                day: row.get(0)?,
                member_id: row.get(1)?,
                unit_id: row.get(2)?,
                department: row.get(3)?,
                zoom_calls: row.get(4)?,
                hubspot_calls: row.get(5)?,
                matched: row.get(6)?,
                zoom_only: row.get(7)?,
                hubspot_only: row.get(8)?,
            })
        })
        .map_err(|e| anyhow!("架電数の照合を読めません（{}）", sqlite_reason(&e)))?;

    let mut days = Vec::new();
    for row in found {
        days.push(row.map_err(|e| anyhow!("架電数の照合を読めません（{}）", sqlite_reason(&e)))?);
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

// ---------------------------------------------------------------------------
// ファイルを書く
// ---------------------------------------------------------------------------

/// 2 つのファイルを書く（見出し → 行の順。行の区切りは `\n`）。
fn write_all(out_dir: &Path, rows: &[CheckRow], flagged: &[FlaggedDay]) -> Result<()> {
    fs::create_dir_all(out_dir).map_err(|_| anyhow!("出力先を作成できません"))?;

    let check_lines: Vec<String> = rows.iter().map(check_line).collect();
    write_csv(
        &out_dir.join(FILE_NAMES[0]),
        CALLS_CHECK_HEADER,
        &check_lines,
    )?;

    let flagged_lines: Vec<String> = flagged.iter().map(flagged_day_line).collect();
    write_csv(
        &out_dir.join(FILE_NAMES[1]),
        CALLS_CHECK_DAYS_HEADER,
        &flagged_lines,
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

// ---------------------------------------------------------------------------
// 単体テスト（DB を使わない）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 割合は小数1桁に四捨五入する() {
        assert_eq!(hubspot_per_zoom_pct(0, 5), None);
        assert_eq!(hubspot_per_zoom_pct(13, 12).as_deref(), Some("92.3"));
        assert_eq!(hubspot_per_zoom_pct(12, 2).as_deref(), Some("16.7"));
        assert_eq!(hubspot_per_zoom_pct(7, 2).as_deref(), Some("28.6"));
        assert_eq!(hubspot_per_zoom_pct(25, 14).as_deref(), Some("56.0"));
        assert_eq!(hubspot_per_zoom_pct(8, 0).as_deref(), Some("0.0"));
        assert_eq!(hubspot_per_zoom_pct(10, 10).as_deref(), Some("100.0"));
        // ちょうど .05 は切り上げる（12.5% は 12.5、12.25% は 12.3）。
        assert_eq!(hubspot_per_zoom_pct(8, 1).as_deref(), Some("12.5"));
        assert_eq!(hubspot_per_zoom_pct(400, 49).as_deref(), Some("12.3"));
    }

    #[test]
    fn 印の付いた行だけが日ごとの明細になる() {
        let days = vec![
            MemberDay {
                day: "2027-01-05".to_string(),
                member_id: None,
                unit_id: None,
                department: None,
                zoom_calls: 1,
                hubspot_calls: 0,
                matched: 0,
                zoom_only: 1,
                hubspot_only: 0,
            },
            MemberDay {
                day: "2027-01-05".to_string(),
                member_id: Some("m-002".to_string()),
                unit_id: Some("u-fs-1".to_string()),
                department: Some("fs".to_string()),
                zoom_calls: 10,
                hubspot_calls: 10,
                matched: 0,
                zoom_only: 10,
                hubspot_only: 10,
            },
        ];

        // min_calls = 20 なら、印が付くのは担当不明の 1 行だけ。
        let (rows, flagged) = summarize(&days, 20);
        assert_eq!(flagged.len(), 1);
        assert_eq!(flagged[0].member_id, None);
        assert_eq!(flagged[0].flag, "unmapped");
        // m-002 の行は member・unit・department の 3 つに入り、担当不明の行は unmapped だけに入る。
        let scopes: Vec<(&str, Option<&str>)> = rows
            .iter()
            .map(|row| (row.scope_type, row.scope_id.as_deref()))
            .collect();
        assert_eq!(
            scopes,
            vec![
                ("member", Some("m-002")),
                ("unit", Some("u-fs-1")),
                ("department", Some("fs")),
                ("unmapped", None),
            ]
        );
        assert_eq!(rows[0].member_days, 1);
        assert_eq!(rows[0].member_days_flagged, 0);
        assert_eq!(rows[3].member_days, 1);
        assert_eq!(rows[3].member_days_flagged, 1);
    }
}
