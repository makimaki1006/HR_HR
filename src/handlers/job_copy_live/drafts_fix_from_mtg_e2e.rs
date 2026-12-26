//! `/api/fix-from-mtg/draft/preview`・`/api/fix-from-mtg/draft` を、偽のシート（MTG の一覧）・偽の HubSpot・
//! 偽の監査 DB で通しで動かす。人・取引・求人・MTG はすべて作り物。
use super::*;
use axum::{body::Body, extract::State as S, http::Request, routing::get};
use std::sync::Mutex;
use tower::ServiceExt;
use tower_sessions::{MemoryStore, SessionManagerLayer};

const DEAL: &str = "90001";
const LISTING: &str = "30";
const MEETING: &str = "uuid-e2e-1";
const OWNER: &str = "owner@example.test";
const BOSS: &str = "boss@example.test";
const OTHER: &str = "other@example.test";
const OUTSIDER: &str = "none@example.test";
const BODY: &str = "求人id：job-1\n店舗id：shop-1\n職種id：role-1\n案件名：架空配送\n仕事内容：残業月20時間。\n繁忙期は残業月20時間を超えます。\n給与形態：月給\n給与補足：\n勤務時間：9時〜18時";

#[derive(Default)]
struct Remote {
    p: BTreeMap<String, Option<String>>,
    hist: Vec<(String, String)>,
    patches: usize,
    fail: u16,
}
type Shared = Arc<Mutex<Remote>>;

async fn read(S(r): S<Shared>) -> Json<Value> {
    let r = r.lock().unwrap();
    let hist: Vec<Value> = r
        .hist
        .iter()
        .map(|(t, v)| json!({"timestamp": t, "value": v}))
        .collect();
    Json(json!({"id": LISTING, "properties": r.p, "propertiesWithHistory": {drafts::FACTS: hist}}))
}
async fn write(S(r): S<Shared>, Json(b): Json<Value>) -> Response {
    let mut r = r.lock().unwrap();
    r.patches += 1;
    if r.fail > 0 {
        return (
            StatusCode::from_u16(r.fail).unwrap(),
            Json(json!({"status": "error"})),
        )
            .into_response();
    }
    for (k, v) in b["properties"].as_object().unwrap() {
        r.p.insert(k.clone(), v.as_str().map(str::to_owned));
    }
    let facts = r.p[drafts::FACTS].clone().unwrap_or_default();
    let n = r.hist.len();
    r.hist.push((format!("2026-12-20T00:00:{n:02}Z"), facts));
    Json(json!({"id": LISTING, "properties": r.p})).into_response()
}
async fn deals_of(Json(b): Json<Value>) -> Json<Value> {
    let results: Vec<Value> = b["inputs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| json!({"from": {"id": i["id"]}, "to": [{"toObjectId": DEAL.parse::<u64>().unwrap(), "associationTypes": []}]}))
        .collect();
    Json(json!({"results": results}))
}

struct Env {
    state: Arc<AppState>,
    access: Access,
    writes: Writes,
    remote: Shared,
    conn: crate::audit::fake_turso::SharedConn,
}

async fn env() -> Env {
    super::super::fix_from_mtg::TEST_MTG_ROWS.lock().unwrap().insert(
        DEAL.into(),
        vec![json!({"uuid": MEETING, "date": "2026-12-01", "at": "2026-12-01 10:00", "subject": "架空の定例",
            "host": "見本", "minutes": "30", "mtg_type": "定例", "link_certainty": "高"})],
    );
    let remote: Shared = Arc::new(Mutex::new(Remote {
        p: BTreeMap::from([
            ("id_hrhakkaa".into(), Some("job-1".into())),
            ("id_shop_hrhakkaa".into(), Some("shop-1".into())),
            ("hs_name".into(), Some("架空の配送スタッフ".into())),
            ("hrh_kyuujinhyou_honbun".into(), Some(BODY.into())),
        ]),
        ..Default::default()
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route(
            &format!("/crm/v3/objects/0-420/{LISTING}"),
            get(read).patch(write),
        )
        .route(
            "/crm/v4/associations/0-420/deals/batch/read",
            post(deals_of),
        )
        .with_state(remote.clone());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (audit, conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    conn.lock()
        .unwrap()
        .execute(
            "INSERT INTO accounts(id,email,first_seen_at) VALUES('acc-1',?1,'2026-12-01T00:00:00Z')",
            [OWNER],
        )
        .unwrap();
    let mut state = super::super::integration_tests::moc_state();
    {
        let s = Arc::get_mut(&mut state).unwrap();
        s.audit = Some(audit);
        s.config.admin_emails = vec![BOSS.into()];
        s.config.consulting_testers = crate::auth::consulting_testers::ConsultingTesters::from_list(
            &format!("{OWNER},{BOSS},{OTHER}"),
        );
    }
    let service = Arc::new(JobReadService::for_test(base));
    super::super::owner_todo::set_snapshot_for_test(
        &service,
        &[("11", "見本 花子", OWNER), ("12", "見本 次郎", OTHER)],
        &[(DEAL, "11")],
    )
    .await;
    let access = Access {
        service: Some(service),
        images: None,
        drive_listings: BTreeSet::new(),
        drive_config_error: None,
        snapshot_reader: None,
        snapshot_cache: Arc::new(tokio::sync::Mutex::new(None)),
        resolved_jobs: Arc::new(tokio::sync::Mutex::new(BTreeMap::new())),
        moc_drive: Ok(None),
        moc_path: None,
    };
    let writes = Writes {
        enabled: true,
        allowlist: BTreeSet::new(),
        limiter: Arc::new(WriteRateLimiter::new(200)),
    };
    Env {
        state,
        access,
        writes,
        remote,
        conn,
    }
}

fn change(field: &str, before: &str, from: &str, to: &str) -> Value {
    json!([{"field": field, "before": before, "replace_from": from, "replace_to": to}])
}
fn op() -> String {
    uuid::Uuid::new_v4().to_string()
}

impl Env {
    async fn call(&self, who: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
        let who = who.to_string();
        let app = Router::new()
            .merge(super::super::fix_from_mtg::router_with(self.writes.clone()))
            .merge(router_with(None, self.access.clone(), self.writes.clone()))
            .layer(Extension(self.access.clone()))
            .layer(axum::middleware::from_fn(
                move |s: Session, rq: axum::extract::Request, n: axum::middleware::Next| {
                    let who = who.clone();
                    async move {
                        s.insert(crate::auth::SESSION_USER_KEY, &who).await.unwrap();
                        s.insert(
                            crate::auth::SESSION_LOGIN_METHOD_KEY,
                            crate::auth::LOGIN_METHOD_GOOGLE_OIDC,
                        )
                        .await
                        .unwrap();
                        s.insert(crate::SESSION_ACCOUNT_ID_KEY, "acc-1")
                            .await
                            .unwrap();
                        n.run(rq).await
                    }
                },
            ))
            .layer(SessionManagerLayer::new(MemoryStore::default()))
            .with_state(self.state.clone());
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .header("x-requested-with", "fetch")
            .body(Body::from(if method == "GET" {
                String::new()
            } else {
                body.to_string()
            }))
            .unwrap();
        let res = app.oneshot(req).await.unwrap();
        let status = res.status().as_u16();
        let bytes = axum::body::to_bytes(res.into_body(), 9_000_000)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }
    fn body(&self, changes: &Value) -> Value {
        json!({"deal_id": DEAL, "listing_id": LISTING, "meeting_uuid": MEETING, "changes": changes})
    }
    async fn preview(&self, who: &str, changes: &Value) -> (u16, Value) {
        self.call(
            who,
            "POST",
            "/api/fix-from-mtg/draft/preview",
            self.body(changes),
        )
        .await
    }
    /// 確かめた内容（`p`）のとおりに保存する本文。
    fn save_body(&self, changes: &Value, p: &Value, base: &str, op: &str) -> Value {
        let option = if base == "draft" {
            &p["current"]["on_draft"]
        } else {
            &p["published"]
        };
        let mut b = self.body(changes);
        b["base"] = json!(base);
        b["draft_id"] = p["current"]["draft_id"].clone();
        b["base_revision"] = p["draft_revision"].clone();
        b["preview_hash"] = option["preview_hash"].clone();
        b["operation_id"] = json!(op);
        b["quotes"] = json!([{"field": "勤務時間", "n": 3, "at": "00:01", "text": "架空の発言"}]);
        b
    }
    async fn save(&self, who: &str, body: Value) -> (u16, Value) {
        self.call(who, "POST", "/api/fix-from-mtg/draft", body)
            .await
    }
    fn saved(&self) -> DraftSnapshot {
        serde_json::from_str(
            self.remote.lock().unwrap().p[drafts::FACTS]
                .as_deref()
                .unwrap(),
        )
        .unwrap()
    }
    fn patches(&self) -> usize {
        self.remote.lock().unwrap().patches
    }
    fn audit_rows(&self) -> Vec<Value> {
        let conn = self.conn.lock().unwrap();
        let mut st = conn
            .prepare("SELECT meta FROM activity_logs WHERE event_type='fix_from_mtg_draft' ORDER BY at, rowid")
            .unwrap();
        st.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|m| serde_json::from_str(&m.unwrap()).unwrap())
            .collect()
    }
    /// 求人票の作成で作った案（番号の 3 項目が空）を今の下書きにする。
    fn put_generated_draft(&self) -> DraftSnapshot {
        let mut rq = crate::job_gen::drafts::tests::request();
        rq.operation_id = op();
        rq.row.insert("勤務時間".into(), "9時〜18時".into());
        rq.row.insert("求人id".into(), String::new());
        rq.row.insert("店舗id".into(), String::new());
        rq.row.insert("職種id".into(), String::new());
        let d = DraftSnapshot::from_request(&rq, Utc::now()).unwrap();
        let mut r = self.remote.lock().unwrap();
        for (k, v) in d.properties().unwrap() {
            r.p.insert(k, v);
        }
        let facts = r.p[drafts::FACTS].clone().unwrap();
        r.hist.push(("2026-12-21T00:00:00Z".into(), facts));
        d
    }
}

/// 確かめてから入れた、いちばん普通の流れ。
async fn first_save(e: &Env) -> DraftSnapshot {
    let c = change("勤務時間", "9時〜18時", "18時", "17時");
    let (st, p) = e.preview(OWNER, &c).await;
    assert_eq!(st, 200, "{p}");
    assert!(p["current"].is_null());
    let (st, r) = e.save(OWNER, e.save_body(&c, &p, "published", &op())).await;
    assert_eq!((st, r["status"].as_str()), (200, Some("saved")), "{r}");
    let d = e.saved();
    assert_eq!(d.row["勤務時間"], "9時〜17時");
    d
}

/// 必ず直すもの 1: 作った人のメールは、案件管理の確認状態の応答と draft-operations の応答に出さない。
/// HubSpot に入る中身と、返す revision は変えない。
#[tokio::test(flavor = "multi_thread")]
async fn author_is_not_returned_by_job_copy_draft_responses() {
    let e = env().await;
    let d = first_save(&e).await;
    assert_eq!(
        d.manual_edit.as_ref().unwrap().author.as_deref(),
        Some(OWNER)
    );
    let rev = drafts::revision(&e.remote.lock().unwrap().p);
    let id = op();
    let (st, r) = e
        .call(
            OUTSIDER,
            "PATCH",
            &format!("/api/job-copy/listings/{LISTING}/draft"),
            json!({"operation_id": id, "base_revision": rev, "draft_id": d.draft_id, "status": "adopted"}),
        )
        .await;
    assert_eq!(st, 200, "{r}");
    assert!(r["draft"]["manual_edit"].is_object(), "{r}");
    assert!(r["draft"]["manual_edit"]["author"].is_null(), "{r}");
    assert!(!r.to_string().contains(OWNER), "{r}");
    // 保存した中身には残り、revision は保存した中身から作る
    let now = e.remote.lock().unwrap().p.clone();
    assert_eq!(
        r["revision"].as_str(),
        Some(drafts::revision(&now).as_str())
    );
    assert_eq!(
        e.saved().manual_edit.unwrap().author.as_deref(),
        Some(OWNER)
    );
    let (st, g) = e
        .call(
            OUTSIDER,
            "GET",
            &format!("/api/job-copy/draft-operations/{id}"),
            Value::Null,
        )
        .await;
    assert_eq!(st, 200, "{g}");
    assert!(!g.to_string().contains(OWNER), "{g}");
    // 作った人が出るのは、テスターだけの確かめる画面
    let (_, p) = e
        .preview(OWNER, &change("勤務時間", "9時〜18時", "9時", "8時"))
        .await;
    assert_eq!(p["current"]["author"].as_str(), Some(OWNER));
}

/// 必ず直すもの 2（サーバー側）: HubSpot に書けたあと台帳の更新に失敗しても、同じ操作の番号で確かめられ、
/// 裏の再送が保存済みにする。そのときも監査の記録が残る。
#[tokio::test(flavor = "multi_thread")]
async fn a_save_with_an_unknown_result_can_be_checked_by_the_same_operation() {
    let e = env().await;
    let c = change("勤務時間", "9時〜18時", "18時", "17時");
    let (_, p) = e.preview(OWNER, &c).await;
    e.conn
        .lock()
        .unwrap()
        .execute_batch("CREATE TRIGGER t BEFORE UPDATE ON job_copy_draft_operations BEGIN SELECT RAISE(ABORT,'x'); END;")
        .unwrap();
    let id = op();
    let (st, r) = e.save(OWNER, e.save_body(&c, &p, "published", &id)).await;
    assert_eq!(st, 503, "{r}");
    assert_eq!(r["code"].as_str(), Some("draft_queue_unavailable"));
    // HubSpot には入っている
    assert_eq!(e.saved().row["勤務時間"], "9時〜17時");
    e.conn
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER t")
        .unwrap();
    // 同じ番号で確かめられる（無いことにしない）
    let (st, g) = e
        .call(
            OWNER,
            "GET",
            &format!("/api/job-copy/draft-operations/{id}"),
            Value::Null,
        )
        .await;
    assert_eq!((st, g["status"].as_str()), (202, Some("pending")), "{g}");
    let audit = e.state.audit.clone().unwrap();
    let mut o = find(&audit, id.clone()).await.unwrap().unwrap();
    retry_once(&e.state, &e.access, &e.writes, &mut o).await;
    assert_eq!(o.status, "saved");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let rows = e.audit_rows();
    let statuses: Vec<_> = rows.iter().map(|m| m["status"].clone()).collect();
    assert_eq!(statuses, vec![json!("unknown"), json!("saved")], "{rows:?}");
    assert!(rows.iter().all(|m| m["operation_id"] == json!(id)));
}

/// 必ず直すもの 3: 求人票の作成で作った案（番号の 3 項目が空）にも重ねられる。番号は掲載中の値にする。
#[tokio::test(flavor = "multi_thread")]
async fn stacking_on_a_generated_draft_uses_the_listing_ids() {
    let e = env().await;
    let made = e.put_generated_draft();
    let c = change("勤務時間", "9時〜18時", "18時", "17時");
    let (st, p) = e.preview(OWNER, &c).await;
    assert_eq!(st, 200, "{p}");
    assert_eq!(
        p["current"]["draft_id"].as_str(),
        Some(made.draft_id.as_str())
    );
    assert_eq!(p["current"]["manual"], json!(false));
    let (st, r) = e.save(OWNER, e.save_body(&c, &p, "draft", &op())).await;
    assert_eq!((st, r["status"].as_str()), (200, Some("saved")), "{r}");
    let d = e.saved();
    assert_eq!(d.row["勤務時間"], "9時〜17時");
    assert_eq!(
        (
            d.row["求人id"].as_str(),
            d.row["店舗id"].as_str(),
            d.row["職種id"].as_str()
        ),
        ("job-1", "shop-1", "role-1")
    );
    // 番号のほかは今の下書きのまま（掲載中の文には戻さない）
    for (k, v) in &made.row {
        if !["求人id", "店舗id", "職種id", "勤務時間"].contains(&k.as_str()) {
            assert_eq!(&d.row[k], v, "{k}");
        }
    }
    assert_eq!(
        d.manual_edit.as_ref().unwrap().base_draft_id.as_deref(),
        Some(made.draft_id.as_str())
    );
}

/// 使える人・MTG・書き込みの設定・AirWork の扱い。
#[tokio::test(flavor = "multi_thread")]
async fn who_can_use_it_and_what_stops_it() {
    let e = env().await;
    let c = change("勤務時間", "9時〜18時", "18時", "17時");
    let (st, p) = e.preview(BOSS, &c).await;
    assert_eq!(st, 200, "管理者は使える {p}");
    let (st, r) = e.preview(OTHER, &c).await;
    assert_eq!((st, r["code"].as_str()), (403, Some("deal_not_yours")));
    let (st, r) = e.preview(OUTSIDER, &c).await;
    assert_eq!(
        (st, r["code"].as_str()),
        (403, Some("consulting_tester_only"))
    );
    let mut b = e.body(&c);
    b["meeting_uuid"] = json!("uuid-another-deal");
    let (st, _) = e
        .call(OWNER, "POST", "/api/fix-from-mtg/draft/preview", b)
        .await;
    assert_eq!(st, 404);
    // 書き込みの設定が止まっていれば、確かめられるが保存はできない（HubSpot に書かない）
    let mut off = e.writes.clone();
    off.enabled = false;
    let e_off = Env {
        state: e.state.clone(),
        access: e.access.clone(),
        writes: off,
        remote: e.remote.clone(),
        conn: e.conn.clone(),
    };
    let (st, p) = e_off.preview(OWNER, &c).await;
    assert_eq!((st, p["can_write"].as_bool()), (200, Some(false)));
    let (st, r) = e_off
        .save(OWNER, e_off.save_body(&c, &p, "published", &op()))
        .await;
    assert_eq!(
        (st, r["code"].as_str()),
        (403, Some("draft_writes_disabled"))
    );
    assert_eq!(e.patches(), 0);
    // 確かめたあとに、ほかの人が保存していれば 409（自動でやり直さない）
    let (_, p) = e.preview(OWNER, &c).await;
    first_save(&e).await;
    let (st, r) = e.save(OWNER, e.save_body(&c, &p, "published", &op())).await;
    assert_eq!(
        (st, r["code"].as_str()),
        (409, Some("draft_changed")),
        "{r}"
    );
    assert_eq!(e.patches(), 1);
    // AirWork の求人は入れない
    {
        let mut r = e.remote.lock().unwrap();
        r.p.remove("id_hrhakkaa");
        r.p.insert("id_airwork".into(), Some("1".into()));
    }
    let (st, r) = e.preview(OWNER, &c).await;
    assert_eq!(
        (st, r["code"].as_str()),
        (422, Some("airwork_not_supported"))
    );
}

/// 同じ文が 2 か所・もう入っている直し・置き換えで消える欄・読めない今の下書き。
#[tokio::test(flavor = "multi_thread")]
async fn the_preview_tells_what_the_person_needs_to_know() {
    let e = env().await;
    // 同じ文がほかにもある（最初の 1 か所だけが変わる）
    let whole = "残業月20時間。\n繁忙期は残業月20時間を超えます。";
    let c = change("仕事内容", whole, "残業月20時間", "残業月10時間");
    let (st, p) = e.preview(OWNER, &c).await;
    assert_eq!(st, 200, "{p}");
    assert_eq!(
        p["published"]["repeated"],
        json!([{"field": "仕事内容", "text": "残業月20時間", "count": 2}])
    );
    // 今の下書きを作る（勤務時間を 17 時に）
    first_save(&e).await;
    // 同じ直しと、別の直し: 同じ直しは「すでに入っている」、別の直しだけが変わる
    let both = json!([
        {"field": "勤務時間", "before": "9時〜18時", "replace_from": "18時", "replace_to": "17時"},
        {"field": "案件名", "before": "架空配送", "replace_from": "配送", "replace_to": "集配"},
    ]);
    let (_, p) = e.preview(OWNER, &both).await;
    let on = &p["current"]["on_draft"];
    assert_eq!(on["already"][0]["field"].as_str(), Some("勤務時間"), "{on}");
    assert!(on["not_applied"].as_array().unwrap().is_empty(), "{on}");
    assert_eq!(on["changes"].as_array().unwrap().len(), 1);
    assert_eq!(on["changes"][0]["field"].as_str(), Some("案件名"));
    // 置き換えると消える、今の下書きにだけある欄
    assert_eq!(p["current"]["only_in_draft"], json!(["勤務時間"]));
    // 今の下書きの上に重ねて入れる
    let (st, r) = e.save(OWNER, e.save_body(&both, &p, "draft", &op())).await;
    assert_eq!((st, r["status"].as_str()), (200, Some("saved")), "{r}");
    let d = e.saved();
    assert_eq!(
        (d.row["勤務時間"].as_str(), d.row["案件名"].as_str()),
        ("9時〜17時", "架空集配")
    );
    // どれももう入っていれば、入れるものが無い
    let c = change("勤務時間", "9時〜18時", "18時", "17時");
    let (_, p) = e.preview(OWNER, &c).await;
    let (st, r) = e.save(OWNER, e.save_body(&c, &p, "draft", &op())).await;
    assert_eq!(
        (st, r["code"].as_str()),
        (409, Some("already_applied")),
        "{r}"
    );
    // 値があるのに読めない今の下書きは、上書きさせずに止める
    let n = e.patches();
    e.remote
        .lock()
        .unwrap()
        .p
        .insert(drafts::FACTS.into(), Some("{\"schema_version\":2}".into()));
    let (st, r) = e.preview(OWNER, &c).await;
    assert_eq!((st, r["code"].as_str()), (409, Some("draft_unreadable")));
    let mut b = e.body(&c);
    b["base"] = json!("published");
    b["draft_id"] = Value::Null;
    b["base_revision"] = json!(drafts::revision(&e.remote.lock().unwrap().p));
    b["preview_hash"] = json!("x");
    b["operation_id"] = json!(op());
    let (st, r) = e.save(OWNER, b).await;
    assert_eq!((st, r["code"].as_str()), (409, Some("draft_unreadable")));
    assert_eq!(e.patches(), n);
}

/// 反映待ちのままもう一度押しても記録は 1 行。裏の再送で決まった結果を足す。
#[tokio::test(flavor = "multi_thread")]
async fn a_pending_save_is_recorded_once_and_its_result_is_added() {
    let e = env().await;
    let c = change("勤務時間", "9時〜18時", "18時", "17時");
    let (_, p) = e.preview(OWNER, &c).await;
    let id = op();
    let body = e.save_body(&c, &p, "published", &id);
    e.remote.lock().unwrap().fail = 503;
    let (st, r) = e.save(OWNER, body.clone()).await;
    assert_eq!((st, r["status"].as_str()), (200, Some("pending")), "{r}");
    e.remote.lock().unwrap().fail = 0;
    let (st, r) = e.save(OWNER, body.clone()).await;
    assert_eq!((st, r["status"].as_str()), (200, Some("pending")), "{r}");
    let audit = e.state.audit.clone().unwrap();
    let mut o = find(&audit, id.clone()).await.unwrap().unwrap();
    retry_once(&e.state, &e.access, &e.writes, &mut o).await;
    assert_eq!(o.status, "saved");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let rows = e.audit_rows();
    let statuses: Vec<_> = rows.iter().map(|m| m["status"].clone()).collect();
    assert_eq!(statuses, vec![json!("pending"), json!("saved")], "{rows:?}");
    // 引用は監査の記録だけに残し、HubSpot には入れない
    assert_eq!(rows[0]["quotes"][0]["text"].as_str(), Some("架空の発言"));
    let raw: String = e
        .remote
        .lock()
        .unwrap()
        .p
        .iter()
        .filter(|(k, _)| drafts::PROPERTIES.contains(&k.as_str()))
        .map(|(_, v)| v.clone().unwrap_or_default())
        .collect();
    assert!(!raw.contains("架空の発言") && !raw.contains(MEETING));
}

/// 2 回目のレビューの必ず直す 1: 直したあとの文が同じ欄のほかの所にあるだけでは「すでに入っている」にしない。
/// 掲載中の文に直しを当てた結果と今の下書きの欄が違えば「当てられない」として何も入れず、今の全文を見せる。
#[tokio::test(flavor = "multi_thread")]
async fn already_only_when_the_listing_with_the_change_matches_the_draft() {
    let e = env().await;
    // 今の下書き: 勤務時間をまったく別の文に直している（17時は休憩の話として出てくる）
    let c0 = change(
        "勤務時間",
        "9時〜18時",
        "9時〜18時",
        "8時〜20時（17時に休憩）",
    );
    let (_, p) = e.preview(OWNER, &c0).await;
    let (st, r) = e
        .save(OWNER, e.save_body(&c0, &p, "published", &op()))
        .await;
    assert_eq!((st, r["status"].as_str()), (200, Some("saved")), "{r}");
    let both = json!([
        {"field": "勤務時間", "before": "9時〜18時", "replace_from": "18時", "replace_to": "17時"},
        {"field": "案件名", "before": "架空配送", "replace_from": "配送", "replace_to": "集配"},
    ]);
    let (_, p) = e.preview(OWNER, &both).await;
    let on = &p["current"]["on_draft"];
    assert!(on["already"].as_array().unwrap().is_empty(), "{on}");
    assert_eq!(
        on["not_applied"],
        json!([{"field": "勤務時間", "replace_from": "18時", "replace_to": "17時", "now": "8時〜20時（17時に休憩）"}]),
        "{on}"
    );
    let n = e.patches();
    let (st, r) = e.save(OWNER, e.save_body(&both, &p, "draft", &op())).await;
    assert_eq!(
        (st, r["code"].as_str()),
        (409, Some("change_not_applicable")),
        "{r}"
    );
    assert_eq!(e.patches(), n);
    let d = e.saved();
    assert_eq!(
        (d.row["勤務時間"].as_str(), d.row["案件名"].as_str()),
        ("8時〜20時（17時に休憩）", "架空配送")
    );
}

/// あわせて直す 1: 同じ番号で 2 回押すと、今の下書きと比べる前に 1 回目の結果を返す（「ほかの人が保存した」にしない）。
#[tokio::test(flavor = "multi_thread")]
async fn the_same_operation_pressed_again_returns_its_result() {
    let e = env().await;
    let c = change("勤務時間", "9時〜18時", "18時", "17時");
    let (_, p) = e.preview(OWNER, &c).await;
    let b = e.save_body(&c, &p, "published", &op());
    let (st, r) = e.save(OWNER, b.clone()).await;
    assert_eq!((st, r["status"].as_str()), (200, Some("saved")), "{r}");
    let (st, r) = e.save(OWNER, b.clone()).await;
    assert_eq!((st, r["status"].as_str()), (200, Some("saved")), "{r}");
    assert_eq!(e.patches(), 1);
    assert_eq!(e.audit_rows().len(), 1);
    // 別の人が同じ番号を使っても、その結果は返さない
    let (st, r) = e.save(BOSS, b).await;
    assert_eq!(
        (st, r["code"].as_str()),
        (409, Some("operation_id_conflict")),
        "{r}"
    );
}

/// あわせて直す 2: MTG から入れた下書きの確認状態の変更（採用）が裏の再送で決まっても、MTG から入れた記録にしない。
#[tokio::test(flavor = "multi_thread")]
async fn a_review_of_a_draft_from_mtg_is_not_recorded_as_from_mtg() {
    let e = env().await;
    let d = first_save(&e).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(e.audit_rows().len(), 1);
    let rev = drafts::revision(&e.remote.lock().unwrap().p);
    let id = op();
    e.remote.lock().unwrap().fail = 503;
    let (st, r) = e
        .call(
            OWNER,
            "PATCH",
            &format!("/api/job-copy/listings/{LISTING}/draft"),
            json!({"operation_id": id, "base_revision": rev, "draft_id": d.draft_id, "status": "adopted"}),
        )
        .await;
    assert_eq!(r["status"].as_str(), Some("pending"), "{st} {r}");
    e.remote.lock().unwrap().fail = 0;
    let audit = e.state.audit.clone().unwrap();
    let mut o = find(&audit, id).await.unwrap().unwrap();
    retry_once(&e.state, &e.access, &e.writes, &mut o).await;
    assert_eq!(o.status, "saved");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(e.audit_rows().len(), 1, "{:?}", e.audit_rows());
}
