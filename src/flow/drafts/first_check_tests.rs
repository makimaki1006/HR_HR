//! 値はすべて架空。

use serde_json::json;

use super::*;
use crate::flow::order::first_check::FirstCheckConfig;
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

fn run(text: &str, amount: i64) -> Vec<FlowDraft> {
    let form = read_form_text(text, &FormLabels::default());
    let deal = deal(amount);
    let r = first_check(&form, &deal, &FirstCheckConfig::default());
    drafts(
        "https://app.hubspot.com/contacts/1/record/0-3/1",
        &deal,
        "【申込書】株式会社架空御中",
        &form,
        &r,
    )
}

#[test]
fn 全部合えば移す案_違えば知らせ_読み残しがあれば人が確かめる() {
    let ids = |d: &[FlowDraft]| d.iter().map(|d| d.id.clone()).collect::<Vec<_>>();
    let d = run(FORM, 1_476_000);
    assert_eq!(ids(&d), ["check", "stage"]);
    // D99: 進めてよい案と根拠と HubSpot の入口だけ。押すボタン (書く値・スイッチ) は出さない
    let stage = &d[1];
    assert_eq!(stage.title, "「計上待ち」へ進めてよい案");
    assert!(stage.would_write.is_empty() && stage.would_send.is_empty());
    assert!(stage.switch.is_none());
    let body = stage.body_text.as_deref().unwrap();
    assert!(
        body.contains("全部の項目が合っていて、読み残した文字もありません"),
        "{body}"
    );
    assert!(
        body.contains("HubSpot で取引を開き、ステージを「計上待ち」へ移してください"),
        "{body}"
    );
    assert_eq!(
        stage.sources[0].url.as_deref(),
        Some("https://app.hubspot.com/contacts/1/record/0-3/1")
    );

    let d = run(FORM, 900_000);
    assert_eq!(ids(&d), ["check", "notice"]);
    let text = d[1].body_text.as_ref().unwrap();
    assert!(text.contains("金額") && text.contains("900,000"), "{text}");
    assert!(
        !text.contains("プラン:"),
        "合っている項目は書かない: {text}"
    );

    let d = run(&FORM.replace("12 か月\n", "12 か月 初月無料\n"), 1_476_000);
    assert_eq!(ids(&d), ["check"]);
    assert!(d[0].warnings.iter().any(|w| w.contains("初月無料")));
    assert!(d.iter().all(|d| d.audience == FlowAudience::Owner));
}

#[test]
fn 書類は会社名で探し_締結済みの申込書だけにする() {
    let doc = |id: &str, title: &str, status: i64| -> Document {
        serde_json::from_value(json!({"id": id, "title": title, "status": status})).unwrap()
    };
    let docs = [
        doc("a", "【申込書】株式会社架空御中", 2),
        doc("b", "【覚書】株式会社架空御中", 2),
        doc("c", "【申込書】株式会社架空御中", 1),
        doc("d", "【申込書】株式会社架空商事御中", 2),
    ];
    let ids = |c: &str| -> Vec<String> {
        same_company(&docs, c)
            .0
            .iter()
            .map(|d| d.id.clone())
            .collect()
    };
    assert_eq!(ids("（株）架空"), ["a"]);
    assert!(ids("株式会社別会社").is_empty());
    assert!(ids("").is_empty());
    // 外した覚書があれば、全部合っても一致にせず人が確かめる (D69)
    let other: Vec<String> = same_company(&docs, "株式会社架空")
        .1
        .iter()
        .map(|d| d.title.clone())
        .collect();
    assert_eq!(other, ["【覚書】株式会社架空御中"]);
    let (form, deal) = (
        read_form_text(FORM, &FormLabels::default()),
        deal(1_476_000),
    );
    let mut r = first_check(&form, &deal, &FirstCheckConfig::default());
    assert_eq!(r.verdict, Verdict::AllMatch);
    apply_others(&mut r, &Ok(other));
    assert_eq!(r.verdict, Verdict::NeedsReview);
    assert!(
        r.problems.iter().any(|p| p.contains("【覚書】")),
        "{:?}",
        r.problems
    );
    let d = drafts("https://app.hubspot.com/x", &deal, "t", &form, &r);
    assert_eq!(d.len(), 1, "進めてよい案を出さない");
    assert_eq!(d[0].title, "申込書と取引を、人が確かめてください");
    // ほかの書類を探せなかったときも一致にしない
    let mut r = first_check(&form, &deal, &FirstCheckConfig::default());
    apply_others(&mut r, &Err("取引の会社名が空です".into()));
    assert_eq!(r.verdict, Verdict::NeedsReview);
    assert!(r.problems.iter().any(|p| p.contains("確かめていません")));
    // ほかに無ければそのまま
    let mut r = first_check(&form, &deal, &FirstCheckConfig::default());
    apply_others(&mut r, &Ok(vec![]));
    assert_eq!(r.verdict, Verdict::AllMatch);
}

#[test]
fn 書類の一覧が途中で空になったら全部は見られていないとする() {
    assert!(more_pages(0, Some(150), 100).is_err());
    assert_eq!(more_pages(100, Some(150), 100), Ok(true));
    assert_eq!(more_pages(50, Some(150), 150), Ok(false));
    assert_eq!(more_pages(0, Some(0), 0), Ok(false));
    assert_eq!(more_pages(100, None, 100), Ok(true));
    assert_eq!(more_pages(40, None, 140), Ok(false));
}

#[test]
fn 中身が同じ取引は自分を除いて数える() {
    let me = deal(1_476_000);
    let mut other_plan = deal(1_476_000);
    other_plan.plan = Some("別プラン".into());
    let mut legal = deal(1_476_000);
    legal.company = Some("（株）架空".into());
    let rows = vec![
        ("1".to_string(), deal(1_476_000)),
        ("2".to_string(), legal),
        ("3".to_string(), other_plan),
        ("4".to_string(), deal(900_000)),
    ];
    // 1 は自分。2 は法人格の書き方だけ違う同じ中身。3・4 は別の中身
    assert_eq!(count_twins("1", &me, &rows), 1);
    assert_eq!(count_twins("9", &me, &rows), 2);
}

/// 同じ中身の取引を探す Search の応答 (`rows` は (ID, 金額))
fn search(rows: &[(&str, &str)]) -> (String, serde_json::Value) {
    (
        "/crm/v3/objects/deals/search".into(),
        json!({"results": rows.iter().map(|(id, amount)| json!({"id": id, "properties": {
            "company_name": "株式会社架空",
            "contract_plan": "架空プラン",
            "sales_amount": amount,
            "contract_start_date": "2026-08-10",
            "contract_period": "12",
            "contract_expiration_date": "2027-08-09",
        }})).collect::<Vec<_>>()}),
    )
}

#[tokio::test]
async fn 全部合っても同じ中身の取引がほかにあれば一致にしない() {
    use super::super::meeting_followup::meeting_note::test_support::spawn;
    let deal = deal(1_476_000);
    let form = read_form_text(FORM, &FormLabels::default());
    let check = || first_check(&form, &deal, &FirstCheckConfig::default());

    // 自分だけなら一致のまま
    let (hs, fake) = spawn(vec![search(&[("1", "1476000")])]).await;
    let mut r = check();
    apply_twins(&hs, "1", &deal, &[source::PIPELINE], false, &mut r).await;
    assert_eq!(r.verdict, Verdict::AllMatch);
    assert_eq!(fake.calls(), ["/crm/v3/objects/deals/search"]);

    // 同じ中身の別の取引があれば、人が確かめる
    let (hs, _) = spawn(vec![search(&[("1", "1476000"), ("2", "1476000")])]).await;
    let mut r = check();
    apply_twins(&hs, "1", &deal, &[source::PIPELINE], false, &mut r).await;
    assert_eq!(r.verdict, Verdict::NeedsReview);
    assert!(
        r.problems
            .iter()
            .any(|p| p.contains("ほかに 1 件あり、どちらの申込書か決められません")),
        "{:?}",
        r.problems
    );

    // 探せなかったときも一致にしない
    let (hs, _) = spawn(vec![]).await;
    let mut r = check();
    apply_twins(&hs, "1", &deal, &[source::PIPELINE], false, &mut r).await;
    assert_eq!(r.verdict, Verdict::NeedsReview);
    assert!(r
        .problems
        .iter()
        .any(|p| p.contains("確かめられませんでした")));

    // 一致でなければ探さない
    let (hs, fake) = spawn(vec![]).await;
    let mut r = first_check(
        &read_form_text(FORM, &FormLabels::default()),
        &self::deal(900_000),
        &FirstCheckConfig::default(),
    );
    apply_twins(
        &hs,
        "1",
        &self::deal(900_000),
        &[source::PIPELINE],
        false,
        &mut r,
    )
    .await;
    assert_eq!(r.verdict, Verdict::Mismatch);
    assert!(fake.calls().is_empty());
}

#[test]
fn 申込書を読めないときは取引の値と理由だけを出す() {
    let d = deal_only(&deal(1_476_000), "理由".into());
    assert_eq!(d.fields[2].current.as_deref(), Some("1,476,000 円"));
    assert_eq!(d.warnings, ["理由"]);
    assert!(d.would_write.is_empty());
}

#[test]
fn 商談の取引で入れた申込書の値は_同じ会社の1件だけのときに使う() {
    use crate::flow::order::form_record::FlowOrderFormRead;
    let row = |deal: &str, text: &str, at: &str| FlowRecordValue {
        deal_id: deal.into(),
        kind: records::ORDER_FORM.into(),
        sub_id: String::new(),
        value: serde_json::to_string(
            &FlowOrderFormRead::of(read_form_text(text, &FormLabels::default())).values,
        )
        .unwrap(),
        by: "a@example.com".into(),
        at: at.into(),
    };
    let entered = "2026-12-20T09:00:00+09:00";
    let ours = row("1", FORM, "2026-12-15T01:00:00Z");
    let other = row(
        "2",
        &FORM.replace("架空御中", "別の会社御中"),
        "2026-12-15T01:00:00Z",
    );
    let find = |v: &[FlowRecordValue], c: &str| {
        matches!(picked_by_company(v, c, entered, "理由"), Found::Form { .. })
    };
    let list = [ours.clone(), other];
    assert!(find(&list, "(株)架空"));
    assert!(!find(&list, "株式会社どこにも無い"));
    // 同じ会社が 2 件ならどちらか決めない。古い契約のものは使わない
    assert!(!find(
        &[ours.clone(), row("3", FORM, "2026-12-16T01:00:00Z")],
        "株式会社架空"
    ));
    assert!(!find(
        &[row("1", FORM, "2026-01-15T01:00:00Z")],
        "株式会社架空"
    ));
}

#[test]
fn 人が入れた値で照らしたときは_pdfで合ったと出さず_cloudsignの理由も残す() {
    use crate::flow::order::form_record::FlowOrderFormRead;
    let form = read_form_text(FORM, &FormLabels::default());
    let mut v = FlowOrderFormRead::of(form.clone()).values;
    v.others_checked = true;
    let of = |v: &FlowOrderFormValues| {
        let row = FlowRecordValue {
            deal_id: "1".into(),
            kind: records::ORDER_FORM.into(),
            sub_id: String::new(),
            value: serde_json::to_string(v).unwrap(),
            by: "a@example.com".into(),
            at: "2026-12-15T01:00:00Z".into(),
        };
        match picked(&row, "まだ締結されていません") {
            Some(Found::Form {
                title,
                hand: Some(h),
                ..
            }) => (title, h),
            other => panic!("{other:?}"),
        }
    };
    let check = |h: &Hand| {
        let mut r = first_check(&form, &deal(1_476_000), &FirstCheckConfig::default());
        apply_hand(&mut r, h);
        r
    };
    let marked = |r: &FirstCheckResult| -> Vec<&str> {
        (r.rows.iter())
            .filter(|x| x.note.as_ref().is_some_and(|n| n.contains("人が")))
            .map(|x| x.field.label())
            .collect()
    };
    // PDF から読んだまま: 一致のまま。鍵が無いことは添える
    let (title, h) = of(&v);
    assert!(title.contains("申込書の PDF"), "{title}");
    let r = check(&h);
    assert_eq!(r.verdict, Verdict::AllMatch);
    assert!(r.problems[0].contains("締結済みかどうかは確かめていません"));
    // 直した欄だけに印が付く
    v.edited = vec!["明細1 開始日".into(), "小計（税別）".into()];
    let (_, h) = of(&v);
    let r = check(&h);
    assert_eq!(
        (r.verdict, marked(&r)),
        (Verdict::AllMatch, vec!["金額", "開始日"])
    );
    assert!(hand_title("t", Some(&h)).contains("人が直した欄"));
    // CloudSign を見たうえで決められなかったなら、理由を残して一致にしない
    let r = check(&Hand { looked: true, ..h });
    assert_eq!(r.verdict, Verdict::NeedsReview);
    assert!(r.problems[0].contains("まだ締結されていません"));
    // PDF を読んでいなければ、全部の項目に印を付けて一致にしない
    v.from_pdf = false;
    let (title, h) = of(&v);
    assert!(title.contains("人が手で入れた値"), "{title}");
    let r = check(&h);
    assert_eq!((r.verdict, marked(&r).len()), (Verdict::NeedsReview, 5));
    assert!(hand_title("t", Some(&h)).contains("人が入れた値で照らしました"));
}
