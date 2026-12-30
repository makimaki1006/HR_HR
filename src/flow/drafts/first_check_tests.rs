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
    // 外した覚書は、題名を注意に並べる
    let other: Vec<String> = same_company(&docs, "株式会社架空")
        .1
        .iter()
        .map(|d| d.title.clone())
        .collect();
    assert_eq!(other, ["【覚書】株式会社架空御中"]);
    let mut d = run(FORM, 1_476_000);
    warn_other(&mut d, &other);
    assert!(d
        .iter()
        .all(|d| d.warnings.iter().any(|w| w.contains("【覚書】"))));
}

#[test]
fn 申込書を読めないときは取引の値と理由だけを出す() {
    let d = deal_only(&deal(1_476_000), "理由".into());
    assert_eq!(d.fields[2].current.as_deref(), Some("1,476,000 円"));
    assert_eq!(d.warnings, ["理由"]);
    assert!(d.would_write.is_empty());
}
