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
use std::collections::{BTreeMap, BTreeSet};

use super::time;

/// 設定 `list_batch.min_deals` のキー。
const KEY_MIN_DEALS: &str = "list_batch.min_deals";
/// 設定 `list_batch.max_deals` のキー（RL18）。
const KEY_MAX_DEALS: &str = "list_batch.max_deals";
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

/// 付け替え 1 件が紐づくリスト（まとめる前に決める）。
///
/// 出どころではまとめない。1 つのリストに出どころが 2 つ以上あっても、同じ日・同じ人へ
/// 付け替えた取引は 1 つのまとまりになる（設計 §6.7「業務日 × 人 × リスト」）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ListRef {
    /// すでにあるリスト（`ops_list_sources` か `ops_lists` で引けた）。
    Existing(i64),
    /// まだ無いリスト。`list_key` は `{source}:{key}`（出どころから一意に決まる）。
    New { source: String, key: String },
}

/// まとまりのキー（業務日・人・リスト）。
type GroupKey = (String, String, ListRef);

/// まとまり（同じ業務日・同じ人・同じリスト）。
#[derive(Debug, Default)]
struct Group {
    /// 付け替えた取引。
    deal_ids: Vec<i64>,
    /// このまとまりで使った出どころ。`ops_list_sources` に無いものは、回を作るときに足す。
    sources: BTreeSet<(String, String)>,
}

// ---------------------------------------------------------------------------
// 公開する関数
// ---------------------------------------------------------------------------

/// 取引担当の付け替えの履歴から、配布の回（`ops_list_batches`・`ops_list_batch_deals`）を作る。
///
/// - 全部を 1 トランザクションで行う。設定が壊れていればエラーで、何も変えない。
/// - 回は (業務日, 人, **リスト**) でまとめる。出どころではまとめない。
/// - 同じ (list_id, batch_key) が既にあれば、その回も中身も変えない（何度流しても同じ）。
/// - 自動で作った回（`batch_key` が `owner:` で始まる）の締め日は、毎回計算し直し、
///   値が変わる行だけ書く。手で入れた回（`owner:` で始まらない）は変えない。
/// - 取引の数が `list_batch.max_deals` より多いまとまりは回にせず、`ops_list_batch_skips` に残す（RL18）。
///
/// 検出した時刻（`ops_list_batch_skips.detected_at`）を入れられないので、この関数では空文字になる。
/// CLI（`detect-batches`）は `detect_batches_at` を使う。
pub fn detect_batches(conn: &mut Connection) -> Result<DetectSummary> {
    detect_batches_inner(conn, None)
}

/// `detect_batches` に、検出した時刻（`now`）を渡す形。
///
/// `now` は `time::parse_utc` で検査する（形が違えばエラーで、何もしない）。
pub fn detect_batches_at(conn: &mut Connection, now: &str) -> Result<DetectSummary> {
    time::parse_utc(now)?;
    detect_batches_inner(conn, Some(now))
}

fn detect_batches_inner(conn: &mut Connection, now: Option<&str>) -> Result<DetectSummary> {
    let tx = conn.transaction()?;

    // 設定は、何かを書く前に読む（壊れていれば何も変えない）。
    let min_deals = read_min_deals(&tx)?;
    let pipelines = read_pipelines(&tx)?;
    let max_deals = read_max_deals(&tx)?;
    let detected_at = now.unwrap_or("");

    let mut summary = DetectSummary::default();

    // 外したまとまりは、行を全部消してから入れ直す（何度流しても同じ結果）。
    tx.execute("DELETE FROM ops_list_batch_skips", [])?;

    for ((day, member_id, list_ref), group) in collect_groups(&tx, &pipelines)? {
        let deals = group.deal_ids.len() as i64;

        // 上限を超えるまとまり（一斉の付け替え）は回にせず、リストも作らない。
        // 質問: 上限を超えたまとまりを `skipped_groups`（件数が足りずに回にしなかった数）に
        // 数えるかは仕様書に無い。DetectSummary の意味を変えないよう、数えないでおいた。
        if max_deals > 0 && deals > max_deals {
            let list_key = list_key_of(&tx, &list_ref)?;
            insert_skip(&tx, &day, &member_id, &list_key, deals, detected_at)?;
            continue;
        }
        if deals < min_deals {
            summary.skipped_groups += 1;
            continue;
        }
        let batch_key = format!("{AUTO_PREFIX}{day}:{member_id}");

        // リストと出どころの行は、回を作るときにだけ作る（件数が足りないまとまりのためには作らない）。
        let list_id = match &list_ref {
            ListRef::Existing(list_id) => {
                // 既にある回なら、その回も中身も変えない（出どころの行も足さない）。
                if batch_exists(&tx, *list_id, &batch_key)? {
                    continue;
                }
                add_missing_sources(&tx, *list_id, &group.sources)?;
                *list_id
            }
            ListRef::New { source, key } => {
                // 同じ回の前のまとまりが、もうこのリストを作っていることがある（別の日・別の人）。
                // 作り直さずに、もう一度引いてから作る。
                match resolve_list_ref(&tx, source, key)? {
                    ListRef::Existing(list_id) => {
                        if batch_exists(&tx, list_id, &batch_key)? {
                            continue;
                        }
                        add_missing_sources(&tx, list_id, &group.sources)?;
                        list_id
                    }
                    ListRef::New { .. } => create_list(&tx, source, key)?,
                }
            }
        };

        tx.execute(
            "INSERT INTO ops_list_batches (list_id, batch_key, distributed_on, closes_on)
             VALUES (?1, ?2, ?3, NULL)",
            params![list_id, batch_key, day],
        )?;
        let batch_id = tx.last_insert_rowid();
        for deal_id in group.deal_ids {
            tx.execute(
                "INSERT INTO ops_list_batch_deals (batch_id, deal_id, member_id)
                 VALUES (?1, ?2, ?3)",
                params![batch_id, deal_id, member_id],
            )?;
        }
        summary.created += 1;
    }

    // RL18 より前に作った回のうち、上限を超えるものを外す。
    remove_over_limit_batches(&tx, max_deals, detected_at)?;

    recompute_closes_on(&tx)?;

    tx.commit()?;
    Ok(summary)
}

// ---------------------------------------------------------------------------
// 純粋な計算（DB を使わない）
// ---------------------------------------------------------------------------

/// 取り込み名の末尾の分割の印（`(数字-数字)` と、その前の空白の並び）を外す。
///
/// 空白は 0 個でも 2 個以上でもよい。
/// - `架空 (1-10)` → `架空`、`架空(1-10)` → `架空`、`架空  (1-10)` → `架空`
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
    without_close[..open].trim_end()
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

/// 設定 `list_batch.max_deals` の値を検査する（0 以上の整数だけ。それ以外はエラー）。`0` は上限なし。
///
/// エラーに値は出さない（設定のキーと理由だけ）。
pub(crate) fn parse_max_deals(value: &str) -> Result<i64> {
    let invalid = || anyhow!("設定 {KEY_MAX_DEALS} が 0 以上の整数ではありません");
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    value.parse::<i64>().map_err(|_| invalid())
}

/// 設定 `list_batch.pipelines` の値（`,` 区切り）を読む。
///
/// 前後の空白は取り、空の要素は捨てる。1 つも無ければエラー（設定ミスに気づきにくいため、
/// 行が無いときと同じくエラーで何も変えない）。
pub(crate) fn parse_pipelines(value: &str) -> Result<Vec<String>> {
    let pipelines: Vec<String> = value
        .split(',')
        .map(str::trim)
        .filter(|pipeline| !pipeline.is_empty())
        .map(str::to_string)
        .collect();
    if pipelines.is_empty() {
        bail!("設定 {KEY_PIPELINES} が空です");
    }
    Ok(pipelines)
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

fn read_max_deals(tx: &Transaction) -> Result<i64> {
    let Some(value) = setting(tx, KEY_MAX_DEALS)? else {
        bail!("設定 {KEY_MAX_DEALS} がありません");
    };
    parse_max_deals(&value)
}

fn read_pipelines(tx: &Transaction) -> Result<Vec<String>> {
    let Some(value) = setting(tx, KEY_PIPELINES)? else {
        bail!("設定 {KEY_PIPELINES} がありません");
    };
    parse_pipelines(&value)
}

/// リストの `list_key`（既にあるリストは `ops_lists.list_key`、まだ無いリストは `{source}:{key}`）。
fn list_key_of(tx: &Transaction, list_ref: &ListRef) -> Result<String> {
    match list_ref {
        ListRef::Existing(list_id) => tx
            .query_row(
                "SELECT list_key FROM ops_lists WHERE list_id = ?1",
                params![list_id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| anyhow!("リストが見つかりません")),
        ListRef::New { source, key } => Ok(format!("{source}:{key}")),
    }
}

/// 外したまとまりを `ops_list_batch_skips` に 1 行入れる。
fn insert_skip(
    tx: &Transaction,
    day: &str,
    member_id: &str,
    list_key: &str,
    deals: i64,
    detected_at: &str,
) -> Result<()> {
    tx.execute(
        "INSERT INTO ops_list_batch_skips (day, member_id, list_key, deals, reason, detected_at)
         VALUES (?1, ?2, ?3, ?4, 'too_many', ?5)",
        params![day, member_id, list_key, deals, detected_at],
    )?;
    Ok(())
}

/// すでにある自動の回のうち、取引の数が上限より多いものを消して、`ops_list_batch_skips` に入れる。
///
/// RL18 より前に作った回を外すため。回の中身を消してから回を消す（外部キー）。
/// 今回のまとまりと同じ (業務日, 人, リスト) がすでに入っていれば 1 行にまとめる
/// （`deals` は今回のまとまりの数を使う。`INSERT OR IGNORE`）。
fn remove_over_limit_batches(tx: &Transaction, max_deals: i64, detected_at: &str) -> Result<()> {
    if max_deals <= 0 {
        return Ok(());
    }

    let prefix_len = AUTO_PREFIX.len() as i64;
    let mut targets: Vec<(i64, String, String, String, i64)> = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT b.batch_id, b.distributed_on, b.batch_key, l.list_key,
                    (SELECT COUNT(*) FROM ops_list_batch_deals d WHERE d.batch_id = b.batch_id)
               FROM ops_list_batches b
               JOIN ops_lists l ON l.list_id = b.list_id
              WHERE substr(b.batch_key, 1, ?1) = ?2",
        )?;
        let mut query = stmt.query(params![prefix_len, AUTO_PREFIX])?;
        while let Some(row) = query.next()? {
            let deals: i64 = row.get(4)?;
            if deals > max_deals {
                targets.push((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, deals));
            }
        }
    }

    for (batch_id, day, batch_key, list_key, deals) in targets {
        tx.execute(
            "DELETE FROM ops_list_batch_deals WHERE batch_id = ?1",
            params![batch_id],
        )?;
        tx.execute(
            "DELETE FROM ops_list_batches WHERE batch_id = ?1",
            params![batch_id],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO ops_list_batch_skips
               (day, member_id, list_key, deals, reason, detected_at)
             VALUES (?1, ?2, ?3, ?4, 'too_many', ?5)",
            params![
                day,
                member_of_batch_key(&batch_key),
                list_key,
                deals,
                detected_at
            ],
        )?;
    }
    Ok(())
}

/// 付け替えを (業務日, 人, リスト) でまとめる。
///
/// 対象にするパイプラインに無い付け替えは、回にも `skipped_groups` にも入れない。
fn collect_groups(tx: &Transaction, pipelines: &[String]) -> Result<BTreeMap<GroupKey, Group>> {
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

    let mut groups: BTreeMap<GroupKey, Group> = BTreeMap::new();
    for (deal_id, rows) in rows_by_deal {
        for assignment in assignments_of(&rows)? {
            let Some(pipeline) = pipeline_at(tx, deal_id, &assignment.at)? else {
                continue;
            };
            if !pipelines.iter().any(|allowed| allowed == &pipeline) {
                continue;
            }
            // 出どころ → `list_key` → まだ無いリスト の順で、まとめる前にリストを決める。
            let (source, source_key) = list_source_of(tx, deal_id, &pipeline)?;
            let list_ref = resolve_list_ref(tx, source, &source_key)?;
            let group = groups
                .entry((assignment.day, assignment.member_id, list_ref))
                .or_default();
            group.deal_ids.push(deal_id);
            group
                .sources
                .insert((source.to_string(), source_key.clone()));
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
///
/// 値は NULL になりうる（受け渡しのファイルで項目が `null` のものは、取り込みがそのまま行にする）。
/// 行が無い・値が NULL のどちらも「値が無い」（`None`）として読む。空文字は値として返す
/// （呼ぶ側の判定は変えない）。
fn property(tx: &Transaction, deal_id: i64, name: &str) -> Result<Option<String>> {
    Ok(tx
        .query_row(
            "SELECT value FROM ops_deal_properties WHERE deal_id = ?1 AND name = ?2",
            params![deal_id, name],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten())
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

/// 出どころからリストを引く（まとめる前）。行は作らない。
///
/// - (a) `ops_list_sources` に (source, key) があれば、その行の `list_id`。
/// - (b) 無ければ、`ops_lists` に `list_key` が `{source}:{key}` のリストがあれば、その `list_id`。
/// - (c) どちらも無ければ「まだ無いリスト `{source}:{key}`」。
fn resolve_list_ref(tx: &Transaction, source: &str, source_key: &str) -> Result<ListRef> {
    let mapped: Option<i64> = tx
        .query_row(
            "SELECT list_id FROM ops_list_sources WHERE source = ?1 AND source_key = ?2",
            params![source, source_key],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(list_id) = mapped {
        return Ok(ListRef::Existing(list_id));
    }

    let list_key = format!("{source}:{source_key}");
    let by_key: Option<i64> = tx
        .query_row(
            "SELECT list_id FROM ops_lists WHERE list_key = ?1",
            [&list_key],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(list_id) = by_key {
        return Ok(ListRef::Existing(list_id));
    }

    Ok(ListRef::New {
        source: source.to_string(),
        key: source_key.to_string(),
    })
}

/// 同じ (list_id, batch_key) の回が既にあるか。
fn batch_exists(tx: &Transaction, list_id: i64, batch_key: &str) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM ops_list_batches WHERE list_id = ?1 AND batch_key = ?2)",
        params![list_id, batch_key],
        |row| row.get(0),
    )?)
}

/// まとまりで使った出どころのうち、`ops_list_sources` に無い行を足す（あれば何もしない）。
fn add_missing_sources(
    tx: &Transaction,
    list_id: i64,
    sources: &BTreeSet<(String, String)>,
) -> Result<()> {
    for (source, source_key) in sources {
        tx.execute(
            "INSERT OR IGNORE INTO ops_list_sources (source, source_key, list_id)
             VALUES (?1, ?2, ?3)",
            params![source, source_key, list_id],
        )?;
    }
    Ok(())
}

/// まだ無いリスト（`list_key` は `{source}:{key}`、`name` は key、`segment` は NULL）と、
/// その出どころの行を作る。
fn create_list(tx: &Transaction, source: &str, key: &str) -> Result<i64> {
    let list_key = format!("{source}:{key}");
    tx.execute(
        "INSERT INTO ops_lists (list_key, name, segment) VALUES (?1, ?2, NULL)",
        params![list_key, key],
    )?;
    let list_id = tx.last_insert_rowid();
    tx.execute(
        "INSERT INTO ops_list_sources (source, source_key, list_id) VALUES (?1, ?2, ?3)",
        params![source, key, list_id],
    )?;
    Ok(list_id)
}

/// 自動で作った回の締め日を、リスト × 人ごとに計算し直して書く。
///
/// `distributed_on` の順に並べ、次の回の `distributed_on` を前の回の `closes_on` にする（最後は NULL）。
/// 値が変わる行だけ書く。手で入れた回（`batch_key` が `owner:` で始まらない）は変えない。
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
            // 値が変わる行だけ書く（`IS NOT` は NULL 同士も「同じ」と見る）。
            tx.execute(
                "UPDATE ops_list_batches
                    SET closes_on = ?1
                  WHERE batch_id = ?2 AND closes_on IS NOT ?1",
                params![closes_on, batches[index].1],
            )?;
        }
    }
    Ok(())
}
