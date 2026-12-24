//! ジモティー。一括登録の公式の案内は見つかっていないので、投稿画面に貼る形で出す。
//! 項目は第三者の記事、使えない書き方は公式のガイド（https://jmty.jp/about/guide）による。
use super::{
    candidate, join, xlsx, Field, File, Kind::*, Made, Medium, Must, Need, Placement, Row, Source,
    Where, CELL_MAX,
};
use std::sync::LazyLock;

pub(super) static MEDIUM: Medium = Medium {
    id: "jmty",
    name: "ジモティー",
    notes: &[
        "ジモティーの「内容」は 1 つの欄です。「内容（仕事の紹介）」のあとに「内容（条件）」を続けて貼ってください。",
        "コピーとファイルは、確認済みにしてから使えます。",
        "まとめて登録するファイルの案内が見つからないため、項目ごとにコピーして投稿画面に貼ってください。",
        "同じ内容をいくつも投稿することは、ジモティーの決まりで禁止されています。",
        "文字数の上限と必須の項目は、まだ確かめていません。",
    ],
    fields,
    rules,
    cross: |_| Vec::new(),
    writes,
    guess: |_, _| None,
    // 番号・連絡先・会社名は、同じ顧客なら前の案から引き継ぐ。
    same: |key| match key {
        "company" => candidate::Same::Columns(&[]),
        _ => candidate::Same::Never,
    },
    follow: |_, _| Vec::new(),
    placement: Some(Placement {
        fields: &[],
        text: "conditions",
        permit: true,
    }),
    covers: &[
        "雇用形態", "案件名", "キャッチコピー", "仕事内容", "メリット", "勤務時間", "応募資格", "受動喫煙対策",
        "受動喫煙についての補足情報", "最寄り駅", "通勤経路", "応募方法", "応募後のプロセス", "問い合わせ電話番号", "採用予定人数",
        "画像1", "画像2", "画像3",
    ],
    other_items: 8,
    account: false,
    files: &[("xlsx", "Excelを出す")],
    export,
};

fn part(label: &str, value: String) -> String {
    if value.is_empty() {
        value
    } else {
        format!("【{label}】\n{value}")
    }
}
fn writes(must: Must) -> Where {
    // 専用の欄が無いものは、「内容」に貼る 2 つの文のどちらかに書く。
    const BODY: &[&str] = &["conditions", "body"];
    match must {
        Must::Work => Where::Fields(&["body"]),
        Must::Employment => Where::Fields(&["category"]),
        Must::Place => Where::Fields(&["place"]),
        Must::Pay => Where::Fields(&["salary"]),
        Must::Company => Where::Fields(&["company"]),
        Must::Overtime => Where::Text(&["conditions", "body", "salary"]),
        Must::Scope
        | Must::Contract
        | Must::Trial
        | Must::Hours
        | Must::Break
        | Must::Holiday
        | Must::Insurance
        | Must::Smoking => Where::Text(BODY),
    }
}
fn fields() -> Vec<Field> {
    let copy = |column: &'static str| {
        move |s: &Source| Made::or_blank(s.get(column), "元の求人に書かれていません。")
    };
    let mut out = vec![
        Field::new(
            "投稿の内容",
            "category",
            "カテゴリー",
            Fact,
            "雇用形態",
            |s| {
                s.employment_made(
                    |kind| match kind {
                        "正社員" => Some("正社員"),
                        "アルバイト" | "パート" | "アルバイト・パート" | "パート・アルバイト" => {
                            Some("アルバイト")
                        }
                        _ => None,
                    },
                    "どちらに載せるか決めてください。",
                )
            },
        )
        .options(&[("正社員", "正社員"), ("アルバイト", "アルバイト")]),
        Field::new(
            "投稿の内容",
            "area",
            "地域",
            Fact,
            "求人票の都道府県・市区町村",
            |s| {
                Made::or_blank(
                    format!("{}{}", s.prefecture, s.city),
                    "元の求人に勤務地がありません。",
                )
            },
        ),
        Field::new(
            "投稿の内容",
            "title",
            "タイトル",
            Text,
            "案件名",
            copy("案件名"),
        ),
        Field::new(
            "投稿の内容",
            "body",
            "内容（仕事の紹介）",
            Text,
            "キャッチコピー・仕事内容",
            |s| {
                Made::or_blank(
                    join(
                        &[
                            s.get("キャッチコピー").into(),
                            part("仕事内容", s.own("仕事内容")),
                        ],
                        "\n\n",
                    ),
                    "元の求人に書かれていません。",
                )
            },
        ),
        // 条件は AI に渡さないので、仕事の紹介と分ける。
        Field::new(
            "投稿の内容",
            "conditions",
            "内容（条件）",
            Fact,
            "勤務時間・休日・応募資格・待遇・試用・受動喫煙・補足・職業紹介の案内など（許可番号は HR_HR の設定）",
            |s| {
                let mut parts = vec![
                    part("勤務時間", s.get("勤務時間").into()),
                    part("休日・休暇", s.holidays()),
                    part("応募資格", s.get("応募資格").into()),
                    part("待遇", s.welfare()),
                    part("メリット", s.get("メリット").into()),
                    part("試用・研修", s.trial_or_none()),
                    part("受動喫煙対策", s.smoking_text()),
                    part("交通アクセス", s.access()),
                ];
                parts.extend(s.other_items().into_iter().map(|(title, text)| {
                    part(if title.is_empty() { "補足" } else { &title }, text)
                }));
                parts.push(part("募集人数", s.people()));
                parts.push(part("応募方法", s.own("応募方法")));
                parts.push(part("応募後の流れ", s.own("応募後のプロセス")));
                parts.push(part("職業紹介", s.placement_text_with_permit()));
                Made::or_blank(join(&parts, "\n\n"), "元の求人に書かれていません。")
            },
        ),
        Field::new(
            "投稿の内容",
            "company",
            "会社名",
            Fact,
            "会社概要の「会社名：」",
            |s| {
                s.company()
                    .unwrap_or_else(|| Made::blank("元の求人に会社の名前がありません。"))
            },
        ),
        Field::new(
            "投稿の内容",
            "salary",
            "給与",
            Fact,
            "給与形態・基本給与・固定残業代・給与補足",
            |s| Made::or_blank(s.salary_text(), "元の求人に書かれていません。"),
        ),
        Field::new(
            "投稿の内容",
            "place",
            "勤務地",
            Fact,
            "求人票の勤務地",
            Source::place_made,
        ),
        Field::new(
            "投稿の内容",
            "phone",
            "電話番号",
            Fact,
            "問い合わせ電話番号",
            |s| Made::new(s.get("問い合わせ電話番号")),
        ),
    ];
    for column in ["画像1", "画像2", "画像3"] {
        out.push(
            Field::new("画像", column, column, Fact, column, move |s| {
                Made::new(s.get(column))
            })
            .need(Need::No),
        );
    }
    out
}
fn rules(f: &Field, value: &str, _: &Source) -> Vec<String> {
    static URL: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"https?://|www\.").expect("regex"));
    static CONTACT: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"0\d{1,4}[-(（]?\d{1,4}[-)）]\d{3,4}|0\d{9,10}|[\w.+-]+@[\w-]+\.[\w.]+",
            r"|[(（]0\d{1,4}[)）] ?\d{1,4}[-ー－]\d{3,4}"
        ))
        .expect("regex")
    });
    let mut out = Vec::new();
    if value.encode_utf16().count() > CELL_MAX {
        out.push("Excel の 1 つの欄に入る 32,767 字を超えています。".into());
    }
    if ["title", "body", "conditions"].contains(&f.key) {
        if URL.is_match(value) {
            out.push("リンクが入っています。ジモティーの決まりを確かめてください。".into());
        }
        if CONTACT.is_match(value) || !super::contact_lines(value).is_empty() {
            out.push("電話番号かメールアドレスが入っています。本文に連絡先を書くことは制限されています。".into());
        }
    }
    out
}
fn export(_: &str, values: &Row) -> anyhow::Result<File> {
    let fields = fields();
    let mut rows = vec![vec!["項目", "内容"]];
    rows.extend(
        fields
            .iter()
            .map(|f| vec![f.label, values.get(f.key).map(String::as_str).unwrap_or("")]),
    );
    Ok(File {
        name: "jmty.xlsx".into(),
        mime: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        bytes: xlsx(&rows)?,
    })
}
