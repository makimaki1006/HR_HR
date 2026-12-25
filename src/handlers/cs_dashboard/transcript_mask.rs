//! 電話の文字起こし（話し言葉）を、案件の詳細で返す前に伏せる。
//!
//! 応募の自由記述（書き言葉）向けの [`mask_personal_details`] に、話し言葉で漏れる形を足す。
//! - 話者の欄が人の名前（「営業」「先方」など役割の言葉でない）なら伏せる。
//! - 電話番号を読点で区切った形（090、1234、5678）、漢数字・カナで読んだ形（〇九〇の一二三四…、ゼロキューゼロ…）。
//!   0 から始まり、数字が 10〜11 個並ぶものだけを番号とみなす（金額や件数を伏せないため）。
//! - 「アット」「ドット」で読んだメールアドレス。
//! - 会社名の後の名乗り（「見本産業の山田です」）。名乗りの形に限り、「大丈夫です」などは伏せない。
//!
//! すべてを伏せられるとは限らない（画面にもそう書く）。
use crate::handlers::job_copy_live::applicant_reasons::mask_personal_details;

const MASK: &str = "＊＊";

/// 文字起こし全体を伏せる。行ごとに話者の欄を見て、本文に話し言葉の決まりと書き言葉の決まりをかける。
pub fn mask_transcript(text: &str) -> String {
    text.split('\n')
        .map(|line| {
            let (speaker, body) = split_speaker(line);
            let body = mask_personal_details(&mask_spoken(body));
            match speaker {
                Some((name, sep)) if is_role(name) => format!("{name}{sep}{body}"),
                Some((_, sep)) => format!("{MASK}{sep}{body}"),
                None => body,
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 「営業: …」の話者の欄と区切り（区切りの後ろの空白を含む）、残りの本文。行の頭 20 字までに区切りが無ければ話者なし。
fn split_speaker(line: &str) -> (Option<(&str, &str)>, &str) {
    let Some((i, c)) = line
        .char_indices()
        .take(21)
        .find(|(_, c)| *c == ':' || *c == '：')
    else {
        return (None, line);
    };
    let name = &line[..i];
    if name.trim().is_empty() {
        return (None, line);
    }
    let rest = &line[i + c.len_utf8()..];
    let body = rest.trim_start_matches([' ', '　']);
    let sep = &line[i..line.len() - body.len()];
    (Some((name, sep)), body)
}

/// 話者の欄が役割の言葉か（人の名前でないか）。
fn is_role(name: &str) -> bool {
    const ROLES: &[&str] = &[
        "営業",
        "先方",
        "顧客",
        "お客様",
        "お客さま",
        "受付",
        "自社",
        "相手",
        "担当",
        "担当者",
        "不明",
        "話者",
        "speaker",
        "Speaker",
        "SPEAKER",
        "社内",
        "社外",
    ];
    let base = name
        .trim()
        .trim_end_matches(|c: char| c.is_ascii_digit() || ('０'..='９').contains(&c) || c == ' ');
    ROLES.contains(&base)
}

/// 話し言葉の番号・メール・名乗りを伏せる。
fn mask_spoken(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let kana: Vec<char> = chars.iter().map(|c| to_katakana(*c)).collect();
    let mut masked = vec![false; chars.len()];
    mark_spoken_numbers(&kana, &mut masked);
    mark_spoken_mail(&kana, &mut masked);
    mark_self_names(&chars, &mut masked);
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        if masked[index] {
            out.push_str(MASK);
            while index < chars.len() && masked[index] {
                index += 1;
            }
        } else {
            out.push(chars[index]);
            index += 1;
        }
    }
    out
}

fn to_katakana(c: char) -> char {
    match c {
        'ぁ'..='ゖ' => char::from_u32(c as u32 + 0x60).unwrap_or(c),
        _ => c,
    }
}

/// 数字 1 つに当たる言葉（長いものから）。値が 0 なら「ゼロ」。
const DIGIT_WORDS: &[(&str, u8)] = &[
    ("キュウ", 9),
    ("キュー", 9),
    ("ゼロ", 0),
    ("レイ", 0),
    ("マル", 0),
    ("イチ", 1),
    ("サン", 3),
    ("ヨン", 4),
    ("ロク", 6),
    ("ナナ", 7),
    ("シチ", 7),
    ("ハチ", 8),
    ("ニー", 2),
    ("ゴー", 5),
    ("ニ", 2),
    ("シ", 4),
    ("ゴ", 5),
    ("ク", 9),
];

/// `at` から始まる数字 1 つ（算用数字・漢数字・カナの読み）の長さと値。
fn digit_at(kana: &[char], at: usize) -> Option<(usize, u8)> {
    let c = *kana.get(at)?;
    if let Some(d) = c.to_digit(10) {
        return Some((1, d as u8));
    }
    if ('０'..='９').contains(&c) {
        return Some((1, (c as u32 - '０' as u32) as u8));
    }
    if let Some(d) = "〇一二三四五六七八九".chars().position(|k| k == c) {
        return Some((1, d as u8));
    }
    if c == '零' {
        return Some((1, 0));
    }
    DIGIT_WORDS.iter().find_map(|(word, value)| {
        let len = word.chars().count();
        (kana.len() >= at + len && word.chars().zip(&kana[at..at + len]).all(|(a, b)| a == *b))
            .then_some((len, *value))
    })
}

/// 数字の書き方の種類（算用数字・漢数字・カナの読み）。1 つの番号は同じ書き方で続くものだけを数える
/// （「5678 に」の「に」を数字に足さない）。
fn digit_kind(kana: &[char], at: usize) -> u8 {
    match kana.get(at) {
        Some(c) if c.is_ascii_digit() || ('０'..='９').contains(c) => 0,
        Some(c) if "〇一二三四五六七八九零".contains(*c) => 1,
        _ => 2,
    }
}

fn is_number_separator(c: char) -> bool {
    "、，・ノの－-‐ー 　".contains(c)
}

/// 0 から始まり、数字が 10〜11 個続く読み（区切りは読点・「の」・空白など）を番号として伏せる。
fn mark_spoken_numbers(kana: &[char], masked: &mut [bool]) {
    let mut start = 0;
    while start < kana.len() {
        let Some((len, 0)) = digit_at(kana, start) else {
            start += 1;
            continue;
        };
        let kind = digit_kind(kana, start);
        // 数字の途中（「1000」の「000」など）からは数え始めない。
        if kind < 2 && start > 0 && digit_kind(kana, start - 1) == kind {
            start += len;
            continue;
        }
        let mut digits = 1;
        let mut end = start + len;
        loop {
            let mut next = end;
            let mut gap = 0;
            while next < kana.len() && is_number_separator(kana[next]) && gap < 2 {
                next += 1;
                gap += 1;
            }
            match digit_at(kana, next).filter(|_| digit_kind(kana, next) == kind) {
                Some((len, _)) => {
                    digits += 1;
                    end = next + len;
                }
                None => break,
            }
        }
        if (10..=11).contains(&digits) {
            masked[start..end].iter_mut().for_each(|m| *m = true);
            start = end;
        } else {
            start += len;
        }
    }
}

fn starts_with(kana: &[char], at: usize, word: &str) -> bool {
    let len = word.chars().count();
    kana.len() >= at + len && word.chars().zip(&kana[at..at + len]).all(|(a, b)| a == *b)
}

/// メールアドレスの一部になりうる字（区切りの記号・空白でない）。
fn is_mail_word(c: char) -> bool {
    !c.is_whitespace() && !"、。，．「」『』（）()：:？！?!".contains(c)
}

/// 「やまだ アット 見本 ドット ジェーピー」のように読んだメールを伏せる。「アット」の後に「ドット」があるときだけ。
fn mark_spoken_mail(kana: &[char], masked: &mut [bool]) {
    let mut at = 0;
    while at < kana.len() {
        let at_len = if starts_with(kana, at, "アット") {
            3
        } else if kana[at] == '＠' || kana[at] == '@' {
            1
        } else {
            at += 1;
            continue;
        };
        // 「アット」の後 30 字以内に「ドット」が無ければメールとみなさない（「アットホーム」など）。
        let after = at + at_len;
        let Some(first_dot) =
            (after..kana.len().min(after + 30)).find(|&i| starts_with(kana, i, "ドット"))
        else {
            at = after;
            continue;
        };
        // 前の語（空白を 1 つまで飛ばす）
        let mut start = at;
        while start > 0 && kana[start - 1].is_whitespace() && at - start < 1 {
            start -= 1;
        }
        let mut taken = 0;
        while start > 0 && is_mail_word(kana[start - 1]) && taken < 20 {
            start -= 1;
            taken += 1;
        }
        // 最後の「ドット」の後の語まで
        let mut end = first_dot + 3;
        loop {
            while end < kana.len() && kana[end].is_whitespace() {
                end += 1;
            }
            let word_start = end;
            while end < kana.len()
                && is_mail_word(kana[end])
                && !starts_with(kana, end, "ドット")
                && !starts_with(kana, end, "デス")
                && !starts_with(kana, end, "デゴザイマス")
                && end - word_start < 20
            {
                end += 1;
            }
            let mut look = end;
            while look < kana.len() && kana[look].is_whitespace() {
                look += 1;
            }
            if starts_with(kana, look, "ドット") {
                end = look + 3;
            } else {
                break;
            }
        }
        masked[start..end].iter_mut().for_each(|m| *m = true);
        at = end.max(after);
    }
}

fn is_name_char(c: char) -> bool {
    matches!(c, '\u{4E00}'..='\u{9FFF}' | '々' | '\u{30A1}'..='\u{30FA}')
}

/// 会社・部署の言葉の後の「の〇〇です」「〇〇でございます」（名乗り）と、「もしもし、〇〇です」の名字を伏せる。
/// 「大丈夫です」のような名乗りでない言葉を伏せないよう、この形に限る。
fn mark_self_names(chars: &[char], masked: &mut [bool]) {
    const ORGS: &[&str] = &[
        "株式会社",
        "有限会社",
        "会社",
        "産業",
        "商事",
        "工業",
        "建設",
        "物産",
        "事務所",
        "センター",
        "病院",
        "クリニック",
        "支店",
        "営業所",
        "本社",
        "工場",
        "部",
        "課",
        "店",
        "社",
        "担当",
        "営業",
    ];
    const ENDS: &[&str] = &["です", "でございます", "と言います", "といいます"];
    const NOT_NAMES: &[&str] = &[
        "者",
        "方",
        "もの",
        "件",
        "予定",
        "都合",
        "担当",
        "担当者",
        "代表",
        "ほう",
    ];
    let text: String = chars.iter().collect();
    let words: Vec<(usize, char)> = text.char_indices().collect();
    let byte_to_char = |b: usize| {
        words
            .iter()
            .position(|(i, _)| *i == b)
            .unwrap_or(chars.len())
    };
    let mut mark = |name_start: usize, name_end: usize| {
        let name: String = chars[name_start..name_end].iter().collect();
        if !NOT_NAMES.contains(&name.as_str()) {
            masked[name_start..name_end]
                .iter_mut()
                .for_each(|m| *m = true);
        }
    };
    for (byte, _) in text.match_indices('の') {
        let at = byte_to_char(byte);
        if !ORGS
            .iter()
            .any(|org| chars[..at].iter().collect::<String>().ends_with(org))
        {
            continue;
        }
        let start = at + 1;
        let mut end = start;
        while end < chars.len() && is_name_char(chars[end]) && end - start < 6 {
            end += 1;
        }
        let rest: String = chars[end..].iter().collect();
        if end > start && ENDS.iter().any(|e| rest.starts_with(e)) {
            mark(start, end);
        }
    }
    for (byte, _) in text.match_indices("もしもし") {
        let mut start = byte_to_char(byte) + 4;
        while start < chars.len() && "、, 　".contains(chars[start]) {
            start += 1;
        }
        let mut end = start;
        while end < chars.len() && is_name_char(chars[end]) && end - start < 4 {
            end += 1;
        }
        let rest: String = chars[end..].iter().collect();
        if end > start && ENDS.iter().any(|e| rest.starts_with(e)) {
            mark(start, end);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_speaker_field_keeps_roles_and_hides_names() {
        assert_eq!(mask_transcript("営業: もしもし"), "営業: もしもし");
        assert_eq!(mask_transcript("先方：はい"), "先方：はい");
        assert_eq!(mask_transcript("話者2: はい"), "話者2: はい");
        assert_eq!(mask_transcript("見本花子: もしもし"), "＊＊: もしもし");
        assert_eq!(mask_transcript("見本 花子：はい"), "＊＊：はい");
    }

    #[test]
    fn a_phone_number_said_with_commas_kanji_or_kana_is_hidden() {
        assert_eq!(
            mask_transcript("先方: 番号は090、1234、5678です"),
            "先方: 番号は＊＊です"
        );
        assert_eq!(
            mask_transcript("先方: 〇九〇の一二三四の五六七八です"),
            "先方: ＊＊です"
        );
        assert_eq!(
            mask_transcript("先方: ゼロキューゼロ、イチニーサンヨン、ゴーロクナナハチです"),
            "先方: ＊＊です"
        );
        assert_eq!(
            mask_transcript("先方: ぜろきゅうぜろのいちにさんよんのごろくななはちで"),
            "先方: ＊＊で"
        );
    }

    #[test]
    fn amounts_counts_and_short_numbers_stay() {
        for text in [
            "先方: 予算は30、50万円くらいです",
            "先方: 2名、3名と来ています",
            "先方: 一二月の三日に",
            "先方: 1000、2000、3000円です",
        ] {
            assert_eq!(mask_transcript(text), text, "{text}");
        }
    }

    #[test]
    fn a_spoken_mail_address_is_hidden() {
        assert_eq!(
            mask_transcript("先方: やまだ アット 見本 ドット ジェーピー です"),
            "先方: ＊＊ です"
        );
        assert_eq!(
            mask_transcript("先方: yamada アット example ドット co ドット jp です"),
            "先方: ＊＊ です"
        );
        // 「ドット」が無ければメールとみなさない
        let homely = "先方: アットホームな職場です";
        assert_eq!(mask_transcript(homely), homely);
    }

    #[test]
    fn a_name_given_after_a_company_is_hidden_but_ordinary_words_stay() {
        assert_eq!(
            mask_transcript("営業: 見本産業の山田です。"),
            "営業: 見本産業の＊＊です。"
        );
        assert_eq!(
            mask_transcript("先方: もしもし、山田でございます"),
            "先方: もしもし、＊＊でございます"
        );
        for text in [
            "先方: 大丈夫です。",
            "先方: 見本産業の者です",
            "営業: 来週の火曜は可能です",
            "先方: 結構です",
        ] {
            assert_eq!(mask_transcript(text), text, "{text}");
        }
    }

    #[test]
    fn the_written_rules_still_apply() {
        assert_eq!(
            mask_transcript("先方: 090-1234-5678 にお願いします"),
            "先方: ＊＊ にお願いします"
        );
        assert_eq!(
            mask_transcript("先方: 見本さんに伝えます"),
            "先方: ＊＊さんに伝えます"
        );
    }
}
