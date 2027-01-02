//! 偽の HubSpot と偽の監査 DB で、作る → 直す → 書き出すを通す。求人は作り物。
use super::*;
use std::collections::{BTreeMap, BTreeSet};

async fn setup(properties: Value) -> (Arc<AppState>, Access, Arc<std::sync::Mutex<Vec<String>>>) {
    let paths = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = paths.clone();
    let app = Router::new().fallback(move |uri: axum::http::Uri, Json(body): Json<Value>| {
        seen.lock().unwrap().push(uri.path().to_owned());
        let id = body["inputs"][0]["id"].clone();
        let properties = properties.clone();
        // 求人に付いた取引は無い
        let none = uri.path() == "/crm/v4/associations/0-420/deals/batch/read";
        async move {
            Json(if none {
                json!({"results": [{"from": {"id": id}, "to": []}]})
            } else {
                json!({"results":[{"id":id,"properties":properties}]})
            })
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (audit, _conn, _) = crate::audit::fake_turso::start_sqlite_audit_with_queries().await;
    let mut state = super::super::integration_tests::moc_state();
    let inner = Arc::get_mut(&mut state).unwrap();
    inner.audit = Some(audit);
    inner.config.consulting_testers = crate::auth::consulting_testers::ConsultingTesters::from_list(
        "a@example.test,b@example.test,checker@example.test",
    );
    let access = Access {
        service: Some(Arc::new(JobReadService::for_test(base))),
        images: None,
        drive_listings: BTreeSet::new(),
        drive_config_error: None,
        snapshot_reader: None,
        snapshot_cache: Arc::new(tokio::sync::Mutex::new(None)),
        resolved_jobs: Arc::new(tokio::sync::Mutex::new(BTreeMap::new())),
        moc_drive: Ok(None),
        moc_path: None,
    };
    (state, access, paths)
}
async fn member(email: &str) -> Session {
    let session = Session::new(None, Arc::new(tower_sessions::MemoryStore::default()), None);
    session
        .insert(crate::auth::SESSION_USER_KEY, email)
        .await
        .unwrap();
    session
        .insert(
            crate::auth::SESSION_LOGIN_METHOD_KEY,
            crate::auth::LOGIN_METHOD_GOOGLE_OIDC,
        )
        .await
        .unwrap();
    session
}
fn fetch() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert("x-requested-with", "fetch".parse().unwrap());
    h
}
async fn body(response: Result<Response, ReadError>) -> Result<Value, (u16, &'static str)> {
    let response = response.map_err(|e| (e.0.as_u16(), e.1))?;
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    Ok(serde_json::from_slice(&bytes).unwrap())
}
const USER: &str = "a@example.test";
fn unseen() -> Query<posts::SeenQuery> {
    Query(posts::SeenQuery::default())
}
fn post_body(
    n: u32,
    kind: &str,
    private: Option<bool>,
    media_ref: &str,
    voids: &str,
    seen: &[&str],
) -> posts::PostBody {
    serde_json::from_value(json!({
        "id": post_id(n), "kind": kind, "private": private, "media_ref": media_ref,
        "voids": voids, "seen": seen,
    }))
    .unwrap()
}
fn post_id(n: u32) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_draft_is_made_edited_and_exported_from_one_hrh_listing() {
    let (state, access, paths) = setup(json!({
        "hs_name": "見本の求人", "id_hrhakkaa": "2002",
        "hrh_kyuujinhyou_honbun": "案件名：仕分けスタッフ\n仕事内容：荷物を仕分けます\n雇用形態：正社員\n給与形態：月給\n基本給与 最小：250000",
        "todoufuken": "千葉県", "shikuchouson": "見本市", "qinwude": "千葉県見本市",
    }))
    .await;
    let make = |replaces: Option<String>, headers: HeaderMap| {
        let (state, access) = (state.clone(), access.clone());
        async move {
            body(
                create(
                    State(state),
                    Extension(access),
                    member(USER).await,
                    Path(("1001".into(), "aidem".into())),
                    headers,
                    Json(CreateBody { replaces }),
                )
                .await,
            )
            .await
        }
    };
    assert_eq!(
        make(None, HeaderMap::new()).await,
        Err((403, "csrf_required"))
    );
    let made = make(None, fetch()).await.unwrap();
    assert_eq!(made["source_listing_id"], "1001");
    assert_eq!(made["source_hrh_id"], "2002");
    assert_eq!(made["created_by"], USER);
    // HubSpot は元の求人を読むだけ。
    assert_eq!(*paths.lock().unwrap(), ["/crm/v3/objects/0-420/batch/read"]);
    // もう一度作っても、手直しを黙って消さない。
    assert_eq!(make(None, fetch()).await, Err((409, "transfer_conflict")));

    let mut values: Row = made["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["key"].as_str().unwrap().into(),
                f["value"].as_str().unwrap().into(),
            )
        })
        .collect();
    values.insert("VAL02".into(), "倉庫の仕分け".into());
    let store = |values: Row, base: String| {
        let (state, access) = (state.clone(), access.clone());
        async move {
            body(
                save(
                    State(state),
                    Extension(access),
                    member("b@example.test").await,
                    Path(("1001".into(), "aidem".into())),
                    fetch(),
                    Json(SaveBody {
                        values,
                        account: None,
                        base,
                    }),
                )
                .await,
            )
            .await
        }
    };
    let first = made["updated_at"].as_str().unwrap().to_owned();
    let saved = store(values.clone(), first.clone()).await.unwrap();
    assert_eq!(
        (&saved["updated_by"], &saved["created_by"]),
        (&json!("b@example.test"), &json!(USER))
    );
    // 古い画面からの保存は断る。知らない項目も断る。
    assert_eq!(
        store(values.clone(), first).await,
        Err((409, "transfer_conflict"))
    );
    values.insert("知らない項目".into(), "x".into());
    assert_eq!(
        store(values, "x".into()).await,
        Err((400, "transfer_field_unknown"))
    );

    let listed = body(
        list(
            State(state.clone()),
            Extension(access.clone()),
            member(USER).await,
            Path("1001".into()),
        )
        .await,
    )
    .await
    .unwrap();
    assert_eq!(listed["drafts"].as_array().unwrap().len(), 1);
    // 事実の項目は AI に渡さない（鍵が無くても先に断る）。
    let fixed = shorten(
        State(state),
        Extension(access),
        member(USER).await,
        Path(("1001".into(), "aidem".into())),
        fetch(),
        Json(ShortenBody {
            key: "VAL25".into(),
            text: "あ".repeat(50),
            max_chars: 20,
        }),
    )
    .await;
    assert_eq!(body(fixed).await, Err((400, "transfer_field_fixed")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listing_without_an_hrh_number_is_not_a_source() {
    let (state, access, _) =
        setup(json!({"hs_name": "AirWork だけの求人", "id_airwork": "9"})).await;
    let result = create(
        State(state),
        Extension(access),
        member(USER).await,
        Path(("1001".into(), "airwork".into())),
        fetch(),
        Json(CreateBody { replaces: None }),
    )
    .await;
    assert_eq!(body(result).await, Err((422, "hrh_source_required")));
}

/// 同じ顧客の AirWork の求人が `logins` のアカウントを持つ、偽の HubSpot。
async fn airwork_setup(logins: &'static [&'static str]) -> (Arc<AppState>, Access) {
    airwork_setup_with(logins, Arc::new(std::sync::Mutex::new("250000".into()))).await
}
/// `pay` は元の求人の基本給。途中で変えて、元の求人が変わったことにする。
async fn airwork_setup_with(
    logins: &'static [&'static str],
    pay: Arc<std::sync::Mutex<String>>,
) -> (Arc<AppState>, Access) {
    let (state, mut access, _) = setup(json!({})).await;
    let app = Router::new().fallback(move |uri: axum::http::Uri, body: String| {
        let pay = pay.lock().unwrap().clone();
        async move {
        let ids: Vec<String> = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|b| b["inputs"].as_array().cloned())
            .unwrap_or_default()
            .iter()
            .map(|i| i["id"].as_str().unwrap().to_owned())
            .collect();
        let to = |id: &str| json!({"results": [{"toObjectId": id}]});
        Json(match uri.path() {
            "/crm/v4/objects/0-420/1001/associations/deals"
            | "/crm/v4/objects/companies/50/associations/deals" => to("70"),
            "/crm/v4/associations/deals/companies/batch/read" => {
                json!({"results": [{"from": {"id": "70"}, "to": [{"toObjectId": "50"}]}]})
            }
            "/crm/v4/associations/0-420/deals/batch/read" => {
                json!({"results": [{"from": {"id": "1001"}, "to": [{"toObjectId": "70"}]}]})
            }
            "/crm/v4/associations/deals/0-420/batch/read" => {
                let mut to = vec![json!({"toObjectId": "1001"})];
                to.extend((0..logins.len()).map(|n| json!({"toObjectId": (2001 + n).to_string()})));
                json!({"results": [{"from": {"id": "70"}, "to": to}]})
            }
            _ => json!({"results": ids.iter().map(|id| {
                let n = id.parse::<usize>().unwrap();
                json!({"id": id, "properties": if n >= 2001 {
                    json!({"id_airwork": id, "airwork_account_login_id": logins[n - 2001]})
                } else {
                    json!({
                        "hs_name": "見本の求人", "id_hrhakkaa": "2002",
                        "hrh_kyuujinhyou_honbun": format!("案件名：仕分け\n仕事内容：荷物を\"仕分け\"\n重い物は機械\n変更の範囲：変更なし\nメリット：制服貸与\n雇用形態：正社員\n給与形態：月給\n基本給与 最小：{pay}"),
                        "todoufuken": "千葉県", "shikuchouson": "見本市",
                        "kinmuchi_juusho": "千葉県見本市見本町1-2-3",
                    })
                }})
            }).collect::<Vec<_>>()}),
        })
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    access.service = Some(Arc::new(JobReadService::for_test(base)));
    (state, access)
}
const OCCUPATION: &str = "af63e";
type Client = (Arc<AppState>, Access);
fn at() -> Path<(String, String)> {
    Path(("1001".into(), "airwork".into()))
}
async fn make(c: &Client) -> Value {
    let (s, a) = (State(c.0.clone()), Extension(c.1.clone()));
    let create = create(
        s,
        a,
        member(USER).await,
        at(),
        fetch(),
        Json(CreateBody { replaces: None }),
    );
    body(create.await).await.unwrap()
}
/// 残っている要確認のすべてに、見た印を付けたもの。
fn seen_all(draft: &Value) -> BTreeMap<String, Vec<String>> {
    let texts = |v: &Value| serde_json::from_value::<Vec<String>>(v.clone()).unwrap();
    let mut seen: BTreeMap<String, Vec<String>> = draft["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| (f["key"].as_str().unwrap().to_owned(), texts(&f["checks"])))
        .filter(|(_, checks)| !checks.is_empty())
        .collect();
    seen.insert(core::SEEN_SOURCE.into(), texts(&draft["source_findings"]));
    seen
}
async fn confirm_at(c: &Client, draft: &Value) -> Result<Value, (u16, &'static str)> {
    confirm_seen(c, draft, seen_all(draft)).await
}
async fn confirm_seen(
    c: &Client,
    draft: &Value,
    seen: BTreeMap<String, Vec<String>>,
) -> Result<Value, (u16, &'static str)> {
    let (s, a) = (State(c.0.clone()), Extension(c.1.clone()));
    let base = draft["updated_at"].as_str().unwrap().to_owned();
    body(
        confirm(
            s,
            a,
            member("Checker@example.test").await,
            at(),
            fetch(),
            Json(ConfirmBody { base, seen }),
        )
        .await,
    )
    .await
}
async fn save_with(c: &Client, draft: &Value, client_code: &str, title: &str) -> Value {
    let (s, a) = (State(c.0.clone()), Extension(c.1.clone()));
    let mut values: Row = draft["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["key"].as_str().unwrap().into(),
                f["value"].as_str().unwrap().into(),
            )
        })
        .collect();
    // 元の求人に無く、人が決める項目（作り物の答え）。
    for (key, value) in [
        ("occupation_id_1", OCCUPATION),
        ("job_assignment_system", "01"),
        ("personal", "経験は問いません"),
        ("age_limit", "01"),
        ("gender_restrictions", "01"),
        ("fixed_overtime_type", "01"),
        ("commuting_allowance_type", "01"),
        ("others_allowance_type", "01"),
        ("working_style", "01"),
        ("working_hours_display_method", "02"),
        ("working_hours_hour", "8"),
        ("working_hours_input_type", "02"),
        ("working_time_supplement", "8:00〜17:00"),
        ("holiday", "土日祝"),
        ("smoking_section_type", "01"),
        ("social_insurance_health", "1"),
        ("social_insurance_wp", "1"),
        ("social_insurance_ei", "1"),
        ("social_insurance_wc", "1"),
        ("is_probationary_period", "01"),
        ("contact_email", "apply@example.test"),
        ("entry_form_type", "01"),
        ("working_location_id_jp", "見本センター"),
        ("working_location_postcode", "2600000"),
        ("working_location_building_name", "見本町1-2-3"),
    ] {
        values.insert(key.into(), value.into());
    }
    values.insert("title".into(), title.into());
    let mut account: Account = serde_json::from_value(draft["account"].clone()).unwrap();
    account.client_code = client_code.into();
    let base = draft["updated_at"].as_str().unwrap().into();
    body(
        save(
            s,
            a,
            member(USER).await,
            at(),
            fetch(),
            Json(SaveBody {
                values,
                account: Some(account),
                base,
            }),
        )
        .await,
    )
    .await
    .unwrap()
}
async fn handoff_file(c: &Client) -> Result<Value, (u16, &'static str)> {
    let (s, a) = (State(c.0.clone()), Extension(c.1.clone()));
    let path = Path(("1001".into(), "airwork".into(), "handoff".into()));
    body(file(s, a, member(USER).await, path, unseen()).await).await
}

/// Excel を出し、断られたときの理由を返す。
async fn xlsx_file(c: &Client) -> Option<(u16, &'static str)> {
    let (s, a) = (State(c.0.clone()), Extension(c.1.clone()));
    let path = Path(("1001".into(), "airwork".into(), "xlsx".into()));
    let result = file(s, a, member(USER).await, path, unseen()).await;
    result.err().map(|e| (e.0.as_u16(), e.1))
}

#[tokio::test(flavor = "multi_thread")]
async fn items_that_must_be_fixed_block_the_confirmation() {
    let c = airwork_setup(&["login-sample"]).await;
    let made = make(&c).await;
    let mut account = made.clone();
    // 使えない表現と、必ず書く項目の空欄。見た印を付けても進めない。
    account["account"]["client_code"] = "C-SAMPLE".into();
    let saved = save_with(&c, &account, "C-SAMPLE", "女性歓迎の仕分け").await;
    assert_eq!(
        confirm_at(&c, &saved).await,
        Err((422, "transfer_must_fix"))
    );
    let blank = save_with(&c, &saved, "C-SAMPLE", "").await;
    assert_eq!(
        confirm_at(&c, &blank).await,
        Err((422, "transfer_must_fix"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_changed_after_the_draft_blocks_the_confirmation_and_the_files() {
    let pay = Arc::new(std::sync::Mutex::new("250000".to_owned()));
    let c = airwork_setup_with(&["login-sample"], pay.clone()).await;
    let saved = save_with(&c, &make(&c).await, "C-SAMPLE", "倉庫の仕分け").await;
    let change = json!([{"label": "基本給与 最小", "before": "250000", "after": "240000"}]);
    let changed = |v: &Value| {
        assert_eq!(v["code"], "transfer_source_changed");
        assert_eq!(v["changes"], change);
    };
    *pay.lock().unwrap() = "240000".into();
    changed(&confirm_at(&c, &saved).await.unwrap());
    assert_eq!(handoff_file(&c).await, Err((409, "transfer_not_confirmed")));
    // 確認のあとに変わったときも、ファイルを出さない。
    *pay.lock().unwrap() = "250000".into();
    confirm_at(&c, &saved).await.unwrap();
    assert_eq!(
        handoff_file(&c).await.unwrap()["format"],
        "tensai-handoff/2"
    );
    *pay.lock().unwrap() = "240000".into();
    changed(&handoff_file(&c).await.unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_confirmed_unchanged_draft_is_handed_to_the_posting_tool() {
    let c = airwork_setup(&["login-sample", "login-sample"]).await;
    let made = make(&c).await;
    // ログイン ID は 1 つに決まるので入る。クライアントコードは空欄で要確認。
    assert_eq!(made["account"]["login_id"], "login-sample");
    assert_eq!(made["account"]["client_code"], "");
    assert_eq!(made["account_checks"].as_array().unwrap().len(), 1);
    assert_eq!(made["source_customer"], Value::Null);
    assert_eq!(
        confirm_at(&c, &made).await,
        Err((422, "transfer_account_missing"))
    );
    assert_eq!(handoff_file(&c).await, Err((409, "transfer_not_confirmed")));

    // 掲載前の検査（流れの見張り役）も、画面と同じ「直すまで止まる所」を読む。
    let found = stops_of(&c.0, &["1001".into()]).await.unwrap();
    assert_eq!((found.len(), found[0].listing_id.as_str()), (1, "1001"));
    assert!(!found[0].stops.is_empty());
    let saved = save_with(&c, &made, " C-SAMPLE ", "倉庫の仕分け").await;
    // 人が決める項目を埋めたので、直すまで進めないものは残っていない。
    let stops: Vec<&Value> = saved["fields"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["stops"] != json!([]))
        .map(|f| &f["stops"])
        .collect();
    assert!(stops.is_empty(), "{stops:?}");
    // 見た印の無い要確認が 1 つでもあれば、確認させない。
    let mut seen = seen_all(&saved);
    seen.remove(core::SEEN_SOURCE);
    assert_eq!(
        confirm_seen(&c, &saved, seen).await,
        Err((422, "transfer_unseen"))
    );
    assert_eq!(xlsx_file(&c).await, Some((409, "transfer_not_confirmed")));
    // 見ていた案が古ければ、確認させない。
    assert_eq!(confirm_at(&c, &made).await, Err((409, "transfer_conflict")));
    let confirmed = confirm_at(&c, &saved).await.unwrap();
    assert_eq!(xlsx_file(&c).await, None);
    assert_eq!(confirmed["confirmation"]["by"], "checker@example.test");
    let out = handoff_file(&c).await.unwrap();
    assert_eq!(out["format"], "tensai-handoff/2");
    let item = &out["items"][0];
    assert_eq!(
        item["account"],
        json!({"client_code": "C-SAMPLE", "login_id": "login-sample"})
    );
    assert_eq!(
        item["confirmed"]["content_hash"],
        confirmed["confirmation"]["content_hash"]
    );
    if let Ok(path) = std::env::var("TRANSFER_HANDOFF_OUT") {
        std::fs::write(path, out.to_string()).unwrap();
    }
    assert_eq!(
        item["draft"]["source_customer"],
        json!({"company_id": "50", "airwork": [{"login_id": "login-sample", "job_ids": ["2001", "2002"]}]})
    );
    // 7 日を過ぎた確認では渡さない。
    let mut old = load(&c.0, "1001", "airwork").await.unwrap();
    let (record, customer) = old.confirmation.as_mut().unwrap();
    record.at = "2026-01-01T00:00:00.000000Z".into();
    let customer = customer.clone();
    let (by, at) = (record.by.clone(), record.at.clone());
    let view: TransferDraft = draft(load(&c.0, "1001", "airwork").await.unwrap()).unwrap();
    old.confirmation.as_mut().unwrap().0.content_hash =
        core::content_hash(&view, &customer, &by, &at);
    let expired = super::confirmed(old).err().unwrap();
    assert_eq!(expired.1, "transfer_confirmation_expired");
    // 1 字でも直して保存したら、確認は無効。
    let changed = save_with(&c, &confirmed, "C-SAMPLE", "倉庫の仕分け係").await;
    assert_eq!(changed["confirmation"], Value::Null);
    assert_eq!(handoff_file(&c).await, Err((409, "transfer_not_confirmed")));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_of_another_customer_is_refused() {
    let c = airwork_setup(&["login-a", "login-b"]).await;
    let mut made = make(&c).await;
    made["account"]["login_id"] = "login-other".into();
    let saved = save_with(&c, &made, "C-SAMPLE", "倉庫の仕分け").await;
    assert_eq!(
        confirm_at(&c, &saved).await,
        Err((422, "transfer_account_mismatch"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_is_never_guessed() {
    for logins in [&[][..], &["login-a", "login-b"][..]] {
        let made = make(&airwork_setup(logins).await).await;
        assert_eq!(made["account"]["login_id"], "");
        assert_eq!(made["account_checks"].as_array().unwrap().len(), 2);
    }
}

/// テスターでない人は、どの API も 403 で、HubSpot も監査 DB も呼ばない。
#[tokio::test(flavor = "multi_thread")]
async fn only_testers_can_use_any_of_the_apis() {
    let (state, access, paths) = setup(json!({})).await;
    let s = || State(state.clone());
    let a = || Extension(access.clone());
    let other = || member("other@example.test");
    let text = |v: &str| v.to_owned();
    let base = || text("t");
    let results = [
        posts::add(
            s(),
            a(),
            other().await,
            at(),
            fetch(),
            Json(post_body(1, "posted", Some(true), "123", "", &[])),
        )
        .await,
        list(s(), a(), other().await, Path(text("1001"))).await,
        create(
            s(),
            a(),
            other().await,
            at(),
            fetch(),
            Json(CreateBody { replaces: None }),
        )
        .await,
        save(
            s(),
            a(),
            other().await,
            at(),
            fetch(),
            Json(SaveBody {
                values: Row::new(),
                account: None,
                base: base(),
            }),
        )
        .await,
        confirm(
            s(),
            a(),
            other().await,
            at(),
            fetch(),
            Json(ConfirmBody {
                base: base(),
                seen: BTreeMap::new(),
            }),
        )
        .await,
        file(
            s(),
            a(),
            other().await,
            Path((text("1001"), text("airwork"), text("handoff"))),
            unseen(),
        )
        .await,
        shorten(
            s(),
            a(),
            other().await,
            at(),
            fetch(),
            Json(ShortenBody {
                key: text("title"),
                text: text("長い文"),
                max_chars: 10,
            }),
        )
        .await,
    ];
    for result in results {
        assert_eq!(body(result).await, Err((403, "consulting_tester_only")));
    }
    assert!(paths.lock().unwrap().is_empty());
}

/// 確認の無かった媒体も、直す所のある案・元の求人が変わった案は、媒体に入れるファイルにしない。
#[tokio::test(flavor = "multi_thread")]
async fn every_medium_needs_a_confirmation_and_an_unchanged_source() {
    let pay = Arc::new(std::sync::Mutex::new("250000".to_owned()));
    let c = airwork_setup_with(&["login-sample"], pay.clone()).await;
    for (medium, _) in core::media() {
        if core::needs_account(medium) {
            continue;
        }
        *pay.lock().unwrap() = "250000".into();
        let path = || Path(("1001".to_owned(), medium.to_owned()));
        let (s, a) = (|| State(c.0.clone()), || Extension(c.1.clone()));
        let made = body(
            create(
                s(),
                a(),
                member(USER).await,
                path(),
                fetch(),
                Json(CreateBody { replaces: None }),
            )
            .await,
        )
        .await
        .unwrap();
        let formats: Vec<String> = made["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f[0].as_str().unwrap().to_owned())
            .filter(|f| f != "copy")
            .chain(["copy".to_owned()])
            .collect();
        let get = |format: String| {
            let c = c.clone();
            async move {
                let path = Path(("1001".to_owned(), medium.to_owned(), format));
                file(
                    State(c.0),
                    Extension(c.1),
                    member(USER).await,
                    path,
                    unseen(),
                )
                .await
            }
        };
        let confirm = |draft: Value| {
            let c = c.clone();
            async move {
                let base = draft["updated_at"].as_str().unwrap().to_owned();
                let seen = seen_all(&draft);
                body(
                    confirm(
                        State(c.0),
                        Extension(c.1),
                        member(USER).await,
                        Path(("1001".to_owned(), medium.to_owned())),
                        fetch(),
                        Json(ConfirmBody { base, seen }),
                    )
                    .await,
                )
                .await
            }
        };
        let refused = |r: Result<Response, ReadError>| r.err().map(|e| (e.0.as_u16(), e.1));
        for f in &formats {
            assert_eq!(
                refused(get(f.clone()).await),
                Some((409, "transfer_not_confirmed")),
                "{medium} {f}"
            );
        }
        assert_eq!(
            confirm(made.clone()).await,
            Err((422, "transfer_must_fix")),
            "{medium}"
        );

        // 途中の案は、名前と先頭に「未確認」と書いた、媒体に取り込めない表で見られる。
        let preview = get("preview".into()).await.unwrap();
        let name = preview.headers()[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .to_owned();
        assert!(
            name.contains("filename*=UTF-8''%E6%9C%AA%E7%A2%BA%E8%AA%8D_"),
            "{name}"
        );
        let bytes = axum::body::to_bytes(preview.into_body(), usize::MAX)
            .await
            .unwrap();
        use calamine::Reader;
        let mut book = calamine::Xlsx::new(std::io::Cursor::new(bytes.to_vec())).unwrap();
        let sheet = book.worksheet_range("Sheet1").unwrap();
        assert!(sheet.get((0, 0)).unwrap().to_string().starts_with("未確認"));

        // 必ず書く項目を埋める（作り物）。
        let fill = |title: &str| -> Row {
            made["fields"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| {
                    let key = f["key"].as_str().unwrap();
                    let value = f["value"].as_str().unwrap();
                    let value = match key {
                        "VAL02" | "title" | "求人情報タイトル" => title,
                        "雇用形態コード" => "正社員",
                        "職種コード" => "倉庫の仕分け",
                        "応募種別" => "応募フォーム",
                        "勤務地コード" => "千葉県見本市",
                        "求人タイトル" => "【倉庫の仕分け】見本の見出し",
                        "IMG01_HTTPS_URL" => "https://example.com/sample.jpg",
                        "IMG01_COMMENT" => "倉庫の様子",
                        "VAL20" => "応募フォームから応募してください。",
                        "VAL12" => "千葉県見本市見本町1-2-3",
                        "VAL19" => "見本の担当",
                        "掲載開始日" => "2026/01/15",
                        "掲載終了日" => "2026/02/14",
                        "掲載社名" | "company" | "勤務先名" => "見本の会社",
                        "VAL10" | "place" => "千葉県見本市見本町1-2-3",
                        "番地・建物" => "1-2-3",
                        "VAL25" | "勤務時間" => "8:00〜17:00（休憩60分）残業なし",
                        "VAL33" | "休日・休暇" => "土日の休日",
                        "VAL06" | "加入保険" => "健康保険・厚生年金・雇用保険・労災保険",
                        "VAL53" => "試用期間なし\n受動喫煙対策：敷地内禁煙",
                        "試用期間" => "なし",
                        "公開" => "いいえ",
                        "受動喫煙防止措置事項" => "敷地内禁煙",
                        "conditions" => "【勤務時間】\n8:00〜17:00（休憩60分）残業なし\n【休日】土日\n【待遇】社会保険完備\n試用期間なし\n敷地内禁煙",
                        _ => value,
                    };
                    (key.to_owned(), value.to_owned())
                })
                .collect()
        };
        let store = |values: Row, base: Value| {
            let c = c.clone();
            async move {
                let base = base.as_str().unwrap().to_owned();
                body(
                    save(
                        State(c.0),
                        Extension(c.1),
                        member(USER).await,
                        Path(("1001".to_owned(), medium.to_owned())),
                        fetch(),
                        Json(SaveBody {
                            values,
                            account: None,
                            base,
                        }),
                    )
                    .await,
                )
                .await
                .unwrap()
            }
        };
        let banned = store(fill("女性歓迎の仕分け"), made["updated_at"].clone()).await;
        assert_eq!(
            confirm(banned.clone()).await,
            Err((422, "transfer_must_fix")),
            "{medium}"
        );
        let good = store(fill("倉庫の仕分け"), banned["updated_at"].clone()).await;
        let stops: Vec<&Value> = good["fields"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["stops"] != json!([]))
            .collect();
        assert!(stops.is_empty(), "{medium} {stops:?}");
        *pay.lock().unwrap() = "200000".into();
        assert_eq!(
            confirm(good.clone()).await.unwrap()["code"],
            "transfer_source_changed"
        );
        *pay.lock().unwrap() = "250000".into();
        let done = confirm(good).await.unwrap();
        assert_eq!(done["confirmation"]["by"], USER);
        for f in &formats {
            let sent = get(f.clone()).await.unwrap();
            if f == "copy" {
                let sent = body(Ok(sent)).await.unwrap();
                assert!(sent["values"].to_string().contains("倉庫の仕分け"));
                // 画面に 1 件ずつ入れる媒体だけ、入力用の一覧が付く。
                assert_eq!(
                    sent["entries"].to_string().contains("倉庫の仕分け"),
                    ["aidem", "jmty"].contains(&medium),
                    "{medium}"
                );
            } else {
                let name = sent.headers()[header::CONTENT_DISPOSITION]
                    .to_str()
                    .unwrap();
                let want = format!("attachment; filename=\"{medium}_from_1001.");
                assert!(name.starts_with(&want), "{name}");
            }
        }
        // 出すときにも元の求人を読み直す。
        *pay.lock().unwrap() = "200000".into();
        for f in &formats {
            assert_eq!(
                body(get(f.clone()).await).await.unwrap()["code"],
                "transfer_source_changed",
                "{medium} {f}"
            );
        }
        // 転載作業へ渡すのは、アカウントを決める媒体だけ。
        *pay.lock().unwrap() = "250000".into();
        assert_eq!(
            refused(get(HANDOFF.into()).await),
            Some((404, "transfer_file_unavailable"))
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_person_decided_comes_back_when_a_draft_is_made_again() {
    let c = airwork_setup(&["login-sample"]).await;
    let saved = save_with(&c, &make(&c).await, "C-SAMPLE", "倉庫の仕分け").await;
    let confirmed = confirm_at(&c, &saved).await.unwrap();
    let (s, a) = (State(c.0.clone()), Extension(c.1.clone()));
    let again = CreateBody {
        replaces: Some(confirmed["updated_at"].as_str().unwrap().to_owned()),
    };
    let again = create(s, a, member(USER).await, at(), fetch(), Json(again)).await;
    let again = body(again).await.unwrap();
    // クライアントコードと、選んだ値は、誰が・いつ確認したかと一緒に入る。
    assert_eq!(again["account"]["client_code"], "C-SAMPLE");
    let note = again["account"]["login_note"].as_str().unwrap();
    assert!(note.contains("checker@example.testさんが"), "{note}");
    let field = |key: &str| {
        let fields = again["fields"].as_array().unwrap();
        fields.iter().find(|f| f["key"] == key).unwrap().clone()
    };
    for (key, value) in [
        ("commuting_allowance_type", "01"),
        ("contact_email", "apply@example.test"),
        ("smoking_section_type", "01"),
    ] {
        let field = field(key);
        assert_eq!(field["value"], value, "{key}");
        assert_eq!(field["basis"]["weak"], false, "{key}");
        let origin = field["basis"]["origin"].as_str().unwrap();
        assert!(origin.contains("確認"), "{key} {origin}");
    }
    // 直した文章は引き継がない。確認もやり直す。
    assert_eq!(field("title")["value"], "仕分け");
    assert_eq!(again["confirmation"], Value::Null);
    // 出どころが何であっても、候補には必ず要確認が付く。
    for field in again["fields"].as_array().unwrap() {
        if !field["basis"].is_null() {
            assert_ne!(field["checks"], json!([]), "{}", field["key"]);
        }
    }
}

/// 前の案の値は、同じアカウントの、いまの決まりで作った案からだけ引き継ぐ。
/// 「確認済み」とみなすのは、画面に確認済みと出る案だけ。
#[tokio::test(flavor = "multi_thread")]
async fn only_drafts_shown_as_confirmed_for_the_same_account_are_trusted() {
    let c = airwork_setup(&["login-sample"]).await;
    let saved = save_with(&c, &make(&c).await, "C-SAMPLE", "倉庫の仕分け").await;
    confirm_at(&c, &saved).await.unwrap();
    let good = || load(&c.0, "1001", "airwork");
    let seen = |saved: &Saved| decided(saved).2;
    let good = good().await.unwrap();
    assert_eq!(seen(&good), Seen::Confirmed);
    // 確認のあとで中身や要確認の文が変わった案（要約値が合わない）は、確認前とみなす。
    let mut changed = good.clone();
    changed.values.insert("title".into(), "別の仕事".into());
    assert_eq!(seen(&changed), Seen::Draft);
    assert_eq!(decided(&changed).0, USER);
    // 中身は同じで期限だけが切れた確認。
    let mut old = good.clone();
    let (mut record, customer) = old.confirmation.take().unwrap();
    record.at = "2026-01-01T00:00:00.000000Z".into();
    let view = draft(old.clone()).unwrap();
    record.content_hash = core::content_hash(&view, &customer, &record.by, &record.at);
    old.confirmation = Some((record, customer));
    assert_eq!(seen(&old), Seen::Expired);
    // アカウントが違う・決まらないとき、職業紹介の決まりで作った案は使わない。
    let account = |login: &str| Account {
        login_id: login.into(),
        ..Account::default()
    };
    assert!(usable(&good, &account("login-sample")));
    assert!(!usable(&good, &account("login-other")) && !usable(&good, &account("")));
    let mut referral = good.clone();
    referral.source.airwork_direct = false;
    assert!(!usable(&referral, &account("login-sample")));
}

/// 職業紹介として載せる決まりで作った案を作り直しても、そのとき入れた連絡先などは入らない。
#[tokio::test(flavor = "multi_thread")]
async fn values_of_a_referral_draft_never_enter_the_remade_draft() {
    let c = airwork_setup(&["login-sample"]).await;
    let saved = save_with(&c, &make(&c).await, "C-SAMPLE", "倉庫の仕分け").await;
    let confirmed = confirm_at(&c, &saved).await.unwrap();
    let remake = |base: Value| {
        let (s, a) = (State(c.0.clone()), Extension(c.1.clone()));
        let replaces = Some(base.as_str().unwrap().to_owned());
        async move {
            let made = create(
                s,
                a,
                member(USER).await,
                at(),
                fetch(),
                Json(CreateBody { replaces }),
            );
            body(made.await).await.unwrap()
        }
    };
    // 印の無い、古い決まりの案にする。
    let mut source =
        serde_json::to_value(load(&c.0, "1001", "airwork").await.unwrap().source).unwrap();
    source.as_object_mut().unwrap().remove("airwork_direct");
    run(
        &c.0,
        format!(
            "UPDATE job_copy_transfer_drafts SET source=?1 WHERE medium=?2 RETURNING {COLUMNS}"
        ),
        vec![source.to_string(), "airwork".into()],
    )
    .await
    .unwrap();
    let again = remake(confirmed["updated_at"].clone()).await;
    assert_eq!(again["account"]["client_code"], "");
    for field in again["fields"].as_array().unwrap() {
        let origin = field["basis"]["origin"].as_str().unwrap_or("");
        assert!(!origin.contains("前の案"), "{}", field["key"]);
        if field["key"] == "contact_email" {
            assert_eq!(field["value"], "");
        }
    }
    assert!(!again.to_string().contains("apply@example.test"));
}

/// 入れた記録は足すだけ。同時に書いても、案を直しても作り直しても残り、確認済みの案はそのまま使える。
#[tokio::test(flavor = "multi_thread")]
async fn posting_records_are_only_added_and_warn_before_a_second_entry() {
    const OTHER: &str = "b@example.test";
    let c = airwork_setup(&["login-sample"]).await;
    let add = |who: &'static str, body_: posts::PostBody| {
        let c = c.clone();
        async move {
            body(
                posts::add(
                    State(c.0),
                    Extension(c.1),
                    member(who).await,
                    at(),
                    fetch(),
                    Json(body_),
                )
                .await,
            )
            .await
        }
    };
    let get = |who: &'static str, seen: String| {
        let c = c.clone();
        async move {
            let path = Path(("1001".into(), "airwork".into(), "handoff".into()));
            let query = Query(posts::SeenQuery { seen });
            let sent = file(State(c.0), Extension(c.1), member(who).await, path, query).await;
            body(sent).await.unwrap()
        }
    };
    let start = |n, seen: &[&str]| post_body(n, "started", None, "", "", seen);
    let saved = save_with(&c, &make(&c).await, "C-SAMPLE", "倉庫の仕分け").await;
    // 確認していない案は、入れ始められない。
    assert_eq!(
        add(USER, start(1, &[])).await,
        Err((409, "transfer_not_confirmed"))
    );
    let confirmed = confirm_at(&c, &saved).await.unwrap();

    // 2 人が同時に入れ始めると、通るのは 1 人だけ。断られた人には、先の人の記録が返る。
    let (x, y) = tokio::join!(add(USER, start(1, &[])), add(OTHER, start(2, &[])));
    let (x, y) = (x.unwrap(), y.unwrap());
    let (won, lost) = if x.is_array() { (&x, &y) } else { (&y, &x) };
    assert_eq!(won.as_array().unwrap().len(), 1);
    assert_eq!(lost["code"], "transfer_already_posted");
    assert_eq!(lost["posts"], *won);
    let first = won[0]["id"].as_str().unwrap().to_owned();
    let (me, them) = if won[0]["by"] == USER {
        (USER, OTHER)
    } else {
        (OTHER, USER)
    };
    // 応答が届かずに押し直しても、同じ記録は増えない。
    let n = if me == USER { 1 } else { 2 };
    assert_eq!(add(me, start(n, &[])).await.unwrap(), *won);
    // 入れ始めた本人はファイルを出せる。ほかの人は、記録を見たと印を付けるまで出せない。
    assert_eq!(get(me, String::new()).await["format"], "tensai-handoff/2");
    assert_eq!(
        get(them, String::new()).await["code"],
        "transfer_already_posted"
    );
    assert_eq!(get(them, first.clone()).await["format"], "tensai-handoff/2");

    // 「入れた」は、同時に書いても両方残る。
    let posted =
        |n, private, media_ref: &str| post_body(n, "posted", Some(private), media_ref, "", &[]);
    let (x, y) = tokio::join!(
        add(USER, posted(11, true, "JOB-123")),
        add(OTHER, posted(12, false, "https://example.test/jobs/9"))
    );
    assert!(x.unwrap().is_array() && y.unwrap().is_array());
    // 本人でも、入れた記録があれば知らせる。
    assert_eq!(
        get(me, String::new()).await["code"],
        "transfer_already_posted"
    );
    let all = format!("{first},{},{}", post_id(11), post_id(12));
    let sent = get(me, all).await;
    // 確認の要約値も、転載作業へ渡す形も変わらない。
    assert_eq!(
        sent["items"][0]["confirmed"]["content_hash"],
        confirmed["confirmation"]["content_hash"]
    );
    assert!(!sent.to_string().contains("JOB-123"));

    // 取り消しも足すだけで、もとの記録は残る。無い記録は取り消せない。
    let void = |n, target: &str| post_body(n, "voided", None, "", target, &[]);
    assert_eq!(
        add(USER, void(21, &post_id(99))).await,
        Err((404, "transfer_post_missing"))
    );
    let after = add(USER, void(22, &post_id(12))).await.unwrap();
    let row = |v: &Value, n| {
        v.as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == post_id(n))
            .unwrap()
            .clone()
    };
    assert_eq!(row(&after, 12)["voided"]["by"], USER);
    assert_eq!(row(&after, 12)["media_ref"], "https://example.test/jobs/9");
    assert_eq!(row(&after, 12)["private"], false);
    let kept = row(&after, 11);
    assert_eq!(
        (&kept["by"], &kept["private"], &kept["posted"]),
        (&json!(USER), &json!(true), &json!(true))
    );

    // 案を直して保存しても、作り直しても、記録は残る。
    let edited = save_with(&c, &confirmed, "C-SAMPLE", "倉庫の仕分け係").await;
    let replaces = Some(edited["updated_at"].as_str().unwrap().to_owned());
    let (s, a) = (State(c.0.clone()), Extension(c.1.clone()));
    let again = create(
        s,
        a,
        member(USER).await,
        at(),
        fetch(),
        Json(CreateBody { replaces }),
    );
    body(again.await).await.unwrap();
    let (s, a) = (State(c.0.clone()), Extension(c.1.clone()));
    let listed = body(list(s, a, member(USER).await, Path("1001".into())).await)
        .await
        .unwrap();
    assert_eq!(listed["posts"], after);

    // 番号の欄に、連絡先や名前は入れられない。
    for bad in [
        "taro@example.test",
        "090-0000-0000",
        "見本 太郎",
        "yamada",
        "http://example.test/1",
        "https://example.test/?m=a%40example.test",
    ] {
        assert_eq!(
            add(USER, posted(31, true, bad)).await,
            Err((400, "transfer_post_invalid")),
            "{bad}"
        );
    }
    // 番号が画面に出ない媒体では空でよい。非公開で入ったかは必ず選ぶ。
    assert!(add(USER, posted(32, true, "")).await.is_ok());
    assert_eq!(
        add(USER, post_body(33, "posted", None, "1", "", &[])).await,
        Err((400, "transfer_post_invalid"))
    );
}

/// 知らせるのは、同じ媒体の、取り消していない記録だけ。自分が入れた記録でも知らせる。
#[tokio::test(flavor = "multi_thread")]
async fn posting_notices_follow_the_medium_and_the_cancellation() {
    const OTHER: &str = "b@example.test";
    let c = airwork_setup(&["login-sample"]).await;
    let add =
        |who: &'static str, to: (&'static str, &'static str), h: HeaderMap, b: posts::PostBody| {
            let c = c.clone();
            async move {
                let path = Path((to.0.to_owned(), to.1.to_owned()));
                let (s, a) = (State(c.0), Extension(c.1));
                body(posts::add(s, a, member(who).await, path, h, Json(b)).await).await
            }
        };
    let get = || {
        let c = c.clone();
        async move {
            let path = Path(("1001".into(), "airwork".into(), "handoff".into()));
            let (s, a) = (State(c.0), Extension(c.1));
            body(file(s, a, member(USER).await, path, unseen()).await)
                .await
                .unwrap()
        }
    };
    let count = || {
        let c = c.clone();
        async move {
            let sql = "SELECT id FROM job_copy_transfer_posts".to_owned();
            rows(&c.0, sql, vec![])
                .await
                .map_err(|e| e.1)
                .unwrap()
                .len()
        }
    };
    let (airwork, jmty, elsewhere) = (("1001", "airwork"), ("1001", "jmty"), ("1002", "airwork"));
    let posted = |n| post_body(n, "posted", Some(true), "JOB-1", "", &[]);
    let void = |n, target: &str| post_body(n, "voided", None, "", target, &[]);
    let saved = save_with(&c, &make(&c).await, "C-SAMPLE", "倉庫の仕分け").await;
    confirm_at(&c, &saved).await.unwrap();

    // 決まった見出しの無い要求は、何も書かずに断る。
    assert_eq!(
        add(USER, airwork, HeaderMap::new(), posted(1)).await,
        Err((403, "csrf_required"))
    );
    assert_eq!(count().await, 0);
    // 別の媒体・別の求人の記録では知らせない。
    add(OTHER, jmty, fetch(), posted(2)).await.unwrap();
    add(OTHER, elsewhere, fetch(), posted(3)).await.unwrap();
    assert_eq!(get().await["format"], "tensai-handoff/2");
    // 自分が入れた記録だけでも知らせる。
    add(USER, airwork, fetch(), posted(4)).await.unwrap();
    assert_eq!(get().await["code"], "transfer_already_posted");
    // 別の媒体・別の求人からは取り消せず、行も増えない。
    for (n, from) in [(5, jmty), (6, elsewhere)] {
        assert_eq!(
            add(OTHER, from, fetch(), void(n, &post_id(4))).await,
            Err((404, "transfer_post_missing"))
        );
    }
    assert_eq!(count().await, 3);
    assert_eq!(get().await["code"], "transfer_already_posted");
    // 取り消した記録では知らせず、ほかの人も入れ始められる。
    add(OTHER, airwork, fetch(), void(7, &post_id(4)))
        .await
        .unwrap();
    assert_eq!(get().await["format"], "tensai-handoff/2");
    let started = add(
        OTHER,
        airwork,
        fetch(),
        post_body(8, "started", None, "", "", &[]),
    )
    .await;
    assert!(started.unwrap().is_array());
}

#[test]
fn media_references_refuse_common_phone_shapes() {
    for bad in [
        "090-0000-0000",
        "09000000000",
        "0300000000",
        "81-90-0000-0000",
        "819000000000",
        "81300000000",
        "90-0000-0000",
        "9000000000",
        "3-0000-0000",
        "tel0900000",
        "tel-300000000",
        "TEL_12345",
        "tel0123456789",
        "phone0123456789",
        "denwa0123456789",
        "AB090-0000-0000",
        "AB-0123456789",
        "見本 太郎1",
        "番号AB0123456789",
        "０９００００００００",
        "JOB-090-0000-0000",
        "https://example.test/jobs?tel=300000000",
        "https://example.test/090-0000-0000",
        "https://example.test/?p=%2B819000000000",
        "https://example.test/?m=a@example.test",
    ] {
        assert!(!posts::valid_ref(bad), "{bad}");
    }
    for good in [
        "JOB-123",
        "1234567",
        "1234567890",
        "2026-1224-0001",
        "hotel12",
        // アイデムの形（英字 2 文字 + 数字 10 桁）。数字だけを見ると電話番号と同じ並びになる。
        "AB0123456789",
        "ab9000000000",
        "XY8100000000",
        // AirWork・リクロジの形（数字だけ）と、英字と数字の混じった番号。
        "12345678",
        "a1b2c3",
        "https://example.test/x/article-a1b2c",
        "https://example.test/jobs/1234567890",
        "https://example.test/hotel/12",
    ] {
        assert!(posts::valid_ref(good), "{good}");
    }
}

#[tokio::test]
async fn after_the_prepublish_check_every_medium_gets_a_draft_and_a_persons_draft_is_kept() {
    let (state, access, _) = setup(json!({
        "hs_name": "見本の求人", "id_hrhakkaa": "2002",
        "hrh_kyuujinhyou_honbun": "案件名：仕分けスタッフ\n仕事内容：荷物を仕分けます\n雇用形態：正社員\n給与形態：月給\n基本給与 最小：250000",
        "todoufuken": "千葉県", "shikuchouson": "見本市", "qinwude": "千葉県見本市",
    }))
    .await;
    let service = access.service.clone().unwrap();
    // 人が先にアイデムの案を作っていた
    let mine = body(
        create(
            State(state.clone()),
            Extension(access.clone()),
            member(USER).await,
            Path(("1001".into(), "aidem".into())),
            fetch(),
            Json(CreateBody { replaces: None }),
        )
        .await,
    )
    .await
    .unwrap();
    let got = prepare_all(&state, &service, "1001", "Checker@Example.test").await;
    let made = got.iter().filter(|(_, r)| *r == Ok(true)).count();
    let kept: Vec<&str> = got
        .iter()
        .filter(|(_, r)| *r == Ok(false))
        .map(|(m, _)| *m)
        .collect();
    // 人が作った案は消さず、残りの媒体の案を用意する (確認はまだ)
    assert_eq!(kept, ["aidem"]);
    assert_eq!(made, core::media().len() - 1, "{got:?}");
    let list = run(
        &state,
        format!("SELECT {COLUMNS} FROM job_copy_transfer_drafts WHERE source_listing_id=?1"),
        vec!["1001".into()],
    )
    .await
    .unwrap();
    assert_eq!(list.len(), core::media().len());
    for s in &list {
        let d = draft(s.clone()).unwrap();
        let v = serde_json::to_value(&d).unwrap();
        assert!(v["confirmation"].is_null(), "{v}");
        if s.medium == "aidem" {
            assert_eq!(v["updated_at"], mine["updated_at"]);
        } else {
            assert_eq!(v["created_by"], "checker@example.test");
            // 自動で用意しただけの案と分かる印 (人が保存・確認するまで、確認の数に入れない)
            assert_eq!(v["updated_by"], AUTO_BY);
        }
    }
    // もう一度呼んでも作り直さない
    let again = prepare_all(&state, &service, "1001", "checker@example.test").await;
    assert!(again.iter().all(|(_, r)| *r == Ok(false)), "{again:?}");
    // HRハッカーの求人でなければ作らない (理由を返す)
    let bad = prepare_all(&state, &service, "x1", "checker@example.test").await;
    assert!(bad.is_empty());
}

/// D321: 同じ求人がもう公開中・読めなかった媒体は作らない。見られない媒体 (アイデム・ジモティー) は止めない
#[test]
fn a_medium_with_the_same_live_job_gets_no_draft() {
    let on = |same| {
        Ok(vec![live::TransferLive {
            medium: "airwork".into(),
            same,
            jobs: vec![],
            more: 0,
        }])
    };
    let code = |medium: &str, live: &Live| stop_if_live(medium, live).err().map(|e| e.1);
    assert_eq!(code("airwork", &on(true)), Some("transfer_already_live"));
    assert_eq!(code("rikurozi", &on(true)), None);
    assert_eq!(code("airwork", &on(false)), None);
    assert_eq!(code("rikurozi", &Err(())), Some("transfer_live_unread"));
    assert_eq!(code("aidem", &Err(())), None);
}

#[tokio::test]
async fn a_checked_draft_not_yet_in_the_body_stops_the_preparation() {
    // 掲載前の確認が見た原稿 (保存してある求人の案) が、まだ本文に入っていない
    let draft = crate::job_gen::drafts::DraftSnapshot::from_request(
        &crate::job_gen::drafts::tests::request(),
        chrono::Utc::now(),
    )
    .unwrap();
    let facts = serde_json::to_string(&draft).unwrap();
    let (state, access, _) = setup(json!({
        "hs_name": "見本の求人", "id_hrhakkaa": "2002",
        "hrh_kyuujinhyou_honbun": "案件名：直す前の名前\n仕事内容：直す前の仕事\n雇用形態：正社員\n給与形態：月給\n基本給与 最小：250000",
        "jobgen_draft_facts": facts,
        "todoufuken": "千葉県", "shikuchouson": "見本市", "qinwude": "千葉県見本市",
    }))
    .await;
    let service = access.service.clone().unwrap();
    let got = prepare_all(&state, &service, "1001", "checker@example.test").await;
    assert_eq!(got.len(), core::media().len());
    assert!(
        got.iter().all(|(_, r)| *r == Err(DRAFT_NOT_IN_BODY)),
        "{got:?}"
    );
    let list = run(
        &state,
        format!("SELECT {COLUMNS} FROM job_copy_transfer_drafts WHERE source_listing_id=?1"),
        vec!["1001".into()],
    )
    .await
    .unwrap();
    // 古い本文から作らない
    assert!(list.is_empty());
}
