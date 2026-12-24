//! アイデム（jobギア求人管理）。列は「媒体別求人CSVダウンロード」の 148 列（2026-11-20 の書き出し）。
//! アップロードが同じ形かは公開資料で確かめられていない。コード表も公開されていないので空欄にする。
use super::{
    candidate, join, number, Field, File, Kind::*, Made, Medium, Must, Need, Placement, Row,
    Source, Where,
};
use unicode_normalization::UnicodeNormalization;

const COLUMNS: &str = include_str!("aidem_columns.tsv");
/// 書き出しで、勤務地の住所と合っていた番号（番号・都道府県・市区町村）。全国の市区町村コードと同じ 5 桁。
const CITIES: &str = include_str!("aidem_cities.tsv");

pub(super) static MEDIUM: Medium = Medium {
    id: "aidem",
    name: "アイデム",
    notes: &[
        "CSV は、確認済みにしてから出せます。",
        "CSV はアイデムの管理画面から書き出したものと同じ 148 列です。このまま取り込めるかは、まだ確かめていません。",
        "取り込み用の CSV は、表計算ソフトで開いて保存し直さないでください（頭の 0 が落ちる・文が式になることがあります）。",
        "雇用形態・職種・応募受付などの番号の一覧は公開されていないため、空欄にしています。勤務地の番号は、書き出しで使われていた市区町村だけ候補を入れます。",
        "契約と媒体は、アップロードするときにアイデムの画面で選びます。契約ID・媒体コード・お客様ID は空のまま出します。",
        "画像は、先にアイデムの画像管理に登録してください。ここに入っているのは元の求人の画像の場所です。",
        "掲載フラグは「非掲載」で出します。掲載はアイデムの画面で人が決めてください。",
    ],
    fields,
    rules,
    cross: |_| Vec::new(),
    writes,
    guess: |_, _| None,
    // 番号・連絡先・会社名は、同じ顧客なら前の案から引き継ぐ。
    same: |key| match key {
        "雇用形態コード" => candidate::Same::Columns(&["雇用形態"]),
        "応募種別" | "VAL12" | "VAL19" | "掲載社名" => candidate::Same::Office(&["雇用形態"]),
        "職種コード" => candidate::Same::Columns(&["案件名"]),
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
    files: &[("csv", "CSVを出す")],
    export,
};

const SALARY_KINDS: &[(&str, &str)] = &[("1", "時給"), ("2", "日給"), ("3", "月給"), ("4", "年収")];
const FLAG: &[(&str, &str)] = &[("1", "あり"), ("0", "なし")];
const CODE: &str = "番号の一覧が公開されていません。アイデムの画面で確かめて入れてください。";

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
/// 勤務地の番号の候補。案に載せる勤務地の住所から、書き出しで使われていた市区町村だけを引き、人が確かめる。
/// 住所と、求人票の都道府県・市区町村の欄が違うときは、どちらが正しいか分からないので決めない。
fn place_code(s: &Source) -> Made {
    let plain = |t: &str| -> String { t.nfkc().filter(|c| !c.is_whitespace()).collect() };
    let field = plain(&format!("{}{}", s.prefecture, s.city));
    let mut address = plain(&s.place());
    if !address.starts_with(&plain(&s.prefecture)) {
        address = format!("{}{address}", plain(&s.prefecture));
    }
    // 欄に町名まで書いた求人も、住所が市区町村までの求人もある。
    if !address.starts_with(&field) && !field.starts_with(&address) {
        return Made::blank(format!(
            "住所と市区町村の欄が違います。住所は「{}」、市区町村の欄は「{}{}」です。正しい勤務地を確かめて、番号を入れてください。",
            s.place().trim(),
            s.prefecture,
            s.city
        ));
    }
    let found = CITIES
        .lines()
        .filter_map(|l| {
            let mut c = l.split('\t');
            Some((c.next()?, c.next()?, c.next()?))
        })
        .filter(|(_, pref, city)| {
            address
                .strip_prefix(pref)
                .is_some_and(|rest| rest.starts_with(city))
        })
        .max_by_key(|(_, _, city)| city.len());
    match found {
        Some((code, pref, city)) => Made::check(
            code,
            format!("「{pref}{city}」の番号の候補です。アイデムの画面で、勤務地と合っているか確かめてください。"),
        ),
        None => Made::blank(format!(
            "「{}{}」の番号は、手元の一覧にありません。アイデムの画面で確かめて入れてください。",
            s.prefecture, s.city
        )),
    }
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
            "職種の番号",
            Choice,
            "",
            fixed(CODE),
        ),
        Field::new(
            "職種・給与・勤務地",
            "雇用形態コード",
            "雇用形態の番号",
            Choice,
            "雇用形態",
            |s| s.employment_made(|_| None, CODE),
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
            "勤務地の番号",
            Choice,
            "求人票の勤務地",
            place_code,
        ),
        // 必須ではないので、番号が分からなければ空のままにする。駅の名前は「交通アクセス」に入る。
        Field::new(
            "職種・給与・勤務地",
            "駅コード",
            "路線・駅の番号",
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
            "応募受付方法の種類",
            Choice,
            "",
            fixed("電話・応募フォーム・履歴書の郵送のどれで受けるかを、アイデムの画面で確かめて番号を入れてください。"),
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
        // 0 は非掲載、1 は掲載。取り込んだだけで公開されないよう、非掲載で出す。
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
/// 書き出しの文字コード（cp932）に入る字へそろえる。見た目が同じ記号だけを置き換える。
fn cp932_text(value: &str) -> String {
    value
        .chars()
        .map(|c| match c {
            '\u{301c}' => '\u{ff5e}',
            '\u{2014}' => '\u{2015}',
            '\u{2016}' => '\u{2225}',
            '\u{a0}' => ' ',
            // cp932 には半角の円記号が無く、そのままだと「\」になる。
            '\u{a5}' => '\u{ffe5}',
            c => c,
        })
        .collect()
}
/// 書き出しに入らない字。
fn unmappable(value: &str) -> String {
    let mut out = String::new();
    for c in cp932_text(value).chars() {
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
        out.push(format!("アイデムの CSV に入らない文字：{bad}"));
    }
    if ["給与下限", "給与上限"].contains(&f.key) && !value.bytes().all(|b| b.is_ascii_digit())
    {
        out.push("半角の数字だけで入れてください。".into());
    }
    if f.key == "勤務地コード" && !(value.len() == 5 && value.bytes().all(|b| b.is_ascii_digit()))
    {
        out.push("勤務地の番号は、半角の数字 5 桁で入れてください（例：01101）。".into());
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
pub(super) fn columns() -> Vec<(&'static str, &'static str)> {
    COLUMNS.lines().filter_map(|l| l.split_once('\t')).collect()
}
fn export(_: &str, values: &Row) -> anyhow::Result<File> {
    let columns = columns();
    let mut w = csv::WriterBuilder::new()
        .terminator(csv::Terminator::CRLF)
        .from_writer(Vec::new());
    w.write_record(columns.iter().map(|(label, _)| *label))?;
    w.write_record(columns.iter().map(|(_, key)| *key))?;
    w.write_record(
        columns
            .iter()
            .map(|(_, key)| cp932_text(values.get(*key).map(String::as_str).unwrap_or(""))),
    )?;
    let text = String::from_utf8(w.into_inner()?)?;
    let (bytes, _, bad) = encoding_rs::SHIFT_JIS.encode(&text);
    anyhow::ensure!(!bad, "CSV に入らない文字がある");
    Ok(File {
        name: "aidem.csv".into(),
        mime: "text/csv; charset=Shift_JIS",
        bytes: bytes.into_owned(),
    })
}
