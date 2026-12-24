//! メールの中の Zoom の会議番号を、リンクを開かずに取り出す (Python の `consulting_mtg/zoom_evidence.py`)。

use std::collections::{BTreeSet, HashSet};
use std::sync::LazyLock;

use fancy_regex::Regex;
use serde_json::{json, Value};

use super::text::nfkc;

pub const VERSION: i64 = 2;

fn rx(p: &str) -> Regex {
    Regex::new(p).expect("regex")
}

fn found(r: &Regex, s: &str) -> bool {
    r.is_match(s).unwrap_or(false)
}

static URL: LazyLock<Regex> = LazyLock::new(|| rx(r#"(?i)https?(?:://|%3a|%253a)[^\s<>"']+"#));
static LABEL: LazyLock<Regex> = LazyLock::new(|| {
    rx(r"(?i)(?:ミーティング|会議|meeting)\s*ID\s*[:：]\s*([0-9][0-9 \t\-]{7,30}[0-9])(?![0-9])")
});
static ZOOM_WORD: LazyLock<Regex> = LazyLock::new(|| rx(r"(?i)(?<![a-z])zoom(?![a-z])|ズーム"));
static JOIN_WORD: LazyLock<Regex> =
    LazyLock::new(|| rx(r"(?i)(?:ミーティング|会議)に参加|join\s+(?:the\s+)?meeting"));
static PARTICIPATION: LazyLock<Regex> =
    LazyLock::new(|| rx(r"(?i)参加|入室|接続|join|start|meeting|ミーティング|会議|リンク|URL"));
static OTHER_SERVICE: LazyLock<Regex> = LazyLock::new(|| {
    rx(r"(?i)\b(?:microsoft\s+teams|teams\.(?:microsoft|live)\.com|meet\.google\.com)\b")
});
static PATH_ID: LazyLock<Regex> =
    LazyLock::new(|| rx(r"(?i)^(?:/(?:j|s|w|my|wc/join)/([0-9]{9,11})|/wc/([0-9]{9,11})/join)$"));
static PATH_ZOOMISH: LazyLock<Regex> =
    LazyLock::new(|| rx(r"(?i)^/(?:j|s|w|my|wc|meeting/register)(?:/|$)"));
static DIGITS_9_11: LazyLock<Regex> = LazyLock::new(|| rx(r"^[0-9]{9,11}$"));
static TAG: LazyLock<Regex> = LazyLock::new(|| rx(r"<[^>]*>"));

const TRACKING_DOMAINS: [&str; 11] = [
    "hubspotlinks.com",
    "hubspotemail.net",
    "hslinks.com",
    "hs-cta.com",
    "hs-sales-engage.com",
    "hs-send.com",
    "sidekickopen.com",
    "sendgrid.net",
    "mandrillapp.com",
    "list-manage.com",
    "safelinks.protection.outlook.com",
];

fn host_in(host: &str, base: &str) -> bool {
    host == base || host.ends_with(&format!(".{base}"))
}

/// Python の `html.unescape`
pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    html_escape::decode_html_entities(s).into_owned()
}

/// Python の `urllib.parse.unquote` (UTF-8、壊れた並びは置き換え文字)
pub fn unquote(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let h = |c: u8| (c as char).to_digit(16);
            if let (Some(a), Some(c)) = (h(b[i + 1]), h(b[i + 2])) {
                out.push((a * 16 + c) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Python の `urlsplit` のうち、ここで使う部分 (scheme・hostname・path・query)
#[derive(Debug, Default)]
pub struct Split {
    pub scheme: String,
    pub host: String,
    pub path: String,
    pub query: String,
}

pub fn urlsplit(url: &str) -> Option<Split> {
    let mut u: String = url
        .trim_matches(|c: char| c <= ' ')
        .chars()
        .filter(|c| !matches!(c, '\t' | '\r' | '\n'))
        .collect();
    let mut scheme = String::new();
    if let Some(i) = u.find(':') {
        let cand = &u[..i];
        let ok = !cand.is_empty()
            && cand.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && cand
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        if ok {
            scheme = cand.to_ascii_lowercase();
            u = u[i + 1..].to_string();
        }
    }
    let mut netloc = String::new();
    if u.starts_with("//") {
        let rest = &u[2..];
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        netloc = rest[..end].to_string();
        u = rest[end..].to_string();
        if (netloc.contains('[') && !netloc.contains(']'))
            || (netloc.contains(']') && !netloc.contains('['))
        {
            return None;
        }
    }
    if let Some(i) = u.find('#') {
        u.truncate(i);
    }
    let (path, query) = match u.find('?') {
        Some(i) => (u[..i].to_string(), u[i + 1..].to_string()),
        None => (u, String::new()),
    };
    let hostpart = netloc.rsplit('@').next().unwrap_or("").to_string();
    let host = if let Some(rest) = hostpart.strip_prefix('[') {
        rest.split(']').next().unwrap_or("").to_string()
    } else {
        hostpart.split(':').next().unwrap_or("").to_string()
    };
    Some(Split {
        scheme,
        host: host.to_lowercase(),
        path,
        query,
    })
}

/// Python の `parse_qsl` (値の空な組は落とす)
pub fn parse_qsl(q: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for part in q.split('&') {
        if part.is_empty() {
            continue;
        }
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        if v.is_empty() {
            continue;
        }
        let dec = |s: &str| unquote(&s.replace('+', " "));
        out.push((dec(k), dec(v)));
    }
    out
}

/// 入れ子の URL の引数を (通信せずに) 48 個まで開く
fn expanded(value: &str) -> Vec<String> {
    let mut pending = vec![unescape(value)];
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    while let Some(v) = pending.pop() {
        if seen.len() >= 48 {
            break;
        }
        if seen.contains(&v) {
            continue;
        }
        seen.insert(v.clone());
        out.push(v.clone());
        let d = unquote(&v);
        if d != v {
            pending.push(d);
        }
        if let Some(sp) = urlsplit(&v) {
            pending.extend(
                parse_qsl(&sp.query)
                    .into_iter()
                    .filter(|(k, _)| matches!(k.to_lowercase().as_str(), "url" | "q" | "u"))
                    .map(|(_, v)| v),
            );
        }
    }
    out
}

/// HTML の `<a href>` とその文字 (Python の `HTMLParser` で読む `Anchors` に近い読み)
fn anchors(text: &str) -> Vec<(String, String)> {
    static T: LazyLock<Regex> = LazyLock::new(|| rx(r"(?s)<(/?)([A-Za-z][^\s/>]*)([^>]*)>"));
    static HREF: LazyLock<Regex> =
        LazyLock::new(|| rx(r#"(?is)\bhref\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#));
    let mut links = Vec::new();
    let mut cur: Option<(String, String)> = None;
    let mut last = 0usize;
    for m in T.captures_iter(text).flatten() {
        let m0 = m.get(0).expect("m0");
        if let Some(c) = cur.as_mut() {
            c.1.push_str(&text[last..m0.start()]);
        }
        last = m0.end();
        let close = !m.get(1).map_or("", |x| x.as_str()).is_empty();
        let tag = m.get(2).map_or("", |x| x.as_str()).to_lowercase();
        if tag == "a" && !close {
            let attrs = m.get(3).map_or("", |x| x.as_str());
            let href = HREF
                .captures(attrs)
                .ok()
                .flatten()
                .and_then(|h| {
                    h.get(1)
                        .or(h.get(2))
                        .or(h.get(3))
                        .map(|x| x.as_str().to_string())
                })
                .map(|h| unescape(&h))
                .unwrap_or_default();
            cur = Some((href, String::new()));
        } else if tag == "br" && !close {
            if let Some(c) = cur.as_mut() {
                c.1.push(' ');
            }
        } else if tag == "a" && close {
            if let Some(c) = cur.take() {
                links.push(c);
            }
        }
    }
    links
}

/// メールの文字の欄 (Python の `fields`)。`parts` は (本文, html, 件名) の順に渡す
pub fn fields(text: &str, html: &str, subject: &str, props: Option<(&str, &str, &str)>) -> String {
    let (pt, ph, ps) = props.unwrap_or(("", "", ""));
    // (mail, props) × (text, html, subject, hs_email_text, hs_email_html, hs_email_subject)
    [text, html, subject, "", "", "", "", "", "", pt, ph, ps].join(" ")
}

#[derive(Debug, Clone, Default)]
pub struct Evidence {
    pub zoom_ids: Vec<String>,
    pub zoom_like: bool,
    pub opaque: bool,
    pub unresolved_url: bool,
    pub tracking_links: usize,
    pub other_service_invitation: bool,
}

impl Evidence {
    /// `zoom_evidence.jsonl` の 1 行 (id は呼ぶ側が先頭に置く)
    pub fn to_value(&self) -> Value {
        json!({
            "zoom_ids": self.zoom_ids,
            "zoom_like": self.zoom_like,
            "opaque_zoom_link": self.opaque,
            "unresolved_zoom_url": self.unresolved_url,
            "tracking_links": self.tracking_links,
            "extraction_version": VERSION,
            "other_service_invitation": self.other_service_invitation,
        })
    }
}

/// メールの文字 (`fields` で連ねたもの) から読む (Python の `extract`)
pub fn extract(raw_fields: &str) -> Evidence {
    let text = nfkc(&unescape(raw_fields));
    let links = anchors(&text);
    let mut ids: BTreeSet<String> = BTreeSet::new();
    let mut zoom_like = false;
    let mut unresolved = false;
    let mut opaque = false;
    let mut trackers: HashSet<String> = HashSet::new();
    let mut inspect =
        |raw: &str, ids: &mut BTreeSet<String>, zoom_like: &mut bool| -> (bool, bool) {
            let mut got: BTreeSet<String> = BTreeSet::new();
            let mut is_zoom = false;
            for value in expanded(raw) {
                let Some(p) = urlsplit(&value) else { continue };
                if TRACKING_DOMAINS.iter().any(|b| host_in(&p.host, b)) {
                    trackers.insert(value.clone());
                }
                if !["zoom.us", "zoomgov.com"]
                    .iter()
                    .any(|b| host_in(&p.host, b))
                {
                    continue;
                }
                if !matches!(p.scheme.as_str(), "http" | "https") {
                    continue;
                }
                let path = p.path.trim_end_matches('/');
                let m = PATH_ID.captures(path).ok().flatten();
                if m.is_none() && path.to_lowercase() == "/wc/join" {
                    for (k, v) in parse_qsl(&p.query) {
                        if k.to_lowercase() == "confno" && found(&DIGITS_9_11, &v) {
                            got.insert(v);
                        }
                    }
                }
                if let Some(m) = m {
                    if let Some(v) = m.get(1).or(m.get(2)) {
                        got.insert(v.as_str().to_string());
                    }
                    is_zoom = true;
                } else if found(&PATH_ZOOMISH, path) {
                    is_zoom = true;
                }
            }
            if !got.is_empty() {
                is_zoom = true;
            }
            if is_zoom {
                *zoom_like = true;
                if got.is_empty() {
                    unresolved = true;
                }
            }
            let any = !got.is_empty();
            ids.extend(got);
            (is_zoom, any)
        };
    let urls: Vec<String> = URL
        .find_iter(&text)
        .flatten()
        .map(|m| m.as_str().trim_end_matches(['.', ',', ')']).to_string())
        .collect();
    for u in &urls {
        inspect(u, &mut ids, &mut zoom_like);
    }
    for (href, label) in &links {
        let (is_zoom, any) = inspect(href, &mut ids, &mut zoom_like);
        let zl = found(&ZOOM_WORD, label)
            && (found(&PARTICIPATION, label)
                || matches!(label.trim().to_lowercase().as_str(), "zoom" | "ズーム"));
        if zl || (found(&JOIN_WORD, label) && found(&ZOOM_WORD, &text)) {
            zoom_like = true;
            if !is_zoom && !any {
                opaque = true;
            }
        }
    }
    let plain = TAG.replace_all(&text, " ").into_owned();
    let other = found(&OTHER_SERVICE, &text) && !zoom_like && !found(&ZOOM_WORD, &text);
    if !other {
        for c in LABEL.captures_iter(&plain).flatten() {
            zoom_like = true;
            let digits: String = c
                .get(1)
                .map_or("", |m| m.as_str())
                .chars()
                .filter(char::is_ascii_digit)
                .collect();
            if (9..=11).contains(&digits.len()) {
                ids.insert(digits);
            }
        }
    }
    let tracking_links = trackers.len();
    Evidence {
        zoom_ids: ids.into_iter().collect(),
        zoom_like,
        opaque,
        unresolved_url: unresolved,
        tracking_links,
        other_service_invitation: other && found(&LABEL, &plain),
    }
}

/// 9〜11 桁の数字だけ (Python の `link_zero.meeting_id`)
pub fn meeting_id(v: &str) -> Option<String> {
    let v = v.trim();
    (v.chars().all(|c| c.is_ascii_digit()) && (9..=11).contains(&v.len())).then(|| v.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_from_links() {
        let e = extract(&fields(
            "下記よりご参加ください https://us02web.zoom.us/j/12345678901?pwd=abc",
            "",
            "ご案内",
            None,
        ));
        assert_eq!(e.zoom_ids, vec!["12345678901".to_string()]);
        let e = extract(&fields("ミーティングID: 123 4567 8901", "", "", None));
        assert_eq!(e.zoom_ids, vec!["12345678901".to_string()]);
    }
}
