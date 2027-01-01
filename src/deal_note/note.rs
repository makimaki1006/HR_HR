//! 商談後メモのプロンプト・応答の判定・引用の照合・日本語以外の検査・HTML の組み立て。
//! 本番の GAS (`NoteFormat.gs` / `M3Gateway.gs`、2026-12-06 に clasp pull した版) をそのまま移したもの。
//! プロンプトと出力指示の文は GAS から機械的に書き出した `prompts/*.txt` を使う (一字一句同じ)。

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Map, Value};
use unicode_normalization::UnicodeNormalization;

pub const M3_MODEL: &str = "MiniMax-M3";
/// 考えるうちに出力の上限に達した
pub const AI_CUT: &str = "出力が上限で切れた(思考が長すぎ)";
/// 最後まで書いたが JSON が壊れている
pub const AI_NOT_JSON: &str = "JSONを取り出せない";
/// 長く待ったあとで応答が途切れた
pub const AI_BROKEN: &str = "応答が途中で切れた";

/// 1 回に何分もかかる失敗 (同じ頼み方を何度も繰り返さない)
pub fn ai_slow(err: &str) -> bool {
    [AI_CUT, AI_BROKEN, AI_NOT_JSON].contains(&err)
}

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

/// 少しずつ届く応答 (`data: {...}` の行) を、届いた分から読んでつなぐ。
/// 読んだ行は捨て、文・終わりの理由・エラーの行だけを持つ
#[derive(Default)]
pub struct StreamJoin {
    /// まだ行の終わりまで届いていない分
    rest: Vec<u8>,
    content: String,
    finish: Option<String>,
    seen: bool,
    /// 終わりの理由より前に届いた、最後のエラーの行
    error: Option<String>,
    /// `data:` でない行 (1 つの JSON で返るエラーなど)
    plain: String,
}

impl StreamJoin {
    pub fn push(&mut self, chunk: &[u8]) {
        let mut chunk = chunk;
        while let Some(i) = chunk.iter().position(|b| *b == b'\n') {
            self.rest.extend_from_slice(&chunk[..i]);
            let line = std::mem::take(&mut self.rest);
            self.line(&String::from_utf8_lossy(&line));
            chunk = &chunk[i + 1..];
        }
        self.rest.extend_from_slice(chunk);
    }

    fn line(&mut self, line: &str) {
        let line = line.trim();
        let Some(data) = line.strip_prefix("data:") else {
            if !line.is_empty() {
                self.plain.push_str(line);
                self.plain.push('\n');
            }
            return;
        };
        let Ok(event) = serde_json::from_str::<Value>(data.trim()) else {
            return;
        };
        let failed = event.get("error").is_some_and(|e| !e.is_null())
            || event
                .pointer("/base_resp/status_code")
                .and_then(Value::as_i64)
                .is_some_and(|c| c != 0);
        if failed && self.finish.is_none() {
            self.error = Some(event.to_string());
        }
        let Some(c) = event.pointer("/choices/0") else {
            return;
        };
        self.seen = true;
        if let Some(t) = c.pointer("/delta/content").and_then(Value::as_str) {
            self.content.push_str(t);
        }
        if let Some(f) = c.get("finish_reason").and_then(Value::as_str) {
            self.finish = Some(f.to_string());
        }
    }

    /// (まとめて返る形に直した応答, 途中で届いたエラーの行)。`data:` の行が無ければ、届いたまま返す
    pub fn end(mut self) -> (String, Option<String>) {
        let rest = std::mem::take(&mut self.rest);
        self.line(&String::from_utf8_lossy(&rest));
        if self.seen {
            let text = json!({"choices": [{
                "message": {"content": self.content}, "finish_reason": self.finish,
            }]})
            .to_string();
            return (text, self.error);
        }
        (self.error.unwrap_or(self.plain), None)
    }
}

pub enum Judged {
    Ok(Value),
    Fail {
        err: String,
        /// 次に送る本文。None なら同じ本文でもう一度
        retry_body: Option<String>,
    },
}

/// `judgeLlmResponse_`
pub fn judge_response(text: &str, body: &str, keys: &[&str]) -> Judged {
    let fail = |err: &str, retry_body: Option<String>| Judged::Fail {
        err: err.into(),
        retry_body,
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
        return match choice.get("finish_reason").and_then(Value::as_str) {
            Some("length") => fail(AI_CUT, None),
            Some(_) => fail(AI_NOT_JSON, None),
            None => fail(AI_BROKEN, None),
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
    Judged::Ok(obj)
}

/// 出力の上限 (考える部分を含む)。GAS と同じ 24,000 では、考える部分が 25,000 を超えて切れる録画があった (2026-12-27 計測)
const M3_MAX_TOKENS: u32 = 64000;

/// MiniMax に送る JSON。長い応答の途中で接続が切れないよう、少しずつ受け取る (stream)。思考の指定は送らない
pub fn m3_payload(content: &str) -> Value {
    json!({
        "model": M3_MODEL,
        "max_tokens": M3_MAX_TOKENS,
        "stream": true,
        "temperature": 0.0,
        "messages": [{"role": "user", "content": content}],
        "response_format": {"type": "json_object"},
    })
}

// ─── 日本語以外の混入 (2026-11-09 に GAS へ足されたもの) ─────────────

/// 英字のままでよい語 (小文字で比べる)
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
    // 略語・媒体名・一般的なサービス名 (2026-12-27 追加)
    "ai",
    "hr",
    "it",
    "pc",
    "hp",
    "lp",
    "pr",
    "dm",
    "cm",
    "tv",
    "cc",
    "fb",
    "id",
    "qr",
    "km",
    "kg",
    "mb",
    "cv",
    "cvr",
    "ctr",
    "cpa",
    "cpc",
    "pv",
    "uu",
    "roi",
    "ng",
    "ok",
    "go",
    "stop",
    "mtg",
    "tel",
    "fax",
    "faq",
    "pdca",
    "ojt",
    "dx",
    "rpa",
    "ats",
    "erp",
    "sfa",
    "ses",
    "oem",
    "odm",
    "iot",
    "led",
    "nc",
    "cnc",
    "cad",
    "cam",
    "dtp",
    "ec",
    "ux",
    "ui",
    "gw",
    "pl",
    "bs",
    "vs",
    "npo",
    "btob",
    "btoc",
    "spi",
    "toeic",
    "jlpt",
    "api",
    "app",
    "sa",
    "seo",
    "meo",
    "standard",
    "premium",
    "trial",
    "light",
    "basic",
    "sponsored",
    "offer",
    "direct",
    "scout",
    "box",
    "job",
    "jobs",
    "work",
    "next",
    "air",
    "plex",
    "search",
    "ads",
    "driver",
    "drive",
    "meet",
    "map",
    "maps",
    "form",
    "forms",
    "max",
    "com",
    "jp",
    "co",
    "net",
    "www",
    "outlook",
    "word",
    "powerpoint",
    "wordpress",
    "cloudsign",
    "docusign",
    "smarthr",
    "salesforce",
    "freee",
    "sansan",
    "notion",
    "trello",
    "canva",
    "figma",
    "chatgpt",
    "gemini",
    "copilot",
    "openai",
    "microsoft",
    "apple",
    "iphone",
    "android",
    "windows",
    "mac",
    "amazon",
    "aws",
    "twitter",
    "threads",
    "townwork",
    "mynavi",
    "rikunabi",
    "recruit",
    "openwork",
    "stanby",
    "timee",
    "dip",
    "adecco",
    "jac",
    "cookbiz",
    "green",
    "findout",
    "hirect",
    "hatena",
    "indeedplus",
    "ambi",
    "techno",
    "pasona",
    "manpower",
    "randstad",
    "white",
    "blue",
    "corner",
    "licroji",
];
static FOREIGN_SCRIPT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\x{1100}-\x{11FF}\x{3130}-\x{318F}\x{A960}-\x{A97F}\x{AC00}-\x{D7FF}\x{0400}-\x{04FF}\x{0E00}-\x{0E7F}\x{0600}-\x{06FF}\x{0900}-\x{097F}\x{00C0}-\x{00D6}\x{00D8}-\x{00F6}\x{00F8}-\x{024F}]").unwrap()
});
// アクセント付きのラテン文字・キリル文字を含む語 (人名・会社名のことがある)
static NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{Latin}\p{Cyrillic}]+").unwrap());
static URL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"https?://\S+").unwrap());
// JS の \w は ASCII だけ
static MAIL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z0-9_.+-]+@[A-Za-z0-9_.-]+").unwrap());
static WORD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z]+").unwrap());

// 日本の字だけで書かれた中国語の語
static ZH_WORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"公司|或是|搭理|没有|以及|而且|如果|可以|之后|流程|情况|制造|其他|并且|因此|渠道|你",
    )
    .unwrap()
});
// 上の語を含む日本語の並び (「許可以外」の「可以」、「物流程度」の「流程」など)。先に外してから探す
const JA_AROUND_ZH: &[&str] = &[
    "許可以外",
    "許可以前",
    "許可以上",
    "許可以降",
    "認可以外",
    "認可以前",
    "認可以上",
    "認可以降",
    "物流程度",
    "交流程度",
    "合流程度",
    "体制造",
    "暗渠道",
];
// 「〜是」。直後が 正・非・認・政 なら日本語 (是正・是非・是認・是政)
static ZH_SHI_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[不都的就也但而]是").unwrap());

/// 混ざった語。sure = 日本語の文には出ない字・語 (作り直しても同じなら載せない)。
/// sure でない英字は、本物のサービス名のことがある
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mixed {
    pub frag: String,
    pub sure: bool,
}

/// 同じ語は 1 回だけ載せる
fn add_mixed(out: &mut Vec<Mixed>, frag: &str, sure: bool) {
    if !out.iter().any(|m| m.frag == frag) {
        out.push(Mixed {
            frag: frag.to_string(),
            sure,
        });
    }
}

/// 文章に混ざった日本語以外を全部返す (同じ語は 1 回)
pub fn mixed_words(text: &str, source: &str) -> Vec<Mixed> {
    let t: String = text.nfkc().collect();
    let src: String = source.nfkc().collect();
    let src_lower = src.to_lowercase();
    // 短い語は、別の語の一部に当たらないように語ごとに比べる
    let src_words: HashSet<&str> = WORD_RE.find_iter(&src_lower).map(|m| m.as_str()).collect();
    let mut out: Vec<Mixed> = Vec::new();
    // a. 日本語に無い字。アクセント付きのラテン文字・キリル文字は、同じ語が原文にあれば残す (ほかの字は原文にあっても混ざり)
    let src_names: HashSet<&str> = NAME_RE.find_iter(&src_lower).map(|m| m.as_str()).collect();
    let kept = NAME_RE.replace_all(&t, |c: &regex::Captures| {
        if src_names.contains(c[0].to_lowercase().as_str()) {
            String::new()
        } else {
            c[0].to_string()
        }
    });
    for m in FOREIGN_SCRIPT.find_iter(&kept) {
        add_mixed(&mut out, m.as_str(), true);
    }
    // b. CP932 で表せない漢字
    for c in t.chars() {
        if !('\u{3400}'..='\u{9FFF}').contains(&c) || src.contains(c) {
            continue;
        }
        let mut buf = [0u8; 4];
        let one: &str = c.encode_utf8(&mut buf);
        if encoding_rs::SHIFT_JIS.encode(one).2 {
            add_mixed(&mut out, one, true);
        }
    }
    // c. 日本の字だけで書かれた中国語の語
    let t_zh = JA_AROUND_ZH
        .iter()
        .fold(t.clone(), |acc, w| acc.replace(w, "　"));
    for m in ZH_WORD_RE.find_iter(&t_zh) {
        if !src.contains(m.as_str()) {
            add_mixed(&mut out, m.as_str(), true);
        }
    }
    for m in ZH_SHI_RE.find_iter(&t_zh) {
        let after = t_zh.get(m.end()..).unwrap_or("");
        if matches!(after.chars().next(), Some('正' | '非' | '認' | '政')) {
            continue;
        }
        if !src.contains(m.as_str()) {
            add_mixed(&mut out, m.as_str(), true);
        }
    }
    // d. 意味の無い英字 (URL とメールアドレスは除く)
    let bare = URL_RE.replace_all(&t, " ");
    let bare = MAIL_RE.replace_all(&bare, " ");
    for m in WORD_RE.find_iter(&bare) {
        let w = m.as_str();
        if w.len() < 2 {
            continue;
        }
        let lower = w.to_lowercase();
        let in_source =
            src_words.contains(lower.as_str()) || (w.len() >= 4 && src_lower.contains(&lower));
        if in_source || LANG_ALLOWED_WORDS.contains(&lower.as_str()) {
            continue;
        }
        let sure = w.len() >= 4 && w.starts_with(|c: char| c.is_ascii_lowercase());
        add_mixed(&mut out, w, sure);
    }
    out
}

/// 文章に日本語以外が混ざっていれば、その一部を返す (`findForeign_`)
pub fn find_foreign(text: &str, source: &str) -> Option<String> {
    let found = mixed_words(text, source);
    found
        .iter()
        .find(|m| m.sure)
        .or_else(|| found.first())
        .map(|m| m.frag.clone())
}

pub struct Foreign {
    pub key: &'static str,
    pub label: &'static str,
    pub kind: Kind,
    pub mixed: Vec<Mixed>,
    /// 〇×項目の判定。作り直した文が判定と食い違わないように渡す
    pub mark: String,
}

/// 後段の出力のうち LLM が書いた文 (text 項目・mark の naiyou) を検査する
pub fn foreign_in_note(out: &Value, transcript: &str) -> Vec<Foreign> {
    let mut found = Vec::new();
    if !out.is_object() {
        return found;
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
        let mixed = mixed_words(&text, transcript);
        if !mixed.is_empty() {
            found.push(Foreign {
                key,
                label,
                kind,
                mixed,
                mark: js_str(out.get(key).and_then(|v| v.get("mark"))),
            });
        }
    }
    found
}

static MARK_HEAD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*「?(?:〇|×|不明)」?\s*[。．.:：、]\s*").unwrap());

/// 2 つ以上の項目に出てくる英字 (大文字で始まる語)。崩れた英字はほぼ 1 か所だけなので、本物の名前とみなす
pub fn repeated_words(out: &Value, source: &str) -> Vec<String> {
    let mut seen: Vec<(String, usize)> = Vec::new();
    for f in foreign_in_note(out, source) {
        let mut here: Vec<String> = f
            .mixed
            .iter()
            .filter(|m| !m.sure && m.frag.starts_with(|c: char| c.is_ascii_uppercase()))
            .map(|m| m.frag.to_lowercase())
            .collect();
        here.sort_unstable();
        here.dedup();
        for w in here {
            match seen.iter_mut().find(|(s, _)| *s == w) {
                Some((_, n)) => *n += 1,
                None => seen.push((w, 1)),
            }
        }
    }
    seen.into_iter()
        .filter(|(_, n)| *n >= 2)
        .map(|(w, _)| w)
        .collect()
}

/// 混ざった項目だけを書き直させる本文 (body = 後段に送った本文)
pub fn redo_body(body: &str, found: &[Foreign]) -> String {
    let mut s = String::from(body);
    s.push_str(
        "\n\n【作り直し】前回の出力では、次の項目に中国語・韓国語の字や、意味の無い英字が混ざっていた。今回は次のキーだけの JSON を出力する。ほかのキーは出力しない。値はどれも文字列。\n説明の文は自然な日本語だけで書く。英字は、文字起こしに出てくる会社名・サービス名・略語だけ使ってよい。その話が出ていなければ空文字にする。\nキーが 1 つでも、文だけを書かずに必ず { } の JSON で出力する。\n{\n",
    );
    for x in found {
        // 混ざった語そのものは書かない (まねさせないため)
        let mut tail = String::new();
        if x.kind == Kind::Mark {
            tail = format!(
                " の判定が「{}」になる理由を1〜2文で。判定の記号と発言の引用は書かない",
                x.mark
            );
        }
        s.push_str(&format!(
            "  \"{}\": \"string\"  // {}{}\n",
            x.key, x.label, tail
        ));
    }
    s.push('}');
    s
}

/// 作り直した項目を取り込む。きれいになった項目は置き換える。返すのは、2 回とも同じに出た英字 (本物の名前とみなす語)
pub fn take_redo(out: &mut Value, redo: &Value, found: &[Foreign], source: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let Some(obj) = out.as_object_mut() else {
        return names;
    };
    for x in found {
        let new_text = match redo.get(x.key) {
            Some(v) if v.is_object() => js_str(v.get("naiyou")),
            Some(v) => js_str(Some(v)),
            None => String::new(),
        };
        // 判定の記号を書き写していたら外す
        let new_text = match x.kind {
            Kind::Mark => MARK_HEAD.replace(&new_text, "").into_owned(),
            _ => new_text,
        };
        if new_text.trim().is_empty() {
            continue;
        }
        let mixed = mixed_words(&new_text, source);
        // 前回と同じ英字だけなら本物の名前とみなす
        let same = !mixed.is_empty()
            && mixed
                .iter()
                .all(|m| !m.sure && x.mixed.iter().any(|p| p.frag.eq_ignore_ascii_case(&m.frag)));
        if !mixed.is_empty() && !same {
            continue;
        }
        match x.kind {
            Kind::Mark => {
                if let Some(Value::Object(m)) = obj.get_mut(x.key) {
                    m.insert("naiyou".into(), json!(new_text));
                }
            }
            Kind::Text => {
                obj.insert(x.key.into(), json!(new_text));
            }
            Kind::Head => {}
        }
        for m in &mixed {
            if !names.iter().any(|n| n.eq_ignore_ascii_case(&m.frag)) {
                names.push(m.frag.clone());
            }
        }
    }
    names
}

/// 書き込む直前の最後の関門。混ざった項目はその項目だけ空にし、外した項目のラベルを返す (`dropForeign_`)
pub fn drop_foreign(out: &mut Value, transcript: &str) -> Vec<String> {
    let found = foreign_in_note(out, transcript);
    let mut dropped = Vec::new();
    for x in found {
        if let Some(obj) = out.as_object_mut() {
            if let Some(Value::Object(m)) = obj.get_mut(x.key) {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sure(frag: &str) -> Mixed {
        Mixed {
            frag: frag.into(),
            sure: true,
        }
    }

    fn maybe(frag: &str) -> Mixed {
        Mixed {
            frag: frag.into(),
            sure: false,
        }
    }

    #[test]
    fn 少しずつ届く応答をどこで切れてもつなぐ() {
        let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"架空の\"}}]}\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"会話\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]";
        for size in [1, 7, 4096] {
            let mut s = StreamJoin::default();
            sse.as_bytes().chunks(size).for_each(|c| s.push(c));
            let (text, error) = s.end();
            let v: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(v["choices"][0]["message"]["content"], "架空の会話");
            assert_eq!(v["choices"][0]["finish_reason"], "stop");
            assert_eq!(error, None);
        }
        // まとめて返るエラーはそのまま
        let mut s = StreamJoin::default();
        s.push(b"{\"error\":{}}");
        assert_eq!(s.end(), ("{\"error\":{}}\n".to_string(), None));
    }

    #[test]
    fn 混ざった語を見つける() {
        assert_eq!(mixed_words("グループ公司在の担当", ""), vec![sure("公司")]);
        assert_eq!(mixed_words("高い或是予算", ""), vec![sure("或是")]);
        assert_eq!(mixed_words("掲載Svcceき", ""), vec![maybe("Svcce")]);
        assert_eq!(mixed_words("円_REST", ""), vec![maybe("REST")]);
        assert_eq!(mixed_words("比较する", ""), vec![sure("较")]);
        assert_eq!(mixed_words("社内回UJ", ""), vec![maybe("UJ")]);
    }

    #[test]
    fn 混ざっていない文は見つけられない() {
        assert!(mixed_words("IndeedとnoteとZoomを利用", "").is_empty());
        assert!(mixed_words("東京都是正の指導", "").is_empty());
        // 日本語の並びに中国語の語の字が入っているもの (確かめの反例)
        for ok in [
            "建設業の許可以外に",
            "認可以前の手続き",
            "許可以上の",
            "認可以降は",
            "物流程度の規模",
            "交流程度です",
            "体制造りを進める",
            "東京都是政の営業所",
            "暗渠道路の工事",
        ] {
            assert!(mixed_words(ok, "").is_empty(), "{ok}");
        }
        // 中国語の語そのものは、今までどおり見つける
        assert_eq!(mixed_words("可以使用", ""), vec![sure("可以")]);
        assert_eq!(mixed_words("採用流程", ""), vec![sure("流程")]);
        assert!(mixed_words("目的是認", "").is_empty());
        assert!(mixed_words("髙橋様・山﨑様", "").is_empty());
        assert!(mixed_words("Kazamidori社の案件", "文字起こしに kazamidori がある").is_empty());
        // 参加者名・会社名などにそのままある語は残す。無い語・一部だけ同じ語は混ざり
        assert!(mixed_words("Zoëlla様とЛира社", "参加者 ZOËLLA / Лира").is_empty());
        assert_eq!(mixed_words("Zoë様", "参加者 Zoëlla"), vec![sure("ë")]);
    }

    #[test]
    fn 作り直した項目を取り込む() {
        // きれいになった項目は置き換わる (Mark は naiyou だけ)
        let mut out = json!({
            "kadai": "掲載Svcceきの課題",
            "d_iine": {"mark": "〇", "naiyou": "高い或是予算の話", "quote": "予算の話"},
        });
        let found = foreign_in_note(&out, "");
        let redo = json!({
            "kadai": "掲載媒体の課題",
            "d_iine": {"naiyou": "予算の話"},
        });
        assert!(take_redo(&mut out, &redo, &found, "").is_empty());
        assert_eq!(out["kadai"], json!("掲載媒体の課題"));
        assert_eq!(out["d_iine"]["naiyou"], json!("予算の話"));
        assert_eq!(out["d_iine"]["mark"], json!("〇"));
        assert_eq!(out["d_iine"]["quote"], json!("予算の話"));

        // 同じ英字が 2 回出たら本物の名前として採る
        let mut out = json!({"kadai": "掲載Svcceきの課題"});
        let found = foreign_in_note(&out, "");
        let redo = json!({"kadai": "Svcce掲載の課題"});
        assert_eq!(
            take_redo(&mut out, &redo, &found, ""),
            vec!["Svcce".to_string()]
        );
        assert_eq!(out["kadai"], json!("Svcce掲載の課題"));

        // 別の英字なら元のまま
        let mut out = json!({"kadai": "掲載Svcceきの課題"});
        let found = foreign_in_note(&out, "");
        let redo = json!({"kadai": "Hoshino掲載の課題"});
        assert!(take_redo(&mut out, &redo, &found, "").is_empty());
        assert_eq!(out["kadai"], json!("掲載Svcceきの課題"));
    }
}
