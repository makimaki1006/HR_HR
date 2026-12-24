//! 送信メールの中身を読み、応募 1 件ごとに「顧客へ知らせた記録」があるかを決める。HubSpot は呼ばない。
//!
//! いちばん避けるのは、知らせていない応募を「記録あり」と出すこと。名前の無い知らせは、書いてある人数
//! （無ければ 1 名）と年齢・性別に合い、ほかの応募のことではあり得ないときだけ根拠にする。決めきれない応募は
//! 全員を `Check` にして、もとのメールと一緒に人へ見せる。
use chrono::{DateTime, Duration as Days, FixedOffset, NaiveDate};
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

/// 選考が進んでいて、顧客が応募者を知っているステージ。
const PROGRESSED: [&str; 7] = [
    "書類選考中",
    "面接日程調整中",
    "面接日確定",
    "面接進行中",
    "内定",
    "入社",
    "面接不採用",
];
/// 報告が要るかを担当が決めるステージ。
const SCREENED: [&str; 3] = ["ペルソナ外", "BPO案件対象外", "連絡不能"];

macro_rules! pattern {
    ($name:ident, $pattern:expr) => {
        static $name: LazyLock<Regex> =
            LazyLock::new(|| Regex::new($pattern).expect("static pattern"));
    };
}
// 返信に付く、前のメールの引用の始まり。
pattern!(
    QUOTE,
    r"(?s)\d{4}年\d{1,2}月\d{1,2}日\s*[(（][^)）]*[)）].{0,120}?[:：]\s*(?:>|$)|-{3,}\s*Original|\n\s*From\s*[:：]|\n\s*差出人\s*[:：]|\n\s*>|On .{5,80}wrote:"
);
pattern!(HOLIDAY, "年末年始|休業");
// 応募者本人に宛てたメール。
pattern!(
    TO_APPLICANT,
    r"ご?応募(?:いただき|頂き|くださり)?[、 　]*(?:誠に)?ありがとう|採用(?:担当)?窓口|面接のご案内|履歴書(?:送付|提出)のお願い"
);
// 「応募が発生した際は」のような、これからの話。
pattern!(
    WHEN,
    r"応募(?:者)?(?:様|さま|の方)?[^。\n]{0,24}?(?:発生(?:いた|致)?し?(?:まし)?た|発生する|あ(?:っ|りまし)た)(?:ら|際|場合|時)"
);
pattern!(
    ARRIVED,
    r"応募(?:者)?(?:様|さま|の方)?[^。\n]{0,24}?(?:発生(?:いた|致)?し?(?:まし)?た|発生(?:しており|いたしており|があり|がござい|のご|して)|ございました|入りました|入っており|ありまし|頂戴|届きました|届いており|(?:いただいて|頂いて)おり|来ました|きました)|応募[^。\n]{0,16}?\d+\s*[名件人][^。\n]{0,12}?(?:発生|ござい|あり|入)"
);
// 「応募者より返信がございました」のような、来たのが応募でないもの。
pattern!(
    ANSWER,
    "返信|連絡|回答|返答|質問|問い?合わ?せ|希望|辞退|キャンセル|日程|書類|履歴書|経歴書|記載|調整|接触|作成|シート|通知|ありがとう|以上"
);
pattern!(
    NEW_ONE,
    r"(?:新た|新規|追加(?:で|の|応募))[^。\n]{0,16}?応募"
);
// 応募が来たと読める言葉の後に続いたら、知らせではないもの（これからの話・ほかのメールで知らせた話）。
pattern!(
    NOT_NEWS,
    r"^(?:ら|際|場合|時|とき|かと|[^。\n]{0,8}?(?:連絡|報告|案内|お知らせ)(?:が|を)(?:でき|出来)|[^。]{0,8}?別途[^。]{0,16}?(?:済|しており))"
);
pattern!(FUTURE, "今後|来月|来週|来年|次回");
// 件名だけで応募の知らせと分かるもの。
pattern!(
    SUBJECT,
    r"応募(?:者)?(?:様)?(?:の)?(?:発生|がありました|がございました)"
);
// 応募者についての件名。知らせかどうかは決めきれない。
pattern!(
    ABOUT_SUBJECT,
    r"応募(?:者)?(?:様)?(?:の)?(?:連絡|のご連絡|のお知らせ|のご報告|のご案内)|応募者(?:様)?(?:について|につきまして|に関して|の件|情報|のご?情報)|応募者(?:様)?(?:】|$|\s|_|＿)|(?:先行|選考)スタート"
);
pattern!(DOCUMENTS, r"書類|履歴書|経歴書");
// 件名が前の知らせのままで、本文は面接の話だけ。
pattern!(ARRANGED, r"面接の?設定|当日は");
// 数字の定期報告。応募の数が書いてあっても、どの応募かは分からない。
pattern!(PERIODIC, "週次|週報|月次|数値|数字");
pattern!(FIGURES, "表示回数|クリック(?:数|率)|閲覧数|応募開始数");
pattern!(MEETING, r"(?i)ミーティング|打ち?合わ?せ|mtg");
pattern!(TOTAL, "合計|累計|総応募|これまで");
pattern!(REPLY, r"(?i)^\s*(?:re|fw|fwd)\s*[:：]");
pattern!(ABOUT, "応募|面接|選考|書類|求職者|候補者|内定");
pattern!(SHEET, r"spreadsheets/(?:u/\d+/)?d/([A-Za-z0-9_-]{20,})");
pattern!(PEOPLE_COUNT, r"(\d{1,2})\s*(?:名|件|人)(目)?");
// 年齢（「30代」も）か性別。「50歳以上」のような条件は人の年齢ではない。
pattern!(
    TRAIT,
    r"(\d{2})\s*([歳才代])(を超|以上|以下|未満|まで)?|([男女])性"
);
pattern!(GENDER, r"(?m)[・■●◆\-]\s*[男女]性");
// 応募した日が書いてある知らせ。
pattern!(
    TODAY,
    r"(?:本日|今朝|先ほど|先程)[^。\n]{0,30}?応募[^。\n]{0,16}?(?:発生|ござい|あり|入)"
);
pattern!(
    YESTERDAY,
    r"(?:昨日|昨夜|昨晩)[^。\n]{0,30}?応募[^。\n]{0,16}?(?:発生|ござい|あり|入)"
);
pattern!(
    GREETING,
    "お世話になっ|お世話に|お疲れ|はじめまして|初めまして|突然"
);
// 敬称の前の名前らしい部分。
pattern!(
    HONORIFIC,
    r"((?:[\p{Han}々ヶ\p{Katakana}ー・A-Za-z]{1,12}[ 　])?[\p{Han}々ヶ\p{Katakana}ー・A-Za-z]{1,20})[ 　]?(様|さま|さん|氏)"
);
// ひらがなだけの名前・下の名前がひらがなの人。
pattern!(
    KANA_NAME,
    r"(?m)(?:^|[、。\s・■●◆○:])((?:\p{Han}{1,4}[ 　])?[ぁ-ゖ]{2,8})[ 　]?(?:様|さま)"
);
pattern!(
    NAME_FIELD,
    r"(?:氏名|お名前)\s*[:：]\s*([^\s（(、。,/]{1,12}(?:[ 　][^\s（(、。,/]{1,12})?)"
);
// 人の名前ではない「〜様」。
pattern!(
    NOT_NAME,
    r"(?:者|客|名|社|皆|各位|担当|本人|先方|求人|採用|人事|工場長|所長|部長|課長|社長|店長|係長|会長|次長|主任|代表|センター|支店|営業所|工場|^[同仕模多何有外異上方側王神一の])$"
);
// 進み具合・前の人の話をしている文。
pattern!(
    PROGRESS,
    "以前|前回|過去|面接|選考中|調整中|不採用|見送|状況|辞退|いかが"
);

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Kind {
    /// 応募が来たことの知らせ。
    Report,
    /// 応募の知らせかもしれないが、決めきれないもの（件名だけ・定期報告・書類の連絡に混ざるものなど）。
    Maybe,
    /// 面接の日程・書類など、応募者についてのほかの連絡。名前が合う応募だけの根拠にする。
    About,
}
/// 知らせに書いてある 1 人分の年齢（幅）と性別。
#[derive(Clone, Copy, PartialEq, Debug)]
struct Look {
    age: Option<(u8, u8)>,
    female: Option<bool>,
}
impl Look {
    fn fits(self, who: &Applicant) -> bool {
        let age = self.age.zip(who.age);
        let sex = self.female.zip(who.female);
        age.is_none_or(|((low, high), a)| (low..=high).contains(&a))
            && sex.is_none_or(|(a, b)| a == b)
    }
    /// 年齢まで一致している。
    fn same_age(self, who: &Applicant) -> bool {
        who.age.is_some_and(|a| self.age == Some((a, a))) && self.fits(who)
    }
}
/// 「54歳、女性」「男性（50歳）」のような書き方を 1 人ずつにする。同じ人の書き直しは 1 人とみなす。
fn looks(body: &str) -> Vec<Look> {
    let mut found: Vec<(Look, usize, bool)> = vec![];
    for c in TRAIT.captures_iter(body) {
        let whole = c.get(0).expect("match");
        let next = &body[whole.end()..];
        let look = if let Some(sex) = c.get(4) {
            Look {
                age: None,
                female: Some(sex.as_str() == "女"),
            }
        } else if c.get(3).is_some() {
            continue;
        } else {
            let low: u8 = c[1].parse().unwrap_or(0);
            let high = if &c[2] == "代" {
                low.saturating_add(9)
            } else {
                low
            };
            Look {
                age: Some((low, high)),
                female: None,
            }
        };
        // すぐ隣にある年齢と性別は、同じ人のこと。
        if let Some((last, end, _)) = found.last_mut() {
            let near = body[*end..whole.start()].chars().count() <= 12;
            if near
                && last.age.is_some() != look.age.is_some()
                && last.female.is_none() != look.female.is_none()
            {
                last.age = last.age.or(look.age);
                last.female = last.female.or(look.female);
                *end = whole.end();
                continue;
            }
        }
        found.push((
            look,
            whole.end(),
            GENDER.find_iter(body).any(|m| m.end() == whole.end())
                || ["より", "の方", "から"].iter().any(|w| next.starts_with(w)),
        ));
    }
    // 「女性」「30代」だけの言葉は、箇条書きか「女性より」のときだけ人のこととみなす。
    found.retain(|(l, _, person)| {
        *person
            || l.age
                .is_some_and(|(low, high)| low == high || l.female.is_some())
    });
    let mut out: Vec<Look> = vec![];
    for (look, ..) in found {
        let same = |o: &Look| {
            o.age.is_some()
                && o.age == look.age
                && o.female.zip(look.female).is_none_or(|(a, b)| a == b)
        };
        match out.iter_mut().find(|o| same(o)) {
            Some(o) => o.female = o.female.or(look.female),
            None => out.push(look),
        }
    }
    out
}
/// 突き合わせに要るメールの中身。
#[derive(Clone, Debug)]
pub(super) struct Content {
    pub(super) kind: Kind,
    pub(super) sheets: Vec<String>,
    /// 件名と本文（空白なし）。フルネームを探す。
    full: String,
    /// `full` から宛名を除いたもの。名字だけの名前を探す（顧客の担当者と取り違えないため）。
    body: String,
    /// `body` のかなをそろえる前のもの。1 文字の名字の区切りを見る。
    raw: String,
    /// 知らせに名前がある人（宛名と、進み具合の話に出る人を除く）。
    people: BTreeSet<String>,
    /// 書いてある人数。
    count: Option<usize>,
    /// 書いてある人の年齢・性別。
    looks: Vec<Look>,
    /// 件名だけでは応募の知らせと分からないとき、知らせだと分かる本文の一文。
    pub(super) said: Option<String>,
    /// 応募した日が「本日」= 0、「昨日」= 1。
    days_before: Option<i64>,
}

fn compact(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}
/// 全角の数字・英字を半角に、ひらがなをカタカナにする。
fn normal(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '０'..='９' | 'Ａ'..='Ｚ' | 'ａ'..='ｚ' => {
                char::from_u32(c as u32 - 0xFEE0).unwrap_or(c)
            }
            _ => c,
        })
        .collect()
}
fn katakana(text: &str) -> String {
    compact(text)
        .chars()
        .filter(|c| !matches!(c, '・' | '･' | '＝' | '='))
        .map(|c| match c {
            'ぁ'..='ゖ' => char::from_u32(c as u32 + 0x60).unwrap_or(c),
            _ => c,
        })
        .collect()
}
/// 宛名と、その後の本文。
fn split_address(own: &str) -> (&str, &str) {
    let near = own.char_indices().nth(300).map_or(own.len(), |(i, _)| i);
    if let Some(m) = GREETING.find(&own[..near]) {
        return own.split_at(m.start());
    }
    let mut end = 0;
    for line in own.split_inclusive('\n').take(8) {
        let t = line.trim().trim_end_matches(['、', ',']);
        let address = t.is_empty()
            || ["様", "さま", "各位", "御中", "殿"]
                .iter()
                .any(|h| t.ends_with(h))
            || (t.chars().count() <= 30 && t.contains("会社"));
        if !address {
            break;
        }
        end += line.len();
    }
    own.split_at(end)
}
fn honored(text: &str) -> impl Iterator<Item = (String, usize)> + '_ {
    HONORIFIC.captures_iter(text).filter_map(|c| {
        let (name, honorific) = (c.get(1)?, c.get(2)?);
        let next = text[honorific.end()..].chars().next();
        let word = (honorific.as_str() == "様" && matches!(next, Some('々' | '子' | '式' | '相')))
            || (honorific.as_str() == "氏" && next == Some('名'));
        (!word && !NOT_NAME.is_match(name.as_str())).then(|| (compact(name.as_str()), name.start()))
    })
}
/// `at` を含む文。
fn sentence(text: &str, at: usize) -> &str {
    let stop = |c: char| c == '。' || c == '\n';
    let start = text[..at].rfind(stop).map_or(0, |i| {
        i + text[i..].chars().next().map_or(1, char::len_utf8)
    });
    let end = text[at..].find(stop).map_or(text.len(), |i| at + i);
    &text[start..end]
}
/// 応募が来たと書いてある所（文の位置）。
fn arrivals(text: &str) -> Vec<usize> {
    let mut found: Vec<usize> = ARRIVED
        .find_iter(text)
        .filter(|m| !ANSWER.is_match(m.as_str()))
        // 「応募の状況で気になる点がございましたら」のような、これからの話。
        .filter(|m| {
            let next = &text[m.end()..];
            !NOT_NEWS.is_match(next)
                && !FUTURE.is_match(sentence(text, m.start()))
                // 「先日ご応募いただきました○○様より」は、前に来た人の話。
                && (!m.as_str().ends_with("きました")
                    || next.trim_start().is_empty()
                    || ["。", "\n", "\r", "ので", "ため", "こと"]
                        .iter()
                        .any(|w| next.starts_with(w)))
        })
        .map(|m| m.start())
        .collect();
    found.extend(NEW_ONE.find_iter(text).filter_map(|m| {
        let next: String = text[m.end()..].chars().take(10).collect();
        (!["獲得", "増", "向け", "目指", "ましたら", "あれば", "次第"]
            .iter()
            .any(|w| next.contains(w)))
        .then_some(m.start())
    }));
    found
}

/// 件名と本文から決める。応募者本人宛て・休業のお知らせ・応募と関係ないメールは None。
pub(super) fn content(subject: &str, text: &str) -> Option<Content> {
    let (subject, text) = (normal(subject), normal(text));
    let own = QUOTE.find(&text).map_or(&text[..], |m| &text[..m.start()]);
    let head: String = own.chars().take(160).collect();
    let reply = REPLY.is_match(&subject);
    if (HOLIDAY.is_match(&subject) && !reply)
        || TO_APPLICANT.is_match(&subject)
        || TO_APPLICANT.is_match(&head)
    {
        return None;
    }
    let (address, body) = split_address(own);
    let body = WHEN.replace_all(body, "").into_owned();
    let news = arrivals(&body);
    let total = |at: &usize| TOTAL.is_match(sentence(&body, *at));
    let mut kind = if news.iter().any(|at| !total(at)) {
        Kind::Report
    } else if !news.is_empty() {
        Kind::Maybe
    } else if !reply && SUBJECT.is_match(&subject) {
        if MEETING.is_match(&body) && !SHEET.is_match(own) && !TRAIT.is_match(&body) {
            // 件名が前の知らせのままで、本文は打ち合わせのお礼だけ。
            Kind::About
        } else if DOCUMENTS.is_match(&body) || ARRANGED.is_match(&body) {
            Kind::Maybe
        } else {
            Kind::Report
        }
    } else if !reply && ABOUT_SUBJECT.is_match(&subject) {
        Kind::Maybe
    } else if ABOUT.is_match(&subject) || ABOUT.is_match(own) {
        Kind::About
    } else {
        return None;
    };
    if kind == Kind::Report && (PERIODIC.is_match(&subject) || FIGURES.is_match(&body)) {
        kind = Kind::Maybe;
    }
    let clients: Vec<String> = honored(address).map(|(n, _)| n).collect();
    let mut people = BTreeSet::new();
    for (name, at) in honored(&body) {
        if clients
            .iter()
            .any(|c| c.ends_with(&name) || name.starts_with(c.as_str()))
        {
            continue;
        }
        // 知らせのついでに、ほかの人の進み具合にも触れている。誰の知らせかは決めきれない。
        if !news.is_empty() && PROGRESS.is_match(sentence(&body, at)) {
            kind = if kind == Kind::Report {
                Kind::Maybe
            } else {
                kind
            };
            continue;
        }
        people.insert(name);
    }
    people.extend(honored(&subject).map(|(n, _)| n));
    people.extend(
        KANA_NAME
            .captures_iter(&body)
            .map(|c| compact(&c[1]))
            .filter(|n| !["みな", "みなみな", "おきゃく"].contains(&n.as_str())),
    );
    people.extend(NAME_FIELD.captures_iter(&body).map(|c| compact(&c[1])));
    let written = news
        .iter()
        .flat_map(|at| PEOPLE_COUNT.captures_iter(sentence(&body, *at)))
        .filter(|c| c.get(2).is_none())
        .filter_map(|c| c[1].parse().ok())
        .max();
    let plain = reply || !subject.contains("応募");
    let said = news.iter().find(|at| !total(at)).filter(|_| plain);
    let said = said.map(|at| {
        let line = sentence(&body, *at).split("http").next().unwrap_or("");
        let line = line.trim_start().trim_start_matches("また、");
        line.trim_matches(|c: char| c.is_whitespace() || "・→※＜<＞>*:：(（、,".contains(c))
            .chars()
            .take(80)
            .collect()
    });
    let looks = looks(&body);
    let listed = looks.len().max(GENDER.find_iter(&body).count());
    Some(Content {
        kind,
        sheets: SHEET.captures_iter(own).map(|c| c[1].to_owned()).collect(),
        full: katakana(&format!("{subject}\n{own}")),
        body: katakana(&format!("{subject}\n{body}")),
        raw: compact(&format!("{subject}\n{body}")),
        people,
        count: written.or((listed > 0).then_some(listed)),
        looks,
        said,
        days_before: if TODAY.is_match(&body) {
            Some(0)
        } else {
            YESTERDAY.is_match(&body).then_some(1)
        },
    })
}
impl Content {
    /// 古いメールは、最後の報告の日を出すためだけに残す。
    pub(super) fn forget(&mut self) {
        self.full = String::new();
        self.body = String::new();
        self.raw = String::new();
        self.people.clear();
        self.looks.clear();
    }
}

#[derive(Clone, Default)]
pub(super) struct Applicant {
    /// HubSpot に入った時刻。
    pub(super) created: Option<DateTime<FixedOffset>>,
    pub(super) name: String,
    pub(super) kana: String,
    pub(super) stage: String,
    pub(super) age: Option<u8>,
    pub(super) female: Option<bool>,
}
fn is_family(c: char) -> bool {
    matches!(c, '\u{4e00}'..='\u{9fff}' | '々' | '\u{30a0}'..='\u{30ff}') || c.is_ascii_alphabetic()
}
impl Applicant {
    fn named(&self, mail: &Content) -> bool {
        [&self.name, &self.kana].into_iter().any(|n| names(n, mail))
    }
    /// メールの名前と字の種類が違い、同じ人か比べようがない（メールは漢字で、HubSpot はカタカナだけ、など）。
    fn unlike(&self, person: &str) -> bool {
        let kanji = |t: &str| t.chars().any(|c| matches!(c, '\u{4e00}'..='\u{9fff}'));
        let kana = |t: &str| katakana(t).chars().any(|c| matches!(c, 'ァ'..='ヺ'));
        if kanji(person) {
            !kanji(&self.name)
        } else {
            kana(person) && !kana(&self.name) && !kana(&self.kana)
        }
    }
}
/// 応募者の名前があるか。名字だけのときは、宛名を除いた本文で敬称が続くものに限る。
fn names(name: &str, mail: &Content) -> bool {
    let full = katakana(&normal(name));
    let length = full.chars().count();
    if length >= 3 && mail.full.contains(&full) {
        return true;
    }
    let honored = |family: &str| {
        if family.chars().count() > 1 {
            return ["様", "サマ", "サン", "氏"]
                .iter()
                .any(|h| mail.body.contains(&format!("{family}{h}")));
        }
        // 1 文字の名字は、長い名前の終わりと取り違えない所だけ。
        ["様", "さま", "さん", "氏"].iter().any(|h| {
            let word = format!("{family}{h}");
            let mut found = mail.raw.match_indices(&word);
            found.any(|(at, _)| !mail.raw[..at].chars().next_back().is_some_and(is_family))
        })
    };
    let name = normal(name);
    let mut parts = name.split_whitespace();
    match (parts.next(), parts.next()) {
        // 「架　空　一　郎」のように 1 文字ずつ空けてあるときは、空白の無い名前と同じに扱う。
        (Some(family), Some(_)) if family.chars().count() >= 2 || length <= 3 => {
            honored(&katakana(family))
        }
        _ => (1..length.min(4)).any(|n| honored(&full.chars().take(n).collect::<String>())),
    }
}

/// 応募 1 件の、顧客への報告の手がかり。`usize` は渡したメールの番号。
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Evidence {
    /// 応募のあとに、その人の名前が入った連絡がある。
    Named(usize),
    /// 応募のあとに、この応募のことでしかあり得ない、名前の無い知らせがある。
    Told(usize),
    /// 選考が進んでいる。
    Stage,
    /// 知らせはあるが、この応募のことか決めきれない。
    Check(usize),
    /// 同じ日に知らせがあるが、応募が HubSpot に入るより前。
    Earlier(usize),
    None,
    /// 記録は無いが、報告が要るかを担当が決めるステージ。
    Screened,
}
/// 知らせ 1 通のうち 1 人分。`who` は、その 1 人かもしれない応募者。
struct Slot<'a> {
    mail: usize,
    who: BTreeSet<&'a str>,
}
/// 1 人分ずつを応募者に割り当て、当てた人（→ 何番目か）と、埋まらなかったものを返す。`without` の人には当てない。
fn assign<'a>(slots: &'a [Slot], without: Option<&str>) -> (BTreeMap<&'a str, usize>, Vec<usize>) {
    fn place<'a>(
        slots: &'a [Slot],
        n: usize,
        without: Option<&str>,
        tried: &mut BTreeSet<&'a str>,
        taken: &mut BTreeMap<&'a str, usize>,
    ) -> bool {
        for who in slots[n].who.iter().copied() {
            if Some(who) == without || !tried.insert(who) {
                continue;
            }
            let holder = taken.get(who).copied();
            if holder.is_none_or(|h| place(slots, h, without, tried, taken)) {
                taken.insert(who, n);
                return true;
            }
        }
        false
    }
    let mut taken = BTreeMap::new();
    let free: Vec<usize> = (0..slots.len())
        .filter(|n| !place(slots, *n, without, &mut BTreeSet::new(), &mut taken))
        .collect();
    (taken, free)
}
/// 応募（応募の日と人）ごとの手がかり。`mails` は案件のメール（古い順）。
pub(super) fn evidence(
    apps: &[(NaiveDate, &Applicant)],
    mails: &[(DateTime<FixedOffset>, &Content)],
) -> Vec<Evidence> {
    // 同じ人の重複した応募は、1 人として数える。
    let key = |i: usize| match katakana(&apps[i].1.name) {
        name if name.is_empty() => i.to_string(),
        name => name,
    };
    let keys: Vec<String> = (0..apps.len()).map(key).collect();
    let created = |i: usize| {
        apps[i].1.created.unwrap_or_else(|| {
            let next = (apps[i].0 + Days::days(1)).and_hms_opt(0, 0, 0);
            let utc = next.expect("midnight") - Days::hours(9);
            DateTime::from_naive_utc_and_offset(utc, FixedOffset::east_opt(9 * 3600).expect("JST"))
        })
    };
    let named: Vec<Option<usize>> = apps
        .iter()
        .map(|(day, who)| {
            mails
                .iter()
                .position(|(at, m)| at.date_naive() >= *day && who.named(m))
        })
        .collect();
    // 名前で結び付いた人。
    let mut told: BTreeMap<&str, usize> = BTreeMap::new();
    let mut slots: Vec<Slot> = vec![];
    let mut check: Vec<Option<usize>> = vec![None; apps.len()];
    let mut earlier: Vec<Option<usize>> = vec![None; apps.len()];
    for (n, (at, mail)) in mails.iter().enumerate() {
        for (i, first) in named.iter().enumerate() {
            if *first == Some(n) {
                told.entry(&keys[i]).or_insert(n);
            }
        }
        if mail.kind == Kind::About {
            continue;
        }
        let day = at.date_naive();
        let recent = |i: usize| {
            mail.days_before
                .is_none_or(|before| (day - apps[i].0).num_days() <= before)
        };
        // この知らせより前に入った、まだ名前では知らせの無い応募。
        let waiting: Vec<usize> = (0..apps.len())
            .filter(|i| day >= apps[*i].0 && created(*i) <= *at && !told.contains_key(&*keys[*i]))
            .collect();
        // 直近の応募者の誰とも合わない名前。
        let unknown: Vec<&String> = mail
            .people
            .iter()
            .filter(|p| {
                let p = katakana(p);
                !apps.iter().any(|(_, who)| {
                    let mut names = [&who.name, &who.kana].into_iter();
                    names.any(|n| katakana(&normal(n)).contains(&p))
                })
            })
            .collect();
        // 名前がある知らせは、その人たちだけのもの。人数の残りだけを、名前の無い応募に当てる。
        let known: BTreeMap<&str, &Applicant> = (0..apps.len())
            .filter(|i| apps[*i].1.named(mail))
            .map(|i| (&*keys[i], apps[i].1))
            .collect();
        let written = known.len() + unknown.len();
        let room = match mail.count {
            Some(count) => count.saturating_sub(written),
            None => usize::from(written == 0 && mail.people.is_empty()),
        };
        if room == 0 && (written > 0 || !mail.people.is_empty()) {
            for i in waiting {
                // 字の種類が違う名前。同じ人かどうかは人が見る。
                if unknown.iter().any(|p| apps[i].1.unlike(p)) {
                    check[i].get_or_insert(n);
                }
            }
            continue;
        }
        for i in &waiting {
            check[*i] = Some(n);
        }
        // 名前の無い人の年齢・性別（名前がある人の分を除く）。
        let mut looks = mail.looks.clone();
        for who in known.values() {
            let mine = looks
                .iter()
                .position(|l| l.same_age(who))
                .or_else(|| looks.iter().position(|l| l.fits(who)));
            if let Some(mine) = mine {
                looks.remove(mine);
            }
        }
        // 知らない名前の人が混ざっていると、誰の年齢か分からない。
        let sure = mail.kind == Kind::Report && unknown.is_empty() && looks.len() <= room;
        for look in (0..room).map(|k| looks.get(k)) {
            let mut who: Vec<usize> = waiting
                .iter()
                .copied()
                .filter(|i| sure && recent(*i) && look.is_none_or(|l| l.fits(apps[*i].1)))
                .collect();
            if who
                .iter()
                .any(|i| look.is_some_and(|l| l.same_age(apps[*i].1)))
            {
                who.retain(|i| look.is_some_and(|l| l.same_age(apps[*i].1)));
            }
            slots.push(Slot {
                mail: n,
                who: who.into_iter().map(|i| &*keys[i]).collect(),
            });
        }
    }
    let (filled, free) = assign(&slots, None);
    // 当てる相手が残っていない知らせは、あとから HubSpot に入った応募のことかもしれない。
    for n in free.into_iter().map(|f| slots[f].mail) {
        let (at, _) = mails[n];
        for i in (0..apps.len()).filter(|i| at.date_naive() >= apps[*i].0 && created(*i) > at) {
            earlier[i] = Some(n);
        }
    }
    // その人を外すと埋まらない知らせが出るなら、その人は知らせてある。
    let sure: BTreeMap<&str, usize> = filled
        .iter()
        .filter(|(who, _)| assign(&slots, Some(who)).0.len() < filled.len())
        .map(|(who, slot)| (*who, slots[*slot].mail))
        .collect();
    (0..apps.len())
        .map(|i| {
            let stage = apps[i].1.stage.as_str();
            if let Some(n) = told.get(&*keys[i]) {
                Evidence::Named(*n)
            } else if let Some(n) = sure.get(&*keys[i]) {
                Evidence::Told(*n)
            } else if PROGRESSED.contains(&stage) {
                Evidence::Stage
            } else if let Some(n) = check[i] {
                Evidence::Check(n)
            } else if let Some(n) = earlier[i] {
                Evidence::Earlier(n)
            } else if SCREENED.contains(&stage) {
                Evidence::Screened
            } else {
                Evidence::None
            }
        })
        .collect()
}

#[cfg(test)]
#[path = "report_match_tests.rs"]
mod tests;
