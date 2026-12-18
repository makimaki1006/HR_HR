//! 期間の合計（report）。
//!
//! RL01 のビュー（`ops_v_member_daily_metrics` / `ops_v_unit_daily_metrics`）の 9 指標を、
//! 業務日の範囲（両端を含む）で合計する。

use anyhow::{anyhow, bail, Result};
use rusqlite::{Connection, ToSql};

use super::consumption::parse_day;
use super::db::sqlite_reason;

/// 合計する範囲。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportScope {
    /// 1 人（`member_id`）。
    Member(String),
    /// 1 ユニット（`unit_id`）。
    Unit(String),
    /// メンバー全員分。
    All,
}

/// 返す指標と、その順番（RL01 のビューの列の順）。
const METRICS: [&str; 9] = [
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

/// `from` から `to` まで（両端を含む）の 9 指標の合計を、RL01 のビューの列の順で返す。
///
/// - `from`・`to` は業務日 `YYYY-MM-DD`（形が違えばエラー）。`from` が `to` より後ならエラー
///   （範囲が逆になったまま全部 0 を返すと、入力の誤りに気づきにくいため）。
/// - 範囲に行が無ければ 0 を返す（存在しないメンバー・ユニットも 0）。
pub fn period_totals(
    conn: &Connection,
    from: &str,
    to: &str,
    scope: ReportScope,
) -> Result<Vec<(String, i64)>> {
    let from_day = parse_day(from)?;
    let to_day = parse_day(to)?;
    if from_day > to_day {
        bail!("--from が --to より後です（from <= to で指定してください）");
    }
    let from = from_day.format("%Y-%m-%d").to_string();
    let to = to_day.format("%Y-%m-%d").to_string();

    // ビューと列の名前はここで決めた固定の値だけ（入力は束縛変数で渡す）。
    let (view, scope_column, scope_id) = match &scope {
        ReportScope::Member(member_id) => (
            "ops_v_member_daily_metrics",
            Some("member_id"),
            Some(member_id),
        ),
        ReportScope::Unit(unit_id) => ("ops_v_unit_daily_metrics", Some("unit_id"), Some(unit_id)),
        ReportScope::All => ("ops_v_member_daily_metrics", None, None),
    };
    let sums = METRICS
        .iter()
        .map(|metric| format!("COALESCE(SUM({metric}), 0)"))
        .collect::<Vec<_>>()
        .join(", ");
    let filter = match scope_column {
        Some(column) => format!(" AND {column} = ?3"),
        None => String::new(),
    };
    let sql = format!("SELECT {sums} FROM {view} WHERE day >= ?1 AND day <= ?2{filter}");

    let mut args: Vec<&dyn ToSql> = vec![&from, &to];
    if let Some(scope_id) = scope_id {
        args.push(scope_id);
    }

    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| anyhow!("合計を準備できません（{}）", sqlite_reason(&e)))?;
    let row = stmt
        .query_row(args.as_slice(), |row| {
            let mut totals = Vec::with_capacity(METRICS.len());
            for i in 0..METRICS.len() {
                totals.push(row.get::<_, i64>(i)?);
            }
            Ok(totals)
        })
        .map_err(|e| anyhow!("合計を読めません（{}）", sqlite_reason(&e)))?;

    Ok(METRICS
        .iter()
        .zip(row)
        .map(|(metric, total)| (metric.to_string(), total))
        .collect())
}
