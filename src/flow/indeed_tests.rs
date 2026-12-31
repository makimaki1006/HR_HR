//! D151 の試験。見本はすべて架空の値 (調べる人の見本の CSV と同じ形)。

use super::*;

/// 調べる人の `indeed_一覧_*.csv` と同じ見出し (38 列)。
const LISTING_HEAD: &str = "\u{feff}取得日時,調べものの種類,調べた会社,調べた職種,調べた都道府県,調べた市区町村,検索の言葉,検索の場所,ページ,順位,調べた会社との一致,求人名,会社名,勤務地,給与の表記,給与下限,給与上限,給与単位,雇用形態,掲載からの日数,公開日,作成日,新着,広告枠,人気の印,タグ,タグ数,応募開始数,応募数（ログインなしでは出ない）,カンタン応募,返信率が高い,写真,キャッチコピー,掲載の種類,求人番号,求人のURL,一覧のURL,調べものの鍵";

fn listing_row(
    at: &str,
    kind: &str,
    company: &str,
    matched: &str,
    title: &str,
    name: &str,
    id: &str,
    key: &str,
) -> String {
    format!(
        "{at},{kind},{company},ドライバー,群馬県,群馬県 高崎市,ドライバー,群馬県 高崎市,1,1,{matched},{title},{name},群馬県 高崎市 問屋町,月給 25万円 ~ 32万円,250000,320000,MONTHLY,正社員,3日前,2026-12-09,2026-12-10,いいえ,いいえ,印なし,車通勤OK,1,2,1,はい,いいえ,いいえ,,NONE,{id},https://jp.indeed.com/viewjob?jk={id},https://jp.indeed.com/jobs?q=x,{key}"
    )
}

fn listing_csv() -> String {
    let market = "market:ドライバー|群馬県|高崎市";
    [
        LISTING_HEAD.to_string(),
        listing_row(
            "2026-12-30 11:00:00",
            "職種×地域",
            "",
            "",
            "架空の求人 p1a",
            "架空運輸株式会社",
            "p1a",
            market,
        ),
        listing_row(
            "2026-12-30 11:00:00",
            "職種×地域",
            "",
            "",
            "架空の求人 p1b",
            "架空物流",
            "p1b",
            market,
        ),
        listing_row(
            "2026-12-30 11:01:00",
            "職種×地域",
            "",
            "",
            "'-未経験歓迎- 架空のドライバー",
            "架空運輸株式会社",
            "p3a",
            market,
        ),
        // 同じ求人を後の回でもう一度集めた (新しい方を残す)
        listing_row(
            "2026-12-30 12:00:00",
            "職種×地域",
            "",
            "",
            "架空の求人 p1a（後）",
            "架空運輸株式会社",
            "p1a",
            market,
        ),
        listing_row(
            "2026-12-30 11:05:00",
            "会社",
            "架空運輸株式会社",
            "同じ会社",
            "架空の倉庫作業",
            "架空運輸株式会社",
            "c1",
            "company:hs:9",
        ),
        listing_row(
            "2026-12-30 11:05:00",
            "会社",
            "架空運輸株式会社",
            "別の会社",
            "架空の配送",
            "架空急便",
            "c2",
            "company:hs:9",
        ),
        listing_row(
            "2026-12-30 11:06:00",
            "会社",
            "架空商事",
            "要確認",
            "架空の事務",
            "架空商事 高崎店",
            "n1",
            "company:name:架空商事",
        ),
    ]
    .join("\n")
}

fn set<'a>(p: &'a Parsed, key: &str) -> &'a ParsedSet {
    p.sets.iter().find(|s| s.key == key).expect(key)
}

#[test]
fn 一覧のcsvは調べものの鍵で会社ごとに分ける() {
    let p = parse(&listing_csv(), &[]).expect("読める");
    assert_eq!(p.file_kind, IndeedFileKind::Listing);
    assert_eq!(p.rows, 7);
    assert_eq!(p.sets.len(), 3);

    let m = set(&p, "market:ドライバー|群馬県|高崎市");
    assert_eq!(m.kind, IndeedKind::Market);
    assert_eq!(m.company_key, None);
    assert_eq!(m.label, "ドライバー・群馬県 高崎市");
    let jobs = m.jobs.as_ref().expect("一覧");
    // p1a は 2 回あるが 1 件にし、新しく集めた方を残す
    assert_eq!(jobs.len(), 3);
    assert_eq!(jobs[0].title, "架空の求人 p1a（後）");
    assert_eq!(jobs[0].collected_at, "2026-12-30 12:00");
    // 表計算ソフトの式を止める頭の ' は外す
    assert_eq!(jobs[2].title, "-未経験歓迎- 架空のドライバー");
    assert!(jobs.iter().all(|j| j.side == Some(IndeedSide::Rival)));
    assert_eq!(m.items_at, "2026-12-30 12:00");

    let c = set(&p, "company:hs:9");
    assert_eq!(c.kind, IndeedKind::Company);
    assert_eq!(c.company_key.as_deref(), Some("hs:9"));
    assert_eq!(c.company_name, "架空運輸株式会社");
    let jobs = c.jobs.as_ref().expect("一覧");
    assert_eq!(jobs[0].side, Some(IndeedSide::Own));
    assert_eq!(jobs[0].salary, "月給 25万円 ~ 32万円");
    assert_eq!(jobs[0].url, "https://jp.indeed.com/viewjob?jk=c1");
    assert_eq!(jobs[1].side, Some(IndeedSide::Rival));

    // 会社名だけの鍵は会社の番号にしない (人が選ぶ)
    let n = set(&p, "company:name:架空商事");
    assert_eq!(n.company_key, None);
    assert_eq!(n.jobs.as_ref().unwrap()[0].side, Some(IndeedSide::Check));
}

#[test]
fn 古い一覧の見出し_応募数_でも読める() {
    let text = listing_csv().replace("応募数（ログインなしでは出ない）", "応募数");
    let p = parse(&text, &[]).expect("読める");
    assert_eq!(p.sets.len(), 3);
}

#[test]
fn 公式の一覧は会社を決めず_時刻は日本時間にする() {
    let text = "\u{feff}商談・MTGの日,目的,検索の言葉,検索の場所,順位,調べた会社との一致,勤務地が調べた市区町村か,求人名,会社名,勤務地,給与（詳細の本文から）,給与の確認,雇用形態,公開日,求人のURL,取得日時UTC\n\
        2027-01-08,商談の前,架空運輸,群馬県 高崎市,1,同じ会社,はい,架空の倉庫作業,架空運輸株式会社,群馬県 高崎市,月給 25万円,本文と同じ,正社員,2026-12-09,https://jp.indeed.com/viewjob?jk=o1,2026-12-30T02:00:00Z\n\
        2027-01-08,商談の前,架空運輸,群馬県 高崎市,2,別の会社,はい,架空の配送,架空急便,群馬県 高崎市,時給 1200円,本文と同じ,アルバイト,2026-12-10,javascript:alert(1),2026-12-30 02:05:00\n";
    let p = parse(text, &[]).expect("読める");
    assert_eq!(p.file_kind, IndeedFileKind::Official);
    assert_eq!(p.sets.len(), 1);
    let s = &p.sets[0];
    assert_eq!(s.kind, IndeedKind::Official);
    assert_eq!(s.company_key, None);
    assert_eq!(s.label, "2027-01-08 商談の前 架空運輸・群馬県 高崎市");
    let jobs = s.jobs.as_ref().unwrap();
    assert_eq!(jobs[0].side, Some(IndeedSide::Own));
    assert_eq!(jobs[0].collected_at, "2026-12-30 11:00");
    assert_eq!(jobs[1].collected_at, "2026-12-30 11:05");
    // https でない URL は持たない
    assert_eq!(jobs[1].url, "");
}

const SEARCHES_HEAD: &str = "\u{feff}時刻,調べものの種類,調べた会社,検索の言葉,検索の場所,求人の件数（重なりを除く）,目安の件数,読んだページ数,この回に読んだページ数,終わった理由,この検索は終わったか,調べものの鍵";

#[test]
fn 検索ごとのcsvは0件を調べたが0件として持つ() {
    let text = format!(
        "{SEARCHES_HEAD}\n\
         2026-12-30 10:00:00,会社,架空工業,架空工業,群馬県,0,30,1,1,出なかった,終わった,company:hs:77\n\
         2026-12-30 10:00:00,会社,架空運輸株式会社,架空運輸,群馬県,2,30,1,1,目安まで,途中（次の回に次のページから続ける）,company:hs:9\n\
         2026-12-30 13:00:00,会社,架空運輸株式会社,架空運輸,群馬県,5,30,2,1,目安まで,終わった,company:hs:9\n\
         2026-12-30 13:00:00,会社,架空運輸株式会社,架空運輸 倉庫,群馬県,1,30,1,1,目安まで,終わった,company:hs:9\n"
    );
    let p = parse(&text, &[]).expect("読める");
    assert_eq!(p.file_kind, IndeedFileKind::Searches);
    let zero = set(&p, "company:hs:77");
    assert_eq!(zero.searched, Some(0));
    assert_eq!(zero.search_done, Some(true));
    assert_eq!(zero.jobs, None);
    assert_eq!(zero.company_key.as_deref(), Some("hs:77"));
    // 同じ検索は最後の行、別の検索は足す
    let nine = set(&p, "company:hs:9");
    assert_eq!(nine.searched, Some(6));
    assert_eq!(nine.search_done, Some(true));
    assert_eq!(nine.searched_at, "2026-12-30 13:00");
}

#[test]
fn 拡張機能の元のcsvは断る() {
    let text = "indeed_求人名,indeed_会社名,jcs-JobTitle\n架空,架空,架空\n";
    assert_eq!(parse(text, &[]), Err(IndeedParseError::Raw));
}

#[test]
fn 貼り付けた表は足りない列があっても入る() {
    // タブ区切り、会社名と給与だけ
    let text = "会社名\t給与\n架空運輸株式会社\t月給 25万円\n架空急便\t時給 1200円\n\t\n";
    let p = parse(text, &["架空運輸（株）".to_string()]).expect("読める");
    assert_eq!(p.file_kind, IndeedFileKind::Table);
    assert_eq!(p.rows, 2);
    assert_eq!(p.skipped, 1);
    let jobs = p.sets[0].jobs.as_ref().unwrap();
    assert_eq!(jobs[0].salary, "月給 25万円");
    // 取引の会社と同じ名前は相手の会社の求人、ほかは競合
    assert_eq!(jobs[0].side, Some(IndeedSide::Own));
    assert_eq!(jobs[1].side, Some(IndeedSide::Rival));
    // 区分の列があればそれを使う
    let text = "職種,区分\n架空の配送,競合\n架空の倉庫,自社\n架空の事務,不明\n";
    let p = parse(text, &[]).expect("読める");
    let sides: Vec<_> = p.sets[0]
        .jobs
        .as_ref()
        .unwrap()
        .iter()
        .map(|j| j.side)
        .collect();
    assert_eq!(
        sides,
        vec![
            Some(IndeedSide::Rival),
            Some(IndeedSide::Own),
            Some(IndeedSide::Check)
        ]
    );
}

#[test]
fn 見出しが読めない表は断る() {
    assert_eq!(parse("あ,い\n1,2\n", &[]), Err(IndeedParseError::NoColumns));
    assert_eq!(parse("\n\n", &[]), Err(IndeedParseError::Empty));
}

fn who(email: &str) -> Importer {
    Importer {
        email: email.into(),
        account_id: "acc".into(),
        session_id: "ses".into(),
    }
}

#[tokio::test]
async fn 会社の番号で取引に付き_成約の後の取引にも出る_名前だけは人が選ぶ() {
    let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    let parsed = parse(&listing_csv(), &[]).unwrap();
    let res = store(
        &audit,
        parsed,
        "100",
        &["9".into()],
        "indeed_一覧_20261230.csv",
        &who("a@example.com"),
    )
    .await
    .expect("置ける");
    assert_eq!(
        (res.sets, res.attached, res.other_company, res.pending),
        (3, 1, 0, 2)
    );

    let mine = for_deal(&audit, "100", &["9".into()]).await.unwrap();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].key, "company:hs:9");
    assert_eq!(mine[0].deal_id.as_deref(), Some("100"));
    assert_eq!(mine[0].count(IndeedSide::Own), 1);
    assert_eq!(mine[0].imported_by, "a@example.com");
    assert_eq!(mine[0].file_name, "indeed_一覧_20261230.csv");

    // 同じ会社の別の取引 (成約の後の取引) にも出る。会社の違う取引には出ない
    assert_eq!(
        for_deal(&audit, "200", &["9".into()]).await.unwrap().len(),
        1
    );
    assert!(for_deal(&audit, "300", &["8".into()])
        .await
        .unwrap()
        .is_empty());

    // 名前だけ・職種×地域は人が選ぶ一覧
    let waiting = pending(&audit).await.unwrap();
    let mut keys: Vec<_> = waiting.iter().map(|s| s.key.as_str()).collect();
    keys.sort();
    assert_eq!(
        keys,
        vec!["company:name:架空商事", "market:ドライバー|群馬県|高崎市"]
    );

    // 人が付ける。2 回目は付かない (もう付いている)
    let market = "market:ドライバー|群馬県|高崎市";
    assert_eq!(
        assign(&audit, market, "100", &who("b@example.com"))
            .await
            .unwrap(),
        AssignOutcome::Done
    );
    assert_eq!(
        assign(&audit, market, "300", &who("c@example.com"))
            .await
            .unwrap(),
        AssignOutcome::Gone
    );
    let mine = for_deal(&audit, "100", &["9".into()]).await.unwrap();
    assert_eq!(mine.len(), 2);
    assert_eq!(pending(&audit).await.unwrap().len(), 1);

    // 入れ直しても付けた取引は残り、一覧は新しく集めた方
    let again = listing_csv()
        .replace("架空の求人 p1b", "架空の求人 p1b（直した）")
        .replace("2026-12-30 11:00:00", "2026-12-31 09:00:00");
    store(
        &audit,
        parse(&again, &[]).unwrap(),
        "300",
        &[],
        "",
        &who("d@example.com"),
    )
    .await
    .unwrap();
    let m = for_deal(&audit, "100", &[]).await.unwrap();
    let m = m.iter().find(|s| s.key == market).expect("付いたまま");
    assert!(m.jobs.iter().any(|j| j.title == "架空の求人 p1b（直した）"));
    assert_eq!(m.imported_by, "d@example.com");

    // 外すと人が選ぶ一覧に戻る。会社の番号で付いたものは外せない
    assert_eq!(
        detach(&audit, market, "100", &who("b@example.com"))
            .await
            .unwrap(),
        AssignOutcome::Done
    );
    assert_eq!(
        detach(&audit, "company:hs:9", "100", &who("b@example.com"))
            .await
            .unwrap(),
        AssignOutcome::Gone
    );
    assert_eq!(pending(&audit).await.unwrap().len(), 2);
}

#[tokio::test]
async fn 今日のmtgは取引をまとめて1回で読む() {
    let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    store(
        &audit,
        parse(&listing_csv(), &[]).unwrap(),
        "100",
        &["9".into()],
        "",
        &who("a@example.com"),
    )
    .await
    .unwrap();
    assign(
        &audit,
        "market:ドライバー|群馬県|高崎市",
        "300",
        &who("a@example.com"),
    )
    .await
    .unwrap();
    let got = for_deals(
        &audit,
        &[
            ("100".into(), vec!["9".into()]),
            ("200".into(), vec!["9".into()]),
            ("300".into(), vec![]),
            ("400".into(), vec![]),
        ],
    )
    .await
    .unwrap();
    let keys = |d: &str| got[d].iter().map(|s| s.key.clone()).collect::<Vec<_>>();
    assert_eq!(keys("100"), vec!["company:hs:9"]);
    // 同じ会社の別の取引にも出る
    assert_eq!(keys("200"), vec!["company:hs:9"]);
    assert_eq!(keys("300"), vec!["market:ドライバー|群馬県|高崎市"]);
    assert!(got["400"].is_empty());
    assert!(for_deals(&audit, &[]).await.unwrap().is_empty());
}

#[tokio::test]
async fn 検索ごとの0件と一覧は同じ調べものにまとまる() {
    let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    let text = format!(
        "{SEARCHES_HEAD}\n2026-12-30 10:00:00,会社,架空工業,架空工業,群馬県,0,30,1,1,出なかった,終わった,company:hs:77\n\
         2026-12-30 10:00:00,会社,架空運輸株式会社,架空運輸,群馬県,2,30,1,1,目安まで,終わった,company:hs:9\n"
    );
    let res = store(
        &audit,
        parse(&text, &[]).unwrap(),
        "100",
        &["77".into(), "9".into()],
        "",
        &who("a@example.com"),
    )
    .await
    .unwrap();
    assert_eq!(res.attached, 2);
    store(
        &audit,
        parse(&listing_csv(), &[]).unwrap(),
        "100",
        &["9".into()],
        "",
        &who("a@example.com"),
    )
    .await
    .unwrap();

    let sets = for_deal(&audit, "100", &["77".into(), "9".into()])
        .await
        .unwrap();
    let zero = sets.iter().find(|s| s.key == "company:hs:77").unwrap();
    assert!(zero.is_zero());
    assert_eq!(headline(zero), "調べたが 0 件");
    let nine = sets.iter().find(|s| s.key == "company:hs:9").unwrap();
    // 一覧を入れた後も、検索の件数は残る
    assert_eq!(nine.searched, Some(2));
    assert!(nine.has_jobs);
    assert_eq!(headline(nine), "相手の会社の求人 1 件・競合の求人 1 件");

    let read = Ok(sets.clone());
    let text = body(&read);
    assert!(
        text.contains("［会社で調べた: 架空工業］ 調べたが 0 件"),
        "{text}"
    );
    assert!(
        text.contains("相手の会社の求人（1 件）\n・架空の倉庫作業 / 架空運輸株式会社"),
        "{text}"
    );
    assert!(text.contains("a が "), "{text}");
    let s = summary(&sets).unwrap();
    assert_eq!((s.sets, s.own, s.rival, s.zero), (2, 1, 1, 1));
}

#[test]
fn 何も無いときと読めなかったときの文() {
    let empty = fields(&Ok(Vec::new()));
    assert_eq!(empty.len(), 1);
    assert_eq!(empty[0].1, "まだありません（無くても進められます）");
    let failed = fields(&Err("x".into()));
    assert_eq!(failed[0].1, "読めませんでした（無いとは限りません）");
    assert!(body(&Ok(Vec::new())).contains("まだありません（無くても進められます）"));
}

#[test]
fn スイッチは既定で止まっている() {
    use crate::flow::drafts::switch::FlowSwitchMode;
    assert_eq!(SWITCH.mode_from(None), FlowSwitchMode::Off);
    assert_eq!(SWITCH.mode_from(Some("auto")), FlowSwitchMode::Off);
    assert_eq!(SWITCH.mode_from(Some("button")), FlowSwitchMode::Button);
}

#[test]
fn 表を貼った時刻の表示() {
    assert_eq!(
        collected_jst("2026-12-30T02:00:00Z", false),
        "2026-12-30 11:00"
    );
    assert_eq!(
        collected_jst("2026-12-30 11:00:00", false),
        "2026-12-30 11:00"
    );
    assert_eq!(
        collected_jst("2026-12-30 02:00:00", true),
        "2026-12-30 11:00"
    );
    assert_eq!(collected_jst("", false), "");
}
