//! 目標の案 (`src/flow/drafts/targets.rs`) と 1on1 の材料 (`one_on_one.rs`) に渡す、実績の読み取り。読むだけ。

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Result};
use chrono::NaiveDate;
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
    /// 実績が 1 件でもある月 (YYYY-MM、古い順)
    pub months: Vec<String>,
    pub totals: [u64; 5],
    /// HubSpot の担当者の番号
    pub owners: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Actuals {
    /// 取り込みの抜けている期間 (両端の日を含む)。空なら全部の日が済んでいる
    pub missing: Vec<(NaiveDate, NaiveDate)>,
    /// 部門ごとの、目標の月の初日に所属があるのに、期間の実績が 1 件も無い人の数
    pub no_actuals: BTreeMap<String, u64>,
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

/// `[from, to)` の実績を、HubSpot の担当者の番号ごとに返す。取り込みがその期間の全部の日には
/// 済んでいなければ `None`。対応の無い担当者は入らない (0 件とは区別する)
pub fn read_by_owner(
    path: &Path,
    from: &str,
    to: &str,
) -> Result<Option<HashMap<String, [u64; 5]>>> {
    let conn = open_readonly(path)?;
    let bad = |e: rusqlite::Error| anyhow!("実績を読めません（{}）", sqlite_reason(&e));
    if !missing_days(&conn, from, to)?.is_empty() {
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

/// `[from, to)` のうち、取り込みの抜けている期間。元 (HubSpot と Zoom) のどちらかが済んでいない日を抜けとする
fn missing_days(
    conn: &rusqlite::Connection,
    from: &str,
    to: &str,
) -> Result<Vec<(NaiveDate, NaiveDate)>> {
    let bad = |e: rusqlite::Error| anyhow!("実績を読めません（{}）", sqlite_reason(&e));
    let (from, to): (NaiveDate, NaiveDate) = (from.parse()?, to.parse()?);
    let mut stmt = conn
        .prepare("SELECT source, since, until FROM ops_handoff_imports")
        .map_err(bad)?;
    let done: Vec<(String, NaiveDate, NaiveDate)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(bad)?
        .collect::<rusqlite::Result<Vec<(String, String, String)>>>()
        .map_err(bad)?
        .into_iter()
        .map(|(s, a, b)| Ok((s, a.parse()?, b.parse()?)))
        .collect::<Result<_>>()?;
    Ok(gaps(&done, from, to))
}

/// 取り込みの台帳 (元, 始まり, 終わり) から、`[from, to)` のうち、どちらかの元が済んでいない期間を出す
pub fn gaps(
    done: &[(String, NaiveDate, NaiveDate)],
    from: NaiveDate,
    to: NaiveDate,
) -> Vec<(NaiveDate, NaiveDate)> {
    let mut out: Vec<(NaiveDate, NaiveDate)> = Vec::new();
    for day in from.iter_days().take_while(|d| *d < to) {
        let ok = ["hubspot", "zoom_phone"].iter().all(|s| {
            done.iter()
                .any(|(x, a, b)| x == s && *a <= day && day <= *b)
        });
        if ok {
            continue;
        }
        match out.last_mut() {
            Some((_, last)) if last.succ_opt() == Some(day) => *last = day,
            _ => out.push((day, day)),
        }
    }
    out
}

/// `[from, to)` (YYYY-MM-DD) の人ごとの実績。所属は `month_start` (目標の月の初日) のもの
pub fn read_actuals(path: &Path, from: &str, to: &str, month_start: &str) -> Result<Actuals> {
    let conn = open_readonly(path)?;
    let bad = |e: rusqlite::Error| anyhow!("実績を読めません（{}）", sqlite_reason(&e));
    let missing = missing_days(&conn, from, to)?;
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
        missing,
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
                    months: vec![],
                    totals,
                    owners: vec![],
                },
            ))
        };
        let (month, mut m) = row().map_err(bad)?;
        if m.totals.iter().all(|t| *t == 0) {
            continue;
        }
        m.months.push(month.clone());
        let key = (m.department.clone(), month);
        if !out.months.contains(&key) {
            out.months.push(key);
        }
        match out.members.last_mut() {
            Some(last) if last.member_id == m.member_id => {
                last.months.append(&mut m.months);
                for (a, b) in last.totals.iter_mut().zip(m.totals) {
                    *a += b;
                }
            }
            _ => out.members.push(m),
        }
    }
    let mut stmt = conn
        .prepare(
            "SELECT external_id, member_id FROM ops_member_identities WHERE source = 'hubspot_owner'",
        )
        .map_err(bad)?;
    let owners: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(bad)?
        .collect::<rusqlite::Result<_>>()
        .map_err(bad)?;
    for (owner, id) in owners {
        if let Some(m) = out.members.iter_mut().find(|m| m.member_id == id) {
            m.owners.push(owner);
        }
    }
    let mut stmt = conn
        .prepare(
            "SELECT s.member_id, u.department
             FROM ops_unit_memberships s
             JOIN ops_units u ON u.unit_id = s.unit_id
             JOIN ops_members p ON p.member_id = s.member_id
             WHERE s.valid_from <= ?1 AND (s.valid_to IS NULL OR s.valid_to > ?1)
               AND (p.left_on IS NULL OR p.left_on > ?1)",
        )
        .map_err(bad)?;
    let current: Vec<(String, String)> = stmt
        .query_map(params![month_start], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(bad)?
        .collect::<rusqlite::Result<_>>()
        .map_err(bad)?;
    for (id, department) in current {
        if !out.members.iter().any(|m| m.member_id == id) {
            *out.no_actuals.entry(department).or_default() += 1;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn import(conn: &rusqlite::Connection, source: &str, since: &str, until: &str) {
        conn.execute(
            "INSERT INTO ops_handoff_imports VALUES (?1, ?2, ?3, 'x', 'x', 'x')",
            params![source, since, until],
        )
        .unwrap();
    }

    #[test]
    fn 取り込みの間が空いていれば抜けた日を返す() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(include_str!("migrations/0018_handoff_imports.sql"))
            .unwrap();
        let d = |s: &str| s.parse::<NaiveDate>().unwrap();
        let gaps = |c: &rusqlite::Connection| missing_days(c, "2026-09-01", "2026-12-01").unwrap();
        assert_eq!(gaps(&conn), [(d("2026-09-01"), d("2026-11-30"))]);
        for s in ["hubspot", "zoom_phone"] {
            import(&conn, s, "2026-09-01", "2026-09-30");
            import(&conn, s, "2026-11-01", "2026-12-28");
        }
        assert_eq!(gaps(&conn), [(d("2026-10-01"), d("2026-10-31"))]);
        // 片方の元だけが抜けていても、抜けとして出す
        import(&conn, "hubspot", "2026-10-01", "2026-10-31");
        import(&conn, "zoom_phone", "2026-09-28", "2026-10-20");
        assert_eq!(gaps(&conn), [(d("2026-10-21"), d("2026-10-31"))]);
        import(&conn, "zoom_phone", "2026-10-21", "2026-10-31");
        assert!(gaps(&conn).is_empty());
    }
}
