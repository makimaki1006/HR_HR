//! `GET /api/crm/call-queue` の結合テスト (偽 HubSpot。本物の HubSpot は呼ばない)。
//!
//! 偽 HubSpot は Search の応答を「何回目の呼び出しか」で出し分け、受け取った本文と呼び出し順を記録する。
//! 絞り込み条件の正しさは **Search に送った本文** (filterGroups / sorts / after) で検証する。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::{
    body::Body,
    extract::{Path, RawQuery, State},
    http::{header, Request, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use chrono::{DateTime, TimeZone, Utc};
use serde_json::{json, Value};
use tower::ServiceExt;
use tower_sessions::{MemoryStore, Session, SessionManagerLayer};

use super::call_queue::{jst_today_ms, CallQueueState};
use super::rbac::{CrmAccess, CrmRole};
use crate::config::AppConfig;
use crate::db::cache::AppCache;
use crate::hubspot::{ClientOptions, HubSpotClient};
use crate::AppState;

type Shared<T> = Arc<Mutex<T>>;

const HUBSPOT_TOKEN: &str = "test-token-XYZ";
const UPSTREAM_SECRET: &str = "UPSTREAM-SECRET-BODY";
const ADMIN: &str = "admin@f-a-c.co.jp";
const BPO: &str = "bpo@f-a-c.co.jp";
const OUTSIDER: &str = "outsider@f-a-c.co.jp";
const BPO_OWNER_ID: &str = "111";
const PIPELINE: &str = "753186575";
const UNPROCESSED: &str = "1095387442";
const FUZAI: &str = "1095387445"; // 不在 (次回架電日が来たら出す)
const KEY: [u8; 32] = [7u8; 32];

fn now_default() -> DateTime<Utc> {
    // JST 2026-10-05 12:00
    Utc.with_ymd_and_hms(2026, 10, 5, 3, 0, 0).unwrap()
}

fn midnight_utc_ms(y: i32, m: u32, d: u32) -> i64 {
    Utc.with_ymd_and_hms(y, m, d, 0, 0, 0)
        .unwrap()
        .timestamp_millis()
}

// ---------------------------------------------------------------------------
// 偽 HubSpot
// ---------------------------------------------------------------------------

type SearchFn = Box<dyn Fn(&Value, usize) -> (u16, Value) + Send + Sync>;
type Props = Vec<(String, Option<String>)>;
/// 関連の 1 件 (toObjectId, label)
type Target = (u64, Option<String>);

struct FakeHs {
    search: SearchFn,
    search_delay: Duration,
    search_calls: usize,
    /// 件数だけを数える Search (limit 1・hs_object_id だけ) への応答の total。None なら 500
    count_total: Option<u64>,
    objects: HashMap<(String, String), Props>,
    /// (from, to, id) → [(toObjectId, label)]
    assocs: HashMap<(String, String, String), Vec<Target>>,
    assoc_fail: Option<u16>,
    batch_fail: HashMap<String, u16>,
    archived: HashSet<(String, String)>,
    owners: HashMap<String, String>,
    owners_fail: Option<u16>,
    /// 一覧 (email 指定なし) の (archived, after) → 応答本文。無ければ空の 1 ページ
    owner_list: HashMap<(bool, String), Value>,
    owner_list_delay: Duration,
    /// None なら pipelines API を 500 にする
    stages: Option<Vec<(String, String)>>,
    /// bpo_リクロジの後ろに足すパイプライン定義 (HubSpot の応答の形)
    extra_pipelines: Vec<Value>,
    /// (method + path, body)
    log: Vec<(String, String)>,
}

impl FakeHs {
    fn new() -> Self {
        Self {
            search: Box::new(|_, _| (200, json!({"results": [], "total": 0}))),
            search_delay: Duration::ZERO,
            search_calls: 0,
            count_total: Some(0),
            objects: HashMap::new(),
            assocs: HashMap::new(),
            assoc_fail: None,
            batch_fail: HashMap::new(),
            archived: HashSet::new(),
            owners: HashMap::from([(BPO.to_string(), BPO_OWNER_ID.to_string())]),
            owners_fail: None,
            owner_list: HashMap::new(),
            owner_list_delay: Duration::ZERO,
            stages: Some(vec![
                (UNPROCESSED.to_string(), "未済".to_string()),
                (FUZAI.to_string(), "不在".to_string()),
            ]),
            extra_pipelines: Vec::new(),
            log: Vec::new(),
        }
    }
    /// n 回目の Search に n 番目のページを返す (足りなければ最後のページ)
    fn pages(mut self, pages: Vec<Page>) -> Self {
        self.search = Box::new(move |_, i| {
            let p = pages.get(i).or(pages.last()).expect("page");
            (200, p.json())
        });
        self
    }
    fn page(self, p: Page) -> Self {
        self.pages(vec![p])
    }
    fn contact(&mut self, id: &str, props: &[(&str, &str)]) {
        self.put("contacts", id, props);
    }
    fn company(&mut self, id: &str, props: &[(&str, &str)]) {
        self.put("companies", id, props);
    }
    fn put(&mut self, o: &str, id: &str, props: &[(&str, &str)]) {
        self.objects.insert(
            (o.to_string(), id.to_string()),
            props
                .iter()
                .map(|(k, v)| (k.to_string(), Some(v.to_string())))
                .collect(),
        );
    }
    fn link(&mut self, deal: &str, to: &str, targets: &[(u64, Option<&str>)]) {
        self.assocs.insert(
            ("deals".into(), to.into(), deal.into()),
            targets
                .iter()
                .map(|(i, l)| (*i, l.map(str::to_string)))
                .collect(),
        );
    }
    fn calls(&self) -> Vec<String> {
        self.log.iter().map(|(c, _)| c.clone()).collect()
    }
    fn count(&self, needle: &str) -> usize {
        self.log.iter().filter(|(c, _)| c.contains(needle)).count()
    }
    fn search_bodies(&self) -> Vec<Value> {
        self.log
            .iter()
            .filter(|(c, _)| c.ends_with("/deals/search"))
            .map(|(_, b)| serde_json::from_str(b).unwrap())
            .collect()
    }
}

/// Search の 1 ページ分
#[derive(Clone)]
struct Page {
    deals: Vec<Deal>,
    total: u64,
    next_after: Option<String>,
}

impl Page {
    fn new(deals: Vec<Deal>) -> Self {
        let total = deals.len() as u64;
        Self {
            deals,
            total,
            next_after: None,
        }
    }
    fn total(mut self, t: u64) -> Self {
        self.total = t;
        self
    }
    fn next(mut self, a: &str) -> Self {
        self.next_after = Some(a.to_string());
        self
    }
    fn json(&self) -> Value {
        let mut v = json!({
            "total": self.total,
            "results": self.deals.iter().map(Deal::json).collect::<Vec<_>>(),
        });
        if let Some(a) = &self.next_after {
            v["paging"] = json!({"next": {"after": a}});
        }
        v
    }
}

#[derive(Clone)]
struct Deal {
    id: String,
    props: Props,
    archived: bool,
}

impl Deal {
    fn new(id: &str, stage: &str) -> Self {
        let mut d = Self {
            id: id.to_string(),
            props: vec![],
            archived: false,
        };
        d.set("dealname", &format!("取引{id}"));
        d.set("dealstage", stage);
        d.set("pipeline", PIPELINE);
        d.set("hubspot_owner_id", BPO_OWNER_ID);
        d.set("bpo_29", &format!("03-0000-{id:0>4}"));
        d
    }
    fn set(&mut self, k: &str, v: &str) -> &mut Self {
        self.props.retain(|(x, _)| x != k);
        self.props.push((k.to_string(), Some(v.to_string())));
        self
    }
    fn unset(&mut self, k: &str) -> &mut Self {
        self.props.retain(|(x, _)| x != k);
        self
    }
    fn p(mut self, k: &str, v: &str) -> Self {
        self.set(k, v);
        self
    }
    fn json(&self) -> Value {
        let mut m = serde_json::Map::new();
        for (k, v) in &self.props {
            m.insert(k.clone(), v.clone().map_or(Value::Null, Value::String));
        }
        json!({"id": self.id, "properties": m, "archived": self.archived,
               "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z"})
    }
}

async fn hs_search(
    State(st): State<Shared<FakeHs>>,
    Path(o): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let (status, v, delay) = {
        let mut s = st.lock().unwrap();
        // 件数だけを数える Search は別に記録し、ページの順番 (pages) を消費しない
        if body["limit"] == 1 && body["properties"] == json!(["hs_object_id"]) {
            s.log.push((
                format!("POST /crm/v3/objects/{o}/search#count"),
                body.to_string(),
            ));
            return match s.count_total {
                Some(t) => Json(json!({"results": [], "total": t})).into_response(),
                None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            };
        }
        s.log
            .push((format!("POST /crm/v3/objects/{o}/search"), body.to_string()));
        let i = s.search_calls;
        s.search_calls += 1;
        let (status, v) = (s.search)(&body, i);
        (status, v, s.search_delay)
    };
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    if status == 429 {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", "0")],
            UPSTREAM_SECRET,
        )
            .into_response();
    }
    (StatusCode::from_u16(status).unwrap(), Json(v)).into_response()
}

async fn hs_batch_read(
    State(st): State<Shared<FakeHs>>,
    Path(o): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let mut s = st.lock().unwrap();
    s.log.push((
        format!("POST /crm/v3/objects/{o}/batch/read"),
        body.to_string(),
    ));
    if let Some(code) = s.batch_fail.get(&o) {
        return (StatusCode::from_u16(*code).unwrap(), UPSTREAM_SECRET).into_response();
    }
    let results: Vec<Value> = body["inputs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| {
            let id = i["id"].as_str().unwrap().to_string();
            let props = s.objects.get(&(o.clone(), id.clone()))?;
            let mut m = serde_json::Map::new();
            for (k, v) in props {
                m.insert(k.clone(), v.clone().map_or(Value::Null, Value::String));
            }
            Some(json!({"id": id, "properties": m,
                        "archived": s.archived.contains(&(o.clone(), id))}))
        })
        .collect();
    if results.is_empty() {
        // 全 ID が見つからないときの 207 (results 無し・errors のみ)
        return (
            StatusCode::MULTI_STATUS,
            Json(json!({"status": "COMPLETE", "errors": [{"category": "OBJECT_NOT_FOUND"}]})),
        )
            .into_response();
    }
    Json(json!({"status": "COMPLETE", "results": results})).into_response()
}

async fn hs_assoc(
    State(st): State<Shared<FakeHs>>,
    Path((from, to)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Response {
    let mut s = st.lock().unwrap();
    s.log.push((
        format!("POST /crm/v4/associations/{from}/{to}/batch/read"),
        body.to_string(),
    ));
    if let Some(code) = s.assoc_fail {
        return (StatusCode::from_u16(code).unwrap(), UPSTREAM_SECRET).into_response();
    }
    let results: Vec<Value> = body["inputs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| {
            let id = i["id"].as_str().unwrap().to_string();
            let targets = s.assocs.get(&(from.clone(), to.clone(), id.clone()))?;
            if targets.is_empty() {
                return None;
            }
            let to_list: Vec<Value> = targets
                .iter()
                .map(|(t, l)| {
                    json!({"toObjectId": t,
                           "associationTypes": [{"category": "USER_DEFINED", "typeId": 1, "label": l}]})
                })
                .collect();
            Some(json!({"from": {"id": id}, "to": to_list}))
        })
        .collect();
    // 関連の無い ID は、本物と同じく「関連なし」の印を返す
    let none: Vec<Value> = body["inputs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["id"].as_str())
        .filter(|id| {
            s.assocs
                .get(&(from.clone(), to.clone(), id.to_string()))
                .is_none_or(Vec::is_empty)
        })
        .map(|id| json!({"subCategory": "crm.associations.NO_ASSOCIATIONS_FOUND", "context": {"fromObjectId": [id]}}))
        .collect();
    if none.is_empty() {
        return Json(json!({"status": "COMPLETE", "results": results})).into_response();
    }
    Json(json!({"status": "COMPLETE", "results": results, "errors": none})).into_response()
}

async fn hs_owners(State(st): State<Shared<FakeHs>>, RawQuery(q): RawQuery) -> Response {
    let url = reqwest::Url::parse(&format!("http://x/?{}", q.clone().unwrap_or_default())).unwrap();
    let qp = |name: &str| {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };
    // ロックは await をまたがない (ブロックで閉じる)
    let (fail, list, delay) = {
        let mut s = st.lock().unwrap();
        s.log.push((
            "GET /crm/v3/owners".to_string(),
            q.clone().unwrap_or_default(),
        ));
        let list = if qp("email").is_none() {
            let key = (
                qp("archived").as_deref() == Some("true"),
                qp("after").unwrap_or_default(),
            );
            Some(
                s.owner_list
                    .get(&key)
                    .cloned()
                    .unwrap_or(json!({"results": []})),
            )
        } else {
            None
        };
        (s.owners_fail, list, s.owner_list_delay)
    };
    if let Some(code) = fail {
        return (StatusCode::from_u16(code).unwrap(), UPSTREAM_SECRET).into_response();
    }
    if let Some(body) = list {
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        return Json(body).into_response();
    }
    let email = qp("email").unwrap_or_default();
    let results: Vec<Value> = st
        .lock()
        .unwrap()
        .owners
        .get(&email)
        .map(|id| vec![json!({"id": id, "email": email, "archived": false})])
        .unwrap_or_default();
    Json(json!({"results": results})).into_response()
}

async fn hs_pipelines(State(st): State<Shared<FakeHs>>) -> Response {
    let mut s = st.lock().unwrap();
    s.log
        .push(("GET /crm/v3/pipelines/deals".to_string(), String::new()));
    match &s.stages {
        None => (StatusCode::INTERNAL_SERVER_ERROR, UPSTREAM_SECRET).into_response(),
        Some(stages) => {
            let mut results = vec![json!({
                "id": PIPELINE, "label": "bpo_リクロジ", "displayOrder": 0,
                "stages": stages.iter().enumerate().map(|(i, (id, label))|
                    json!({"id": id, "label": label, "displayOrder": i})).collect::<Vec<_>>()
            })];
            results.extend(s.extra_pipelines.iter().cloned());
            Json(json!({ "results": results })).into_response()
        }
    }
}

async fn spawn(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    format!("http://{addr}")
}

async fn start_hs(fake: FakeHs) -> (Arc<HubSpotClient>, Shared<FakeHs>) {
    let st = Arc::new(Mutex::new(fake));
    let base = spawn(
        Router::new()
            .route("/crm/v3/objects/{o}/search", post(hs_search))
            .route("/crm/v3/objects/{o}/batch/read", post(hs_batch_read))
            .route(
                "/crm/v4/associations/{from}/{to}/batch/read",
                post(hs_assoc),
            )
            .route("/crm/v3/owners", get(hs_owners))
            .route("/crm/v3/pipelines/deals", get(hs_pipelines))
            .route("/crm/v3/properties/{o}/groups", get(|| async { Json(json!({"results":[{"name":"dealinfo","label":"取引","displayOrder":0}]})) }))
            .route("/crm/v3/properties/{o}", get(|| async { Json(json!({"results":[{"name":"amount","label":"金額","type":"number","fieldType":"number","groupName":"dealinfo"},{"name":"dealname","label":"案件名","type":"string","fieldType":"text","groupName":"dealinfo"},{ "name":"sample_date","label":"架空日付","type":"date","fieldType":"date","groupName":"dealinfo"},{"name":"sample_multi","label":"架空複数選択","type":"enumeration","fieldType":"checkbox","groupName":"dealinfo"},{"name":"sample_json","label":"架空構造","type":"json","fieldType":"text","groupName":"dealinfo"},{"name":"dealstage","label":"取引ステージ","type":"enumeration","fieldType":"select","groupName":"dealinfo","options":[{"label":"全パイプライン混在","value":"mixed-other-pipeline","hidden":false}]},{"name":"hubspot_owner_id","label":"案件担当者","type":"enumeration","fieldType":"select","groupName":"dealinfo","externalOptions":true,"referencedObjectType":"OWNER","options":[]}]})) }))
            .with_state(st.clone()),
    )
    .await;
    let client = HubSpotClient::new(
        HUBSPOT_TOKEN.into(),
        &base,
        ClientOptions {
            timeout: Duration::from_millis(600),
            max_retries: 0,
            retry_base_delay: Duration::from_millis(1),
            search_min_interval: Duration::from_millis(1),
            rate_limited_min_wait: Duration::from_millis(1),
        },
    )
    .unwrap();
    (Arc::new(client), st)
}

// ---------------------------------------------------------------------------
// アプリ
// ---------------------------------------------------------------------------

fn test_config() -> AppConfig {
    AppConfig {
        port: 0,
        auth_password: "internal-pass".to_string(),
        auth_password_hash: String::new(),
        external_passwords: Vec::new(),
        allowed_domains: vec!["f-a-c.co.jp".to_string()],
        allowed_domains_extra: Vec::new(),
        password_login_emails: Vec::new(),
        hellowork_db_path: String::new(),
        hellowork_db_enabled: false,
        consulting_testers: Default::default(),
        flow_writers: Default::default(),
        indeed_db_path: String::new(),
        cache_ttl_secs: 60,
        cache_max_entries: 10,
        rate_limit_max_attempts: 50,
        rate_limit_lockout_secs: 60,
        audit_turso_url: String::new(),
        audit_turso_token: String::new(),
        audit_ip_salt: String::new(),
        admin_emails: vec![ADMIN.to_string()],
        turso_external_url: String::new(),
        turso_external_token: String::new(),
        salesnow_turso_url: String::new(),
        salesnow_turso_token: String::new(),
        scout_turso_url: String::new(),
        scout_turso_token: String::new(),
    }
}

fn test_state(hubspot: Option<Arc<HubSpotClient>>) -> Arc<AppState> {
    Arc::new(AppState {
        config: test_config(),
        hw_db: None,
        indeed_db: None,
        turso_db: None,
        salesnow_db: None,
        scout_db: None,
        cache: AppCache::new(60, 10),
        rate_limiter: crate::auth::session::RateLimiter::new(50, 60),
        company_geo_cache: None,
        audit: None,
        google_oidc: None,
        crm_hubspot: None,
        hubspot,
    })
}

async fn inject_session(session: Session, Json(v): Json<Value>) -> StatusCode {
    session
        .insert(crate::auth::SESSION_USER_KEY, v["email"].as_str().unwrap())
        .await
        .unwrap();
    session
        .insert(
            crate::auth::SESSION_LOGIN_METHOD_KEY,
            v["login_method"].as_str().unwrap(),
        )
        .await
        .unwrap();
    StatusCode::NO_CONTENT
}

fn make_app(state: Arc<AppState>, now: DateTime<Utc>) -> Router {
    Router::new()
        .merge(super::routes::router_with_queue(
            CrmAccess::from_list(&format!("{ADMIN},{BPO}"))
                .with_test_role(ADMIN, CrmRole::Admin)
                .with_test_role(BPO, CrmRole::Bpo),
            CallQueueState::for_test(KEY, now),
        ))
        .route("/__test/session", post(inject_session))
        .with_state(state)
        .layer(SessionManagerLayer::new(MemoryStore::default()))
}

async fn login(app: &Router, email: &str, method: &str) -> String {
    let resp = app
        .clone()
        .oneshot(
            Request::post("/__test/session")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"email": email, "login_method": method}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    resp.headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().to_string())
        .find(|c| c.starts_with("id="))
        .map(|c| c.split(';').next().unwrap().to_string())
        .expect("cookie")
}

struct Env {
    app: Router,
    hs: Shared<FakeHs>,
    admin: String,
    bpo: String,
}

async fn env(fake: FakeHs) -> Env {
    env_at(fake, now_default()).await
}

async fn env_at(fake: FakeHs, now: DateTime<Utc>) -> Env {
    let (client, hs) = start_hs(fake).await;
    let app = make_app(test_state(Some(client)), now);
    let admin = login(&app, ADMIN, "google_oidc").await;
    let bpo = login(&app, BPO, "google_oidc").await;
    Env {
        app,
        hs,
        admin,
        bpo,
    }
}

async fn get_raw(app: &Router, uri: &str, cookie: Option<&str>) -> (StatusCode, String, Value) {
    let mut b = Request::builder().uri(uri);
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    let resp = app
        .clone()
        .oneshot(b.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let cc = resp
        .headers()
        .get(header::CACHE_CONTROL)
        .map(|v| v.to_str().unwrap().to_string())
        .unwrap_or_default();
    let bytes = http_body_util::BodyExt::collect(resp.into_body())
        .await
        .unwrap()
        .to_bytes();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    let v: Value = serde_json::from_str(&text).unwrap_or_else(|_| panic!("not json: {text}"));
    // 秘密が応答に出ないこと (全テスト共通)
    assert!(!text.contains(HUBSPOT_TOKEN), "token leaked: {text}");
    assert!(
        !text.contains(UPSTREAM_SECRET),
        "upstream body leaked: {text}"
    );
    (status, cc, v)
}

impl Env {
    async fn admin_get(&self, q: &str) -> (StatusCode, Value) {
        let (s, cc, v) = get_raw(
            &self.app,
            &format!("/api/crm/call-queue{q}"),
            Some(&self.admin),
        )
        .await;
        assert_eq!(cc, "no-store");
        (s, v)
    }
    async fn bpo_get(&self, q: &str) -> (StatusCode, Value) {
        let (s, _, v) = get_raw(
            &self.app,
            &format!("/api/crm/call-queue{q}"),
            Some(&self.bpo),
        )
        .await;
        (s, v)
    }
    fn calls(&self) -> Vec<String> {
        self.hs.lock().unwrap().calls()
    }
    fn count(&self, n: &str) -> usize {
        self.hs.lock().unwrap().count(n)
    }
    fn searches(&self) -> Vec<Value> {
        self.hs.lock().unwrap().search_bodies()
    }
}

fn groups(body: &Value) -> Vec<Value> {
    body["filterGroups"].as_array().unwrap().clone()
}

fn flt(g: &Value, prop: &str) -> Option<Value> {
    g["filters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["propertyName"] == prop)
        .cloned()
}

fn ids(v: &Value) -> Vec<String> {
    v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["deal_id"].as_str().unwrap().to_string())
        .collect()
}

fn kind(v: &Value) -> Option<&str> {
    v["error_kind"].as_str()
}

/// 関連つきの標準データ: Deal d に Contact (100+d) と Company (200+d) を付ける
fn with_relations(f: &mut FakeHs, deal_ids: &[&str]) {
    for d in deal_ids {
        let n: u64 = d.parse().unwrap();
        f.contact(
            &(100 + n).to_string(),
            &[
                ("firstname", "太郎"),
                ("lastname", "山田"),
                ("phone", "03-1111-0000"),
                ("jobtitle", "店長"),
            ],
        );
        f.company(
            &(200 + n).to_string(),
            &[("name", "株式会社テスト"), ("phone", "03-9999-0000")],
        );
        f.link(d, "contacts", &[(100 + n, None)]);
        f.link(d, "companies", &[(200 + n, None)]);
    }
}

// ---------------------------------------------------------------------------
// 認可: HubSpot を 1 回も呼ばない
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn 権限なしは_hubspot_を呼ばない() {
    let e = env(FakeHs::new().page(Page::new(vec![Deal::new("1", UNPROCESSED)]))).await;
    // 未ログイン
    let (s, _, v) = get_raw(&e.app, "/api/crm/call-queue", None).await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::UNAUTHORIZED, Some("login_required"))
    );
    // パスワードログイン
    let c = login(&e.app, ADMIN, "password_internal").await;
    let (s, _, v) = get_raw(&e.app, "/api/crm/call-queue", Some(&c)).await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::FORBIDDEN, Some("google_login_required"))
    );
    // 許可リスト外
    let c = login(&e.app, OUTSIDER, "google_oidc").await;
    let (s, _, v) = get_raw(&e.app, "/api/crm/call-queue", Some(&c)).await;
    assert_eq!((s, kind(&v)), (StatusCode::FORBIDDEN, Some("forbidden")));
    assert!(e.calls().is_empty(), "HubSpot を呼んだ: {:?}", e.calls());
}

#[tokio::test(flavor = "multi_thread")]
async fn hubspot_未設定は_503_で認可の後() {
    let app = make_app(test_state(None), now_default());
    let c = login(&app, ADMIN, "google_oidc").await;
    let (s, _, v) = get_raw(&app, "/api/crm/call-queue", Some(&c)).await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::SERVICE_UNAVAILABLE, Some("not_configured"))
    );
    let (s, _, v) = get_raw(&app, "/api/crm/call-queue", None).await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::UNAUTHORIZED, Some("login_required"))
    );
}

// ---------------------------------------------------------------------------
// クエリの検証 (不正は 400。HubSpot を呼ばない)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn 不正なクエリは_400_で_hubspot_を呼ばない() {
    let e = env(FakeHs::new()).await;
    let long_q = "あ".repeat(101);
    let cases = [
        "?limit=0".to_string(),
        "?limit=51".to_string(),
        "?limit=abc".to_string(),
        "?sort=bogus".to_string(),
        "?sort=".to_string(),
        "?due=tomorrow".to_string(),
        "?stage=999".to_string(),
        "?stage=1095457875".to_string(), // 除外ステージ (アポ日確定)
        "?stage=1095457878".to_string(), // 架電禁止
        "?stage=1325086466".to_string(), // 商談実施処理
        "?owner=abc".to_string(),
        "?owner=123456789012345678901".to_string(),
        "?foo=1".to_string(),
        format!("?q={long_q}"),
    ];
    for q in cases {
        let (s, v) = e.admin_get(&q).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{q}");
        assert_eq!(v["error_kind"], "invalid_param", "{q}");
    }
    assert!(e.calls().is_empty(), "{:?}", e.calls());
    // q はちょうど 100 文字なら通る
    let (s, _) = e.admin_get(&format!("?q={}", "あ".repeat(100))).await;
    assert_eq!(s, StatusCode::OK);
}

// ---------------------------------------------------------------------------
// 0 件・通常・呼び出し回数
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn ゼロ件はエラーにせず空で返す() {
    let e = env(FakeHs::new()).await;
    let (s, v) = e.admin_get("").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["items"], json!([]));
    assert_eq!(v["next_cursor"], Value::Null);
    assert_eq!(v["total"], 0);
    assert_eq!(v["truncated"], false);
    assert_eq!(v["partial"]["missing_contacts"], 0);
    // 既定の並びは 3 つの段階 (次回日が来た / 未架電 / 最終架電日順)。全部空なので 3 回 Search して終わる。
    // 関連の呼び出しは行わない。パイプライン定義 (表に無いステージの数え上げ用。5 分キャッシュ) だけ読む
    let c = e.calls();
    assert_eq!(c.len(), 4, "{c:?}");
    assert_eq!(
        c.iter().filter(|x| x.ends_with("/deals/search")).count(),
        3,
        "{c:?}"
    );
    assert_eq!(
        c.iter()
            .filter(|x| x.as_str() == "GET /crm/v3/pipelines/deals")
            .count(),
        1,
        "{c:?}"
    );
    assert_eq!(v["partial"]["unknown_stages"], 0);
    // 2 回目はキャッシュを使う
    let (s, _) = e.admin_get("").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(e.count("/crm/v3/pipelines/deals"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn 通常の_1_ページは_hubspot_5_回で件数に依存しない() {
    for n in [1usize, 50] {
        let mut f = FakeHs::new();
        let id_list: Vec<String> = (1..=n).map(|i| i.to_string()).collect();
        let refs: Vec<&str> = id_list.iter().map(String::as_str).collect();
        with_relations(&mut f, &refs);
        let deals: Vec<Deal> = id_list
            .iter()
            .map(|i| Deal::new(i, UNPROCESSED).p("bpo_13", "2026-10-01"))
            .collect();
        let f = f.page(Page::new(deals));
        let e = env(f).await;
        let (s, v) = e.admin_get("?limit=50").await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["items"].as_array().unwrap().len(), n);
        // 初回 (ステージ名が冷えている) は pipelines が +1 = 6 回。
        // 既定の並びは 3 段階なので、先頭ページだけ総数用に残り 2 段階を数える Search が別に付く (件数に依存しない)
        assert_eq!(e.count("/deals/search#count"), 2, "n={n}");
        let mut c: Vec<String> = e
            .calls()
            .into_iter()
            .filter(|c| !c.ends_with("#count"))
            .collect();
        c.sort();
        let mut want = vec![
            "GET /crm/v3/pipelines/deals",
            "POST /crm/v3/objects/companies/batch/read",
            "POST /crm/v3/objects/contacts/batch/read",
            "POST /crm/v3/objects/deals/search",
            "POST /crm/v4/associations/deals/companies/batch/read",
            "POST /crm/v4/associations/deals/contacts/batch/read",
        ];
        want.sort();
        assert_eq!(c, want, "n={n}");
        // 2 回目 (ステージ名がキャッシュ済み) はちょうど 5 回。同じ条件のページは 30 秒キャッシュされるので、
        // HubSpot から読み直させる (`fresh=1`。段階の件数のキャッシュも読み直す)
        let before = e.calls().len();
        let (s, _) = e.admin_get("?limit=50&fresh=1").await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(e.calls().len() - before, 5 + 2, "n={n}");
        assert_eq!(e.count("/crm/v3/objects/contacts/batch/read"), 2, "n={n}");
        // 3 回目 (fresh なし) はページのキャッシュから返し、HubSpot を呼ばない
        let before = e.calls().len();
        let (s, v) = e.admin_get("?limit=50").await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["items"].as_array().unwrap().len(), n);
        assert_eq!(e.calls().len() - before, 0, "n={n}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn 項目の形と既定の_search_本文() {
    let mut f = FakeHs::new();
    with_relations(&mut f, &["1"]);
    f.link(
        "1",
        "contacts",
        &[(101, Some("主")), (777, None), (778, None)],
    );
    let deal = Deal::new("1", FUZAI)
        .p("bpo_13", "2026-10-03")
        .p("bpo_14", "9:30")
        .p("bpo_20", "2026-09-01")
        .p("bpo_10", "FAX音(コール音なし)");
    let e = env(f.page(Page::new(vec![deal]))).await;
    let (s, v) = e.admin_get("").await;
    assert_eq!(s, StatusCode::OK);
    let it = &v["items"][0];
    assert_eq!(it["deal_id"], "1");
    assert_eq!(it["deal_name"], "取引1");
    assert_eq!(it["stage_id"], FUZAI);
    assert_eq!(it["stage_label"], "不在");
    assert_eq!(it["owner_id"], BPO_OWNER_ID);
    assert_eq!(it["next_call_date"], "2026-10-03");
    assert_eq!(it["next_call_time"], "9:30");
    assert_eq!(it["last_call_date"], "2026-09-01");
    assert_eq!(it["stop"]["unreachable_check"], "FAX音(コール音なし)");
    assert_eq!(it["stop"]["prohibited_reason"], Value::Null);
    assert_eq!(it["contact"]["id"], "101");
    assert_eq!(it["contact"]["name"], "山田 太郎");
    assert_eq!(it["contact"]["job_title"], "店長");
    assert_eq!(it["contact"]["extra_count"], 2);
    assert_eq!(it["company"]["id"], "201");
    assert_eq!(it["company"]["name"], "株式会社テスト");
    assert_eq!(it["phone"], "03-0000-0001"); // bpo_29 が最優先
    assert_eq!(it["phone_source"], "deal");
    assert!(it["deep_links"]["deal"]
        .as_str()
        .unwrap()
        .ends_with("/record/0-3/1/"));
    assert!(it["deep_links"]["contact"]
        .as_str()
        .unwrap()
        .ends_with("/record/0-1/101/"));
    assert!(it["deep_links"]["company"]
        .as_str()
        .unwrap()
        .ends_with("/record/0-2/201/"));
    assert_eq!(v["scope"]["owner"], "all");
    assert_eq!(v["scope"]["role"], "admin");
    assert_eq!(v["scope"]["due"], "all");
    assert_eq!(v["scope"]["sort"], "default");
    assert!(v["generated_at"].as_str().unwrap().ends_with('Z'));

    // Search の本文: 既定の並びの 1 段階目 (次回架電日が今日以前) = OR グループ 1 つ
    let b = &e.searches()[0];
    assert_eq!(b["limit"], 25);
    assert!(b.get("after").is_none());
    assert!(b.get("query").is_none());
    assert_eq!(
        b["sorts"],
        json!([{"propertyName": "bpo_13", "direction": "ASCENDING"}])
    );
    let gs = groups(b);
    assert_eq!(gs.len(), 1);
    let stage = flt(&gs[0], "dealstage").unwrap();
    assert_eq!(stage["operator"], "IN");
    let stages: Vec<&str> = stage["values"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect();
    assert_eq!(stages.len(), 16, "未済 + 15 ステージ");
    assert!(stages.contains(&UNPROCESSED));
    for excluded in ["1095457875", "1095457878", "1325086466"] {
        assert!(!stages.contains(&excluded), "{excluded} は出さない");
    }
    let today = midnight_utc_ms(2026, 10, 5).to_string();
    assert_eq!(flt(&gs[0], "bpo_13").unwrap()["operator"], "LTE");
    assert_eq!(flt(&gs[0], "bpo_13").unwrap()["value"], today);
    assert_eq!(
        flt(&gs[0], "bpo_3").unwrap()["operator"],
        "NOT_HAS_PROPERTY"
    );
    assert_eq!(
        flt(&gs[0], "bpo_4").unwrap()["operator"],
        "NOT_HAS_PROPERTY"
    );
    assert!(
        flt(&gs[0], "hubspot_owner_id").is_none(),
        "管理者の既定は全員分"
    );
    let props: Vec<&str> = b["properties"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect();
    for p in [
        "dealname",
        "dealstage",
        "pipeline",
        "hubspot_owner_id",
        "bpo_13",
        "bpo_14",
        "bpo_20",
        "bpo_3",
        "bpo_4",
        "bpo_10",
        "bpo_29",
    ] {
        assert!(props.contains(&p), "{p}");
    }
}

// ---------------------------------------------------------------------------
// 段階 (既定の並び) と cursor
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn 既定の並びは三段階で_cursor_が次の段階へ進む() {
    let mut f = FakeHs::new();
    with_relations(&mut f, &["1", "2", "3"]);
    let f = f.pages(vec![
        Page::new(vec![Deal::new("1", FUZAI).p("bpo_13", "2026-10-01")]),
        Page::new(vec![Deal::new("2", UNPROCESSED)]),
        Page::new(vec![Deal::new("3", UNPROCESSED).p("bpo_20", "2026-09-01")]),
    ]);
    let e = env(f).await;
    let (_, p1) = e.admin_get("").await;
    assert_eq!(ids(&p1), ["1"]);
    let c1 = p1["next_cursor"]
        .as_str()
        .expect("次の段階がある")
        .to_string();
    // 先頭ページの total は、段階 1 の件数 + 残りの段階を数えた件数 (既定の fake は 0 件)
    assert_eq!(p1["total"], 1);

    let (_, p2) = e.admin_get(&format!("?cursor={c1}")).await;
    assert_eq!(ids(&p2), ["2"]);
    assert_eq!(p2["total"], Value::Null, "2 ページ目以降は数えない");
    let c2 = p2["next_cursor"].as_str().unwrap().to_string();
    let (_, p3) = e.admin_get(&format!("?cursor={c2}")).await;
    assert_eq!(ids(&p3), ["3"]);
    assert_eq!(p3["next_cursor"], Value::Null);

    let b = e.searches();
    assert_eq!(b.len(), 3);
    // 段階 2: 未架電 (最終架電日なし)。未済のみ。次回日が無い or 明日以降
    let g2 = groups(&b[1]);
    assert_eq!(g2.len(), 2);
    let today = midnight_utc_ms(2026, 10, 5).to_string();
    let mut ops: Vec<String> = Vec::new();
    for g in &g2 {
        assert_eq!(flt(g, "dealstage").unwrap()["value"], UNPROCESSED);
        assert_eq!(flt(g, "bpo_20").unwrap()["operator"], "NOT_HAS_PROPERTY");
        let d = flt(g, "bpo_13").unwrap();
        ops.push(d["operator"].as_str().unwrap().to_string());
        if d["operator"] == "GT" {
            assert_eq!(d["value"], today);
        }
    }
    ops.sort();
    assert_eq!(ops, ["GT", "NOT_HAS_PROPERTY"]);
    assert_eq!(
        b[1]["sorts"],
        json!([{"propertyName": "hs_object_id", "direction": "ASCENDING"}])
    );
    assert!(b[1].get("after").is_none());
    // 段階 3: 最終架電日あり。最終架電日の古い順
    for g in groups(&b[2]) {
        assert_eq!(flt(&g, "bpo_20").unwrap()["operator"], "HAS_PROPERTY");
    }
    assert_eq!(
        b[2]["sorts"],
        json!([{"propertyName": "bpo_20", "direction": "ASCENDING"}])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn 段階が空なら同じ要求の中で次の段階へ進む() {
    let mut f = FakeHs::new();
    with_relations(&mut f, &["2"]);
    let f = f.pages(vec![
        Page::new(vec![]),
        Page::new(vec![Deal::new("2", UNPROCESSED)]),
    ]);
    let e = env(f).await;
    let (_, v) = e.admin_get("").await;
    assert_eq!(ids(&v), ["2"]);
    assert_eq!(e.searches().len(), 2);
    assert!(v["next_cursor"].is_string(), "段階 3 が残っている");
    // 総数 = 段階 1 (0) + 段階 2 (1) + 数えた段階 3 (既定の fake は 0)
    assert_eq!(e.count("/deals/search#count"), 1);
    assert_eq!(v["total"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn 同じ段階の続きは_after_を引き継ぎ_cursor_は条件が違えば使えない() {
    let mut f = FakeHs::new();
    with_relations(&mut f, &["1", "2"]);
    let f = f.pages(vec![
        Page::new(vec![Deal::new("1", FUZAI).p("bpo_13", "2026-10-01")])
            .total(80)
            .next("25"),
        Page::new(vec![Deal::new("2", FUZAI).p("bpo_13", "2026-10-02")]).total(80),
    ]);
    let e = env(f).await;
    let (_, p1) = e.admin_get("?due=today").await;
    assert_eq!(
        p1["total"], 80,
        "due=today は段階が 1 つなので total を出せる"
    );
    let c = p1["next_cursor"].as_str().unwrap().to_string();
    let (_, p2) = e.admin_get(&format!("?due=today&cursor={c}")).await;
    assert_eq!(ids(&p2), ["2"]);
    assert_eq!(p2["next_cursor"], Value::Null);
    assert_eq!(e.searches()[1]["after"], "25");

    // 条件を変えた cursor (limit / q / stage / owner / due / sort) は 400 で HubSpot を呼ばない
    let before = e.calls().len();
    for q in [
        format!("?due=today&limit=10&cursor={c}"),
        format!("?due=today&q=abc&cursor={c}"),
        format!("?due=today&stage={FUZAI}&cursor={c}"),
        format!("?due=today&owner=unassigned&cursor={c}"),
        format!("?due=today&sort=last_call_asc&cursor={c}"),
        format!("?cursor={c}"), // due を外した
    ] {
        let (s, v) = e.admin_get(&q).await;
        assert_eq!(
            (s, kind(&v)),
            (StatusCode::BAD_REQUEST, Some("cursor_mismatch")),
            "{q}"
        );
    }
    assert_eq!(e.calls().len(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn 壊れた_cursor_と別人の_cursor_と期限切れは_400() {
    let mk = || {
        FakeHs::new().page(
            Page::new(vec![Deal::new("1", FUZAI).p("bpo_13", "2026-10-01")])
                .total(80)
                .next("25"),
        )
    };
    let e = env(mk()).await;
    let (_, p1) = e.admin_get("?due=today").await;
    let c = p1["next_cursor"].as_str().unwrap().to_string();
    let n = e.calls().len();

    // 改ざん (本文の 1 文字を変える / 署名を差し替える / 切り詰める / ゴミ)
    let (body, sig) = c.split_once('.').expect("body.sig");
    let flip = |s: &str| {
        let mut b: Vec<u8> = s.bytes().collect();
        b[0] = if b[0] == b'A' { b'B' } else { b'A' };
        String::from_utf8(b).unwrap()
    };
    for bad in [
        format!("{}.{}", flip(body), sig),
        format!("{}.{}", body, flip(sig)),
        body.to_string(),
        "x".to_string(),
        "....".to_string(),
        "%00".to_string(),
    ] {
        let (s, v) = e.admin_get(&format!("?due=today&cursor={bad}")).await;
        assert_eq!(
            (s, kind(&v)),
            (StatusCode::BAD_REQUEST, Some("cursor_mismatch")),
            "{bad}"
        );
    }
    // 別の人 (bpo) が admin の cursor を使う → 400 (本人でないと使えない)
    let (s, v) = e.bpo_get(&format!("?cursor={c}")).await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::BAD_REQUEST, Some("cursor_mismatch"))
    );
    assert_eq!(e.calls().len(), n, "HubSpot を呼んだ");

    // 期限切れ: 31 分後の時計の同じ鍵のアプリ
    let (client, _hs) = start_hs(mk()).await;
    let later = make_app(
        test_state(Some(client)),
        now_default() + chrono::Duration::minutes(31),
    );
    let ck = login(&later, ADMIN, "google_oidc").await;
    let (s, _, v) = get_raw(
        &later,
        &format!("/api/crm/call-queue?due=today&cursor={c}"),
        Some(&ck),
    )
    .await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::BAD_REQUEST, Some("cursor_mismatch"))
    );
    // 同じ鍵・29 分後なら通る (期限切れの逆証明)
    let (client, _hs) = start_hs(mk()).await;
    let ok = make_app(
        test_state(Some(client)),
        now_default() + chrono::Duration::minutes(29),
    );
    let ck = login(&ok, ADMIN, "google_oidc").await;
    let (s, _, _) = get_raw(
        &ok,
        &format!("/api/crm/call-queue?due=today&cursor={c}"),
        Some(&ck),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn 日付が変わると前日の_cursor_は使えない() {
    let e = env_at(
        FakeHs::new().page(
            Page::new(vec![Deal::new("1", FUZAI).p("bpo_13", "2026-10-01")])
                .total(80)
                .next("25"),
        ),
        Utc.with_ymd_and_hms(2026, 10, 5, 14, 59, 0).unwrap(), // JST 23:59
    )
    .await;
    let (_, p1) = e.admin_get("?due=today").await;
    let c = p1["next_cursor"].as_str().unwrap().to_string();
    // JST 0 時を過ぎたアプリ (同じ鍵)
    let (client, _) = start_hs(FakeHs::new()).await;
    let next_day = make_app(
        test_state(Some(client)),
        Utc.with_ymd_and_hms(2026, 10, 5, 15, 0, 0).unwrap(),
    );
    let ck = login(&next_day, ADMIN, "google_oidc").await;
    let (s, _, v) = get_raw(
        &next_day,
        &format!("/api/crm/call-queue?due=today&cursor={c}"),
        Some(&ck),
    )
    .await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::BAD_REQUEST, Some("cursor_mismatch"))
    );
}

// ---------------------------------------------------------------------------
// 1 万件の上限
// ---------------------------------------------------------------------------

async fn truncation_case(next_after: &str) -> Value {
    let mut f = FakeHs::new();
    with_relations(&mut f, &["1"]);
    let f = f.pages(vec![Page::new(vec![
        Deal::new("1", FUZAI).p("bpo_13", "2026-10-01")
    ])
    .total(12000)
    .next(next_after)]);
    let e = env(f).await;
    let (s, v) = e.admin_get("?due=today&limit=50").await;
    assert_eq!(s, StatusCode::OK);
    v
}

#[tokio::test(flavor = "multi_thread")]
async fn 一万件に届いたら_truncated_で止まり_cursor_は進まない() {
    // 次の after が 10000 (= もう取れない)
    let v = truncation_case("10000").await;
    assert_eq!(v["truncated"], true);
    assert_eq!(
        v["next_cursor"],
        Value::Null,
        "上限を超える cursor は出さない"
    );
    assert_eq!(v["total"], 12000, "件数を偽らない (実際の total を出す)");
    // 次ページが after=9960 + 50 件 = 10010 件目を要求する → 取れない
    let v = truncation_case("9960").await;
    assert_eq!(v["truncated"], true);
    assert_eq!(v["next_cursor"], Value::Null);
    // 上限に届く前は truncated = false で cursor が出る
    let v = truncation_case("50").await;
    assert_eq!(v["truncated"], false);
    assert!(v["next_cursor"].is_string());
    // after=9950 + 50 件 = 10000 件目までは取れる (境界)
    let v = truncation_case("9950").await;
    assert_eq!(v["truncated"], false);
    assert!(v["next_cursor"].is_string());
}

// ---------------------------------------------------------------------------
// 関連の欠落・部分成功・失敗
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn 関連が欠けても行は落とさず_partial_に実数を出す() {
    let mut f = FakeHs::new();
    // 1: contact も company もある / 2: contact なし / 3: company なし / 4: どちらもなし
    with_relations(&mut f, &["1", "2", "3", "4"]);
    f.link("2", "contacts", &[]);
    f.link("3", "companies", &[]);
    f.link("4", "contacts", &[]);
    f.link("4", "companies", &[]);
    let deals: Vec<Deal> = ["1", "2", "3", "4"]
        .iter()
        .map(|i| Deal::new(i, UNPROCESSED).p("bpo_13", "2026-10-01"))
        .collect();
    let e = env(f.page(Page::new(deals))).await;
    let (s, v) = e.admin_get("").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ids(&v), ["1", "2", "3", "4"]);
    let items = v["items"].as_array().unwrap();
    assert!(items[0]["contact"].is_object() && items[0]["company"].is_object());
    assert!(items[1]["contact"].is_null() && items[1]["company"].is_object());
    assert!(items[2]["contact"].is_object() && items[2]["company"].is_null());
    assert!(items[3]["contact"].is_null() && items[3]["company"].is_null());
    assert_eq!(v["partial"]["missing_contacts"], 2);
    assert_eq!(v["partial"]["missing_companies"], 2);
    assert_eq!(v["partial"]["failed"], json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn 一部の_id_が返らない_207_は欠落扱いで全体は成功() {
    let mut f = FakeHs::new();
    with_relations(&mut f, &["1", "2"]);
    // Contact 102 は batch read で見つからない (Contact 自体が無い)
    f.objects
        .remove(&("contacts".to_string(), "102".to_string()));
    let deals = vec![Deal::new("1", UNPROCESSED), Deal::new("2", UNPROCESSED)];
    let e = env(f.page(Page::new(deals))).await;
    let (s, v) = e.admin_get("").await;
    assert_eq!(s, StatusCode::OK);
    assert!(v["items"][0]["contact"].is_object());
    assert!(v["items"][1]["contact"].is_null());
    assert_eq!(v["partial"]["missing_contacts"], 1);

    // 全部見つからない (results 無しの 207) でも成功
    let mut f = FakeHs::new();
    with_relations(&mut f, &["1"]);
    f.objects.clear();
    let e = env(f.page(Page::new(vec![Deal::new("1", UNPROCESSED)]))).await;
    let (s, v) = e.admin_get("").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["partial"]["missing_contacts"], 1);
    assert_eq!(v["partial"]["missing_companies"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn search_成功_関連失敗は_200_と_partial() {
    let mut f = FakeHs::new();
    with_relations(&mut f, &["1", "2"]);
    f.assoc_fail = Some(500);
    f.batch_fail.insert("companies".into(), 403);
    f.stages = None; // ステージ名の取得も失敗
                     // 2 は bpo_29 が無い。関連を取れていないので電話番号の有無を判断できず、外さない
    let mut d2 = Deal::new("2", UNPROCESSED);
    d2.unset("bpo_29");
    let e = env(f.page(Page::new(vec![Deal::new("1", UNPROCESSED), d2]))).await;
    let (s, v) = e.admin_get("").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(ids(&v), ["1", "2"], "行は落とさない");
    let failed: Vec<&str> = v["partial"]["failed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect();
    assert!(failed.contains(&"associations"), "{failed:?}");
    assert!(failed.contains(&"stage_labels"), "{failed:?}");
    assert!(
        v["items"][0]["stage_label"].is_null(),
        "ID を表示名にしない"
    );
    assert!(v["items"][1]["phone"].is_null());
    assert_eq!(v["partial"]["excluded"]["no_phone"], 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn contact_の読み取りだけ失敗しても行は返る() {
    let mut f = FakeHs::new();
    with_relations(&mut f, &["1"]);
    f.batch_fail.insert("contacts".into(), 500);
    let e = env(f.page(Page::new(vec![Deal::new("1", UNPROCESSED)]))).await;
    let (s, v) = e.admin_get("").await;
    assert_eq!(s, StatusCode::OK);
    assert!(v["items"][0]["contact"].is_null());
    assert!(v["items"][0]["company"].is_object());
    assert!(v["partial"]["failed"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x == "contacts"));
}

#[tokio::test(flavor = "multi_thread")]
async fn アーカイブ済みは_deal_は出さず関連先は欠落扱い() {
    let mut f = FakeHs::new();
    with_relations(&mut f, &["1", "2"]);
    f.archived.insert(("contacts".into(), "102".into()));
    let mut gone = Deal::new("3", UNPROCESSED);
    gone.archived = true;
    let e = env(f.page(Page::new(vec![
        Deal::new("1", UNPROCESSED),
        Deal::new("2", UNPROCESSED),
        gone,
    ])))
    .await;
    let (_, v) = e.admin_get("").await;
    assert_eq!(ids(&v), ["1", "2"]);
    assert!(v["items"][1]["contact"].is_null());
    assert_eq!(v["partial"]["missing_contacts"], 1);
    assert_eq!(v["partial"]["excluded"]["out_of_scope"], 1);
}

// ---------------------------------------------------------------------------
// エラー: 429 / タイムアウト / 認証失敗
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn search_が_429_なら_503_で部分結果を成功として返さない() {
    let mut f = FakeHs::new();
    f.search = Box::new(|_, _| (429, json!({})));
    let e = env(f).await;
    let (s, v) = e.admin_get("").await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(v["error_kind"], "hubspot_rate_limited");
    assert!(v.get("items").is_none());
    assert_eq!(
        e.count("/deals/search"),
        1,
        "最初の 429 で止まる (他の段階へ進まない)"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn search_がタイムアウトなら_502() {
    let mut f = FakeHs::new();
    f.search_delay = Duration::from_millis(1500);
    let e = env(f).await;
    let (s, v) = e.admin_get("").await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::BAD_GATEWAY, Some("hubspot_timeout"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn search_が_401_なら_502_hubspot_auth() {
    let mut f = FakeHs::new();
    f.search = Box::new(|_, _| (401, json!({"message": "UPSTREAM-SECRET-BODY"})));
    let e = env(f).await;
    let (s, v) = e.admin_get("").await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::BAD_GATEWAY, Some("hubspot_auth"))
    );
}

// ---------------------------------------------------------------------------
// 役割と担当者
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn 管理者以外も他人_全員分_担当なしを指定して見られる() {
    let e = env(FakeHs::new()).await;
    // (クエリ, scope.owner, 検索に入る owner の絞り込み: None = 絞り込みなし / Some(None) = 担当なし / Some(Some(id)))
    #[allow(clippy::type_complexity)]
    let cases: [(&str, &str, Option<Option<&str>>); 4] = [
        ("?owner=all", "all", None),
        ("?owner=unassigned", "unassigned", Some(None)),
        ("?owner=999", "999", Some(Some("999"))),
        ("?owner=555", "555", Some(Some("555"))),
    ];
    for (q, scope_owner, want) in cases {
        let before = e.searches().len();
        let (s, v) = e.bpo_get(q).await;
        assert_eq!(s, StatusCode::OK, "{q}: {v}");
        assert_eq!(v["scope"]["owner"], scope_owner, "{q}");
        // 管理者の画面の「管理者」と区別するための role は own のまま (既定が自分かどうかの目印)
        assert_eq!(v["scope"]["role"], "own", "{q}");
        let searches = e.searches();
        assert!(searches.len() > before, "{q}: 検索していない");
        for b in &searches[before..] {
            for g in groups(b) {
                match (want, flt(&g, "hubspot_owner_id")) {
                    (None, f) => assert!(f.is_none(), "{q}: {f:?}"),
                    (Some(None), Some(f)) => assert_eq!(f["operator"], "NOT_HAS_PROPERTY", "{q}"),
                    (Some(Some(id)), Some(f)) => {
                        assert_eq!(
                            (f["operator"].as_str(), f["value"].as_str()),
                            (Some("EQ"), Some(id)),
                            "{q}"
                        )
                    }
                    (w, f) => panic!("{q}: want {w:?} got {f:?}"),
                }
            }
        }
    }
    // 他人を指定するときは自分の owner を引かない (HubSpot の Owners を呼ばない)
    assert_eq!(e.count("/crm/v3/owners"), 0, "{:?}", e.calls());
}

#[tokio::test(flavor = "multi_thread")]
async fn bpo_は自分の_owner_だけ_search_に入り_owner_はキャッシュされる() {
    let mut f = FakeHs::new();
    with_relations(&mut f, &["1"]);
    let e = env(f.page(Page::new(vec![Deal::new("1", UNPROCESSED)]))).await;
    for q in ["", "?owner=me"] {
        let (s, v) = e.bpo_get(q).await;
        assert_eq!(s, StatusCode::OK, "{q}: {v}");
        assert_eq!(v["scope"]["owner"], "me");
        assert_eq!(v["scope"]["role"], "own");
    }
    // 全ての OR グループに、自分の owner の絞り込みが入っている
    for b in e.searches() {
        for g in groups(&b) {
            let o = flt(&g, "hubspot_owner_id").expect("owner の絞り込み");
            assert_eq!(
                (o["operator"].as_str(), o["value"].as_str()),
                (Some("EQ"), Some(BPO_OWNER_ID))
            );
        }
    }
    assert_eq!(
        e.count("/crm/v3/owners"),
        1,
        "owner の対応は 1 回だけ引く (キャッシュ)"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn 自分の_owner_が見つからない人の既定は_409_で選択を促し_全員分に倒さない() {
    let mut f = FakeHs::new();
    f.owners.clear();
    let e = env(f).await;
    let (s, v) = e.bpo_get("").await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::CONFLICT, Some("owner_not_resolved"))
    );
    assert_eq!(e.count("/deals/search"), 0, "全員分を返さない");
    // 引けなかった結果も短時間はキャッシュして連打で Owners API を叩かない
    let _ = e.bpo_get("").await;
    assert_eq!(e.count("/crm/v3/owners"), 1);
    // 明示の me も同じ。all / 他人の指定なら見られる (選択すれば進める)
    let (s, v) = e.bpo_get("?owner=me").await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::CONFLICT, Some("owner_not_resolved"))
    );
    let (s, _) = e.bpo_get("?owner=all").await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = e.bpo_get("?owner=777").await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn owners_api_の失敗は_bpo_を全員分に倒さない() {
    let mut f = FakeHs::new();
    f.owners_fail = Some(403);
    let e = env(f).await;
    let (s, v) = e.bpo_get("").await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::BAD_GATEWAY, Some("hubspot_auth"))
    );
    assert_eq!(e.count("/deals/search"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn 管理者は_owner_を選べる() {
    let e = env(FakeHs::new()).await;
    // unassigned = 担当なし
    let (_, v) = e.admin_get("?owner=unassigned&due=today").await;
    assert_eq!(v["scope"]["owner"], "unassigned");
    let g = groups(&e.searches()[0]);
    assert_eq!(
        flt(&g[0], "hubspot_owner_id").unwrap()["operator"],
        "NOT_HAS_PROPERTY"
    );
    // owner id
    let (_, v) = e.admin_get("?owner=555&due=today").await;
    assert_eq!(v["scope"]["owner"], "555");
    let g = groups(&e.searches()[1]);
    assert_eq!(flt(&g[0], "hubspot_owner_id").unwrap()["value"], "555");
    // all を明示 = 絞り込みなし。me は管理者のメールが HubSpot に無いので 409 owner_not_resolved
    let (_, v) = e.admin_get("?owner=all&due=today").await;
    assert_eq!(v["scope"]["owner"], "all");
    assert!(flt(&groups(&e.searches()[2])[0], "hubspot_owner_id").is_none());
    let (s, v) = e.admin_get("?owner=me").await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::CONFLICT, Some("owner_not_resolved"))
    );
}

// ---------------------------------------------------------------------------
// 日付境界 (JST)
// ---------------------------------------------------------------------------

#[test]
fn 今日は_jst_で数え_utc_0_時のエポック_ms_に直す() {
    let t = |y, m, d, h, mi| Utc.with_ymd_and_hms(y, m, d, h, mi, 0).unwrap();
    // JST 10/05 23:59 (= UTC 10/05 14:59) はまだ 10/05
    assert_eq!(
        jst_today_ms(t(2026, 10, 5, 14, 59)),
        midnight_utc_ms(2026, 10, 5)
    );
    // JST 10/06 00:00 (= UTC 10/05 15:00) は 10/06
    assert_eq!(
        jst_today_ms(t(2026, 10, 5, 15, 0)),
        midnight_utc_ms(2026, 10, 6)
    );
    // JST 10/05 00:00 (= UTC 10/04 15:00) は 10/05。1 分前は 10/04
    assert_eq!(
        jst_today_ms(t(2026, 10, 4, 15, 0)),
        midnight_utc_ms(2026, 10, 5)
    );
    assert_eq!(
        jst_today_ms(t(2026, 10, 4, 14, 59)),
        midnight_utc_ms(2026, 10, 4)
    );
    // 月末・年末またぎ
    assert_eq!(
        jst_today_ms(t(2026, 12, 31, 15, 0)),
        midnight_utc_ms(2027, 1, 1)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn search_に渡す今日は_jst_の日付() {
    for (now, want) in [
        (
            Utc.with_ymd_and_hms(2026, 10, 5, 14, 59, 0).unwrap(),
            midnight_utc_ms(2026, 10, 5),
        ),
        (
            Utc.with_ymd_and_hms(2026, 10, 5, 15, 0, 0).unwrap(),
            midnight_utc_ms(2026, 10, 6),
        ),
    ] {
        let e = env_at(FakeHs::new(), now).await;
        let _ = e.admin_get("?due=today").await;
        let g = groups(&e.searches()[0]);
        assert_eq!(
            flt(&g[0], "bpo_13").unwrap()["value"],
            want.to_string(),
            "{now}"
        );
    }
}

// ---------------------------------------------------------------------------
// 停止系・電話番号・担当者の選び方・重複
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn 停止系は_search_でも後段でも外し_不通時チェックは残して印() {
    let mut f = FakeHs::new();
    with_relations(&mut f, &["1", "2", "3", "4"]);
    // 1: 禁止理由あり / 2: ブロック理由あり / 3: 不通時チェックのみ (禁止理由は空白だけ = 入力なし) / 4: 何もなし。
    // (Search が NOT_HAS_PROPERTY を取りこぼして返してきても後段で外す)
    let d1 = Deal::new("1", UNPROCESSED).p("bpo_3", "クレーム");
    let d2 = Deal::new("2", UNPROCESSED).p("bpo_4", "廃業");
    let d3 = Deal::new("3", UNPROCESSED)
        .p("bpo_10", "常時通話中")
        .p("bpo_3", "  ");
    let d4 = Deal::new("4", UNPROCESSED);
    let e = env(f.page(Page::new(vec![d1, d2, d3, d4]))).await;
    let (_, v) = e.admin_get("").await;
    assert_eq!(ids(&v), ["3", "4"]);
    assert_eq!(v["items"][0]["stop"]["unreachable_check"], "常時通話中");
    assert!(v["items"][1]["stop"]["unreachable_check"].is_null());
    assert_eq!(v["partial"]["excluded"]["stop_reason"], 2);
    // 全段階・全 OR グループに bpo_3 / bpo_4 の NOT_HAS_PROPERTY がある
    let e2 = env(FakeHs::new()).await;
    let _ = e2.admin_get("").await;
    assert_eq!(e2.searches().len(), 3);
    for b in e2.searches() {
        for g in groups(&b) {
            assert_eq!(flt(&g, "bpo_3").unwrap()["operator"], "NOT_HAS_PROPERTY");
            assert_eq!(flt(&g, "bpo_4").unwrap()["operator"], "NOT_HAS_PROPERTY");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn 電話番号の優先順位と番号なしの除外() {
    let mut f = FakeHs::new();
    // 1: bpo_29 / 2: contact phone / 3: contact mobile のみ / 4: company のみ / 5: どこにもない
    type Case<'a> = (&'a str, Vec<(&'a str, &'a str)>, Vec<(&'a str, &'a str)>);
    let cases: Vec<Case> = vec![
        ("1", vec![("phone", "03-1")], vec![("phone", "03-9")]),
        (
            "2",
            vec![("phone", "03-2"), ("mobilephone", "090-2")],
            vec![("phone", "03-9")],
        ),
        ("3", vec![("mobilephone", "090-3")], vec![("phone", "03-9")]),
        ("4", vec![], vec![("phone", "03-4")]),
        ("5", vec![], vec![]),
    ];
    for (d, c_props, co_props) in cases {
        let n: u64 = d.parse().unwrap();
        f.contact(&(100 + n).to_string(), &c_props);
        f.company(&(200 + n).to_string(), &co_props);
        f.link(d, "contacts", &[(100 + n, None)]);
        f.link(d, "companies", &[(200 + n, None)]);
    }
    let mut deals: Vec<Deal> = ["1", "2", "3", "4", "5"]
        .iter()
        .map(|i| Deal::new(i, UNPROCESSED))
        .collect();
    for d in deals.iter_mut().skip(1) {
        d.unset("bpo_29");
    }
    let e = env(f.page(Page::new(deals))).await;
    let (_, v) = e.admin_get("").await;
    assert_eq!(
        ids(&v),
        ["1", "2", "3", "4"],
        "5 は番号がどこにも無いので外す"
    );
    let got: Vec<(String, String)> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["phone"].as_str().unwrap().to_string(),
                i["phone_source"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("03-0000-0001".to_string(), "deal".to_string()),
            ("03-2".to_string(), "contact".to_string()),
            ("090-3".to_string(), "mobile".to_string()),
            ("03-4".to_string(), "company".to_string()),
        ]
    );
    assert_eq!(v["partial"]["excluded"]["no_phone"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn 担当者は主ラベルがあればそれ_なければ最初の_1_人と人数() {
    let mut f = FakeHs::new();
    f.contact(
        "11",
        &[("firstname", "一"), ("lastname", "甲"), ("phone", "03-11")],
    );
    f.contact(
        "12",
        &[("firstname", "二"), ("lastname", "乙"), ("phone", "03-12")],
    );
    f.contact(
        "13",
        &[("firstname", "三"), ("lastname", "丙"), ("phone", "03-13")],
    );
    f.link("1", "contacts", &[(11, None), (12, Some("主")), (13, None)]);
    f.link("2", "contacts", &[(11, None), (13, None)]);
    f.link("3", "contacts", &[(13, None)]);
    let mut deals = vec![
        Deal::new("1", UNPROCESSED),
        Deal::new("2", UNPROCESSED),
        Deal::new("3", UNPROCESSED),
    ];
    for d in deals.iter_mut() {
        d.unset("bpo_29");
    }
    let e = env(f.page(Page::new(deals))).await;
    let (_, v) = e.admin_get("").await;
    let c = |i: usize| {
        (
            v["items"][i]["contact"]["id"].clone(),
            v["items"][i]["contact"]["extra_count"].clone(),
        )
    };
    assert_eq!(c(0), (json!("12"), json!(2)));
    assert_eq!(c(1), (json!("11"), json!(1)));
    assert_eq!(c(2), (json!("13"), json!(0)));
}

#[tokio::test(flavor = "multi_thread")]
async fn 同じ_contact_を共有する取引は_id_を重複させず_1_回で読む() {
    let mut f = FakeHs::new();
    f.contact("50", &[("phone", "03-50")]);
    f.company("60", &[("name", "共有会社")]);
    for d in ["1", "2", "3"] {
        f.link(d, "contacts", &[(50, None)]);
        f.link(d, "companies", &[(60, None)]);
    }
    let deals = vec![
        Deal::new("1", UNPROCESSED),
        Deal::new("2", UNPROCESSED),
        Deal::new("3", UNPROCESSED),
    ];
    let e = env(f.page(Page::new(deals))).await;
    let (_, v) = e.admin_get("").await;
    assert_eq!(ids(&v), ["1", "2", "3"]);
    assert!(v["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|i| i["contact"]["id"] == "50"));
    let hs = e.hs.lock().unwrap();
    let mut checked = 0;
    for (c, body) in &hs.log {
        if c == "POST /crm/v3/objects/contacts/batch/read"
            || c == "POST /crm/v3/objects/companies/batch/read"
        {
            let b: Value = serde_json::from_str(body).unwrap();
            assert_eq!(b["inputs"].as_array().unwrap().len(), 1, "{body}");
            checked += 1;
        }
    }
    assert_eq!(checked, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn 別パイプラインと許可外ステージの取引は後段でも外す() {
    let mut f = FakeHs::new();
    with_relations(&mut f, &["1", "2", "3"]);
    let other_pl = Deal::new("2", UNPROCESSED).p("pipeline", "default");
    let excluded_stage = Deal::new("3", "1095457878"); // 架電禁止
    let e = env(f.page(Page::new(vec![
        Deal::new("1", UNPROCESSED),
        other_pl,
        excluded_stage,
    ])))
    .await;
    let (_, v) = e.admin_get("").await;
    assert_eq!(ids(&v), ["1"]);
    assert_eq!(v["partial"]["excluded"]["out_of_scope"], 2);
}

// ---------------------------------------------------------------------------
// 絞り込み: stage / q / sort / due と、HubSpot の上限への収まり
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn stage_は部分集合だけ_q_は_query_に入る() {
    let e = env(FakeHs::new()).await;
    // 未済 + 不在 (次回日が来たもの)
    let (s, v) = e
        .admin_get(&format!(
            "?stage={UNPROCESSED}&stage={FUZAI}&q=%E3%83%86%E3%82%B9%E3%83%88&due=today&limit=10"
        ))
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        v["scope"]["stages"],
        json!([UNPROCESSED, FUZAI]),
        "並べ替えて重複なしで返す"
    );
    assert_eq!(v["scope"]["q"], "テスト");
    let b = &e.searches()[0];
    assert_eq!(b["query"], "テスト");
    assert_eq!(b["limit"], 10);
    let g = groups(b);
    let mut values: Vec<String> = flt(&g[0], "dealstage").unwrap()["values"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap().to_string())
        .collect();
    values.sort();
    assert_eq!(values, [UNPROCESSED, FUZAI]);

    // 未済を含まない stage では「未済」だけの段階 (既定 sort の 2・3 段階) は検索しない
    let e = env(FakeHs::new()).await;
    let (_, _) = e.admin_get(&format!("?stage={FUZAI}")).await;
    assert_eq!(e.searches().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn sort_の許可値は並びを切り替える() {
    type Sorts<'a> = Vec<(&'a str, &'a str)>;
    let cases: [(&str, Sorts); 4] = [
        (
            "default",
            vec![
                ("bpo_13", "ASCENDING"),
                ("hs_object_id", "ASCENDING"),
                ("bpo_20", "ASCENDING"),
            ],
        ),
        (
            "next_call_desc",
            vec![
                ("bpo_13", "DESCENDING"),
                ("hs_object_id", "ASCENDING"),
                ("bpo_20", "ASCENDING"),
            ],
        ),
        (
            "last_call_asc",
            vec![("hs_object_id", "ASCENDING"), ("bpo_20", "ASCENDING")],
        ),
        (
            "last_call_desc",
            vec![("bpo_20", "DESCENDING"), ("hs_object_id", "ASCENDING")],
        ),
    ];
    for (sort, want) in cases {
        let mut f = FakeHs::new();
        with_relations(&mut f, &["1"]);
        // どの段階でも 1 件返す。cursor を最後まで辿る
        let f = f.pages(vec![Page::new(vec![Deal::new("1", UNPROCESSED)])]);
        let e = env(f).await;
        let mut q = format!("?sort={sort}");
        for _ in 0..5 {
            let (s, v) = e.admin_get(&q).await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(v["scope"]["sort"], sort);
            match v["next_cursor"].as_str() {
                Some(c) => q = format!("?sort={sort}&cursor={c}"),
                None => break,
            }
        }
        let got: Vec<(String, String)> = e
            .searches()
            .iter()
            .map(|b| {
                let s0 = &b["sorts"][0];
                (
                    s0["propertyName"].as_str().unwrap().to_string(),
                    s0["direction"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        let want: Vec<(String, String)> = want
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        assert_eq!(got, want, "{sort}");
    }
}

/// HubSpot Search の上限 (OR グループ 5、グループあたりフィルタ 6、全体 18) に、
/// あらゆる組み合わせ (並び × due × owner × stage) で収まる。
#[tokio::test(flavor = "multi_thread")]
async fn 全ての組み合わせで_search_の上限に収まる() {
    let mut combos = 0;
    let mut searched = 0;
    for sort in [
        "default",
        "next_call_desc",
        "last_call_asc",
        "last_call_desc",
    ] {
        for due in ["all", "today"] {
            for owner in ["all", "unassigned", "555"] {
                for stage in [
                    "",
                    "&stage=1095387442",
                    "&stage=1095387445",
                    "&stage=1095387442&stage=1095387445",
                ] {
                    let e = env(FakeHs::new()).await;
                    // 全部空なので 1 要求で全段階を検索する
                    let (s, v) = e
                        .admin_get(&format!("?sort={sort}&due={due}&owner={owner}{stage}"))
                        .await;
                    assert_eq!(s, StatusCode::OK, "{sort} {due} {owner} {stage}: {v}");
                    assert_eq!(v["next_cursor"], Value::Null);
                    for b in e.searches() {
                        searched += 1;
                        let gs = groups(&b);
                        assert!(!gs.is_empty() && gs.len() <= 5, "グループ {}", gs.len());
                        let total: usize = gs
                            .iter()
                            .map(|g| g["filters"].as_array().unwrap().len())
                            .sum();
                        assert!(total <= 18, "全体 {total}: {sort} {due} {owner} {stage}");
                        for g in &gs {
                            let n = g["filters"].as_array().unwrap().len();
                            assert!(n <= 6, "グループあたり {n}: {sort} {due} {owner} {stage}");
                            // 必ず bpo_3 / bpo_4 を外している
                            assert!(flt(g, "bpo_3").is_some() && flt(g, "bpo_4").is_some());
                        }
                    }
                    combos += 1;
                }
            }
        }
    }
    assert_eq!(combos, 4 * 2 * 3 * 4);
    assert!(searched >= combos, "検索が行われている ({searched})");
}

#[tokio::test(flavor = "multi_thread")]
async fn due_today_は次回日が来たものだけ() {
    let e = env(FakeHs::new()).await;
    let (_, v) = e.admin_get("?due=today").await;
    assert_eq!(v["scope"]["due"], "today");
    let bodies = e.searches();
    assert_eq!(bodies.len(), 1, "段階は 1 つ");
    for g in groups(&bodies[0]) {
        assert_eq!(flt(&g, "bpo_13").unwrap()["operator"], "LTE");
    }
}

// ---------------------------------------------------------------------------
// PR-2: 日付の範囲 (next_from / next_to / last_from / last_to) と sort=next_call_asc
// ---------------------------------------------------------------------------

fn bpo13_filters(g: &Value, prop: &str) -> Vec<(String, String)> {
    g["filters"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["propertyName"] == prop)
        .map(|f| {
            (
                f["operator"].as_str().unwrap().to_string(),
                f["value"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn 日付の範囲と未知の_sort_の不正値は_400_で_hubspot_を呼ばない() {
    let e = env(FakeHs::new()).await;
    let cases = [
        "?next_from=2026-13-01",
        "?next_from=2026-02-30",
        "?next_from=20261005",
        "?next_from=2026-1-5",
        "?next_from=",
        "?next_from=2026-10-05T00:00:00Z",
        "?next_from=1999-12-31",
        "?next_from=2101-01-01",
        "?next_to=abc",
        "?last_from=2026-10-32",
        "?last_to=2026/10/05",
        "?next_from=2026-10-10&next_to=2026-10-09",
        "?last_from=2026-10-10&last_to=2026-10-09",
        "?next_from=2026-10-01&next_from=2026-10-02",
        "?last_to=2026-10-01&last_to=2026-10-02",
        "?sort=next_call",
        "?sort=NEXT_CALL_ASC",
        "?sort=next_call_asc&sort=default",
    ];
    for q in cases {
        let (s, v) = e.admin_get(q).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{q}");
        assert_eq!(v["error_kind"], "invalid_param", "{q}");
    }
    assert!(e.calls().is_empty(), "{:?}", e.calls());
    // from == to は通る (1 日だけの範囲)
    let (s, _) = e
        .admin_get("?next_from=2026-10-01&next_to=2026-10-01")
        .await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn sort_next_call_asc_は_default_と同じ並び() {
    async fn run(q: &str) -> (Value, Vec<(String, String)>) {
        let e = env(FakeHs::new()).await;
        let (s, v) = e.admin_get(q).await;
        assert_eq!(s, StatusCode::OK);
        let got = e
            .searches()
            .iter()
            .map(|b| {
                (
                    b["sorts"][0]["propertyName"].as_str().unwrap().to_string(),
                    b["sorts"][0]["direction"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        (v["scope"]["sort"].clone(), got)
    }
    let (a_scope, a) = run("?sort=next_call_asc").await;
    let (_, b) = run("?sort=default").await;
    assert_eq!(a_scope, "next_call_asc");
    assert_eq!(a, b);
    assert_eq!(a[0], ("bpo_13".to_string(), "ASCENDING".to_string()));
}

#[tokio::test(flavor = "multi_thread")]
async fn 次回架電日の範囲は_jst_の日付を_utc_0_時_ms_にして_search_に入る() {
    // 今日 = JST 2026-10-05
    let d = |day: u32| midnight_utc_ms(2026, 10, day).to_string();
    let e = env(FakeHs::new()).await;
    let (s, v) = e
        .admin_get("?next_from=2026-10-01&next_to=2026-10-31")
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["scope"]["next_from"], "2026-10-01");
    assert_eq!(v["scope"]["next_to"], "2026-10-31");
    assert!(v["scope"]["last_from"].is_null());
    let bodies = e.searches();
    // 段階 0: 今日以前 → 下端 10-01、上端は今日 (10-05) と 10-31 の小さい方
    let g0 = groups(&bodies[0]);
    assert_eq!(g0.len(), 1);
    assert_eq!(
        bpo13_filters(&g0[0], "bpo_13"),
        [("GTE".to_string(), d(1)), ("LTE".to_string(), d(5))]
    );
    // 段階 1 以降 (未済で次回日が明日以降): 下端は max(10-01, 明日 10-06)、上端は 10-31。日付なしの OR グループは無い
    assert!(bodies.len() >= 2);
    for b in &bodies[1..] {
        let gs = groups(b);
        assert_eq!(gs.len(), 1, "{b}");
        assert_eq!(
            bpo13_filters(&gs[0], "bpo_13"),
            [("GTE".to_string(), d(6)), ("LTE".to_string(), d(31))]
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn 次回架電日の範囲が片側の時間帯だけなら当てはまらない段階は検索しない() {
    // 範囲 10-01〜10-03 は今日 (10-05) より前: 「明日以降の未済」の段階には当てはまる日が無い
    let e = env(FakeHs::new()).await;
    let (s, _) = e
        .admin_get("?next_from=2026-10-01&next_to=2026-10-03")
        .await;
    assert_eq!(s, StatusCode::OK);
    let bodies = e.searches();
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    // 範囲が未来だけ (10-10〜10-20): 今日以前の段階には当てはまる日が無い。残るのは未済だけ
    let e = env(FakeHs::new()).await;
    let (s, _) = e
        .admin_get("?next_from=2026-10-10&next_to=2026-10-20")
        .await;
    assert_eq!(s, StatusCode::OK);
    let bodies = e.searches();
    assert!(!bodies.is_empty());
    for b in &bodies {
        for g in groups(b) {
            assert_eq!(flt(&g, "dealstage").unwrap()["value"], UNPROCESSED);
            let f = bpo13_filters(&g, "bpo_13");
            assert_eq!(f[0].0, "GTE");
            assert_eq!(f[0].1, midnight_utc_ms(2026, 10, 10).to_string());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn 最終架電日の範囲は_bpo_20_の_gte_lte_で_架電なしの段階は検索しない() {
    let d = |day: u32| midnight_utc_ms(2026, 9, day).to_string();
    let e = env(FakeHs::new()).await;
    let (s, v) = e
        .admin_get("?last_from=2026-09-01&last_to=2026-09-30")
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["scope"]["last_from"], "2026-09-01");
    assert_eq!(v["scope"]["last_to"], "2026-09-30");
    let bodies = e.searches();
    // 既定は 3 段階だが、最終架電日なし (NOT_HAS) の段階は範囲と矛盾するので出さない => 2 段階
    assert_eq!(bodies.len(), 2);
    for b in &bodies {
        for g in groups(b) {
            assert_eq!(
                bpo13_filters(&g, "bpo_20"),
                [("GTE".to_string(), d(1)), ("LTE".to_string(), d(30))],
                "{g}"
            );
        }
    }
    // 片側だけ
    let e = env(FakeHs::new()).await;
    let (s, _) = e.admin_get("?last_from=2026-09-01").await;
    assert_eq!(s, StatusCode::OK);
    for b in e.searches() {
        for g in groups(&b) {
            assert_eq!(flt(&g, "bpo_20").unwrap()["operator"], "GTE");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn 範囲を含む全ての組み合わせで_search_の上限に収まる() {
    let nexts = [
        "",
        "&next_from=2026-10-01",
        "&next_to=2026-10-31",
        "&next_from=2026-10-01&next_to=2026-10-31",
        "&next_from=2026-10-10&next_to=2026-10-20",
        "&next_from=2026-09-01&next_to=2026-10-03",
    ];
    let lasts = [
        "",
        "&last_from=2026-09-01",
        "&last_to=2026-09-30",
        "&last_from=2026-09-01&last_to=2026-09-30",
    ];
    let mut combos = 0;
    let mut searched = 0;
    for sort in [
        "default",
        "next_call_asc",
        "next_call_desc",
        "last_call_asc",
        "last_call_desc",
    ] {
        for due in ["all", "today"] {
            for owner in ["all", "unassigned", "555"] {
                for stage in ["", "&stage=1095387442", "&stage=1095387445"] {
                    for n in nexts {
                        for l in lasts {
                            let e = env(FakeHs::new()).await;
                            let q = format!("?sort={sort}&due={due}&owner={owner}{stage}{n}{l}");
                            let (s, v) = e.admin_get(&q).await;
                            assert_eq!(s, StatusCode::OK, "{q}: {v}");
                            for b in e.searches() {
                                searched += 1;
                                let gs = groups(&b);
                                assert!(!gs.is_empty() && gs.len() <= 5, "{q}");
                                let total: usize = gs
                                    .iter()
                                    .map(|g| g["filters"].as_array().unwrap().len())
                                    .sum();
                                assert!(total <= 18, "全体 {total}: {q}");
                                for g in &gs {
                                    let n = g["filters"].as_array().unwrap().len();
                                    assert!(n <= 6, "グループあたり {n}: {q} {g}");
                                }
                            }
                            combos += 1;
                        }
                    }
                }
            }
        }
    }
    assert_eq!(combos, 5 * 2 * 3 * 3 * 6 * 4);
    assert!(searched > combos / 2, "検索が行われている ({searched})");
}

#[tokio::test(flavor = "multi_thread")]
async fn 範囲で_search_から停止系を外せないときも後段で外し_件数を出す() {
    let mut f = FakeHs::new();
    with_relations(&mut f, &["1", "2"]);
    let d1 = Deal::new("1", UNPROCESSED)
        .p("bpo_3", "クレーム")
        .p("bpo_13", "2026-10-10");
    let d2 = Deal::new("2", UNPROCESSED).p("bpo_13", "2026-10-10");
    let e = env(f.page(Page::new(vec![d1, d2]))).await;
    let (s, v) = e
        .admin_get("?owner=555&next_from=2026-10-10&next_to=2026-10-20&last_from=2026-09-01&last_to=2026-09-30")
        .await;
    assert_eq!(s, StatusCode::OK);
    // 範囲 4 件 + owner + dealstage で 6。Search 側の停止条件は入れられない
    for b in e.searches() {
        for g in groups(&b) {
            assert!(flt(&g, "bpo_3").is_none());
        }
    }
    assert_eq!(ids(&v), ["2"]);
    assert_eq!(v["partial"]["excluded"]["stop_reason"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn 範囲が違う_cursor_は使えない() {
    let mk = || {
        FakeHs::new().page(
            Page::new(vec![Deal::new("1", FUZAI).p("bpo_13", "2026-10-01")])
                .total(80)
                .next("25"),
        )
    };
    let e = env(mk()).await;
    let (_, p1) = e.admin_get("?next_from=2026-10-01").await;
    let c = p1["next_cursor"].as_str().unwrap().to_string();
    let n = e.calls().len();
    for q in [
        "?next_from=2026-10-02",
        "?next_from=2026-10-01&next_to=2026-10-30",
        "?last_from=2026-09-01",
        "?sort=next_call_asc&next_from=2026-10-01",
        "?",
    ] {
        let (s, v) = e.admin_get(&format!("{q}&cursor={c}")).await;
        assert_eq!(
            (s, kind(&v)),
            (StatusCode::BAD_REQUEST, Some("cursor_mismatch")),
            "{q}"
        );
    }
    assert_eq!(e.calls().len(), n, "HubSpot を呼んだ");
    // 同じ条件なら進める
    let (s, _) = e
        .admin_get(&format!("?next_from=2026-10-01&cursor={c}"))
        .await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn 管理者以外は範囲を指定しても既定は自分の_owner_() {
    let e = env(FakeHs::new()).await;
    let (s, _) = e
        .bpo_get("?next_from=2026-10-01&next_to=2026-10-31&last_from=2026-09-01&last_to=2026-09-30")
        .await;
    assert_eq!(s, StatusCode::OK);
    for b in e.searches() {
        for g in groups(&b) {
            assert_eq!(flt(&g, "hubspot_owner_id").unwrap()["value"], BPO_OWNER_ID);
            assert!(g["filters"].as_array().unwrap().len() <= 6);
        }
    }
    // 他人を指定すれば範囲があっても見られる (その人の owner で絞る)
    let before = e.searches().len();
    let (s, _) = e.bpo_get("?owner=555&next_from=2026-10-01").await;
    assert_eq!(s, StatusCode::OK);
    for b in &e.searches()[before..] {
        for g in groups(b) {
            assert_eq!(flt(&g, "hubspot_owner_id").unwrap()["value"], "555");
        }
    }
}

// ---------------------------------------------------------------------------
// GET /api/crm/owners (管理者のみの担当者一覧)
// ---------------------------------------------------------------------------

fn owner(
    id: &str,
    first: Option<&str>,
    last: Option<&str>,
    email: Option<&str>,
    archived: bool,
) -> Value {
    let mut o = json!({"id": id, "archived": archived});
    if let Some(f) = first {
        o["firstName"] = json!(f);
    }
    if let Some(l) = last {
        o["lastName"] = json!(l);
    }
    if let Some(e) = email {
        o["email"] = json!(e);
    }
    o
}

fn owners_page(results: Vec<Value>, next: Option<&str>) -> Value {
    let mut v = json!({"results": results});
    if let Some(a) = next {
        v["paging"] = json!({"next": {"after": a}});
    }
    v
}

fn put_owner_pages(f: &mut FakeHs, archived: bool, after: &str, body: Value) {
    f.owner_list.insert((archived, after.to_string()), body);
}

async fn env_owner_ttl(fake: FakeHs, ttl: Duration) -> Env {
    let (client, hs) = start_hs(fake).await;
    let state = test_state(Some(client));
    let app = Router::new()
        .merge(super::routes::router_with_queue(
            CrmAccess::from_list(&format!("{ADMIN},{BPO}"))
                .with_test_role(ADMIN, CrmRole::Admin)
                .with_test_role(BPO, CrmRole::Bpo),
            CallQueueState::for_test(KEY, now_default()).with_owner_list_ttl(ttl),
        ))
        .route("/__test/session", post(inject_session))
        .with_state(state)
        .layer(SessionManagerLayer::new(MemoryStore::default()));
    let admin = login(&app, ADMIN, "google_oidc").await;
    let bpo = login(&app, BPO, "google_oidc").await;
    Env {
        app,
        hs,
        admin,
        bpo,
    }
}

impl Env {
    async fn owners(&self) -> (StatusCode, Value) {
        let (s, cc, v) = get_raw(&self.app, "/api/crm/owners", Some(&self.admin)).await;
        assert_eq!(cc, "no-store");
        (s, v)
    }
    fn owner_calls(&self) -> usize {
        self.count("GET /crm/v3/owners")
    }
}

fn names(v: &Value) -> Vec<(String, String, bool)> {
    v["owners"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| {
            (
                o["id"].as_str().unwrap().to_string(),
                o["name"].as_str().unwrap().to_string(),
                o["archived"].as_bool().unwrap(),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn owners_は未ログイン_パスワードログイン_社外で_hubspot_を呼ばず_管理者以外の_google_ログインには返す(
) {
    let e = env(FakeHs::new()).await;
    let (s, _, v) = get_raw(&e.app, "/api/crm/owners", None).await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::UNAUTHORIZED, Some("login_required"))
    );
    let c = login(&e.app, ADMIN, "password_internal").await;
    let (s, _, v) = get_raw(&e.app, "/api/crm/owners", Some(&c)).await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::FORBIDDEN, Some("google_login_required"))
    );
    let c = login(&e.app, OUTSIDER, "google_oidc").await;
    let (s, _, v) = get_raw(&e.app, "/api/crm/owners", Some(&c)).await;
    assert_eq!((s, kind(&v)), (StatusCode::FORBIDDEN, Some("forbidden")));
    assert_eq!(e.owner_calls(), 0, "HubSpot を呼んだ: {:?}", e.calls());
    assert!(e.calls().is_empty());
    // 管理者ではない Google ログインの人 (bpo) にも返す
    let (s, _, v) = get_raw(&e.app, "/api/crm/owners", Some(&e.bpo)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["owners"].is_array());
    assert_eq!(e.owner_calls(), 2, "有効 + 退職者");
}

#[tokio::test(flavor = "multi_thread")]
async fn owners_は_hubspot_未設定なら管理者も管理者以外も_503() {
    let app = make_app(test_state(None), now_default());
    let admin = login(&app, ADMIN, "google_oidc").await;
    let bpo = login(&app, BPO, "google_oidc").await;
    let (s, _, v) = get_raw(&app, "/api/crm/owners", Some(&admin)).await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::SERVICE_UNAVAILABLE, Some("not_configured"))
    );
    let (s, _, v) = get_raw(&app, "/api/crm/owners", Some(&bpo)).await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::SERVICE_UNAVAILABLE, Some("not_configured"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn owners_が_0_人でもエラーにしない() {
    let e = env(FakeHs::new()).await;
    let (s, v) = e.owners().await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["owners"], json!([]));
    assert_eq!(v["truncated"], json!(false));
    // 有効と退職者の 2 回だけ
    assert_eq!(e.owner_calls(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn owners_はページを跨いで退職者も集め_有効な人が先_名前順() {
    let mut f = FakeHs::new();
    put_owner_pages(
        &mut f,
        false,
        "",
        owners_page(
            vec![
                owner(
                    "30",
                    Some("ハナ"),
                    Some("テスト"),
                    Some("hana@example.test"),
                    false,
                ),
                owner(
                    "10",
                    Some("アキ"),
                    Some("サンプル"),
                    Some("aki@example.test"),
                    false,
                ),
            ],
            Some("cursor-2"),
        ),
    );
    put_owner_pages(
        &mut f,
        false,
        "cursor-2",
        owners_page(
            vec![owner("20", Some("イチロ"), Some("ダミー"), None, false)],
            None,
        ),
    );
    put_owner_pages(
        &mut f,
        true,
        "",
        owners_page(
            vec![owner(
                "99",
                Some("カツ"),
                Some("退職"),
                Some("old@example.test"),
                true,
            )],
            None,
        ),
    );
    let e = env(f).await;
    let (s, v) = e.owners().await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        names(&v),
        vec![
            ("10".into(), "サンプル アキ".into(), false),
            ("20".into(), "ダミー イチロ".into(), false),
            ("30".into(), "テスト ハナ".into(), false),
            ("99".into(), "退職 カツ".into(), true),
        ]
    );
    assert_eq!(v["owners"][0]["email"], json!("aki@example.test"));
    assert_eq!(v["owners"][1]["email"], Value::Null);
    // ページを追った: 有効 2 ページ + 退職者 1 ページ。2 ページ目は after 付き
    let log: Vec<String> =
        e.hs.lock()
            .unwrap()
            .log
            .iter()
            .filter(|(m, _)| m == "GET /crm/v3/owners")
            .map(|(_, q)| q.clone())
            .collect();
    assert_eq!(log.len(), 3, "{log:?}");
    assert!(log[0].contains("archived=false") && !log[0].contains("after="));
    assert!(log[1].contains("archived=false") && log[1].contains("after=cursor-2"));
    assert!(log[2].contains("archived=true"));
}

#[tokio::test(flavor = "multi_thread")]
async fn owners_の名前は姓名の欠損と同名を扱う() {
    let mut f = FakeHs::new();
    put_owner_pages(
        &mut f,
        false,
        "",
        owners_page(
            vec![
                owner("1", Some("名のみ"), None, Some("a@example.test"), false),
                owner("2", None, Some("姓のみ"), Some("b@example.test"), false),
                owner("3", None, None, Some("mail.local@example.test"), false),
                owner("4", Some("  "), Some(""), None, false),
                // 同名の 2 人は両方残り、email で見分けられる
                owner(
                    "5",
                    Some("同名"),
                    Some("太郎"),
                    Some("same1@example.test"),
                    false,
                ),
                owner(
                    "6",
                    Some("同名"),
                    Some("太郎"),
                    Some("same2@example.test"),
                    false,
                ),
                // ID の無い行は捨てる
                json!({"firstName": "ID無し"}),
            ],
            None,
        ),
    );
    let e = env(f).await;
    let (_, v) = e.owners().await;
    let got = names(&v);
    let name_of = |id: &str| got.iter().find(|(i, _, _)| i == id).unwrap().1.clone();
    assert_eq!(name_of("1"), "名のみ");
    assert_eq!(name_of("2"), "姓のみ");
    assert_eq!(name_of("3"), "mail.local");
    assert_eq!(name_of("4"), "(名前なし)");
    assert_eq!(name_of("5"), "太郎 同名");
    assert_eq!(name_of("6"), "太郎 同名");
    assert_eq!(got.len(), 6);
    assert_eq!(
        v["owners"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|o| o["name"] == "太郎 同名")
            .map(|o| o["email"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["same1@example.test", "same2@example.test"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn owners_の_hubspot_失敗は_error_kind_で返しキャッシュしない() {
    for (code, want) in [
        (429u16, "hubspot_rate_limited"),
        (401, "hubspot_auth"),
        (500, "hubspot_upstream"),
    ] {
        let mut f = FakeHs::new();
        f.owners_fail = Some(code);
        let e = env(f).await;
        let (s, v) = e.owners().await;
        assert_ne!(s, StatusCode::OK, "code={code} {v}");
        assert_eq!(kind(&v), Some(want), "code={code}");
        // 失敗は覚えない: 直ったらすぐ取れる
        e.hs.lock().unwrap().owners_fail = None;
        let (s, _) = e.owners().await;
        assert_eq!(s, StatusCode::OK, "code={code}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn owners_の_hubspot_タイムアウト() {
    let mut f = FakeHs::new();
    f.owner_list_delay = Duration::from_millis(1500);
    let e = env(f).await;
    let (s, v) = e.owners().await;
    assert_eq!(kind(&v), Some("hubspot_timeout"), "{s} {v}");
    assert_ne!(s, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn owners_は有効期間内は再取得せず期限が切れれば取り直す() {
    let mut f = FakeHs::new();
    put_owner_pages(
        &mut f,
        false,
        "",
        owners_page(vec![owner("1", Some("甲"), Some("乙"), None, false)], None),
    );
    let e = env(f).await;
    for _ in 0..3 {
        let (s, v) = e.owners().await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(names(&v).len(), 1);
    }
    assert_eq!(
        e.owner_calls(),
        2,
        "3 回呼んでも HubSpot は 2 回 (有効 + 退職者)"
    );

    // 有効期間 0 なら毎回取り直す (逆証明)
    let e0 = env_owner_ttl(FakeHs::new(), Duration::ZERO).await;
    e0.owners().await;
    e0.owners().await;
    assert_eq!(e0.owner_calls(), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn owners_は同時に冷えた要求を_1_回の取得にまとめる() {
    let mut f = FakeHs::new();
    f.owner_list_delay = Duration::from_millis(150);
    let e = env(f).await;
    let (a, b, c) = tokio::join!(e.owners(), e.owners(), e.owners());
    assert_eq!(a.0, StatusCode::OK);
    assert_eq!(b.0, StatusCode::OK);
    assert_eq!(c.0, StatusCode::OK);
    assert_eq!(e.owner_calls(), 2);
}

// ---------------------------------------------------------------------------
// 総数 (複数の段階にまたがる並びの先頭ページ)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn 先頭ページは残りの段階を数えて全体の総数を出す() {
    let mut f = FakeHs::new();
    with_relations(&mut f, &["1"]);
    let mut f = f.page(
        Page::new(vec![Deal::new("1", FUZAI).p("bpo_13", "2026-10-01")])
            .total(1605)
            .next("1"),
    );
    f.count_total = Some(10_000);
    let e = env(f).await;
    let (s, v) = e.admin_get("?q=%E6%A0%AA").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ids(&v), ["1"]);
    // 段階 1 は続きがあるので先頭ページは段階 1 だけ。残り 2 段階を 1 万件ずつ数える
    assert_eq!(v["total"], 21_605);
    let log = e.hs.lock().unwrap().log.clone();
    let counts: Vec<Value> = log
        .iter()
        .filter(|(c, _)| c.ends_with("/deals/search#count"))
        .map(|(_, b)| serde_json::from_str(b).unwrap())
        .collect();
    assert_eq!(counts.len(), 2);
    for b in &counts {
        assert_eq!(b["limit"], 1);
        assert_eq!(b["query"], "株", "キーワードは件数にも効かせる");
        assert!(b.get("after").is_none());
        assert!(b.get("sorts").is_none());
    }
    // 数える Search の条件は、その段階の一覧の Search と同じ (段階 2 = 未架電、段階 3 = 最終架電日あり)
    assert_eq!(
        flt(&groups(&counts[0])[0], "bpo_20").unwrap()["operator"],
        "NOT_HAS_PROPERTY"
    );
    assert_eq!(
        flt(&groups(&counts[1])[0], "bpo_20").unwrap()["operator"],
        "HAS_PROPERTY"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn 総数を数えられなければ_null_で一覧は返す() {
    let mut f = FakeHs::new();
    with_relations(&mut f, &["1"]);
    let mut f = f.page(
        Page::new(vec![Deal::new("1", FUZAI).p("bpo_13", "2026-10-01")])
            .total(1605)
            .next("1"),
    );
    f.count_total = None;
    let e = env(f).await;
    let (s, v) = e.admin_get("").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ids(&v), ["1"]);
    assert_eq!(v["total"], Value::Null, "一部の段階の件数を全体と偽らない");
}

#[tokio::test(flavor = "multi_thread")]
async fn 段階が一つなら数える_search_は足さない() {
    let mut f = FakeHs::new();
    with_relations(&mut f, &["1"]);
    let f = f.page(
        Page::new(vec![Deal::new("1", FUZAI).p("bpo_13", "2026-10-01")])
            .total(80)
            .next("1"),
    );
    let e = env(f).await;
    let (_, v) = e.admin_get("?due=today").await;
    assert_eq!(v["total"], 80);
    assert_eq!(e.count("/deals/search#count"), 0);
}

// ---------------------------------------------------------------------------
// パイプラインの切り替え (ユーザー決定 2026-10-08)
// ---------------------------------------------------------------------------

/// リクロジ受注管理_アポ前 (`default`)
const APO_PIPELINE: &str = "default";
const APO_UNPROCESSED: &str = "appointmentscheduled";
/// アポ前の `due` のステージ (14 個)
const APO_DUE: [&str; 14] = [
    "presentationscheduled",
    "decisionmakerboughtin",
    "closedwon",
    "122445644",
    "122445645",
    "1435377571",
    "1435377572",
    "1435440973",
    "1435376679",
    "1332175104",
    "1366400580",
    "qualifiedtobuy",
    "1387263026",
    "1430705153",
];
/// アポ前の `exclude` のステージ
const APO_EXCLUDED: [&str; 7] = [
    "51997752",
    "1404977820",
    "1251636516",
    "89363529",
    "999032072",
    "973220404",
    "1404735259",
];

fn stage_values(g: &Value) -> Vec<String> {
    let f = flt(g, "dealstage").unwrap();
    match f["operator"].as_str().unwrap() {
        "EQ" => vec![f["value"].as_str().unwrap().to_string()],
        "IN" => f["values"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap().to_string())
            .collect(),
        other => panic!("dealstage の演算子 {other}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn パイプラインの指定は表にあるものだけ() {
    let e = env(FakeHs::new()).await;
    for q in [
        "?pipeline=999",
        "?pipeline=21596025", // 納品管理 (対象外のパイプライン)
        "?pipeline=",
        "?pipeline=bpo_%E3%83%AA%E3%82%AF%E3%83%AD%E3%82%B8", // 名前では指定できない
        "?pipeline=default&pipeline=default",
    ] {
        let (s, v) = e.admin_get(q).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{q}");
        assert_eq!(v["error_kind"], "invalid_param", "{q}");
    }
    assert!(e.calls().is_empty(), "{:?}", e.calls());
    // 指定なしは既定 (bpo_リクロジ)。表にあるものは通る
    for (q, want) in [
        ("", PIPELINE),
        ("?pipeline=753186575", PIPELINE),
        ("?pipeline=default", APO_PIPELINE),
        ("?pipeline=62583420", "62583420"),
        ("?pipeline=21724969", "21724969"),
        ("?pipeline=681393283", "681393283"),
        ("?pipeline=913508269", "913508269"),
    ] {
        let (s, v) = e.admin_get(q).await;
        assert_eq!(s, StatusCode::OK, "{q}: {v}");
        assert_eq!(v["scope"]["pipeline"], want, "{q}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ステージの指定は選んだパイプラインの対象ステージだけ() {
    let e = env(FakeHs::new()).await;
    for q in [
        format!("?pipeline=default&stage={UNPROCESSED}"), // bpo_リクロジの未済
        format!("?stage={APO_UNPROCESSED}"),              // 既定 (bpo_リクロジ) にアポ前のステージ
        "?pipeline=default&stage=89363529".to_string(),   // アポ前の架電禁止先 (exclude)
        "?pipeline=default&stage=51997752".to_string(),   // TEL_アポ日確定 (exclude)
        "?pipeline=62583420&stage=155012220".to_string(), // T_ターゲット外案件 (exclude)
        format!("?pipeline=default&stage={APO_UNPROCESSED}&stage={FUZAI}"),
    ] {
        let (s, v) = e.admin_get(&q).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{q}");
        assert_eq!(v["error_kind"], "invalid_param", "{q}");
    }
    assert!(e.calls().is_empty(), "{:?}", e.calls());
    // `pipeline` が `stage` より後ろにあってもよい
    let (s, v) = e
        .admin_get(&format!(
            "?stage={APO_UNPROCESSED}&stage=closedwon&pipeline=default"
        ))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v["scope"]["stages"],
        json!([APO_UNPROCESSED, "closedwon"]),
        "昇順"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn アポ前の_search_は未済を常に_他は次回日が来たものだけ() {
    let e = env(FakeHs::new()).await;
    let today = midnight_utc_ms(2026, 10, 5).to_string();
    let mut want_due: Vec<String> = APO_DUE.iter().map(|s| s.to_string()).collect();
    want_due.sort();

    // 並びが最終架電日の古い順: キュー全体 (未済のグループ + 次回日が来たグループ) を段階ごとに
    let (s, v) = e.admin_get("?pipeline=default&sort=last_call_asc").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let b = e.searches();
    assert_eq!(b.len(), 2, "未架電 → 最終架電日の古い順");
    for body in &b {
        let gs = groups(body);
        assert_eq!(gs.len(), 2, "{body}");
        // 未済のグループ: 次回架電日の条件なし
        let all_group = gs
            .iter()
            .find(|g| stage_values(g) == [APO_UNPROCESSED])
            .expect("未済 (appointmentscheduled) のグループ");
        assert_eq!(
            flt(all_group, "dealstage").unwrap()["operator"],
            "EQ",
            "常に出すステージが 1 つなら EQ"
        );
        assert!(flt(all_group, "bpo_13").is_none(), "{all_group}");
        // 次回日が来たグループ: due のステージ 14 個を IN、bpo_13 <= 今日
        let due_group = gs
            .iter()
            .find(|g| stage_values(g).len() > 1)
            .expect("due のグループ");
        assert_eq!(flt(due_group, "dealstage").unwrap()["operator"], "IN");
        let mut got = stage_values(due_group);
        got.sort();
        assert_eq!(got, want_due);
        let d = flt(due_group, "bpo_13").unwrap();
        assert_eq!(
            (d["operator"].as_str(), d["value"].as_str()),
            (Some("LTE"), Some(today.as_str()))
        );
        for g in &gs {
            for x in APO_EXCLUDED {
                assert!(!stage_values(g).contains(&x.to_string()), "{x}");
            }
            assert!(!stage_values(g).contains(&UNPROCESSED.to_string()));
            assert_eq!(flt(g, "bpo_3").unwrap()["operator"], "NOT_HAS_PROPERTY");
        }
    }
    assert_eq!(v["scope"]["pipeline"], APO_PIPELINE);
    let mut want_scope: Vec<String> = want_due.clone();
    want_scope.push(APO_UNPROCESSED.to_string());
    want_scope.sort();
    assert_eq!(v["scope"]["stages"], json!(want_scope));

    // 既定の並び: ① 次回日が来たもの (未済 + due) → ② 未済で未架電 → ③ 未済で最終架電日あり
    let e = env(FakeHs::new()).await;
    let (s, _) = e.admin_get("?pipeline=default").await;
    assert_eq!(s, StatusCode::OK);
    let b = e.searches();
    assert_eq!(b.len(), 3);
    let g1 = groups(&b[0]);
    assert_eq!(g1.len(), 1);
    let mut got = stage_values(&g1[0]);
    got.sort();
    assert_eq!(got, want_scope);
    assert_eq!(flt(&g1[0], "bpo_13").unwrap()["value"], today);
    for body in &b[1..] {
        for g in groups(body) {
            assert_eq!(stage_values(&g), [APO_UNPROCESSED], "{g}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn 常に出すステージが無いパイプラインは次回日が来たものだけ() {
    // リクロジ_商談済リード: all のステージが無い → どの並びでも「次回日が来たもの」だけを検索する
    for sort in ["default", "last_call_asc", "last_call_desc"] {
        let e = env(FakeHs::new()).await;
        let (s, v) = e
            .admin_get(&format!("?pipeline=62583420&sort={sort}"))
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert!(!e.searches().is_empty());
        for b in e.searches() {
            for g in groups(&b) {
                assert_eq!(stage_values(&g).len(), 5, "{sort}: {g}");
                assert_eq!(flt(&g, "bpo_13").unwrap()["operator"], "LTE", "{sort}");
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn 常に出すステージが二つ以上なら_in_でまとめる() {
    // リクロジエージェント: TEL_未済・TEL_未済(30名未満)・新しい「未済」(D276)
    let e = env(FakeHs::new()).await;
    let (s, _) = e.admin_get("?pipeline=681393283").await;
    assert_eq!(s, StatusCode::OK);
    let b = e.searches();
    assert_eq!(b.len(), 3);
    for body in &b[1..] {
        for g in groups(body) {
            assert_eq!(flt(&g, "dealstage").unwrap()["operator"], "IN");
            assert_eq!(stage_values(&g), ["1016664325", "1025335864", "4766234337"]);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn 別パイプラインの行は後段で外す() {
    let mut f = FakeHs::new();
    with_relations(&mut f, &["1", "2", "3"]);
    let e = env(f.page(Page::new(vec![
        Deal::new("1", APO_UNPROCESSED).p("pipeline", APO_PIPELINE),
        // bpo_リクロジの行 (アポ前を選んでいるので対象外)
        Deal::new("2", UNPROCESSED),
        // アポ前の対象外ステージ
        Deal::new("3", "89363529").p("pipeline", APO_PIPELINE),
    ])))
    .await;
    let (s, v) = e.admin_get("?pipeline=default&due=today").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ids(&v), ["1"]);
    assert_eq!(v["partial"]["excluded"]["out_of_scope"], 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn 表に無い_hubspot_のステージは対象外にして数を出す() {
    let mut f = FakeHs::new();
    with_relations(&mut f, &["1", "2"]);
    f.stages = Some(vec![
        (UNPROCESSED.to_string(), "未済".to_string()),
        (FUZAI.to_string(), "不在".to_string()),
        ("1500000001".to_string(), "新しいステージ".to_string()),
        ("1500000002".to_string(), "もう一つの新ステージ".to_string()),
    ]);
    // 別パイプラインの新ステージは、bpo_リクロジの数に入れない
    f.extra_pipelines = vec![
        json!({"id": APO_PIPELINE, "label": "アポ前", "displayOrder": 1,
        "stages": [{"id": APO_UNPROCESSED, "label": "未済", "displayOrder": 0},
                   {"id": "1600000001", "label": "アポ前の新ステージ", "displayOrder": 1}]}),
    ];
    let e = env(f.pages(vec![
        // 新ステージの行が (検索条件の外なのに) 返ってきても出さない
        Page::new(vec![
            Deal::new("1", "1500000001").p("bpo_13", "2026-10-01"),
            Deal::new("2", FUZAI).p("bpo_13", "2026-10-01"),
        ]),
        Page::new(vec![]),
    ]))
    .await;
    let (s, v) = e.admin_get("?due=today").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ids(&v), ["2"]);
    assert_eq!(v["partial"]["excluded"]["out_of_scope"], 1);
    assert_eq!(v["partial"]["unknown_stages"], 2);
    // 検索の本文に新ステージは入らない
    for b in e.searches() {
        for g in groups(&b) {
            assert!(!stage_values(&g).iter().any(|s| s.starts_with("15000")));
        }
    }
    // 行が 0 件のときも数を出す (ステージ名のキャッシュを使う)
    let (s, v) = e.admin_get("?pipeline=default&due=today").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ids(&v).len(), 0);
    assert_eq!(v["partial"]["unknown_stages"], 1);
    assert_eq!(v["partial"]["failed"], json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn 総数はパイプラインごとに残りの段階も数える() {
    let mut f = FakeHs::new();
    with_relations(&mut f, &["1"]);
    f.count_total = Some(7);
    let e = env(f.page(
        Page::new(vec![Deal::new("1", "1025346954")
            .p("pipeline", "681393283")
            .p("bpo_13", "2026-10-01")])
        .total(3),
    ))
    .await;
    let (s, v) = e.admin_get("?pipeline=681393283").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(ids(&v), ["1"]);
    assert!(v["next_cursor"].is_string());
    // 段階 1 の 3 件 + 残り 2 段階 × 7 件
    assert_eq!(v["total"], 3 + 7 * 2);
    let counts: Vec<Value> =
        e.hs.lock()
            .unwrap()
            .log
            .iter()
            .filter(|(c, _)| c.ends_with("#count"))
            .map(|(_, b)| serde_json::from_str(b).unwrap())
            .collect();
    assert_eq!(counts.len(), 2);
    for c in &counts {
        for g in groups(c) {
            assert_eq!(stage_values(&g), ["1016664325", "1025335864", "4766234337"]);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn 別パイプラインの_cursor_は使えない() {
    let mut f = FakeHs::new().page(
        Page::new(vec![
            Deal::new("1", APO_UNPROCESSED).p("pipeline", APO_PIPELINE)
        ])
        .next("1"),
    );
    with_relations(&mut f, &["1"]);
    let e = env(f).await;
    let (_, p1) = e.admin_get("?pipeline=default&due=today").await;
    let c = p1["next_cursor"].as_str().expect("cursor").to_string();
    let (s, v) = e.admin_get(&format!("?due=today&cursor={c}")).await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::BAD_REQUEST, Some("cursor_mismatch"))
    );
    let (s, _) = e
        .admin_get(&format!("?pipeline=default&due=today&cursor={c}"))
        .await;
    assert_eq!(s, StatusCode::OK);
}

/// HubSpot Search の上限に、全パイプライン × 並び × due × owner × 範囲で収まる
#[tokio::test(flavor = "multi_thread")]
async fn 全パイプラインで_search_の上限に収まる() {
    let mut combos = 0;
    for p in super::queue_pipelines::QUEUE_PIPELINES {
        for sort in [
            "default",
            "next_call_desc",
            "last_call_asc",
            "last_call_desc",
        ] {
            for due in ["all", "today"] {
                for owner in ["all", "555"] {
                    for r in [
                        "",
                        "&next_from=2026-10-01&next_to=2026-10-31",
                        "&next_from=2026-10-01&next_to=2026-10-31&last_from=2026-09-01&last_to=2026-09-30",
                    ] {
                        let e = env(FakeHs::new()).await;
                        let q = format!(
                            "?pipeline={}&sort={sort}&due={due}&owner={owner}{r}",
                            p.id
                        );
                        let (s, v) = e.admin_get(&q).await;
                        assert_eq!(s, StatusCode::OK, "{q}: {v}");
                        assert_eq!(v["scope"]["pipeline"], p.id);
                        for b in e.searches() {
                            let gs = groups(&b);
                            assert!(!gs.is_empty() && gs.len() <= 2, "{q}");
                            let total: usize = gs
                                .iter()
                                .map(|g| g["filters"].as_array().unwrap().len())
                                .sum();
                            assert!(total <= 12, "全体 {total}: {q}");
                            for g in &gs {
                                assert!(g["filters"].as_array().unwrap().len() <= 6, "{q} {g}");
                                // 選んだパイプラインの対象ステージだけ
                                for st in stage_values(g) {
                                    assert!(p.is_eligible(&st), "{q}: {st}");
                                }
                            }
                        }
                        combos += 1;
                    }
                }
            }
        }
    }
    assert_eq!(combos, 6 * 4 * 2 * 2 * 3);
}

#[test]
fn deal_in_queue_は表のパイプラインとステージの決まりに従う() {
    use super::call_queue::deal_in_queue;
    let today = jst_today_ms(now_default());
    let deal = |pipeline: &str, stage: &str, next: Option<&str>| {
        let mut properties = std::collections::BTreeMap::new();
        properties.insert("pipeline".to_string(), Some(pipeline.to_string()));
        properties.insert("dealstage".to_string(), Some(stage.to_string()));
        properties.insert("hubspot_owner_id".to_string(), Some("111".to_string()));
        if let Some(n) = next {
            properties.insert("bpo_13".to_string(), Some(n.to_string()));
        }
        crate::hubspot::HubSpotRecord {
            id: "1".into(),
            properties,
            created_at: None,
            updated_at: None,
            archived: false,
        }
    };
    // アポ前: 未済は常に、due は次回日が来たら、exclude・表に無いステージは出さない
    assert!(deal_in_queue(
        &deal(APO_PIPELINE, APO_UNPROCESSED, None),
        "111",
        today
    ));
    assert!(deal_in_queue(
        &deal(APO_PIPELINE, "closedwon", Some("2026-10-05")),
        "111",
        today
    ));
    assert!(!deal_in_queue(
        &deal(APO_PIPELINE, "closedwon", Some("2026-10-06")),
        "111",
        today
    ));
    assert!(!deal_in_queue(
        &deal(APO_PIPELINE, "closedwon", None),
        "111",
        today
    ));
    assert!(!deal_in_queue(
        &deal(APO_PIPELINE, "89363529", Some("2026-10-01")),
        "111",
        today
    ));
    assert!(!deal_in_queue(
        &deal(APO_PIPELINE, "1600000001", Some("2026-10-01")),
        "111",
        today
    ));
    // 別のパイプラインのステージ ID は、選んだパイプラインの決まりでは対象にならない
    assert!(!deal_in_queue(
        &deal(APO_PIPELINE, UNPROCESSED, None),
        "111",
        today
    ));
    // 表に無いパイプライン (納品管理) は出さない
    assert!(!deal_in_queue(
        &deal("21596025", UNPROCESSED, None),
        "111",
        today
    ));
    // 既定 (bpo_リクロジ) は従来どおり
    assert!(deal_in_queue(
        &deal(PIPELINE, UNPROCESSED, None),
        "111",
        today
    ));
    assert!(deal_in_queue(
        &deal(PIPELINE, FUZAI, Some("2026-10-05")),
        "111",
        today
    ));
    assert!(!deal_in_queue(
        &deal(PIPELINE, "1095457875", Some("2026-10-01")),
        "111",
        today
    ));
}

// ---------------------------------------------------------------------------
// GET /api/crm/call-queue/pipelines
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn パイプライン一覧は表の順で_hubspot_の名前と表に無いステージを付ける() {
    let mut f = FakeHs::new();
    f.stages = Some(vec![
        (UNPROCESSED.to_string(), "未済".to_string()),
        ("1095457875".to_string(), "アポ日確定".to_string()),
        ("1500000001".to_string(), "新しいステージ".to_string()),
    ]);
    f.extra_pipelines = vec![
        json!({"id": APO_PIPELINE, "label": "リクロジ受注管理_アポ前", "displayOrder": 1,
        "stages": [{"id": APO_UNPROCESSED, "label": "未済", "displayOrder": 0}]}),
    ];
    let e = env(f).await;
    let (s, cc, v) = get_raw(&e.app, "/api/crm/call-queue/pipelines", Some(&e.bpo)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(cc, "no-store");
    assert_eq!(v["default_pipeline"], PIPELINE);
    assert_eq!(v["labels_available"], true);
    let ps = v["pipelines"].as_array().unwrap();
    let got: Vec<&str> = ps.iter().map(|p| p["id"].as_str().unwrap()).collect();
    assert_eq!(
        got,
        [
            "753186575",
            "default",
            "62583420",
            "21724969",
            "681393283",
            "913508269"
        ]
    );
    let bpo = &ps[0];
    assert_eq!(bpo["label"], "bpo_リクロジ");
    assert_eq!(bpo["stages"].as_array().unwrap().len(), 19);
    assert_eq!(
        bpo["stages"][0],
        json!({"id": UNPROCESSED, "label": "未済", "rule": "all"})
    );
    let apo_fixed = bpo["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == "1095457875")
        .unwrap();
    assert_eq!(apo_fixed["rule"], "exclude");
    assert_eq!(apo_fixed["label"], "アポ日確定");
    // HubSpot の定義に無いステージは名前が null (ID を名前にしない)
    let fuzai = bpo["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == FUZAI)
        .unwrap();
    assert_eq!(fuzai["label"], Value::Null);
    assert_eq!(fuzai["rule"], "due");
    assert_eq!(
        bpo["unknown_stages"],
        json!([{"id": "1500000001", "label": "新しいステージ", "rule": "exclude"}])
    );
    assert_eq!(ps[1]["label"], "リクロジ受注管理_アポ前");
    assert_eq!(ps[1]["unknown_stages"], json!([]));
    // HubSpot にパイプラインが無いものは名前が null
    assert_eq!(ps[2]["label"], Value::Null);
    assert_eq!(e.count("/crm/v3/pipelines/deals"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn パイプライン一覧は名前を読めなくても_200_で返す() {
    let mut f = FakeHs::new();
    f.stages = None; // pipelines API が 500
    let e = env(f).await;
    let (s, _, v) = get_raw(&e.app, "/api/crm/call-queue/pipelines", Some(&e.admin)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["labels_available"], false);
    assert_eq!(v["pipelines"].as_array().unwrap().len(), 6);
    assert_eq!(v["pipelines"][0]["label"], Value::Null);
    assert_eq!(v["pipelines"][0]["stages"][0]["label"], Value::Null);
    assert_eq!(v["pipelines"][0]["stages"][0]["rule"], "all");
    // HubSpot 未設定も同じ
    let app = make_app(test_state(None), now_default());
    let c = login(&app, ADMIN, "google_oidc").await;
    let (s, _, v) = get_raw(&app, "/api/crm/call-queue/pipelines", Some(&c)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["labels_available"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn パイプライン一覧も認可の後で_クエリは受け付けない() {
    let e = env(FakeHs::new()).await;
    let (s, _, v) = get_raw(&e.app, "/api/crm/call-queue/pipelines", None).await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::UNAUTHORIZED, Some("login_required"))
    );
    let c = login(&e.app, OUTSIDER, "google_oidc").await;
    let (s, _, v) = get_raw(&e.app, "/api/crm/call-queue/pipelines", Some(&c)).await;
    assert_eq!((s, kind(&v)), (StatusCode::FORBIDDEN, Some("forbidden")));
    assert!(e.calls().is_empty(), "{:?}", e.calls());
    let (s, _, v) = get_raw(&e.app, "/api/crm/call-queue/pipelines?x=1", Some(&e.admin)).await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::BAD_REQUEST, Some("invalid_param"))
    );
}

// ---------------------------------------------------------------------------
// 1 ページのキャッシュ (30 秒。解決済みの担当者をキーに含む。認可は毎回)
// ---------------------------------------------------------------------------

const BPO2: &str = "bpo2@f-a-c.co.jp";
const BPO2_OWNER_ID: &str = "222";

/// Search 本文の担当者の絞り込み (EQ の値) に合う Deal だけを返す偽 HubSpot。
/// 担当 111 → Deal 1、担当 222 → Deal 2、絞り込みなし → 両方
fn owner_aware_fake() -> FakeHs {
    let mut f = FakeHs::new();
    f.owners.insert(BPO2.to_string(), BPO2_OWNER_ID.to_string());
    with_relations(&mut f, &["1", "2"]);
    f.search = Box::new(|body, _| {
        let owner = groups(body)
            .first()
            .and_then(|g| flt(g, "hubspot_owner_id"))
            .and_then(|f| f["value"].as_str().map(str::to_string));
        let deals: Vec<Deal> = [("1", BPO_OWNER_ID), ("2", BPO2_OWNER_ID)]
            .iter()
            .filter(|(_, o)| owner.as_deref().is_none_or(|w| w == *o))
            .map(|(id, o)| Deal::new(id, UNPROCESSED).p("hubspot_owner_id", o))
            .collect();
        (200, Page::new(deals).json())
    });
    f
}

#[tokio::test(flavor = "multi_thread")]
async fn ページのキャッシュは担当者ごとで_他人の担当のページを返さない() {
    let (client, hs) = start_hs(owner_aware_fake()).await;
    let app = Router::new()
        .merge(super::routes::router_with_queue(
            CrmAccess::from_list(&format!("{ADMIN},{BPO},{BPO2}"))
                .with_test_role(ADMIN, CrmRole::Admin)
                .with_test_role(BPO, CrmRole::Bpo)
                .with_test_role(BPO2, CrmRole::Bpo),
            CallQueueState::for_test(KEY, now_default()),
        ))
        .route("/__test/session", post(inject_session))
        .with_state(test_state(Some(client)))
        .layer(SessionManagerLayer::new(MemoryStore::default()));
    let a = login(&app, BPO, "google_oidc").await;
    let b = login(&app, BPO2, "google_oidc").await;
    let admin = login(&app, ADMIN, "google_oidc").await;
    let deal_searches = || hs.lock().unwrap().search_bodies().len();
    let get = |cookie: String, q: &'static str| {
        let app = app.clone();
        async move {
            let (s, _, v) = get_raw(&app, &format!("/api/crm/call-queue{q}"), Some(&cookie)).await;
            assert_eq!(s, StatusCode::OK, "{q}: {v}");
            v
        }
    };

    // A (担当 111) の既定 = 自分
    let v = get(a.clone(), "").await;
    assert_eq!(ids(&v), vec!["1"]);
    assert_eq!(deal_searches(), 1);
    // B (担当 222) は同じクエリ (既定 = 自分) でも A のページを受け取らない
    let v = get(b.clone(), "").await;
    assert_eq!(ids(&v), vec!["2"], "B に A の担当のページを返さない");
    assert_eq!(v["scope"]["owner"], "me");
    assert_eq!(deal_searches(), 2, "B の担当で読み直した");
    // A の 2 回目はキャッシュ (Search しない) で、中身は A の担当のまま
    let v = get(a.clone(), "").await;
    assert_eq!(ids(&v), vec!["1"]);
    assert_eq!(deal_searches(), 2);
    // 管理者が担当 111 を選ぶと、A の「自分」と同じ絞り込みなので同じキャッシュを使う。
    // scope は管理者の分 (owner=111, role=admin) を作り直す
    let v = get(admin.clone(), "?owner=111").await;
    assert_eq!(ids(&v), vec!["1"]);
    assert_eq!(v["scope"]["owner"], "111");
    assert_eq!(v["scope"]["role"], "admin");
    assert_eq!(deal_searches(), 2);
    // 全員分は別のキー
    let v = get(admin.clone(), "?owner=all").await;
    assert_eq!(ids(&v), vec!["1", "2"]);
    assert_eq!(deal_searches(), 3);
    // 続きの cursor は要求した本人に束縛される (キャッシュから返したページでも、A の cursor は B に使えない)
    let next = v["next_cursor"]
        .as_str()
        .expect("次の段階がある")
        .to_string();
    let (s, _, v2) = get_raw(
        &app,
        &format!("/api/crm/call-queue?owner=all&cursor={next}"),
        Some(&a),
    )
    .await;
    assert_eq!(
        (s, kind(&v2)),
        (StatusCode::BAD_REQUEST, Some("cursor_mismatch"))
    );
    // fresh=1 はキャッシュを使わない
    let v = get(a.clone(), "?fresh=1").await;
    assert_eq!(ids(&v), vec!["1"]);
    assert_eq!(deal_searches(), 4);
    // 認可は毎回: CRM の利用者でない人はキャッシュがあっても 403 で、中身を受け取らない
    let outsider = login(&app, OUTSIDER, "google_oidc").await;
    let (s, _, v) = get_raw(&app, "/api/crm/call-queue?owner=all", Some(&outsider)).await;
    assert_eq!((s, kind(&v)), (StatusCode::FORBIDDEN, Some("forbidden")));
    assert!(v.get("items").is_none());
    assert_eq!(deal_searches(), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn 先頭ページの段階の件数は_60_秒キャッシュし_欠けた応答はキャッシュしない() {
    let mut f = FakeHs::new();
    with_relations(&mut f, &["1"]);
    f.count_total = Some(7);
    let e = env(f.page(Page::new(vec![Deal::new("1", UNPROCESSED)]))).await;
    let (s, v) = e.admin_get("").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(e.count("/deals/search#count"), 2);
    let total = v["total"].clone();
    // limit が違えば別のページだが、段階の件数は同じ絞り込みなので数え直さない
    let (s, v) = e.admin_get("?limit=10").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["total"], total);
    assert_eq!(e.count("/deals/search#count"), 2, "件数はキャッシュ");
    assert_eq!(e.searches().len(), 2, "ページの Search は limit ごと");

    // 関連の読み取りが欠けた応答はキャッシュしない (次の要求で読み直す)
    let mut f = FakeHs::new();
    with_relations(&mut f, &["1"]);
    f.batch_fail.insert("contacts".to_string(), 500);
    let e = env(f.page(Page::new(vec![Deal::new("1", UNPROCESSED)]))).await;
    for _ in 0..2 {
        let (s, v) = e.admin_get("").await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert!(!v["partial"]["failed"].as_array().unwrap().is_empty());
    }
    assert_eq!(e.searches().len(), 2, "欠けた応答は毎回読み直す");
}

// ---------------------------------------------------------------------------
// 定義系キャッシュの先読み (有効期間の残り 20% 未満で、背景の優先度で読み直す)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn 担当者一覧は期限の近いうちに背景で読み直し_期限切れで待たせない() {
    let ttl = Duration::from_millis(600);
    let e = env_owner_ttl(FakeHs::new(), ttl).await;
    let (s, _) = e.owners().await;
    assert_eq!(s, StatusCode::OK);
    // 有効 + 退職者の 2 回
    assert_eq!(e.owner_calls(), 2);
    // 有効期間の 85% の時点: キャッシュから返し、裏で読み直しが始まる
    tokio::time::sleep(ttl * 85 / 100).await;
    let (s, _) = e.owners().await;
    assert_eq!(s, StatusCode::OK);
    for _ in 0..50 {
        if e.owner_calls() == 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(e.owner_calls(), 4, "背景で読み直した");
    // 最初の読み込みから見ると期限切れの時点でも、読み直した一覧が有効なのでその場では読まない
    tokio::time::sleep(ttl * 30 / 100).await;
    let (s, _) = e.owners().await;
    assert_eq!(s, StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(e.owner_calls(), 4);
}

#[test]
fn 先読みは同時に_1_本で_続けて始めない() {
    use super::call_queue::{refresh_due, RefreshGate};
    let g = RefreshGate::new();
    assert!(g.try_begin());
    assert!(!g.try_begin(), "走っている間は始めない");
    g.end();
    assert!(
        !g.try_begin(),
        "前回の開始から 30 秒は始めない (失敗が続くときに要求ごとに読まない)"
    );
    let ttl = Duration::from_secs(100);
    assert!(!refresh_due(Duration::from_secs(79), ttl));
    assert!(refresh_due(Duration::from_secs(80), ttl));
    assert!(refresh_due(Duration::from_secs(99), ttl));
    assert!(
        !refresh_due(Duration::from_secs(100), ttl),
        "期限切れはその場で読む"
    );
}

fn conditions_query(conditions: Value, suffix: &str) -> String {
    let mut params = reqwest::Url::parse("http://local.invalid/").unwrap();
    params
        .query_pairs_mut()
        .append_pair("conditions", &conditions.to_string());
    format!("?{}{}", params.query().unwrap(), suffix)
}

#[tokio::test]
async fn 追加条件は検索と件数に同じ値を渡しキャッシュを分離する() {
    let e = env(FakeHs::new()).await;
    let a = conditions_query(
        json!([{"property":"amount","operator":"GTE","values":["8000"]}]),
        "",
    );
    let b = conditions_query(
        json!([{"property":"amount","operator":"GTE","values":["9000"]}]),
        "",
    );
    assert_eq!(e.admin_get(&a).await.0, StatusCode::OK);
    let first = e.hs.lock().unwrap().search_calls;
    assert_eq!(first, 3, "従来の3段階だけ。条件による検索追加なし");
    assert_eq!(e.admin_get(&a).await.0, StatusCode::OK);
    assert_eq!(e.hs.lock().unwrap().search_calls, first);
    assert_eq!(e.admin_get(&b).await.0, StatusCode::OK);
    assert_eq!(e.hs.lock().unwrap().search_calls, first * 2);
    let hs = e.hs.lock().unwrap();
    let searches: Vec<Value> = hs
        .log
        .iter()
        .filter(|(path, _)| path.ends_with("/search"))
        .map(|(_, body)| serde_json::from_str(body).unwrap())
        .collect();
    assert!(!searches.is_empty());
    for body in searches {
        for group in body["filterGroups"].as_array().unwrap() {
            let fs = group["filters"].as_array().unwrap();
            assert!(fs.iter().any(|f| f["propertyName"] == "amount"
                && f["operator"] == "GTE"
                && (f["value"] == "8000" || f["value"] == "9000")));
            assert!(fs.len() <= 6);
        }
    }
}

#[tokio::test]
async fn 許可外の項目と型違いと上限超過は400で検索しない() {
    let e = env(FakeHs::new()).await;
    for conditions in [
        json!([{"property":"arbitrary_secret","operator":"EQ","values":["1"]}]),
        json!([{"property":"amount","operator":"CONTAINS_TOKEN","values":["1"]}]),
    ] {
        let (status, body) = e.admin_get(&conditions_query(conditions, "")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error_kind"], "invalid_conditions");
    }
    let conditions = json!(vec![
        json!({"property":"amount","operator":"GTE","values":["1"]});
        3
    ]);
    let (status,body)=e.admin_get(&conditions_query(conditions,"&owner=111&last_from=2026-10-01&last_to=2026-10-05&next_from=2026-10-01&next_to=2026-10-05")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], super::queue_property_filter::LIMIT_MESSAGE);
    assert_eq!(e.hs.lock().unwrap().search_calls, 0);
}

fn v2_query(gs: Value, sort: &str) -> String {
    let mut url = reqwest::Url::parse("http://sample.invalid/").unwrap();
    url.query_pairs_mut()
        .append_pair("condition_groups", &gs.to_string())
        .append_pair("sort", sort);
    format!("?{}", url.query().unwrap())
}
#[tokio::test]
async fn またはのまとまりは既存条件とのandで同じ三段階だけを検索する() {
    let e = env(FakeHs::new()).await;
    let gs = json!([[{"property":"amount","operator":"GTE","values":["17000"]}],[{"property":"amount","operator":"LTE","values":["29000"]}]]);
    assert_eq!(
        e.admin_get(&v2_query(gs.clone(), "default")).await.0,
        StatusCode::OK
    );
    let calls = e.hs.lock().unwrap().search_calls;
    assert_eq!(calls, 3);
    assert_eq!(
        e.admin_get(&v2_query(gs, "default")).await.0,
        StatusCode::OK
    );
    assert_eq!(e.hs.lock().unwrap().search_calls, calls);
    for body in e.hs.lock().unwrap().search_bodies() {
        let groups = body["filterGroups"].as_array().unwrap();
        assert!(groups.len() <= 5);
        assert!(
            groups
                .iter()
                .map(|g| g["filters"].as_array().unwrap().len())
                .sum::<usize>()
                <= 18
        );
        for group in groups {
            let fs = group["filters"].as_array().unwrap();
            assert!(fs.len() <= 6);
            assert!(fs.iter().any(|f| f["propertyName"] == "dealstage"));
            assert_eq!(
                fs.iter().filter(|f| f["propertyName"] == "amount").count(),
                1
            );
        }
    }
}
#[tokio::test]
async fn 項目順のページ送りは一段階で並びを変えたcursorを拒否する() {
    let mut f = FakeHs::new();
    f.search = Box::new(|_, _| {
        (
            200,
            Page::new(vec![Deal::new("701", UNPROCESSED)])
                .total(2)
                .next("1")
                .json(),
        )
    });
    let e = env(f).await;
    let q = v2_query(
        json!([[{"property":"amount","operator":"BETWEEN","values":["17","29"]}]]),
        "property:amount:asc",
    );
    let (status, body) = e.admin_get(&q).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 2);
    let cursor = body["next_cursor"].as_str().unwrap();
    assert_eq!(e.hs.lock().unwrap().search_calls, 1);
    assert_eq!(e.admin_get(&q).await.0, StatusCode::OK);
    assert_eq!(e.hs.lock().unwrap().search_calls, 1);
    let (s, _) = e.admin_get(&format!("{q}&cursor={cursor}")).await;
    assert_eq!(s, StatusCode::OK);
    let bodies = e.hs.lock().unwrap().search_bodies();
    assert_eq!(
        bodies[0]["sorts"],
        json!([{"propertyName":"amount","direction":"ASCENDING"}])
    );
    assert_eq!(bodies[1]["after"], "1");
    let (status, _) = e
        .admin_get(&format!("{}&cursor={cursor}", q.replace("asc", "desc")))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        e.admin_get(&q.replace("asc", "desc")).await.0,
        StatusCode::OK
    );
    assert_eq!(
        e.hs.lock().unwrap().search_bodies().last().unwrap()["sorts"][0]["direction"],
        "DESCENDING"
    );
}
#[tokio::test]
async fn まとまりの合成上限と許可外の並べ替えは400で検索しない() {
    let e = env(FakeHs::new()).await;
    let gs = json!(vec![
        vec![
            json!({"property":"amount","operator":"EQ","values":["17"]})
        ];
        3
    ]);
    let (s, v) = e.admin_get(&v2_query(gs, "default")).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(v["error_kind"], "condition_limit");
    assert_eq!(v["message"], super::queue_property_filter::LIMIT_MESSAGE);
    for name in ["outside_property", "sample_multi", "sample_json"] {
        let (s, v) = e.admin_get(&format!("?sort=property:{name}:asc")).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert_eq!(v["error_kind"], "invalid_conditions");
    }
    assert_eq!(e.hs.lock().unwrap().search_calls, 0);
}
#[tokio::test]
async fn 相対日付はjst午前零時で絶対値へ変わる() {
    let query = conditions_query(
        json!([{"property":"sample_date","operator":"TODAY","values":[]}]),
        "&sort=property:amount:asc",
    );
    for (utc, expected) in [
        ("2026-10-04T14:59:59Z", "1791072000000"),
        ("2026-10-04T15:00:00Z", "1791158400000"),
    ] {
        let e = env_at(FakeHs::new(), utc.parse().unwrap()).await;
        assert_eq!(e.admin_get(&query).await.0, StatusCode::OK);
        let hs = e.hs.lock().unwrap();
        assert_eq!(hs.search_calls, 1);
        for group in hs.search_bodies()[0]["filterGroups"].as_array().unwrap() {
            let date = group["filters"]
                .as_array()
                .unwrap()
                .iter()
                .find(|f| f["propertyName"] == "sample_date")
                .unwrap();
            assert_eq!(date["operator"], "BETWEEN");
            assert_eq!(date["value"], expected);
            assert_eq!(date["highValue"], expected);
        }
    }
}

#[tokio::test]
async fn 項目順でも停止理由とブロック理由を持つ架空案件は除外する() {
    let rows = vec![
        Deal::new("705", UNPROCESSED)
            .p("dealname", "sample")
            .p("amount", "23")
            .p("bpo_3", "架空の停止理由"),
        Deal::new("706", UNPROCESSED)
            .p("dealname", "sample")
            .p("amount", "23")
            .p("bpo_4", "架空のブロック理由"),
        Deal::new("707", UNPROCESSED)
            .p("dealname", "sample")
            .p("amount", "23"),
    ];
    let e = env(FakeHs::new().page(Page::new(rows))).await;
    let gs = json!([[{"property":"amount","operator":"GTE","values":["17"]},{"property":"dealname","operator":"EQ","values":["sample"]}],[{"property":"amount","operator":"LTE","values":["29"]},{"property":"dealname","operator":"EQ","values":["sample"]}]]);
    let (s, v) = e.admin_get(&v2_query(gs, "property:amount:asc")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ids(&v), vec!["707"]);
    assert_eq!(v["partial"]["excluded"]["stop_reason"], 2);
    assert_eq!(e.hs.lock().unwrap().search_calls, 1);
    let hs = e.hs.lock().unwrap();
    let body = &hs.search_bodies()[0];
    assert_eq!(body["filterGroups"].as_array().unwrap().len(), 4);
    assert!(body["filterGroups"]
        .as_array()
        .unwrap()
        .iter()
        .all(|g| g["filters"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["propertyName"] == "dealname" && f["value"] == "sample")));
}

#[tokio::test]
async fn 長い値を組み合わせた検索本文も送る前に400にする() {
    let e = env(FakeHs::new()).await;
    let gs = json!(vec![
        vec![
            json!({"property":"dealname","operator":"EQ","values":["x".repeat(200)]});
            5
        ];
        3
    ]);
    let (s, v) = e
        .admin_get(&format!(
            "{}&stage={UNPROCESSED}",
            v2_query(gs, "property:amount:asc")
        ))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(v["error_kind"], "condition_limit");
    assert_eq!(e.hs.lock().unwrap().search_calls, 0);
}

#[tokio::test]
async fn scope_all_combines_two_pipelines_in_one_search_and_keeps_stopped_and_phone_less_deals() {
    use super::queue_pipelines::{StageRule, QUEUE_PIPELINES};
    let second = &QUEUE_PIPELINES[1];
    let stop = QUEUE_PIPELINES[0]
        .stages
        .iter()
        .find(|(_, r)| *r == StageRule::Exclude)
        .unwrap()
        .0;
    let second_stage = second.stages[0].0;
    let mut phone_less = Deal::new("703", UNPROCESSED);
    phone_less.unset("bpo_29");
    let rows = vec![
        Deal::new("701", stop)
            .p("bpo_3", "架空の確認待ち")
            .p("bpo_4", "架空の停止理由"),
        Deal::new("702", second_stage).p("pipeline", second.id),
        phone_less,
        Deal::new("704", "780001"),
    ];
    let mut fake = FakeHs::new().page(Page::new(rows).total(73).next("4"));
    fake.stages.as_mut().unwrap().extend([
        (stop.to_string(), "架空の終了ステージ".into()),
        ("780001".into(), "架空の追加ステージ".into()),
    ]);
    fake.extra_pipelines.push(json!({"id":second.id,"label":"架空の第二パイプライン","stages":[{"id":second_stage,"label":"架空の開始ステージ"}]}));
    let e = env(fake).await;
    let query = format!("?pipelines={},{}&scope=all", second.id, PIPELINE);
    let (s, v) = e.admin_get(&query).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(ids(&v), vec!["701", "702", "703", "704"]);
    assert_eq!(v["total"], 73);
    assert_eq!(v["items"][0]["stop"]["prohibited_reason"], "架空の確認待ち");
    assert_eq!(v["items"][0]["stop"]["block_reason"], "架空の停止理由");
    assert_eq!(v["items"][2]["phone"], Value::Null);
    assert_eq!(v["partial"]["excluded"]["no_phone"], 0);
    assert_eq!(v["scope"]["target"], "all");
    assert_eq!(v["partial"]["unknown_stages"], 0);
    assert_eq!(v["scope"]["sort"], "created_desc");
    let body = &e.searches()[0];
    assert_eq!(body["filterGroups"].as_array().unwrap().len(), 1);
    let mut expected = vec![UNPROCESSED, FUZAI, stop, second_stage, "780001"];
    expected.sort();
    expected.dedup();
    assert_eq!(
        body["filterGroups"][0]["filters"],
        json!([{"propertyName":"dealstage","operator":"IN","values":expected}])
    );
    assert_eq!(
        body["sorts"],
        json!([{"propertyName":"createdate","direction":"DESCENDING"}])
    );
    let (s2, v2) = e
        .admin_get(&format!("?scope=all&pipelines={PIPELINE},{}", second.id))
        .await;
    assert_eq!(s2, StatusCode::OK);
    assert_eq!(v2["total"], 73);
    assert_eq!(e.searches().len(), 1);
    let cursor = v["next_cursor"].as_str().unwrap();
    let (s3, _) = e
        .admin_get(&format!(
            "?pipelines={PIPELINE},{}&cursor={}",
            second.id,
            urlencoding::encode(cursor)
        ))
        .await;
    assert_eq!(s3, StatusCode::BAD_REQUEST);
    assert_eq!(e.searches().len(), 1);
    let (stage_status, _) = e
        .admin_get(&format!(
            "?pipelines={PIPELINE},{}&scope=all&stage={second_stage}",
            second.id
        ))
        .await;
    assert_eq!(stage_status, StatusCode::OK);
    assert_eq!(
        e.searches().last().unwrap()["filterGroups"][0]["filters"][0]["values"],
        json!([second_stage])
    );
}

#[tokio::test]
async fn scope_calling_combines_stage_rules_without_multiplying_phases() {
    use super::queue_pipelines::QUEUE_PIPELINES;
    let second = &QUEUE_PIPELINES[1];
    let e = env(FakeHs::new()).await;
    let (s, v) = e
        .admin_get(&format!("?pipelines={PIPELINE},{}", second.id))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(e.searches().len(), 3);
    let bodies = e.searches();
    let stage = &bodies[0]["filterGroups"][0]["filters"][0];
    let values = stage["values"].as_array().unwrap();
    assert!(values.contains(&json!(UNPROCESSED)));
    assert!(values.contains(&json!(FUZAI)));
    assert!(values.contains(&json!(second.eligible_stages()[0])));
    for b in bodies {
        let gs = groups(&b);
        assert!(gs.len() <= 5);
        assert!(gs
            .iter()
            .all(|g| g["filters"].as_array().unwrap().len() <= 6));
    }
}

#[tokio::test]
async fn scope_rejects_conflicting_or_unknown_pipelines_and_unknown_selected_stages_before_search()
{
    let e = env(FakeHs::new()).await;
    for q in [
        format!("?pipeline={PIPELINE}&pipelines={PIPELINE}"),
        "?pipelines=not-allowed".into(),
        format!("?pipelines={PIPELINE},not-allowed"),
        "?pipelines=".into(),
        format!("?pipeline={PIPELINE}&scope=all&stage=780999"),
    ] {
        let (s, _) = e.admin_get(&q).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{q}");
    }
    assert!(e.searches().is_empty());
}

#[tokio::test]
async fn scope_union_and_all_mode_still_reject_excess_groups_or_filters_before_search() {
    use super::queue_pipelines::QUEUE_PIPELINES;
    let e = env(FakeHs::new()).await;
    let groups = json!([[{"property":"amount","operator":"GTE","values":["17"]}],[{"property":"amount","operator":"LTE","values":["29"]}],[{"property":"amount","operator":"EQ","values":["23"]}]]);
    let q = format!(
        "{}&pipelines={PIPELINE},{}",
        v2_query(groups, "default"),
        QUEUE_PIPELINES[1].id
    );
    let (s, v) = e.admin_get(&q).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(v["error_kind"], "condition_limit");
    let cs = json!(vec![
        json!({"property":"amount","operator":"GTE","values":["17"]});
        6
    ]);
    let (s, v) = e
        .admin_get(&format!(
            "?scope=all&conditions={}",
            urlencoding::encode(&cs.to_string())
        ))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(v["error_kind"], "condition_limit");
    assert!(e.searches().is_empty());
}

#[tokio::test]
async fn 取引ステージの条件は選んだパイプラインのステージだけで検索の本文に入る() {
    use super::queue_pipelines::QUEUE_PIPELINES;
    let e = env(FakeHs::new()).await;
    let stage = |v: &str| json!([[{"property":"dealstage","operator":"IN","values":[v]}]]);
    // 選んだパイプライン (既定) のステージ → 200 で、検索の全グループに dealstage の条件が入る
    let (s, _) = e
        .admin_get(&format!(
            "{}&pipeline={PIPELINE}",
            v2_query(stage("1095387443"), "default")
        ))
        .await;
    assert_eq!(s, StatusCode::OK);
    let bodies = e.searches();
    assert!(!bodies.is_empty());
    for body in bodies {
        for g in groups(&body) {
            let fs = g["filters"].as_array().unwrap();
            assert!(
                fs.iter().any(|f| f["propertyName"] == "dealstage"
                    && f["operator"] == "IN"
                    && f["values"] == json!(["1095387443"])),
                "条件のステージが検索に入る: {fs:?}"
            );
        }
    }
    let before = e.hs.lock().unwrap().search_calls;
    // 別パイプラインのステージ・定義の選択肢にだけある値 → 400 で検索しない
    let other = QUEUE_PIPELINES[1].stages[0].0;
    for bad in [other, "mixed-other-pipeline", "nope"] {
        let (s, v) = e
            .admin_get(&format!(
                "{}&pipeline={PIPELINE}",
                v2_query(stage(bad), "default")
            ))
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
        assert_eq!(v["error_kind"], "invalid_conditions");
    }
    // パイプラインを足すと、そのステージも選べる
    let (s, _) = e
        .admin_get(&format!(
            "{}&pipelines={PIPELINE},{}",
            v2_query(stage(other), "default"),
            QUEUE_PIPELINES[1].id
        ))
        .await;
    assert_eq!(s, StatusCode::OK);
    assert!(e.hs.lock().unwrap().search_calls > before);
}
#[tokio::test]
async fn 担当者を選ぶ項目は数字のidだけ受け付ける() {
    let e = env(FakeHs::new()).await;
    let q = |v: &str| {
        v2_query(
            json!([[{"property":"hubspot_owner_id","operator":"IN","values":[v]}]]),
            "default",
        )
    };
    assert_eq!(e.admin_get(&q("123456")).await.0, StatusCode::OK);
    assert!(e.searches().iter().all(|b| groups(b).iter().all(|g| {
        g["filters"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["propertyName"] == "hubspot_owner_id" && f["values"] == json!(["123456"]))
    })));
    assert_eq!(e.admin_get(&q("abc")).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn 納品管理は架電の候補と件数検索に入らない() {
    let mut f = FakeHs::new();
    for (pid, sid) in [("21596025", "52016153"), ("743961896", "1082007419")] {
        f.extra_pipelines
            .push(json!({"id": pid, "label": "納品管理", "displayOrder": 9,
            "stages": [{"id": sid, "label": "納品管理ステージ", "displayOrder": 0}]}));
    }
    f.count_total = Some(7);
    with_relations(&mut f, &["1"]);
    let e = env(f.page(Page::new(vec![Deal::new("1", UNPROCESSED)]).total(3))).await;
    let (s, _, v) = get_raw(&e.app, "/api/crm/call-queue/pipelines", Some(&e.admin)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let pids: Vec<_> = v["pipelines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        pids,
        [
            "753186575",
            "default",
            "62583420",
            "21724969",
            "681393283",
            "913508269"
        ]
    );
    let scope = super::metric_prefs::value_scope();
    // 自分の項目だけは納品管理も選べる (2026-10-17 ユーザー決定)。
    assert_eq!(
        scope.pipelines,
        [pids.clone(), vec!["21596025", "743961896"]].concat()
    );
    assert!(scope.stages.contains(&"52016153".to_string()));
    assert!(scope.stages.contains(&"1082007419".to_string()));
    let (status, _, metric_options) = get_raw(
        &e.app,
        "/api/crm/call-queue/pipelines?scope=metrics",
        Some(&e.admin),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(metric_options["pipelines"].as_array().unwrap().len(), 8);
    assert_eq!(
        metric_options["pipelines"][6]["stages"][0]["label"],
        "納品管理ステージ"
    );
    let (s, v) = e.admin_get("").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["total"], 17); // 先頭3件 + 残り2段階 × 7件
    let counts: Vec<Value> =
        e.hs.lock()
            .unwrap()
            .log
            .iter()
            .filter(|(c, _)| c.ends_with("#count"))
            .map(|(_, b)| serde_json::from_str(b).unwrap())
            .collect();
    assert_eq!(counts.len(), 2);
    for c in counts {
        for g in groups(&c) {
            // 架電対象はステージ ID (HubSpot 全体で一意) で絞る。
            let values = stage_values(&g);
            assert!(!values.is_empty());
            assert!(values
                .iter()
                .all(|s| super::queue_pipelines::default_pipeline().is_eligible(s)));
            assert!(!stage_values(&g)
                .iter()
                .any(|s| s == "52016153" || s == "1082007419"));
        }
    }
    for pid in ["21596025", "743961896"] {
        let (s, v) = e.admin_get(&format!("?pipeline={pid}")).await;
        assert_eq!(
            (s, kind(&v)),
            (StatusCode::BAD_REQUEST, Some("invalid_param"))
        );
    }
}

// ---------------------------------------------------------------------------
// つながりやすさの点順 (作る順番 5-2。点はプロセス内に持ち、HubSpot では並べられない)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn 点順はテスターと管理者だけ_点が無ければ503_点があれば点の高い順に並べる() {
    use super::call_rank::{self, Slot, Table};
    use crate::auth::consulting_testers::ConsultingTesters;

    // 段階は既定の並びと同じ 3 つ。どの段階にも同じ 2 件を返す (枠の中で同じ取引は 1 回だけ入れる)
    let mut f = FakeHs::new().page(Page::new(vec![
        Deal::new("1", UNPROCESSED).p("gyoukai", "製造"),
        Deal::new("2", UNPROCESSED).p("gyoukai", "物流"),
    ]));
    with_relations(&mut f, &["1", "2"]);
    // 点のために読み直す取引の項目 (パイプラインと業種)
    f.put("deals", "1", &[("pipeline", PIPELINE), ("gyoukai", "製造")]);
    f.put("deals", "2", &[("pipeline", PIPELINE), ("gyoukai", "物流")]);
    let e = env(f).await;

    // 1) 管理者でない・テスターでない人には出さない。HubSpot も呼ばない
    let (s, v) = e.bpo_get("?sort=contact_score_desc").await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::FORBIDDEN, Some("score_sort_not_allowed"))
    );
    assert!(e.calls().is_empty(), "HubSpot を呼んだ: {:?}", e.calls());

    // 2) テスター (管理者でない) は通る。点がまだ作れていなければ 503
    let (client, _hs) =
        start_hs(FakeHs::new().page(Page::new(vec![Deal::new("9", UNPROCESSED)]))).await;
    let mut state = test_state(Some(client));
    Arc::get_mut(&mut state).unwrap().config.consulting_testers = ConsultingTesters::from_list(BPO);
    let app = make_app(state, now_default());
    let tester = login(&app, BPO, "google_oidc").await;
    let (s, _, v) = get_raw(
        &app,
        "/api/crm/call-queue?sort=contact_score_desc",
        Some(&tester),
    )
    .await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::SERVICE_UNAVAILABLE, Some("score_not_ready"))
    );

    // 3) 管理者も、点がまだ作れていなければ 503。HubSpot を読む前に断る
    let (s, v) = e.admin_get("?sort=contact_score_desc").await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::SERVICE_UNAVAILABLE, Some("score_not_ready"))
    );
    assert!(e.calls().is_empty(), "HubSpot を呼んだ: {:?}", e.calls());

    // 3-2) 「すべての取引」では点順を出さない (架電禁止・ブロックの取引が点で上に来るため)
    let (s, v) = e.admin_get("?scope=all&sort=contact_score_desc").await;
    assert_eq!(
        (s, kind(&v)),
        (StatusCode::BAD_REQUEST, Some("score_sort_not_allowed"))
    );
    assert!(e.calls().is_empty(), "HubSpot を呼んだ: {:?}", e.calls());

    // 4) 点が入っていれば、点の高い順に並べ、点と件数を返す
    //    業種「物流」は 60 本中 60 接触、「製造」は 60 本中 0 接触 (いずれも別の曜日・時間帯の枠)
    let mut table = Table::default();
    for _ in 0..60 {
        table.add(
            Some("物流"),
            Slot {
                weekday: 3,
                bucket: 9,
            },
            true,
        );
        table.add(
            Some("製造"),
            Slot {
                weekday: 3,
                bucket: 9,
            },
            false,
        );
    }
    call_rank::install_table_for_test(table, now_default());
    let (s, v) = e.admin_get("?sort=contact_score_desc").await;
    call_rank::clear_table_for_test();
    assert_eq!(s, StatusCode::OK, "{v}");
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{v}");
    // 読んだ順は 1 (製造) → 2 (物流)。点の高い順なので 2 が先頭
    assert_eq!(items[0]["deal_id"], "2");
    assert_eq!(items[1]["deal_id"], "1");
    let top = &items[0]["contact_score"];
    assert!(top["rate"].as_f64().unwrap() > items[1]["contact_score"]["rate"].as_f64().unwrap());
    // いまの枠は 0 本なので、業種の率に寄せた点になる (何件から出したかも返す)
    assert_eq!(top["basis"], "blend");
    assert_eq!(top["dials"], 0);
    assert_eq!(top["prior_dials"], 60);
    assert_eq!(top["prior_contacts"], 60);
    assert_eq!(v["scope"]["sort"], "contact_score_desc");
    assert_eq!(v["next_cursor"], Value::Null);
}

// ---------------------------------------------------------------------------
// 再契約の先の一覧 (`winback_queue.rs`、D98)
// ---------------------------------------------------------------------------

/// D173: 解約のあとに会社へ電話した取引は、電話していない分を最後まで出したあとに出す
#[tokio::test(flavor = "multi_thread")]
async fn 再契約の先は解約の後に電話した会社を一覧の下に回す() {
    const CS: &str = "21596025";
    const ENDED: &str = "52016159";
    let entered = format!("hs_v2_date_entered_{ENDED}");
    let ended = |id: &str| {
        Deal::new(id, ENDED)
            .p("pipeline", CS)
            .p(&entered, "2026-06-01T01:00:00Z")
    };
    let first = || Page::new(vec![ended("1"), ended("2")]).next("25");
    let last = || Page::new(vec![ended("3")]);
    let mut f = FakeHs::new().pages(vec![first(), last(), first(), last()]);
    let stage = |id: &str, label: &str| json!({"id": id, "label": label, "displayOrder": 0});
    f.extra_pipelines = vec![
        json!({"id": CS, "label": "納品管理", "displayOrder": 1, "stages": [
            stage("90598807", "解約済（充足）"),
            stage(ENDED, "解約済(成果不足)"),
            stage("52016158", "解約済(会社方針・その他)"),
        ]}),
    ];
    for (n, call) in [
        (1u64, "2026-08-01T01:00:00Z"),
        (2, "2026-05-01T01:00:00Z"),
        (3, ""),
    ] {
        let (deal, company) = (n.to_string(), format!("60{n}"));
        f.link(&deal, "contacts", &[(700 + n, None)]);
        f.contact(&format!("70{n}"), &[("lastname", "架空")]);
        f.link(&deal, "companies", &[(600 + n, None)]);
        f.company(
            &company,
            &[("name", "架空会社"), ("hs_last_logged_call_date", call)],
        );
        f.assocs.insert(
            ("companies".into(), "deals".into(), company),
            vec![(n, None)],
        );
    }
    let e = env(f).await;
    let mut seen = Vec::new();
    let mut path = "/winback".to_string();
    loop {
        let (s, v) = e.admin_get(&path).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let row = |i: &Value| {
            (
                i["deal_id"].as_str().unwrap().to_string(),
                i["winback"]["called_on"].as_str().map(String::from),
            )
        };
        let rows: Vec<_> = v["items"].as_array().unwrap().iter().map(row).collect();
        seen.push((rows, v["partial"]["winback"]["called"].as_u64().unwrap()));
        let Some(after) = v["next_after"].as_u64() else {
            break;
        };
        let mark = v["next_mark"].as_str().unwrap();
        path = format!("/winback?after={after}&mark={mark}");
    }
    let no = |id: &str| (id.to_string(), None);
    assert_eq!(
        seen,
        [
            (vec![no("2")], 1),
            (vec![no("3")], 0),
            (vec![("1".to_string(), Some("2026-08-01".to_string()))], 0),
            (vec![], 0),
        ]
    );
    let (s, _) = e.admin_get("/winback?mark=x").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

/// D147: 取引が 100 件以上付いた会社では、契約中・新しい取引があるだけでは外さず、注意を添えて出す。
/// 架電禁止で外すのは残す
#[tokio::test(flavor = "multi_thread")]
async fn 再契約の先は取引の多い会社では契約中と新しい取引で外さず注意を添える() {
    const CS: &str = "21596025";
    const ENDED: &str = "52016159";
    let entered = format!("hs_v2_date_entered_{ENDED}");
    let ended = |id: &str| {
        Deal::new(id, ENDED)
            .p("pipeline", CS)
            .p("kaiyaku", "架空の理由")
            .p(&entered, "2026-06-01T01:00:00Z")
    };
    let mut f = FakeHs::new().page(Page::new(vec![ended("1"), ended("2")]));
    let stage = |id: &str, label: &str| json!({"id": id, "label": label, "displayOrder": 0});
    f.extra_pipelines = vec![
        json!({"id": CS, "label": "納品管理", "displayOrder": 1, "stages": [
            stage("90598807", "解約済（充足）"),
            stage(ENDED, "解約済(成果不足)"),
            stage("52016158", "解約済(会社方針・その他)"),
        ]}),
    ];
    let old = ("createdate", "2025-01-01T00:00:00Z");
    // 会社 601 (取引 1) と 602 (取引 2) に、それぞれ 100 件の取引が付いている
    for (n, base) in [(1u64, 1000u64), (2, 2000)] {
        let (deal, company) = (n.to_string(), format!("60{n}"));
        f.link(&deal, "contacts", &[(700 + n, None)]);
        f.contact(&format!("70{n}"), &[("lastname", "架空")]);
        f.link(&deal, "companies", &[(600 + n, None)]);
        f.company(&company, &[("name", "架空会社")]);
        let mut deals = vec![(n, None)];
        for i in 1..100u64 {
            deals.push((base + i, None));
            f.put("deals", &(base + i).to_string(), &[old]);
        }
        f.assocs
            .insert(("companies".into(), "deals".into(), company), deals);
    }
    // 1 の会社: 契約が続いている取引と、解約より後に作られた取引がある
    f.put(
        "deals",
        "1001",
        &[old, ("pipeline", CS), ("dealstage", "52016156")],
    );
    f.put("deals", "1002", &[("createdate", "2026-07-01T00:00:00Z")]);
    // 2 の会社: 架電禁止の取引がある
    f.put("deals", "2001", &[old, ("bpo_3", "架空の理由")]);
    let e = env(f).await;
    let (s, v) = e.admin_get("/winback").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let ids: Vec<&str> = (v["items"].as_array().unwrap().iter())
        .map(|i| i["deal_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["1"]);
    assert_eq!(
        v["partial"]["winback"],
        json!({"days": 90, "blocked": 1, "contracted": 0, "newer_deal": 0, "unread": 0, "no_phone": 0, "called": 0})
    );
    assert_eq!(
        v["items"][0]["winback"]["notices"],
        json!([crate::flow::drafts::winback::MANY_COMPANY_DEALS_NOTE])
    );
}

/// D147 の確認の直し: 取引の多い会社は、101 件目より後ろの架電禁止も見つけて外す。
/// 全部は確かめられない (上限を超える) 会社は出さず「確かめられなかった」に数える
#[tokio::test(flavor = "multi_thread")]
async fn 再契約の先は取引の多い会社の取引を全部読み_後ろの架電禁止で外し_読み切れなければ出さない()
{
    use crate::flow::drafts::winback::MAX_MANY_COMPANY_DEALS;
    const CS: &str = "21596025";
    const ENDED: &str = "52016159";
    let entered = format!("hs_v2_date_entered_{ENDED}");
    let ended = |id: &str| {
        Deal::new(id, ENDED)
            .p("pipeline", CS)
            .p("kaiyaku", "架空の理由")
            .p(&entered, "2026-06-01T01:00:00Z")
    };
    let mut f = FakeHs::new().page(Page::new(vec![ended("1"), ended("2"), ended("3")]));
    let stage = |id: &str, label: &str| json!({"id": id, "label": label, "displayOrder": 0});
    f.extra_pipelines = vec![
        json!({"id": CS, "label": "納品管理", "displayOrder": 1, "stages": [
            stage("90598807", "解約済（充足）"),
            stage(ENDED, "解約済(成果不足)"),
            stage("52016158", "解約済(会社方針・その他)"),
        ]}),
    ];
    let old = ("createdate", "2025-01-01T00:00:00Z");
    // 会社 601 (取引 1) は 150 件、602 (取引 2) は 150 件、603 (取引 3) は上限を超える
    let sizes = [
        (1u64, 150u64),
        (2, 150),
        (3, MAX_MANY_COMPANY_DEALS as u64 + 2),
    ];
    for (n, size) in sizes {
        let base = n * 100_000;
        let (deal, company) = (n.to_string(), format!("60{n}"));
        f.link(&deal, "contacts", &[(700 + n, None)]);
        f.contact(&format!("70{n}"), &[("lastname", "架空")]);
        f.link(&deal, "companies", &[(600 + n, None)]);
        f.company(&company, &[("name", "架空会社")]);
        let mut deals = vec![(n, None)];
        for i in 1..size {
            deals.push((base + i, None));
            f.put("deals", &(base + i).to_string(), &[old]);
        }
        f.assocs
            .insert(("companies".into(), "deals".into(), company), deals);
    }
    // 1 の会社: 140 件目に架電禁止の取引がある (100 件までしか読まないと見落とす)
    f.put("deals", "100140", &[old, ("bpo_3", "架空の理由")]);
    let e = env(f).await;
    let (s, v) = e.admin_get("/winback").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let ids: Vec<&str> = (v["items"].as_array().unwrap().iter())
        .map(|i| i["deal_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["2"]);
    assert_eq!(
        v["partial"]["winback"],
        json!({"days": 90, "blocked": 1, "contracted": 0, "newer_deal": 0, "unread": 1, "no_phone": 0, "called": 0})
    );
    // 全部読んだので「100 件までしか確かめていません」は出ない
    assert_eq!(
        v["items"][0]["winback"]["notices"],
        json!([crate::flow::drafts::winback::MANY_COMPANY_DEALS_NOTE])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn 再契約の先は架電禁止と新しい取引のある会社を外し_何も書かない() {
    const CS: &str = "21596025";
    const ENDED: &str = "52016159";
    let entered = format!("hs_v2_date_entered_{ENDED}");
    let ended = |id: &str| {
        Deal::new(id, ENDED)
            .p("pipeline", CS)
            .p("kaiyaku", "架空の理由")
            .p(&entered, "2026-06-01T01:00:00Z")
    };
    let mut f =
        FakeHs::new().page(Page::new((1..=7).map(|i| ended(&i.to_string())).collect()).next("25"));
    let stage = |id: &str, label: &str| json!({"id": id, "label": label, "displayOrder": 0});
    f.extra_pipelines = vec![
        json!({"id": CS, "label": "納品管理", "displayOrder": 1, "stages": [
            stage("90598807", "解約済（充足）"),
            stage(ENDED, "解約済(成果不足)"),
            stage("52016158", "解約済(会社方針・その他)"),
        ]}),
    ];
    // 会社 60n に、取引 n と 90n が付いている
    for n in 1..=7u64 {
        let (deal, company) = (n.to_string(), format!("60{n}"));
        f.link(&deal, "contacts", &[(700 + n, None)]);
        f.contact(&format!("70{n}"), &[("lastname", "架空")]);
        f.link(&deal, "companies", &[(600 + n, None)]);
        f.company(&company, &[("name", "架空会社")]);
        f.assocs.insert(
            ("companies".into(), "deals".into(), company),
            vec![(n, None), (900 + n, None)],
        );
    }
    let old = ("createdate", "2025-01-01T00:00:00Z");
    f.put("deals", "901", &[old]);
    f.put("deals", "902", &[old, ("dealstage", "1016664339")]); // 解約済架電禁止先
    f.put("deals", "903", &[old, ("bpo_4", "架空の理由")]);
    f.put("deals", "904", &[("createdate", "2026-07-01T00:00:00Z")]);
    f.put("deals", "905", &[old, ("dealstage", "1095544632")]); // 担当者ブロックの疑い
                                                                // 906 は返らない (架電禁止でないと言えない)
                                                                // 解約より前に作られた契約が、いまも続いている
    f.put(
        "deals",
        "907",
        &[old, ("pipeline", CS), ("dealstage", "52016156")],
    );
    let e = env(f).await;

    let bpo = e.bpo_get("/winback").await;
    assert_eq!(
        (bpo.0, kind(&bpo.1)),
        (StatusCode::FORBIDDEN, Some("winback_not_allowed"))
    );
    assert!(e.calls().is_empty(), "断るときは HubSpot を呼ばない");

    let (s, v) = e.admin_get("/winback").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let ids: Vec<&str> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["deal_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["1", "5"]);
    assert_eq!(
        v["partial"]["winback"],
        json!({"days": 90, "blocked": 2, "contracted": 1, "newer_deal": 1, "unread": 1, "no_phone": 0, "called": 0})
    );
    assert_eq!(v["next_after"].as_u64(), Some(25));
    let first = &v["items"][0];
    assert_eq!(
        first["winback"],
        json!({"churned_on": "2026-06-01", "called_on": null, "notices": []})
    );
    assert_eq!(first["extra"][0]["value"], "架空の理由");
    assert!(v["items"][1]["winback"]["notices"][0]
        .as_str()
        .unwrap()
        .contains("担当者ブロックの疑い"));

    let calls = e.calls();
    assert!(
        calls
            .iter()
            .all(|c| c.starts_with("GET ") || c.ends_with("/search") || c.ends_with("/batch/read")),
        "読むだけ: {calls:?}"
    );
    let body = e.hs.lock().unwrap().search_bodies().remove(0);
    let groups = body["filterGroups"].as_array().unwrap();
    assert_eq!(groups.len(), 3);
    // JST 2026-10-05 の 90 日前 (7/7) の終わりまで
    let until = midnight_utc_ms(2026, 7, 7) + 15 * 60 * 60 * 1000 - 1;
    for g in groups {
        assert_eq!(g["filters"][1]["value"], until.to_string(), "{g}");
        assert_eq!(g["filters"].as_array().unwrap().len(), 5);
    }
}

// ---------------------------------------------------------------------------
// 「再架電日が来た」の並び (`recall_queue.rs`、D195・D200・D201)
// ---------------------------------------------------------------------------

/// 再架電日 (今日は 2026-10-05) が来たアポ前の取引を、まだかけていない分・かけた分に分けて出す。
/// かけたかは、取引の架電日と、コンタクトの発信の通話 (通話が無ければコンタクトの最終コンタクト) で見る
#[tokio::test(flavor = "multi_thread")]
async fn 再架電日が来た取引をまだかけていない分とかけた分に分ける() {
    let recall = |id: &str| {
        Deal::new(id, "presentationscheduled")
            .p("pipeline", "default")
            .p("risuto_saikadennbi", "2026-10-03")
            // アポ前に残る BPO の次回架電日は見ない
            .p("bpo_13", "2026-12-01")
    };
    let page = Page::new(vec![
        recall("1"),
        recall("2").p("risuto_kadennbi", "2026-10-04"),
        recall("3"),
        recall("4"),
        recall("5"),
        recall("6").p("forbidden_destination_of_call", "x"),
        recall("7"),
    ]);
    let mut f = FakeHs::new().pages(vec![page.clone(), page]);
    f.count_total = Some(4);
    for n in 1..=7u64 {
        f.link(&n.to_string(), "contacts", &[(700 + n, None)]);
        f.contact(&format!("70{n}"), &[("lastname", "架空")]);
    }
    let after = "2026-10-04T01:00:00Z";
    // 3: 再架電日のあとに発信した通話がある
    f.contact(
        "703",
        &[("lastname", "架空"), ("notes_last_contacted", after)],
    );
    f.assocs.insert(
        ("contacts".into(), "calls".into(), "703".into()),
        vec![(903, None)],
    );
    f.put(
        "calls",
        "903",
        &[("hs_timestamp", after), ("hs_call_direction", "OUTBOUND")],
    );
    // 4: 再架電日のあとは着信だけ (かけていない)
    f.contact(
        "704",
        &[("lastname", "架空"), ("notes_last_contacted", after)],
    );
    f.assocs.insert(
        ("contacts".into(), "calls".into(), "704".into()),
        vec![(904, None)],
    );
    f.put(
        "calls",
        "904",
        &[("hs_timestamp", after), ("hs_call_direction", "INBOUND")],
    );
    // 5: 通話の記録は無いが、コンタクトの最終コンタクトが再架電日のあと
    f.contact(
        "705",
        &[("lastname", "架空"), ("notes_last_contacted", after)],
    );
    // 7: 最終コンタクトが再架電日より前 (通話を読まない)
    f.contact(
        "707",
        &[
            ("lastname", "架空"),
            ("notes_last_contacted", "2026-09-20T01:00:00Z"),
        ],
    );
    let e = env(f).await;
    let (s, v) = e.admin_get("/recall").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let ids = |v: &Value| -> Vec<(String, String)> {
        (v["items"].as_array().unwrap().iter())
            .map(|i| {
                (
                    i["deal_id"].as_str().unwrap().to_string(),
                    i["recall"]["status"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    };
    let no = |id: &str| (id.to_string(), "not_called".to_string());
    assert_eq!(ids(&v), [no("1"), no("4"), no("7")]);
    assert_eq!(
        v["partial"]["recall"],
        json!({"called": 3, "unverified": 0, "no_phone": 0, "stopped": 1, "older": 4, "daily_limit": null})
    );
    assert_eq!(v["items"][0]["recall"]["recall_on"], "2026-10-03");
    // 架電禁止先の印は検索でも外す (担当の条件が無いときは 6 つに収まる)
    let body = &e.searches()[0];
    let g = &groups(body)[0];
    for p in ["bpo_3", "bpo_4", "forbidden_destination_of_call"] {
        assert_eq!(flt(g, p).unwrap()["operator"], "NOT_HAS_PROPERTY", "{p}");
    }
    assert_eq!(flt(g, "risuto_saikadennbi").is_some(), true);
    assert!(flt(g, "bpo_13").is_none());
    // 最終コンタクトが再架電日より前のコンタクトの通話は読まない
    let assoc: Vec<String> = (e.hs.lock().unwrap().log.iter())
        .filter(|(c, _)| c.contains("/contacts/calls/"))
        .map(|(_, b)| b.clone())
        .collect();
    assert_eq!(assoc.len(), 1);
    assert!(
        !assoc[0].contains("707") && assoc[0].contains("703"),
        "{assoc:?}"
    );
    // まだかけていない分を出し終えたので、次は先頭から、かけた分を読む
    assert_eq!(v["next_mark"], "called");
    assert_eq!(v["next_after"], 0);
    // 2 回目は、かけた分だけ
    let (s, v) = e.admin_get("/recall?after=0&mark=called").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let called = |id: &str| (id.to_string(), "called".to_string());
    assert_eq!(ids(&v), [called("2"), called("3"), called("5")]);
    assert_eq!(v["items"][1]["recall"]["called_on"], "2026-10-04");
    assert!(v["next_mark"].is_null());
    // 本人の分 (BPO の人は自分の担当だけ)
    let (s, v) = e.bpo_get("/recall").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["owner"], BPO_OWNER_ID);
    // 担当 1 人の並びには、1 日にかける数の目安を付ける (D247)
    assert_eq!(v["partial"]["recall"]["daily_limit"], 20);
    let last = e.searches().last().cloned().unwrap();
    assert_eq!(
        flt(&groups(&last)[0], "hubspot_owner_id").unwrap()["value"],
        BPO_OWNER_ID
    );
    let (s, _) = e.admin_get("/recall?mark=x").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

/// 通話を読めなかったときは、確かめる必要のあった取引だけ「かけたかを確かめられていません」と添えて出す
#[tokio::test(flavor = "multi_thread")]
async fn 再架電日の並びは通話を読めなければ確かめられていないと出す() {
    let recall = |id: &str| {
        Deal::new(id, "presentationscheduled")
            .p("pipeline", "default")
            .p("risuto_saikadennbi", "2026-10-03")
    };
    let mut f = FakeHs::new().page(Page::new(vec![recall("1"), recall("2")]));
    f.link("1", "contacts", &[(701, None)]);
    f.link("2", "contacts", &[(702, None)]);
    f.contact("701", &[("lastname", "架空")]);
    f.contact(
        "702",
        &[
            ("lastname", "架空"),
            ("notes_last_contacted", "2026-10-04T01:00:00Z"),
        ],
    );
    f.assocs.insert(
        ("contacts".into(), "calls".into(), "702".into()),
        vec![(902, None)],
    );
    f.batch_fail.insert("calls".into(), 500);
    let e = env(f).await;
    let (s, v) = e.admin_get("/recall").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let rows: Vec<(&str, &str)> = (v["items"].as_array().unwrap().iter())
        .map(|i| {
            (
                i["deal_id"].as_str().unwrap(),
                i["recall"]["status"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(rows, [("1", "not_called"), ("2", "unverified")]);
    assert_eq!(
        v["items"][1]["recall"]["notices"],
        json!(["かけたかを確かめられていません"])
    );
    assert_eq!(v["partial"]["failed"], json!(["calls"]));
}

/// D276: リクロジエージェントの新しい「未済」も、架電禁止・ブロックの理由・架電禁止先の印・電話番号なしを
/// ほかのステージと同じに外す。同じパイプラインの「未済＿エリア外」は出さない
#[tokio::test(flavor = "multi_thread")]
async fn エージェントの新しい未済も停止の理由があれば出さない() {
    const NEW: &str = "4766234337";
    let d = |id: &str, stage: &str| Deal::new(id, stage).p("pipeline", "681393283");
    let mut f = FakeHs::new();
    with_relations(&mut f, &["1", "2", "3", "4", "5"]);
    let page = Page::new(vec![
        d("1", NEW),
        d("2", NEW).p("bpo_3", "x"),
        d("3", NEW).p("bpo_4", "本部一括"),
        d("4", NEW).p("forbidden_destination_of_call", "はい"),
        d("5", "4766234338"),
        d("6", NEW).p("bpo_29", ""), // 電話番号が無い
    ]);
    // 1 段階目 (次回日が来た分) は 0 件で、いつも出す分が 2 段階目に出る
    let e = env(f.pages(vec![Page::new(vec![]), page, Page::new(vec![])])).await;
    let (s, v) = e.admin_get("?pipeline=681393283").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(ids(&v), ["1"]);
    assert_eq!(v["partial"]["excluded"]["stop_reason"], 3);
    assert_eq!(v["partial"]["excluded"]["out_of_scope"], 1);
    assert_eq!(v["partial"]["excluded"]["no_phone"], 1);
    // 検索でも外している (HubSpot に返させない)
    for body in e.searches() {
        for g in groups(&body) {
            if stage_values(&g).contains(&NEW.to_string()) {
                for p in ["bpo_3", "bpo_4"] {
                    assert_eq!(flt(&g, p).unwrap()["operator"], "NOT_HAS_PROPERTY");
                }
            }
        }
    }
}

/// 会社 60n に、取引 n と 90n が付いている
fn link_company(f: &mut FakeHs, n: u64, other: &[(&str, &str)]) {
    let company = format!("60{n}");
    f.link(&n.to_string(), "companies", &[(600 + n, None)]);
    f.company(&company, &[("name", "架空会社")]);
    f.assocs.insert(
        ("companies".into(), "deals".into(), company),
        vec![(n, None), (900 + n, None)],
    );
    if !other.is_empty() {
        f.put("deals", &format!("90{n}"), other);
    }
}

async fn notices(e: &Env, q: &str) -> (StatusCode, Value) {
    e.admin_get(&format!("/company-notices?{q}")).await
}

/// D284: 同じ会社の別の取引に印があっても、行は 1 件も減らない。一覧は会社の取引を読まない
#[tokio::test(flavor = "multi_thread")]
async fn 同じ会社の架電禁止では行を外さない() {
    for stage in ["4766234337", "1016664325"] {
        let mut f = FakeHs::new();
        link_company(&mut f, 1, &[("bpo_3", "架空の理由")]);
        link_company(&mut f, 2, &[("dealstage", "89363529")]);
        let mut own = Deal::new("3", stage);
        own.set("bpo_4", "架空の理由");
        let deals = vec![Deal::new("1", stage), Deal::new("2", stage), own]
            .into_iter()
            .map(|d| d.p("pipeline", "681393283"))
            .collect();
        let e = env(f.pages(vec![Page::new(vec![]), Page::new(deals), Page::new(vec![])])).await;
        let (s, v) = e.admin_get("?pipeline=681393283").await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(ids(&v), ["1", "2"], "その取引に印があるものだけを外す");
        assert_eq!(v["partial"]["excluded"]["stop_reason"], 1);
        assert!(!e.calls().iter().any(|c| c.contains("companies/deals")));
    }
}

/// D284・D285: 印の種類・取引の名前とリンク・契約中・会社なしを返す。自分の印は数えない
#[tokio::test(flavor = "multi_thread")]
async fn 同じ会社の取引の注意を返す() {
    let mut f = FakeHs::new();
    link_company(&mut f, 1, &[("dealstage", "1095387442")]); // 印なし
    link_company(
        &mut f,
        2,
        &[
            ("bpo_3", "架空の理由"),
            ("dealname", "架空の別取引"),
            ("dealstage", "1095387446"), // 担当者ブロック
        ],
    );
    link_company(&mut f, 3, &[("bpo_4", "架空の理由")]);
    link_company(&mut f, 4, &[("forbidden_destination_of_call", "はい")]);
    link_company(&mut f, 5, &[("dealstage", "1095544638")]); // 着信拒否
    link_company(&mut f, 6, &[("bpo_4", "本部一括")]);
    link_company(&mut f, 7, &[("dealstage", "973220404")]); // 本社一括のステージ
    link_company(
        &mut f,
        8,
        &[("pipeline", "21596025"), ("dealstage", "52016153")],
    ); // 契約中
    for n in 1..=8 {
        f.put("deals", &n.to_string(), &[("bpo_3", "自分の印")]);
    }
    // 9 は会社が付いていない
    let e = env(f).await;
    let (s, v) = notices(&e, "ids=1,2,3,4,5,6,7,8,9").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let it = |i: usize| &v["items"][i - 1];
    let blocked = json!(["同じ会社に架電禁止の取引があります"]);
    assert_eq!(it(1)["notices"], json!([]));
    assert_eq!(it(1)["read"], true);
    for (i, kinds) in [
        (2, json!(["架電禁止理由", "担当者ブロック"])),
        (3, json!(["ブロック"])),
        (4, json!(["架電禁止先"])),
        (5, json!(["着信拒否"])),
    ] {
        assert_eq!(it(i)["notices"], blocked, "{i}");
        assert_eq!(it(i)["blocked"], true);
        assert_eq!(it(i)["deals_total"], 1);
        assert_eq!(it(i)["deals"][0]["kinds"], kinds, "{i}");
    }
    assert_eq!(it(2)["deals"][0]["name"], "架空の別取引");
    assert!(it(2)["deals"][0]["url"].as_str().unwrap().contains("/902"));
    for (i, name) in [(6, "本部一括"), (7, "本社一括")] {
        let want = format!("同じ会社の別の取引が「{name}」です。かける前に確かめる");
        assert_eq!(it(i)["notices"], json!([want]));
        assert_eq!(it(i)["blocked"], false);
        assert_eq!(it(i)["deals"][0]["kinds"], json!([name]));
    }
    assert_eq!(it(8)["notices"], json!(["同じ会社が契約中です"]));
    assert_eq!(
        it(9)["notices"],
        json!(["会社では確かめられていません（取引に会社が付いていません）"])
    );
    // 関連 2 回 + 取引のまとめ読み 1 回。Search は使わない
    assert_eq!(e.calls().len(), 3, "{:?}", e.calls());
    assert_eq!(e.searches().len(), 0);
    // 控えから答える。fresh=1 なら読み直す
    let (_, again) = notices(&e, "ids=2,3").await;
    assert_eq!(again["items"][0], *it(2));
    assert_eq!(e.calls().len(), 3);
    notices(&e, "ids=2&fresh=1").await;
    assert_eq!(e.calls().len(), 6);
}

/// 読めなかったことを「印なし」に見せず、控えない
#[tokio::test(flavor = "multi_thread")]
async fn 会社の取引を読めなければ確かめられていないと返す() {
    let unread = json!(["会社では確かめられていません（読み取れませんでした）"]);
    // 取引のまとめ読みの失敗
    let mut f = FakeHs::new();
    link_company(&mut f, 1, &[("dealstage", "1095387442")]);
    f.batch_fail.insert("deals".into(), 400);
    let e = env(f).await;
    for _ in 0..2 {
        let (s, v) = notices(&e, "ids=1").await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["items"][0]["notices"], unread);
        assert_eq!(v["items"][0]["read"], false);
    }
    assert_eq!(e.count("objects/deals/batch/read"), 2, "控えずに読み直す");
    // 一部の取引が返らない
    let mut f = FakeHs::new();
    link_company(&mut f, 1, &[]);
    f.put("deals", "1", &[("dealname", "架空")]);
    let (_, v) = notices(&env(f).await, "ids=1").await;
    assert_eq!(v["items"][0]["notices"], unread);
    // 会社との関連の失敗
    let mut f = FakeHs::new();
    f.assoc_fail = Some(400);
    let (_, v) = notices(&env(f).await, "ids=1").await;
    assert_eq!(v["items"][0]["notices"], unread);
}

/// 取引の多い会社は 300 件まで読み、確かめきれていないと返す。見つけた印は出す
#[tokio::test(flavor = "multi_thread")]
async fn 取引の多い会社は上限まで読んで確かめきれていないと返す() {
    let mut f = FakeHs::new();
    f.link("1", "companies", &[(601, None)]);
    let deals: Vec<Target> = (1000..1400).map(|n| (n, None)).collect();
    f.assocs
        .insert(("companies".into(), "deals".into(), "601".into()), deals);
    for n in 1000..1400 {
        let props: &[(&str, &str)] = if n >= 1392 {
            &[("bpo_3", "架空の理由")]
        } else {
            &[("dealname", "架空")]
        };
        f.put("deals", &n.to_string(), props);
    }
    let e = env(f).await;
    let (s, v) = notices(&e, "ids=1").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v["items"][0]["notices"],
        json!([
            "同じ会社に架電禁止の取引があります",
            "同じ会社の取引が多く、確かめきれていません"
        ])
    );
    assert_eq!(v["items"][0]["deals_total"], 8);
    assert_eq!(v["items"][0]["deals"].as_array().unwrap().len(), 5);
    assert_eq!(e.count("objects/deals/batch/read"), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn 注意の口も認可と件数を確かめる() {
    let e = env(FakeHs::new()).await;
    let (s, _, _) = get_raw(&e.app, "/api/crm/call-queue/company-notices?ids=1", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let many: Vec<String> = (1..=51).map(|n| n.to_string()).collect();
    for q in [
        "",
        "ids=",
        "ids=x",
        "ids=1&a=b",
        &format!("ids={}", many.join(",")),
    ] {
        let (s, v) = notices(&e, q).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{q} {v}");
    }
    assert!(e.calls().is_empty());
}

/// D201: 架電禁止先の印が付いた取引は、架電一覧にも出さない (検索で外せないときも読んだ後に外す)
#[tokio::test(flavor = "multi_thread")]
async fn 架電禁止先の印が付いた取引は架電一覧に出さない() {
    let d1 = Deal::new("1", UNPROCESSED);
    let d2 = Deal::new("2", UNPROCESSED).p("forbidden_destination_of_call", "x");
    let e = env(FakeHs::new().page(Page::new(vec![d1, d2]))).await;
    let (s, v) = e.admin_get("").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let ids: Vec<&str> = (v["items"].as_array().unwrap().iter())
        .map(|i| i["deal_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["1"]);
    assert_eq!(v["partial"]["excluded"]["stop_reason"], 1);
}
