//! 人・取引は作り物。
use super::*;

const DEAL: &str = "100";

async fn view_of(owners: &[(&str, &str, &str)], consultant: &str) -> owner_todo::View {
    let service = JobReadService::for_test("http://127.0.0.1:1".into());
    owner_todo::set_snapshot_for_test(&service, owners, &[(DEAL, consultant)]).await;
    owner_todo::view(&service).await
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_is_decided_by_the_owner_id_not_by_the_name() {
    // 同じ名前の 2 人。担当は 11 の人だけ。
    let owners = [
        ("11", "見本 花子", "hanako1@example.test"),
        ("12", "見本 花子", "hanako2@example.test"),
    ];
    let view = view_of(&owners, "11").await;
    let access = |email| {
        owner_access(
            view.snapshot.as_deref(),
            view.read_at,
            DEAL,
            email,
            CONSULTANT,
        )
    };
    assert_eq!(access("hanako1@example.test"), DealAccess::Full);
    assert_eq!(access("Hanako1@Example.test"), DealAccess::Full);
    assert_eq!(access("hanako2@example.test"), DealAccess::Limited);
    assert_eq!(access("nobody@example.test"), DealAccess::Limited);
    // 担当が替わったら、前の担当は見られない。
    let view = view_of(&owners, "12").await;
    let access = |email| {
        owner_access(
            view.snapshot.as_deref(),
            view.read_at,
            DEAL,
            email,
            CONSULTANT,
        )
    };
    assert_eq!(access("hanako1@example.test"), DealAccess::Limited);
    assert_eq!(access("hanako2@example.test"), DealAccess::Full);
    // 表に無い取引。
    assert_eq!(
        owner_access(
            view.snapshot.as_deref(),
            view.read_at,
            "999",
            "hanako2@example.test",
            CONSULTANT
        ),
        DealAccess::Limited
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_undecidable_owner_is_not_let_in() {
    const EMAIL: &str = "hanako@example.test";
    let view = view_of(&[("11", "見本 花子", EMAIL)], "11").await;
    let snapshot = view.snapshot.as_deref();
    assert_eq!(
        owner_access(snapshot, view.read_at, DEAL, EMAIL, CONSULTANT),
        DealAccess::Full
    );
    // まだ読めていない・全件を読み終える前の仮の分・古すぎる分。
    assert_eq!(
        owner_access(None, None, DEAL, EMAIL, CONSULTANT),
        DealAccess::Unknown
    );
    assert_eq!(
        owner_access(snapshot, None, DEAL, EMAIL, CONSULTANT),
        DealAccess::Unknown
    );
    let old = Instant::now().checked_sub(MAX_AGE);
    assert!(old.is_some());
    assert_eq!(
        owner_access(snapshot, old, DEAL, EMAIL, CONSULTANT),
        DealAccess::Unknown
    );
    let mut partial = snapshot.unwrap().clone();
    partial.complete = false;
    assert_eq!(
        owner_access(Some(&partial), view.read_at, DEAL, EMAIL, CONSULTANT),
        DealAccess::Unknown
    );
    // 同じメールの担当者が 2 つあるときは、どちらとも決めない。
    let view = view_of(
        &[("11", "見本 花子", EMAIL), ("12", "見本 花子", EMAIL)],
        "11",
    )
    .await;
    assert_eq!(
        owner_access(
            view.snapshot.as_deref(),
            view.read_at,
            DEAL,
            EMAIL,
            CONSULTANT
        ),
        DealAccess::Limited
    );
    // コンサル担当が空の取引。
    let view = view_of(&[("11", "見本 花子", EMAIL)], "").await;
    assert_eq!(
        owner_access(
            view.snapshot.as_deref(),
            view.read_at,
            DEAL,
            EMAIL,
            CONSULTANT
        ),
        DealAccess::Limited
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_consultant_is_someone_with_a_running_contract() {
    let owners = [
        ("11", "見本 花子", "hanako@example.test"),
        ("12", "見本 太郎", "taro@example.test"),
    ];
    let view = view_of(&owners, "11").await;
    let mut snapshot = view.snapshot.as_deref().unwrap().clone();
    let now = view.read_at.unwrap();
    assert_eq!(consults(&snapshot, now, "Hanako@example.test"), Some(true));
    assert_eq!(consults(&snapshot, now, "taro@example.test"), Some(false));
    // まだ全件を読めていない・古すぎるときは、担当でないとは言わない。
    let old = Instant::now().checked_sub(MAX_AGE).unwrap();
    assert_eq!(consults(&snapshot, old, "taro@example.test"), None);
    snapshot.complete = false;
    assert_eq!(consults(&snapshot, now, "taro@example.test"), None);
    snapshot.complete = true;
    // 終わった契約だけの人は数えない。
    let deal = snapshot.deals.get_mut(DEAL).unwrap();
    deal.record.properties.insert(
        "dealstage".into(),
        Some(owner_todo::ENDED_STAGES[0].to_string()),
    );
    assert_eq!(consults(&snapshot, now, "hanako@example.test"), Some(false));
}

/// 議事の約束などを返してよい取引（D275）。コンサル担当・取引の担当者・管理者だけ。
/// 担当でない人・担当の情報をまだ読めていないとき・メールが空のときは、どの取引も返さない。
#[tokio::test(flavor = "multi_thread")]
async fn promises_go_to_the_consultant_the_deal_owner_and_admins_only() {
    const CONSULTANT_EMAIL: &str = "consultant@example.test";
    const SALES: &str = "sales@example.test";
    const MEMBER: &str = "member@example.test";
    const ADMIN: &str = "admin@example.test";
    let mut state = crate::handlers::job_copy_live::integration_tests::moc_state();
    Arc::get_mut(&mut state).unwrap().config.admin_emails = vec![ADMIN.into()];
    let service = JobReadService::for_test("http://127.0.0.1:1".into());
    owner_todo::set_snapshot_for_test(
        &service,
        &[
            ("11", "見本 花子", CONSULTANT_EMAIL),
            ("12", "見本 太郎", SALES),
            ("13", "見本 次郎", MEMBER),
        ],
        &[("100", "11"), ("200", "13")],
    )
    .await;
    owner_todo::set_deal_owner_for_test(&service, "200", "12").await;
    let scope = |email: &'static str| {
        let state = state.clone();
        let service = &service;
        async move { promise_scope_with(&state, Some(service), email).await }
    };
    let deals = |ids: &[&str]| PromiseScope::Deals(ids.iter().map(|s| s.to_string()).collect());
    assert_eq!(scope(CONSULTANT_EMAIL).await, deals(&["100"]));
    // 取引の担当者（営業）は、その取引だけ。
    assert_eq!(scope(SALES).await, deals(&["200"]));
    assert_eq!(scope(MEMBER).await, deals(&["200"]));
    assert_eq!(scope("nobody@example.test").await, deals(&[]));
    assert_eq!(scope("").await, deals(&[]));
    assert_eq!(scope(ADMIN).await, PromiseScope::All);
    assert!(!deals(&["100"]).allows(""));
    assert!(!deals(&["100"]).allows("200"));
    assert!(deals(&["100"]).allows(" 100 "));
    // 担当の情報をまだ読めていない。管理者だけ。
    assert_eq!(
        promise_scope_with(&state, None, CONSULTANT_EMAIL).await,
        deals(&[])
    );
    assert_eq!(
        promise_scope_with(&state, None, ADMIN).await,
        PromiseScope::All
    );
}
