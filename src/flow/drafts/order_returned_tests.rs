//! order_returned（6-5 J13）の試験。値はすべて架空。

use super::*;
use crate::flow::order::read_form::read_form_text;

const FORM: &str = "\
株式会社架空御中
品目 利用期間 単価 数量
架空プラン 2026/8/10 ～ 2027/8/9 123,000 12 か月
小計(税別) 1,476,000
消費税 147,600
総計(税込) 1,623,600
";

fn deal(amount: i64) -> DealValues {
    DealValues {
        company: Some("株式会社架空".into()),
        plan: Some("架空プラン".into()),
        amount: Some(amount),
        start: "2026-08-10".parse().ok(),
        months: Some(12),
        end: "2027-08-09".parse().ok(),
    }
}

fn run_at(text: &str, amount: i64, won: bool) -> Vec<FlowDraft> {
    let form = read_form_text(text, &FormLabels::default());
    let r = first_check(&form, &deal(amount), &FirstCheckConfig::default());
    drafts("株式会社架空", "【申込書】株式会社架空御中", &form, &r, won)
}

fn run(text: &str, amount: i64) -> Vec<FlowDraft> {
    run_at(text, amount, false)
}

fn ids(d: &[FlowDraft]) -> Vec<&str> {
    d.iter().map(|d| d.id.as_str()).collect()
}

#[test]
fn 合えば人がすることだけ_違えば知らせの文も出す() {
    let d = run(FORM, 1_476_000);
    assert_eq!(ids(&d), ["check", "todo"]);
    assert_eq!(d[0].title, "申込書と取引は、全部の項目が合っています");
    assert!(d[1]
        .body_text
        .as_deref()
        .unwrap()
        .contains("読み残した文字もありません"));
    // 書かない・送らない
    assert!(d
        .iter()
        .all(|d| d.would_write.is_empty() && d.would_send.is_empty() && d.switch.is_none()));
    assert!(d.iter().all(|d| d.audience == FlowAudience::Owner));

    let d = run(FORM, 900_000);
    assert_eq!(ids(&d), ["check", "todo", "notice"]);
    let text = d[2].body_text.as_deref().unwrap();
    assert!(
        text.starts_with("株式会社架空 の取引が、返ってきた申込書と違います"),
        "{text}"
    );
    assert!(text.contains("900,000"), "{text}");
    assert!(d[1]
        .body_text
        .as_deref()
        .unwrap()
        .contains("成約へは移さないでください"));

    // 読み残しがあれば、人が見比べる
    let d = run(&FORM.replace("12 か月\n", "12 か月 初月無料\n"), 1_476_000);
    assert_eq!(ids(&d), ["check", "todo"]);
    assert!(d[0].warnings.iter().any(|w| w.contains("初月無料")));
    assert!(d[1].body_text.as_deref().unwrap().contains("見比べます"));
}

#[test]
fn この商談の申込書だと言うのは違いも読み残しも無いときだけ() {
    let sure = |text: &str, d: &DealValues| {
        let form = read_form_text(text, &FormLabels::default());
        all_match(&form, d, &FirstCheckConfig::default())
    };
    let ours = deal(1_476_000);
    assert!(sure(FORM, &ours));
    // 同じ会社に中身の違う契約がもう 1 件あり、その申込書が返って先に成約へ移った: 残った商談のものとは言わない
    let other = DealValues {
        plan: Some("架空の広告運用".into()),
        amount: Some(300_000),
        ..deal(0)
    };
    assert!(!sure(FORM, &other));
    // 読み残し・取引の値が空
    assert!(!sure(
        &FORM.replace("12 か月\n", "12 か月 初月無料\n"),
        &ours
    ));
    let empty = DealValues {
        start: None,
        ..ours.clone()
    };
    assert!(!sure(FORM, &empty));
}

#[test]
fn 成約の後に開いたら計上の取引も直すよう書く() {
    let body = |d: &[FlowDraft]| d[1].body_text.clone().unwrap();
    let t = body(&run_at(FORM, 900_000, true));
    assert!(t.contains("もう成約しています"), "{t}");
    assert!(t.contains("計上の取引も同じように直してください"), "{t}");
    assert!(!t.contains("成約へは移さないでください"), "{t}");
    let t = body(&run_at(FORM, 1_476_000, true));
    assert!(t.contains("もう成約しています"), "{t}");
    assert!(!t.contains("成約へ移すのは"), "{t}");
    // 成約の前は今までどおり
    assert!(body(&run(FORM, 1_476_000)).contains("成約へ移すのは商談の担当"));
}

#[test]
fn 読めないときは読めないと出し取引の値と人がすることを並べる() {
    let d = deal_only(&deal(1_476_000), "申込書を読めません。理由".into());
    assert_eq!(d.title, "申込書を読めていません");
    assert_eq!(d.warnings, ["申込書を読めません。理由"]);
    let t = todo_unread();
    assert!(t
        .body_text
        .as_deref()
        .unwrap()
        .starts_with("申込書を読めていないため、合っているかは分かりません"));
}

#[test]
fn 書類のidは行のkeyの末尾から読む() {
    assert_eq!(
        doc_id("J13:900:2026-12-10T10:00:00+09:00:doc:abc-123_X"),
        Some("abc-123_X")
    );
    assert_eq!(doc_id("J13:900:2026-12-10T10:00:00+09:00"), None);
    assert_eq!(doc_id("J13:900:x:doc:"), None);
    assert_eq!(doc_id("J13:900:x:doc:../etc"), None);
    assert_eq!(whole_yen(Some("240000")), Some(240_000));
    assert_eq!(whole_yen(Some("240000.5")), None);
    assert_eq!(whole_yen(None), None);
}

#[tokio::test]
async fn cloudsignの鍵が無ければ読めないと出す() {
    use super::super::meeting_followup::meeting_note::test_support::{deal as fake_deal, spawn};
    let (hs, _) = spawn(vec![fake_deal(
        "900",
        serde_json::json!({"company_name": "株式会社架空", "amount": "240000"}),
    )])
    .await;
    let ctx = DraftCtx::for_test(Some(hs), None);
    let mut task = crate::flow::drafts_tests::task("900");
    task.junction = "J13".into();
    // 試験の環境に CloudSign の鍵は無い
    let d = DRAFTER.build(&task, &ctx).await.unwrap();
    assert_eq!(ids(&d), ["check", "todo"]);
    assert_eq!(d[0].title, "申込書を読めていません");
    assert!(
        d[0].warnings[0].contains("鍵が無いので照らしていません。人が確かめてください"),
        "{:?}",
        d[0].warnings
    );
    // 売上額が空なので金額と比べたことを書く
    assert!(d[0]
        .warnings
        .iter()
        .any(|w| w.contains("金額（amount）と比べています")));
    assert_eq!(d[0].fields[2].current.as_deref(), Some("240,000 円"));
}
