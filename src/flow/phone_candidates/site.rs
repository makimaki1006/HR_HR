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

use super::{
    area, branch_of, hyphen, match_address, match_name, squash, PhoneCandidate, PhoneMatch,
    PhoneSource,
};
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

/// 1 ページで見る番号の数
const MAX_NUMBERS: usize = 200;
/// 番号の見出し・住所を探す行の数 (番号の前。ひとつ前の番号より前は見ない)
const LINES_ABOVE: usize = 30;
/// 拠点の見出しを探す行の数
const HEADING_LINES: usize = 8;
/// 住所を探す行の数
const ADDRESS_LINES: usize = 12;
/// 番号の後ろで住所を探す行の数
const LINES_BELOW: usize = 3;
/// 1 行のうち見る長さ (番号に近い側)
const LINE_CHARS: usize = 200;

/// 会社・法人の名前に付く言葉
static CORPORATE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"株式会社|有限会社|合同会社|合資会社|合名会社|\((?:株|有|同)\)|(?:医療|社会福祉|学校|財団|社団|宗教|特定非営利活動)法人|協同組合",
    )
});
/// 下に別の会社が並ぶ見出し
static GROUP: LazyLock<Regex> =
    LazyLock::new(|| re(r"グループ会社|グループ企業|関連会社|関係会社|子会社|協力会社"));
/// 拠点の名前 (「大阪支店」「本社」)
static BRANCH: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^(?:本社|本店)|^.{1,18}(?:支店|支社|本社|本店|営業所|出張所|事業所|工場|センター|支部)$")
});
/// 拠点ではない窓口の名前
static DESK: LazyLock<Regex> = LazyLock::new(|| {
    re(r"問い?合わ?せ|コール|サポート|サービスセンター|相談|^(?:各|全国|国内|海外)")
});

/// 番号 1 つの近くに書いてあったこと
#[derive(Debug, Clone, PartialEq, Eq)]
struct Near {
    name: PhoneMatch,
    address: PhoneMatch,
    branch: PhoneMatch,
    /// 別の会社・拠点の見出しの下にあるときの文
    under: Vec<String>,
}

/// 比べる相手 (HubSpot の会社と取引)
struct Company<'a> {
    name: &'a str,
    area: Option<&'a (String, String)>,
    /// 取引の拠点
    branch: Option<String>,
}

/// 番号より前の行のうち、いちばん近い拠点の名前 (行の番目, 名前)
fn heading(above: &[String]) -> Option<(usize, String)> {
    let first = above.len().saturating_sub(HEADING_LINES);
    for (i, line) in above.iter().enumerate().skip(first).rev() {
        let words = line
            .split(|c: char| c.is_whitespace() || "|/:;,、。・[]【】()「」<>■●◆○◎□▼▶★".contains(c));
        for w in words.rev() {
            if BRANCH.is_match(w) && !DESK.is_match(w) && w.chars().count() <= 20 {
                return Some((i, w.to_string()));
            }
        }
    }
    None
}

/// 番号の近くの行だけで、会社名・所在地・拠点が合うかを決める。決められなければ `Unknown`。
///
/// `above` は、ひとつ前の番号からこの番号までの行。`below` は後ろの行で、次の番号があれば空
/// (後ろの住所が、この番号のものか次の番号のものか分からないため)。
/// `in_group` は、会社名より後に「グループ会社」などの見出しがあるか
fn judge(company: &Company<'_>, above: &[String], below: &[String], in_group: bool) -> Near {
    let mut under = Vec::new();

    let mut other: Option<&str> = None;
    let mut own = None;
    for line in above.iter().rev() {
        match match_name(company.name, &[line]) {
            m @ (PhoneMatch::Yes | PhoneMatch::Partly) => {
                own = Some(m);
                break;
            }
            _ if other.is_none() && CORPORATE.is_match(line) => other = Some(line),
            _ => {}
        }
    }
    let mut name = match (own, other) {
        (Some(m), None) => m,
        (None, Some(_)) => PhoneMatch::No,
        _ => PhoneMatch::Unknown,
    };
    if let Some(o) = other {
        under.push(format!("近くに別の会社名「{}」", clip(o.trim(), 30)));
    }
    if in_group {
        under.push("グループ会社などの見出しの下".into());
        if name != PhoneMatch::No {
            name = PhoneMatch::Unknown;
        }
    }

    let head = heading(above);
    let branch = match &head {
        None => PhoneMatch::Unknown,
        Some((_, h)) => {
            let main = h.starts_with("本社") || h.starts_with("本店");
            let h = squash(h);
            match &company.branch {
                None if main => PhoneMatch::Yes,
                None => PhoneMatch::No,
                Some(b) if h.contains(b.as_str()) || b.contains(&h) => PhoneMatch::Yes,
                Some(_) if main => PhoneMatch::Partly,
                Some(_) => PhoneMatch::No,
            }
        }
    };
    if let Some((_, h)) = &head {
        under.push(format!("「{h}」の見出しの下"));
    }

    let start = above.len().saturating_sub(ADDRESS_LINES);
    let places: Vec<(usize, String)> = above
        .iter()
        .enumerate()
        .skip(start)
        .filter_map(|(i, l)| Some((i, area(l)?.0)))
        .collect();
    let address = match places.last() {
        // 違う市区町村の住所が並んでいれば、どれの番号か決められない
        Some((_, city)) if places.iter().any(|(_, c)| c != city) => PhoneMatch::Unknown,
        // 住所の後に別の拠点の見出しがあれば、その住所の番号ではない
        Some((i, _)) if head.as_ref().is_some_and(|(h, _)| h > i) => PhoneMatch::Unknown,
        Some((i, _)) => {
            let end = (i + LINES_BELOW).min(above.len());
            let text = above[*i..end].concat();
            if prefectures(&text) > 1 {
                PhoneMatch::Unknown
            } else {
                match_address(company.area, &[&text])
            }
        }
        None => {
            let text = below.concat();
            if area(&text).is_none() || prefectures(&text) > 1 || heading(below).is_some() {
                PhoneMatch::Unknown
            } else {
                match_address(company.area, &[&text])
            }
        }
    };
    Near {
        name,
        address,
        branch,
        under,
    }
}

/// 文にある都道府県の数
fn prefectures(text: &str) -> usize {
    let all = crate::models::job_seeker::PREFECTURE_ORDER;
    all.iter().filter(|p| text.contains(*p)).count()
}

/// 2 つの場所 (行, 文字の位置) の間の行。空の行は除き、長い行は番号に近い側だけにする
fn between(
    lines: &[String],
    from: (usize, usize),
    to: (usize, usize),
    max: usize,
    last: bool,
) -> Vec<String> {
    let cut = |k: usize| {
        let l = &lines[k];
        let a = if k == from.0 { from.1 } else { 0 };
        let b = if k == to.0 { to.1 } else { l.len() };
        let t = l[a..b.max(a)].trim();
        let n = t.chars().count();
        if last && n > LINE_CHARS {
            t.chars().skip(n - LINE_CHARS).collect()
        } else {
            t.chars().take(LINE_CHARS).collect::<String>()
        }
    };
    let range = from.0..=to.0.min(lines.len().saturating_sub(1));
    if last {
        let mut v: Vec<String> = (range.rev().map(cut).filter(|s| !s.is_empty()))
            .take(max)
            .collect();
        v.reverse();
        v
    } else {
        (range.map(cut).filter(|s| !s.is_empty()))
            .take(max)
            .collect()
    }
}

struct Found {
    /// 番号のある所 (行, 始まり, 終わり)
    at: (usize, usize, usize),
    near: Near,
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

/// 1 ページの番号 (FAX・携帯は除く)
fn phones_in(page: &Page, about: bool, company: &Company<'_>) -> Vec<Found> {
    let lines: Vec<String> = page.text.lines().map(fold_line).collect();
    let mut out: Vec<Found> = Vec::new();
    'page: for (i, line) in lines.iter().enumerate() {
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
            if out.len() == MAX_NUMBERS {
                break 'page;
            }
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
            add(last.is_some(), "", 2);
            add(about, "", 2);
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
                at: (i, start, end),
                near: Near {
                    name: PhoneMatch::Unknown,
                    address: PhoneMatch::Unknown,
                    branch: PhoneMatch::Unknown,
                    under: Vec::new(),
                },
                phone: hyphen::with_hyphens(&digits, m.as_str()),
                digits,
                labels,
                score,
                page_url: page.url.clone(),
                line: clip(line.trim(), 80),
            });
        }
    }
    look_around(&lines, &mut out, company);
    out
}

/// 番号ごとに、近くの行から会社名・所在地・拠点を決め、点に入れる
fn look_around(lines: &[String], found: &mut [Found], company: &Company<'_>) {
    let places: Vec<(usize, usize, usize)> = found.iter().map(|f| f.at).collect();
    // 会社名と「グループ会社」などの見出しの、いちばん近い行
    let (mut own, mut group, mut read) = (None, None, 0);
    for (k, f) in found.iter_mut().enumerate() {
        let (line, start, end) = f.at;
        while read <= line {
            let l = clip(&lines[read], LINE_CHARS);
            if matches!(
                match_name(company.name, &[&l]),
                PhoneMatch::Yes | PhoneMatch::Partly
            ) {
                own = Some(read);
            }
            if l.chars().count() <= 20 && GROUP.is_match(&l) {
                group = Some(read);
            }
            read += 1;
        }
        let from = k
            .checked_sub(1)
            .map_or((0, 0), |p| (places[p].0, places[p].2));
        let above = between(lines, from, (line, start), LINES_ABOVE, true);
        let below = if k + 1 == places.len() {
            between(lines, (line, end), (lines.len(), 0), LINES_BELOW, false)
        } else {
            Vec::new()
        };
        let in_group = group.is_some_and(|g| own.is_none_or(|o| g > o));
        f.near = judge(company, &above, &below, in_group);
        let point = |m: PhoneMatch, yes: i32, partly: i32, no: i32| match m {
            PhoneMatch::Yes => yes,
            PhoneMatch::Partly => partly,
            PhoneMatch::No => no,
            PhoneMatch::Unknown => 0,
        };
        f.score += point(f.near.name, 2, 1, -6)
            + point(f.near.address, 3, 2, -2)
            + point(f.near.branch, 2, 0, -4);
    }
}

/// 読んだページ全部から、よさそうな順に候補を選ぶ。`area` は会社の所在地 (市区町村, 町名まで)。
/// 合うかどうかは、サイト全体でなく番号ごとに、近くの行で決める
pub(super) fn candidates(
    pages: &[Page],
    company: &str,
    area: Option<&(String, String)>,
    deal_name: &str,
) -> Vec<PhoneCandidate> {
    let company = Company {
        name: company,
        area,
        branch: branch_of(deal_name),
    };
    let mut best: BTreeMap<String, (Found, i32)> = BTreeMap::new();
    for (i, page) in pages.iter().enumerate() {
        for f in phones_in(page, i > 0, &company) {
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
    list.into_iter()
        .take(MAX_CANDIDATES)
        .map(|(mut f, _)| {
            f.labels.append(&mut f.near.under);
            PhoneCandidate {
                phone: f.phone,
                source: PhoneSource::Site,
                from: if f.labels.is_empty() {
                    format!("会社のサイト: {}", f.line)
                } else {
                    format!("会社のサイト（{}）: {}", f.labels.join("・"), f.line)
                },
                url: f.page_url,
                name: f.near.name,
                address: f.near.address,
                branch: f.near.branch,
                notes: Vec::new(),
            }
        })
        .collect()
}

/// (番号, (会社名, 所在地, 拠点), 見出しの文)。候補の数で切る前の全部
#[cfg(test)]
pub(super) fn phones_for_test(
    page: &Page,
    company: &str,
    area: Option<&(String, String)>,
) -> Vec<(String, (PhoneMatch, PhoneMatch, PhoneMatch), String)> {
    let company = Company {
        name: company,
        area,
        branch: None,
    };
    phones_in(page, true, &company)
        .into_iter()
        .map(|f| {
            let n = f.near;
            (f.phone, (n.name, n.address, n.branch), n.under.join("・"))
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
