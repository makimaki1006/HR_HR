//! アイデム（jobギア求人管理）。列は「媒体別求人CSVダウンロード」の 148 列（2026-11-20 の書き出し）。
//! アップロードが同じ形かは公開資料で確かめられていない。コード表も公開されていないので空欄にする。
use super::{
    join, limited, number, Field, File, Kind::*, Made, Medium, Must, Need, Row, Source, Where,
};

const COLUMNS: &str = include_str!("aidem_columns.tsv");

pub(super) static MEDIUM: Medium = Medium {
    id: "aidem",
    name: "アイデム",
    notes: &[
        "CSV は、確認済みにしてから出せます。",
        "CSV はアイデムの管理画面から書き出したものと同じ 148 列です。このまま取り込めるかは、まだ確かめていません。",
        "取り込み用の CSV は、表計算ソフトで開いて保存し直さないでください（頭の 0 が落ちる・文が式になることがあります）。",
        "雇用形態・職種・勤務地などの番号の一覧は公開されていないため、空欄にしています。",
    ],
    fields,
    rules,
    cross: |_| Vec::new(),
    writes,
    covers: &[
        "案件名", "雇用形態", "最寄り駅", "通勤経路", "仕事内容", "勤務時間", "応募資格", "受動喫煙対策",
        "受動喫煙についての補足情報", "キャッチコピー", "メリット", "画像1", "画像2", "画像3", "応募方法",
        "応募後のプロセス", "問い合わせ電話番号",
    ],
    other_items: 6,
    account: false,
    files: &[("csv", "CSVを出す")],
    export,
};

const SALARY_KINDS: &[(&str, &str)] = &[("1", "時給"), ("2", "日給"), ("3", "月給"), ("4", "年収")];
const FLAG: &[(&str, &str)] = &[("1", "あり"), ("0", "なし")];
const CODE: &str = "番号の一覧が公開されていません。アイデムの画面で確かめて入れてください。";
const CONTRACT: &str = "契約ごとの値です。アイデムの画面で確かめて入れてください。";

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
    match must {
        Must::Work => Where::Fields(&["VAL03"]),
        Must::Scope => Where::Text(&["VAL03", "VAL53"]),
        Must::Employment => Where::Fields(&["雇用形態コード"]),
        Must::Contract => Where::Text(&[
            "VAL53", "VAL03", "VAL05", "VAL06", "VAL35", "VAL36", "VAL37", "VAL38", "VAL39",
            "VAL45",
        ]),
        Must::Trial => Where::Text(&["VAL53", "VAL03", "VAL05", "VAL06"]),
        Must::Place => Where::Fields(&["VAL10"]),
        Must::Hours => Where::Fields(&["VAL25"]),
        Must::Break => Where::Text(&["VAL25", "VAL53", "VAL03"]),
        Must::Overtime => Where::Text(&["VAL25", "VAL04", "VAL53", "VAL03", "VAL06"]),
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
            |s| Made::blank(format!("元の求人は「{}」です。{CODE}", s.get("雇用形態"))),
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
            "",
            fixed(CODE),
        ),
        Field::new(
            "職種・給与・勤務地",
            "駅コード",
            "路線・駅の番号",
            Choice,
            "最寄り駅",
            |s| {
                if s.get("最寄り駅").is_empty() {
                    Made::default()
                } else {
                    Made::blank(CODE)
                }
            },
        ),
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
            copy("仕事内容"),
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
            "試用・研修の条件、受動喫煙対策",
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
            "キャッチコピー",
            copy("キャッチコピー"),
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
            if s.get(column).is_empty() {
                Made::default()
            } else {
                Made::check(s.get(column), "画像の登録の仕方は確かめられていません。")
            }
        }));
    }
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
                    let conditional = limited(s.get("給与補足"))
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
            "応募方法・応募後のプロセス",
            |s| {
                Made::new(join(
                    &[s.get("応募方法").into(), s.get("応募後のプロセス").into()],
                    "\n",
                ))
            },
        ),
        Field::new(
            "応募と会社",
            "応募種別",
            "応募受付方法の種類",
            Choice,
            "",
            fixed(CONTRACT),
        ),
        Field::new(
            "応募と会社",
            "応募受付先ID",
            "応募受付先",
            Choice,
            "",
            fixed(CONTRACT),
        ),
        Field::new(
            "応募と会社",
            "応募フォームキーワード",
            "応募フォーム",
            Choice,
            "",
            fixed(CONTRACT),
        ),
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
            Choice,
            "",
            fixed("元の求人に項目がありません。"),
        ),
        Field::new(
            "応募と会社",
            "VAL01",
            "会社の正式な名前",
            Choice,
            "",
            fixed("元の求人に項目がありません。"),
        ),
        Field::new(
            "契約と管理",
            "契約ID",
            "契約ID",
            Choice,
            "",
            fixed(CONTRACT),
        ),
        Field::new(
            "契約と管理",
            "媒体コード",
            "媒体コード",
            Choice,
            "",
            fixed(CONTRACT),
        ),
        Field::new(
            "契約と管理",
            "顧客ID",
            "お客様ID",
            Choice,
            "",
            fixed(CONTRACT),
        ),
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
    out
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
