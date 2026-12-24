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
    ctx.load_holds_for_test(bed.after(61)).await;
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
    ctx.load_holds_for_test(bed.after(61)).await;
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

// ─── 読むだけの間の選択・表を読めないとき ─────────────────────────────

const SECOND: &str = "rec-uuid-000002";

fn break_tab(bed: &Bed, tab: &str, broken: bool) {
    let mut w = bed.w.lock().unwrap();
    if broken {
        w.broken.insert(tab.into());
    } else {
        w.broken.remove(tab);
    }
}

#[tokio::test]
async fn 読むだけの間に選んだ分は書き込みに切り替えたら作られる() {
    // 切り替えた時点の行列 (状態, 回数) と done の状態。None は行列に行が無い
    for (queue, done) in [
        (Some(("", 0)), None),
        (Some(("hold:中", 0)), Some("hold:中")),
        (Some(("relink", 0)), Some("hold:中")),
        (Some(("no_vtt", 0)), Some("no_vtt")),
        (Some(("extract_failed", 3)), Some("extract_failed")),
        (None, None),
    ] {
        let mut bed = held(Mode::DryRun).await;
        bed.pick(OTHER);
        for m in [61, 62] {
            bed.first_pass(m).await;
        }
        let h = bed.hold();
        assert_eq!(h[8], OTHER, "選んだ内容は残る");
        assert_eq!(h[12], "", "まだ書いていないので済みにしない");
        assert!(!h[15].is_empty(), "試した時刻は残す");
        assert_eq!(h[13], "読むだけ: メモを hrhr_dryrun に出した");
        assert_eq!(bed.ai_calls(), 2, "試すのは一度だけ");
        assert!(bed.notes().is_empty());

        bed.mode = Mode::Live;
        {
            let mut w = bed.w.lock().unwrap();
            match queue {
                Some((st, n)) => w.put("'rec_queue'!F2", &[json!([st, n])]),
                None => w.tabs.get_mut(sheet::REC_QUEUE).unwrap().truncate(1),
            }
            if let Some(st) = done {
                let deal = if st == "hold:中" { "" } else { DEAL };
                let row = json!([UUID, deal, "", "", bed.day(), "", "", st, 3]);
                w.put("'done'!A2", &[row]);
            }
        }
        for m in 70..74 {
            bed.first_pass(m).await;
            bed.rescue(m).await;
        }
        bed.rescue(140).await;
        assert_eq!(bed.notes(), [OTHER], "{queue:?} {done:?}");
        let h = bed.hold();
        assert!(!h[12].is_empty());
        assert_eq!(h[13], "メモを作成した");
    }
}

#[tokio::test]
async fn 読むだけの間に選んでも先にできていたメモに重ねない() {
    let mut bed = held(Mode::DryRun).await;
    bed.pick(OTHER);
    bed.first_pass(61).await;
    bed.mode = Mode::Live;
    {
        let mut w = bed.w.lock().unwrap();
        w.put("'rec_queue'!F2", &[json!(["ok", 0])]);
        let row = json!([UUID, DEAL, "", "77", bed.day(), "", "", "ok", 0]);
        w.put("'done'!A2", &[row]);
    }
    bed.first_pass(70).await;
    bed.rescue(140).await;
    assert!(bed.notes().is_empty());
    let h = bed.hold();
    assert!(!h[12].is_empty());
    assert_eq!(h[13], "選ぶ前に自動で処理した: メモを作成した");
}

#[tokio::test]
async fn 読むだけの間は何度でも選び直せる() {
    let mut bed = held(Mode::DryRun).await;
    let ctx = bed.ctx();
    ctx.load_holds_for_test(bed.after(61)).await;
    let web = Web::new(&ctx);
    let boss = web.login(BOSS, crate::auth::LOGIN_METHOD_GOOGLE_OIDC).await;
    for id in [json!(DEAL), Value::Null, json!(OTHER)] {
        let body = json!({"uuid": UUID, "deal_id": id});
        let (s, v) = web.call(&boss, "/pick", Some(body), true).await;
        assert_eq!(s, 200, "{id} {v}");
        assert_eq!(bed.hold()[15], "", "選び直したら試し直す");
        bed.first_pass(62).await;
        bed.first_pass(63).await;
        assert_eq!(bed.hold()[12], "");
    }
    let (_, v) = web.call(&boss, "", None, true).await;
    assert_ne!(v["rows"][0]["dry_at"], "");
    bed.mode = Mode::Live;
    bed.first_pass(70).await;
    assert_eq!(bed.notes(), [OTHER]);

    // 「付けない」は、書き込みに切り替わったら確定する
    let mut bed = held(Mode::DryRun).await;
    bed.pick(holds::PICK_NONE);
    bed.first_pass(61).await;
    assert_eq!(bed.hold()[12], "");
    bed.mode = Mode::Live;
    bed.first_pass(70).await;
    bed.rescue(140).await;
    assert_eq!(bed.hold()[13], "付けない (人が選んだ)");
    assert!(bed.notes().is_empty());
}

#[tokio::test]
async fn 対応表を読めない回は選んだ内容も候補もそのままで後でやり直す() {
    for empty in [false, true] {
        for mode in [Mode::Live, Mode::DryRun] {
            let bed = held(mode).await;
            let ctx = bed.ctx();
            ctx.load_holds_for_test(bed.after(61)).await;
            let web = Web::new(&ctx);
            let boss = web.login(BOSS, crate::auth::LOGIN_METHOD_GOOGLE_OIDC).await;
            bed.pick(OTHER);
            let table = bed.w.lock().unwrap().tabs[sheet::MAPPING].clone();
            if empty {
                let mut w = bed.w.lock().unwrap();
                w.tabs.get_mut(sheet::MAPPING).unwrap().truncate(1);
            } else {
                break_tab(&bed, sheet::MAPPING, true);
            }
            let roster = Roster::default();
            ctx.process_once(bed.after(62), &roster).await.unwrap();
            let h = bed.hold();
            assert_eq!((h[8].as_str(), h[12].as_str()), (OTHER, ""), "{mode:?}");
            assert_eq!((h[13].as_str(), h[15].as_str()), ("", ""));
            let cands = format!("/candidates?uuid={UUID}");
            let (_, v) = web.call(&boss, &cands, None, true).await;
            assert_eq!(v["cands"].as_array().unwrap().len(), 2, "候補は前のまま");
            assert!(ctx.hold_api.working.lock().await.is_empty());
            assert!(ctx.inflight.lock().await.is_empty());

            break_tab(&bed, sheet::MAPPING, false);
            let mut w = bed.w.lock().unwrap();
            w.tabs.insert(sheet::MAPPING.into(), table);
            drop(w);
            ctx.process_once(bed.after(63), &roster).await.unwrap();
            if mode == Mode::Live {
                assert_eq!(bed.notes(), [OTHER]);
            } else {
                assert_eq!(bed.hold()[13], "読むだけ: メモを hrhr_dryrun に出した");
            }
        }
    }
}

#[tokio::test]
async fn 選んだ取引が候補から外れたら未選択に戻り選び直せる() {
    for mode in [Mode::Live, Mode::DryRun] {
        let bed = held(mode).await;
        bed.pick(OTHER);
        bed.w
            .lock()
            .unwrap()
            .put("'mapping'!E3", &[json!(["900000555"])]);
        let ctx = bed.ctx();
        let roster = Roster::default();
        ctx.process_once(bed.after(62), &roster).await.unwrap();
        let h = bed.hold();
        assert_eq!((h[8].as_str(), h[12].as_str()), ("", ""), "{mode:?}");
        assert!(h[13].contains("候補から外れて"), "{}", h[13]);
        assert!(bed.notes().is_empty());

        let web = Web::new(&ctx);
        let boss = web.login(BOSS, crate::auth::LOGIN_METHOD_GOOGLE_OIDC).await;
        let body = json!({"uuid": UUID, "deal_id": DEAL});
        let (s, v) = web.call(&boss, "/pick", Some(body), true).await;
        assert_eq!(s, 200, "{v}");
        ctx.process_once(bed.after(63), &roster).await.unwrap();
        if mode == Mode::Live {
            assert_eq!(bed.notes(), [DEAL]);
            assert_eq!(bed.hold()[13], "メモを作成した");
        } else {
            assert_eq!(bed.hold()[13], "読むだけ: メモを hrhr_dryrun に出した");
        }
    }
}

#[tokio::test]
async fn 選ぶタブを読めなくても保留になったことの無い録画は処理する() {
    let bed = held(Mode::Live).await;
    bed.pick(OTHER);
    // 人が選んだことを知らずに自動で付けてしまわないか (朝の見直しで戻され、手がかりもある形)
    {
        let day = bed.day();
        let mut w = bed.w.lock().unwrap();
        w.put("'rec_queue'!F2", &[json!(["relink", 0])]);
        w.put("'mapping'!C2", &[json!([day])]);
        w.put("'mapping'!K2", &[json!(["15:00"])]);
        let row = json!([
            "333",
            "株式会社見本",
            day,
            "p1",
            "900000002",
            "",
            "",
            "",
            "9",
            "s1",
            "15:00"
        ]);
        w.put("'mapping'!A4", &[row]);
        w.deals.insert(
            "333".into(),
            json!({"dealname": "株式会社見本", "scheduled_business_meeting_date": day, "jikan": "15:00",
                "pipeline": "p1", "dealstage": "s1", "hubspot_owner_id": "9"}),
        );
    }
    bed.add_recording(SECOND, "900000002", "見本様");
    break_tab(&bed, holds::TAB, true);
    let _ = bed
        .ctx()
        .process_once(bed.after(62), &Roster::default())
        .await;
    let done = |u: &str| {
        let rows = bed.w.lock().unwrap().rows(sheet::DONE);
        rows.into_iter().find(|r| r[0] == u).map(|r| r[7].clone())
    };
    assert_eq!(done(SECOND).as_deref(), Some("no_vtt"), "新しい録画は進む");
    assert_eq!(
        done(UUID).as_deref(),
        Some("hold:中"),
        "保留の録画は触らない"
    );

    // 拾い直しも、保留だった録画だけを見送る
    bed.rescue(63).await;
    break_tab(&bed, holds::TAB, false);
    bed.rescue(64).await;
    break_tab(&bed, holds::TAB, true);
    bed.transcript(SECOND);
    let _ = bed
        .ctx()
        .rescue_round(bed.after(130), &Roster::default())
        .await;
    assert_eq!(bed.notes(), ["333"]);

    break_tab(&bed, holds::TAB, false);
    bed.first_pass(131).await;
    assert_eq!(bed.notes(), ["333", OTHER]);
}

#[tokio::test]
async fn タブを読めない間に保留になった録画は後から一覧に足す() {
    let bed = held(Mode::Live).await;
    bed.add_recording(SECOND, "900000001", "商談");
    let ctx = bed.ctx();
    let roster = Roster::default();
    break_tab(&bed, holds::TAB, true);
    let _ = ctx.process_once(bed.after(62), &roster).await;
    assert_eq!(bed.w.lock().unwrap().rows(holds::TAB).len(), 1);
    break_tab(&bed, holds::TAB, false);
    for m in [63, 64] {
        ctx.process_once(bed.after(m), &roster).await.unwrap();
    }
    let rows = bed.w.lock().unwrap().rows(holds::TAB);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1][0], SECOND);
}

#[tokio::test]
async fn 社外の参加者の名前は三十日で消す() {
    let bed = held(Mode::Live).await;
    let set = |days: i64| {
        let at = (bed.now - chrono::Duration::days(days)).to_rfc3339();
        let mut w = bed.w.lock().unwrap();
        w.put(&format!("'{}'!F2", holds::TAB), &[json!(["架空 太郎"])]);
        w.put(&format!("'{}'!H2", holds::TAB), &[json!([at])]);
    };
    set(29);
    bed.first_pass(0).await;
    assert_eq!(bed.hold()[5], "架空 太郎");
    set(31);
    bed.first_pass(0).await;
    let h = bed.hold();
    assert_eq!(h[5], "");
    assert_eq!((h[0].as_str(), h[8].as_str()), (UUID, ""), "ほかは残す");
}

impl Ctx {
    async fn load_holds_for_test(&self, now: DateTime<Utc>) {
        self.load_holds(now).await.unwrap();
        self.refresh_hold_cands().await;
    }
}
