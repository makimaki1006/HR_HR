//! 例の求人はすべて作り物。
use super::candidate::Seen;
use super::*;
use crate::job_gen::rikurozi as media;

fn ng() -> NgRules {
    super::super::handlers::load_ng_rules().unwrap()
}
fn source() -> Source {
    let row = [
        ("案件名", "倉庫内の仕分けスタッフ"),
        (
            "仕事内容",
            "荷物を行き先ごとに仕分けます。\n重い物は機械で運びます。\n変更の範囲：変更なし",
        ),
        ("キャッチコピー", "未経験から始める倉庫の仕事"),
        ("メリット", "・制服貸与\n・食堂あり"),
        ("雇用形態", "正社員"),
        ("応募資格", "普通自動車免許（AT限定可）"),
        ("給与形態", "月給"),
        ("基本給与 最小", "250000"),
        ("基本給与 最大", "300000"),
        ("固定残業代", "30000"),
        ("想定残業時間", "20"),
        ("給与補足", "■賞与：年2回"),
        ("勤務時間", "シフト制\n8:00〜17:00（休憩60分）"),
        ("受動喫煙対策", "屋内禁煙（屋外に喫煙所あり）"),
        ("自由項目1のタイトル", "休日・休暇"),
        ("自由項目1の内容", "週休2日制\n年間休日115日"),
        ("自由項目2のタイトル", "福利厚生"),
        ("自由項目2の内容", "社会保険完備\n交通費支給"),
        ("自由項目3のタイトル", "1日の流れ"),
        ("自由項目3の内容", "8:00 朝礼\n17:00 退勤"),
        ("最寄り駅", "みほん駅"),
        ("通勤経路", "みほん駅から徒歩10分"),
        ("試用・研修の有無", "1"),
        ("試用・研修の詳細情報", "試用期間3か月（条件は同じ）"),
    ];
    Source {
        listing_id: "1001".into(),
        hrh_id: "2002".into(),
        name: "見本の求人".into(),
        row: row
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect(),
        prefecture: "千葉県".into(),
        city: "見本市".into(),
        address: "千葉県見本市見本町1-2-3".into(),
        store: None,
        permit: None,
        permit_changed: false,
        airwork_direct: true,
        direct: None,
        hints: None,
        hints_login: String::new(),
    }
}
fn made(medium: &str, s: &Source) -> (Row, BTreeMap<String, TransferField>) {
    let values = initial_values(medium, s).unwrap();
    let fields = review(medium, s, &values, &ng()).unwrap();
    (
        values,
        fields.into_iter().map(|f| (f.key.clone(), f)).collect(),
    )
}

#[test]
fn facts_are_copied_without_changing_a_character() {
    let s = source();
    let (aidem, fields) = made("aidem", &s);
    for (key, column) in [
        ("VAL02", "案件名"),
        ("VAL03", "仕事内容"),
        ("VAL25", "勤務時間"),
        ("VAL05", "応募資格"),
    ] {
        assert_eq!(aidem[key], s.get(column), "{key}");
        assert!(fields[key].checks.is_empty(), "{:?}", fields[key]);
    }
    assert_eq!(aidem["VAL33"], "週休2日制\n年間休日115日");
    assert_eq!(aidem["VAL06"], "社会保険完備\n交通費支給");
    assert_eq!(aidem["VAL35"], "1日の流れ\n8:00 朝礼\n17:00 退勤");
    assert_eq!(
        (
            aidem["給与種別"].as_str(),
            aidem["給与下限"].as_str(),
            aidem["給与上限"].as_str()
        ),
        ("3", "250000", "300000")
    );
    assert_eq!(
        aidem["VAL04"],
        "月給 250,000円〜300,000円\n固定残業代：30,000円（20時間分）\n■賞与：年2回"
    );
    // 固定残業代があるときは、給与の印を人が選ぶ。ほかの印は本文から決めない。
    assert_eq!(
        (
            aidem["VAL61"].as_str(),
            aidem["VAL62"].as_str(),
            aidem["VAL57"].as_str()
        ),
        ("", "", "")
    );
    assert!(fields["VAL61"].checks[0].contains("条件があります"));
    assert_eq!(aidem["VAL70"], "");

    let (air, _) = made("airwork", &s);
    for (key, want) in [
        ("job_type", "4"),
        ("salary_form", "04"),
        ("salary_display_method", "01"),
        ("minimum_salary", "250000"),
        ("maximum_salary", "300000"),
        ("minimum_fixed_overtime_hour", "20"),
        ("minimum_fixed_overtime_pay", "30000"),
        ("working_location_prefecture_jis_cd", "12"),
        ("working_location_building_name", "見本町1-2-3"),
        ("smoking_section_type", "02"),
        ("working_style", "02"),
        ("social_insurance_health", "1"),
        ("personal", "普通自動車免許（AT限定可）"),
    ] {
        assert_eq!(air[key], want, "{key}");
    }
}

#[test]
fn undecidable_items_stay_blank_with_a_reason() {
    let mut s = source();
    s.row.insert("雇用形態".into(), "職業紹介".into());
    s.row.insert("受動喫煙対策".into(), "屋内禁煙".into());
    s.row
        .insert("試用・研修の詳細情報".into(), "入社後に相談".into());
    s.row.insert("給与形態".into(), "完全歩合制".into());
    s.row.remove("基本給与 最小");
    s.address.clear();
    let (_, air) = made("airwork", &s);
    for key in [
        "job_type",
        "occupation_id_1",
        "smoking_section_type",
        "salary_form",
        "minimum_salary",
        "salary_display_method",
        "fixed_overtime_type",
        "is_probationary_period",
        "age_limit",
        "job_assignment_system",
        "working_location_building_name",
        "contact_email",
    ] {
        assert!(
            air[key].value.is_empty() && !air[key].checks.is_empty(),
            "{:?}",
            air[key]
        );
    }
    let (_, aidem) = made("aidem", &s);
    for key in ["雇用形態コード", "給与種別", "応募種別", "給与下限"] {
        assert!(
            aidem[key].value.is_empty() && !aidem[key].checks.is_empty(),
            "{:?}",
            aidem[key]
        );
    }
    // 職種は元の求人名を入れて、画面の一覧から選ぶときに確かめてもらう。
    assert!(!aidem["職種コード"].checks.is_empty());
    let (_, jmty) = made("jmty", &s);
    assert!(jmty["category"].value.is_empty() && !jmty["category"].checks.is_empty());
    // 「なし」と書いてある保険を「あり」にしない。
    s.row
        .insert("自由項目2の内容".into(), "健康保険なし\n雇用保険".into());
    let (_, air) = made("airwork", &s);
    for key in ["social_insurance_health", "social_insurance_ei"] {
        assert_eq!(air[key].value, "");
        assert!(
            ["健康保険なし", "雇用保険"]
                .iter()
                .all(|w| air[key].checks[0].contains(w)),
            "{key}"
        );
    }
}

#[test]
fn edits_are_checked_against_the_source_and_the_medium() {
    let s = source();
    let check = |medium: &str, key: &str, value: &str| {
        let mut values = initial_values(medium, &s).unwrap();
        values.insert(key.into(), value.into());
        let fields = review(medium, &s, &values, &ng()).unwrap();
        fields
            .into_iter()
            .find(|f| f.key == key)
            .unwrap()
            .checks
            .join("|")
    };
    assert!(check("aidem", "給与下限", "260000").contains("写した値を変えています"));
    assert!(check("aidem", "VAL03", "荷物を1日500個仕分けます。").contains("元の求人に無い数字"));
    assert!(check("aidem", "VAL02", "女性歓迎の仕分け").contains("求人に使えない表現"));
    assert!(check("aidem", "VAL35", &"あ".repeat(501)).contains("500字までのところ、501字"));
    assert!(check("aidem", "VAL02", "仕分け😀").contains("使えないことがある文字：😀"));
    assert!(check("aidem", "掲載開始日", "2026-1-5").contains("2026/01/15"));
    assert!(check("airwork", "title", "【急募】仕分け").contains("使えない記号：【】"));
    assert!(check("airwork", "title", "").contains("空"));
    assert!(check("airwork", "age_limit", "9").contains("選べる値ではありません"));
    assert!(check("airwork", "description", "仕分け").contains("変更の範囲"));
    assert!(check("jmty", "body", "くわしくは https://example.test へ").contains("リンク"));
    assert!(check("jmty", "body", "電話 03-0000-0000").contains("連絡先"));
    // 文章でも、変えたら元の文と見比べてもらう。
    assert_eq!(
        check("aidem", "VAL02", "倉庫の仕分けスタッフ"),
        "元の求人の文から変えています。元の文と見比べてください。"
    );
}

#[test]
fn files_keep_the_official_columns_and_values() {
    let s = source();
    let values = initial_values("airwork", &s).unwrap();
    let txt = String::from_utf8(export("airwork", "txt", &values).unwrap().bytes).unwrap();
    let rows: Vec<csv::StringRecord> = csv::ReaderBuilder::new()
        .delimiter(b'\t')
        .has_headers(false)
        .from_reader(txt.as_bytes())
        .records()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        (rows.len(), rows[0].len(), &rows[0][0]),
        (2, 270, "求人番号(job_offer_id)")
    );
    assert_eq!((&rows[1][0], &rows[1][4], &rows[1][65]), ("", "4", "04"));
    let xlsx = export("airwork", "xlsx", &values).unwrap();
    use calamine::Reader;
    let mut book = calamine::Xlsx::new(std::io::Cursor::new(xlsx.bytes)).unwrap();
    let range = book.worksheet_range("Sheet1").unwrap();
    // 「04」が数字の 4 にならない。
    assert_eq!(
        range.get((1, 65)),
        Some(&calamine::Data::String("04".into()))
    );
}

/// 項目の内部名は、書き出す列に必ずある（無いと値が黙って落ちる）。
#[test]
fn every_field_has_a_column_and_a_unique_key() {
    for (medium, columns) in [("airwork", airwork::columns())] {
        let names: BTreeSet<&str> = columns.iter().map(|(_, k)| *k).collect();
        assert_eq!(names.len(), columns.len());
        let fields = (super::medium(medium).unwrap().fields)();
        let keys: BTreeSet<&str> = fields.iter().map(|f| f.key).collect();
        assert_eq!(keys.len(), fields.len());
        assert!(keys.is_subset(&names), "{:?}", keys.difference(&names));
    }
}

/// 転載作業の部品の README にある見本と同じ指紋になる。
#[test]
fn content_hash_matches_the_posting_tool() {
    let field = |key: &str, value: &str, checks: &[&str]| TransferField {
        value: value.into(),
        key: key.into(),
        checks: checks.iter().map(|c| (*c).into()).collect(),
        stops: Vec::new(),
        ..review("jmty", &source(), &Row::new(), &ng()).unwrap()[0].clone()
    };
    let draft = TransferDraft {
        medium: "airwork".into(),
        medium_name: String::new(),
        notes: Vec::new(),
        files: Vec::new(),
        source_listing_id: "1001".into(),
        source_hrh_id: String::new(),
        source_name: String::new(),
        source_findings: vec!["元の点検".into()],
        fields: vec![
            field("title", "配送\n\"見本\"", &["確かめる"]),
            field("job_type", "4", &[]),
            field("subtitle", "", &[]),
        ],
        account: Some(Account {
            client_code: "900001".into(),
            login_id: "b".into(),
            login_note: "指紋に入らない".into(),
        }),
        account_checks: Vec::new(),
        confirmation: None,
        confirmation_expired: false,
        source_customer: None,
        created_by: String::new(),
        created_at: String::new(),
        updated_by: String::new(),
        updated_at: String::new(),
    };
    let account = |login_id: &str, job_ids: &[&str]| CustomerAccount {
        login_id: login_id.into(),
        job_ids: job_ids.iter().map(|j| (*j).into()).collect(),
    };
    let customer = Customer {
        company_id: "C1".into(),
        airwork: vec![account("a", &[]), account("b", &["10", "9"])],
    };
    assert_eq!(
        content_hash(
            &draft,
            &customer,
            "a@example.com",
            "2026-12-22T10:00:00.123456Z"
        ),
        "eb42d7bcc4d9d1922e12674364054d4aa83171889fe55e60f660004164a5121d"
    );
}

#[test]
fn a_confirmation_lasts_seven_days() {
    let now = "2026-12-22T10:00:00Z".parse().unwrap();
    assert!(!confirmation_expired("2026-12-15T10:00:00Z", now));
    assert!(confirmation_expired("2026-12-15T09:59:59Z", now));
    assert!(confirmation_expired("2026-12-22T10:00:00", now)); // 時差が無い
}

#[test]
fn choices_that_need_more_items_say_so() {
    let s = source();
    let mut values = initial_values("airwork", &s).unwrap();
    values.insert("job_assignment_system".into(), "02".into());
    let fields = review("airwork", &s, &values, &ng()).unwrap();
    let checks = |key: &str| {
        fields
            .iter()
            .find(|f| f.key == key)
            .unwrap()
            .checks
            .join("|")
    };
    assert!(checks("seconded_company").contains("この項目が要ります"));
    assert_eq!(checks("age_limit_reason"), "");
}

#[tokio::test]
async fn shortening_never_adds_numbers_and_never_touches_facts() {
    assert!(can_shorten("aidem", "VAL03"));
    assert!(
        !can_shorten("aidem", "VAL25")
            && !can_shorten("airwork", "minimum_salary")
            && !can_shorten("aidem", "契約ID")
    );
    let text =
        "荷物を行き先ごとに仕分けます。1日2回の休憩があります。重い物は機械で運ぶので安心です。";
    let ok = shorten(text, 20, &ng(), |prompt| async move {
        assert!(prompt.contains("20字以内"));
        Ok("荷物の仕分け。1日2回の休憩。".to_owned())
    })
    .await;
    assert_eq!(ok, Ok("荷物の仕分け。1日2回の休憩。".to_owned()));
    // 元に無い数字・長すぎる答えは、2 回試しても通らなければ使わない。
    let mut calls = 0;
    let bad = shorten(text, 20, &ng(), |_| {
        calls += 1;
        async { Ok("1日300個を仕分け。".to_owned()) }
    })
    .await;
    assert!(bad.unwrap_err().iter().any(|i| i.contains("300")));
    assert_eq!(calls, 2);
}

#[test]
fn rikurozi_uses_the_54_columns_and_never_publishes_by_itself() {
    let mut s = source();
    let (values, fields) = made("rikurozi", &s);
    assert_eq!(values["勤務時間"], s.get("勤務時間"));
    assert_eq!(values["給与下限"], "250000");
    assert!(values["職務内容"].contains(s.get("仕事内容")));
    assert_eq!(values["都道府県"], "千葉県");
    // 公開・店舗から取る住所は、分からなければ空欄で要確認。
    for key in ["公開", "勤務先名", "郵便番号"] {
        assert_eq!(values[key], "", "{key}");
        assert!(!fields[key].checks.is_empty(), "{key}");
    }
    // 「公開」は「いいえ」だけが通る。空・「はい」・見慣れない値は、直すまで確認できない。
    for value in ["", " ", "はい", "いいえ ", "公開", "0", "false", "いいえ"] {
        let mut values = values.clone();
        values.insert("公開".into(), value.into());
        let fields = review("rikurozi", &s, &values, &ng()).unwrap();
        let field = fields.iter().find(|f| f.key == "公開").unwrap();
        assert_eq!(field.stops.is_empty(), value == "いいえ", "{value:?}");
        assert_eq!(field.checks.is_empty(), value == "いいえ", "{value:?}");
    }
    // 店舗一覧が無ければ、求人票の住所の町名と番地をそのまま使う。
    assert_eq!(values["番地・建物"], "見本町1-2-3");
    assert!(fields["番地・建物"].checks.is_empty() && fields["町域"].checks.is_empty());
    let file = export("rikurozi", "csv", &values).unwrap();
    let mut csv = csv::Reader::from_reader(&file.bytes[3..]);
    let head = csv.headers().unwrap().clone();
    assert!(head.iter().eq(media::MEDIA_COLUMNS));
    let record = csv.records().next().unwrap().unwrap();
    for key in values.keys() {
        let at = head.iter().position(|h| h == key).expect("列にある項目");
        assert_eq!(record[at].replace("\r\n", "\n"), values[key], "{key}");
    }
    // 店舗一覧があればその値を使い、日付に化けた番地は知らせる。
    s.store = Some(media::Store {
        name: "見本センター_12".into(),
        zip: "1234567".into(),
        prefecture: "千葉県".into(),
        city: "見本市".into(),
        banchi: "2001-8-3".into(),
        ..Default::default()
    });
    let (values, fields) = made("rikurozi", &s);
    assert_eq!(values["勤務先名"], "見本センター");
    assert_eq!(values["郵便番号"], "123-4567");
    assert!(fields["番地・建物"].checks.join("").contains("日付の形"));
}

#[test]
fn the_store_list_is_read_in_the_exported_encoding() {
    let text = "店舗id,店舗名,郵便番号,都道府県,市区町村,町名,番地\n7,見本店,30029,北海道,見本市,見本町,1-2\n";
    let (bytes, _, _) = encoding_rs::SHIFT_JIS.encode(text);
    let found = media::find_store(&bytes, "7").unwrap().unwrap();
    assert_eq!(
        (found.name.as_str(), found.banchi.as_str()),
        ("見本店", "1-2")
    );
    // 書き出しで落ちた頭の 0 を戻す。
    assert_eq!(media::zip(&found.zip), "003-0029");
    assert!(media::find_store(&bytes, "8").unwrap().is_none());
}

/// 元の求人のどの列も、値か要確認の文のどこかに必ず出る（黙って落ちない）。
#[test]
fn no_source_column_is_dropped_without_a_word() {
    let mut s = Source {
        listing_id: "1001".into(),
        prefecture: "千葉県".into(),
        ..Default::default()
    };
    for (i, column) in HRHACKER_COLUMNS.iter().enumerate() {
        s.row.insert((*column).into(), format!("しるし{i:03}です"));
    }
    s.row
        .insert("自由項目1のタイトル".into(), "契約期間".into());
    s.row
        .insert("自由項目2のタイトル".into(), "休日（夏季のみ）".into());
    s.row.insert("自由項目2の内容".into(), "夏の休み7日".into());
    for (id, _) in media() {
        let (values, fields) = made(id, &s);
        let mut all: Vec<String> = values.values().cloned().collect();
        all.extend(fields.values().flat_map(|f| f.checks.clone()));
        all.extend(source_findings(id, &s));
        let all = all.join("\n");
        for (column, value) in &s.row {
            if !NOT_CONDITIONS.contains(&column.as_str()) {
                assert!(all.contains(value.as_str()), "{id} {column}");
            }
        }
    }
}
#[test]
fn trial_pay_and_loose_overtime_stay_in_every_medium() {
    let mut s = source();
    for (k, v) in [
        ("試用・研修期の給与のタイプ", "時給"),
        ("試用・研修期の基本給与 最小", "1300"),
        ("試用・研修期の固定残業代", "10000"),
        ("試用・研修時の雇用条件", "2"),
        ("固定残業代", "約3万円"),
        ("条件付き給与1 条件", "夜勤の手当は別に相談"),
    ] {
        s.row.insert(k.into(), v.into());
    }
    for (id, _) in media() {
        let (values, _) = made(id, &s);
        let all = values.values().cloned().collect::<Vec<_>>().join("\n");
        for want in [
            "試用・研修期の給与：時給 1,300円〜",
            "試用・研修期の固定残業代：10,000円",
            "固定残業代：約3万円（20時間分）",
            "夜勤の手当は別に相談",
        ] {
            assert!(all.contains(want), "{id} {want}");
        }
        // 番号だけの値は意味を決めつけず、元の値のまま知らせる。
        assert!(source_findings(id, &s)
            .contains(&"写していない元の項目　試用・研修時の雇用条件：2".to_owned()));
    }
    // 専用の欄の無いメリットと補足は、見出しを付けて仕事内容に続ける。
    for (id, key) in [("airwork", "description"), ("rikurozi", "職務内容")] {
        let text = &made(id, &s).0[key];
        assert!(text.contains("【1日の流れ】\n8:00 朝礼"), "{id}");
        assert!(
            text.contains("【メリット】\n・制服貸与\n・食堂あり"),
            "{id}"
        );
    }
    s.row
        .insert("画像1".into(), "https://img.example.test/1.jpg".into());
    assert!(source_findings("airwork", &s)
        .join("\n")
        .contains("画像（1枚）：https://img.example.test/1.jpg"));
}
/// 選択肢は、意味が同じと言い切れる短い文のときだけ入る。
#[test]
fn choices_are_filled_only_from_exact_words() {
    let pick = |column: &str, text: &str, key: &str| {
        let mut s = source();
        s.row.insert(column.into(), text.into());
        let (values, fields) = made("airwork", &s);
        let quoted = fields[key].checks.join("");
        assert!(
            !values[key].is_empty() || !quoted.is_empty(),
            "{key} {text}"
        );
        values[key].clone()
    };
    for (text, want) in [
        ("敷地内禁煙", "01"),
        ("敷地内全面禁煙。", "01"),
        ("敷地内禁煙（喫煙所あり）", ""),
        ("原則敷地内禁煙（一部喫煙可）", ""),
        ("屋内禁煙", ""),
        ("屋外に喫煙所あり", "02"),
        ("屋外に喫煙所はありません", ""),
    ] {
        assert_eq!(
            pick("受動喫煙対策", text, "smoking_section_type"),
            want,
            "{text}"
        );
    }
    for (text, health, employment) in [
        ("社会保険完備", "1", "1"),
        ("■健康保険・厚生年金・雇用保険・労災保険", "1", "1"),
        ("雇用保険・労災保険", "", "1"),
        (
            "雇用保険・労災保険のみ。健康保険と厚生年金の加入はありません",
            "",
            "",
        ),
        ("国民健康保険に加入している方も歓迎", "", ""),
        ("社会保険完備（週30時間以上勤務の方のみ）", "", ""),
        ("社会保険完備\n※週30時間以上勤務の方", "", ""),
    ] {
        assert_eq!(
            pick("自由項目2の内容", text, "social_insurance_health"),
            health,
            "{text}"
        );
        assert_eq!(
            pick("自由項目2の内容", text, "social_insurance_ei"),
            employment,
            "{text}"
        );
    }
    for (text, want) in [
        ("シフト制\n8:00〜17:00", "02"),
        ("シフト制ではありません。8:00〜17:00", ""),
        ("固定時間制\nシフト制", ""),
    ] {
        assert_eq!(pick("勤務時間", text, "working_style"), want, "{text}");
    }
    // 読めない上限があるのに「下限を指定する」に決めない。
    assert_eq!(pick("基本給与 最大", "30万", "salary_display_method"), "");
    let mut s = source();
    s.row.insert("給与形態".into(), "年俸".into());
    assert_eq!(made("aidem", &s).0["給与種別"], "");
}
/// 転載作業の部品（check.py の MUST_WRITE など）が空欄で止める項目は、ここでも確認の前に止まる。
#[test]
fn blank_required_items_and_banned_words_must_be_fixed() {
    let s = source();
    let stops = |key: &str, value: &str, with: &[(&str, &str)]| {
        let mut values = initial_values("airwork", &s).unwrap();
        for (k, v) in with.iter().chain(&[(key, value)]) {
            values.insert((*k).into(), (*v).into());
        }
        let fields = review("airwork", &s, &values, &ng()).unwrap();
        let f = fields.into_iter().find(|f| f.key == key).unwrap();
        assert!(f.stops.iter().all(|c| f.checks.contains(c)));
        f.stops.join("|")
    };
    for key in [
        "job_type",
        "title",
        "occupation_id_1",
        "description",
        "remote_flg",
        "job_assignment_system",
        "personal",
        "age_limit",
        "gender_restrictions",
        "salary_form",
        "salary_display_method",
        "minimum_salary",
        "fixed_overtime_type",
        "commuting_allowance_type",
        "others_allowance_type",
        "working_style",
        "working_hours_display_method",
        "is_probationary_period",
        "contact_email",
        "entry_form_type",
        "smoking_section_type",
        "working_time_supplement",
        "holiday",
        "social_insurance_health",
        "social_insurance_wp",
        "social_insurance_ei",
        "social_insurance_wc",
        "working_location_id_jp",
        "working_location_postcode",
        "working_location_prefecture_jis_cd",
        "working_location_prefecture",
        "working_location_city_area",
        "working_location_building_name",
    ] {
        assert!(
            !stops(key, "", &[("remote_flg", "0")]).is_empty() || key == "remote_flg",
            "{key}"
        );
    }
    assert!(!stops("remote_flg", "", &[]).is_empty());
    // 契約の期間は、正社員のほかは空のまま進めない。正社員は人が見れば進める。
    assert_eq!(stops("contract_renewal_period", "", &[]), "");
    assert!(!stops("contract_renewal_period", "", &[("job_type", "5")]).is_empty());
    // 転載作業の部品は「使えない表現」という言葉のある要確認を見て登録を止める。言葉を変えない。
    let banned = stops("title", "女性歓迎の仕分け 月給500,000円", &[]);
    assert!(banned.contains("使えない表現"), "{banned}");
    assert!(!stops("age_limit", "9", &[]).is_empty());
    assert!(!stops(
        "salary_supplement",
        "手当あり",
        &[("fixed_overtime_type", "03")]
    )
    .is_empty());
    assert!(!stops(
        "probationary_period_supplement",
        "3か月",
        &[("probationary_salary", "02")]
    )
    .is_empty());
    assert!(stops("minimum_salary", "25", &[]).contains("桁"));
    // 写した値を変えただけなら、見れば進める。
    assert_eq!(stops("minimum_salary", "260000", &[]), "");
}
#[test]
fn a_changed_text_shows_what_was_lost() {
    let notes = change_notes(
        "夜勤なし。残業はありません。月給に固定残業代20時間分を含みます。",
        "夜勤あり。残業あり。月給です。",
    )
    .join("\n");
    for want in [
        "消えた数字：20",
        "夜勤なし",
        "残業はありません",
        "無かった条件の言葉：夜勤あり、残業あり",
    ] {
        assert!(notes.contains(want), "{want}: {notes}");
    }
    assert!(change_notes("夜勤なし。1日8時間", "1日8時間、夜勤なし").is_empty());
}
#[test]
fn conditions_are_never_given_to_the_ai() {
    for (id, _) in media() {
        for f in (super::medium(id).unwrap().fields)() {
            if f.kind == Kind::Text {
                for word in [
                    "勤務時間",
                    "休日",
                    "福利厚生",
                    "待遇",
                    "試用",
                    "保険",
                    "給与",
                    "資格",
                    "受動喫煙",
                    "補足",
                ] {
                    assert!(
                        !f.from.contains(word) && !f.label.contains(word),
                        "{id} {}",
                        f.key
                    );
                }
            }
        }
    }
}
#[test]
fn an_address_without_a_lot_number_is_asked() {
    let mut s = source();
    for address in [
        "千葉県見本市",
        "千葉県見本市見本町",
        "千葉県見本市見本町２丁目",
    ] {
        s.address = address.into();
        for (id, key) in [
            ("aidem", "VAL10"),
            ("jmty", "place"),
            ("airwork", "working_location_building_name"),
        ] {
            assert!(
                made(id, &s).1[key].checks.join("").contains("番地"),
                "{id} {address}"
            );
        }
    }
}
/// 画面に 1 件ずつ入れる媒体の一覧は、画面で選ぶ名前を出し、空の項目を出さない。
#[test]
fn entries_are_what_a_person_types_into_the_screen() {
    let s = source();
    let values = initial_values("aidem", &s).unwrap();
    let list = entries("aidem", &values);
    let text = |label: &str| list.iter().find(|e| e.label == label).map(|e| &*e.text);
    assert_eq!(text("給与の種類"), Some("月給"));
    assert_eq!(text("雇用形態（画面の一覧から選ぶ）"), Some("正社員"));
    assert_eq!(text("掲載フラグ"), Some("非掲載"));
    assert!(list.iter().all(|e| !e.text.is_empty()));
    // 画面では表示名で印を付けるので、同じ名前が 2 つあってはならない。
    let names: BTreeSet<&str> = list.iter().map(|e| &*e.label).collect();
    assert_eq!(names.len(), list.len());
    assert_eq!(text("掲載開始日"), None);
    // ジモティーの「内容」は 1 つの欄なので、1 つにつなぐ。
    let values = initial_values("jmty", &s).unwrap();
    let list = entries("jmty", &values);
    let body: Vec<_> = list.iter().filter(|e| e.label.contains("内容")).collect();
    assert_eq!((body.len(), &*body[0].label), (1, "内容"));
    assert_eq!(
        body[0].text,
        format!(
            "{}\n\n{}",
            values["body"].trim(),
            values["conditions"].trim()
        )
    );
    // Excel も同じ中身。ファイルで取り込む媒体には一覧を出さない。
    use calamine::Reader;
    let file = export("jmty", "xlsx", &values).unwrap();
    let mut book = calamine::Xlsx::new(std::io::Cursor::new(file.bytes)).unwrap();
    let range = book.worksheet_range("Sheet1").unwrap();
    assert_eq!(range.height(), list.len() + 1);
    assert!(entries("airwork", &initial_values("airwork", &s).unwrap()).is_empty());
    assert!(entries("rikurozi", &initial_values("rikurozi", &s).unwrap()).is_empty());
}
/// 番号で入れる決まりだったときの案は、そのまま確認できない。
#[test]
fn aidem_choices_are_names_not_numbers() {
    let s = source();
    for key in ["職種コード", "雇用形態コード", "勤務地コード", "応募種別"] {
        let mut values = initial_values("aidem", &s).unwrap();
        for (value, stopped) in [("13104", true), ("１", true), ("電話と応募フォーム", false)]
        {
            values.insert(key.into(), value.into());
            let fields = review("aidem", &s, &values, &ng()).unwrap();
            let f = fields.iter().find(|f| f.key == key).unwrap();
            assert_eq!(
                f.stops.iter().any(|c| c.contains("番号ではなく")),
                stopped,
                "{key} {value}"
            );
        }
    }
}
#[test]
fn a_changed_source_is_reported_item_by_item() {
    let before = source();
    let mut after = source();
    assert!(source_changes(&before, &after).is_empty());
    after.row.insert("基本給与 最小".into(), "240000".into());
    after.row.remove("メリット");
    let changes = source_changes(&before, &after);
    assert_eq!(changes.len(), 2);
    assert!(changes.contains(&SourceChange {
        label: "基本給与 最小".into(),
        before: "250000".into(),
        after: "240000".into(),
    }));
}

#[test]
fn rikurozi_keeps_the_pay_conditions_and_adds_nothing() {
    let mut s = source();
    for (k, v) in [
        ("条件付き給与1 条件", "深夜勤務"),
        ("条件付き給与1 最小給与", "1500"),
        ("受動喫煙についての補足情報", "喫煙所は駐車場の横"),
    ] {
        s.row.insert(k.into(), v.into());
    }
    let (values, fields) = made("rikurozi", &s);
    for want in [
        "固定残業代：30,000円（20時間分）",
        "深夜勤務：1,500円",
        "■賞与：年2回",
    ] {
        assert!(values["給与備考"].contains(want), "{want}");
    }
    assert!(values["受動喫煙防止措置事項"].contains("喫煙所は駐車場の横"));
    // 元に「変更なし」とあるのに、逆の条件を足さない。
    assert!(values["職務内容"].contains(s.get("仕事内容")));
    assert_eq!(values["職務内容"].matches("変更の範囲").count(), 1);
    assert!(fields["職務内容"].checks.is_empty());
    s.row.insert("仕事内容".into(), "荷物の仕分け".into());
    let (values, fields) = made("rikurozi", &s);
    assert!(values["職務内容"].contains("荷物の仕分け"));
    assert!(fields["職務内容"].checks.join("").contains("変更の範囲"));
    // 条件は事実なので AI に渡さず、変えたら知らせる。
    for key in [
        "試用期間",
        "休日・休暇",
        "福利厚生",
        "加入保険",
        "給与備考",
        "必要資格について",
    ] {
        assert!(!can_shorten("rikurozi", key), "{key}");
        let mut values = values.clone();
        if values[key].is_empty() {
            continue;
        }
        values.insert(key.into(), format!("{key}あり"));
        let fields = review("rikurozi", &s, &values, &ng()).unwrap();
        let field = fields.iter().find(|f| f.key == key).unwrap();
        assert!(
            field.checks.join("").contains("写した値を変えています"),
            "{key}"
        );
    }
}
#[test]
fn rikurozi_asks_about_store_and_employment_differences() {
    let mut s = source();
    s.row.insert("雇用形態".into(), "職業紹介（正社員）".into());
    s.store = Some(media::Store {
        name: "見本モール109".into(),
        prefecture: "東京都".into(),
        city: "見本区".into(),
        banchi: "2001-8-3".into(),
        ..Default::default()
    });
    let (mut values, fields) = made("rikurozi", &s);
    // 職業紹介の求人は、かっこの中の雇用形態を写し、人に聞かない。
    assert_eq!(values["雇用形態"], "正社員");
    assert!(fields["雇用形態"].checks.is_empty());
    assert!(fields["都道府県"].checks.join("").contains("千葉県"));
    assert!(fields["市区町村"].checks.join("").contains("見本市"));
    assert!(fields["勤務先名"].checks.join("").contains("見本モール109"));
    // 人が正しい番地に直したら、日付の形という要確認は消える。
    assert!(fields["番地・建物"].checks.join("").contains("日付の形"));
    values.insert("番地・建物".into(), "8-3".into());
    let fields = review("rikurozi", &s, &values, &ng()).unwrap();
    let lot = fields.iter().find(|f| f.key == "番地・建物").unwrap();
    assert!(!lot.checks.join("").contains("日付の形"));
}
/// 元の求人の `column` を `text` にしたときの、AirWork の項目の値。空なら要確認の文が必ずある。
fn picked(column: &str, text: &str, key: &str) -> String {
    let mut s = source();
    // 固定残業代は、給与補足の書き方だけで決まる形にする。
    s.row.remove("固定残業代");
    s.row.remove("想定残業時間");
    s.row.insert(column.into(), text.into());
    let (values, fields) = made("airwork", &s);
    assert!(
        !values[key].is_empty() || !fields[key].checks.is_empty(),
        "{key} {text}"
    );
    values[key].clone()
}
/// 選択肢の言葉のあとに付く、条件・例外・対象を限る書き方。
const LIMITS: &[&str] = &[
    "、週30時間以上の方のみ",
    "\nただし週30時間以上の方のみ",
    "・加入条件あり",
    "\n試用期間中は除く",
    "\n試用期間中は加入なし",
    "（正社員のみ）",
    "\n（契約社員は対象外）",
    "\n※一部の職種を除く",
    "\n*勤務日数による",
    "。但し、管理職は別",
    "，入社半年後から",
    "\n\n対象：フルタイムの方",
    "／短時間の方は不可",
    "\n・法定の基準に準ずる",
    "、応相談",
    "\n会社の規定により異なる",
    "、原則",
    "\n勤務時間に応じて変わります",
    "\n配属先による",
    "\nパートは適用されません",
    "、2か月目から",
    "\n６５歳未満の方",
    "\n詳細は面接で",
    "、それ以外の方は別途説明",
    "\n該当者だけ",
    "\n店舗ごとに確認してください",
    "\nオーナーの判断",
];
#[test]
fn a_condition_anywhere_in_the_item_leaves_the_choice_to_a_person() {
    assert!(LIMITS.len() >= 20);
    for (column, word, key, code) in [
        (
            "自由項目2の内容",
            "社会保険完備",
            "social_insurance_health",
            "1",
        ),
        (
            "自由項目2の内容",
            "社会保険完備",
            "social_insurance_wp",
            "1",
        ),
        (
            "自由項目2の内容",
            "社会保険完備",
            "social_insurance_ei",
            "1",
        ),
        (
            "自由項目2の内容",
            "社会保険完備",
            "social_insurance_wc",
            "1",
        ),
        ("給与補足", "固定残業代なし", "fixed_overtime_type", "01"),
        ("勤務時間", "固定時間制", "working_style", "01"),
        ("受動喫煙対策", "敷地内禁煙", "smoking_section_type", "01"),
        ("試用・研修の有無", "あり", "is_probationary_period", "02"),
        ("雇用形態", "正社員", "job_type", "4"),
        ("給与形態", "月給", "salary_form", "04"),
    ] {
        assert_eq!(picked(column, word, key), code, "{key}");
        for limit in LIMITS {
            let text = format!("{word}{limit}");
            assert_eq!(picked(column, &text, key), "", "{key} {text:?}");
        }
    }
    // 賞与・昇給・交通費は、書き方によらず人が選ぶ。
    for text in [
        "賞与あり",
        "昇給あり",
        "交通費全額支給",
        "交通費支給、上限あり",
    ] {
        for key in ["commuting_allowance_type", "others_allowance_type"] {
            assert_eq!(picked("自由項目2の内容", text, key), "", "{text}");
        }
        let mut s = source();
        s.row.insert("自由項目2の内容".into(), text.into());
        let aidem = made("aidem", &s).0;
        for key in ["VAL30", "VAL78", "VAL70"] {
            assert_eq!(aidem[key], "", "{text}");
        }
    }
}
/// 条件がほかの項目に書いてあるときも、選択肢を決めない。
#[test]
fn a_condition_in_another_item_also_leaves_the_choice_to_a_person() {
    for (column, text, key) in [
        (
            "試用・研修の詳細情報",
            "試用期間中は社会保険に入れません",
            "social_insurance_health",
        ),
        (
            "自由項目4の内容",
            "加入条件：週30時間から",
            "social_insurance_ei",
        ),
        (
            "自由項目4の内容",
            "駐車場の横に喫煙所",
            "smoking_section_type",
        ),
        ("自由項目4の内容", "繁忙期はシフト制", "working_style"),
        ("試用・研修期の固定残業代", "10000", "fixed_overtime_type"),
    ] {
        let mut s = source();
        s.row.remove("固定残業代");
        s.row.remove("想定残業時間");
        s.row.insert("給与補足".into(), "固定残業代なし".into());
        s.row
            .insert("勤務時間".into(), "固定時間制\n8:00〜17:00".into());
        assert_ne!(made("airwork", &s).0[key], "", "{key}");
        s.row.insert(column.into(), text.into());
        assert_eq!(made("airwork", &s).0[key], "", "{key} {text}");
    }
    for (kind, detail, want) in [("なし", "", "01"), ("なし", "3か月", "")] {
        let mut s = source();
        s.row.insert("試用・研修の有無".into(), kind.into());
        s.row.insert("試用・研修の詳細情報".into(), detail.into());
        assert_eq!(made("airwork", &s).0["is_probationary_period"], want);
    }
    // 勤務時間の残りが時刻と休憩だけなら決めてよい。交替の勤務は決めない。
    assert_eq!(
        picked(
            "勤務時間",
            "固定時間制\n8:00〜17:00（休憩60分）\n実働8時間",
            "working_style"
        ),
        "01"
    );
    assert_eq!(
        picked(
            "勤務時間",
            "固定時間制\n早番と遅番の交替勤務",
            "working_style"
        ),
        ""
    );
    // 額に条件が付く求人では「月給25万円以上」の印を付けない。
    let mut s = source();
    s.row.insert(
        "給与補足".into(),
        "経験による。試用期間中は230,000円".into(),
    );
    let (values, fields) = made("aidem", &s);
    assert_eq!(values["VAL61"], "");
    assert!(!fields["VAL61"].checks.is_empty());
}
/// 必ず書く内容が元に無ければ、どの媒体でも名前を挙げて止める。
#[test]
fn missing_required_contents_stop_every_medium() {
    for (what, columns, words) in [
        ("受動喫煙", &["受動喫煙対策"][..], &["喫煙"][..]),
        ("休日", &["自由項目1の内容"], &["休日"]),
        ("保険", &["自由項目2の内容"], &["保険"]),
        ("勤務時間", &["勤務時間"], &["勤務時間"]),
        (
            "給与",
            &[
                "給与形態",
                "基本給与 最小",
                "基本給与 最大",
                "固定残業代",
                "想定残業時間",
                "給与補足",
            ],
            &["給与"],
        ),
        (
            "試用期間",
            &["試用・研修の有無", "試用・研修の詳細情報"],
            &["試用"],
        ),
        (
            "仕事内容",
            &["仕事内容", "キャッチコピー"],
            &["仕事", "職務"],
        ),
    ] {
        for (id, name) in media() {
            let stopped = |s: &Source| {
                made(id, s)
                    .1
                    .values()
                    .filter(|f| !f.stops.is_empty())
                    .any(|f| {
                        words
                            .iter()
                            .any(|w| f.label.contains(w) || f.stops.iter().any(|c| c.contains(w)))
                    })
            };
            let mut s = source();
            for c in columns {
                s.row.remove(*c);
            }
            assert!(stopped(&s), "{name} {what}");
        }
    }
    // 契約の期間は、正社員なら見れば進める。ほかの雇用形態では止める。
    for (id, name) in media() {
        let contract = |kind: &str| {
            let mut s = source();
            s.row.insert("雇用形態".into(), kind.into());
            let fields = made(id, &s).1;
            let has = |v: &[String]| v.iter().any(|c| c.contains("契約の期間"));
            (
                fields.values().any(|f| has(&f.checks)),
                fields
                    .values()
                    .any(|f| !f.stops.is_empty() && has(&f.checks)),
            )
        };
        assert_eq!(contract("正社員"), (true, false), "{name}");
        assert_eq!(contract("契約社員"), (true, true), "{name}");
    }
}
/// 国保・国民年金は会社の社会保険ではないので、どこに書いてあっても「あり」にせず元の文を添えて聞く。
#[test]
fn national_insurance_is_not_the_company_insurance() {
    const KEYS: [&str; 4] = [
        "social_insurance_health",
        "social_insurance_wp",
        "social_insurance_ei",
        "social_insurance_wc",
    ];
    for (column, text) in [
        ("自由項目4の内容", "短時間の方は国保・国民年金になります"),
        ("自由項目4の内容", "扶養内の方は国保"),
        ("自由項目4の内容", "国民年金の人もいます"),
        ("自由項目2の内容", "社会保険完備\nWワークの人は国保の補助"),
        ("自由項目2の内容", "社会保険完備\n国民年金の補助あり"),
        ("自由項目2の内容", "国保"),
        ("自由項目2の内容", "国民年金"),
        ("自由項目2の内容", "国民健康保険"),
    ] {
        let mut s = source();
        assert!(KEYS.iter().all(|k| made("airwork", &s).0[*k] == "1"));
        s.row.insert(column.into(), text.into());
        let (values, fields) = made("airwork", &s);
        for key in KEYS {
            assert_eq!(values[key], "", "{key} {text}");
            let quoted = text.lines().last().unwrap();
            assert!(
                fields[key].checks.iter().any(|c| c.contains(quoted)),
                "{key} {text}"
            );
        }
    }
}
/// 専用の欄が無い媒体では、対策の記載と読める文だけを「書いてある」とみなす。
#[test]
fn only_a_real_smoking_measure_counts_as_written() {
    let stopped = |id: &str, column: &str, text: &str| {
        let mut s = source();
        s.row.remove("受動喫煙対策");
        s.row.insert(column.into(), text.into());
        made(id, &s)
            .1
            .values()
            .any(|f| f.stops.iter().any(|c| c.contains("受動喫煙")))
    };
    for id in ["aidem", "jmty"] {
        for text in [
            "喫煙所の清掃",
            "屋外の喫煙所の清掃と灰皿の片付け",
            "敷地内に喫煙所があり、その清掃をします",
            "喫煙室の設置",
            "喫煙ブースの営業",
            "分煙機の取り付け",
            "店内の禁煙席への配膳",
            "禁煙外来の受付",
            "受動喫煙対策の提案",
            "喫煙者も歓迎",
        ] {
            assert!(stopped(id, "仕事内容", text), "{id} {text}");
        }
        for text in [
            "荷物の仕分け\n屋内禁煙",
            "喫煙所の清掃\n受動喫煙対策：屋内禁煙",
            "荷物の仕分けです。敷地内は全面禁煙です。",
            "屋内原則禁煙（喫煙専用室あり）",
            "屋外に喫煙所あり",
            "喫煙所はありません",
            "喫煙専用室を設置しています",
            "【受動喫煙防止措置】\n喫煙可",
            "全館禁煙",
            "禁煙",
            "屋内喫煙可",
        ] {
            assert!(!stopped(id, "仕事内容", text), "{id} {text}");
        }
        // 受動喫煙対策の列にある文は、そのまま対策の記載になる。
        for text in ["あり", "分煙", "屋内禁煙（清掃の時間を除く）"] {
            assert!(!stopped(id, "受動喫煙対策", text), "{id} {text}");
        }
    }
}
/// 試用期間が「なし」とはっきり書いてあれば、写して進める。ほかの項目と食い違うときは写さない。
#[test]
fn a_clear_no_trial_period_is_copied_and_does_not_stop() {
    let trial = |id: &str, flag: &str, detail: &str, work: &str| {
        let mut s = source();
        s.row.insert("試用・研修の有無".into(), flag.into());
        s.row.insert("試用・研修の詳細情報".into(), detail.into());
        s.row.insert("自由項目3の内容".into(), work.into());
        let (values, fields) = made(id, &s);
        let stops = fields.values().any(|f| {
            !f.stops.is_empty()
                && (f.label.starts_with("試用") || f.stops.iter().any(|c| c.contains("試用")))
        });
        let left = left_out(super::medium(id).unwrap(), &s)
            .iter()
            .any(|c| c.contains("試用・研修の有無"));
        (values, stops, left)
    };
    let written = |id: &str, values: &Row| match id {
        "aidem" => values["VAL53"].contains("試用・研修：なし"),
        "jmty" => values["conditions"].contains("【試用・研修】\nなし"),
        "airwork" => values["is_probationary_period"] == "01",
        _ => values["試用期間"] == "なし",
    };
    for (id, _) in media() {
        for flag in ["なし", "無", "無し", "試用期間なし"] {
            let (values, stops, left) = trial(id, flag, "", "8:00 朝礼");
            assert!(written(id, &values) && !stops && !left, "{id} {flag}");
        }
        for (flag, detail) in [
            ("なし", "試用期間なし"),
            ("", "試用期間はありません"),
            ("なし", "なし"),
        ] {
            assert!(
                !trial(id, flag, detail, "8:00 朝礼").1,
                "{id} {flag} {detail}"
            );
        }
        // 食い違う・はっきりしないときは「なし」と書かない。
        for (flag, detail, work) in [
            ("なし", "", "入社後に2週間の研修"),
            ("なし", "", "研修期間は時給が変わります"),
            ("なし", "", "試用期間3か月"),
            ("なし", "", "試用期間なし\nただし契約社員は3か月"),
            ("なしの場合あり", "", "8:00 朝礼"),
            ("0", "", "8:00 朝礼"),
            ("", "", "8:00 朝礼"),
        ] {
            let (values, _, _) = trial(id, flag, detail, work);
            assert!(!written(id, &values), "{id} {flag} {work}");
        }
        assert!(trial(id, "", "", "8:00 朝礼").1, "{id}");
    }
}

/// HRハッカーの求人でよくある書き方（文は作り物）。
fn agency_source() -> Source {
    let mut s = source();
    for (k, v) in [
        ("雇用形態", "職業紹介（正社員）"),
        ("仕事内容", "荷物を行き先ごとに仕分けます。"),
        ("メリット", "未経験者歓迎,主婦（夫）活躍中,固定時間制,禁煙・分煙,社会保険完備"),
        ("仕事情報補足1のタイトル", "各種変更の範囲"),
        (
            "仕事情報補足1の内容",
            "従事すべき業務の変更の範囲：会社の定める業務\n就業場所の変更の範囲：会社の定める場所\n契約期間：期間の定めなし（正社員）",
        ),
        ("固定残業代", ""),
        ("想定残業時間", ""),
        (
            "給与補足",
            "※経験・能力を考慮の上決定\n※固定残業代なし、超過分は別途全額支給いたします。\n\n【手当】\n・通勤手当（月上限2万円まで）\n・資格手当\n\n【年収例】\n・400万円／入社3年目",
        ),
        ("勤務時間", "8:30〜17:30（実働7時間45分／休憩75分）\n※月平均残業20〜25時間"),
        ("受動喫煙対策", "屋内禁煙"),
        ("受動喫煙についての補足情報", "屋外に喫煙場所あり"),
        ("自由項目1の内容", "週休2日制\n年間休日115日"),
        (
            "自由項目2の内容",
            "・社会保険完備（雇用・労災・健康・厚生年金）\n・退職金制度（勤続3年以上）\n・マイカー通勤OK\n・資格取得支援制度（全額負担）",
        ),
        ("自由項目3のタイトル", "会社概要"),
        ("自由項目3の内容", "会社名：見本物流株式会社\n設立：2001年"),
        (
            "応募後のプロセス",
            "面接1回\n※株式会社見本紹介で応募受付\n※本求人は職業紹介事業者が雇用主の依頼を受け行う職業紹介求人です。",
        ),
        ("採用予定人数", "3"),
        ("平均稼働時間", "8"),
        ("平均稼働日数", "21"),
        ("試用・研修の有無", "2"),
        ("試用・研修の詳細情報", "試用期間：3ヶ月（期間中の給与・条件の変更はありません）"),
        ("試用・研修時の雇用条件", "1"),
        ("試用・研修期の給与のタイプ", "1"),
        ("試用・研修期の平均稼働時間", "1"),
    ] {
        s.row.insert(k.into(), v.into());
    }
    s
}
/// 元に書いてあることは写し、人に聞かない。
#[test]
fn common_ways_of_writing_are_copied_without_asking() {
    let s = agency_source();
    let (air, fields) = made("airwork", &s);
    for (key, want) in [
        ("fixed_overtime_type", "01"),
        ("working_style", "01"),
        ("smoking_section_type", "02"),
        ("social_insurance_health", "1"),
        ("social_insurance_wp", "1"),
        ("social_insurance_ei", "1"),
        ("social_insurance_wc", "1"),
        ("working_hours_display_method", "02"),
        ("working_hours_hour", "7"),
        ("working_hours_minute", "45"),
        ("is_probationary_period", "02"),
        ("probationary_time", "3ヶ月"),
        ("probationary_salary", "01"),
    ] {
        assert_eq!(air[key], want, "{key} {:?}", fields[key].checks);
        assert!(fields[key].checks.is_empty(), "{key}");
    }
    assert_eq!(air["job_type"], "4");
    assert!(fields["job_type"].checks.is_empty());
    // 正社員で期間の定めが無ければ、契約更新期間は聞かない。
    assert!(fields["contract_renewal_period"].checks.is_empty());
    assert!(air["description"].contains("契約期間：期間の定めなし（正社員）"));
    for (id, _) in media() {
        let (values, fields) = made(id, &s);
        let all = values.values().cloned().collect::<Vec<_>>().join("\n");
        assert!(
            all.contains("就業場所の変更の範囲：会社の定める場所"),
            "{id}"
        );
        assert!(all.contains("面接1回"), "{id}");
        let checks: Vec<String> = fields.values().flat_map(|f| f.checks.clone()).collect();
        assert!(
            !checks.iter().any(|c| c.contains("使えない表現")),
            "{id} {checks:?}"
        );
        for word in ["変更の範囲」が", "契約の期間（", "試用期間（"] {
            assert!(!checks.iter().any(|c| c.starts_with(word)), "{id} {word}");
        }
        // 初めから入っている番号は、写していない項目として出さない。
        assert_eq!(source_findings(id, &s), Vec::<String>::new(), "{id}");
    }
    assert_eq!(made("jmty", &s).0["company"], "見本物流株式会社");
    assert_eq!(made("aidem", &s).0["掲載社名"], "見本物流株式会社");
    let rikurozi = made("rikurozi", &s).0;
    for (key, want) in [
        ("雇用期間", "期間の定めなし（正社員）"),
        ("加入保険", "・社会保険完備（雇用・労災・健康・厚生年金）"),
        ("時間外労働", "※月平均残業20〜25時間"),
        ("募集予定人数", "3名"),
    ] {
        assert_eq!(rikurozi[key], want, "{key}");
    }
}
/// 同じ項目を、条件の付いた書き方や食い違う書き方に変えると、必ず人に聞く。
#[test]
fn doubtful_ways_of_writing_are_still_asked() {
    for (column, text, key) in [
        // 保険
        (
            "自由項目2の内容",
            "社会保険完備（雇用・労災）",
            "social_insurance_health",
        ),
        (
            "自由項目2の内容",
            "社会保険（加入条件あり）",
            "social_insurance_health",
        ),
        (
            "自由項目2の内容",
            "社会保険完備（法定基準に基づき適用）",
            "social_insurance_ei",
        ),
        (
            "自由項目2の内容",
            "社会保険完備\n※上記の手当と制度は正社員のみ",
            "social_insurance_wp",
        ),
        (
            "仕事内容",
            "週30時間未満の方は社会保険に入れません",
            "social_insurance_wc",
        ),
        // 固定残業代
        (
            "給与補足",
            "※上記金額には固定残業代30,000円（20時間分）を含みます。",
            "fixed_overtime_type",
        ),
        (
            "給与補足",
            "固定残業代なし\n※月給に残業10時間分を含みます",
            "fixed_overtime_type",
        ),
        (
            "給与補足",
            "［想定残業］\n10時間 平均16,200円\n※上記給与に含みます",
            "fixed_overtime_type",
        ),
        // 勤務の形と時間
        (
            "勤務時間",
            "8:30〜17:30\nシフト制の日もあります",
            "working_style",
        ),
        (
            "勤務時間",
            "8:30〜17:30（実働8時間）\n※現場により変わる場合があります",
            "working_style",
        ),
        (
            "勤務時間",
            "早番 実働7時間\n遅番 実働8時間",
            "working_hours_display_method",
        ),
        (
            "勤務時間",
            "9:00〜18:00の間で実働4〜8時間",
            "working_hours_display_method",
        ),
        // 喫煙所
        ("受動喫煙対策", "敷地内禁煙", "smoking_section_type"),
        (
            "受動喫煙についての補足情報",
            "喫煙所あり",
            "smoking_section_type",
        ),
        (
            "受動喫煙についての補足情報",
            "屋内に喫煙所あり",
            "smoking_section_type",
        ),
        // 試用
        (
            "試用・研修の詳細情報",
            "試用期間：1〜3ヶ月（経験により短縮あり）",
            "probationary_time",
        ),
        (
            "試用・研修の詳細情報",
            "3ヶ月\n※期間中は職務手当なし、時給1,300円",
            "probationary_salary",
        ),
    ] {
        let mut s = agency_source();
        s.row.insert(column.into(), text.into());
        let (values, fields) = made("airwork", &s);
        assert_eq!(values[key], "", "{key} {text}");
        assert!(!fields[key].checks.is_empty(), "{key} {text}");
    }
    // 契約の期間と雇用形態が食い違うときは、写したうえで聞く。
    let mut s = agency_source();
    s.row
        .insert("雇用形態".into(), "職業紹介（パート・アルバイト）".into());
    let (values, fields) = made("airwork", &s);
    assert_eq!(values["job_type"], "3");
    assert!(fields["contract_renewal_period"].checks[0].contains("期間の定めなし(正社員)"));
    // 本採用と違う試用中の給与は、額と形態を写す。
    let mut s = agency_source();
    for (k, v) in [
        ("試用・研修の詳細情報", "3ヶ月"),
        ("試用・研修時の雇用条件", "2"),
        ("試用・研修期の給与のタイプ", "1"),
        ("試用・研修期の基本給与 最小", "1300"),
    ] {
        s.row.insert(k.into(), v.into());
    }
    let values = made("airwork", &s).0;
    assert_eq!(values["probationary_salary"], "02");
    assert_eq!(values["probationary_salary_form"], "01");
    assert!(values["probationary_period_supplement"].contains("時給 1,300円〜"));
    // 番号と額の桁が合わなければ、形態を決めつけない。
    s.row
        .insert("試用・研修期の基本給与 最小".into(), "210000".into());
    assert!(!made("airwork", &s).0["probationary_period_supplement"].contains("時給"));
    assert!(source_findings("airwork", &s)
        .join("")
        .contains("試用・研修期の給与のタイプ：1"));
}
/// ほかの媒体向けの文と、読めなくなった記号は、止めずに知らせる。
#[test]
fn leftovers_of_the_first_medium_are_pointed_out() {
    let mut s = agency_source();
    s.row.insert(
        "仕事内容".into(),
        "荷物の仕分け\nIndeedで求人を保存！\n? 早番：7:00〜".into(),
    );
    let f = &made("airwork", &s).1["description"];
    assert!(f.checks.iter().any(|c| c.contains("Indeedで求人を保存！")));
    assert!(f.checks.iter().any(|c| c.contains("? 早番")));
    assert!(f.stops.is_empty());
    s.row.insert(
        "仕事内容".into(),
        "興味はありますか？ 荷物の仕分けです".into(),
    );
    assert!(made("airwork", &s).1["description"].checks.is_empty());
}
/// 法律で決まる年齢と、男女を並べた書き方は、使えない表現に数えない。理由の無い年齢は止める。
#[test]
fn lawful_words_are_not_banned() {
    let stops = |text: &str| {
        let mut s = agency_source();
        s.row.insert("応募資格".into(), text.into());
        made("airwork", &s).1["personal"].stops.join("")
    };
    assert_eq!(stops("18歳以上（深夜業務があるため）"), "");
    assert_eq!(stops("・18歳以上の方\n（労働基準法による）"), "");
    assert_eq!(stops("主婦・主夫の方も活躍中"), "");
    for text in [
        "18歳以上の方",
        "35歳以上の方（深夜業務）",
        "主婦歓迎",
        "女性歓迎",
    ] {
        assert!(stops(text).contains("使えない表現"), "{text}");
    }
}
/// 定年・再雇用の年齢、家族の手当、体や財布の話は、求める人を限る表現ではない。
#[test]
fn ages_and_words_that_are_not_about_applicants_are_not_banned() {
    let stops = |column: &str, key: &str, text: &str| {
        let mut s = agency_source();
        s.row.insert(column.into(), text.into());
        made("airwork", &s).1[key].stops.join("")
    };
    for text in [
        "定年60歳、再雇用制度あり（65歳まで）",
        "・再雇用制度（上限70歳まで）",
        "・家族手当（18歳未満の子供1人につき5,000円）",
        "・家庭や子供の用事でお休み調整可",
        "・お財布に優しい社員食堂",
        "・団体長期障害所得補償保険",
    ] {
        assert_eq!(stops("自由項目2の内容", "welfare", text), "", "{text}");
    }
    assert_eq!(
        stops("応募資格", "personal", "64歳以下の方（定年が65歳のため）"),
        ""
    );
    for text in [
        "60歳以下の方（定年が65歳のため）",
        "35歳以下の方",
        "再雇用制度あり。50歳まで応募できます",
        "優しい方を歓迎",
        "子供が好きな方",
    ] {
        assert!(
            stops("応募資格", "personal", text).contains("使えない表現"),
            "{text}"
        );
    }
}
/// 会社名の見出しが無いときは、会社の紹介の始まりから取って確かめてもらう。取れないときは空のまま。
#[test]
fn company_name_is_taken_from_the_introduction() {
    let name = |title: &str, text: &str| {
        let mut s = agency_source();
        s.row.insert("自由項目3のタイトル".into(), title.into());
        s.row.insert("自由項目3の内容".into(), text.into());
        let f = &made("jmty", &s).1["company"];
        (f.value.clone(), !f.checks.is_empty())
    };
    for (title, text, want) in [
        (
            "会社概要",
            "見本運輸株式会社は、見本市の会社です。",
            "見本運輸株式会社",
        ),
        ("会社概要", "【株式会社見本】\n設立：2000年", "株式会社見本"),
        ("会社概要", "名称：見本商事株式会社", "見本商事株式会社"),
        (
            "株式会社見本について",
            "見本市で部品を作っています。",
            "株式会社見本",
        ),
    ] {
        assert_eq!(name(title, text), (want.to_owned(), true), "{title} {text}");
    }
    for text in ["見本株式会社が100%出資する製造の会社です。", "設立：2000年"]
    {
        assert_eq!(name("会社概要", text).0, "", "{text}");
    }
}
/// 保険と関係の無い待遇の注記があっても「あり」を写す。保険への注記は人に聞く。
#[test]
fn notes_on_other_benefits_do_not_hide_insurance() {
    let health = |text: &str| {
        let mut s = agency_source();
        s.row.insert("自由項目2の内容".into(), text.into());
        made("airwork", &s).1["social_insurance_health"]
            .value
            .clone()
    };
    for text in [
        "・社会保険完備\n・資格取得支援\n（技能検定 2級〜1級）\n・新任研修あり",
        "〇社会保険完備\n・ゴルフの会（年2回）",
        "・社会保険（雇用・労災・健康・厚生年金）",
    ] {
        assert_eq!(health(text), "1", "{text}");
    }
    for text in [
        "・社会保険完備\n※週20時間以上の方",
        "・社会保険完備\n・制服貸与\n\n※一部対象外あり",
        "・社会保険制度あり",
        "・社会保険完備（勤務条件による）",
    ] {
        assert_eq!(health(text), "", "{text}");
    }
}
/// アイデムの登録の画面で必須の項目は、空のまま確認できない。
#[test]
fn aidem_required_items_and_forms_must_be_fixed() {
    let s = agency_source();
    let stops = |key: &str, value: &str| {
        let mut values = initial_values("aidem", &s).unwrap();
        values.insert(key.into(), value.into());
        let fields = review("aidem", &s, &values, &ng()).unwrap();
        fields
            .into_iter()
            .find(|f| f.key == key)
            .unwrap()
            .stops
            .join("|")
    };
    for key in [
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
    ] {
        assert!(!stops(key, "").is_empty(), "{key}");
    }
    assert!(stops("IMG01_COMMENT", &"あ".repeat(201)).contains("200字"));
    assert!(stops("求人タイトル", "未経験から始める").contains("【職種名】"));
    assert!(stops("VAL10", "見本市見本町1-2").contains("都道府県"));
    assert!(stops("VAL25", "午前9時〜午後6時").contains("24 時間"));
    for value in ["1", "掲載", "非掲載ではない"] {
        assert!(!stops("掲載フラグ", value).is_empty(), "{value}");
    }
    assert!(stops("掲載フラグ", "1").contains("「非掲載」にしてください"));
    assert_eq!(stops("掲載フラグ", "0"), "");
    assert_eq!(stops("VAL10", "千葉県見本市見本町1-2"), "");
    assert!(made("aidem", &s).0["求人タイトル"].starts_with("【倉庫内の仕分けスタッフ】"));
}

/// 試用中の条件に例外・別の条件があれば、「同じ」と決めずに元の文を見せて聞く。
#[test]
fn a_trial_period_with_an_exception_is_never_the_same() {
    let asked = |note: &str, column: &str, text: &str| {
        let mut s = source();
        s.row.insert("試用・研修の詳細情報".into(), note.into());
        if !column.is_empty() {
            s.row.insert(column.into(), text.into());
        }
        let (air, fields) = made("airwork", &s);
        let field = &fields["probationary_salary"];
        if air["probationary_salary"].is_empty() {
            assert!(field.checks[0].contains(note), "{note}: {:?}", field.checks);
            assert!(field.checks[0].contains(text), "{text}: {:?}", field.checks);
            true
        } else {
            assert_eq!(air["probationary_salary"], "01");
            false
        }
    };
    for note in [
        "試用期間3か月（住宅手当は対象外、その他は本採用と同じ）",
        "試用期間3か月（条件は同じ。ただし賞与なし）",
        "試用期間3か月（給与は同じ、期間中は契約社員）",
        "試用期間3か月（夜勤なし／ほかの条件に変更なし）",
        "試用期間3か月（1か月目のみ待遇の変更あり）",
    ] {
        assert!(asked(note, "", ""), "{note}");
    }
    assert!(asked(
        "試用期間3か月（条件は同じ）",
        "給与補足",
        "・家族手当：5,000円（試用期間終了後に支給）"
    ));
    for note in [
        "試用期間3か月（条件は同じ）",
        "試用期間3か月（期間中の給与・待遇に変更はありません）",
        "試用期間3か月（条件変動なし）",
    ] {
        assert!(!asked(note, "", ""), "{note}");
    }
}
/// 手当・定年・再雇用と同じ行でも、応募できる人の年齢は止める。
#[test]
fn an_age_limit_beside_an_allowance_or_retirement_is_stopped() {
    let banned = |text: &str| {
        let mut s = source();
        s.row.insert("自由項目2の内容".into(), text.into());
        let (_, fields) = made("aidem", &s);
        fields["VAL06"]
            .stops
            .iter()
            .any(|c| c.starts_with("求人に使えない表現"))
    };
    for text in [
        "家族手当あり／35歳まで",
        "定年60歳／35歳まで",
        "再雇用制度あり。40歳以下",
        "再雇用あり 40歳まで",
        "定年あり 35歳まで",
        "35歳まで（定年60歳）",
        "家族手当：35歳まで",
        "家族手当：23歳まで",
        "家族手当（子供1名につき5,000円）／23歳まで",
        "家族手当（子は24歳まで）",
        "高校卒業〜23歳まで（各種手当あり）",
        "高校卒業〜22歳まで（各種手当あり）",
        "各種手当あり 高校卒業後23歳まで",
        "各種手当あり 高校卒業後22歳まで",
        "各種手当あり 中学卒業から23歳まで",
        "各種手当あり 中学卒業から22歳まで",
        "扶養内勤務可（23歳まで）",
        "扶養内勤務可（22歳まで）",
        "家族手当：22歳まで",
        "高校卒業後22歳まで資格手当の対象",
        "家族手当あり 22歳まで",
        "22歳まで（家族手当あり）",
        "子ども手当あり 22歳まで",
        "扶養手当あり、22歳未満の方を募集",
        "家族手当（22歳まで）35歳まで",
        "家族手当あり 23歳まで",
        "23歳まで（家族手当あり）",
        "家族手当（子供1名5,000円）／22歳まで",
        "家族手当（23歳未満の子）35歳まで",
        "手当あり。23歳未満の子を採用します",
        "扶養手当あり、23歳未満の方を募集",
        "再雇用制度あり（定年35歳／40歳まで）",
        "住宅手当（30歳まで）",
        "扶養手当あり、35歳以下の方を募集",
    ] {
        assert!(banned(text), "{text}");
    }
    for text in [
        "家族手当（子供1名につき5,000円※18歳以下）",
        "定年60歳（再雇用制度で70歳まで）",
        "再雇用制度あり（65歳まで）",
        "看護休暇（小学校就学前の子ども、6歳まで）",
        "家族手当：子ども22歳まで",
        "家族手当（23歳未満の子1人につき5,000円）",
        "扶養手当：２３歳未満の子",
        "家族手当（子ども：満23歳まで）",
        "扶養手当（23歳未満の扶養親族）",
        "扶養手当（22歳以下の扶養親族）",
        "家族手当（22歳までの子）",
        "家族手当の対象は22歳まで",
        "家族手当（23歳未満の子1人5,000円）",
        "扶養手当：配偶者10,000円、子5,000円（23歳未満）",
        "家族手当（満23歳未満のお子様）",
        "扶養手当（特定扶養親族：19歳以上23歳未満）",
        "家族手当（22歳まで）",
        "家族手当（22歳以下）",
        "扶養手当（22歳まで）1人5,000円",
        "子ども手当（22歳まで）",
        "子供手当：22歳まで月5,000円",
        "子育て手当（22歳まで、1人5,000円）",
        "家族手当：1人につき5,000円（22歳まで）",
        "家族手当：1人目10,000円、2人目5,000円（22歳まで）",
        "家族手当（22歳年度末までの子）",
        "家族手当支給対象：22歳まで",
        "家族手当（23歳未満）",
        "子ども手当あり（23歳未満）",
        "家族手当（18歳まで）",
        "子ども手当（18歳まで）",
        "家族手当：1人につき5,000円（18歳まで）",
        "扶養手当（60歳以上の父母）",
    ] {
        assert!(!banned(text), "{text}");
    }
    // まだ見分けられない書き方。直したら、上のどちらかに移す
    for (text, now) in [
        // 正しい書き方だが止まる
        ("家族手当：配偶者1万円、22歳以下5,000円", true),
        ("家族手当（子ども23歳以下）", true),
        ("扶養家族手当（23歳以下の子）", true),
        ("家族手当（子：23歳に達する年度末まで）", true),
        ("子5,000円（満23歳到達まで）", true),
        // 応募の年齢とも読めるが止まらない
        ("家族手当（子供1名5,000円）23歳まで", false),
        ("お子様がいる方も安心！各種手当あり！23歳まで", false),
        ("高校卒業〜21歳まで（各種手当あり）", false),
        ("扶養内勤務可（20歳まで）", false),
        ("各種手当あり 中学卒業から18歳まで", false),
    ] {
        assert_eq!(banned(text), now, "{text}");
    }
}
/// 職業紹介の求人は、転載先でも職業紹介として載せる（2026-12-24 オーナー決定）。
#[test]
fn placement_jobs_are_posted_as_placement() {
    const LINE: &str = "※本求人は職業紹介事業者が雇用主の依頼を受け行う職業紹介求人です。";
    // 媒体ごとの、職業紹介と書く欄。
    let places = [
        ("aidem", "VAL20"),
        ("jmty", "conditions"),
        ("rikurozi", "職務内容"),
    ];
    let checks = |fields: &BTreeMap<String, TransferField>| -> Vec<String> {
        fields.values().flat_map(|f| f.checks.clone()).collect()
    };
    let mut s = agency_source();
    // 同じ案内が 2 か所にあっても、決まった場所に 1 度だけ書く。
    s.row.insert(
        "仕事内容".into(),
        format!("荷物を行き先ごとに仕分けます。\n{LINE}"),
    );
    for (id, key) in places {
        let (mut values, fields) = made(id, &s);
        let all = values.values().cloned().collect::<Vec<_>>().join("\n");
        assert_eq!(all.matches(LINE).count(), 1, "{id}");
        assert!(
            values[key].contains(LINE) && values[key].contains("※株式会社見本紹介で応募受付"),
            "{id}"
        );
        assert!(
            !checks(&fields).iter().any(|c| c.contains("直接の募集")),
            "{id}"
        );
        // 許可番号は元の求人に無い。書く欄がある媒体では、人が書くまで止める。
        let permit = |fields: &[TransferField]| {
            let field = fields.iter().find(|f| f.key == key).unwrap();
            field.stops.iter().any(|c| c.contains("許可番号"))
        };
        let list: Vec<TransferField> = fields.values().cloned().collect();
        assert_eq!(permit(&list), ["aidem", "jmty"].contains(&id), "{id}");
        // 紹介先の会社の説明にある言葉では、書いたことにしない。
        let text = format!("{}\n事業内容：職業紹介（許可番号あり）", values[key]);
        values.insert(key.into(), text);
        assert_eq!(
            permit(&review(id, &s, &values, &ng()).unwrap()),
            ["aidem", "jmty"].contains(&id),
            "{id}"
        );
        let text = format!("{}\n紹介会社の許可番号：00-ユ-000000", values[key]);
        values.insert(key.into(), text);
        assert!(!permit(&review(id, &s, &values, &ng()).unwrap()), "{id}");
        // 設定に許可番号があれば、書く欄のある媒体に入れる。
        let mut set = s.clone();
        set.permit = Permit::from_settings("株式会社 見本紹介", "00-ユ-000000");
        let (values_set, fields_set) = made(id, &set);
        let list: Vec<TransferField> = fields_set.values().cloned().collect();
        assert!(!permit(&list), "{id}");
        assert_eq!(
            values_set[key].contains("許可番号：00-ユ-000000"),
            ["aidem", "jmty"].contains(&id),
            "{id}"
        );
        assert!(!fields_set[key].checks.iter().any(|c| c.contains("数字")));
        // 職業紹介と書いた文を消したら止める。
        values.insert(key.into(), "面接1回".into());
        let fields = review(id, &s, &values, &ng()).unwrap();
        let field = fields.iter().find(|f| f.key == key).unwrap();
        assert!(
            field.stops.iter().any(|c| c.contains("職業紹介の求人")),
            "{id}"
        );
    }
    assert_eq!(made("rikurozi", &s).0["人材紹介会社名"], "株式会社見本紹介");

    // 案内の行が無い求人は、欄から言える 1 文だけを書き、紹介会社の名前は人が入れる。
    s.row.insert("仕事内容".into(), "荷物を仕分けます。".into());
    s.row.insert("応募後のプロセス".into(), "面接1回".into());
    for (id, key) in places {
        assert!(made(id, &s).0[key].contains("職業紹介求人です"), "{id}");
    }
    let (values, fields) = made("rikurozi", &s);
    assert_eq!(values["人材紹介会社名"], "");
    assert!(fields["人材紹介会社名"].stops[0].contains("人が入れて"));

    // 雇用形態の欄に職業紹介と無い求人は、案内があってもどちらか分からないので、人に聞く。
    let mut s = agency_source();
    s.row.insert("雇用形態".into(), "正社員".into());
    for (id, _) in places {
        let (values, fields) = made(id, &s);
        assert!(
            checks(&fields).iter().any(|c| c.contains("直接の募集")),
            "{id}"
        );
        assert!(!values.values().any(|v| v.contains(LINE)), "{id}");
    }
    // 案内も職業紹介の文字も無い求人には、何も足さない。
    let mut s = source();
    s.permit = Permit::from_settings("株式会社見本紹介", "00-ユ-000000");
    s.row.insert("雇用形態".into(), "正社員".into());
    for (id, _) in places {
        let (values, fields) = made(id, &s);
        assert!(!values.values().any(|v| v.contains("職業紹介")), "{id}");
        assert!(
            !checks(&fields).iter().any(|c| c.contains("職業紹介")),
            "{id}"
        );
    }
    // かっこの中が無ければ、雇用形態は推測しない。
    s.row.insert("雇用形態".into(), "職業紹介".into());
    for (id, key) in [
        ("airwork", "job_type"),
        ("jmty", "category"),
        ("rikurozi", "雇用形態"),
        ("aidem", "雇用形態コード"),
    ] {
        let (values, fields) = made(id, &s);
        assert!(
            values[key].is_empty() && !fields[key].stops.is_empty(),
            "{id}"
        );
    }
}
#[test]
fn placement_without_a_notice_is_still_written() {
    let mut s = source();
    s.row.insert("雇用形態".into(), "職業紹介（正社員）".into());
    for id in ["aidem", "jmty", "rikurozi"] {
        let (values, fields) = made(id, &s);
        assert!(
            values
                .values()
                .any(|v| v.contains("※本求人は職業紹介求人です。")),
            "{id}"
        );
        assert!(
            !fields
                .values()
                .any(|f| f.stops.iter().any(|c| c.contains("であることを書いて"))),
            "{id}"
        );
    }
}
/// 許可番号は、元の求人の紹介会社が設定の会社だと確かめられるときだけ入れる。
#[test]
fn the_permit_number_is_used_only_for_its_own_company() {
    let stops = |id: &str, key: &str, s: &Source, values: &Row| -> Vec<String> {
        let fields = review(id, s, values, &ng()).unwrap();
        let field = fields.into_iter().find(|f| f.key == key).unwrap();
        let of = |c: &String| c.contains("紹介会社") || c.contains("許可番号");
        field.stops.into_iter().filter(of).collect()
    };
    for (id, key) in [("aidem", "VAL20"), ("jmty", "conditions")] {
        // 紹介会社が分からない求人: 番号を入れず、名前と番号の両方を人が入れる。
        let mut s = source();
        s.row.insert("雇用形態".into(), "職業紹介（正社員）".into());
        s.permit = Permit::from_settings("株式会社見本紹介", "00-ユ-000000");
        let mut values = made(id, &s).0;
        assert!(!values[key].contains("許可番号"), "{id}");
        let found = stops(id, key, &s, &values);
        assert_eq!(found.len(), 2, "{id}: {found:?}");
        assert!(
            found[0].contains("名前") && found[1].contains("設定にある許可番号を入れていません")
        );
        let base = values[key].clone();
        let mut with = |name: &str, number: &str| {
            let text = format!("{base}\n紹介会社の名前：{name}\n紹介会社の許可番号：{number}");
            values.insert(key.into(), text);
            stops(id, key, &s, &values)
        };
        assert!(with("株式会社見本紹介", "00-ユ-000000").is_empty(), "{id}");
        assert!(with("株式会社ほか紹介", "11-ユ-111111").is_empty(), "{id}");
        // 会社と番号の組が設定と合わなければ止める。
        assert!(with("株式会社ほか紹介", "00-ユ-000000")[0].contains("別の会社"));
        assert!(with("株式会社見本紹介", "11-ユ-111111")[0].contains("いまの設定"));

        // 紹介会社が設定の会社と違う求人: 番号を入れずに止める。
        let mut s = agency_source();
        s.permit = Permit::from_settings("株式会社ほか紹介", "00-ユ-000000");
        let values = made(id, &s).0;
        assert!(!values[key].contains("許可番号"), "{id}");
        let found = stops(id, key, &s, &values);
        assert!(
            found.len() == 1 && found[0].contains("別の会社のものなので"),
            "{id}"
        );
    }
    // 会社と番号の片方だけの設定は使わない。
    assert_eq!(Permit::from_settings("", "00-ユ-000000"), None);
    assert_eq!(Permit::from_settings("株式会社見本紹介", "0-ユ-1"), None);
}
/// 許可番号の設定を変えたら、作り済みの案は確認し直しになり、古い番号のままでは進めない。
#[test]
fn changing_the_permit_setting_reopens_the_draft() {
    let old = Permit::from_settings("株式会社見本紹介", "00-ユ-000000");
    let new = Permit::from_settings("株式会社見本紹介", "11-ユ-111111");
    let mut s = agency_source();
    s.permit = old.clone();
    // 保存して読み直しても、作ったときの設定が残る。
    let s: Source = serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
    for (id, key) in [("aidem", "VAL20"), ("jmty", "conditions")] {
        let values = made(id, &s).0;
        let look = |now: &Option<Permit>| {
            let fields = review(id, &s.clone().with_permit(now.clone()), &values, &ng()).unwrap();
            fields.into_iter().find(|f| f.key == key).unwrap()
        };
        let same = look(&old);
        assert!(!same.checks.iter().any(|c| c.contains("設定")), "{id}");
        let changed = look(&new);
        assert!(
            changed.stops.iter().any(|c| c.contains("いまの設定")),
            "{id}"
        );
        assert_ne!(same.checks, changed.checks);
        // 設定を消したとき・会社だけ変えたときも、確認し直しにする。
        let gone = look(&None);
        assert!(gone.checks.iter().any(|c| c.contains("いまの設定：なし")));
        assert!(gone.stops.len() == same.stops.len());
        let other = look(&Permit::from_settings("株式会社ほか紹介", "00-ユ-000000"));
        assert!(other.stops.iter().any(|c| c.contains("別の会社")), "{id}");
    }
    // 許可番号を書かない媒体の案は変わらない。
    for id in ["airwork", "rikurozi"] {
        let values = made(id, &s).0;
        let checks = |s: &Source| -> Vec<Vec<String>> {
            let fields = review(id, s, &values, &ng()).unwrap();
            fields.into_iter().map(|f| f.checks).collect()
        };
        assert_eq!(
            checks(&s),
            checks(&s.clone().with_permit(new.clone())),
            "{id}"
        );
    }
}
/// 言い回しの違う・途中で改行された職業紹介の文も、決まった場所に 1 度だけ書く。
#[test]
fn placement_notices_in_other_words_are_written_once() {
    for notice in [
        "※本求人は、職業紹介事業者が雇用主の依頼を受けて行う職業紹介求人です。",
        "※本求人は、職業紹介事業者が企業様より依頼を受けて行う紹介案件です。",
        "＊本求人は職業紹介事業者が\n雇用主の依頼を受け行う職業紹介求人です",
        "依頼を受け行う職業紹介求人です",
    ] {
        for with_usual in [true, false] {
            let mut s = if with_usual {
                agency_source()
            } else {
                source()
            };
            s.row.insert("雇用形態".into(), "職業紹介（正社員）".into());
            let work = format!("荷物を仕分けます。\n{notice}\n重い物はありません。");
            s.row.insert("仕事内容".into(), work);
            for id in ["aidem", "jmty", "rikurozi"] {
                let values = made(id, &s).0;
                let all = values.values().cloned().collect::<Vec<_>>().join("\n");
                let count = all.matches("本求人は").count();
                assert_eq!(count, 1, "{id} {notice} {with_usual}");
                assert_eq!(all.matches("依頼を受け").count().max(1), 1, "{id} {notice}");
                assert!(all.contains("荷物を仕分けます。") && all.contains("重い物はありません。"));
            }
        }
    }
    // 案内にならない続きは、つながずに残す。
    let (kept, agency) = split_agency("本求人は職業紹介事業者が\n運営する倉庫の仕事です");
    assert!(kept.len() == 2 && agency.is_empty());
}
/// AirWork は、元の求人が職業紹介でも、お客様の直接の募集として作る（2026-12-24 オーナー決定）。
#[test]
fn airwork_is_posted_as_the_customers_own_job() {
    let words = ["職業紹介", "見本紹介", "応募受付", "ユ-"];
    let mut s = agency_source();
    s.permit = Permit::from_settings("株式会社見本紹介", "00-ユ-000000");
    s.row.insert(
        "仕事内容".into(),
        "荷物を仕分けます。\n※本求人は、職業紹介事業者が雇用主の依頼を受けて行う職業紹介求人です。\n雇用形態：職業紹介（正社員）".into(),
    );
    s.row.insert(
        "試用・研修期の雇用形態".into(),
        "職業紹介（契約社員）".into(),
    );
    s.row.insert(
        "自由項目3の内容".into(),
        "会社名：見本物流株式会社（紹介先：株式会社見本紹介 第一部）\n設立：2001年".into(),
    );
    let (values, fields) = made("airwork", &s);
    for (key, value) in &values {
        assert!(!words.iter().any(|w| value.contains(w)), "{key}: {value}");
    }
    assert!(values["description"].contains("荷物を仕分けます。\n雇用形態：正社員"));
    assert!(values["description"].contains("会社名：見本物流株式会社\n"));
    assert_eq!(values["selection_flow"], "面接1回");
    // 雇用形態はかっこの中。直接の募集にしてよいかは聞かない。
    assert_eq!(values["job_type"], "4");
    assert!(fields["job_type"].checks.is_empty());
    // 事業所の名前は作らない。
    assert_eq!(values["working_location_id_jp"], "");
    assert!(!fields["working_location_id_jp"].stops.is_empty());
    assert!(!source_findings("airwork", &s)
        .iter()
        .any(|f| f.contains("紹介")));
    // 印の列は、ファイルにも出ない。
    let bytes = export("airwork", "txt", &values).unwrap().bytes;
    assert!(!String::from_utf8(bytes).unwrap().contains("is_placement"));
    // ほかの媒体は職業紹介のまま。
    assert!(made("jmty", &s).0["conditions"].contains("職業紹介求人です"));

    // 雇用形態の欄が「正社員」で案内だけがある求人も、直接の募集として作る。
    let mut plain_kind = agency_source();
    plain_kind.row.insert("雇用形態".into(), "正社員".into());
    let (values, fields) = made("airwork", &plain_kind);
    assert_eq!(values["job_type"], "4");
    assert!(fields["job_type"].checks.is_empty());
    assert!(!values["selection_flow"].contains("見本紹介"));
    // かっこの中が無ければ、人が選ぶまで止める。
    s.row.insert("雇用形態".into(), "職業紹介".into());
    let (values, fields) = made("airwork", &s);
    assert!(values["job_type"].is_empty() && !fields["job_type"].stops.is_empty());
}
/// 文の途中に残った職業紹介の言葉は書き換えず、文を見せて止める。
#[test]
fn airwork_stops_at_placement_words_it_cannot_remove() {
    let stops = |s: &Source, text: &str| {
        let mut s = s.clone();
        s.row.insert("仕事内容".into(), text.into());
        let (values, mut fields) = made("airwork", &s);
        assert!(values["description"].contains(text), "{text}");
        let field = fields.remove("description").unwrap();
        let of = |c: &&String| c.contains("紹介会社の");
        (
            field.stops.iter().filter(of).count(),
            field.checks.iter().filter(of).count(),
            field.checks.join("\n"),
        )
    };
    let s = agency_source();
    for text in [
        "倉庫の担当（職業紹介・正社員）を募集します。",
        "事業所からの依頼に基づく紹介会社経由の求人となります。",
        "会社名：見本物流（紹介先：株式会社別の会社）",
        "面接は株式会社見本紹介が案内します。",
        "面接は見本紹介の担当が案内します。",
        "この求人は職業紹介事業者が\n紹介します。",
        "弊社は採用支援を行っており、企業様に代わって求人を掲載しています。",
        "物流の求人を出稿している会社です。",
    ] {
        let (stop, _, said) = stops(&s, text);
        assert_eq!(stop, 1, "{text}: {said}");
        assert!(said.contains(text.lines().next().unwrap()), "{text}");
    }
    // お客様の事業の説明とも読めるものは、止めずに確かめてもらう。
    for text in [
        "事業内容：人材紹介業",
        "有料職業紹介事業許可番号：11-ユ-111111",
        "当社は採用支援の会社です。営業の仲間を募集します。",
        "手当は採用企業の規定によります。",
        "雇用主：株式会社見本物流",
    ] {
        let (stop, check, said) = stops(&s, text);
        assert_eq!((stop, check), (0, 1), "{text}: {said}");
        // もともと直接の募集の求人では聞かない。
        assert_eq!(stops(&source(), text).1, 0, "{text}");
    }
    // 案内の行に関係の無い言葉では止めない。
    for text in [
        "電話でも応募受付中です。",
        "新しい店舗や紹介先へご案内します。",
    ] {
        assert_eq!(stops(&s, text).1, 0, "{text}");
    }
    // お客様の会社が、応募を受け付ける会社と同じときは、その名前では止めない。
    let mut own = agency_source();
    own.row
        .insert("自由項目3の内容".into(), "会社名：株式会社見本紹介".into());
    assert_eq!(stops(&own, "株式会社見本紹介の倉庫です。").0, 0);
}
/// 案内と同じ欄にある、紹介会社の自己紹介と「雇用主：」だけの行は除く。形が違えば残して人に見せる。
#[test]
fn airwork_drops_the_agencys_own_lines_beside_its_notice() {
    let flow = |kind: &str, line: &str| {
        let mut s = agency_source();
        s.row.insert("雇用形態".into(), kind.into());
        let text =
            format!("面接1回\n{line}\n※株式会社見本紹介で応募受付\n※応募書類は返却しません。");
        s.row.insert("応募後のプロセス".into(), text);
        let (values, fields) = made("airwork", &s);
        (
            values["selection_flow"].clone(),
            fields["selection_flow"].stops.len(),
            fields["selection_flow"].checks.len(),
        )
    };
    let rest = "面接1回\n※応募書類は返却しません。".to_owned();
    for kind in ["職業紹介（正社員）", "正社員"] {
        for line in [
            "※当社は採用コンサルタント会社として製造の求人を出稿しております。",
            "弊社は、採用支援会社として、各社の求人を掲載しています",
            "※雇用主：見本物流株式会社",
        ] {
            assert_eq!(flow(kind, line), (rest.clone(), 0, 0), "{kind} {line}");
        }
        // 消してよいと言い切れないものは残し、止めるか確かめてもらう。
        for (line, stop) in [
            (
                "※当社は採用支援会社です。求人の掲載は企業様に代わって行い、募集を代行しています。",
                1,
            ),
            ("※雇用主：別の会社株式会社", 0),
            ("※雇用主：見本物流株式会社、勤務先は本社です。", 0),
        ] {
            let (value, stops, checks) = flow(kind, line);
            assert!(value.contains(line), "{kind} {line}");
            assert_eq!((stops, checks), (stop, 1), "{kind} {line}");
        }
        // お客様の会社の言葉は消さず、聞きもしない。
        let line = "※当社の採用担当よりご連絡します。";
        let (value, stops, checks) = flow(kind, line);
        assert!(value.contains(line) && stops + checks == 0, "{kind}");
    }
}
/// 職業紹介として載せる決まりで作った AirWork の案は、作り直すまで進ませない。
#[test]
fn airwork_drafts_made_as_placement_must_be_remade() {
    // 前の決まりで保存した控えには、新しい印が無い。
    let mut saved = serde_json::to_value(agency_source()).unwrap();
    saved.as_object_mut().unwrap().remove("airwork_direct");
    let old: Source = serde_json::from_value(saved).unwrap();
    let mut values = made("airwork", &old).0;
    values.insert("is_placement".into(), "1".into());
    let fields = review("airwork", &old, &values, &ng()).unwrap();
    assert!(fields.iter().all(|f| f.key != "is_placement"));
    let kind = fields.iter().find(|f| f.key == "job_type").unwrap();
    assert!(kind.stops.iter().any(|c| c.contains("作り直す")));
    // 前の案に入っていた案内の文も止める。
    values.insert(
        "selection_flow".into(),
        "※株式会社見本紹介で応募受付".into(),
    );
    let fields = review("airwork", &old, &values, &ng()).unwrap();
    let flow = fields.iter().find(|f| f.key == "selection_flow").unwrap();
    assert_eq!(flow.stops.len(), 1);
    // 新しく作った案・職業紹介でない求人・ほかの媒体の案は止めない。
    let remake = |medium: &str, s: &Source| {
        made(medium, s)
            .1
            .values()
            .any(|f| f.stops.iter().any(|c| c.contains("作り直す")))
    };
    assert!(!remake("airwork", &agency_source()));
    let mut direct = source();
    direct.airwork_direct = false;
    assert!(!remake("airwork", &direct));
    for medium in ["aidem", "jmty", "rikurozi"] {
        assert!(!remake(medium, &old), "{medium}");
    }
}
#[test]
fn only_a_well_formed_permit_number_is_used() {
    assert_eq!(
        permit_number(" ００-ユ-００００００\n").as_deref(),
        Some("00-ユ-000000")
    );
    for bad in ["", "00-派-000000", "00-ユ-00000", "許可番号 00-ユ-000000"] {
        assert_eq!(permit_number(bad), None, "{bad}");
    }
}
/// 会社概要の電話・FAX と、除けなかった職業紹介の文は、残っていることを知らせる。
#[test]
fn contacts_and_agency_words_left_in_the_text_are_told() {
    let mut s = source();
    s.row.insert(
        "仕事内容".into(),
        "荷物を運びます。\nTEL：03-0000-0000\nこの求人は職業紹介事業者が\n紹介します。".into(),
    );
    for (medium, key) in [("airwork", "description"), ("aidem", "VAL03")] {
        let (values, fields) = made(medium, &s);
        assert!(values[key].contains("03-0000-0000"));
        assert!(
            fields[key]
                .checks
                .iter()
                .any(|c| c.contains("03-0000-0000")),
            "{medium} {:?}",
            fields[key].checks
        );
        let all: Vec<String> = fields.values().flat_map(|f| f.checks.clone()).collect();
        // AirWork は直接の募集として載せるので、直すまで止める。
        let said = if medium == "airwork" {
            "人が直してください：「この求人は職業紹介事業者が」"
        } else {
            "本文に残っています：「この求人は職業紹介事業者が」"
        };
        assert!(all.iter().any(|c| c.contains(said)), "{medium}");
        assert!(
            !all.iter().any(|c| c.contains("写していません。職業紹介")),
            "{medium}"
        );
    }
}
/// 正社員に付いた短い契約期間は、試用期間のことかもしれないので写さない。
#[test]
fn a_short_contract_of_a_regular_employee_is_asked() {
    let mut s = source();
    s.row.insert("雇用形態".into(), "正社員".into());
    s.row
        .insert("自由項目3のタイトル".into(), "契約期間".into());
    s.row.insert("自由項目3の内容".into(), "3ヶ月".into());
    let (rikurozi, _) = made("rikurozi", &s);
    assert!(!rikurozi.values().any(|v| v == "3ヶ月"));
    for (id, _) in media() {
        let (_, fields) = made(id, &s);
        let mut all: Vec<String> = fields.values().flat_map(|f| f.checks.clone()).collect();
        all.extend(source_findings(id, &s));
        assert!(
            all.iter().any(|c| c.contains("試用期間のことではないか")),
            "{id} {all:?}"
        );
    }
}
/// ほかの項目に「残業代を含む」とあれば、固定残業代を「なし」と決めない。
#[test]
fn overtime_pay_mentioned_elsewhere_is_asked() {
    let kind = |text: &str| {
        let mut s = source();
        s.row.insert("固定残業代".into(), String::new());
        s.row.insert("想定残業時間".into(), String::new());
        s.row.insert(
            "給与補足".into(),
            "※固定残業代なし、超過分は別途全額支給".into(),
        );
        s.row.insert("自由項目3の内容".into(), text.into());
        made("airwork", &s).0["fixed_overtime_type"].clone()
    };
    assert_eq!(kind("月給には残業代を含みます"), "");
    assert_eq!(kind("時間外手当：50,000円（30時間分）"), "");
    assert_eq!(kind("飛び込み営業なし・残業は月10時間"), "01");
    assert_eq!(kind("残業した分は時間外手当として別途支給"), "01");
}
/// 名前が分からない会社・説明の付いた会社名は、そのまま載せない。
#[test]
fn a_hidden_or_annotated_company_name_is_asked() {
    let name = |text: &str| {
        let mut s = source();
        s.row.insert("自由項目3のタイトル".into(), "会社名".into());
        s.row.insert("自由項目3の内容".into(), text.into());
        let (values, fields) = made("jmty", &s);
        let field = fields.values().find(|f| f.label == "会社名").unwrap();
        (values[&field.key].clone(), field.checks.clone())
    };
    assert_eq!(name("非公開").0, "");
    let (value, checks) = name("見本運輸株式会社（紹介先：見本紹介株式会社）");
    assert!(value.starts_with("見本運輸株式会社") && !checks.is_empty());
    // 「：」が重なっていても、名前だけを入れる。
    let mut s = source();
    s.row.insert(
        "自由項目3の内容".into(),
        "会社名：：見本運輸株式会社\n設立：平成元年".into(),
    );
    assert_eq!(s.company().unwrap().value, "見本運輸株式会社");
    assert!(s.company().unwrap().reason.is_none());
}

/// 年齢や家族の状況・国籍などで応募できる人を絞る書き方は、止めずに人に聞く。
#[test]
fn ways_to_narrow_applicants_are_asked() {
    let asked =
        |text: &str| {
            let mut s = source();
            s.row.insert("仕事内容".into(), text.into());
            media().iter().any(|(id, _)| {
                made(id, &s).1.values().flat_map(|f| &f.checks).any(|c| {
                    c.contains("書き方に見えます") && c.contains("載せられないことがあります")
                })
            })
        };
    for text in [
        "20代・30代から収入アップを目指したい方も歓迎",
        "20代・30代から倉庫の仕事で新しいキャリアを始めていきたいという方も歓迎します",
        "若い人を迎えて倉庫の班を広げます",
        "シニア世代の方も倉庫で歓迎",
        "50代・60代からでも、倉庫で活躍したい方を歓迎します",
        "主婦（夫）限定のお仕事です",
        "学生のみ応募できます",
        "主婦（夫）限定／交通費支給あり",
        "主婦（夫）限定・寮完備",
        "住宅手当あり、学生のみ",
        "母子家庭の方のみ",
        "シニア歓迎",
        "シニアの方まで倉庫では幅広く歓迎",
        "休まない女性を希望",
        "子供手当対象外の独身者を希望",
    ] {
        assert!(asked(text), "{text}");
    }
    for text in [
        "20代〜30代が活躍中／未経験歓迎",
        "30代を迎えるタイミングで正社員として採用された先輩もいます",
        "若手社員の育成を任せ、班長を育てる仕事です",
        "主婦（夫）歓迎",
        "中高年スタッフや、子育て中の人が多数活躍中",
        "男女問わず歓迎",
        "女性スタッフ活躍中",
        "扶養内OK・午前だけの勤務も可",
        "住宅手当（月5,000円、独身・一人暮らしのみ）",
        "社宅あり（単身者のみ）",
        "寮は独身者のみ",
    ] {
        assert!(!asked(text), "{text}");
    }
}
/// 法令の年齢・定年と同じ年齢までの更新・手当の対象の年齢は、応募の条件ではない。
#[test]
fn lawful_ages_in_other_forms_are_not_banned() {
    let banned = |text: &str| {
        let mut s = source();
        s.row.insert("自由項目2の内容".into(), text.into());
        made("aidem", &s).1["VAL06"]
            .stops
            .iter()
            .any(|c| c.starts_with("求人に使えない表現"))
    };
    for text in [
        "※18歳未満の方は深夜の勤務ができません（労働基準法による）",
        "62歳定年制のため、契約の更新は62歳まで",
        "家賃手当：12,000円（入社から3年、32歳まで）",
        "定年60歳、再雇?制度あり（65歳まで）",
        "再雇用制度あり（定年62歳／68歳まで）",
    ] {
        assert!(!banned(text), "{text}");
    }
    for text in [
        "62歳定年制、契約の更新は50歳まで",
        "住宅手当あり（入社時の応募は30歳まで）",
        "再雇用制度あり（65歳まで）／35歳まで募集",
        "再雇用制度あり（定年62歳／40歳まで）",
    ] {
        assert!(banned(text), "{text}");
    }
}
/// 保険に触れていない注記だけで迷ったときは、その行を理由にせず説明の全体を見せる。
#[test]
fn insurance_question_shows_the_whole_note() {
    let mut s = agency_source();
    s.row.insert(
        "自由項目2の内容".into(),
        "・社会保険完備\n・制服貸与\n※一部対象外あり".into(),
    );
    let (values, fields) = made("airwork", &s);
    assert_eq!(values["social_insurance_health"], "");
    let text = &fields["social_insurance_health"].checks[0];
    assert!(
        text.contains("・社会保険完備／・制服貸与／※一部対象外あり"),
        "{text}"
    );
}
/// 契約の長さが書かれていない・ほかの項目に更新の話がある契約は、決めずに聞く。
#[test]
fn a_contract_without_a_length_is_asked() {
    let mut s = source();
    s.row.insert("雇用形態".into(), "契約社員".into());
    s.row
        .insert("自由項目3のタイトル".into(), "契約期間".into());
    let all = |s: &Source| -> String {
        made("rikurozi", s)
            .1
            .values()
            .flat_map(|f| f.checks.clone())
            .collect::<Vec<_>>()
            .join("\n")
    };
    s.row
        .insert("自由項目3の内容".into(), "期間の定めあり".into());
    assert!(all(&s).contains("長さが書かれていません"), "{}", all(&s));
    s.row.insert(
        "自由項目3の内容".into(),
        "期間の定めあり（6か月ごとに更新）".into(),
    );
    assert!(!all(&s).contains("長さが書かれていません"), "{}", all(&s));
    s.row
        .insert("自由項目3の内容".into(), "期間の定めなし".into());
    s.row
        .insert("給与補足".into(), "契約更新時に昇給あり".into());
    assert!(all(&s).contains("どちらが正しいか"), "{}", all(&s));
}
/// 市外局番をかっこで囲んだ番号も、ジモティーでは止める。
#[test]
fn a_phone_number_in_parentheses_stops_jmty() {
    for text in ["電話でどうぞ\n（03）0000-0000", "（03）0000-0000"] {
        let mut s = source();
        s.row.insert("仕事内容".into(), text.into());
        let (_, fields) = made("jmty", &s);
        assert!(
            fields
                .values()
                .flat_map(|f| &f.stops)
                .any(|c| c.contains("電話番号かメールアドレス")),
            "{text}"
        );
    }
}
/// 研修の間だけ勤務の時間帯が違うときは、試用中の条件を「同じ」と決めない。
#[test]
fn a_training_period_on_another_shift_is_asked() {
    let pay = |text: &str| {
        let mut s = source();
        s.row.insert("勤務時間".into(), text.into());
        made("airwork", &s).0["probationary_salary"].clone()
    };
    assert_eq!(pay("20:00〜5:00\n※はじめの1か月間は日勤で研修します"), "");
    assert_eq!(pay("8:00〜17:00\n研修制度あり"), "01");
}
/// 勤務地は都道府県と市区町村の名前で入れ、住所と欄が違えば決めずに聞く。
#[test]
fn the_aidem_place_is_a_name() {
    let mut s = source();
    s.prefecture = "東京都".into();
    s.city = "新宿区".into();
    s.address = "東京都新宿区見本町1-2-3".into();
    let (values, fields) = made("aidem", &s);
    assert_eq!(values["勤務地コード"], "東京都新宿区");
    assert!(fields["勤務地コード"].checks.is_empty());
    // 住所と市区町村の欄が違えば、候補を入れずに両方を見せる。
    s.address = "東京都渋谷区見本町1-2-3".into();
    let (values, fields) = made("aidem", &s);
    assert_eq!(values["勤務地コード"], "");
    let text = fields["勤務地コード"].stops.join("|") + &fields["勤務地コード"].checks.join("|");
    assert!(text.contains("住所と市区町村の欄が違います"), "{text}");
    assert!(text.contains("東京都渋谷区見本町1-2-3") && text.contains("東京都新宿区"));
    assert!(!fields["勤務地コード"].stops.is_empty());
    // 町名まで書いた欄、都道府県の無い住所は、同じ勤務地とみなす。
    s.city = "新宿区見本町".into();
    s.address = "新宿区 見本町1-2-3".into();
    assert_eq!(made("aidem", &s).0["勤務地コード"], "東京都新宿区見本町");
    s.city = String::new();
    assert!(!made("aidem", &s).1["勤務地コード"].stops.is_empty());
}
/// 国籍で絞る書き方はどれも止め、「シニア歓迎」は聞くだけ、「シニア限定」は止める。
#[test]
fn nationality_stops_and_senior_welcome_is_only_asked() {
    let stopped = |text: &str| {
        let mut s = source();
        s.row.insert("自由項目2の内容".into(), text.into());
        made("aidem", &s).1["VAL06"]
            .stops
            .iter()
            .filter(|c| c.starts_with("求人に使えない表現"))
            .count()
    };
    for text in [
        "日本人の方のみ",
        "日本人限定／住宅手当あり",
        "外国人不可",
        "外国籍の方は応募できません",
        "日本国籍の方に限ります",
        "日本人スタッフを募集",
        "シニア限定",
    ] {
        assert_eq!(stopped(text), 1, "{text}");
    }
    for text in ["シニア歓迎", "外国人に日本語を教える仕事です"] {
        assert_eq!(stopped(text), 0, "{text}");
    }
}
/// 「18歳未満」は、次の行が「深夜手当」というだけでは見逃さない。
#[test]
fn a_minor_age_without_a_reason_is_stopped() {
    let mut s = source();
    s.row.insert(
        "自由項目2の内容".into(),
        "18歳未満の方はご遠慮ください\n深夜手当あり".into(),
    );
    assert!(made("aidem", &s).1["VAL06"]
        .stops
        .iter()
        .any(|c| c.contains("18歳未満")));
}

/// 候補を入れる仕組みのある案（外から来た候補は無し）。
fn hinted(edit: &[(&str, &str)]) -> Source {
    let mut s = source();
    for (k, v) in edit {
        s.row.insert((*k).into(), (*v).into());
    }
    s.hints = Some(Default::default());
    s
}

#[test]
fn candidates_show_the_words_they_came_from_and_never_change_old_drafts() {
    let edit = [
        ("受動喫煙対策", "屋内分煙"),
        ("メリット", "主婦（夫）活躍中,制服貸与"),
    ];
    let new = hinted(&edit);
    let (values, fields) = made("airwork", &new);
    // 喫煙所: 根拠の文を添え、弱い候補として 1 つずつ見てもらう。
    assert_eq!(values["smoking_section_type"], "03");
    let smoking = &fields["smoking_section_type"];
    let basis = smoking.basis.as_ref().unwrap();
    assert!(basis.weak && basis.text == "屋内分煙");
    assert!(smoking.stops.is_empty() && smoking.original.is_empty());
    assert!(smoking.checks[0].contains("「屋内分煙」"));
    // 性別: 男女の両方を並べた書き方は、絞っていない候補にして見てもらう。
    let gender = fields["gender_restrictions"].basis.as_ref().unwrap();
    assert_eq!(
        (gender.text.as_str(), gender.weak),
        ("主婦（夫）活躍中", true)
    );
    // 年齢: 絞る文が無ければ、まとめて確かめる候補。
    let age = fields["age_limit"].basis.as_ref().unwrap();
    assert!(!age.weak && age.text.is_empty());
    // 書かれていないことは候補にしない。
    for key in ["commuting_allowance_type", "others_allowance_type"] {
        assert_eq!(values[key], "", "{key}");
        assert!(fields[key].basis.is_none() && !fields[key].stops.is_empty());
    }
    // この仕組みより前の案は、空欄のまま。
    let old = Source { hints: None, ..new };
    let (values, fields) = made("airwork", &old);
    assert_eq!(values["smoking_section_type"], "");
    assert!(fields.values().all(|f| f.basis.is_none()));
}

#[test]
fn a_person_who_empties_or_changes_a_candidate_is_checked_as_usual() {
    let s = hinted(&[("受動喫煙対策", "屋内分煙")]);
    let mut values = initial_values("airwork", &s).unwrap();
    let field = |values: &Row| {
        review("airwork", &s, values, &ng())
            .unwrap()
            .into_iter()
            .find(|f| f.key == "smoking_section_type")
            .unwrap()
    };
    values.insert("smoking_section_type".into(), String::new());
    let emptied = field(&values);
    assert!(emptied.basis.is_none() && !emptied.stops.is_empty());
    values.insert("smoking_section_type".into(), "02".into());
    let changed = field(&values);
    assert!(changed.basis.is_none() && changed.stops.is_empty());
}

#[test]
fn doubtful_sources_do_not_become_candidates() {
    let blank = |edit: &[(&str, &str)], key: &str| {
        let (values, fields) = made("airwork", &hinted(edit));
        assert_eq!(values[key], "", "{key} {edit:?}");
        assert!(!fields[key].stops.is_empty(), "{key} {edit:?}");
    };
    blank(
        &[
            ("受動喫煙対策", "敷地内禁煙"),
            ("受動喫煙についての補足情報", "喫煙所あり"),
        ],
        "smoking_section_type",
    );
    blank(&[("受動喫煙対策", "屋内禁煙")], "smoking_section_type");
    // 「屋内原則禁煙」は区分の名前で、喫煙室があるとは言えない。
    blank(&[("受動喫煙対策", "屋内原則禁煙")], "smoking_section_type");
    blank(&[("応募資格", "45歳以下の方")], "age_limit");
    blank(&[("応募資格", "主婦歓迎")], "gender_restrictions");
    blank(
        &[
            ("メリット", "固定時間制,シフト制"),
            ("勤務時間", "8:00〜17:00"),
        ],
        "working_style",
    );
    blank(&[("案件名", "総合職")], "occupation_id_1");
    let trial = "試用期間：最大12ヶ月（経験による）";
    blank(&[("試用・研修の詳細情報", trial)], "probationary_time");
    // 福利厚生の対象の年齢と、女性専用の設備は、応募の制限と読まない。
    let (values, _) = made(
        "airwork",
        &hinted(&[("自由項目2の内容", "女性専用更衣室あり")]),
    );
    assert_eq!(values["gender_restrictions"], "01");
    let (values, _) = made(
        "airwork",
        &hinted(&[("自由項目2の内容", "社宅あり（30歳まで）")]),
    );
    assert_eq!(values["age_limit"], "01");
}

#[test]
fn hours_written_differently_in_another_item_are_shown_together() {
    let time = ("勤務時間", "8:00〜17:00（休憩60分）");
    let basis = |edit: &[(&str, &str)]| {
        made("airwork", &hinted(edit)).1["working_hours_display_method"]
            .basis
            .clone()
            .unwrap()
    };
    assert!(!basis(&[time]).weak);
    let other = basis(&[
        time,
        (
            "仕事内容",
            "荷物の仕分け\n勤務時間：8:00〜16:30（休憩60分）",
        ),
    ]);
    assert!(other.weak && other.text.contains("16:30"));
    // 勤務形態が書かれていないときは、時間帯が 1 つでも 1 つずつ見てもらう。
    let style = made("airwork", &hinted(&[time])).1["working_style"]
        .basis
        .clone()
        .unwrap();
    assert!(style.weak && style.ask.contains("書かれていません"));
    // 休みの決め方の「シフト」は、シフト制の根拠にしない。
    for rest in [
        ("メリット", "シフト休,制服貸与"),
        ("自由項目1の内容", "週休2日制（シフト制）"),
    ] {
        let (values, _) = made("airwork", &hinted(&[time, rest]));
        assert_eq!(values["working_style"], "01", "{rest:?}");
    }
    let (values, _) = made("airwork", &hinted(&[time, ("メリット", "シフト制")]));
    assert_eq!(values["working_style"], "02");
}

/// ほかの欄に年齢の指摘があるときは、年齢の「なし」をまとめて確かめる側に入れない。
#[test]
fn no_age_limit_is_looked_at_alone_when_another_item_mentions_an_age() {
    let s = hinted(&[(
        "仕事内容",
        "荷物の仕分け。20代〜50代まで活躍中\n変更の範囲：変更なし",
    )]);
    let (mut values, fields) = made("airwork", &s);
    let basis = fields["age_limit"].basis.as_ref().unwrap();
    assert!(basis.weak && basis.ask.contains("ほかの欄"));
    assert!(fields["age_limit"].checks[0].contains("ほかの欄"));
    // その文を直せば、元の扱いに戻る。
    values.insert("description".into(), "荷物の仕分け".into());
    let after = review("airwork", &s, &values, &ng()).unwrap();
    let after = after.into_iter().find(|f| f.key == "age_limit").unwrap();
    assert!(!after.basis.unwrap().weak);
}

#[test]
fn a_job_title_with_two_roles_is_a_weak_candidate() {
    let weak = |title: &str| {
        made("airwork", &hinted(&[("案件名", title)])).1["occupation_id_1"]
            .basis
            .as_ref()
            .unwrap()
            .weak
    };
    for (title, job) in [
        ("路線バスのドライバー", "決まった路線でバスを運転します。"),
        ("配送ドライバー", "店舗へ商品を配送します。"),
        ("倉庫内のピッキングスタッフ", "商品のピッキングをします。"),
    ] {
        let s = hinted(&[("案件名", title), ("仕事内容", job)]);
        let basis = made("airwork", &s).1["occupation_id_1"].basis.clone();
        assert!(!basis.unwrap().weak, "{title}");
    }
    for title in [
        "フォークリフトのルート営業",
        "食品包装用のフィルム製造スタッフ",
        "食品工場の検品スタッフ",
        "食品工場の工場長候補",
        "大型車両の板金工（タンクローリーの架装）",
        "ロードサービスのドライバー",
        "先導車ドライバー",
        "設備整備スタッフ",
        "タクシーの整備スタッフ",
        "電気設備設計／機械設備設計",
        "施工管理（土木／建築）",
        "半導体装置のCADオペレーター",
    ] {
        assert!(weak(title), "{title}");
    }
    // 案件名がはっきりしていても、仕事内容に違う仕事が書いてあれば弱い候補。
    for (title, job) in [
        ("倉庫内作業スタッフ", "金属の部品の製造をお任せします。"),
        ("事務スタッフ", "役員の秘書をお任せします。"),
        ("トラックドライバー", "産業廃棄物を回収して運びます。"),
        (
            "老舗の会社の事務スタッフ",
            "経理担当として、伝票の処理をします。",
        ),
        ("配送スタッフ", "タンクローリーで燃料を配送します。"),
    ] {
        let s = hinted(&[("案件名", title), ("仕事内容", job)]);
        let basis = made("airwork", &s).1["occupation_id_1"].basis.clone();
        assert!(basis.unwrap().weak, "{title}");
    }
}

/// 業界の言葉だけで決まる職種は、仕事内容に同じ役割の言葉があるときだけ、まとめて確かめる側に入れる。
#[test]
fn a_job_title_decided_by_an_industry_word_needs_the_same_role_in_the_job() {
    let basis = |title: &str, job: &str| {
        made("airwork", &hinted(&[("案件名", title), ("仕事内容", job)])).1["occupation_id_1"]
            .basis
            .clone()
            .unwrap()
    };
    for (title, job) in [
        ("倉庫内スタッフ", "商品の仕分けと梱包をします。"),
        ("食品の法人営業", "食品の提案と納品をします。"),
        ("食品工場の製造スタッフ", "お弁当の盛り付けをします。"),
        ("金属加工スタッフ", "鋼材を機械で加工します。"),
        (
            "フォークリフトスタッフ",
            "フォークリフトのオペレーター業務です。",
        ),
    ] {
        assert!(!basis(title, job).weak, "{title}");
    }
    for (title, job) in [
        ("倉庫内スタッフ", "ショーケースを整備し、動作を確かめます。"),
        (
            "食品の法人営業",
            "食品メーカーへ、輸送の費用を下げる提案をします。",
        ),
        ("食品工場スタッフ", "新しい味の案を考え、書類にまとめます。"),
        ("金属加工スタッフ", "お客様に見積書を説明します。"),
    ] {
        let b = basis(title, job);
        assert!(
            b.weak && b.ask.contains("仕事内容に同じ仕事の言葉が見つかりません"),
            "{title}"
        );
    }
    for (title, job) in [
        (
            "倉庫内のメンテナンス作業員",
            "商品の入荷と、棚の整備をします。",
        ),
        ("食品物流のルート営業", "食品の配送を提案します。"),
        ("食品製造工場の開発職", "食品の製造の方法を考えます。"),
        (
            "金属加工の会社のルートセールス",
            "金属の加工の相談を受けます。",
        ),
    ] {
        assert!(basis(title, job).weak, "{title}");
    }
}

#[test]
fn every_candidate_for_a_job_title_is_in_the_official_list() {
    let fields = (medium("airwork").unwrap().fields)();
    let options = &fields
        .iter()
        .find(|f| f.key == "occupation_id_1")
        .unwrap()
        .options;
    for code in airwork_guess::title_codes() {
        assert!(options.iter().any(|(v, _)| *v == code), "{code}");
    }
}

fn prior(source: Source, edit: &[(&str, &str)], seen: Seen) -> candidate::Prior {
    let mut values = initial_values("airwork", &source).unwrap();
    for (k, v) in edit {
        values.insert((*k).into(), (*v).into());
    }
    candidate::Prior {
        source,
        values,
        by: "a@example.test".into(),
        on: "12月24日".into(),
        seen,
    }
}

#[test]
fn choices_of_the_same_customer_are_carried_with_who_and_when() {
    let chosen = [
        ("commuting_allowance_type", "01"),
        ("smoking_section_type", "02"),
        ("contact_email", ""),
    ];
    let mut now = hinted(&[
        ("受動喫煙対策", "屋内禁煙"),
        ("案件名", "別の仕事のスタッフ"),
    ]);
    let before = || hinted(&[("受動喫煙対策", "屋内禁煙")]);
    let hints = candidate::collect(
        "airwork",
        &now,
        &[],
        &[prior(before(), &chosen, Seen::Confirmed)],
    );
    let hint = &hints["commuting_allowance_type"];
    assert_eq!((hint.value.as_str(), hint.basis.weak), ("01", false));
    assert!(hint
        .basis
        .origin
        .contains("a@example.testさんが12月24日に確認"));
    assert_eq!(hints["smoking_section_type"].value, "02");
    // 確認前の案は、弱い候補。
    let draft = candidate::collect(
        "airwork",
        &now,
        &[],
        &[prior(before(), &chosen, Seen::Draft)],
    );
    assert!(draft["commuting_allowance_type"].basis.weak);
    // 確認済みの案を、新しい未確認の案より先に使う。
    let newer = prior(before(), &[("commuting_allowance_type", "02")], Seen::Draft);
    let both = candidate::collect(
        "airwork",
        &now,
        &[],
        &[newer, prior(before(), &chosen, Seen::Confirmed)],
    );
    assert_eq!(both["commuting_allowance_type"].value, "01");
    // 勤務地が違えば、喫煙所は引き継がない。
    now.address = "千葉県見本市別町9".into();
    let moved = candidate::collect(
        "airwork",
        &now,
        &[],
        &[prior(before(), &chosen, Seen::Confirmed)],
    );
    assert!(!moved.contains_key("smoking_section_type"));
    assert!(moved.contains_key("commuting_allowance_type"));
    // 引き継いだ値は、案の値と根拠になる。
    now.hints = Some(moved);
    let (values, fields) = made("airwork", &now);
    assert_eq!(values["commuting_allowance_type"], "01");
    assert!(fields["commuting_allowance_type"].basis.is_some());
}

/// 応募の知らせ先・出向は、番地まで同じ勤務地でなければ 1 つずつ見る側に入れる。
#[test]
fn contacts_of_another_office_are_never_confirmed_together() {
    let chosen = [
        ("contact_email", "shop-a@example.test"),
        ("entry_form_type", "02"),
        ("job_assignment_system", "01"),
    ];
    let carried = |now: &Source, before: Source, seen: Seen| {
        candidate::collect("airwork", now, &[], &[prior(before, &chosen, seen)])
    };
    let at = |address: &str| Source {
        address: address.into(),
        ..hinted(&[])
    };
    let now = hinted(&[]);
    for (key, value) in chosen {
        let same = carried(&now, hinted(&[]), Seen::Confirmed)[key].clone();
        assert_eq!((same.value.as_str(), same.basis.weak), (value, false));
        let other = carried(&now, at("千葉県見本市別町9"), Seen::Confirmed)[key].clone();
        assert!(
            other.basis.weak && other.basis.ask.contains("別町9"),
            "{key}"
        );
        // 市区町村までの住所が同じだけでは、同じ事業所とは言えない。
        let city = at("千葉県見本市");
        assert!(
            carried(&city, city.clone(), Seen::Confirmed)[key]
                .basis
                .weak
        );
        // 期限の切れた確認は、弱い候補。
        let expired = carried(&now, hinted(&[]), Seen::Expired)[key].clone();
        assert!(expired.basis.weak && expired.basis.origin.contains("期限切れ"));
    }
    // ほかの媒体の連絡先も同じ。
    let mut before = prior(at("千葉県見本市別町9"), &[], Seen::Confirmed);
    before.values = initial_values("aidem", &before.source).unwrap();
    before.values.insert("VAL12".into(), "見本市別町9".into());
    let aidem = candidate::collect("aidem", &now, &[], &[before]);
    assert!(aidem["VAL12"].basis.weak);
}

/// 案を作ったあとでログイン ID を変えたら、前のアカウントの値をまとめて確かめない。
#[test]
fn a_changed_account_puts_the_carried_values_back_to_one_by_one() {
    let mut s = hinted(&[]);
    s.hints = Some(candidate::collect(
        "airwork",
        &s,
        &[],
        &[prior(
            hinted(&[]),
            &[("contact_email", "shop-a@example.test")],
            Seen::Confirmed,
        )],
    ));
    s.hints_login = "login-a".into();
    let weak = |login: &str| {
        let mut s = s.clone();
        candidate::mind_account(&mut s, login);
        made("airwork", &s).1["contact_email"]
            .basis
            .clone()
            .unwrap()
            .weak
    };
    assert!(!weak("login-a") && weak("login-b"));
}

#[test]
fn facts_of_the_live_jobs_are_used_only_when_they_all_agree() {
    let s = hinted(&[]);
    let body = |pay: &str| format!("交通費：{pay}\nその他手当：なし");
    let keys = |bodies: &[String], s: &Source| {
        candidate::collect("airwork", s, bodies, &[])
            .into_keys()
            .filter(|k| k.contains("allowance"))
            .collect::<Vec<_>>()
    };
    assert_eq!(keys(&[body("なし"), body("なし")], &s).len(), 2);
    assert_eq!(
        keys(&[body("なし"), body("一律10,000円")], &s),
        ["others_allowance_type"]
    );
    assert_eq!(keys(&[body("なし"), "ほかの書き方".into()], &s).len(), 0);
    // 元の求人に「一律」とあれば、ほかの求人に合わせない。
    let flat = hinted(&[("給与補足", "一律手当5,000円を含む")]);
    assert_eq!(keys(&[body("なし")], &flat).len(), 0);
}

#[test]
fn postcodes_come_from_the_town_and_only_when_there_is_one() {
    let code = |a: &str| candidate::postcode("東京都", "千代田区", a);
    assert_eq!(
        code("東京都千代田区永田町1-7-1").unwrap(),
        ("1000014".into(), "永田町".into())
    );
    assert_eq!(
        code("東京都千代田区永田町１丁目７番"),
        code("東京都千代田区永田町1-7-1")
    );
    assert_eq!(code("東京都千代田区"), None);
    assert_eq!(code("東京都千代田区見本町1"), None);
    assert_eq!(
        candidate::postcode("東京都", "見本市", "東京都見本市永田町1"),
        None
    );
}
