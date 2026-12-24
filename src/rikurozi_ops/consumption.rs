//! リストの消化（配布の回ごと・見る日ごと）。
//!
//! 消化は配布の回の対象（`ops_list_batch_deals`。配った時点の取引）で数える。
//! 後から取引が増えたり、同じリストを翌月に配り直したりしても、
//! 過去の回の母数と消化率は変わらない（設計 §3.3）。
//!
//! 架電と取引の引き方は `0002_fs_progress.sql` の `ops_v_batch_outcomes` と同じ:
//! - 架電は外向きの `call` で、`source` はその架電の月に有効な `calls` の版のもの。
//! - 架電 1 本の取引は、次の順で最初に当たったもので決める（架電 1 本は取引 1 つにだけ付く）:
//!   1. 架電そのものの `deal_id`（`deal_via = 'direct'`）→ 直接
//!   2. `ops_call_matches` で対応した HubSpot の通話の `deal_id`（その通話の `deal_via = 'direct'`）→ 直接
//!   3. 架電そのものの `deal_id`（`deal_via = 'contact'`）→ コンタクト経由
//!   4. 対応した HubSpot の通話の `deal_id`（その通話の `deal_via = 'contact'`）→ コンタクト経由
//!   5. どれも無ければ取引なし
//! - コンタクト経由の取引も消化に数える（2026-12-18 の決定。RL02a）。
//!   `deals_contact_only` は、消化のうちコンタクト経由の架電だけがある取引（内訳）。
//!
//! DB を読む処理と、数をまとめる純粋な計算（`build_rows`）を分ける。
//!
//! 架電の読み方（RL19）: 回の取引から辿る。回ごとに DB の中の Zoom の通話を全部読んでから
//! 回の取引で絞る（旧い読み方）のではなく、初めに「架電そのものの取引が回の取引」と
//! 「照合した HubSpot の通話の取引が回の取引」の 2 つの道で候補の架電を見つけ、
//! その候補にだけ条件と式を当てる（`CALL_LINKS_SQL`）。`build_rows` が使う架電は変わらないので、結果は同じ。

use anyhow::{anyhow, bail, Result};
use chrono::{Duration, NaiveDate};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BTreeMap, BTreeSet};

use super::db::sqlite_reason;

/// 消化の 1 行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsumptionRow {
    /// `"member"` / `"unit"` / `"total"`。
    pub scope: String,
    /// member_id / unit_id / `"total"`。
    pub scope_id: String,
    /// 母数（配った時点の取引の数）。
    pub deals_total: i64,
    /// 期間内に架電があった取引の数（直接・コンタクト経由の両方）。
    pub deals_called: i64,
    /// `deals_called` のうち、コンタクト経由の架電だけがある取引の数（内訳）。
    pub deals_contact_only: i64,
}

/// 配布の回 `batch_id` の、見る日 `as_of` 時点の消化。
///
/// - `as_of` は業務日 `YYYY-MM-DD`（形が違えばエラー）。存在しない `batch_id` はエラー。
/// - 数える期間: `distributed_on` 以上、かつ「`closes_on`（NULL なら無し）」と
///   「`as_of` の翌日」の早い方より前。`as_of` が `distributed_on` より前なら期間は空。
/// - 並びは scope の `member` → `unit` → `total`、同じ scope の中は `scope_id` の昇順。
/// - 消化率は出さない（表示側で `deals_called / deals_total`）。
pub fn list_consumption(
    conn: &Connection,
    batch_id: i64,
    as_of: &str,
) -> Result<Vec<ConsumptionRow>> {
    list_consumption_inner(conn, batch_id, None, as_of)
}

/// 配布の回 `batch_id` の、数え始めの日 `from` から見る日 `as_of` までの消化（RL26）。
///
/// - `from` は業務日 `YYYY-MM-DD`（形が違えばエラー）。`as_of`・存在しない `batch_id` の扱いは
///   `list_consumption` と同じ。
/// - 数える期間の始まりは「`distributed_on` と `from` の遅い方」。終わりは `list_consumption` と同じ
///   （`closes_on`（NULL なら無し）と `as_of` の翌日の早い方）。期間が空なら架電は 0。
/// - 母数（`deals_total`）は `list_consumption` と同じく配った時点の取引（期間とは関係なく数える）。
/// - `from` が `distributed_on` より前なら、`list_consumption(conn, batch_id, as_of)` と同じ結果。
pub fn list_consumption_from(
    conn: &Connection,
    batch_id: i64,
    from: &str,
    as_of: &str,
) -> Result<Vec<ConsumptionRow>> {
    let from = parse_day(from)?;
    list_consumption_inner(conn, batch_id, Some(from), as_of)
}

/// `list_consumption` と `list_consumption_from` の本体（数える期間の始まりを `from` で受ける）。
///
/// `from` が `None` のときは `distributed_on` から数える（`list_consumption` の結果）。
fn list_consumption_inner(
    conn: &Connection,
    batch_id: i64,
    from: Option<NaiveDate>,
    as_of: &str,
) -> Result<Vec<ConsumptionRow>> {
    let as_of = parse_day(as_of)?;

    let batch: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT distributed_on, closes_on FROM ops_list_batches WHERE batch_id = ?1",
            params![batch_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|e| anyhow!("配布の回を読めません（{}）", sqlite_reason(&e)))?;
    let Some((distributed_on, closes_on)) = batch else {
        bail!("指定された配布の回がありません（batch_id = {batch_id}）");
    };
    let distributed_on = parse_day(&distributed_on)
        .map_err(|_| anyhow!("配布の回の distributed_on の形が違います"))?;
    let closes_on = match closes_on {
        Some(closes_on) => Some(
            parse_day(&closes_on).map_err(|_| anyhow!("配布の回の closes_on の形が違います"))?,
        ),
        None => None,
    };

    // 期間の始まり: distributed_on と from の遅い方（from が無ければ distributed_on）。
    let period_start = match from {
        Some(from) if from > distributed_on => from,
        _ => distributed_on,
    };

    // 期間の終わり（この日は含まない）: 締め日と「見る日の翌日」の早い方。
    let next_day = as_of + Duration::days(1);
    let period_end = match closes_on {
        Some(closes_on) if closes_on < next_day => closes_on,
        _ => next_day,
    };

    // 母数は配った時点の取引。期間とは関係なく、回に付いていれば数える。
    let targets = deal_targets(conn, batch_id)?;
    // 期間が空（配る前・締め日を過ぎた後・数え始めの日が終わる日より後）なら、架電は 1 件も入らない。
    let calls = if period_end <= period_start {
        Vec::new()
    } else {
        call_links(
            conn,
            batch_id,
            &period_start.format("%Y-%m-%d").to_string(),
            &period_end.format("%Y-%m-%d").to_string(),
        )?
    };

    Ok(build_rows(&targets, &calls))
}

/// 業務日 `YYYY-MM-DD` の形だけを受け付ける。それ以外はエラー。
///
/// Chrono の `parse_from_str` は桁がそろっていない値も読むので、先に桁と区切りを確かめる。
/// エラーに入力の本文は出さない（理由だけ）。
pub(crate) fn parse_day(s: &str) -> Result<NaiveDate> {
    let bytes = s.as_bytes();
    let shape_ok = bytes.len() == 10
        && [0, 1, 2, 3, 5, 6, 8, 9]
            .iter()
            .all(|&i| bytes[i].is_ascii_digit())
        && bytes[4] == b'-'
        && bytes[7] == b'-';
    if !shape_ok {
        bail!("業務日の形が違います（YYYY-MM-DD で指定してください）");
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .map_err(|_| anyhow!("業務日の形が違います（YYYY-MM-DD で指定してください）"))
}

/// 回の対象 1 件（配った時点の取引・相手・その日の所属ユニット）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DealTarget {
    pub(crate) deal_id: i64,
    /// 配った相手（全体に配ったなら NULL）。
    pub(crate) member_id: Option<String>,
    /// 配った相手の `distributed_on` の日の所属ユニット（決まらなければ NULL）。
    pub(crate) unit_id: Option<String>,
}

/// 期間内の架電 1 件が付ける取引。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CallLink {
    /// 架電した人（対応表に無ければ NULL）。
    pub(crate) member_id: Option<String>,
    /// 直接の関連で付いた取引。無ければ NULL。
    pub(crate) direct_deal_id: Option<i64>,
    /// コンタクト経由だけで付いた取引（直接の関連が無いとき）。無ければ NULL。
    pub(crate) contact_deal_id: Option<i64>,
}

/// 回の対象を読む（配った相手の `distributed_on` の日の所属ユニットつき）。
pub(crate) fn deal_targets(conn: &Connection, batch_id: i64) -> Result<Vec<DealTarget>> {
    let mut stmt = conn
        .prepare(
            "SELECT
               bd.deal_id,
               bd.member_id,
               (
                 SELECT m.unit_id
                 FROM ops_unit_memberships m
                 WHERE m.member_id = bd.member_id
                   AND m.valid_from <= b.distributed_on
                   AND (m.valid_to IS NULL OR b.distributed_on < m.valid_to)
                 ORDER BY m.valid_from DESC
                 LIMIT 1
               ) AS unit_id
             FROM ops_list_batch_deals bd
             JOIN ops_list_batches b ON b.batch_id = bd.batch_id
             WHERE bd.batch_id = ?1",
        )
        .map_err(|e| anyhow!("配布の対象を読めません（{}）", sqlite_reason(&e)))?;

    let rows = stmt
        .query_map(params![batch_id], |row| {
            Ok(DealTarget {
                deal_id: row.get(0)?,
                member_id: row.get(1)?,
                unit_id: row.get(2)?,
            })
        })
        .map_err(|e| anyhow!("配布の対象を読めません（{}）", sqlite_reason(&e)))?;

    let mut targets = Vec::new();
    for row in rows {
        targets.push(row.map_err(|e| anyhow!("配布の対象を読めません（{}）", sqlite_reason(&e)))?);
    }
    Ok(targets)
}

/// 回 `batch_id` の取引から辿った、期間 `[from, to)` の架電と、その架電が付ける取引を読む SQL。
///
/// 束縛する値: `?1` = `batch_id`、`?2` = 期間の始まり `from`、`?3` = 期間の終わり `to`（この日は含まない）。
///
/// 候補（`ops_activities.activity_id`）は、次の 2 つの道で見つかる架電だけ（`UNION` で重なりは 1 本にする）:
/// 1. 架電そのものの取引が回の取引（`a.deal_id IN (...)`。索引 `ops_activities_deal` で引く）
/// 2. 照合した HubSpot の通話の取引が回の取引（回の取引に付いた HubSpot の通話 `h` を
///    `ops_activities_deal` で引き、`ops_call_matches.hubspot_activity_id` の一意の索引で
///    Zoom の通話 `m.zoom_activity_id` を引く）
///
/// 候補の 1 本ずつに、今と同じ条件と式を当てる:
/// - 外向きの `call` で、期間は Zoom の通話 `a` の日で決める（`h` の日は見ない）。
/// - `ops_metric_definitions` の `metric = 'calls'`・`source = a.source`・有効な月の条件。
/// - `ops_call_matches` → `h` の LEFT JOIN と、`direct_deal_id`・`contact_deal_id` の `CASE`
///   （`direct` を先に、`a` を `h` より先に見る）。候補に入った理由（1 か 2）によらず、付け先はこの `CASE` で決める。
///
/// 結ぶ順は `CROSS JOIN` で決める（SQLite は `CROSS JOIN` の左右を入れ替えない）。
/// 候補 → `a` → `d` の順に後ろへ付ける。統計（`sqlite_stat1`）のある DB でも、回の取引から始まる計画になる
/// （道 2 も `h` を左・`m` を右にして、`ops_call_matches` を全部読む計画にならないようにする）。
pub(crate) const CALL_LINKS_SQL: &str = "WITH candidates AS (
  SELECT a.activity_id AS activity_id
  FROM ops_activities a
  WHERE a.deal_id IN (SELECT deal_id FROM ops_list_batch_deals WHERE batch_id = ?1)
  UNION
  SELECT m.zoom_activity_id AS activity_id
  FROM ops_activities h
  CROSS JOIN ops_call_matches m ON m.hubspot_activity_id = h.activity_id
  WHERE h.deal_id IN (SELECT deal_id FROM ops_list_batch_deals WHERE batch_id = ?1)
)
SELECT
  a.member_id,
  CASE
    WHEN a.deal_id IS NOT NULL AND a.deal_via = 'direct' THEN a.deal_id
    WHEN h.deal_id IS NOT NULL AND h.deal_via = 'direct' THEN h.deal_id
    ELSE NULL
  END AS direct_deal_id,
  CASE
    WHEN a.deal_id IS NOT NULL AND a.deal_via = 'direct' THEN NULL
    WHEN h.deal_id IS NOT NULL AND h.deal_via = 'direct' THEN NULL
    WHEN a.deal_id IS NOT NULL AND a.deal_via = 'contact' THEN a.deal_id
    WHEN h.deal_id IS NOT NULL AND h.deal_via = 'contact' THEN h.deal_id
    ELSE NULL
  END AS contact_deal_id
FROM candidates c
CROSS JOIN ops_activities a ON a.activity_id = c.activity_id
CROSS JOIN ops_metric_definitions d
  ON d.metric = 'calls'
 AND d.source = a.source
 AND d.valid_from_month <= substr(a.occurred_date, 1, 7)
 AND (d.valid_to_month IS NULL OR substr(a.occurred_date, 1, 7) < d.valid_to_month)
LEFT JOIN ops_call_matches m ON m.zoom_activity_id = a.activity_id
LEFT JOIN ops_activities h ON h.activity_id = m.hubspot_activity_id
WHERE a.activity_type = 'call'
  AND a.direction = 'outbound'
  AND a.occurred_date >= ?2
  AND a.occurred_date < ?3";

/// 回 `batch_id` の取引に付く、期間 `[from, to)` の架電と、その架電が付ける取引を読む。
///
/// 回の取引に当たらない架電は読まない（`build_rows` が使う架電は変わらないので、結果は前と同じ）。
fn call_links(conn: &Connection, batch_id: i64, from: &str, to: &str) -> Result<Vec<CallLink>> {
    let mut stmt = conn
        .prepare(CALL_LINKS_SQL)
        .map_err(|e| anyhow!("架電を読めません（{}）", sqlite_reason(&e)))?;

    let rows = stmt
        .query_map(params![batch_id, from, to], |row| {
            Ok(CallLink {
                member_id: row.get(0)?,
                direct_deal_id: row.get(1)?,
                contact_deal_id: row.get(2)?,
            })
        })
        .map_err(|e| anyhow!("架電を読めません（{}）", sqlite_reason(&e)))?;

    let mut calls = Vec::new();
    for row in rows {
        calls.push(row.map_err(|e| anyhow!("架電を読めません（{}）", sqlite_reason(&e)))?);
    }
    Ok(calls)
}

/// 回の対象と架電から、消化の行をまとめる（DB を使わない純粋な計算）。
///
/// - `member`: 配った相手ごと。母数はその人に配った取引、消化・コンタクト経由はその人の架電。
///   `member_id` が NULL の対象は member の行に入れない。
/// - `unit`: 配った相手の `distributed_on` の日の所属ユニットごと。母数はそのユニットの人に配った取引、
///   消化・コンタクト経由は誰の架電でも（同じ取引に何人かけても 1 件）。
/// - `total`: その回の全部の取引。消化は誰の架電でも（担当者が分からない架電も含む）。
///
/// 消化（`deals_called`）は、直接の関連とコンタクト経由の **両方** の架電で数える（RL02a）。
/// コンタクト経由の内訳（`deals_contact_only`）は、架電があった取引のうち、コンタクト経由の架電があり、
/// 直接の関連の架電が無い取引の数。member の行は「その人の架電」で、unit・total は「誰の架電でも」で判定する。
/// そのため member の行の合計は unit の行の数より大きくなりうる
/// （同じ取引に、別の人が直接の架電をしているとき、その人の行ではコンタクト経由だけのまま）。
pub(crate) fn build_rows(targets: &[DealTarget], calls: &[CallLink]) -> Vec<ConsumptionRow> {
    let deal_ids: BTreeSet<i64> = targets.iter().map(|t| t.deal_id).collect();

    let mut called_any: BTreeSet<i64> = BTreeSet::new();
    let mut contact_any: BTreeSet<i64> = BTreeSet::new();
    let mut direct_any: BTreeSet<i64> = BTreeSet::new();
    let mut called_by_member: BTreeMap<&str, BTreeSet<i64>> = BTreeMap::new();
    let mut contact_by_member: BTreeMap<&str, BTreeSet<i64>> = BTreeMap::new();
    let mut direct_by_member: BTreeMap<&str, BTreeSet<i64>> = BTreeMap::new();

    for call in calls {
        let direct = call.direct_deal_id.filter(|id| deal_ids.contains(id));
        let contact = call.contact_deal_id.filter(|id| deal_ids.contains(id));
        // 消化は直接・コンタクト経由の両方で数える。
        for deal_id in [direct, contact].into_iter().flatten() {
            called_any.insert(deal_id);
            if let Some(member_id) = call.member_id.as_deref() {
                called_by_member
                    .entry(member_id)
                    .or_default()
                    .insert(deal_id);
            }
        }
        if let Some(deal_id) = contact {
            contact_any.insert(deal_id);
            if let Some(member_id) = call.member_id.as_deref() {
                contact_by_member
                    .entry(member_id)
                    .or_default()
                    .insert(deal_id);
            }
        }
        if let Some(deal_id) = direct {
            direct_any.insert(deal_id);
            if let Some(member_id) = call.member_id.as_deref() {
                direct_by_member
                    .entry(member_id)
                    .or_default()
                    .insert(deal_id);
            }
        }
    }

    let mut rows = Vec::new();

    let mut by_member: BTreeMap<&str, BTreeSet<i64>> = BTreeMap::new();
    for target in targets {
        if let Some(member_id) = target.member_id.as_deref() {
            by_member
                .entry(member_id)
                .or_default()
                .insert(target.deal_id);
        }
    }
    for (member_id, deals) in &by_member {
        rows.push(row(
            "member",
            member_id,
            deals,
            called_by_member.get(member_id),
            contact_by_member.get(member_id),
            direct_by_member.get(member_id),
        ));
    }

    let mut by_unit: BTreeMap<&str, BTreeSet<i64>> = BTreeMap::new();
    for target in targets {
        if let Some(unit_id) = target.unit_id.as_deref() {
            by_unit.entry(unit_id).or_default().insert(target.deal_id);
        }
    }
    for (unit_id, deals) in &by_unit {
        rows.push(row(
            "unit",
            unit_id,
            deals,
            Some(&called_any),
            Some(&contact_any),
            Some(&direct_any),
        ));
    }

    rows.push(row(
        "total",
        "total",
        &deal_ids,
        Some(&called_any),
        Some(&contact_any),
        Some(&direct_any),
    ));

    rows
}

/// 1 行を作る。`deals` が母数、`called` が架電があった取引、`contact` がコンタクト経由の取引、
/// `direct` が直接の関連の取引。
fn row(
    scope: &str,
    scope_id: &str,
    deals: &BTreeSet<i64>,
    called: Option<&BTreeSet<i64>>,
    contact: Option<&BTreeSet<i64>>,
    direct: Option<&BTreeSet<i64>>,
) -> ConsumptionRow {
    let contains = |set: Option<&BTreeSet<i64>>, deal_id: &i64| {
        set.map(|set| set.contains(deal_id)).unwrap_or(false)
    };
    let deals_called = deals.iter().filter(|id| contains(called, id)).count() as i64;
    // 内訳: 架電があった取引のうち、コンタクト経由の架電があり、直接の関連の架電が無いもの。
    let deals_contact_only = deals
        .iter()
        .filter(|id| contains(called, id) && contains(contact, id) && !contains(direct, id))
        .count() as i64;

    ConsumptionRow {
        scope: scope.to_string(),
        scope_id: scope_id.to_string(),
        deals_total: deals.len() as i64,
        deals_called,
        deals_contact_only,
    }
}
