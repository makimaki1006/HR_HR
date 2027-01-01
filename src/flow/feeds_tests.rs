//! 計算から作る行の試験。値はすべて架空。

use super::*;
use crate::flow::hand::{CHASE_ON, CS_OWNER};
use crate::flow::order::billing::{OverdueAction, OverdueNotice};
use crate::flow::order::cloudsign::{Document, STATUS_SIGNED, STATUS_WAITING};
use crate::flow::tests::at;

fn day(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

/// 1/1〜1/3 と 12/29〜12/31 が休み
fn cal() -> BusinessCalendar {
    let yearly = [(12, 29), (12, 30), (12, 31), (1, 1), (1, 2), (1, 3)];
    BusinessCalendar::new(Default::default(), yearly.into())
}

const S: RecordSource = RecordSource::NextMtg;

#[test]
fn 朝の計算は営業日に1回_失敗は15分空けて3回まで() {
    let m = Morning::default();
    let c = cal();
    // 火曜
    let t = |hm: &str| at(&format!("2027-06-15T{hm}:00+09:00"));
    assert!(!m.start(S, t("06:59"), &c));
    assert!(m.held(S, t("06:59"), &c).is_none(), "まだ確かめていない");
    assert!(m.start(S, t("07:00"), &c));
    assert!(!m.start(S, t("07:30"), &c), "計算の途中は重ねない");
    m.finish(S, t("07:31"), Err("読めません".into()));
    assert_eq!(m.held(S, t("07:31"), &c), Some(Err("読めません".into())));
    assert!(!m.start(S, t("07:10"), &c));
    assert!(m.start(S, t("07:32"), &c));
    m.finish(S, t("07:33"), Err("読めません".into()));
    assert!(m.start(S, t("08:00"), &c));
    m.finish(S, t("08:01"), Err("読めません".into()));
    assert!(!m.start(S, t("12:00"), &c), "1 日 3 回まで");
    // 次の日。読めたらその日はもう読まない
    let t = |hm: &str| at(&format!("2027-06-16T{hm}:00+09:00"));
    assert!(m.start(S, t("07:00"), &c));
    m.finish(S, t("07:01"), Ok((vec![], vec![])));
    assert!(!m.start(S, t("12:00"), &c));
    assert_eq!(m.held(S, t("12:00"), &c), Some(Ok((vec![], vec![]))));
    // 土曜は読まない
    assert!(!m.start(S, at("2027-06-19T10:00:00+09:00"), &c));
}

#[test]
fn 朝の結果は次の営業日まで使い_過ぎた日の記録は渡さない() {
    let m = Morning::default();
    let c = cal();
    let rec = |id: &str, until: &str| FlowRecord {
        id: id.into(),
        props: [(UNTIL.to_string(), until.to_string())].into(),
        ..Default::default()
    };
    // 金曜の朝の結果
    let fri = at("2027-06-18T07:00:00+09:00");
    assert!(m.start(S, fri, &c));
    let records = vec![rec("1", "2027-06-18"), rec("2", "2027-06-21")];
    m.finish(S, fri, Ok((records, vec![])));
    let ids = |now: &str| match m.held(S, at(now), &c) {
        Some(Ok((r, notes))) => Ok((r.into_iter().map(|r| r.id).collect::<Vec<_>>(), notes)),
        Some(Err(e)) => Err(e),
        None => panic!("結果が無い"),
    };
    assert_eq!(ids("2027-06-18T20:00:00+09:00").unwrap().0, ["1", "2"]);
    assert_eq!(ids("2027-06-21T06:00:00+09:00").unwrap().0, ["2"]);
    // 月曜の朝に読めなければ、前の結果を、理由と時刻をつけて出す
    let mon = at("2027-06-21T07:00:00+09:00");
    assert!(m.start(S, mon, &c));
    m.finish(S, mon, Err("読めません".into()));
    let (r, notes) = ids("2027-06-21T08:00:00+09:00").unwrap();
    assert_eq!(r, ["2"]);
    assert_eq!(
        notes,
        ["読めません（06/18 07:00に確かめた結果を出しています）"]
    );
    // 火曜には古すぎる
    assert_eq!(ids("2027-06-22T08:00:00+09:00"), Err("読めません".into()));
}

#[test]
fn 週の回は金曜_休みならその後の営業日() {
    let c = cal();
    for (today, want) in [
        ("2027-06-11", "2027-06-11"), // 金曜
        ("2027-06-10", "2027-06-04"),
        ("2027-06-17", "2027-06-11"),
        // 2027-01-01 は金曜で休み。次の営業日は 1/4
        ("2027-01-03", "2026-12-25"),
        ("2027-01-04", "2027-01-04"),
    ] {
        assert_eq!(weekly_day(day(today), &c), day(want), "{today}");
    }
}

#[test]
fn 七日に平日の休みが2日以上ある回は出さず_次の回を知らせる() {
    // 架空の祝日 (月曜) を 1 日足す
    let yearly = [(12, 29), (12, 30), (12, 31), (1, 1), (1, 2), (1, 3)];
    let c = BusinessCalendar::new([day("2027-07-19")].into(), yearly.into());
    let works: Result<Works, String> = Err("読めません".into());
    // 1/4 の回は 12/29〜1/4 を見る (平日の休みが 4 日)。1/5〜1/7 も同じ回
    for today in ["2027-01-04", "2027-01-06"] {
        let (rows, notes) = quiet_week(&works, day(today), &c).unwrap();
        assert!(rows.is_empty(), "{today}");
        assert_eq!(
            notes,
            ["01/04 の回は、見る 7 日に平日の休みが 4 日あるので出していません。休みをはさむため、次は 01/08 に出します"],
            "{today}"
        );
    }
    // 1/8 の回は普段どおり計算する (ここでは控えが読めないので、その失敗がそのまま返る)
    assert_eq!(
        quiet_week(&works, day("2027-01-08"), &c),
        Err("読めません".into())
    );
    // 平日の祝日が 1 日だけの週も普段どおり
    assert_eq!(weekday_holidays(day("2027-07-23"), &c), 1);
    assert_eq!(
        quiet_week(&works, day("2027-07-23"), &c),
        Err("読めません".into())
    );
    assert_eq!(QUIET_SKIP_HOLIDAYS, 2);
}

fn deal(id: &str) -> FeedDeal {
    FeedDeal {
        id: id.into(),
        name: "架空商事".into(),
        pipeline: "21596025".into(),
        stage: "s".into(),
        consultant: "201".into(),
        owner: "101".into(),
        ..Default::default()
    }
}

#[test]
fn 予定日の2営業日前から_前の営業日を期限に出す() {
    // 6/21 は月曜
    let r = mtg_record(&deal("1"), day("2027-06-21"), &cal());
    let p = |k: &str| r.prop(k).unwrap().to_string();
    assert_eq!(p(S.start_property()), "2027-06-17");
    assert_eq!(p("mtg_ready_by"), "2027-06-18");
    assert_eq!(
        (p("mtg_on"), p(UNTIL)),
        ("2027-06-21".into(), "2027-06-21".into())
    );
    assert_eq!(p("consultant"), "201");
    assert_eq!(r.title, "架空商事（MTG の予定 06/21）");
}

fn doc(id: &str, company: &str, at: &str) -> Document {
    Document {
        id: id.into(),
        title: format!("【申込書】{company}御中"),
        status: Some(STATUS_SIGNED),
        last_processed_at: Some(at.into()),
        ..Default::default()
    }
}

fn order(id: &str, company: &str) -> OrderDeal {
    OrderDeal {
        deal: deal(id),
        company: company.into(),
        content: Default::default(),
        values: Default::default(),
    }
}

#[test]
fn 締結した申込書を会社名の同じ商談に当て_中身を確かめられたときだけ書類のidを付ける() {
    let deals = [
        order("1", "株式会社架空"),
        order("2", "株式会社二重"),
        order("3", "二重株式会社"),
        order("4", ""),
        order("5", "株式会社まだ"),
    ];
    let mut waiting = doc("w", "株式会社まだ", "2027-06-14T10:00:00+09:00");
    waiting.status = Some(STATUS_WAITING);
    let docs = [
        doc("new", "株式会社架空", "2027-06-14T10:00:00+09:00"),
        doc("old", "株式会社架空", "2027-06-10T10:00:00+09:00"),
        doc("dup", "株式会社二重", "2027-06-14T10:00:00+09:00"),
        doc("gone", "株式会社成約済み", "2027-06-14T10:00:00+09:00"),
        waiting,
    ];
    let (mut hits, notes) = match_orders(&docs, &deals);
    let row = |id: &str, suffix: &str| (id.to_string(), suffix.to_string());
    // 会社名が同じだけでは、書類の ID を付けず、題で確かめてもらう (D127)
    let got: Vec<_> = (hits.iter().map(OrderHit::record))
        .map(|r| (r.id, r.key_suffix))
        .collect();
    assert_eq!(got, [row("1", ""), row("2", ""), row("3", "")]);
    let unsure = hits[0].record();
    assert_eq!(
        unsure.title,
        "架空商事（申込書の締結 06/14。この商談の申込書かを確かめる）"
    );
    assert_eq!(unsure.prop(UNSURE), Some("yes"));
    let r = hits[1].record();
    assert!(r.title.contains("同じ会社の商談が 2 件"), "{}", r.title);
    // 中身を読んで確かめられた書類の ID と締結の日を使う (新しい方とは限らない)。key の末尾は下書きが読む形
    assert_eq!(
        hits[0].docs.iter().map(|d| d.1).collect::<Vec<_>>(),
        ["new", "old"]
    );
    for (doc, day) in [("new", "06/14"), ("old", "06/10")] {
        hits[0].confirmed = Some(doc);
        let sure = hits[0].record();
        assert_eq!(sure.key_suffix, format!(":doc:{doc}"));
        assert_eq!(sure.title, format!("架空商事（申込書の締結 {day}）"));
        assert_eq!(sure.prop(UNSURE), None);
    }
    assert_eq!(
        r.prop(RecordSource::OrderReturned.start_property()),
        Some("2027-06-14T10:00:00+09:00")
    );
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("会社名が空の商談が 1 件"), "{notes:?}");
}

/// 会社 c1 に取引 1・2 (中身が同じ)、c2 に 3・4 (開始日が違う)。5 には会社が無い
async fn fake(req: axum::extract::Request) -> axum::Json<Value> {
    let path = req.uri().path().to_string();
    let body = axum::body::to_bytes(req.into_body(), 1 << 20)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    let ids: Vec<&str> = (body["inputs"].as_array().unwrap().iter())
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    let results: Vec<Value> = if path.ends_with("/objects/deals/batch/read") {
        let one = |id: &&str| {
            let start = if *id == "4" {
                "2027-08-01"
            } else {
                "2027-07-01"
            };
            // 1 は売上額が空で金額だけ、2 は売上額だけ。小数の書き方も違う
            let (sales, amount) = if *id == "1" {
                ("", "1200000")
            } else {
                ("1200000.0", "")
            };
            json!({"id": id, "properties": {
                "contract_plan": "架空プラン", "sales_amount": sales, "amount": amount,
                "contract_start_date": start, "contract_period": "12"}})
        };
        ids.iter().map(one).collect()
    } else {
        let to = |id: &str| match id {
            "1" | "2" => vec!["11"],
            "3" | "4" => vec!["12"],
            "11" => vec!["1", "2"],
            "12" => vec!["3", "4"],
            _ => vec![],
        };
        let link = |id: &&str| {
            let to: Vec<Value> = (to(id).iter().map(|t| json!({"toObjectId": t}))).collect();
            json!({"from": {"id": id}, "to": to})
        };
        ids.iter().map(link).collect()
    };
    axum::Json(json!({ "results": results }))
}

#[tokio::test]
async fn 同じ会社に中身の同じ取引があるかを_プランと金額と開始日と期間で見る() {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let app = axum::Router::new().fallback(fake);
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let hs = HubSpotClient::new("fake-key".into(), &base, Default::default()).unwrap();
    let with = |id: &str, start: &str| OrderDeal {
        content: ["架空プラン", "1200000", start, "12"].map(String::from),
        ..order(id, "株式会社架空")
    };
    let deals = [
        with("1", "2027-07-01"),
        with("3", "2027-07-01"),
        with("5", "2027-07-01"),
    ];
    let hits: Vec<OrderHit> = (deals.iter())
        .map(|deal| OrderHit {
            deal,
            docs: vec![(at("2027-06-14T10:00:00+09:00"), "d")],
            rivals: 1,
            confirmed: None,
        })
        .collect();
    // 会社が付いていない 5 は、確かめられないので入れる
    let got = twins(&hs, &hits).await.unwrap();
    assert_eq!(got.iter().collect::<Vec<_>>(), ["1", "5"]);
}

#[test]
fn 期日を過ぎた請求は業務管理部とcsに1行ずつ_額は出さない() {
    let notice = |id: &str| OverdueNotice {
        deal_id: id.into(),
        company: "株式会社架空".into(),
        invoice_no: None,
        billing_month: "2027-05".into(),
        amount: 123_456,
        paid: 0,
        remaining: 123_456,
        due_on: day("2027-06-10"),
        effective_due_on: day("2027-06-10"),
        overdue_business_days: 3,
        action: OverdueAction::Reminder,
        reminder_text: Some("文".into()),
        hold_reasons: vec![],
        warnings: vec![],
    };
    let due = drafts::payments::Overdue {
        ready: vec![notice("1"), notice("2")],
        held: 4,
        warnings: vec!["読めない請求が 1 件".into()],
    };
    let (r, notes) = overdue_records(
        &due,
        &[("1".to_string(), "201".to_string())].into(),
        day("2027-06-15"),
    );
    let got: Vec<_> = (r.iter())
        .map(|r| (r.id.as_str(), r.key_suffix.as_str(), r.prop(CS_OWNER)))
        .collect();
    assert_eq!(
        got,
        [
            ("1", ":to:ops", None),
            ("1", ":to:cs", Some("201")),
            ("2", ":to:ops", None)
        ]
    );
    // 動かし始める日より前の期日でも畳まない印は、業務管理部の行だけ (D126)
    let chase: Vec<_> = r.iter().map(|r| r.prop(CHASE_ON)).collect();
    assert_eq!(chase, [Some("2027-06-15"), None, Some("2027-06-15")]);
    // 題・担当・ほかの項目のどこにも額が無い (一覧はほかの人にも見える)
    let text = format!("{r:?} {notes:?}");
    for yen in ["123456", "123,456", "円"] {
        assert!(!text.contains(yen), "{text}");
    }
    assert!(
        notes[0].contains("読めない請求") && notes[1].contains("4 件") && notes[2].contains("1 件"),
        "{notes:?}"
    );
}

#[test]
fn 両方のパイプラインに未済の取引がある会社だけを数える() {
    let defs = json!({"results": [
        {"id": FS, "stages": [{"id": "f1", "label": "TEL_未済"}, {"id": "f2", "label": "不在"}]},
        {"id": BPO, "stages": [{"id": "b1", "label": "未済"}]},
        {"id": "other", "stages": [{"id": "x", "label": "未済"}]},
    ]});
    let stages = waiting_stages(&defs);
    assert_eq!(stages.keys().collect::<Vec<_>>(), ["b1", "f1"]);
    let list = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let linked: BTreeMap<String, Vec<String>> = [
        ("a".to_string(), list(&["1", "2"])),
        ("b".to_string(), list(&["3", "4"])),
        ("c".to_string(), list(&["5", "6"])),
    ]
    .into();
    // 6 はもう架電していて、対象に入らない
    let place: HashMap<String, &str> = [("1", FS), ("2", BPO), ("3", FS), ("4", FS), ("5", FS)]
        .map(|(k, v)| (k.to_string(), v))
        .into();
    assert_eq!(in_both(&linked, &place), ["a"]);

    assert!(duplicate_record(0, &[], day("2027-06-15")).is_empty());
    let r = duplicate_record(4, &list(&["架空商事"]), day("2027-06-15"));
    assert_eq!(
        r[0].title,
        "FS と BPO の両方に配られた会社 4 社（架空商事 ほか）"
    );
    assert_eq!(
        r[0].prop(RecordSource::DuplicateCompanies.start_property()),
        Some("2027-06-15")
    );
}

/// 担当者 301 が未済を 1,200 件、302 が 30 件持つ
async fn fake_owners(req: axum::extract::Request) -> axum::Json<Value> {
    if req.uri().path().ends_with("/owners") {
        let archived = req.uri().query().unwrap_or("").contains("archived=true");
        let one =
            |id: &str| json!({"id": id, "email": format!("{id}@example.com"), "firstName": id});
        let rows = if archived {
            vec![one("399")]
        } else {
            vec![one("301"), one("302")]
        };
        return axum::Json(json!({ "results": rows }));
    }
    let body = axum::body::to_bytes(req.into_body(), 1 << 20)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    let filters = body["filterGroups"][0]["filters"].as_array().unwrap();
    let owner = (filters.iter()).find(|f| f["propertyName"] == "hubspot_owner_id");
    let total = if owner.unwrap()["value"] == "301" {
        1200
    } else {
        30
    };
    axum::Json(json!({"total": total, "results": []}))
}

#[tokio::test]
async fn 配る前の預かりの人は預かり役だけ_選ばれていなければ件数の線で見分ける() {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let app = axum::Router::new().fallback(fake_owners);
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let hs = HubSpotClient::new("fake-key".into(), &base, Default::default()).unwrap();
    let stages: BTreeMap<String, String> = [("f1".to_string(), FS.to_string())].into();
    let spec = HoldingSpec::default();
    let mut roles = BTreeMap::new();
    let got = holders(&hs, (&spec, &roles), &stages).await.unwrap();
    assert_eq!(got.iter().collect::<Vec<_>>(), ["301"]);
    let email = "302@example.com";
    roles.insert(
        crate::flow::rules::role_key(crate::flow::rules::HOLDER, email),
        email.to_string(),
    );
    let got = holders(&hs, (&spec, &roles), &stages).await.unwrap();
    assert_eq!(got.iter().collect::<Vec<_>>(), ["302"]);
    // 退職した人は担当に使わない
    let owners = owners(&hs).await.unwrap();
    assert!(usable(&owners["301"]) && !usable(&owners["399"]));
}

fn deals() -> BTreeMap<String, FeedDeal> {
    ["1", "2"].map(|id| (id.to_string(), deal(id))).into()
}

#[test]
fn mtgの行は当日は予定で_翌日からは記録がある分だけ残す() {
    let from = day("2027-01-04");
    let rows = |plans: &Plans, last: &[(&str, &str)], today: &str, stage: &str| {
        let mut deals = deals();
        deals.get_mut("1").unwrap().stage = stage.into();
        let last: HashMap<String, NaiveDate> = (last.iter())
            .map(|(id, d)| (id.to_string(), day(d)))
            .collect();
        let (rows, notes) = mtg_done(&deals, plans, Some(&last), from, day(today));
        assert!(notes.is_empty());
        (rows.iter())
            .map(|r| format!("{} {}", r.id, r.prop("mtg_done_on").unwrap()))
            .collect::<Vec<_>>()
    };
    let none = Plans::default();
    let planned = Plans {
        today: ["1".to_string()].into(),
        ..Default::default()
    };
    let first = Plans {
        first: [("1".to_string(), day("2027-01-06"))].into(),
        ..Default::default()
    };
    // 当日: 予定か、初回の予定日の記録で出る
    assert_eq!(rows(&planned, &[], "2027-01-06", "s"), ["1 2027-01-06"]);
    let before = BEFORE_FIRST_MTG;
    assert_eq!(rows(&first, &[], "2027-01-06", before), ["1 2027-01-06"]);
    assert!(rows(&first, &[], "2027-01-05", before).is_empty());
    // 翌日: 録画・開催の記録があれば同じ日の行のまま。無ければ、初回はステージが進んでいるときだけ
    let held = [("1", "2027-01-06")];
    assert_eq!(rows(&none, &held, "2027-01-07", "s"), ["1 2027-01-06"]);
    assert!(rows(&none, &[], "2027-01-07", "s").is_empty());
    assert!(rows(&first, &[], "2027-01-07", before).is_empty());
    assert_eq!(rows(&first, &[], "2027-01-07", "s"), ["1 2027-01-06"]);
    // 動かし始める日より前の MTG は出さない。1 つの取引に 1 行で、新しい MTG の分だけ
    assert!(rows(&none, &[("1", "2027-01-03")], "2027-01-07", "s").is_empty());
    let both = rows(&planned, &held, "2027-01-08", "s");
    assert_eq!(both, ["1 2027-01-08"]);
    // 記録を読めなければ、読めていないと書く
    let (_, notes) = mtg_done(&deals(), &none, None, from, day("2027-01-06"));
    assert!(notes[0].contains("MTG の記録を読めていない"), "{notes:?}");
}

/// D258: MTG の日に「継続済」へ移した契約でも、その MTG のまとめは出す
#[test]
fn 継続済へ移した日までのmtgは_まとめの行を残す() {
    let from = day("2027-01-04");
    let rows = |held: &str, moved: &str, today: &str| {
        let d = FeedDeal {
            renewed_on: Some(day(moved)),
            ..deal("1")
        };
        let last = [("1".to_string(), day(held))].into();
        let deals = [("1".to_string(), d)].into();
        let (rows, _) = mtg_done(&deals, &Plans::default(), Some(&last), from, day(today));
        (rows.iter())
            .map(|r| r.prop("mtg_done_on").unwrap().to_string())
            .collect::<Vec<_>>()
    };
    // MTG の日に移した・MTG の後に移した (金曜の MTG が、休みをまたいでも残る)
    assert_eq!(
        rows("2027-01-08", "2027-01-08", "2027-01-12"),
        ["2027-01-08"]
    );
    assert_eq!(
        rows("2027-01-06", "2027-01-08", "2027-01-08"),
        ["2027-01-06"]
    );
    // 移した後の MTG は次の契約の分。動かし始める日より前の MTG も出さない
    assert!(rows("2027-01-12", "2027-01-08", "2027-01-12").is_empty());
    assert!(rows("2026-12-28", "2026-12-28", "2027-01-05").is_empty());
}

#[test]
fn 掲載の知らせは取引に1行で_済みにした後の求人だけで別の行になる() {
    let t = |s: &str| at(s).with_timezone(&Utc);
    let from = day("2027-01-04");
    let rows = |times: &[&str], done: Option<&str>| {
        let by = [("1".to_string(), times.iter().map(|s| t(s)).collect())].into();
        let done = (done.into_iter())
            .map(|d| ("1".to_string(), at(d)))
            .collect();
        new_live(&deals(), &by, &done, from)
    };
    // 動かし始める日より前に掲載中になった求人は数えない
    assert!(rows(&["2027-01-03T23:59:00+09:00"], None).is_empty());
    let (a, b) = ("2027-01-05T10:00:00+09:00", "2027-01-06T15:00:00+09:00");
    let r = rows(&["2027-01-03T10:00:00+09:00", b, a], None);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].prop("new_live_on"), Some("2027-01-05"));
    assert!(r[0].title.contains("求人 2 件"), "{}", r[0].title);
    let key = r[0].key_suffix.clone();
    assert_eq!(key, format!("{UNTIL_KEY}{}", at(b).timestamp()));
    // 済みにした分は、行を戻せるよう同じ番号で残す (一覧には出ない)
    assert_eq!(rows(&[a, b], Some(b))[0].key_suffix, key);
    // 同じ日の後の時刻に掲載中になった求人は、その分だけで別の行
    let c = "2027-01-06T18:00:00+09:00";
    let r = rows(&[a, b, c], Some(b));
    assert!(r[0].title.contains("求人 1 件"), "{}", r[0].title);
    assert_ne!(r[0].key_suffix, key);
    // 済みにした求人の掲載が終わっても、残りの求人で出し直さない
    assert!(rows(&[a], Some(b)).is_empty());
}

#[test]
fn 顧客の宿題は期限の翌営業日に_取引に1行で催促する() {
    use crate::flow::external::ExternalWho;
    let c = cal();
    let p = |due: Option<&str>, said: &str, mark: &str| ExternalPromise {
        deal_id: "1".into(),
        deal_name: "架空商事".into(),
        text: format!("写真を送る{mark}"),
        who: ExternalWho::Customer,
        due: due.map(String::from),
        said_on: said.into(),
        from_minutes: true,
        evidence: None,
        event: false,
        old: false,
        due_next_mtg: false,
        mark: mark.into(),
        quote: None,
        link: None,
        link_label: String::new(),
        stale: None,
        assignee: None,
        as_of: None,
    };
    let rows = |list: &[ExternalPromise], done: Option<&str>, today: &str| {
        let done = (done.into_iter())
            .map(|d| ("1".to_string(), midnight(day(d))))
            .collect();
        let from = day(today) - chrono::Duration::days(14);
        let from = from.max(day("2027-01-04"));
        customer_homework(&deals(), list, &done, from..=day(today), &c)
    };
    // 期限 12/28 (月) の翌営業日は、休みをまたいで 1/4
    let list = [p(Some("2026-12-28"), "2026-12-21", "a")];
    assert!(rows(&list, None, "2027-01-03").is_empty());
    let r = rows(&list, None, "2027-01-04");
    assert_eq!(r[0].prop("homework_remind_on"), Some("2027-01-04"));
    // 約束の文は、全員に見える題に出さない
    assert!(!r[0].title.contains("写真"), "{}", r[0].title);
    // 期限が無ければ MTG (1/5) から 5 営業日 (1/12) が期限で、1/13 に出す
    let none = [p(None, "2027-01-05", "b")];
    assert!(rows(&none, None, "2027-01-12").is_empty());
    assert_eq!(rows(&none, None, "2027-01-13").len(), 1);
    // 動かし始める日 (1/4) より前に期限を過ぎた分は混ぜず、新しい分だけの行にする
    let old_and_new = [
        p(Some("2026-12-24"), "2026-12-21", "a"),
        p(Some("2027-01-05"), "2026-12-21", "b"),
    ];
    let r = rows(&old_and_new, None, "2027-01-06");
    assert!(r[0].title.contains("1 件"), "{}", r[0].title);
    assert_eq!(r[0].prop("homework_remind_on"), Some("2027-01-06"));
    // 2 つの約束でも 1 行。済みにした後は、後から期限が過ぎた分だけ
    let two = [
        p(Some("2027-01-05"), "2027-01-04", "a"),
        p(Some("2027-01-07"), "2027-01-04", "b"),
    ];
    let r = rows(&two, None, "2027-01-08");
    assert_eq!(r.len(), 1);
    assert!(r[0].title.contains("2 件"), "{}", r[0].title);
    let r = rows(&two, Some("2027-01-06"), "2027-01-08");
    assert!(r[0].title.contains("1 件"), "{}", r[0].title);
    // 弊社の分・予定だけの文・電話の要約・「次の MTG まで」は催促しない
    let base = || p(Some("2027-01-05"), "2027-01-04", "a");
    for other in [
        ExternalPromise {
            who: ExternalWho::Ours,
            ..base()
        },
        ExternalPromise {
            event: true,
            ..base()
        },
        ExternalPromise {
            from_minutes: false,
            ..base()
        },
        ExternalPromise {
            due: None,
            due_next_mtg: true,
            ..p(None, "2026-12-21", "a")
        },
    ] {
        assert!(
            rows(std::slice::from_ref(&other), None, "2027-01-08").is_empty(),
            "{other:?}"
        );
    }
}

/// D252: 動かし始める日から後の MTG は、何日たっても済むまで残す
#[test]
fn 後の連絡の行は動かし始める日から後なら日数で消さない() {
    let (live, today) = (day("2027-01-04"), day("2027-03-31"));
    assert_eq!(after_from(Some(live), today), live);
    assert_eq!(after_from(None, today), day("2027-03-17"));
    let last = [("1".to_string(), day("2027-01-05"))].into();
    let held = |from| mtg_done(&deals(), &Plans::default(), Some(&last), from, today).0;
    assert_eq!(held(after_from(Some(live), today)).len(), 1);
}

/// D252: 知らせていない古い掲載が残る取引に、別の求人が掲載になった。1 行 (2 件) のまま、期限切れとして残る
#[test]
fn 古い掲載に新しい掲載が足されても_行の期限は残る() {
    let t = |s: &str| at(s).with_timezone(&Utc);
    let times = vec![
        t("2027-01-05T10:00:00+09:00"),
        t("2027-01-25T10:00:00+09:00"),
    ];
    let by = [("1".to_string(), times)].into();
    let rows = new_live(&deals(), &by, &HashMap::new(), day("2027-01-04"));
    let run = crate::flow::tests::Run::new();
    let out = run.at("J20e", "2027-01-26T10:00:00+09:00", &rows).tasks;
    assert_eq!(out.len(), 1);
    assert!(out[0].title.contains("2 件"), "{}", out[0].title);
    assert!(out[0].junction_label.contains("前から残っている分"));
    assert_eq!(out[0].due_on, "2027-01-06");
    assert!(out[0].overdue_days > 0);
}
