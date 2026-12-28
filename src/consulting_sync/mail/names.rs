//! 取引名・会議の件名から会社と事業所のキーを作る決まり。
//!
//! Python の `consulting_mtg/relink_nouhin.py` (split_office など)、`meeting_digest/deal_link.py`
//! (company_from_topic)、`consulting_mtg/link_zero.py` (company / topic_company / period)、
//! `consulting_mtg_mail/zoom_assignment.py` (name_key / topic_name / not_a_meeting_target)、
//! `consulting_mtg_mail/shared_room.py` (norm / corp_core)、`consulting_mtg_mail/topic_link.py`
//! (company_core / topic_key / compare) と同じ。

use std::collections::BTreeSet;
use std::sync::LazyLock;

use fancy_regex::Regex;

use super::text::nfkc;

fn rx(p: &str) -> Regex {
    Regex::new(p).expect("regex")
}

fn ok(r: &Regex, s: &str) -> bool {
    r.is_match(s).unwrap_or(false)
}

fn sub(r: &Regex, s: &str, rep: &str) -> String {
    r.replace_all(s, rep).into_owned()
}

fn sub1(r: &Regex, s: &str, rep: &str) -> String {
    r.replace(s, rep).into_owned()
}

/// 「紹介」は後ろに区切りがあるときだけ外す (「紹介料＿」と、社名の頭の「紹介」は外さない)
static CONTRACT_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    rx(
        r"^(?:(?:サブスク新規|サブスク継続|継続|再契約|新規契約|新規|求人追加|一次対応|AirWork広告運用|AirWork|note\d*記事|分括払|分割|一括払|（[^）]*）|\([^)]*\))[①-⑳0-9]*[_＿\s　]*|紹介\s*[0-9]*\s*[_＿][_＿\s　]*)",
    )
});
static CORP_ALIAS: LazyLock<[(Regex, &'static str); 3]> = LazyLock::new(|| {
    [
        (rx(r"㈱|\(株\)|（株）"), "株式会社"),
        (rx(r"㈲|\(有\)|（有）"), "有限会社"),
        (rx(r"\(同\)|（同）"), "合同会社"),
    ]
});
static NOISE: LazyLock<Regex> =
    LazyLock::new(|| rx(r#"[\s　_＿\-–—・,、。．.()（）\[\]【】「」『』:：/／\\|＋+*※〜~'"]"#));
static SEP: LazyLock<Regex> = LazyLock::new(|| rx(r"[\s　_＿]+"));
pub static OFFICE_WORD: LazyLock<Regex> = LazyLock::new(|| {
    rx(
        r"(工場|営業所|支店|支社|事業所|事務所|事業部|営業部|出張所|支所|倉庫|センター|地区|本社|本店)$",
    )
});
static CORP_ONLY: LazyLock<Regex> = LazyLock::new(|| {
    rx(
        r"^(株式会社|有限会社|合同会社|合資会社|一般社団法人|一般財団法人|公益社団法人|公益財団法人|医療法人社団|医療法人|社会福祉法人|学校法人|宗教法人|特定非営利活動法人|NPO法人|協同組合|事業協同組合|農業協同組合|生活協同組合)?$",
    )
});
static ANCILLARY: LazyLock<Regex> =
    LazyLock::new(|| rx(r"^(求人追加|AirWork広告運用|AirWork|一次対応|note\d*記事)"));
static TAIL_PAREN: LazyLock<Regex> = LazyLock::new(|| rx(r"[(（]([^)）]{2,20})[)）]\s*$"));

/// 法人格の表記ゆれを揃える (落とさない)
pub fn corp_alias(s: &str) -> String {
    let mut s = s.to_string();
    for (r, rep) in CORP_ALIAS.iter() {
        s = sub(r, &s, rep);
    }
    s
}

/// 取引名の頭の契約種別を剥がす
pub fn strip_contract(name: &str) -> String {
    let mut s = nfkc(name);
    loop {
        let next = sub1(&CONTRACT_PREFIX, &s, "");
        if next == s {
            return s;
        }
        s = next;
    }
}

/// 求人追加・広告運用など、契約本体ではない取引か
pub fn is_ancillary(name: &str) -> bool {
    ok(&ANCILLARY, nfkc(name).trim_start())
}

/// 記号・空白を落とし小文字に (Python の `relink_nouhin._k`)
pub fn k(s: &str) -> String {
    sub(&NOISE, &nfkc(s), "").to_lowercase()
}

/// (法人の部分, 事業所の部分) (Python の `split_office`)
pub fn split_office(name: &str) -> (String, String) {
    let mut s = corp_alias(&strip_contract(name));
    let mut tail = String::new();
    if let Ok(Some(m)) = TAIL_PAREN.captures(&s) {
        let g = m.get(1).map_or("", |x| x.as_str()).to_string();
        if ok(&OFFICE_WORD, &g) {
            let st = m.get(0).expect("m0").start();
            tail = g;
            s.truncate(st);
        }
    }
    let mut parts: Vec<String> = SEP
        .split(&s)
        .filter_map(|p| p.ok())
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    let mut office: Vec<String> = if tail.is_empty() { vec![] } else { vec![tail] };
    while parts.len() > 1
        && ok(&OFFICE_WORD, parts.last().expect("last"))
        && !ok(&CORP_ONLY, &parts[..parts.len() - 1].concat())
    {
        office.insert(0, parts.pop().expect("pop"));
    }
    let mut off = office.concat();
    if off == "本社" || off == "本店" {
        off.clear();
    }
    (k(&parts.concat()), k(&off))
}

/// 会社と事業所のキー (Python の `link_zero.company`)
pub fn company(value: &str) -> (String, String) {
    split_office(&corp_alias(&nfkc(value)))
}

static TAG: LazyLock<Regex> = LazyLock::new(|| rx(r"^[\s　]*(【[^】]*】|\[[^\]]*\]|<[^>]*>)+"));
static PERSON_TAIL: LazyLock<Regex> = LazyLock::new(|| rx(r"^.{1,8}(様|さん|氏|殿)$"));
static ONCHU: LazyLock<Regex> = LazyLock::new(|| rx(r"御中"));
static PARENS: LazyLock<Regex> = LazyLock::new(|| rx(r"[(（][^)）]*[)）]"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| rx(r"[\s　]+"));

/// 商談名から取引先名を取り出す (Python の `deal_link.company_from_topic`)
pub fn company_from_topic(topic: &str) -> String {
    let t = sub1(&TAG, &nfkc(topic), "");
    let t = sub(&ONCHU, &t, " ");
    let t = sub(&PARENS, &t, " ");
    let parts: Vec<&str> = SPACES
        .split(&t)
        .filter_map(|p| p.ok())
        .filter(|p| !p.is_empty() && !ok(&PERSON_TAIL, p))
        .collect();
    parts.join(" ").trim().to_string()
}

static MISSING_BRACKET: LazyLock<Regex> =
    LazyLock::new(|| rx(r"(?i)^\s*(?:初回|定期)(?:MTG|ミーティング|お打ち合わせ)[^】]*】"));
static LEADING: LazyLock<Regex> = LazyLock::new(|| rx(r"^\s*[【\[]([^】\]]+)[】\]]"));
static HAS_LEGAL3: LazyLock<Regex> = LazyLock::new(|| rx(r"株式会社|有限会社|合同会社"));
static END_HONOR: LazyLock<Regex> = LazyLock::new(|| rx(r"(?:御中|様)\s*$"));

/// 件名の会社と事業所 (Python の `link_zero.topic_company`)
pub fn topic_company(topic: &str) -> (String, String) {
    let t = sub1(&MISSING_BRACKET, &nfkc(topic), "");
    let t = corp_alias(&t);
    if let Ok(Some(m)) = LEADING.captures(&t) {
        let g = m.get(1).map_or("", |x| x.as_str());
        if ok(&HAS_LEGAL3, g) {
            return company(&sub(&END_HONOR, g, ""));
        }
    }
    company(&company_from_topic(&t))
}

/// 契約期間がその日を含むか (両端の日付があるときだけ)
pub fn period(start: &str, end: &str, day: &str) -> bool {
    let s = start.get(..10).unwrap_or(start);
    let e = end.get(..10).unwrap_or(end);
    !s.is_empty() && !e.is_empty() && s <= day && day <= e
}

static SHINKOU: LazyLock<Regex> = LazyLock::new(|| rx(r"^深耕[_＿\s]*"));

/// 拠点の名前のキー (Python の `zoom_assignment.name_key`)
pub fn name_key(name: &str) -> String {
    let n = sub1(&SHINKOU, &strip_contract(name), "");
    let n = k(&n);
    let n = n.strip_suffix("本社").map(str::to_string).unwrap_or(n);
    n.strip_suffix("本店").map(str::to_string).unwrap_or(n)
}

static TOPIC_LABEL: LazyLock<Regex> =
    LazyLock::new(|| rx(r"(?i)[【\[][^】\]]*(?:MTG|合わせ|打合せ|ミーティング)[^】\]]*[】\]]"));
static TOPIC_HEAD: LazyLock<Regex> =
    LazyLock::new(|| rx(r"(?i)^(?:定期|初回)?\s*(?:MTG|ミーティング)\s*"));
static ONCHU_SAMA: LazyLock<Regex> = LazyLock::new(|| rx(r"御中|様"));

/// 件名の拠点のキー (Python の `zoom_assignment.topic_name`)
pub fn topic_name(topic: &str) -> String {
    let t = sub(&TOPIC_LABEL, &nfkc(topic), "");
    let t = sub1(&TOPIC_HEAD, &t, "");
    let first = ONCHU_SAMA
        .split(&t)
        .next()
        .and_then(|p| p.ok())
        .unwrap_or("")
        .to_string();
    let first = first.trim_matches(|c| matches!(c, ' ' | '【' | '】' | '[' | ']'));
    name_key(&corp_alias(first))
}

/// オプション契約・紹介料・マーケ関連 (録画の付け先にしない)
pub fn not_a_meeting_target(
    dealname: &str,
    contract_type: &str,
    contract_kind: &str,
    stage: &str,
) -> bool {
    const OPTION_KINDS: [&str; 6] = [
        "求人追加",
        "AirWork広告運用",
        "AirWork",
        "一次対応",
        "エントリーフォーム",
        "追加",
    ];
    const OPTION_STAGES: [&str; 3] = ["1049738304", "1281526627", "1278456227"];
    let name = nfkc(dealname);
    is_ancillary(dealname)
        || contract_type == "CS - その他"
        || OPTION_KINDS.contains(&contract_kind)
        || OPTION_STAGES.contains(&stage)
        || name.contains("紹介料")
}

static SR_NORM: LazyLock<Regex> =
    LazyLock::new(|| rx(r#"[\s　_＿\-–—・,、。．.()\[\]【】「」『』:：/／\\|+*※〜~'"]"#));
static LEGAL: LazyLock<Regex> = LazyLock::new(|| {
    rx(
        r"株式会社|有限会社|合同会社|一般社団法人|一般財団法人|社会福祉法人|医療法人|特定非営利活動法人|学校法人|協同組合|㈱|㈲|\(株\)|\(有\)|\(同\)",
    )
});

/// Python の `shared_room.norm`
pub fn sr_norm(v: &str) -> String {
    sub(&SR_NORM, &nfkc(v).to_lowercase(), "")
}

/// 法人格・頭の言葉・区切りを落とした会社名 (Python の `shared_room.corp_core`)
pub fn corp_core(name: &str) -> String {
    let v = sub1(&SHINKOU, &nfkc(name), "");
    sr_norm(&sub(&LEGAL, &v, ""))
}

/// それだけでは会社を指さない言葉
pub const GENERIC: [&str; 36] = [
    "運輸",
    "物流",
    "運送",
    "商事",
    "産業",
    "工業",
    "食品",
    "建設",
    "製作所",
    "製造",
    "販売",
    "商会",
    "興業",
    "開発",
    "企画",
    "工務店",
    "不動産",
    "総合",
    "ホールディングス",
    "ロジスティクス",
    "サービス",
    "システム",
    "グループ",
    "本社",
    "本店",
    "営業所",
    "支店",
    "倉庫",
    "センター",
    "工場",
    "事業所",
    "運輸倉庫",
    "物流センター",
    "株式会社",
    "有限会社",
    "合同会社",
];

pub fn generic(s: &str) -> bool {
    GENERIC.contains(&s)
}

static NAME_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    rx(
        r"(?i)^(?:サブスク新規|サブスク継続|継続|再契約|新規契約|新規|求人追加|一次対応|AirWork広告運用|AirWork|note\d*記事|分括払|分割|一括払|紹介|深耕|（[^）]*）|\([^)]*\))[①-⑳0-9]*[_＿\s　]*",
    )
});
static TAIL_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    rx(r"(?:mtg|定期|ミーティング|お打ち合わせ|お打合せ|打ち合わせ|さん|様|御中)+$")
});
static SKIP_TOPIC: LazyLock<Regex> = LazyLock::new(|| {
    rx(
        r"(?i)ロープレ|研修|社内|練習|壁打|引継|引き継ぎ|1on1|面接|面談|カジュアル|パーソナル|終礼|朝礼|勉強会|ミーティングルーム",
    )
});

/// 取引名の会社 (頭の言葉・事業所・法人格を落とす。Python の `topic_link.company_core`)
pub fn company_core(name: &str) -> String {
    let mut t = nfkc(name);
    loop {
        let n = sub1(&NAME_PREFIX, &t, "");
        if n == t {
            break;
        }
        t = n;
    }
    corp_core(&company(&t).0)
}

/// 空白を落とし小文字に (Python の `topic_link._squash`)
pub fn squash(text: &str) -> String {
    nfkc(text)
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// 件名の (会社, 事業所)。会社を指さない件名は None (Python の `topic_link.topic_key`)
pub fn topic_key(topic: &str) -> Option<(String, String)> {
    if topic.is_empty() || ok(&SKIP_TOPIC, topic) {
        return None;
    }
    let (c, o) = topic_company(topic);
    let c = sub(&TAIL_WORDS, &c, "");
    let o = sub(&TAIL_WORDS, &o, "");
    let core = corp_core(&format!("{c}{o}"));
    if core.chars().count() < 3 || generic(&core) {
        return None;
    }
    Some((c, o))
}

const LEGAL_FORMS: [&str; 10] = [
    "株式会社",
    "有限会社",
    "合同会社",
    "合資会社",
    "一般社団法人",
    "一般財団法人",
    "社会福祉法人",
    "医療法人",
    "学校法人",
    "協同組合",
];

fn forms(t: &str) -> BTreeSet<&'static str> {
    LEGAL_FORMS
        .iter()
        .copied()
        .filter(|f| t.contains(f))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strength {
    Exact,
    Company,
}

/// 件名のキーと取引名のキーの合い方 (Python の `topic_link.compare`)
pub fn compare(topic: &(String, String), name: &(String, String)) -> Option<Strength> {
    let ((tc, to), (c, o)) = (topic, name);
    if c.is_empty() {
        return None;
    }
    let (a, b) = (forms(&format!("{tc}{to}")), forms(&format!("{c}{o}")));
    if !a.is_empty() && !b.is_empty() && a != b {
        return None;
    }
    if corp_core(&format!("{tc}{to}")) == corp_core(&format!("{c}{o}")) {
        return Some(Strength::Exact);
    }
    if to.is_empty() && corp_core(tc) == corp_core(c) {
        return Some(Strength::Company);
    }
    None
}

/// 事業所の語を落とす (Python の `re.sub(R.OFFICE_WORD.pattern, '', ...)`)
pub fn drop_office_word(s: &str) -> String {
    sub(&OFFICE_WORD, s, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn office_split() {
        assert_eq!(
            split_office("サブスク継続①＿テスト株式会社　第一工場"),
            ("テスト株式会社".to_string(), "第一工場".to_string())
        );
        assert_eq!(split_office("テスト株式会社＿本社").1, "");
    }

    #[test]
    fn strips_referral_prefix_only_before_a_separator() {
        for name in [
            "紹介＿テスト株式会社",
            "紹介_テスト株式会社",
            "紹介②＿テスト株式会社",
            "サブスク継続①＿紹介＿テスト株式会社",
        ] {
            assert_eq!(strip_contract(name), "テスト株式会社", "{name}");
        }
        // 紹介料の取引と、社名の頭の「紹介」は残す
        assert_eq!(
            strip_contract("紹介料＿テスト株式会社"),
            "紹介料_テスト株式会社"
        );
        assert_eq!(strip_contract("紹介テスト株式会社"), "紹介テスト株式会社");
    }
}
