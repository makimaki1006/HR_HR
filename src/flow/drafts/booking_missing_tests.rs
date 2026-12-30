//! booking_missing（6-5 J14b）の試験。値はすべて架空。

use serde_json::{json, Value};

use super::super::meeting_followup::meeting_note::test_support::{deal, spawn};
use super::*;
use crate::flow::AssigneeSource;

fn task() -> FlowTask {
    FlowTask {
        key: "J14b:900:2026-12-10T11:00:00+09:00".into(),
        junction: "J14b".into(),
        junction_label: "成約したのに計上の取引が無い".into(),
        step_from: "成約した".into(),
        action: "計上の取引を確かめる".into(),
        assignee_email: Some("ops@example.com".into()),
        assignee_name: Some("業務管理1".into()),
        assignee_missing: false,
        assignee_source: AssigneeSource::Confirmed,
        has_draft: true,
        object_type: FlowObjectType::Deal,
        object_id: "900".into(),
        title: "架空取引900".into(),
        started_at: "2026-12-10T11:00:00+09:00".into(),
        due_on: "2026-12-11".into(),
        overdue_days: 1,
        count: None,
        can_mark_done: false,
        hubspot_url: "https://app.hubspot.com/contacts/1/record/0-3/900".into(),
        app_url: None,
    }
}

fn assoc(path: &str, ids: &[&str]) -> (String, Value) {
    (
        path.to_string(),
        json!({"results": ids.iter().map(|id| json!({"toObjectId": id, "associationTypes": []})).collect::<Vec<_>>()}),
    )
}

/// 取引の batch read。(ID, 名前, パイプライン, 作成日)
fn deals(rows: &[(&str, &str, &str, &str)]) -> (String, Value) {
    (
        "/crm/v3/objects/deals/batch/read".to_string(),
        json!({"results": rows.iter().map(|(id, name, pipe, created)| json!({"id": id, "properties": {"dealname": name, "pipeline": pipe, "createdate": created}})).collect::<Vec<_>>()}),
    )
}

fn me() -> (String, Value) {
    deal(
        "900",
        json!({"dealname": "架空取引900", "pipeline": "21596025", "dealstage": "x"}),
    )
}

fn field<'a>(d: &'a FlowDraft, label: &str) -> &'a str {
    d.fields
        .iter()
        .find(|f| f.label == label)
        .and_then(|f| f.current.as_deref())
        .unwrap_or_else(|| panic!("欄「{label}」が無い"))
}

async fn run(routes: Vec<(String, Value)>) -> (FlowDraft, Vec<String>) {
    let (hs, fake) = spawn(routes).await;
    let ctx = DraftCtx::for_test(Some(hs), None);
    let mut out = DRAFTER.build(&task(), &ctx).await.unwrap();
    assert_eq!(out.len(), 1);
    (out.remove(0), fake.calls())
}

#[tokio::test]
async fn 何も見つからないときは探した条件と理由の候補と人がすることを出す() {
    let (d, calls) = run(vec![
        me(),
        assoc("/crm/v4/objects/deals/900/associations/deals", &[]),
        assoc("/crm/v4/objects/deals/900/associations/companies", &["50"]),
        assoc(
            "/crm/v4/objects/companies/50/associations/deals",
            &["900", "701"],
        ),
        // 同じ会社の、前の契約の計上の取引 (成約より前に作られた) は候補にしない
        deals(&[(
            "701",
            "架空取引700_計上",
            "22417753",
            "2026-05-01T00:00:00Z",
        )]),
    ])
    .await;
    assert_eq!(field(&d, "成約した取引"), "架空取引900（取引 900）");
    assert_eq!(
        field(&d, "探した所 1: 関連する取引"),
        "関連する取引 0 件のうち、計上のパイプライン（商談管理_計上）にあるもの: 0 件"
    );
    assert!(field(&d, "探した所 2: 同じ会社の取引").ends_with(": 0 件"));
    let reasons = field(&d, "見つからなかった理由の候補");
    assert!(reasons.contains("ワークフローが動かなかった"), "{reasons}");
    assert!(!reasons.contains("701"), "{reasons}");
    assert!(d
        .body_text
        .as_deref()
        .unwrap()
        .contains("HR_HR からは作りません"));
    assert!(d.title.contains("2026-12-10"), "{}", d.title);
    // 読むだけ
    assert!(d.would_write.is_empty() && d.would_send.is_empty());
    assert!(calls.iter().all(|c| !c.contains("/batch/create")));
}

#[tokio::test]
async fn 同じ会社に成約のころの計上の取引があれば関連の抜けを候補に出す() {
    let (d, _) = run(vec![
        me(),
        assoc("/crm/v4/objects/deals/900/associations/deals", &["800"]),
        assoc("/crm/v4/objects/deals/900/associations/companies", &["50"]),
        assoc(
            "/crm/v4/objects/companies/50/associations/deals",
            &["900", "800", "702"],
        ),
        deals(&[
            // 関連はあるが計上でない (オプションの取引など)
            (
                "800",
                "架空取引900_オプション",
                "21596025",
                "2026-12-10T02:00:00Z",
            ),
            (
                "702",
                "架空取引900_計上",
                "22417753",
                "2026-12-10T03:00:00Z",
            ),
        ]),
    ])
    .await;
    assert_eq!(
        field(&d, "探した所 1: 関連する取引"),
        "関連する取引 1 件のうち、計上のパイプライン（商談管理_計上）にあるもの: 0 件"
    );
    assert!(field(&d, "探した所 2: 同じ会社の取引").ends_with(": 1 件"));
    let reasons = field(&d, "見つからなかった理由の候補");
    assert!(
        reasons.contains("架空取引900_計上（取引 702）・商談管理_計上・2026-12-10 に作成"),
        "{reasons}"
    );
    assert!(reasons.contains("関連が付いていない"), "{reasons}");
    assert!(!reasons.contains("ワークフローが動かなかった"), "{reasons}");
}

#[tokio::test]
async fn 関連する計上の取引があれば見つかったと言う_ほかの計上は別の候補() {
    let (d, _) = run(vec![
        me(),
        assoc("/crm/v4/objects/deals/900/associations/deals", &["703"]),
        assoc("/crm/v4/objects/deals/900/associations/companies", &[]),
        deals(&[(
            "703",
            "架空取引900_計上",
            "741140824",
            "2026-12-10T03:00:00Z",
        )]),
    ])
    .await;
    let reasons = field(&d, "見つからなかった理由の候補");
    assert!(reasons.contains("ほかの計上のパイプライン"), "{reasons}");
    assert!(reasons.contains("リクロジバイト＿計上"), "{reasons}");
    assert_eq!(
        field(&d, "探した所 2: 同じ会社の取引"),
        "取引に会社が紐づいていないため、探していません"
    );

    let (d, _) = run(vec![
        me(),
        assoc("/crm/v4/objects/deals/900/associations/deals", &["704"]),
        assoc("/crm/v4/objects/deals/900/associations/companies", &[]),
        deals(&[(
            "704",
            "架空取引900_計上",
            "22417753",
            "2026-12-10T03:00:00Z",
        )]),
    ])
    .await;
    assert!(field(&d, "見つからなかった理由の候補").starts_with("計上の取引が見つかりました"));
}

#[tokio::test]
async fn 会社を読めなくても関連の分で出す() {
    let (d, _) = run(vec![
        me(),
        assoc("/crm/v4/objects/deals/900/associations/deals", &[]),
        (
            "/crm/v4/objects/deals/900/associations/companies".to_string(),
            Value::Null,
        ),
    ])
    .await;
    assert!(
        d.warnings
            .iter()
            .any(|w| w.contains("取引の会社を読めませんでした")),
        "{:?}",
        d.warnings
    );
    assert!(field(&d, "探した所 1: 関連する取引").ends_with(": 0 件"));
    assert_eq!(
        field(&d, "探した所 2: 同じ会社の取引"),
        "取引の会社を読めなかったため、探していません"
    );
    // 会社を読めていないので「ワークフローが動かなかった」とは言い切らない
    assert!(field(&d, "見つからなかった理由の候補").contains("会社を読めなかった"));
}
