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
    let text = &without_machines(text);
    super::moves::job_kind(text)
        .map(str::to_owned)
        .or_else(|| crate::handlers::job_copy_live::apply_reasons::classify(text).map(coarse))
}
/// 職種の言葉の前に、名前のような言葉が付いている（「林土木」「東製造」）。会社名のことが多い。
/// 「看護師」「製造業」「軽作業」は、後ろだけでは職種の言葉にならないので含めない。
pub(crate) fn has_head(word: &str) -> bool {
    /// 前の字も合わせて、ひとつの職種の言葉。
    const JOBS: [&str; 4] = ["輸配送", "軽配送", "夜警備", "管工事"];
    !JOBS.contains(&word)
        && word
            .char_indices()
            .skip(1)
            .any(|(at, _)| of_text(&word[at..]).is_some())
}
/// 質問の「工事」。前は「工事」の区分だった施工管理・土木などが「建設」に移ったので、両方を数える。
fn asks_works(word: &str) -> bool {
    normalize(word) == "工事"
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
/// 機械・設備の運転の言葉（「設備運転」「機械の点検・運転」）。本物の求人にある言い方から決めた（仮）。
static MACHINES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"試運転|(?:設備|施設|機械|機器|装置|プラント|ボイラー?|コンベ[アヤ]ー?|クレーン|デリック|重機|建機",
        r"|ライン|炉|ポンプ|発電機?|マシン)(?:等|など)?[の・･、/\s]?(?:操作|監視|点検|保守)?[の・･、/\s]?運転(?:手|士)?",
    ))
    .expect("固定の正規表現")
});
/// 乗り物でない運転の言葉（「設備運転」「インフラの運転・点検」）を除いた文字。ドライバーに数えないため。
fn without_machines(text: &str) -> String {
    split_machines(text).0
}
/// 除いた文字と、除いた言葉（求人に書いてある「設備運転」「運転・監視」など）。
fn split_machines(text: &str) -> (String, Vec<String>) {
    // 「大型車輌及び車輌系建設機械運転手」「大型トラック・重機運転手」は、車の運転も入る仕事なので除かない。
    static WITH_VEHICLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?:[大中小]型車|普通車|トラック|ダンプ|ローリー|バス|タクシー)[輌両輛]?",
            r"(?:及び|および|並びに|[・･、/と&\s])*(?:車[輌両輛]系)?(?:建設)?$",
        ))
        .expect("固定の正規表現")
    });
    // 「運転・監視」「運転管理」。乗り物や人を運ぶ言葉があれば、車の点検などなので除かない。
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
    const PEOPLE: [&str; 4] = ["送迎", "役員", "福祉", "介護"];
    let mut found_words = vec![];
    if !text.contains("運転") {
        return (text.to_owned(), found_words);
    }
    let text: String = text.nfkc().collect();
    let people = PEOPLE.iter().any(|w| text.contains(w));
    let rest = MACHINES.replace_all(&text, |c: &regex::Captures| {
        let Some(found) = c.get(0) else {
            return String::new();
        };
        // 「福祉施設の運転手」は、施設を動かす仕事ではない。
        let driving = WITH_VEHICLE.is_match(&text[..found.start()])
            || (people && found.as_str().starts_with("施設"));
        if driving {
            found.as_str().to_owned()
        } else {
            found_words.push(found.as_str().to_owned());
            String::new()
        }
    });
    if people || VEHICLES.iter().any(|w| rest.contains(w)) {
        return (rest.into_owned(), found_words);
    }
    found_words.extend(WATCHING.find_iter(&rest).map(|m| m.as_str().to_owned()));
    (WATCHING.replace_all(&rest, "").into_owned(), found_words)
}
/// 求人に書いてある、機械・設備の運転の言葉。この言葉のまま聞けば、その求人が見つかる。
pub(super) fn machine_words(row: &Listing) -> BTreeSet<String> {
    [&row.summary.occupation, &row.summary.job_kind, &row.title]
        .into_iter()
        .flatten()
        .flat_map(|text| split_machines(text).1)
        .collect()
}
/// 機械・設備の運転を職種として聞いている（「設備運転」「クレーン運転手」）。
pub(crate) fn operates_machines(word: &str) -> bool {
    machine(word).is_some() || without_machines(word) != word.nfkc().collect::<String>()
}
/// 聞かれた機械の名前と、人が乗って動かす機械か（求人に「重機ドライバー」とも書かれる）。
fn machine(word: &str) -> Option<(String, bool)> {
    const RIDDEN: [&str; 4] = ["クレーン", "重機", "建機", "建設機械"];
    let word = normalize(word);
    let head = ["運転手", "運転士", "運転", "ドライバー"]
        .iter()
        .find_map(|w| word.strip_suffix(w))?
        .trim_end_matches('の');
    let ridden = RIDDEN.iter().any(|w| head.ends_with(w));
    (!head.is_empty() && (ridden || without_machines(&word) != word))
        .then(|| (head.to_owned(), ridden))
}
/// 聞かれた機械の運転の求人か。`text` は `normalize` した文字。
fn runs(text: &str, head: &str, ridden: bool) -> bool {
    if !text.contains(head) {
        return false;
    }
    if ridden {
        // 「橋やクレーンの製造オペレーター」は、クレーンを作る仕事。
        let making = [format!("{head}の製造"), format!("{head}などの製造")];
        if making.iter().any(|w| text.contains(w)) {
            return false;
        }
        return ["運転", "ドライバー", "オペ", "操作"]
            .iter()
            .any(|w| text.contains(w));
    }
    text.contains(&format!("{head}オペ"))
        || MACHINES.find_iter(text).any(|m| m.as_str().contains(head))
}
/// 言葉の終わりにある言い方の、前の言葉・探す言葉・その言い方のまま探してよいか。
/// 「トラック運転手」は（トラック, 運転など, true）。
fn same(word: &str) -> Option<(String, &'static [&'static str], bool)> {
    let word = normalize(word);
    if operates_machines(&word) {
        // 言葉どおりに探す（`machine`）。ドライバーの言い換えはしない。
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
    if asks_works(word) {
        return format!("職種か求人名に「{word}」を含む、または職種の区分が「{word}」か「建設」");
    }
    let base = format!("職種か求人名に「{word}」を含む、または職種の区分が「{word}」");
    match machine(word) {
        Some((head, true)) => {
            return format!(
                "職種か求人名に「{head}」と、「運転」「ドライバー」「オペレーター」「操作」のどれかを含む"
            )
        }
        Some((head, false)) => {
            return format!(
                "職種か求人名に「{word}」を含む、または「{head}」の運転かオペレーターと書いてある"
            )
        }
        None => {}
    }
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
    fits(row, word, without_machines)
}
/// 機械・設備の運転なので、聞かれた職種（ドライバーなど）に含めなかった求人か。
pub(super) fn is_left_out(row: &Listing, word: &str) -> bool {
    !matches(row, word) && fits(row, word, str::to_owned)
}
/// `clean` は、同じ職種の言い方を探す前に、求人の文字から数えない言葉を除く。
fn fits(row: &Listing, word: &str, clean: fn(&str) -> String) -> bool {
    let needle = normalize(word);
    if needle.is_empty() {
        return true;
    }
    let machine = machine(word);
    let same = same(word);
    let hit = |text: &str| {
        if let Some((head, ridden)) = &machine {
            return text.contains(&needle) || runs(text, head, *ridden);
        }
        let Some((head, search, exact)) = &same else {
            return text.contains(&needle);
        };
        let rest = clean(text);
        // 「ドライバー」「運転」だけで聞かれたときは、機械の運転を除いた文字で見る。
        // 「トラック運転手」のように前の言葉があれば、そのとおり書いてある求人は外さない。
        let whole = if head.is_empty() { rest.as_str() } else { text };
        *exact && whole.contains(&needle)
            || rest.contains(head.as_str()) && search.iter().any(|w| rest.contains(w))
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
                || (asks_works(word) && kind == "建設")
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
        // 含めなかった求人は、そこに書いてある言葉で聞き直せば見つかる。
        for title in [
            "製紙工場の設備運転スタッフ",
            "機械の運転・監視",
            "下水処理場運転監視",
        ] {
            let row = job(title);
            assert!(is_left_out(&row, "ドライバー"), "{title}");
            let words = machine_words(&row);
            assert!(
                !words.is_empty() && words.iter().all(|w| matches(&row, w)),
                "{title}"
            );
        }
        // 機械の名前を付けて聞かれたら、その機械を動かす求人を探す。
        for (word, titles) in [
            ("クレーン運転手", ["天井クレーン操作", "クレーンドライバー"]),
            (
                "重機運転手",
                ["大型ダンプ・重機ドライバー", "重機オペレーター"],
            ),
            ("機械の運転", ["製紙機械の運転管理", "機械オペレーター"]),
        ] {
            for title in titles {
                assert!(matches(&job(title), word), "{word} {title}");
            }
            assert!(!matches(&job("大型トラックドライバー"), word), "{word}");
            assert!(!is_left_out(&job("設備運転"), word), "{word}");
        }
        assert!(!matches(&job("機械部品の配送ドライバー"), "機械の運転"));
        assert!(!matches(
            &job("橋やクレーンの製造オペレーター"),
            "クレーン運転手"
        ));
        // 車の運転も入る仕事と、人を運ぶ仕事は、ドライバーから外さない。
        for title in [
            "大型車輌及び車輌系建設機械運転手",
            "大型トラック・重機運転手",
            "福祉施設の運転手",
            "送迎の運転管理",
        ] {
            assert!(matches(&job(title), "ドライバー"), "{title}");
            assert!(!is_left_out(&job(title), "ドライバー"), "{title}");
        }
        assert!(is_left_out(&job("車両系建設機械運転手"), "ドライバー"));
        assert!(!is_left_out(&job("学校の調理"), "ドライバー"));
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
    /// 建設の言葉（応募が急に減った案件の画面で足した）と、機械の運転を除く読み方（質問の画面で足した）を
    /// 一緒にしても、互いの見分けを崩さない。2 つの画面は同じ決まりを使うので、建設の言葉がある仕事は
    /// 質問の画面でも建設、機械だけの運転は応募が急に減った案件の画面でもドライバーに数えない。
    #[test]
    fn construction_and_machine_rules_do_not_change_each_other() {
        // 質問の画面の読み方そのもの（建設の言葉を見ない）。
        let ask_only = |text: &str| {
            let text = &without_machines(text);
            super::super::moves::job_kind(text)
                .map(str::to_owned)
                .or_else(|| {
                    crate::handlers::job_copy_live::apply_reasons::classify(text).map(coarse)
                })
        };
        // 応募が急に減った案件の画面の読み方そのもの（機械の運転を除かない）。
        let proactive_only = |text: &str| {
            if CONSTRUCTION.iter().any(|w| text.contains(w)) {
                return Some("建設".to_owned());
            }
            super::super::moves::job_kind(text)
                .map(str::to_owned)
                .or_else(|| {
                    crate::handlers::job_copy_live::apply_reasons::classify(text).map(coarse)
                })
        };
        // 建設の言葉があれば、どちらの画面でも建設。
        for text in [
            "足場組立スタッフ",
            "施工管理",
            "土木作業員",
            "解体工",
            "型枠大工",
            "鉄筋工",
        ] {
            assert_eq!(of_text(text), proactive_only(text), "{text}");
            assert_eq!(of_text(text).as_deref(), Some("建設"), "{text}");
        }
        // 建設の言葉が無ければ、質問の画面の読み方のまま（機械の運転を除く）。
        for text in [
            "クレーン運転手",
            "設備運転",
            "車両系建設機械運転手",
            "大型車輌及び車輌系建設機械運転手",
            "大型トラック・重機運転手",
            "福祉施設の運転手",
            "ルート配送ドライバー",
            "化学製造オペレーター",
            "部品の組立",
            "工場の一般事務",
        ] {
            assert_eq!(of_text(text), ask_only(text), "{text}");
        }
        for text in ["クレーン運転手", "設備運転"] {
            assert_ne!(of_text(text).as_deref(), Some("運転"), "{text}");
        }
        // 「運転」を含まない言葉は、応募が急に減った案件の画面の読み方のまま。
        for text in [
            "部品の組立",
            "倉庫内の仕分け",
            "工場の一般事務",
            "化学製造オペレーター",
        ] {
            assert_eq!(of_text(text), proactive_only(text), "{text}");
        }
    }
    /// 「工事」と聞かれたら「建設」の区分も数える。「建設」と聞かれたときは「工事」の区分を足さない。
    #[test]
    fn works_include_construction_but_not_the_other_way() {
        let job = |title: &str| {
            let mut row = super::super::tests::job("1", &[], "280000", 1, 0);
            row.title = Some(title.into());
            row.summary.occupation = None;
            row.summary.job_kind = None;
            row
        };
        for title in ["施工管理", "土木作業員", "型枠大工", "現場監督", "内装工事"]
        {
            assert!(matches(&job(title), "工事"), "{title}");
        }
        assert!(!matches(&job("部品の組立"), "工事"));
        assert!(matches(&job("土木作業員"), "建設"));
        assert!(!matches(&job("内装工事"), "建設"));
        assert!(condition("工事").ends_with("区分が「工事」か「建設」"));
        assert!(condition("建設").ends_with("区分が「建設」"));
    }
    /// 建設の言葉と機械の運転が、1 つの求人名に両方あるとき。区分は建設で、ドライバーには数えない。
    #[test]
    fn construction_words_with_machine_driving() {
        let job = |title: &str| {
            let mut row = super::super::tests::job("1", &[], "280000", 1, 0);
            row.title = Some(title.into());
            row.summary.occupation = None;
            row.summary.job_kind = None;
            row
        };
        for title in [
            "土木の重機運転手",
            "解体現場の重機運転手",
            "鉄筋工場のクレーン運転手",
        ] {
            assert_eq!(of_text(title).as_deref(), Some("建設"), "{title}");
            let row = job(title);
            assert!(matches(&row, "工事") && matches(&row, "建設"), "{title}");
            assert!(!matches(&row, "ドライバー"), "{title}");
            assert!(is_left_out(&row, "ドライバー"), "{title}");
        }
        assert!(matches(&job("土木の重機運転手"), "重機運転手"));
        // 車の運転も書いてあれば、区分は建設でも、ドライバーと聞かれたら数える。
        let row = job("土木現場のダンプ運転手");
        assert_eq!(of(&row).as_deref(), Some("建設"));
        assert!(matches(&row, "ドライバー") && matches(&row, "工事"));
    }
    #[test]
    fn a_name_before_a_job_word_is_noticed() {
        for word in ["林土木", "東鉄筋", "林製造", "南運転"] {
            assert!(has_head(word), "{word}");
        }
        for word in [
            "土木",
            "鉄筋",
            "鉄筋工",
            "製造",
            "製造業",
            "介護",
            "介護士",
            "看護師",
            "事務員",
            "営業職",
            "警備員",
            "軽作業",
            "配送",
            "溶接工",
            "大工",
            "とび職",
            "レジ",
            "輸配送",
            "軽配送",
        ] {
            assert!(!has_head(word), "{word}");
        }
    }
}
