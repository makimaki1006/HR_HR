//! ファイルからの取り込み（raw → core、異常・再送の扱い）。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL03-file-ingest.md`
//! 設計: `docs/architecture/rikurozi-ops-data-foundation.md` §3.2〜§3.4
//!
//! 入力は手元の JSONL ファイルだけ（外部サービスにはつながらない）。
//! エラー・ログに、入力の中身（名前・番号・本文）は出さない。出すのは行の番号・理由コード・ID だけ。
//!
//! 構成:
//! - 純粋な計算（時刻の形・末尾 9 桁・値の検査）: DB を使わない。単体テストで確かめる。
//! - DB への読み書き: 1 行ごとに 1 トランザクション。途中で失敗したらその行は何も残さない。

use anyhow::{anyhow, bail, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::{Map, Value};
use std::path::Path;

use super::time;

// ---------------------------------------------------------------------------
// 公開する関数
// ---------------------------------------------------------------------------

/// 1 回の取り込みの結果（`ops_ingest_runs` の 1 行と同じ）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngestSummary {
    pub run_id: i64,
    pub lines_total: i64,
    pub applied: i64,
    pub rejected: i64,
    pub pending_ref: i64,
    pub stale: i64,
    pub errors: i64,
}

/// JSONL ファイルを読み、raw に残してから core に反映する。
///
/// - ファイルが開けない・`now` の形が違うときはエラーで、`ops_ingest_runs` に何も残さない。
/// - 件数は「その回に読んだ行の最後の状態」で数える（行を読み終えたあとの反映し直しの結果で数える）。
pub fn ingest_file(conn: &mut Connection, path: &Path, now: &str) -> Result<IngestSummary> {
    // 何も残さないうちに、時刻の形とファイルを確かめる。
    time::parse_utc(now)?;
    let bytes = std::fs::read(path).map_err(|_| anyhow!("取り込みのファイルを開けません"))?;
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .ok_or_else(|| anyhow!("取り込みのファイルを開けません"))?;

    let run_id = {
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO ops_ingest_runs (file_name, started_at) VALUES (?1, ?2)",
            params![file_name, now],
        )?;
        let run_id = tx.last_insert_rowid();
        tx.commit()?;
        run_id
    };

    let mut outcomes: Vec<Outcome> = Vec::new();
    let mut line_no: i64 = 0;
    for raw_line in bytes.split(|b| *b == b'\n') {
        line_no += 1;
        // 空行は飛ばして番号だけ進める（`lines_total` には数えない）。
        let line = match std::str::from_utf8(raw_line) {
            Ok(text) => text.trim(),
            Err(_) => {
                // UTF-8 として読めない行は JSON として読めない行として扱う。
                let tx = conn.transaction()?;
                record_error(&tx, run_id, line_no, "invalid_json")?;
                tx.commit()?;
                outcomes.push(Outcome::Error);
                continue;
            }
        };
        if line.is_empty() {
            continue;
        }

        let tx = conn.transaction()?;
        let outcome = process_line(&tx, run_id, line_no, line, now)?;
        tx.commit()?;
        outcomes.push(outcome);
    }

    // 参照待ちの版（今回のものに限らない）を反映し直す。
    reprocess(conn, now)?;

    // 参照待ちになった行は、最後の状態で数え直す。
    finalize_outcomes(conn, &mut outcomes)?;

    let lines_total = outcomes.len() as i64;
    let count = |wanted: fn(&Outcome) -> bool| -> i64 {
        outcomes.iter().filter(|o| wanted(o)).count() as i64
    };
    let summary = IngestSummary {
        run_id,
        lines_total,
        applied: count(Outcome::is_applied),
        rejected: count(Outcome::is_rejected),
        pending_ref: count(Outcome::is_pending_ref),
        stale: count(Outcome::is_stale),
        errors: count(Outcome::is_error),
    };

    conn.execute(
        "UPDATE ops_ingest_runs
            SET finished_at = ?1, lines_total = ?2, applied = ?3, rejected = ?4,
                pending_ref = ?5, stale = ?6, errors = ?7
          WHERE run_id = ?8",
        params![
            now,
            summary.lines_total,
            summary.applied,
            summary.rejected,
            summary.pending_ref,
            summary.stale,
            summary.errors,
            run_id
        ],
    )?;
    Ok(summary)
}

/// `pending_ref` の raw と `ops_raw_pending` の版を反映し直す。`applied` になった件数を返す。
///
/// 1 周で 1 件以上 `applied` になったらもう 1 周し、増えなくなったら終える。
pub fn reprocess(conn: &mut Connection, now: &str) -> Result<usize> {
    time::parse_utc(now)?;
    let mut total = 0usize;
    loop {
        let applied = reprocess_once(conn)?;
        total += applied;
        if applied == 0 {
            break;
        }
    }
    Ok(total)
}

// ---------------------------------------------------------------------------
// 1 行の扱い
// ---------------------------------------------------------------------------

/// 1 行の最後の状態（`ops_ingest_runs` の件数用）。
enum Outcome {
    /// JSON として読めない・必須の 4 項目が無い・受け付けない組。
    Error,
    /// 値が不正（受理した版があるときは何も変えない）。
    Rejected,
    /// 既存の版より古い。
    Stale,
    Applied,
    /// 受理した版が無く、raw を `pending_ref` で保存した。
    PendingRaw {
        source: String,
        object_type: String,
        external_id: String,
    },
    /// 受理した版があり、`ops_raw_pending` に置いた（重ねた）。
    PendingVersion {
        raw_id: i64,
    },
}

impl Outcome {
    fn is_error(&self) -> bool {
        matches!(self, Outcome::Error)
    }
    fn is_rejected(&self) -> bool {
        matches!(self, Outcome::Rejected)
    }
    fn is_stale(&self) -> bool {
        matches!(self, Outcome::Stale)
    }
    fn is_applied(&self) -> bool {
        matches!(self, Outcome::Applied)
    }
    fn is_pending_ref(&self) -> bool {
        matches!(
            self,
            Outcome::PendingRaw { .. } | Outcome::PendingVersion { .. }
        )
    }
}

/// 行の番号と理由コードだけを書く（行の中身は書かない）。
fn record_error(tx: &Transaction, run_id: i64, line_no: i64, code: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO ops_ingest_errors (run_id, line_no, error_code) VALUES (?1, ?2, ?3)",
        params![run_id, line_no, code],
    )?;
    Ok(())
}

/// 処理中の 1 行（行の番号・外側・payload）。
struct LineContext<'a> {
    run_id: i64,
    line_no: i64,
    envelope: &'a Envelope,
    payload: &'a str,
}

/// raw に保存する版（payload・比較用の時刻・状態・理由コード）。
struct RawVersion<'a> {
    payload: &'a str,
    updated: Option<&'a str>,
    status: &'a str,
    error_code: Option<&'a str>,
}

/// 1 行を 1 トランザクションの中で処理する（設計 §3.2 の表）。
fn process_line(
    tx: &Transaction,
    run_id: i64,
    line_no: i64,
    line: &str,
    now: &str,
) -> Result<Outcome> {
    let value: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(_) => {
            record_error(tx, run_id, line_no, "invalid_json")?;
            return Ok(Outcome::Error);
        }
    };
    let Some(envelope) = parse_envelope(&value) else {
        record_error(tx, run_id, line_no, "missing_field")?;
        return Ok(Outcome::Error);
    };
    let Some(kind) = kind_of(&envelope.source, &envelope.object_type) else {
        record_error(tx, run_id, line_no, "unsupported_type")?;
        return Ok(Outcome::Error);
    };

    let payload = serde_json::to_string(&value)?;
    let context = LineContext {
        run_id,
        line_no,
        envelope: &envelope,
        payload: &payload,
    };

    // 既存の版（受理した版）と、参照待ちの版。
    let existing: Option<RawRow> = tx
        .query_row(
            "SELECT raw_id, status, source_updated_at, payload_json FROM ops_raw_records
              WHERE source = ?1 AND object_type = ?2 AND external_id = ?3",
            params![envelope.source, envelope.object_type, envelope.external_id],
            |row| {
                Ok(RawRow {
                    raw_id: row.get(0)?,
                    status: row.get(1)?,
                    source_updated_at: row.get(2)?,
                    payload_json: row.get(3)?,
                })
            },
        )
        .optional()?;
    let pending: Option<PendingRow> = match &existing {
        Some(raw) => tx
            .query_row(
                "SELECT payload_json, source_updated_at, fetched_at FROM ops_raw_pending WHERE raw_id = ?1",
                [raw.raw_id],
                |row| {
                    Ok(PendingRow {
                        payload_json: row.get(0)?,
                        source_updated_at: row.get(1)?,
                        fetched_at: row.get(2)?,
                    })
                },
            )
            .optional()?,
        None => None,
    };
    // ★ を確かめる版: `applied` の raw が無い記録では、既存の `pending_ref` の raw があれば
    // その `data` に今の行を重ねた版、無ければ今の行。`applied` の raw がある記録では求めない。
    let has_applied = existing.as_ref().is_some_and(|raw| raw.status == "applied");
    let has_pending_raw = existing
        .as_ref()
        .is_some_and(|raw| raw.status == "pending_ref");

    // --- `deal_link` の `external_id` と `data` の食い違い（参照先の確かめより前）---
    if kind == Kind::DealLink && deal_link_id_mismatch(&envelope.external_id, &envelope.data) {
        return reject_line(tx, &context, Reject::InvalidValue, existing.as_ref(), now);
    }

    // --- 行の中の値を確かめる（不正なら rejected。受理した版・参照待ちの版は変えない）---
    let normalized = match normalize(kind, &envelope.data, !has_applied && !has_pending_raw) {
        Ok(normalized) => normalized,
        Err(reject) => return reject_line(tx, &context, reject, existing.as_ref(), now),
    };
    let updated = match normalized_updated(&envelope.updated) {
        Ok(updated) => updated,
        Err(reject) => return reject_line(tx, &context, reject, existing.as_ref(), now),
    };

    // --- 既存の版より古い（`rejected` の raw とは比べない）---
    let reference: Option<&str> = match &pending {
        Some(p) => p.source_updated_at.as_deref(),
        None => existing
            .as_ref()
            .filter(|raw| raw.status != "rejected")
            .and_then(|raw| raw.source_updated_at.as_deref()),
    };
    if let (Some(new), Some(old)) = (&updated, reference) {
        if new.as_str() < old {
            return Ok(Outcome::Stale);
        }
    }

    // --- 参照待ちの版がある記録に、それより新しい版が来た（重ねる）---
    if let Some(p) = &pending {
        let raw_id = existing.as_ref().map(|raw| raw.raw_id).unwrap_or_default();
        let merged = merge_payload(&p.payload_json, &value)?;
        let merged_text = serde_json::to_string(&merged)?;
        let merged_data = merged
            .get("data")
            .and_then(|data| data.as_object())
            .cloned()
            .unwrap_or_default();
        // 重ねた版でも `deal_link` の `external_id` と `data` の一致を確かめる
        // （部分の行が重なって 3 項目がそろったときに、ID と中身の違うつながりができないように）。
        // 不正な版では、受理した版も参照待ちの版も変えない。
        if kind == Kind::DealLink && deal_link_id_mismatch(&envelope.external_id, &merged_data) {
            return reject_line(tx, &context, Reject::InvalidValue, existing.as_ref(), now);
        }
        let merged_normalized = match normalize(kind, &merged_data, !has_applied) {
            Ok(normalized) => normalized,
            Err(reject) => {
                // 重ねた結果が不正なら、受理した版も参照待ちの版も変えない。
                record_error(tx, run_id, line_no, reject.code())?;
                return Ok(Outcome::Rejected);
            }
        };
        // `source_updated_at` は新しい方にする（新しい版に無ければ前の版のまま）。
        let merged_updated = updated.or_else(|| p.source_updated_at.clone());

        return match missing_ref(tx, &envelope.external_id, &merged_normalized)? {
            None => {
                save_raw(
                    tx,
                    Some(raw_id),
                    &envelope,
                    RawVersion {
                        payload: &merged_text,
                        updated: merged_updated.as_deref(),
                        status: "applied",
                        error_code: None,
                    },
                    now,
                )?;
                apply_version(tx, raw_id, &envelope.external_id, &merged_normalized)?;
                delete_pending(tx, raw_id)?;
                Ok(Outcome::Applied)
            }
            Some(code) => {
                upsert_pending(
                    tx,
                    raw_id,
                    &merged_text,
                    merged_updated.as_deref(),
                    code,
                    run_id,
                    now,
                )?;
                Ok(Outcome::PendingVersion { raw_id })
            }
        };
    }

    // --- 受理した版が無く、参照待ちの版が raw にある記録に、新しい版が来た（重ねる）---
    if let Some(raw) = existing.as_ref().filter(|raw| raw.status == "pending_ref") {
        let merged = merge_payload(&raw.payload_json, &value)?;
        let merged_text = serde_json::to_string(&merged)?;
        let merged_data = merged
            .get("data")
            .and_then(|data| data.as_object())
            .cloned()
            .unwrap_or_default();
        // 重ねた版でも `deal_link` の `external_id` と `data` の一致を確かめる
        // （部分の行が重なって 3 項目がそろったときに、ID と中身の違うつながりができないように）。
        // 不正な版では、参照待ちの版（raw）を変えない。
        if kind == Kind::DealLink && deal_link_id_mismatch(&envelope.external_id, &merged_data) {
            return reject_line(tx, &context, Reject::InvalidValue, existing.as_ref(), now);
        }
        // ★ は重ねた版で確かめる（参照待ちの完全な版に部分の更新が来ても `missing_required` にしない）。
        let merged_normalized = match normalize(kind, &merged_data, true) {
            Ok(normalized) => normalized,
            Err(reject) => return reject_line(tx, &context, reject, existing.as_ref(), now),
        };
        // `source_updated_at` は新しい方にする（新しい版に無ければ前の版のまま）。
        let merged_updated = updated.or_else(|| raw.source_updated_at.clone());

        return match missing_ref(tx, &envelope.external_id, &merged_normalized)? {
            None => {
                save_raw(
                    tx,
                    Some(raw.raw_id),
                    &envelope,
                    RawVersion {
                        payload: &merged_text,
                        updated: merged_updated.as_deref(),
                        status: "applied",
                        error_code: None,
                    },
                    now,
                )?;
                apply_version(tx, raw.raw_id, &envelope.external_id, &merged_normalized)?;
                delete_pending(tx, raw.raw_id)?;
                Ok(Outcome::Applied)
            }
            Some(code) => {
                save_raw(
                    tx,
                    Some(raw.raw_id),
                    &envelope,
                    RawVersion {
                        payload: &merged_text,
                        updated: merged_updated.as_deref(),
                        status: "pending_ref",
                        error_code: Some(code),
                    },
                    now,
                )?;
                Ok(Outcome::PendingRaw {
                    source: envelope.source.clone(),
                    object_type: envelope.object_type.clone(),
                    external_id: envelope.external_id.clone(),
                })
            }
        };
    }

    // --- 参照先が無い・そろっている ---
    match missing_ref(tx, &envelope.external_id, &normalized)? {
        None => {
            let raw_id = save_raw(
                tx,
                existing.as_ref().map(|raw| raw.raw_id),
                &envelope,
                RawVersion {
                    payload: &payload,
                    updated: updated.as_deref(),
                    status: "applied",
                    error_code: None,
                },
                now,
            )?;
            apply_version(tx, raw_id, &envelope.external_id, &normalized)?;
            // `ops_raw_pending` があれば消す。
            delete_pending(tx, raw_id)?;
            Ok(Outcome::Applied)
        }
        Some(code) => {
            if has_applied {
                // 受理した版があるので、raw も core も変えず、参照待ちの版を置く。
                let raw_id = existing.as_ref().map(|raw| raw.raw_id).unwrap_or_default();
                upsert_pending(tx, raw_id, &payload, updated.as_deref(), code, run_id, now)?;
                Ok(Outcome::PendingVersion { raw_id })
            } else {
                save_raw(
                    tx,
                    existing.as_ref().map(|raw| raw.raw_id),
                    &envelope,
                    RawVersion {
                        payload: &payload,
                        updated: updated.as_deref(),
                        status: "pending_ref",
                        error_code: Some(code),
                    },
                    now,
                )?;
                Ok(Outcome::PendingRaw {
                    source: envelope.source.clone(),
                    object_type: envelope.object_type.clone(),
                    external_id: envelope.external_id.clone(),
                })
            }
        }
    }
}

/// 不正な行。
///
/// 既存の raw が無い・`rejected` なら `rejected` で保存する。既存が `applied` か `pending_ref` なら
/// **raw も core も `ops_raw_pending` も変えない**（不正な版で参照待ちの完全な版を消さない。設計 §3.2）。
/// どちらでも、理由コードは `ops_ingest_errors` に残す。
fn reject_line(
    tx: &Transaction,
    context: &LineContext,
    reject: Reject,
    existing: Option<&RawRow>,
    now: &str,
) -> Result<Outcome> {
    record_error(tx, context.run_id, context.line_no, reject.code())?;
    let overwrite = existing.is_none_or(|raw| raw.status == "rejected");
    if overwrite {
        // 入力にあった時刻は残す（`rejected` の raw とは新旧を比べないので、動作は変わらない）。
        // 時刻の形が不正なときは NULL にする（列は 6 桁にそろえた形だけを持つ）。
        let updated = normalized_updated(&context.envelope.updated).ok().flatten();
        save_raw(
            tx,
            existing.map(|raw| raw.raw_id),
            context.envelope,
            RawVersion {
                payload: context.payload,
                updated: updated.as_deref(),
                status: "rejected",
                error_code: Some(reject.code()),
            },
            now,
        )?;
    }
    Ok(Outcome::Rejected)
}

/// `deal_link` の `external_id` が `data` から作った `{from_deal_id}:{to_deal_id}:{link_type}` と違うか。
///
/// 3 項目がそろっていないときは比べられないので、食い違いとはしない（`missing_required` などは別の検査が見る）。
/// つながりを外す（消す）入力はこの形のファイルでは扱わない。
fn deal_link_id_mismatch(external_id: &str, data: &Map<String, Value>) -> bool {
    let (Some(from), Some(to), Some(link_type)) = (
        data.get("from_deal_id").and_then(Value::as_str),
        data.get("to_deal_id").and_then(Value::as_str),
        data.get("link_type").and_then(Value::as_str),
    ) else {
        return false;
    };
    external_id != format!("{from}:{to}:{link_type}")
}

/// 行を読み終えたあと、参照待ちだった行を最後の状態で数え直す。
///
/// 「最後の状態」で数え直すのは、版が受理した raw・参照待ちの版に入った（重ねた）行だけ。
/// `rejected`・`stale`・`errors` の行は、その行の結果のまま数える（後の行で記録の状態が変わっても
/// 数え直さない）。これで、その回の `rejected` と `errors` の合計が `ops_ingest_errors` の行数と同じになる。
fn finalize_outcomes(conn: &Connection, outcomes: &mut [Outcome]) -> Result<()> {
    for outcome in outcomes.iter_mut() {
        match outcome {
            Outcome::PendingRaw {
                source,
                object_type,
                external_id,
            } => {
                let status: Option<String> = conn
                    .query_row(
                        "SELECT status FROM ops_raw_records
                          WHERE source = ?1 AND object_type = ?2 AND external_id = ?3",
                        params![source.as_str(), object_type.as_str(), external_id.as_str()],
                        |row| row.get(0),
                    )
                    .optional()?;
                if status.as_deref() == Some("applied") {
                    *outcome = Outcome::Applied;
                }
            }
            Outcome::PendingVersion { raw_id } => {
                let still_pending: bool = conn.query_row(
                    "SELECT EXISTS (SELECT 1 FROM ops_raw_pending WHERE raw_id = ?1)",
                    [*raw_id],
                    |row| row.get(0),
                )?;
                if !still_pending {
                    *outcome = Outcome::Applied;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 反映し直し（`reprocess`）
// ---------------------------------------------------------------------------

fn reprocess_once(conn: &mut Connection) -> Result<usize> {
    let targets: Vec<i64> = {
        let mut stmt = conn.prepare(
            "SELECT raw_id FROM ops_raw_records WHERE status = 'pending_ref'
             UNION
             SELECT raw_id FROM ops_raw_pending
             ORDER BY raw_id",
        )?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        rows.collect::<rusqlite::Result<Vec<i64>>>()?
    };

    let mut applied = 0usize;
    for raw_id in targets {
        let tx = conn.transaction()?;
        if reprocess_one(&tx, raw_id)? {
            applied += 1;
        }
        tx.commit()?;
    }
    Ok(applied)
}

/// 1 件を反映し直す。`applied` にできたら true。
fn reprocess_one(tx: &Transaction, raw_id: i64) -> Result<bool> {
    let Some(raw) = tx
        .query_row(
            "SELECT source, object_type, external_id, payload_json, source_updated_at, status
               FROM ops_raw_records WHERE raw_id = ?1",
            [raw_id],
            |row| {
                Ok(RawFull {
                    source: row.get(0)?,
                    object_type: row.get(1)?,
                    external_id: row.get(2)?,
                    payload_json: row.get(3)?,
                    source_updated_at: row.get(4)?,
                    status: row.get(5)?,
                })
            },
        )
        .optional()?
    else {
        return Ok(false);
    };
    let Some(kind) = kind_of(&raw.source, &raw.object_type) else {
        return Ok(false);
    };
    let has_applied = raw.status == "applied";

    // 参照待ちの版（受理した版がある記録）。
    let pending: Option<PendingRow> = tx
        .query_row(
            "SELECT payload_json, source_updated_at, fetched_at FROM ops_raw_pending WHERE raw_id = ?1",
            [raw_id],
            |row| {
                Ok(PendingRow {
                    payload_json: row.get(0)?,
                    source_updated_at: row.get(1)?,
                    fetched_at: row.get(2)?,
                })
            },
        )
        .optional()?;

    if let Some(p) = pending {
        let Some(data) = data_of(&p.payload_json) else {
            return Ok(false);
        };
        let normalized = match normalize(kind, &data, !has_applied) {
            Ok(normalized) => normalized,
            Err(_) => return Ok(false),
        };
        if missing_ref(tx, &raw.external_id, &normalized)?.is_some() {
            // まだ参照先が無い。
            return Ok(false);
        }
        // 受理した版より新しいときだけ反映して raw を置き換える（古ければ反映せずに消す）。
        let newer = match (&p.source_updated_at, &raw.source_updated_at) {
            (Some(new), Some(old)) => new.as_str() >= old.as_str(),
            _ => true,
        };
        let mut applied = false;
        if newer {
            tx.execute(
                "UPDATE ops_raw_records
                    SET payload_json = ?1, source_updated_at = ?2, fetched_at = ?3,
                        status = 'applied', error_code = NULL
                  WHERE raw_id = ?4",
                params![p.payload_json, p.source_updated_at, p.fetched_at, raw_id],
            )?;
            apply_version(tx, raw_id, &raw.external_id, &normalized)?;
            applied = true;
        }
        delete_pending(tx, raw_id)?;
        return Ok(applied);
    }

    if raw.status != "pending_ref" {
        return Ok(false);
    }
    let Some(data) = data_of(&raw.payload_json) else {
        return Ok(false);
    };
    let normalized = match normalize(kind, &data, true) {
        Ok(normalized) => normalized,
        Err(_) => return Ok(false),
    };
    if missing_ref(tx, &raw.external_id, &normalized)?.is_some() {
        return Ok(false);
    }
    tx.execute(
        "UPDATE ops_raw_records SET status = 'applied', error_code = NULL WHERE raw_id = ?1",
        [raw_id],
    )?;
    apply_version(tx, raw_id, &raw.external_id, &normalized)?;
    Ok(true)
}

// ---------------------------------------------------------------------------
// raw・参照待ちの版の保存
// ---------------------------------------------------------------------------

struct RawRow {
    raw_id: i64,
    status: String,
    source_updated_at: Option<String>,
    payload_json: String,
}

struct RawFull {
    source: String,
    object_type: String,
    external_id: String,
    payload_json: String,
    source_updated_at: Option<String>,
    status: String,
}

struct PendingRow {
    payload_json: String,
    source_updated_at: Option<String>,
    fetched_at: String,
}

/// 行の外側（`source`・`object_type`・`external_id`・`source_updated_at`・`data`）。
struct Envelope {
    source: String,
    object_type: String,
    external_id: String,
    /// `source_updated_at` の入力（形の検査はあとで行う）。
    updated: Option<Value>,
    data: Map<String, Value>,
}

/// 必須の 4 項目（`source`・`object_type`・`external_id`・`data`）を読む。型が違えば `None`。
fn parse_envelope(value: &Value) -> Option<Envelope> {
    let object = value.as_object()?;
    let source = object.get("source")?.as_str()?.to_string();
    let object_type = object.get("object_type")?.as_str()?.to_string();
    let external_id = object.get("external_id")?.as_str()?;
    if external_id.is_empty() {
        return None;
    }
    let data = object.get("data")?.as_object()?.clone();
    Some(Envelope {
        source,
        object_type,
        external_id: external_id.to_string(),
        updated: object.get("source_updated_at").cloned(),
        data,
    })
}

fn data_of(payload_json: &str) -> Option<Map<String, Value>> {
    let value: Value = serde_json::from_str(payload_json).ok()?;
    value.get("data")?.as_object().cloned()
}

/// raw を保存して `raw_id` を返す（あれば上書き、なければ入れる）。
fn save_raw(
    tx: &Transaction,
    raw_id: Option<i64>,
    envelope: &Envelope,
    version: RawVersion,
    now: &str,
) -> Result<i64> {
    match raw_id {
        Some(raw_id) => {
            tx.execute(
                "UPDATE ops_raw_records
                    SET payload_json = ?1, source_updated_at = ?2, fetched_at = ?3,
                        status = ?4, error_code = ?5
                  WHERE raw_id = ?6",
                params![
                    version.payload,
                    version.updated,
                    now,
                    version.status,
                    version.error_code,
                    raw_id
                ],
            )?;
            Ok(raw_id)
        }
        None => {
            tx.execute(
                "INSERT INTO ops_raw_records
                   (source, object_type, external_id, payload_json, source_updated_at, fetched_at, status, error_code)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    envelope.source,
                    envelope.object_type,
                    envelope.external_id,
                    version.payload,
                    version.updated,
                    now,
                    version.status,
                    version.error_code
                ],
            )?;
            Ok(tx.last_insert_rowid())
        }
    }
}

fn upsert_pending(
    tx: &Transaction,
    raw_id: i64,
    payload: &str,
    updated: Option<&str>,
    error_code: &str,
    run_id: i64,
    now: &str,
) -> Result<()> {
    tx.execute(
        "INSERT INTO ops_raw_pending
           (raw_id, payload_json, source_updated_at, error_code, first_run_id, fetched_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (raw_id) DO UPDATE SET
           payload_json = excluded.payload_json,
           source_updated_at = excluded.source_updated_at,
           error_code = excluded.error_code,
           fetched_at = excluded.fetched_at",
        params![raw_id, payload, updated, error_code, run_id, now],
    )?;
    Ok(())
}

fn delete_pending(tx: &Transaction, raw_id: i64) -> Result<()> {
    tx.execute("DELETE FROM ops_raw_pending WHERE raw_id = ?1", [raw_id])?;
    Ok(())
}

/// 参照待ちの版の `data` に、新しい版の項目を 1 つずつ重ねる（新しい版に無い項目は前の値を残す）。
///
/// 取引の項目（`properties`）だけは名前ごとに重ねる（反映の「`properties` の中も同じ（無い名前は残す、
/// null は値を NULL にする）」に合わせる）。配列（`deal_ids` など）は丸ごと置き換える。
fn merge_payload(old: &str, new_line: &Value) -> Result<Value> {
    let mut base: Value = serde_json::from_str(old)?;
    let new_object = new_line
        .as_object()
        .ok_or_else(|| anyhow!("取り込みの行がオブジェクトではありません"))?;
    let base_object = base
        .as_object_mut()
        .ok_or_else(|| anyhow!("参照待ちの版がオブジェクトではありません"))?;

    // `source_updated_at` は新しい方にする（新しい版に値が書かれたときだけ上書き）。
    if let Some(updated) = new_object.get("source_updated_at") {
        if !updated.is_null() {
            base_object.insert("source_updated_at".to_string(), updated.clone());
        }
    }

    let new_data = new_object
        .get("data")
        .and_then(|data| data.as_object())
        .ok_or_else(|| anyhow!("取り込みの行に data がありません"))?;
    let base_data = base_object
        .entry("data".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    let base_data = base_data
        .as_object_mut()
        .ok_or_else(|| anyhow!("参照待ちの版の data がオブジェクトではありません"))?;
    for (key, value) in new_data {
        // 取引の項目（`properties`）は名前ごとに重ねる（新しい版に無い名前は前の値を残す。
        // 新しい版で null と書かれた名前は null にする）。
        if key == "properties" {
            match (base_data.get("properties"), value) {
                // 新しい版が null（指定なし）なら、前の値を残す。
                (_, Value::Null) => continue,
                (Some(Value::Object(old)), Value::Object(new)) => {
                    let mut merged = old.clone();
                    for (name, item) in new {
                        merged.insert(name.clone(), item.clone());
                    }
                    base_data.insert(key.clone(), Value::Object(merged));
                    continue;
                }
                _ => {}
            }
        }
        base_data.insert(key.clone(), value.clone());
    }
    Ok(base)
}

// ---------------------------------------------------------------------------
// 参照先の検査
// ---------------------------------------------------------------------------

/// 参照先（取引・会社）が無ければ理由コードを返す。
fn missing_ref(
    tx: &Transaction,
    external_id: &str,
    normalized: &Normalized,
) -> Result<Option<&'static str>> {
    let missing = match normalized {
        Normalized::Company { .. } => None,
        Normalized::Deal { company_id, .. } => match company_id {
            Field::Value(id) if company_of(tx, id)?.is_none() => Some("missing_company"),
            _ => None,
        },
        Normalized::DealHistory { .. } => {
            if deal_of(tx, external_id)?.is_none() {
                Some("missing_deal")
            } else {
                None
            }
        }
        Normalized::DealLink { from, to, .. } => {
            let from_ok = match from {
                Field::Value(id) => deal_of(tx, id)?.is_some(),
                _ => true,
            };
            let to_ok = match to {
                Field::Value(id) => deal_of(tx, id)?.is_some(),
                _ => true,
            };
            if from_ok && to_ok {
                None
            } else {
                Some("missing_deal")
            }
        }
        Normalized::Call(activity) => match &activity.deal {
            Field::Value(DealPick::Direct(id)) | Field::Value(DealPick::Contact(id)) => {
                if deal_of(tx, id)?.is_none() {
                    Some("missing_deal")
                } else {
                    None
                }
            }
            _ => None,
        },
        Normalized::CallLog(_) => None,
    };
    Ok(missing)
}

fn deal_of(tx: &Transaction, hubspot_deal_id: &str) -> Result<Option<i64>> {
    Ok(tx
        .query_row(
            "SELECT deal_id FROM ops_deals WHERE hubspot_deal_id = ?1",
            [hubspot_deal_id],
            |row| row.get(0),
        )
        .optional()?)
}

fn company_of(tx: &Transaction, hubspot_company_id: &str) -> Result<Option<i64>> {
    Ok(tx
        .query_row(
            "SELECT company_id FROM ops_companies WHERE hubspot_company_id = ?1",
            [hubspot_company_id],
            |row| row.get(0),
        )
        .optional()?)
}

fn member_of(tx: &Transaction, source: &str, external_id: &str) -> Result<Option<String>> {
    Ok(tx
        .query_row(
            "SELECT member_id FROM ops_member_identities WHERE source = ?1 AND external_id = ?2",
            params![source, external_id],
            |row| row.get(0),
        )
        .optional()?)
}

/// 反映した core の行を `ops_raw_links` に記録する。
fn link(tx: &Transaction, raw_id: i64, core_table: &str, core_key: &str) -> Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO ops_raw_links (raw_id, core_table, core_key) VALUES (?1, ?2, ?3)",
        params![raw_id, core_table, core_key],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// core への反映
// ---------------------------------------------------------------------------

fn apply_version(
    tx: &Transaction,
    raw_id: i64,
    external_id: &str,
    normalized: &Normalized,
) -> Result<()> {
    match normalized {
        Normalized::Company { name } => {
            let existing = company_of(tx, external_id)?;
            let company_id = match existing {
                Some(company_id) => {
                    if let Field::Value(name) = name {
                        tx.execute(
                            "UPDATE ops_companies SET name = ?1 WHERE company_id = ?2",
                            params![name, company_id],
                        )?;
                    }
                    company_id
                }
                None => {
                    let Field::Value(name) = name else {
                        bail!("会社の名前がありません（取り込みの不整合）");
                    };
                    tx.execute(
                        "INSERT INTO ops_companies (hubspot_company_id, name) VALUES (?1, ?2)",
                        params![external_id, name],
                    )?;
                    tx.last_insert_rowid()
                }
            };
            link(tx, raw_id, "ops_companies", &company_id.to_string())?;
        }

        Normalized::Deal {
            name,
            pipeline,
            stage,
            created_at,
            owner_id,
            company_id,
            properties,
        } => {
            let deal_id = match deal_of(tx, external_id)? {
                Some(deal_id) => {
                    // 入力に無い項目は既存の値を残す。null と書かれた項目は空にする。
                    if let Field::Value(value) = name {
                        tx.execute(
                            "UPDATE ops_deals SET name = ?1 WHERE deal_id = ?2",
                            params![value, deal_id],
                        )?;
                    }
                    if let Field::Value(value) = pipeline {
                        tx.execute(
                            "UPDATE ops_deals SET pipeline = ?1 WHERE deal_id = ?2",
                            params![value, deal_id],
                        )?;
                    }
                    if let Field::Value(value) = stage {
                        tx.execute(
                            "UPDATE ops_deals SET stage = ?1 WHERE deal_id = ?2",
                            params![value, deal_id],
                        )?;
                    }
                    if let Field::Value(value) = created_at {
                        tx.execute(
                            "UPDATE ops_deals SET created_at = ?1 WHERE deal_id = ?2",
                            params![value, deal_id],
                        )?;
                    }
                    match owner_id {
                        Field::Absent => {}
                        Field::Null => {
                            tx.execute(
                                "UPDATE ops_deals SET owner_member_id = NULL WHERE deal_id = ?1",
                                [deal_id],
                            )?;
                        }
                        Field::Value(owner) => {
                            let member = member_of(tx, "hubspot_owner", owner)?;
                            tx.execute(
                                "UPDATE ops_deals SET owner_member_id = ?1 WHERE deal_id = ?2",
                                params![member, deal_id],
                            )?;
                        }
                    }
                    match company_id {
                        Field::Absent => {}
                        Field::Null => {
                            tx.execute(
                                "UPDATE ops_deals SET company_id = NULL WHERE deal_id = ?1",
                                [deal_id],
                            )?;
                        }
                        Field::Value(company) => {
                            let company = company_of(tx, company)?.ok_or_else(|| {
                                anyhow!("参照先の会社が見つかりません（取り込みの不整合）")
                            })?;
                            tx.execute(
                                "UPDATE ops_deals SET company_id = ?1 WHERE deal_id = ?2",
                                params![company, deal_id],
                            )?;
                        }
                    }
                    deal_id
                }
                None => {
                    let (
                        Field::Value(name),
                        Field::Value(pipeline),
                        Field::Value(stage),
                        Field::Value(created_at),
                    ) = (name, pipeline, stage, created_at)
                    else {
                        bail!("取引の必須の項目がありません（取り込みの不整合）");
                    };
                    let owner = match owner_id {
                        Field::Value(owner) => member_of(tx, "hubspot_owner", owner)?,
                        _ => None,
                    };
                    let company = match company_id {
                        Field::Value(company) => {
                            Some(company_of(tx, company)?.ok_or_else(|| {
                                anyhow!("参照先の会社が見つかりません（取り込みの不整合）")
                            })?)
                        }
                        _ => None,
                    };
                    tx.execute(
                        "INSERT INTO ops_deals
                           (hubspot_deal_id, company_id, name, pipeline, stage, owner_member_id, created_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                        params![external_id, company, name, pipeline, stage, owner, created_at],
                    )?;
                    tx.last_insert_rowid()
                }
            };
            link(tx, raw_id, "ops_deals", &deal_id.to_string())?;

            // 許可した名前の今の値。入力に無い名前は残す。
            for (property, value) in properties {
                tx.execute(
                    "INSERT INTO ops_deal_properties (deal_id, name, value) VALUES (?1, ?2, ?3)
                     ON CONFLICT (deal_id, name) DO UPDATE SET value = excluded.value",
                    params![deal_id, property, value],
                )?;
                link(
                    tx,
                    raw_id,
                    "ops_deal_properties",
                    &format!("{deal_id}|{property}"),
                )?;
            }
        }

        Normalized::DealHistory {
            stages,
            roles,
            properties,
        } => {
            let deal_id = deal_of(tx, external_id)?
                .ok_or_else(|| anyhow!("参照先の取引が見つかりません（取り込みの不整合）"))?;
            // 履歴は足すだけ（入力に無い古い履歴は消さない）。
            for stage in stages {
                tx.execute(
                    "INSERT OR IGNORE INTO ops_deal_stage_history
                       (deal_id, pipeline, stage, entered_at, entered_date)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        deal_id,
                        stage.pipeline,
                        stage.stage,
                        stage.entered_at,
                        time::jst_date(&stage.entered_at)?
                    ],
                )?;
                link(
                    tx,
                    raw_id,
                    "ops_deal_stage_history",
                    &format!("{deal_id}|{}|{}", stage.stage, stage.entered_at),
                )?;
            }
            for role in roles {
                let member = match &role.owner_id {
                    Some(owner) => member_of(tx, "hubspot_owner", owner)?,
                    None => None,
                };
                tx.execute(
                    "INSERT OR IGNORE INTO ops_deal_roles
                       (deal_id, role, member_id, external_owner_id, valid_from_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![deal_id, role.role, member, role.owner_id, role.at],
                )?;
                link(
                    tx,
                    raw_id,
                    "ops_deal_roles",
                    &format!("{deal_id}|{}|{}", role.role, role.at),
                )?;
            }
            for property in properties {
                tx.execute(
                    "INSERT OR IGNORE INTO ops_deal_property_history
                       (deal_id, name, value, changed_at)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![deal_id, property.name, property.value, property.at],
                )?;
                link(
                    tx,
                    raw_id,
                    "ops_deal_property_history",
                    &format!("{deal_id}|{}|{}", property.name, property.at),
                )?;
            }
        }

        Normalized::DealLink {
            from,
            to,
            link_type,
        } => {
            // つながりは足すだけ。入力に無い項目があれば、この版では何も足さない。
            let (Field::Value(from), Field::Value(to), Field::Value(link_type)) =
                (from, to, link_type)
            else {
                return Ok(());
            };
            let from_id = deal_of(tx, from)?
                .ok_or_else(|| anyhow!("参照先の取引が見つかりません（取り込みの不整合）"))?;
            let to_id = deal_of(tx, to)?
                .ok_or_else(|| anyhow!("参照先の取引が見つかりません（取り込みの不整合）"))?;
            tx.execute(
                // 日付から作った継続の結び付け（`derived`。RL45）が同じ組にあれば、受け渡しの行を正とする。
                "INSERT INTO ops_deal_links (from_deal_id, to_deal_id, link_type, source)
                 VALUES (?1, ?2, ?3, 'hubspot')
                 ON CONFLICT (from_deal_id, to_deal_id, link_type)
                 DO UPDATE SET source = excluded.source WHERE source = 'derived'",
                params![from_id, to_id, link_type],
            )?;
            link(
                tx,
                raw_id,
                "ops_deal_links",
                &format!("{from_id}|{to_id}|{link_type}"),
            )?;
        }

        Normalized::Call(activity) => apply_activity(
            tx,
            raw_id,
            "hubspot",
            "hubspot_owner",
            external_id,
            activity,
        )?,
        Normalized::CallLog(activity) => apply_activity(
            tx,
            raw_id,
            "zoom_phone",
            "zoom_phone_user",
            external_id,
            activity,
        )?,
    }
    Ok(())
}

/// 活動（通話）を入れる・直す。
fn apply_activity(
    tx: &Transaction,
    raw_id: i64,
    source: &str,
    identity_source: &str,
    external_id: &str,
    activity: &ActivityInput,
) -> Result<()> {
    let existing: Option<ActivityRow> = tx
        .query_row(
            "SELECT activity_id, member_id, deal_id, occurred_at, occurred_date, duration_sec,
                    direction, call_result, counterpart_tail, deal_via
               FROM ops_activities WHERE source = ?1 AND source_activity_id = ?2",
            params![source, external_id],
            |row| {
                Ok(ActivityRow {
                    activity_id: row.get(0)?,
                    member_id: row.get(1)?,
                    deal_id: row.get(2)?,
                    occurred_at: row.get(3)?,
                    occurred_date: row.get(4)?,
                    duration_sec: row.get(5)?,
                    direction: row.get(6)?,
                    call_result: row.get(7)?,
                    counterpart_tail: row.get(8)?,
                    deal_via: row.get(9)?,
                })
            },
        )
        .optional()?;

    // 入力に無い項目は既存の値を残す。null と書かれた項目は空にする。
    let member_id = match &activity.member_external {
        Field::Absent => existing.as_ref().and_then(|row| row.member_id.clone()),
        Field::Null => None,
        Field::Value(id) => member_of(tx, identity_source, id)?,
    };
    let occurred_at = match &activity.occurred_at {
        Field::Absent => existing
            .as_ref()
            .map(|row| row.occurred_at.clone())
            .ok_or_else(|| anyhow!("通話の時刻がありません（取り込みの不整合）"))?,
        Field::Null => bail!("通話の時刻がありません（取り込みの不整合）"),
        Field::Value(value) => value.clone(),
    };
    let occurred_date = match &activity.occurred_at {
        Field::Value(_) => time::jst_date(&occurred_at)?,
        _ => existing
            .as_ref()
            .map(|row| row.occurred_date.clone())
            .unwrap_or_default(),
    };
    let duration_sec = activity
        .duration_sec
        .resolve(existing.as_ref().and_then(|row| row.duration_sec));
    let direction = activity
        .direction
        .resolve(existing.as_ref().and_then(|row| row.direction.clone()));
    let call_result = activity
        .call_result
        .resolve(existing.as_ref().and_then(|row| row.call_result.clone()))
        .or_else(|| Some("other".to_string()));
    let counterpart_tail = activity.tail.resolve(
        existing
            .as_ref()
            .and_then(|row| row.counterpart_tail.clone()),
    );
    let (deal_id, deal_via) = match &activity.deal {
        Field::Absent => (
            existing.as_ref().and_then(|row| row.deal_id),
            existing.as_ref().and_then(|row| row.deal_via.clone()),
        ),
        Field::Null | Field::Value(DealPick::None) => (None, None),
        Field::Value(DealPick::Direct(id)) => (
            Some(
                deal_of(tx, id)?
                    .ok_or_else(|| anyhow!("参照先の取引が見つかりません（取り込みの不整合）"))?,
            ),
            Some("direct".to_string()),
        ),
        Field::Value(DealPick::Contact(id)) => (
            Some(
                deal_of(tx, id)?
                    .ok_or_else(|| anyhow!("参照先の取引が見つかりません（取り込みの不整合）"))?,
            ),
            Some("contact".to_string()),
        ),
    };

    let activity_id = match &existing {
        Some(row) => {
            tx.execute(
                "UPDATE ops_activities
                    SET member_id = ?1, deal_id = ?2, occurred_at = ?3, occurred_date = ?4,
                        duration_sec = ?5, direction = ?6, call_result = ?7,
                        counterpart_tail = ?8, deal_via = ?9, raw_id = ?10
                  WHERE activity_id = ?11",
                params![
                    member_id,
                    deal_id,
                    occurred_at,
                    occurred_date,
                    duration_sec,
                    direction,
                    call_result,
                    counterpart_tail,
                    deal_via,
                    raw_id,
                    row.activity_id
                ],
            )?;
            // 訂正で時刻・相手番号・メンバーのどれかが変わったら、照合の行を消してやり直す（RL04）。
            if row.occurred_at != occurred_at
                || row.counterpart_tail != counterpart_tail
                || row.member_id != member_id
            {
                tx.execute(
                    "DELETE FROM ops_call_matches WHERE zoom_activity_id = ?1 OR hubspot_activity_id = ?1",
                    [row.activity_id],
                )?;
            }
            row.activity_id
        }
        None => {
            tx.execute(
                "INSERT INTO ops_activities
                   (source, source_activity_id, activity_type, member_id, deal_id, company_id,
                    occurred_at, occurred_date, duration_sec, direction, call_result,
                    counterpart_tail, deal_via, raw_id)
                 VALUES (?1, ?2, 'call', ?3, ?4, NULL, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    source,
                    external_id,
                    member_id,
                    deal_id,
                    occurred_at,
                    occurred_date,
                    duration_sec,
                    direction,
                    call_result,
                    counterpart_tail,
                    deal_via,
                    raw_id
                ],
            )?;
            tx.last_insert_rowid()
        }
    };

    // 本文は空文字・無しなら入れない（既存の本文は残す）。
    if let Field::Value(body) = &activity.body {
        if !body.is_empty() {
            tx.execute(
                "INSERT INTO ops_activity_bodies (activity_id, body_text) VALUES (?1, ?2)
                 ON CONFLICT (activity_id) DO UPDATE SET body_text = excluded.body_text",
                params![activity_id, body],
            )?;
        }
    }

    link(tx, raw_id, "ops_activities", &activity_id.to_string())?;
    Ok(())
}

struct ActivityRow {
    activity_id: i64,
    member_id: Option<String>,
    deal_id: Option<i64>,
    occurred_at: String,
    occurred_date: String,
    duration_sec: Option<i64>,
    direction: Option<String>,
    call_result: Option<String>,
    counterpart_tail: Option<String>,
    deal_via: Option<String>,
}

// ---------------------------------------------------------------------------
// 純粋な計算: 時刻の形・末尾 9 桁・値の変換
// ---------------------------------------------------------------------------

/// 受け付ける時刻の形（`YYYY-MM-DDTHH:MM:SSZ`、または秒の後ろに小数 1〜9 桁）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Instant {
    /// core の時刻（小数を切り捨てた `YYYY-MM-DDTHH:MM:SSZ`）。
    pub core: String,
    /// 比較用の時刻（6 桁にそろえた `YYYY-MM-DDTHH:MM:SS.ffffffZ`）。
    pub micro: String,
}

/// 時刻の文字列を検査して、core 用と比較用の形にする。それ以外は `None`。
///
/// 小数は 6 桁（マイクロ秒）にそろえる（足りなければ 0 を足し、7 桁目以降は切り捨て）。
pub(crate) fn parse_instant(text: &str) -> Option<Instant> {
    if !text.is_ascii() {
        return None;
    }
    let head = text.get(..19)?;
    let tail = text.get(19..)?;
    let fraction = if tail == "Z" {
        ""
    } else {
        let fraction = tail.strip_suffix('Z')?.strip_prefix('.')?;
        if fraction.is_empty()
            || fraction.len() > 9
            || !fraction.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        fraction
    };
    // 桁と区切り、有効な日時かどうかは time.rs の検査に任せる。
    let core = format!("{head}Z");
    time::parse_utc(&core).ok()?;

    let mut micro = String::with_capacity(6);
    for index in 0..6 {
        micro.push(
            fraction
                .as_bytes()
                .get(index)
                .map(|b| *b as char)
                .unwrap_or('0'),
        );
    }
    Some(Instant {
        core,
        micro: format!("{head}.{micro}Z"),
    })
}

/// 番号から数字だけを取り出した末尾 9 桁。9 桁に足りなければ `None`。
pub(crate) fn tail9(number: &str) -> Option<String> {
    let digits: Vec<char> = number.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 9 {
        return None;
    }
    Some(digits[digits.len() - 9..].iter().collect())
}

/// HubSpot の `disposition` → `call_result`。
pub(crate) fn hubspot_call_result(disposition: Option<&str>) -> &'static str {
    match disposition {
        Some("接続済み") => "connected",
        Some("応答なし") => "no_answer",
        Some("話し中") => "busy",
        Some("留守録") | Some("伝言") => "voicemail",
        _ => "other",
    }
}

/// Zoom Phone の `result` → `call_result`。
pub(crate) fn zoom_call_result(result: Option<&str>) -> &'static str {
    match result {
        Some("Auto Recorded") => "connected",
        Some("No Answer") => "no_answer",
        Some("Busy") => "busy",
        Some("Voicemail") => "voicemail",
        _ => "other",
    }
}

/// 取引の項目のうち、`ops_deal_properties` に入れる名前。
const DEAL_PROPERTIES: [&str; 17] = [
    "contract_type",
    "number_of_sales",
    "shoudanzokusei",
    "hs_object_source",
    "hs_object_source_detail_1",
    "aposyutokubi",
    "bpo_appo_date",
    // 2026-12-18 RL16 で追加。値は文字列のまま持つ（日付の形は読む側が確かめる）。
    "contract_start_date",
    "scheduled_business_meeting_date",
    // 2026-12-19 RL34 で追加（アポのランク・アポの自動判定の区分。値は文字列のまま持つ）。
    "talk_apo_rank",
    "apo_ai_grade",
    // 2026-12-21 RL41 で追加（CS の応募・面接・内定・採用の数）。値は文字列のまま持ち、
    // 数として読めるかは読む側（CS の書き出し）が確かめる（形の違う値で取引ごと受け付けなくしない）。
    "oubo",
    "mensetu",
    "naite",
    "syoudaku",
    // 2026-12-21 RL42 で追加（契約満了日。HubSpot の型は date。値は文字列のまま持つ）。
    "contract_expiration_date",
    // 2026-12-22 RL44 で追加（CS 提案内容メモ。変換が本文を外し、記入の有無 "1" だけを持つ）。
    "teian",
];

/// 取引の項目の変更履歴のうち、`ops_deal_property_history` に入れる名前。
const HISTORY_PROPERTIES: [&str; 9] = [
    "bpo_51",
    "nitteigiri",
    "shoudanzokusei",
    "aposyutokubi",
    "bpo_appo_date",
    // RL41（HubSpot の履歴は 1 項目 20 件まで。受け渡しのたびに足して積む）。
    "oubo",
    "mensetu",
    "naite",
    "syoudaku",
];

/// `deal_history.roles` のキー → `ops_deal_roles.role`。
const ROLE_KEYS: [(&str, &str); 5] = [
    ("hubspot_owner_id", "owner"),
    ("consultant", "consultant"),
    ("aposyutokusya", "appointment_setter"),
    ("bpo_26", "bpo_appointment_setter"),
    ("bpo_56", "contact_recorder"),
];

/// `ops_deal_links.link_type` が取れる値。
const LINK_TYPES: [&str; 4] = ["accounting", "renewal", "option", "other"];

// ---------------------------------------------------------------------------
// 値の検査（DB を使わない）
// ---------------------------------------------------------------------------

/// 受け付けない値の理由コード（`rejected` の `error_code`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reject {
    /// ★ の項目が無い（初めての取り込み）。
    MissingRequired,
    /// 時刻の形が違う。
    InvalidTime,
    /// 許可されない値・型・負の数。
    InvalidValue,
    /// null にできない項目に null。
    NullNotAllowed,
}

impl Reject {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Reject::MissingRequired => "missing_required",
            Reject::InvalidTime => "invalid_time",
            Reject::InvalidValue => "invalid_value",
            Reject::NullNotAllowed => "null_not_allowed",
        }
    }
}

/// 入力に無い（既存の値を残す）/ null と書かれた（空にする）/ 値がある。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Field<T> {
    Absent,
    Null,
    Value(T),
}

impl<T: Clone> Field<T> {
    /// 入力に無ければ `fallback`（既存の値・既定値）にする。
    fn resolve(&self, fallback: Option<T>) -> Option<T> {
        match self {
            Field::Absent => fallback,
            Field::Null => None,
            Field::Value(value) => Some(value.clone()),
        }
    }
}

/// 受け付ける (source, object_type) の組。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Company,
    Deal,
    DealHistory,
    DealLink,
    Call,
    CallLog,
}

pub(crate) fn kind_of(source: &str, object_type: &str) -> Option<Kind> {
    match (source, object_type) {
        ("hubspot", "company") => Some(Kind::Company),
        ("hubspot", "deal") => Some(Kind::Deal),
        ("hubspot", "deal_history") => Some(Kind::DealHistory),
        ("hubspot", "deal_link") => Some(Kind::DealLink),
        ("hubspot", "call") => Some(Kind::Call),
        ("zoom_phone", "call_log") => Some(Kind::CallLog),
        _ => None,
    }
}

/// 通話に付く取引の決め方（設計 §3.4）。どれか 1 つに決められないときは付けない。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DealPick {
    None,
    Direct(String),
    Contact(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StageRow {
    pipeline: String,
    stage: String,
    entered_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RoleRow {
    role: &'static str,
    owner_id: Option<String>,
    at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PropertyRow {
    name: String,
    value: Option<String>,
    at: String,
}

/// 通話（HubSpot の call・Zoom Phone の call_log で共通の項目）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActivityInput {
    occurred_at: Field<String>,
    direction: Field<String>,
    /// `owner_id`（HubSpot）/ `user_id`（Zoom Phone）。
    member_external: Field<String>,
    duration_sec: Field<i64>,
    call_result: Field<String>,
    tail: Field<String>,
    deal: Field<DealPick>,
    body: Field<String>,
}

/// 検査を通った値（core へ反映する形）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Normalized {
    Company {
        name: Field<String>,
    },
    Deal {
        name: Field<String>,
        pipeline: Field<String>,
        stage: Field<String>,
        created_at: Field<String>,
        owner_id: Field<String>,
        company_id: Field<String>,
        properties: Vec<(String, Option<String>)>,
    },
    DealHistory {
        stages: Vec<StageRow>,
        roles: Vec<RoleRow>,
        properties: Vec<PropertyRow>,
    },
    DealLink {
        from: Field<String>,
        to: Field<String>,
        link_type: Field<String>,
    },
    Call(ActivityInput),
    CallLog(ActivityInput),
}

/// `data` を検査して、core へ反映する形にする。
///
/// `required` が true（受理した版が無い＝初めての取り込み）のときだけ ★ の項目を必須にする。
pub(crate) fn normalize(
    kind: Kind,
    data: &Map<String, Value>,
    required: bool,
) -> std::result::Result<Normalized, Reject> {
    match kind {
        Kind::Company => Ok(Normalized::Company {
            name: star_string(data, "name", required)?,
        }),

        Kind::Deal => Ok(Normalized::Deal {
            name: star_string(data, "name", required)?,
            pipeline: star_string(data, "pipeline", required)?,
            stage: star_string(data, "stage", required)?,
            created_at: star_time(data, "created_at", required)?,
            owner_id: opt_string(data, "owner_id")?,
            company_id: opt_string(data, "company_id")?,
            properties: deal_properties(data.get("properties"))?,
        }),

        Kind::DealHistory => Ok(Normalized::DealHistory {
            stages: stages(data.get("stages"))?,
            roles: roles(data.get("roles"))?,
            properties: history_properties(data.get("properties"))?,
        }),

        Kind::DealLink => {
            let from = star_string(data, "from_deal_id", required)?;
            let to = star_string(data, "to_deal_id", required)?;
            let link_type = star_string(data, "link_type", required)?;
            if let Field::Value(value) = &link_type {
                if !LINK_TYPES.contains(&value.as_str()) {
                    return Err(Reject::InvalidValue);
                }
            }
            if let (Field::Value(from), Field::Value(to)) = (&from, &to) {
                if from == to {
                    return Err(Reject::InvalidValue);
                }
            }
            Ok(Normalized::DealLink {
                from,
                to,
                link_type,
            })
        }

        Kind::Call => {
            let occurred_at = star_time(data, "occurred_at", required)?;
            let direction = direction_of(data, "direction", required, true)?;
            let owner_id = opt_string(data, "owner_id")?;
            let duration_sec = match data.get("duration_ms") {
                None => Field::Absent,
                Some(Value::Null) => Field::Null,
                Some(Value::Number(number)) => match number.as_i64() {
                    Some(ms) if ms >= 0 => Field::Value(ms / 1000),
                    _ => return Err(Reject::InvalidValue),
                },
                Some(_) => return Err(Reject::InvalidValue),
            };
            let call_result = match data.get("disposition") {
                None => Field::Absent,
                Some(Value::Null) => Field::Value(hubspot_call_result(None).to_string()),
                Some(Value::String(text)) => {
                    Field::Value(hubspot_call_result(Some(text)).to_string())
                }
                Some(_) => return Err(Reject::InvalidValue),
            };
            // 外向きは相手（`to_number`）、内向きは HubSpot は NULL。
            // 質問: 訂正で `direction` を書かずに `to_number` だけを送ると、向きが分からないので
            // 末尾 9 桁は既存の値を残す（向きごとに相手番号が違うため）。仕様書にはこの場合の扱いが無い。
            // 入力の形では `direction` が毎回来る想定なので、いまはこれで進めている。
            let tail = match &direction {
                Field::Value(value) if value == "outbound" => {
                    tail_field(&opt_string(data, "to_number")?)
                }
                Field::Value(_) => Field::Null,
                Field::Absent | Field::Null => Field::Absent,
            };
            let deal = pick_deal(
                string_list(data.get("deal_ids"))?,
                string_list(data.get("contact_deal_ids"))?,
            );
            Ok(Normalized::Call(ActivityInput {
                occurred_at,
                direction,
                member_external: owner_id,
                duration_sec,
                call_result,
                tail,
                deal,
                body: opt_string(data, "body")?,
            }))
        }

        Kind::CallLog => {
            let occurred_at = star_time(data, "start_time", required)?;
            let direction = direction_of(data, "direction", required, false)?;
            let user_id = opt_string(data, "user_id")?;
            let duration_sec = match data.get("duration") {
                None => Field::Absent,
                Some(Value::Null) => Field::Null,
                Some(Value::Number(number)) => match number.as_i64() {
                    Some(seconds) if seconds >= 0 => Field::Value(seconds),
                    _ => return Err(Reject::InvalidValue),
                },
                Some(_) => return Err(Reject::InvalidValue),
            };
            let call_result = match data.get("result") {
                None => Field::Absent,
                Some(Value::Null) => Field::Value(zoom_call_result(None).to_string()),
                Some(Value::String(text)) => Field::Value(zoom_call_result(Some(text)).to_string()),
                Some(_) => return Err(Reject::InvalidValue),
            };
            // 外向きは相手（`callee_number`）、内向きはかけてきた側（`caller_number`）。
            let number = match &direction {
                Field::Value(value) if value == "outbound" => opt_string(data, "callee_number")?,
                Field::Value(_) => opt_string(data, "caller_number")?,
                Field::Absent | Field::Null => Field::Absent,
            };
            let tail = match &direction {
                Field::Absent | Field::Null => Field::Absent,
                _ => tail_field(&number),
            };
            Ok(Normalized::CallLog(ActivityInput {
                occurred_at,
                direction,
                member_external: user_id,
                duration_sec,
                call_result,
                tail,
                // Zoom Phone の活動は取引も deal_via も NULL（RL04 の照合で付く）。
                deal: Field::Absent,
                body: Field::Absent,
            }))
        }
    }
}

/// `source_updated_at` を比較用の形（マイクロ秒）にする。
fn normalized_updated(value: &Option<Value>) -> std::result::Result<Option<String>, Reject> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => match parse_instant(text) {
            Some(instant) => Ok(Some(instant.micro)),
            None => Err(Reject::InvalidTime),
        },
        Some(_) => Err(Reject::InvalidValue),
    }
}

/// ★ の文字列項目。
fn star_string(
    data: &Map<String, Value>,
    key: &str,
    required: bool,
) -> std::result::Result<Field<String>, Reject> {
    match data.get(key) {
        None if required => Err(Reject::MissingRequired),
        None => Ok(Field::Absent),
        Some(Value::Null) => Err(Reject::NullNotAllowed),
        Some(Value::String(text)) => Ok(Field::Value(text.clone())),
        Some(_) => Err(Reject::InvalidValue),
    }
}

/// ★ の時刻項目（core の時刻は小数を切り捨てる）。
fn star_time(
    data: &Map<String, Value>,
    key: &str,
    required: bool,
) -> std::result::Result<Field<String>, Reject> {
    match data.get(key) {
        None if required => Err(Reject::MissingRequired),
        None => Ok(Field::Absent),
        Some(Value::Null) => Err(Reject::NullNotAllowed),
        Some(Value::String(text)) => match parse_instant(text) {
            Some(instant) => Ok(Field::Value(instant.core)),
            None => Err(Reject::InvalidTime),
        },
        Some(_) => Err(Reject::InvalidValue),
    }
}

/// 任意の文字列項目（null は「空にする」）。
fn opt_string(data: &Map<String, Value>, key: &str) -> std::result::Result<Field<String>, Reject> {
    match data.get(key) {
        None => Ok(Field::Absent),
        Some(Value::Null) => Ok(Field::Null),
        Some(Value::String(text)) => Ok(Field::Value(text.clone())),
        Some(_) => Err(Reject::InvalidValue),
    }
}

/// 配列の中の必須の文字列。
fn elem_string(object: &Map<String, Value>, key: &str) -> std::result::Result<String, Reject> {
    match object.get(key) {
        None => Err(Reject::MissingRequired),
        Some(Value::Null) => Err(Reject::NullNotAllowed),
        Some(Value::String(text)) => Ok(text.clone()),
        Some(_) => Err(Reject::InvalidValue),
    }
}

/// 配列の中の必須の時刻（core の時刻は小数を切り捨てる）。
fn elem_time(object: &Map<String, Value>, key: &str) -> std::result::Result<String, Reject> {
    match object.get(key) {
        None => Err(Reject::MissingRequired),
        Some(Value::Null) => Err(Reject::NullNotAllowed),
        Some(Value::String(text)) => match parse_instant(text) {
            Some(instant) => Ok(instant.core),
            None => Err(Reject::InvalidTime),
        },
        Some(_) => Err(Reject::InvalidValue),
    }
}

/// 通話の向き。HubSpot は `OUTBOUND`/`INBOUND`、Zoom Phone は `outbound`/`inbound`。
fn direction_of(
    data: &Map<String, Value>,
    key: &str,
    required: bool,
    upper: bool,
) -> std::result::Result<Field<String>, Reject> {
    match data.get(key) {
        None if required => Err(Reject::MissingRequired),
        None => Ok(Field::Absent),
        Some(Value::Null) => Err(Reject::NullNotAllowed),
        Some(Value::String(text)) => {
            let value = if upper {
                match text.as_str() {
                    "OUTBOUND" => "outbound",
                    "INBOUND" => "inbound",
                    _ => return Err(Reject::InvalidValue),
                }
            } else {
                match text.as_str() {
                    "outbound" => "outbound",
                    "inbound" => "inbound",
                    _ => return Err(Reject::InvalidValue),
                }
            };
            Ok(Field::Value(value.to_string()))
        }
        Some(_) => Err(Reject::InvalidValue),
    }
}

/// 相手番号 → 末尾 9 桁（9 桁に足りなければ NULL）。
fn tail_field(number: &Field<String>) -> Field<String> {
    match number {
        Field::Absent => Field::Absent,
        Field::Null => Field::Null,
        Field::Value(text) => match tail9(text) {
            Some(tail) => Field::Value(tail),
            None => Field::Null,
        },
    }
}

/// 文字列の配列。
///
/// 入力に無いときは「指定なし」（更新のときは既存の値を残す）。null と書かれたときは空（`[]` と同じ。
/// 取引を外す）として扱う（「null と書かれた任意の項目は空にする」に合わせる）。
fn string_list(value: Option<&Value>) -> std::result::Result<Field<Vec<String>>, Reject> {
    match value {
        None => Ok(Field::Absent),
        Some(Value::Null) => Ok(Field::Value(Vec::new())),
        Some(Value::Array(items)) => {
            let mut list = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    Value::String(text) if !text.is_empty() => list.push(text.clone()),
                    _ => return Err(Reject::InvalidValue),
                }
            }
            Ok(Field::Value(list))
        }
        Some(_) => Err(Reject::InvalidValue),
    }
}

/// 通話に付く取引を決める（設計 §3.4）。
///
/// - `deal_ids` が 1 件ならその取引で `direct`。
/// - `deal_ids` が 0 件・無しで、`contact_deal_ids` がちょうど 1 件ならその取引で `contact`。
/// - それ以外（どちらかが 2 件以上、両方 0 件）は取引も `deal_via` も付けない。
fn pick_deal(
    deal_ids: Field<Vec<String>>,
    contact_deal_ids: Field<Vec<String>>,
) -> Field<DealPick> {
    if matches!(deal_ids, Field::Absent) && matches!(contact_deal_ids, Field::Absent) {
        // どちらも入力に無い（更新のときは既存の値を残す）。
        return Field::Absent;
    }
    let empty = Vec::new;
    let direct = deal_ids.resolve(None).unwrap_or_else(empty);
    let contact = contact_deal_ids.resolve(None).unwrap_or_else(empty);
    if direct.len() == 1 {
        Field::Value(DealPick::Direct(direct[0].clone()))
    } else if direct.is_empty() && contact.len() == 1 {
        Field::Value(DealPick::Contact(contact[0].clone()))
    } else {
        Field::Value(DealPick::None)
    }
}

/// 項目の値を文字列にする（null は NULL）。
fn property_text(value: &Value) -> std::result::Result<Option<String>, Reject> {
    match value {
        Value::Null => Ok(None),
        Value::String(text) => Ok(Some(text.clone())),
        Value::Number(number) if number.is_i64() || number.is_u64() => Ok(Some(number.to_string())),
        Value::Bool(flag) => Ok(Some(flag.to_string())),
        _ => Err(Reject::InvalidValue),
    }
}

/// 応募〜採用の数の項目（RL41）。数は整数でなくても文字にして持つ（形の違う値で取引ごと受け付けなくしない）。
const RESULT_PROPERTIES: [&str; 4] = ["oubo", "mensetu", "naite", "syoudaku"];

/// 項目の値を文字にする。応募〜採用の数（RL41）だけは、JSON の整数でない数も文字にする。
fn property_text_of(name: &str, value: &Value) -> std::result::Result<Option<String>, Reject> {
    match value {
        Value::Number(number) if RESULT_PROPERTIES.contains(&name) => Ok(Some(number.to_string())),
        _ => property_text(value),
    }
}

/// 取引の `properties`（許可した名前だけ。ほかは捨てる）。
fn deal_properties(
    value: Option<&Value>,
) -> std::result::Result<Vec<(String, Option<String>)>, Reject> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let map = match value {
        Value::Null => return Ok(Vec::new()),
        Value::Object(map) => map,
        _ => return Err(Reject::InvalidValue),
    };
    let mut out = Vec::new();
    for name in DEAL_PROPERTIES {
        let Some(item) = map.get(name) else {
            continue;
        };
        let text = property_text_of(name, item)?;
        if name == "number_of_sales" {
            // 数字だけの文字列か整数だけ。
            if let Some(text) = &text {
                if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(Reject::InvalidValue);
                }
            }
        }
        out.push((name.to_string(), text));
    }
    // 受け渡しの側が足した項目（RL44）。`extra.<HubSpot の内部名>` の名前だけを、文字のまま持つ。
    // 名前の順に並べる（取り込みの結果が JSON のキーの順で変わらないように）。
    let mut extra: Vec<(&String, &Value)> = map
        .iter()
        .filter(|(name, _)| {
            name.strip_prefix(EXTRA_PREFIX)
                .is_some_and(super::hubspot_export::is_property_name)
        })
        .collect();
    extra.sort_by(|a, b| a.0.cmp(b.0));
    for (name, item) in extra {
        out.push((name.clone(), property_text(item)?));
    }
    Ok(out)
}

/// 受け渡しの側が足した取引の項目の名前の頭（RL44。`hubspot_export::EXTRA_PREFIX` と同じ）。
const EXTRA_PREFIX: &str = super::hubspot_export::EXTRA_PREFIX;

/// `deal_history.stages`。
fn stages(value: Option<&Value>) -> std::result::Result<Vec<StageRow>, Reject> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let items = match value {
        Value::Null => return Ok(Vec::new()),
        Value::Array(items) => items,
        _ => return Err(Reject::InvalidValue),
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let object = item.as_object().ok_or(Reject::InvalidValue)?;
        out.push(StageRow {
            pipeline: elem_string(object, "pipeline")?,
            stage: elem_string(object, "stage")?,
            entered_at: elem_time(object, "entered_at")?,
        });
    }
    Ok(out)
}

/// `deal_history.roles`（対応する役割のキーだけ。ほかは捨てる）。
fn roles(value: Option<&Value>) -> std::result::Result<Vec<RoleRow>, Reject> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let map = match value {
        Value::Null => return Ok(Vec::new()),
        Value::Object(map) => map,
        _ => return Err(Reject::InvalidValue),
    };
    let mut out = Vec::new();
    for (key, role) in ROLE_KEYS {
        let Some(items) = map.get(key) else {
            continue;
        };
        let items = items.as_array().ok_or(Reject::InvalidValue)?;
        for item in items {
            let object = item.as_object().ok_or(Reject::InvalidValue)?;
            // `owner_id` が null の要素は「空にした」変更（member_id・external_owner_id が NULL の行）。
            let owner_id = match object.get("owner_id") {
                None => return Err(Reject::MissingRequired),
                Some(Value::Null) => None,
                Some(Value::String(text)) => Some(text.clone()),
                Some(_) => return Err(Reject::InvalidValue),
            };
            out.push(RoleRow {
                role,
                owner_id,
                at: elem_time(object, "at")?,
            });
        }
    }
    Ok(out)
}

/// `deal_history.properties`（許可した名前だけ。ほかは捨てる）。
fn history_properties(value: Option<&Value>) -> std::result::Result<Vec<PropertyRow>, Reject> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let map = match value {
        Value::Null => return Ok(Vec::new()),
        Value::Object(map) => map,
        _ => return Err(Reject::InvalidValue),
    };
    let mut out = Vec::new();
    for name in HISTORY_PROPERTIES {
        let Some(items) = map.get(name) else {
            continue;
        };
        let items = items.as_array().ok_or(Reject::InvalidValue)?;
        for item in items {
            let object = item.as_object().ok_or(Reject::InvalidValue)?;
            let Some(value) = object.get("value") else {
                return Err(Reject::MissingRequired);
            };
            out.push(PropertyRow {
                name: name.to_string(),
                value: property_text_of(name, value)?,
                at: elem_time(object, "at")?,
            });
        }
    }
    Ok(out)
}
