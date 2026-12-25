//! M3 以外のモデル (M4 など) で議事を読むときだけ使う、採用の進捗の数の決まりと検査。M3 の指示と答えは変えない。
//!
//! 2026-12-25 の読み比べで、M4 は次の数を採用の進捗に入れた。
//! - 拠点が複数ある顧客で、片方の拠点の中の「合計」
//! - 自社と契約する前に、顧客が別の経路で募集したときの数
//! - 文字起こしの聞き間違いらしい数 (期間の欄に人数を書いた)
//!
//! 1. 指示の文に決まりを足す (`RULE`)。数を書いたら、その数を言った発話の番号 (`kazu_no`) と、
//!    何の数か (`kazu_hani`) も書かせる (`SCHEMA_NOTE`)。数があるのに `kazu_hani` が選択肢に無ければ作り直させる。
//! 2. 答えのあとにも確かめる (`check`)。合わなければ、その数を空にする (作り直させない)。
//!    - `kazu_hani` が「この契約の全体」でない → 数をすべて空
//!    - 発話の番号が無い・本文に無い → 数をすべて空
//!    - その発話に契約前・別の経路の言葉がある → 数をすべて空
//!    - 数がその発話に出ていない → その数を空
//!    - 期間の欄に人数・件数がある → 期間を空
//!
//!    足した 2 つの欄は、確かめたあとに消す (保存する答えの形は M3 と同じ)。

use serde_json::{json, Map, Value};
use unicode_normalization::UnicodeNormalization;

/// 採用の進捗の数の欄
const NUMBERS: [&str; 5] = ["oubo", "shorui", "mensetsu", "naitei", "nyuusha"];
pub const KEY_NO: &str = "kazu_no";
pub const KEY_SCOPE: &str = "kazu_hani";
/// 数を使ってよい範囲
pub const WHOLE: &str = "この契約の全体";
const SCOPES: [&str; 4] = [WHOLE, "一部の拠点・職種", "契約前・別の経路", "分からない"];

/// 指示の文に足す決まり (strict の決まりと同じく、メタ情報の前に入れる)
pub const RULE: &str = "- 採用の進捗の数 (oubo・shorui・mensetsu・naitei・nyuusha) は、自社との今の契約の求人について、\n  顧客の全部の拠点・職種を合わせた数として報告されたときだけ書く。次のどれかなら空にする。\n  ・拠点・店舗・職種が複数ある顧客で、一部の拠点・職種だけの数 (「合計」と言っていても、片方の拠点の中の合計なら空)\n  ・自社と契約する前の数、顧客が別の経路 (自社の採用ページ・ハローワーク・ほかの媒体・紹介会社など) で集めた数\n  ・文字起こしの聞き間違いらしい数 (前後の話と合わない数、ありえない大きさの数)\n- shuukei_kikan には期間だけを書く。人数・件数を書かない。\n";

/// 答えの形に足す 2 つの欄
pub const SCHEMA_NOTE: &str = "\n【追加の欄】上の JSON に次の 2 つのキーも足す。\n  \"kazu_no\": [integer]  // 採用の進捗の数を言った発話の番号 (本文の [ ] の中の数字)。数を書かなければ空配列\n  \"kazu_hani\": \"string\"（この契約の全体 / 一部の拠点・職種 / 契約前・別の経路 / 分からない のいずれか）  // 採用の進捗の数が何の数か。数を書かなければ「分からない」\n";

const RULE_BEFORE: &str = "\n【このMTGのメタ情報】";

/// 指示の文に決まりを足す。入れる場所が見つからなければ、そのまま返す
pub fn with_rule(prompt: &str) -> String {
    match prompt.find(RULE_BEFORE) {
        Some(i) => format!("{}{}{}", &prompt[..i], RULE, &prompt[i..]),
        None => prompt.to_string(),
    }
}

fn text_of(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(x) => x.to_string(),
    }
}

fn numbers_written(res: &Map<String, Value>) -> bool {
    let s = res.get("saiyou_shinchoku");
    NUMBERS
        .iter()
        .any(|k| !text_of(s.and_then(|s| s.get(*k))).is_empty())
}

/// 数があるのに何の数かが選択肢に無ければ (数える名前, やり直しの一言)
pub fn retry(obj: &Map<String, Value>) -> Option<(String, String)> {
    if !numbers_written(obj) {
        return None;
    }
    let scope = text_of(obj.get(KEY_SCOPE));
    if SCOPES.contains(&scope.as_str()) && obj.get(KEY_NO).is_some_and(Value::is_array) {
        return None;
    }
    Some((
        "採用の数の範囲が無い".into(),
        format!(
            "\n\n【やり直し】前回の出力は採用の進捗の数を書いたのに、kazu_no (発話の番号の配列) か kazu_hani が無かった。kazu_hani は次のどれか 1 つをそのまま書く: {}。",
            SCOPES.join(" / ")
        ),
    ))
}

fn norm(s: &str) -> String {
    s.nfkc().filter(|c| !c.is_whitespace()).collect()
}

/// 数 (0〜99) の漢数字
fn kanji(n: u32) -> Option<String> {
    const D: [&str; 10] = ["〇", "一", "二", "三", "四", "五", "六", "七", "八", "九"];
    match n {
        0..=9 => Some(D[n as usize].to_string()),
        10..=99 => {
            let (t, o) = (n / 10, n % 10);
            let head = if t == 1 { "" } else { D[t as usize] };
            let tail = if o == 0 { "" } else { D[o as usize] };
            Some(format!("{head}十{tail}"))
        }
        _ => None,
    }
}

/// `text` に数 `n` が数として出ているか (前後が数字でない)
fn has_number(text: &str, n: &str) -> bool {
    if n.is_empty() {
        return false;
    }
    let b = text.as_bytes();
    let mut from = 0;
    while let Some(i) = text[from..].find(n) {
        let at = from + i;
        let end = at + n.len();
        let before = at == 0 || !b[at - 1].is_ascii_digit();
        let after = end >= b.len() || !b[end].is_ascii_digit();
        if before && after {
            return true;
        }
        from = end;
    }
    false
}

/// 書いた数が発話に出ているか (算用数字・漢数字。0 は「無い」などの言い方も見る)
fn said(text: &str, value: &str) -> bool {
    let v = norm(value);
    let digits: String = v.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return false;
    }
    if has_number(text, &digits) {
        return true;
    }
    let Ok(n) = digits.parse::<u32>() else {
        return false;
    };
    if n == 0
        && [
            "ゼロ",
            "零",
            "無い",
            "ない",
            "なし",
            "無し",
            "いない",
            "0件",
            "0名",
        ]
        .iter()
        .any(|w| text.contains(w))
    {
        return true;
    }
    kanji(n).is_some_and(|k| text.contains(&k))
}

/// 契約前・別の経路の言葉
const OTHER_ROUTE: [&str; 13] = [
    "契約前",
    "契約する前",
    "契約の前",
    "ご契約前",
    "ハローワーク",
    "ハロワ",
    "紹介会社",
    "人材紹介",
    "別の媒体",
    "他の媒体",
    "ほかの媒体",
    "前の媒体",
    "以前の媒体",
];

/// 期間の欄に入った人数・件数
fn count_in_period(period: &str) -> bool {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"[0-9一二三四五六七八九十百千]+(名|人|件)").expect("re")
    });
    RE.is_match(&norm(period))
}

/// 確かめて、合わない数を空にする。空にした理由 (数える名前) を返す。足した 2 つの欄は消す
pub fn check(res: &mut Map<String, Value>, utt: &[(String, String)]) -> Vec<&'static str> {
    let mut why: Vec<&'static str> = Vec::new();
    let scope = text_of(res.get(KEY_SCOPE));
    let nos: Vec<i64> = res
        .get(KEY_NO)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| match v {
                    Value::Number(n) => n.as_i64(),
                    Value::String(s) => s.trim().parse().ok(),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    res.remove(KEY_SCOPE);
    res.remove(KEY_NO);
    let written = numbers_written(res);
    let Some(Value::Object(s)) = res.get_mut("saiyou_shinchoku") else {
        return why;
    };
    if count_in_period(&text_of(s.get("shuukei_kikan"))) {
        s.insert("shuukei_kikan".into(), json!(""));
        why.push("期間の欄に人数");
    }
    if !written {
        return why;
    }
    let clear_all = |s: &mut Map<String, Value>| {
        for k in NUMBERS {
            if s.contains_key(k) {
                s.insert(k.into(), json!(""));
            }
        }
    };
    if scope != WHOLE {
        clear_all(s);
        why.push("契約の全体の数でない");
        return why;
    }
    let n = utt.len() as i64;
    let cited: Vec<&str> = nos
        .iter()
        .filter(|i| 1 <= **i && **i <= n)
        .map(|i| utt[(*i - 1) as usize].1.as_str())
        .collect();
    if cited.is_empty() || cited.len() != nos.len() {
        clear_all(s);
        why.push("数の根拠の発話が無い");
        return why;
    }
    let text = norm(&cited.join(" "));
    if OTHER_ROUTE.iter().any(|w| text.contains(&norm(w))) {
        clear_all(s);
        why.push("契約前・別の経路の数");
        return why;
    }
    for k in NUMBERS {
        let v = text_of(s.get(k));
        if !v.is_empty() && !said(&text, &v) {
            s.insert(k.into(), json!(""));
            why.push("発話に無い数");
        }
    }
    why
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utt(lines: &[&str]) -> Vec<(String, String)> {
        lines
            .iter()
            .map(|l| ("顧客".to_string(), l.to_string()))
            .collect()
    }

    fn res(nums: Value, scope: &str, nos: Value) -> Map<String, Value> {
        json!({"saiyou_shinchoku": nums, "kazu_hani": scope, "kazu_no": nos})
            .as_object()
            .unwrap()
            .clone()
    }

    #[test]
    fn 決まりはメタ情報の前に入り_足した欄は確かめたあと消す() {
        let p = with_rule("前\n【このMTGのメタ情報】\n後");
        assert!(p.contains(RULE));
        assert!(p.find(RULE).unwrap() < p.find("【このMTGのメタ情報】").unwrap());
        let mut r = res(
            json!({"shuukei_kikan": "今月", "oubo": "3", "mensetsu": ""}),
            WHOLE,
            json!([2]),
        );
        let u = utt(&["こんにちは", "今月は応募が3件ありました"]);
        assert!(check(&mut r, &u).is_empty());
        assert_eq!(r["saiyou_shinchoku"]["oubo"], "3");
        assert!(!r.contains_key(KEY_SCOPE) && !r.contains_key(KEY_NO));
        // 欄の名前の書き違いとは見なさない
        let mut obj = res(json!({"oubo": "3"}), WHOLE, json!([2]));
        obj.insert("mtg_type".into(), json!("定期運用報告"));
        assert!(crate::consulting_sync::mtg::strict::typo_retry(&obj).is_none());
    }

    #[test]
    fn 一部の拠点_契約前_発話に無い数_期間の人数は空にする() {
        let u = utt(&[
            "片方の店では合計で応募1件、面接1件です",
            "契約前に自社の採用ページで募集したときは応募0でした",
            "応募は二件で面接は1件です",
            "百二十二名",
        ]);
        let mut a = res(
            json!({"oubo": "1", "mensetsu": "1"}),
            "一部の拠点・職種",
            json!([1]),
        );
        assert_eq!(check(&mut a, &u), vec!["契約の全体の数でない"]);
        assert_eq!(a["saiyou_shinchoku"]["oubo"], "");
        let mut b = res(json!({"oubo": "0"}), WHOLE, json!([2]));
        assert_eq!(check(&mut b, &u), vec!["契約前・別の経路の数"]);
        assert_eq!(b["saiyou_shinchoku"]["oubo"], "");
        // 漢数字は読めるが、出ていない数は空
        let mut c = res(json!({"oubo": "2", "mensetsu": "3"}), WHOLE, json!([3]));
        assert_eq!(check(&mut c, &u), vec!["発話に無い数"]);
        assert_eq!(c["saiyou_shinchoku"]["oubo"], "2");
        assert_eq!(c["saiyou_shinchoku"]["mensetsu"], "");
        // 期間の欄に人数
        let mut d = res(json!({"shuukei_kikan": "122名"}), "分からない", json!([]));
        assert_eq!(check(&mut d, &u), vec!["期間の欄に人数"]);
        assert_eq!(d["saiyou_shinchoku"]["shuukei_kikan"], "");
        // 番号が無い・本文に無い
        let mut e = res(json!({"oubo": "2"}), WHOLE, json!([9]));
        assert_eq!(check(&mut e, &u), vec!["数の根拠の発話が無い"]);
    }

    #[test]
    fn 数があるのに範囲が無ければ作り直させる() {
        assert!(retry(&res(json!({"oubo": ""}), "", json!([]))).is_none());
        let mut r = res(json!({"oubo": "1"}), WHOLE, json!([1]));
        assert!(retry(&r).is_none());
        r.remove(KEY_SCOPE);
        assert_eq!(retry(&r).unwrap().0, "採用の数の範囲が無い");
        assert!(retry(&res(json!({"oubo": "1"}), "全部", json!([1]))).is_some());
    }
}
