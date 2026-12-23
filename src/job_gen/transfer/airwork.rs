//! AirWork の求人一括作成。項目・コードは公式の一覧（2026-12-22 確認）による。
//! https://faq.rct.airwork.net/hc/ja/articles/26576853914521 と 27509965095321。
//! 各欄の文字数の上限は公開されていない。求人番号は必ず空（新しい求人）で出す。
use super::{
    join, limited, number, plain, xlsx, Field, File, Kind::*, Made, Medium, Must, Need, Row,
    Source, Where, CELL_MAX, NO_LOT,
};
use std::sync::LazyLock;

/// 公式の一覧の 270 項目「日本語名(英名)」。この順で書き出す。
const COLUMNS: &str = include_str!("airwork_columns.txt");
/// 職種の一覧「ID<TAB>大区分＞中区分＞小区分」。
const OCCUPATIONS: &str = include_str!("airwork_occupations.tsv");

pub(super) static MEDIUM: Medium = Medium {
    id: "airwork",
    name: "AirWork",
    notes: &[
        "AirWork の「求人一括作成」に入れるファイルです。取り込んだ求人は公開前の状態で入り、公開は AirWork の画面で人が押します。",
        "ファイルは、確認済みにしてから出せます。",
        "会社名は AirWork のアカウントに登録された名前で出ます。",
        "取り込み用のファイルは、表計算ソフトで開いて保存し直さないでください（頭の 0 が落ちることがあります）。",
        "画像はまとめて登録できません。取り込んだあとに AirWork の画面で付けてください。",
        "各欄の文字数の上限は公開されていないため、確かめていません。",
    ],
    fields,
    rules,
    cross,
    writes,
    covers: &[
        "雇用形態", "案件名", "仕事内容", "キャッチコピー", "最寄り駅", "通勤経路", "受動喫煙対策",
        "受動喫煙についての補足情報", "応募資格", "採用予定人数", "勤務時間", "平均稼働時間", "平均稼働日数",
        "試用・研修の有無", "応募方法", "応募後のプロセス", "連絡先メールアドレス", "問い合わせ電話番号",
    ],
    other_items: 0,
    account: true,
    files: &[("xlsx", "Excelを出す"), ("txt", "テキスト（タブ区切り）を出す")],
    export,
};

const PAY_FORMS: &[(&str, &str)] = &[
    ("01", "時給"),
    ("02", "日給"),
    ("03", "週給"),
    ("04", "月給"),
    ("05", "年俸"),
    ("06", "業務単位"),
];
const YES_NO: &[(&str, &str)] = &[("0", "なし"), ("1", "あり")];
const RANGE: &[(&str, &str)] = &[
    ("01", "範囲を指定する"),
    ("02", "下限を指定する"),
    ("03", "固定指定する"),
];
const FIXED: &[(&str, &str)] = &[("01", "範囲を指定する"), ("02", "固定指定する")];
const PAID: &[(&str, &str)] = &[
    ("01", "なし"),
    ("02", "あり（給与形態と同じ単位で支給）"),
    ("03", "あり（その他）"),
];
const PREFECTURES: [&str; 47] = [
    "北海道",
    "青森県",
    "岩手県",
    "宮城県",
    "秋田県",
    "山形県",
    "福島県",
    "茨城県",
    "栃木県",
    "群馬県",
    "埼玉県",
    "千葉県",
    "東京都",
    "神奈川県",
    "新潟県",
    "富山県",
    "石川県",
    "福井県",
    "山梨県",
    "長野県",
    "岐阜県",
    "静岡県",
    "愛知県",
    "三重県",
    "滋賀県",
    "京都府",
    "大阪府",
    "兵庫県",
    "奈良県",
    "和歌山県",
    "鳥取県",
    "島根県",
    "岡山県",
    "広島県",
    "山口県",
    "徳島県",
    "香川県",
    "愛媛県",
    "高知県",
    "福岡県",
    "佐賀県",
    "長崎県",
    "熊本県",
    "大分県",
    "宮崎県",
    "鹿児島県",
    "沖縄県",
];
const NOT_IN_SOURCE: &str = "元の求人に項目がありません。選んでください。";
const BASIC: &str = "職種と仕事";
const PLACE: &str = "勤務地";
const PEOPLE: &str = "求める人";
const PAY: &str = "給与";
const TIME: &str = "勤務時間と休日";
const CARE: &str = "保険と待遇";
const TRIAL: &str = "試用・研修";
const APPLY: &str = "選考と応募";

fn copy(column: &'static str) -> impl Fn(&Source) -> Made {
    move |s| Made::or_blank(s.get(column), "元の求人に書かれていません。")
}
fn ask(_: &Source) -> Made {
    Made::blank(NOT_IN_SOURCE)
}
/// 喫煙所のコード。決まった短い文と全体が一致したときだけ。少しでも違えば空欄にする。
fn smoking(text: &str) -> &'static str {
    match plain(text).as_str() {
        "敷地内禁煙"
        | "敷地内全面禁煙"
        | "敷地内は全面禁煙"
        | "敷地内完全禁煙"
        | "敷地内すべて禁煙"
        | "敷地内全て禁煙"
        | "敷地内禁煙(喫煙所なし)"
        | "敷地内全面禁煙(喫煙所なし)" => "01",
        "屋外に喫煙所あり"
        | "屋外喫煙所あり"
        | "喫煙所あり(屋外)"
        | "屋内禁煙(屋外に喫煙所あり)"
        | "屋内禁煙(屋外喫煙所あり)"
        | "屋内禁煙(喫煙所あり:屋外)"
        | "屋内全面禁煙(屋外に喫煙所あり)"
        | "敷地内禁煙(屋外に喫煙所あり)" => "02",
        "屋内に喫煙所あり"
        | "屋内喫煙所あり"
        | "喫煙所あり(屋内)"
        | "屋内に喫煙室あり"
        | "屋内に喫煙専用室あり"
        | "屋内禁煙(喫煙専用室あり)"
        | "屋内禁煙(喫煙室あり)"
        | "屋内原則禁煙(喫煙専用室あり)" => "03",
        _ => "",
    }
}
/// 文を行と「・」「、」などで分けたもの。
fn pieces(text: &str) -> impl Iterator<Item = &str> {
    text.split(['\n', '・', '、', '，', ',', '/', '／'])
        .filter(|p| !plain(p).is_empty())
}
/// 隣に書いてあっても、保険や固定残業代の条件ではないと言い切れる待遇の文か。知らない書き方は人に聞く。
fn harmless(piece: &str) -> bool {
    const BENEFITS: &[&str] = &[
        "手当",
        "支給",
        "交通費",
        "賞与",
        "昇給",
        "貸与",
        "制服",
        "駐車場",
        "通勤",
        "寮",
        "社宅",
        "食堂",
        "食事",
        "まかない",
        "退職金",
        "割引",
        "補助",
        "健康診断",
        "資格取得",
        "休暇",
        "休憩室",
        "ロッカー",
    ];
    !limited(piece) && BENEFITS.iter().any(|w| piece.contains(w))
}
/// `words` のどれかがある行と、条件を限る言葉のある行（聞くときに添える元の文）。
fn quoted(units: &[String], words: &[&str]) -> String {
    units
        .iter()
        .flat_map(|u| u.lines())
        .map(str::trim)
        .filter(|l| !l.is_empty() && (words.iter().any(|w| l.contains(w)) || !harmless(l)))
        .collect::<Vec<_>>()
        .join("／")
}
/// `words` のどれかが出てくる項目の文。`skip` の列は除く。
fn mentions(s: &Source, words: &[&str], skip: &[&str]) -> Vec<String> {
    s.units()
        .into_iter()
        .filter(|(column, text)| !skip.contains(column) && words.iter().any(|w| text.contains(w)))
        .map(|(_, text)| text)
        .collect()
}
/// 社会保険 1 つ。「社会保険完備」か、その保険の名前だけが書いてあるときだけ「あり」。
/// 保険に触れている項目のどれかに、ほかの書き方か、条件・例外・対象を限る言葉が 1 つでもあれば、
/// どれも決めずに元の文を添えて聞く。
fn insurance(name: &'static str) -> impl Fn(&Source) -> Made {
    const ALL: &[&str] = &["社会保険完備", "社保完備", "各種社会保険完備"];
    // 国保・国民年金は会社の社会保険とは別のもの。書いてあれば、加入しない人がいるので聞く。
    const WORDS: &[&str] = &[
        "保険",
        "社保",
        "労災",
        "厚生年金",
        "雇保",
        "健保",
        "加入",
        "国保",
        "国民年金",
    ];
    const NAMES: &[(&str, &[&str])] = &[
        (
            "健康保険",
            &["健康保険", "健康保険あり", "健康保険加入", "健康保険完備"],
        ),
        (
            "厚生年金",
            &[
                "厚生年金",
                "厚生年金保険",
                "厚生年金あり",
                "厚生年金保険あり",
                "厚生年金加入",
                "厚生年金完備",
            ],
        ),
        (
            "雇用保険",
            &["雇用保険", "雇用保険あり", "雇用保険加入", "雇用保険完備"],
        ),
        (
            "労災",
            &[
                "労災",
                "労災保険",
                "労災保険あり",
                "労災保険加入",
                "労災保険完備",
            ],
        ),
    ];
    move |s| {
        let units = mentions(s, WORDS, &[]);
        let mut found = false;
        let mut unclear = false;
        for piece in units.iter().flat_map(|u| pieces(u)) {
            let word = plain(piece);
            let which = NAMES
                .iter()
                .find(|(_, words)| words.contains(&word.as_str()));
            let marked = piece.contains(['※', '＊', '*']);
            if marked {
                unclear = true;
            } else if ALL.contains(&word.as_str()) {
                found = true;
            } else if let Some((which, _)) = which {
                found |= *which == name;
            } else {
                unclear |= !harmless(piece) || WORDS.iter().any(|w| piece.contains(w));
            }
        }
        if found && !unclear {
            return Made::new("1");
        }
        Made::blank(if units.is_empty() {
            "元の求人に書かれていません。あり・なしを選んでください。".into()
        } else {
            format!(
                "元の求人は「{}」です。あり・なしを選んでください。",
                quoted(&units, WORDS)
            )
        })
    }
}
/// 固定残業代。「なし」とだけ書いてあり、同じ項目にもほかの項目にも条件が無いときだけ「なし」。
fn fixed_overtime(s: &Source) -> Made {
    const NONE: &[&str] = &[
        "なし",
        "無し",
        "固定残業代なし",
        "固定残業代:なし",
        "固定残業代は無し",
        "固定残業代はなし",
        "固定残業なし",
        "固定残業代はありません",
    ];
    const WORDS: &[&str] = &["固定残業", "みなし残業", "定額残業"];
    let (pay, hours) = (s.get("固定残業代"), s.get("想定残業時間"));
    let none = |v: &str| NONE.contains(&plain(v).as_str());
    let paid = !pay.is_empty() && number(pay) != Some(0) && !none(pay);
    if paid || !hours.is_empty() && number(hours) != Some(0) {
        return Made::blank(format!(
            "元の求人は「{}」です。給与と同じ単位の額かを確かめて選んでください。",
            s.overtime_text("")
        ));
    }
    let mut units = mentions(s, WORDS, &["給与補足"]);
    let written = none(pay) || !units.is_empty() || {
        let note = s.get("給与補足");
        WORDS.iter().any(|w| note.contains(w))
    };
    if !written {
        return Made::blank("元の求人に固定残業代の有無が書かれていません。選んでください。");
    }
    // 給与補足は、固定残業代に触れていなくても給与の条件なので必ず見る。
    units.push(s.get("給与補足").to_owned());
    units.push(s.overtime_text("試用・研修期の"));
    let clear = units.iter().flat_map(|u| u.lines()).all(|l| {
        l.trim().is_empty() || none(l) || harmless(l) && !WORDS.iter().any(|w| l.contains(w))
    });
    if clear {
        Made::new("01")
    } else {
        Made::blank(format!(
            "元の求人は「{}」です。読んで選んでください。",
            quoted(&units, WORDS)
        ))
    }
}
/// 勤務形態。形の名前だけの行があり、残りが時刻・休憩・実働だけのときに限る。
fn working_style(s: &Source) -> Made {
    static TIMES: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"\d{1,2}:\d{2}\s*[~\-ー―]\s*\d{1,2}:\d{2}|\(?(?:休憩|実働)\s*\d+(?:\.\d+)?\s*(?:分|時間)\)?",
        )
        .expect("regex")
    });
    const OTHER: &[&str] = &[
        "シフト",
        "変形",
        "固定時間",
        "フレックス",
        "裁量",
        "みなし労働",
        "交替",
        "交代",
    ];
    let mut codes = Vec::new();
    for line in s.get("勤務時間").lines() {
        codes.push(match plain(line).as_str() {
            "固定時間制" | "固定時間勤務" => "01",
            "シフト制" | "シフト勤務" => "02",
            "変形労働時間制"
            | "1か月単位の変形労働時間制"
            | "1ヶ月単位の変形労働時間制"
            | "1カ月単位の変形労働時間制"
            | "1年単位の変形労働時間制" => "03",
            l => {
                let line: String = l.replace(['〜', '～'], "~");
                let rest = TIMES.replace_all(&line, "");
                if rest.trim().is_empty() {
                    continue;
                }
                ""
            }
        });
    }
    codes.dedup();
    let elsewhere = mentions(s, OTHER, &["勤務時間"]);
    match codes.as_slice() {
        [one] if !one.is_empty() && elsewhere.is_empty() => Made::new(*one),
        _ => Made::blank(
            "元の求人から 1 つに決められません。勤務時間とほかの項目を読んで選んでください。",
        ),
    }
}
fn overtime_number(column: &'static str) -> impl Fn(&Source) -> Made {
    move |s| {
        let has = number(s.get("固定残業代")).is_some_and(|n| n > 0);
        match number(s.get(column)) {
            Some(n) if has && n > 0 => Made::new(n.to_string()),
            _ => Made::default(),
        }
    }
}
fn salary(column: &'static str) -> impl Fn(&Source) -> Made {
    move |s| match number(s.get(column)) {
        Some(n) => Made::new(n.to_string()),
        None if s.get(column).is_empty() && column.ends_with("最大") => Made::default(),
        None => Made::blank(format!(
            "元の求人の「{}」から金額を読めません。",
            s.get(column)
        )),
    }
}
/// 住所から都道府県・市区町村を除いた残り。
fn building(s: &Source) -> Made {
    let rest = s
        .address
        .strip_prefix(&s.prefecture)
        .unwrap_or(&s.address)
        .trim();
    let rest = rest.strip_prefix(s.city.as_str()).unwrap_or(rest).trim();
    if s.has_lot() {
        Made::new(rest)
    } else if rest.is_empty() {
        Made::blank(NO_LOT)
    } else {
        Made::check(rest, NO_LOT)
    }
}

fn fields() -> Vec<Field> {
    use Need::{No, Yes};
    let occupations: Vec<(&'static str, &'static str)> = OCCUPATIONS
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .collect();
    let mut occupation = Field::new(
        BASIC,
        "occupation_id_1",
        "職種",
        Choice,
        "案件名",
        |s| {
            Made::blank(format!(
                "AirWork の職種の一覧から選んでください。元の求人は「{}」です。",
                s.get("案件名")
            ))
        },
    )
    .need(Yes);
    occupation.options = occupations;
    let mut out = vec![
        Field::new(BASIC, "job_type", "雇用形態", Fact, "雇用形態", |s| {
            match s.get("雇用形態") {
                "正社員" => Made::new("4"),
                "契約社員" => Made::new("5"),
                "派遣社員" => Made::new("6"),
                "業務委託" => Made::new("8"),
                "アルバイト" | "パート" | "アルバイト・パート" => Made::new("3"),
                other => Made::blank(format!("元の求人は「{other}」です。合うものを選んでください。")),
            }
        })
        .need(Yes)
        .options(&[
            ("4", "正社員"),
            ("5", "契約社員"),
            ("3", "アルバイト・パート"),
            ("6", "派遣社員"),
            ("7", "有料職業紹介要員"),
            ("8", "業務委託"),
        ]),
        Field::new(BASIC, "title", "職種名", Text, "案件名", copy("案件名")).need(Yes),
        occupation,
        Field::new(BASIC, "description", "仕事内容", Text, "仕事内容", copy("仕事内容")).need(Yes),
        Field::new(BASIC, "subtitle", "求人キャッチコピー", Text, "キャッチコピー", |s| {
            Made::new(s.get("キャッチコピー"))
        })
        .need(No),
        Field::new(PLACE, "remote_flg", "勤務地の指定", Fact, "求人票の勤務地", |s| {
            let remote = ["リモート", "在宅", "テレワーク"].iter().any(|w| s.body().contains(w));
            if s.place().is_empty() {
                Made::blank(NOT_IN_SOURCE)
            } else if remote {
                Made::blank("元の求人に在宅・リモートの記載があります。読んで選んでください。")
            } else {
                Made::new("0")
            }
        })
        .need(Yes)
        .options(&[("0", "勤務地の指定をする"), ("1", "フルリモート（勤務地の指定をしない）")]),
        Field::new(PLACE, "working_location_id_jp", "勤務地名", Choice, "", |_| {
            Made::blank("元の求人に事業所の名前がありません。確かめて入れてください。")
        }),
        Field::new(PLACE, "working_location_postcode", "郵便番号", Choice, "", |_| {
            Made::blank("元の求人に郵便番号がありません。確かめて入れてください。")
        }),
        Field::new(PLACE, "working_location_prefecture_jis_cd", "都道府県の番号", Fact, "求人票の都道府県", |s| {
            match PREFECTURES.iter().position(|p| *p == s.prefecture) {
                Some(i) => Made::new(format!("{:02}", i + 1)),
                None => Made::blank("元の求人に都道府県がありません。"),
            }
        })
        .need(Yes),
        Field::new(PLACE, "working_location_prefecture", "都道府県", Fact, "求人票の都道府県", |s| {
            Made::or_blank(s.prefecture.as_str(), "元の求人に都道府県がありません。")
        })
        .need(Yes),
        Field::new(PLACE, "working_location_city_area", "市区町村", Fact, "求人票の市区町村", |s| {
            Made::or_blank(s.city.as_str(), "元の求人に市区町村がありません。")
        })
        .need(Yes),
        Field::new(PLACE, "working_location_building_name", "丁目・番地・ビル名", Fact, "求人票の勤務地の住所", building),
        Field::new(PLACE, "working_location_access", "アクセス", Fact, "最寄り駅・通勤経路", |s| Made::new(s.access()))
            .need(No),
        Field::new(PLACE, "smoking_section_type", "喫煙所", Fact, "受動喫煙対策", |s| {
            let text = s.smoking_text();
            // 2 つの欄に書いてあるときは、どちらからも同じ答えになるときだけ入れる。
            let elsewhere = mentions(s, &["喫煙", "禁煙"], &["受動喫煙対策", "受動喫煙についての補足情報"]);
            let mut codes: Vec<&str> = [s.get("受動喫煙対策"), s.get("受動喫煙についての補足情報")]
                .iter()
                .filter(|v| !v.is_empty())
                .map(|v| smoking(v))
                .collect();
            codes.dedup();
            match codes.as_slice() {
                [] if elsewhere.is_empty() => Made::blank(NOT_IN_SOURCE),
                [code] if !code.is_empty() && elsewhere.is_empty() => Made::new(*code),
                _ => Made::blank(format!(
                    "元の求人は「{}」です。合うものを選んでください。",
                    join(&[text, elsewhere.join("／")], "／")
                )),
            }
        })
        .need(Yes)
        .options(&[
            ("01", "なし（敷地内すべて禁煙）"),
            ("02", "喫煙所あり（屋外）"),
            ("03", "喫煙所あり（屋内）"),
        ]),
        Field::new(PLACE, "smoking_section_supplement", "喫煙に関する補足説明", Fact, "受動喫煙対策・補足情報", |s| {
            Made::new(s.smoking_text())
        })
        .need(No),
        Field::new(PLACE, "job_assignment_system", "出向", Choice, "", ask)
            .need(Yes)
            .options(&[("01", "出向なし"), ("02", "出向あり")]),
        Field::new(PEOPLE, "personal", "求める人材", Fact, "応募資格", copy("応募資格")).need(Yes),
        Field::new(PEOPLE, "age_limit", "年齢の制限", Choice, "", ask)
            .need(Yes)
            .options(&[("01", "なし"), ("02", "あり")]),
        Field::new(PEOPLE, "gender_restrictions", "性別の制限", Choice, "", ask)
            .need(Yes)
            .options(&[("01", "なし"), ("02", "男性限定"), ("03", "女性限定"), ("04", "女性歓迎")]),
        Field::new(PEOPLE, "hires_number", "採用予定人数", Fact, "採用予定人数", |s| {
            match (s.get("採用予定人数"), number(s.get("採用予定人数"))) {
                (_, Some(n)) => Made::new(n.to_string()),
                ("", None) => Made::default(),
                (text, None) => Made::blank(format!("元の求人は「{text}」です。人数を数字で入れるか、空のままにしてください。")),
            }
        })
        .need(No),
        Field::new(PAY, "salary_form", "給与形態", Fact, "給与形態", |s| match s.get("給与形態") {
            "時給" => Made::new("01"),
            "日給" => Made::new("02"),
            "週給" => Made::new("03"),
            "月給" => Made::new("04"),
            "年俸" => Made::new("05"),
            other => Made::blank(format!("元の求人は「{other}」です。合うものを選んでください。")),
        })
        .need(Yes)
        .options(PAY_FORMS),
        Field::new(PAY, "salary_display_method", "給与額の書き方", Fact, "基本給与 最小／最大", |s| {
            match (number(s.get("基本給与 最小")), number(s.get("基本給与 最大"))) {
                (Some(lo), Some(hi)) if lo == hi => Made::new("03"),
                (Some(lo), Some(hi)) if lo < hi => Made::new("01"),
                (Some(_), None) if s.get("基本給与 最大").is_empty() => Made::new("02"),
                _ => Made::blank("元の求人の下限と上限を読めません。"),
            }
        })
        .need(Yes)
        .options(RANGE),
        Field::new(PAY, "minimum_salary", "給与額の下限", Fact, "基本給与 最小", salary("基本給与 最小")).need(Yes),
        Field::new(PAY, "maximum_salary", "給与額の上限", Fact, "基本給与 最大", |s| {
            let made = salary("基本給与 最大")(s);
            // 下限と同じ額は「固定指定」で書くので、上限は空にする。
            if number(s.get("基本給与 最小")) == number(s.get("基本給与 最大")) {
                Made::default()
            } else {
                made
            }
        })
        .need(No),
        Field::new(PAY, "fixed_overtime_type", "固定残業代", Choice, "固定残業代・給与補足", fixed_overtime)
            .need(Yes)
            .options(PAID),
        Field::new(PAY, "fixed_overtime_hours_display_method", "固定残業時間の書き方", Fact, "想定残業時間", |s| {
            Made::new(if overtime_number("想定残業時間")(s).value.is_empty() { "" } else { "02" })
        })
        .need(No)
        .options(FIXED),
        Field::new(PAY, "minimum_fixed_overtime_hour", "固定残業時間（時間）", Fact, "想定残業時間", overtime_number("想定残業時間"))
            .need(No),
        Field::new(PAY, "fixed_overtime_display_method", "固定残業代の書き方", Fact, "固定残業代", |s| {
            Made::new(if overtime_number("固定残業代")(s).value.is_empty() { "" } else { "03" })
        })
        .need(No)
        .options(RANGE),
        Field::new(PAY, "minimum_fixed_overtime_pay", "固定残業代（円）", Fact, "固定残業代", overtime_number("固定残業代"))
            .need(No),
        Field::new(PAY, "is_pay_overtime", "固定残業時間を超えた分の支給", Choice, "", |s| {
            if overtime_number("固定残業代")(s).value.is_empty() {
                Made::default()
            } else {
                Made::blank(NOT_IN_SOURCE)
            }
        })
        .options(&[("0", "追加で支給しない"), ("1", "追加で支給する")]),
        Field::new(PAY, "commuting_allowance_type", "一律の通勤・皆勤・家族手当", Choice, "", ask)
            .need(Yes)
            .options(PAID),
        Field::new(PAY, "others_allowance_type", "一律のその他の手当", Choice, "", ask)
            .need(Yes)
            .options(PAID),
        Field::new(PAY, "salary_supplement", "給与の補足説明", Fact, "給与補足・条件付き給与", |s| {
            Made::new(s.salary_text())
        })
        .need(No),
        Field::new(TIME, "working_style", "勤務形態", Fact, "勤務時間", working_style)
        .need(Yes)
        .options(&[
            ("01", "固定時間制"),
            ("02", "シフト制"),
            ("03", "変形時間労働制"),
            ("04", "その他"),
        ]),
        Field::new(TIME, "working_hours_display_method", "勤務時間の書き方", Choice, "平均稼働時間・平均稼働日数", |s| {
            let known = join(
                &[
                    s.get("平均稼働時間").to_owned(),
                    s.get("平均稼働日数").to_owned(),
                ],
                "・",
            );
            Made::blank(if known.is_empty() {
                "総労働時間か実働時間のどちらで書くかを選び、下の時間を入れてください。".into()
            } else {
                format!("どちらで書くかを選び、下の時間を入れてください。元の求人の平均稼働時間・日数は「{known}」です。")
            })
        })
        .need(Yes)
        .options(&[("01", "総労働時間で記載"), ("02", "実働・みなし労働時間で記載")]),
    ];
    for (key, label) in [
        ("total_working_hours_time", "総労働時間の単位の数（例：1）"),
        ("total_working_hours_hour", "総労働時間（時間）"),
        ("total_working_hours_minute", "総労働時間（分）"),
        ("working_hours_hour", "実働・みなし労働時間（時間）"),
        ("working_hours_minute", "実働・みなし労働時間（分）"),
        ("lowest_working_days", "平均勤務日数"),
    ] {
        out.push(Field::new(TIME, key, label, Choice, "", |_| {
            Made::default()
        }));
    }
    out.extend([
        Field::new(
            TIME,
            "working_hours_input_type",
            "時間の入れ方",
            Choice,
            "",
            |_| Made::default(),
        )
        .options(FIXED),
        Field::new(
            TIME,
            "total_working_hours_unit",
            "総労働時間の単位",
            Choice,
            "",
            |_| Made::default(),
        )
        .options(&[("01", "週"), ("02", "ヶ月"), ("03", "年")]),
        Field::new(
            TIME,
            "average_working_days_display_method",
            "平均勤務日数の書き方",
            Choice,
            "",
            |_| Made::default(),
        )
        .options(FIXED),
        Field::new(
            TIME,
            "working_time_supplement",
            "勤務時間の補足説明",
            Fact,
            "勤務時間",
            copy("勤務時間"),
        )
        .need(Yes),
        Field::new(
            TIME,
            "holiday",
            "休日・休暇の補足説明",
            Fact,
            "見出しが休日・休暇の補足",
            |s| {
                Made::or_blank(
                    s.holidays(),
                    "元の求人に、休日の見出しの付いた項目がありません。",
                )
            },
        )
        .need(Yes),
        Field::new(
            CARE,
            "social_insurance_health",
            "健康保険",
            Fact,
            "福利厚生の補足・給与補足・メリット",
            insurance("健康保険"),
        )
        .need(Yes)
        .options(YES_NO),
        Field::new(
            CARE,
            "social_insurance_wp",
            "厚生年金保険",
            Fact,
            "福利厚生の補足・給与補足・メリット",
            insurance("厚生年金"),
        )
        .need(Yes)
        .options(YES_NO),
        Field::new(
            CARE,
            "social_insurance_ei",
            "雇用保険",
            Fact,
            "福利厚生の補足・給与補足・メリット",
            insurance("雇用保険"),
        )
        .need(Yes)
        .options(YES_NO),
        Field::new(
            CARE,
            "social_insurance_wc",
            "労災保険",
            Fact,
            "福利厚生の補足・給与補足・メリット",
            insurance("労災"),
        )
        .need(Yes)
        .options(YES_NO),
        Field::new(
            CARE,
            "welfare",
            "福利厚生の補足説明",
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
            CARE,
            "contract_renewal_period",
            "契約更新期間",
            Choice,
            "",
            |s| {
                if s.get("雇用形態") == "正社員" {
                    Made::blank("契約の期間に定めが無いことを確かめてください。定めがあれば、期間と更新を入れてください。")
                } else {
                    Made::blank("契約の期間と更新を確かめて入れてください。")
                }
            },
        ),
        Field::new(
            TRIAL,
            "is_probationary_period",
            "試用・研修の有無",
            Fact,
            "試用・研修の有無",
            |s| match s.get("試用・研修の有無") {
                _ if s.trial_none(true) => Made::new("01"),
                "なし" | "無" | "無し" => {
                    let mut noted = vec![s.trial_text()];
                    noted.extend(mentions(s, &["試用", "研修"], &["試用・研修の有無", "試用・研修の詳細情報"]));
                    let noted = join(&noted, "／");
                    Made::blank(format!("元の求人の有無は「なし」ですが、「{noted}」とあります。読んで選んでください。"))
                }
                "あり" | "有" | "有り" => Made::new("02"),
                "" => Made::blank(NOT_IN_SOURCE),
                other => Made::blank(format!(
                    "元の求人の値は「{other}」で、意味を確かめられません。詳しい説明を読んで選んでください。"
                )),
            },
        )
        .need(Yes)
        .options(&[("01", "なし"), ("02", "あり")]),
        Field::new(
            TRIAL,
            "probationary_time",
            "試用・研修の期間",
            Choice,
            "試用・研修の詳細情報",
            |s| {
                match s.get("試用・研修の詳細情報") {
                    "" => Made::default(),
                    text => Made::blank(format!("元の求人は「{text}」です。読んで、期間を入れてください。")),
                }
            },
        ),
        Field::new(
            TRIAL,
            "probationary_salary",
            "試用・研修中の給与の条件",
            Choice,
            "試用・研修時の雇用条件",
            |s| {
                match s.trial_text().as_str() {
                    "" => Made::default(),
                    text => Made::blank(format!(
                        "元の求人は「{text}」です。本採用のときと同じかを確かめて選んでください。"
                    )),
                }
            },
        )
        .options(&[("01", "本採用時と同じ"), ("02", "本採用時と異なる")]),
        Field::new(
            TRIAL,
            "probationary_period_supplement",
            "試用・研修の補足説明",
            Fact,
            "試用・研修の詳細情報・試用中の給与など",
            |s| Made::new(s.trial_text()),
        )
        .need(No),
        Field::new(
            APPLY,
            "selection_flow",
            "選考についての補足説明",
            Fact,
            "応募方法・応募後のプロセス",
            |s| {
                Made::new(join(
                    &[s.get("応募方法").into(), s.get("応募後のプロセス").into()],
                    "\n",
                ))
            },
        )
        .need(No),
        Field::new(
            APPLY,
            "contact_email",
            "問い合わせメールアドレス",
            Fact,
            "連絡先メールアドレス",
            |s| match s.get("連絡先メールアドレス") {
                "" => Made::blank(
                    "元の求人にありません。応募の知らせを受けるアドレスを入れてください。",
                ),
                v => Made::check(
                    v,
                    "AirWork の応募の知らせを受けてよいアドレスか確かめてください。",
                ),
            },
        )
        .need(Yes),
        Field::new(
            APPLY,
            "contact_phone",
            "問い合わせ電話番号",
            Fact,
            "問い合わせ電話番号",
            |s| Made::new(s.get("問い合わせ電話番号").replace('-', "")),
        )
        .need(No),
        Field::new(
            APPLY,
            "entry_form_type",
            "応募のときに入れてもらう情報",
            Choice,
            "",
            ask,
        )
        .need(Yes)
        .options(&[
            ("01", "氏名、生年月日、連絡先"),
            ("02", "氏名、生年月日、連絡先、学歴、資格、経歴"),
        ]),
    ]);
    // 選んだ内容によって要る項目。元の求人に無いので人が入れる。
    let more: [(&'static str, &'static str, &[(&'static str, &'static str)]); 16] = [
        ("seconded_company", "出向先の企業名", &[]),
        ("reason_for_secondment", "出向の理由", &[]),
        ("age_limit_reason", "年齢の制限の理由", &[]),
        (
            "reason_of_gender_restrictions",
            "性別の制限の理由（AirWork の番号）",
            &[],
        ),
        ("units_per_job", "業務単位の名前", &[]),
        ("working_hours_per_job", "業務単位あたりの時間（分）", &[]),
        (
            "overtime_no_payment_reason",
            "超えた分を支給しない理由（AirWork の番号）",
            &[],
        ),
        (
            "commuting_allowance_display_method",
            "通勤・皆勤・家族手当の書き方",
            RANGE,
        ),
        (
            "lowest_commuting_allowance",
            "通勤・皆勤・家族手当の下限（円）",
            &[],
        ),
        (
            "limit_commuting_allowance",
            "通勤・皆勤・家族手当の上限（円）",
            &[],
        ),
        (
            "others_allowance_display_method",
            "その他の手当の書き方",
            RANGE,
        ),
        ("lowest_others_allowance", "その他の手当の下限（円）", &[]),
        ("limit_others_allowance", "その他の手当の上限（円）", &[]),
        (
            "working_style_others",
            "勤務形態の種類（AirWork の番号）",
            &[],
        ),
        (
            "probationary_salary_form",
            "試用・研修中の給与形態",
            PAY_FORMS,
        ),
        (
            "probationary_salary_display_method",
            "試用・研修中の給与額の書き方",
            RANGE,
        ),
    ];
    for (key, label, options) in more {
        out.push(
            Field::new(
                "選んだ内容によって要る項目",
                key,
                label,
                Choice,
                "",
                |_| Made::default(),
            )
            .need(No)
            .options(options),
        );
    }
    out
}
/// 選んだ値によって要る項目 (項目, 値, 要る項目)。公式の「求人を新規作成する方法」とコード一覧による。
/// 転載作業の部品（recruit-media-pipeline の scripts/tensai_post/check.py）の表と、要る項目をそろえる。
const WHEN: &[(&str, &[&str], &[&str])] = &[
    (
        "job_type",
        &["3", "5", "6", "7", "8"],
        &["contract_renewal_period"],
    ),
    ("fixed_overtime_type", &["03"], &["salary_supplement"]),
    ("commuting_allowance_type", &["03"], &["salary_supplement"]),
    ("others_allowance_type", &["03"], &["salary_supplement"]),
    (
        "job_assignment_system",
        &["02"],
        &["seconded_company", "reason_for_secondment"],
    ),
    ("age_limit", &["02"], &["age_limit_reason"]),
    (
        "gender_restrictions",
        &["02", "03", "04"],
        &["reason_of_gender_restrictions"],
    ),
    (
        "salary_form",
        &["06"],
        &["units_per_job", "working_hours_per_job"],
    ),
    ("salary_display_method", &["01"], &["maximum_salary"]),
    (
        "fixed_overtime_type",
        &["02"],
        &[
            "fixed_overtime_hours_display_method",
            "minimum_fixed_overtime_hour",
            "fixed_overtime_display_method",
            "minimum_fixed_overtime_pay",
            "is_pay_overtime",
        ],
    ),
    ("is_pay_overtime", &["0"], &["overtime_no_payment_reason"]),
    (
        "commuting_allowance_type",
        &["02"],
        &[
            "commuting_allowance_display_method",
            "lowest_commuting_allowance",
        ],
    ),
    (
        "others_allowance_type",
        &["02"],
        &["others_allowance_display_method", "lowest_others_allowance"],
    ),
    ("working_style", &["04"], &["working_style_others"]),
    (
        "is_probationary_period",
        &["02"],
        &["probationary_time", "probationary_salary"],
    ),
    (
        "probationary_salary",
        &["02"],
        &[
            "probationary_salary_form",
            "probationary_salary_display_method",
        ],
    ),
    (
        "remote_flg",
        &["0"],
        &[
            "working_location_id_jp",
            "working_location_postcode",
            "working_location_building_name",
        ],
    ),
];
fn writes(must: Must) -> Where {
    const TEXTS: &[&str] = &[
        "working_time_supplement",
        "salary_supplement",
        "description",
        "welfare",
        "holiday",
    ];
    match must {
        Must::Work => Where::Fields(&["description"]),
        Must::Scope => Where::Text(&["description"]),
        Must::Employment => Where::Fields(&["job_type"]),
        Must::Contract => Where::Elsewhere("雇用形態と合わせて cross で見る"),
        Must::Trial => Where::Fields(&["is_probationary_period"]),
        Must::Place => Where::Fields(&["remote_flg"]),
        Must::Hours => Where::Fields(&["working_time_supplement"]),
        Must::Break | Must::Overtime => Where::Text(TEXTS),
        Must::Holiday => Where::Fields(&["holiday"]),
        Must::Pay => Where::Fields(&["salary_form", "minimum_salary"]),
        Must::Insurance => Where::Fields(&[
            "social_insurance_health",
            "social_insurance_wp",
            "social_insurance_ei",
            "social_insurance_wc",
        ]),
        Must::Smoking => Where::Fields(&["smoking_section_type"]),
        Must::Company => Where::Elsewhere("アカウントに登録された会社名で出る"),
    }
}
fn cross(values: &Row) -> Vec<(&'static str, String)> {
    let get = |k: &str| values.get(k).map(|v| v.trim()).unwrap_or("");
    let mut out = Vec::new();
    for (key, codes, more) in WHEN {
        if codes.contains(&get(key)) {
            for k in *more {
                if get(k).is_empty() {
                    out.push((*k, "選んだ内容により、この項目が要ります。".to_owned()));
                }
            }
        }
    }
    if get("total_working_hours_hour").is_empty() && get("working_hours_hour").is_empty() {
        out.push((
            "working_hours_hour",
            "総労働時間か実働時間のどちらかを入れてください。".into(),
        ));
    }
    for (lo, hi) in [
        ("minimum_salary", "maximum_salary"),
        ("lowest_commuting_allowance", "limit_commuting_allowance"),
        ("lowest_others_allowance", "limit_others_allowance"),
    ] {
        if let (Some(a), Some(b)) = (number(get(lo)), number(get(hi))) {
            if a >= b {
                out.push((hi, "下限より大きい額にしてください。".into()));
            }
        }
    }
    if ["02", "03"].contains(&get("salary_display_method")) && !get("maximum_salary").is_empty() {
        out.push((
            "maximum_salary",
            "「範囲を指定する」のとき以外は空にしてください。".into(),
        ));
    }
    if get("fixed_overtime_type") == "01"
        && [
            "fixed_overtime_hours_display_method",
            "minimum_fixed_overtime_hour",
            "fixed_overtime_display_method",
            "minimum_fixed_overtime_pay",
        ]
        .iter()
        .any(|k| !get(k).is_empty())
    {
        out.push((
            "fixed_overtime_type",
            "「なし」なのに固定残業代の額か時間が入っています。".into(),
        ));
    }
    // 試用中の給与の額は、AirWork に入れる欄が無い（読むだけの項目）ので補足に書く。
    if get("probationary_salary") == "02" && !get("probationary_period_supplement").contains('円')
    {
        out.push((
            "probationary_period_supplement",
            "試用・研修中の給与が本採用と異なるときは、その額をここに書いてください。".into(),
        ));
    }
    // 額・時間・超えた分の支給の 3 つは、項目で書かないなら文で書く。
    let supplement = get("salary_supplement");
    if get("fixed_overtime_type") == "03"
        && !supplement.is_empty()
        && !(supplement.contains("固定残業")
            && supplement.contains('円')
            && supplement.contains("時間")
            && supplement.contains('超'))
    {
        out.push((
            "salary_supplement",
            "固定残業代の額・時間と、時間を超えた分を別に支給することを書いてください。".into(),
        ));
    }
    if PREFECTURES
        .iter()
        .position(|p| *p == get("working_location_prefecture"))
        .map(|i| format!("{:02}", i + 1))
        .is_none_or(|code| code != get("working_location_prefecture_jis_cd"))
        && !get("working_location_prefecture").is_empty()
    {
        out.push((
            "working_location_prefecture_jis_cd",
            "都道府県の番号と名前が合っていません。".into(),
        ));
    }
    let pay = number(get("minimum_salary"));
    let band = match get("salary_form") {
        "01" => Some(800..=5_000),
        "02" => Some(3_000..=50_000),
        "04" => Some(100_000..=1_500_000),
        "05" => Some(1_500_000..=20_000_000),
        _ => None,
    };
    if let (Some(pay), Some(band)) = (pay, band) {
        if !band.contains(&pay) {
            out.push((
                "minimum_salary",
                "給与形態に対して額の桁が合いません。".into(),
            ));
        }
    }
    if get("salary_form") == "01" {
        let wage = crate::listing_salary_check::min_wage(get("working_location_prefecture"));
        if let (Some(pay), Some(wage)) = (pay, wage) {
            if pay < wage {
                out.push((
                    "minimum_salary",
                    format!("最低賃金の {wage}円を下回っています。"),
                ));
            }
        }
    }
    // 番号で入れる項目。公式のコード一覧にある番号だけ。
    let codes: [(&'static str, &[&str]); 3] = [
        (
            "reason_of_gender_restrictions",
            match get("gender_restrictions") {
                "02" => &[
                    "01", "02", "03", "04", "05", "06", "07", "08", "51", "52", "53", "54", "55",
                    "56", "57", "58", "71",
                ],
                "03" => &["51", "52", "53", "54", "55", "56", "57", "58"],
                "04" => &["71"],
                _ => &[],
            },
        ),
        (
            "working_style_others",
            if get("job_type") == "3" {
                &["01", "02", "03"]
            } else {
                &["01", "02", "03", "04", "05", "06"]
            },
        ),
        (
            "overtime_no_payment_reason",
            &["01", "02", "03", "04", "05", "06"],
        ),
    ];
    for (key, allowed) in codes {
        if !get(key).is_empty() && !allowed.contains(&get(key)) {
            out.push((key, "AirWork の番号の一覧にない値です。".into()));
        }
    }
    out
}
fn rules(f: &Field, value: &str, _: &Source) -> Vec<String> {
    let mut out = Vec::new();
    if f.key == "title" {
        let bad: String = value
            .chars()
            .filter(|c| "「」＜＞【】『』［］＊*／！＃￥☆★♪●◎□■◇◆○".contains(*c))
            .collect();
        if !bad.is_empty() {
            out.push(format!("職種名に使えない記号：{bad}"));
        }
    }
    if value.encode_utf16().count() > CELL_MAX {
        out.push("Excel の 1 つの欄に入る 32,767 字を超えています。".into());
    }
    let unfinished: Vec<&str> = [
        "確認中",
        "要確認",
        "TBD",
        "TODO",
        "ダミー",
        "（仮）",
        "(仮)",
    ]
    .into_iter()
    .filter(|w| f.options.is_empty() && value.contains(w))
    .collect();
    if !unfinished.is_empty() {
        out.push(format!(
            "書きかけの語が残っています：{}",
            unfinished.join("、")
        ));
    }
    if f.key == "working_location_postcode" && value.len() != 7 {
        out.push("郵便番号は 7 桁の数字で入れてください。".into());
    }
    static MAIL: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^[^@\s]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+$").expect("regex")
    });
    if f.key == "contact_email" && !MAIL.is_match(value) {
        out.push("メールアドレスの形ではありません。".into());
    }
    let digits = [
        "minimum_salary",
        "maximum_salary",
        "hires_number",
        "minimum_fixed_overtime_hour",
        "minimum_fixed_overtime_pay",
        "total_working_hours_time",
        "total_working_hours_hour",
        "total_working_hours_minute",
        "working_hours_hour",
        "working_hours_minute",
        "lowest_working_days",
        "working_location_postcode",
        "lowest_commuting_allowance",
        "limit_commuting_allowance",
        "lowest_others_allowance",
        "limit_others_allowance",
        "working_hours_per_job",
        "contact_phone",
    ];
    if digits.contains(&f.key) && !value.bytes().all(|b| b.is_ascii_digit()) {
        out.push("半角の数字だけで入れてください。".into());
    }
    out
}
/// 書き出す列の (見出し, 英名)。
pub(super) fn columns() -> Vec<(&'static str, &'static str)> {
    COLUMNS
        .lines()
        .filter_map(|l| {
            let key = l.rsplit_once('(')?.1.strip_suffix(')')?;
            Some((l, key))
        })
        .collect()
}
fn export(format: &str, values: &Row) -> anyhow::Result<File> {
    let columns = columns();
    let get = |key: &str| values.get(key).map(String::as_str).unwrap_or("");
    if format == "txt" {
        let mut w = csv::WriterBuilder::new()
            .delimiter(b'\t')
            .terminator(csv::Terminator::CRLF)
            .from_writer(Vec::new());
        w.write_record(columns.iter().map(|(label, _)| *label))?;
        w.write_record(columns.iter().map(|(_, key)| get(key)))?;
        return Ok(File {
            name: "airwork.txt".into(),
            mime: "text/plain; charset=utf-8",
            bytes: w.into_inner()?,
        });
    }
    let rows = [
        columns.iter().map(|(label, _)| *label).collect(),
        columns.iter().map(|(_, key)| get(key)).collect(),
    ];
    Ok(File {
        name: "airwork.xlsx".into(),
        mime: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        bytes: xlsx(&rows)?,
    })
}
