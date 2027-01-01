//! order_reply_check（6-5 J10c）の試験。値はすべて架空。

use std::sync::Arc;

use serde_json::json;

use super::super::meeting_followup::meeting_note::test_support::{
    companies, contacts, deal, spawn,
};
use super::*;
use crate::flow::AssigneeSource;

fn task() -> FlowTask {
    FlowTask {
        key: "J10c:900:2026-12-11".into(),
        junction: "J10c".into(),
        junction_label: "申込書を送って 2 営業日、返事が無い".into(),
        step_from: "申込書を送った".into(),
        action: "申込書の返事を確かめる".into(),
        assignee_email: Some("sales@example.com".into()),
        assignee_name: Some("営業1".into()),
        assignee_missing: false,
        assignee_source: AssigneeSource::Confirmed,
        has_draft: true,
        object_type: FlowObjectType::Deal,
        object_id: "900".into(),
        title: "架空取引900".into(),
        started_at: "2026-12-15T00:00:00+09:00".into(),
        due_on: "2026-12-15".into(),
        overdue_days: 0,
        count: None,
        carried_count: None,
        meeting_on: None,
        ends_on: None,
        can_mark_done: false,
        hubspot_url: "https://app.hubspot.com/contacts/1/record/0-3/900".into(),
        app_url: None,
    }
}

fn sent(value: &str) -> FlowRecordValue {
    FlowRecordValue {
        deal_id: "900".into(),
        kind: "order_sent".into(),
        sub_id: String::new(),
        value: value.into(),
        by: "sales@example.com".into(),
        at: "2026-12-11T15:00:00+09:00".into(),
    }
}

async fn ctx_with(
    routes: Vec<(String, serde_json::Value)>,
    records: Vec<FlowRecordValue>,
) -> DraftCtx {
    let (hs, _) = spawn(routes).await;
    let mut ctx = DraftCtx::for_test(Some(hs), None);
    ctx.records = records;
    ctx
}

#[tokio::test]
async fn 送った日と会社名と宛先を入れた確かめの文を作る() {
    let mut routes = vec![deal(
        "900",
        json!({"dealname": "架空取引900", "company_name": "株式会社サンプル物流"}),
    )];
    routes.extend(contacts("900", &["tanto@example.com"]));
    let ctx = ctx_with(routes, vec![sent("2026-12-11")]).await;
    let out = DRAFTER.build(&task(), &ctx).await.unwrap();
    assert_eq!(out.len(), 2);
    let mail = &out[0];
    assert_eq!(mail.kind, FlowDraftKind::Mail);
    let m = mail.mail.as_ref().unwrap();
    assert_eq!(m.to, vec!["tanto@example.com".to_string()]);
    assert_eq!(m.subject, "お申込書のご確認のお願い");
    let body = mail.body_text.as_deref().unwrap();
    assert!(
        body.starts_with("株式会社サンプル物流\nご担当者様"),
        "{body}"
    );
    assert!(body.contains("12月11日にお送りしたお申込書"), "{body}");
    assert!(!body.contains('{'), "差し替えていない印: {body}");
    assert!(mail.warnings.is_empty(), "{:?}", mail.warnings);
    // 送らない・書かない
    assert!(mail.would_send.is_empty() && mail.would_write.is_empty());
    assert!(mail.switch.is_none());
    // 送った記録 (だれ・いつ) を根拠に出す
    let rec = mail
        .sources
        .iter()
        .find(|s| s.label.contains("送った記録"))
        .unwrap();
    assert_eq!(
        rec.quote.as_deref(),
        Some("2026-12-11 に送った（記録: sales@example.com・2026-12-11T15:00:00+09:00）")
    );
    // 顧客のメールは担当と管理者だけ
    assert_eq!(mail.audience, FlowAudience::Owner);

    let cs = &out[1];
    assert_eq!(cs.kind, FlowDraftKind::Checklist);
    let steps = cs.body_text.as_deref().unwrap();
    assert!(steps.contains("送った日（12月11日）"), "{steps}");
    assert!(
        steps.contains("相手先が「株式会社サンプル物流」"),
        "{steps}"
    );
    assert!(
        cs.warnings[0].contains("order_reply_check.cloudsign_url"),
        "{:?}",
        cs.warnings
    );
}

#[tokio::test]
async fn 宛先が決まらない_送った記録が無い_会社名が分からないは注意に出す() {
    let mut routes = vec![deal("900", json!({"dealname": "架空取引900"}))];
    routes.extend(contacts("900", &["a@example.com", "b@example.com"]));
    routes.extend(companies("900", &[]));
    let ctx = ctx_with(routes, vec![]).await;
    let out = DRAFTER.build(&task(), &ctx).await.unwrap();
    let mail = &out[0];
    assert!(mail.mail.as_ref().unwrap().to.is_empty());
    let w = mail.warnings.join("\n");
    assert!(w.contains("メールが 2 件"), "{w}");
    assert!(w.contains("送った記録がありません"), "{w}");
    assert!(w.contains("会社名が分からない"), "{w}");
    let body = mail.body_text.as_deref().unwrap();
    assert!(
        body.contains("（会社名）") && body.contains("（送った日）"),
        "{body}"
    );
}

#[tokio::test]
async fn 記録を読めなかったときは無いと言わない() {
    let mut routes = vec![deal("900", json!({"company_name": "株式会社サンプル物流"}))];
    routes.extend(contacts("900", &["tanto@example.com"]));
    let mut ctx = ctx_with(routes, vec![]).await;
    ctx.unread = true;
    let out = DRAFTER.build(&task(), &ctx).await.unwrap();
    let w = out[0].warnings.join("\n");
    assert!(w.contains("送った記録を読めませんでした"), "{w}");
    assert!(!w.contains("記録がありません"), "{w}");
}

#[tokio::test]
async fn 設定の文面とクラウドサインの入口を使う() {
    let mut routes = vec![deal("900", json!({"company_name": "株式会社サンプル物流"}))];
    routes.extend(contacts("900", &["tanto@example.com"]));
    let mut ctx = ctx_with(routes, vec![sent("2026-12-11")]).await;
    ctx.stored_settings = Arc::new(
        [
            (
                "order_reply_check.body".to_string(),
                json!("{会社名} 様 {送った日} の件"),
            ),
            (
                "order_reply_check.cloudsign_url".to_string(),
                json!("https://cloudsign.example.com/documents"),
            ),
        ]
        .into_iter()
        .collect(),
    );
    let out = DRAFTER.build(&task(), &ctx).await.unwrap();
    assert_eq!(
        out[0].body_text.as_deref(),
        Some("株式会社サンプル物流 様 12月11日 の件")
    );
    let cs = &out[1];
    assert!(cs.warnings.is_empty(), "{:?}", cs.warnings);
    assert_eq!(
        cs.sources[0].url.as_deref(),
        Some("https://cloudsign.example.com/documents")
    );
}

#[test]
fn 設定の形() {
    assert!((CLOUDSIGN_URL.check)(&json!("http://x")).is_err());
    assert!((CLOUDSIGN_URL.check)(&json!("")).is_ok());
    assert!((BODY.check)(&json!("")).is_err());
    assert!((SUBJECT.check)(&json!("a".repeat(101))).is_err());
}
