//! コンサルKPI の案件の詳細で、電話の文字起こしの全文を返す相手（担当と管理者だけ）。人・取引は作り物。
use super::deal_access::{deal_access_with, DealAccess};
use super::*;
use crate::handlers::cs_dashboard::deal_detail::{gate_transcripts, TRANSCRIPT_LIMITED_NOTE};
use crate::handlers::cs_dashboard::routes::transcript_viewer;

const DEAL: &str = "100";
const OWNER: &str = "owner@example.test";
const MEMBER: &str = "member@example.test";
const ADMIN: &str = "admin@example.test";
const FULL_TEXT: &str = "営業: お世話になっております\n先方: はい";

fn detail() -> Value {
    json!({
        "meta": {"found": true},
        "deal": {"deal_id": DEAL},
        "events": [
            {"kind": "call", "summary": {"summary": null, "transcript": FULL_TEXT}},
            {"kind": "call", "summary": {"summary": "要約", "transcript": null}},
            {"kind": "email", "subject": "件名"},
        ]
    })
}

async fn session(email: Option<&str>) -> Session {
    let session = Session::new(None, Arc::new(tower_sessions::MemoryStore::default()), None);
    if let Some(email) = email {
        session
            .insert(crate::SESSION_USER_KEY, email)
            .await
            .unwrap();
    }
    session
}

/// 見ている人に返す案件の詳細（ハンドラと同じ順で、見ている人を決めてから外す）。
async fn shown_to(
    state: &AppState,
    service: Option<&JobReadService>,
    email: Option<&str>,
) -> Value {
    let mut v = detail();
    let session = session(email).await;
    let access = match transcript_viewer(&session, v["deal"]["deal_id"].as_str()).await {
        Some((deal, email)) => deal_access_with(state, service, &deal, &email).await,
        None => DealAccess::Unknown,
    };
    gate_transcripts(&mut v, access);
    v
}

fn transcript(v: &Value) -> &Value {
    &v["events"][0]["summary"]["transcript"]
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_owner_and_an_admin_get_the_full_transcript() {
    let mut state = super::integration_tests::moc_state();
    Arc::get_mut(&mut state).unwrap().config.admin_emails = vec![ADMIN.into()];
    let service = JobReadService::for_test("http://127.0.0.1:1".into());
    owner_todo::set_snapshot_for_test(
        &service,
        &[("11", "見本 花子", OWNER), ("12", "見本 太郎", MEMBER)],
        &[(DEAL, "11")],
    )
    .await;

    // 担当と管理者は全文を受け取る。
    for email in [OWNER, ADMIN] {
        let v = shown_to(&state, Some(&service), Some(email)).await;
        assert_eq!(transcript(&v), FULL_TEXT, "{email}");
        assert_eq!(v["meta"]["transcript_access"], "full");
        assert!(v["events"][0]["summary"].get("transcript_note").is_none());
    }
    // 担当でない人とログインの無い人は、全文が無いことと一言だけ。
    for email in [Some(MEMBER), None] {
        let v = shown_to(&state, Some(&service), email).await;
        assert!(transcript(&v).is_null(), "{email:?}");
        assert_eq!(
            v["events"][0]["summary"]["transcript_note"],
            TRANSCRIPT_LIMITED_NOTE
        );
        assert_eq!(v["meta"]["transcript_access"], "limited");
        // 全文の無い電話・ほかの出来事は変えない。
        assert!(v["events"][1]["summary"].get("transcript_note").is_none());
        assert_eq!(v["events"][1]["summary"]["summary"], "要約");
        assert_eq!(v["events"][2]["subject"], "件名");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_owner_list_only_an_admin_gets_it() {
    let mut state = super::integration_tests::moc_state();
    Arc::get_mut(&mut state).unwrap().config.admin_emails = vec![ADMIN.into()];
    // 担当の情報をまだ読めていない（案件管理の読み取りが無い）。
    let v = shown_to(&state, None, Some(OWNER)).await;
    assert!(transcript(&v).is_null());
    let v = shown_to(&state, None, Some(ADMIN)).await;
    assert_eq!(transcript(&v), FULL_TEXT);
}
