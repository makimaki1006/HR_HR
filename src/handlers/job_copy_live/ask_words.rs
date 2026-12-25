//! 質問の文を、AI を使わずにコードで読むところ（期間・取引の番号・伏せ字・外す条件・雇用形態）。
//!
//! 期間は AI の読み違いに気づけないので、日付は全部ここで決める。読めない言い方は使わず、
//! 「使えなかった条件」として返す。
use super::listings::tools::applied::MAX_DAYS;
use chrono::{Datelike, Days, Months, NaiveDate};
use regex::{Captures, Regex};
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("固定の正規表現")
}

/// URL に使える文字だけ。すぐ後ろに日本語が続いても、そこで切れる。
static URL: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(?:https?://[a-z0-9.\-:]+|[a-z0-9\-]+(?:\.[a-z0-9\-]+)*\.[a-z]{2,}/)[a-z0-9\-._~:/?#\[\]@!$&'*+;=%]*",
    )
});
static MAIL: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"[A-Za-z0-9._%+\-]+\s{0,2}@\s{0,2}[A-Za-z0-9\-]+(?:\.[A-Za-z0-9\-]+)*|[^\s@()（）「」、。,]{1,20}\s{0,2}@\s{0,2}[A-Za-z0-9\-]+(?:\.[A-Za-z0-9\-]+)+",
    )
});
/// 「taro(at)example.com」「taroアットマークexample.com」のように、@ や点を言葉で書いたもの。
static SPELLED_MAIL: LazyLock<Regex> = LazyLock::new(|| {
    const DOT: &str = r"(?:\s?[(\[<{【]\s?(?:dot|ドット)\s?[)\]>}】]\s?|ドット|\sdot\s|\.)";
    re(&format!(
        r"(?i)[a-z0-9._%+\-]+(?:\s{{0,2}}(?:[(\[<{{【]\s?(?:at|アットマーク|アット|あっと|@)\s?[)\]>}}】]|アットマーク|アット|あっと)\s{{0,2}}[a-z0-9\-]+(?:{DOT}[a-z0-9\-]+)*|\sat\s[a-z0-9\-]+(?:{DOT}[a-z0-9\-]+)+)"
    ))
});
/// メールアドレスを `with` に置き換える。
fn without_mails(text: &str, with: &str) -> String {
    let text = MAIL.replace_all(text, with);
    SPELLED_MAIL.replace_all(&text, with).into_owned()
}
/// 電話番号の形。0・+81・81・頭の 0 が無い 70/80/90 で始まる 3 つの固まり。区切りは無し・横棒・点・中点・斜線・下線・空白・かっこ・読点・コロン・「の」。
/// 日付なども当たるので、桁数は `is_phone` で確かめる。
static PHONE: LazyLock<Regex> = LazyLock::new(|| {
    const SEP: &str = r"[()\-‐‑‒–—―−ー~〜.・·/_ 、,:;の]{0,3}";
    re(&format!(
        r"(^|[^0-9\-/.]|[^0-9][\-/.])((?:\+?81{SEP}0?{SEP}|\(?0|[789]0){SEP}[0-9]{{1,4}}{SEP}[0-9]{{1,4}}{SEP}[0-9]{{3,4}}[0-9]*)"
    ))
});
fn is_phone(raw: &str) -> bool {
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    let split = !raw.chars().all(|c| c.is_ascii_digit());
    let mobile = |d: &str| ["70", "80", "90"].iter().any(|h| d.starts_with(h));
    if let Some(rest) = digits.strip_prefix("81").filter(|_| !raw.starts_with('0')) {
        let rest = rest.trim_start_matches('0');
        // 81 で始まる長い番号は取引の番号かもしれないので、+ か区切りがあるか、携帯の形のときだけ。
        return (8..=10).contains(&rest.len()) && (split || (rest.len() == 10 && mobile(rest)));
    }
    if digits.starts_with('0') {
        // 点・斜線・空白でつながった日付は、10 桁にならない。
        let loose = raw.contains(['.', '/', '・', '·', '_', ' ', '、', ',', ':', ';', 'の']);
        return (10..=11).contains(&digits.len()) || (!loose && digits.len() >= 8);
    }
    digits.len() == 10 && mobile(&digits)
}
/// 電話番号を `with` に置き換える。「〇九〇…」のような漢数字の番号は、数字に直してから見る。
fn without_phones(text: &str, with: &str) -> String {
    const DIGITS: &str = "〇一二三四五六七八九";
    static KANJI: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r"[〇○零一二三四五六七八九0-9][〇○零一二三四五六七八九0-9()\-‐‑‒–—―−ー~〜.・·/_ 、,:;の]{7,}",
        )
    });
    let text = KANJI.replace_all(text, |c: &Captures| {
        if c[0]
            .chars()
            .all(|c| c != '○' && c != '零' && !DIGITS.contains(c))
        {
            return c[0].to_owned();
        }
        let digits: String = c[0]
            .chars()
            .map(|c| match c {
                '○' | '零' => '0',
                c => DIGITS
                    .chars()
                    .position(|d| d == c)
                    .and_then(|i| char::from_digit(i as u32, 10))
                    .unwrap_or(c),
            })
            .collect();
        let hidden = without_ascii_phones(&digits, with, false);
        if hidden == digits {
            c[0].to_owned()
        } else {
            hidden
        }
    });
    let deal = text.contains("取引");
    without_ascii_phones(&text, with, deal)
}
fn without_ascii_phones(text: &str, with: &str, deal: bool) -> String {
    // 「取引 9012345678」のような 10 桁の番号は、取引と書いてあれば（`deal`）電話とみなさない。
    PHONE
        .replace_all(text, |c: &Captures| {
            let bare = c[2].chars().all(|c| c.is_ascii_digit()) && !c[2].starts_with('0');
            if is_phone(&c[2]) && !(bare && deal) {
                format!("{}{with}", &c[1])
            } else {
                c[0].to_owned()
            }
        })
        .into_owned()
}
static NUMBER: LazyLock<Regex> = LazyLock::new(|| re(r"[0-9]{9,}"));

/// AI に渡す文。URL・メール・電話・長い番号は、種類の名前に置き換える。
pub(super) fn masked(question: &str) -> String {
    let text: String = question.nfkc().collect();
    let text = URL.replace_all(&text, "（取引のURL）");
    let text = without_mails(&text, "（メール）");
    let text = without_phones(&text, "（電話番号）");
    NUMBER.replace_all(&text, "（取引の番号）").into_owned()
}
/// 電話番号かメールアドレスが書いてある。
pub(super) fn has_contact(question: &str) -> bool {
    let text = masked(question);
    text.contains("（メール）") || text.contains("（電話番号）")
}
/// 取引の番号（HubSpot の取引の URL、または 9〜20 桁の数字）。電話番号と、取引でない URL の番号は使わない。
/// 書いてある順で、同じ番号は 1 つにまとめる。
pub(super) fn deal_ids(question: &str) -> Vec<String> {
    static DEAL: LazyLock<Regex> = LazyLock::new(|| re(r"/(?:record/0-3|deal)/([0-9]{1,20})"));
    let text: String = question.nfkc().collect();
    let mut ids: Vec<String> = URL
        .find_iter(&text)
        .filter_map(|url| DEAL.captures(url.as_str()).map(|c| c[1].to_owned()))
        .collect();
    let rest = URL.replace_all(&text, " ");
    let rest = without_mails(&rest, " ");
    let rest = without_phones(&rest, " ");
    ids.extend(
        NUMBER
            .find_iter(&rest)
            .map(|m| m.as_str().to_owned())
            .filter(|n| n.len() <= 20),
    );
    let mut seen = std::collections::BTreeSet::new();
    ids.retain(|id| seen.insert(id.clone()));
    ids
}

/// 「以外」「除く」のように、何かを外す言い方がある。
pub(super) fn excludes(plain: &str) -> bool {
    static NG: LazyLock<Regex> = LazyLock::new(|| re(r"(?:^|[^a-z])ng(?:[^a-z]|$)"));
    NG.is_match(plain)
        || [
            "以外",
            "いがい",
            "除く",
            "除い",
            "除き",
            "除け",
            "除外",
            "覗い",
            "のぞく",
            "のぞい",
            "のぞき",
            "省く",
            "省い",
            "抜き",
            "抜い",
            "外し",
            "外す",
            "ではない",
            "ではなく",
            "じゃない",
            "じゃなく",
            "でない",
            "でなく",
            "含まない",
            "含まず",
            "含めない",
            "含めず",
            "なしで",
            "無しで",
            "抜かし",
            "カットし",
            "カットで",
            "省略",
            "無視し",
            "スキップ",
            "いらない",
            "要らない",
        ]
        .iter()
        .any(|w| plain.contains(w))
}
/// 「〜ない」「〜のほか」が残っている（「教えてくれない？」のような頼み方は数えない）。
pub(super) fn negated(plain: &str) -> bool {
    let mut text = plain.to_owned();
    for w in [
        "くれない",
        "もらえない",
        "いただけない",
        "くれません",
        "もらえません",
        "いただけません",
        "ありませんか",
        "すみません",
        "すいません",
        "かもしれない",
        "わからない",
        "分からない",
        "その他",
    ] {
        text = text.replace(w, "");
    }
    ["ない", "ません", "無い", "のほか", "の他"]
        .iter()
        .any(|w| text.contains(w))
}

/// 「事務か営業」「架空さんと見本さん」のように、2 つ以上の言葉が並んでいる。
pub(super) fn several(value: &str) -> bool {
    static JOINED: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r"[\p{Han}\p{Katakana}ーA-Za-z0-9](?:さん|の担当)?(?:か|と|や|または|もしくは|および|及び)[\p{Han}\p{Katakana}A-Za-z0-9]|[^\s][、,・/&][^\s]",
        )
    });
    JOINED.is_match(value)
}

/// 条件に使った言葉と、聞き方の言葉を抜いて、残った中身のある言葉。AI が黙って落とした条件に気づくために使う。
pub(super) fn leftover(plain: &str, used: &[String]) -> Vec<String> {
    const ASKING: [&str; 65] = [
        "ランキング",
        "都道府県",
        "多い順",
        "取引先",
        "担当者",
        "勤務地",
        "求人票",
        "契約先",
        "リスト",
        "データ",
        "エリア",
        "メディア",
        "応募者",
        "応募",
        "求人",
        "案件",
        "一覧",
        "一番",
        "最近",
        "直近",
        "現在",
        "表示",
        "全部",
        "全体",
        "全員",
        "順番",
        "件数",
        "会社",
        "企業",
        "顧客",
        "担当",
        "自分",
        "取引",
        "状態",
        "状況",
        "獲得",
        "期間",
        "地域",
        "勤務",
        "職種",
        "仕事",
        "媒体",
        "上位",
        "今日",
        "場所",
        "原稿",
        "名前",
        "以内",
        "以降",
        "何件",
        "何社",
        "募集",
        "確認",
        "集計",
        "抽出",
        "検索",
        "弊社",
        "当社",
        "社内",
        "教え",
        "来て",
        "出し",
        "見せ",
        "お願",
        "hubspot",
    ];
    static CONTENT: LazyLock<Regex> =
        LazyLock::new(|| re(r"[\p{Han}\p{Katakana}ー0-9a-z]{2,}|[0-9]"));
    let mut used: Vec<&str> = used.iter().map(String::as_str).chain(ASKING).collect();
    used.retain(|w| !w.is_empty());
    used.sort_by_key(|w| std::cmp::Reverse(w.len()));
    let mut text = plain.to_owned();
    for w in used {
        text = text.replace(w, " ");
    }
    let mut left: Vec<String> = CONTENT
        .find_iter(&text)
        .map(|m| m.as_str().to_owned())
        .collect();
    if plain.contains("ごと") {
        left.push("ごと".into());
    }
    if plain.replace("特別", "").contains('別') {
        left.push("別".into());
    }
    left
}

const EMPLOYMENT: [&str; 12] = [
    "正社員",
    "正職員",
    "契約社員",
    "嘱託社員",
    "嘱託",
    "派遣社員",
    "パートタイム",
    "パート",
    "アルバイト",
    "バイト",
    "業務委託",
    "フルタイム",
];
/// 文から雇用形態の言葉を抜き、残りと、あった言葉を返す。
pub(super) fn split_employment(text: &str) -> (String, Vec<&'static str>) {
    // 別の言葉の一部になっているものは、先に逃がす。
    const KEEP: [(&str, &str); 4] = [
        ("パートナー", "\u{1}"),
        ("デパート", "\u{2}"),
        ("アパート", "\u{3}"),
        ("リクロジバイト", "\u{4}"),
    ];
    let mut rest = text.to_owned();
    for (word, mark) in KEEP {
        rest = rest.replace(word, mark);
    }
    let mut found = vec![];
    for word in EMPLOYMENT {
        if rest.contains(word) {
            found.push(word);
            rest = rest.replace(word, "");
        }
    }
    for (word, mark) in KEEP {
        rest = rest.replace(mark, word);
    }
    (rest, found)
}

/// 質問から読んだ期間。
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Period {
    pub(super) window: Option<(NaiveDate, NaiveDate)>,
    /// 日付まで決められた言い方。
    pub(super) read: Vec<String>,
    /// 期間らしいが使えなかった言い方。
    pub(super) unused: Vec<String>,
}

type Window = (NaiveDate, NaiveDate);
struct Token {
    start: usize,
    end: usize,
    /// `None` は、期間の言葉だが日付を決められないもの。
    window: Option<Window>,
}

const DATE: &str = r"(?:(\d{4})[年/\-])?(\d{1,2})(?:月|/)(\d{1,2})日?|(\d{4})-(\d{1,2})-(\d{1,2})";
const NUM: &str = r"(\d{1,3}|[一二三四五六七八九十]{1,3})";

fn number(text: &str) -> Option<u64> {
    if let Ok(n) = text.parse() {
        return Some(n);
    }
    let digit = |c: char| {
        "一二三四五六七八九"
            .chars()
            .position(|d| d == c)
            .map(|i| i as u64 + 1)
    };
    match text.split_once('十') {
        Some((tens, ones)) => {
            let part = |s: &str, empty: u64| {
                if s.is_empty() {
                    Some(empty)
                } else {
                    s.chars().next().and_then(digit)
                }
            };
            Some(part(tens, 1)? * 10 + part(ones, 0)?)
        }
        None if text.chars().count() == 1 => text.chars().next().and_then(digit),
        None => None,
    }
}
fn month_end(first: NaiveDate) -> NaiveDate {
    first
        .checked_add_months(Months::new(1))
        .and_then(|d| d.pred_opt())
        .unwrap_or(first)
}

/// 期間の言葉を、左から順に、長い言い方を優先して拾う。
fn tokens(text: &str, today: NaiveDate) -> Vec<Token> {
    type Read = fn(&Captures, NaiveDate) -> Option<Window>;
    static RULES: LazyLock<Vec<(Regex, Read)>> = LazyLock::new(|| {
        vec![
            // 先に拾わないと「先週」「先月」「3月」だけが残るもの。
            (
                re(r"(?:先々|先先|先|前|今)週(?:末|明け)|(?:(?:先々|先先|先|前|今)月|\d{1,2}月)(?:末|初め?|頭)|[一二三四五六七八九十]{1,3}月"),
                |_, _| None,
            ),
            // 日付。年が無く先の日付なら、前の年。
            (re(DATE), |c, today| {
                let get = |i: usize| c.get(i).and_then(|m| m.as_str().parse::<u32>().ok());
                let year = get(1).or(get(4));
                let (month, day) = (get(2).or(get(5))?, get(3).or(get(6))?);
                let on = |y: i32| NaiveDate::from_ymd_opt(y, month, day);
                let date = match year {
                    Some(y) => on(y as i32)?,
                    None => on(today.year())
                        .filter(|d| *d <= today)
                        .or_else(|| on(today.year() - 1))?,
                };
                Some((date, date))
            }),
            // 直近14日・過去2週間・10日間・3か月以内。前か後ろに印が要る（「10日」だけは日付かもしれない）。
            (
                re(&format!(
                    r"(?:(?:直近|過去|最近|ここ|この|今から)の?{NUM}(日|週|[かヶカケヵ箇ヵ]月)(?:間|以内|分)*)|(?:{NUM}(日|週|[かヶカケヵ箇]月)(?:間|以内)+)"
                )),
                |c, today| {
                    let n = number(c.get(1).or(c.get(3))?.as_str())?;
                    let unit = c.get(2).or(c.get(4))?.as_str();
                    let from = match unit {
                        "日" => today.checked_sub_days(Days::new(n.checked_sub(1)?))?,
                        "週" => today.checked_sub_days(Days::new((n * 7).checked_sub(1)?))?,
                        _ => today
                            .checked_sub_months(Months::new(n as u32))?
                            .succ_opt()?,
                    };
                    (from <= today).then_some((from, today))
                },
            ),
            (re(&format!("{NUM}日前")), |c, today| {
                let d = today.checked_sub_days(Days::new(number(&c[1])?))?;
                Some((d, d))
            }),
            // 3月・2026年3月・去年の12月。年が無く先の月なら、前の年。
            (
                re(r"(?:(\d{4}|昨|去|今|本)年の?)?(\d{1,2})月"),
                |c, today| {
                    let month: u32 = c[2].parse().ok()?;
                    let on = |y: i32| NaiveDate::from_ymd_opt(y, month, 1);
                    let first = match c.get(1).map(|m| m.as_str()) {
                        Some("昨" | "去") => on(today.year() - 1)?,
                        Some("今" | "本") => on(today.year())?,
                        Some(y) => on(y.parse().ok()?)?,
                        None => on(today.year())
                            .filter(|d| *d <= today)
                            .or_else(|| on(today.year() - 1))?,
                    };
                    Some((first, month_end(first)))
                },
            ),
            (
                re("一昨日|おととい|おとつい|昨日|きのう|本日|今日|きょう|先々週|先先週|先週|前週|今週|先々月|先先月|先月|前月|今月|当月"),
                |c, today| {
                    let monday =
                        today - Days::new(u64::from(today.weekday().num_days_from_monday()));
                    let day = |n: u64| today - Days::new(n);
                    let week = |n: u64| (monday - Days::new(7 * n), monday - Days::new(7 * n) + Days::new(6));
                    let month = |n: u32| {
                        let first = today.with_day(1)?.checked_sub_months(Months::new(n))?;
                        Some((first, month_end(first)))
                    };
                    match &c[0] {
                        "一昨日" | "おととい" | "おとつい" => Some((day(2), day(2))),
                        "昨日" | "きのう" => Some((day(1), day(1))),
                        "本日" | "今日" | "きょう" => Some((today, today)),
                        "先々週" | "先先週" => Some(week(2)),
                        "先週" | "前週" => Some(week(1)),
                        "今週" => Some(week(0)),
                        "先々月" | "先先月" => month(2),
                        "先月" | "前月" => month(1),
                        _ => month(0),
                    }
                },
            ),
            (re(r"(\d{4}|昨|去|今|本)年"), |c, today| {
                let year = match &c[1] {
                    "昨" | "去" => today.year() - 1,
                    "今" | "本" => today.year(),
                    y => y.parse().ok()?,
                };
                Some((
                    NaiveDate::from_ymd_opt(year, 1, 1)?,
                    NaiveDate::from_ymd_opt(year, 12, 31)?,
                ))
            }),
            // 日付を決められない言い方。使えなかった条件に出す。
            (
                re(r"前半|後半|上旬|中旬|下旬|初旬|月初め?|月末|月頭|週末|週明け|週初め|年末|年始|年度|半月|半年|半期|四半期|上期|下期|連休|お盆|平日|土日|祝日|[月火水木金土日]曜日?|午前中?|午後|今朝|ゆうべ|夕べ|昨夜|昨晩|一昨年|毎[日週月年]|数(?:日|週|[かヶカケヵ箇]月|年)間?|来[週月年]|(?:\d{1,3}|[一二三四五六七八九十]{1,3})(?:週|[かヶカケヵ箇]月|年|時間)間?前?|\d{1,3}[日時]|[一二三四五六七八九十]{1,3}日[にのかま]"),
                |_, _| None,
            ),
        ]
    });
    let mut out: Vec<Token> = vec![];
    let mut at = 0;
    while at < text.len() {
        // 同じ場所から始まるなら、先に書いた決まりを使う。
        let Some((_, c, read)) = RULES
            .iter()
            .enumerate()
            .filter_map(|(i, (rule, read))| {
                let c = rule.captures_at(text, at)?;
                Some(((c.get(0)?.start(), i), c, read))
            })
            .min_by_key(|(key, _, _)| *key)
        else {
            break;
        };
        let Some(whole) = c.get(0) else { break };
        out.push(Token {
            start: whole.start(),
            end: whole.end(),
            window: read(&c, today),
        });
        at = whole.end();
    }
    out
}

/// 質問の文から期間を決める。`copied` は AI が写した期間の言葉（拾い漏れに気づくためだけに使う）。
pub(super) fn period(question: &str, copied: &str, today: NaiveDate) -> Period {
    let compact = |s: &str| -> String {
        masked(s)
            .nfkc()
            .filter(|c| !c.is_whitespace())
            .map(|c| if "〜～~–—".contains(c) { '~' } else { c })
            .collect()
    };
    let text = compact(question);
    let found = tokens(&text, today);
    let mut windows: Vec<(usize, usize, Window)> = vec![];
    let mut unused: Vec<String> = vec![];
    let mut read: Vec<String> = vec![];
    let mut i = 0;
    while i < found.len() {
        let t = &found[i];
        i += 1;
        let Some((from, mut to)) = t.window else {
            unused.push(text[t.start..t.end].to_owned());
            continue;
        };
        let mut end = t.end;
        let rest = &text[t.end..];
        let mark = ["から", "以降", "以来", "~", "-"]
            .into_iter()
            .find(|m| rest.starts_with(m));
        if let Some(mark) = mark {
            let after = t.end + mark.len();
            // 「12/10〜15」「12月10日から15日」の終わり。
            static DAY: LazyLock<Regex> = LazyLock::new(|| re(r"^(\d{1,2})(日|まで|の|に|$)"));
            if let Some(next) = found
                .get(i)
                .filter(|n| n.start == after && n.window.is_some())
            {
                let (next_from, next_to) = next.window.unwrap_or((from, to));
                end = next.end;
                i += 1;
                // 「11/20〜12/31」の終わりは、まだ来ていないので前の年に読まれている。今月の中なら今年にする。
                let later = |d: NaiveDate| d.checked_add_months(Months::new(12));
                to = if from <= next_from {
                    next_to
                } else if later(next_from)
                    .is_some_and(|d| (d.year(), d.month()) == (today.year(), today.month()))
                {
                    today
                } else {
                    // 年をまたぐ「12/20〜1/5」など。どちらの年か決められない。
                    unused.push(text[t.start..end].to_owned());
                    continue;
                };
                // 「12/10から15日間」は、10 日から 15 日間のこと。今日までではない。
                if text[next.start..next.end].contains('間') {
                    unused.push(text[t.start..end].to_owned());
                    continue;
                }
            } else if let Some(c) = DAY.captures(&text[after..]).filter(|_| from == to) {
                match c[1].parse().ok().and_then(|d| from.with_day(d)) {
                    Some(day) if day >= from => {
                        to = day;
                        end = after + c[1].len();
                        if text[end..].starts_with('日') {
                            end += "日".len();
                        }
                        while found.get(i).is_some_and(|n| n.start < end) {
                            i += 1;
                        }
                    }
                    _ => {
                        unused.push(text[t.start..after + c[1].len()].to_owned());
                        continue;
                    }
                }
            } else {
                to = today;
                end = after;
            }
        } else if ["まで", "以前", "より前", "の前"]
            .iter()
            .any(|m| rest.starts_with(m))
        {
            // 始まりが決められない。
            unused.push(format!("{}より前", &text[t.start..t.end]));
            continue;
        }
        if ["より", "比", "と比", "に比", "に対"]
            .iter()
            .any(|m| rest.starts_with(m))
        {
            unused.push(format!("{}との比較", &text[t.start..t.end]));
            continue;
        }
        let words = text[t.start..end].to_owned();
        let to = to.min(today);
        let days = (to - from).num_days() + 1;
        if days < 1 {
            unused.push(words);
        } else if days > MAX_DAYS {
            unused.push(format!("{words}（一度に数えられるのは{MAX_DAYS}日まで）"));
            read.push(words);
        } else {
            read.push(words);
            windows.push((t.start, end, (from, to)));
        }
    }
    let window = match windows.as_slice() {
        [] => None,
        [(_, _, w)] => Some(*w),
        [(_, _, w), rest @ ..] if rest.iter().all(|r| r.2 == *w) => Some(*w),
        // 2 つ以上の期間は、どちらか一方で答えない。
        many => {
            unused.extend(many.iter().map(|(s, e, _)| text[*s..*e].to_owned()));
            None
        }
    };
    // AI が期間として写した言葉のうち、上で拾えていないもの。
    let copied = compact(copied);
    if !copied.is_empty() && !text.contains(&copied) {
        if read.is_empty() && unused.is_empty() {
            unused.push("質問から読み取れませんでした".into());
        }
    } else if !copied.is_empty() {
        let mut left = copied.clone();
        for w in read.iter().chain(&unused) {
            left = left.replace(w.as_str(), "");
        }
        let covered = read.iter().chain(&unused).any(|w| w.contains(&copied));
        for w in ["最近", "直近", "現在", "いま", "今"] {
            left = left.replace(w, "");
        }
        if !covered
            && left.contains(|c| "日週月年時分旬期半朝昼夕夜晩頃季春夏秋冬初末前後".contains(c))
        {
            unused.push(copied);
        }
    }
    unused.dedup();
    Period {
        window,
        read,
        unused: unused.into_iter().map(|w| format!("期間「{w}」")).collect(),
    }
}
