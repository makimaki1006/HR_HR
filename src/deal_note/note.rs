//! 商談後メモのプロンプト・応答の判定・引用の照合・日本語以外の検査・HTML の組み立て。
//! 本番の GAS (`NoteFormat.gs` / `M3Gateway.gs`、2026-12-06 に clasp pull した版) をそのまま移したもの。
//! プロンプトと出力指示の文は GAS から機械的に書き出した `prompts/*.txt` を使う (一字一句同じ)。

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Map, Value};
use unicode_normalization::UnicodeNormalization;

pub const M3_MODEL: &str = "MiniMax-M3";

const STAGE1_TMPL: &str = include_str!("prompts/stage1.txt");
const STAGE2_TMPL: &str = include_str!("prompts/stage2.txt");
const STAGE1_SCHEMA: &str = include_str!("prompts/stage1_schema.txt");
const STAGE2_SCHEMA: &str = include_str!("prompts/stage2_schema.txt");
const STAGE1_KEYS: &str = include_str!("prompts/stage1_keys.txt");
const STAGE2_KEYS: &str = include_str!("prompts/stage2_keys.txt");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Head,
    Text,
    Mark,
}

/// (キー, 表示ラベル, 種別)。並びはユーザー指定 (GAS の `FIELDS`)。ラベルの誤字もそのまま
pub const FIELDS: &[(&str, &str, Kind)] = &[
    ("__h2", "【商談先情報】", Kind::Head),
    ("tantousha", "担当者", Kind::Text),
    ("shokushu", "募集職種", Kind::Text),
    ("ninzuu", "人数", Kind::Text),
    ("haikei", "募集背景", Kind::Text),
    ("itsumade", "いつまでに採用したいか？", Kind::Text),
    ("saiyou_shuhou", "採用手法", Kind::Text),
    ("hankyou", "反響", Kind::Text),
    ("kadai", "課題", Kind::Text),
    ("__h3", "【Dヨミ項目】", Kind::Head),
    ("d_iine", "担当者のいいね", Kind::Mark),
    ("d_hiyou_ng_nashi", "費用NGなし（担当者単位）", Kind::Mark),
    ("__h4", "【Cヨミ項目】", Kind::Head),
    (
        "c_kessai_flow",
        "決済フロー明確（登場人物、手法、期間）",
        Kind::Mark,
    ),
    ("c_kessaisha", "決裁者が明確", Kind::Mark),
    ("c_genjou", "現状施策の把握", Kind::Mark),
    ("c_kyougou", "新たなに検討してる競合情報", Kind::Mark),
    ("__h5", "【次回アクション】", Kind::Head),
    ("next_datetime", "次回アクション日時", Kind::Text),
    ("next_action", "次回アクション内容", Kind::Text),
    ("__h1", "【商談後メモ】", Kind::Head),
    ("teian_naiyou", "提案内容", Kind::Text),
    ("kenen", "懸念", Kind::Text),
    ("ai_shokan", "AI所感", Kind::Text),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// 前段 (読み解き)
    One,
    /// 後段 (ヨミ表)
    Two,
}

impl Stage {
    pub fn keys(self) -> Vec<&'static str> {
        let s = match self {
            Stage::One => STAGE1_KEYS,
            Stage::Two => STAGE2_KEYS,
        };
        s.lines().filter(|l| !l.is_empty()).collect()
    }
    fn schema(self) -> &'static str {
        match self {
            Stage::One => STAGE1_SCHEMA,
            Stage::Two => STAGE2_SCHEMA,
        }
    }
}

/// プロンプトに入れる商談の情報
#[derive(Debug, Clone, Default)]
pub struct Meta {
    pub topic: String,
    pub start_jst: String,
    pub duration_min: i64,
    /// (名前, メール)。メールがある人 = 自社、無い人 = 社外 (GAS と同じ)
    pub participants: Vec<(String, String)>,
}

impl Meta {
    fn people(&self) -> (String, String) {
        let (mut internal, mut guests) = (Vec::new(), Vec::new());
        for (name, email) in &self.participants {
            if email.is_empty() {
                guests.push(name.as_str());
            } else {
                internal.push(name.as_str());
            }
        }
        (internal.join("、"), guests.join("、"))
    }
    fn duration_text(&self) -> String {
        if self.duration_min == 0 {
            String::new()
        } else {
            self.duration_min.to_string()
        }
    }
}

/// JS の `String.replace(文字列, 文字列)` と同じく最初の1か所だけ置き換える (`$` の特別扱いは無い)
fn fill(t: String, key: &str, v: &str) -> String {
    t.replacen(key, v, 1)
}

/// 送る本文 = テンプレートを埋めたもの + 出力指示
pub fn stage1_body(meta: &Meta, transcript: &str) -> String {
    let (internal, guests) = meta.people();
    let t = fill(STAGE1_TMPL.to_string(), "{topic}", &meta.topic);
    let t = fill(t, "{start_jst}", &meta.start_jst);
    let t = fill(t, "{duration}", &meta.duration_text());
    let t = fill(t, "{internal}", &internal);
    let t = fill(t, "{guests}", &guests);
    let t = fill(t, "{transcript}", transcript);
    t + Stage::One.schema()
}

pub fn stage2_body(meta: &Meta, transcript: &str, s1: &Value) -> String {
    let (internal, guests) = meta.people();
    let t = fill(STAGE2_TMPL.to_string(), "{stage1}", &stage1_digest(s1));
    let t = fill(t, "{topic}", &meta.topic);
    let t = fill(t, "{start_jst}", &meta.start_jst);
    let t = fill(t, "{duration}", &meta.duration_text());
    let t = fill(t, "{internal}", &internal);
    let t = fill(t, "{guests}", &guests);
    let t = fill(t, "{transcript}", transcript);
    t + Stage::Two.schema()
}

/// JS の `String(x || "")`
pub fn js_str(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(false)) => String::new(),
        Some(Value::Bool(true)) => "true".into(),
        Some(Value::Number(n)) => {
            if n.as_f64() == Some(0.0) {
                String::new()
            } else {
                n.to_string()
            }
        }
        Some(other) => other.to_string(),
    }
}

/// 前段の結果を、後段のプロンプトに差し込む形の文字列にする (`stage1Digest_`)
pub fn stage1_digest(s1: &Value) -> String {
    if !s1.is_object() {
        return "(前段の読み解き結果なし)".into();
    }
    let mut out: Vec<String> = Vec::new();
    let arr = |k: &str| {
        s1.get(k)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let sp = arr("speakers");
    if !sp.is_empty() {
        out.push("■ 話者".into());
        for s in &sp {
            let side = js_str(s.get("side"));
            let name = js_str(s.get("name"));
            let title = js_str(s.get("title"));
            out.push(format!(
                "  {} = {}{}{}",
                js_str(s.get("display")),
                if side.is_empty() {
                    "不明".into()
                } else {
                    side
                },
                if name.is_empty() {
                    String::new()
                } else {
                    format!(" / {name}")
                },
                if title.is_empty() {
                    String::new()
                } else {
                    format!(" / {title}")
                },
            ));
        }
    }
    let ms = js_str(s1.get("main_speaker"));
    if !ms.is_empty() {
        out.push(format!("■ 商談を進めた自社の担当: {ms}"));
    }
    let cc = js_str(s1.get("customer_company"));
    if !cc.is_empty() {
        out.push(format!("■ 顧客企業名: {cc}"));
    }
    let co = arr("corrections");
    if !co.is_empty() {
        out.push("■ 文字起こしが壊れている箇所と、その意味".into());
        for c in &co {
            let conf = js_str(c.get("confidence"));
            out.push(format!("  原文「{}」", js_str(c.get("raw"))));
            out.push(format!(
                "    → {} (確からしさ {})",
                js_str(c.get("meaning")),
                if conf.is_empty() { "?".into() } else { conf }
            ));
        }
    }
    let fl = arr("flow");
    if !fl.is_empty() {
        out.push("■ 商談の流れ".into());
        for (i, f) in fl.iter().enumerate() {
            let t = match f {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            out.push(format!("  {}. {}", i + 1, t));
        }
    }
    out.join("\n")
}

// ─── 応答の判定 (`M3Gateway.gs`) ─────────────────────────────

static THINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<think>.*?</think>").unwrap());
static FENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)```(?:json)?\s*(.+?)\s*```").unwrap());

/// `extractJson_`: think を除き、フェンスの中身 (空白以外が1文字以上) があればそれ、`{`〜最後の `}` を読む。
/// 読めなければ後ろの `}` から縮めて試す
pub fn extract_json(text: &str) -> Option<Value> {
    if text.is_empty() {
        return None;
    }
    let mut s = THINK.replace_all(text, "").trim().to_string();
    if let Some(m) = FENCE.captures(&s).and_then(|c| c.get(1)) {
        let inner = m.as_str().trim();
        if !inner.is_empty() {
            s = inner.to_string();
        }
    }
    let i = s.find('{')?;
    let j = s.rfind('}')?;
    if j <= i {
        return None;
    }
    if let Ok(v) = serde_json::from_str::<Value>(&s[i..=j]) {
        return Some(v);
    }
    let bytes = s.as_bytes();
    let mut end = j;
    while end > i {
        if bytes[end] == b'}' {
            if let Ok(v) = serde_json::from_str::<Value>(&s[i..=end]) {
                return Some(v);
            }
        }
        end -= 1;
    }
    None
}

pub enum Judged {
    Ok(Value),
    Fail {
        err: String,
        /// 次に送る本文。None なら同じ本文でもう一度
        retry_body: Option<String>,
        /// 日本語以外が混ざったが、それ以外は通った出力 (最後の手段)
        lang_obj: Option<Value>,
    },
}

/// `judgeLlmResponse_`
pub fn judge_response(text: &str, body: &str, keys: &[&str], lang_source: Option<&str>) -> Judged {
    let fail = |err: &str, retry_body: Option<String>| Judged::Fail {
        err: err.into(),
        retry_body,
        lang_obj: None,
    };
    let Ok(json) = serde_json::from_str::<Value>(text) else {
        return fail("PARSE_RESP", None);
    };
    let Some(choice) = json
        .pointer("/choices/0")
        .filter(|c| c.get("message").is_some())
    else {
        return fail("NO_CHOICE", None);
    };
    let content = choice
        .pointer("/message/content")
        .and_then(Value::as_str)
        .unwrap_or("");
    let Some(obj) = extract_json(content) else {
        let cut = choice.get("finish_reason").and_then(Value::as_str) == Some("length");
        return if cut {
            fail(
                "出力が上限で切れた(思考が長すぎ)",
                Some(format!(
                    "{body}\n\n【重要】考える過程は書かずに、指定の JSON だけを出力すること。"
                )),
            )
        } else {
            fail("JSONを取り出せない", None)
        };
    };
    let got: Vec<String> = obj
        .as_object()
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    let miss: Vec<&str> = keys
        .iter()
        .copied()
        .filter(|k| !got.iter().any(|g| g == k))
        .collect();
    if !keys.is_empty() && miss.len() * 2 > keys.len() {
        return fail(
            &format!(
                "キーが指示と違う(欠け {}/{}: {})",
                miss.len(),
                keys.len(),
                miss.iter().take(4).copied().collect::<Vec<_>>().join(",")
            ),
            Some(format!(
                "{body}\n\n【やり直し】前回の出力はキー名が指示と違った。次のキーを必ずそのまま使うこと: {}",
                miss.join(", ")
            )),
        );
    }
    if let Some(src) = lang_source {
        let found = foreign_in_note(&obj, src);
        if !found.is_empty() {
            return Judged::Fail {
                err: format!(
                    "日本語以外が混入({})",
                    found
                        .iter()
                        .take(3)
                        .map(|f| format!("{}:{}", f.label, f.frag))
                        .collect::<Vec<_>>()
                        .join(",")
                ),
                retry_body: Some(format!("{body}{}", foreign_retry_note(&found))),
                lang_obj: Some(obj),
            };
        }
    }
    Judged::Ok(obj)
}

/// MiniMax に送る JSON (GAS の `callM3_` と同じ。思考の指定は送らない)
pub fn m3_payload(content: &str) -> Value {
    json!({
        "model": M3_MODEL,
        "max_tokens": 24000,
        "temperature": 0.0,
        "messages": [{"role": "user", "content": content}],
        "response_format": {"type": "json_object"},
    })
}

// ─── 日本語以外の混入 (2026-11-09 に GAS へ足されたもの) ─────────────

const LANG_ALLOWED_WORDS: &[&str] = &[
    "indeed",
    "hubspot",
    "zoom",
    "airwork",
    "pdf",
    "csv",
    "url",
    "gmail",
    "google",
    "excel",
    "line",
    "sms",
    "crm",
    "kpi",
    "email",
    "mail",
    "web",
    "sns",
    "doda",
    "duda",
    "engage",
    "wantedly",
    "bizreach",
    "linkedin",
    "instagram",
    "tiktok",
    "youtube",
    "facebook",
    "yahoo",
    "note",
    "plus",
    "type",
    "off",
    "follow",
    "up",
    "kintone",
    "teams",
    "slack",
    "chatwork",
];
const LANG_SIMPLIFIED_ONLY: &str = "这个们为说对时过还吗让给开发见现观关从么样机间问题应该别实种经办总须户买无协话语请认识谢订记讨论设计达进运动车软单业务员产价优势复习质评钱银长门阳际标线级约热术议导众战听觉读";
static FOREIGN_SCRIPT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\x{1100}-\x{11FF}\x{3130}-\x{318F}\x{A960}-\x{A97F}\x{AC00}-\x{D7FF}\x{0400}-\x{04FF}\x{0E00}-\x{0E7F}\x{0600}-\x{06FF}\x{0900}-\x{097F}\x{00C0}-\x{00D6}\x{00D8}-\x{00F6}\x{00F8}-\x{024F}]").unwrap()
});
static URL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"https?://\S+").unwrap());
// JS の \w は ASCII だけ
static MAIL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z0-9_.+-]+@[A-Za-z0-9_.-]+").unwrap());
static WORD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z]+").unwrap());

/// 文章に日本語以外が混ざっていれば、その一部を返す (`findForeign_`)
pub fn find_foreign(text: &str, source: &str) -> Option<String> {
    if let Some(m) = FOREIGN_SCRIPT.find(text) {
        return Some(m.as_str().to_string());
    }
    if let Some(c) = text.chars().find(|c| LANG_SIMPLIFIED_ONLY.contains(*c)) {
        return Some(c.to_string());
    }
    let src = source.to_lowercase();
    let bare = URL_RE.replace_all(text, " ");
    let bare = MAIL_RE.replace_all(&bare, " ");
    for m in WORD_RE.find_iter(&bare) {
        let w = m.as_str();
        if w.len() < 4 || !w.starts_with(|c: char| c.is_ascii_lowercase()) {
            continue;
        }
        let lower = w.to_lowercase();
        if LANG_ALLOWED_WORDS.contains(&lower.as_str()) || src.contains(&lower) {
            continue;
        }
        return Some(w.to_string());
    }
    None
}

pub struct Foreign {
    pub key: &'static str,
    pub label: &'static str,
    pub frag: String,
}

/// 後段の出力のうち LLM が書いた文 (text 項目・mark の naiyou・customer_name) を検査する
pub fn foreign_in_note(out: &Value, transcript: &str) -> Vec<Foreign> {
    let mut found = Vec::new();
    if !out.is_object() {
        return found;
    }
    if let Some(f) = find_foreign(&js_str(out.get("customer_name")), transcript) {
        found.push(Foreign {
            key: "customer_name",
            label: "顧客",
            frag: f,
        });
    }
    for &(key, label, kind) in FIELDS {
        let text = match kind {
            Kind::Text => js_str(out.get(key)),
            Kind::Mark => match out.get(key) {
                Some(v) if v.is_object() => js_str(v.get("naiyou")),
                _ => continue,
            },
            Kind::Head => continue,
        };
        if let Some(f) = find_foreign(&text, transcript) {
            found.push(Foreign {
                key,
                label,
                frag: f,
            });
        }
    }
    found
}

pub fn foreign_retry_note(found: &[Foreign]) -> String {
    let ex = found
        .iter()
        .take(3)
        .map(|x| format!("「{}」({})", x.frag, x.label))
        .collect::<Vec<_>>()
        .join("、");
    format!(
        "\n\n【やり直し】前回の出力に日本語以外の文字や語が混ざっていた。例: {ex}。説明の文はすべて自然な日本語で書くこと。中国語・韓国語・英語の語を混ぜない。英字は文字起こしに出てくる社名・媒体名だけ使ってよい。quote は文字起こし本文の逐語のまま。"
    )
}

/// 書き込む直前の最後の関門。混ざった項目はその項目だけ空にし、外した項目のラベルを返す (`dropForeign_`)
pub fn drop_foreign(out: &mut Value, transcript: &str) -> Vec<String> {
    let found = foreign_in_note(out, transcript);
    let mut dropped = Vec::new();
    for x in found {
        if let Some(obj) = out.as_object_mut() {
            if x.key == "customer_name" {
                obj.insert("customer_name".into(), json!(""));
            } else if let Some(Value::Object(m)) = obj.get_mut(x.key) {
                m.insert("naiyou".into(), json!(""));
            } else {
                obj.insert(x.key.into(), json!(""));
            }
        }
        dropped.push(x.label.to_string());
    }
    dropped
}

// ─── 引用の照合 (`verify_`) ─────────────────────────────

static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
static SPEAKER_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[^\]]{1,30}\]\s?").unwrap());
static QUOTE_SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[/／｜|…‥\n。！？]").unwrap());
const MIN_FRAG_LEN: usize = 6;

/// NFKC + 空白を1つに + 前後の空白を除く (`normalizeText_`)
pub fn normalize_text(s: &str) -> String {
    let n: String = s.nfkc().collect();
    SPACES.replace_all(&n, " ").trim().to_string()
}

pub fn strip_speakers(s: &str) -> String {
    SPEAKER_TAG.replace_all(s, "").to_string()
}

/// JS の `String.length` (UTF-16 の数)
pub fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// (状態, 残す引用)。状態は ok / 一部 / 原文になし
pub fn verify_quote_multi(quote: &str, tnorm: &str) -> (&'static str, String) {
    if quote.is_empty() {
        return ("", String::new());
    }
    let parts: Vec<&str> = QUOTE_SPLIT
        .split(quote)
        .map(str::trim)
        .filter(|p| js_len(&normalize_text(p)) >= MIN_FRAG_LEN)
        .collect();
    if parts.is_empty() {
        let n = normalize_text(quote);
        return if !n.is_empty() && tnorm.contains(&n) {
            ("ok", quote.to_string())
        } else {
            ("原文になし", String::new())
        };
    }
    let ok: Vec<&str> = parts
        .iter()
        .copied()
        .filter(|p| tnorm.contains(&normalize_text(p)))
        .collect();
    if ok.len() == parts.len() {
        ("ok", quote.to_string())
    } else if !ok.is_empty() {
        ("一部", ok.join("／"))
    } else {
        ("原文になし", String::new())
    }
}

/// 〇×項目の引用を原文と照合し、照合できないもの・引用の無い 〇× は「不明」に落とす
pub fn verify(out: &mut Value, transcript: &str) {
    let tnorm = normalize_text(&strip_speakers(transcript));
    let Some(obj) = out.as_object_mut() else {
        return;
    };
    for &(key, _, kind) in FIELDS {
        if kind != Kind::Mark {
            continue;
        }
        let v = obj.entry(key.to_string()).or_insert(Value::Null);
        let Some(m) = v.as_object_mut() else {
            *v = json!({"mark": "不明", "naiyou": "", "quote": "", "verified": ""});
            continue;
        };
        let q = js_str(m.get("quote")).trim().to_string();
        let mark = js_str(m.get("mark"));
        if q.is_empty() {
            m.insert("verified".into(), json!(""));
            if mark == "〇" || mark == "×" {
                let n = js_str(m.get("naiyou"));
                m.insert("mark".into(), json!("不明"));
                m.insert("naiyou_dropped".into(), json!(n));
                m.insert("naiyou".into(), json!(""));
            }
            continue;
        }
        let (st, kept) = verify_quote_multi(&q, &tnorm);
        m.insert("verified".into(), json!(st));
        if st == "ok" || st == "一部" {
            m.insert("quote".into(), json!(kept));
        } else {
            let n = js_str(m.get("naiyou"));
            m.insert("mark".into(), json!("不明"));
            m.insert("naiyou_dropped".into(), json!(n));
            m.insert("quote_dropped".into(), json!(q));
            m.insert("naiyou".into(), json!(""));
            m.insert("quote".into(), json!(""));
        }
    }
}

// ─── HTML (`renderNoteHtml_`) ─────────────────────────────

pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn split_slash(text: &str) -> Vec<String> {
    let parts: Vec<String> = text
        .split(['／', '/'])
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() > 1 {
        parts
    } else {
        Vec::new()
    }
}

/// 3桁ごとにカンマ (GAS の `toLocaleString()`)
pub fn comma(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// メモの見出しと出所に使う録画の情報
pub struct NoteRow<'a> {
    pub uuid: &'a str,
    pub start_jst: &'a str,
    pub duration_min: i64,
    pub host_name: &'a str,
    pub vtt_chars: usize,
}

pub fn render_note_html(
    row: &NoteRow,
    out: &Map<String, Value>,
    confidence: &str,
    reason: &str,
    model: &str,
    lang_dropped: &[String],
) -> String {
    let when: String = row
        .start_jst
        .chars()
        .take(16)
        .collect::<String>()
        .replacen('T', " ", 1);
    let dur = if row.duration_min == 0 {
        String::new()
    } else {
        row.duration_min.to_string()
    };
    let cn = js_str(out.get("customer_name"));
    let mut parts = vec![format!(
        "<p><b>商談日時 {}／{}分／Zoom主催 {}／顧客 {}</b></p>",
        esc(&when),
        esc(&dur),
        esc(row.host_name),
        esc(if cn.is_empty() { "(不明)" } else { &cn })
    )];
    for &(key, label, kind) in FIELDS {
        match kind {
            Kind::Head => parts.push(format!("<p><b>{}</b></p>", esc(label))),
            Kind::Text => {
                let val = js_str(out.get(key)).trim().to_string();
                let sp = split_slash(&val);
                if sp.is_empty() {
                    parts.push(format!("<p>{}：{}</p>", esc(label), esc(&val)));
                } else {
                    let items: String = sp.iter().map(|p| format!("<li>{}</li>", esc(p))).collect();
                    parts.push(format!("<p>{}：</p><ul>{items}</ul>", esc(label)));
                }
            }
            Kind::Mark => {
                let v = out.get(key).cloned().unwrap_or(Value::Null);
                let mark = js_str(v.get("mark"));
                let mark = if mark.is_empty() {
                    "不明".to_string()
                } else {
                    mark
                };
                let naiyou = js_str(v.get("naiyou")).trim().to_string();
                let q = js_str(v.get("quote")).trim().to_string();
                let mut line = format!("<p>{}：<b>{}</b>", esc(label), esc(&mark));
                if !naiyou.is_empty() {
                    line += &format!("　{}", esc(&naiyou));
                }
                if !q.is_empty() {
                    line += &format!("<br><span style='color:#7c98b6'>　「{}」</span>", esc(&q));
                }
                line += "</p>";
                parts.push(line);
            }
        }
    }
    let uuid12: String = row.uuid.chars().take(12).collect();
    let mut src = vec![
        format!("出所: Zoom録画 {}（uuid {}…）", esc(&when), esc(&uuid12)),
        format!("／文字起こし {}字", comma(row.vtt_chars)),
    ];
    if !confidence.is_empty() {
        src.push(format!(
            "取引の特定: {}（{}）",
            esc(confidence),
            esc(reason)
        ));
    }
    src.push(format!(
        "自動生成 {}／〇×の引用は文字起こし原文と機械照合済み",
        esc(if model.is_empty() { M3_MODEL } else { model })
    ));
    if !lang_dropped.is_empty() {
        src.push(format!(
            "日本語以外の文字が混ざったため載せていない項目: {}",
            esc(&lang_dropped.join("、"))
        ));
    }
    parts.push(format!(
        "<hr><p style='color:#7c98b6;font-size:11px'>{}</p>",
        src.join("<br>")
    ));
    parts.concat()
}

/// 前段の結果を状態シートに残す形 (45,000 字を超えたら縮める。`saveStage1Gas_`)
pub fn stage1_for_sheet(s1: &Value) -> String {
    let txt = serde_json::to_string(s1).unwrap_or_default();
    if js_len(&txt) <= 45000 {
        return txt;
    }
    let corrections: Vec<Value> = s1
        .get("corrections")
        .and_then(Value::as_array)
        .map(|a| a.iter().take(30).cloned().collect())
        .unwrap_or_default();
    serde_json::to_string(&json!({
        "speakers": s1.get("speakers").cloned().unwrap_or(Value::Null),
        "main_speaker": s1.get("main_speaker").cloned().unwrap_or(Value::Null),
        "customer_company": s1.get("customer_company").cloned().unwrap_or(Value::Null),
        "corrections": corrections,
    }))
    .unwrap_or_default()
}
