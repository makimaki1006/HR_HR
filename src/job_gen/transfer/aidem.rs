//! アイデム（jobギア求人管理）。画面から 1 件ずつ入れる（2026-12-24 から）。
//! まとめて取り込む CSV の形が、公式に書かれていないため。項目の内部名は、管理画面の「媒体別求人CSVダウンロード」の列の名前。
//! 雇用形態・職種・勤務地・応募の受付方法は、画面の一覧から選ぶ。ここには番号でなく、選ぶものの名前を持つ。
use super::{
    candidate, entry_file, join, number, Field, Kind::*, Made, Medium, Must, Need, Placement, Row,
    Source, Where,
};
use unicode_normalization::UnicodeNormalization;

pub(super) static MEDIUM: Medium = Medium {
    id: "aidem",
    name: "アイデム",
    notes: &[
        "アイデムの画面で 1 件ずつ入れます。確認済みにしてから「入力用の一覧を開く」を押し、上から順に画面へ写してください。",
        "雇用形態・職種・勤務地・応募の受付方法は、アイデムの画面の一覧から選びます。ここには番号でなく、選ぶものの名前を入れてください。",
        "契約と媒体は、アイデムの画面で選びます。",
        "画像は、先にアイデムの画像管理に登録してください。ここに入っているのは元の求人の画像の場所です。",
        "掲載フラグは「非掲載」で入れてください。掲載は、画面で中身を見てから人が決めてください。",
    ],
    fields,
    rules,
    cross: |_| Vec::new(),
    writes,
    guess: |_, _| None,
    // 一覧から選ぶ名前・連絡先・会社名は、同じ顧客なら前の案から引き継ぐ。
    same: |key| match key {
        "雇用形態コード" => candidate::Same::Columns(&["雇用形態"]),
        "応募種別" | "VAL12" | "VAL19" | "掲載社名" => candidate::Same::Office(&["雇用形態"]),
        "勤務地コード" => candidate::Same::Columns(&[candidate::ADDRESS]),
        _ => candidate::Same::Never,
    },
    follow: |_, _| Vec::new(),
    placement: Some(Placement {
        fields: &[],
        text: "VAL20",
        permit: true,
    }),
    covers: &[
        "案件名", "雇用形態", "最寄り駅", "通勤経路", "仕事内容", "勤務時間", "応募資格", "受動喫煙対策",
        "受動喫煙についての補足情報", "キャッチコピー", "メリット", "画像1", "画像2", "画像3", "応募方法",
        "応募後のプロセス", "問い合わせ電話番号", "採用予定人数",
    ],
    other_items: 6,
    account: false,
    files: &[("copy", "入力用の一覧を開く"), ("xlsx", "Excelを出す")],
    export: |_, values| entry_file(&MEDIUM, values),
};

const SALARY_KINDS: &[(&str, &str)] = &[("1", "時給"), ("2", "日給"), ("3", "月給"), ("4", "年収")];
const FLAG: &[(&str, &str)] = &[("1", "あり"), ("0", "なし")];
const PICK: &str = "アイデムの画面の一覧から選ぶ名前を入れてください。";
/// 元の求人の雇用形態の書き方。アイデムの一覧の名前と同じとは限らないので、画面では近いものを選ぶ。
const EMPLOYMENT: [&str; 7] = [
    "正社員",
    "契約社員",
    "パート・アルバイト",
    "アルバイト・パート",
    "アルバイト",
    "パート",
    "派遣社員",
];

/// 給与の印の (項目, 表示名, 給与の種類, 円)。
const PAY_FLAGS: [(&str, &str, &str, i64); 6] = [
    ("VAL57", "時給1000円以上", "時給", 1_000),
    ("VAL58", "時給1200円以上", "時給", 1_200),
    ("VAL59", "日給10000円以上", "日給", 10_000),
    ("VAL60", "日給12000円以上", "日給", 12_000),
    ("VAL61", "月給25万円以上", "月給", 250_000),
    ("VAL62", "月給30万円以上", "月給", 300_000),
];
/// 本文から決めない印（人が選ぶ）。
const FLAGS: [(&str, &str); 25] = [
    ("VAL63", "日払い・週払い"),
    ("VAL30", "昇給・賞与・特別手当あり"),
    ("VAL78", "交通費支給"),
    ("VAL73", "服装・髪型自由"),
    ("VAL74", "まかない・食事補助"),
    ("VAL75", "社員登用制度あり"),
    ("VAL67", "扶養控除内考慮"),
    ("VAL70", "社会保険あり"),
    ("VAL76", "オープニングスタッフ"),
    ("VAL65", "高校生OK"),
    ("VAL56", "学生・フリーター歓迎"),
    ("VAL64", "未経験者歓迎"),
    ("VAL66", "中高年の方活躍中"),
    ("VAL71", "語学力を活かす"),
    ("VAL72", "車・バイク通勤OK"),
    ("VAL68", "子育て支援"),
    ("VAL77", "社宅・寮あり"),
    ("VAL69", "大手企業・公的機関"),
    ("VAL47", "土日祝休み"),
    ("VAL51", "週1日～OK"),
    ("VAL50", "週3日以内"),
    ("VAL55", "1日4h以内OK"),
    ("VAL46", "短期ワーク"),
    ("VAL52", "深夜ワーク"),
    ("VAL49", "WワークOK"),
];

fn writes(must: Must) -> Where {
    // 専用の欄が無い条件を書く欄。1 つ目に「書かれていません」を出す。
    const TEXTS: &[&str] = &[
        "VAL53", "VAL03", "VAL05", "VAL06", "VAL35", "VAL36", "VAL37", "VAL38", "VAL39", "VAL45",
    ];
    const TIMES: &[&str] = &[
        "VAL25", "VAL04", "VAL53", "VAL03", "VAL06", "VAL33", "VAL35", "VAL36", "VAL37", "VAL38",
        "VAL39", "VAL45",
    ];
    match must {
        Must::Work => Where::Fields(&["VAL03"]),
        Must::Scope => Where::Text(TEXTS),
        Must::Employment => Where::Fields(&["雇用形態コード"]),
        Must::Contract | Must::Trial => Where::Text(TEXTS),
        Must::Place => Where::Fields(&["VAL10"]),
        Must::Hours => Where::Fields(&["VAL25"]),
        Must::Break => Where::Text(TIMES),
        Must::Overtime => Where::Text(TIMES),
        Must::Holiday => Where::Fields(&["VAL33"]),
        Must::Pay => Where::Fields(&["給与種別", "給与下限", "VAL04"]),
        Must::Insurance => Where::Text(&["VAL06", "VAL53", "VAL04", "VAL34"]),
        Must::Smoking => Where::Text(&["VAL53", "VAL03", "VAL06"]),
        Must::Company => Where::Fields(&["掲載社名"]),
    }
}
fn salary_code(kind: &str) -> Option<&'static str> {
    match kind {
        // 「年俸」は契約の額で、「年収」と同じとは言い切れないので入れない。
        "年収" => Some("4"),
        k => SALARY_KINDS.iter().find(|(_, l)| *l == k).map(|(c, _)| *c),
    }
}
fn yen(column: &'static str) -> impl Fn(&Source) -> Made {
    move |s| match number(s.get(column)) {
        Some(n) => Made::new(n.to_string()),
        None if s.get(column).is_empty() && column.ends_with("最大") => Made::default(),
        None => Made::blank(format!(
            "元の求人の「{}」から金額を読めません。",
            s.get(column)
        )),
    }
}
fn copy(column: &'static str) -> impl Fn(&Source) -> Made {
    move |s| Made::or_blank(s.get(column), "元の求人に書かれていません。")
}
/// 画面の一覧から選ぶ勤務地。住所と、求人票の都道府県・市区町村の欄が違うときは、どちらが正しいか分からないので決めない。
fn place_name(s: &Source) -> Made {
    let plain = |t: &str| -> String { t.nfkc().filter(|c| !c.is_whitespace()).collect() };
    if s.prefecture.is_empty() || s.city.is_empty() {
        return Made::blank("元の求人に勤務地の市区町村がありません。確かめて入れてください。");
    }
    let field = plain(&format!("{}{}", s.prefecture, s.city));
    let mut address = plain(&s.place());
    if !address.starts_with(&plain(&s.prefecture)) {
        address = format!("{}{address}", plain(&s.prefecture));
    }
    // 欄に町名まで書いた求人も、住所が市区町村までの求人もある。
    if !address.starts_with(&field) && !field.starts_with(&address) {
        return Made::blank(format!(
            "住所と市区町村の欄が違います。住所は「{}」、市区町村の欄は「{}{}」です。正しい勤務地を確かめて、都道府県と市区町村を入れてください。",
            s.place().trim(),
            s.prefecture,
            s.city
        ));
    }
    Made::new(format!("{}{}", s.prefecture, s.city))
}
fn fixed(reason: &'static str) -> impl Fn(&Source) -> Made {
    move |_| Made::blank(reason)
}
fn fields() -> Vec<Field> {
    let mut out = vec![
        Field::new(
            "職種・給与・勤務地",
            "VAL02",
            "職種（表示用）",
            Text,
            "案件名",
            copy("案件名"),
        ),
        Field::new(
            "職種・給与・勤務地",
            "職種コード",
            "職種（画面の一覧から選ぶ）",
            Choice,
            "案件名",
            |s| {
                match s.get("案件名") {
                "" => Made::blank(PICK),
                title => Made::check(
                    title,
                    "元の求人名を入れています。アイデムの画面の一覧から、仕事の中身に近い職種を選んでください。",
                ),
            }
            },
        ),
        Field::new(
            "職種・給与・勤務地",
            "雇用形態コード",
            "雇用形態（画面の一覧から選ぶ）",
            Choice,
            "雇用形態",
            |s| s.employment_made(|kind| EMPLOYMENT.into_iter().find(|k| *k == kind), PICK),
        ),
        Field::new(
            "職種・給与・勤務地",
            "給与種別",
            "給与の種類",
            Fact,
            "給与形態",
            |s| match salary_code(s.get("給与形態")) {
                Some(c) => Made::new(c),
                None => Made::blank(format!(
                    "元の求人の「{}」に合う種類がありません。",
                    s.get("給与形態")
                )),
            },
        )
        .options(SALARY_KINDS),
        Field::new(
            "職種・給与・勤務地",
            "給与下限",
            "給与の下限（円）",
            Fact,
            "基本給与 最小",
            yen("基本給与 最小"),
        ),
        Field::new(
            "職種・給与・勤務地",
            "給与上限",
            "給与の上限（円）",
            Fact,
            "基本給与 最大",
            yen("基本給与 最大"),
        ),
        Field::new(
            "職種・給与・勤務地",
            "VAL04",
            "給与（表示用）",
            Fact,
            "給与形態・基本給与・固定残業代・給与補足",
            |s| Made::or_blank(s.salary_text(), "元の求人に書かれていません。"),
        ),
        Field::new(
            "職種・給与・勤務地",
            "VAL10",
            "勤務地（表示用）",
            Fact,
            "求人票の勤務地",
            Source::place_made,
        ),
        Field::new(
            "職種・給与・勤務地",
            "勤務地コード",
            "勤務地（画面の一覧から選ぶ）",
            Choice,
            "求人票の勤務地",
            place_name,
        ),
        // 必須ではないので空のままにする。駅の名前は「交通アクセス」に入る。
        Field::new(
            "職種・給与・勤務地",
            "駅コード",
            "路線・駅（画面の一覧から選ぶ）",
            Choice,
            "最寄り駅",
            |_| Made::default(),
        )
        .need(Need::No),
        Field::new(
            "職種・給与・勤務地",
            "VAL13",
            "交通アクセス",
            Fact,
            "最寄り駅・通勤経路",
            |s| Made::new(s.access()),
        ),
        Field::new(
            "仕事の内容と条件",
            "VAL03",
            "仕事内容",
            Text,
            "仕事内容",
            |s| Made::or_blank(s.own("仕事内容"), "元の求人に書かれていません。"),
        ),
        Field::new(
            "仕事の内容と条件",
            "VAL25",
            "勤務時間・曜日",
            Fact,
            "勤務時間",
            copy("勤務時間"),
        ),
        Field::new(
            "仕事の内容と条件",
            "VAL05",
            "資格・経験",
            Fact,
            "応募資格",
            copy("応募資格"),
        ),
        Field::new(
            "仕事の内容と条件",
            "VAL33",
            "休日・休暇",
            Fact,
            "見出しが休日・休暇の補足",
            |s| {
                Made::or_blank(
                    s.holidays(),
                    "元の求人に、休日の見出しの付いた項目がありません。",
                )
            },
        ),
        Field::new(
            "仕事の内容と条件",
            "VAL06",
            "待遇",
            Fact,
            "見出しが福利厚生・待遇の補足",
            |s| {
                Made::or_blank(
                    s.welfare(),
                    "元の求人に、福利厚生・待遇の見出しの付いた項目がありません。",
                )
            },
        ),
        Field::new(
            "仕事の内容と条件",
            "VAL53",
            "備考",
            Fact,
            "試用・研修の条件、受動喫煙対策、採用予定人数",
            |s| {
                let line = |label: &str, v: String| {
                    if v.is_empty() {
                        v
                    } else {
                        format!("{label}：{v}")
                    }
                };
                Made::new(join(
                    &[
                        line("試用・研修", s.trial_or_none()),
                        line("受動喫煙対策", s.smoking_text()),
                        line("募集人数", s.people()),
                    ],
                    "\n",
                ))
            },
        ),
        Field::new(
            "見出しとアピール",
            "求人タイトル",
            "キャッチコピー",
            Text,
            "案件名・キャッチコピー",
            |s| {
                // アイデムのキャッチコピーは、先頭に【職種名】を書く決まり。
                let (title, catch) = (s.get("案件名"), s.get("キャッチコピー"));
                if catch.is_empty()
                    || title.is_empty()
                    || catch.starts_with(&format!("【{title}】"))
                {
                    Made::or_blank(catch, "元の求人に書かれていません。")
                } else {
                    Made::new(format!("【{title}】{catch}"))
                }
            },
        ),
        Field::new(
            "見出しとアピール",
            "VAL34",
            "サブコピー",
            Fact,
            "メリット",
            copy("メリット"),
        )
        .max(1_000),
    ];
    for (i, (key, label)) in [
        ("VAL35", "アピールポイント1"),
        ("VAL36", "アピールポイント2"),
        ("VAL37", "アピールポイント3"),
        ("VAL38", "アピールポイント4"),
        ("VAL39", "アピールポイント5"),
        ("VAL45", "アピールポイント6"),
    ]
    .into_iter()
    .enumerate()
    {
        out.push(
            Field::new(
                "見出しとアピール",
                key,
                label,
                // 見出しを問わない補足で、契約の期間などの条件も入るため、AI には渡さない。
                Fact,
                "そのほかの補足（見出しと内容）",
                move |s| {
                    let items = s.other_items();
                    let text = items
                        .get(i)
                        .map(|(t, v)| join(&[t.clone(), v.clone()], "\n"));
                    match text {
                        // 6 つに入り切らない分は「写していない元の項目」に出る。
                        Some(t) => Made::new(t),
                        None => Made::default(),
                    }
                },
            )
            .max(500),
        );
    }
    for (i, key) in ["IMG01_HTTPS_URL", "IMG02_HTTPS_URL", "IMG03_HTTPS_URL"]
        .into_iter()
        .enumerate()
    {
        let (label, column) = [("画像1", "画像1"), ("画像2", "画像2"), ("画像3", "画像3")][i];
        out.push(Field::new("画像", key, label, Fact, column, move |s| {
            Made::new(s.get(column))
        }));
    }
    out.push(
        Field::new(
            "画像",
            "IMG01_COMMENT",
            "画像1のコメント",
            Choice,
            "",
            fixed("元の求人に項目がありません。画像1の説明を入れてください。"),
        )
        .max(200),
    );
    for (key, label, kind, line) in PAY_FLAGS {
        out.push(
            Field::new(
                "条件の印",
                key,
                label,
                Fact,
                "基本給与 最小",
                move |s| {
                    let hit = s.get("給与形態") == kind
                        && number(s.get("基本給与 最小")).is_some_and(|n| n >= line);
                    // 額に条件が付く求人では、下限の額だけで「○円以上」と言い切らない。
                    // 固定残業代や手当を含む額も、基本の給与で届くとは限らない。
                    let conditional = s.get("給与補足").lines().any(lower_pay)
                        || !s.overtime_text("").is_empty()
                        || s.get("給与補足").lines().any(|l| {
                            ["含", "込"].iter().any(|w| l.contains(w))
                                && ["残業", "時間外", "手当"].iter().any(|w| l.contains(w))
                        })
                        || (1..=3).any(|n| !s.get(&format!("条件付き給与{n} 条件")).is_empty())
                        || !s.get("試用・研修期の基本給与 最小").is_empty();
                    if hit && conditional {
                        Made::blank("元の求人の給与に条件があります。給与（表示用）を読んで選んでください。")
                    } else {
                        Made::new(if hit { "1" } else { "" })
                    }
                },
            )
            .options(FLAG)
            .need(Need::No),
        );
    }
    for (key, label) in FLAGS {
        out.push(
            Field::new("条件の印", key, label, Choice, "", |_| Made::default())
                .options(FLAG)
                .need(Need::No),
        );
    }
    out.extend([
        Field::new(
            "応募と会社",
            "VAL20",
            "応募方法詳細",
            Fact,
            "応募方法・応募後のプロセス・職業紹介の案内（許可番号は HR_HR の設定）",
            |s| {
                Made::or_blank(
                    join(
                        &[
                            s.own("応募方法"),
                            s.own("応募後のプロセス"),
                            s.placement_text_with_permit(),
                        ],
                        "\n",
                    ),
                    "元の求人に、応募方法の説明がありません。",
                )
            },
        ),
        Field::new(
            "応募と会社",
            "応募種別",
            "応募の受付方法（画面の一覧から選ぶ）",
            Choice,
            "",
            fixed("電話・応募フォーム・履歴書の郵送のどれで受けるかを確かめて、名前で入れてください。"),
        ),
        Field::new(
            "応募と会社",
            "応募受付先ID",
            "応募受付先",
            Choice,
            "",
            |_| Made::default(),
        )
        .need(Need::No),
        Field::new(
            "応募と会社",
            "応募フォームキーワード",
            "応募フォーム",
            Choice,
            "",
            |_| Made::default(),
        )
        .need(Need::No),
        Field::new(
            "応募と会社",
            "VAL17",
            "連絡先の電話番号",
            Fact,
            "問い合わせ電話番号",
            |s| Made::new(s.get("問い合わせ電話番号")),
        ),
        Field::new(
            "応募と会社",
            "VAL12",
            "連絡先の住所",
            Choice,
            "",
            fixed("元の求人に項目がありません。"),
        ),
        Field::new(
            "応募と会社",
            "VAL19",
            "担当者",
            Choice,
            "",
            fixed("元の求人に項目がありません。"),
        ),
        Field::new(
            "応募と会社",
            "掲載社名",
            "掲載する会社名",
            Fact,
            "会社概要の「会社名：」",
            company,
        ),
        Field::new(
            "応募と会社",
            "VAL01",
            "会社の正式な名前",
            Fact,
            "会社概要の「会社名：」",
            company,
        ),
        Field::new(
            "契約と管理",
            "契約ID",
            "契約ID",
            Choice,
            "",
            |_| Made::default(),
        )
        .need(Need::No),
        Field::new(
            "契約と管理",
            "媒体コード",
            "媒体コード",
            Choice,
            "",
            |_| Made::default(),
        )
        .need(Need::No),
        Field::new(
            "契約と管理",
            "顧客ID",
            "お客様ID",
            Choice,
            "",
            |_| Made::default(),
        )
        .need(Need::No),
        // 0 は非掲載、1 は掲載。入れただけで公開されないよう、非掲載にする。
        Field::new(
            "契約と管理",
            "掲載フラグ",
            "掲載フラグ",
            Choice,
            "決まった値（非掲載）",
            |_| Made::new("0"),
        )
        .options(&[("0", "非掲載"), ("1", "掲載")]),
        Field::new(
            "契約と管理",
            "掲載開始日",
            "掲載開始日",
            Choice,
            "",
            fixed("掲載の期間を決めて入れてください（例：2026/01/15）。"),
        ),
        Field::new(
            "契約と管理",
            "掲載終了日",
            "掲載終了日",
            Choice,
            "",
            fixed("掲載の期間を決めて入れてください（例：2026/01/15）。"),
        ),
    ]);
    for f in &mut out {
        if REQUIRED.contains(&f.key) {
            f.need = Need::Yes;
        }
    }
    out
}
/// アイデムの登録の画面で必須の項目（2026-12-23 確認）。空のままでは確認済みにできない。
const REQUIRED: &[&str] = &[
    "掲載開始日",
    "掲載終了日",
    "掲載フラグ",
    "雇用形態コード",
    "職種コード",
    "給与種別",
    "給与下限",
    "勤務地コード",
    "VAL02",
    "VAL04",
    "VAL10",
    "VAL25",
    "VAL03",
    "求人タイトル",
    "VAL34",
    "IMG01_HTTPS_URL",
    "IMG01_COMMENT",
    "応募種別",
    "VAL20",
    "VAL12",
    "VAL19",
];
fn company(s: &Source) -> Made {
    s.company()
        .unwrap_or_else(|| Made::blank("元の求人に会社の名前がありません。"))
}
/// 給与補足の行が、下限の額より低くなる場合や、ほかの給与を含む額だと言っているか。
fn lower_pay(line: &str) -> bool {
    [
        "試用",
        "研修",
        "見習",
        "未経験",
        "無資格",
        "含",
        "込み",
        "込む",
        "歩合",
        "場合",
        "以外",
        "変動",
        "日割",
        "期間中",
        "減額",
        "異な",
        "欠勤",
    ]
    .iter()
    .any(|w| line.contains(w))
}
/// アイデムの書き出し（cp932）に無い字。画面に入れても、書き出しや表示で化けることがある。
fn unmappable(value: &str) -> String {
    let mut out = String::new();
    // 波線・ダッシュ・円記号などは、字の幅の違う同じ記号が cp932 にある。
    let same = |c: &char| "\u{301c}\u{2014}\u{2016}\u{a0}\u{a5}".contains(*c);
    for c in value.chars().filter(|c| !same(c)) {
        let mut buf = [0u8; 4];
        if encoding_rs::SHIFT_JIS.encode(c.encode_utf8(&mut buf)).2 && !out.contains(c) {
            out.push(c);
        }
    }
    out
}
fn rules(f: &Field, value: &str, _: &Source) -> Vec<String> {
    let mut out = Vec::new();
    let bad = unmappable(value);
    if !bad.is_empty() {
        out.push(format!("アイデムで使えないことがある文字：{bad}"));
    }
    if ["給与下限", "給与上限"].contains(&f.key) && !value.bytes().all(|b| b.is_ascii_digit())
    {
        out.push("半角の数字だけで入れてください。".into());
    }
    // 番号で入れる決まりだったときの案を、そのまま進ませない。
    if ["勤務地コード", "職種コード", "雇用形態コード", "応募種別"].contains(&f.key)
        && value.chars().all(|c| c.is_numeric())
    {
        out.push("番号ではなく、アイデムの画面の一覧から選ぶ名前で入れてください。".into());
    }
    // 入れただけで公開されないよう、「非掲載」のほかは進ませない。
    if f.key == "掲載フラグ" && value != "0" {
        out.push(
            "「非掲載」にしてください。掲載は、アイデムの画面で中身を見てから人が決めます。".into(),
        );
    }
    if f.key == "求人タイトル" && !value.starts_with('【') {
        out.push("キャッチコピーの先頭に【職種名】を入れてください。".into());
    }
    if f.key == "VAL10"
        && !["都", "道", "府", "県"]
            .iter()
            .any(|w| value.chars().take(4).collect::<String>().contains(w))
    {
        out.push("勤務地は都道府県から書いてください。".into());
    }
    if f.key == "VAL25" && ["午前", "午後"].iter().any(|w| value.contains(w)) {
        out.push("時刻は 24 時間の書き方にしてください。".into());
    }
    if f.key == "駅コード"
        && value
            .split([',', '、', '\n'])
            .filter(|v| !v.trim().is_empty())
            .count()
            > 3
    {
        out.push("駅は 3 つまでです。".into());
    }
    if ["掲載開始日", "掲載終了日"].contains(&f.key)
        && chrono::NaiveDate::parse_from_str(value, "%Y/%m/%d").is_err()
    {
        out.push("2026/01/15 の形で入れてください。".into());
    }
    out
}
