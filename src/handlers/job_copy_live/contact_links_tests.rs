//! 偽の Turso（SQLite）と偽の HubSpot で、だれに何が見えるかを通す。人・会社・件名は作り物。
use super::*;
use std::collections::BTreeSet;

const DEAL: &str = "100";
const OTHER_DEAL: &str = "200";
const OWNER: &str = "owner@example.test";
const MEMBER: &str = "member@example.test";
const ADMIN: &str = "admin@example.test";
/// 顧客あてのメール（応募者あての印が無い）。
const MAIL: &str = "1700000300.2.501";
/// 応募者あての印があるメール。
const APPLICANT_MAIL: &str = "1700000200.2.502";
const CALL: &str = "1700000100.1.601";
const ZOOM_CALL: &str = "1700000050.4.zoom:77";

struct Fixture {
    state: Arc<AppState>,
    access: Access,
    source: Arc<Source>,
    conn: crate::audit::fake_turso::SharedConn,
    /// HubSpot が受けた要求（パスと番号）。
    calls: Arc<std::sync::Mutex<Vec<(String, Vec<String>)>>>,
}

async fn setup() -> Fixture {
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = calls.clone();
    let app = Router::new().fallback(move |uri: axum::http::Uri, Json(body): Json<Value>| {
        let ids: Vec<String> = body["inputs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v["id"].as_str().map(str::to_owned))
            .collect();
        seen.lock().unwrap().push((uri.path().to_owned(), ids.clone()));
        let assoc = uri.path().contains("/associations/");
        let rows: Vec<Value> = ids
            .iter()
            .map(|id| {
                if assoc {
                    return json!({"from": {"id": id}, "to": [{"toObjectId": 31}]});
                }
                json!({"id": id, "properties": {
                    "lastname": "見本", "firstname": "次郎",
                    "hs_email_subject": format!("件名{id}"), "hs_email_text": format!("メール本文{id}"),
                    "hs_email_html": format!("<p>メール本文{id}</p>"), "hs_call_body": format!("電話の記録{id}"),
                }})
            })
            .collect();
        async move { Json(json!({"results": rows})) }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let (audit, conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    conn.lock()
        .unwrap()
        .execute_batch(
            "CREATE TABLE cs_contact_links(deal_id integer not null,at integer not null,src integer not null,item_id text not null,owner_id integer,role integer not null,dir integer,dur integer,term integer not null,basis integer not null,flags integer not null,primary key(deal_id,at,src,item_id)) without rowid;
             CREATE INDEX cs_contact_links_item ON cs_contact_links(src,item_id);
             CREATE TABLE cs_contact_link_runs(id integer primary key,built_at text not null,total integer not null,added integer not null,removed integer not null,changed integer not null);
             INSERT INTO cs_contact_link_runs VALUES(1,'2026-12-24T01:00:00+09:00',5,5,0,0);
             INSERT INTO cs_contact_links VALUES
               (100,1700000300,2,'501',11,1,0,null,0,0,0),
               (100,1700000200,2,'502',11,1,1,null,0,0,2),
               (100,1700000100,1,'601',12,1,0,75,1,0,0),
               (100,1700000050,4,'zoom:77',11,1,0,30,2,3,0),
               (200,1700000400,2,'901',12,1,0,null,0,0,0);",
        )
        .unwrap();
    let source = Source::default();
    *source.db.lock().await = Some(audit.turso().clone());

    let mut state = super::super::integration_tests::moc_state();
    let inner = Arc::get_mut(&mut state).unwrap();
    inner.audit = Some(audit);
    inner.config.admin_emails = vec![ADMIN.into()];
    let service = Arc::new(JobReadService::for_test(base));
    owner_todo::set_snapshot_for_test(
        &service,
        &[("11", "見本 花子", OWNER), ("12", "見本 太郎", MEMBER)],
        &[(DEAL, "11"), (OTHER_DEAL, "12")],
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
    Fixture {
        state,
        access,
        source: Arc::new(source),
        conn,
        calls,
    }
}

/// `None` はログインしていない人。
async fn session(email: Option<&str>) -> Session {
    let session = Session::new(None, Arc::new(tower_sessions::MemoryStore::default()), None);
    if let Some(email) = email {
        for (key, value) in [
            (crate::auth::SESSION_USER_KEY, email),
            (
                crate::auth::SESSION_LOGIN_METHOD_KEY,
                crate::auth::LOGIN_METHOD_GOOGLE_OIDC,
            ),
            (crate::SESSION_ACCOUNT_ID_KEY, "account-1"),
        ] {
            session.insert(key, value).await.unwrap();
        }
    }
    session
}
type Reply = Result<Value, (u16, &'static str)>;
async fn reply(response: Result<Response, ReadError>) -> Reply {
    let response = response.map_err(|e| (e.0.as_u16(), e.1))?;
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    Ok(serde_json::from_slice(&bytes).unwrap())
}
impl Fixture {
    async fn list(&self, email: Option<&str>, kind: Kind, after: Option<&str>) -> Reply {
        reply(
            list(
                State(self.state.clone()),
                Extension(self.access.clone()),
                Extension(self.source.clone()),
                session(email).await,
                Path(DEAL.into()),
                Query(ListQuery {
                    kind,
                    after: after.map(str::to_owned),
                }),
            )
            .await,
        )
        .await
    }
    async fn body(&self, email: Option<&str>, deal: &str, key: &str) -> Reply {
        reply(
            body(
                State(self.state.clone()),
                Extension(self.access.clone()),
                Extension(self.source.clone()),
                session(email).await,
                Path(deal.into()),
                Query(BodyQuery { key: key.into() }),
            )
            .await,
        )
        .await
    }
    fn hubspot_calls(&self) -> Vec<(String, Vec<String>)> {
        self.calls.lock().unwrap().clone()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_and_an_admin_see_subjects_and_bodies() {
    for email in [OWNER, ADMIN] {
        let f = setup().await;
        let page = f.list(Some(email), Kind::All, None).await.unwrap();
        assert_eq!(page["status"], "ready");
        assert_eq!(page["as_of"], "2026-12-24T01:00:00+09:00");
        assert_eq!(page["access"], "full", "{email}");
        let rows = page["rows"].as_array().unwrap();
        let of = |key: &str| -> Vec<&Value> { rows.iter().map(|r| &r[key]).collect() };
        // 新しい順。ほかの案件の行は出ない。
        assert_eq!(of("key"), [MAIL, APPLICANT_MAIL, CALL, ZOOM_CALL]);
        assert_eq!(
            page["listed_ids"],
            json!(["4.zoom:77", "1.601", "2.502", "2.501"])
        );
        assert_eq!(of("kind"), ["email", "email", "call", "zoom_call"]);
        assert_eq!(of("direction"), ["out", "in", "out", "out"]);
        assert_eq!(of("term"), ["in", "in", "before", "after"]);
        assert_eq!(rows[2]["seconds"], 75);
        assert_eq!(rows[2]["person"], "見本 太郎");
        assert_eq!(rows[0]["subject"], "件名501");
        assert_eq!(rows[1]["subject"], "件名502");
        // Zoom だけの電話は、読む本文が無い。
        assert_eq!(of("can_open"), [true, true, true, false]);
        // 件名は 1 画面で 1 回のまとめ読み。もう一度開いても読み直さない。
        f.list(Some(email), Kind::All, None).await.unwrap();
        let mails = (
            "/crm/v3/objects/emails/batch/read".to_owned(),
            vec!["501".to_owned(), "502".to_owned()],
        );
        let calls = f.hubspot_calls();
        assert!(calls.contains(&mails), "{calls:?}");
        // ほかに、相手の名前の 3 回（電話の関連・メールの関連・担当者）。
        assert_eq!(calls.len(), 4, "{calls:?}");
        let who = json!("見本 次郎");
        assert_eq!(of("counterpart"), [&who, &who, &who, &Value::Null]);

        let mail = f.body(Some(email), DEAL, APPLICANT_MAIL).await.unwrap();
        assert_eq!(mail["title"], "件名502");
        assert_eq!(mail["text"], "メール本文502");
        let call = f.body(Some(email), DEAL, CALL).await.unwrap();
        assert_eq!(call["text"], "電話の記録601");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn others_see_the_list_without_subjects_and_cannot_read_a_body() {
    let f = setup().await;
    let page = f.list(Some(MEMBER), Kind::All, None).await.unwrap();
    assert_eq!(page["access"], "limited");
    let rows = page["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0]["person"], "見本 花子");
    for row in rows {
        assert_eq!(row["subject"], Value::Null);
        assert_eq!(row["counterpart"], Value::Null);
        assert_eq!(row["can_open"], false);
        assert_eq!(row["subject_hidden"], row["kind"] == "email");
    }
    for key in [MAIL, APPLICANT_MAIL, CALL] {
        assert_eq!(
            f.body(Some(MEMBER), DEAL, key).await,
            Err((403, "contact_body_denied"))
        );
    }
    // 件名も本文も、HubSpot に読みに行っていない。
    assert!(f.hubspot_calls().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_visitor_without_a_login_gets_nothing() {
    let f = setup().await;
    let denied = Err((401, "login_required"));
    assert_eq!(f.list(None, Kind::All, None).await, denied);
    assert_eq!(f.body(None, DEAL, MAIL).await, denied);
    assert!(f.hubspot_calls().is_empty());
}

/// 番号を変えても、案件の行として表に無い記録は読めない（担当でも管理者でも）。
#[tokio::test(flavor = "multi_thread")]
async fn a_body_is_read_only_for_a_row_of_that_deal() {
    let f = setup().await;
    for key in [
        "1700000400.2.901", // ほかの案件の行
        "1700000300.2.999", // 表に無い記録
        "1700000300.1.501", // 種類が違う
        "1700000301.2.501", // 時刻が違う
        ZOOM_CALL,
    ] {
        for email in [OWNER, ADMIN] {
            assert_eq!(
                f.body(Some(email), DEAL, key).await,
                Err((404, "contact_not_found")),
                "{key}"
            );
        }
    }
    // 自分の案件の行でも、ほかの人の案件としては開けない。
    assert_eq!(
        f.body(Some(OWNER), OTHER_DEAL, "1700000400.2.901").await,
        Err((403, "contact_body_denied"))
    );
    for key in ["", "1.2", "x.2.501", "1.2."] {
        assert_eq!(
            f.body(Some(OWNER), DEAL, key).await,
            Err((400, "contact_key_invalid"))
        );
    }
    assert!(f.hubspot_calls().is_empty());
}

/// 担当の情報を読めない間は、管理者だけが見られる。ほかの人には、担当でも見せない。
#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_owner_is_not_treated_as_the_owner() {
    let mut f = setup().await;
    f.access.service = None;
    for (email, access) in [(OWNER, "unknown"), (MEMBER, "unknown"), (ADMIN, "full")] {
        let page = f.list(Some(email), Kind::All, None).await.unwrap();
        assert_eq!(page["access"], access, "{email}");
        let rows = page["rows"].as_array().unwrap();
        assert!(rows.iter().all(|r| r["subject"].is_null()));
        assert_eq!(rows[0]["can_open"], access == "full");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_list_is_unavailable_without_a_run_a_table_or_a_key() {
    let f = setup().await;
    f.conn
        .lock()
        .unwrap()
        .execute("DELETE FROM cs_contact_link_runs", [])
        .unwrap();
    let page = f.list(Some(OWNER), Kind::All, None).await.unwrap();
    assert_eq!(page["status"], "unavailable");
    assert_eq!(page["rows"], json!([]));
    assert_eq!(
        f.body(Some(OWNER), DEAL, MAIL).await,
        Err((503, "contact_links_unavailable"))
    );
    f.conn
        .lock()
        .unwrap()
        .execute_batch("DROP TABLE cs_contact_link_runs")
        .unwrap();
    let page = f.list(Some(OWNER), Kind::All, None).await.unwrap();
    assert_eq!(page["status"], "unavailable");
    // 鍵が無いとき・つながらないとき。
    for config in [None, Some(("http://127.0.0.1:1".into(), "x".into()))] {
        let source = Source {
            config,
            ..Source::default()
        };
        let f = Fixture {
            source: Arc::new(source),
            state: f.state.clone(),
            access: f.access.clone(),
            conn: f.conn.clone(),
            calls: f.calls.clone(),
        };
        let page = f.list(Some(OWNER), Kind::All, None).await.unwrap();
        assert_eq!(page["status"], "unavailable");
    }
    assert!(f.hubspot_calls().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn pages_of_fifty_continue_without_a_gap_and_kinds_are_filtered() {
    let f = setup().await;
    {
        let conn = f.conn.lock().unwrap();
        // 同じ時刻の行がページの境目をまたぐようにする。
        for n in 0..120 {
            conn.execute(
                "INSERT INTO cs_contact_links VALUES(100,?1,1,?2,11,1,0,10,0,0,0)",
                rusqlite::params![1_600_000_000 + n / 60, format!("{}", 7000 + n)],
            )
            .unwrap();
        }
    }
    let mut keys = Vec::new();
    let mut sizes = Vec::new();
    let mut after: Option<String> = None;
    let mut listed = Vec::new();
    loop {
        let page = f
            .list(Some(MEMBER), Kind::All, after.as_deref())
            .await
            .unwrap();
        let rows = page["rows"].as_array().unwrap();
        sizes.push(rows.len());
        listed.push(page["listed_ids"].as_array().unwrap().len());
        keys.extend(rows.iter().map(|r| r["key"].as_str().unwrap().to_owned()));
        after = page["next"].as_str().map(str::to_owned);
        if after.is_none() {
            break;
        }
    }
    assert_eq!(sizes, [50, 50, 24]);
    // 一覧にある記録の全部は、最初のページにだけ付ける。
    assert_eq!(listed, [124, 0, 0]);
    assert_eq!(keys.iter().collect::<BTreeSet<_>>().len(), 124);

    let kinds = |page: Value| -> BTreeSet<String> {
        page["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["kind"].as_str().unwrap().to_owned())
            .collect()
    };
    let calls = f.list(Some(MEMBER), Kind::Call, None).await.unwrap();
    assert_eq!(kinds(calls), ["call", "zoom_call"].map(String::from).into());
    let mails = f.list(Some(MEMBER), Kind::Email, None).await.unwrap();
    assert_eq!(kinds(mails), ["email".to_owned()].into());
    let mtg = f.list(Some(MEMBER), Kind::Mtg, None).await.unwrap();
    assert_eq!(mtg["rows"], json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn opening_a_body_is_recorded_without_its_contents() {
    let f = setup().await;
    f.body(Some(MEMBER), DEAL, MAIL).await.unwrap_err();
    f.body(Some(OWNER), DEAL, MAIL).await.unwrap();
    let read = || -> Vec<(String, String, String, String)> {
        let conn = f.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT account_id,event_type,target_id,meta FROM activity_logs")
            .unwrap();
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap();
        rows.map(Result::unwrap).collect()
    };
    // 記録は応答のあとに書かれる。
    for _ in 0..100 {
        if !read().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        read(),
        [(
            "account-1".into(),
            "open_contact_body".into(),
            DEAL.into(),
            r#"{"src":2,"item_id":"501"}"#.into()
        )]
    );
}

/// 「応募者あてだけ隠す」に切り替えたときの見え方。
#[test]
fn the_other_subject_rule_hides_only_mails_to_applicants() {
    use SubjectRule::{HideAll, HideToApplicant};
    for (rule, level, flags, visible) in [
        (HideAll, DealAccess::Limited, 0, false),
        (HideAll, DealAccess::Unknown, 0, false),
        (HideToApplicant, DealAccess::Limited, 0, true),
        (HideToApplicant, DealAccess::Limited, 1 | 2, false),
        (HideToApplicant, DealAccess::Unknown, 2, false),
        (HideAll, DealAccess::Full, 2, true),
        (HideToApplicant, DealAccess::Full, 2, true),
    ] {
        assert_eq!(
            subject_visible(rule, level, flags),
            visible,
            "{rule:?} {level:?}"
        );
    }
}

#[test]
fn minutes_come_from_the_row_of_the_same_recording() {
    let row = |cells: [&str; 3]| cells.iter().map(|c| Arc::from(*c)).collect();
    let sheet = SheetData {
        header: ["録画UUID", "件名", "やること"].map(String::from).into(),
        rows: vec![
            row(["aa==", "見本の定例", "見本の作業"]),
            row(["bb==", "別の定例", ""]),
        ],
        fetched_at: Instant::now(),
    };
    let found = minutes(&sheet, "aa==").unwrap();
    assert_eq!(found.title.as_deref(), Some("見本の定例"));
    assert_eq!(found.items.len(), 1);
    assert_eq!(found.items[0].text, "見本の作業");
    assert!(minutes(&sheet, "bb==").unwrap().items.is_empty());
    assert!(minutes(&sheet, "cc==").is_none());
    // 議事がある MTG だけ開ける。シートが手元に無いときは開かせる。
    let can_open = |id: &str, level, sheet: Option<&SheetData>| {
        let link = Link {
            key: Key {
                at: 1,
                src: SRC_MTG,
                item_id: id.into(),
            },
            owner_id: None,
            dir: None,
            dur: None,
            term: 0,
            flags: 0,
        };
        let names = HashMap::new();
        to_row(
            &link,
            level,
            SUBJECT_RULE,
            &names,
            &BTreeMap::new(),
            &BTreeMap::new(),
            sheet,
        )
        .can_open
    };
    assert!(can_open("aa==", DealAccess::Full, Some(&sheet)));
    assert!(!can_open("bb==", DealAccess::Full, Some(&sheet)));
    assert!(!can_open("cc==", DealAccess::Full, Some(&sheet)));
    assert!(can_open("cc==", DealAccess::Full, None));
    assert!(!can_open("aa==", DealAccess::Limited, Some(&sheet)));
}

fn detail_events() -> Value {
    json!({"meta": {}, "deal": {"deal_id": DEAL}, "events": [
        {"kind": "email", "mail_id": "501"},      // この案件の行
        {"kind": "email", "mail_id": "901"},      // ほかの案件の行
        {"kind": "email", "mail_id": "999"},      // どの案件にも無い
        {"kind": "call", "call_id": "901"},       // 番号は同じでも種類が違う
        {"kind": "email", "mail_id": "701"},      // この案件とほかの案件の両方
        {"kind": "zoom_mtg"},
    ]})
}

/// ほかの案件の行になっている記録にだけ印を付ける。索引が無いときは、表を全部読まずに「分からない」にする。
#[tokio::test(flavor = "multi_thread")]
async fn records_of_another_deal_are_marked_only_through_the_index() {
    let f = setup().await;
    f.conn
        .lock()
        .unwrap()
        .execute_batch(
            "INSERT INTO cs_contact_links VALUES
               (100,1700000010,2,'701',11,1,0,null,0,0,16),(200,1700000010,2,'701',11,1,0,null,0,0,16);",
        )
        .unwrap();
    let mut v = detail_events();
    mark_elsewhere_with(f.source.clone(), &mut v).await;
    assert_eq!(v["meta"]["elsewhere"], "ok");
    let marked = |v: &Value| -> Vec<bool> {
        let events = v["events"].as_array().unwrap();
        events.iter().map(|e| e["elsewhere"] == true).collect()
    };
    assert_eq!(marked(&v), [false, true, false, false, false, false]);

    {
        let conn = f.conn.lock().unwrap();
        let plan: Vec<String> = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {ELSEWHERE_SQL}"))
            .unwrap()
            .query_map(rusqlite::params![100, "[]"], |r| r.get(3))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(
            plan.iter()
                .any(|p| p.contains("SEARCH l") && p.contains("src=? AND item_id=?")),
            "{plan:?}"
        );
        conn.execute_batch("DROP INDEX cs_contact_links_item")
            .unwrap();
    }
    let mut v = detail_events();
    mark_elsewhere_with(f.source.clone(), &mut v).await;
    assert_eq!(v["meta"]["elsewhere"], "unknown");
    assert_eq!(marked(&v), [false; 6]);
}

/// 応答しない間に何人かが同時に開いても、待つのは 1 人分だけ。そのあとはすぐ返る。
#[tokio::test(flavor = "multi_thread")]
async fn a_silent_database_is_waited_for_only_once() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let source = Arc::new(Source {
        config: Some((url, "x".into())),
        ..Source::default()
    });
    let started = Instant::now();
    let waiting: Vec<_> = (0..4)
        .map(|_| {
            let source = source.clone();
            tokio::spawn(async move { source.connect().await.is_err() })
        })
        .collect();
    for task in waiting {
        assert!(task.await.unwrap());
    }
    let took = started.elapsed();
    assert!(took >= DB_WAIT && took < DB_WAIT * 2, "{took:?}");
    let again = Instant::now();
    assert!(source.connect().await.is_err());
    assert!(again.elapsed() < Duration::from_secs(1));
    // つながらないままの接続が、テストの終わりを待たせないようにする。
    drop(listener);
}

#[test]
fn export_contact_link_types() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("frontend/src/generated");
    let cfg = ts_rs::Config::default().with_out_dir(dir);
    ContactLinks::export_all(&cfg).unwrap();
    ContactBody::export_all(&cfg).unwrap();
}
