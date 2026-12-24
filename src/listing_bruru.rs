//! ブルルの画面を読み、掲載中の求人に「記載の誤り」の点検を当てる（純粋な関数。通信はしない）。
//!
//! 取得と書き出しは `handlers::job_copy_live::bruru_patrol`。ここは画面の HTML → 求人、求人 → 指摘だけ。
//! 決まりは recruit-media-pipeline の `scripts/listing_monitor/bruru_parse.py`・`check.py`（a02、2026-11-20〜12-07）を移したもの。
//! 区分は HRハッカー・AirWork の求人チェック（[`Category`]）と共有する。1 つの求人・1 つの区分につき指摘は 1 つ。
//!
//! 画面の作り（2026-11-20 に 1 社の画面で確認）:
//! - 企業マイページにタブが 4 つ（公開中 / 承認待ち / 受付中止 / 作成中）。中身は id="tab_1"〜"tab_4" の要素に最初から全部入っている
//! - 各タブの表の 1 行 = 1 求人。求人 ID はリンクの `id=<数字>` にある
//! - 公開ページの項目は th / td の表。HTML コメントの中に使われていない行があるので、コメントは先に取り除く
//!
//! 🔴 マイページのリンクは返さない（「受付中止」「そのまま再掲載」は押すと求人の状態が変わる）。ID と文字を読むだけ。

use crate::listing_airwork_check::{
    after, before, comma_bad, free_amounts, kind_of, places, short, snippet, yen_f, yen_jp, z2h,
};
use crate::listing_salary_check::{finding, min_wage, yen, Category, Finding, MIN_WAGE_2026};
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// 掲載中のタブの名前。点検するのはこの状態の求人だけ。
pub const PUBLISHED: &str = "公開中";
const TAB_IDS: [&str; 4] = ["tab_1", "tab_2", "tab_3", "tab_4"];

/// 共通の項目 ← 公開ページの項目名 (th)。
const DETAIL_MAP: [(&str, &[&str]); 11] = [
    ("職種", &["募集職種"]),
    ("雇用形態", &["雇用形態"]),
    ("給与", &["給与"]),
    ("勤務地", &["勤務地"]),
    ("交通", &["アクセス"]),
    ("勤務時間", &["勤務時間・1日の仕事の流れ"]),
    ("休日", &["休日･休暇", "休日・休暇"]),
    ("仕事内容", &["仕事内容"]),
    ("応募資格", &["対象となる人・条件"]),
    ("待遇・福利厚生", &["昇給・賞与・待遇", "福利厚生"]),
    ("選考", &["選考の流れ"]),
];
const REQUIRED: [&str; 7] = [
    "職種",
    "給与",
    "仕事内容",
    "応募資格",
    "勤務時間",
    "休日",
    "勤務地",
];
const TEXT_FIELDS: [&str; 10] = [
    "職種",
    "給与",
    "仕事内容",
    "応募資格",
    "勤務時間",
    "休日",
    "待遇・福利厚生",
    "勤務地",
    "交通",
    "選考",
];
const DRAFT: [&str; 7] = [
    "確認中",
    "要確認",
    "TBD",
    "TODO",
    "ダミー",
    "（仮）",
    "(仮)",
];
const SKIP_NEAR: [&str; 12] = [
    "例",
    "年目",
    "平均",
    "最高",
    "保証",
    "早朝",
    "日祝",
    "手当",
    "賞与",
    "インセンティブ",
    "歩合",
    "年収",
];
const BAND: [(&str, f64, f64); 4] = [
    ("時給", 800.0, 5_000.0),
    ("日給", 3_000.0, 50_000.0),
    ("月給", 100_000.0, 1_500_000.0),
    ("年収", 1_500_000.0, 20_000_000.0),
];
const MONTH_MAX_HOURS: f64 = 40.0 * 52.0 / 12.0;

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("固定の正規表現"))
}

/// マイページの 1 行。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MyPageRow {
    pub id: String,
    pub tab: String,
    pub title: Option<String>,
    pub period_start: Option<String>,
    pub period_end: Option<String>,
    pub applications: Option<i64>,
}

/// 共通の項目の値。取っていない項目は空と数えない。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Field {
    /// この求人からは取っていない（公開ページに無い・公開中でない）。
    NotCollected,
    Empty,
    Ok(String),
}

/// 1 求人。
#[derive(Clone, Debug)]
pub struct Record {
    pub row: MyPageRow,
    pub company: String,
    /// fetched（読めた）/ ended（中身が無い）/ skipped（公開中でないので見ない）/ failed_*。
    pub detail_status: String,
    pub fields: BTreeMap<&'static str, Field>,
}

/// タグを改行に置き換えて文字だけにする（BeautifulSoup の get_text("\n") に近い）。
fn text_lines(html: &str) -> Vec<String> {
    static TAG: OnceLock<Regex> = OnceLock::new();
    let t = re(&TAG, r"(?s)<[^>]*>").replace_all(html, "\n");
    decode(&t)
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

/// 前後の空白を落としてつなぐ（get_text(strip=True)）。
fn text_strip(html: &str) -> String {
    text_lines(html).concat()
}

/// 空白でつなぐ（get_text(" ", strip=True)）。
fn text_spaced(html: &str) -> String {
    text_lines(html).join(" ")
}

fn decode(s: &str) -> String {
    static ENT: OnceLock<Regex> = OnceLock::new();
    re(&ENT, r"&(#x[0-9a-fA-F]+|#[0-9]+|[a-zA-Z]+);")
        .replace_all(s, |c: &regex::Captures| {
            let e = &c[1];
            let ch = if let Some(h) = e.strip_prefix("#x").or_else(|| e.strip_prefix("#X")) {
                u32::from_str_radix(h, 16).ok().and_then(char::from_u32)
            } else if let Some(d) = e.strip_prefix('#') {
                d.parse::<u32>().ok().and_then(char::from_u32)
            } else {
                match e {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some(' '),
                    _ => None,
                }
            };
            ch.map_or_else(|| c[0].to_string(), |ch| ch.to_string())
        })
        .into_owned()
}

fn strip_comments(html: &str) -> String {
    static COMMENT: OnceLock<Regex> = OnceLock::new();
    re(&COMMENT, r"(?s)<!--.*?-->")
        .replace_all(html, "")
        .into_owned()
}

/// `id="tab_N"` の要素が始まる位置。
fn tab_start(html: &str, id: &str) -> Option<usize> {
    let pat = Regex::new(&format!(r#"\bid\s*=\s*["']{id}["']"#)).expect("タブの id");
    pat.find(html)
        .map(|m| html[..m.start()].rfind('<').unwrap_or(m.start()))
}

/// ログインできてマイページが出たか（タブが 4 つともある）。
pub fn is_mypage(html: &str) -> bool {
    TAB_IDS.iter().all(|t| tab_start(html, t).is_some())
}

/// マイページの全タブの求人。求人 ID の無い行（求人が無いときの案内など）は飛ばし、その数を返す。
pub fn parse_mypage(html: &str) -> Result<(Vec<MyPageRow>, usize), String> {
    static TR: OnceLock<Regex> = OnceLock::new();
    static TD: OnceLock<Regex> = OnceLock::new();
    static A: OnceLock<Regex> = OnceLock::new();
    static ID: OnceLock<Regex> = OnceLock::new();
    static PERIOD: OnceLock<Regex> = OnceLock::new();
    static COUNT: OnceLock<Regex> = OnceLock::new();
    let html = strip_comments(html);
    let starts: Vec<usize> = TAB_IDS
        .iter()
        .map(|t| {
            tab_start(&html, t).ok_or(format!(
                "マイページに {t} が無い。画面の作りが変わった可能性"
            ))
        })
        .collect::<Result<_, _>>()?;
    let mut rows = Vec::new();
    let mut skipped = 0;
    for (k, t) in TAB_IDS.iter().enumerate() {
        let label = Regex::new(&format!(
            r#"(?s)<a\b[^>]*href\s*=\s*["']#{t}["'][^>]*>(.*?)</a>"#
        ))
        .expect("タブの見出し")
        .captures(&html)
        .map(|c| text_strip(&c[1]))
        .unwrap_or_default();
        let label = re(&COUNT, r"\(\d+\)$")
            .replace(&label, "")
            .trim()
            .to_string();
        let label = if label.is_empty() {
            t.to_string()
        } else {
            label
        };
        // 次のタブが始まるまでをこのタブの中身とする（タブは順に並ぶ）
        let end = starts.get(k + 1).copied().unwrap_or(html.len());
        let start = starts[k];
        let body = if start < end { &html[start..end] } else { "" };
        for tr in re(&TR, r"(?is)<tr\b[^>]*>(.*?)</tr>").captures_iter(body) {
            let tds: Vec<&str> = re(&TD, r"(?is)<td\b[^>]*>(.*?)</td>")
                .captures_iter(&tr[1])
                .map(|c| c.get(1).expect("中身").as_str())
                .collect();
            if tds.len() < 2 {
                continue; // 見出しの行
            }
            let mut ids: Vec<String> = re(&ID, r#"href\s*=\s*["'][^"']*[?&](?:amp;)?id=(\d+)"#)
                .captures_iter(&tr[1])
                .map(|c| c[1].to_string())
                .collect();
            ids.sort();
            ids.dedup();
            match ids.len() {
                0 => {
                    skipped += 1;
                    continue;
                }
                1 => {}
                n => return Err(format!("1 行から求人 ID を 1 つに決められない ({n} 個)")),
            }
            let first = tds[0];
            let title = re(&A, r"(?is)<a\b[^>]*>(.*?)</a>")
                .captures(first)
                .map(|c| text_strip(&c[1]))
                .unwrap_or_else(|| text_spaced(first));
            let period = re(
                &PERIOD,
                r"掲載期間[:：]\s*(\d{2})/(\d{2})/(\d{2})\s*[～~〜]\s*(\d{2})/(\d{2})/(\d{2})",
            )
            .captures(&text_spaced(first))
            .map(|c| {
                (
                    format!("20{}-{}-{}", &c[1], &c[2], &c[3]),
                    format!("20{}-{}-{}", &c[4], &c[5], &c[6]),
                )
            });
            let apps = text_strip(tds[1]);
            rows.push(MyPageRow {
                id: ids.pop().expect("1 つ"),
                tab: label.clone(),
                title: Some(title).filter(|t| !t.is_empty()),
                period_start: period.as_ref().map(|p| p.0.clone()),
                period_end: period.map(|p| p.1),
                applications: apps
                    .chars()
                    .all(|c| c.is_ascii_digit())
                    .then(|| apps.parse().ok())
                    .flatten(),
            });
        }
    }
    Ok((rows, skipped))
}

/// 公開ページの項目名 → 値。中身が出ない（終了）ページは None。
pub fn parse_detail(html: &str) -> Option<BTreeMap<String, String>> {
    static ROW: OnceLock<Regex> = OnceLock::new();
    let html = strip_comments(html);
    let mut out = BTreeMap::new();
    for c in re(&ROW, r"(?is)<th\b[^>]*>(.*?)</th>\s*<td\b[^>]*>(.*?)</td>").captures_iter(&html) {
        let key = text_strip(&c[1]);
        if key.is_empty() || out.contains_key(&key) {
            continue;
        }
        out.insert(key, text_lines(&c[2]).join("\n"));
    }
    (!out.is_empty()).then_some(out)
}

/// マイページの行と公開ページから 1 求人を作る。
pub fn to_record(
    row: MyPageRow,
    detail: Option<&BTreeMap<String, String>>,
    detail_status: &str,
    company_hint: &str,
) -> Record {
    let mut fields = BTreeMap::new();
    for (k, names) in DETAIL_MAP {
        let f = match detail {
            Some(d) => {
                let present: Vec<&String> = names.iter().filter_map(|n| d.get(*n)).collect();
                if present.is_empty() {
                    Field::NotCollected
                } else {
                    let v = present
                        .into_iter()
                        .filter(|v| !v.is_empty())
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("\n");
                    if v.trim().is_empty() {
                        Field::Empty
                    } else {
                        Field::Ok(v)
                    }
                }
            }
            None => Field::NotCollected,
        };
        fields.insert(k, f);
    }
    let company = detail
        .and_then(|d| d.get("会社名").or_else(|| d.get("法人名")))
        .filter(|v| !v.is_empty())
        .cloned()
        .unwrap_or_else(|| company_hint.to_string());
    Record {
        row,
        company,
        detail_status: detail_status.to_string(),
        fields,
    }
}

struct Pay {
    kind: &'static str,
    lo: Option<f64>,
    hi: Option<f64>,
}

/// 給与の文の最初の「種類 額〜額」。
fn parse_structured(s: &str) -> Option<Pay> {
    static PAT: OnceLock<Regex> = OnceLock::new();
    let t = z2h(s);
    let c = re(
        &PAT,
        r"(時給|日給|月給|年収|年俸)\s*([0-9.,万]+円?)\s*(?:[〜~\-－]\s*([0-9.,万]+円?))?",
    )
    .captures(&t)?;
    Some(Pay {
        kind: kind_of(&c[1]),
        lo: yen_jp(&c[2]),
        hi: c.get(3).and_then(|m| yen_jp(m.as_str())),
    })
}

fn actual_hours(t: &str) -> Option<f64> {
    static ACTUAL: OnceLock<Regex> = OnceLock::new();
    re(
        &ACTUAL,
        r"実働\s*(?:時間)?\s*[:：]?\s*([0-9]+(?:\.[0-9]+)?)\s*時間",
    )
    .captures(t)
    .and_then(|c| c[1].parse::<f64>().ok())
}

/// 勤務時間の文から 1 日の時間。「実働○時間」か、始業〜終業から休憩を引いたもの。
fn hours_from_text(text: &str) -> Option<f64> {
    static RANGE: OnceLock<Regex> = OnceLock::new();
    static BREAK: OnceLock<Regex> = OnceLock::new();
    let t = z2h(text).replace('：', ":");
    if let Some(h) = actual_hours(&t).filter(|h| (3.0..=13.0).contains(h)) {
        return Some(h); // 「実働 月173時間」のような月の時間は 1 日の時間にしない
    }
    let c = re(
        &RANGE,
        r"([0-9]{1,2}):([0-9]{2})\s*[~\-〜]\s*([0-9]{1,2}):([0-9]{2})",
    )
    .captures(&t)?;
    if t.contains("シフト") {
        return None;
    }
    let n = |i: usize| c[i].parse::<i64>().unwrap_or(0);
    let start = n(1) * 60 + n(2);
    let mut end = n(3) * 60 + n(4);
    if end <= start {
        end += 1440;
    }
    let span = end - start;
    let rest = re(&BREAK, r"休憩\s*(?:時間)?\s*[:：]?\s*([0-9]+)\s*分")
        .captures(&t)
        .and_then(|c| c[1].parse::<i64>().ok())
        .unwrap_or(if span > 480 {
            60
        } else if span > 360 {
            45
        } else {
            0
        });
    let h = (span - rest) as f64 / 60.0;
    (3.0..=13.0).contains(&h).then_some(h)
}

/// 月の時間が書いてあればその時間 (120〜250)。
fn month_hours_from_text(text: &str) -> Option<f64> {
    actual_hours(&z2h(text).replace('：', ":")).filter(|h| (120.0..=250.0).contains(h))
}

fn annual_holidays(text: &str) -> Option<i64> {
    static PAT: OnceLock<Regex> = OnceLock::new();
    re(&PAT, r"年間休日\s*[:：]?\s*([0-9]{2,3})\s*日")
        .captures(&z2h(text))
        .and_then(|c| c[1].parse().ok())
        .filter(|n| (52..=200).contains(n))
}

/// 勤務地の文で最初に出てくる都道府県（最低賃金の表にある名前）。
fn prefecture(text: &str) -> Option<&'static str> {
    let t = z2h(text);
    MIN_WAGE_2026
        .iter()
        .filter_map(|(p, _)| t.find(p).map(|i| (i, *p)))
        .min_by_key(|(i, _)| *i)
        .map(|(_, p)| p)
}

/// 給与を文ではなく入力した数値で持つ媒体（アイデムの CSV の給与種別・下限・上限）の値。
#[derive(Clone, Debug, Default)]
pub struct SalaryNumbers {
    /// 時給 / 日給 / 月給 / 年収。分からないときは None。
    pub kind: Option<&'static str>,
    pub lo: Option<f64>,
    pub hi: Option<f64>,
}

/// 掲載中（公開中）の 1 求人の指摘。ほかの状態は空。
pub fn check(rec: &Record) -> Vec<Finding> {
    check_with(rec, &[], None)
}

/// [`check`] に、共通の項目に無い文（`extra`）と、給与の数値（`numbers`）を足して点検する。
/// `numbers` があれば給与の種類と額は数値から読み（文からは読まない）、種類か下限が空なら「必要な欄が空」に入れる。
pub fn check_with(
    rec: &Record,
    extra: &[(&'static str, String)],
    numbers: Option<&SalaryNumbers>,
) -> Vec<Finding> {
    if rec.row.tab != PUBLISHED {
        return Vec::new();
    }
    let title = rec.row.title.clone().unwrap_or_default();
    let text = |k: &str| match rec.fields.get(k) {
        Some(Field::Ok(v)) => v.clone(),
        _ => String::new(),
    };
    let mut texts: Vec<(&str, String)> = vec![("キャッチコピー", title.clone())];
    texts.extend(TEXT_FIELDS.iter().map(|k| (*k, text(k))));
    texts.extend(extra.iter().cloned());
    let get = |k: &str| {
        texts
            .iter()
            .find(|(l, _)| *l == k)
            .map_or(String::new(), |(_, v)| v.clone())
    };
    let mut hits: Vec<(Category, String)> = Vec::new();
    let src_lab = if numbers.is_some() {
        "給与の数値"
    } else {
        "給与"
    };

    // 書きかけの語 / 文字化け
    static GARBLED: OnceLock<Regex> = OnceLock::new();
    let garbled = re(
        &GARBLED,
        r"[\u{3040}-\u{30FF}\u{4E00}-\u{9FFF}々ー][?\u{FFFD}]+[\u{3040}-\u{30FF}\u{4E00}-\u{9FFF}々ー]",
    );
    for (lab, v) in &texts {
        for w in DRAFT {
            if let Some(i) = v.find(w) {
                hits.push((Category::Placeholder, format!("{lab}：…{}…", snippet(v, i))));
            }
        }
        let found: Vec<&str> = garbled.find_iter(v).map(|m| m.as_str()).collect();
        if let Some(first) = found.first() {
            hits.push((
                Category::Mojibake,
                format!("{lab}：{}か所（例「{first}」）", found.len()),
            ));
        }
    }

    // 金額の書き間違い
    for lab in ["キャッチコピー", "給与", "仕事内容"] {
        let v = get(lab);
        for b in comma_bad(&v) {
            hits.push((Category::AmountTypo, format!("{lab}：カンマの位置「{b}」")));
        }
        for a in free_amounts(&v) {
            if a.yen >= 1e8 {
                hits.push((
                    Category::AmountTypo,
                    format!("{lab}：1億円以上「{}」", a.text),
                ));
            } else if (a.kind == "月給" || a.kind == "日給") && 0.0 < a.yen && a.yen < 1000.0 {
                hits.push((
                    Category::AmountTypo,
                    format!("{lab}：{}が3桁以下「{}」", a.kind, a.text),
                ));
            }
        }
    }

    // 必要な欄が空（取っていない項目は数えない）
    let mut empty: Vec<&str> = Vec::new();
    if title.trim().is_empty() {
        empty.push("キャッチコピー");
    }
    empty.extend(
        REQUIRED
            .iter()
            .copied()
            .filter(|k| rec.fields.get(k) == Some(&Field::Empty)),
    );
    let head = match numbers {
        Some(n) => {
            for (v, lab) in [(n.lo, "下限"), (n.hi, "上限")] {
                if let Some(v) = v.filter(|v| *v >= 1e8) {
                    hits.push((
                        Category::AmountTypo,
                        format!("給与の数値の{lab}が1億円以上 {}", yen_f(v)),
                    ));
                }
            }
            if n.kind.is_none() {
                empty.push("給与の種類");
            }
            if !n.lo.is_some_and(|v| v != 0.0) {
                empty.push("給与の下限");
            }
            match (n.kind, n.lo) {
                (Some(kind), Some(lo)) => Some(Pay {
                    kind,
                    lo: Some(lo),
                    hi: n.hi,
                }),
                _ => None,
            }
        }
        None => parse_structured(&get("給与")),
    };
    if !empty.is_empty() {
        hits.push((
            Category::EmptyFields,
            format!("空の欄：{}", empty.join("・")),
        ));
    }

    if let Some(Pay {
        kind,
        lo: Some(lo),
        hi,
    }) = head.filter(|p| p.lo.is_some_and(|v| v != 0.0))
    {
        let top = hi.filter(|h| *h >= lo);
        if let Some((_, blo, bhi)) = BAND.iter().find(|(k, _, _)| *k == kind) {
            for (v, lab) in [(Some(lo), ""), (hi, "の上限")] {
                if let Some(v) = v.filter(|v| *v != 0.0 && !(*blo <= *v && *v <= *bhi)) {
                    hits.push((
                        Category::TypeBand,
                        format!(
                            "{src_lab}{lab}：{kind} {} 円（{kind}の目安 {}〜{}）",
                            yen_f(v),
                            yen_f(*blo),
                            yen_f(*bhi)
                        ),
                    ));
                }
            }
        }
        if let Some(h) = hi.filter(|h| *h != 0.0 && *h < lo) {
            hits.push((
                Category::TypeBand,
                format!(
                    "{src_lab}：上限 {} 円が下限 {} 円より小さい",
                    yen_f(h),
                    yen_f(lo)
                ),
            ));
        }
        // 題名・キャッチコピーの額
        for a in free_amounts(&title) {
            if a.kind != kind || SKIP_NEAR.iter().any(|w| a.around.contains(w)) {
                continue;
            }
            if a.at_least && a.yen <= lo + a.tol {
                continue;
            }
            if a.yen < lo - a.tol || top.is_some_and(|t| a.yen > t + a.tol) {
                let range = match top {
                    Some(t) => format!("{}〜{}", yen_f(lo), yen_f(t)),
                    None => format!("{}〜", yen_f(lo)),
                };
                hits.push((
                    Category::HeadlineAmount,
                    format!("キャッチコピー「{}」／{src_lab} {kind} {range}", a.text),
                ));
            }
        }
        // 最低賃金
        match prefecture(&get("勤務地")).and_then(|p| min_wage(p).map(|mw| (p, mw))) {
            None => hits.push((
                Category::UnknownPrefecture,
                "勤務地から都道府県が分からない".to_string(),
            )),
            Some((pref, mw)) => {
                let work = get("勤務時間");
                let day = hours_from_text(&work);
                let (hourly, how) = match kind {
                    "時給" => (lo, "時給".to_string()),
                    "日給" => {
                        let h = day.unwrap_or(8.0);
                        (
                            lo / h,
                            format!(
                                "日給÷{}時間{}",
                                short(h),
                                if day.is_some() {
                                    ""
                                } else {
                                    "（時間の記載なし、8時間で計算）"
                                }
                            ),
                        )
                    }
                    _ => {
                        let annual = kind == "年収";
                        let monthly = if annual { lo / 12.0 } else { lo };
                        let all = texts
                            .iter()
                            .map(|(_, v)| v.as_str())
                            .collect::<Vec<_>>()
                            .join("\n");
                        let (mh, note) =
                            match (month_hours_from_text(&work), day, annual_holidays(&all)) {
                                (Some(m), _, _) => {
                                    (m, format!("（勤務時間の文の月 {} 時間）", short(m)))
                                }
                                (None, Some(d), Some(hol)) => (
                                    d * (365 - hol) as f64 / 12.0,
                                    format!(
                                        "（勤務時間の文 {} 時間×年間休日 {hol} 日から）",
                                        short(d)
                                    ),
                                ),
                                _ => (
                                    MONTH_MAX_HOURS,
                                    "（時間か年間休日の記載なし、月173.3時間で計算）".to_string(),
                                ),
                            };
                        (
                            monthly / mh,
                            format!(
                                "{} {} 円÷{mh:.1}時間{note}",
                                if annual { "年収÷12" } else { "月給" },
                                yen_f(lo)
                            ),
                        )
                    }
                };
                if hourly < mw as f64 {
                    hits.push((
                        Category::BelowMinWage,
                        format!(
                            "{src_lab}：{how} = {} 円（{pref} {} 円）",
                            yen_f(hourly),
                            yen(mw)
                        ),
                    ));
                }
            }
        }
    }

    // 年間休日の食い違い
    static HOLI: OnceLock<Regex> = OnceLock::new();
    let all = z2h(&texts
        .iter()
        .map(|(_, v)| v.as_str())
        .collect::<Vec<_>>()
        .join("\n"));
    let mut days: Vec<i64> = Vec::new();
    for c in re(
        &HOLI,
        r"年間休日\s*[:：]?\s*(実質)?\s*(\d{2,3})\s*日\s*(以上|〜|～|-|目指)?",
    )
    .captures_iter(&all)
    {
        let whole = c.get(0).expect("一致");
        let next = after(&all, whole.end(), 6);
        if c.get(1).is_some()
            || c.get(3).is_some()
            || next.contains("目指")
            || next.starts_with(['＋', '+'])
            || before(&all, whole.start(), 6).contains("実質")
        {
            continue;
        }
        if let Ok(d) = c[2].parse::<i64>() {
            if !days.contains(&d) {
                days.push(d);
            }
        }
    }
    if days.len() >= 2 {
        days.sort_unstable();
        let list: Vec<String> = days.iter().map(|d| format!("{d} 日")).collect();
        hits.push((
            Category::HolidayMismatch,
            format!("年間休日が {} と書いてある", list.join("・")),
        ));
    }

    // 区分ごとに 1 つにまとめる（強い区分を先に）
    let mut out: Vec<(Category, Vec<String>)> = Vec::new();
    for (category, detail) in hits {
        match out.iter_mut().find(|(c, _)| *c == category) {
            Some((_, list)) => list.push(detail),
            None => out.push((category, vec![detail])),
        }
    }
    out.sort_by_key(|(c, _)| (c.severity(), *c));
    out.into_iter()
        .map(|(category, list)| finding(category, places(list)))
        .collect()
}
