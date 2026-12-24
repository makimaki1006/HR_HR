//! Zoom Phone の架電と HubSpot の通話の照合（`ops_call_matches`）。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL04-funnel-derivation-and-call-matching.md`
//! 設計: `docs/architecture/rikurozi-ops-data-foundation.md` §3.4
//!
//! 構成:
//! - 純粋な計算（候補の組・決め方）: DB を使わない。単体テストで確かめる。
//! - DB への読み書き: 1 トランザクション。既存の対応は消さない・変えない。
//!
//! 照合で架電の `deal_id` は書き換えない（取引は照合の表からたどる。RL02 の消化もそうしている）。

use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use rusqlite::{params, Connection};
use std::collections::{HashMap, HashSet};

use super::time;

/// 照合の結果。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MatchSummary {
    /// 新しく対応させた数。
    pub matched: i64,
    /// 決めきれずに付けなかった Zoom 側の数。
    pub ambiguous: i64,
}

/// 候補とする時間差（秒）。ちょうど 180 秒は入る。
const WINDOW_SEC: i64 = 180;

/// `ops_call_matches.method`。
const METHOD: &str = "tail9_3min:v1";

/// 照合の対象の通話 1 本。
#[derive(Debug, Clone)]
struct Call {
    activity_id: i64,
    member_id: String,
    tail: String,
    occurred_at: DateTime<Utc>,
    deal_id: Option<i64>,
}

/// 候補の組（Zoom 側の架電 1 本と HubSpot 側の通話 1 本）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Pair {
    /// 開始時刻の差（秒）。
    diff: i64,
    zoom_activity_id: i64,
    hubspot_activity_id: i64,
    /// HubSpot 側の通話に付いた取引。
    hubspot_deal_id: Option<i64>,
}

// ---------------------------------------------------------------------------
// 公開する関数
// ---------------------------------------------------------------------------

/// 外向きの通話のうち、まだ対応が付いていないものを照合する。
///
/// - 同じ人・同じ相手番号（末尾 9 桁）・開始時刻の差が 180 秒以内（ちょうど 180 秒は入る）の組が候補。
/// - 候補の組を (差の秒数, Zoom 側の activity_id, HubSpot 側の activity_id) の小さい順に並べ、
///   両方ともまだ使っていなければ対応させる。1 本は 1 本にだけ。
/// - 決めきれない組は付けない（`ambiguous`）。HubSpot 側の候補はほかの架電に使える。
/// - 既存の対応は消さない・変えない。
pub fn match_calls(conn: &mut Connection, now: &str) -> Result<MatchSummary> {
    // 何も書かないうちに、時刻の形を確かめる。
    time::parse_utc(now)?;

    let tx = conn.transaction()?;
    let zoom = load_targets(&tx, "zoom_phone", true)?;
    let hubspot = load_targets(&tx, "hubspot", false)?;
    let (matched, ambiguous) = decide(&candidate_pairs(&zoom, &hubspot));

    {
        let mut stmt = tx.prepare_cached(
            "INSERT INTO ops_call_matches (zoom_activity_id, hubspot_activity_id, method, matched_at)
             VALUES (?1, ?2, ?3, ?4)",
        )?;
        for (zoom_activity_id, hubspot_activity_id) in &matched {
            stmt.execute(params![zoom_activity_id, hubspot_activity_id, METHOD, now])?;
        }
    }
    tx.commit()?;

    Ok(MatchSummary {
        matched: matched.len() as i64,
        ambiguous: ambiguous.len() as i64,
    })
}

// ---------------------------------------------------------------------------
// 純粋な計算（DB を使わない）
// ---------------------------------------------------------------------------

/// 候補の組を作る。差は絶対値（どちらが先でも同じ）。
///
/// 照合できない架電が溜まっても比べる組が増えすぎないよう、先に (member_id, counterpart_tail) で
/// HubSpot 側をまとめ、その中を時刻順に並べてから、窓（前後 180 秒）に入る範囲だけを比べる。
/// できる候補の組と並び順は、総当たりで比べたときと同じ。
fn candidate_pairs(zoom: &[Call], hubspot: &[Call]) -> Vec<Pair> {
    let mut by_key: HashMap<(&str, &str), Vec<&Call>> = HashMap::new();
    for call in hubspot {
        by_key
            .entry((call.member_id.as_str(), call.tail.as_str()))
            .or_default()
            .push(call);
    }
    for list in by_key.values_mut() {
        list.sort_by_key(|call| call.occurred_at);
    }

    let window = Duration::seconds(WINDOW_SEC);
    let mut pairs = Vec::new();
    for z in zoom {
        let Some(list) = by_key.get(&(z.member_id.as_str(), z.tail.as_str())) else {
            continue;
        };
        // 時刻順に並んでいるので、窓に入る範囲（両端を含む）だけを比べる。
        let start = list.partition_point(|call| call.occurred_at < z.occurred_at - window);
        let end = list.partition_point(|call| call.occurred_at <= z.occurred_at + window);
        for h in &list[start..end] {
            let diff = (z.occurred_at - h.occurred_at).num_seconds().abs();
            pairs.push(Pair {
                diff,
                zoom_activity_id: z.activity_id,
                hubspot_activity_id: h.activity_id,
                hubspot_deal_id: h.deal_id,
            });
        }
    }
    pairs.sort_by_key(|pair| (pair.diff, pair.zoom_activity_id, pair.hubspot_activity_id));
    pairs
}

/// 候補の組から、対応させる組と、決めきれなかった Zoom 側を決める。
///
/// 対応させようとした Zoom 側の架電に、同じ差の秒数で、まだ使っていない別の HubSpot 側の候補があり、
/// その取引が違う（片方だけ NULL も「違う」）なら、その架電はどれにも付けず、この回では使ったものとして飛ばす。
fn decide(pairs: &[Pair]) -> (Vec<(i64, i64)>, Vec<i64>) {
    let mut by_zoom: HashMap<i64, Vec<&Pair>> = HashMap::new();
    for pair in pairs {
        by_zoom.entry(pair.zoom_activity_id).or_default().push(pair);
    }

    let mut used_zoom: HashSet<i64> = HashSet::new();
    let mut used_hubspot: HashSet<i64> = HashSet::new();
    let mut matched = Vec::new();
    let mut ambiguous = Vec::new();

    for pair in pairs {
        if used_zoom.contains(&pair.zoom_activity_id)
            || used_hubspot.contains(&pair.hubspot_activity_id)
        {
            continue;
        }

        let conflict = by_zoom
            .get(&pair.zoom_activity_id)
            .map(|list| {
                list.iter().any(|other| {
                    other.diff == pair.diff
                        && other.hubspot_activity_id != pair.hubspot_activity_id
                        && !used_hubspot.contains(&other.hubspot_activity_id)
                        && other.hubspot_deal_id != pair.hubspot_deal_id
                })
            })
            .unwrap_or(false);

        used_zoom.insert(pair.zoom_activity_id);
        if conflict {
            ambiguous.push(pair.zoom_activity_id);
            continue;
        }
        used_hubspot.insert(pair.hubspot_activity_id);
        matched.push((pair.zoom_activity_id, pair.hubspot_activity_id));
    }

    (matched, ambiguous)
}

// ---------------------------------------------------------------------------
// DB からの読み込み
// ---------------------------------------------------------------------------

/// 照合の対象: 外向きの `call` のうち、人と相手番号が分かり、まだ対応が付いていないもの。
fn load_targets(conn: &Connection, source: &str, zoom_side: bool) -> Result<Vec<Call>> {
    let sql = if zoom_side {
        "SELECT a.activity_id, a.member_id, a.counterpart_tail, a.occurred_at, a.deal_id
           FROM ops_activities a
          WHERE a.source = ?1
            AND a.activity_type = 'call'
            AND a.direction = 'outbound'
            AND a.member_id IS NOT NULL
            AND a.counterpart_tail IS NOT NULL
            AND NOT EXISTS (
              SELECT 1 FROM ops_call_matches m WHERE m.zoom_activity_id = a.activity_id
            )
          ORDER BY a.activity_id"
    } else {
        "SELECT a.activity_id, a.member_id, a.counterpart_tail, a.occurred_at, a.deal_id
           FROM ops_activities a
          WHERE a.source = ?1
            AND a.activity_type = 'call'
            AND a.direction = 'outbound'
            AND a.member_id IS NOT NULL
            AND a.counterpart_tail IS NOT NULL
            AND NOT EXISTS (
              SELECT 1 FROM ops_call_matches m WHERE m.hubspot_activity_id = a.activity_id
            )
          ORDER BY a.activity_id"
    };
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = stmt.query_map(params![source], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, Option<i64>>(4)?,
        ))
    })?;

    let mut calls = Vec::new();
    for row in rows {
        let (activity_id, member_id, tail, occurred_at, deal_id) = row?;
        calls.push(Call {
            activity_id,
            member_id,
            tail,
            occurred_at: time::parse_utc(&occurred_at)?,
            deal_id,
        });
    }
    Ok(calls)
}
