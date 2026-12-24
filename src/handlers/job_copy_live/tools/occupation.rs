//! 「同じ職種」の決まり（仮）。直すときはこのファイルだけを直す。
//!
//! 新しい区分は作らず、HR_HR にある 2 つを順に使う。
//! 1. `listing_moves::job_kind`: 言葉の終わりに近いものを見る 16 の区分（運転・倉庫・製造・事務など）
//! 2. `apply_reasons::classify`（`occupation_groups.json`）: 10 の大まかな区分。1 で決まらないときだけ
//!
//! 見る文字は、Indeed に出している職種名（AirWork は「職種」）→ 求人票の「職種」→ 求人名の順。
use super::*;

/// 建設の現場の仕事。「足場組立」が「組立」で製造に入らないよう、1 より先に見る。
const CONSTRUCTION: [&str; 9] = [
    "足場",
    "建設現場",
    "施工管理",
    "土木",
    "解体",
    "とび職",
    "鳶",
    "型枠",
    "鉄筋",
];
/// 表に出す区分の名前。2 で決めたものは大まかだと分かるようにする。
pub(crate) fn of_text(text: &str) -> Option<String> {
    if CONSTRUCTION.iter().any(|w| text.contains(w)) {
        return Some("建設".into());
    }
    super::moves::job_kind(text)
        .map(str::to_owned)
        .or_else(|| crate::handlers::job_copy_live::apply_reasons::classify(text).map(coarse))
}
fn coarse(group: &str) -> String {
    format!("{group}（大まかな区分）")
}
pub(super) fn of(row: &Listing) -> Option<String> {
    [&row.summary.occupation, &row.summary.job_kind, &row.title]
        .into_iter()
        .flatten()
        .find_map(|text| of_text(text))
}
/// 画面に出す職種の文字（区分ではなく、求人に書いてあるもの）。
pub(super) fn label(row: &Listing) -> Option<&str> {
    [&row.summary.occupation, &row.summary.job_kind, &row.title]
        .into_iter()
        .find_map(|v| v.as_deref().map(str::trim).filter(|v| !v.is_empty()))
}
/// 「事務職」「製造業」「営業系」「配送の仕事」の、語尾を外した言葉。求人は「事務」「製造」で書いてあるため。
/// 外すと区分に当たらなくなる言葉（軽作業・営業・管理職）はそのまま。職種と言えないもの（夜の仕事）は None。
pub(crate) fn core(word: &str) -> Option<String> {
    const TAILS: [&str; 9] = [
        "のお仕事",
        "の仕事",
        "の業務",
        "の職種",
        "の職",
        "のスタッフ",
        "の募集",
        "関係",
        "関連",
    ];
    const GENERIC: [&str; 14] = [
        "仕事",
        "お仕事",
        "業務",
        "職種",
        "職",
        "スタッフ",
        "社員",
        "求人",
        "募集",
        "会社",
        "現場",
        "全職種",
        "職業",
        "従業員",
    ];
    let mut word: String = word.nfkc().collect::<String>().trim().to_owned();
    for tail in TAILS {
        if let Some(v) = word.strip_suffix(tail) {
            word = v.trim().to_owned();
        }
    }
    for tail in ["系", "職", "業", "員", "スタッフ", "マン"] {
        let short = word.strip_suffix(tail).map(str::to_owned);
        if let Some(v) = short.filter(|v| v.chars().count() > 1 && of_text(v).is_some()) {
            word = v;
        }
    }
    (word.chars().count() > 1 && !GENERIC.contains(&word.as_str())).then_some(word)
}
/// 職種の言葉か: 区分に当たるか、求人の「職種」の欄がその言葉で終わっている。求人名は見ない（「高時給」などが当たるため）。
pub(super) fn known(records: &[Listing], word: &str) -> bool {
    let needle = normalize(word);
    of_text(word).is_some()
        || records.iter().any(|r| {
            [&r.summary.occupation, &r.summary.job_kind]
                .into_iter()
                .flatten()
                .any(|v| normalize(v).ends_with(&needle))
        })
}
/// 質問の言葉との一致: 職種・求人名にその言葉があるか、言葉が区分の名前そのもの。
pub(super) fn matches(row: &Listing, word: &str) -> bool {
    let needle = normalize(word);
    if needle.is_empty() {
        return true;
    }
    [&row.summary.occupation, &row.summary.job_kind, &row.title]
        .into_iter()
        .flatten()
        .any(|text| normalize(text).contains(&needle))
        || of(row).is_some_and(|kind| {
            normalize(&kind) == needle || normalize(&kind) == normalize(&coarse(word.trim()))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tails_are_dropped_only_when_a_kind_remains() {
        for (word, want) in [
            ("事務職", Some("事務")),
            ("営業職", Some("営業")),
            ("製造業", Some("製造")),
            ("営業系", Some("営業")),
            ("警備員", Some("警備")),
            ("倉庫スタッフ", Some("倉庫")),
            ("配送の仕事", Some("配送")),
            ("事務関係の仕事", Some("事務")),
            ("営業", Some("営業")),
            ("軽作業", Some("軽作業")),
            ("管理職", Some("管理職")),
            ("夜の仕事", None),
            ("仕事", None),
        ] {
            assert_eq!(core(word).as_deref(), want, "{word}");
        }
    }
    #[test]
    fn kinds_come_from_the_existing_tables() {
        for (text, kind) in [
            ("ルート配送ドライバー", Some("運転")),
            ("工場の一般事務", Some("事務")),
            ("化学製造オペレーター", Some("製造")),
            ("学童保育スタッフ", Some("介護（大まかな区分）")),
            ("書き写し", None),
        ] {
            assert_eq!(of_text(text).as_deref(), kind, "{text}");
        }
    }
}
