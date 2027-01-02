//! 顧客あての下書き 3 つ (便り・掲載 0 件・MTG のまとめ) の試験。会社・求人・人は架空。

use super::super::listing_status::tests::{fake, task};
use super::super::listing_status::ListingRow;
use super::super::{mtg_summary, no_live_listing};
use super::*;
use crate::flow::drafts::has_draft;

fn day(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
}
fn today() -> NaiveDate {
    day("2026-12-18")
}
fn row(id: &str, status: &str, since: &str) -> Listing {
    Listing {
        row: ListingRow {
            id: id.into(),
            title: format!("架空の求人{id}"),
            status: status.into(),
            entered_at: since.into(),
            ..Default::default()
        },
        seen: Some(today()),
        media: "airwork",
    }
}
fn apps(days: &[&str], undated: usize) -> Applications {
    Applications {
        days: days.iter().map(|d| day(d)).collect(),
        undated,
    }
}
fn customer() -> Customer {
    Customer {
        company: Some("架空製作所".into()),
        to: vec!["hr@example.com".into()],
        to_truncated: false,
        owner_name: Some("担当一".into()),
        item: None,
        contract_start: None,
    }
}
fn letter(listings: &[Listing], a: &Applications) -> FlowDraft {
    letter_with(listings, a, &[], &apps(&[], 0))
}
/// 同じ会社の別の契約の求人と、その応募もある便り
fn letter_with(
    listings: &[Listing],
    a: &Applications,
    others: &[Listing],
    other_apps: &Applications,
) -> FlowDraft {
    let state = judge(listings, a, today());
    assemble(
        &task(),
        listings,
        a,
        &with_others(state, others, other_apps, today()),
        &customer(),
        (SUBJECT.default)().as_str().unwrap(),
        (BODY.default)().as_str().unwrap(),
    )
}
/// 文を作っていないこと (理由だけが出る)
fn no_text(d: &FlowDraft, why: &str) {
    assert!(d.mail.is_none() && d.body_text.is_none(), "{d:?}");
    assert!(
        d.warnings.iter().any(|w| w.contains(why)),
        "{:?}",
        d.warnings
    );
}

#[test]
fn 七日応募が無いときだけ便りを作る() {
    let live = vec![
        row("1", LIVE, "2026-11-01"),
        row("2", LIVE, "2026-12-16"),
        row("3", "公開終了", "2026-11-20"),
    ];
    let d = letter(&live, &apps(&["2026-12-11", "2026-11-05"], 0));
    let body = d.body_text.clone().unwrap();
    assert!(
        body.contains("12月12日〜12月18日 の 7 日間、掲載中の求人 2 件"),
        "{body}"
    );
    assert!(body.contains("前回のご応募は 12月11日"), "{body}");
    assert!(body.contains("「架空の求人1」「架空の求人2」"), "{body}");
    assert!(!body.contains('{'), "埋まっていない所がある: {body}");
    assert_eq!(d.mail.unwrap().to, ["hr@example.com"]);
    assert!(d
        .warnings
        .iter()
        .any(|w| w.contains("1 件は、掲載を始めて")));

    // 7 日の最初の日の応募も数える
    no_text(&letter(&live, &apps(&["2026-12-12"], 0)), "応募が 1 件");
    no_text(&letter(&live, &apps(&[], 1)), "応募日の分からない");
    // 取り込みが止まっているかもしれないときは「0 件」と言わない (3 日前まで、HRハッカーは 7 日前までは出す)
    for (media, seen, ok) in [
        ("airwork", Some("2026-12-15"), true),
        ("airwork", Some("2026-12-14"), false),
        ("airwork", None, false),
        ("hrh", Some("2026-12-11"), true),
        ("hrh", Some("2026-12-10"), false),
        ("hrh", None, false),
        // リクロジは一覧の取り込みが無いので、見た日では決めない
        ("reclogi", None, true),
    ] {
        let mut rows = live.clone();
        rows[0].seen = seen.map(day);
        rows[0].media = media;
        let d = letter(&rows, &apps(&[], 0));
        assert_eq!(d.mail.is_some(), ok, "{media} {seen:?}");
        if !ok {
            no_text(&d, "取り込みを確かめられません");
        }
    }
    // 掲載中があっても、状態の読めない求人が混ざれば件数を書かない
    let mut mixed = live.clone();
    mixed.push(row("9", "", ""));
    no_text(&letter(&mixed, &apps(&[], 0)), "状態が読めない求人が 1 件");
    // 別の契約の求人の応募
    let others = [row("8", "公開終了", "2026-12-10")];
    no_text(
        &letter_with(&live, &apps(&[], 0), &others, &apps(&["2026-12-12"], 0)),
        "別の契約の求人に、この 7 日の応募が 1 件",
    );
    // 前の契約にだけ応募があれば「まだありません」と書かず、一番新しい日を書く
    for (own, other, want) in [
        (&[][..], &["2026-11-18"][..], "前回のご応募は 11月18日"),
        (&["2026-11-05"], &["2026-12-11"], "前回のご応募は 12月11日"),
        (&["2026-12-11"], &["2026-11-05"], "前回のご応募は 12月11日"),
        (&[], &[], "ご応募はまだありません"),
    ] {
        let d = letter_with(&live, &apps(own, 0), &others, &apps(other, 0));
        let body = d.body_text.unwrap();
        assert!(body.contains(want), "{want}: {body}");
    }
    no_text(
        &letter(&live[2..], &apps(&[], 0)),
        "掲載中の求人がありません",
    );
    no_text(&letter(&live[1..2], &apps(&[], 0)), "7 日たった求人がまだ");
    no_text(&letter(&[], &apps(&[], 0)), "求人票が付いていない");
    no_text(
        &letter(&[row("1", "", "")], &apps(&[], 0)),
        "状態が読めない",
    );
}

#[test]
fn 掲載が一件も無いときだけ確認のメールを作る() {
    let ended = vec![
        row("1", "公開終了", "2026-12-01"),
        row("2", "公開終了", "2026-12-10"),
        row("3", "下書き", "2026-12-15"),
    ];
    let now = chrono::DateTime::parse_from_rfc3339("2026-12-18T10:00:00+09:00").unwrap();
    let make = |rows: &[Listing], others: Result<Vec<Listing>, DraftError>| {
        no_live_listing::assemble_for_test(&task(), rows, others, now, Some(&customer()))
    };
    let out = make(&ended, Ok(vec![row("7", "公開終了", "2026-12-17")]));
    assert_eq!(out.len(), 2);
    assert_eq!(
        out[0].fields[1].current.as_deref(),
        Some("公開終了（2026-12-10 から）")
    );
    let body = out[1].body_text.as_deref().unwrap();
    assert!(body.contains("12月10日 で掲載が終わっており"), "{body}");
    assert!(out[1].warnings.iter().any(|w| w.contains("顧客の希望")));
    assert!(out[1].warnings.iter().any(|w| w.contains("ブルル")));
    // 別の契約に掲載中・読めない
    for (others, why) in [
        (
            Ok(vec![row("7", LIVE, "2026-11-01")]),
            "別の契約に、掲載中の求人が 1 件",
        ),
        (Err(DraftError("読めない".into())), "分かりません"),
    ] {
        let out = make(&ended, others);
        assert_eq!(out.len(), 1);
        assert!(
            out[0].warnings.iter().any(|w| w.contains(why)),
            "{:?}",
            out[0].warnings
        );
    }

    for (extra, why) in [
        (row("9", LIVE, "2026-12-17"), "掲載中の求人が 1 件"),
        (row("9", "", ""), "状態が読めない求人が 1 件"),
        (
            row("9", "公開終了", "2026-12-16T12:00:00+09:00"),
            "48 時間たっていない",
        ),
    ] {
        let mut rows = ended.clone();
        rows.push(extra);
        let out = make(&rows, Ok(vec![]));
        assert_eq!(out.len(), 1);
        assert!(
            out[0].warnings.iter().any(|w| w.contains(why)),
            "{:?}",
            out[0].warnings
        );
    }
    assert_eq!(make(&[], Ok(vec![])).len(), 1);
}

fn mtg(date: &str, extracted: bool) -> Value {
    json!({
        "kind": "mtg", "date": date, "time": "10:00", "extracted": extracted,
        "link_certainty": "高", "attach": {"state": "own"}, "next": "1月8日 14時",
        "concern": "費用に不満", "risk": "高",
        "decided": [
            {"point": "給与の下限を上げる", "quote": "", "side": "顧客"},
            {"point": "解約の対策を話す", "quote": "", "side": "自社"}
        ],
        "promises": [
            {"task": "上長に値引きを相談する", "owner": "自社", "due": ""},
            {"task": "山田さんに求人票を送る", "owner": "自社", "due": "来週"},
            {"task": "写真を用意する", "owner": "顧客", "due": ""},
            {"task": "見積もりを送る", "owner": "自社", "due": "上長の確認後"},
            {"task": "日程を決める", "owner": "", "due": ""}
        ]
    })
}

#[test]
fn まとめのメールは一番新しい議事だけから作る() {
    let make =
        |events: &[Value]| mtg_summary::draft_for_test(&task(), events, today(), &customer());
    let d = make(&[mtg("2026-12-01", true), mtg("2026-12-17", true)]);
    let body = d.body_text.clone().unwrap();
    for want in [
        "12月17日 はお打ち合わせ",
        "■ 決まったこと\n・給与の下限を上げる",
        "■ 弊社で進めること",
        "（期限：来週）",
        "■ 貴社にお願いしたいこと\n・写真を用意する",
        "■ 進めること（どちらが行うか確認してください）\n・日程を決める",
        "1月8日",
    ] {
        assert!(body.contains(want), "{want} が無い: {body}");
    }
    // 名前と、社内の見立ては出さない
    for ng in ["山田", "不満", "リスク", "上長", "解約", "見積もり"] {
        assert!(!body.contains(ng), "{ng}: {body}");
    }
    assert!(d.warnings.iter().any(|w| w.contains("名前などを伏せた")));
    assert!(d.warnings.iter().any(|w| w.contains("もう送っていないか")));
    // 社内の話かもしれない行は、別の欄にだけ出す
    let held = d.fields[0].current.as_deref().unwrap();
    assert!(
        held.contains("上長に値引き")
            && held.contains("解約の対策")
            && held.contains("見積もりを送る（期限：上長の確認後）"),
        "{held}"
    );

    // 顧客の側が 1 つも無い議事では作らない
    let mut inside = mtg("2026-12-17", true);
    inside["decided"] = json!([{"point": "求人を直す", "side": "自社"}]);
    inside["promises"] = json!([{"task": "求人を直す", "owner": "自社"}]);
    no_text(&make(&[inside]), "社内だけの打ち合わせ");

    // 新しい回に議事が無ければ、前の回で代わりにしない
    no_text(
        &make(&[mtg("2026-12-10", true), mtg("2026-12-17", false)]),
        "議事がまだありません",
    );
    let zoom = json!({"kind": "zoom_mtg", "date": "2026-12-17", "attach": {"state": "own"}});
    no_text(
        &make(&[mtg("2026-12-12", true), zoom]),
        "議事がまだありません",
    );
    no_text(&make(&[mtg("2026-12-01", true)]), "7 日を過ぎています");
    no_text(&make(&[]), "MTG の記録がありません");
    // 契約の外の録画は数えない
    let mut outside = mtg("2026-12-17", true);
    outside["attach"]["state"] = json!("outside");
    no_text(&make(&[outside]), "MTG の記録がありません");
    let mut empty = mtg("2026-12-17", true);
    empty["promises"] = json!([]);
    empty["decided"] = json!([{"point": "社内で話す", "side": "顧客"}]);
    no_text(&make(&[empty]), "約束の記録がありません");
    // 推定で結び付いた録画には印を付ける
    let mut guess = mtg("2026-12-17", true);
    guess["link_certainty"] = json!("中");
    assert!(make(&[guess]).warnings.iter().any(|w| w.contains("推定")));
}

#[tokio::test]
async fn 応募は日付だけを読み一部しか読めなければ失敗にする() {
    let make = |missing: bool| {
        let mut f = fake::FakeHubSpot::default();
        f.link("deals", "0-420", "9001", &["11", "12"]);
        for id in ["11", "12"] {
            f.object(
                "0-420",
                id,
                json!({"hs_name": "架空", "kyuujin_status": "公開中"}),
            );
        }
        f.link("0-420", "0-421", "11", &["21", "22"]);
        f.link("deals", "companies", "9001", &["5"]);
        f.link("companies", "deals", "5", &["9001", "9002"]);
        f.link("deals", "0-420", "9002", &["12", "13"]);
        f.object("0-420", "13", json!({"kyuujin_status": "公開終了"}));
        f.object("0-421", "21", json!({"yingmuri": "2026-12-11"}));
        if !missing {
            f.object(
                "0-421",
                "22",
                json!({"hs_createdate": "2026-12-01T20:00:00Z"}),
            );
        }
        f
    };
    for missing in [false, true] {
        let (_, client) = fake::start(make(missing)).await;
        let ctx = DraftCtx::for_test(Some(Arc::new(client)), None);
        let rows = cs_facts::listings(&ctx, "9001").await.unwrap();
        assert_eq!(rows.len(), 2);
        let got = cs_facts::applications(&ctx, &rows).await;
        if missing {
            assert!(got.unwrap_err().0.contains("一部を読めません"));
        } else {
            // 作成日は日本時間の日付
            assert_eq!(got.unwrap(), apps(&["2026-12-11", "2026-12-02"], 0));
            // 会社が無ければ、別の契約を確かめられない
            let others = cs_facts::sibling_listings(&ctx, "9001", &rows)
                .await
                .unwrap();
            assert_eq!(
                others.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(),
                ["13"]
            );
            assert!(cs_facts::sibling_listings(&ctx, "9009", &rows)
                .await
                .is_err());
        }
    }
}

#[test]
fn 番号に下書きが付いている() {
    for j in ["J22b", "J22c", "J20", crate::flow::external::JUNCTION] {
        assert!(has_draft(j), "{j}");
    }
}

/// D216: MTG の当日の行 (J20d) は、議事が無くても空欄の型で出し、宿題の期限と掲載の予定日の欄を置く
#[test]
fn 当日のまとめは議事が無くても空欄の型で出す() {
    let mut t = task();
    t.junction = "J20d".into();
    t.started_at = "2026-12-17T00:00:00+09:00".into();
    let make = |events: &[Value]| mtg_summary::draft_for_test(&t, events, today(), &customer());
    // 議事が無い・前の回の議事しか無い: 空欄の型
    for events in [vec![], vec![mtg("2026-12-10", true)]] {
        let d = make(&events);
        let body = d.body_text.clone().unwrap();
        for want in [
            "12月17日 はお打ち合わせ",
            "■ 貴社にお願いしたいこと\n・（　　　）（期限：　月　日）",
            "■ 直す求人\n・（求人名：　　　）（直す所：　　　）",
            "■ 掲載の予定日\n・　月　日",
        ] {
            assert!(body.contains(want), "{want} が無い: {body}");
        }
        assert!(
            !body.contains("給与の下限"),
            "前の回で代わりにしない: {body}"
        );
        assert!(d.mail.is_some());
        assert!(d.warnings[0].contains("議事がまだ無い"), "{:?}", d.warnings);
    }
    // その日の議事があれば中身を入れ、期限の無いお願いに期限の欄を付ける
    let body = make(&[mtg("2026-12-17", true)]).body_text.unwrap();
    assert!(
        body.contains("・写真を用意する（期限：　月　日）"),
        "{body}"
    );
    assert!(body.contains("（期限：来週）"), "{body}");
    assert!(body.contains("■ 直す求人"), "{body}");
    assert!(body.contains("■ 掲載の予定日"), "{body}");
}
