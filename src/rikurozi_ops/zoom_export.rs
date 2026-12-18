//! 受け渡しの Zoom Phone の通話ログを、RL03 の `ingest` に渡せる JSONL に変換する。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL12-zoom-phone-export.md`
//! 受け渡しの形: `docs/rikurozi_ops/data-request.md` 4 章
//!
//! - 外部サービスにはつながらない（読むのは手元のファイルだけ）。鍵・環境変数も読まない。
//! - 出すのは外向き（`outbound`）の通話だけ。相手番号は末尾 9 桁に直し、
//!   自分側の番号と名前の欄（`caller_number` など）は読まない。
//! - エラー・ログに値（番号・名前・入力の本文）は出さない。出すのはファイル名と件数だけ。

use anyhow::{anyhow, bail, Result};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};

use super::time;

/// 変換の結果（CLI の出力）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZoomExportSummary {
    /// 出した行の数。
    pub calls: usize,
    /// 同じ `id` が 2 回以上出て、最初のもの以外を捨てた数。
    pub duplicates: usize,
    /// `direction` が `outbound` でなく捨てた数。
    pub skipped_calls: usize,
}

impl std::fmt::Display for ZoomExportSummary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "calls={} duplicates={} skipped_calls={}",
            self.calls, self.duplicates, self.skipped_calls
        )
    }
}

/// 出す 1 件（外向きの通話 1 本）。読み取るのは 7 項目だけ。
#[derive(Debug, Clone, PartialEq, Eq)]
struct CallLog {
    id: String,
    start_time: String,
    user_id: Option<String>,
    duration: Option<i64>,
    result: Option<String>,
    /// `tail9` をかけた後の相手番号。
    callee_number: Option<String>,
}

/// 出力の 1 行（RL03 の入力の形）。キーの順は struct のフィールドの順。
///
/// `source_updated_at` は付けない（通話ログは後から変わらない）。
#[derive(Serialize)]
struct Line<'a> {
    source: &'a str,
    object_type: &'a str,
    external_id: &'a str,
    data: LineData<'a>,
}

/// `data` の中身。`duration` は無ければキーを出さない。ほかは無ければ null。
#[derive(Serialize)]
struct LineData<'a> {
    start_time: &'a str,
    direction: &'a str,
    user_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration: Option<i64>,
    result: Option<&'a str>,
    callee_number: Option<&'a str>,
}

/// 番号から数字だけを取り出した末尾 9 桁。9 桁に足りなければ `None`。
pub fn tail9(s: &str) -> Option<String> {
    let digits: Vec<char> = s.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 9 {
        return None;
    }
    Some(digits[digits.len() - 9..].iter().collect())
}

/// 受け渡しのディレクトリ（`data-request.md` 4.2 の形）を読み、RL03 の `ingest` に渡せる JSONL を `out` に書く。
///
/// - `manifest.json` が無い・`format` が 1 でないときはエラー。
/// - `call-logs-*.json` を名前の順に読む。読めないファイルはエラー（ファイル名だけ出す）。
/// - `manifest.json` の `counts.calls` が `call_logs` の合計（重なりを含む）と合わないときはエラー。
/// - 外向き（`outbound`）だけを出す。同じ `id` は最初のものだけを使う。
/// - 外向きの行の 7 項目が `data-request.md` 4.2 の型と違えばエラー（ファイル名だけ出す。下の「決まり」を参照）。
/// - 並びは `start_time` の昇順、同じなら `id` の文字列の昇順。
/// - 途中でエラーになったら `out` には何も書かない（全部読み終えてから書き始める）。
pub fn export_dir(in_dir: &Path, out: &mut dyn Write) -> Result<ZoomExportSummary> {
    let expected_calls = read_manifest(in_dir)?;
    let files = call_log_files(in_dir)?;

    let mut total_rows: u64 = 0;
    let mut skipped_calls = 0usize;
    let mut duplicates = 0usize;
    let mut seen: HashSet<String> = HashSet::new();
    let mut logs: Vec<CallLog> = Vec::new();

    for file in files {
        let name = file
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .ok_or_else(|| anyhow!("通話ログのファイル名を読み取れません"))?;
        let value = read_json(&file, &name)?;
        let rows = value
            .get("call_logs")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("{name}: call_logs がありません"))?;

        for row in rows {
            total_rows += 1;
            let Some(object) = row.as_object() else {
                bail!("{name}: 通話ログの行が JSON のオブジェクトではありません");
            };
            // 外向きでない行（`direction` が無い・null を含む）は、重なりの判定より前に捨てる。
            if object.get("direction").and_then(Value::as_str) != Some("outbound") {
                skipped_calls += 1;
                continue;
            }
            let id = required_string(object, "id", &name)?;
            // 同じ `id` は最初のものだけを使う（Zoom はページの境目で同じ行を返すことがある）。
            if !seen.insert(id.clone()) {
                duplicates += 1;
                continue;
            }
            logs.push(CallLog {
                id,
                start_time: start_time(object, &name)?,
                user_id: optional_string(object, "user_id", &name)?,
                duration: optional_duration(object, &name)?,
                result: optional_string(object, "result", &name)?,
                callee_number: optional_string(object, "callee_number", &name)?
                    .and_then(|number| tail9(&number)),
            });
        }
    }

    if total_rows != expected_calls {
        bail!("manifest の件数と合いません（calls）");
    }

    // `start_time` は `YYYY-MM-DDTHH:MM:SSZ` の形だけなので、文字列の順が時刻の順になる。
    logs.sort_by(|a, b| {
        a.start_time
            .cmp(&b.start_time)
            .then_with(|| a.id.cmp(&b.id))
    });

    for log in &logs {
        let line = Line {
            source: "zoom_phone",
            object_type: "call_log",
            external_id: &log.id,
            data: LineData {
                start_time: &log.start_time,
                direction: "outbound",
                user_id: log.user_id.as_deref(),
                duration: log.duration,
                result: log.result.as_deref(),
                callee_number: log.callee_number.as_deref(),
            },
        };
        let text = serde_json::to_string(&line).map_err(|_| anyhow!("出力の行を作れません"))?;
        out.write_all(text.as_bytes())
            .map_err(|_| anyhow!("出力に失敗しました"))?;
        out.write_all(b"\n")
            .map_err(|_| anyhow!("出力に失敗しました"))?;
    }

    Ok(ZoomExportSummary {
        calls: logs.len(),
        duplicates,
        skipped_calls,
    })
}

/// `manifest.json` を読み、`counts.calls` を返す。
///
/// `format` が 1 でない・`counts.calls` が 0 以上の整数でないときはエラー。
fn read_manifest(in_dir: &Path) -> Result<u64> {
    let path = in_dir.join("manifest.json");
    if !path.exists() {
        bail!("manifest.json がありません");
    }
    let value = read_json(&path, "manifest.json")?;
    if value.get("format").and_then(Value::as_u64) != Some(1) {
        bail!("manifest.json の format が 1 ではありません");
    }
    value
        .get("counts")
        .and_then(|counts| counts.get("calls"))
        .and_then(Value::as_u64)
        .ok_or_else(|| anyhow!("manifest の件数と合いません（calls）"))
}

/// `call-logs-*.json` を名前の順に並べて返す。
fn call_log_files(in_dir: &Path) -> Result<Vec<PathBuf>> {
    let entries =
        std::fs::read_dir(in_dir).map_err(|_| anyhow!("受け渡しのディレクトリを読めません"))?;
    let mut names: Vec<OsString> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| anyhow!("受け渡しのディレクトリを読めません"))?;
        let name = entry.file_name();
        let text = name.to_string_lossy();
        if text.starts_with("call-logs-") && text.ends_with(".json") {
            names.push(name);
        }
    }
    names.sort();
    Ok(names.into_iter().map(|name| in_dir.join(name)).collect())
}

/// ファイルを JSON として読む。エラーにはファイル名だけを出す（入力の本文は出さない）。
fn read_json(path: &Path, name: &str) -> Result<Value> {
    let bytes = std::fs::read(path).map_err(|_| anyhow!("{name} を読めません"))?;
    serde_json::from_slice(&bytes).map_err(|_| anyhow!("{name} を JSON として読めません"))
}

/// 必須の文字列項目。無い・null・文字列でない・空文字ならエラー。
fn required_string(object: &Map<String, Value>, key: &str, name: &str) -> Result<String> {
    match object.get(key) {
        Some(Value::String(text)) if !text.is_empty() => Ok(text.clone()),
        _ => bail!("{name}: {key} がありません（空でない文字列で指定してください）"),
    }
}

/// 任意の文字列項目。無い・null なら `None`。文字列でないならエラー。
fn optional_string(object: &Map<String, Value>, key: &str, name: &str) -> Result<Option<String>> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => bail!("{name}: {key} が文字列ではありません"),
    }
}

/// `start_time`。`YYYY-MM-DDTHH:MM:SSZ` の形だけを受け付ける（README の時刻の決まり）。
fn start_time(object: &Map<String, Value>, name: &str) -> Result<String> {
    let text = required_string(object, "start_time", name)?;
    time::parse_utc(&text)
        .map_err(|_| anyhow!("{name}: start_time の形が違います（YYYY-MM-DDTHH:MM:SSZ）"))?;
    Ok(text)
}

/// `duration`（秒の整数）。無い・null なら `None`（出力でもキーを出さない）。
fn optional_duration(object: &Map<String, Value>, name: &str) -> Result<Option<i64>> {
    match object.get("duration") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => match number.as_i64() {
            Some(seconds) if seconds >= 0 => Ok(Some(seconds)),
            _ => bail!("{name}: duration が 0 以上の整数ではありません"),
        },
        Some(_) => bail!("{name}: duration が 0 以上の整数ではありません"),
    }
}

// 決まり（レビューで確定 2026-12-18）:
//
// - 出力する行（外向き）の 7 項目が data-request.md 4.2 の型（文字列・0 以上の秒の整数）と違うとき、
//   `id`・`start_time` が無いとき、`call_logs` が配列でないとき、行が JSON のオブジェクトでないときは、
//   ファイル名だけを出してエラーにする（1 行も書かない）。
//   途中で切れた・形の違う受け渡しを 1 件も取り込まないため（data-request.md 2 章の `counts` と同じ考え）。
//   ここを通った行は RL03 の取り込みにそのまま入り、`calls=N` が取り込みに入る数になる。
// - `start_time` は README の時刻の決まり（`YYYY-MM-DDTHH:MM:SSZ`）だけを受け付ける。
//   形がそろっていれば文字列の並び＝時刻の並びになり、RL03 が読めない行を先に出さない。
//   本物の受け渡しがミリ秒付きで、この検査でエラーになったときは、受け渡し側で直すか変換で受けるかを
//   設計役に聞く（data-request.md 2 章の「Zoom が返した形のまま」との関係があるため）。
// - `direction` が `outbound` でない行（無い・null・文字列でないを含む）は、仕様どおりに捨てる。
