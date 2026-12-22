//! ジモティー。一括登録の公式の案内は見つかっていないので、投稿画面に貼る形で出す。
//! 項目は第三者の記事、使えない書き方は公式のガイド（https://jmty.jp/about/guide）による。
use super::{join, Field, File, Kind::*, Made, Medium, Need, Row, Source};
use std::sync::LazyLock;

pub(super) static MEDIUM: Medium = Medium {
    id: "jmty",
    name: "ジモティー",
    notes: &[
        "まとめて登録するファイルの案内が見つからないため、項目ごとにコピーして投稿画面に貼ってください。",
        "同じ内容をいくつも投稿することは、ジモティーの決まりで禁止されています。",
        "文字数の上限と必須の項目は、まだ確かめていません。",
    ],
    fields,
    rules,
    cross: |_| Vec::new(),
    account: false,
    files: &[("csv", "確認用のCSVを出す")],
    export,
};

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
            |s| match s.get("雇用形態") {
                "正社員" => Made::new("正社員"),
                "アルバイト" | "パート" | "アルバイト・パート" => {
                    Made::new("アルバイト")
                }
                other => Made::blank(format!(
                    "元の求人は「{other}」です。どちらに載せるか決めてください。"
                )),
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
            "内容",
            Text,
            "仕事内容・勤務時間・休日・応募資格・待遇など",
            |s| {
                let part = |label: &str, v: String| {
                    if v.is_empty() {
                        v
                    } else {
                        format!("【{label}】\n{v}")
                    }
                };
                Made::or_blank(
                    join(
                        &[
                            s.get("キャッチコピー").into(),
                            part("仕事内容", s.get("仕事内容").into()),
                            part("勤務時間", s.get("勤務時間").into()),
                            part("休日・休暇", s.holidays()),
                            part("応募資格", s.get("応募資格").into()),
                            part("待遇", s.welfare()),
                            part("試用・研修", s.get("試用・研修の詳細情報").into()),
                            part(
                                "受動喫煙対策",
                                join(
                                    &[
                                        s.get("受動喫煙対策").into(),
                                        s.get("受動喫煙についての補足情報").into(),
                                    ],
                                    "　",
                                ),
                            ),
                        ],
                        "\n\n",
                    ),
                    "元の求人に書かれていません。",
                )
            },
        ),
        Field::new(
            "投稿の内容",
            "company",
            "会社名",
            Choice,
            "",
            |_| Made::blank("元の求人に項目がありません。"),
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
            |s| {
                if s.address.is_empty() {
                    Made::check(
                        s.place(),
                        "番地までの住所がありません。勤務地を確かめてください。",
                    )
                } else {
                    Made::new(s.place())
                }
            },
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
        regex::Regex::new(r"0\d{1,4}[-(（]?\d{1,4}[-)）]\d{3,4}|0\d{9,10}|[\w.+-]+@[\w-]+\.[\w.]+")
            .expect("regex")
    });
    let mut out = Vec::new();
    if ["title", "body"].contains(&f.key) {
        if URL.is_match(value) {
            out.push("リンクが入っています。ジモティーの決まりを確かめてください。".into());
        }
        if CONTACT.is_match(value) {
            out.push("電話番号かメールアドレスが入っています。本文に連絡先を書くことは制限されています。".into());
        }
    }
    out
}
fn export(_: &str, values: &Row) -> anyhow::Result<File> {
    // 表計算ソフトで開けるよう BOM 付きの UTF-8 にする。
    let mut w = csv::WriterBuilder::new()
        .terminator(csv::Terminator::CRLF)
        .from_writer(b"\xef\xbb\xbf".to_vec());
    w.write_record(["項目", "内容"])?;
    for f in fields() {
        w.write_record([f.label, values.get(f.key).map(String::as_str).unwrap_or("")])?;
    }
    Ok(File {
        name: "jmty.csv".into(),
        mime: "text/csv; charset=utf-8",
        bytes: w.into_inner()?,
    })
}
