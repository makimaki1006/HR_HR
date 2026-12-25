//! C6: 結び付けの前に MiniMax で録画を読む 3 つの段 (非公開リポジトリの `fill_from_sheet.classify_mtg`)。
//!
//! 1. 種別の判定 (`classify_recordings.nightly`): 件名の頭が【定期】【初回】か、開いた人が担当コンサルの録画のうち、
//!    まだ判定していないものを、コンサルMTG・営業・社内・判断できない に分ける。結果は `reviews.json` と
//!    `ai_reviews.json`、判定待ちの列は `nightly_scope.json`。
//! 2. 会社名などの読み取り (`extract_link_signals.nightly`): 取引に結び付いていないコンサルMTG の録画から、
//!    顧客の会社名・事業所・地名・人の名前・職種を、原文の行にある値だけ残す (`link_signals.json`)。
//! 3. 取引の選択 (`choose_deal.nightly`): 開いた人が開催日に担当している取引を候補に、M3 に 3 回 (並べ順を変えて)
//!    と M4 に 1 回選ばせ、全部が同じ取引のときだけ採る (`deal_choices.json`)。
//!
//! 指示の文と答えの形 (`*_policy.txt`・`*_schema.txt`) は Python が作った文をそのまま置いたもの。
//! 取引の決定はここではしない (結び付け `link.rs` が、ここで読んだ値からコードで決める)。
//! Python との違い: 1 日の件数の枠 (`remaining_limit`) は無く、1 晩の件数の上限だけ。夜の更新の締め切りが
//! 近づいたら新しい件を投げない (Python は締め切りを見ない)。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use futures::StreamExt;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256, Sha512};

use super::ledger::{self, TOPIC_PREFIX};
use super::link::{office_key, s, LDeal};
use super::minutes::{py_str, truthy};
use crate::consulting_sync::ai::{AskFail, MiniMax};
use crate::consulting_sync::mail::names::{is_ancillary, split_office};

pub const MODEL: &str = "MiniMax-M3";
/// 取引の選択で、M3 の 3 回と別に選ばせるモデル (Python の `SECOND_MODEL`。今の夜の更新と同じ)
pub const SECOND_MODEL: &str = "MiniMax-M4";
const VERSION: &str = "consulting-kind-v2";
const SIGNAL_VERSION: &str = "quoted-identity-v1";
const CHOOSE_VERSION: &str = "choose-deal-v2";
pub const RUNS: usize = 3;
const TIMEOUT: Duration = Duration::from_secs(240);

pub const CLASSIFY_POLICY: &str = include_str!("classify_policy.txt");
pub const IDENTIFY_POLICY: &str = concat!(
    include_str!("classify_policy.txt"),
    include_str!("identify_policy_extra.txt")
);
pub const CHOOSE_POLICY: &str = include_str!("choose_policy.txt");
pub const CLASSIFY_INSTRUCTION: &str = include_str!("classify_schema.txt");
pub const IDENTIFY_INSTRUCTION: &str = include_str!("identify_schema.txt");
pub const CHOOSE_INSTRUCTION: &str = include_str!("choose_schema.txt");

/// 印に入れる答えの形 (Python の `json.dumps(SCHEMA, sort_keys=True)`。種別だけ ensure_ascii=False)
const CLASSIFY_SCHEMA_JSON: &str = r#"{"properties": {"category": {"enum": ["コンサルMTG", "営業", "社内", "判断できない"], "type": "string"}, "company_hint": {"description": "今回の顧客の会社名。発言と同じ表記。不明なら空", "type": "string"}, "evidence_lines": {"items": {"type": "integer"}, "type": "array"}, "office_hint": {"description": "今回の事業所名。発言と同じ表記。不明なら空", "type": "string"}, "reason": {"description": "判定理由を日本語で一文", "type": "string"}}, "type": "object"}"#;
const IDENTIFY_SCHEMA_JSON: &str = r#"{"properties": {"category": {"enum": ["\u30b3\u30f3\u30b5\u30ebMTG", "\u55b6\u696d", "\u793e\u5185", "\u5224\u65ad\u3067\u304d\u306a\u3044"], "type": "string"}, "category_lines": {"items": {"type": "integer"}, "type": "array"}, "entities": {"items": {"properties": {"kind": {"enum": ["company", "office", "place", "contact", "job"], "type": "string"}, "line": {"type": "integer"}, "value": {"type": "string"}}, "type": "object"}, "type": "array"}, "phase": {"enum": ["onboarding", "ongoing", "closing", "sales", "unknown"], "type": "string"}, "phase_line": {"type": "integer"}, "reason": {"type": "string"}}, "type": "object"}"#;
const CHOOSE_SCHEMA_JSON: &str = r#"{"properties": {"choice": {"type": "integer"}, "lines": {"items": {"type": "integer"}, "type": "array"}, "reason": {"type": "string"}}, "type": "object"}"#;

/// 判定基準を 50 件で確かめたときの印 (Python の `classification_calibration.json`)。
/// 指示の文を変えたら、確かめ直すまで種別の判定はしない
const CERTIFIED_POLICY: &str = "e45946803e50a2fb01fd3fa5e986c1888d393918f07a1dc93a1e304d0f9f5208";

const CATEGORIES: [(&str, Option<bool>); 4] = [
    ("コンサルMTG", Some(true)),
    ("営業", Some(false)),
    ("社内", Some(false)),
    ("判断できない", None),
];
const PHASES: [&str; 5] = ["onboarding", "ongoing", "closing", "sales", "unknown"];
const KINDS: [&str; 5] = ["company", "office", "place", "contact", "job"];
const NO_TEXT_REASON: &str = "文字起こしがなく内容を確認できない。";

pub const A_AI_REVIEWS: &str = "consulting_mtg/link_zero/ai_reviews.json";
pub const A_SCOPE: &str = "consulting_mtg/link_zero/nightly_scope.json";
pub const A_PROGRESS: &str = "consulting_mtg/link_zero/classify_progress.json";

fn sha(s: &str) -> String {
    format!("{:x}", Sha256::digest(s.as_bytes()))
}

/// 種別の判定の印 (Python の `policy_hash`)
pub fn policy_hash() -> String {
    sha(&format!("{CLASSIFY_POLICY}{CLASSIFY_SCHEMA_JSON}"))
}

/// 会社名などの読み取りの印 (Python の `extract_link_signals.stamp`)
pub fn signals_stamp() -> String {
    sha(&format!(
        "{SIGNAL_VERSION}{IDENTIFY_POLICY}{IDENTIFY_SCHEMA_JSON}"
    ))
}

/// 取引の選択の印 (Python の `choose_deal.stamp`)
pub fn choose_stamp() -> String {
    sha(&format!(
        "{CHOOSE_VERSION}{RUNS}{CHOOSE_POLICY}{CHOOSE_SCHEMA_JSON}{SECOND_MODEL}"
    ))
}

fn category(v: &Value) -> Option<(&'static str, Option<bool>)> {
    let c = v.as_str()?;
    CATEGORIES.iter().find(|(k, _)| *k == c).copied()
}

fn consulting_json(c: Option<bool>) -> Value {
    c.map(Value::Bool).unwrap_or(Value::Null)
}

fn now_iso() -> String {
    chrono::Utc::now()
        .format("%Y-%m-%dT%H:%M:%S%.6f+00:00")
        .to_string()
}

// ------------------------------------------------------------------ 本文

/// Python の `str.isspace` の文字 (`strip` で落とす)
fn py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Python の `str.splitlines()`
fn py_splitlines(t: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut it = t.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let brk = matches!(
            c,
            '\n' | '\r'
                | '\u{0b}'
                | '\u{0c}'
                | '\u{1c}'
                | '\u{1d}'
                | '\u{1e}'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if brk {
            out.push(&t[start..i]);
            let mut end = i + c.len_utf8();
            if c == '\r' {
                if let Some(&(j, '\n')) = it.peek() {
                    it.next();
                    end = j + 1;
                }
            }
            start = end;
        }
    }
    if start < t.len() {
        out.push(&t[start..]);
    }
    out
}

/// 空でない行と、行番号を付けた本文 (Python の `numbered`)
pub fn numbered(text: &str) -> (Vec<String>, String) {
    let lines: Vec<String> = py_splitlines(text)
        .into_iter()
        .map(|l| l.trim_matches(py_space).to_string())
        .filter(|l| !l.is_empty())
        .collect();
    let body = lines
        .iter()
        .enumerate()
        .map(|(i, l)| format!("[{}] {l}", i + 1))
        .collect::<Vec<_>>()
        .join("\n");
    (lines, body)
}

/// 一文にする (Python の `one_sentence`)
fn one_sentence(v: &str) -> String {
    let t = v.replace('\n', " ");
    let parts: Vec<&str> = t
        .split('。')
        .map(|p| p.trim_matches(py_space))
        .filter(|p| !p.is_empty())
        .collect();
    format!("{}。", parts.join("、"))
}

fn head(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Python の `type(i) is int` の値 (真偽・小数は外す)
fn py_int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64(),
        _ => None,
    }
}

/// 行番号が 1〜n か
fn in_range(v: &Value, n: usize) -> Option<usize> {
    py_int(v)
        .filter(|i| *i >= 1 && *i as usize <= n)
        .map(|i| i as usize)
}

/// 答えの検査の失敗 (Python の `ValueError` か、それ以外の例外か)
#[derive(Debug, PartialEq)]
pub enum Bad {
    Value(&'static str),
    Other,
}

// ------------------------------------------------------------------ 答えの検査

/// 種別の判定の答え (Python の `classify_recordings.decode`)
pub fn decode_classify(
    obj: &Map<String, Value>,
    lines: &[String],
) -> Result<Map<String, Value>, Bad> {
    let (cat, consulting) = obj
        .get("category")
        .and_then(category)
        .ok_or(Bad::Value("invalid category"))?;
    let reason = obj.get("reason").and_then(Value::as_str);
    let ev = obj.get("evidence_lines").and_then(Value::as_array);
    let (Some(reason), Some(ev)) = (reason, ev) else {
        return Err(Bad::Value("invalid explanation"));
    };
    if reason.trim_matches(py_space).is_empty() {
        return Err(Bad::Value("invalid explanation"));
    }
    let mut evidence: Vec<Value> = ev.clone();
    if evidence.is_empty() && cat == "判断できない" && !lines.is_empty() {
        evidence = vec![json!(1)];
    }
    let idx: Option<Vec<usize>> = evidence.iter().map(|v| in_range(v, lines.len())).collect();
    let idx = match idx {
        Some(v) if !v.is_empty() => v,
        _ => return Err(Bad::Value("invalid evidence lines")),
    };
    let idx: Vec<usize> = idx.into_iter().take(3).collect();
    let quotes: Vec<String> = idx.iter().map(|i| head(&lines[i - 1], 180)).collect();
    let source = idx
        .iter()
        .map(|i| lines[i - 1].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let hint = |k: &str| -> Result<String, Bad> {
        match obj.get(k) {
            Some(v) if truthy(v) => match v.as_str() {
                Some(t) if source.contains(t) => Ok(t.to_string()),
                Some(_) => Ok(String::new()),
                None => Err(Bad::Value("invalid company hint")),
            },
            _ => Ok(String::new()),
        }
    };
    let company = hint("company_hint")?;
    let office = hint("office_hint")?;
    let mut m = Map::new();
    m.insert("consulting".into(), consulting_json(consulting));
    m.insert("category".into(), json!(cat));
    m.insert(
        "reason".into(),
        json!(one_sentence(&head(reason.trim_matches(py_space), 400))),
    );
    m.insert("quote".into(), json!(quotes.join(" / ")));
    m.insert("evidence_lines".into(), json!(idx));
    m.insert("company_hint".into(), json!(company));
    m.insert("office_hint".into(), json!(office));
    m.insert("model".into(), json!(MODEL));
    m.insert("version".into(), json!(VERSION));
    m.insert("policy_sha256".into(), json!(policy_hash()));
    m.insert("status".into(), json!("done"));
    Ok(m)
}

/// 会社名などの読み取りの答え (Python の `extract_link_signals.decode`)
pub fn decode_signal(
    obj: &Map<String, Value>,
    lines: &[String],
) -> Result<Map<String, Value>, Bad> {
    let cat = obj.get("category").and_then(category);
    let phase = obj
        .get("phase")
        .and_then(Value::as_str)
        .filter(|p| PHASES.contains(p));
    let (Some((cat, consulting)), Some(phase)) = (cat, phase) else {
        return Err(Bad::Value("invalid classification"));
    };
    let n = lines.len();
    let mut entities = Vec::new();
    let items = match obj.get("entities") {
        None => Vec::new(),
        Some(Value::Array(a)) => a.clone(),
        // None・文字・数などは Python では例外 (値の検査の失敗ではない)
        Some(_) => return Err(Bad::Other),
    };
    for item in &items {
        let Some(item) = item.as_object() else {
            return Err(Bad::Other);
        };
        let kind = item.get("kind").and_then(Value::as_str);
        let index = item.get("line").and_then(|v| in_range(v, n));
        let value = item.get("value").and_then(Value::as_str);
        let (Some(kind), Some(index), Some(value)) = (kind, index, value) else {
            continue;
        };
        if !KINDS.contains(&kind)
            || value.trim_matches(py_space).chars().count() < 2
            || !lines[index - 1].contains(value)
        {
            continue;
        }
        entities
            .push(json!({"kind": kind, "value": value, "line": index, "quote": lines[index - 1]}));
    }
    let evidence: Vec<usize> = match obj.get("category_lines") {
        Some(v) if truthy(v) => match v {
            Value::Array(a) => a
                .iter()
                .map(|x| in_range(x, n))
                .collect::<Option<Vec<_>>>()
                .ok_or(Bad::Value("unsupported classification quote"))?,
            Value::String(_) | Value::Object(_) => {
                return Err(Bad::Value("unsupported classification quote"))
            }
            _ => return Err(Bad::Other),
        },
        _ => Vec::new(),
    };
    if cat != "判断できない" && evidence.is_empty() {
        return Err(Bad::Value("missing classification quote"));
    }
    // phase_line: 真偽は Python では 0・1 の数として扱われる
    let raw_line = obj.get("phase_line").cloned().unwrap_or(json!(0));
    let as_int = |v: &Value| -> Option<i64> {
        match v {
            Value::Bool(b) => Some(*b as i64),
            v => py_int(v),
        }
    };
    let phase_line: i64 = if phase == "unknown" {
        as_int(&raw_line).unwrap_or(0)
    } else {
        match py_int(&raw_line) {
            Some(i) if i >= 1 && i as usize <= n => i,
            _ => return Err(Bad::Value("unsupported phase quote")),
        }
    };
    let reason = match obj.get("reason") {
        Some(v) if truthy(v) => py_str(v),
        _ => "会話から種別を判断できない".into(),
    };
    let quote = evidence
        .iter()
        .take(3)
        .map(|i| lines[i - 1].as_str())
        .collect::<Vec<_>>()
        .join(" / ");
    let phase_quote = if phase_line >= 1 && phase_line as usize <= n {
        lines[phase_line as usize - 1].clone()
    } else {
        String::new()
    };
    let mut m = Map::new();
    m.insert("entities".into(), Value::Array(entities));
    m.insert("category".into(), json!(cat));
    m.insert("consulting".into(), consulting_json(consulting));
    m.insert("reason".into(), json!(one_sentence(&head(&reason, 400))));
    m.insert("quote".into(), json!(quote));
    m.insert("phase".into(), json!(phase));
    m.insert("phase_quote".into(), json!(phase_quote));
    Ok(m)
}

/// 取引の選択の答え (Python の `choose_deal.decode`)。(番号, 根拠の行, 理由)
pub fn decode_choice(
    obj: &Map<String, Value>,
    lines: &[String],
    size: usize,
) -> Result<(usize, Vec<String>, String), Bad> {
    let choice = match obj.get("choice") {
        Some(Value::String(t)) => {
            let t = t.trim_matches(py_space);
            let digit = |c: char| c.is_ascii_digit() || ('０'..='９').contains(&c);
            if !t.is_empty() && t.chars().all(digit) {
                let ascii: String = t
                    .chars()
                    .map(|c| match c {
                        '０'..='９' => char::from(b'0' + (c as u32 - '０' as u32) as u8),
                        c => c,
                    })
                    .collect();
                ascii.parse::<i64>().ok()
            } else {
                None
            }
        }
        Some(v) => py_int(v),
        None => None,
    };
    let choice = choice
        .filter(|c| *c >= 0 && *c as usize <= size)
        .ok_or(Bad::Value("invalid choice"))? as usize;
    let cited: Vec<usize> = match obj.get("lines") {
        Some(v) if truthy(v) => match v {
            Value::Array(a) => a
                .iter()
                .map(|x| in_range(x, lines.len()))
                .collect::<Option<Vec<_>>>()
                .ok_or(Bad::Value("invalid lines"))?,
            _ => return Err(Bad::Value("invalid lines")),
        },
        _ => Vec::new(),
    };
    if choice > 0 && !(1..=3).contains(&cited.len()) {
        return Err(Bad::Value("missing lines"));
    }
    let quotes = cited.iter().take(3).map(|i| lines[i - 1].clone()).collect();
    let reason = match obj.get("reason") {
        Some(v) if truthy(v) => py_str(v),
        _ => String::new(),
    };
    Ok((choice, quotes, head(&reason, 300)))
}

// ------------------------------------------------------------------ Python の乱数 (並べ替え)

/// Python の `random.Random(文字).shuffle` と同じ並べ替え (MT19937)
struct Mt {
    mt: [u32; 624],
    i: usize,
}

impl Mt {
    fn new(seed: &str) -> Self {
        // Python 3 の文字の種: int.from_bytes(文字 + sha512(文字), "big") を 32 ビットずつ下から
        let mut bytes = seed.as_bytes().to_vec();
        bytes.extend_from_slice(&Sha512::digest(seed.as_bytes()));
        let mut le: Vec<u8> = bytes.into_iter().rev().collect();
        while le.len() % 4 != 0 {
            le.push(0);
        }
        let mut key: Vec<u32> = le
            .chunks(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        while key.len() > 1 && key.last() == Some(&0) {
            key.pop();
        }
        let mut mt = [0u32; 624];
        mt[0] = 19_650_218;
        for i in 1..624 {
            mt[i] = 1_812_433_253u32
                .wrapping_mul(mt[i - 1] ^ (mt[i - 1] >> 30))
                .wrapping_add(i as u32);
        }
        let (mut i, mut j) = (1usize, 0usize);
        for _ in 0..624.max(key.len()) {
            mt[i] = (mt[i] ^ (mt[i - 1] ^ (mt[i - 1] >> 30)).wrapping_mul(1_664_525))
                .wrapping_add(key[j])
                .wrapping_add(j as u32);
            i += 1;
            j += 1;
            if i >= 624 {
                mt[0] = mt[623];
                i = 1;
            }
            if j >= key.len() {
                j = 0;
            }
        }
        for _ in 0..623 {
            mt[i] = (mt[i] ^ (mt[i - 1] ^ (mt[i - 1] >> 30)).wrapping_mul(1_566_083_941))
                .wrapping_sub(i as u32);
            i += 1;
            if i >= 624 {
                mt[0] = mt[623];
                i = 1;
            }
        }
        mt[0] = 0x8000_0000;
        Self { mt, i: 624 }
    }

    fn next_u32(&mut self) -> u32 {
        if self.i >= 624 {
            for k in 0..624 {
                let y = (self.mt[k] & 0x8000_0000) | (self.mt[(k + 1) % 624] & 0x7fff_ffff);
                let mut v = self.mt[(k + 397) % 624] ^ (y >> 1);
                if y & 1 != 0 {
                    v ^= 0x9908_b0df;
                }
                self.mt[k] = v;
            }
            self.i = 0;
        }
        let mut y = self.mt[self.i];
        self.i += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^ (y >> 18)
    }

    /// Python の `_randbelow` (n は 2^32 未満)
    fn below(&mut self, n: usize) -> usize {
        let k = usize::BITS - n.leading_zeros();
        loop {
            let r = (self.next_u32() >> (32 - k)) as usize;
            if r < n {
                return r;
            }
        }
    }
}

/// Python の `random.Random(seed).shuffle(v)`
pub fn py_shuffle<T>(v: &mut [T], seed: &str) {
    let mut r = Mt::new(seed);
    for i in (1..v.len()).rev() {
        let j = r.below(i + 1);
        v.swap(i, j);
    }
}

// ------------------------------------------------------------------ 文字起こし

/// 文字起こしの取得 (1 晩の中で 3 段が同じ録画を読むので覚えておく。Python の `fetch_transcript`)
pub struct Texts<'a> {
    pub z: &'a ledger::Z<'a>,
    cache: Mutex<HashMap<String, String>>,
}

impl<'a> Texts<'a> {
    pub fn new(z: &'a ledger::Z<'a>) -> Self {
        Self {
            z,
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// (本文, 状態)。Zoom に届かなければ Err (Python では例外)
    async fn fetch(&self, uuid: &str) -> Result<(String, &'static str), ()> {
        if let Some(t) = self.cache.lock().expect("texts").get(uuid) {
            return Ok((t.clone(), "cached"));
        }
        let (st, v) = self
            .z
            .get(&format!(
                "/meetings/{}/recordings",
                ledger::encode_uuid(uuid)
            ))
            .await
            .map_err(|_| ())?;
        if st != 200 {
            return Ok((String::new(), "recording_unavailable"));
        }
        let files = v
            .get("recording_files")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let ft = |f: &Value, k: &str| f.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let tf = files
            .iter()
            .find(|f| {
                ft(f, "file_type") == "TRANSCRIPT" || ft(f, "recording_type") == "audio_transcript"
            })
            .or_else(|| files.iter().find(|f| ft(f, "file_type") == "CC"));
        let Some(tf) = tf else {
            return Ok((String::new(), "no_transcript"));
        };
        let url = ft(tf, "download_url");
        if url.is_empty() {
            return Ok((String::new(), "transcript_unavailable"));
        }
        self.z
            .requests
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let text = match self.z.zoom.download_text(&url).await {
            Ok((_, Some(t))) if !t.is_empty() => crate::deal_note::zoom::vtt_to_text(&t),
            Ok(_) => return Ok((String::new(), "transcript_unavailable")),
            Err(_) => return Err(()),
        };
        self.cache
            .lock()
            .expect("texts")
            .insert(uuid.to_string(), text.clone());
        Ok((text, "available"))
    }
}

// ------------------------------------------------------------------ 1 件ずつ

/// 1 件の結果。Stop は新しい件を投げるのをやめる理由 (その件は記録しない)
enum One {
    Done(String, Map<String, Value>),
    Stop(&'static str),
}

/// 種別を判定する (Python の `classify`)
pub async fn classify_one(
    mm: &MiniMax,
    texts: &Texts<'_>,
    row: &Value,
) -> Result<Map<String, Value>, AskFail> {
    let (text, state) = match texts.fetch(&s(row, "uuid")).await {
        Ok(x) => x,
        Err(()) => return Ok(processing_error()),
    };
    if text.trim_matches(py_space).is_empty() {
        let mut m = Map::new();
        m.insert("consulting".into(), Value::Null);
        m.insert("category".into(), json!("判断できない"));
        m.insert("reason".into(), json!(NO_TEXT_REASON));
        m.insert("quote".into(), json!(""));
        m.insert(
            "status".into(),
            json!(if state == "no_transcript" {
                "no_transcript"
            } else {
                "retry"
            }),
        );
        m.insert("model".into(), json!(MODEL));
        m.insert("version".into(), json!(VERSION));
        m.insert("policy_sha256".into(), json!(policy_hash()));
        m.insert("transcript_state".into(), json!(state));
        return Ok(m);
    }
    let (lines, body) = numbered(&text);
    let mut prompt = classify_prompt(&s(row, "topic"), &body);
    let mut last: Option<Map<String, Value>> = None;
    for attempt in 0..2 {
        let got = mm
            .ask_plain(&format!("{prompt}{CLASSIFY_INSTRUCTION}"), MODEL, TIMEOUT)
            .await;
        let err = match got {
            Ok((obj, usage)) => {
                let r = decode_classify(&obj, &lines);
                last = Some(obj);
                match r {
                    Ok(mut m) => {
                        m.insert("usage".into(), usage);
                        m.insert("transcript_sha256".into(), json!(sha(&text)));
                        m.insert("transcript_chars".into(), json!(text.chars().count()));
                        m.insert("at".into(), json!(now_iso()));
                        return Ok(m);
                    }
                    Err(Bad::Value(e)) => e,
                    Err(Bad::Other) => return Ok(processing_error()),
                }
            }
            Err(AskFail::Invalid) => "invalid model response",
            Err(e) => return Err(e),
        };
        if attempt == 1 {
            let mut m = Map::new();
            m.insert("status".into(), json!("retry"));
            m.insert("error".into(), json!(err));
            m.insert(
                "invalid_object".into(),
                last.map(Value::Object).unwrap_or(Value::Null),
            );
            m.insert("consulting".into(), Value::Null);
            return Ok(m);
        }
        prompt.push_str(
            "\n存在する行番号と指定された分類を使い、必須項目をすべてJSONで返してください。",
        );
    }
    unreachable!()
}

/// 種別の判定に渡す指示の文 (Python の `classify` の prompt)
pub fn classify_prompt(topic: &str, body: &str) -> String {
    format!("{CLASSIFY_POLICY}\n件名: {topic}\n<録画本文>\n{body}\n</録画本文>")
}

/// 会社名などの読み取りに渡す指示の文
pub fn identify_prompt(body: &str) -> String {
    format!("{IDENTIFY_POLICY}\n<録画本文>\n{body}\n</録画本文>")
}

fn processing_error() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("status".into(), json!("retry"));
    m.insert("error".into(), json!("processing_error"));
    m.insert("consulting".into(), Value::Null);
    m
}

fn retry_with(error: &str, stamp: &str) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("status".into(), json!("retry"));
    m.insert("error".into(), json!(error));
    m.insert("policy_sha256".into(), json!(stamp));
    m
}

/// 会社名などを読む (Python の `extract`)
pub async fn identify_one(
    mm: &MiniMax,
    texts: &Texts<'_>,
    row: &Value,
) -> Result<Map<String, Value>, AskFail> {
    let stamp = signals_stamp();
    let (text, state) = match texts.fetch(&s(row, "uuid")).await {
        Ok(x) => x,
        Err(()) => return Ok(retry_with("fetch_or_extract_error", &stamp)),
    };
    if text.trim_matches(py_space).is_empty() {
        let mut m = Map::new();
        m.insert(
            "status".into(),
            json!(if state == "no_transcript" {
                "no_transcript"
            } else {
                "retry"
            }),
        );
        m.insert("transcript_state".into(), json!(state));
        m.insert("entities".into(), json!([]));
        m.insert("category".into(), json!("判断できない"));
        m.insert("consulting".into(), Value::Null);
        m.insert("phase".into(), json!("unknown"));
        m.insert("phase_quote".into(), json!(""));
        m.insert("quote".into(), json!(""));
        m.insert("reason".into(), json!(NO_TEXT_REASON));
        m.insert("policy_sha256".into(), json!(stamp));
        m.insert(
            "checked_date".into(),
            json!(chrono::Utc::now().date_naive().to_string()),
        );
        return Ok(m);
    }
    let (lines, body) = numbered(&text);
    let mut prompt = identify_prompt(&body);
    for attempt in 0..2 {
        let got = mm
            .ask_plain(&format!("{prompt}{IDENTIFY_INSTRUCTION}"), MODEL, TIMEOUT)
            .await;
        match got {
            Ok((obj, usage)) => match decode_signal(&obj, &lines) {
                Ok(mut m) => {
                    m.insert("status".into(), json!("done"));
                    m.insert("model".into(), json!(MODEL));
                    m.insert("policy_sha256".into(), json!(stamp));
                    m.insert("transcript_sha256".into(), json!(sha(&text)));
                    m.insert("usage".into(), usage);
                    m.insert("at".into(), json!(now_iso()));
                    return Ok(m);
                }
                Err(Bad::Value(_)) => {}
                Err(Bad::Other) => return Ok(retry_with("fetch_or_extract_error", &stamp)),
            },
            Err(AskFail::Invalid) => {}
            Err(e) => return Err(e),
        }
        if attempt == 1 {
            return Ok(retry_with("invalid_response", &stamp));
        }
        prompt.push_str("\nすべての必須キーと実在する発話行番号でJSONを返してください。");
    }
    unreachable!()
}

/// 取引の選択の候補 (Python の `choose_deal.candidates`)。同じ会社・事業所は本体の契約一つにまとめ、
/// 決まらない会社・事業所は外す
pub fn candidates(deals: &[LDeal], host: &str, day: &str) -> Vec<usize> {
    if host.is_empty() {
        return Vec::new();
    }
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, d) in deals.iter().enumerate() {
        if d.owner != host || !d.period(day) {
            continue;
        }
        groups.entry(office_key(&d.name)).or_default().push(i);
    }
    let mut out = Vec::new();
    for ids in groups.values() {
        let main: Vec<usize> = ids
            .iter()
            .copied()
            .filter(|&i| !is_ancillary(&deals[i].name))
            .collect();
        let main = if main.is_empty() { ids.clone() } else { main };
        if main.len() == 1 {
            out.push(main[0]);
        }
    }
    out
}

fn label(d: &LDeal) -> String {
    let (c, o) = split_office(&d.name);
    if o.is_empty() {
        c
    } else {
        format!("{c}　{o}")
    }
}

/// 取引の選択に渡す指示の文 (並べ順は seed で決まる)。(指示の文, 並べた取引)
pub fn choose_prompt(
    deals: &[LDeal],
    ids: &[usize],
    body: &str,
    seed: &str,
) -> (String, Vec<usize>) {
    let mut order = ids.to_vec();
    py_shuffle(&mut order, seed);
    let listing = order
        .iter()
        .enumerate()
        .map(|(i, d)| format!("[{}] {}", i + 1, label(&deals[*d])))
        .collect::<Vec<_>>()
        .join("\n");
    (
        format!("{CHOOSE_POLICY}\n<候補>\n{listing}\n</候補>\n<録画本文>\n{body}\n</録画本文>"),
        order,
    )
}

struct Vote {
    deal_id: String,
    quotes: Vec<String>,
    reason: String,
}

async fn ask_once(
    mm: &MiniMax,
    lines: &[String],
    body: &str,
    deals: &[LDeal],
    ids: &[usize],
    seed: &str,
    model: &str,
) -> Result<Option<Vote>, AskFail> {
    let (mut prompt, order) = choose_prompt(deals, ids, body, seed);
    for attempt in 0..2 {
        match mm
            .ask_plain(&format!("{prompt}{CHOOSE_INSTRUCTION}"), model, TIMEOUT)
            .await
        {
            Ok((obj, _)) => match decode_choice(&obj, lines, order.len()) {
                Ok((c, quotes, reason)) => {
                    return Ok(Some(Vote {
                        deal_id: if c > 0 {
                            deals[order[c - 1]].id.clone()
                        } else {
                            String::new()
                        },
                        quotes,
                        reason,
                    }))
                }
                Err(Bad::Value(_)) => {}
                Err(Bad::Other) => return Ok(None),
            },
            Err(AskFail::Invalid) => {}
            Err(e) => return Err(e),
        }
        if attempt == 1 {
            return Ok(None);
        }
        prompt.push_str(
            "\nchoice は候補の番号か 0、lines は実在する発話の行番号で JSON を返してください。",
        );
    }
    unreachable!()
}

/// 取引を選ぶ (Python の `choose_deal.choose`)
pub async fn choose_one(
    mm: &MiniMax,
    texts: &Texts<'_>,
    row: &Value,
    host: &str,
    deals: &[LDeal],
) -> Result<Map<String, Value>, AskFail> {
    let stamp = choose_stamp();
    let uuid = s(row, "uuid");
    let ids = candidates(deals, host, &head(&s(row, "start_jst"), 10));
    let mut m = Map::new();
    m.insert("policy_sha256".into(), json!(stamp));
    m.insert("candidates".into(), json!(ids.len()));
    m.insert("at".into(), json!(now_iso()));
    if ids.is_empty() {
        m.insert("status".into(), json!("done"));
        m.insert("deal_id".into(), json!(""));
        m.insert("note".into(), json!("候補なし"));
        return Ok(m);
    }
    let (text, state) = match texts.fetch(&uuid).await {
        Ok(x) => x,
        Err(()) => return Ok(retry_with("fetch_or_choose_error", &stamp)),
    };
    if text.trim_matches(py_space).is_empty() {
        m.insert(
            "status".into(),
            json!(if state == "no_transcript" {
                "no_transcript"
            } else {
                "retry"
            }),
        );
        m.insert("deal_id".into(), json!(""));
        return Ok(m);
    }
    let (lines, body) = numbered(&text);
    let retry = |mut m: Map<String, Value>| {
        m.insert("status".into(), json!("retry"));
        m.insert("deal_id".into(), json!(""));
        m.insert("error".into(), json!("invalid_response"));
        m
    };
    let mut votes = Vec::new();
    for run in 0..RUNS {
        match ask_once(
            mm,
            &lines,
            &body,
            deals,
            &ids,
            &format!("{uuid}:{run}"),
            MODEL,
        )
        .await?
        {
            Some(v) => votes.push(v),
            None => return Ok(retry(m)),
        }
    }
    let chosen: HashSet<&str> = votes.iter().map(|v| v.deal_id.as_str()).collect();
    let unanimous = if chosen.len() == 1 {
        votes[0].deal_id.clone()
    } else {
        String::new()
    };
    let mut second = Value::Null;
    if !unanimous.is_empty() {
        match ask_once(
            mm,
            &lines,
            &body,
            deals,
            &ids,
            &format!("{uuid}:second"),
            SECOND_MODEL,
        )
        .await?
        {
            Some(v) => second = json!(v.deal_id),
            None => return Ok(retry(m)),
        }
    }
    let deal_id = if !unanimous.is_empty() && second.as_str() == Some(unanimous.as_str()) {
        unanimous
    } else {
        String::new()
    };
    m.insert("status".into(), json!("done"));
    m.insert("deal_id".into(), json!(deal_id));
    m.insert(
        "votes".into(),
        json!(votes.iter().map(|v| v.deal_id.clone()).collect::<Vec<_>>()),
    );
    m.insert("second".into(), second);
    m.insert(
        "quotes".into(),
        if deal_id.is_empty() {
            json!([])
        } else {
            json!(votes[0].quotes)
        },
    );
    m.insert(
        "reason".into(),
        json!(if deal_id.is_empty() {
            String::new()
        } else {
            votes[0].reason.clone()
        }),
    );
    m.insert("transcript_sha256".into(), json!(sha(&text)));
    Ok(m)
}

// ------------------------------------------------------------------ 対象の選び方

fn ok_status(v: &Value) -> bool {
    matches!(s(v, "status").as_str(), "done" | "no_transcript")
}

/// 判定済み (結果の置き場に今の基準で入っている)
fn current_review(v: &Value) -> bool {
    ok_status(v)
        && s(v, "version") == VERSION
        && s(v, "model") == MODEL
        && s(v, "policy_sha256") == policy_hash()
}

fn current_with(v: &Value, stamp: &str) -> bool {
    ok_status(v) && s(v, "policy_sha256") == stamp
}

/// 判定を終えた (人が決めたものも含む)
fn reviewed(v: &Value) -> bool {
    ok_status(v) || v.get("consulting").is_some_and(|c| !c.is_null())
}

fn by_start(rows: &mut [&Value], newest: bool) {
    rows.sort_by(|a, b| {
        let k = |r: &Value| (s(r, "start_jst"), s(r, "uuid"));
        if newest {
            k(b).cmp(&k(a))
        } else {
            k(a).cmp(&k(b))
        }
    });
}

/// 前の夜に失敗したものを先頭に (並びは保つ)
fn failing_first(rows: &mut Vec<&Value>, again: &HashSet<String>) {
    rows.sort_by_key(|r| !again.contains(&s(r, "uuid")));
}

/// 種別の判定の対象 (Python の `classify_recordings.nightly` の queued と targets)。(判定待ちの列, 並べた対象)
pub fn classify_targets<'v>(
    ledger: &'v [Value],
    reviews: &Map<String, Value>,
    baseline_uuids: &HashSet<String>,
    hosts: &HashSet<String>,
    scope: &[String],
    again: &HashSet<String>,
) -> Result<(std::collections::BTreeSet<String>, Vec<&'v Value>), String> {
    let done = |u: &str| reviews.get(u).is_some_and(reviewed);
    let mut queued: std::collections::BTreeSet<String> = scope.iter().cloned().collect();
    for r in ledger {
        let u = s(r, "uuid");
        if !done(&u)
            && !baseline_uuids.contains(&u)
            && (TOPIC_PREFIX.is_match(&s(r, "topic"))
                || hosts.contains(&s(r, "host_email").to_lowercase()))
        {
            queued.insert(u);
        }
    }
    queued.retain(|u| !done(u));
    let by: HashMap<String, &Value> = ledger.iter().map(|r| (s(r, "uuid"), r)).collect();
    if queued.iter().any(|u| !by.contains_key(u)) {
        return Err("判定待ちの録画が見つかりません。入力を確認してください。".into());
    }
    let mut targets: Vec<&Value> = queued.iter().map(|u| by[u]).collect();
    by_start(&mut targets, true);
    failing_first(&mut targets, again);
    Ok((queued, targets))
}

/// 会社名の読み取り・取引の選択の対象 (Python の `unlinked_consulting`)。台帳の並び
pub fn unlinked_consulting<'v>(
    ledger: &'v [Value],
    reviews: &Map<String, Value>,
    linked: &HashSet<String>,
) -> Vec<&'v Value> {
    ledger
        .iter()
        .filter(|r| {
            let u = s(r, "uuid");
            let consulting =
                reviews.get(&u).and_then(|v| v.get("consulting")) == Some(&Value::Bool(true));
            !linked.contains(&u) && (consulting || TOPIC_PREFIX.is_match(&s(r, "topic")))
        })
        .collect()
}

/// 読む対象 (今の基準で済んでいないもの、新しい順、前の夜の失敗が先)
pub fn pending_targets<'v>(
    rows: &[&'v Value],
    results: &Map<String, Value>,
    stamp: &str,
    again: &HashSet<String>,
) -> Vec<&'v Value> {
    let mut t: Vec<&Value> = rows
        .iter()
        .copied()
        .filter(|r| {
            !results
                .get(&s(r, "uuid"))
                .is_some_and(|v| current_with(v, stamp))
        })
        .collect();
    by_start(&mut t, true);
    failing_first(&mut t, again);
    t
}

// ------------------------------------------------------------------ 夜の更新

/// この段の設定
#[derive(Clone, Copy)]
pub struct LinkAiConfig {
    /// 3 段それぞれの 1 晩の件数 (Python の `CONSULTING_CLASSIFY_LIMIT`、既定 1000)
    pub limit: usize,
    pub workers: usize,
    /// この時刻を過ぎたら新しい件を投げない
    pub stop_at: Option<Instant>,
    /// この時刻を過ぎたら、読んでいる途中の件も待たずに終える (その件は次の夜に読む。議事と同じ)。
    /// 取引の選択は 1 件で 4 回続けて呼ぶので、新しい件を止めるだけでは締め切りに収まらないことがある
    pub hard_stop: Option<Instant>,
}

/// この段に渡すもの
pub struct LinkAiInput<'a> {
    pub ledger: &'a [Value],
    /// 前回の CS_MTG の録画 (全部・取引のあるもの)
    pub baseline: &'a HashSet<String>,
    pub baseline_linked: &'a HashSet<String>,
    /// 担当コンサルのメール (種別の判定の対象)
    pub hosts: &'a HashSet<String>,
    pub deals: &'a [LDeal],
    /// 取引の選択で使う、メール → 担当者 (納品管理の取引の担当コンサル)
    pub choose_hosts: &'a HashMap<String, String>,
    pub reviews: Map<String, Value>,
    pub ai_reviews: Map<String, Value>,
    pub scope: Vec<String>,
    pub signals: Map<String, Value>,
    pub choices: Map<String, Value>,
    /// 前の夜の失敗の台帳 (段 → 録画)
    pub failing: HashMap<String, HashSet<String>>,
}

/// この段の結果 (結び付けに渡し、次の夜へ引き継ぐ)
#[derive(Default)]
pub struct LinkAiOut {
    pub reviews: Map<String, Value>,
    pub ai_reviews: Map<String, Value>,
    pub scope: Vec<String>,
    pub classify_progress: Value,
    pub signals: Map<String, Value>,
    pub choices: Map<String, Value>,
    /// 数 (画面とログに出す)
    pub stats: Vec<(String, String)>,
    /// 止めた理由 (段 → 理由)
    pub stopped: Vec<(String, String)>,
}

fn stop_text(v: &str) -> &'static str {
    match v {
        "provider_limit" => "利用上限",
        "authentication_error" => "認証を確認してください",
        "connection_error" => "通信の問題",
        "missing_key" => "鍵が未設定",
        "provider_error" => "接続先の問題",
        "run_limit" => "今回の件数上限",
        "time_limit" => "夜の更新の残り時間",
        _ => "処理の問題",
    }
}

/// 対象を並列に読み、結果を返す (Python の ThreadPoolExecutor と同じく、止まったら新しい件を投げない)
async fn drive<'v, F, Fut>(
    targets: Vec<&'v Value>,
    cfg: &LinkAiConfig,
    f: F,
) -> (
    Vec<(String, Map<String, Value>)>,
    Option<&'static str>,
    usize,
)
where
    F: Fn(&'v Value) -> Fut,
    Fut: std::future::Future<Output = Result<Map<String, Value>, AskFail>>,
{
    let stopped: Mutex<Option<&'static str>> = Mutex::new(None);
    let stopped_ref = &stopped;
    let f = &f;
    let mut stream = futures::stream::iter(targets)
        .map(|row| async move {
            let uid = s(row, "uuid");
            if stopped_ref.lock().expect("stopped").is_some() {
                return One::Stop("");
            }
            if cfg.stop_at.is_some_and(|t| Instant::now() >= t) {
                stopped_ref
                    .lock()
                    .expect("stopped")
                    .get_or_insert("time_limit");
                return One::Stop("time_limit");
            }
            match f(row).await {
                Ok(m) => One::Done(uid, m),
                Err(AskFail::Stop(k)) => {
                    stopped_ref.lock().expect("stopped").get_or_insert(k);
                    One::Stop(k)
                }
                Err(AskFail::Invalid) => One::Stop(""),
            }
        })
        .buffer_unordered(cfg.workers.max(1));
    let mut results: Vec<One> = Vec::new();
    loop {
        let r = match cfg.hard_stop {
            Some(t) => tokio::select! {
                r = stream.next() => r,
                _ = tokio::time::sleep_until(tokio::time::Instant::from_std(t)) => {
                    stopped.lock().expect("stopped").get_or_insert("time_limit");
                    break;
                }
            },
            None => stream.next().await,
        };
        let Some(r) = r else { break };
        results.push(r);
    }
    drop(stream);
    let limit_hits = results
        .iter()
        .filter(|r| matches!(r, One::Stop("provider_limit")))
        .count();
    let done = results
        .into_iter()
        .filter_map(|r| match r {
            One::Done(u, m) => Some((u, m)),
            One::Stop(_) => None,
        })
        .collect();
    let why = *stopped.lock().expect("stopped");
    (done, why, limit_hits)
}

/// 3 段を順に回す。種別の判定は基準の印が確かめたものと違えば回さない (Err)
pub async fn run(
    mm: &MiniMax,
    texts: &Texts<'_>,
    input: LinkAiInput<'_>,
    cfg: &LinkAiConfig,
) -> Result<LinkAiOut, String> {
    if policy_hash() != CERTIFIED_POLICY {
        return Err("判定基準の検証が済んでいません。".into());
    }
    let empty = HashSet::new();
    let again = |k: &str| input.failing.get(k).unwrap_or(&empty);
    let mut out = LinkAiOut {
        reviews: input.reviews,
        ai_reviews: input.ai_reviews,
        signals: input.signals,
        choices: input.choices,
        ..Default::default()
    };

    // 1. 種別の判定
    let (queued, targets) = classify_targets(
        input.ledger,
        &out.reviews,
        input.baseline,
        input.hosts,
        &input.scope,
        again("classify"),
    )?;
    let target_n = targets.len();
    // 結果を書いてから判定の一覧に写す前に止まった分を直す (人が後で直したものは上書きしない)
    if cfg.limit > 0 {
        for r in &targets {
            let u = s(r, "uuid");
            if !out.reviews.contains_key(&u) && out.ai_reviews.get(&u).is_some_and(current_review) {
                let v = out.ai_reviews[&u].clone();
                out.reviews.insert(u, v);
            }
        }
    }
    let todo: Vec<&Value> = targets
        .iter()
        .copied()
        .filter(|r| {
            !out.ai_reviews
                .get(&s(r, "uuid"))
                .is_some_and(current_review)
        })
        .take(cfg.limit)
        .collect();
    let (done, stopped, limit_hits) = if cfg.limit == 0 {
        (Vec::new(), Some("run_limit"), 0)
    } else {
        drive(todo, cfg, |row| classify_one(mm, texts, row)).await
    };
    let mut completed = 0;
    for (u, m) in done {
        let ok = ok_status(&Value::Object(m.clone()));
        completed += ok as usize;
        if ok {
            out.reviews.insert(u.clone(), Value::Object(m.clone()));
        }
        out.ai_reviews.insert(u, Value::Object(m));
    }
    let remaining_of = |ai: &Map<String, Value>| {
        targets
            .iter()
            .filter(|r| !ai.get(&s(r, "uuid")).is_some_and(current_review))
            .count()
    };
    let remaining = remaining_of(&out.ai_reviews);
    out.scope = queued
        .iter()
        .filter(|u| !out.reviews.get(*u).is_some_and(reviewed))
        .cloned()
        .collect();
    out.classify_progress = if cfg.limit == 0 {
        json!({"target": target_n, "done": 0, "remaining": target_n, "stopped": "run_limit", "reserved": 0})
    } else {
        json!({
            "mode": "classify", "target": target_n, "done": target_n - remaining, "remaining": remaining,
            "completed_this_run": completed, "stopped": stopped, "limit_responses": limit_hits,
            "model": MODEL, "version": VERSION, "policy_sha256": policy_hash(),
            "reserved": cfg.limit.min(target_n),
        })
    };
    out.stats
        .push(("種別の判定の対象".into(), target_n.to_string()));
    out.stats
        .push(("種別を判定した録画".into(), completed.to_string()));
    if let Some(k) = stopped.filter(|_| cfg.limit > 0) {
        out.stopped.push(("種別の判定".into(), stop_text(k).into()));
    }

    // 2. 会社名などの読み取り (種別の判定の後の判定の一覧で選ぶ)
    let rows = unlinked_consulting(input.ledger, &out.reviews, input.baseline_linked);
    let stamp = signals_stamp();
    let targets = pending_targets(&rows, &out.signals, &stamp, again("identify"));
    out.stats
        .push(("会社名などを読む対象".into(), targets.len().to_string()));
    let todo: Vec<&Value> = targets.iter().copied().take(cfg.limit).collect();
    let (done, stopped, _) = drive(todo, cfg, |row| identify_one(mm, texts, row)).await;
    let mut completed = 0;
    for (u, m) in done {
        completed += current_with(&Value::Object(m.clone()), &stamp) as usize;
        out.signals.insert(u, Value::Object(m));
    }
    out.stats
        .push(("会社名などを読んだ録画".into(), completed.to_string()));
    if let Some(k) = stopped {
        out.stopped
            .push(("会社名などの読み取り".into(), stop_text(k).into()));
    }

    // 3. 取引の選択 (会社名の読み取りと同じ録画)
    let stamp = choose_stamp();
    let targets = pending_targets(&rows, &out.choices, &stamp, again("choose"));
    out.stats
        .push(("取引を選ぶ対象".into(), targets.len().to_string()));
    let todo: Vec<&Value> = targets.iter().copied().take(cfg.limit).collect();
    let hosts = input.choose_hosts;
    let deals = input.deals;
    let (done, stopped, _) = drive(todo, cfg, |row| {
        let host = hosts
            .get(&s(row, "host_email").to_lowercase())
            .cloned()
            .unwrap_or_default();
        async move { choose_one(mm, texts, row, &host, deals).await }
    })
    .await;
    let mut completed = 0;
    for (u, m) in done {
        completed += current_with(&Value::Object(m.clone()), &stamp) as usize;
        out.choices.insert(u, Value::Object(m));
    }
    out.stats
        .push(("取引を選んだ録画".into(), completed.to_string()));
    if let Some(k) = stopped {
        out.stopped.push(("取引の選択".into(), stop_text(k).into()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn 取引の選択は打ち切りの時刻で途中の件を待たずに終える() {
        let rows: Vec<Value> = (0..4).map(|i| json!({"uuid": format!("u{i}")})).collect();
        let started = Instant::now();
        let cfg = LinkAiConfig {
            limit: 10,
            workers: 2,
            stop_at: Some(started + Duration::from_secs(60)),
            hard_stop: Some(started + Duration::from_millis(300)),
        };
        // 1 件目だけすぐ返り、ほかは 1 件で 4 回の呼び出しがどれも遅い形 (30 秒)
        let (done, why, _) = drive(rows.iter().collect(), &cfg, |row| async move {
            if s(row, "uuid") != "u0" {
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
            Ok(Map::new())
        })
        .await;
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].0, "u0");
        assert_eq!(why, Some("time_limit"));
    }

    #[test]
    fn 印はpythonの印と同じ() {
        assert_eq!(policy_hash(), CERTIFIED_POLICY);
        assert_eq!(
            signals_stamp(),
            "3c6fb83348dfe79478d853649b8a30759cec1887ac5ac497570aead0ed720fc1"
        );
        assert_eq!(
            choose_stamp(),
            "d1121486fb97352d11b84fb02187f547b9e7d71f3457c4b270515d4e5539ace5"
        );
    }

    #[test]
    fn 並べ替えはpythonのrandomと同じ() {
        let run = |seed: &str, n: usize| {
            let mut v: Vec<usize> = (0..n).collect();
            py_shuffle(&mut v, seed);
            v
        };
        assert_eq!(run("abc:0", 7), vec![2, 5, 3, 6, 1, 4, 0]);
        assert_eq!(run("1234-abcd==:second", 7), vec![5, 0, 6, 2, 3, 4, 1]);
        assert_eq!(run("x", 7), vec![6, 1, 0, 3, 4, 2, 5]);
        assert_eq!(
            run("uuid/+x==:2", 40),
            vec![
                8, 12, 30, 23, 9, 0, 34, 15, 13, 25, 32, 4, 28, 29, 2, 17, 31, 10, 5, 11, 3, 7, 39,
                21, 22, 20, 38, 16, 24, 18, 26, 1, 19, 33, 37, 14, 27, 36, 35, 6
            ]
        );
    }

    #[test]
    fn 行番号は空の行を飛ばして付ける() {
        let (lines, body) = numbered("  あ \r\n\n い\u{3000}\rう");
        assert_eq!(lines, vec!["あ", "い", "う"]);
        assert_eq!(body, "[1] あ\n[2] い\n[3] う");
    }

    #[test]
    fn 種別の答えの会社名は根拠の行にあるときだけ残す() {
        let lines: Vec<String> = vec!["御社の運用です".into(), "A社の件".into()];
        let obj = json!({"category": "コンサルMTG", "reason": " 運用中。確認した。 ",
            "evidence_lines": [1], "company_hint": "A社", "office_hint": ""});
        let m = decode_classify(obj.as_object().unwrap(), &lines).unwrap();
        assert_eq!(m["company_hint"], json!(""));
        assert_eq!(m["reason"], json!("運用中、確認した。"));
        assert_eq!(m["consulting"], json!(true));
        let bad = json!({"category": "営業", "reason": "x", "evidence_lines": [3]});
        assert_eq!(
            decode_classify(bad.as_object().unwrap(), &lines).unwrap_err(),
            Bad::Value("invalid evidence lines")
        );
    }
}
