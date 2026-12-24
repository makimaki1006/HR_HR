//! C6: メール 1 通の種類と MTG の日付を MiniMax で新しく読む (非公開リポジトリの `llm_kind.read_changed`・`read_mail`)。
//!
//! - 夜の更新で本文を読み直したメールのうち、前の夜の読み (`_llm`) と件名・本文が同じでないものだけを読む。
//! - 指示の文と答えの形は Python が作った文をそのまま置く (`llm_prompt.txt`・`llm_schema.txt`)。
//! - 答えの形が崩れていれば、理由を示して 1 回だけ読み直す。読めなければ決まりの読みのまま (`_llm` を付けない)。
//! - 1 晩に読むのは `CONSULTING_MAIL_LLM_LIMIT` 通まで (既定 5000)。10 通続けて読めなければ残りは読まない。
//! - 本文は残さない。結果 (種類・MTG の日・次回の日・版・印) だけを `_llm` に入れる。

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use chrono::{Duration as Days, NaiveDate};
use futures::StreamExt;
use serde_json::{json, Map, Value};

use super::text::parse_ts;
use crate::consulting_sync::ai::MiniMax;

pub const PROMPT: &str = include_str!("llm_prompt.txt");
pub const INSTRUCTION: &str = include_str!("llm_schema.txt");
const KINDS: [&str; 6] = [
    "MTG実施",
    "MTG予定",
    "MTG候補",
    "MTG取り下げ",
    "応募の報告",
    "出さない",
];
pub(crate) const VERSION: i64 = 1;
const MAX_BODY: usize = 12000;
const TIMEOUT: Duration = Duration::from_secs(300);
const STOP_AFTER_FAILURES: usize = 10;
pub const WORKERS: usize = 4;

/// 1 晩に読む数 (`CONSULTING_MAIL_LLM_LIMIT`、既定 5000)
pub fn night_limit() -> usize {
    std::env::var("CONSULTING_MAIL_LLM_LIMIT")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(5000)
}

/// 読むメール 1 通
pub struct Mail<'a> {
    pub id: &'a str,
    pub subject: &'a str,
    pub text: &'a str,
    pub ts: &'a str,
    pub direction: &'a str,
}

fn sent_date(ts: &str) -> Option<NaiveDate> {
    parse_ts(ts).map(|t| t.date_naive())
}

/// 指示の文に付けるメール (Python の `mail_text`)
pub fn mail_text(m: &Mail) -> String {
    let sent = sent_date(m.ts)
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_default();
    let side = if m.direction == "EMAIL" {
        "送った"
    } else {
        "受けた"
    };
    let head = format!("件名: {}\n送信: {sent} ({side})\n\n", m.subject);
    format!("{head}{}", m.text).chars().take(MAX_BODY).collect()
}

/// Python 3.11 の `date.fromisoformat` (年月日・年月日を続けた形・週の形)
fn iso_date(s: &str) -> Option<NaiveDate> {
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return (s.len() == 10).then_some(d);
    }
    if s.len() == 8 && s.bytes().all(|b| b.is_ascii_digit()) {
        return NaiveDate::parse_from_str(s, "%Y%m%d").ok();
    }
    // 2026-W52-5 / 2026W525
    let w = s.replace('-', "");
    if w.len() == 8 && w.as_bytes().get(4) == Some(&b'W') {
        let y: i32 = w[..4].parse().ok()?;
        let wk: u32 = w[5..7].parse().ok()?;
        let wd: u32 = w[7..8].parse().ok()?;
        let wd = chrono::Weekday::try_from(u8::try_from(wd.checked_sub(1)?).ok()?).ok()?;
        return NaiveDate::from_isoywd_opt(y, wk, wd);
    }
    None
}

/// 送信日の 60 日前〜1 年後の日だけ通す (Python の `_date`)
fn date_of(v: Option<&Value>, sent: Option<NaiveDate>) -> String {
    let s = match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(x) => crate::consulting_sync::pyfmt::py_flat(x),
    };
    let head: String = s.trim().chars().take(10).collect();
    let Some(d) = iso_date(&head) else {
        return String::new();
    };
    if let Some(sent) = sent {
        if !(sent - Days::days(60) <= d && d <= sent + Days::days(365)) {
            return String::new();
        }
    }
    d.format("%Y-%m-%d").to_string()
}

/// 答えの形を確かめてそろえる (Python の `check`)
pub fn check(
    obj: &Map<String, Value>,
    sent: Option<NaiveDate>,
) -> Result<Map<String, Value>, String> {
    let kind = match obj.get("kind") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Bool(false)) => String::new(),
        Some(x) => crate::consulting_sync::pyfmt::py_flat(x).trim().to_string(),
    };
    if !KINDS.contains(&kind.as_str()) {
        let head: String = kind.chars().take(20).collect();
        return Err(format!("kind が選択肢外({head})"));
    }
    let mtg = date_of(obj.get("mtg_date"), sent);
    let next = date_of(obj.get("next_planned"), sent);
    if (kind == "MTG実施" || kind == "MTG予定") && mtg.is_empty() {
        return Err(format!("{kind} なのに日付が無い"));
    }
    if kind == "MTG実施" {
        if let Some(sent) = sent {
            if mtg > sent.format("%Y-%m-%d").to_string() {
                return Err("MTG実施 なのに送信日より後の日付".into());
            }
        }
    }
    let mut out = Map::new();
    out.insert("kind".into(), json!(kind));
    out.insert("mtg_date".into(), json!(mtg));
    out.insert("next_planned".into(), json!(next));
    out.insert("v".into(), json!(VERSION));
    Ok(out)
}

/// やり直しの一言 (Python の `RETRY_NOTE`)
fn retry_note(why: &str) -> String {
    format!(
        "\n\n【やり直し】前回の出力は「{why}」のため使えなかった。kind は次のどれか 1 つをそのまま書く: {}。日付は YYYY-MM-DD か空文字。",
        KINDS.join(" / ")
    )
}

/// 1 通を読む (Python の `read_mail`。形が崩れていれば 1 回だけ読み直す)
pub async fn read_mail(mm: &MiniMax, m: &Mail<'_>) -> Option<Map<String, Value>> {
    let sent = sent_date(m.ts);
    let mut note = String::new();
    for _ in 0..2 {
        let prompt = format!("{PROMPT}{}{note}", mail_text(m));
        let got = mm
            .call_checked(
                &prompt,
                INSTRUCTION,
                &["kind", "mtg_date", "next_planned"],
                TIMEOUT,
            )
            .await;
        // Python の check は None を「JSONでない」とする
        let r = match &got {
            Some(o) => check(o, sent),
            None => Err("JSONでない".into()),
        };
        match r {
            Ok(o) => return Some(o),
            Err(why) => note = retry_note(&why),
        }
    }
    None
}

/// 件名と本文の印 (Python の `llm_kind.body_hash`)
pub fn body_hash(subject: &str, text: &str) -> String {
    use sha2::{Digest, Sha256};
    let d = Sha256::digest(format!("{subject}\n{text}").as_bytes());
    d.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// 読む: (メールの id, `_llm`)。読めなかったメールは入らない。並列は `WORKERS` 本
pub async fn read_changed(mm: &MiniMax, todo: &[Mail<'_>]) -> Vec<(String, Value)> {
    let in_a_row = AtomicUsize::new(0);
    let stopped = AtomicBool::new(false);
    let mut out = Vec::new();
    let mut stream = futures::stream::iter(todo.iter())
        .map(|m| {
            let in_a_row = &in_a_row;
            let stopped = &stopped;
            async move {
                if stopped.load(Ordering::Relaxed) || !mm.ok().await {
                    return None;
                }
                let got = read_mail(mm, m).await;
                if got.is_some() {
                    in_a_row.store(0, Ordering::Relaxed);
                } else if in_a_row.fetch_add(1, Ordering::Relaxed) + 1 >= STOP_AFTER_FAILURES
                    && !stopped.swap(true, Ordering::Relaxed)
                {
                    tracing::warn!(
                        "consulting sync: メールの読み取り: {STOP_AFTER_FAILURES} 通続けて読めなかったので、残りは決まりの読みのままにします"
                    );
                }
                got.map(|mut g| {
                    g.insert("hash".into(), json!(body_hash(m.subject, m.text)));
                    (m.id.to_string(), Value::Object(g))
                })
            }
        })
        .buffered(WORKERS);
    while let Some(r) = stream.next().await {
        out.extend(r);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn o(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn 答えの形の決まりはpythonと同じ() {
        let sent = NaiveDate::from_ymd_opt(2026, 12, 10);
        let ok = check(
            &o(json!({"kind": "MTG予定", "mtg_date": "2026-12-15", "next_planned": ""})),
            sent,
        )
        .unwrap();
        assert_eq!(ok["mtg_date"], "2026-12-15");
        assert_eq!(ok["v"], 1);
        assert_eq!(
            check(&o(json!({"kind": "MTG予定", "mtg_date": ""})), sent).unwrap_err(),
            "MTG予定 なのに日付が無い"
        );
        assert_eq!(
            check(
                &o(json!({"kind": "MTG実施", "mtg_date": "2026-12-11"})),
                sent
            )
            .unwrap_err(),
            "MTG実施 なのに送信日より後の日付"
        );
        assert_eq!(
            check(&o(json!({"kind": "面談"})), sent).unwrap_err(),
            "kind が選択肢外(面談)"
        );
        // 送信日の 60 日前より前・1 年後より後は空
        let far = check(
            &o(json!({"kind": "出さない", "mtg_date": "2026-09-01", "next_planned": "20261220"})),
            sent,
        )
        .unwrap();
        assert_eq!(far["mtg_date"], "");
        assert_eq!(far["next_planned"], "2026-12-20");
        assert_eq!(date_of(Some(&json!("2026-W52-5")), None), "2026-12-25");
        assert_eq!(
            date_of(Some(&json!("2026-12-25T10:00")), None),
            "2026-12-25"
        );
    }

    #[test]
    fn メールの文は件名と送信日と向きを頭に付ける() {
        let m = Mail {
            id: "1",
            subject: "件名",
            text: "本文",
            ts: "2026-12-24T16:00:00Z",
            direction: "EMAIL",
        };
        assert_eq!(
            mail_text(&m),
            "件名: 件名\n送信: 2026-12-25 (送った)\n\n本文"
        );
        assert_eq!(body_hash("a", "b").len(), 16);
    }
}
