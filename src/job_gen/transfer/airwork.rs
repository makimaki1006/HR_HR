//! AirWork の求人一括作成。項目・コードは公式の一覧（2026-12-22 確認）による。
//! https://faq.rct.airwork.net/hc/ja/articles/26576853914521 と 27509965095321。
//! 各欄の文字数の上限は公開されていない。求人番号は必ず空（新しい求人）で出す。
use super::{join, number, Field, File, Kind::*, Made, Medium, Need, Row, Source};

/// 公式の一覧の 270 項目「日本語名(英名)」。この順で書き出す。
const COLUMNS: &str = include_str!("airwork_columns.txt");
/// 職種の一覧「ID<TAB>大区分＞中区分＞小区分」。
const OCCUPATIONS: &str = include_str!("airwork_occupations.tsv");

pub(super) static MEDIUM: Medium = Medium {
    id: "airwork",
    name: "AirWork",
    notes: &[
        "AirWork の「求人一括作成」に入れるファイルです。取り込んだ求人は公開前の状態で入り、公開は AirWork の画面で人が押します。",
        "画像はまとめて登録できません。取り込んだあとに AirWork の画面で付けてください。",
        "各欄の文字数の上限は公開されていないため、確かめていません。",
    ],
    fields,
    rules,
    cross,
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
/// 喫煙所のコード。言い方が 1 つに決まるものだけ。迷うものは空欄。
fn smoking(text: &str) -> &'static str {
    let has = |w: &str| text.contains(w);
    let outside = has("屋外")
        && ["喫煙所", "喫煙場所", "喫煙スペース", "喫煙可"]
            .iter()
            .any(|w| has(w));
    let inside = ["喫煙室", "喫煙専用室", "屋内喫煙所"]
        .iter()
        .any(|w| has(w));
    let denied = ["なし", "無し", "ありません", "撤去"]
        .iter()
        .any(|w| has(w));
    match (outside, inside, denied) {
        (true, false, false) => "02",
        (false, true, false) => "03",
        (false, false, _) if has("敷地内") && has("禁煙") => "01",
        _ => "",
    }
}
/// 社会保険 1 つ。「社会保険完備」か、その保険の名前が書いてあるときだけ「あり」。
fn insurance(name: &'static str) -> impl Fn(&Source) -> Made {
    move |s| {
        let text = [
            s.welfare(),
            s.get("給与補足").into(),
            s.get("メリット").into(),
        ]
        .join("\n");
        let hit = |w: &str| {
            text.match_indices(w).any(|(at, _)| {
                let rest: String = text[at + w.len()..].chars().take(8).collect();
                !["なし", "無し", "未加入", "対象外", "ありません"]
                    .iter()
                    .any(|n| rest.contains(n))
            })
        };
        if [
            "社会保険完備",
            "社保完備",
            "各種社会保険完備",
            "各種保険完備",
        ]
        .iter()
        .any(|w| hit(w))
            || hit(name)
        {
            Made::new("1")
        } else {
            Made::blank("元の求人から読み取れません。あり・なしを選んでください。")
        }
    }
}
fn fixed_overtime(s: &Source) -> Made {
    let (pay, hours) = (s.get("固定残業代"), s.get("想定残業時間"));
    let note = s.get("給与補足");
    match number(pay) {
        Some(n) if n > 0 => Made::blank(format!(
            "元の求人に固定残業代 {pay}円{}があります。給与と同じ単位の額かを確かめて選んでください。",
            if hours.is_empty() { String::new() } else { format!("（{hours}時間）") }
        )),
        _ if ["固定残業代なし", "固定残業代：なし", "固定残業なし"].iter().any(|w| note.contains(w)) => {
            Made::new("01")
        }
        _ if note.contains("固定残業") || note.contains("みなし残業") => {
            Made::blank("元の求人の給与補足に固定残業の記載があります。読んで選んでください。")
        }
        _ => Made::blank("元の求人に固定残業代の有無が書かれていません。選んでください。"),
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
        None => Made::blank("元の求人から金額を読めません。"),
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
    Made::or_blank(rest, "番地までの住所がありません。確かめて入れてください。")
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
            if s.place().is_empty() { Made::blank(NOT_IN_SOURCE) } else { Made::new("0") }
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
            let text = join(
                &[s.get("受動喫煙対策").into(), s.get("受動喫煙についての補足情報").into()],
                " ",
            );
            match smoking(&text) {
                "" if text.is_empty() => Made::blank(NOT_IN_SOURCE),
                "" => Made::blank(format!("元の求人は「{text}」です。合うものを選んでください。")),
                code => Made::new(code),
            }
        })
        .options(&[
            ("01", "なし（敷地内すべて禁煙）"),
            ("02", "喫煙所あり（屋外）"),
            ("03", "喫煙所あり（屋内）"),
        ]),
        Field::new(PLACE, "smoking_section_supplement", "喫煙に関する補足説明", Fact, "受動喫煙対策・補足情報", |s| {
            Made::new(join(
                &[s.get("受動喫煙対策").into(), s.get("受動喫煙についての補足情報").into()],
                "\n",
            ))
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
            Made::new(number(s.get("採用予定人数")).map(|n| n.to_string()).unwrap_or_default())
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
                (Some(_), None) => Made::new("02"),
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
        Field::new(TIME, "working_style", "勤務形態", Fact, "勤務時間", |s| {
            let text = s.get("勤務時間");
            let hits: Vec<&str> = [("固定時間制", "01"), ("シフト制", "02"), ("変形労働", "03")]
                .iter()
                .filter(|(w, _)| text.contains(w))
                .map(|(_, c)| *c)
                .collect();
            match hits.as_slice() {
                [one] => Made::new(*one),
                _ => Made::blank("元の求人から 1 つに決められません。勤務時間を読んで選んでください。"),
            }
        })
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
        ),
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
        ),
        Field::new(
            CARE,
            "social_insurance_health",
            "健康保険",
            Fact,
            "福利厚生の補足・給与補足・メリット",
            insurance("健康保険"),
        )
        .options(YES_NO),
        Field::new(
            CARE,
            "social_insurance_wp",
            "厚生年金保険",
            Fact,
            "福利厚生の補足・給与補足・メリット",
            insurance("厚生年金"),
        )
        .options(YES_NO),
        Field::new(
            CARE,
            "social_insurance_ei",
            "雇用保険",
            Fact,
            "福利厚生の補足・給与補足・メリット",
            insurance("雇用保険"),
        )
        .options(YES_NO),
        Field::new(
            CARE,
            "social_insurance_wc",
            "労災保険",
            Fact,
            "福利厚生の補足・給与補足・メリット",
            insurance("労災"),
        )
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
                    Made::default()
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
                "なし" | "無" | "無し" => Made::new("01"),
                "あり" | "有" | "有り" => Made::new("02"),
                "" => Made::blank(NOT_IN_SOURCE),
                _ => Made::blank(
                    "元の求人の値の意味を確かめられません。詳しい説明を読んで選んでください。",
                ),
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
                if s.get("試用・研修の詳細情報").is_empty() {
                    Made::default()
                } else {
                    Made::blank("元の求人の詳しい説明を読んで、期間を入れてください。")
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
                if s.get("試用・研修の詳細情報").is_empty()
                    && s.get("試用・研修時の雇用条件").is_empty()
                {
                    Made::default()
                } else {
                    Made::blank("本採用のときと同じかを確かめて選んでください。")
                }
            },
        )
        .options(&[("01", "本採用時と同じ"), ("02", "本採用時と異なる")]),
        Field::new(
            TRIAL,
            "probationary_period_supplement",
            "試用・研修の補足説明",
            Fact,
            "試用・研修の詳細情報",
            |s| Made::new(s.get("試用・研修の詳細情報")),
        )
        .need(No),
        Field::new(
            APPLY,
            "selection_flow",
            "選考についての補足説明",
            Fact,
            "応募後のプロセス",
            |s| Made::new(s.get("応募後のプロセス")),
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
const WHEN: &[(&str, &[&str], &[&str])] = &[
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
    if get("fixed_overtime_type") == "01" && !get("minimum_fixed_overtime_pay").is_empty() {
        out.push((
            "fixed_overtime_type",
            "「なし」なのに固定残業代の額が入っています。".into(),
        ));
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
    if f.key == "description" && !value.contains("変更の範囲") && !value.contains("変更範囲")
    {
        out.push(
            "業務と就業場所の「変更の範囲」が書かれていません。AirWork では仕事内容に書きます。"
                .into(),
        );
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
    // 「01」と「1」は別のコードなので、すべて文字として書く。
    let mut book = rust_xlsxwriter::Workbook::new();
    let sheet = book.add_worksheet();
    sheet.set_name("Sheet1")?;
    for (i, (label, key)) in columns.iter().enumerate() {
        sheet.write_string(0, i as u16, *label)?;
        if !get(key).is_empty() {
            sheet.write_string(1, i as u16, get(key))?;
        }
    }
    Ok(File {
        name: "airwork.xlsx".into(),
        mime: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        bytes: book.save_to_buffer()?,
    })
}
