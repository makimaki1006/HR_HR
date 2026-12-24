//! メールが MTG の日に添えた時刻 (Python の `consulting_mtg_mail/mail_times.py`)。
//! 日付のすぐ後に書いた時刻だけを取り、そのメール自身が予定・候補と読んだ日に限る。

use std::sync::LazyLock;

use chrono::{Duration, NaiveDate};
use fancy_regex::Regex;
use serde_json::Value;

use super::text::{before_quote, char_pos, find_dates, head_chars, normalize, parse_ts};

fn rx(p: &str) -> Regex {
    Regex::new(p).expect("regex")
}

const BODY_CHARS: usize = 1500;
const DATE_TO_TIME: usize = 40;
const MAX_RANGE: i64 = 120;
const MAX_AHEAD: i64 = 90;

static TIME: LazyLock<Regex> = LazyLock::new(|| {
    rx(
        r"(?<![\d:])(?:(午前|午後)\s*)?(\d{1,2})\s*(?::\s*(\d{2})(?![\d:])|時(?!間)\s*(?:(\d{1,2})\s*分|(半))?)",
    )
});
static RELATIVE: LazyLock<Regex> = LazyLock::new(|| rx(r"(本日|今日|当日|明日|あす)"));
static RANGE_JOIN: LazyLock<Regex> =
    LazyLock::new(|| rx(r"^(?:\s*(?:[~～〜\-–ー]|から|より)\s*)$"));
static HEADER_TAIL: LazyLock<Regex> = LazyLock::new(|| rx(r"^[^\n]{0,40}(?:<[^>\n]*@|\S+@\S+)"));
static NOT_A_SLOT: LazyLock<Regex> = LazyLock::new(|| {
    rx(
        r"変更希望|変更をお願い|変更頂|変更いただ|入ってしまい|ずらし|キャンセル|ご都合がつ|難しく|面接|選考|応募者|ご応募|内定",
    )
});

fn ok(r: &Regex, s: &str) -> bool {
    r.is_match(s).unwrap_or(false)
}

/// 文字の位置 a..b の部分 (Python の `s[a:b]`)
fn sub(chars: &[char], a: usize, b: usize) -> String {
    let b = b.min(chars.len());
    if a >= b {
        return String::new();
    }
    chars[a..b].iter().collect()
}

/// [(日付, 0 時からの分)] (Python の `times_in`)
pub fn times_in(text: &str, base: NaiveDate) -> Vec<(NaiveDate, i64)> {
    let s = normalize(text);
    let chars: Vec<char> = s.chars().collect();
    let mut dates: Vec<(NaiveDate, usize)> = find_dates(&s, base)
        .into_iter()
        .map(|d| (d.0, d.2))
        .collect();
    for m in RELATIVE.find_iter(&s).flatten() {
        let add = if matches!(m.as_str(), "明日" | "あす") {
            1
        } else {
            0
        };
        dates.push((base + Duration::days(add), char_pos(&s, m.start())));
    }
    dates.sort_by_key(|d| d.1);
    let mut found: Vec<(usize, usize, i64)> = Vec::new();
    for c in TIME.captures_iter(&s).flatten() {
        let m0 = c.get(0).expect("m0");
        let g = |i: usize| c.get(i).map(|m| m.as_str());
        let Ok(mut hour) = g(2).unwrap_or("").parse::<i64>() else {
            continue;
        };
        let minute = if let Some(mm) = g(3) {
            mm.parse::<i64>().unwrap_or(0)
        } else if let Some(j) = g(4) {
            j.parse::<i64>().unwrap_or(0)
        } else if g(5).is_some() {
            30
        } else {
            0
        };
        if g(1) == Some("午後") && hour < 12 {
            hour += 12;
        }
        if (7..=21).contains(&hour) && minute <= 59 {
            let st = char_pos(&s, m0.start());
            let en = st + m0.as_str().chars().count();
            found.push((st, en, hour * 60 + minute));
        }
    }
    let mut out = Vec::new();
    for (i, &(start, end, minutes)) in found.iter().enumerate() {
        if i > 0 && ok(&RANGE_JOIN, &sub(&chars, found[i - 1].1, start)) {
            continue;
        }
        if ok(&HEADER_TAIL, &sub(&chars, end, end + 60)) {
            continue;
        }
        if i + 1 < found.len()
            && ok(&RANGE_JOIN, &sub(&chars, end, found[i + 1].0))
            && found[i + 1].2 - minutes > MAX_RANGE
        {
            continue;
        }
        let before = dates
            .iter()
            .rfind(|(_, pos)| *pos < start && start - *pos <= DATE_TO_TIME);
        if let Some((d, _)) = before {
            out.push((*d, minutes));
        }
    }
    out
}

/// 1 通の時刻。`r` はそのメールの読み (`extract`)。結果は `[["YYYY-MM-DD", 分], ...]`
pub fn mail_times(subject: &str, body: &str, ts: &str, r: Option<&Value>) -> Vec<(String, i64)> {
    let Some(r) = r else { return Vec::new() };
    let kind = r.get("kind").and_then(Value::as_str).unwrap_or("");
    if !matches!(kind, "planned" | "candidates")
        || r.get("resched").and_then(Value::as_bool).unwrap_or(false)
    {
        return Vec::new();
    }
    let Some(sent) = parse_ts(ts) else {
        return Vec::new();
    };
    let allowed: Vec<String> = if kind == "planned" {
        vec![r
            .get("date")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()]
    } else {
        r.get("candidates")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect()
    };
    let text = format!(
        "{}\n{}",
        subject,
        head_chars(&normalize(before_quote(body)), BODY_CHARS)
    );
    if ok(&NOT_A_SLOT, &text) {
        return Vec::new();
    }
    let sd = sent.date_naive();
    times_in(&text, sd)
        .into_iter()
        .filter(|(d, _)| {
            let n = (*d - sd).num_days();
            allowed.contains(&d.to_string()) && (-1..=MAX_AHEAD).contains(&n)
        })
        .map(|(d, t)| (d.to_string(), t))
        .collect()
}
