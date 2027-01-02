//! 借りた録画に出てくる、元の顧客の言葉。見つけて、練習の言葉に置き換える。
//!
//! 比べるときは、空白・記号・全角半角・大文字小文字・ひらがなカタカナ・よくある異体字・「株式会社」の有無をそろえる。
//! 見つけた場所は元の文の位置に戻して、そこだけを置き換える。

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use ts_rs::TS;
use unicode_normalization::UnicodeNormalization;

/// 元の顧客の言葉 1 つ
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(rename = "FlowPracticeWord")]
pub struct Word {
    pub from: String,
    pub to: String,
    /// どこから来たか (画面に出す文)
    pub source: String,
    /// 使わない (ありふれた言葉を人が外したとき)。置き換えず、止めもしない
    #[serde(default)]
    pub off: bool,
}

/// 名前や番号の代わりに入れる文
pub const HIDDEN: &str = "（伏せた言葉）";
pub const CONTACT: &str = "（連絡先）";
pub const PLACE: &str = "（場所）";

const VARIANTS: &[(char, char)] = &[
    ('髙', '高'),
    ('﨑', '崎'),
    ('邊', '辺'),
    ('邉', '辺'),
    ('齋', '斉'),
    ('齊', '斉'),
    ('斎', '斉'),
    ('濵', '浜'),
    ('濱', '浜'),
    ('澤', '沢'),
    ('嶋', '島'),
    ('廣', '広'),
    ('國', '国'),
    ('眞', '真'),
    ('櫻', '桜'),
];

fn fold(c: char) -> char {
    if let Some((_, to)) = VARIANTS.iter().find(|(from, _)| *from == c) {
        return *to;
    }
    match c {
        'ぁ'..='ゖ' => char::from_u32(c as u32 + 0x60).unwrap_or(c),
        _ => c,
    }
}

/// そろえた文字と、元の文での位置 (始まり, 終わり)
fn flatten(s: &str) -> Vec<(char, usize, usize)> {
    let mut out: Vec<(char, usize, usize)> = Vec::with_capacity(s.len() / 3);
    let mut it = s.char_indices().peekable();
    while let Some((start, c)) = it.next() {
        let mut end = start + c.len_utf8();
        let mut cluster = c.to_string();
        // 濁点・半濁点が別の字になっているもの (半角カナなど) は 1 つにまとめる
        while let Some(&(i, m)) = it.peek() {
            if !matches!(m, 'ﾞ' | 'ﾟ' | '\u{3099}' | '\u{309A}') {
                break;
            }
            cluster.push(m);
            end = i + m.len_utf8();
            it.next();
        }
        for n in cluster.nfkc().flat_map(char::to_lowercase) {
            let after_digit = out.last().is_some_and(|(p, _, _)| p.is_ascii_digit());
            // 番号の中の長音は区切りとみなす
            if n.is_alphanumeric() && !(n == 'ー' && after_digit) {
                out.push((fold(n), start, end));
            }
        }
    }
    out
}

fn key_of(s: &str) -> Vec<char> {
    flatten(s).into_iter().map(|(c, _, _)| c).collect()
}

/// 会社の形を表す言葉 (そろえた後の形)
static FORMS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        "株式会社|有限会社|合同会社|合資会社|合名会社|一般社団法人|一般財団法人|社会福祉法人|医療法人|協同組合",
    )
    .expect("re")
});
/// 「(株)」「(有)」の形
static SHORT_FORMS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[（(][株有同][)）]|[㈱㈲]").expect("re"));

/// 比べるための形。会社の形の言葉を除き、番号は頭の 0・81 を除く。短すぎて使えないものは空
fn needle(from: &str) -> Vec<char> {
    let text = SHORT_FORMS.replace_all(from, "");
    let all: String = key_of(&text).into_iter().collect();
    let bare = FORMS.replace_all(&all, "");
    let key = if bare.chars().count() >= 2 {
        bare
    } else {
        all.as_str().into()
    };
    if key.bytes().all(|b| b.is_ascii_digit()) {
        let k = key.strip_prefix("81").unwrap_or(&key);
        let k = k.trim_start_matches('0');
        return if k.len() >= 8 {
            k.chars().collect()
        } else {
            vec![]
        };
    }
    let least = if key.is_ascii() { 3 } else { 2 };
    if key.chars().count() < least {
        return vec![];
    }
    key.chars().collect()
}

/// この言葉を見つけられるか (短すぎる言葉・短い数字は使えない)
pub fn usable(from: &str) -> bool {
    !needle(from).is_empty()
}

/// 2 つの言葉が、比べるときに同じになるか
pub fn same(a: &str, b: &str) -> bool {
    needle(a) == needle(b)
}

struct Hit<'a> {
    start: usize,
    end: usize,
    word: &'a Word,
}

/// 重ならない見つけた場所 (前から。同じ場所では長い言葉を先に)
fn hits<'a>(text: &str, words: &'a [Word]) -> Vec<Hit<'a>> {
    let flat = flatten(text);
    let mut needles: Vec<(Vec<char>, &Word)> = words
        .iter()
        .filter(|w| !w.off)
        .map(|w| (needle(&w.from), w))
        .filter(|(n, _)| !n.is_empty())
        .collect();
    needles.sort_by_key(|(n, _)| std::cmp::Reverse(n.len()));
    let mut out = Vec::new();
    let mut i = 0;
    while i < flat.len() {
        let found = needles.iter().find(|(n, _)| {
            flat.len() - i >= n.len() && n.iter().zip(&flat[i..]).all(|(a, (b, _, _))| a == b)
        });
        match found {
            Some((n, word)) => {
                out.push(Hit {
                    start: flat[i].1,
                    end: flat[i + n.len() - 1].2,
                    word,
                });
                i += n.len();
            }
            None => i += 1,
        }
    }
    out
}

/// 元の言葉を練習の言葉に置き換える
pub fn replace(text: &str, words: &[Word]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for h in hits(text, words) {
        // 1 つの字が 2 つに開かれた場所が続いたとき
        if h.start < at {
            continue;
        }
        out.push_str(&text[at..h.start]);
        out.push_str(&h.word.to);
        at = h.end;
    }
    out.push_str(&text[at..]);
    out
}

static TAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<[^>]*>").expect("re"));

/// HTML の記号を戻し、タグを除いた文
pub fn plain(html: &str) -> String {
    TAGS.replace_all(html, "")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
}

/// 元の言葉が残っているか。タグで区切られた言葉も見つける
pub fn remains(text: &str, words: &[Word]) -> bool {
    !hits(text, words).is_empty() || !hits(&plain(text), words).is_empty()
}

static MAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z0-9._%+-]+[@＠][A-Za-z0-9.-]+").expect("re"));
static SITE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"https?://[^\s　、。」）]+|[A-Za-z0-9][A-Za-z0-9-]*(?:\.[A-Za-z0-9-]+)*\.(?:jp|com|net|org|us|info|biz)(?:/[^\s　、。」）]*)?")
        .expect("re")
});
static NUMBERS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[+＋]?[0-9０-９](?:[-－ー‐ ()（）]?[0-9０-９]){8,}").expect("re")
});
static POSTAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"〒?\s*[0-9０-９]{3}[-－ー‐][0-9０-９]{4}").expect("re"));
/// 番地まである住所
static ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\p{Han}{2,3}[都道府県][\p{Han}\p{Hiragana}\p{Katakana}ー]{1,12}[市区町村郡][\p{Han}\p{Hiragana}\p{Katakana}ー0-9０-９丁目番地号\-－]*")
        .expect("re")
});

/// 一覧に無くても、形で分かるもの (メール・サイト・電話・郵便番号・住所) を伏せる
pub fn hide_shapes(text: &str) -> String {
    let mut t = MAIL.replace_all(text, CONTACT).into_owned();
    for re in [&SITE, &NUMBERS, &POSTAL] {
        t = re.replace_all(&t, CONTACT).into_owned();
    }
    ADDRESS.replace_all(&t, PLACE).into_owned()
}

/// 「〇〇さん」「〇〇様」の形で残っている名前の候補。人が読むときの手がかり
pub fn name_hints(text: &str) -> Vec<String> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:\p{Han}{1,4}|[\p{Katakana}ー]{2,8})(?:さん|さま|様|氏|社長|部長|課長)")
            .expect("re")
    });
    let mut count: std::collections::BTreeMap<&str, usize> = Default::default();
    for m in RE.find_iter(text) {
        *count.entry(m.as_str()).or_default() += 1;
    }
    let mut v: Vec<(&str, usize)> = (count.into_iter())
        .filter(|(w, _)| !["お客様", "客様", "皆様", "皆さん"].contains(w))
        .collect();
    v.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    v.into_iter()
        .take(60)
        .map(|(w, n)| format!("{w}（{n} 回）"))
        .collect()
}

/// 欄に「なし」「本社」などと入っているだけで、元の顧客を表さない言葉。集めても「使わない」から始める
pub fn is_common(word: &str) -> bool {
    const COMMON: &[&str] = &[
        "なし",
        "無し",
        "無",
        "不明",
        "未定",
        "未確認",
        "未記入",
        "該当なし",
        "同上",
        "同じ",
        "本社",
        "本店",
        "支店",
        "支社",
        "営業所",
        "事業所",
        "事務所",
        "工場",
        "倉庫",
        "店舗",
        "全拠点",
        "全店舗",
        "本人",
        "代表",
        "代表取締役",
        "代表取締役社長",
        "取締役",
        "社長",
        "部長",
        "課長",
        "工場長",
        "所長",
        "店長",
        "総務",
        "総務部",
        "人事",
        "人事部",
    ];
    COMMON.iter().any(|c| same(c, word))
}

/// 1 つの欄にいくつか書いてある電話番号を分ける。番号らしい形が無ければ、欄をそのまま返す
pub fn phones(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in value.split(['/', '／', '、', ',', '，', ';', '\n']) {
        let one: Vec<&str> = part.split_whitespace().collect();
        // 空白で区切っただけの 1 つの番号 (03 1234 5678) は分けない
        let pieces = if one.iter().any(|p| NUMBERS.is_match(p)) {
            one
        } else {
            vec![part]
        };
        for p in pieces {
            let found: Vec<String> = NUMBERS.find_iter(p).map(|m| m.as_str().into()).collect();
            if found.is_empty() {
                out.push(p.trim().to_string());
            } else {
                out.extend(found);
            }
        }
    }
    out.retain(|p| !p.is_empty() && p != "+81");
    out
}

/// 名前のうち、短すぎて機械では探せない部分 (「森」など。「森さん」は探せるが「森と申します」は探せない)
pub fn short_parts(full: &str) -> Vec<String> {
    let full: String = full.nfkc().collect();
    (full.split(|c: char| !c.is_alphanumeric() && c != '々'))
        .map(no_title)
        .filter(|p| !p.is_empty() && !usable(p))
        .map(str::to_string)
        .collect()
}

/// 名前の後ろの「様」などを除く
fn no_title(part: &str) -> &str {
    for t in ["さん", "さま", "様", "氏", "殿"] {
        if let Some(p) = part.strip_suffix(t).filter(|p| !p.is_empty()) {
            return p;
        }
    }
    part
}

/// 人の名前から、探す形を作る (姓名・姓・名)。1 字の姓は「さん」などの付いた形だけにする
pub fn name_forms(full: &str) -> Vec<String> {
    const GENERIC: &[&str] = &[
        "iphone",
        "ipad",
        "android",
        "galaxy",
        "zoom",
        "user",
        "guest",
        "ゲスト",
        "ユーザー",
        "採用担当",
        "担当者",
    ];
    let full: String = full.nfkc().collect();
    let parts: Vec<&str> = full
        .split(|c: char| c.is_whitespace() || "・()/_@,、【】[]".contains(c))
        .map(no_title)
        .filter(|p| !p.is_empty() && !GENERIC.contains(&p.to_lowercase().as_str()))
        .collect();
    let mut out: Vec<String> = Vec::new();
    let mut push = |s: String| {
        if usable(&s) && !out.contains(&s) {
            out.push(s);
        }
    };
    if parts.len() > 1 {
        push(parts.concat());
    }
    let han = |c: &char| ('\u{3400}'..='\u{9fff}').contains(c) || *c == '々';
    for p in &parts {
        let chars: Vec<char> = p.chars().collect();
        if chars.len() == 1 && han(&chars[0]) {
            for tail in ["さん", "さま", "様", "氏", "くん", "社長", "部長"] {
                push(format!("{p}{tail}"));
            }
            continue;
        }
        push(p.to_string());
        // 姓と名の間に空白が無い名前
        if parts.len() == 1 && chars.iter().all(han) && (3..=5).contains(&chars.len()) {
            push(chars[..2].iter().collect());
            if chars.len() >= 4 {
                push(chars[chars.len() - 2..].iter().collect());
            }
            if chars.len() == 5 {
                push(chars[..3].iter().collect());
            }
        }
    }
    out
}
