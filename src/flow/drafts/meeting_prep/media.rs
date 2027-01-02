//! 求人媒体の記録 (取引の「外部求人媒体_…」の項目) と、会社の採用ページの見つけ方。
//!
//! 記録は、別の仕組みが毎週 5 媒体を見て HubSpot に書いたもの。**ここから媒体を読みには行かない**。
//! 記録が無い会社だけ、会社のサイトの中の採用ページを 1 枚読む (読む所は [`super`] の `fetch_page`。`robots.txt` も同じに確かめる)

use chrono::NaiveDate;

use super::{html_to_text, same_site, strip_www};

/// 取引から読む項目
pub(super) const PROPS: &[&str] = &[
    "recruit_media_observed_list",
    "recruit_media_observed_job_count",
    "recruit_media_last_observed_at",
    "recruit_media_observation_status",
    "recruit_media_observed_job_categories",
    "recruit_media_salary_text",
    "recruit_media_recruit_reason",
    "recruit_media_hiring_count",
    "recruit_media_posting_start_date_observed",
    "recruit_media_posting_end_date_observed",
    "recruit_media_salary_change",
    "recruit_media_salary_changed_at",
    "recruit_media_content_change_categories",
    "recruit_media_content_changed_at",
    "recruit_media_posting_extended_at",
    "recruit_media_match_confidence",
    "recruit_media_observed_urls",
];

/// 使う 5 媒体 (項目の値, 画面の名前, 求人のページの宛先)
const MEDIA: [(&str, &str, &str); 6] = [
    ("hellowork", "ハローワーク", "hellowork.mhlw.go.jp"),
    ("doda", "doda", "doda.jp"),
    ("doda_agent", "doda（人材紹介）", "doda.jp"),
    ("mynavi_chuto", "マイナビ転職", "tenshoku.mynavi.jp"),
    ("en_tenshoku", "エン転職", "employment.en-japan.com"),
    ("driver_job", "ドライバージョブ", "driver.job-j.net"),
];
/// 記録が古いと添える日数
const OLD_DAYS: i64 = 30;
/// 出す求人のリンクの上限
const MAX_LINKS: usize = 5;
/// 1 つの欄の長さの上限
const MAX_CHARS: usize = 300;

/// 媒体の記録
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Media {
    /// 5 媒体のどれかの記録がある
    pub seen: bool,
    /// (欄の名前, 値)
    pub lines: Vec<(String, String)>,
    /// (媒体の名前, 求人の URL)
    pub links: Vec<(String, String)>,
    pub warning: Option<String>,
}

fn cut(s: &str) -> String {
    if s.chars().count() <= MAX_CHARS {
        return s.into();
    }
    s.chars().take(MAX_CHARS).chain(['…']).collect()
}

/// 取引の項目から、出す欄を作る
pub(super) fn read(get: impl Fn(&str) -> Option<String>, today: NaiveDate) -> Media {
    let list = |k: &str| -> Vec<String> {
        let v = get(k).unwrap_or_default();
        (v.split(';').map(str::trim).filter(|s| !s.is_empty()))
            .map(String::from)
            .collect()
    };
    let date = |k: &str| {
        let v = get(k)?;
        NaiveDate::parse_from_str(v.get(..10)?, "%Y-%m-%d").ok()
    };
    let day = |d: NaiveDate| d.format("%Y/%m/%d").to_string();
    let found = list("recruit_media_observed_list");
    let names: Vec<&str> = (MEDIA.iter())
        .filter(|(k, ..)| found.iter().any(|f| f == k))
        .map(|(_, n, _)| *n)
        .collect();
    let mut m = Media::default();
    let mut add = |label: &str, v: String| {
        if !v.is_empty() {
            m.lines.push((label.into(), cut(&v)));
        }
    };
    if names.is_empty() {
        add(
            "求人媒体の記録",
            "ありません（ハローワーク・doda・マイナビ転職・エン転職・ドライバージョブ）".into(),
        );
        return m;
    }
    let mut head = vec![];
    if let Some(n) = get("recruit_media_observed_job_count") {
        head.push(format!("求人 {n} 件"));
    }
    let last = date("recruit_media_last_observed_at");
    if let Some(d) = last {
        head.push(format!("{} に確認", day(d)));
    }
    match get("recruit_media_observation_status").as_deref() {
        Some("今回未検出") => head.push("その後の確認では見つかっていません".into()),
        Some("掲載終了推定") => head.push("掲載は終わった見込みです".into()),
        Some("要確認") => head.push("記録に確かめの印が付いています".into()),
        _ => {}
    }
    if last.is_some_and(|d| (today - d).num_days() > OLD_DAYS) {
        head.push(format!("{OLD_DAYS} 日より前の記録です"));
    }
    let head = match head.join("。") {
        h if h.is_empty() => h,
        h => format!("（{h}）"),
    };
    add("求人媒体の記録", format!("{}{head}", names.join("・")));
    let one_line = |k: &str| {
        let v = get(k).unwrap_or_default();
        (v.lines().map(str::trim).filter(|l| !l.is_empty()))
            .collect::<Vec<_>>()
            .join(" / ")
    };
    add(
        "媒体の求人の職種",
        one_line("recruit_media_observed_job_categories"),
    );
    add("媒体の求人の給与", one_line("recruit_media_salary_text"));
    let mut why = list("recruit_media_recruit_reason").join("・");
    if let Some(n) = get("recruit_media_hiring_count").filter(|n| n != "0") {
        why.push_str(&format!("（募集 {n} 人）"));
    }
    add("媒体の求人の募集理由", why);
    let period = match (
        date("recruit_media_posting_start_date_observed"),
        date("recruit_media_posting_end_date_observed"),
    ) {
        (None, None) => String::new(),
        (a, b) => format!(
            "{}〜{}",
            a.map(day).unwrap_or_default(),
            b.map(day).unwrap_or_default()
        ),
    };
    add("媒体の掲載の期間（推定）", period);
    let at = |k: &str| date(k).map_or_else(String::new, |d| format!("（{}）", day(d)));
    let mut changes = vec![];
    if let Some(v) = get("recruit_media_salary_change") {
        let v = if v == "変更あり" {
            "変えた"
        } else {
            v.as_str()
        };
        changes.push(format!(
            "給与を{v}{}",
            at("recruit_media_salary_changed_at")
        ));
    }
    let parts = list("recruit_media_content_change_categories");
    if !parts.is_empty() {
        changes.push(format!(
            "{}が変わった{}",
            parts.join("・"),
            at("recruit_media_content_changed_at")
        ));
    }
    if date("recruit_media_posting_extended_at").is_some() {
        changes.push(format!(
            "掲載を延ばした{}",
            at("recruit_media_posting_extended_at")
        ));
    }
    add("媒体の求人の変化", changes.join("、"));
    m.seen = true;
    for url in get("recruit_media_observed_urls")
        .unwrap_or_default()
        .lines()
    {
        let Ok(u) = reqwest::Url::parse(url.trim()) else {
            continue;
        };
        let host = u.host_str().unwrap_or_default();
        let name = (MEDIA.iter())
            .find(|(.., h)| host == *h || host.ends_with(&format!(".{h}")))
            .map(|(_, n, _)| n.to_string());
        if let Some(name) = name.filter(|_| u.scheme() == "https" && m.links.len() < MAX_LINKS) {
            m.links.push((name, u.to_string()));
        }
    }
    m.warning = get("recruit_media_match_confidence")
        .filter(|c| c == "中" || c == "低")
        .map(|c| {
            format!("求人媒体の記録は、会社の突き合わせの確かさが「{c}」です。別の会社の求人かもしれません")
        });
    m
}

// ---------------------------------------------------------------------------
// 会社の採用ページ
// ---------------------------------------------------------------------------

/// 採用ページの見つかり方
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Recruit {
    /// 同じサイトの中にある
    Here(reqwest::Url),
    /// 別のサイトにある (読まない)
    Elsewhere(reqwest::Url),
    None,
}

const WORDS: [&str; 6] = ["採用", "求人", "リクルート", "recruit", "career", "募集"];
const PATHS: [&str; 5] = ["recruit", "saiyo", "career", "employ", "kyujin"];

/// 読んだページのリンクから、採用ページを 1 つ選ぶ
pub(super) fn recruit_link(html: &str, page: &str) -> Recruit {
    static LINK: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let link = LINK.get_or_init(|| {
        regex::Regex::new(r#"(?is)<a\s[^>]*?href\s*=\s*["']([^"'#]+)[^"']*["'][^>]*>(.*?)</a>"#)
            .expect("リンクの形")
    });
    let Ok(base) = reqwest::Url::parse(page) else {
        return Recruit::None;
    };
    let mut best: Option<(u8, reqwest::Url)> = None;
    for c in link.captures_iter(html) {
        let Ok(u) = base.join(c[1].trim().replace("&amp;", "&").as_str()) else {
            continue;
        };
        let path = u.path().to_ascii_lowercase();
        let file = [".pdf", ".jpg", ".png", ".doc", ".docx", ".xls", ".xlsx"];
        if !matches!(u.scheme(), "http" | "https")
            || u.path().trim_end_matches('/') == base.path().trim_end_matches('/')
                && u.host_str() == base.host_str()
            || file.iter().any(|e| path.ends_with(e))
        {
            continue;
        }
        let text = html_to_text(&c[2]).to_lowercase();
        let host = (
            u.host_str().unwrap_or_default(),
            base.host_str().unwrap_or_default(),
        );
        let here = strip_www(host.0) == strip_www(host.1) || same_site(host.1, host.0);
        // 同じサイトのもの、文字に「採用」があるもの、の順
        let score = match (
            here,
            WORDS.iter().any(|w| text.contains(w)),
            PATHS.iter().any(|w| path.contains(w)),
        ) {
            (true, true, true) => 5,
            (true, true, false) => 4,
            (true, false, true) => 3,
            (false, true, _) => 1,
            _ => continue,
        };
        if best.as_ref().is_none_or(|(s, _)| score > *s) {
            best = Some((score, u));
        }
    }
    match best {
        Some((1, u)) => Recruit::Elsewhere(u),
        Some((_, u)) => Recruit::Here(u),
        None => Recruit::None,
    }
}

/// 採用ページの文から、求人の条件らしい行を抜き出す (言い換えない)
pub(super) fn recruit_lines(text: &str) -> Vec<String> {
    const KEYS: [&str; 9] = [
        "募集職種",
        "職種",
        "雇用形態",
        "月給",
        "時給",
        "年収",
        "給与",
        "勤務地",
        "募集人数",
    ];
    let mut out: Vec<String> = Vec::new();
    for l in text.lines().map(str::trim) {
        let n = l.chars().count();
        if (6..=80).contains(&n)
            && KEYS.iter().any(|k| l.contains(k))
            && !out.iter().any(|o| o == l)
        {
            out.push(l.into());
            if out.len() == 6 {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn media(v: &[(&'static str, &str)]) -> Media {
        let m: HashMap<_, _> = v.iter().map(|(k, v)| (*k, v.to_string())).collect();
        read(
            |k| m.get(k).cloned(),
            NaiveDate::from_ymd_opt(2027, 1, 2).unwrap(),
        )
    }

    #[test]
    fn 記録を欄にし_5媒体のほかは出さない() {
        let m = media(&[
            ("recruit_media_observed_list", "driver_job;hellowork;baitoru_next"),
            ("recruit_media_observed_job_count", "3"),
            ("recruit_media_last_observed_at", "2026-12-28"),
            ("recruit_media_observation_status", "継続確認"),
            ("recruit_media_salary_text", "月給20万円~25万円\n月給30万円"),
            ("recruit_media_recruit_reason", "欠員補充;増員"),
            ("recruit_media_hiring_count", "4"),
            ("recruit_media_posting_start_date_observed", "2026-11-10"),
            ("recruit_media_salary_change", "上げた"),
            ("recruit_media_salary_changed_at", "2026-11-24"),
            ("recruit_media_match_confidence", "最高"),
            ("recruit_media_observed_urls", "https://driver.job-j.net/x\nhttps://www.hellowork.mhlw.go.jp/y\nhttps://evil.example/z\n…他5件"),
        ]);
        let get = |k: &str| {
            let v = m.lines.iter().find(|(l, _)| l == k);
            v.map(|(_, v)| v.as_str()).unwrap_or("（無い）")
        };
        assert!(m.seen && m.warning.is_none());
        assert_eq!(
            get("求人媒体の記録"),
            "ハローワーク・ドライバージョブ（求人 3 件。2026/12/28 に確認）"
        );
        assert_eq!(get("媒体の求人の給与"), "月給20万円~25万円 / 月給30万円");
        assert_eq!(get("媒体の求人の募集理由"), "欠員補充・増員（募集 4 人）");
        assert_eq!(get("媒体の掲載の期間（推定）"), "2026/11/10〜");
        assert_eq!(get("媒体の求人の変化"), "給与を上げた（2026/11/24）");
        assert_eq!(get("媒体の求人の職種"), "（無い）");
        assert_eq!(m.links.len(), 2);
    }

    #[test]
    fn 無い_古い_突き合わせの弱い記録は_そう書く() {
        let none = media(&[("recruit_media_observed_list", "baitoru_next")]);
        assert!(!none.seen && none.lines[0].1.starts_with("ありません"));
        let old = media(&[
            ("recruit_media_observed_list", "doda"),
            ("recruit_media_last_observed_at", "2026-11-20"),
            ("recruit_media_observation_status", "掲載終了推定"),
            ("recruit_media_match_confidence", "中"),
        ]);
        let v = &old.lines[0].1;
        assert!(
            v.contains("終わった見込み") && v.contains("30 日より前"),
            "{v}"
        );
        assert!(old.warning.unwrap().contains("「中」"));
    }

    #[test]
    fn 採用ページは_同じサイトの中から1つだけ選ぶ() {
        let html = r##"<a href="/">トップ</a><a href="#recruit">採用</a>
            <a href="/recruit.pdf">採用案内</a><a class="x" href="/company/">会社概要</a>
            <a href="https://jobs.example.com/a">採用サイト</a>
            <a href="/recruit/?a=1&amp;b=2"><span>採用情報</span></a>"##;
        let Recruit::Here(u) = recruit_link(html, "https://www.kaku.example.jp/") else {
            panic!()
        };
        assert_eq!(u.as_str(), "https://www.kaku.example.jp/recruit/?a=1&b=2");
        let out = r#"<a href="https://jobs.example.com/a">採用情報</a>"#;
        assert!(matches!(
            recruit_link(out, "https://kaku.example.jp/"),
            Recruit::Elsewhere(_)
        ));
        assert_eq!(
            recruit_link(
                "<a href='/company/'>会社概要</a>",
                "https://kaku.example.jp/"
            ),
            Recruit::None
        );
    }

    #[test]
    fn 求人の条件の行だけを_そのまま抜き出す() {
        let t = "採用情報\n私たちと働きませんか\n募集職種：大型ドライバー\n月給 25万円〜\n募集職種：大型ドライバー\n";
        assert_eq!(
            recruit_lines(t),
            ["募集職種：大型ドライバー", "月給 25万円〜"]
        );
    }
}
