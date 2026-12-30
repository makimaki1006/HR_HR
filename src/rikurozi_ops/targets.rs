//! 目標の案 (`src/flow/drafts/targets.rs`) と 1on1 の材料 (`one_on_one.rs`) に渡す、実績の読み取り。読むだけ。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Result};
use rusqlite::params;

use super::db::sqlite_reason;
use super::readonly::open_readonly;

/// 目標にする 5 つの指標 (`ops_metrics.metric` の名前と、人に見せる名前)
pub const METRICS: [(&str, &str); 5] = [
    ("calls", "架電"),
    ("contacts", "接触"),
    ("appointments", "アポ"),
    ("meetings_held", "商談"),
    ("won", "成約"),
];

/// 1 人の、期間を通した実績と今の所属
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemberActual {
    pub member_id: String,
    pub name: String,
    /// `fs` / `bpo` / `cs`
    pub department: String,
    /// 目標の月の初日の所属 (無ければ空)
    pub unit_id: String,
    pub unit_name: String,
    /// 目標の月の初日には抜けている人
    pub left: bool,
    pub totals: [u64; 5],
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Actuals {
    /// 取り込みが済んだ最初の日・最後の日 (YYYY-MM-DD。1 回も取り込んでいなければ空)
    pub covered_from: String,
    pub covered_until: String,
    /// 部門ごとに、出来事が 1 件でもある月 (YYYY-MM)
    pub months: Vec<(String, String)>,
    pub members: Vec<MemberActual>,
}

/// 毎朝の数の DB の場所。環境変数 `RIKUROZI_OPS_DB_PATH` が無ければ `None` (推測の場所は見ない)
pub fn db_path_from_env() -> Option<PathBuf> {
    std::env::var(super::cli::ENV_DB_PATH)
        .ok()
        .filter(|p| !p.trim().is_empty())
        .map(PathBuf::from)
}

/// 取り込みが済んだ最初の日・最後の日 (無ければ空)。
/// 取り込みの元 (HubSpot と Zoom) の両方がそろっている期間だけを「済んだ」とみなす
fn coverage(conn: &rusqlite::Connection) -> rusqlite::Result<(String, String)> {
    conn.query_row(
        "SELECT IFNULL(MAX(s), ''), IFNULL(MIN(u), '') FROM (
           SELECT MIN(since) AS s, MAX(until) AS u FROM ops_handoff_imports GROUP BY source
         ) HAVING COUNT(*) = 2",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .or_else(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => Ok((String::new(), String::new())),
        e => Err(e),
    })
}

/// `[from, to)` の実績を、HubSpot の担当者の番号ごとに返す。取り込みがその期間の全部の日には
/// 済んでいなければ `None`。対応の無い担当者は入らない (0 件とは区別する)
pub fn read_by_owner(
    path: &Path,
    from: &str,
    to: &str,
) -> Result<Option<HashMap<String, [u64; 5]>>> {
    let conn = open_readonly(path)?;
    let bad = |e: rusqlite::Error| anyhow!("実績を読めません（{}）", sqlite_reason(&e));
    let (covered_from, covered_until) = coverage(&conn).map_err(bad)?;
    let covered: bool = conn
        .query_row(
            "SELECT ?1 <> '' AND ?1 <= ?2 AND ?3 >= date(?4, '-1 day')",
            params![covered_from, from, covered_until, to],
            |r| r.get(0),
        )
        .map_err(bad)?;
    if !covered {
        return Ok(None);
    }
    let mut stmt = conn
        .prepare(
            "WITH m AS (
               SELECT member_id, SUM(calls) AS a, SUM(contacts) AS b, SUM(appointments) AS c,
                      SUM(meetings_held) AS d, SUM(won) AS e
               FROM ops_v_member_daily_metrics
               WHERE day >= ?1 AND day < ?2
               GROUP BY 1
             )
             SELECT i.external_id, IFNULL(m.a, 0), IFNULL(m.b, 0), IFNULL(m.c, 0),
                    IFNULL(m.d, 0), IFNULL(m.e, 0)
             FROM ops_member_identities i
             LEFT JOIN m ON m.member_id = i.member_id
             WHERE i.source = 'hubspot_owner'",
        )
        .map_err(bad)?;
    let rows = stmt
        .query_map(params![from, to], |r| {
            let mut t = [0u64; 5];
            for (i, t) in t.iter_mut().enumerate() {
                *t = r.get::<_, i64>(1 + i)?.max(0) as u64;
            }
            Ok((r.get::<_, String>(0)?, t))
        })
        .map_err(bad)?;
    Ok(Some(rows.collect::<rusqlite::Result<_>>().map_err(bad)?))
}

/// `[from, to)` (YYYY-MM-DD) の人ごとの実績。所属は `month_start` (目標の月の初日) のもの
pub fn read_actuals(path: &Path, from: &str, to: &str, month_start: &str) -> Result<Actuals> {
    let conn = open_readonly(path)?;
    let bad = |e: rusqlite::Error| anyhow!("実績を読めません（{}）", sqlite_reason(&e));
    let (covered_from, covered_until) = coverage(&conn).map_err(bad)?;
    let mut stmt = conn
        .prepare(
            "WITH m AS (
               SELECT member_id, substr(day, 1, 7) AS month,
                      SUM(calls) AS a, SUM(contacts) AS b, SUM(appointments) AS c,
                      SUM(meetings_held) AS d, SUM(won) AS e
               FROM ops_v_member_daily_metrics
               WHERE day >= ?1 AND day < ?2 AND member_id IS NOT NULL
               GROUP BY 1, 2
             )
             SELECT m.member_id, m.month, p.display_name, COALESCE(u.department, p.department),
                    IFNULL(u.unit_id, ''), IFNULL(u.name, ''),
                    p.left_on IS NOT NULL AND p.left_on <= ?3,
                    m.a, m.b, m.c, m.d, m.e
             FROM m
             JOIN ops_members p ON p.member_id = m.member_id
             LEFT JOIN ops_unit_memberships s ON s.member_id = m.member_id
                  AND s.valid_from <= ?3 AND (s.valid_to IS NULL OR s.valid_to > ?3)
             LEFT JOIN ops_units u ON u.unit_id = s.unit_id
             ORDER BY m.member_id, m.month",
        )
        .map_err(bad)?;
    let mut rows = stmt.query(params![from, to, month_start]).map_err(bad)?;
    let mut out = Actuals {
        covered_from,
        covered_until,
        ..Actuals::default()
    };
    while let Some(r) = rows.next().map_err(bad)? {
        let row = || -> rusqlite::Result<(String, MemberActual)> {
            let mut totals = [0u64; 5];
            for (i, t) in totals.iter_mut().enumerate() {
                *t = r.get::<_, i64>(7 + i)?.max(0) as u64;
            }
            Ok((
                r.get(1)?,
                MemberActual {
                    member_id: r.get(0)?,
                    name: r.get(2)?,
                    department: r.get(3)?,
                    unit_id: r.get(4)?,
                    unit_name: r.get(5)?,
                    left: r.get(6)?,
                    totals,
                },
            ))
        };
        let (month, m) = row().map_err(bad)?;
        if m.totals.iter().all(|t| *t == 0) {
            continue;
        }
        let key = (m.department.clone(), month);
        if !out.months.contains(&key) {
            out.months.push(key);
        }
        match out.members.last_mut() {
            Some(last) if last.member_id == m.member_id => {
                for (a, b) in last.totals.iter_mut().zip(m.totals) {
                    *a += b;
                }
            }
            _ => out.members.push(m),
        }
    }
    Ok(out)
}
