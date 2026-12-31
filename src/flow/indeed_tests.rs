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

const MARKET: &str = "market:ドライバー|群馬県|高崎市";

/// 人が選ぶ一覧の、もとの鍵が `base` のもの
async fn waiting(audit: &crate::audit::AuditDb, base: &str) -> Vec<IndeedSet> {
    pending(audit)
        .await
        .unwrap()
        .0
        .into_iter()
        .filter(|s| s.base_key == base)
        .collect()
}

#[tokio::test]
async fn 会社の番号で出て_成約の後の取引にも出る_名前だけは人が選ぶ() {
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
        (
            res.sets,
            res.attached,
            res.other_company,
            res.pending,
            res.unchanged
        ),
        (3, 1, 0, 2, 0)
    );

    let mine = for_deal(&audit, "100", &["9".into()]).await.unwrap();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].key, "company:hs:9");
    // 会社の番号で出るものは、取引の番号を持たない (取引の会社を直せば出なくなる)
    assert_eq!(mine[0].deal_id, None);
    assert_eq!(mine[0].count(IndeedSide::Own), 1);
    assert_eq!(mine[0].imported_by, "a@example.com");
    assert_eq!(mine[0].file_name, "indeed_一覧_20261230.csv");

    // 同じ会社の別の取引 (成約の後の取引) にも出る。会社の違う取引には出ない
    assert_eq!(
        for_deal(&audit, "200", &["9".into()]).await.unwrap().len(),
        1
    );
    assert!(for_deal(&audit, "100", &["8".into()])
        .await
        .unwrap()
        .is_empty());

    // 名前だけ・職種×地域は人が選ぶ一覧
    let market = waiting(&audit, MARKET).await;
    assert_eq!(market.len(), 1);
    assert_eq!(waiting(&audit, "company:name:架空商事").await.len(), 1);

    // 職種×地域は、ほかの取引にも付けられ、一覧に残る。同じ取引に 2 回は付かない
    let key = market[0].key.clone();
    let me = who("b@example.com");
    assert_eq!(
        assign(&audit, &key, "100", &me).await.unwrap(),
        AssignOutcome::Done
    );
    assert_eq!(
        assign(&audit, &key, "300", &me).await.unwrap(),
        AssignOutcome::Done
    );
    assert_eq!(
        assign(&audit, &key, "100", &me).await.unwrap(),
        AssignOutcome::Gone
    );
    assert_eq!(
        for_deal(&audit, "100", &["9".into()]).await.unwrap().len(),
        2
    );
    assert_eq!(for_deal(&audit, "300", &[]).await.unwrap().len(), 1);
    let left = waiting(&audit, MARKET).await;
    assert_eq!(left.len(), 1);
    assert_eq!(
        left[0].same_base_deals,
        vec!["100".to_string(), "300".to_string()]
    );
    // 会社名だけのものは 1 つの取引にだけ付く
    let name = waiting(&audit, "company:name:架空商事").await[0]
        .key
        .clone();
    assert_eq!(
        assign(&audit, &name, "100", &me).await.unwrap(),
        AssignOutcome::Done
    );
    assert_eq!(
        assign(&audit, &name, "300", &me).await.unwrap(),
        AssignOutcome::Gone
    );
    assert!(waiting(&audit, "company:name:架空商事").await.is_empty());

    // 同じ中身を入れ直しても、付いたまま・書き直さない
    let res = store(
        &audit,
        parse(&listing_csv(), &[]).unwrap(),
        "300",
        &[],
        "",
        &who("d@example.com"),
    )
    .await
    .unwrap();
    assert_eq!((res.pending, res.unchanged, res.other_company), (0, 2, 1));
    let m = for_deal(&audit, "100", &[]).await.unwrap();
    assert_eq!(
        m.iter().find(|s| s.key == key).unwrap().imported_by,
        "a@example.com"
    );

    // 人が付けたものを外すと、人が選ぶ一覧に戻る
    assert_eq!(
        remove_from_deal(&audit, &key, "100", &[], &who("b@example.com"))
            .await
            .unwrap(),
        AssignOutcome::Done
    );
    assert_eq!(waiting(&audit, MARKET).await.len(), 1);
    // 外したのはこの取引の分だけ
    assert!(for_deal(&audit, "100", &[])
        .await
        .unwrap()
        .iter()
        .all(|s| s.key != key));
    assert_eq!(for_deal(&audit, "300", &[]).await.unwrap().len(), 1);
}

/// 確認の 1: 同じ名前の別の会社の結果に、黙って入れ替わらない
#[tokio::test]
async fn 同じ名前の別の会社の結果は付いた分を書き換えず_別に人に見せる() {
    let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    let name = "company:name:架空商事";
    let a_co = format!(
        "{LISTING_HEAD}\n{}",
        listing_row(
            "2026-12-30 11:06:00",
            "会社",
            "架空商事",
            "同じ会社",
            "A 社の事務",
            "架空商事",
            "a1",
            name
        )
    );
    let b_co = format!(
        "{LISTING_HEAD}\n{}",
        listing_row(
            "2026-12-31 09:00:00",
            "会社",
            "架空商事",
            "同じ会社",
            "B 社の配送",
            "架空商事",
            "b1",
            name
        )
    );
    store(
        &audit,
        parse(&a_co, &[]).unwrap(),
        "100",
        &[],
        "",
        &who("a@example.com"),
    )
    .await
    .unwrap();
    let a_key = waiting(&audit, name).await[0].key.clone();
    assign(&audit, &a_key, "100", &who("a@example.com"))
        .await
        .unwrap();

    // 同じ名前の別の会社の分を、別の取引から入れる
    let res = store(
        &audit,
        parse(&b_co, &[]).unwrap(),
        "200",
        &[],
        "",
        &who("b@example.com"),
    )
    .await
    .unwrap();
    assert_eq!((res.pending, res.unchanged), (1, 0));
    // 取引 100 は A 社のまま
    let on100 = for_deal(&audit, "100", &[]).await.unwrap();
    assert_eq!(on100.len(), 1);
    assert_eq!(on100[0].jobs[0].title, "A 社の事務");
    // B 社の分は人が選ぶ一覧に出て、同じ名前の調べものが取引 100 に付いていることも添える
    let b = waiting(&audit, name).await;
    assert_eq!(b.len(), 1);
    assert_eq!(b[0].jobs[0].title, "B 社の配送");
    assert_eq!(b[0].same_base_deals, vec!["100".to_string()]);
    assert_ne!(b[0].key, a_key);
}

/// 確認の 1: 公式の検索も、日・目的・言葉・場所が同じ 2 社を 1 件に混ぜない
#[tokio::test]
async fn 公式の検索は同じ条件でも中身が違えば別のもの() {
    let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    let head = "商談・MTGの日,目的,検索の言葉,検索の場所,順位,調べた会社との一致,勤務地が調べた市区町村か,求人名,会社名,勤務地,給与（詳細の本文から）,給与の確認,雇用形態,公開日,求人のURL,取得日時UTC";
    let one = |title: &str| {
        format!("{head}\n2027-01-08,商談の前,架空,群馬県,1,同じ会社,はい,{title},架空商事,群馬県,,,,,,2026-12-30T02:00:00Z\n")
    };
    store(
        &audit,
        parse(&one("A 社の求人"), &[]).unwrap(),
        "100",
        &[],
        "",
        &who("a@example.com"),
    )
    .await
    .unwrap();
    store(
        &audit,
        parse(&one("B 社の求人"), &[]).unwrap(),
        "200",
        &[],
        "",
        &who("b@example.com"),
    )
    .await
    .unwrap();
    let both = waiting(&audit, "official:2027-01-08|商談の前|架空|群馬県").await;
    let mut titles: Vec<_> = both.iter().map(|s| s.jobs[0].title.clone()).collect();
    titles.sort();
    assert_eq!(titles, vec!["A 社の求人", "B 社の求人"]);
}

/// 確認の 2: 会社の番号で出た結果を、この取引から外せて、入れ直しても戻らない
#[tokio::test]
async fn 会社の番号で出た結果をこの取引から外せ_入れ直しても戻らない() {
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
    let hs9 = "company:hs:9";
    // 取引の会社に出ていないものは外せない
    assert_eq!(
        remove_from_deal(&audit, hs9, "100", &["8".into()], &who("b@example.com"))
            .await
            .unwrap(),
        AssignOutcome::Gone
    );
    assert_eq!(
        remove_from_deal(&audit, hs9, "100", &["9".into()], &who("b@example.com"))
            .await
            .unwrap(),
        AssignOutcome::Done
    );
    let (shown, hidden) = for_deal_with_hidden(&audit, "100", &["9".into()])
        .await
        .unwrap();
    assert!(shown.is_empty());
    assert_eq!(hidden.len(), 1);
    // 入れ直しても戻らない
    let again = listing_csv().replace("2026-12-30 11:05:00", "2026-12-31 11:05:00");
    store(
        &audit,
        parse(&again, &[]).unwrap(),
        "100",
        &["9".into()],
        "",
        &who("a@example.com"),
    )
    .await
    .unwrap();
    assert!(for_deal(&audit, "100", &["9".into()])
        .await
        .unwrap()
        .is_empty());
    assert!(for_deals(&audit, &[("100".into(), vec!["9".into()])])
        .await
        .unwrap()["100"]
        .is_empty());
    // 同じ会社のほかの取引には出たまま
    assert_eq!(
        for_deal(&audit, "200", &["9".into()]).await.unwrap().len(),
        1
    );
    // 戻せる
    assert_eq!(
        restore(&audit, hs9, "100", &who("b@example.com"))
            .await
            .unwrap(),
        AssignOutcome::Done
    );
    assert_eq!(
        for_deal(&audit, "100", &["9".into()]).await.unwrap().len(),
        1
    );
    assert_eq!(
        restore(&audit, hs9, "100", &who("b@example.com"))
            .await
            .unwrap(),
        AssignOutcome::Gone
    );
}

/// 確認の 3: 途中で失敗したら、何も入っていない (全部入るか、何も入らないか)
#[tokio::test]
async fn 途中で失敗したら何も入らない() {
    let (audit, conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    // 2 つ目の調べものを書くときに失敗させる
    conn.lock()
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER boom BEFORE INSERT ON flow_indeed_sets WHEN NEW.set_key = 'company:hs:9' \
             BEGIN SELECT RAISE(ABORT, 'boom'); END;",
        )
        .unwrap();
    let err = store(
        &audit,
        parse(&listing_csv(), &[]).unwrap(),
        "100",
        &["9".into()],
        "",
        &who("a@example.com"),
    )
    .await;
    // 文が断られたので、何も入っていないと言い切れる
    assert!(
        err.as_ref().is_err_and(StoreError::surely_not_written),
        "{err:?}"
    );
    let n: i64 = conn
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM flow_indeed_sets", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0, "途中までの分が入っている");
}

#[test]
fn 調べものが多すぎる表は断る() {
    let mut text = String::from(SEARCHES_HEAD);
    for i in 0..=MAX_SETS {
        text.push_str(&format!("\n2026-12-30 10:00:00,会社,架空{i},架空,群馬県,0,30,1,1,出なかった,終わった,company:hs:{i}"));
    }
    assert_eq!(parse(&text, &[]), Err(IndeedParseError::TooManySets));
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
    let market = waiting(&audit, MARKET).await[0].key.clone();
    assign(&audit, &market, "300", &who("a@example.com"))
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
    assert_eq!(keys("300"), vec![market]);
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

    // 一覧の後に調べ直して 0 件なら、そう添える
    let later = format!("{SEARCHES_HEAD}\n2026-12-31 10:00:00,会社,架空運輸株式会社,架空運輸,群馬県,0,30,1,1,出なかった,終わった,company:hs:9\n");
    store(
        &audit,
        parse(&later, &[]).unwrap(),
        "100",
        &["9".into()],
        "",
        &who("a@example.com"),
    )
    .await
    .unwrap();
    let sets = for_deal(&audit, "100", &["9".into()]).await.unwrap();
    assert_eq!(
        headline(&sets[0]),
        "相手の会社の求人 1 件・競合の求人 1 件・2026-12-31 10:00 に調べ直して 0 件"
    );
}

#[test]
fn 跡の鍵は名前を伏せる() {
    assert_eq!(log_key("company:hs:9"), "company:hs:9");
    let k = log_key("company:name:架空商事#0011223344556677");
    assert!(k.starts_with("company:(伏せた):"), "{k}");
    assert!(!k.contains("架空商事"));
    assert!(!log_key("official:2027-01-08|商談の前|架空運輸|群馬県").contains("架空運輸"));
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

#[test]
fn 返事が無いときは入ったか分からないと分ける() {
    assert!(StoreError("Turso SQL error: boom".into()).surely_not_written());
    assert!(
        !StoreError("Turso HTTP request failed: operation timed out".into()).surely_not_written()
    );
    assert!(!StoreError("join: cancelled".into()).surely_not_written());
}

/// 公式の 1 つのファイルの中で、日・目的・言葉・場所が同じ 2 社 (順位が 1 から始まり直す) を混ぜない
#[tokio::test]
async fn 公式の1つのファイルの中で同じ条件の2社を分ける() {
    let head = "商談・MTGの日,目的,検索の言葉,検索の場所,順位,調べた会社との一致,勤務地が調べた市区町村か,求人名,会社名,勤務地,給与（詳細の本文から）,給与の確認,雇用形態,公開日,求人のURL,取得日時UTC";
    let row = |rank: u32, title: &str| {
        format!("2027-01-08,商談の前,架空,群馬県,{rank},同じ会社,はい,{title},架空商事,群馬県,,,,,,2026-12-30T02:00:00Z")
    };
    let text = [
        head.to_string(),
        row(1, "A 社 1"),
        row(2, "A 社 2"),
        row(1, "B 社 1"),
        row(2, "B 社 2"),
    ]
    .join("\n");
    let p = parse(&text, &[]).unwrap();
    assert_eq!(p.sets.len(), 2);
    let titles: Vec<Vec<String>> = p
        .sets
        .iter()
        .map(|s| {
            s.jobs
                .as_ref()
                .unwrap()
                .iter()
                .map(|j| j.title.clone())
                .collect()
        })
        .collect();
    assert_eq!(
        titles,
        vec![vec!["A 社 1", "A 社 2"], vec!["B 社 1", "B 社 2"]]
    );
    let base = "official:2027-01-08|商談の前|架空|群馬県";
    assert!(p.sets.iter().all(|s| s.base == base));

    let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    store(&audit, p, "100", &[], "", &who("a@example.com"))
        .await
        .unwrap();
    // どちらも人が選ぶ一覧に、同じもとの鍵で出る
    assert_eq!(waiting(&audit, base).await.len(), 2);
}

#[tokio::test]
async fn 人が選ぶ一覧の残りの件数を出す() {
    let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    let mut text = String::from(SEARCHES_HEAD);
    for i in 0..PENDING_LIMIT + 3 {
        text.push_str(&format!("\n2026-12-30 10:00:00,会社,架空{i},架空,群馬県,0,30,1,1,出なかった,終わった,company:name:架空{i}"));
    }
    store(
        &audit,
        parse(&text, &[]).unwrap(),
        "100",
        &[],
        "",
        &who("a@example.com"),
    )
    .await
    .unwrap();
    let (shown, more) = pending(&audit).await.unwrap();
    assert_eq!((shown.len(), more), (PENDING_LIMIT, 3));
}
