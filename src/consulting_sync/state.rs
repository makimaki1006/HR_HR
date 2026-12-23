//! `CS_日次状態` (次の夜へ渡すファイルをまとめた表) の読み書き。
//!
//! Python の `nightly.decode_state` / `encode_state` と同じ形・同じ確かめ:
//! - 行は `part` (0 から欠けずに並ぶ番号)・`sha256`・`data` (base64 を 40,000 文字ずつ分けたもの)
//! - 中身は `{"version": 1, "through": 時刻, "artifacts": {パス: 中身の文字}, ...}` を gzip にしたもの
//! - 照合の値 (中身の SHA-256) が全部の行で合うこと、版が 1、時刻に時差があること、
//!   ファイルが決まった一覧の中だけで、必ず要る 4 つがそろっていること

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};

use base64::Engine as _;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::Table;

pub const STATE_TABLE: &str = "CS_日次状態";

/// 状態に入れてよいファイル (Python の `nightly.ARTIFACTS` と同じ順)
pub const ARTIFACTS: [&str; 30] = [
    "consulting_owner/owner_history.json",
    "consulting_ml/histories.json",
    "consulting_mtg/search_cache.json",
    "consulting_mtg/verify_sample/contract_props.json",
    "consulting_mtg/consulting_extracted_main.jsonl",
    "consulting_call/call_summaries.jsonl",
    "consulting_mtg_mail/mail_hits.jsonl",
    "consulting_mtg_mail/deal_email_map.json",
    "meeting_digest/meetings.jsonl",
    "consulting_mtg/nightly_attempts.json",
    "consulting_mtg_mail/zoom_evidence.jsonl",
    "consulting_mtg/link_zero/reviews.json",
    "consulting_mtg_mail/nightly_body_backlog.json",
    "consulting_mtg_mail/zoom_evidence_version.json",
    "consulting_mtg/link_zero/classify_progress.json",
    "consulting_mtg/link_zero/nightly_scope.json",
    "consulting_mtg/link_zero/ai_reviews.json",
    "consulting_mtg/link_zero/link_signals.json",
    "consulting_mtg/link_zero/deal_choices.json",
    "consulting_mtg_mail/mail_history_signals.jsonl",
    "consulting_mtg_mail/zoom_cache.json",
    "consulting_mtg_mail/zoom_cache_date.json",
    "consulting_mtg_mail/mail_history.jsonl",
    "consulting_mtg_mail/zoom_held_dates.json",
    "consulting_mtg_mail/recording_id_links.jsonl",
    "consulting_mtg_mail/repoint_mails.jsonl",
    "consulting_mtg_mail/id_topic_conflicts.jsonl",
    "consulting_dashboard/read_retry.json",
    "consulting_dashboard/failures.json",
    "consulting_mtg/extract_failures.json",
];

/// 必ず要るファイル (Python の `REQUIRED = ARTIFACTS[:2] + ARTIFACTS[6:8]`)
pub const REQUIRED: [&str; 4] = [ARTIFACTS[0], ARTIFACTS[1], ARTIFACTS[6], ARTIFACTS[7]];

/// 1 行に入れる base64 の文字数 (Python と同じ)
const PART_CHARS: usize = 40_000;

/// 読んだ状態
#[derive(Debug, Clone, Default)]
pub struct State {
    /// 前の夜の読み始めの時刻 (ISO、時差つき)
    pub through: String,
    /// パス → 中身の文字
    pub artifacts: HashMap<String, String>,
    /// `artifacts`・`through`・`version` 以外の項目 (AI の件数の控えなど)。書くときにそのまま戻す
    pub extra: Map<String, Value>,
}

/// `CS_日次状態` を読む。Python と同じ確かめで、合わなければ止める
pub fn decode(t: &Table) -> Result<State, String> {
    let col = |n: &str| t.cols.iter().position(|c| c == n);
    let (Some(pi), Some(si), Some(di)) = (col("part"), col("sha256"), col("data")) else {
        return Err(format!("{STATE_TABLE}: 列が足りません"));
    };
    let mut parts: Vec<(i64, &str, &str)> = Vec::new();
    for r in &t.rows {
        let p = r
            .get(pi)
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|p| p.fract() == 0.0)
            .ok_or_else(|| format!("{STATE_TABLE}: 番号が読めません"))?;
        parts.push((
            p as i64,
            r.get(si).map(String::as_str).unwrap_or(""),
            r.get(di).map(String::as_str).unwrap_or(""),
        ));
    }
    parts.sort_by_key(|p| p.0);
    if parts.is_empty() || parts.iter().enumerate().any(|(i, p)| p.0 != i as i64) {
        return Err(format!("{STATE_TABLE}: 途中が欠けています"));
    }
    let joined: String = parts.iter().map(|p| p.2).collect();
    let packed = base64::engine::general_purpose::STANDARD
        .decode(joined.as_bytes())
        .map_err(|_| format!("{STATE_TABLE}: 読めません"))?;
    let mut raw = Vec::new();
    flate2::read::GzDecoder::new(&packed[..])
        .read_to_end(&mut raw)
        .map_err(|_| format!("{STATE_TABLE}: 展開できません"))?;
    let digest = hex(&Sha256::digest(&raw));
    if parts.iter().any(|p| p.1.trim() != digest) {
        return Err(format!("{STATE_TABLE}: 照合の値が合いません"));
    }
    let v: Value =
        serde_json::from_slice(&raw).map_err(|_| format!("{STATE_TABLE}: 中身が読めません"))?;
    let Value::Object(mut m) = v else {
        return Err(format!("{STATE_TABLE}: 中身の形が違います"));
    };
    if m.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(format!("{STATE_TABLE}: 版が違います"));
    }
    let through = m
        .get("through")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if chrono::DateTime::parse_from_rfc3339(&through).is_err() {
        return Err(format!("{STATE_TABLE}: 時刻に時差がありません"));
    }
    let mut artifacts = HashMap::new();
    if let Some(Value::Object(a)) = m.remove("artifacts") {
        for (k, v) in a {
            if !ARTIFACTS.contains(&k.as_str()) {
                return Err(format!(
                    "{STATE_TABLE}: 決まった一覧に無いファイルがあります"
                ));
            }
            let Value::String(s) = v else {
                return Err(format!("{STATE_TABLE}: ファイルの中身が文字でありません"));
            };
            artifacts.insert(k, s);
        }
    }
    if REQUIRED.iter().any(|r| !artifacts.contains_key(*r)) {
        return Err(format!("{STATE_TABLE}: 必ず要るファイルがそろっていません"));
    }
    m.remove("version");
    m.remove("through");
    Ok(State {
        through,
        artifacts,
        extra: m,
    })
}

/// 状態を `CS_日次状態` の行にする (Python の `encode_state`。gzip の時刻は 0)
pub fn encode(st: &State) -> Result<Table, String> {
    let mut m = Map::new();
    m.insert("version".into(), Value::from(1));
    m.insert("through".into(), Value::String(st.through.clone()));
    let arts: BTreeMap<&str, &String> = ARTIFACTS
        .iter()
        .filter_map(|k| st.artifacts.get(*k).map(|v| (*k, v)))
        .collect();
    if st
        .artifacts
        .keys()
        .any(|k| !ARTIFACTS.contains(&k.as_str()))
    {
        return Err(format!(
            "{STATE_TABLE}: 決まった一覧に無いファイルは書けません"
        ));
    }
    if REQUIRED.iter().any(|r| !st.artifacts.contains_key(*r)) {
        return Err(format!("{STATE_TABLE}: 必ず要るファイルがそろっていません"));
    }
    // 並びは決まった一覧の順 (Python は読んだ順。中身の比べ方には影響しない)
    let mut am = Map::new();
    for (k, v) in arts {
        am.insert(k.to_string(), Value::String(v.clone()));
    }
    m.insert("artifacts".into(), Value::Object(am));
    for (k, v) in &st.extra {
        m.entry(k.clone()).or_insert_with(|| v.clone());
    }
    let raw = serde_json::to_vec(&Value::Object(m)).map_err(|e| e.to_string())?;
    let mut gz = flate2::GzBuilder::new()
        .mtime(0)
        .write(Vec::new(), flate2::Compression::default());
    gz.write_all(&raw).map_err(|e| e.to_string())?;
    let packed =
        base64::engine::general_purpose::STANDARD.encode(gz.finish().map_err(|e| e.to_string())?);
    let digest = hex(&Sha256::digest(&raw));
    let rows = packed
        .as_bytes()
        .chunks(PART_CHARS)
        .enumerate()
        .map(|(i, c)| {
            vec![
                i.to_string(),
                digest.clone(),
                String::from_utf8_lossy(c).into_owned(),
            ]
        })
        .collect();
    Ok(Table {
        cols: vec!["part".into(), "sha256".into(), "data".into()],
        rows,
    })
}

/// 1 行 1 つの JSON (Python の `save_lines`)
pub fn lines<'a>(rows: impl IntoIterator<Item = &'a Value>) -> String {
    rows.into_iter().map(|r| format!("{r}\n")).collect()
}

/// 表の行を「列名 → 値」の JSON にする (Python がシートの元にするファイルの形)
pub fn records(t: &Table) -> Vec<Value> {
    t.rows
        .iter()
        .map(|r| {
            Value::Object(
                t.cols
                    .iter()
                    .zip(r.iter())
                    .map(|(c, v)| (c.clone(), Value::String(v.clone())))
                    .collect(),
            )
        })
        .collect()
}

/// 読み取りの失敗で外した取引が 1 件も無かった夜のあとの `read_retry.json`
/// (Python の `read_retry.begin` → `finish` を外した取引なしで通したもの)。
/// HR_HR の夜の更新は読み取りに失敗したら段ごとやり直すか止めるので、外した取引を残さない
pub fn read_retry_after_clean_night(
    previous: Option<&str>,
    since: &str,
    night: &str,
) -> Result<String, String> {
    let mut m = match previous {
        None => Map::new(),
        Some(t) => match serde_json::from_str::<Value>(t) {
            Ok(Value::Object(m)) => m,
            _ => return Err("read_retry.json が読めません".into()),
        },
    };
    m.insert("pending".into(), Value::Object(Map::new()));
    m.insert("excluded".into(), Value::Array(Vec::new()));
    m.insert("since".into(), Value::String(since.into()));
    m.insert("night".into(), Value::String(night.into()));
    m.insert("failures".into(), Value::Object(Map::new()));
    m.insert("retired".into(), Value::Object(Map::new()));
    m.insert("retired_now".into(), Value::Object(Map::new()));
    Ok(Value::Object(m).to_string())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> State {
        let mut artifacts = HashMap::new();
        for k in REQUIRED {
            artifacts.insert(k.to_string(), "{}".to_string());
        }
        artifacts.insert(ARTIFACTS[8].to_string(), "{\"uuid\":\"u\"}\n".into());
        let mut extra = Map::new();
        extra.insert("budget_day".into(), Value::from("2026-12-24"));
        State {
            through: "2026-12-24T03:00:00+09:00".into(),
            artifacts,
            extra,
        }
    }

    #[test]
    fn 書いた状態は同じ中身で読み戻せる() {
        let t = encode(&sample()).unwrap();
        let back = decode(&t).unwrap();
        assert_eq!(back.through, "2026-12-24T03:00:00+09:00");
        assert_eq!(back.artifacts, sample().artifacts);
        assert_eq!(
            back.extra.get("budget_day"),
            Some(&Value::from("2026-12-24"))
        );
    }

    #[test]
    fn 照合の値_欠け_必ず要るファイルが合わなければ止める() {
        let mut t = encode(&sample()).unwrap();
        t.rows[0][1] = "0".repeat(64);
        assert!(decode(&t).unwrap_err().contains("照合"));

        let mut big = sample();
        // 縮みにくい中身 (簡単な乱数) で 1 行に入りきらない大きさにする
        let mut x: u64 = 1;
        let noisy: String = (0..200_000)
            .map(|_| {
                x = x
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                char::from(b'a' + ((x >> 33) % 26) as u8)
            })
            .collect();
        big.artifacts.insert(ARTIFACTS[22].into(), noisy);
        let mut t = encode(&big).unwrap();
        assert!(t.rows.len() > 1);
        t.rows.remove(0);
        assert!(decode(&t).unwrap_err().contains("欠け"));

        let mut few = sample();
        few.artifacts.remove(REQUIRED[2]);
        assert!(encode(&few).is_err());

        let mut odd = sample();
        odd.artifacts.insert("other/file.json".into(), "{}".into());
        assert!(encode(&odd).is_err());
    }
}
