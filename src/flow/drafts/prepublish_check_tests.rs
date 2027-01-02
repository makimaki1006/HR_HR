//! 掲載前の検査の試験。求人・会社・人は架空。

use serde_json::json;

use super::super::listing_status::tests::{fake, task};
use super::*;
use crate::job_gen::drafts::{tests::request, ManualEdit};

fn ng() -> &'static NgRules {
    NG.as_ref().expect("使えない言葉の一覧")
}
fn listing() -> ListingRow {
    ListingRow {
        id: "11".into(),
        title: "架空の求人".into(),
        status: "公開前".into(),
        entered_at: String::new(),
        ..Default::default()
    }
}
fn record(props: &[(&str, &str)]) -> HubSpotRecord {
    HubSpotRecord {
        id: "11".into(),
        properties: props
            .iter()
            .map(|(k, v)| (k.to_string(), Some(v.to_string())))
            .collect(),
        created_at: None,
        updated_at: None,
        archived: false,
    }
}
fn made(props: &[(&str, &str)]) -> FlowDraft {
    assemble(
        &listing(),
        &manuscript(Some(&record(props))),
        Ok(vec![]),
        None,
        false,
        ng(),
    )
}
fn field<'a>(d: &'a FlowDraft, label: &str) -> &'a str {
    let f = d.fields.iter().find(|f| f.label == label).unwrap();
    f.current.as_deref().unwrap()
}
/// 保存してある案 (HubSpot の 1 項目の JSON)
fn saved(edit: impl Fn(&mut DraftSnapshot)) -> String {
    let mut s = DraftSnapshot::from_request(&request(), chrono::Utc::now()).unwrap();
    edit(&mut s);
    serde_json::to_string(&s).unwrap()
}

#[test]
fn 人が直した案を先に見て決まりに合わない所を出す() {
    let facts = saved(|s| {
        s.row
            .insert("キャッチコピー".into(), "若い方が 45 名活躍".into());
        s.manual_edit = Some(ManualEdit {
            published_hash: hash("前の本文"),
            base_draft_id: None,
            reason: "直し".into(),
            changed_conditions: vec![],
            author: None,
            mtg_date: None,
        });
    });
    let d = made(&[(FACTS, &facts), (HRH_BODY, "案件名：今の本文")]);
    assert_eq!(d.id, "listing-11");
    assert!(
        field(&d, "見た原稿").contains("人が直した案"),
        "{:?}",
        d.fields
    );
    let body = d.body_text.as_deref().unwrap();
    assert!(
        body.contains("キャッチコピー: 求人広告に使えない言葉: 若い方"),
        "{body}"
    );
    assert!(body.contains("ほかの欄・元の資料に無い数字: 45"), "{body}");
    assert!(d
        .warnings
        .iter()
        .any(|w| w.contains("本文が変わっています")));
    assert_eq!(field(&d, "掲載前の確認"), "まだ");
    // 確認の後に案が変わっていれば知らせる (案の保存は 2026-10-10)
    for (at, stale) in [
        ("2026-10-09T00:00:00Z", true),
        ("2026-10-11T00:00:00Z", false),
    ] {
        let r = FlowRecordValue {
            deal_id: "9001".into(),
            kind: PREPUBLISH_OK.into(),
            sub_id: "11".into(),
            value: at[..10].into(),
            by: "cs@example.com".into(),
            at: at.into(),
        };
        let copy = manuscript(Some(&record(&[(FACTS, &facts)])));
        let d = assemble(&listing(), &copy, Ok(vec![]), Some(&r), false, ng());
        assert_eq!(
            d.warnings.iter().any(|w| w.contains("確認し直して")),
            stale,
            "{at}"
        );
    }
    // 押しても書かない・送らない
    assert!(d.would_write.is_empty() && d.would_send.is_empty());
}

#[test]
fn 見送った案は使わず本文を見る() {
    let facts = saved(|s| s.review_status = DraftStatus::Rejected);
    let d = made(&[
        (FACTS, &facts),
        (HRH_BODY, "案件名：架空の職種\n仕事内容：TODO あとで書く"),
    ]);
    assert!(field(&d, "見た原稿").contains("HubSpot の求人の本文"));
    assert!(d.body_text.unwrap().contains("書きかけの語"));
}

#[test]
fn 原稿が無い読めないときは指摘なしと言わない() {
    let d = made(&[]);
    assert_eq!(field(&d, "指摘"), "検査していません");
    assert_eq!(d.body_text.as_deref(), Some("検査していません。"));
    let d = made(&[(FACTS, "{壊れた")]);
    assert!(
        d.warnings.iter().any(|w| w.contains("案を読めず")),
        "{:?}",
        d.warnings
    );
    let d = assemble(&listing(), &manuscript(None), Err(()), None, true, ng());
    assert_eq!(field(&d, "転載案"), "読めませんでした");
    assert_eq!(field(&d, "掲載前の確認"), "読めませんでした");
}

#[test]
fn airworkの本文と転載案の止まる所も出す() {
    let copy = manuscript(Some(&record(&[(
        AIR_BODY,
        "キャッチコピー：若い方歓迎\n給与：\n仕事内容：架空の仕事",
    )])));
    let stop = TransferStops {
        listing_id: "11".into(),
        medium_name: "架空の媒体".into(),
        stops: vec!["勤務地: 入れてください".into()],
    };
    let d = assemble(&listing(), &copy, Ok(vec![&stop]), None, false, ng());
    let body = d.body_text.as_deref().unwrap();
    assert!(body.contains("使えない言葉: 若い方"), "{body}");
    assert!(
        body.contains("転載案（架空の媒体）勤務地: 入れてください"),
        "{body}"
    );
    assert_eq!(field(&d, "転載案"), "架空の媒体: 直す所 1 件");
}

#[tokio::test]
async fn 公開終了の求人は検査しない() {
    let mut f = fake::FakeHubSpot::default();
    f.link("deals", LISTING, "9001", &["11", "12"]);
    f.object(
        LISTING,
        "11",
        json!({"kyuujin_status": "公開前", HRH_BODY: "案件名：架空"}),
    );
    f.object(
        LISTING,
        "12",
        json!({"kyuujin_status": "公開終了", HRH_BODY: "案件名：架空"}),
    );
    let (_, client) = fake::start(f).await;
    let ctx = DraftCtx::for_test(Some(Arc::new(client)), None);
    let out = DRAFTER.build(&task(), &ctx).await.unwrap();
    assert_eq!(
        out.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
        ["listing-11"]
    );
    // 監査 DB が無いときは、転載案を「なし」と言わない
    assert_eq!(field(&out[0], "転載案"), "読めませんでした");
}

/// D318: 契約の始まりから後に登録された公開中の求人も検査し、もう公開中だと書く
#[tokio::test]
async fn 契約の後に登録された公開中の求人も検査する() {
    let listing = |created: &str| {
        json!({"kyuujin_status": "公開中", "hs_createdate": created, "id_hrhakkaa": "1",
               HRH_BODY: "案件名：架空"})
    };
    for (start, want) in [
        (Some("2026-12-01"), vec!["listing-11"]),
        (Some("2026-08-01"), vec!["listing-11", "listing-12"]),
        // 始まりが分からなければ、直近 30 日 (今日は 12/15)
        (None, vec!["listing-11"]),
        // 始まりの 14 日前から (D322)。前の契約を確かめられないことは注意に書く
        (Some("2026-12-14"), vec!["listing-11"]),
    ] {
        let mut f = fake::FakeHubSpot::default();
        f.link("deals", LISTING, "9001", &["11", "12"]);
        f.object("deals", "9001", json!({"contract_start_date": start}));
        f.object(LISTING, "11", listing("2026-12-10T01:00:00Z"));
        f.object(LISTING, "12", listing("2026-10-10T01:00:00Z"));
        let (_, client) = fake::start(f).await;
        let mut ctx = DraftCtx::for_test(Some(Arc::new(client)), None);
        ctx.records = vec![FlowRecordValue {
            deal_id: "9001".into(),
            kind: PREPUBLISH_FIX.into(),
            sub_id: "11".into(),
            value: "2026-12-14".into(),
            by: "cs@example.test".into(),
            at: String::new(),
        }];
        let out = DRAFTER.build(&task(), &ctx).await.unwrap();
        let ids: Vec<&str> = out.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, want, "{start:?}");
        let warnings = out[0].warnings.join(" ");
        assert_eq!(
            warnings.contains("直近 30 日"),
            start.is_none(),
            "{warnings}"
        );
        let early = start == Some("2026-12-14");
        assert_eq!(warnings.contains("前の契約の終わりを"), early, "{warnings}");
        assert_eq!(field(&out[0], "公開の状態"), "もう公開中です");
        assert!(out[0].title.ends_with("公開中）"), "{}", out[0].title);
        assert!(warnings.contains("直しが要る求人です"), "{warnings}");
        let fix = out[0].sources.last().unwrap().url.as_deref();
        assert_eq!(fix, Some("/app/job-copy?deal=9001&listing=11"));
    }
}

#[test]
fn 公開中の求人には次に起きることを書き分ける() {
    let next = |hrh, mode| {
        let l = ListingRow { hrh, ..listing() };
        live_field(&l, mode).proposed.unwrap()
    };
    assert!(next(true, FlowSwitchMode::Auto).contains("載せる案を作ります"));
    assert!(next(true, FlowSwitchMode::Off).contains("案件管理で作ります"));
    assert!(next(false, FlowSwitchMode::Auto).contains("HRハッカーの求人票からだけ"));
}

#[tokio::test]
async fn 返らなかった求人を黙って消さない() {
    for back in [1, 0] {
        let mut f = fake::FakeHubSpot::default();
        f.link("deals", LISTING, "9001", &["11", "12"]);
        if back == 1 {
            f.object(
                LISTING,
                "11",
                json!({"kyuujin_status": "公開前", HRH_BODY: "案件名：架空"}),
            );
        }
        let (_, client) = fake::start(f).await;
        let ctx = DraftCtx::for_test(Some(Arc::new(client)), None);
        let out = DRAFTER.build(&task(), &ctx).await.unwrap();
        let shown = out[0].warnings.join(" ");
        assert!(
            shown.contains(&format!("{} 件読めませんでした", 2 - back)),
            "{shown}"
        );
        assert!(!shown.contains("求人票が無い"), "{shown}");
    }
}

/// HRハッカーの本文の仕事内容・AirWork の本文の仕事内容に `text` を入れたときの指摘
fn issues(text: &str) -> [String; 2] {
    [
        (HRH_BODY, "案件名：架空の職種"),
        (AIR_BODY, "職種：架空の職種"),
    ]
    .map(|(key, head)| {
        made(&[(key, &format!("{head}\n仕事内容：{text}"))])
            .body_text
            .unwrap()
    })
}

#[test]
fn 飾り線は言い回しの繰り返しに数えない() {
    for line in [
        "____________________",
        "――――――――――――――――",
        "ーーーーーーーーーーーーーーー",
        "■□■□■□■□■□■□■□■□",
        "＊ ＊ ＊ ＊ ＊ ＊ ＊ ＊ ＊ ＊",
        "￣￣V￣￣",
        "￣￣￣￣￣V￣￣￣￣￣",
    ] {
        let text = format!("{line}\n架空の部品を箱に入れます\n{line}\n____________________仕分け____________________\n{line}\n倉庫の中の作業です");
        for body in issues(&text) {
            assert!(!body.contains("繰り返し"), "{line}: {body}");
        }
        // 線をはさんでも、本当の繰り返しは見つける
        let text = format!("架空の部品を箱に入れます\n{line}\n架空の部品を箱に入れます");
        for body in issues(&text) {
            assert!(
                body.contains("同じ言い回しの繰り返し: 「架空の部品を箱に入れます」"),
                "{line}: {body}"
            );
        }
    }
}

#[test]
fn 定年と再雇用の説明は年齢の制限としない() {
    let flagged = |b: &str| b.contains("年齢・性別") || b.contains("使えない言葉");
    for ok in [
        "定年60歳、再雇用制度あり（65歳まで）",
        "・再雇用制度（上限70歳まで）",
        "60歳定年制",
    ] {
        for body in issues(&format!("架空の部品を運びます\n{ok}")) {
            assert!(!flagged(&body), "{ok}: {body}");
        }
    }
    // 同じ行・ほかの行の本当の年齢の制限は、今までどおり出す
    for (ng, age) in [
        ("35歳まで", "35歳"),
        ("定年60歳／35歳まで", "35歳"),
        (
            "定年60歳、再雇用制度あり（65歳まで）\n20代の方を募集",
            "20代",
        ),
        ("再雇用制度あり。40歳以下", "40歳"),
    ] {
        for body in issues(&format!("架空の部品を運びます\n{ng}")) {
            assert!(
                body.contains(&format!("年齢・性別の条件: {age}")),
                "{ng}: {body}"
            );
        }
    }
}

/// 家族手当の対象の「60歳以上の父母」は年齢の制限としない。同じ行・ほかの行の本当の年齢の制限は出す
#[test]
fn 家族手当の60歳以上の父母は年齢の制限としない() {
    let flagged = |b: &str| b.contains("年齢・性別") || b.contains("使えない言葉");
    for ok in [
        "家族手当（配偶者 10,000円、60歳以上の父母 5,000円）",
        "【家族手当】\n・配偶者：10,000円\n・60歳以上の父母：5,000円",
        "扶養手当あり（65歳以上の両親を扶養している場合）",
        "家族手当：60歳以上の扶養している親 5,000円",
        "・60歳以上の親：3,000円",
    ] {
        for body in issues(&format!("架空の部品を運びます\n{ok}")) {
            assert!(!flagged(&body), "{ok}: {body}");
        }
    }
    for (ng, age) in [
        ("・60歳以上の父母：5,000円\n35歳まで", "35歳"),
        ("60歳以上の方を歓迎", "60歳"),
        // 「親」「父」「母」で始まる別の言葉・応募できる人の話は、本当の年齢の制限として出す
        ("60歳以上の親しみやすい方を歓迎", "60歳"),
        ("65歳以上の親切な方を募集", "65歳"),
        ("60歳以上の母国語が日本語の方", "60歳"),
        ("60歳以上の父親世代が活躍中", "60歳"),
        ("60歳以上の父母がいる方限定", "60歳"),
    ] {
        for body in issues(&format!("架空の部品を運びます\n{ng}")) {
            assert!(
                body.contains(&format!("年齢・性別の条件: {age}")),
                "{ng}: {body}"
            );
        }
    }
}

#[test]
fn 応募できる人を絞る書き方は指摘に出す() {
    for (text, want) in [
        ("主婦（夫）限定のお仕事です", "応募できる人を絞る"),
        ("学生不可", "応募できる人を絞る"),
        ("日本人の方のみ", "国籍で限る"),
        ("男子のみ", "性別で限る"),
        ("シニア限定の仕事です", "シニア"),
        ("定年あり 35歳まで", "年齢・性別の条件: 35歳"),
        ("再雇用あり 40歳まで", "年齢・性別の条件: 40歳"),
        ("家族手当：35歳まで", "年齢・性別の条件: 35歳"),
    ] {
        for body in issues(&format!("架空の部品を運びます\n{text}")) {
            assert!(body.contains(want), "{text}: {body}");
        }
    }
    for body in issues("架空の部品を運びます\n主婦（夫）歓迎\n住宅手当（独身者のみ）")
    {
        assert!(
            !body.contains("絞る") && !body.contains("使えない言葉"),
            "{body}"
        );
    }
}

/// 年齢・性別の指摘に出る言葉は欄ごとに 1 つだけ。ほかの言葉の書き方を隠さない
#[test]
fn 年齢の指摘があっても性別で限る書き方を隠さない() {
    for (text, age, wants) in [
        (
            "30代活躍中！男子のみ",
            "30代",
            vec!["性別で限る書き方に読めます。「男子のみ」"],
        ),
        (
            "30代活躍中\n女性限定",
            "30代",
            vec!["性別で限る書き方に読めます。「女性限定」"],
        ),
        (
            "30代活躍中！若手限定",
            "30代",
            vec!["「30代活躍中！若手限定」"],
        ),
        (
            "35歳まで\n男性スタッフ募集\n学生不可",
            "35歳",
            vec!["性別で限る", "「学生不可」"],
        ),
    ] {
        for body in issues(&format!("架空の部品を運びます\n{text}")) {
            assert!(body.contains(&format!("年齢・性別の条件: {age}")), "{body}");
            for want in &wants {
                assert!(body.contains(want), "{text}: {body}");
            }
        }
    }
    // 同じ言葉の指摘は重ねない
    for body in issues("架空の部品を運びます\n30代歓迎") {
        assert!(body.contains("年齢・性別の条件: 30代"), "{body}");
        assert!(!body.contains("年齢を挙げて"), "{body}");
    }
}

#[test]
fn 保存した案が本文に入っているかを見分ける() {
    let facts = saved(|_| {});
    let draft: DraftSnapshot = serde_json::from_str(&facts).unwrap();
    // 案をそのまま本文にしたもの (番号の列が空でも入っているとみなす)
    let body = crate::job_gen::drafts::compose_body(&draft.row);
    assert!(!saved_draft_not_in_body(&facts, &body));
    // 本文が直す前のまま
    let mut old = draft.row.clone();
    old.insert("キャッチコピー".into(), "直す前の文".into());
    let old_body = crate::job_gen::drafts::compose_body(&old);
    assert!(saved_draft_not_in_body(&facts, &old_body));
    assert!(saved_draft_not_in_body(&facts, ""));
    // 公開の設定・日時・画像・番号だけが違う、空白・改行・HTML の書き方だけが違うなら、入っているとみなす
    let mut published = draft.row.clone();
    for (c, v) in [
        ("公開", "公開"),
        ("公開開始日時", "2027/01/05 00:00"),
        ("公開終了日時", "2027/04/05 00:00"),
        ("画像1", "https://example.test/a.jpg"),
        ("求人id", "12345"),
        ("制作メモ", "入れた"),
    ] {
        published.insert(c.into(), v.into());
    }
    if let Some(v) = published.get_mut("仕事内容") {
        *v = format!("  {}<br>\n", v.replace('\n', "<br />\n"));
    }
    let published_body = crate::job_gen::drafts::compose_body(&published);
    assert!(
        !saved_draft_not_in_body(&facts, &published_body),
        "{published_body}"
    );
    // 案が無い・読めない・見送りなら、検査も本文を見るので止めない
    assert!(!saved_draft_not_in_body("", &old_body));
    assert!(!saved_draft_not_in_body("{壊れた", &old_body));
    let rejected = saved(|s| s.review_status = DraftStatus::Rejected);
    assert!(!saved_draft_not_in_body(&rejected, &old_body));
}

#[test]
fn タグでない山かっこの中身も比べる() {
    let with = |text: &str| {
        let facts = saved(|s| {
            s.row.insert("応募資格".into(), text.into());
        });
        facts
    };
    let body_of = |facts: &str, text: &str| {
        let mut row = serde_json::from_str::<DraftSnapshot>(facts).unwrap().row;
        row.insert("応募資格".into(), text.into());
        crate::job_gen::drafts::compose_body(&row)
    };
    let facts = with("<必須>普通自動車免許");
    assert!(saved_draft_not_in_body(
        &facts,
        &body_of(&facts, "<歓迎>普通自動車免許")
    ));
    assert!(!saved_draft_not_in_body(
        &facts,
        &body_of(&facts, "<必須>普通自動車免許")
    ));
    let facts = with("<月給25万円以上>経験者");
    assert!(saved_draft_not_in_body(
        &facts,
        &body_of(&facts, "<月給22万円以上>経験者")
    ));
    // 英字で始まってもタグでなければ残す
    let facts = with("<Web面接可>");
    assert!(saved_draft_not_in_body(
        &facts,
        &body_of(&facts, "<対面面接>")
    ));
    // 名前の分かるタグだけは外す
    assert!(!saved_draft_not_in_body(
        &facts,
        &body_of(&facts, "<p><Web面接可></p><br/>")
    ));
}

#[test]
fn 画像だけを替えた案は入っているとみなし画像が違うことを知らせる() {
    let facts = saved(|s| {
        s.row
            .insert("画像1".into(), "https://example.test/new.jpg".into());
    });
    let mut row = serde_json::from_str::<DraftSnapshot>(&facts).unwrap().row;
    row.insert("画像1".into(), "https://example.test/old.jpg".into());
    let body = crate::job_gen::drafts::compose_body(&row);
    assert!(!saved_draft_not_in_body(&facts, &body));
    assert!(saved_draft_images_differ(&facts, &body));
    row.insert("画像1".into(), "https://example.test/new.jpg".into());
    assert!(!saved_draft_images_differ(
        &facts,
        &crate::job_gen::drafts::compose_body(&row)
    ));
}
