//! 会社のサイトを読み、番号の候補を拾う ([`super`] の 2 つ目の出どころ)。
//!
//! - 読むのは、HubSpot に登録されている会社のサイトの最初のページと、そこからつながる同じサイトの
//!   会社概要・問い合わせのページ。合わせて [`MAX_PAGES`] ページまで
//! - 宛先の検査・`robots.txt`・転送の決まりは、商談の下調べと同じ部品 ([`fetch_page`])。
//!   断られたページ・読めないページは、そのまま読まない。名乗りは [`USER_AGENT`] のままで、変えて読み直さない
//! - 同じサイトへは [`GAP`] 空ける (`Crawl-delay` が長ければそちらに合わせ、[`MAX_CRAWL_DELAY`] を超えるなら続きを読まない)

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use unicode_normalization::UnicodeNormalization;

use super::{match_address, match_name, squash, PhoneCandidate, PhoneMatch, PhoneSource};
use crate::flow::drafts::meeting_prep::{
    self, blocked_host, fetch_page, fetch_raw, strip_www, Fetched, Fetcher, Page, Raw, NO_HOST,
};

/// 1 社に読むページの数 (最初のページを入れて)
const MAX_PAGES: usize = 3;
/// 同じサイトを続けて読むときに空ける時間
pub(super) const GAP: Duration = Duration::from_secs(3);
const MAX_CRAWL_DELAY: Duration = Duration::from_secs(20);
/// 1 サイトの時間の上限
const SITE_BUDGET: Duration = Duration::from_secs(120);
/// 1 社のサイトから出す候補の数
pub(super) const MAX_CANDIDATES: usize = 3;

const USER_AGENT: &str = "HRHR-PhoneCandidates/1.0 (+company phone number from its own site)";
pub(super) const UA_TOKEN: &str = "hrhr-phonecandidates";

// ---------------------------------------------------------------------------
// ページから番号を拾う (純粋)
// ---------------------------------------------------------------------------

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("正規表現")
}

static PHONE: LazyLock<Regex> =
    LazyLock::new(|| re(r"\(?0\d{1,4}\)?[-\s.]{0,2}\(?\d{1,4}\)?[-\s.]{0,2}\d{3,4}"));
static PLUS81: LazyLock<Regex> = LazyLock::new(|| re(r"\+81[-\s.]{0,2}(?:\(0\))?[-\s.]{0,2}"));
static DASHES: LazyLock<Regex> = LazyLock::new(|| re(r"([0-9)])\s?[‐‑‒–—―−ー─ｰ~〜]\s?([0-9(])"));
/// 「TEL/FAX 03-…」のように、同じ番号を電話と FAX で使っている書き方
static TEL_AND_FAX: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?:tel|電話(?:番号)?)[^0-9a-z]{0,4}(?:fax|ファックス|ファクス)"));
static KEYWORD: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)fax|ファックス|ファクス|ファクシミリ|tel|電話|代表|phone|☎|📞"));
static FAX_AFTER: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^\s*\(\s*(?:fax|ファックス)[^)0-9]*\)"));
static MAIN_AFTER: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*\(\s*代表?\s*\)"));
static ANCHOR: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"(?is)<a\b[^>]*?\bhref\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))[^>]*>(.*?)</a>"#)
});
static TAG: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)<[^>]*>"));

/// 全角・区切りをそろえた 1 行
fn fold_line(line: &str) -> String {
    let mut s: String = line.nfkc().collect();
    // 「03－1234－5678」の区切りは 1 つおきに当たるので 2 回
    for _ in 0..2 {
        s = DASHES.replace_all(&s, "$1-$2").into_owned();
    }
    PLUS81.replace_all(&s, "0").into_owned()
}

/// 番号の種類。使わないものは `None`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Fixed,
    Free,
    Ip,
}

pub(super) fn kind_of(digits: &str) -> Option<Kind> {
    match digits.len() {
        // 0570 は通話料の案内番号、0990 は有料の番号
        10 if digits.starts_with("0570") || digits.starts_with("0990") => None,
        10 if digits.starts_with("0120") => Some(Kind::Free),
        10 if digits.starts_with("00") => None,
        10 => Some(Kind::Fixed),
        11 if digits.starts_with("0800") => Some(Kind::Free),
        11 if digits.starts_with("050") => Some(Kind::Ip),
        // 携帯の番号は個人のものがあるので拾わない
        _ => None,
    }
}

struct Found {
    digits: String,
    phone: String,
    labels: Vec<String>,
    score: i32,
    page_url: String,
    line: String,
}

fn clip(s: &str, max: usize) -> String {
    let t: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        format!("{t}…")
    } else {
        t
    }
}

/// 1 ページの番号 (FAX・携帯は除く)。`city` は会社の所在地の市区町村
fn phones_in(page: &Page, about: bool, city: Option<&str>) -> Vec<Found> {
    let lines: Vec<String> = page.text.lines().map(fold_line).collect();
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let mut from = 0;
        let mut segment = 0;
        while let Some(m) = PHONE.find_at(line, from) {
            let (start, end) = (m.start(), m.end());
            let before = line[..start].chars().next_back();
            let after = line[end..].chars().next();
            let joined = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit() || c == '-');
            if joined(before) || joined(after) {
                // 長い番号の一部。数字の並びの終わりまで飛ばす
                from = line[end..]
                    .find(|c: char| !(c.is_ascii_digit() || c == '-'))
                    .map_or(line.len(), |k| end + k.max(1));
                if from >= line.len() {
                    break;
                }
                while !line.is_char_boundary(from) {
                    from += 1;
                }
                continue;
            }
            let digits: String = m.as_str().chars().filter(char::is_ascii_digit).collect();
            let head = &line[segment..start];
            from = end;
            segment = end;
            let Some(kind) = kind_of(&digits) else {
                continue;
            };
            // 見出しは番号の前。同じ行に無ければ、すぐ上の行 (表の見出しの欄)
            let prev = i
                .checked_sub(1)
                .map(|k| lines[k].as_str())
                .filter(|p| p.chars().count() <= 20 && !PHONE.is_match(p))
                .unwrap_or("");
            let label = if KEYWORD.is_match(head) { head } else { prev };
            let last = KEYWORD
                .find_iter(label)
                .last()
                .map(|k| k.as_str().to_lowercase());
            let fax = last
                .as_deref()
                .is_some_and(|k| k == "fax" || k.starts_with("ファ"))
                && !TEL_AND_FAX.is_match(label);
            if fax || FAX_AFTER.is_match(&line[end..]) {
                continue;
            }
            let near = lines[i.saturating_sub(6)..(i + 4).min(lines.len())].join(" ");
            let close = format!("{} {head}", lines[i.saturating_sub(2)..i].join(" "));
            let mut labels = Vec::new();
            let mut score = 0;
            let mut add = |hit: bool, name: &str, points: i32| {
                if hit {
                    score += points;
                    if !name.is_empty() {
                        labels.push(name.to_string());
                    }
                }
            };
            add(
                label.contains("代表電話")
                    || label.contains("代表番号")
                    || head.contains("代表TEL")
                    || head.trim_end().ends_with("代表")
                    || MAIN_AFTER.is_match(&line[end..]),
                "代表",
                6,
            );
            add(close.contains("本社") || close.contains("本店"), "本社", 2);
            add(last.is_some(), "", 2);
            add(about, "", 2);
            add(
                city.is_some_and(|c| squash(&near).contains(c)),
                "所在地の近く",
                3,
            );
            add(
                ["採用", "応募", "求人", "エントリー"]
                    .iter()
                    .any(|w| close.contains(w)),
                "採用の窓口",
                -4,
            );
            add(
                ["個人情報", "苦情", "相談窓口", "ハラスメント"]
                    .iter()
                    .any(|w| close.contains(w)),
                "苦情・個人情報の窓口",
                -4,
            );
            add(kind == Kind::Free, "フリーダイヤル", -3);
            add(kind == Kind::Ip, "050 の番号", -3);
            out.push(Found {
                digits,
                phone: m.as_str().trim().to_string(),
                labels,
                score,
                page_url: page.url.clone(),
                line: clip(line.trim(), 80),
            });
        }
    }
    out
}

/// 読んだページ全部から、よさそうな順に候補を選ぶ。`area` は会社の所在地 (市区町村, 町名まで)
pub(super) fn candidates(
    pages: &[Page],
    company: &str,
    area: Option<&(String, String)>,
) -> Vec<PhoneCandidate> {
    let city = area.map(|(c, _)| c.as_str());
    let mut best: BTreeMap<String, (Found, i32)> = BTreeMap::new();
    for (i, page) in pages.iter().enumerate() {
        for f in phones_in(page, i > 0, city) {
            match best.get_mut(&f.digits) {
                None => {
                    best.insert(f.digits.clone(), (f, 1));
                }
                Some((b, seen)) => {
                    *seen += 1;
                    if f.score > b.score {
                        *b = f;
                    }
                }
            }
        }
    }
    let mut list: Vec<(Found, i32)> = best.into_values().collect();
    // 何度も出る番号 (ページの下の欄) は少し上げる
    list.sort_by(|(a, x), (b, y)| {
        (b.score + (*y).min(2))
            .cmp(&(a.score + (*x).min(2)))
            .then_with(|| a.digits.cmp(&b.digits))
    });
    let texts: Vec<&str> = pages.iter().map(|p| p.text.as_str()).collect();
    let (name, address) = (match_name(company, &texts), match_address(area, &texts));
    list.into_iter()
        .take(MAX_CANDIDATES)
        .map(|(f, _)| PhoneCandidate {
            phone: f.phone,
            source: PhoneSource::Site,
            from: if f.labels.is_empty() {
                format!("会社のサイト: {}", f.line)
            } else {
                format!("会社のサイト（{}）: {}", f.labels.join("・"), f.line)
            },
            url: f.page_url,
            name,
            address,
            branch: PhoneMatch::Unknown,
        })
        .collect()
}

/// 最初のページからつながる、会社概要と問い合わせのページ (同じサイトだけ)
pub(super) fn links(page: &Page, blocked: &[String]) -> Vec<reqwest::Url> {
    let Ok(base) = reqwest::Url::parse(&page.url) else {
        return Vec::new();
    };
    let host = |u: &reqwest::Url| strip_www(u.host_str().unwrap_or_default());
    let mut found: Vec<(i32, reqwest::Url)> = Vec::new();
    for c in ANCHOR.captures_iter(&page.html) {
        let href = (1..=3).find_map(|k| c.get(k)).map_or("", |m| m.as_str());
        let href = html_escape::decode_html_entities(href);
        let Ok(mut url) = base.join(href.trim()) else {
            continue;
        };
        url.set_fragment(None);
        if meeting_prep::check_url(&url).is_err()
            || host(&url) != host(&base)
            || blocked_host(url.host_str().unwrap_or_default(), blocked)
            || url.as_str() == base.as_str()
        {
            continue;
        }
        let text = TAG.replace_all(&c[4], " ");
        let text: String = html_escape::decode_html_entities(&text).nfkc().collect();
        let path = url.path().to_lowercase();
        let has = |words: &[&str], paths: &[&str]| {
            words.iter().any(|w| text.contains(w)) || paths.iter().any(|p| path.contains(p))
        };
        let score = if has(&["会社概要", "企業概要"], &["outline", "gaiyo", "profile"]) {
            4
        } else if has(
            &["会社案内", "企業情報", "会社情報", "法人概要", "事業所概要"],
            &["company", "about", "corporate"],
        ) {
            3
        } else if has(
            &["お問い合わせ", "お問合せ", "問合わせ"],
            &["contact", "inquiry"],
        ) {
            1
        } else {
            continue;
        };
        match found.iter_mut().find(|(_, u)| *u == url) {
            Some((s, _)) => *s = (*s).max(score),
            None => found.push((score, url)),
        }
    }
    // 同じ点なら、ページに出てくる順
    found.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
    found
        .into_iter()
        .take(MAX_PAGES - 1)
        .map(|(_, u)| u)
        .collect()
}

// ---------------------------------------------------------------------------
// サイトを読む
// ---------------------------------------------------------------------------

pub(super) struct Net;

impl Fetcher for Net {
    fn get<'a>(&'a self, url: &'a reqwest::Url, max_bytes: usize) -> Fetched<'a> {
        Box::pin(fetch_raw(url, max_bytes, USER_AGENT))
    }
    fn token(&self) -> &str {
        UA_TOKEN
    }
}

#[derive(Default)]
struct Visit {
    last: Option<tokio::time::Instant>,
    robots: HashMap<String, Raw>,
    delay: Duration,
}

/// 1 つのサイトを、間を空けて読む。`robots.txt` は 1 回だけ読む。
struct Polite<'a> {
    inner: &'a dyn Fetcher,
    visit: tokio::sync::Mutex<Visit>,
}

/// `robots.txt` の `Crawl-delay` (全員向けか、自分向けのもの)。
pub(super) fn crawl_delay(robots: &str) -> Option<Duration> {
    let mut ours = false;
    let mut in_agents = false;
    let mut delay: Option<f64> = None;
    for line in robots.replace('\r', "\n").lines() {
        let line = line.split('#').next().unwrap_or("");
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim().to_lowercase();
        if key.trim().eq_ignore_ascii_case("user-agent") {
            ours = (in_agents && ours) || value == "*" || UA_TOKEN.starts_with(&value);
            in_agents = true;
            continue;
        }
        in_agents = false;
        if ours && key.trim().eq_ignore_ascii_case("crawl-delay") {
            if let Ok(n) = value.parse::<f64>() {
                delay = Some(delay.unwrap_or(0.0).max(n));
            }
        }
    }
    delay
        .filter(|d| d.is_finite() && *d > 0.0)
        .map(|d| Duration::from_secs_f64(d.min(86_400.0)))
}

impl Fetcher for Polite<'_> {
    fn get<'a>(&'a self, url: &'a reqwest::Url, max_bytes: usize) -> Fetched<'a> {
        Box::pin(async move {
            let mut v = self.visit.lock().await;
            let robots = url.path() == "/robots.txt";
            if robots {
                if let Some(raw) = v.robots.get(url.as_str()) {
                    return Ok(raw.clone());
                }
            }
            if let Some(last) = v.last {
                tokio::time::sleep_until(last + GAP.max(v.delay)).await;
            }
            let got = self.inner.get(url, max_bytes).await;
            v.last = Some(tokio::time::Instant::now());
            if let (true, Ok(raw)) = (robots, &got) {
                if raw.status == 200 {
                    let text = String::from_utf8_lossy(&raw.bytes);
                    v.delay = v.delay.max(crawl_delay(&text).unwrap_or_default());
                }
                v.robots.insert(url.to_string(), raw.clone());
            }
            got
        })
    }
    fn token(&self) -> &str {
        self.inner.token()
    }
}

/// 1 つの会社のサイトを読む。最初のページが読めなければ `Err`。
pub(super) async fn read_site(
    urls: &[reqwest::Url],
    blocked: &[String],
    net: &dyn Fetcher,
) -> Result<Vec<Page>, String> {
    let polite = Polite {
        inner: net,
        visit: tokio::sync::Mutex::default(),
    };
    let started = tokio::time::Instant::now();
    let mut pages = Vec::new();
    let mut last = NO_HOST.to_string();
    for url in urls {
        let left = SITE_BUDGET.saturating_sub(started.elapsed());
        match tokio::time::timeout(left, fetch_page(url, blocked, &polite)).await {
            Ok(Ok(p)) => {
                pages.push(p);
                break;
            }
            // 宛先を引けなかったときだけ、次の候補 (ドメインの欄) を試す
            Ok(Err(e)) if e == NO_HOST => last = e,
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err("時間内に読めませんでした".into()),
        }
    }
    let Some(first) = pages.first() else {
        return Err(last);
    };
    if polite.visit.lock().await.delay > MAX_CRAWL_DELAY {
        return Ok(pages);
    }
    for url in links(first, blocked) {
        let left = SITE_BUDGET.saturating_sub(started.elapsed());
        // 2 ページ目からは、断られても読めなくても、読めたページの分で続ける
        if let Ok(Ok(p)) = tokio::time::timeout(left, fetch_page(&url, blocked, &polite)).await {
            if pages.iter().all(|q| q.url != p.url) {
                pages.push(p);
            }
        }
    }
    Ok(pages)
}
