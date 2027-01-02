//! C6: MTG の内容を MiniMax で読む段 (非公開リポジトリの `fill_from_sheet.llm(kind='mtg')` →
//! `extract_consulting.py --active-only`)。項目・プロンプトは `consulting_fields.py` と同じ
//! (`minutes_prompt.txt`・`minutes_schema.txt` は Python が作った文をそのまま置いたもの)。
//!
//! - 対象: 稼働中の本体取引 (オプション除外) と同じ拠点の取引に結び付いた録画のうち、その取引の契約期間内に
//!   開いたもの (`active_contract_uuids`)。前の夜までに読み終えた録画は読まない。古い順
//!   (`CONSULTING_MTG_NEWEST_FIRST=1` なら新しい順)。
//! - `CONSULTING_MTG_STRICT=1` のときだけ、M4 を使う前の直しを入れる (`strict.rs`)。既定では入れない。
//! - 議事だけモデルを替えられる (`model_plan`。既定は通話・メールと同じ M3):
//!   - `CONSULTING_MTG_MODEL`: 議事を読むモデル。
//!   - `CONSULTING_MTG_CUT_MODEL`: 答えが上限で切れて読めなかった議事だけ、このモデルで 1 回読み直す (既定は使わない)。
//!   - M3 以外のモデルは、答えを少しずつ受け取り (`CONSULTING_MTG_STREAM=0` で止める)、考える量は
//!     `CONSULTING_MTG_REASONING_EFFORT` (既定 low)。採用の進捗の数の決まりと検査を足す (`hiring.rs`)。
//! - 文字起こしは読む直前に Zoom から取る (500 字以下・無いものは読まない)。
//! - 引用は発話の番号で受け取り、こちらで原文を引き当てる (`resolve`)。使えない出力は捨てる (`broken_reason`)。
//! - 読めなかった録画は失敗として返す (前の値は変えない。次の夜にまた対象になる)。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use futures::StreamExt;
use serde_json::{json, Map, Value};
use unicode_normalization::UnicodeNormalization;

use super::{hiring, ledger};
use crate::consulting_sync::ai::{CallOpts, MiniMax, Reply, DEFAULT_MODEL};
use crate::consulting_sync::calls::PDeal;

pub const PROMPT: &str = include_str!("minutes_prompt.txt");
pub const INSTRUCTION: &str = include_str!("minutes_schema.txt");
pub const KEYS: [&str; 10] = [
    "customer_name",
    "mtg_type",
    "saiyou_shinchoku",
    "kenen",
    "zenmuki",
    "shisaku",
    "yakusoku",
    "keiyaku",
    "kaiyaku_risk",
    "next_mtg",
];
const MTG_TYPES: [&str; 7] = [
    "初回設計",
    "定期運用報告",
    "求人・媒体の見直し",
    "契約更新の相談",
    "解約・終了の話",
    "その他",
    "判定不可",
];
const RISK_LEVELS: [&str; 4] = ["高", "中", "低", "判定不可"];
const QUOTED: [&str; 3] = ["kenen", "zenmuki", "shisaku"];
/// 4〜9 万字の会議は考えるだけで長くかかる (Python の `MTG_TIMEOUT_SEC`)
pub const TIMEOUT: Duration = Duration::from_secs(600);
/// これ以下の文字起こしは読まない
const MIN_CHARS: usize = 500;

pub(super) fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::String(x) => !x.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        Value::Number(n) => n.as_f64() != Some(0.0),
    }
}

/// Python の `str(x)` (文字はそのまま)
pub(super) fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        v => crate::consulting_sync::pyfmt::py_flat(v),
    }
}

/// `str(x or "")`
fn or_str(v: Option<&Value>) -> String {
    match v {
        Some(x) if truthy(x) => py_str(x),
        _ => String::new(),
    }
}

/// 比べるための形 (Python の `normalize`)
pub fn normalize(s: &str) -> String {
    let no_space: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    no_space
        .nfkc()
        .filter(|c| !"、。,.，．・「」『』()（）\"'”’".contains(*c))
        .collect::<String>()
        .to_lowercase()
}

/// 1 行 1 発話の (話者, 発言)。話者が取れない行は話者空 (Python の `utterances`)
pub fn utterances(text: &str) -> Vec<(String, String)> {
    static SPEAKER: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^(.{1,40}?):\s*(.*)$").expect("re"));
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| match SPEAKER.captures(l) {
            Some(c) => (c[1].trim().to_string(), c[2].trim().to_string()),
            None => (String::new(), l.to_string()),
        })
        .collect()
}

pub fn number_transcript(utt: &[(String, String)]) -> String {
    utt.iter()
        .enumerate()
        .map(|(i, (sp, tx))| {
            if sp.is_empty() {
                format!("[{}] {tx}", i + 1)
            } else {
                format!("[{}] {sp}: {tx}", i + 1)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 話者の表示名 → 自社/顧客 (参加者のメールの有無)。後の同じ名前が値を上書きする (Python の dict)
fn side_map(row: &Value) -> Vec<(String, &'static str)> {
    let mut out: Vec<(String, &'static str)> = Vec::new();
    for p in row
        .get("participants")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let nm = normalize(&or_str(p.get("name")));
        if nm.is_empty() {
            continue;
        }
        let side = if p.get("email").is_some_and(truthy) {
            "自社"
        } else {
            "顧客"
        };
        match out.iter_mut().find(|(k, _)| *k == nm) {
            Some(x) => x.1 = side,
            None => out.push((nm, side)),
        }
    }
    out
}

fn speaker_side(name: &str, smap: &[(String, &'static str)]) -> &'static str {
    let n = normalize(name);
    if n.is_empty() {
        return "不明";
    }
    if let Some((_, v)) = smap.iter().find(|(k, _)| *k == n) {
        return v;
    }
    for (k, v) in smap {
        if k.chars().count() >= 3 && (n.contains(k.as_str()) || k.contains(n.as_str())) {
            return v;
        }
    }
    "不明"
}

fn participant_names(row: &Value, internal: bool) -> String {
    row.get("participants")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|p| p.get("email").is_some_and(truthy) == internal)
        .map(|p| match p.get("name") {
            Some(Value::String(s)) => s.clone(),
            None => String::new(),
            Some(v) => py_str(v),
        })
        .collect::<Vec<_>>()
        .join("、")
}

/// `row.get(k, "")` を format したもの
fn meta(row: &Value, k: &str) -> String {
    match row.get(k) {
        None => String::new(),
        Some(v) => py_str(v),
    }
}

/// プロンプト (Python の `consulting_fields.build_prompt`。値の中の `{...}` は置き換えない)
pub fn build_prompt(row: &Value, numbered: &str) -> String {
    let vals: [(&str, String); 6] = [
        ("topic", meta(row, "topic")),
        ("start_jst", meta(row, "start_jst")),
        ("duration", meta(row, "duration_min")),
        ("internal", participant_names(row, true)),
        ("guests", participant_names(row, false)),
        ("transcript", numbered.to_string()),
    ];
    let mut out = String::with_capacity(PROMPT.len() + numbered.len() + 256);
    let mut rest = PROMPT;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find('}').map(|j| (&after[..j], j)) {
            Some((name, j)) if vals.iter().any(|(k, _)| *k == name) => {
                out.push_str(&vals.iter().find(|(k, _)| *k == name).expect("key").1);
                rest = &after[j + 1..];
            }
            _ => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Python の `int(x)` (読めなければ 0)
fn py_int(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| {
                n.as_f64()
                    .filter(|f| f.is_finite())
                    .map(|f| f.trunc() as i64)
            })
            .unwrap_or(0),
        Value::Bool(b) => i64::from(*b),
        Value::String(s) => s.trim().trim_start_matches('+').parse().unwrap_or(0),
        _ => 0,
    }
}

struct Stats(Vec<(String, i64)>);
impl Stats {
    fn add(&mut self, k: &str) {
        match self.0.iter_mut().find(|(x, _)| x == k) {
            Some((_, n)) => *n += 1,
            None => self.0.push((k.to_string(), 1)),
        }
    }
}

/// 番号を発話に引き当て、番号の妥当性と話者の側を記録する (Python の `resolve`)
pub fn resolve(out: &mut Map<String, Value>, utt: &[(String, String)], row: &Value) {
    let smap = side_map(row);
    let n = utt.len() as i64;
    let joined = normalize(
        &utt.iter()
            .map(|(_, t)| t.as_str())
            .collect::<Vec<_>>()
            .join(" "),
    );
    let mut st = Stats(Vec::new());
    let one = |no: Option<&Value>, written: &str, st: &mut Stats| -> Vec<(String, Value)> {
        let i = no.map(py_int).unwrap_or(0);
        let mut d: Vec<(String, Value)> = vec![("quote_no".into(), json!(i))];
        if 1 <= i && i <= n {
            let (sp, tx) = &utt[(i - 1) as usize];
            let side = speaker_side(sp, &smap);
            d.push(("quote".into(), json!(tx)));
            d.push(("話者".into(), json!(sp)));
            d.push(("話者の側".into(), json!(side)));
            d.push(("番号".into(), json!("有効")));
            st.add("番号_有効");
            st.add(&format!("話者_{side}"));
        } else {
            d.push(("quote".into(), json!("")));
            d.push(("話者".into(), json!("")));
            d.push(("話者の側".into(), json!("不明")));
            d.push(("番号".into(), json!("範囲外")));
            st.add("番号_範囲外");
        }
        if !written.is_empty() {
            st.add("書き写し_あり");
            st.add(if joined.contains(&normalize(written)) {
                "書き写し_原文にある"
            } else {
                "書き写し_原文になし"
            });
            d.push(("書き写し".into(), json!(written)));
        }
        d
    };
    let update = |m: &mut Map<String, Value>, d: Vec<(String, Value)>| {
        for (k, v) in d {
            m.insert(k, v);
        }
    };
    for key in QUOTED {
        if let Some(Value::Array(items)) = out.get_mut(key) {
            for item in items.iter_mut() {
                if let Value::Object(m) = item {
                    let written = or_str(m.get("quote"));
                    let d = one(m.get("quote_no"), &written, &mut st);
                    update(m, d);
                }
            }
        }
    }
    if let Some(Value::Object(k)) = out.get_mut("keiyaku") {
        if k.get("quote_no").is_some_and(truthy) {
            let d = one(k.get("quote_no"), "", &mut st);
            update(k, d);
        }
    }
    if let Some(Value::Object(r)) = out.get_mut("kaiyaku_risk") {
        let nos: Vec<Value> = match r.get("quote_nos") {
            Some(Value::Array(a)) => a.clone(),
            Some(Value::String(s)) if !s.is_empty() => {
                s.chars().map(|c| json!(c.to_string())).collect()
            }
            _ => Vec::new(),
        };
        let quotes: Vec<Value> = nos
            .iter()
            .map(|x| Value::Object(one(Some(x), "", &mut st).into_iter().collect()))
            .collect();
        r.insert("quotes".into(), Value::Array(quotes));
    }
    out.insert(
        "_quote_stats".into(),
        Value::Object(st.0.into_iter().map(|(k, v)| (k, json!(v))).collect()),
    );
    out.insert("_utterances".into(), json!(n));
    let text = utt
        .iter()
        .map(|(_, t)| t.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let (fixed, dropped) = strip_unsupported_time(&or_str(out.get("next_mtg")), &text);
    if !dropped.is_empty() {
        out.insert("next_mtg".into(), json!(fixed));
        out.insert("_next_mtg_time_dropped".into(), json!(dropped));
    }
}

const KANJI: [&str; 24] = [
    "",
    "一",
    "二",
    "三",
    "四",
    "五",
    "六",
    "七",
    "八",
    "九",
    "十",
    "十一",
    "十二",
    "十三",
    "十四",
    "十五",
    "十六",
    "十七",
    "十八",
    "十九",
    "二十",
    "二十一",
    "二十二",
    "二十三",
];

fn kanji_digit(c: char) -> bool {
    "一二三四五六七八九十".contains(c)
}

/// 本文にその時 (12 時間制の言い方を含む) が出ているか (Python の `_hour_said`)
fn hour_said(hour: i64, text: &str) -> bool {
    let mut hs = vec![hour, if hour % 12 == 0 { 12 } else { hour % 12 }];
    hs.push(if hour < 12 { hour + 12 } else { hour });
    for h in hs {
        if !(0 < h && h < 24) {
            continue;
        }
        // (?<!\d){h}\s*(?:時|:)
        let pat = h.to_string();
        for (i, _) in text.match_indices(&pat) {
            let before_digit = text[..i].chars().next_back().is_some_and(char::is_numeric);
            let after = text[i + pat.len()..].trim_start();
            if !before_digit && (after.starts_with('時') || after.starts_with(':')) {
                return true;
            }
        }
        // (?<![一二三四五六七八九十]){kanji}時
        let pat = format!("{}時", KANJI[h as usize]);
        for (i, _) in text.match_indices(&pat) {
            if !text[..i].chars().next_back().is_some_and(kanji_digit) {
                return true;
            }
        }
    }
    false
}

/// 次回予定の時刻が本文に出ていなければ、時刻を落として日付だけにする (Python の `strip_unsupported_time`)。
/// (直した値, 捨てた元の値。直さなかったら "")
pub fn strip_unsupported_time(next_mtg: &str, text: &str) -> (String, String) {
    static TIME_IN_NEXT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        let mut k: Vec<&str> = KANJI[1..].to_vec();
        k.sort_by_key(|x| std::cmp::Reverse(x.chars().count()));
        regex::Regex::new(&format!(r"(\d{{1,2}})\s*(?:時|:)|({})時", k.join("|"))).expect("re")
    });
    static TIME_PART: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"\s*(?:午前|午後|朝|夕方)?\s*(?:\d{1,2}\s*:\s*\d{2}|(?:\d{1,2}|[一二三四五六七八九十]+)時(?:半|\d{1,2}分)?)(?:から|〜|~|-)?",
        )
        .expect("re")
    });
    let nv: String = next_mtg.nfkc().collect();
    let Some(m) = TIME_IN_NEXT.captures(&nv) else {
        return (next_mtg.to_string(), String::new());
    };
    let hour = match (m.get(1), m.get(2)) {
        (Some(d), _) => d
            .as_str()
            .chars()
            .filter_map(|c| c.to_digit(10))
            .fold(0i64, |a, d| a * 10 + i64::from(d)),
        (None, Some(k)) => KANJI.iter().position(|x| *x == k.as_str()).unwrap_or(0) as i64,
        _ => 0,
    };
    let t: String = text.nfkc().collect();
    if hour_said(hour, &t) {
        return (next_mtg.to_string(), String::new());
    }
    (
        TIME_PART.replace_all(&nv, "").trim().to_string(),
        next_mtg.to_string(),
    )
}

/// 使えない出力なら理由 (Python の `broken_reason`)
pub fn broken_reason(res: &Map<String, Value>) -> String {
    let in_list = |v: Option<&Value>, list: &[&str]| {
        v.and_then(Value::as_str).is_some_and(|s| list.contains(&s))
    };
    if !in_list(res.get("mtg_type"), &MTG_TYPES) {
        return "mtg_type が選択肢外".into();
    }
    let risk = res.get("kaiyaku_risk");
    if !risk.is_some_and(Value::is_object)
        || !in_list(risk.and_then(|r| r.get("level")), &RISK_LEVELS)
    {
        return "リスク判定が選択肢外".into();
    }
    if or_str(risk.and_then(|r| r.get("riyuu"))).trim().is_empty() {
        return "リスク理由が空".into();
    }
    for key in QUOTED {
        if let Some(v) = res.get(key) {
            if !v.is_null() && !v.is_array() {
                return format!("{key} が配列でない");
            }
        }
    }
    if let Some(v) = res.get("yakusoku") {
        if truthy(v) && !v.is_array() {
            return "yakusoku が配列でない".into();
        }
    }
    if res
        .get("_quote_stats")
        .and_then(|s| s.get("番号_範囲外"))
        .is_some_and(truthy)
    {
        return "存在しない発話番号を引いた".into();
    }
    String::new()
}

/// プレーンな文字起こしの話者ごとの行数 (多い順。Python の `speakers_in_vtt`)
pub fn speakers_in_vtt(plain: &str) -> Value {
    let mut c: Vec<(String, i64)> = Vec::new();
    for line in plain.lines() {
        let head: String = line.chars().take(40).collect();
        if !head.contains(':') {
            continue;
        }
        let name = line.split(':').next().unwrap_or("").trim().to_string();
        if name.is_empty() {
            continue;
        }
        match c.iter_mut().find(|(k, _)| *k == name) {
            Some((_, n)) => *n += 1,
            None => c.push((name, 1)),
        }
    }
    c.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    Value::Object(c.into_iter().map(|(k, v)| (k, json!(v))).collect())
}

pub(crate) fn s(v: &Value, k: &str) -> String {
    super::link::s(v, k)
}

pub(crate) fn head10(x: &str) -> String {
    x.chars().take(10).collect()
}

/// 稼働中の本体取引の契約期間中の録画 → 稼働中の取引 (Python の `active_contract_uuids`)。
/// `linked` は取引に結び付いた録画 (`nouhin_relink.jsonl` の行)
pub fn active_contract_uuids<'a>(
    deals: &[PDeal],
    linked: impl IntoIterator<Item = &'a Map<String, Value>>,
) -> Vec<(String, String)> {
    let by_id: HashMap<&str, &PDeal> = deals.iter().map(|d| (d.id.as_str(), d)).collect();
    let kyoten = |did: &str| -> String {
        match by_id.get(did) {
            Some(d) if !d.site.is_empty() => d.site.clone(),
            _ => format!("deal:{did}"),
        }
    };
    let mut by_kyoten: HashMap<String, Vec<&Map<String, Value>>> = HashMap::new();
    for r in linked {
        let v = Value::Object(r.clone());
        let (did, uid) = (s(&v, "deal_id"), s(&v, "録画UUID"));
        if !did.is_empty() && !uid.is_empty() {
            by_kyoten.entry(kyoten(&did)).or_default().push(r);
        }
    }
    let mut active: Vec<&str> = deals
        .iter()
        .filter(|d| d.active && !d.is_option())
        .map(|d| d.id.as_str())
        .collect();
    active.sort_unstable();
    active.dedup();
    let mut out: Vec<(String, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for did in active {
        let d = by_id[did];
        let (lo, hi) = (head10(&d.start_raw), head10(&d.end_raw));
        for r in by_kyoten.get(&kyoten(did)).into_iter().flatten() {
            let v = Value::Object((*r).clone());
            let day = s(&v, "開催日");
            if (lo.is_empty() || day >= lo) && (hi.is_empty() || day <= hi) {
                let uid = s(&v, "録画UUID");
                if seen.insert(uid.clone()) {
                    out.push((uid, did.to_string()));
                }
            }
        }
    }
    out
}

/// 新しい順に読むか (Python は夜の更新の中では `CONSULTING_MTG_NEWEST_FIRST=1` のときだけ新しい順。Mac の夜の更新は 1)
pub fn newest_first() -> bool {
    std::env::var("CONSULTING_MTG_NEWEST_FIRST").ok().as_deref() == Some("1")
}

/// 読む録画 (台帳の行のうち、`since` 以降・対象・未読)。開いた日時の古い順、`newest` なら新しい順。
/// 同じ日時は台帳の並びのまま (Python の `sort(reverse=...)` と同じく安定)
pub fn select_targets(
    ledger: &[Value],
    act: &[(String, String)],
    done: &HashSet<String>,
    since: &str,
    newest: bool,
) -> Vec<Value> {
    let act: HashSet<&str> = act.iter().map(|(u, _)| u.as_str()).collect();
    let mut rows: Vec<Value> = ledger
        .iter()
        .filter(|r| {
            let u = s(r, "uuid");
            act.contains(u.as_str())
                && !done.contains(&u)
                && head10(&s(r, "start_jst")).as_str() >= since
        })
        .cloned()
        .collect();
    if newest {
        rows.sort_by_key(|r| std::cmp::Reverse(s(r, "start_jst")));
    } else {
        rows.sort_by_key(|r| s(r, "start_jst"));
    }
    rows
}

/// その夜の新しい録画 (開いた日が `fresh` 以降) を前に出す。ほかの並びは変えない (夜の更新では、たまった録画より
/// 毎晩の新しい分を先に読む。たまった分は残りの時間で `select_targets` の並びのとおりに読む)
pub fn fresh_first(rows: Vec<Value>, fresh: &str) -> Vec<Value> {
    let (mut new, old): (Vec<Value>, Vec<Value>) = rows
        .into_iter()
        .partition(|r| head10(&s(r, "start_jst")).as_str() >= fresh);
    new.extend(old);
    new
}

/// 文字起こしを取った結果 (台帳に入れる)
pub struct Vtt {
    pub uuid: String,
    pub state: String,
    pub chars: usize,
    pub speakers: Value,
}

/// 試しのときだけ残すもの (渡した文と受け取った JSON。実データなのでリポジトリの外に置く)
#[derive(Debug)]
pub struct Capture {
    pub uuid: String,
    /// 文字起こし (VTT を本文にしたもの)
    pub transcript: String,
    pub prompt: String,
    pub raw: Option<Map<String, Value>>,
}

/// この段の結果
#[derive(Default)]
pub struct MinutesOutcome {
    /// 読めた録画 (終わった順。`consulting_extracted_main.jsonl` に足す行)
    pub results: Vec<Value>,
    /// 読めなかった録画 (録画 → 理由)
    pub failures: Vec<(String, String)>,
    /// 読めなかった録画のうち、答えは返ってきたのに使えなかったもの (切れた・形が合わない)。
    /// 読めなかった夜の回数に数えるのはこれだけ (`tries.rs`)。MiniMax 側の都合で終わったものは入らない
    pub counted: HashSet<String>,
    pub vtt: Vec<Vtt>,
    /// 読まなかった理由 → 数
    pub skipped: Vec<(String, u64)>,
    /// 途中で新しい件を投げるのをやめた理由
    pub stopped: Option<String>,
    pub attempted: usize,
    pub capture: Vec<Capture>,
}

#[derive(Clone, Copy)]
pub struct MinutesConfig {
    pub limit: usize,
    pub workers: usize,
    /// この時刻を過ぎたら新しい件を投げない
    pub stop_at: Option<Instant>,
    /// この時刻を過ぎたら、読んでいる途中の件も待たずに終える (その件は次の夜に読む)
    pub hard_stop: Option<Instant>,
    pub capture: bool,
}

/// 議事を読むモデルの呼び方
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelPlan {
    /// ふだんの呼び方 (設定が無ければ通話・メールと同じ)
    pub main: CallOpts,
    /// 答えが上限で切れて読めなかったときに、1 回だけ読み直す呼び方
    pub cut: Option<CallOpts>,
}

fn env_text(k: &str) -> Option<String> {
    std::env::var(k)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// M3 以外のモデルの呼び方 (少しずつ受け取る・考える量は既定 low)
fn opts_for(model: &str) -> CallOpts {
    if model == DEFAULT_MODEL {
        return CallOpts {
            model: Some(model.into()),
            ..Default::default()
        };
    }
    CallOpts {
        model: Some(model.into()),
        stream: Some(env_text("CONSULTING_MTG_STREAM").as_deref() != Some("0")),
        effort: Some(
            env_text("CONSULTING_MTG_REASONING_EFFORT")
                .map(|v| v.to_lowercase())
                .filter(|v| ["low", "medium", "high", "xhigh", "max"].contains(&v.as_str()))
                .unwrap_or_else(|| "low".into()),
        ),
        stop_on_cut: false,
    }
}

/// 議事の読み方の印 (モデル・考える量・受け取り方・読み直すモデル・厳しい決まり)。
/// 読めなかった夜の回数は、この印が同じあいだだけ数える。設定を替えると印が変わり、読めないとした議事も 0 から数え直す (`tries.rs`)。
/// `default_model` は `CONSULTING_MTG_MODEL` が無いときに使うモデル (通話・メールと同じ)
pub fn plan_mark(default_model: &str) -> String {
    let p = model_plan();
    let one = |o: &CallOpts| {
        format!(
            "{}/{}/{}",
            o.model.as_deref().unwrap_or(default_model),
            o.effort.as_deref().unwrap_or("-"),
            match o.stream {
                Some(true) => "stream",
                Some(false) => "whole",
                None => "-",
            }
        )
    };
    format!(
        "main={};cut={};strict={}",
        one(&p.main),
        p.cut.as_ref().map(one).unwrap_or_else(|| "-".into()),
        u8::from(super::strict::enabled())
    )
}

/// 議事のモデルの設定 (`CONSULTING_MTG_MODEL`・`CONSULTING_MTG_CUT_MODEL`)
pub fn model_plan() -> ModelPlan {
    ModelPlan {
        main: env_text("CONSULTING_MTG_MODEL")
            .map(|m| opts_for(&m))
            .unwrap_or_default(),
        cut: env_text("CONSULTING_MTG_CUT_MODEL").map(|m| opts_for(&m)),
    }
}

/// 1 回読む (モデルが M3 以外なら採用の数の決まりを足す)。(答え, 渡した文, 使ったモデル, 決まりを足したか)
async fn ask(
    mm: &MiniMax,
    base_prompt: &str,
    opts: &CallOpts,
    strict: bool,
) -> (Reply, String, String, bool) {
    let model = opts.model.clone().unwrap_or_else(|| mm.model.clone());
    let rule = model != DEFAULT_MODEL;
    let prompt = if rule {
        hiring::with_rule(base_prompt)
    } else {
        base_prompt.to_string()
    };
    let instruction = if rule {
        format!("{INSTRUCTION}{}", hiring::SCHEMA_NOTE)
    } else {
        INSTRUCTION.to_string()
    };
    let check = move |o: &Map<String, Value>| {
        strict
            .then(|| super::strict::typo_retry(o))
            .flatten()
            .or_else(|| rule.then(|| hiring::retry(o)).flatten())
    };
    let extra: &(dyn Fn(&Map<String, Value>) -> Option<(String, String)> + Sync) = &check;
    let r = mm
        .call_checked_reply(
            &prompt,
            &instruction,
            &KEYS,
            TIMEOUT,
            (strict || rule).then_some(extra),
            opts,
        )
        .await;
    (r, prompt, model, rule)
}

/// 設定どおりに読む。答えが上限で切れて読めなかった議事だけ、`plan.cut` のモデルで 1 回読み直す。
/// 読み直すモデルがあるときは、ふだんのモデルの答えが 1 回切れた所で試し直しをやめ、2 回目から読み直すモデルに回す
async fn ask_planned(
    mm: &MiniMax,
    base_prompt: &str,
    plan: &ModelPlan,
    strict: bool,
) -> (Reply, String, String, bool) {
    let main_model = plan.main.model.clone().unwrap_or_else(|| mm.model.clone());
    let cut = plan
        .cut
        .as_ref()
        .filter(|c| c.model.as_deref() != Some(main_model.as_str()));
    let main = CallOpts {
        stop_on_cut: cut.is_some(),
        ..plan.main.clone()
    };
    let first = ask(mm, base_prompt, &main, strict).await;
    if first.0.obj.is_none() && first.0.cut {
        if let Some(cut) = cut {
            return ask(mm, base_prompt, cut, strict).await;
        }
    }
    first
}

pub(crate) enum One {
    Done(Box<Value>, Option<Capture>, Vtt),
    /// 読めなかった (録画, 理由, 試しの記録, 文字起こしの状態, 答えは返ったのに使えなかったか = 回数に数えるか)
    Failed(String, String, Option<Capture>, Vtt, bool),
    Skipped(String, Option<Vtt>),
    Stopped(String),
}

/// 録画の文字起こし (Python の `download_vtt_raw` → `vtt_to_text`)。(状態, 本文)
async fn transcript(z: &ledger::Z<'_>, uuid: &str) -> Result<(String, Option<String>), String> {
    let (st, v) = z
        .get(&format!(
            "/meetings/{}/recordings",
            ledger::encode_uuid(uuid)
        ))
        .await
        .map_err(|e| format!("録画の情報を読めない ({e:?})"))?;
    if st != 200 {
        return Err(format!("録画の情報を読めない http={st}"));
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
        return Ok(("TRANSCRIPTファイルなし".into(), None));
    };
    let url = ft(tf, "download_url");
    if url.is_empty() {
        return Ok(("download_url空".into(), None));
    }
    z.requests
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    match z.zoom.download_text(&url).await {
        Ok((_, Some(t))) => Ok(("ok".into(), Some(crate::deal_note::zoom::vtt_to_text(&t)))),
        Ok((st, None)) => Ok((format!("DL失敗 http={st}"), None)),
        Err(e) => Err(format!("文字起こしを読めない ({e:?})")),
    }
}

/// 1 件を読む (Python の `extract_one`。壊れた出力の取り直しは 0 回 = 夜の更新と同じ)
async fn one(
    z: &ledger::Z<'_>,
    mm: &MiniMax,
    row: Value,
    cfg: &MinutesConfig,
    attempted: &AtomicUsize,
) -> One {
    let uuid = s(&row, "uuid");
    let (state, text) = match transcript(z, &uuid).await {
        Ok(x) => x,
        Err(e) => return One::Skipped(e, None),
    };
    let chars = text.as_deref().map(|t| t.chars().count()).unwrap_or(0);
    let vtt = Vtt {
        uuid: uuid.clone(),
        state: state.clone(),
        chars,
        speakers: text.as_deref().map(speakers_in_vtt).unwrap_or(json!({})),
    };
    let Some(text) = text.filter(|_| chars > MIN_CHARS) else {
        let why = if state != "ok" {
            format!("文字起こし無し: {state}")
        } else {
            "文字起こしが500字以下".into()
        };
        return One::Skipped(why, Some(vtt));
    };
    if attempted.fetch_add(1, Ordering::SeqCst) >= cfg.limit {
        return One::Stopped("件数の上限".into());
    }
    let utt = utterances(&text);
    let kept = if cfg.capture { text } else { String::new() };
    let strict = super::strict::enabled();
    let base_prompt = build_prompt(&row, &number_transcript(&utt));
    let base_prompt = if strict {
        super::strict::with_rule(&base_prompt)
    } else {
        base_prompt
    };
    let t1 = Instant::now();
    let (reply, prompt, model, rule) = ask_planned(mm, &base_prompt, &model_plan(), strict).await;
    let cap = |raw: Option<&Map<String, Value>>, prompt: &str| {
        cfg.capture.then(|| Capture {
            uuid: uuid.clone(),
            transcript: kept.clone(),
            prompt: prompt.to_string(),
            raw: raw.cloned(),
        })
    };
    let Some(mut res) = reply.obj else {
        // 理由の文は Python と同じ。回数に数えるのは、答えが返ったのに使えなかったときだけ
        return One::Failed(
            uuid.clone(),
            "LLM応答なし".into(),
            cap(None, &prompt),
            vtt,
            reply.answered,
        );
    };
    let captured = cap(Some(&res), &prompt);
    if rule {
        let why = hiring::check(&mut res, &utt);
        if !why.is_empty() {
            tracing::info!(reasons = ?why, "consulting sync: 議事の採用の数のうち、決まりに合わないものを空にしました");
        }
    }
    resolve(&mut res, &utt, &row);
    if strict {
        let smap = side_map(&row);
        super::strict::fix_greeting_contract(&mut res, &utt, |sp| speaker_side(sp, &smap));
    }
    let why = broken_reason(&res);
    if !why.is_empty() {
        return One::Failed(
            uuid,
            format!("壊れた出力が続いた({why})"),
            captured,
            vtt,
            true,
        );
    }
    let elapsed = (t1.elapsed().as_secs_f64() * 10.0).round() / 10.0;
    for (k, v) in [
        ("uuid", json!(uuid)),
        (
            "start_jst",
            row.get("start_jst").cloned().unwrap_or(Value::Null),
        ),
        ("topic", row.get("topic").cloned().unwrap_or(Value::Null)),
        (
            "host_name",
            row.get("host_name").cloned().unwrap_or(Value::Null),
        ),
        ("model", json!(model)),
        ("vtt_chars", json!(chars)),
        ("prompt_chars", json!(prompt.chars().count())),
        ("elapsed_sec", json!(elapsed)),
        (
            "extracted_at",
            json!(chrono::Utc::now()
                .format("%Y-%m-%dT%H:%M:%S%.6f+00:00")
                .to_string()),
        ),
    ] {
        res.insert(k.into(), v);
    }
    One::Done(Box::new(Value::Object(res)), captured, vtt)
}

/// 手元の文字起こしを 1 本読む (練習の枠で使う)。夜の回の [`one`] と同じ読み方・検査で、Zoom は読まず、何も残さない
pub async fn read_text(
    mm: &MiniMax,
    row: &Value,
    text: &str,
) -> Result<Map<String, Value>, String> {
    let utt = utterances(text);
    let strict = super::strict::enabled();
    let prompt = build_prompt(row, &number_transcript(&utt));
    let prompt = if strict {
        super::strict::with_rule(&prompt)
    } else {
        prompt
    };
    let (reply, _, _, rule) = ask_planned(mm, &prompt, &model_plan(), strict).await;
    let mut res = reply.obj.ok_or("LLM応答なし")?;
    if rule {
        hiring::check(&mut res, &utt);
    }
    resolve(&mut res, &utt, row);
    if strict {
        let smap = side_map(row);
        super::strict::fix_greeting_contract(&mut res, &utt, |sp| speaker_side(sp, &smap));
    }
    match broken_reason(&res) {
        why if why.is_empty() => Ok(res),
        why => Err(why),
    }
}

/// MiniMax に新しい件を投げてよいか (呼んではいけない理由)
async fn gate(mm: &MiniMax) -> Option<String> {
    if mm.exhausted() {
        return Some("呼び出しの回数の上限".into());
    }
    if !mm.ok().await {
        return Some("MiniMax の 1 週間の枠の残りが下限を切った".into());
    }
    None
}

/// 対象の録画を読む (並列は `workers` 本。止まる条件を満たしたら新しい件を投げない)
pub async fn run(
    z: &ledger::Z<'_>,
    mm: &MiniMax,
    targets: Vec<Value>,
    cfg: &MinutesConfig,
) -> MinutesOutcome {
    let attempted = AtomicUsize::new(0);
    run_with(
        targets,
        cfg,
        &attempted,
        || gate(mm),
        |row| one(z, mm, row, cfg, &attempted),
    )
    .await
}

/// `run` の中身。新しい件を投げてよいかの確かめ (`gate`) と 1 件の読み方を差し替えられる (試験でたまった夜を作るため)
/// (`attempted` は読もうとした件数。`f` が数え、件数の上限に使う)
pub(crate) async fn run_with<G, GF, F, FF>(
    targets: Vec<Value>,
    cfg: &MinutesConfig,
    attempted: &AtomicUsize,
    gate: G,
    f: F,
) -> MinutesOutcome
where
    G: Fn() -> GF,
    GF: std::future::Future<Output = Option<String>>,
    F: Fn(Value) -> FF,
    FF: std::future::Future<Output = One>,
{
    let mut out = MinutesOutcome::default();
    let (gate, f) = (&gate, &f);
    let mut stream = futures::stream::iter(targets)
        .map(|row| async move {
            if cfg.stop_at.is_some_and(|t| Instant::now() >= t) {
                return One::Stopped("夜の更新の残り時間".into());
            }
            if let Some(w) = gate().await {
                return One::Stopped(w);
            }
            f(row).await
        })
        .buffer_unordered(cfg.workers.max(1));
    let skip = |out: &mut MinutesOutcome, why: String| match out
        .skipped
        .iter_mut()
        .find(|(k, _)| *k == why)
    {
        Some((_, n)) => *n += 1,
        None => out.skipped.push((why, 1)),
    };
    loop {
        let r = match cfg.hard_stop {
            Some(t) => tokio::select! {
                r = stream.next() => r,
                _ = tokio::time::sleep_until(tokio::time::Instant::from_std(t)) => {
                    out.stopped = Some("夜の更新の残り時間 (読んでいる途中の件は次の夜に読む)".into());
                    break;
                }
            },
            None => stream.next().await,
        };
        let Some(r) = r else { break };
        match r {
            One::Done(v, c, vtt) => {
                out.results.push(*v);
                out.capture.extend(c);
                out.vtt.push(vtt);
            }
            One::Failed(u, why, c, vtt, counted) => {
                if counted {
                    out.counted.insert(u.clone());
                }
                out.failures.push((u, why));
                out.capture.extend(c);
                out.vtt.push(vtt);
            }
            One::Skipped(why, vtt) => {
                skip(&mut out, why);
                out.vtt.extend(vtt);
            }
            One::Stopped(why) => {
                if out.stopped.is_none() {
                    out.stopped = Some(why);
                }
            }
        }
    }
    out.attempted = attempted.load(Ordering::SeqCst).min(cfg.limit);
    out
}

/// 台帳に文字起こしの状態を入れる (Python の `process_one` の `vtt_state`・`vtt_chars`・`speakers`)
pub fn apply_vtt(ledger: &mut [Value], vtt: &[Vtt]) {
    let by: HashMap<&str, &Vtt> = vtt.iter().map(|v| (v.uuid.as_str(), v)).collect();
    for r in ledger.iter_mut() {
        let u = s(r, "uuid");
        if let (Some(v), Value::Object(m)) = (by.get(u.as_str()), r) {
            m.insert("vtt_state".into(), json!(v.state));
            m.insert("vtt_chars".into(), json!(v.chars));
            m.insert("speakers".into(), v.speakers.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn m3で切れた議事だけ設定したモデルで読み直し_採用の数の決まりを足す() {
        use crate::consulting_sync::ai::fake;
        let (f, url) = fake::start(Box::new(|b: &Value| {
            if b["model"] == "MiniMax-M3" {
                (Duration::ZERO, "{\"mtg_type\": ".into(), "length")
            } else {
                (Duration::ZERO, json!({"customer_name": "", "mtg_type": "その他",
                    "saiyou_shinchoku": {"oubo": ""}, "kenen": [], "zenmuki": [], "shisaku": [],
                    "yakusoku": [], "keiyaku": {}, "kaiyaku_risk": {"level": "判定不可", "riyuu": "根拠なし"},
                    "next_mtg": "", "kazu_no": [], "kazu_hani": "分からない"}).to_string(), "stop")
            }
        }))
        .await;
        let mm = MiniMax::for_test(&url);
        let base = "前\n【このMTGのメタ情報】\n後";
        // 既定 (切れたら読み直さない)
        let none = ask_planned(&mm, base, &ModelPlan::default(), false).await;
        assert!(none.0.obj.is_none() && none.0.cut && !none.3);
        let m3_calls = f.chats();
        let plan = ModelPlan {
            main: CallOpts::default(),
            cut: Some(opts_for("MiniMax-M4")),
        };
        let (r, prompt, model, rule) = ask_planned(&mm, base, &plan, false).await;
        assert!(r.obj.is_some());
        assert_eq!(model, "MiniMax-M4");
        assert!(rule && prompt.contains(hiring::RULE));
        let sent = f.bodies.lock().unwrap().last().cloned().unwrap();
        assert_eq!(sent["stream"], true);
        assert_eq!(sent["reasoning_effort"], "low");
        assert!(sent["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains(hiring::KEY_SCOPE));
        // 読み直すモデルがあるときは、M3 は 1 回切れた所でやめて M4 に回す (M3 の 1 回 + M4 の 1 回)
        assert_eq!(m3_calls, 5);
        assert_eq!(f.chats(), m3_calls + 2);
        // M3 の呼び方には決まりを足さない
        assert_eq!(opts_for("MiniMax-M3").stream, None);
    }

    #[tokio::test]
    async fn 切れた議事は覚え_段のやり直しでm3を呼び直さない() {
        use crate::consulting_sync::ai::{fake, Memo};
        let (f, url) = fake::start(Box::new(|_: &Value| {
            (Duration::ZERO, "{\"mtg_type\": ".into(), "length")
        }))
        .await;
        let memo = std::sync::Arc::new(Memo::new("2026-12-25"));
        let base = "前\n【このMTGのメタ情報】\n後";
        let mm = MiniMax::for_test(&url).with_memo(memo.clone());
        let first = ask_planned(&mm, base, &ModelPlan::default(), false).await;
        assert!(first.0.obj.is_none() && first.0.cut);
        assert_eq!(f.chats(), 5);
        // 段のやり直し (呼び出しを作り直しても、同じ夜の覚えなら呼ばない)
        let again = MiniMax::for_test(&url).with_memo(memo.clone());
        let second = ask_planned(&again, base, &ModelPlan::default(), false).await;
        assert!(second.0.obj.is_none() && second.0.cut);
        assert_eq!(f.chats(), 5);
        assert_eq!(again.stat("その夜に切れた問いを呼び直さなかった"), 1);
        // 別の夜は覚えていない
        let next = MiniMax::for_test(&url).with_memo(std::sync::Arc::new(Memo::new("2026-12-26")));
        ask_planned(&next, base, &ModelPlan::default(), false).await;
        assert_eq!(f.chats(), 10);
    }
    use sha2::{Digest, Sha256};

    #[test]
    fn プロンプトの文はpythonが作った文のまま() {
        let h = |t: &str| format!("{:x}", Sha256::digest(t.as_bytes()));
        assert_eq!(
            h(PROMPT),
            "8075c25623615513f537b2a09967d6982380799c6cda1194f469ddeedcfeea65"
        );
        assert_eq!(
            h(INSTRUCTION),
            "28c6798896428ab98f420e4996f6c0545429d372bf96af15c9d0e2aa1595b516"
        );
    }

    #[test]
    fn 発話番号を引き当て範囲外は壊れた出力にする() {
        let utt = utterances("田中: こんにちは\n佐藤: 応募が3件ありました\n相槌");
        assert_eq!(utt[2], (String::new(), "相槌".into()));
        let row = json!({"participants": [{"name": "田中", "email": "x@example.com"}, {"name": "佐藤", "email": ""}]});
        let mut out: Map<String, Value> = serde_json::from_value(json!({
            "mtg_type": "定期運用報告",
            "kenen": [{"point": "応募が少ない", "quote_no": "2", "quote": "応募が3件"}],
            "keiyaku": {"joutai": "言及なし", "quote_no": 0},
            "kaiyaku_risk": {"level": "判定不可", "riyuu": "言及が無い", "quote_nos": [1]},
            "next_mtg": "1月8日15時",
        }))
        .unwrap();
        resolve(&mut out, &utt, &row);
        let k = &out["kenen"][0];
        assert_eq!(k["quote_no"], 2);
        assert_eq!(k["quote"], "応募が3件ありました");
        assert_eq!(k["話者の側"], "顧客");
        assert_eq!(k["書き写し"], "応募が3件");
        assert_eq!(out["kaiyaku_risk"]["quotes"][0]["話者の側"], "自社");
        assert!(out["keiyaku"].get("番号").is_none());
        assert_eq!(out["next_mtg"], "1月8日");
        assert_eq!(out["_next_mtg_time_dropped"], "1月8日15時");
        assert_eq!(
            serde_json::to_string(&out["_quote_stats"]).unwrap(),
            r#"{"番号_有効":2,"話者_顧客":1,"書き写し_あり":1,"書き写し_原文にある":1,"話者_自社":1}"#
        );
        assert_eq!(broken_reason(&out), "");
        out["kenen"][0]["quote_no"] = json!(9);
        let mut again: Map<String, Value> = out.clone();
        again.remove("_quote_stats");
        resolve(&mut again, &utt, &row);
        assert_eq!(broken_reason(&again), "存在しない発話番号を引いた");
    }

    #[test]
    fn 本文にある時刻は残す() {
        assert_eq!(
            strip_unsupported_time("1月8日15時", "では3時からで"),
            ("1月8日15時".into(), String::new())
        );
        assert_eq!(
            strip_unsupported_time("1月8日 十五時半", "十五時半で"),
            ("1月8日 十五時半".into(), String::new())
        );
        assert_eq!(strip_unsupported_time("未定", "x").1, "");
    }

    #[test]
    fn 契約期間内の稼働中の取引と同じ拠点の録画だけを古い順に読む() {
        let d = |id: &str, site: &str, active: bool, kind: &str| PDeal {
            id: id.into(),
            site: site.into(),
            active,
            kind: kind.into(),
            start_raw: "2026-10-01".into(),
            end_raw: "2026-12-31".into(),
            ..Default::default()
        };
        let deals = vec![
            d("2", "k", true, ""),
            d("1", "k", false, ""),
            d("3", "", true, "追加"),
        ];
        let l = |u: &str, did: &str, day: &str| -> Map<String, Value> {
            serde_json::from_value(json!({"録画UUID": u, "deal_id": did, "開催日": day})).unwrap()
        };
        let linked = vec![
            l("a", "1", "2026-11-02"),
            l("b", "2", "2026-09-30"),
            l("c", "3", "2026-11-03"),
        ];
        let act = active_contract_uuids(&deals, &linked);
        assert_eq!(act, vec![("a".to_string(), "2".to_string())]);
        let ledger = vec![
            json!({"uuid": "a", "start_jst": "2026-11-02 10:00"}),
            json!({"uuid": "x", "start_jst": "2026-11-01 10:00"}),
        ];
        let done: HashSet<String> = HashSet::new();
        assert_eq!(
            select_targets(&ledger, &act, &done, "2026-11-01", false).len(),
            1
        );
        let done: HashSet<String> = ["a".to_string()].into();
        assert!(select_targets(&ledger, &act, &done, "2026-11-01", false).is_empty());
    }

    #[test]
    fn 値の中の波括弧は置き換えない() {
        let row = json!({"topic": "{guests}", "participants": [{"name": "A", "email": ""}]});
        let p = build_prompt(&row, "[1] x: {topic}");
        assert!(p.contains("件名: {guests}"));
        assert!(p.contains("社外出席者: A"));
        assert!(p.contains("[1] x: {topic}"));
    }
}
