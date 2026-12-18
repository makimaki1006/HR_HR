//! 配布の回を取引担当の付け替えの履歴から作る。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL08-list-batches-from-owner-history.md`
//! 設計: `docs/architecture/rikurozi-ops-data-foundation.md` §3.3・§6.7
//!
//! HubSpot に「リストを配った」記録は無いので、取引担当 `hubspot_owner_id` を
//! **同じ業務日に同じ人へまとめて付け替えた取引の集まり** を 1 回の配布とみなす（設計 §6.7 の案 1）。
//! 外部サービスにはつながらない（手元の SQLite だけ）。
//!
//! 構成:
//! - 純粋な計算（分割の印を外す・設定の検査・付け替えの判定）: DB を使わない。単体テストで確かめる。
//! - DB への読み書き: 全部を 1 トランザクション。途中で失敗したら何も変えない。
//!
//! エラーに、入力の本文や個人情報は出さない（設定のキーと理由だけ）。

use anyhow::{anyhow, bail, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use std::collections::BTreeMap;

use super::time;

/// 設定 `list_batch.min_deals` のキー。
const KEY_MIN_DEALS: &str = "list_batch.min_deals";
/// 設定 `list_batch.pipelines` のキー。
const KEY_PIPELINES: &str = "list_batch.pipelines";
/// 自動で作った回の `batch_key` の接頭辞（`owner:{業務日}:{member_id}`）。
const AUTO_PREFIX: &str = "owner:";

/// 取引の項目の名前（取り込みの出どころ）。
const PROP_SOURCE: &str = "hs_object_source";
const PROP_SOURCE_DETAIL: &str = "hs_object_source_detail_1";

/// 1 回の検出の結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DetectSummary {
    /// 新しく作った回の数。
    pub created: usize,
    /// 件数が足りずに回にしなかったまとまりの数。
    pub skipped_groups: usize,
}

/// 取引担当の履歴の 1 行（`ops_deal_roles` の role `owner`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OwnerRow {
    pub(crate) member_id: Option<String>,
    pub(crate) external_owner_id: Option<String>,
    pub(crate) valid_from_at: String,
}

/// その日の付け替え（担当が替わったと数える 1 件）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Assignment {
    /// 業務日（日本時間）。
    pub(crate) day: String,
    /// 付け替えた先の人。
    pub(crate) member_id: String,
    /// 付け替えの時刻（その日の最後の行の `valid_from_at`）。
    pub(crate) at: String,
}

/// リストの出どころ（`ops_list_sources` の主キー）。
type Source = (&'static str, String);

/// まとまりのキー（業務日・人・リストの出どころ）。
type GroupKey = (String, String, &'static str, String);

// ---------------------------------------------------------------------------
// 公開する関数
// ---------------------------------------------------------------------------

/// 取引担当の付け替えの履歴から、配布の回（`ops_list_batches`・`ops_list_batch_deals`）を作る。
///
/// - 全部を 1 トランザクションで行う。設定が壊れていればエラーで、何も変えない。
/// - 同じ (list_id, batch_key) が既にあれば、その回も中身も変えない（何度流しても同じ）。
/// - 自動で作った回（`batch_key` が `owner:` で始まる）の締め日は、毎回計算し直して書く。
///   手で入れた回（`owner:` で始まらない）は変えない。
pub fn detect_batches(conn: &mut Connection) -> Result<DetectSummary> {
    let tx = conn.transaction()?;

    // 設定は、何かを書く前に読む（壊れていれば何も変えない）。
    let min_deals = read_min_deals(&tx)?;
    let pipelines = read_pipelines(&tx)?;

    let mut summary = DetectSummary::default();
    for (key, deal_ids) in collect_groups(&tx, &pipelines)? {
        let (day, member_id, source, source_key) = key;
        if (deal_ids.len() as i64) < min_deals {
            summary.skipped_groups += 1;
            continue;
        }
        // リストと出どころは、回を作るときにだけ作る（件数が足りないまとまりのためには作らない）。
        let list_id = resolve_list(&tx, source, &source_key)?;
        let batch_key = format!("{AUTO_PREFIX}{day}:{member_id}");
        let exists: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM ops_list_batches WHERE list_id = ?1 AND batch_key = ?2)",
            params![list_id, batch_key],
            |row| row.get(0),
        )?;
        if exists {
            continue;
        }
        tx.execute(
            "INSERT INTO ops_list_batches (list_id, batch_key, distributed_on, closes_on)
             VALUES (?1, ?2, ?3, NULL)",
            params![list_id, batch_key, day],
        )?;
        let batch_id = tx.last_insert_rowid();
        for deal_id in deal_ids {
            tx.execute(
                "INSERT INTO ops_list_batch_deals (batch_id, deal_id, member_id)
                 VALUES (?1, ?2, ?3)",
                params![batch_id, deal_id, member_id],
            )?;
        }
        summary.created += 1;
    }

    recompute_closes_on(&tx)?;

    tx.commit()?;
    Ok(summary)
}

// ---------------------------------------------------------------------------
// 純粋な計算（DB を使わない）
// ---------------------------------------------------------------------------

/// 取り込み名の末尾の分割の印（` (数字-数字)`。前の空白も含めて）を外す。
///
/// - `架空 (1-10)` → `架空`、`架空(1-10)` → `架空`
/// - `架空 (a-b)`・`架空 (10)` はそのまま（数字-数字でない）。
pub(crate) fn strip_split_marker(name: &str) -> &str {
    let Some(without_close) = name.strip_suffix(')') else {
        return name;
    };
    let Some(open) = without_close.rfind('(') else {
        return name;
    };
    if !is_split_range(&without_close[open + 1..]) {
        return name;
    }
    let base = &without_close[..open];
    base.strip_suffix(' ').unwrap_or(base)
}

/// `数字-数字`（どちらも 1 桁以上の ASCII 数字）か。
fn is_split_range(text: &str) -> bool {
    let Some((left, right)) = text.split_once('-') else {
        return false;
    };
    !left.is_empty()
        && !right.is_empty()
        && left.bytes().all(|b| b.is_ascii_digit())
        && right.bytes().all(|b| b.is_ascii_digit())
}

/// 設定 `list_batch.min_deals` の値を検査する（1 以上の整数だけ。それ以外はエラー）。
///
/// エラーに値は出さない（設定のキーと理由だけ）。
pub(crate) fn parse_min_deals(value: &str) -> Result<i64> {
    let invalid = || anyhow!("設定 {KEY_MIN_DEALS} が 1 以上の整数ではありません");
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    let number: i64 = value.parse().map_err(|_| invalid())?;
    if number < 1 {
        return Err(invalid());
    }
    Ok(number)
}

/// 設定 `list_batch.pipelines` の値（`,` 区切り）を読む。前後の空白は取り、空の要素は捨てる。
pub(crate) fn parse_pipelines(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|pipeline| !pipeline.is_empty())
        .map(str::to_string)
        .collect()
}

/// 取引担当の履歴（`valid_from_at` の順）から、その日の付け替えを拾う。
///
/// - 業務日ごとに **その日の最後の行** を見る。
/// - その行の `member_id` が無い（対応表に無い人・空にした行）なら数えない。
/// - その日より前の最後の行が無い、または前の行と (`member_id`, `external_owner_id`) の組が
///   違うなら数える（最初の担当も含む）。
pub(crate) fn assignments_of(rows: &[OwnerRow]) -> Result<Vec<Assignment>> {
    // 業務日は `YYYY-MM-DD` の文字列なので、並び順は時系列順になる。後ろの行で上書き＝その日の最後。
    let mut last_of_day: BTreeMap<String, &OwnerRow> = BTreeMap::new();
    for row in rows {
        last_of_day.insert(time::jst_date(&row.valid_from_at)?, row);
    }

    let mut out = Vec::new();
    let mut previous: Option<&OwnerRow> = None;
    for (day, row) in last_of_day {
        let changed = match previous {
            None => true,
            Some(prev) => {
                prev.member_id != row.member_id || prev.external_owner_id != row.external_owner_id
            }
        };
        if changed {
            if let Some(member_id) = &row.member_id {
                out.push(Assignment {
                    day,
                    member_id: member_id.clone(),
                    at: row.valid_from_at.clone(),
                });
            }
        }
        previous = Some(row);
    }
    Ok(out)
}

/// 自動で作った回の `batch_key`（`owner:{業務日}:{member_id}`）から人を読む。
fn member_of_batch_key(batch_key: &str) -> &str {
    let rest = batch_key.strip_prefix(AUTO_PREFIX).unwrap_or(batch_key);
    match rest.split_once(':') {
        Some((_, member)) => member,
        None => rest,
    }
}

// ---------------------------------------------------------------------------
// DB への読み書き
// ---------------------------------------------------------------------------

/// 設定の値を 1 つ読む。
fn setting(tx: &Transaction, key: &str) -> Result<Option<String>> {
    Ok(tx
        .query_row(
            "SELECT value FROM ops_settings WHERE key = ?1",
            [key],
            |row| row.get(0),
        )
        .optional()?)
}

fn read_min_deals(tx: &Transaction) -> Result<i64> {
    let Some(value) = setting(tx, KEY_MIN_DEALS)? else {
        bail!("設定 {KEY_MIN_DEALS} がありません");
    };
    parse_min_deals(&value)
}

fn read_pipelines(tx: &Transaction) -> Result<Vec<String>> {
    let Some(value) = setting(tx, KEY_PIPELINES)? else {
        bail!("設定 {KEY_PIPELINES} がありません");
    };
    Ok(parse_pipelines(&value))
}

/// 付け替えを (業務日, 人, リストの出どころ) でまとめる。
///
/// 対象にするパイプラインに無い付け替えは、回にも `skipped_groups` にも入れない。
fn collect_groups(tx: &Transaction, pipelines: &[String]) -> Result<BTreeMap<GroupKey, Vec<i64>>> {
    let mut rows_by_deal: BTreeMap<i64, Vec<OwnerRow>> = BTreeMap::new();
    {
        let mut stmt = tx.prepare(
            "SELECT deal_id, member_id, external_owner_id, valid_from_at
               FROM ops_deal_roles
              WHERE role = 'owner'
              ORDER BY deal_id, valid_from_at",
        )?;
        let mut query = stmt.query([])?;
        while let Some(row) = query.next()? {
            let deal_id: i64 = row.get(0)?;
            rows_by_deal.entry(deal_id).or_default().push(OwnerRow {
                member_id: row.get(1)?,
                external_owner_id: row.get(2)?,
                valid_from_at: row.get(3)?,
            });
        }
    }

    let mut groups: BTreeMap<GroupKey, Vec<i64>> = BTreeMap::new();
    for (deal_id, rows) in rows_by_deal {
        for assignment in assignments_of(&rows)? {
            let Some(pipeline) = pipeline_at(tx, deal_id, &assignment.at)? else {
                continue;
            };
            if !pipelines.iter().any(|allowed| allowed == &pipeline) {
                continue;
            }
            let (source, source_key) = list_source_of(tx, deal_id, &pipeline)?;
            groups
                .entry((assignment.day, assignment.member_id, source, source_key))
                .or_default()
                .push(deal_id);
        }
    }
    Ok(groups)
}

/// 付け替えの時刻の時点のパイプライン。
///
/// その時刻以前で最新の `ops_deal_stage_history` の `pipeline`。無ければ `ops_deals.pipeline`。
/// 同じ `entered_at` に複数の行があるときは、結果を毎回同じにするため `pipeline`・`stage` の
/// 降順で 1 行に決める（仕様書にはこの場合の決め方が無い）。
fn pipeline_at(tx: &Transaction, deal_id: i64, at: &str) -> Result<Option<String>> {
    let from_history: Option<String> = tx
        .query_row(
            "SELECT pipeline FROM ops_deal_stage_history
              WHERE deal_id = ?1 AND entered_at <= ?2
              ORDER BY entered_at DESC, pipeline DESC, stage DESC
              LIMIT 1",
            params![deal_id, at],
            |row| row.get(0),
        )
        .optional()?;
    if from_history.is_some() {
        return Ok(from_history);
    }
    Ok(tx
        .query_row(
            "SELECT pipeline FROM ops_deals WHERE deal_id = ?1",
            [deal_id],
            |row| row.get(0),
        )
        .optional()?)
}

/// 取引の項目の値（`ops_deal_properties`）。
fn property(tx: &Transaction, deal_id: i64, name: &str) -> Result<Option<String>> {
    Ok(tx
        .query_row(
            "SELECT value FROM ops_deal_properties WHERE deal_id = ?1 AND name = ?2",
            params![deal_id, name],
            |row| row.get(0),
        )
        .optional()?)
}

/// リストの出どころを決める。
///
/// - `hs_object_source` が `IMPORT` で `hs_object_source_detail_1` に値があれば、
///   分割の印を外した取り込み名 → (`hubspot_import`, 取り込み名)。
/// - 無ければ → (`hubspot_pipeline`, パイプライン)。
fn list_source_of(tx: &Transaction, deal_id: i64, pipeline: &str) -> Result<Source> {
    let source = property(tx, deal_id, PROP_SOURCE)?;
    if source.as_deref() == Some("IMPORT") {
        if let Some(detail) = property(tx, deal_id, PROP_SOURCE_DETAIL)? {
            if !detail.trim().is_empty() {
                let import_name = strip_split_marker(&detail);
                if !import_name.is_empty() {
                    return Ok(("hubspot_import", import_name.to_string()));
                }
            }
        }
    }
    Ok(("hubspot_pipeline", pipeline.to_string()))
}

/// 出どころからリストを決める。`ops_list_sources` に無ければ、リストと出どころの行を作る。
///
/// `list_key`（`{source}:{source_key}`）のリストが既にあるときは、推測で寄せずにそのリストを使う
/// （`list_key` が同じなら同じリスト。`ops_list_sources` の行だけ足す）。
fn resolve_list(tx: &Transaction, source: &str, source_key: &str) -> Result<i64> {
    let mapped: Option<i64> = tx
        .query_row(
            "SELECT list_id FROM ops_list_sources WHERE source = ?1 AND source_key = ?2",
            params![source, source_key],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(list_id) = mapped {
        return Ok(list_id);
    }

    let list_key = format!("{source}:{source_key}");
    let existing: Option<i64> = tx
        .query_row(
            "SELECT list_id FROM ops_lists WHERE list_key = ?1",
            [&list_key],
            |row| row.get(0),
        )
        .optional()?;
    let list_id = match existing {
        Some(list_id) => list_id,
        None => {
            tx.execute(
                "INSERT INTO ops_lists (list_key, name, segment) VALUES (?1, ?2, NULL)",
                params![list_key, source_key],
            )?;
            tx.last_insert_rowid()
        }
    };
    tx.execute(
        "INSERT INTO ops_list_sources (source, source_key, list_id) VALUES (?1, ?2, ?3)",
        params![source, source_key, list_id],
    )?;
    Ok(list_id)
}

/// 自動で作った回の締め日を、リスト × 人ごとに計算し直して書く。
///
/// `distributed_on` の順に並べ、次の回の `distributed_on` を前の回の `closes_on` にする（最後は NULL）。
/// 手で入れた回（`batch_key` が `owner:` で始まらない）は変えない。
fn recompute_closes_on(tx: &Transaction) -> Result<()> {
    let prefix_len = AUTO_PREFIX.len() as i64;
    let mut by_list_member: BTreeMap<(i64, String), Vec<(String, i64)>> = BTreeMap::new();
    {
        let mut stmt = tx.prepare(
            "SELECT batch_id, list_id, batch_key, distributed_on
               FROM ops_list_batches
              WHERE substr(batch_key, 1, ?1) = ?2",
        )?;
        let mut query = stmt.query(params![prefix_len, AUTO_PREFIX])?;
        while let Some(row) = query.next()? {
            let batch_id: i64 = row.get(0)?;
            let list_id: i64 = row.get(1)?;
            let batch_key: String = row.get(2)?;
            let distributed_on: String = row.get(3)?;
            by_list_member
                .entry((list_id, member_of_batch_key(&batch_key).to_string()))
                .or_default()
                .push((distributed_on, batch_id));
        }
    }

    for (_, mut batches) in by_list_member {
        // `distributed_on`（`YYYY-MM-DD`）の順。同じ (list_id, batch_key) は 1 行しかないので日は重ならない。
        batches.sort();
        for index in 0..batches.len() {
            let closes_on = batches.get(index + 1).map(|(day, _)| day.as_str());
            tx.execute(
                "UPDATE ops_list_batches SET closes_on = ?1 WHERE batch_id = ?2",
                params![closes_on, batches[index].1],
            )?;
        }
    }
    Ok(())
}
