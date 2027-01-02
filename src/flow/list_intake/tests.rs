//! リストの受け取りと配る案の試験。値はすべて架空 (会社名は「サンプル」「テスト」、番号は 0000 始まり)。

use super::*;

fn limits() -> IntakeLimits {
    IntakeLimits {
        max_bytes: 1024 * 1024,
        max_rows: 1000,
    }
}

fn csv(rows: &[&str]) -> Vec<u8> {
    let mut s = String::from("会社名,所在地,電話番号,求人\n");
    for r in rows {
        s.push_str(r);
        s.push('\n');
    }
    s.into_bytes()
}

fn existing(kind: ExistingKind, id: &str, name: &str, phone: &str) -> ExistingEntry {
    ExistingEntry {
        kind,
        id: id.to_string(),
        name: name.to_string(),
        phone: phone.to_string(),
        houjin: String::new(),
    }
}

fn row(row_no: u32, name: &str, phone: &str) -> ReceivedRow {
    ReceivedRow {
        row_no,
        company_name: name.to_string(),
        address: String::new(),
        phone: phone.to_string(),
        houjin: String::new(),
        has_job: None,
        industry: String::new(),
        employees: None,
        decided_new: false,
    }
}

const PORTAL: &str = "1234";

// ---------------------------------------------------------------------------
// 上限
// ---------------------------------------------------------------------------

#[test]
fn 大きさの上限を超えたら読まずに知らせる() {
    let data = csv(&["サンプル測量,東京都,03-0000-0001,あり"]);
    let small = IntakeLimits {
        max_bytes: 10,
        max_rows: 1000,
    };
    let err = parse_received(&data, &small).unwrap_err();
    assert_eq!(
        err,
        IntakeError::TooLarge {
            size: data.len() as u64,
            limit: 10
        }
    );
    assert_eq!(err.kind(), "too_large");
    assert!(err.message().contains("読まずに止めました"));

    // read_limited は上限を 1 バイトでも超えたら、その場で止める
    let err = read_limited(std::io::Cursor::new(data.clone()), &small).unwrap_err();
    assert!(matches!(err, IntakeError::TooLarge { .. }));

    // 大きさだけ見る口 (読む前に呼ぶ)
    assert_eq!(check_size(0, &small), Err(IntakeError::Empty));
    assert!(check_size(10, &small).is_ok());
    assert!(check_size(11, &small).is_err());
}

#[test]
fn 行数の上限を超えたら上限までしか読まない() {
    let data = csv(&[
        "サンプル測量,東京都,03-0000-0001,あり",
        "サンプル工業,大阪府,06-0000-0002,なし",
        "テスト商事,福岡県,092-000-0003,あり",
    ]);
    let small = IntakeLimits {
        max_bytes: 1024 * 1024,
        max_rows: 2,
    };
    let err = parse_received(&data, &small).unwrap_err();
    assert_eq!(err, IntakeError::TooManyRows { limit: 2 });
    assert!(err.message().contains("上限までしか読んでいません"));

    // ちょうど上限なら読める
    let ok = IntakeLimits {
        max_bytes: 1024 * 1024,
        max_rows: 3,
    };
    assert_eq!(parse_received(&data, &ok).unwrap().rows.len(), 3);
}

#[test]
fn 空のファイルと会社名の列が無いファイルは断る() {
    assert_eq!(
        parse_received(b"", &limits()).unwrap_err(),
        IntakeError::Empty
    );
    let err = parse_received(
        "所在地,電話番号\n東京都,03-0000-0001\n".as_bytes(),
        &limits(),
    )
    .unwrap_err();
    match &err {
        IntakeError::NoNameColumn { columns } => assert_eq!(*columns, 2),
        other => panic!("想定と違う: {other:?}"),
    }
    assert!(err.message().contains("会社名の列が見つかりません"));
    // 見出しの無いファイルでは 1 行目が中身なので、文に出さない
    let err = parse_received("サンプル測量,03-0000-0001\n".as_bytes(), &limits()).unwrap_err();
    assert!(!err.message().contains("サンプル"), "{}", err.message());
}

#[test]
fn 上限は環境変数の値で変えられる() {
    let l = IntakeLimits::from_env_values(Some(" 2048 "), Some("7"));
    assert_eq!(l.max_bytes, 2048);
    assert_eq!(l.max_rows, 7);
    // 読めない値・0 は既定のまま
    let d = IntakeLimits::from_env_values(Some("abc"), Some("0"));
    assert_eq!(d, IntakeLimits::default());
    assert_eq!(d.max_bytes, DEFAULT_MAX_BYTES);
    assert_eq!(d.max_rows, DEFAULT_MAX_ROWS);
}

// ---------------------------------------------------------------------------
// 受け取りの読み方
// ---------------------------------------------------------------------------

#[test]
fn 見出しの別名と全角半角と空の行を読む() {
    let data = "企業名,住所,代表電話番号,求人有無\n\
                サンプル測量,東京都千代田区,03-0000-0001,あり\n\
                ,東京都,03-0000-0009,なし\n\
                \n\
                テスト商事,福岡県福岡市,092-000-0003,×\n";
    let parsed = parse_received(data.as_bytes(), &limits()).unwrap();
    assert_eq!(parsed.encoding, "UTF-8");
    assert_eq!(parsed.rows.len(), 2);
    assert_eq!(parsed.skipped_rows, vec![2]);
    assert_eq!(parsed.rows[0].row_no, 1);
    assert_eq!(parsed.rows[0].company_name, "サンプル測量");
    assert_eq!(parsed.rows[0].address, "東京都千代田区");
    assert_eq!(parsed.rows[0].phone, "03-0000-0001");
    assert_eq!(parsed.rows[0].has_job, Some(true));
    // 空の行は数えないので、3 番目のデータ行は 3
    assert_eq!(parsed.rows[1].row_no, 3);
    assert_eq!(parsed.rows[1].has_job, Some(false));
}

#[test]
fn hubspotに取り込む形の見出しとタブ区切りも読める() {
    let data = "会社_会社名,会社_電話番号,会社_住所\nサンプル測量,03-0000-0001,東京都\n";
    for text in [data.to_string(), data.replace(',', "\t")] {
        let parsed = parse_received(text.as_bytes(), &limits()).unwrap();
        assert_eq!(parsed.rows.len(), 1, "{text}");
        assert_eq!(parsed.rows[0].company_name, "サンプル測量");
        assert_eq!(parsed.rows[0].phone, "03-0000-0001");
        assert_eq!(parsed.rows[0].address, "東京都");
    }
}

#[test]
fn 大きさは30mbまで受け取る() {
    let limits = IntakeLimits::default();
    // 2026-11-20 の取り込みのファイル (約 24.1 MB) が入る
    assert!(check_size(24_100_000, &limits).is_ok());
    assert!(check_size(30 * 1024 * 1024 + 1, &limits).is_err());
    // 口の上限で先に断らない
    assert!(BODY_LIMIT_BYTES >= DEFAULT_MAX_BYTES as usize + MAX_HUBSPOT_JSON_BYTES);
}

#[test]
fn shift_jisのファイルも読める() {
    let text = "会社名,所在地,電話番号,求人\nサンプル測量,東京都,03-0000-0001,あり\n";
    let (encoded, _, had_errors) = encoding_rs::SHIFT_JIS.encode(text);
    assert!(!had_errors);
    let parsed = parse_received(&encoded, &limits()).unwrap();
    assert_eq!(parsed.encoding, "Shift-JIS");
    assert_eq!(parsed.rows.len(), 1);
    assert_eq!(parsed.rows[0].company_name, "サンプル測量");
}

#[test]
fn 求人の有無は読めない値を推測で埋めない() {
    assert_eq!(parse_has_job("あり"), Some(true));
    assert_eq!(parse_has_job("なし"), Some(false));
    assert_eq!(parse_has_job("○"), Some(true));
    assert_eq!(parse_has_job("×"), Some(false));
    assert_eq!(parse_has_job(""), None);
    assert_eq!(parse_has_job("たぶん"), None);
}

// ---------------------------------------------------------------------------
// 社名の正規化と電話番号
// ---------------------------------------------------------------------------

#[test]
fn 社名は法人格と全角半角と空白と支店名をそろえる() {
    assert_eq!(
        normalize_company_name("株式会社サンプル測量"),
        normalize_company_name("サンプル測量")
    );
    assert_eq!(
        normalize_company_name("サンプル測量株式会社"),
        normalize_company_name("サンプル測量")
    );
    assert_eq!(
        normalize_company_name("㈱サンプル測量"),
        normalize_company_name("サンプル測量")
    );
    assert_eq!(
        normalize_company_name("サンプル　測量"),
        normalize_company_name("サンプル測量")
    );
    assert_eq!(
        normalize_company_name("ＳＡＭＰＬＥ測量"),
        normalize_company_name("sample測量")
    );
    assert_eq!(
        normalize_company_name("株式会社サンプル測量 東京支店"),
        normalize_company_name("サンプル測量")
    );
    assert_eq!(
        normalize_company_name("サンプル測量東京支店"),
        normalize_company_name("サンプル測量")
    );
    assert_eq!(
        normalize_company_name("サンプル測量 大阪府営業所"),
        normalize_company_name("サンプル測量")
    );
    // 別の会社はそろわない
    assert_ne!(
        normalize_company_name("サンプル測量"),
        normalize_company_name("サンプル工業")
    );
    // 長音は社名の一部・支店の後の法人格・医療法人など・旧字
    for (a, b) in [
        (
            "株式会社サンプルサービス",
            "株式会社サンプルサービス東京支店",
        ),
        ("見本株式会社", "見本株式会社 東京支店"),
        ("医療法人社団見本会", "見本会"),
        ("社会福祉法人見本会", "見本会"),
        ("税理士法人見本", "見本"),
        ("株式会社見本高橋組", "株式会社見本髙橋組"),
    ] {
        assert_eq!(
            normalize_company_name(a),
            normalize_company_name(b),
            "{a} / {b}"
        );
    }
    assert_eq!(
        normalize_company_name("サンプルサービス"),
        "サンプルサービス"
    );
    assert_ne!(
        normalize_company_name("見本ビーム"),
        normalize_company_name("見本ビム")
    );
    // 法人格を外した残りが空になっても、ほかの会社と一致しない
    assert_eq!(normalize_company_name("株式会社"), "");
}

#[test]
fn 電話番号は下9桁で比べる() {
    // 03-0000-0001 は数字が 10 桁。下 9 桁は 3-0000-0001 の部分
    assert_eq!(phone_tail9("03-0000-0001").as_deref(), Some("300000001"));
    assert_eq!(phone_tail9("+81-3-0000-0001").as_deref(), Some("300000001"));
    assert_eq!(
        phone_tail9("０３ー００００ー０００１").as_deref(),
        Some("300000001")
    );
    // 9 桁に満たなければ比較しない
    assert_eq!(phone_tail9("0000-0001"), None);
    assert_eq!(phone_tail9("03-0000-00"), None);
    assert_eq!(phone_tail9(""), None);
    assert_eq!(phone_tail9("番号なし"), None);
    // 番号が 2 つ・内線付き・国番号の後の (0) は、最初の番号で比べる
    for number in [
        "03-0000-0001 / 06-0000-0002",
        "03-0000-0001、06-0000-0002",
        "03-0000-0001 06-0000-0002",
        "03-0000-0001 (内線 123)",
        "03-0000-0001 ext.123",
        "+81(0)3-0000-0001",
    ] {
        assert_eq!(
            phone_tail9(number).as_deref(),
            Some("300000001"),
            "{number}"
        );
        assert_eq!(
            phone_for_csv(number)
                .chars()
                .filter(char::is_ascii_digit)
                .collect::<String>(),
            "0300000001",
            "{number}"
        );
    }
    assert_eq!(phone_tail9("090-0000-0001").as_deref(), Some("000000001"));

    // 応募の電話番号の照らしと同じ決まり (半角の値は同じ結果)
    for number in [
        "03-0000-0001",
        "+81-3-0000-0001",
        "0000-0001",
        "03-0000-00",
        "",
    ] {
        assert_eq!(
            phone_tail9(number),
            crate::crm::talk_review::zoom::normalize_number(number),
            "{number}"
        );
    }
}

// ---------------------------------------------------------------------------
// 重なりの判定
// ---------------------------------------------------------------------------

#[test]
fn 両方一致したらhubspotにあるになる() {
    let rows = vec![row(1, "株式会社サンプル測量", "03-0000-0001")];
    let hs = vec![existing(
        ExistingKind::Company,
        "1001",
        "サンプル測量",
        "03-0000-0001",
    )];
    let out = classify(&rows, Some(&hs), PORTAL);
    assert_eq!(out[0].bucket, OverlapBucket::Existing);
    assert_eq!(out[0].reasons.len(), 1);
    assert!(
        out[0].reasons[0].contains("同じ HubSpot の記録に一致した"),
        "{:?}",
        out[0].reasons
    );
    assert_eq!(out[0].matched.len(), 1);
    assert_eq!(out[0].matched[0].id, "1001");
    assert_eq!(
        out[0].matched[0].url,
        "https://app.hubspot.com/contacts/1234/record/0-2/1001/"
    );
}

#[test]
fn どちらとも一致しなければ新しいになる() {
    let rows = vec![row(1, "サンプル測量", "03-0000-0001")];
    let hs = vec![existing(
        ExistingKind::Company,
        "1001",
        "テスト商事",
        "092-000-0003",
    )];
    let out = classify(&rows, Some(&hs), PORTAL);
    assert_eq!(out[0].bucket, OverlapBucket::New);
    assert_eq!(
        out[0].reasons,
        vec!["社名の正規化も電話番号の下 9 桁も一致しない".to_string()]
    );
    assert!(out[0].matched.is_empty());
}

#[test]
fn 片方だけ合うものは判断が要るになり理由が付く() {
    // 社名だけ一致 (電話番号は違う)
    let rows = vec![row(1, "サンプル測量", "03-0000-0001")];
    let hs = vec![existing(
        ExistingKind::Company,
        "1001",
        "サンプル測量",
        "092-000-0003",
    )];
    let out = classify(&rows, Some(&hs), PORTAL);
    assert_eq!(out[0].bucket, OverlapBucket::NeedsReview);
    assert!(
        out[0]
            .reasons
            .iter()
            .any(|r| r.contains("電話番号の下 9 桁が一致しない")),
        "{:?}",
        out[0].reasons
    );

    // 電話番号だけ一致 (社名は違う。代表番号の可能性)
    let rows = vec![row(1, "サンプル測量", "03-0000-0001")];
    let hs = vec![existing(
        ExistingKind::Company,
        "1002",
        "テスト商事",
        "03-0000-0001",
    )];
    let out = classify(&rows, Some(&hs), PORTAL);
    assert_eq!(out[0].bucket, OverlapBucket::NeedsReview);
    assert!(
        out[0]
            .reasons
            .iter()
            .any(|r| r.contains("代表番号の可能性")),
        "{:?}",
        out[0].reasons
    );
    assert_eq!(out[0].matched[0].id, "1002");
}

#[test]
fn 代表番号が同じ別の会社は新しいにしない() {
    // 同じリストの中で、社名が違い電話番号が同じ 2 行
    let rows = vec![
        row(1, "サンプル測量", "03-0000-0001"),
        row(2, "テスト商事", "03-0000-0001"),
    ];
    let out = classify(&rows, Some(&[]), PORTAL);
    assert_eq!(out[0].bucket, OverlapBucket::New);
    assert_eq!(out[1].bucket, OverlapBucket::NeedsReview);
    assert_eq!(out[1].duplicate_of, Some(1));
    assert!(
        out[1].reasons[0].contains("1 行目と電話番号の下 9 桁が同じ"),
        "{:?}",
        out[1].reasons
    );

    // HubSpot 側にも同じ代表番号の別の会社がある
    let hs = vec![existing(
        ExistingKind::Company,
        "1002",
        "テスト商事",
        "03-0000-0001",
    )];
    let out = classify(&rows[..1], Some(&hs), PORTAL);
    assert_eq!(out[0].bucket, OverlapBucket::NeedsReview);
}

#[test]
fn 同じリストの中の重なりは2行目以降を判断が要るにする() {
    let rows = vec![
        row(1, "株式会社サンプル測量", "03-0000-0001"),
        row(2, "サンプル測量 東京支店", "03-0000-0001"),
        row(3, "サンプル測量", "03-0000-0002"),
    ];
    let out = classify(&rows, Some(&[]), PORTAL);
    assert_eq!(out[0].bucket, OverlapBucket::New);
    assert_eq!(out[1].bucket, OverlapBucket::NeedsReview);
    assert_eq!(out[1].duplicate_of, Some(1));
    assert!(out[1]
        .reasons
        .iter()
        .any(|r| r.contains("1 行目と社名が同じ")));
    assert!(out[1]
        .reasons
        .iter()
        .any(|r| r.contains("電話番号の下 9 桁も同じ")));
    // 社名が同じで電話番号が違う行も、重なりとして扱う
    assert_eq!(out[2].bucket, OverlapBucket::NeedsReview);
    assert_eq!(out[2].duplicate_of, Some(1));
}

#[test]
fn 番号が無い会社は番号なしとして判断が要るにする() {
    let rows = vec![
        row(1, "サンプル測量", ""),
        row(2, "サンプル工業", "03-0000-00"),
        row(3, "テスト商事", "03-0000-0001"),
    ];
    let out = classify(&rows, Some(&[]), PORTAL);
    assert_eq!(out[0].bucket, OverlapBucket::NeedsReview);
    assert!(out[0].no_phone);
    assert!(out[0].reasons.iter().any(|r| r.contains("番号なし")));
    assert_eq!(out[1].bucket, OverlapBucket::NeedsReview);
    assert!(out[1].no_phone);
    assert_eq!(out[2].bucket, OverlapBucket::New);
    assert!(!out[2].no_phone);
}

#[test]
fn 社名が前方一致するだけなら判断が要るにする() {
    // 受け取った社名が既存の社名の先頭と一致する (支店名が残った場合など)
    let rows = vec![row(1, "サンプル測量", "03-0000-0001")];
    let hs = vec![existing(
        ExistingKind::Company,
        "1001",
        "サンプル測量ホールディングス",
        "092-000-0003",
    )];
    let out = classify(&rows, Some(&hs), PORTAL);
    assert_eq!(out[0].bucket, OverlapBucket::NeedsReview);
    assert!(out[0].reasons.iter().any(|r| r.contains("前方一致")));

    // 既存の社名が受け取った社名の先頭と一致する
    let hs = vec![existing(
        ExistingKind::Company,
        "1001",
        "サンプル測量",
        "092-000-0003",
    )];
    let rows = vec![row(1, "サンプル測量ホールディングス", "03-0000-0001")];
    let out = classify(&rows, Some(&hs), PORTAL);
    assert_eq!(out[0].bucket, OverlapBucket::NeedsReview);
    assert!(out[0].reasons.iter().any(|r| r.contains("前方一致")));

    // 短い社名は前方一致と見なさない（4 文字未満）
    let bucket = |received: &str, known: &str| {
        let hs = vec![existing(
            ExistingKind::Company,
            "1001",
            known,
            "092-000-0003",
        )];
        classify(&[row(1, received, "03-0000-0001")], Some(&hs), PORTAL)[0].bucket
    };
    assert_eq!(bucket("見本", "見本測量"), OverlapBucket::New);
    // 長い方が支店名で終わっていれば、短い社名でも見落とさない
    assert_eq!(
        bucket("株式会社見本", "株式会社見本横浜支店"),
        OverlapBucket::NeedsReview
    );
    assert_eq!(
        bucket("株式会社見本横浜営業所", "株式会社見本"),
        OverlapBucket::NeedsReview
    );
}

#[test]
fn 同じリストの中で社名が前方一致する行も判断が要るにする() {
    for (a, b) in [
        ("株式会社見本", "株式会社見本横浜支店"),
        ("株式会社見本横浜支店", "株式会社見本"),
        ("サンプル測量", "サンプル測量横浜"),
    ] {
        let rows = vec![row(1, a, "03-0000-0001"), row(2, b, "045-000-0002")];
        let out = classify(&rows, Some(&[]), PORTAL);
        assert_eq!(out[0].bucket, OverlapBucket::New, "{a}");
        assert_eq!(out[1].bucket, OverlapBucket::NeedsReview, "{b}");
        assert_eq!(out[1].duplicate_of, Some(1));
        assert!(out[1].reasons[0].contains("前方一致"));
    }
}

#[test]
fn 社名は一致するが電話番号が一致する記録が別の会社なら判断が要るにする() {
    let rows = vec![row(1, "サンプル測量", "03-0000-0001")];
    let hs = vec![
        existing(
            ExistingKind::Company,
            "1001",
            "サンプル測量",
            "092-000-0003",
        ),
        existing(ExistingKind::Deal, "2001", "テスト商事", "03-0000-0001"),
    ];
    let out = classify(&rows, Some(&hs), PORTAL);
    assert_eq!(out[0].bucket, OverlapBucket::NeedsReview);
    assert!(
        out[0].reasons.iter().any(|r| r.contains("別の会社")),
        "{:?}",
        out[0].reasons
    );
    assert_eq!(out[0].matched.len(), 2);
    assert_eq!(
        out[0].matched[1].url,
        "https://app.hubspot.com/contacts/1234/record/0-3/2001/"
    );
}

#[test]
fn 社名を正規化すると空になる行は新しいにしない() {
    // 法人格だけの表記 (正規化すると空)
    let rows = vec![row(1, "株式会社", "03-0000-0001")];
    let out = classify(&rows, Some(&[]), PORTAL);
    assert_eq!(out[0].bucket, OverlapBucket::NeedsReview);
    assert!(
        out[0]
            .reasons
            .iter()
            .any(|r| r.contains("社名を正規化すると空")),
        "{:?}",
        out[0].reasons
    );
}

#[test]
fn hubspotと照らしていないときは新しいを作らない() {
    let rows = vec![
        row(1, "サンプル測量", "03-0000-0001"),
        row(2, "サンプル測量", "03-0000-0001"),
        row(3, "テスト商事", ""),
    ];
    let out = classify(&rows, None, PORTAL);
    assert!(out.iter().all(|r| r.bucket == OverlapBucket::NeedsReview));
    assert!(out.iter().all(|r| !r.reasons.is_empty()));
    assert!(out[0].reasons.iter().any(|r| r.contains("照らしていない")));
    // 照らしていない行も、同じリストの中の重なりと番号なしは separately わかる
    assert_eq!(out[1].duplicate_of, Some(1));
    assert!(out[2].no_phone);
}

// ---------------------------------------------------------------------------
// 配る案
// ---------------------------------------------------------------------------

fn classified(names: &[(&str, &str)]) -> Vec<ClassifiedRow> {
    classify(
        &names
            .iter()
            .enumerate()
            .map(|(i, (n, p))| row(i as u32 + 1, n, p))
            .collect::<Vec<_>>(),
        Some(&[]),
        PORTAL,
    )
}

#[test]
fn 配る案は新しい行だけをfsとbpoに分ける() {
    let mut rows = classified(&[
        ("サンプル測量", "03-0000-0001"),
        ("サンプル工業", "06-0000-0002"),
        ("テスト商事", "092-000-0003"),
        ("テスト物流", "011-000-0004"),
    ]);
    // 判断が要る行を 1 件混ぜる (配る案には入らない)
    rows[3].bucket = OverlapBucket::NeedsReview;
    let cfg = AssignConfig {
        bpo_share_percent: Some(50),
        fs_assignees: vec!["fs-a".to_string(), "fs-b".to_string()],
        bpo_assignees: vec!["bpo-a".to_string()],
        ..AssignConfig::default()
    };
    let plan = build_plan(&mut rows, &cfg);
    assert_eq!(plan.total, 3);
    assert_eq!(plan.fs_count + plan.bpo_count, plan.total);
    assert_eq!(plan.fs_count, 2);
    assert_eq!(plan.bpo_count, 1);
    assert_eq!(plan.unassigned, 0);
    assert_eq!(
        plan.per_assignee,
        vec![
            AssigneeCount {
                team: Team::Fs,
                assignee: "fs-a".to_string(),
                count: 1
            },
            AssigneeCount {
                team: Team::Fs,
                assignee: "fs-b".to_string(),
                count: 1
            },
            AssigneeCount {
                team: Team::Bpo,
                assignee: "bpo-a".to_string(),
                count: 1
            },
        ]
    );
    // 判断が要る行には配る先が付かない
    assert_eq!(rows[3].team, None);
    assert_eq!(rows[3].assignee, None);
    // 新しい行の合計は、受け取った行の新しい分の数と合う
    let new_rows = rows
        .iter()
        .filter(|r| r.bucket == OverlapBucket::New)
        .count() as u32;
    assert_eq!(plan.total, new_rows);
}

#[test]
fn 担当の設定が空なら担当なしで件数だけ出す() {
    let mut rows = classified(&[
        ("サンプル測量", "03-0000-0001"),
        ("サンプル工業", "06-0000-0002"),
    ]);
    let plan = build_plan(&mut rows, &AssignConfig::default());
    assert_eq!(plan.total, 2);
    assert_eq!(plan.unassigned, 2);
    assert!(plan.per_assignee.is_empty());
    assert!(rows.iter().all(|r| r.assignee.is_none()));
    assert!(rows.iter().all(|r| r.team.is_some()));
}

#[test]
fn bpoの割合は設定で変える() {
    let mut rows = classified(&[
        ("サンプル測量", "03-0000-0001"),
        ("サンプル工業", "06-0000-0002"),
        ("テスト商事", "092-000-0003"),
        ("テスト物流", "011-000-0004"),
    ]);
    let all_fs = AssignConfig {
        bpo_share_percent: Some(0),
        ..AssignConfig::default()
    };
    let plan = build_plan(&mut rows, &all_fs);
    assert_eq!((plan.fs_count, plan.bpo_count), (4, 0));

    let mut rows = classified(&[
        ("サンプル測量", "03-0000-0001"),
        ("サンプル工業", "06-0000-0002"),
        ("テスト商事", "092-000-0003"),
        ("テスト物流", "011-000-0004"),
    ]);
    let all_bpo = AssignConfig {
        bpo_share_percent: Some(100),
        ..AssignConfig::default()
    };
    let plan = build_plan(&mut rows, &all_bpo);
    assert_eq!((plan.fs_count, plan.bpo_count), (0, 4));
}

#[test]
fn 割り方の設定は壊れていたら既定にしない() {
    let cfg =
        AssignConfig::from_json(r#"{"bpo_share_percent":30,"fs_assignees":["fs-a"]}"#).unwrap();
    assert_eq!(cfg.bpo_share_percent, Some(30));
    assert_eq!(cfg.fs_assignees, vec!["fs-a".to_string()]);
    assert!(cfg.bpo_assignees.is_empty());

    assert!(AssignConfig::from_json(r#"{"bpo_share_percent":101}"#).is_err());
    assert!(AssignConfig::from_json("{}").is_ok());
    assert!(AssignConfig::from_json("not json").is_err());
    assert!(AssignConfig::from_json(r#"{"unknown":1}"#).is_err());

    assert_eq!(
        AssignConfig::from_env_value(None).unwrap(),
        AssignConfig::default()
    );
    assert_eq!(
        AssignConfig::from_env_value(Some("  ")).unwrap(),
        AssignConfig::default()
    );
    assert!(AssignConfig::from_env_value(Some("{")).is_err());
}

// ---------------------------------------------------------------------------
// CSV
// ---------------------------------------------------------------------------

#[test]
fn 式として読まれうる値は先頭に印を付けて出す() {
    assert_eq!(guard_csv_value("=1+1"), "'=1+1");
    assert_eq!(guard_csv_value("+SUM(A1)"), "'+SUM(A1)");
    assert_eq!(guard_csv_value("-2"), "'-2");
    assert_eq!(guard_csv_value("@IMPORT"), "'@IMPORT");
    assert_eq!(guard_csv_value("\t=1"), "'\t=1");
    for full in ["＝1", "＋1", "－1", "＠A"] {
        assert_eq!(guard_csv_value(full), format!("'{full}"));
    }
    // 先頭の空白は見て、中身は変えない
    assert_eq!(guard_csv_value("  =1"), "'  =1");
    // 安全な値はそのまま
    assert_eq!(guard_csv_value("サンプル測量"), "サンプル測量");
    assert_eq!(guard_csv_value(""), "");
}

#[test]
fn 取り込み用のcsvは新しい行だけで式として読まれない() {
    let mut rows = classify(
        &[
            ReceivedRow {
                row_no: 1,
                company_name: "=cmd|' /C calc'!A0".to_string(),
                address: "東京都".to_string(),
                phone: "+81-3-0000-0001".to_string(),
                houjin: String::new(),
                has_job: Some(true),
                industry: String::new(),
                employees: None,
                decided_new: false,
            },
            ReceivedRow {
                row_no: 2,
                company_name: "サンプル測量".to_string(),
                address: "大阪府".to_string(),
                phone: "06-0000-0002".to_string(),
                houjin: String::new(),
                has_job: None,
                industry: String::new(),
                employees: None,
                decided_new: false,
            },
            ReceivedRow {
                row_no: 3,
                company_name: "テスト商事".to_string(),
                address: "福岡県".to_string(),
                phone: "092-000-0003".to_string(),
                houjin: String::new(),
                has_job: Some(false),
                industry: String::new(),
                employees: None,
                decided_new: false,
            },
        ],
        Some(&[]),
        PORTAL,
    );
    rows[2].bucket = OverlapBucket::NeedsReview;
    let cfg = AssignConfig {
        bpo_share_percent: Some(0),
        fs_assignees: vec!["-fs@example.com".to_string()],
        bpo_assignees: vec![],
        ..AssignConfig::default()
    };
    build_plan(&mut rows, &cfg);
    let out = to_csv(&rows, "試し");

    assert!(out.starts_with('\u{feff}'), "BOM が無い");
    let body = &out['\u{feff}'.len_utf8()..];
    let lines: Vec<&str> = body.lines().collect();
    assert_eq!(lines[0], CSV_HEADERS.join(","));
    // 1 行目: 式として読まれない・電話番号は国内の形
    assert!(lines[1].starts_with("'=cmd"), "{:?}", lines[1]);
    assert!(lines[1].contains("0300000001"), "{:?}", lines[1]);
    assert!(lines[1].contains("あり"), "{:?}", lines[1]);
    assert!(
        lines[1].contains("リクロジ受注管理_アポ前,未済"),
        "{:?}",
        lines[1]
    );
    assert!(lines[1].contains("'-fs@example.com"), "{:?}", lines[1]);
    // 2 行目: そのまま
    assert_eq!(
        lines[2],
        "サンプル測量,06-0000-0002,大阪府,,,サンプル測量,リクロジ受注管理_アポ前,未済,'-fs@example.com,試し,06-0000-0002,大阪府,,,,"
    );
    // 判断が要る行は入らない
    assert_eq!(lines.len(), 3);
    assert!(!body.contains("テスト商事"));
}

#[test]
fn 電話番号はcsvに安全な形で書く() {
    assert_eq!(phone_for_csv("03-0000-0001"), "03-0000-0001");
    assert_eq!(phone_for_csv(" (03) 0000-0001 "), "(03) 0000-0001");
    assert_eq!(phone_for_csv("+81-3-0000-0001"), "0300000001");
    assert_eq!(phone_for_csv("０３ー００００ー０００１"), "0300000001");
    assert_eq!(phone_for_csv("=03-0000-0001"), "0300000001");
    assert_eq!(phone_for_csv(""), "");
    assert_eq!(phone_for_csv("番号なし"), "");
}

// ---------------------------------------------------------------------------
// 応答まで
// ---------------------------------------------------------------------------

#[test]
fn 受け取った件数と配る案の合計が合う() {
    let data = csv(&[
        "サンプル測量,東京都,03-0000-0001,あり",
        "サンプル測量,東京都,03-0000-0001,あり",
        "テスト商事,福岡県,092-000-0003,なし",
        "番号なし工業,大阪府,,あり",
        "サンプル工業,大阪府,06-0000-0002,あり",
    ]);
    let hs = vec![existing(
        ExistingKind::Company,
        "1001",
        "サンプル工業",
        "06-0000-0002",
    )];
    let response = build_response(
        &data,
        Some(&hs),
        &AssignConfig::default(),
        &limits(),
        PORTAL,
    )
    .unwrap();

    assert_eq!(response.hubspot_source, HubspotSource::Request);
    assert_eq!(response.existing_count, 1);
    assert_eq!(response.counts.total, 5);
    assert_eq!(response.counts.new, 2);
    assert_eq!(response.counts.existing, 1);
    assert_eq!(response.counts.needs_review, 2);
    assert_eq!(response.counts.no_phone, 1);
    assert_eq!(response.counts.within_list_duplicates, 1);
    assert_eq!(
        response.counts.new + response.counts.existing + response.counts.needs_review,
        response.counts.total
    );
    // 配る案の合計は新しい行の数と合う
    assert_eq!(response.plan.total, response.counts.new);
    assert_eq!(
        response.plan.fs_count + response.plan.bpo_count,
        response.plan.total
    );
    // すべての行に理由が付いている
    assert!(response.rows.iter().all(|r| !r.reasons.is_empty()));
    // 確かめ用の記録で照らしただけでは、取り込み用の CSV を作らない
    assert_eq!(response.csv, "");
    // 担当が空の行は CSV に入れない
    assert_eq!(to_csv(&response.rows, "試し").lines().count(), 1);
    // CSV には、担当の決まった新しい行だけ
    let cfg = assign(r#"{"fs_assignees":["fs@example.com"],"bpo_assignees":["bpo@example.com"]}"#);
    let assigned = build_response(&data, Some(&hs), &cfg, &limits(), PORTAL).unwrap();
    let csv = to_csv(&assigned.rows, "試し");
    let body = &csv['\u{feff}'.len_utf8()..];
    assert_eq!(body.lines().count(), 1 + response.counts.new as usize);
    assert!(body.contains("テスト商事"));
    assert!(!body.contains("サンプル工業"));
    assert!(!body.contains("番号なし工業"));
    // 番号なしの注意が出る
    assert!(response
        .problems
        .iter()
        .any(|p| p.contains("電話番号が無い会社が 1 件")));
    // 担当が空なので注意が出る
    assert!(response
        .problems
        .iter()
        .any(|p| p.contains("担当が設定されていません")));
}

#[test]
fn 照らしていないときは新しい0件でcsvも空になる() {
    let data = csv(&["サンプル測量,東京都,03-0000-0001,あり"]);
    let response =
        build_response(&data, None, &AssignConfig::default(), &limits(), PORTAL).unwrap();
    assert_eq!(response.hubspot_source, HubspotSource::None);
    assert_eq!(response.counts.new, 0);
    assert_eq!(response.counts.needs_review, 1);
    assert_eq!(response.plan.total, 0);
    assert_eq!(response.csv, "");
    assert!(response
        .problems
        .iter()
        .any(|p| p.contains("照らしていません")));
}

#[test]
fn 式として読まれる値のある行を知らせる() {
    let data = csv(&[
        "＝サンプル測量,東京都,03-0000-0001,あり",
        "テスト商事,福岡県,092-000-0003,なし",
    ]);
    let response = build_response(
        &data,
        Some(&[]),
        &AssignConfig::default(),
        &limits(),
        PORTAL,
    )
    .unwrap();
    assert!(
        response
            .problems
            .iter()
            .any(|p| p.contains("式として読まれる") && p.contains("（1 行目）")),
        "{:?}",
        response.problems
    );
}

#[test]
fn 会社名が空の行は読まずに数だけ出す() {
    let data = "会社名,所在地,電話番号,求人\n,東京都,03-0000-0001,あり\nサンプル測量,東京都,03-0000-0002,あり\n";
    let response = build_response(
        data.as_bytes(),
        Some(&[]),
        &AssignConfig::default(),
        &limits(),
        PORTAL,
    )
    .unwrap();
    assert_eq!(response.counts.total, 1);
    assert_eq!(response.counts.skipped, 1);
    assert!(response
        .problems
        .iter()
        .any(|p| p.contains("会社名が空の行が 1 件")));
}

#[test]
fn 応答の形はserdeとtsの型で同じ名前になる() {
    let data = csv(&["サンプル測量,東京都,03-0000-0001,あり"]);
    let response = build_response(
        &data,
        Some(&[]),
        &AssignConfig::default(),
        &limits(),
        PORTAL,
    )
    .unwrap();
    let v = serde_json::to_value(&response).unwrap();
    let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "limits",
            "hubspot_source",
            "existing_count",
            "encoding",
            "counts",
            "rows",
            "plan",
            "csv",
            "import_count",
            "no_phone_csv",
            "review_csv",
            "problems"
        ]
    );
    assert_eq!(v["hubspot_source"], "request");
    assert_eq!(v["rows"][0]["bucket"], "new");
    assert_eq!(v["rows"][0]["team"], "fs");
    assert_eq!(v["rows"][0]["assignee"], serde_json::Value::Null);
    assert_eq!(v["rows"][0]["has_job"], true);

    let decl = ListIntakeResponse::decl(&ts_rs::Config::default());
    for field in [
        "limits: IntakeLimits,",
        "hubspot_source: HubspotSource,",
        "counts: IntakeCounts,",
        "rows: Array<ClassifiedRow>,",
        "plan: Plan,",
        "csv: string,",
        "problems: Array<string>,",
    ] {
        assert!(decl.contains(field), "{field} が無い: {decl}");
    }
}

// ---------------------------------------------------------------------------
// 引用符の閉じ忘れと、支店どうし (レビュー PR767 の 2 回目)
// ---------------------------------------------------------------------------

/// 10 行のリスト。`broken` 行目 (データ行) だけ差し替え、7 行目には正しい引用符がある。
fn ten_rows(broken: &str) -> Vec<u8> {
    let rows: Vec<String> = (1..=10)
        .map(|n| match n {
            3 => broken.to_string(),
            7 => "会社07,\"東京都,千代田区\",03-0000-0007,あり".to_string(),
            _ => format!("会社{n:02},東京都,03-0000-00{n:02},あり"),
        })
        .collect();
    csv(&rows.iter().map(String::as_str).collect::<Vec<_>>())
}

#[test]
fn 引用符の閉じ忘れで後ろの行が消えたり別の番号が付いたりしない() {
    for broken in [
        "\"会社03,東京都,03-0000-0003,あり",
        "会社03,\"東京都,03-0000-0003,あり",
        "会社03,東京都,\"03-0000-0003,あり",
        "会社03,東京都,03-0000-0003,\"あり",
        "会社03\",東京都,03-0000-0003,あり",
        "\"会社\"03,東京都,03-0000-0003,あり",
    ] {
        let parsed = parse_received(&ten_rows(broken), &limits()).unwrap();
        assert_eq!(parsed.rows.len(), 10, "{broken}");
        assert!(parsed.unreadable_lines.is_empty(), "{broken}");
        for (n, r) in (1..=10).zip(&parsed.rows) {
            assert_eq!(r.phone, format!("03-0000-00{n:02}"), "{broken}");
        }
        assert_eq!(parsed.rows[6].address, "東京都,千代田区", "{broken}");
        assert_eq!(
            normalize_company_name(&parsed.rows[2].company_name),
            "会社03",
            "{broken}"
        );
    }
    let parsed = parse_received(&ten_rows("\"会社03,東京都,03-0000-0003,あり"), &limits()).unwrap();
    assert_eq!(parsed.loose_quote_lines, vec![4]);
}

#[test]
fn 閉じ忘れの引用符どうしがつながらない() {
    // 3 行目の頭と 5 行目の住所の後ろに 1 つずつ。つなげると列の数は合うが、間の行が消える
    let data = csv(&[
        "会社01,東京都,03-0000-0001,あり",
        "会社02,東京都,03-0000-0002,あり",
        "\"会社03,東京都,03-0000-0003,あり",
        "会社04,東京都,03-0000-0004,あり",
        "会社05\",東京都,03-0000-0005,あり",
    ]);
    let parsed = parse_received(&data, &limits()).unwrap();
    assert_eq!(parsed.rows.len(), 5);
}

#[test]
fn 列の数が合わない行は行番号を出して読まない() {
    let data = csv(&[
        "会社01,東京都,03-0000-0001,あり",
        "\"会社02,東京都,千代田区,03-0000-0002,あり",
        "会社03,東京都",
        "会社04,東京都,03-0000-0004,あり,,",
    ]);
    let parsed = parse_received(&data, &limits()).unwrap();
    assert_eq!(parsed.unreadable_lines, vec![3, 4]);
    assert_eq!(parsed.rows.len(), 2);
    let res = build_response(&data, None, &AssignConfig::default(), &limits(), PORTAL).unwrap();
    assert!(
        res.problems
            .iter()
            .any(|p| p.contains("読めない行が 2 件") && p.contains("3・4 行目")),
        "{:?}",
        res.problems
    );
}

#[test]
fn 正しく閉じた引用符の中の改行と区切りは1件として読む() {
    let data = "会社名,所在地,電話番号,求人\r\n\
                会社01,\"東京都,千代田区\r\n1-1\",03-0000-0001,あり\r\n\
                \r\n\
                \"会社\"\"02\"\"\",東京都,03-0000-0002,\"あり\"\r\n\
                会社03,東京都,03-0000-0003";
    let parsed = parse_received(data.as_bytes(), &limits()).unwrap();
    assert_eq!(parsed.rows.len(), 2);
    assert_eq!(parsed.rows[0].address, "東京都,千代田区\n1-1");
    assert_eq!(parsed.rows[1].company_name, "会社\"02\"");
    assert_eq!(parsed.rows[1].has_job, Some(true));
    // 改行を含む 1 件は 2 行と数えるので、最後の行は 6 行目
    assert_eq!(parsed.unreadable_lines, vec![6]);
    assert!(parsed.loose_quote_lines.is_empty());
}

#[test]
fn 支店の名前だけが違う社名は判断が要るにする() {
    for (a, b) in [
        ("サンプル測量横浜支店", "サンプル測量川崎支店"),
        (
            "サンプル測量株式会社横浜支店",
            "サンプル測量株式会社川崎支店",
        ),
        ("サンプル測量株式会社横浜支店", "サンプル測量川崎営業所"),
        ("見本横浜支店", "見本川崎支店"),
        ("見本株式会社横浜支店", "見本株式会社駅前支店"),
        ("サンプル食堂 横浜店", "サンプル食堂 川崎駅前店"),
        ("見本横浜店", "見本鶴見店"),
    ] {
        let rows = vec![row(1, a, "03-0000-0001"), row(2, b, "03-0000-0002")];
        let out = classify(&rows, Some(&[]), PORTAL);
        assert_eq!(out[0].bucket, OverlapBucket::New, "{a}");
        assert_eq!(out[1].bucket, OverlapBucket::NeedsReview, "{a} / {b}");
        assert_eq!(out[1].duplicate_of, Some(1), "{a} / {b}");

        let hs = vec![existing(ExistingKind::Company, "1001", a, "03-0000-0001")];
        let out = classify(&rows[1..], Some(&hs), PORTAL);
        assert_eq!(out[0].bucket, OverlapBucket::NeedsReview, "{a} / {b}");
        assert_eq!(out[0].matched.len(), 1, "{a} / {b}");
    }
}

#[test]
fn 別の会社の支店と店で終わる社名は新しいのまま() {
    for (a, b) in [
        ("サンプル測量横浜支店", "テスト商事川崎支店"),
        ("サンプル工務店", "サンプル書店"),
    ] {
        let rows = vec![row(1, a, "03-0000-0001"), row(2, b, "03-0000-0002")];
        let out = classify(&rows, Some(&[]), PORTAL);
        assert_eq!(out[1].bucket, OverlapBucket::New, "{a} / {b}");
    }
}

// ---------------------------------------------------------------------------
// 均等な割り方 (D103) と、番号なしの一覧 (D101)
// ---------------------------------------------------------------------------

fn assign(json: &str) -> AssignConfig {
    AssignConfig::from_json(json).unwrap()
}

/// 当たり合わない社名を n 件 (先頭の 4 文字が全部違う)
fn many(n: u32) -> Vec<ReceivedRow> {
    (0..n)
        .map(|i| {
            let c = |k: u32| char::from_u32(0x4e00 + i * 7 + k).unwrap();
            let name: String = (0..5).map(c).collect();
            row(i + 1, &name, &format!("03-{:04}-{:04}", i + 1, i + 1))
        })
        .collect()
}

#[test]
fn 割合の設定が無ければfsとbpoの全員で件数を均等にする() {
    let cfg = assign(r#"{"fs_assignees":["fs-a"],"bpo_assignees":["bpo-a","bpo-b","bpo-c"]}"#);
    let mut rows = classify(&many(10), Some(&[]), PORTAL);
    let plan = build_plan(&mut rows, &cfg);
    assert_eq!((plan.total, plan.unassigned), (10, 0));
    let counts: Vec<u32> = plan.per_assignee.iter().map(|a| a.count).collect();
    assert_eq!(counts, [3, 3, 2, 2], "多い人と少ない人の差は 1 件まで");
    assert_eq!((plan.fs_count, plan.bpo_count), (3, 7));
}

#[test]
fn 同じ会社かもしれない行は先の行と同じ担当にまとめて件数に入れない() {
    let cfg = assign(r#"{"fs_assignees":["fs-a","fs-b"],"bpo_assignees":["bpo-a"]}"#);
    let mut rows = classified(&[
        ("サンプル測量", "03-0000-0001"),
        ("テスト商事", "06-0000-0002"),
        ("サンプル測量 東京支店", "03-0000-0003"),
        ("サンプル測量", ""),
    ]);
    let plan = build_plan(&mut rows, &cfg);
    assert_eq!((plan.total, plan.same_company), (2, 1));
    assert_eq!(rows[2].duplicate_of, Some(1));
    assert_eq!(rows[2].assignee, rows[0].assignee);
    assert_ne!(rows[1].assignee, rows[0].assignee);
    assert_eq!(rows[3].team, None, "番号なしの行は配らない");
    assert!(
        !to_csv(&rows, "試し").contains("東京支店"),
        "人が見るまで取り込まない"
    );
}

#[test]
fn 配る基準は設定で足せて既定は空() {
    assert!(AssignConfig::default().rules.is_empty());
    let cfg = assign(
        r#"{"fs_assignees":["fs-a"],"bpo_assignees":["bpo-a","bpo-b"],"rules":[
            {"industries":["製造"],"employees_min":100,"team":"fs"},
            {"regions":["京都"],"team":"bpo","assignees":["bpo-b"]}
        ]}"#,
    );
    let data = "会社名,所在地,電話番号,業種,従業員数\n\
        甲乙丙丁,大阪府,03-0000-0001,製造業,\"1,200名\"\n\
        春夏秋冬,大阪府,03-0000-0002,製造業,100〜300名\n\
        東西南北,〒600-0000 京都府,03-0000-0003,運送,30\n\
        山川草木,東京都,03-0000-0004,運送,30\n";
    let parsed = parse_received(data.as_bytes(), &limits()).unwrap();
    let employees: Vec<_> = parsed.rows.iter().map(|r| r.employees).collect();
    assert_eq!(employees, [Some(1200), None, Some(30), Some(30)]);
    let mut rows = classify(&parsed.rows, Some(&[]), PORTAL);
    build_plan(&mut rows, &cfg);
    assert_eq!(rows[0].assignee.as_deref(), Some("fs-a"));
    // 人数が読めない会社は基準に当てず、均等な割り方に回す
    assert_eq!(rows[1].assignee.as_deref(), Some("bpo-a"));
    assert_eq!(rows[2].assignee.as_deref(), Some("bpo-b"));
    // 「東京都」は「京都」に当たらない
    assert!(!cfg.rules[1].matches(&rows[3]));

    for bad in [
        r#"{"rules":[{"team":"fs"}]}"#,
        r#"{"rules":[{"regions":[""],"team":"fs"}]}"#,
    ] {
        assert!(AssignConfig::from_json(bad).is_err(), "{bad}");
    }
}

#[test]
fn 番号なしの一覧は番号を入れてそのまま読み込み直せる() {
    let data = csv(&[
        "サンプル測量,東京都,,あり",
        "テスト商事,大阪府,06-0000-0002,なし",
        "=架空工業,福岡県,12345,",
    ]);
    let res = build_response(&data, None, &AssignConfig::default(), &limits(), PORTAL).unwrap();
    let list = res.no_phone_csv;
    assert_eq!(list.lines().count(), 3, "見出しと番号なしの 2 件: {list}");
    assert!(!list.contains("テスト商事"));
    assert!(list.contains("'=架空工業"), "式として読ませない");

    let filled = list.replace("サンプル測量,東京都,,", "サンプル測量,東京都,03-0000-0001,");
    let again = parse_received(filled.as_bytes(), &limits()).unwrap();
    assert_eq!(again.rows[0].company_name, "サンプル測量");
    assert_eq!(
        phone_tail9(&again.rows[0].phone).as_deref(),
        Some("300000001")
    );

    let none = csv(&["テスト商事,大阪府,06-0000-0002,なし"]);
    let res = build_response(&none, None, &AssignConfig::default(), &limits(), PORTAL).unwrap();
    assert!(res.no_phone_csv.is_empty());
}

#[test]
fn 取り込み用のcsvはhubspotを読み切ったときだけ作る() {
    let data = csv(&["サンプル測量,東京都,03-0000-0001,あり"]);
    let parsed = parse_received(&data, &limits()).unwrap();
    let of = |source, cfg: &AssignConfig| {
        respond(&parsed, Some(&[]), source, 500, cfg, &limits(), PORTAL)
    };
    let cfg = assign(r#"{"fs_assignees":["fs@example.com"]}"#);
    let res = of(HubspotSource::Hubspot, &cfg);
    assert!(res.csv.contains("サンプル測量"));
    assert_eq!((res.existing_count, res.import_count), (500, 1));
    assert!(of(HubspotSource::Request, &cfg).csv.is_empty());

    // 担当が空・メールの形でない行は、取り込むとどの行にも出なくなるので入れない
    for (cfg, why) in [
        (AssignConfig::default(), "担当が決まっていません"),
        (
            assign(r#"{"fs_assignees":["架空"]}"#),
            "メールアドレスの形ではありません",
        ),
    ] {
        let res = of(HubspotSource::Hubspot, &cfg);
        assert_eq!((res.counts.new, res.import_count), (1, 0));
        assert!(res.csv.is_empty());
        let p = res.problems.join("");
        assert!(
            p.contains("1 件は、取り込み用の CSV に入れていません") && p.contains(why),
            "{p}"
        );
    }
}

/// 保存し直して壊れた番号は、人が「新しい」と書いても取り込みに回さない。黙って直さない
#[test]
fn 壊れた番号の行は止めて知らせる() {
    let cfg = assign(r#"{"fs_assignees":["fs@example.com"]}"#);
    let run = |data: &str| {
        let parsed = parse_received(data.as_bytes(), &limits()).unwrap();
        let hs = HubspotSource::Hubspot;
        respond(&parsed, Some(&[]), hs, 0, &cfg, &limits(), PORTAL)
    };
    let head = "会社名,電話番号,法人番号,判断";
    for (bad, part) in [
        ("架空工業,300000001,,新しい", "頭の 0"),
        ("架空工業,9000000001,,新しい", "頭の 0"),
        ("架空工業,3.0E+09,,新しい", "頭の 0"),
        ("架空工業,03-0000-0001,1.23457E+12,新しい", "13 桁"),
    ] {
        let res = run(&format!("{head}\n{bad}\n"));
        assert_eq!((res.counts.new, res.import_count), (0, 0), "{bad}");
        assert!(res.rows[0].reasons.join("").contains(part), "{bad}");
        assert!(
            res.problems.join("").contains("壊れている行が 1 件"),
            "{bad}"
        );
    }
    for good in [
        "架空工業,+81 3-0000-0001,,",
        "架空工業,03-0000-0001,不明,",
        "架空工業,(03)0000-0001,1234567890123,",
    ] {
        assert_eq!(run(&format!("{head}\n{good}\n")).import_count, 1, "{good}");
    }
    // 保存し直す一覧の番号は、文字として残る形で書き、読み込むと元に戻る
    assert_eq!(csv_number("0300000001"), "'0300000001");
    assert_eq!(csv_number("03-0000-0001"), "03-0000-0001");
    let again = run(&format!("{head}\n架空工業,'0300000001,'1234567890123,\n"));
    assert_eq!(again.rows[0].phone, "0300000001");
    assert_eq!(again.rows[0].houjin, "1234567890123");
}

/// 法人番号が同じ取引があれば、社名も電話番号も違っても「ある」。違うだけでは「無い」とも「ある」とも決めない
#[test]
fn 法人番号が同じ取引があればhubspotにあるにする() {
    let data = "会社名,電話番号,法人番号\n今の名前の会社,,1-2345-6789-0123\nテスト商事,06-0000-0002,2222222222222\n架空工業,092-000-0003,1701-000000-5\n";
    let deal = |id: &str, name: &str, houjin: &str| ExistingEntry {
        houjin: houjin.to_string(),
        ..existing(ExistingKind::Deal, id, name, "")
    };
    let list = [
        deal("9001", "前の名前の会社", "1234567890123"),
        deal("9002", "テスト商事＿本社", "3333333333333"),
        deal("9003", "13 桁でない番号の会社", "1701-000000-5"),
    ];
    let res = build_response(
        data.as_bytes(),
        Some(&list),
        &AssignConfig::default(),
        &limits(),
        PORTAL,
    )
    .unwrap();
    let r = &res.rows;
    assert_eq!(r[0].bucket, OverlapBucket::Existing);
    assert_eq!(r[0].matched[0].id, "9001");
    assert_eq!(r[0].matched[0].matched_on, ["houjin"]);
    assert_eq!(r[1].bucket, OverlapBucket::NeedsReview);
    // 13 桁で読めない法人番号では照らせないので、新しいとは決めない
    assert_eq!(r[2].bucket, OverlapBucket::NeedsReview);
    assert_eq!(res.counts.no_phone, 0, "ある会社の番号は調べなくてよい");
}

/// 法人番号が同じでも、支店・拠点の名前が違えば「判断が要る」。どの記録とも拠点が同じでないときだけ
#[test]
fn 法人番号が同じでも拠点の名前が違えば判断が要るにする() {
    let bucket = |name: &str, deals: &[&[&str]]| {
        let data = format!("会社名,電話番号,法人番号\n{name},03-0000-0001,1234567890123\n");
        let list: Vec<ExistingEntry> = deals
            .iter()
            .enumerate()
            .flat_map(|(i, names)| {
                names.iter().map(move |n| ExistingEntry {
                    houjin: "1234567890123".to_string(),
                    ..existing(ExistingKind::Deal, &i.to_string(), n, "")
                })
            })
            .collect();
        let cfg = AssignConfig::default();
        let res = build_response(data.as_bytes(), Some(&list), &cfg, &limits(), PORTAL).unwrap();
        let r = &res.rows[0];
        assert_eq!(
            r.reasons.iter().any(|x| x.contains("拠点の名前が違う")),
            r.bucket == OverlapBucket::NeedsReview
        );
        r.bucket
    };
    use OverlapBucket::{Existing, NeedsReview};
    for (name, deals, want) in [
        ("架空工業", &[&["架空工業株式会社＿本社"][..]][..], Existing),
        ("架空工業 本社", &[&["契約①＿株式会社架空工業"]], Existing),
        ("架空工業", &[&["分割②_架空工業株式会社_"]], Existing),
        (
            "架空工業",
            &[&["架空工業株式会社＿大阪営業所"]],
            NeedsReview,
        ),
        ("架空工業 東京支店", &[&["架空工業株式会社"]], NeedsReview),
        (
            "架空工業 東京支店",
            &[&["架空工業株式会社＿横浜支店"]],
            NeedsReview,
        ),
        (
            "架空工業東京支店",
            &[&["架空工業株式会社＿東京支店"]],
            Existing,
        ),
        (
            "架空工業 東京支店",
            &[&["株式会社架空工業　東京支店"]],
            Existing,
        ),
        ("テスト食堂 駅前店", &[&["テスト食堂 南口店"]], NeedsReview),
        ("架空工業 大阪本社", &[&["架空工業 東京本社"]], NeedsReview),
        // 取引名にだけ拠点の名前があれば、その拠点の取引
        (
            "架空工業",
            &[&["架空工業＿大阪", "架空工業株式会社"]],
            NeedsReview,
        ),
        (
            "架空工業",
            &[&["架空工業＿大阪"], &["架空工業＿本社"]],
            Existing,
        ),
    ] {
        assert_eq!(bucket(name, deals), want, "{name} {deals:?}");
    }
}

/// A02: 見本のファイルが、照らし → 配る案 → 取り込み用の CSV → 「配ったリストに架電する」の対象になる形まで通る
#[test]
fn 見本のリストが取り込んで架電を始める形まで通る() {
    let data = "会社名,住所,電話番号,法人番号,業種,従業員数,求人\n\
        甲乙丙丁株式会社,東京都架空区1,03-0000-0001,1234567890123,運送,120,あり\n\
        春夏秋冬株式会社,大阪府架空市2,06-0000-0002,,製造,40,なし\n\
        東西南北株式会社,福岡県架空市3,092-000-0003,,運送,30,\n\
        山川草木株式会社,広島県架空市4,082-000-0004,,運送,30,あり\n";
    let hs = [
        // 社名と電話番号の両方が同じ取引
        existing(ExistingKind::Deal, "1", "東西南北", "0920000003"),
        // 社名だけが同じ
        existing(ExistingKind::Deal, "2", "山川草木", "082-999-9999"),
    ];
    let cfg = assign(r#"{"fs_assignees":["fs@example.com"],"bpo_assignees":["bpo@example.com"]}"#);
    let run = |data: &str| {
        let parsed = parse_received(data.as_bytes(), &limits()).unwrap();
        respond(
            &parsed,
            Some(&hs),
            HubspotSource::Hubspot,
            2,
            &cfg,
            &limits(),
            PORTAL,
        )
    };
    let res = run(data);
    let c = res.counts;
    assert_eq!((c.new, c.existing, c.needs_review), (2, 1, 1));
    let table = |text: &str| -> Vec<HashMap<String, String>> {
        let mut r = csv::Reader::from_reader(text.trim_start_matches('\u{feff}').as_bytes());
        r.deserialize().map(|x| x.unwrap()).collect()
    };
    let rows = table(&res.csv);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["取引_法人番号"], "1234567890123");
    assert_eq!(rows[0]["会社_電話番号"], rows[0]["取引_電話"]);
    // 入れ先は、架電一覧に「いつも出す」ステージ (HubSpot の名前と同じ)
    let mut owners = Vec::new();
    for r in &rows {
        let p = crate::crm::queue_pipelines::QUEUE_PIPELINES
            .iter()
            .find(|p| p.fallback_name == r["取引_パイプライン"])
            .expect("架電一覧にあるパイプライン");
        let team = [Team::Fs, Team::Bpo]
            .into_iter()
            .find(|t| t.pipeline().0 == p.id);
        assert_eq!(team.unwrap().pipeline().1, p.fallback_name);
        // 「配ったリストに架電する」(J04) が数えるステージ
        assert_eq!(r["取引_取引ステージ"], "未済");
        owners.push(r["取引_担当者"].clone());
    }
    owners.sort();
    assert_eq!(owners, ["bpo@example.com", "fs@example.com"]);
    assert!(rows[0]["取引_インポート名"].starts_with("リストの受け取り_20"));
    assert!(!res
        .problems
        .iter()
        .any(|p| p.contains("メールアドレスの形")));

    // 判断が要る行は、人が「新しい」と書いて読み込み直すと取り込みに入る
    let review = table(&res.review_csv);
    assert_eq!(review.len(), 1);
    assert!(review[0]["似ている HubSpot の記録"].contains("山川草木"));
    let mut lines = res.review_csv.lines();
    let (head, body) = (lines.next().unwrap(), lines.next().unwrap());
    assert!(body.contains(",運送,30,,"), "{body}");
    let again = run(&format!(
        "{head}\n{}\n",
        body.replace(",運送,30,,", ",運送,30,新しい,")
    ));
    assert_eq!(again.counts.new, 1);
    assert!(again.rows[0].reasons[0].contains("人が"));
    assert_eq!(table(&again.csv)[0]["会社_会社名"], "山川草木株式会社");
    // HubSpot にあると分かった会社は、人が書いても入れない
    let kept = "会社名,電話番号,判断\n東西南北株式会社,092-000-0003,新しい\n";
    assert_eq!(run(kept).counts.existing, 1);
}
