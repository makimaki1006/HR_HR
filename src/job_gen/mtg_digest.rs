//! 初回MTGの記録から、求人づくりに使う発言だけを原文のまま抜き出す (2026-12-15)。
//!
//! 求人自動作成 = 顧客からもらった求人 + 初回MTGの記録 → 求人の初稿。
//! 初回MTGの記録は人が画面に貼る (2026-12-15 ユーザー決定)。文字起こしは 1 時間で 2〜4 万字あり、
//! 工程①は原文の先頭 [`super::fact_extract`] の上限までしか読まない。そのまま顧客の求人の後ろに
//! 付けると MTG の話がほとんど切れるので、長い記録は求人に関わる発言だけを抜き出してから付ける。
//!
//! - 抜き出しは LLM、照合はコード: 引用が記録に一字一句あるものだけを残す (工程①と同じ考え方)。
//! - 短い記録 (メモなど) はそのまま使う。
//! - 顧客の求人と MTG の話の食い違いは、ここでは選ばない。両方を原文に残し、後の工程と人が確かめる。

use serde_json::{json, Value};

use super::fact_extract::normalize_text;

/// これ以下の記録は抜き出さずにそのまま使う (メモ・箇条書きを想定)。
pub const SHORT_LIMIT_CHARS: usize = 4000;
/// LLM に渡す記録の上限 (2 時間の会議でも収まる長さ)。
const TRANSCRIPT_LIMIT_CHARS: usize = 120_000;
/// 抜き書きの合計の上限。顧客の求人と合わせて工程①の上限に収める。
pub const DIGEST_MAX_CHARS: usize = 6000;
/// 照合に使う引用の最短 (短すぎる引用はどこにでも当たるので捨てる)。
const MIN_QUOTE_CHARS: usize = 10;

/// 原文に付けるときの見出し。
pub const BLOCK_HEADING: &str = "【初回MTGで話したこと】";

/// 抜き出す話題。見出しとして抜き書きに付ける。
pub(crate) const TOPICS: [&str; 10] = [
    "仕事内容",
    "給与・手当",
    "勤務時間・休日",
    "勤務地",
    "雇用形態・契約",
    "応募資格",
    "求める人物",
    "職場の様子・魅力",
    "採用の背景・課題",
    "求人で変えること",
];

pub fn build_prompt(transcript: &str) -> String {
    let truncated: String = transcript.chars().take(TRANSCRIPT_LIMIT_CHARS).collect();
    let topics = TOPICS.join(" / ");
    format!(
        "次は、採用支援の担当者と顧客企業の初回打ち合わせの記録です。\n\
この記録から、求人票を作るのに使える発言だけを抜き出してください。\n\
\n\
ルール:\n\
- quote は記録から一字一句そのまま抜き出す。要約・言い換え・つなぎ合わせは禁止。\n\
- 1 つの quote は記録の連続した一節にする (長くても 200 字まで)。\n\
- 顧客企業の側が言った事実・条件・希望を優先する。担当者の提案は、顧客が受け入れた発言があるときだけ入れる。\n\
- 雑談・あいさつ・日程調整・料金の話は入れない。\n\
- topic は次から選ぶ: {topics}\n\
- 多くても 40 件まで。JSONのみ出力。\n\
\n\
【打ち合わせの記録】\n\
{truncated}\n"
    )
}

pub fn response_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "items": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "topic": {"type": "string"},
                        "quote": {"type": "string"}
                    },
                    "required": ["topic", "quote"]
                }
            }
        },
        "required": ["items"]
    })
}

/// 抜き出しの結果。
#[derive(Debug, Clone, PartialEq)]
pub struct Digest {
    /// 原文に付ける本文 (見出しを含む)。
    pub text: String,
    /// 記録にあった引用の数。
    pub quoted: usize,
    /// 記録に無かった・短すぎた・重なった引用の数。
    pub dropped: usize,
    /// 長いので抜き出したか (false = そのまま使った)。
    pub shortened: bool,
}

/// 短い記録はそのまま原文に付ける形にする。
pub fn as_is(mtg: &str) -> Digest {
    Digest {
        text: format!("{BLOCK_HEADING}\n{}", mtg.trim()),
        quoted: 0,
        dropped: 0,
        shortened: false,
    }
}

/// LLM の応答を記録と照合して抜き書きにする。話題の並びは [`TOPICS`] の順、同じ話題の中は記録の順。
/// 各行の頭の話し手の名前 (「名前: 」) を除く。Zoom の文字起こしは発言ごとに名前が付くので、
/// 行をまたぐ引用は名前をはさんで記録と一致しなくなる。照合と抜き書きはこの形で行う。
pub(crate) fn strip_speakers(s: &str) -> String {
    s.lines()
        .map(|line| {
            let head: String = line.chars().take(31).collect();
            match head.find([':', '：']) {
                Some(i) if head[..i].chars().count() <= 30 && !head[..i].trim().is_empty() => {
                    let rest = &line[i..];
                    rest.trim_start_matches([':', '：']).trim_start()
                }
                _ => line,
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn verify(transcript: &str, raw: &Value) -> Digest {
    let norm = normalize_text(&strip_speakers(transcript));
    let items = raw
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut kept: Vec<(usize, usize, String, String)> = Vec::new();
    let mut dropped = 0;
    for item in &items {
        let quote = strip_speakers(item.get("quote").and_then(Value::as_str).unwrap_or(""))
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let qn = normalize_text(&quote);
        let pos = if qn.chars().count() >= MIN_QUOTE_CHARS {
            norm.find(&qn)
        } else {
            None
        };
        let Some(pos) = pos else {
            dropped += 1;
            continue;
        };
        if kept
            .iter()
            .any(|(_, _, _, q)| normalize_text(q).contains(&qn) || qn.contains(&normalize_text(q)))
        {
            dropped += 1;
            continue;
        }
        let topic = item
            .get("topic")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let rank = TOPICS
            .iter()
            .position(|t| *t == topic)
            .unwrap_or(TOPICS.len());
        let label = if rank < TOPICS.len() {
            topic
        } else {
            "その他"
        }
        .to_string();
        kept.push((rank, pos, label, quote));
    }
    kept.sort_by_key(|(rank, pos, _, _)| (*rank, *pos));

    let mut text = String::from(BLOCK_HEADING);
    let mut quoted = 0;
    let mut current = String::new();
    for (_, _, label, quote) in &kept {
        let mut add = String::new();
        if *label != current {
            add.push_str(&format!("\n■{label}"));
        }
        add.push_str(&format!("\n・{quote}"));
        if text.chars().count() + add.chars().count() > DIGEST_MAX_CHARS {
            dropped += 1;
            continue;
        }
        text.push_str(&add);
        current = label.clone();
        quoted += 1;
    }
    Digest {
        text,
        quoted,
        dropped,
        shortened: true,
    }
}
