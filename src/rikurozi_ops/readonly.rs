//! 読み取り専用の query（レビュー指摘 必-8、PR #602 レビュー 必-5）。
//!
//! 受け付けるのは SELECT / WITH と、許可した PRAGMA の 1 文だけ。
//! rusqlite 0.32 の `prepare` は後ろの文を黙って捨てるので、1 文かどうかは自前の検査で確かめる。

use anyhow::{anyhow, bail, Result};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::path::Path;

use super::db::sqlite_reason;

/// 受け付ける PRAGMA の名前（大文字小文字は問わない）。
const ALLOWED_PRAGMAS: [&str; 5] = [
    "FOREIGN_KEY_CHECK",
    "TABLE_INFO",
    "TABLE_LIST",
    "INDEX_LIST",
    "INDEX_INFO",
];

const READONLY_MESSAGE: &str = "読み取り以外の SQL は受け付けません";
const SINGLE_MESSAGE: &str = "1 つの文だけ受け付けます";

/// 読み取り専用で開き、1 文だけ流し、結果を文字列で返す。
///
/// - `path` が無ければエラー（ファイルを作らない）。
/// - 読み取り以外の SQL・2 文以上はエラー。エラーに SQL の本文やパスは出さない。
pub fn query_readonly(path: &Path, sql: &str) -> Result<Vec<Vec<String>>> {
    let conn = open_readonly(path)?;

    let words = leading_words(sql);
    match words.first().map(String::as_str) {
        Some("SELECT") | Some("WITH") => {}
        Some("PRAGMA") => {
            let name = words.get(1).map(String::as_str).unwrap_or("");
            if !ALLOWED_PRAGMAS.contains(&name) || sql.contains('=') {
                bail!(READONLY_MESSAGE);
            }
        }
        _ => bail!(READONLY_MESSAGE),
    }

    if !single_statement(sql) {
        bail!(SINGLE_MESSAGE);
    }

    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| anyhow!("SQL を準備できません（{}）", sqlite_reason(&e)))?;
    if !stmt.readonly() {
        bail!(READONLY_MESSAGE);
    }

    let column_count = stmt.column_count();
    let mut rows = stmt
        .query(rusqlite::params![])
        .map_err(|e| anyhow!("SQL を実行できません（{}）", sqlite_reason(&e)))?;

    let mut result = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|e| anyhow!("結果を読めません（{}）", sqlite_reason(&e)))?
    {
        let mut values = Vec::with_capacity(column_count);
        for i in 0..column_count {
            let value = row
                .get_ref(i)
                .map_err(|e| anyhow!("結果を読めません（{}）", sqlite_reason(&e)))?;
            values.push(match value {
                ValueRef::Null => String::new(),
                ValueRef::Integer(n) => n.to_string(),
                ValueRef::Real(f) => f.to_string(),
                ValueRef::Text(bytes) => String::from_utf8(bytes.to_vec())
                    .map_err(|_| anyhow!("文字列が UTF-8 ではありません"))?,
                ValueRef::Blob(_) => bail!("BLOB は表示できません"),
            });
        }
        result.push(values);
    }
    Ok(result)
}

/// 読み取り専用で `PRAGMA foreign_keys = ON` と `PRAGMA query_only = ON` を立てた接続を返す。
///
/// - 実在する絶対パスへ解決してから開く。存在確認と SQLite のオープンが同じファイルを指すようにし、
///   `file:...` という相対ファイル名を URI として解釈させない（同梱 SQLite は URI 解釈が有効）。
/// - URI フラグは付けない。エラーにパス（入力）は出さない（rusqlite のエラー文は鎖につながらない）。
pub(super) fn open_readonly(path: &Path) -> Result<Connection> {
    let real = path
        .canonicalize()
        .map_err(|_| anyhow!("DB ファイルがありません"))?;
    let conn = Connection::open_with_flags(&real, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| anyhow!("DB を読み取り専用で開けません（{}）", sqlite_reason(&e)))?;
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA query_only = ON;")
        .map_err(|e| anyhow!("DB の初期設定に失敗しました（{}）", sqlite_reason(&e)))?;
    Ok(conn)
}

/// 集計に必須の設定を確かめる（設計 §3.1: 値が無い・形が違うときはエラーにする）。
///
/// - `funnel.rule_version` は 1 以上の整数（先頭 0 なし）でなければエラー。
/// - `funnel.fs_exclude_contract_prefix` は行が要る（値は空でもよい。空なら外さない。RL16）。
/// - `list_batch.outcome_days` は行が要り、0 以上の整数でなければならない（RL02）。
/// - `metrics.calls_fallback_source` は行が要る（値は空でもよい。空なら補わない。RL18）。
/// - `funnel.bulk_contact_min_per_minute`・`list_batch.max_deals` は行が要り、
///   0 以上の整数でなければならない（RL18）。
///
/// ビューも同じ条件を見ており、設定が壊れているとビューを読んだ時点でエラーになる
/// （`0001_init.sql`・`0012_ingest_gap_fixes.sql`・`0002_fs_progress.sql` の `settings_guard`）。
/// その理由を調べたいときに呼ぶ。
pub fn check_settings(path: &Path) -> Result<()> {
    let conn = open_readonly(path)?;
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM ops_settings WHERE key = 'funnel.rule_version'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| {
            anyhow!("ops_settings を読めません（init-db をしていない DB かもしれません）")
        })?;
    match value {
        Some(v) if is_rule_version(&v) => {}
        _ => bail!(
            "設定 funnel.rule_version が無い、または形が違います（1 以上の整数で指定してください）"
        ),
    }

    // 行が要るだけ（値は空でもよい）。
    let has_prefix: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix')",
            [],
            |row| row.get(0),
        )
        .map_err(|_| {
            anyhow!("ops_settings を読めません（init-db をしていない DB かもしれません）")
        })?;
    if !has_prefix {
        bail!("設定 funnel.fs_exclude_contract_prefix がありません（migrate をしてください）");
    }

    let outcome_days: Option<String> = conn
        .query_row(
            "SELECT value FROM ops_settings WHERE key = 'list_batch.outcome_days'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| {
            anyhow!("ops_settings を読めません（init-db をしていない DB かもしれません）")
        })?;
    match outcome_days {
        Some(v) if is_non_negative_integer(&v) => {}
        _ => bail!(
            "設定 list_batch.outcome_days が無い、または形が違います（0 以上の整数で指定してください）"
        ),
    }

    // RL18: 発信数の補い。行が要るだけ（値は空でもよい。空なら補わない）。
    let has_fallback: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM ops_settings WHERE key = 'metrics.calls_fallback_source')",
            [],
            |row| row.get(0),
        )
        .map_err(|_| {
            anyhow!("ops_settings を読めません（init-db をしていない DB かもしれません）")
        })?;
    if !has_fallback {
        bail!("設定 metrics.calls_fallback_source がありません（migrate をしてください）");
    }

    // RL18: 一斉の接触と一斉の付け替え。行が要り、0 以上の整数（形は RL17 の `list_batch.outcome_days` と同じ）。
    for key in ["funnel.bulk_contact_min_per_minute", "list_batch.max_deals"] {
        let value: Option<String> = conn
            .query_row(
                "SELECT value FROM ops_settings WHERE key = ?1",
                [key],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| {
                anyhow!("ops_settings を読めません（init-db をしていない DB かもしれません）")
            })?;
        match value {
            Some(v) if is_non_negative_integer(&v) => {}
            _ => bail!("設定 {key} が無い、または形が違います（0 以上の整数で指定してください）"),
        }
    }

    Ok(())
}

/// `funnel.rule_version` の形（1 以上の整数。先頭 0 なし）か。ビュー（SQL）の条件と同じ。
fn is_rule_version(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) && !value.starts_with('0')
}

/// 0 以上の整数（数字だけ。空は含まない）か。`ops_v_batch_outcomes` の `settings_guard` と同じ形。
///
/// `summary_export` の `batches.csv` の行の絞り込みも同じ形を使う（`read_outcome_days`）。
pub(crate) fn is_non_negative_integer(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
}

/// 先頭の空白と注釈（`--` 行と `/* */`）を飛ばして、最初の 2 語を大文字で返す。
///
/// 語は英数字と `_` の並び。それ以外の文字に当たったら止める。
fn leading_words(sql: &str) -> Vec<String> {
    let chars: Vec<char> = sql.chars().collect();
    let mut words = Vec::new();
    let mut i = 0;
    while i < chars.len() && words.len() < 2 {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '-' && chars.get(i + 1) == Some(&'-') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'*') {
            match skip_block_comment(&chars, i) {
                Some(next) => {
                    i = next;
                    continue;
                }
                None => break,
            }
        }
        if c.is_ascii_alphanumeric() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            words.push(chars[start..i].iter().collect::<String>().to_uppercase());
            continue;
        }
        break;
    }
    words
}

/// SQL が 1 文だけかを自前の検査で確かめる。
///
/// - `'…'`（中の `''` は 1 文字）・`"…"`・`` `…` ``・`[…]` の中と、`--` から行末、`/* … */` の中は読み飛ばす。
/// - それ以外で最初に出た `;` の後ろに、空白と注釈以外の文字が 1 つでもあれば偽。
/// - `;` が無い、または `;` の後ろが空白と注釈だけなら真。
/// - 閉じていない引用・注釈は偽。
pub(super) fn single_statement(sql: &str) -> bool {
    let chars: Vec<char> = sql.chars().collect();
    let mut i = 0;
    let mut seen_semicolon = false;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '-' && chars.get(i + 1) == Some(&'-') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'*') {
            match skip_block_comment(&chars, i) {
                Some(next) => {
                    i = next;
                    continue;
                }
                None => return false,
            }
        }

        // ここから先は「文字」。`;` の後ろなら 2 文目。
        if seen_semicolon {
            return false;
        }
        if c == ';' {
            seen_semicolon = true;
            i += 1;
            continue;
        }
        if c == '\'' || c == '"' || c == '`' {
            match skip_quoted(&chars, i, c) {
                Some(next) => {
                    i = next;
                    continue;
                }
                None => return false,
            }
        }
        if c == '[' {
            match skip_bracketed(&chars, i) {
                Some(next) => {
                    i = next;
                    continue;
                }
                None => return false,
            }
        }
        i += 1;
    }
    true
}

/// `/*` の次から `*/` の後ろまでの位置を返す。閉じていなければ `None`。
fn skip_block_comment(chars: &[char], start: usize) -> Option<usize> {
    let mut i = start + 2;
    while i + 1 < chars.len() {
        if chars[i] == '*' && chars[i + 1] == '/' {
            return Some(i + 2);
        }
        i += 1;
    }
    None
}

/// 引用符の次から、閉じる引用符の後ろまでの位置を返す（中の 2 連続は 1 文字）。
fn skip_quoted(chars: &[char], start: usize, quote: char) -> Option<usize> {
    let mut i = start + 1;
    while i < chars.len() {
        if chars[i] == quote {
            if chars.get(i + 1) == Some(&quote) {
                i += 2;
                continue;
            }
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

/// `[` の次から `]` の後ろまでの位置を返す。
fn skip_bracketed(chars: &[char], start: usize) -> Option<usize> {
    let mut i = start + 1;
    while i < chars.len() {
        if chars[i] == ']' {
            return Some(i + 1);
        }
        i += 1;
    }
    None
}
