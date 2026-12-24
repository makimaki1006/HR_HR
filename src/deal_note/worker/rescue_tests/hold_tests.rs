//! 保留の録画を人が管理画面で選んだときの通し。拾い直し・自動の結び付けとぶつからないことを確かめる。値はすべて架空。

use axum::body::{to_bytes, Body};
use axum::http::{header, Request};
use tower::ServiceExt;

use super::*;
use crate::crm::rbac::{CrmAccess, CrmRole};

const OTHER: &str = "222";
const BOSS: &str = "boss@f-a-c.co.jp";
const STAFF: &str = "staff@f-a-c.co.jp";

/// 1 回目で保留になり、拾い直しの対象にも入った録画が 1 本ある。そのあと取引 111 に予定が入り、
/// 拾い直しなら 111 に付く形にしてある (人が選ばなければ 111 のメモができる)
async fn held(mode: Mode) -> Bed {
    let bed = Bed::new(mode).await;
    bed.add_deal(OTHER, "架空運輸", "");
    bed.transcript(UUID);
    {
        let mut w = bed.w.lock().unwrap();
        w.recordings.get_mut(UUID).unwrap().1 = "商談".into();
        w.put("'rec_queue'!E2", &[json!(["商談"])]);
        w.put("'mapping'!C2", &[json!([""]), json!([""])]);
        w.put("'mapping'!K2", &[json!([""])]);
        for id in [DEAL, OTHER] {
            let d = w.deals.get_mut(id).unwrap();
            d["jikan"] = json!("");
            d["scheduled_business_meeting_date"] = json!("");
        }
    }
    if mode == Mode::Live {
        bed.first_pass(0).await;
    } else {
        let ctx = bed.ctx();
        put_dry(&bed, &ctx).await;
        ctx.process_once(bed.after(0), &Roster::default())
            .await
            .unwrap();
    }
    assert_eq!(bed.hold()[0], UUID, "保留は選ぶタブに入る");
    bed.rescue(0).await;
    assert_eq!(bed.row(sheet::RESCUE)[3], "hold:中");
    {
        let day = bed.day();
        let mut w = bed.w.lock().unwrap();
        let d = w.deals.get_mut(DEAL).unwrap();
        d["scheduled_business_meeting_date"] = json!(day);
        d["jikan"] = json!("15:00");
    }
    bed
}

async fn put_dry(bed: &Bed, ctx: &Ctx) {
    let q = bed.row(sheet::REC_QUEUE);
    ctx.dry_queue.lock().await.insert(
        UUID.into(),
        super::super::QItem {
            row: 0,
            uuid: UUID.into(),
            meeting_id: q[1].clone(),
            start_jst: q[2].clone(),
            host_email: q[3].clone(),
            topic: q[4].clone(),
            attempts: 0,
            status: String::new(),
            last_error: String::new(),
            stage1: String::new(),
            rescue: false,
        },
    );
}

impl Bed {
    fn hold(&self) -> Vec<String> {
        self.row(holds::TAB)
    }

    fn pick(&self, id: &str) {
        self.w.lock().unwrap().put(
            &format!("'{}'!I2", holds::TAB),
            &[json!([id, "", BOSS, "2026-01-01T00:00:00Z"])],
        );
    }
}

#[tokio::test]
async fn 選ばなければ拾い直しが取引を決めて一覧も済みになる() {
    let bed = held(Mode::Live).await;
    assert_eq!(bed.rescue(61).await, 1);
    assert_eq!(bed.notes(), [DEAL]);
    assert_eq!(bed.hold()[13], "選ぶ前に自動で処理した: メモを作成した");
}

#[tokio::test]
async fn 人が選んだ録画は拾い直さず選んだ取引に一度だけ書く() {
    let bed = held(Mode::Live).await;
    bed.pick(OTHER);
    assert_eq!(bed.rescue(61).await, 0);
    assert!(bed.notes().is_empty());
    let r = bed.row(sheet::RESCUE);
    assert_eq!(r[11], "人が管理画面で選んだため、拾い直さない");

    bed.first_pass(62).await;
    assert_eq!(bed.notes(), [OTHER]);
    let h = bed.hold();
    assert!(!h[12].is_empty());
    assert_eq!(h[13], "メモを作成した");
    let d = bed.row(sheet::DONE);
    assert_eq!((d[1].as_str(), d[7].as_str()), (OTHER, "ok"));

    // 済みの記録を書けていなくても、選び直されていても、二つ目は作らない
    for id in [OTHER, DEAL] {
        bed.pick(id);
        {
            let mut w = bed.w.lock().unwrap();
            w.put(&format!("'{}'!M2", holds::TAB), &[json!(["", ""])]);
            w.put("'rec_queue'!F2", &[json!(["hold:中"])]);
        }
        bed.first_pass(63).await;
        bed.rescue(130).await;
        assert_eq!(bed.notes(), [OTHER]);
    }
    assert_eq!(
        bed.hold()[13],
        "選ぶ前に自動で処理した: メモを作成した",
        "選んだ取引と違うときは、選んだとおりとは書かない"
    );
}

#[tokio::test]
async fn まだ対象にしていない録画も選ばれていれば拾い直しに入れない() {
    let bed = held(Mode::Live).await;
    bed.w
        .lock()
        .unwrap()
        .tabs
        .get_mut(sheet::RESCUE)
        .unwrap()
        .truncate(1);
    bed.pick(OTHER);
    bed.rescue(61).await;
    assert!(bed.w.lock().unwrap().rows(sheet::RESCUE).is_empty());
}

#[tokio::test]
async fn 付けないを選んだ録画はどこからも書かない() {
    let bed = held(Mode::Live).await;
    bed.pick(holds::PICK_NONE);
    bed.rescue(61).await;
    // 毎朝の再突合で行列が戻されていても、自動で結び付けない
    bed.w
        .lock()
        .unwrap()
        .put("'rec_queue'!F2", &[json!(["relink", 0])]);
    {
        let mut w = bed.w.lock().unwrap();
        w.put("'mapping'!K2", &[json!(["15:00"])]);
        let day = bed.day();
        w.put("'mapping'!C2", &[json!([day])]);
    }
    for m in [62, 63] {
        bed.first_pass(m).await;
    }
    bed.rescue(130).await;
    assert!(bed.notes().is_empty());
    assert_eq!(bed.ai_calls(), 0);
    assert_eq!(bed.hold()[13], "付けない (人が選んだ)");
}

#[tokio::test]
async fn 拾い直しの直前に選ばれても別の取引に書かない() {
    let bed = held(Mode::Live).await;
    let ctx = bed.ctx();
    let gate = ctx.hold_api.working.lock().await;
    let (c, at) = (ctx.clone(), bed.after(61));
    let round = tokio::spawn(async move { c.rescue_round(at, &Roster::default()).await });
    // 拾い直しが取引を決め終えて、印を付ける手前で待っている間に選ぶ
    tokio::time::sleep(Duration::from_millis(1500)).await;
    bed.pick(OTHER);
    drop(gate);
    assert_eq!(round.await.unwrap().unwrap(), 0);
    assert!(bed.notes().is_empty());
    assert!(ctx.hold_api.working.lock().await.is_empty());
    bed.first_pass(62).await;
    assert_eq!(bed.notes(), [OTHER]);
}

#[tokio::test]
async fn 選んだ録画のaiの失敗は三回で終える() {
    for mode in [Mode::Live, Mode::DryRun] {
        let bed = held(mode).await;
        bed.w.lock().unwrap().ai_ok = false;
        bed.pick(OTHER);
        for m in 61..67 {
            bed.first_pass(m).await;
            bed.rescue(m).await;
        }
        assert_eq!(bed.ai_calls(), 15, "{mode:?}");
        assert_eq!(
            bed.hold()[13],
            "AI の読み取りに 3 回失敗したため、メモを作れなかった"
        );
        assert!(bed.notes().is_empty());
    }
}

#[tokio::test]
async fn 読むだけのときは選んでもhubspotに書かない() {
    let bed = held(Mode::DryRun).await;
    bed.pick(OTHER);
    assert_eq!(bed.rescue(61).await, 0);
    bed.first_pass(62).await;
    bed.first_pass(63).await;
    assert!(bed.notes().is_empty());
    assert_eq!(bed.ai_calls(), 2, "一度だけ読む");
    let last = bed.w.lock().unwrap().rows(sheet::DRYRUN).pop().unwrap();
    assert_eq!(
        (last[6].as_str(), last[7].as_str()),
        ("ok(読むだけ)", OTHER)
    );
    assert_eq!(bed.hold()[13], "読むだけ: メモを hrhr_dryrun に出した");
}

// ─── 管理画面の API ─────────────────────────────

async fn inject(session: tower_sessions::Session, Json(v): Json<Value>) -> StatusCode {
    let set = |k, v: Value| {
        let s = session.clone();
        async move { s.insert(k, v).await.unwrap() }
    };
    set(crate::auth::SESSION_USER_KEY, v["email"].clone()).await;
    set(crate::auth::SESSION_LOGIN_METHOD_KEY, v["method"].clone()).await;
    StatusCode::NO_CONTENT
}

struct Web {
    app: Router,
}

impl Web {
    fn new(ctx: &Ctx) -> Self {
        let access = CrmAccess::from_list(&format!("{BOSS},{STAFF}"))
            .with_test_role(BOSS, CrmRole::Admin)
            .with_test_role(STAFF, CrmRole::Consultant);
        let state = Arc::new(crate::AppState {
            config: crate::config::AppConfig::from_env(),
            hw_db: None,
            indeed_db: None,
            turso_db: None,
            salesnow_db: None,
            scout_db: None,
            cache: crate::db::cache::AppCache::new(60, 10),
            rate_limiter: crate::auth::session::RateLimiter::new(50, 60),
            company_geo_cache: None,
            audit: None,
            google_oidc: None,
            crm_hubspot: None,
            hubspot: None,
        });
        let app = holds::router_with(access, Some(ctx.hold_api.clone()))
            .route("/__test/session", axum::routing::post(inject))
            .with_state(state)
            .layer(tower_sessions::SessionManagerLayer::new(
                tower_sessions::MemoryStore::default(),
            ));
        Self { app }
    }

    async fn login(&self, email: &str, method: &str) -> String {
        let req = Request::post("/__test/session")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({"email": email, "method": method}).to_string(),
            ))
            .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let c = res.headers()[header::SET_COOKIE].to_str().unwrap();
        c.split(';').next().unwrap().to_string()
    }

    async fn call(
        &self,
        cookie: &str,
        path: &str,
        body: Option<Value>,
        fetch: bool,
    ) -> (u16, Value) {
        let mut b = Request::builder()
            .method(if body.is_some() { "POST" } else { "GET" })
            .uri(format!("/api/admin/deal-note/holds{path}"))
            .header(header::COOKIE, cookie);
        if fetch {
            b = b.header("x-requested-with", "fetch");
        }
        let req = b
            .body(body.map_or(Body::empty(), |v| Body::from(v.to_string())))
            .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status().as_u16();
        let bytes = to_bytes(res.into_body(), 1 << 20).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }
}

#[tokio::test]
async fn 見るのも選ぶのも管理者だけで選んだ人と時刻が残る() {
    let bed = held(Mode::Live).await;
    let ctx = bed.ctx();
    ctx.load_holds().await.unwrap();
    ctx.refresh_hold_cands().await;
    let web = Web::new(&ctx);
    let google = crate::auth::LOGIN_METHOD_GOOGLE_OIDC;
    let boss = web.login(BOSS, google).await;
    let staff = web.login(STAFF, google).await;
    let password = web.login(BOSS, "password").await;
    let cands = format!("/candidates?uuid={UUID}");
    let body = json!({"uuid": UUID, "deal_id": OTHER});

    for (cookie, want) in [("", 401), (staff.as_str(), 403), (password.as_str(), 403)] {
        for (path, b) in [
            ("", None),
            (cands.as_str(), None),
            ("/pick", Some(body.clone())),
        ] {
            let (s, v) = web.call(cookie, path, b, true).await;
            assert_eq!(s, want, "{path} {v}");
            assert!(v.get("rows").is_none() && v.get("cands").is_none());
        }
    }
    let (s, _) = web.call(&boss, "/pick", Some(body.clone()), false).await;
    assert_eq!(s, 403, "画面からの操作だけ");
    assert_eq!(bed.hold()[8], "", "断った要求は何も書かない");

    let (s, v) = web.call(&boss, "", None, true).await;
    assert_eq!((s, v["rows"].as_array().unwrap().len()), (200, 1));
    let (_, v) = web.call(&boss, &cands, None, true).await;
    assert_eq!(v["cands"].as_array().unwrap().len(), 2);

    let (s, v) = web
        .call(
            &boss,
            "/pick",
            Some(json!({"uuid": UUID, "deal_id": "999"})),
            true,
        )
        .await;
    assert_eq!((s, v["error"].as_str()), (400, Some("not_candidate")));

    // 周回・拾い直しが処理している間は選べない
    ctx.hold_api.working.lock().await.insert(UUID.into());
    let (s, v) = web.call(&boss, "/pick", Some(body.clone()), true).await;
    assert_eq!((s, v["error"].as_str()), (409, Some("processing")));
    assert_eq!(bed.hold()[8], "");
    ctx.hold_api.working.lock().await.clear();

    let (s, v) = web.call(&boss, "/pick", Some(body.clone()), true).await;
    assert_eq!(s, 200, "{v}");
    let h = bed.hold();
    assert_eq!((h[8].as_str(), h[10].as_str()), (OTHER, BOSS));
    let at: DateTime<Utc> = h[11].parse().unwrap();
    assert!((Utc::now() - at).num_minutes() < 5);

    bed.first_pass(62).await;
    assert_eq!(bed.notes(), [OTHER]);
    let again = json!({"uuid": UUID, "deal_id": DEAL});
    let (s, v) = web.call(&boss, "/pick", Some(again), true).await;
    assert_eq!((s, v["error"].as_str()), (409, Some("already_applied")));
}

#[tokio::test]
async fn 選んだ取引への送信中に落ちてもメモは一つで選び直せない() {
    let bed = held(Mode::Live).await;
    bed.pick(OTHER);
    let created = {
        let mut w = bed.w.lock().unwrap();
        w.hang_after_create = true;
        w.created.clone()
    };
    let (ctx, at) = (bed.ctx(), bed.after(62));
    let task = tokio::spawn(async move { ctx.process_once(at, &Roster::default()).await });
    created.notified().await;
    task.abort();
    let _ = task.await;
    bed.w.lock().unwrap().hang_after_create = false;

    let ctx = bed.ctx();
    ctx.load_holds().await.unwrap();
    ctx.refresh_hold_cands().await;
    let web = Web::new(&ctx);
    let boss = web.login(BOSS, crate::auth::LOGIN_METHOD_GOOGLE_OIDC).await;
    let (s, v) = web
        .call(
            &boss,
            "/pick",
            Some(json!({"uuid": UUID, "deal_id": DEAL})),
            true,
        )
        .await;
    assert_eq!((s, v["error"].as_str()), (409, Some("note_sending")));

    bed.rescue(130).await;
    // 送信の予約は実際の時刻で待つので、周回も今より後の時刻で回す
    for m in [2, 4] {
        let at = Utc::now() + chrono::Duration::minutes(m);
        bed.ctx()
            .process_once(at, &Roster::default())
            .await
            .unwrap();
    }
    assert_eq!(bed.notes(), [OTHER]);
    assert_eq!(bed.hold()[13], "メモを作成した");
}
