//! M4 を使う前の直し (設定 `CONSULTING_MTG_STRICT=1` のときだけ効く。既定では何もしない)。
//!
//! 1. 契約の状態を、あいさつ・相づちだけを根拠に決めない。
//!    - 指示の文に決まりを 1 つ足す (`STRICT_RULE`)。
//!    - 答えを受けた後にも直す (`fix_greeting_contract`)。根拠の発言があいさつ・相づちだけで、
//!      その前の自社の発言に契約の言葉が無いとき、契約を「言及なし」、解約リスクを「判定不可」にする。
//!      作り直させず、決まった直し方で直す。
//! 2. 欄の名前の書き違い (`saiyou_shinchoku.shori` など) を止める (`wrong_names`)。
//!    無い決まりの欄に似た、知らない名前があれば、書いた名前と正しい名前を示して作り直させる。
//!    似ているかは Python の `difflib.get_close_matches(cutoff=0.6)` と同じ比べ方で見る。

use serde_json::{json, Map, Value};

/// この直しを使うか (`CONSULTING_MTG_STRICT=1`)
pub fn enabled() -> bool {
    std::env::var("CONSULTING_MTG_STRICT").is_ok_and(|v| v.trim() == "1")
}

/// 指示の文に足す決まり (解約リスクの決まりのすぐ後に入れる)
pub const STRICT_RULE: &str = "- 契約の状態は、継続・更新・延長・満了・解約・費用について顧客が言った発言だけで決める。\n  「よろしくお願いします」「ありがとうございます」などのあいさつ・お礼、相づち、次回の日程や施策への同意は、\n  継続の意思の根拠にしない。ただし、自社が継続・更新について聞いた直後の「はい、お願いします」は合意として扱ってよい。\n  根拠が無ければ契約は「言及なし」、解約リスクは「判定不可」にする。\n";

/// 決まりを入れる場所 (この行の前に入れる)
const RULE_BEFORE: &str = "\n【このMTGのメタ情報】";

/// 指示の文に決まりを足す。入れる場所が見つからなければ、そのまま返す
pub fn with_rule(prompt: &str) -> String {
    match prompt.find(RULE_BEFORE) {
        Some(i) => format!("{}{}{}", &prompt[..i], STRICT_RULE, &prompt[i..]),
        None => prompt.to_string(),
    }
}

/// 答えの形 (`minutes_schema.txt` の欄の並び)
pub enum Sch {
    Leaf,
    Obj(&'static [(&'static str, Sch)]),
    Arr(&'static Sch),
}

const QUOTED_ITEM: Sch = Sch::Obj(&[("point", Sch::Leaf), ("quote_no", Sch::Leaf)]);

pub const SCHEMA: Sch = Sch::Obj(&[
    ("customer_name", Sch::Leaf),
    ("mtg_type", Sch::Leaf),
    (
        "saiyou_shinchoku",
        Sch::Obj(&[
            ("shuukei_kikan", Sch::Leaf),
            ("oubo", Sch::Leaf),
            ("shorui", Sch::Leaf),
            ("mensetsu", Sch::Leaf),
            ("naitei", Sch::Leaf),
            ("nyuusha", Sch::Leaf),
        ]),
    ),
    ("kenen", Sch::Arr(&QUOTED_ITEM)),
    ("zenmuki", Sch::Arr(&QUOTED_ITEM)),
    ("shisaku", Sch::Arr(&QUOTED_ITEM)),
    (
        "yakusoku",
        Sch::Arr(&Sch::Obj(&[
            ("task", Sch::Leaf),
            ("owner", Sch::Leaf),
            ("due", Sch::Leaf),
        ])),
    ),
    (
        "keiyaku",
        Sch::Obj(&[
            ("joutai", Sch::Leaf),
            ("manryou_jiki", Sch::Leaf),
            ("quote_no", Sch::Leaf),
        ]),
    ),
    (
        "kaiyaku_risk",
        Sch::Obj(&[
            ("level", Sch::Leaf),
            ("riyuu", Sch::Leaf),
            ("quote_nos", Sch::Arr(&Sch::Leaf)),
        ]),
    ),
    ("next_mtg", Sch::Leaf),
]);

/// Python の `difflib.SequenceMatcher(None, a, b).ratio()` (短い文字列なので捨てる字は無い)
pub fn ratio(a: &str, b: &str) -> f64 {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let total = a.len() + b.len();
    if total == 0 {
        return 1.0;
    }
    let mut b2j: std::collections::HashMap<char, Vec<usize>> = Default::default();
    for (j, c) in b.iter().enumerate() {
        b2j.entry(*c).or_default().push(j);
    }
    // find_longest_match と同じ選び方 (長さが同じなら a の先の方、その中で b の先の方)
    let longest = |alo: usize, ahi: usize, blo: usize, bhi: usize| -> (usize, usize, usize) {
        let (mut bi, mut bj, mut bs) = (alo, blo, 0usize);
        let mut j2len: std::collections::HashMap<usize, usize> = Default::default();
        for i in alo..ahi {
            let mut next: std::collections::HashMap<usize, usize> = Default::default();
            for &j in b2j.get(&a[i]).map(Vec::as_slice).unwrap_or(&[]) {
                if j < blo {
                    continue;
                }
                if j >= bhi {
                    break;
                }
                let k = j
                    .checked_sub(1)
                    .and_then(|p| j2len.get(&p))
                    .copied()
                    .unwrap_or(0)
                    + 1;
                next.insert(j, k);
                if k > bs {
                    bi = i + 1 - k;
                    bj = j + 1 - k;
                    bs = k;
                }
            }
            j2len = next;
        }
        (bi, bj, bs)
    };
    let mut queue = vec![(0, a.len(), 0, b.len())];
    let mut matches = 0usize;
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = longest(alo, ahi, blo, bhi);
        if k > 0 {
            matches += k;
            if alo < i && blo < j {
                queue.push((alo, i, blo, j));
            }
            if i + k < ahi && j + k < bhi {
                queue.push((i + k, ahi, j + k, bhi));
            }
        }
    }
    2.0 * matches as f64 / total as f64
}

/// `difflib.get_close_matches(word, cands, n=1, cutoff=0.6)` の 1 件目
fn close_match<'a>(word: &str, cands: &[&'a str]) -> Option<&'a str> {
    cands
        .iter()
        .map(|c| (ratio(word, c), *c))
        .filter(|(r, _)| *r >= 0.6)
        // nlargest は (点, 名前) の大きい方。点が同じなら名前の大きい方
        .max_by(|x, y| x.0.total_cmp(&y.0).then_with(|| x.1.cmp(y.1)))
        .map(|(_, c)| c)
}

/// 書き違えた欄を (書いた名前, 正しい名前) で返す (Python の案 `wrong_names`)
pub fn wrong_names(obj: &Value, sch: &Sch, path: &str) -> Vec<(String, String)> {
    let at = |k: &str| {
        if path.is_empty() {
            k.to_string()
        } else {
            format!("{path}.{k}")
        }
    };
    let mut out = Vec::new();
    match (sch, obj) {
        (Sch::Obj(props), Value::Object(m)) => {
            let missing: Vec<&str> = props
                .iter()
                .map(|(k, _)| *k)
                .filter(|k| !m.contains_key(*k))
                .collect();
            for (k, v) in m {
                if let Some((_, s)) = props.iter().find(|(p, _)| p == k) {
                    out.extend(wrong_names(v, s, &at(k)));
                } else if !k.starts_with('_') {
                    if let Some(near) = close_match(k, &missing) {
                        out.push((at(k), near.to_string()));
                    }
                }
            }
        }
        (Sch::Arr(item), Value::Array(xs)) => {
            for x in xs {
                out.extend(wrong_names(x, item, &format!("{path}[]")));
            }
        }
        _ => {}
    }
    out
}

/// 書き違いがあれば (数える名前, やり直しの一言)
pub fn typo_retry(obj: &Map<String, Value>) -> Option<(String, String)> {
    let typo = wrong_names(&Value::Object(obj.clone()), &SCHEMA, "");
    if typo.is_empty() {
        return None;
    }
    // Python の dict(typo): 書いた名前ごとに 1 つ (並びは最初に出た順、値は最後のもの)
    let mut uniq: Vec<(String, String)> = Vec::new();
    for (w, r) in typo {
        match uniq.iter_mut().find(|(x, _)| *x == w) {
            Some(x) => x.1 = r,
            None => uniq.push((w, r)),
        }
    }
    let names = uniq
        .iter()
        .map(|(w, r)| format!("{w}（正しくは {r}）"))
        .collect::<Vec<_>>()
        .join("、");
    Some((
        "欄の名前の書き違い".into(),
        format!("\n\n【やり直し】前回の出力は欄の名前を書き違えていた: {names}。欄の名前は指示のとおりに書くこと。"),
    ))
}

/// あいさつ・お礼・相づちの言い方 (長いものから外す)
const GREETINGS: [&str; 22] = [
    "よろしくお願いいたします",
    "よろしくお願いします",
    "宜しくお願いいたします",
    "宜しくお願いします",
    "ありがとうございました",
    "ありがとうございます",
    "かしこまりました",
    "お願いいたします",
    "承知しました",
    "わかりました",
    "分かりました",
    "お願いします",
    "失礼します",
    "了解です",
    "そうですね",
    "はいはい",
    "どうも",
    "ええ",
    "はい",
    "うん",
    "ね",
    "あ",
];

/// 契約の言葉 (前の自社の発言にこれがあれば、続く「はい、お願いします」は合意として扱う)
const CONTRACT_WORDS: [&str; 6] = ["継続", "更新", "延長", "契約", "満了", "来期"];

/// 発言があいさつ・相づちだけか
pub fn greeting_only(text: &str) -> bool {
    let mut s: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && !"、。,.!?！？…ー〜~・「」".contains(*c))
        .collect();
    if s.is_empty() {
        return false;
    }
    loop {
        let before = s.len();
        for g in GREETINGS {
            s = s.replace(g, "");
        }
        if s.len() == before {
            break;
        }
    }
    s.is_empty()
}

/// あいさつだけを根拠にした契約の状態を直す (`resolve` の後に呼ぶ)。直したら true
pub fn fix_greeting_contract(
    out: &mut Map<String, Value>,
    utt: &[(String, String)],
    side: impl Fn(&str) -> &'static str,
) -> bool {
    let Some(Value::Object(k)) = out.get("keiyaku") else {
        return false;
    };
    let state = k.get("joutai").and_then(Value::as_str).unwrap_or("");
    if state.is_empty() || state == "言及なし" {
        return false;
    }
    // resolve で範囲内と分かった番号だけを見る
    if k.get("番号").and_then(Value::as_str) != Some("有効") {
        return false;
    }
    let i = k.get("quote_no").and_then(Value::as_i64).unwrap_or(0);
    if i < 1 || i as usize > utt.len() {
        return false;
    }
    let idx = (i - 1) as usize;
    if !greeting_only(&utt[idx].1) {
        return false;
    }
    let asked = utt[..idx]
        .iter()
        .rev()
        .find(|(sp, _)| side(sp) == "自社")
        .is_some_and(|(_, t)| CONTRACT_WORDS.iter().any(|w| t.contains(w)));
    if asked {
        return false;
    }
    if let Some(Value::Object(k)) = out.get_mut("keiyaku") {
        k.insert("joutai".into(), json!("言及なし"));
    }
    match out.get_mut("kaiyaku_risk") {
        Some(Value::Object(r)) => {
            r.insert("level".into(), json!("判定不可"));
            r.insert("riyuu".into(), json!("根拠の発言があいさつだけのため"));
        }
        _ => {
            out.insert(
                "kaiyaku_risk".into(),
                json!({"level": "判定不可", "riyuu": "根拠の発言があいさつだけのため", "quote_nos": [], "quotes": []}),
            );
        }
    }
    out.insert("_strict_fixed".into(), json!(["keiyaku_greeting"]));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 既定では使わない() {
        if std::env::var("CONSULTING_MTG_STRICT").is_err() {
            assert!(!enabled());
        }
    }

    #[test]
    fn 似ている度合いはpythonのdifflibと同じ() {
        // Python: difflib.SequenceMatcher(None, a, b).ratio()
        assert_eq!(ratio("shori", "shorui"), 2.0 * 5.0 / 11.0);
        assert_eq!(ratio("joutati", "joutai"), 2.0 * 6.0 / 13.0);
        assert_eq!(ratio("abcd", "bcda"), 0.75);
        assert_eq!(ratio("quote_no", "riyuu"), 2.0 * 1.0 / 13.0);
        assert_eq!(ratio("", ""), 1.0);
    }

    #[test]
    fn 欄の名前の書き違いだけを止め_似ていない余分な欄は通す() {
        let obj = json!({
            "saiyou_shinchoku": {"shuukei_kikan": "", "oubo": "3", "shori": "1", "mensetsu": "", "naitei": "", "nyuusha": ""},
            "keiyaku": {"joutati": "継続の意思あり", "manryou_jiki": "", "quote_no": 4},
            "yakusoku": [{"task": "x", "owner": "自社", "due": "", "quote_no": 2}],
            "kenen": [], "zenmuki": [], "shisaku": [],
            "kaiyaku_risk": {"level": "低", "riyuu": "x", "quote_nos": []},
            "customer_name": "", "mtg_type": "その他", "next_mtg": ""
        });
        let got = wrong_names(&obj, &SCHEMA, "");
        assert_eq!(
            got,
            vec![
                ("saiyou_shinchoku.shori".to_string(), "shorui".to_string()),
                ("keiyaku.joutati".to_string(), "joutai".to_string()),
            ]
        );
        let (label, note) = typo_retry(obj.as_object().unwrap()).unwrap();
        assert_eq!(label, "欄の名前の書き違い");
        assert!(note.contains(
            "saiyou_shinchoku.shori（正しくは shorui）、keiyaku.joutati（正しくは joutai）"
        ));
        let ok = json!({"keiyaku": {"joutai": "言及なし", "manryou_jiki": "", "quote_no": 0}});
        assert!(typo_retry(ok.as_object().unwrap()).is_none());
    }

    #[test]
    fn あいさつだけを根拠にした契約は言及なしに直し_継続を聞いた直後の合意は残す() {
        let side = |sp: &str| if sp == "自社" { "自社" } else { "顧客" };
        let utt = vec![
            ("自社".to_string(), "来月の求人の直しを進めます".to_string()),
            (
                "顧客".to_string(),
                "はい、よろしくお願いします。".to_string(),
            ),
            ("自社".to_string(), "来期も継続でよろしいですか".to_string()),
            ("顧客".to_string(), "はい、お願いします".to_string()),
        ];
        let mk = |no: i64| {
            json!({
                "keiyaku": {"joutai": "継続の意思あり", "manryou_jiki": "", "quote_no": no, "番号": "有効"},
                "kaiyaku_risk": {"level": "低", "riyuu": "継続の意思", "quote_nos": [], "quotes": []}
            })
            .as_object()
            .unwrap()
            .clone()
        };
        let mut a = mk(2);
        assert!(fix_greeting_contract(&mut a, &utt, side));
        assert_eq!(a["keiyaku"]["joutai"], "言及なし");
        assert_eq!(a["kaiyaku_risk"]["level"], "判定不可");
        let mut b = mk(4);
        assert!(!fix_greeting_contract(&mut b, &utt, side));
        assert_eq!(b["keiyaku"]["joutai"], "継続の意思あり");
        assert!(!greeting_only("はい、来期もお願いします"));
        assert!(greeting_only("はいはい、ありがとうございます。"));
    }

    #[test]
    fn 決まりは解約リスクの決まりの後_メタ情報の前に入る() {
        let p = with_rule(super::super::minutes::PROMPT);
        let i = p.find(STRICT_RULE).unwrap();
        assert!(p[..i].ends_with("(空にしない)。\n"));
        assert!(p[i + STRICT_RULE.len()..].starts_with("\n【このMTGのメタ情報】"));
    }
}
