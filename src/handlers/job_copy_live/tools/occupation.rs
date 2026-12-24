//! 「同じ職種」の決まり（仮）。直すときはこのファイルだけを直す。
//!
//! 新しい区分は作らず、HR_HR にある 2 つを順に使う。
//! 1. `listing_moves::job_kind`: 言葉の終わりに近いものを見る 16 の区分（運転・倉庫・製造・事務など）
//! 2. `apply_reasons::classify`（`occupation_groups.json`）: 10 の大まかな区分。1 で決まらないときだけ
//!
//! 見る文字は、Indeed に出している職種名（AirWork は「職種」）→ 求人票の「職種」→ 求人名の順。
use super::*;
use regex::Regex;
use std::sync::LazyLock;

/// 表に出す区分の名前。2 で決めたものは大まかだと分かるようにする。
pub(crate) fn of_text(text: &str) -> Option<String> {
    let text = &without_machines(text);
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
    for tail in ["系", "職員", "職", "業", "員", "スタッフ", "マン"] {
        // 「ライン作業」の「業」は語尾ではない。
        let whole = tail == "業" && word.ends_with("作業");
        let short = word
            .strip_suffix(tail)
            .filter(|_| !whole)
            .map(str::to_owned);
        if let Some(v) = short.filter(|v| v.chars().count() > 1 && of_text(v).is_some()) {
            word = v;
        }
    }
    (word.chars().count() > 1 && !GENERIC.contains(&word.as_str())).then_some(word)
}
/// 同じ職種とみなす言い方（仮）。（求人を探す言葉, 聞かれたときだけ受ける言葉）。
///
/// 求人には書き手の言葉（ドライバー）で書いてあり、話し言葉（運転手）のままでは大きく取りこぼすもの。
/// 2 つ目に置くのは、そのまま探すと関係ない求人が当たる言葉（「コック」は会社名、「掃除」は掃除機の販売など）。
/// 資格の名前（看護師・調理師など）は、補助の求人と混ざるので入れない。`normalize` で変わらない文字で書く。
type Same = (&'static [&'static str], &'static [&'static str]);
const SAME: [Same; 14] = [
    (&["運転", "運転手", "運転士", "ドライバー"], &[]),
    (&["フォークリフト", "フォークマン", "リフトマン"], &[]),
    (&["整備", "メカニック"], &["整備士", "整備工"]),
    (&["溶接"], &["溶接工", "溶接士"]),
    (&["塗装"], &["塗装工"]),
    (&["清掃"], &["掃除"]),
    (&["警備"], &["ガードマン"]),
    (&["介護", "ヘルパー"], &["介護士"]),
    (&["調理", "料理人"], &["コック"]),
    (&["販売", "店員"], &[]),
    (&["電気工事"], &["電気工事士", "電工"]),
    (&["施工管理", "現場監督"], &[]),
    (&["配車"], &["配車係"]),
    (&["運行管理"], &["運行管理者"]),
];
/// 「設備運転」「機械の運転」「インフラの運転・点検」のような、乗り物でない運転の言葉を除いた文字。
/// ドライバーに数えないため。本物の求人にある言い方から決めた（仮）。
fn without_machines(text: &str) -> String {
    static MACHINES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"試運転|(?:設備|施設|機械|機器|装置|プラント|ボイラー?|コンベ[アヤ]ー?|クレーン|デリック|重機|建機",
            r"|ライン|炉|ポンプ|発電機?|マシン)(?:等|など)?[の・･、/\s]?(?:操作|監視|点検|保守)?[の・･、/\s]?運転(?:手|士)?",
        ))
        .expect("固定の正規表現")
    });
    // 「運転・監視」「運転管理」。乗り物の言葉があれば、車の点検などなので除かない。
    static WATCHING: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"運転[・･、/\s]?(?:監視|点検|管理|操作)").expect("固定の正規表現")
    });
    const VEHICLES: [&str; 9] = [
        "車",
        "トラック",
        "バス",
        "ダンプ",
        "ローリー",
        "タクシー",
        "ハイヤー",
        "ドライバー",
        "配送",
    ];
    if !text.contains("運転") {
        return text.to_owned();
    }
    let text: String = text.nfkc().collect();
    let rest = MACHINES.replace_all(&text, "");
    if VEHICLES.iter().any(|w| rest.contains(w)) {
        rest.into_owned()
    } else {
        WATCHING.replace_all(&rest, "").into_owned()
    }
}
/// 機械・設備の運転の言葉（「機械の運転」を職種として聞いている）。
pub(crate) fn operates_machines(word: &str) -> bool {
    without_machines(word) != word.nfkc().collect::<String>()
}
/// 言葉の終わりにある言い方の、前の言葉・探す言葉・その言い方のまま探してよいか。
/// 「トラック運転手」は（トラック, 運転など, true）。
fn same(word: &str) -> Option<(String, &'static [&'static str], bool)> {
    let word = normalize(word);
    if operates_machines(&word) {
        return None;
    }
    SAME.iter()
        .flat_map(|(search, asked)| {
            let search = *search;
            let named = search.iter().map(move |w| (*w, search, true));
            named.chain(asked.iter().map(move |w| (*w, search, false)))
        })
        .filter_map(|(w, search, exact)| Some((word.strip_suffix(w)?.to_owned(), search, exact)))
        .min_by_key(|(head, _, _)| head.len())
}
/// 画面に出す、使った条件の文。
pub(super) fn condition(word: &str) -> String {
    let base = format!("職種か求人名に「{word}」を含む、または職種の区分が「{word}」");
    let Some((head, search, exact)) = same(word) else {
        return base;
    };
    let others: Vec<&str> = search
        .iter()
        .copied()
        .filter(|w| !head.is_empty() || *w != normalize(word))
        .collect();
    let others = others.join("・");
    if !exact {
        format!("職種「{word}」（「{others}」で探しています）")
    } else if others.is_empty() {
        base
    } else {
        format!("{base}（{others}も同じ職種として数えています）")
    }
}
/// 職種の言葉か: 区分に当たるか、求人の「職種」の欄がその言葉で終わっている。求人名は見ない（「高時給」などが当たるため）。
pub(super) fn known(records: &[Listing], word: &str) -> bool {
    let needle = normalize(word);
    of_text(word).is_some()
        || same(word).is_some()
        || operates_machines(word)
        || records.iter().any(|r| {
            [&r.summary.occupation, &r.summary.job_kind]
                .into_iter()
                .flatten()
                .any(|v| normalize(v).ends_with(&needle))
        })
}
/// 質問の言葉との一致: 職種・求人名にその言葉があるか、言葉が区分の名前そのもの。
/// 同じ職種とみなす言い方（[`SAME`]）があれば、そのどれかでもよい。
pub(super) fn matches(row: &Listing, word: &str) -> bool {
    let needle = normalize(word);
    if needle.is_empty() {
        return true;
    }
    let same = same(word);
    let exact = same.as_ref().is_some_and(|(_, _, exact)| *exact);
    let hit = |text: &str| {
        same.is_none() && text.contains(&needle)
            || exact && without_machines(text).contains(&needle)
            || same.as_ref().is_some_and(|(head, search, _)| {
                let text = without_machines(text);
                text.contains(head.as_str()) && search.iter().any(|w| text.contains(w))
            })
    };
    let named = |kind: &str, w: &str| {
        normalize(kind) == normalize(w) || normalize(kind) == normalize(&coarse(w.trim()))
    };
    [&row.summary.occupation, &row.summary.job_kind, &row.title]
        .into_iter()
        .flatten()
        .any(|text| hit(&normalize(text)))
        || of(row).is_some_and(|kind| {
            named(&kind, word)
                || same.as_ref().is_some_and(|(head, search, _)| {
                    head.is_empty() && search.iter().any(|w| named(&kind, w))
                })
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
            ("ライン作業", Some("ライン作業")),
            ("介護職員", Some("介護")),
            ("管理職", Some("管理職")),
            ("夜の仕事", None),
            ("仕事", None),
        ] {
            assert_eq!(core(word).as_deref(), want, "{word}");
        }
    }
    #[test]
    fn spoken_names_mean_the_same_job() {
        assert!(condition("運転手")
            .ends_with("（運転・運転士・ドライバーも同じ職種として数えています）"));
        assert_eq!(
            condition("ガードマン"),
            "職種「ガードマン」（「警備」で探しています）"
        );
        assert!(condition("警備").ends_with("区分が「警備」"));
        assert_eq!(same("トラック運転手").unwrap().0, normalize("トラック"));
        assert_eq!(same("看護師"), None);
        // 「コック」は調理で探し、会社名に入った「コック」は数えない。
        let job = |title: &str| {
            let mut row = super::super::tests::job("1", &[], "280000", 1, 0);
            row.title = Some(title.into());
            row.summary.occupation = None;
            row.summary.job_kind = None;
            row
        };
        assert!(matches(&job("学校の調理"), "コック"));
        assert!(!matches(&job("架空コックの品質管理"), "コック"));
        assert!(matches(&job("大型トラックドライバー"), "トラック運転手"));
        // 工場の設備・機械の運転は、ドライバーに数えない。
        for title in [
            "製紙工場の設備運転スタッフ",
            "機械の運転・監視",
            "ボイラー運転",
            "施設運転スタッフ",
            "環境インフラの運転・点検スタッフ",
            "下水処理場運転監視",
            "試運転まで担う電気設計",
        ] {
            assert!(!matches(&job(title), "ドライバー"), "{title}");
            assert!(!matches(&job(title), "運転"), "{title}");
        }
        assert!(matches(&job("製紙工場の設備運転スタッフ"), "設備運転"));
        assert!(matches(&job("機械を運ぶ大型車の運転"), "運転手"));
        assert!(matches(&job("設備運転・配送ドライバー"), "運転手"));
        assert!(matches(&job("ダンプの運転・点検"), "運転手"));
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
