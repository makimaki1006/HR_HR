//! C6: 電話 1 本ごとの要約 (`CS_通話要約`)。非公開リポジトリの夜の更新の `llm-calls`
//! (`fill_from_sheet.llm(kind='calls')` → `summarize_calls.py`) と、`finalize` の
//! `build_sheets.call_summary_rows` の部分を移したもの。
//!
//! - 対象: 稼働中の本体取引 (オプション除外) に付いた 60 秒を超える電話を、電話ごとに 1 つにして新しい順に。
//!   台帳 (`call_summaries.jsonl`) の最後の行で済み・未済を決める (`needs_work`)。
//!   シートの `CS_通話要約` に無い電話だけを、新しい順に 1 晩の件数まで選ぶ (`select`)。
//! - 文字起こしは Zoom Phone から取る (`/phone/recording_transcript/download/{録音ID}`)。
//! - 指示の文・答えの形・検査 (`validate`) は Python と同じ。日本語以外が混ざったら、混ざった語を示して作り直させる
//!   (同じ入力で最大 3 回)。
//! - 結果は台帳に 1 電話 1 行で足す。シートには、要約できた電話と、要約を作れなかった電話 (文字起こしをこの夜に
//!   読めたもの) だけを取引ごとに 1 行で出し、前の表に無い (電話, 取引) の組だけを足す。
//!
//! - 2 段目 (Python の `verify`): 書いた要約を、もう一度文字起こしと照らして直させる。`CONSULTING_CALL_VERIFY` が
//!   `1` なら動かし、`0` なら動かさない。未設定なら AI の段を動かす夜 (`CONSULTING_NIGHTLY_AI=1`) だけ動かす
//!   (Python の夜の更新は、AI の段と一緒にこの段も動かしていた)。直した答えが検査を通らなければ 1 段目を残す。
//!   台帳の `verify` に結果の短い印を残す。2 段目の呼び出しは `tokens_in`・`elapsed_sec` に数えない (Python と同じ)。
//!
//! Python との違い: 失敗した回の要約の持ち越し (`llm_carry`) は無い (書かない回の要約は次の夜に作り直す)。
//! 台帳の `tokens_in`・`tokens_out` は、通った試行の分だけ (Python はやり直しの分も足す)。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use chrono::{DateTime, FixedOffset, Utc};
use futures::StreamExt;
use serde_json::{json, Map, Value};

use super::ai::{lang, MiniMax};
use super::pyfmt::{parse_float, py_dumps, py_float};
use super::Table;
use crate::crm::talk_review::zoom::{ZoomClient, ZoomError};

pub const PROMPT: &str = include_str!("call_summary_prompt.txt");
pub const INSTRUCTION: &str = include_str!("call_summary_schema.txt");
/// 2 段目の指示の文 (Python の `VERIFY_PROMPT`)
pub const VERIFY_PROMPT: &str = include_str!("call_summary_verify.txt");

/// 2 段目を動かすか (上の説明)
pub fn verify_enabled() -> bool {
    verify_on(
        std::env::var("CONSULTING_CALL_VERIFY").ok().as_deref(),
        super::ai::enabled(),
    )
}

fn verify_on(setting: Option<&str>, ai: bool) -> bool {
    match setting.map(str::trim) {
        Some("1") => true,
        Some("0") => false,
        _ => ai,
    }
}

/// `{名前}` を 1 回の走査で置き換える (Python の `str.format`。置き換えた値の中の `{…}` は触らない)
fn fill(template: &str, vals: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        match vals
            .iter()
            .find(|(k, _)| tail.starts_with(&format!("{{{k}}}")))
        {
            Some((k, v)) => {
                out.push_str(v);
                rest = &tail[k.len() + 2..];
            }
            None => {
                out.push('{');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// 1 段目の指示の文の頭から、`見出し: ` の行の残りを取る (Python の `re.search(r"見出し: (.*)")`)
fn head_value(head: &str, label: &str) -> String {
    let key = format!("{label}: ");
    head.find(&key)
        .map(|i| {
            let v = &head[i + key.len()..];
            v.split('\n').next().unwrap_or("").to_string()
        })
        .unwrap_or_default()
}

/// 2 段目の指示の文 (Python の `verify` の prompt)
pub fn verify_prompt(call: &Call, clean: &Map<String, Value>, numbered: &str) -> String {
    let head = build_prompt(call, "");
    let direction = head_value(&head, "向き");
    let start = head_value(&head, "日時(JST)");
    let draft = py_dumps(&Value::Object(clean.clone()));
    fill(
        VERIFY_PROMPT,
        &[
            ("direction", &direction),
            ("start_jst", &start),
            ("draft", &draft),
            ("transcript", numbered),
        ],
    )
}

/// 2 段目 (Python の `verify`): (直した要約 or None, 結果の短い印)
async fn verify(
    mm: &MiniMax,
    call: &Call,
    clean: &Map<String, Value>,
    numbered: &str,
) -> (Option<Map<String, Value>>, String) {
    let prompt = verify_prompt(call, clean, numbered);
    let Some(mut obj) = mm
        .call_checked_full(&prompt, INSTRUCTION, &KEYS, TIMEOUT, None, TEMPERATURE)
        .await
    else {
        return (None, "2段目応答なし".into());
    };
    obj.remove("_usage");
    match validate(&obj, Some(&numbered.to_lowercase())) {
        Err(why) => (None, format!("2段目の出力を捨てた: {why}")),
        Ok(checked) => {
            let note = if &checked == clean {
                "変更なし"
            } else {
                "直した"
            };
            (Some(checked), note.into())
        }
    }
}
pub const KEYS: [&str; 3] = ["summary", "next_action", "concern"];
pub const TABLE: &str = "CS_通話要約";
pub const LEDGER: &str = "consulting_call/call_summaries.jsonl";
/// シートの列 (Python の `CALL_SUMMARY_COLS`)
pub const COLS: [&str; 13] = [
    "call_id",
    "deal_id",
    "ts",
    "duration_sec",
    "summary",
    "next_action",
    "concern",
    "n_utterances",
    "model",
    "generated_at",
    "source",
    "status",
    "transcript",
];

const SOURCE: &str = "zoom_phone_transcript";
/// 接触とみなす長さ (秒、これを超える電話だけ)
const THRESHOLD_SEC: f64 = 60.0;
const MIN_UTT: usize = 4;
const MIN_CHARS: usize = 80;
const MAX_SUMMARY: usize = 200;
const MAX_FIELD: usize = 200;
const MAX_ATTEMPTS: i64 = 3;
const MAX_FETCH_ATTEMPTS: i64 = 5;
const LANG_RETRIES: usize = 3;
const NO_TRANSCRIPT_RETRY_DAYS: f64 = 3.0;
/// 1 回の呼び出しの待ち (Python の `timeout=240`)
const TIMEOUT: Duration = Duration::from_secs(240);
/// MiniMax の温度 (Python の `default_llm`)
const TEMPERATURE: f64 = 0.01;
/// シートの 1 セルに入れる文字起こしの長さ
const TRANSCRIPT_MAX: usize = 45000;
const FAILED: [&str; 2] = ["invalid_output", "llm_failed"];

fn jst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).expect("jst")
}

/// Python の `parse_ts` (ISO の時刻。`Z` は +00:00)。読めなければ None
fn parse_ts(ts: &str) -> Option<DateTime<FixedOffset>> {
    let s = ts.trim();
    if s.is_empty() {
        return None;
    }
    let s = s.replace('Z', "+00:00");
    DateTime::parse_from_rfc3339(&s)
        .ok()
        .or_else(|| chrono::DateTime::parse_from_str(&s, "%Y-%m-%dT%H:%M:%S%.f%:z").ok())
}

/// 対象の電話 1 本
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub call_id: String,
    pub ts: String,
    /// 台帳に書く長さ (その夜の結び付けの行は整数、シートから戻した行は小数。Python と同じ)
    pub duration: Value,
    pub recording_id: String,
    pub direction: String,
    pub deal_ids: Vec<String>,
}

impl Call {
    fn duration_sec(&self) -> f64 {
        self.duration.as_f64().unwrap_or(0.0)
    }
}

/// `CS_通話明細` の 1 行 (列名 → 値)
fn cells<'a>(t: &'a Table) -> impl Iterator<Item = HashMap<&'a str, &'a str>> + 'a {
    t.rows.iter().map(move |r| {
        t.cols
            .iter()
            .map(String::as_str)
            .zip(r.iter().map(String::as_str))
            .collect()
    })
}

/// Python の `deal_calls.json` の電話 (取引 → 電話) を、通話明細の表から作り直す。
/// `built` (その夜の結び付けの行) の長さは整数、前の表 (`baseline`) から戻した行は小数
/// (`merge_sheet_calls` の `float(...)`)、どちらにも無い行 (紐付けの台帳) は文字のまま
pub fn deal_calls(
    table: &Table,
    built: &Table,
    baseline: &Table,
) -> Vec<(String, Map<String, Value>)> {
    let key = |r: &HashMap<&str, &str>| {
        (
            r.get("call_id").copied().unwrap_or("").to_string(),
            r.get("deal_id").copied().unwrap_or("").to_string(),
        )
    };
    let built_keys: HashSet<(String, String)> = cells(built).map(|r| key(&r)).collect();
    let base_keys: HashSet<(String, String)> = cells(baseline).map(|r| key(&r)).collect();
    let mut out = Vec::new();
    for r in cells(table) {
        let k = key(&r);
        let raw = r.get("duration_sec").copied().unwrap_or("");
        let duration = if built_keys.contains(&k) {
            match raw.parse::<i64>() {
                Ok(i) => json!(i),
                Err(_) => parse_float(raw).map(|f| json!(f)).unwrap_or(json!(raw)),
            }
        } else if base_keys.contains(&k) {
            json!(parse_float(raw).unwrap_or(0.0))
        } else {
            match raw.parse::<i64>() {
                Ok(i) => json!(i),
                Err(_) => parse_float(raw).map(|f| json!(f)).unwrap_or(json!(raw)),
            }
        };
        let mut m = Map::new();
        for (c, v) in &r {
            m.insert((*c).to_string(), json!(v));
        }
        m.insert("duration_sec".into(), duration);
        out.push((k.1, m));
    }
    out
}

/// 対象の電話 (Python の `summarize_calls.targets`、`--since 1970-01-01`)。新しい順
pub fn targets(calls: &[(String, Map<String, Value>)], active: &HashSet<String>) -> Vec<Call> {
    let s = |m: &Map<String, Value>, k: &str| {
        m.get(k).and_then(Value::as_str).unwrap_or("").to_string()
    };
    let mut uniq: Vec<Call> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for (did, c) in calls {
        if !active.contains(did) {
            continue;
        }
        let dur = c.get("duration_sec").and_then(Value::as_f64).unwrap_or(0.0);
        let ts = s(c, "ts");
        if dur <= THRESHOLD_SEC || ts.is_empty() || parse_ts(&ts).is_none() {
            continue;
        }
        let cid = s(c, "call_id");
        match at.get(&cid) {
            Some(&i) => uniq[i].deal_ids.push(did.clone()),
            None => {
                at.insert(cid.clone(), uniq.len());
                uniq.push(Call {
                    call_id: cid,
                    ts,
                    duration: c.get("duration_sec").cloned().unwrap_or(json!(0)),
                    recording_id: s(c, "recording_id"),
                    direction: s(c, "direction"),
                    deal_ids: vec![did.clone()],
                });
            }
        }
    }
    // Python の sorted(key=ts, reverse=True) は同じ時刻の並びを保つ
    uniq.sort_by(|a, b| b.ts.cmp(&a.ts));
    uniq
}

/// 台帳の電話ごとの最後の行 (壊れた行は読み飛ばす。Python の `load_done`)
pub fn load_done(text: &str) -> HashMap<String, Map<String, Value>> {
    let mut done = HashMap::new();
    for line in text.lines() {
        let Ok(Value::Object(r)) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let cid = match r.get("call_id") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => continue,
        };
        done.insert(cid, r);
    }
    done
}

fn py_int(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n
            .as_i64()
            .unwrap_or_else(|| n.as_f64().unwrap_or(0.0) as i64),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        Some(Value::Bool(b)) => i64::from(*b),
        _ => 0,
    }
}

/// この電話を今回やるか (Python の `needs_work`)
pub fn needs_work(call: &Call, prev: Option<&Map<String, Value>>) -> bool {
    let Some(prev) = prev else { return true };
    match prev.get("status").and_then(Value::as_str).unwrap_or("") {
        "ok" | "too_short" => false,
        "no_recording" => !call.recording_id.is_empty(),
        "fetch_failed" => py_int(prev.get("fetch_attempts")) < MAX_FETCH_ATTEMPTS,
        "no_transcript" => {
            let checked = prev
                .get("checked_at")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok());
            match (checked, parse_ts(&call.ts)) {
                (Some(c), Some(t)) => {
                    ((c.timestamp_millis() - t.timestamp_millis()) as f64 / 1000.0)
                        < NO_TRANSCRIPT_RETRY_DAYS * 86400.0
                }
                _ => false,
            }
        }
        _ => py_int(prev.get("attempts")) < MAX_ATTEMPTS,
    }
}

/// シートに無い電話を新しい順に `limit` 件 (Python の `nightly.select_calls`)
pub fn select(todo: Vec<Call>, summarized: &HashSet<String>, limit: usize) -> Vec<Call> {
    select_with(todo, summarized, limit, &HashMap::new(), &HashSet::new())
}

/// `CS_通話要約` の行がどれも「失敗」の電話 (Python の作りで 1 回目の失敗で入った行。読み直す)
pub fn failed_only(rows: &[Map<String, Value>]) -> HashSet<String> {
    let mut failed = HashSet::new();
    let mut other = HashSet::new();
    for r in rows {
        let id = r.get("call_id").and_then(Value::as_str).unwrap_or("");
        if id.is_empty() {
            continue;
        }
        if r.get("status").and_then(Value::as_str) == Some("failed") {
            failed.insert(id.to_string());
        } else {
            other.insert(id.to_string());
        }
    }
    failed.retain(|id| !other.contains(id));
    failed
}

/// 表に「失敗」の行がある電話は、少なくとも 1 回読めなかったものとして台帳の回数を数える
/// (台帳に回数が無い・0 なら 1 にする)。答えが使えなかった夜が 3 回になったら読み直さない
pub fn seed_failed(done: &mut HashMap<String, Map<String, Value>>, failed: &HashSet<String>) {
    for id in failed {
        let r = done.entry(id.clone()).or_insert_with(|| {
            let mut m = Map::new();
            m.insert("status".into(), json!("llm_failed"));
            m
        });
        let st = r
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if matches!(st.as_str(), "ok" | "too_short") {
            continue;
        }
        if py_int(r.get("attempts")) < 1 {
            r.insert("attempts".into(), json!(1));
            if !FAILED.contains(&st.as_str()) {
                r.insert("status".into(), json!("llm_failed"));
            }
        }
    }
}

/// 前の表の「失敗」の行のうち、この夜に新しい行ができた電話の分を外す (読めた要約・3 回目の失敗の行に差し替える)
pub fn drop_replaced_failed(
    old: Vec<Map<String, Value>>,
    new_rows: &[Map<String, Value>],
) -> Vec<Map<String, Value>> {
    let renewed: HashSet<&str> = new_rows
        .iter()
        .filter_map(|r| r.get("call_id").and_then(Value::as_str))
        .collect();
    old.into_iter()
        .filter(|r| {
            r.get("status").and_then(Value::as_str) != Some("failed")
                || !renewed.contains(r.get("call_id").and_then(Value::as_str).unwrap_or(""))
        })
        .collect()
}

/// 台帳の最後の行が数えない失敗 (`uncounted`。MiniMax 側の都合・時間切れなど) の電話は、その確かめた時刻
fn uncounted_at(prev: Option<&Map<String, Value>>) -> Option<String> {
    let p = prev?;
    (p.get("uncounted").and_then(Value::as_bool) == Some(true)).then(|| {
        p.get("checked_at")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    })
}

/// `select` と同じだが、前の夜に数えない失敗で終わった電話と、`behind` の電話 (表に前からある「失敗」の行だけの電話) は、
/// まだ試していない電話の後ろへ回す (前に試した時刻が古い順)。毎晩かならず時間切れになる電話があっても、
/// ほかの電話が進むようにする。`done` は台帳の電話ごとの最後の行 (`load_done`)
pub fn select_with(
    todo: Vec<Call>,
    summarized: &HashSet<String>,
    limit: usize,
    done: &HashMap<String, Map<String, Value>>,
    behind: &HashSet<String>,
) -> Vec<Call> {
    let mut first: Vec<Call> = Vec::new();
    let mut later: Vec<(String, Call)> = Vec::new();
    for c in todo
        .into_iter()
        .filter(|c| !summarized.contains(&c.call_id))
    {
        let prev = done.get(&c.call_id);
        let at = uncounted_at(prev).or_else(|| {
            behind.contains(&c.call_id).then(|| {
                prev.and_then(|p| p.get("checked_at"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            })
        });
        match at {
            Some(at) => later.push((at, c)),
            None => first.push(c),
        }
    }
    first.sort_by(|a, b| (&b.ts, &b.call_id).cmp(&(&a.ts, &a.call_id)));
    later.sort_by(|(x, a), (y, b)| (x, &b.ts, &b.call_id).cmp(&(y, &a.ts, &a.call_id)));
    first
        .into_iter()
        .chain(later.into_iter().map(|(_, c)| c))
        .take(limit)
        .collect()
}

/// Zoom の timeline を (話者, 発言) の並びと、話者の側の表にする (Python の `extract_call_shisaku.speakers`)
pub fn speakers(timeline: &[Value]) -> (Vec<(String, String)>, Vec<(String, &'static str)>) {
    let numeric = regex::Regex::new(r"^[0-9+\-()\s]{6,}$").expect("re");
    let mut utt = Vec::new();
    let mut smap: Vec<(String, &'static str)> = Vec::new();
    for u in timeline {
        let users = u
            .get("users")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let first = users.first();
        let name = first
            .and_then(|x| x.get("username"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let text = [u.get("text"), u.get("raw_text")]
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .find(|s| !s.is_empty())
            .unwrap_or("")
            .trim()
            .to_string();
        if !name.is_empty() {
            let zid = first
                .and_then(|x| x.get("zoom_userid"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let side = if zid == "Unknown Speaker" || numeric.is_match(&name) {
                "顧客"
            } else {
                "自社"
            };
            let k = super::mtg::minutes::normalize(&name);
            match smap.iter_mut().find(|(x, _)| *x == k) {
                Some(x) => x.1 = side,
                None => smap.push((k, side)),
            }
        }
        utt.push((name, text));
    }
    (utt, smap)
}

/// (発話の並び, 番号付きの本文, 文字数) (Python の `speakers_and_lines`)
pub fn speakers_and_lines(timeline: &[Value]) -> (Vec<(String, String)>, String, usize) {
    let (utt, smap) = speakers(timeline);
    let lines: Vec<String> = utt
        .iter()
        .enumerate()
        .map(|(i, (name, text))| {
            if name.is_empty() {
                format!("[{}] {text}", i + 1)
            } else {
                let k = super::mtg::minutes::normalize(name);
                let side = smap
                    .iter()
                    .find(|(x, _)| *x == k)
                    .map(|(_, s)| *s)
                    .unwrap_or("不明");
                format!("[{}] <{side}> {name}: {text}", i + 1)
            }
        })
        .collect();
    let chars = utt.iter().map(|(_, t)| t.chars().count()).sum();
    (utt, lines.join("\n"), chars)
}

/// Python の `round(x, 1)` を `str()` にしたもの
fn round1(x: f64) -> String {
    let r: f64 = format!("{x:.1}").parse().unwrap_or(x);
    py_float(r)
}

/// 指示の文 (Python の `build_prompt`)
pub fn build_prompt(call: &Call, numbered: &str) -> String {
    let start = parse_ts(&call.ts)
        .map(|t| t.with_timezone(&jst()).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| call.ts.clone());
    let direction = match call.direction.to_lowercase().as_str() {
        "outbound" => "発信（自社から）",
        "inbound" => "着信（顧客から）",
        _ => "不明",
    };
    PROMPT
        .replacen("{direction}", direction, 1)
        .replacen("{start_jst}", &start, 1)
        .replacen("{duration_min}", &round1(call.duration_sec() / 60.0), 1)
        .replacen("{transcript}", numbered, 1)
}

const BANNED: [&str; 13] = [
    "と思われ",
    "と推測",
    "推察",
    "おそらく",
    "と考えられ",
    "かもしれ",
    "印象",
    "ポジティブ",
    "ネガティブ",
    "好意的",
    "良好な",
    "様子がうかがえ",
    "感じられ",
];

/// 書き手の推測・評価の語 (発言の伝聞は除く。Python の `speculative_word`)
pub fn speculative_word(text: &str) -> String {
    let attributed = regex::Regex::new(
        r"^[^。]{0,12}?(?:」|と(?:言|述|答|話|伝|案内|説明|回答|返答|発言|指摘|相談|いう|いった|聞|の(?:こと|懸念|話|説明|回答|返答|意向|要望|連絡|指摘|相談|声|意見|案内|返事)))",
    )
    .expect("re");
    for w in BANNED {
        let mut start = 0;
        while let Some(i) = text[start..].find(w).map(|i| i + start) {
            let after = &text[i + w.len()..];
            if !attributed.is_match(after) {
                return w.to_string();
            }
            start = i + w.len();
        }
    }
    String::new()
}

/// 答えの検査 (Python の `validate`)。整えた値か、捨てた理由
pub fn validate(
    obj: &Map<String, Value>,
    source: Option<&str>,
) -> Result<Map<String, Value>, String> {
    let ws = regex::Regex::new(r"\s+").expect("re");
    let mut out = Map::new();
    for k in KEYS {
        let v = match obj.get(k) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(_) => return Err(format!("{k}が文字列でない")),
        };
        let mut v = ws.replace_all(&v, " ").trim().to_string();
        if [
            "なし",
            "無し",
            "特になし",
            "特に無し",
            "該当なし",
            "不明",
            "-",
            "ー",
        ]
        .contains(&v.as_str())
        {
            v = String::new();
        }
        out.insert(k.into(), json!(v));
    }
    let get = |k: &str| out.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let summary = get("summary");
    if summary.is_empty() {
        return Err("summaryが空".into());
    }
    if summary.chars().count() > MAX_SUMMARY {
        return Err(format!("summaryが{MAX_SUMMARY}字超"));
    }
    for k in ["next_action", "concern"] {
        if get(k).chars().count() > MAX_FIELD {
            return Err(format!("{k}が{MAX_FIELD}字超"));
        }
    }
    let japanese =
        |c: char| ('\u{3040}'..='\u{30ff}').contains(&c) || ('\u{4e00}'..='\u{9fff}').contains(&c);
    if !summary.chars().any(japanese) {
        return Err("summaryが日本語でない".into());
    }
    let joined = KEYS.iter().map(|k| get(k)).collect::<Vec<_>>().join(" ");
    if joined.contains("<think>") || joined.contains('{') {
        return Err("思考やJSONの断片が混ざった".into());
    }
    let w = speculative_word(&joined);
    if !w.is_empty() {
        return Err(format!("推測・評価の語({w})"));
    }
    if let Some(src) = source {
        for k in KEYS {
            if let Some(bad) = lang::find_foreign(&get(k), src) {
                return Err(format!("日本語以外の混入({k}: {bad})"));
            }
        }
    }
    Ok(out)
}

/// 文字起こしの取得の結果
pub enum Fetched {
    Timeline(Vec<Value>),
    /// 文字起こしが無い (404・400 code 12000・timeline が空)
    None,
    /// 管理者が文字起こしを無効にしていた時期の録音 (400 code 12001)
    Disabled,
    /// 一時的に取れなかった
    Failed(String),
}

/// Zoom Phone の文字起こしを 1 件取る (Python の `TranscriptSource._zoom_fetch`。やり直しは 4 回まで)
pub async fn fetch_timeline(zoom: &ZoomClient, rid: &str) -> Fetched {
    let mut last = String::new();
    for attempt in 0..4u32 {
        match zoom
            .get_v2(&format!("/phone/recording_transcript/download/{rid}"))
            .await
        {
            Ok((200, v)) => {
                let tl = v
                    .get("timeline")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                return if tl.is_empty() {
                    Fetched::None
                } else {
                    Fetched::Timeline(tl)
                };
            }
            Ok((404, _)) => return Fetched::None,
            Ok((400, v)) => match v.get("code").and_then(Value::as_i64) {
                Some(12000) => return Fetched::None,
                Some(12001) => return Fetched::Disabled,
                _ => return Fetched::Failed("HTTP 400".into()),
            },
            Ok((st, _)) => return Fetched::Failed(format!("HTTP {st}")),
            Err(ZoomError::Transient(e)) => last = e,
            Err(e) => return Fetched::Failed(format!("{e:?}")),
        }
        let wait = (2u64 * 2u64.pow(attempt)).min(60);
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
    Fetched::Failed(format!("やり直し4回で取れない（{last}）"))
}

fn now_jst() -> DateTime<FixedOffset> {
    Utc::now().with_timezone(&jst())
}

/// 1 本を処理して台帳の 1 行を返す (Python の `summarize_one`)。2 つ目は、この夜に読めた文字起こし
pub async fn summarize_one(
    call: &Call,
    prev: Option<&Map<String, Value>>,
    zoom: &ZoomClient,
    mm: &MiniMax,
) -> (Map<String, Value>, Option<Vec<Value>>) {
    let mut rec = Map::new();
    rec.insert("call_id".into(), json!(call.call_id));
    rec.insert("recording_id".into(), json!(call.recording_id));
    rec.insert("deal_ids".into(), json!(call.deal_ids));
    rec.insert("ts".into(), json!(call.ts));
    rec.insert("duration_sec".into(), call.duration.clone());
    rec.insert("direction".into(), json!(call.direction));
    rec.insert("model".into(), json!(mm.model));
    rec.insert("source".into(), json!(SOURCE));
    rec.insert(
        "checked_at".into(),
        json!(now_jst().format("%Y-%m-%dT%H:%M:%S%:z").to_string()),
    );
    let attempts = py_int(prev.and_then(|p| p.get("attempts")));
    rec.insert("attempts".into(), json!(attempts));
    let end = |mut rec: Map<String, Value>, kv: Vec<(&str, Value)>| {
        for (k, v) in kv {
            rec.insert(k.into(), v);
        }
        rec
    };
    if call.recording_id.is_empty() {
        return (
            end(
                rec,
                vec![
                    ("status", json!("no_recording")),
                    ("reason", json!("Zoomの録音に突合できていない")),
                ],
            ),
            None,
        );
    }
    let tl = match fetch_timeline(zoom, &call.recording_id).await {
        Fetched::Timeline(t) => t,
        Fetched::Disabled => {
            return (
                end(
                    rec,
                    vec![
                        ("status", json!("no_transcript")),
                        (
                            "reason",
                            json!(
                            "Zoomの文字起こしが管理者設定で無効だった時期の録音（400 code 12001）"
                        ),
                        ),
                    ],
                ),
                None,
            )
        }
        Fetched::Failed(e) => {
            let why: String =
                format!("Zoomから取れなかった（一時的・次回取り直す）: FetchError: {e}")
                    .chars()
                    .take(300)
                    .collect();
            return (
                end(
                    rec,
                    vec![
                        ("status", json!("fetch_failed")),
                        (
                            "fetch_attempts",
                            json!(py_int(prev.and_then(|p| p.get("fetch_attempts"))) + 1),
                        ),
                        ("reason", json!(why)),
                    ],
                ),
                None,
            );
        }
        Fetched::None => {
            return (
                end(
                    rec,
                    vec![
                        ("status", json!("no_transcript")),
                        (
                            "reason",
                            json!("Zoomに文字起こしが無い（404・400 code 12000 か timeline が空）"),
                        ),
                    ],
                ),
                None,
            )
        }
    };
    summarize_timeline(call, prev, mm, rec, tl).await
}

/// 文字起こしを読めた電話を要約して台帳の 1 行を返す (`summarize_one` の後半。試験で Zoom を通さずに呼ぶため分けた)
pub(crate) async fn summarize_timeline(
    call: &Call,
    prev: Option<&Map<String, Value>>,
    mm: &MiniMax,
    mut rec: Map<String, Value>,
    tl: Vec<Value>,
) -> (Map<String, Value>, Option<Vec<Value>>) {
    let attempts = py_int(prev.and_then(|p| p.get("attempts")));
    let end = |mut rec: Map<String, Value>, kv: Vec<(&str, Value)>| {
        for (k, v) in kv {
            rec.insert(k.into(), v);
        }
        rec
    };
    let (utt, numbered, chars) = speakers_and_lines(&tl);
    rec.insert("n_utterances".into(), json!(utt.len()));
    rec.insert("chars".into(), json!(chars));
    if utt.len() < MIN_UTT || chars < MIN_CHARS {
        let why = format!(
            "発話{}・{}字（下限 {MIN_UTT}発話・{MIN_CHARS}字）",
            utt.len(),
            chars
        );
        return (
            end(
                rec,
                vec![("status", json!("too_short")), ("reason", json!(why))],
            ),
            Some(tl),
        );
    }
    let mut prompt = build_prompt(call, &numbered);
    if prev.and_then(|p| p.get("status")).and_then(Value::as_str) == Some("invalid_output") {
        let reason = prev
            .and_then(|p| p.get("reason"))
            .and_then(Value::as_str)
            .unwrap_or("");
        prompt.push_str(&format!(
            "\n\n【やり直し】前回の出力は「{reason}」のため使えなかった。summary は150字以内に縮めること。書き手の推測・印象は書かず、相手の言葉なら「〜と述べた」の形で伝えること。"
        ));
    }
    let t0 = Instant::now();
    rec.insert("attempts".into(), json!(attempts + 1));
    let source = numbered.to_lowercase();
    let mut note = String::new();
    let mut obj: Option<Map<String, Value>> = None;
    // 答えは返ったのに使えなかった (切れた・形が合わない) か。MiniMax 側の都合なら false
    let mut answered = false;
    for k in 0..=LANG_RETRIES {
        let p = format!("{prompt}{note}");
        let r = mm
            .call_checked_full_reply(&p, INSTRUCTION, &KEYS, TIMEOUT, TEMPERATURE)
            .await;
        answered = r.answered;
        obj = r.obj;
        let Some(o) = &obj else { break };
        let Some((_, bad)) = lang::scan_obj(&Value::Object(o.clone()), &source) else {
            break;
        };
        rec.insert("lang_retries".into(), json!(k + 1));
        note = lang::retry_note(&bad);
    }
    let usage = obj
        .as_ref()
        .and_then(|o| o.get("_usage"))
        .cloned()
        .unwrap_or(json!({}));
    let tok = |k: &str| usage.get(k).and_then(Value::as_u64).unwrap_or(0);
    rec.insert(
        "elapsed_sec".into(),
        json!((t0.elapsed().as_secs_f64() * 10.0).round() / 10.0),
    );
    rec.insert("tokens_in".into(), json!(tok("prompt_tokens")));
    rec.insert("tokens_out".into(), json!(tok("completion_tokens")));
    rec.insert("prompt_chars".into(), json!(prompt.chars().count()));
    let Some(mut obj) = obj else {
        if !answered {
            // MiniMax 側の都合 (401・402・403・429・通信の失敗・枠の停止・回数の上限) で読めなかった。
            // 議事と同じく回数に数えず (`attempts` を戻す)、表の「失敗」の行にも出さない (次の夜に読み直す)
            return (
                end(
                    rec,
                    vec![
                        ("attempts", json!(attempts)),
                        ("status", json!("llm_failed")),
                        ("uncounted", json!(true)),
                        (
                            "reason",
                            json!("LLM応答なし（MiniMax 側の都合のため数えない）"),
                        ),
                    ],
                ),
                Some(tl),
            );
        }
        return (
            end(
                rec,
                vec![
                    ("status", json!("llm_failed")),
                    ("reason", json!("LLM応答なし（再試行を使い切った）")),
                ],
            ),
            Some(tl),
        );
    };
    obj.remove("_usage");
    match validate(&obj, Some(&source)) {
        Err(why) => {
            let raw: String = py_dumps(&Value::Object(obj)).chars().take(600).collect();
            (
                end(
                    rec,
                    vec![
                        ("status", json!("invalid_output")),
                        ("reason", json!(why)),
                        ("raw", json!(raw)),
                    ],
                ),
                Some(tl),
            )
        }
        Ok(mut clean) => {
            let mut rec = rec;
            if verify_enabled() {
                let (checked, note) = verify(mm, call, &clean, &numbered).await;
                rec.insert("verify".into(), json!(note));
                if let Some(c) = checked {
                    clean = c;
                }
            }
            let mut kv = vec![
                ("status", json!("ok")),
                (
                    "generated_at",
                    json!(now_jst().format("%Y-%m-%d %H:%M:%S").to_string()),
                ),
            ];
            for k in KEYS {
                kv.push((k, clean.get(k).cloned().unwrap_or(json!(""))));
            }
            (end(rec, kv), Some(tl))
        }
    }
}

/// 1 晩の設定
#[derive(Clone, Copy)]
pub struct Config {
    pub limit: usize,
    pub workers: usize,
    /// この時刻を過ぎたら新しい電話を始めない
    pub stop_at: Option<Instant>,
    /// この時刻を過ぎたら、要約している途中の電話も待たずに終える (その電話は次の夜に読む。議事と同じ)
    pub hard_stop: Option<Instant>,
}

#[derive(Default)]
pub struct Outcome {
    /// 台帳に足す行 (終わった順)
    pub rows: Vec<Map<String, Value>>,
    /// この夜に読めた文字起こし (録音 ID → timeline。要約を作れなかった電話の行に添える)
    pub transcripts: HashMap<String, Vec<Value>>,
    /// まだ始めていない電話を飛ばした理由と数 (打ち切ったときは途中の電話も入れる)
    pub skipped: Option<(String, usize)>,
    /// 打ち切りの時刻で、要約している途中の電話を待たずに終えたか
    pub cut_off: bool,
}

/// 選んだ電話を要約する (並列は `workers` 本)
pub async fn run(
    zoom: &ZoomClient,
    mm: &MiniMax,
    todo: Vec<Call>,
    done: &HashMap<String, Map<String, Value>>,
    cfg: &Config,
) -> Outcome {
    run_with(
        todo,
        cfg,
        || mm.stop_reason(),
        |c: Call| async move { summarize_one(&c, done.get(&c.call_id), zoom, mm).await },
    )
    .await
}

/// `run` の中身。新しい電話を始めてよいかの確かめ (`gate`。MiniMax の枠) と 1 本の要約の仕方を差し替えられる
/// (試験で遅い返事・たまった夜を作るため)
pub(crate) async fn run_with<G, GF, F, Fut>(
    todo: Vec<Call>,
    cfg: &Config,
    gate: G,
    one: F,
) -> Outcome
where
    G: Fn() -> GF,
    GF: std::future::Future<Output = Option<String>>,
    F: Fn(Call) -> Fut,
    Fut: std::future::Future<Output = (Map<String, Value>, Option<Vec<Value>>)>,
{
    let gate = &gate;
    let skipped = AtomicUsize::new(0);
    let why: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
    let mut out = Outcome::default();
    let todo: Vec<Call> = todo.into_iter().take(cfg.limit).collect();
    let total = todo.len();
    let one = &one;
    let mut stream = futures::stream::iter(todo)
        .map(|c| {
            let skipped = &skipped;
            let why = &why;
            async move {
                let stop = if cfg.stop_at.is_some_and(|t| Instant::now() >= t) {
                    Some("夜の更新の残り時間".to_string())
                } else {
                    gate().await
                };
                if let Some(w) = stop {
                    skipped.fetch_add(1, Ordering::Relaxed);
                    why.lock().expect("why").get_or_insert(w);
                    return None;
                }
                let rid = c.recording_id.clone();
                let (r, tl) = one(c).await;
                Some((rid, r, tl))
            }
        })
        .buffer_unordered(cfg.workers.max(1));
    loop {
        let r = match cfg.hard_stop {
            Some(t) => tokio::select! {
                r = stream.next() => r,
                _ = tokio::time::sleep_until(tokio::time::Instant::from_std(t)) => {
                    out.cut_off = true;
                    why.lock()
                        .expect("why")
                        .get_or_insert_with(|| "夜の更新の残り時間".into());
                    break;
                }
            },
            None => stream.next().await,
        };
        let Some(r) = r else { break };
        if let Some((rid, row, tl)) = r {
            out.rows.push(row);
            if let Some(tl) = tl {
                out.transcripts.insert(rid, tl);
            }
        }
    }
    drop(stream);
    // 打ち切ったときは、始めなかった電話と途中の電話を合わせて数える
    if out.cut_off {
        skipped.store(total.saturating_sub(out.rows.len()), Ordering::Relaxed);
    }
    let n = skipped.load(Ordering::Relaxed);
    if n > 0 {
        out.skipped = Some((why.lock().expect("why").clone().unwrap_or_default(), n));
    }
    out
}

/// 文字起こしを「話者: 本文」の行にする (Python の `build_sheets.transcript_text`)
pub fn transcript_text(tl: &[Value]) -> Option<String> {
    let mut lines = Vec::new();
    for t in tl {
        let text = t.get("text").map(|v| match v {
            Value::String(s) => s.trim().to_string(),
            Value::Null => String::new(),
            x => super::pyfmt::py_flat(x).trim().to_string(),
        });
        let text = text.unwrap_or_default();
        if text.is_empty() {
            continue;
        }
        let who = t
            .get("users")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|u| u.get("username"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("話者不明");
        lines.push(format!("{who}: {text}"));
    }
    let mut body = lines.join("\n");
    if body.is_empty() {
        return None;
    }
    if body.chars().count() > TRANSCRIPT_MAX {
        body = body.chars().take(TRANSCRIPT_MAX).collect::<String>()
            + "\n（長いため、ここから先は省略しています）";
    }
    Some(body)
}

/// 台帳から `CS_通話要約` の行を作る (Python の `build_sheets.call_summary_rows`)。
/// 取引と時刻・長さは、その夜の電話 (`calls`) から引く。要約を作れなかった電話は、この夜に読めた文字起こしがあるときだけ
pub fn sheet_rows(
    ledger: &str,
    calls: &[(String, Map<String, Value>)],
    transcripts: &HashMap<String, Vec<Value>>,
) -> Vec<Map<String, Value>> {
    let mut order: Vec<String> = Vec::new();
    let mut last: HashMap<String, Map<String, Value>> = HashMap::new();
    for line in ledger.lines() {
        let Ok(Value::Object(r)) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let cid = match r.get("call_id") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => continue,
        };
        if !last.contains_key(&cid) {
            order.push(cid.clone());
        }
        last.insert(cid, r);
    }
    let mut at: HashMap<String, Vec<(String, &Map<String, Value>)>> = HashMap::new();
    for (did, c) in calls {
        let cid = c
            .get("call_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        at.entry(cid).or_default().push((did.clone(), c));
    }
    let empty = Map::new();
    let mut rows = Vec::new();
    for cid in &order {
        let r = &last[cid];
        let st = r.get("status").and_then(Value::as_str).unwrap_or("");
        let failed = FAILED.contains(&st);
        if st != "ok" && !failed {
            continue;
        }
        // 「失敗」の行は、答えが使えなかった夜が `MAX_ATTEMPTS` 回 (要約をあきらめた) になってから出す。
        // 表にある電話は次の夜に選ばれないので、1 回目で出すと 1 回で終わってしまう (議事の 3 回の夜とそろえる)。
        // MiniMax 側の都合で読めなかった電話 (`uncounted`) も出さない
        if failed
            && (r.get("uncounted").and_then(Value::as_bool) == Some(true)
                || py_int(r.get("attempts")) < MAX_ATTEMPTS)
        {
            continue;
        }
        let transcript = if failed {
            r.get("recording_id")
                .and_then(Value::as_str)
                .and_then(|rid| transcripts.get(rid))
                .and_then(|tl| transcript_text(tl))
        } else {
            None
        };
        if failed && transcript.is_none() {
            continue;
        }
        let links: Vec<(String, &Map<String, Value>)> = match at.get(cid) {
            Some(v) => v.clone(),
            None => r
                .get("deal_ids")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|d| (super::pyfmt::py_flat(d), &empty))
                .collect(),
        };
        for (did, c) in links {
            let pick = |k: &str| r.get(k).cloned().unwrap_or(Value::Null);
            let ts = c
                .get("ts")
                .filter(|v| !matches!(v, Value::Null) && v.as_str() != Some(""))
                .cloned()
                .unwrap_or_else(|| pick("ts"));
            let dur = c
                .get("duration_sec")
                .cloned()
                .unwrap_or_else(|| pick("duration_sec"));
            let mut m = Map::new();
            m.insert("call_id".into(), json!(cid));
            m.insert("deal_id".into(), json!(did));
            m.insert("ts".into(), ts);
            m.insert("duration_sec".into(), dur);
            for k in [
                "summary",
                "next_action",
                "concern",
                "n_utterances",
                "model",
                "generated_at",
                "source",
            ] {
                m.insert(k.into(), pick(k));
            }
            m.insert("status".into(), json!(if failed { "failed" } else { "ok" }));
            m.insert(
                "transcript".into(),
                transcript.clone().map(Value::String).unwrap_or(Value::Null),
            );
            rows.push(m);
        }
    }
    let flat =
        |m: &Map<String, Value>, k: &str| super::pyfmt::py_flat(m.get(k).unwrap_or(&Value::Null));
    rows.sort_by(|a, b| {
        (flat(a, "deal_id"), flat(a, "ts")).cmp(&(flat(b, "deal_id"), flat(b, "ts")))
    });
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(ts: &str, dur: f64, rid: &str) -> Call {
        Call {
            call_id: "c1".into(),
            ts: ts.into(),
            duration: json!(dur),
            recording_id: rid.into(),
            direction: "outbound".into(),
            deal_ids: vec!["d1".into()],
        }
    }

    /// 失敗の数え方は議事と同じ: 答えが返って使えなかった電話だけ `attempts` に足し、表の「失敗」の行に出す
    #[tokio::test]
    async fn minimax側の都合で読めなかった電話は数えず表にも出さない() {
        use crate::consulting_sync::ai::fake;
        let tl: Vec<Value> = (0..6)
            .map(|i| {
                let who = if i % 2 == 0 { "山田" } else { "0312345678" };
                json!({"users": [{"username": who, "zoom_userid": format!("u{i}")}],
                       "text": "採用の進み具合について、今月の応募と面接の数を確かめました"})
            })
            .collect();
        let c = call("2026-12-24T10:00:00+09:00", 120.0, "r1");
        let prev: Map<String, Value> =
            serde_json::from_value(json!({"status": "llm_failed", "attempts": 1})).unwrap();
        let mut transcripts = HashMap::new();
        transcripts.insert("r1".to_string(), tl.clone());
        // summarize_one が文字起こしの前に入れる欄
        let base: Map<String, Value> = serde_json::from_value(
            json!({"call_id": c.call_id, "recording_id": "r1", "deal_ids": ["d1"]}),
        )
        .unwrap();
        // (返し方, 数えるか)
        type Steps = Vec<(u16, &'static str, &'static str)>;
        let cases: Vec<(Steps, bool)> = vec![
            (vec![(401, "", "")], false),
            (vec![(402, "", "")], false),
            (vec![(403, "", "")], false),
            (vec![(429, "", "")], false),
            (vec![(200, "答えです", "stop")], true),
            (vec![(200, "{\"summary\": ", "length")], true),
        ];
        for (steps, counted) in cases {
            let label = format!("{steps:?}");
            let (_, url) = fake::scripted(steps, 90).await;
            let mm = MiniMax::for_test(&url);
            let (rec, got) =
                summarize_timeline(&c, Some(&prev), &mm, base.clone(), tl.clone()).await;
            assert_eq!(rec["status"], "llm_failed", "{label}");
            assert!(got.is_some());
            let ledger = Value::Object(rec.clone()).to_string();
            let rows = sheet_rows(&ledger, &[], &transcripts);
            if counted {
                assert_eq!(rec["attempts"], 2, "{label}: 数える");
                assert!(rec.get("uncounted").is_none());
                // 2 回目なので、まだ表に「失敗」の行を出さず、次の夜に読み直す
                assert!(rows.is_empty(), "{label}: 2 回目は表に出さない");
                assert!(
                    needs_work(&c, Some(&rec)),
                    "{label}: 2 回目は次の夜に読み直す"
                );
            } else {
                assert_eq!(rec["attempts"], 1, "{label}: 数えない");
                assert_eq!(rec["uncounted"], true);
                assert!(rows.is_empty(), "{label}: 表に出さない");
                assert!(needs_work(&c, Some(&rec)), "{label}: 次の夜に読み直す");
            }
        }
        // 答えが使えなかった夜が 3 回目: あきらめて、表に「失敗」の行を出す
        let prev2: Map<String, Value> =
            serde_json::from_value(json!({"status": "llm_failed", "attempts": 2})).unwrap();
        let (_, url) = fake::scripted(vec![(200, "答えです", "stop")], 90).await;
        let mm = MiniMax::for_test(&url);
        let (rec, _) = summarize_timeline(&c, Some(&prev2), &mm, base.clone(), tl.clone()).await;
        assert_eq!(rec["attempts"], 3);
        assert!(!needs_work(&c, Some(&rec)), "3 回の夜で要約しない");
        let rows = sheet_rows(&Value::Object(rec).to_string(), &[], &transcripts);
        assert_eq!(rows.len(), 1, "3 回目で表に「失敗」の行を出す");
        assert_eq!(rows[0]["status"], "failed");
        // 枠の残りが下限を切っていた: 送らずに終わる。数えない
        let (n, url) = fake::scripted(vec![(200, "{}", "stop")], 10).await;
        let mm = MiniMax::for_test(&url);
        let (rec, _) = summarize_timeline(&c, Some(&prev), &mm, base.clone(), tl.clone()).await;
        assert_eq!(
            (rec["attempts"].clone(), rec["uncounted"].clone()),
            (json!(1), json!(true))
        );
        assert_eq!(n.load(Ordering::SeqCst), 0);
    }

    /// 数えない失敗 (時間切れなど) で終わった電話は、まだ試していない電話の後ろへ回す
    #[test]
    fn 数えない失敗の電話は後ろへ回す() {
        let mk = |id: &str, ts: &str| {
            let mut c = call(ts, 120.0, &format!("r{id}"));
            c.call_id = id.to_string();
            c
        };
        let todo = vec![
            mk("new", "2026-12-24T10:00:00+09:00"),
            mk("slow1", "2026-12-23T10:00:00+09:00"),
            mk("slow2", "2026-12-22T10:00:00+09:00"),
            mk("old", "2026-12-01T10:00:00+09:00"),
            mk("bad", "2026-12-20T10:00:00+09:00"),
        ];
        let rec = |v: Value| -> Map<String, Value> { serde_json::from_value(v).unwrap() };
        let mut done = HashMap::new();
        done.insert(
            "slow1".to_string(),
            rec(
                json!({"status": "llm_failed", "uncounted": true, "attempts": 0,
                       "checked_at": "2026-12-24T03:00:00+09:00"}),
            ),
        );
        done.insert(
            "slow2".to_string(),
            rec(
                json!({"status": "llm_failed", "uncounted": true, "attempts": 0,
                       "checked_at": "2026-12-23T03:00:00+09:00"}),
            ),
        );
        // 答えが使えなかった (数えた) 電話は、今までどおり新しい順の中に並ぶ
        done.insert(
            "bad".to_string(),
            rec(json!({"status": "llm_failed", "attempts": 1, "checked_at": "2026-12-24T03:00:00+09:00"})),
        );
        let ids = |v: Vec<Call>| v.into_iter().map(|c| c.call_id).collect::<Vec<_>>();
        assert_eq!(
            ids(select_with(
                todo.clone(),
                &HashSet::new(),
                10,
                &done,
                &HashSet::new()
            )),
            ["new", "bad", "old", "slow2", "slow1"],
            "数えない電話は後ろ (前に試した時刻が古い順)"
        );
        // 枠が足りなければ、数えない電話から外れる (たまった分が進む)
        assert_eq!(
            ids(select_with(
                todo.clone(),
                &HashSet::new(),
                3,
                &done,
                &HashSet::new()
            )),
            ["new", "bad", "old"]
        );
        // 台帳を渡さなければ今までの並び
        assert_eq!(
            ids(select(todo, &HashSet::new(), 10)),
            ["new", "slow1", "slow2", "bad", "old"]
        );
    }

    /// 表に前からある「失敗」の行の電話は 1 回読めなかったものとして、まだ試していない電話の後ろで読み直し、
    /// 読めたら行を差し替える。答えが使えなかった夜が 3 回になったら読み直さない
    #[test]
    fn 表に前からある失敗の行の電話は後ろで読み直す() {
        let m = |v: Value| -> Map<String, Value> { serde_json::from_value(v).unwrap() };
        let base = vec![
            m(json!({"call_id": "f1", "deal_id": "d1", "status": "failed"})),
            m(json!({"call_id": "f1", "deal_id": "d2", "status": "failed"})),
            m(json!({"call_id": "f2", "deal_id": "d1", "status": "failed"})),
            m(json!({"call_id": "ok1", "deal_id": "d1", "status": "ok"})),
            // 同じ電話に読めた行もあれば読み直さない
            m(json!({"call_id": "mix", "deal_id": "d1", "status": "failed"})),
            m(json!({"call_id": "mix", "deal_id": "d2", "status": "ok"})),
        ];
        let failed = failed_only(&base);
        assert_eq!(
            failed,
            ["f1", "f2"]
                .iter()
                .map(|s| s.to_string())
                .collect::<HashSet<_>>()
        );
        // 台帳: f1 は 1 回の失敗 (Python の作り)、f2 は台帳に無い
        let mut done = HashMap::new();
        done.insert(
            "f1".to_string(),
            m(json!({"status": "llm_failed", "attempts": 1, "checked_at": "2026-12-20T03:00:00+09:00"})),
        );
        seed_failed(&mut done, &failed);
        assert_eq!(done["f2"]["attempts"], 1, "台帳に無くても 1 回と数える");
        assert_eq!(done["f1"]["attempts"], 1);
        let mk = |id: &str, ts: &str| {
            let mut c = call(ts, 120.0, &format!("r{id}"));
            c.call_id = id.to_string();
            c
        };
        let todo: Vec<Call> = vec![
            mk("f1", "2026-12-24T10:00:00+09:00"),
            mk("f2", "2026-12-23T10:00:00+09:00"),
            mk("new", "2026-12-01T10:00:00+09:00"),
        ]
        .into_iter()
        .filter(|c| needs_work(c, done.get(&c.call_id)))
        .collect();
        assert_eq!(todo.len(), 3, "失敗の行の電話も読み直す対象");
        let have: HashSet<String> = ["ok1", "mix"].iter().map(|s| s.to_string()).collect();
        let ids: Vec<String> = select_with(todo, &have, 10, &done, &failed)
            .into_iter()
            .map(|c| c.call_id)
            .collect();
        assert_eq!(ids, ["new", "f2", "f1"], "まだ試していない電話の後ろ");
        // f1 が読めた: 前の「失敗」の行 2 つを、読めた行に差し替える (ほかの電話の行は残す)
        let new_rows = vec![m(json!({"call_id": "f1", "deal_id": "d1", "status": "ok"}))];
        let kept = drop_replaced_failed(base, &new_rows);
        assert!(kept.iter().all(|r| r["call_id"] != "f1"));
        assert_eq!(kept.len(), 4);
        // 答えが使えなかった夜を足して 3 回になったら、読み直さない
        let c = mk("f2", "2026-12-23T10:00:00+09:00");
        assert!(needs_work(
            &c,
            Some(&m(json!({"status": "llm_failed", "attempts": 2})))
        ));
        assert!(!needs_work(
            &c,
            Some(&m(json!({"status": "llm_failed", "attempts": 3})))
        ));
    }

    /// 毎晩かならず時間切れになる電話 (数えない) が 1 晩に読める本数より多くても、たまった分は毎晩進む
    #[test]
    fn 毎晩時間切れになる電話が多くてもたまった分が進む() {
        let cap = 40;
        for bad_n in [0usize, 8, 16, 40, 120] {
            // たまった 1,700 本。新しい方の bad_n 本は毎晩かならず時間切れ (数えない)
            let mut todo: Vec<Call> = (0..1700)
                .map(|i| {
                    let mut c = call(
                        &format!("2026-11-{:02}T{:02}:00:00+09:00", 28 - (i % 28), i % 24),
                        120.0,
                        &format!("r{i}"),
                    );
                    c.call_id = format!("c{i:04}");
                    c
                })
                .collect();
            todo.sort_by(|a, b| (&b.ts, &b.call_id).cmp(&(&a.ts, &a.call_id)));
            let bad: HashSet<String> = todo.iter().take(bad_n).map(|c| c.call_id.clone()).collect();
            let mut done: HashMap<String, Map<String, Value>> = HashMap::new();
            let mut left_before = todo.len() - bad_n;
            for night in 0..60 {
                // 時間切れの電話を一度ずつ試し終えたか (それまでは、まだ試していない電話として前に並ぶ)
                let all_known = bad.iter().all(|b| done.contains_key(b));
                let sel = select_with(todo.clone(), &HashSet::new(), cap, &done, &HashSet::new());
                let mut ok = HashSet::new();
                for c in sel {
                    if bad.contains(&c.call_id) {
                        let r: Map<String, Value> = serde_json::from_value(json!({
                            "status": "llm_failed", "uncounted": true, "attempts": 0,
                            "checked_at": format!("2026-12-{:02}T03:00:00+09:00", 1 + night)
                        }))
                        .unwrap();
                        done.insert(c.call_id.clone(), r);
                    } else {
                        ok.insert(c.call_id);
                    }
                }
                todo.retain(|c| !ok.contains(&c.call_id));
                let left = todo.len() - bad_n;
                if left_before > 0 && all_known {
                    // 時間切れの電話を一度ずつ試し終えたあとは、何本あっても毎晩必ず減る
                    assert!(left < left_before, "{bad_n} 本: {night} 晩目");
                }
                left_before = left;
                if left == 0 {
                    break;
                }
            }
            assert_eq!(left_before, 0, "{bad_n} 本: 60 晩で読める電話を読み終える");
        }
    }

    #[tokio::test]
    async fn 遅い夜は打ち切りの時刻で途中の電話を待たずに終える() {
        use crate::consulting_sync::ai::fake;
        let (_f, url) =
            fake::start(Box::new(|_: &Value| (Duration::ZERO, "{}".into(), "stop"))).await;
        let mm = MiniMax::for_test(&url);
        let todo: Vec<Call> = (0..6)
            .map(|i| {
                let mut c = call("2026-12-24T10:00:00+09:00", 120.0, &format!("r{i}"));
                c.call_id = format!("c{i}");
                c
            })
            .collect();
        let started = Instant::now();
        let cfg = Config {
            limit: 10,
            workers: 2,
            stop_at: Some(started + Duration::from_millis(300)),
            hard_stop: Some(started + Duration::from_millis(1200)),
        };
        // 1 本目だけ早く、ほかは 1 分かかる
        let out = run_with(
            todo,
            &cfg,
            || mm.stop_reason(),
            |c: Call| async move {
                let wait = if c.call_id == "c0" { 0 } else { 60 };
                tokio::time::sleep(Duration::from_secs(wait)).await;
                let mut m = Map::new();
                m.insert("call_id".into(), json!(c.call_id));
                (m, None)
            },
        )
        .await;
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        assert!(out.cut_off);
        assert_eq!(out.rows.len(), 1);
        // 途中の電話と始めなかった電話は台帳に書かず、次の夜に読む
        assert_eq!(out.skipped, Some(("夜の更新の残り時間".to_string(), 5)));
    }

    #[test]
    fn 二段目の指示の文はpythonと同じ() {
        use sha2::Digest;
        let clean: Map<String, Value> = serde_json::from_str(
            r#"{"summary": "要約 {transcript} です\"", "next_action": "", "concern": "気がかり"}"#,
        )
        .unwrap();
        let numbered = "[1] 自社: こんにちは {draft}\n[2] 顧客: はい";
        let mut a = call("2026-12-01T01:02:03Z", 125.0, "r");
        let mut b = call("2026-11-30T23:59:00Z", 61.5, "r");
        b.direction = "INBOUND".into();
        // 期待値は Python (`summarize_calls.verify` の prompt) で作った文の SHA-256
        for (c, want) in [
            (
                &mut a,
                "302dfbf94e28ec8a952758b597b0a7ff9c232a15484f3f3e4230a8698c71d7e2",
            ),
            (
                &mut b,
                "5000c4159d33a7d47ae6977b1f4be10458db40160991dd8c55adf61badf5fd52",
            ),
        ] {
            let p = verify_prompt(c, &clean, numbered);
            assert_eq!(format!("{:x}", sha2::Sha256::digest(p.as_bytes())), want);
        }
    }

    #[test]
    fn 二段目は設定かaiの夜で動く() {
        assert!(verify_on(Some("1"), false));
        assert!(!verify_on(Some("0"), true));
        assert!(verify_on(None, true));
        assert!(!verify_on(None, false));
        assert!(verify_on(Some(" "), true));
    }

    #[test]
    fn 済み未済の決まりはpythonと同じ() {
        let c = call("2026-12-01T01:00:00Z", 120.0, "r");
        let st = |v: Value| v.as_object().unwrap().clone();
        assert!(needs_work(&c, None));
        assert!(!needs_work(&c, Some(&st(json!({"status": "ok"})))));
        assert!(!needs_work(&c, Some(&st(json!({"status": "too_short"})))));
        assert!(needs_work(&c, Some(&st(json!({"status": "no_recording"})))));
        assert!(needs_work(
            &c,
            Some(&st(json!({"status": "fetch_failed", "fetch_attempts": 4})))
        ));
        assert!(!needs_work(
            &c,
            Some(&st(json!({"status": "fetch_failed", "fetch_attempts": 5})))
        ));
        // 通話から 3 日以内に確かめた no_transcript だけ取り直す
        assert!(needs_work(
            &c,
            Some(&st(
                json!({"status": "no_transcript", "checked_at": "2026-12-03T09:00:00+09:00"})
            ))
        ));
        assert!(!needs_work(
            &c,
            Some(&st(
                json!({"status": "no_transcript", "checked_at": "2026-12-04T10:00:01+09:00"})
            ))
        ));
        assert!(needs_work(
            &c,
            Some(&st(json!({"status": "llm_failed", "attempts": 2})))
        ));
        assert!(!needs_work(
            &c,
            Some(&st(json!({"status": "invalid_output", "attempts": 3})))
        ));
    }

    #[test]
    fn 推測の語は捨て_発言の伝聞は残す() {
        assert_eq!(speculative_word("前向きな印象だった"), "印象");
        assert_eq!(speculative_word("戻るかもしれないと案内があった"), "");
        assert_eq!(speculative_word("効果が得られないかもしれないとの懸念"), "");
        assert_eq!(speculative_word("顧客との面談"), "");
    }

    #[test]
    fn 検査は整えてから見る() {
        let o = |v: Value| v.as_object().unwrap().clone();
        let ok = validate(
            &o(json!({"summary": " 求人の  掲載を相談した ", "next_action": "なし"})),
            None,
        )
        .unwrap();
        assert_eq!(ok["summary"], "求人の 掲載を相談した");
        assert_eq!(ok["next_action"], "");
        assert_eq!(ok["concern"], "");
        assert_eq!(
            validate(&o(json!({"summary": ""})), None).unwrap_err(),
            "summaryが空"
        );
        assert_eq!(
            validate(&o(json!({"summary": "ok"})), None).unwrap_err(),
            "summaryが日本語でない"
        );
        assert_eq!(
            validate(&o(json!({"summary": 1})), None).unwrap_err(),
            "summaryが文字列でない"
        );
        assert!(
            validate(&o(json!({"summary": "相談した ffield"})), Some(""))
                .unwrap_err()
                .starts_with("日本語以外の混入")
        );
    }

    #[test]
    fn 話者の側と番号付きの本文() {
        let tl = vec![
            json!({"users": [{"username": "山田", "zoom_userid": "abc"}], "text": "お世話になります"}),
            json!({"users": [{"username": "0312345678", "zoom_userid": "x"}], "text": "はい"}),
            json!({"users": [], "text": "（不明）"}),
        ];
        let (utt, numbered, chars) = speakers_and_lines(&tl);
        assert_eq!(utt.len(), 3);
        assert_eq!(
            numbered,
            "[1] <自社> 山田: お世話になります\n[2] <顧客> 0312345678: はい\n[3] （不明）"
        );
        assert_eq!(chars, 8 + 2 + 4);
    }

    #[test]
    fn 指示の文の値() {
        let c = call("2026-12-01T01:02:03Z", 125.0, "r");
        let p = build_prompt(&c, "[1] x");
        assert!(p.contains(
            "- 向き: 発信（自社から）\n- 日時(JST): 2026-12-01 10:02\n- 通話時間: 2.1分"
        ));
        assert!(p.ends_with("## 文字起こし\n[1] x\n"));
        assert_eq!(round1(60.0 / 60.0), "1.0");
    }

    #[test]
    fn シートに無い電話を新しい順に選ぶ() {
        let mk = |id: &str, ts: &str| Call {
            call_id: id.into(),
            ..call(ts, 100.0, "r")
        };
        let todo = vec![
            mk("a", "2026-12-01T00:00:00Z"),
            mk("b", "2026-12-02T00:00:00Z"),
            mk("c", "2026-12-02T00:00:00Z"),
        ];
        let have: HashSet<String> = ["b".to_string()].into();
        let got: Vec<String> = select(todo, &have, 5)
            .into_iter()
            .map(|c| c.call_id)
            .collect();
        assert_eq!(got, vec!["c", "a"]);
    }
}
