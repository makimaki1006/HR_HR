//! 満了のあとに別の取引として作った継続を、元の契約の取引に結び付ける（RL45）。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL45-renewal-carry-over.md`
//!
//! 結び付けは `ops_deal_links`（`link_type = 'renewal'`、`from` = 元の取引、`to` = 継続の取引）に持つ。
//! ここで作る行は `source = 'derived'` で、流すたびに作り直す（受け渡しから来た行は変えない）。

use anyhow::{anyhow, bail, Result};
use chrono::{Duration, NaiveDate};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};

use super::cs_export::expiration_date;
use super::time;

/// ここで作った結び付けの印（`ops_deal_links.source`）。
const SOURCE: &str = "derived";

/// CS の案件がある取引（契約の期間が読めるもの）。
#[derive(Debug, Clone)]
struct Contract {
    deal_id: i64,
    company_id: i64,
    contract_type: String,
    start: NaiveDate,
    expiration: NaiveDate,
}

struct Rule {
    renewal_types: Vec<String>,
    origin_last_types: Vec<String>,
    before_days: i64,
    after_days: i64,
}

/// 継続の取引の記録のうち、元の契約の継続として数えるものの決まり。
pub(crate) struct Carry {
    /// 元の契約の案件。
    pub(crate) origin_engagement_id: i64,
    /// この業務日（含む）までの記録は、元の契約の継続。
    pub(crate) until: String,
    /// 元の契約の満了日の `watch.r12_due_days` 日前。この日以降に閉じた回だけを、この満了で閉じた回とみなす。
    pub(crate) closing_from: String,
}

fn setting(conn: &Connection, key: &str) -> Result<String> {
    conn.query_row(
        "SELECT value FROM ops_settings WHERE key = ?1",
        params![key],
        |row| row.get::<_, String>(0),
    )
    .optional()?
    .ok_or_else(|| anyhow!("設定 {key} がありません。init-db を流してください"))
}

fn days(conn: &Connection, key: &str) -> Result<i64> {
    match setting(conn, key)?.trim().parse::<i64>() {
        Ok(value) if (0..=36_500).contains(&value) => Ok(value),
        _ => bail!("設定 {key} の形が違います（0 以上の整数で指定してください）"),
    }
}

/// 契約種別の比べ方は半角の空白を無視する（FS の成約から外す種別と同じ）。
fn normalized(text: &str) -> String {
    text.replace(' ', "")
}

fn types(conn: &Connection, key: &str) -> Result<Vec<String>> {
    Ok(setting(conn, key)?
        .split(',')
        .map(normalized)
        .filter(|t| !t.is_empty())
        .collect())
}

fn day(value: Option<&str>) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(&expiration_date(value), "%Y-%m-%d").ok()
}

/// 継続の取引ごとに元の取引を 1 つ選ぶ（`(元, 継続)`）。
///
/// 候補: 同じ会社で、契約開始日が継続の取引より前、継続の契約開始日が満了日の
/// `before_days` 日前から `after_days` 日後まで。
/// 1. 近い順（後に回す種別でない → 日数の差 → 契約開始日の遅い順 → 取引の順）に、まだ継続の付いていない
///    元から 1 対 1 で選ぶ。
/// 2. 余った継続の取引は、先に付けた組を付け替えれば 1 対 1 になるなら付け替える。
/// 3. それでも余るもの（契約を分けたもの）は、いちばん近い元に重ねて付ける。
///
/// `fixed` は受け渡しから来た結び付け（`(元, 継続)`）。その継続の取引は選ばず、その元は使用済みとする。
fn choose(contracts: &[Contract], fixed: &[(i64, i64)], rule: &Rule) -> Vec<(i64, i64)> {
    let fixed_origins: HashSet<i64> = fixed.iter().map(|(origin, _)| *origin).collect();
    let fixed_renewals: HashSet<i64> = fixed.iter().map(|(_, renewal)| *renewal).collect();
    let mut by_company: HashMap<i64, Vec<&Contract>> = HashMap::new();
    for contract in contracts {
        by_company
            .entry(contract.company_id)
            .or_default()
            .push(contract);
    }
    let mut pairs = Vec::new();
    for renewal in contracts {
        if fixed_renewals.contains(&renewal.deal_id)
            || !rule.renewal_types.contains(&renewal.contract_type)
        {
            continue;
        }
        for origin in &by_company[&renewal.company_id] {
            let gap = (renewal.start - origin.expiration).num_days();
            if origin.deal_id == renewal.deal_id
                || origin.start >= renewal.start
                || gap < -rule.before_days
                || gap > rule.after_days
            {
                continue;
            }
            let last = rule.origin_last_types.contains(&origin.contract_type);
            pairs.push((
                (
                    last,
                    gap.abs(),
                    std::cmp::Reverse(origin.start),
                    origin.deal_id,
                    renewal.deal_id,
                ),
                origin.deal_id,
                renewal.deal_id,
            ));
        }
    }
    pairs.sort();
    // 継続の取引ごとの候補（近い順）と、継続の取引の順（いちばん近い候補の順）。
    let mut candidates: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut order = Vec::new();
    let mut taken: HashMap<i64, i64> = HashMap::new(); // 元 → 継続
    let mut matched = HashSet::new();
    for &(_, origin, renewal) in &pairs {
        let list = candidates.entry(renewal).or_default();
        if list.is_empty() {
            order.push(renewal);
        }
        list.push(origin);
        if !matched.contains(&renewal)
            && !fixed_origins.contains(&origin)
            && !taken.contains_key(&origin)
        {
            taken.insert(origin, renewal);
            matched.insert(renewal);
        }
    }
    let mut extra = Vec::new();
    for renewal in order.into_iter().filter(|r| !matched.contains(r)) {
        let mut visited = fixed_origins.clone();
        if !reassign(renewal, &candidates, &mut taken, &mut visited) {
            extra.push((candidates[&renewal][0], renewal));
        }
    }
    let mut out: Vec<(i64, i64)> = taken.into_iter().chain(extra).collect();
    out.sort_unstable();
    out
}

/// `renewal` に元を 1 つ付ける。候補がふさがっていれば、その相手を別の候補へ付け替える。
/// 1 対 1 のまま付けられたら true（付けられなければ何も変えない）。
fn reassign(
    renewal: i64,
    candidates: &HashMap<i64, Vec<i64>>,
    taken: &mut HashMap<i64, i64>,
    visited: &mut HashSet<i64>,
) -> bool {
    for &origin in &candidates[&renewal] {
        if !visited.insert(origin) {
            continue;
        }
        let free = match taken.get(&origin).copied() {
            None => true,
            Some(other) => reassign(other, candidates, taken, visited),
        };
        if free {
            taken.insert(origin, renewal);
            return true;
        }
    }
    false
}

fn contracts(conn: &Connection) -> Result<Vec<Contract>> {
    let mut stmt = conn.prepare(
        "SELECT d.deal_id, d.company_id, t.value, s.value, x.value
           FROM ops_cs_engagements e
           JOIN ops_deals d ON d.deal_id = e.deal_id
           JOIN ops_deal_properties s ON s.deal_id = d.deal_id AND s.name = 'contract_start_date'
           JOIN ops_deal_properties x ON x.deal_id = d.deal_id AND x.name = 'contract_expiration_date'
           LEFT JOIN ops_deal_properties t ON t.deal_id = d.deal_id AND t.name = 'contract_type'
          WHERE d.company_id IS NOT NULL
          ORDER BY d.deal_id",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<String>>(4)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (deal_id, company_id, contract_type, start, expiration) = row?;
        let (Some(start), Some(expiration)) = (day(start.as_deref()), day(expiration.as_deref()))
        else {
            continue;
        };
        out.push(Contract {
            deal_id,
            company_id,
            contract_type: normalized(&contract_type.unwrap_or_default()),
            start,
            expiration,
        });
    }
    Ok(out)
}

/// 結び付けを作り直す（呼び出し側のトランザクションの中で）。何度流しても同じ。
pub(crate) fn rebuild(conn: &Connection) -> Result<()> {
    let rule = Rule {
        renewal_types: types(conn, "cs.renewal_deal_contract_types")?,
        origin_last_types: types(conn, "cs.renewal_origin_last_contract_types")?,
        before_days: days(conn, "cs.renewal_deal_before_days")?,
        after_days: days(conn, "cs.renewal_deal_after_days")?,
    };
    conn.execute(
        "DELETE FROM ops_deal_links WHERE link_type = 'renewal' AND source = ?1",
        params![SOURCE],
    )?;
    // 受け渡しから来た結び付けがある継続の取引は、それを正とする。
    let mut stmt = conn.prepare(
        "SELECT from_deal_id, to_deal_id FROM ops_deal_links WHERE link_type = 'renewal'",
    )?;
    let fixed = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(i64, i64)>>>()?;
    for (origin, renewal) in choose(&contracts(conn)?, &fixed, &rule) {
        conn.execute(
            "INSERT INTO ops_deal_links (from_deal_id, to_deal_id, link_type, source)
             VALUES (?1, ?2, 'renewal', ?3)",
            params![origin, renewal, SOURCE],
        )?;
    }
    Ok(())
}

/// 継続の取引（`hubspot_deal_id`）ごとの、記録を元の契約に数える決まり。
///
/// `until` は、継続の取引の契約開始日と作成日（日本時間）の遅い方。それより後の記録は、
/// 継続の取引そのものの満了に向けた継続 MTG なので移さない。
pub(crate) fn carries(conn: &Connection) -> Result<HashMap<String, Carry>> {
    let mut stmt = conn.prepare(
        "SELECT d.hubspot_deal_id, o.engagement_id, d.created_at, s.value, x.value
           FROM ops_deal_links l
           JOIN ops_cs_engagements o ON o.deal_id = l.from_deal_id
           JOIN ops_deals d ON d.deal_id = l.to_deal_id
           JOIN ops_deal_properties s ON s.deal_id = l.to_deal_id AND s.name = 'contract_start_date'
           JOIN ops_deal_properties x ON x.deal_id = l.from_deal_id AND x.name = 'contract_expiration_date'
          WHERE l.link_type = 'renewal' AND d.hubspot_deal_id IS NOT NULL
          ORDER BY l.to_deal_id, l.from_deal_id DESC",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<String>>(4)?,
        ))
    })?;
    let due = days(conn, "watch.r12_due_days")?;
    let mut out = HashMap::new();
    for row in rows {
        let (deal, origin_engagement_id, created_at, start, expiration) = row?;
        let (Some(start), Some(expiration)) = (day(start.as_deref()), day(expiration.as_deref()))
        else {
            continue;
        };
        out.insert(
            deal,
            Carry {
                origin_engagement_id,
                until: start.to_string().max(time::jst_date(&created_at)?),
                closing_from: (expiration - Duration::days(due)).to_string(),
            },
        );
    }
    Ok(out)
}
