//! 取引 1 件を、配る所から再契約の先まで 1 工程ずつ進め、前の工程の終わりで次の人の「やること」に出るかを通しで見る。
//!
//! 部品ごとの試験では、つなぎ目の間に落ちる取引が見つからない。ここでは、状態を持つ偽の HubSpot を動かしながら
//! 周回 ([`FlowState::run_cycle`]) を回し、工程ごとに**出ている行の全部**が期待と同じかを比べる
//! (出るはずの行が 1 つだけ・前の行が消えた・担当と期限が合う、を同時に見る)。行が出たら下書きも作ってみる。
//!
//! - 工程の足し方: 話 (`tail` など) に `step` を 1 つ足す。期待する行は (番号, 担当, 期限)。
//!   まだ決まりの表に無い番号は、[`PENDING`] に書いておけば、表に入った時から自動で比べる
//! - 新しい番号・新しい部品を足したのに、ここを通らず、理由の一覧にも無ければ落ちる
//! - HubSpot への書き込みは 0 回 (書き込みの要求が来たら数えて落とす)
//!
//! 値はすべて架空。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde_json::{json, Value};

use super::detect::{jst, parse_hubspot_time, FlowRecord};
use super::drafts::switch::FlowSwitchMode;
use super::drafts::{self, DraftCtx};
use super::external::{self, ExternalPromise, ExternalWho, PhoneRead, PromiseRead};
use super::records::{self, Who};
use super::rules::{role_key, FlowConfig, PipelineDef, Pipelines, RecordSource, UNIT_LEAD};
use super::tests::{at, config, pipelines};
use super::worker::{FlowState, StoredSettings};
use super::FlowTask;
use crate::audit::fake_turso::start_sqlite_audit;
use crate::audit::AuditDb;
use crate::hubspot::{ClientOptions, HubSpotClient};

// ---------------------------------------------------------------------------
// 理由の一覧
// ---------------------------------------------------------------------------

/// つなぎ目のうち、わざと (または、まだ) 行を出さない所と、その理由
const NO_ROW: &[(&str, &str)] = &[
    (
        "J02",
        "リストの取り込みが終わった知らせは、取り込む側の仕事。取り込んだ後は J03 で見る",
    ),
    (
        "J05",
        "ステージの移し忘れは取引の項目から分からない。移した後は J06・J07 で見る",
    ),
    (
        "J12",
        "申込書を送った後の返事待ちは、送った事実が取引に無いので出せない。J10 が成約まで残る",
    ),
    (
        "J13",
        "申込書が返った事実が取引に無い。成約に移した後は J15・J17 で見る",
    ),
    (
        "J14",
        "計上・納品管理の取引は HubSpot のワークフローが作る。作られなかったときの行は無い",
    ),
    (
        "J26",
        "キャンセルの承認の行は無い。計上のステージに入った後を J15b で見る",
    ),
    ("J27", "毎朝の数は朝の知らせで送る。取引のやることではない"),
];

/// 決まりの表に入る前の番号。表に入ったら、話の中の期待が効き、通らなければ落ちる
const PENDING: &[(&str, &str)] = &[
    ("J06b", "FS が受け取った BPO のアポ。決まりの表の直しで入る"),
    (
        "J06c",
        "新規営業のアポの会議と案内の行。部品が先にできている",
    ),
    ("J08b", "商談メモが付いた行。部品が先にできている"),
    ("J17b", "初回の案内を送る行。決まりの表の直しで入る"),
    ("J20b", "掲載前の確認の行。決まりの表の直しで入る"),
    ("J22b", "掲載中の求人が 0 件の行。部品が先にできている"),
    ("J22c", "応募が無い週の行。部品が先にできている"),
    ("J22d", "定期 MTG の報告書の行。部品が先にできている"),
];

/// 行は出るが、下書きの部品が無い番号と、その理由
const NO_DRAFT: &[(&str, &str)] = &[
    (
        "J01",
        "目標は人が決める。目標の案の部品は別の番号 (週の決まり) で出す予定",
    ),
    ("J03", "配る案の部品がまだ無い"),
    (
        "J04",
        "架電の並びは架電一覧で見る。やることに付ける下書きは無い",
    ),
    (
        "J06b",
        "会議と案内の部品をこの番号へ広げる直しが、まだ入っていない",
    ),
    (
        "J11",
        "架電の並びは架電一覧で見る。やることに付ける下書きは無い",
    ),
    ("J15", "1 次チェックの照合の部品がまだ無い"),
    ("J15b", "キャンセルの承認の部品がまだ無い"),
    ("J16", "会計ソフトのファイルの部品がまだ無い"),
    ("J17", "担当を決めるのは人。候補を出す部品は無い"),
    ("J19", "初回 MTG の部品がまだ無い"),
    ("J20b", "掲載前の検査の部品がまだ無い"),
    (
        "J23",
        "継続の提案の部品をこの番号へ広げる直しが、まだ入っていない",
    ),
];

/// 部品はあるが、案件管理の中の計算 (求人の写し・議事) が要るので、ここでは作れない番号
const DRAFT_ELSEWHERE: &[(&str, &str)] = &[
    (
        "J20c",
        "議事の約束の下書きは、案件管理が読んだ議事から作る。部品の試験で見る",
    ),
    (
        "J21b",
        "応募の報告の下書きは、案件管理の応募の集計から作る。部品の試験で見る",
    ),
];

// ---------------------------------------------------------------------------
// 状態を持つ偽の HubSpot
// ---------------------------------------------------------------------------

type Key = (String, String);

#[derive(Default)]
struct World {
    /// (種類, ID) → 項目
    objects: BTreeMap<Key, BTreeMap<String, String>>,
    /// (種類, ID, 項目) → 変わった値 (古い順)
    history: HashMap<(Key, String), Vec<(String, String)>>,
    links: BTreeSet<(Key, Key)>,
    /// 担当者 1 人の件数だけを聞く Search の答え (1 人で大量に持つ人)
    totals: HashMap<String, u64>,
    writes: Vec<String>,
    /// 偽物が答え方を知らない要求 (黙って空を返さない)
    unknown: Vec<String>,
}

fn kind(s: &str) -> String {
    match s {
        "0-3" | "deal" => "deals",
        "0-2" | "company" => "companies",
        "0-1" | "contact" => "contacts",
        s => s,
    }
    .to_string()
}

/// 比べる数。日付だけの項目は、HubSpot と同じ UTC の 0 時
fn number(v: &str) -> Option<i64> {
    if let Ok(n) = v.parse::<i64>() {
        return Some(n);
    }
    let at = parse_hubspot_time(v)?.timestamp_millis();
    Some(if v.len() == 10 {
        at + 9 * 3_600_000
    } else {
        at
    })
}

impl World {
    fn set(&mut self, k: &str, id: &str, now: &str, props: &[(&str, &str)]) {
        let key = (kind(k), id.to_string());
        for (p, v) in props {
            self.objects
                .entry(key.clone())
                .or_default()
                .insert(p.to_string(), v.to_string());
            self.history
                .entry((key.clone(), p.to_string()))
                .or_default()
                .push((v.to_string(), now.to_string()));
        }
    }

    /// ステージを移す (入った時刻も入る)
    fn stage(&mut self, k: &str, id: &str, now: &str, pipeline: &str, stage: &str) {
        let (p, s) = if kind(k) == "deals" {
            ("pipeline", "dealstage")
        } else {
            ("hs_pipeline", "hs_pipeline_stage")
        };
        self.set(
            k,
            id,
            now,
            &[
                (p, pipeline),
                (s, stage),
                (&format!("hs_v2_date_entered_{stage}"), now),
                ("hs_v2_date_entered_current_stage", now),
            ],
        );
    }

    fn link(&mut self, a: (&str, &str), b: (&str, &str)) {
        let (a, b) = ((kind(a.0), a.1.to_string()), (kind(b.0), b.1.to_string()));
        self.links.insert((a.clone(), b.clone()));
        self.links.insert((b, a));
    }

    fn linked(&self, from: &Key, to: &str) -> Vec<String> {
        self.links
            .iter()
            .filter(|(a, b)| a == from && b.0 == to)
            .map(|(_, b)| b.1.clone())
            .collect()
    }

    fn holds(&mut self, id: &str, props: &BTreeMap<String, String>, f: &Value) -> bool {
        let name = f["propertyName"].as_str().unwrap_or("");
        let have = if name == "hs_object_id" {
            Some(id)
        } else {
            props
                .get(name)
                .map(String::as_str)
                .filter(|v| !v.is_empty())
        };
        let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), String::from);
        let one = text(&f["value"]);
        let values: Vec<String> = f["values"]
            .as_array()
            .into_iter()
            .flatten()
            .map(text)
            .collect();
        let order = |x: &str| have.and_then(number).zip(number(x)).map(|(a, b)| a.cmp(&b));
        match f["operator"].as_str().unwrap_or("") {
            "HAS_PROPERTY" => have.is_some(),
            "NOT_HAS_PROPERTY" => have.is_none(),
            "EQ" => have == Some(one.as_str()),
            "NEQ" => have.is_some() && have != Some(one.as_str()),
            "IN" => have.is_some_and(|h| values.iter().any(|v| v == h)),
            "NOT_IN" => have.is_some_and(|h| !values.iter().any(|v| v == h)),
            "GTE" => order(&one).is_some_and(|o| o.is_ge()),
            "GT" => order(&one).is_some_and(|o| o.is_gt()),
            "LTE" => order(&one).is_some_and(|o| o.is_le()),
            "LT" => order(&one).is_some_and(|o| o.is_lt()),
            "BETWEEN" => {
                order(&one).is_some_and(|o| o.is_ge())
                    && order(&text(&f["highValue"])).is_some_and(|o| o.is_le())
            }
            op => {
                self.unknown.push(format!("Search の演算子 {op}"));
                false
            }
        }
    }

    fn search(&mut self, k: &str, b: &Value) -> Value {
        let filters: Vec<Vec<Value>> = b["filterGroups"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|g| g["filters"].as_array().cloned().unwrap_or_default())
            .collect();
        let all: Vec<(String, BTreeMap<String, String>)> = self
            .objects
            .iter()
            .filter(|((x, _), _)| x == k)
            .map(|((_, id), p)| (id.clone(), p.clone()))
            .collect();
        let mut hit: Vec<(String, BTreeMap<String, String>)> = all
            .into_iter()
            .filter(|(id, p)| {
                filters.is_empty()
                    || filters
                        .iter()
                        .any(|g| g.iter().all(|f| self.holds(id, p, f)))
            })
            .collect();
        let sort = b["sorts"][0]["propertyName"]
            .as_str()
            .unwrap_or("hs_object_id");
        let value = |(id, p): &(String, BTreeMap<String, String>)| {
            let v = if sort == "hs_object_id" {
                Some(id)
            } else {
                p.get(sort)
            };
            (v.and_then(|v| number(v)), id.parse::<i64>().ok())
        };
        hit.sort_by_key(value);
        if b["sorts"][0]["direction"] == "DESCENDING" {
            hit.reverse();
        }
        let mut total = hit.len() as u64;
        if b["limit"] == 1 && total > 0 {
            for f in filters.iter().flatten() {
                if f["propertyName"] == "hubspot_owner_id" && f["operator"] == "EQ" {
                    if let Some(n) = f["value"].as_str().and_then(|o| self.totals.get(o)) {
                        total = *n;
                    }
                }
            }
        }
        let limit = b["limit"].as_u64().unwrap_or(10) as usize;
        let after: usize = b["after"]
            .as_str()
            .and_then(|a| a.parse().ok())
            .unwrap_or(0);
        let rows: Vec<Value> = hit
            .iter()
            .skip(after)
            .take(limit)
            .map(|(id, p)| json!({"id": id, "properties": p}))
            .collect();
        let mut out = json!({"total": total, "results": rows});
        if after + limit < hit.len() {
            out["paging"] = json!({"next": {"after": (after + limit).to_string()}});
        }
        out
    }

    fn record(&self, key: &Key, history: &Value) -> Option<Value> {
        let p = self.objects.get(key)?;
        let mut r = json!({"id": key.1, "properties": p});
        for name in history
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            let list: Vec<Value> = self
                .history
                .get(&(key.clone(), name.to_string()))
                .into_iter()
                .flatten()
                .rev()
                .map(|(v, t)| json!({"value": v, "timestamp": t, "sourceType": "CRM_UI"}))
                .collect();
            r["propertiesWithHistory"][name] = json!(list);
        }
        Some(r)
    }

    fn answer(&mut self, method: &str, path: &str, query: &str, b: &Value) -> Option<Value> {
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        let ids = || -> Vec<String> {
            b["inputs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|i| i["id"].as_str().map(String::from))
                .collect()
        };
        Some(match (method, parts.as_slice()) {
            ("GET", ["crm", "v3", "pipelines", "deals"]) => pipelines_json(&defs().deals),
            ("GET", ["crm", "v3", "pipelines", "0-421"]) => pipelines_json(&defs().applicants),
            ("GET", ["crm", "v3", "properties", _]) => {
                json!({"results": known_properties().iter().map(|n| json!({"name": n, "label": n, "type": "string", "fieldType": "text", "options": []})).collect::<Vec<_>>()})
            }
            ("GET", ["crm", "v3", "owners"]) => {
                let archived = query.contains("archived=true");
                let rows: Vec<Value> = OWNERS
                    .iter()
                    .filter(|_| !archived)
                    .map(owner_json)
                    .collect();
                json!({ "results": rows })
            }
            ("GET", ["crm", "v3", "owners", id]) => owner_json(OWNERS.iter().find(|o| o.0 == *id)?),
            ("POST", ["crm", "v3", "objects", k, "search"]) => self.search(&kind(k), b),
            ("POST", ["crm", "v3", "objects", k, "batch", "read"]) => {
                let rows: Vec<Value> = ids()
                    .into_iter()
                    .filter_map(|id| self.record(&(kind(k), id), &b["propertiesWithHistory"]))
                    .collect();
                json!({ "results": rows })
            }
            ("POST", ["crm", "v4", "associations", from, to, "batch", "read"]) => {
                let (mut results, mut none) = (Vec::new(), Vec::new());
                for id in ids() {
                    let tos = self.linked(&(kind(from), id.clone()), &kind(to));
                    if tos.is_empty() {
                        none.push(id);
                    } else {
                        let tos: Vec<Value> = tos
                            .iter()
                            .map(|t| json!({"toObjectId": t, "associationTypes": []}))
                            .collect();
                        results.push(json!({"from": {"id": id}, "to": tos}));
                    }
                }
                let mut v = json!({ "results": results });
                if !none.is_empty() {
                    v["errors"] = json!([{
                        "subCategory": "crm.associations.NO_ASSOCIATIONS_FOUND",
                        "context": {"fromObjectId": none}
                    }]);
                }
                v
            }
            ("GET", ["crm", "v4", "objects", from, id, "associations", to]) => {
                let tos: Vec<Value> = self
                    .linked(&(kind(from), id.to_string()), &kind(to))
                    .iter()
                    .map(|t| json!({"toObjectId": t, "associationTypes": []}))
                    .collect();
                json!({ "results": tos })
            }
            ("GET", ["crm", "v3", "objects", k, id]) => {
                let key = (kind(k), id.to_string());
                let mut r = self.record(&key, &Value::Null)?;
                let want = query
                    .split('&')
                    .find_map(|q| q.strip_prefix("associations="))
                    .unwrap_or("")
                    .replace("%2C", ",");
                for to in want.split(',').filter(|t| !t.is_empty()) {
                    let rows: Vec<Value> = self
                        .linked(&key, &kind(to))
                        .iter()
                        .map(|t| json!({"id": t, "type": "x"}))
                        .collect();
                    if !rows.is_empty() {
                        r["associations"][to] = json!({ "results": rows });
                    }
                }
                r
            }
            _ => return None,
        })
    }
}

type Shared = Arc<Mutex<World>>;

async fn fake(State(st): State<Shared>, req: Request<Body>) -> Response {
    let method = req.method().to_string();
    let path = req.uri().path().to_string();
    let query = req.uri().query().unwrap_or("").to_string();
    let body = to_bytes(req.into_body(), 1 << 20).await.unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let mut w = st.lock().unwrap();
    if method != "GET" && !path.ends_with("/search") && !path.ends_with("/batch/read") {
        w.writes.push(format!("{method} {path}"));
        return StatusCode::FORBIDDEN.into_response();
    }
    match w.answer(&method, &path, &query, &body) {
        Some(v) => Json(v).into_response(),
        None => {
            w.unknown.push(format!("{method} {path}"));
            StatusCode::NOT_FOUND.into_response()
        }
    }
}

/// (ID, メールの頭, チーム)
const OWNERS: &[(&str, &str, &str)] = &[
    ("101", "fs1", "新規営業"),
    ("102", "fs2", "新規営業"),
    ("201", "cs1", "コンサル"),
    ("301", "bpo1", "BPO_リクロジ"),
    // 取り込んだリストを配る前に持つ人
    ("901", "holder", "管理"),
];

fn owner_json(o: &(&str, &str, &str)) -> Value {
    json!({"id": o.0, "email": format!("{}@example.com", o.1), "lastName": "架空", "firstName": o.1,
           "archived": false, "teams": [{"id": "1", "name": o.2, "primary": true}]})
}

/// 見本のパイプラインに、話の途中で通るステージを足したもの
fn defs() -> Pipelines {
    let mut p = pipelines();
    for (pipeline, stage, label) in [
        (BPO, "1330563334", "商談未実施処理"),
        (SHO, "52035888", "Dヨミ：10％（担当者との価値合意）"),
    ] {
        let d = p.deals.iter_mut().find(|d| d.id == pipeline).unwrap();
        if !d.stages.iter().any(|(id, _)| id == stage) {
            d.stages.push((stage.into(), label.into()));
        }
    }
    p
}

fn pipelines_json(defs: &[PipelineDef]) -> Value {
    json!({ "results": defs.iter().enumerate().map(|(i, p)| json!({
        "id": p.id, "label": p.label, "displayOrder": i,
        "stages": p.stages.iter().enumerate().map(|(j, (id, l))| json!({"id": id, "label": l, "displayOrder": j})).collect::<Vec<_>>()
    })).collect::<Vec<_>>() })
}

/// 項目の一覧の口に答える名前 (決まりの表に出てくるもの)
fn known_properties() -> BTreeSet<String> {
    fn walk(v: &Value, out: &mut BTreeSet<String>) {
        match v {
            Value::Object(m) => {
                for (k, v) in m {
                    if let (true, Some(s)) = (k.contains("property") || k == "other", v.as_str()) {
                        out.insert(s.to_string());
                    }
                    walk(v, out);
                }
            }
            Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let mut out: BTreeSet<String> = [
        "dealname",
        "pipeline",
        "dealstage",
        "hs_pipeline",
        "hs_pipeline_stage",
        "createdate",
        "hs_createdate",
        "hs_object_source",
        "hs_object_source_detail_1",
        "hs_v2_date_entered_current_stage",
    ]
    .map(String::from)
    .into();
    walk(
        &serde_json::to_value(FlowConfig::default_rules()).unwrap(),
        &mut out,
    );
    out
}

// ---------------------------------------------------------------------------
// 話を進める所
// ---------------------------------------------------------------------------

const BPO: &str = "753186575";
const SHO: &str = "21724969";
const KEI: &str = "22417753";
const NOU: &str = "21596025";
const APP: &str = "t_3c8f8179ebedb62c890f1cf2c73ff9c8";

/// BPO の取引・FS の取引・計上の取引・納品管理の取引・再契約の取引 (同じ会社)
const BPO_DEAL: &str = "1001";
const FS_DEAL: &str = "1002";
const KEI_DEAL: &str = "1003";
const NOU_DEAL: &str = "1004";
const NEXT_DEAL: &str = "1005";
const COMPANY: &str = "700";
const CONTACT: &str = "800";
const LISTING: &str = "3001";
const APPLICANT: &str = "5001";

/// 期待する行: (番号, 担当のメールの頭, 期限)
type Want<'a> = (&'a str, &'a str, &'a str);

struct Chain {
    name: &'static str,
    client: Arc<HubSpotClient>,
    world: Shared,
    flow: FlowState,
    audit: AuditDb,
    rules: BTreeSet<String>,
    /// 暦の決まり (月初など)。取引とは別に出るので、工程の期待には入れない
    calendar: BTreeSet<String>,
    /// J03 が「預かっている人の件数」で出る版か
    holding: bool,
    /// 応募の報告の元 (中の計算から受け取る記録)
    unreported: Vec<FlowRecord>,
    seen: BTreeSet<String>,
    errors: Vec<String>,
}

impl Chain {
    async fn new(name: &'static str) -> Self {
        let world: Shared = Arc::default();
        let app = Router::new().fallback(fake).with_state(world.clone());
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        let client = HubSpotClient::new(
            "fake-key".into(),
            &base,
            ClientOptions {
                timeout: Duration::from_secs(20),
                max_retries: 0,
                retry_base_delay: Duration::from_millis(1),
                search_min_interval: Duration::from_millis(1),
                rate_limited_min_wait: Duration::from_millis(1),
            },
        )
        .unwrap();
        let table = serde_json::to_value(table()).unwrap();
        let rows = table["rules"].as_array().unwrap();
        Self {
            name,
            client: Arc::new(client),
            world,
            flow: FlowState::new(true),
            audit: start_sqlite_audit().await.0,
            rules: rows
                .iter()
                .map(|r| r["id"].as_str().unwrap().to_string())
                .collect(),
            calendar: rows
                .iter()
                .filter(|r| r["kind"] == "calendar")
                .map(|r| r["id"].as_str().unwrap().to_string())
                .collect(),
            holding: rows
                .iter()
                .any(|r| r["id"] == "J03" && r["aggregate"] == "holding"),
            unreported: vec![],
            seen: BTreeSet::new(),
            errors: vec![],
        }
    }

    fn with(&self, f: impl FnOnce(&mut World)) {
        f(&mut self.world.lock().unwrap());
    }

    fn set(&self, id: &str, now: &str, props: &[(&str, &str)]) {
        self.with(|w| w.set("deals", id, &utc(now), props));
    }

    fn stage(&self, id: &str, now: &str, pipeline: &str, stage: &str) {
        self.with(|w| w.stage("deals", id, &utc(now), pipeline, stage));
    }

    /// 取引を作る (同じ会社・同じ先方の担当者に付ける)
    fn deal(&self, id: &str, now: &str, pipeline: &str, stage: &str, props: &[(&str, &str)]) {
        self.with(|w| {
            let t = utc(now);
            w.set(
                "deals",
                id,
                &t,
                &[("createdate", t.as_str()), ("dealname", "架空商事")],
            );
            w.set("deals", id, &t, props);
            w.stage("deals", id, &t, pipeline, stage);
            w.set("companies", COMPANY, &t, &[("name", "架空商事")]);
            w.set(
                "contacts",
                CONTACT,
                &t,
                &[("email", "customer@example.com"), ("lastname", "架空")],
            );
            w.link(("deals", id), ("companies", COMPANY));
            w.link(("deals", id), ("contacts", CONTACT));
        });
    }

    /// 出ている行を「済み」にする
    fn done(&self, junction: &str) {
        for t in self.flow.snapshot().tasks {
            if t.junction == junction {
                self.flow.mark_done_local(&t.key);
            }
        }
    }

    async fn record(&self, deal: &str, kind: &str, sub: &str, value: &str) {
        let who = Who {
            email: "cs1@example.com".into(),
            account_id: "a".into(),
            session_id: "s".into(),
        };
        records::save(&self.audit, deal, kind, sub, value, None, &who)
            .await
            .unwrap_or_else(|_| panic!("{kind} を残せない"));
    }

    /// 周回を 1 回回して、出ている行の全部を期待と比べる。新しく出た番号は下書きも作る
    async fn step(&mut self, what: &str, now: &str, want: &[Want<'_>]) {
        let now = at(&format!("{now}:00+09:00"));
        // 設定を入れ直すと、間隔の長い決まりも読み直す (実時間では 60 秒しか覚えない)
        self.flow
            .set_settings(StoredSettings {
                config: Some(table()),
                ..Default::default()
            })
            .await;
        // 担当ごとの件数 (J04) は 1 周の残りの枠で数えるので、数え終わるまで 15 分ずつ進めて回す
        for i in 0..=4 {
            self.flow.feed(
                RecordSource::ApplicantReports,
                Ok((self.unreported.clone(), vec![])),
            );
            let t = now + chrono::Duration::minutes(15 * i);
            self.flow
                .run_cycle(&self.client, Some(&self.audit), t, "1234")
                .await;
            let left = self.flow.response(t, |_| true).problems;
            if !left.iter().any(|p| p.contains("まだ数えていません")) {
                break;
            }
        }
        let r = self.flow.response(now, |_| true);
        let place = format!("[{}] {what} ({})", self.name, now.format("%Y-%m-%d"));
        for p in &r.problems {
            self.errors.push(format!("{place}: 読めなかった {p}"));
        }
        let (calendar, tasks): (Vec<FlowTask>, Vec<FlowTask>) = r
            .tasks
            .into_iter()
            .partition(|t| self.calendar.contains(&t.junction));
        self.seen.extend(calendar.into_iter().map(|t| t.junction));
        let row = |j: &str, who: &str, due: &str| format!("{j} {who} {due}");
        let mut got: Vec<String> = tasks
            .iter()
            .map(|t| {
                let who = t.assignee_email.as_deref().unwrap_or("なし");
                row(&t.junction, who.trim_end_matches("@example.com"), &t.due_on)
            })
            .collect();
        let mut wanted: Vec<String> = want
            .iter()
            .filter(|(j, ..)| self.rules.contains(*j) || *j == external::JUNCTION)
            .map(|(j, who, due)| row(j, who, due))
            .collect();
        got.sort();
        wanted.sort();
        if got != wanted {
            self.errors
                .push(format!("{place}: 出ている行 {got:?} / 期待 {wanted:?}"));
        }
        for t in tasks {
            if self.seen.insert(t.junction.clone()) {
                self.drafts(&place, &t, now).await;
            }
        }
    }

    /// 下書きが付くか。付くなら作ってみる (書く・送る所は既定で閉じている)
    async fn drafts(
        &mut self,
        place: &str,
        t: &FlowTask,
        now: chrono::DateTime<chrono::FixedOffset>,
    ) {
        let excused = NO_DRAFT.iter().any(|(j, _)| *j == t.junction);
        if t.has_draft != drafts::has_draft(&t.junction) {
            self.errors
                .push(format!("{place}: {} の下書きの印が部品と違う", t.junction));
        }
        if !t.has_draft {
            if !excused {
                self.errors.push(format!(
                    "{place}: {} に下書きが無く、理由の一覧 (NO_DRAFT) にも無い",
                    t.junction
                ));
            }
            return;
        }
        let mut ctx = DraftCtx::for_test(Some(self.client.clone()), Some(self.audit.clone()));
        ctx.now = now;
        if !t.object_id.is_empty() {
            ctx.records = records::of_deal(&self.audit, &t.object_id).await.unwrap();
        }
        let (mut made, mut why) = (0, Vec::new());
        for d in drafts::for_junction(&t.junction) {
            match d.build(t, &ctx).await {
                Ok(list) => {
                    if let Err(e) = drafts::build::check(t, &list) {
                        self.errors.push(format!("{place}: {} の形 {e}", d.id()));
                    }
                    made += list.len();
                    for x in list {
                        let acts = !x.would_write.is_empty() || !x.would_send.is_empty();
                        if acts && x.switch.map(|s| s.mode) != Some(FlowSwitchMode::Off) {
                            self.errors
                                .push(format!("{place}: {} が既定で動く", d.id()));
                        }
                    }
                }
                Err(e) => why.push(format!("{}: {}", d.id(), e.0)),
            }
        }
        let elsewhere = DRAFT_ELSEWHERE.iter().any(|(j, _)| *j == t.junction);
        if made == 0 && !elsewhere {
            self.errors.push(format!(
                "{place}: {} の下書きが 1 つも無い {why:?}",
                t.junction
            ));
        } else if !why.is_empty() {
            println!(
                "{place}: {} の一部の下書きは作れなかった {why:?}",
                t.junction
            );
        }
    }

    /// 終わり: 書き込みは 0 回、偽物の知らない要求も 0 件
    fn end(self, seen: &mut BTreeSet<String>, errors: &mut Vec<String>) {
        let w = self.world.lock().unwrap();
        errors.extend(self.errors);
        for x in &w.writes {
            errors.push(format!("[{}] HubSpot への書き込み {x}", self.name));
        }
        for x in w.unknown.iter().collect::<BTreeSet<_>>() {
            errors.push(format!("[{}] 偽の HubSpot が知らない要求 {x}", self.name));
        }
        seen.extend(self.seen);
    }
}

/// 決まりの表 (役割を入れたもの)。ユニットごとの役割は 1 つのユニットだけ
fn table() -> FlowConfig {
    let mut cfg = config();
    cfg.roles
        .insert(role_key(UNIT_LEAD, "第1"), "lead@example.com".into());
    cfg
}

/// 日本時間の「2027-04-05T10:00」を HubSpot の時刻 (UTC) に
fn utc(now: &str) -> String {
    at(&format!("{now}:00+09:00"))
        .with_timezone(&chrono::Utc)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

// ---------------------------------------------------------------------------
// 話
// ---------------------------------------------------------------------------

/// リストの取り込みから架電まで。`owner` は (担当者の ID, メールの頭)
async fn list_to_call(
    c: &mut Chain,
    deal: &str,
    pipeline: &str,
    stage: &str,
    owner: (&str, &str),
    call: &str,
) {
    c.deal(
        deal,
        "2027-04-05T09:00",
        pipeline,
        stage,
        &[
            ("hs_object_source", "IMPORT"),
            ("hs_object_source_detail_1", "架空リスト"),
        ],
    );
    if c.holding {
        // 取り込みの時点で、配る人が全部を持っている
        c.set(
            deal,
            "2027-04-05T09:00",
            &[
                ("hubspot_owner_id", "901"),
                ("hubspot_owner_assigneddate", "2027-03-29T01:00:00Z"),
            ],
        );
        c.with(|w| {
            w.totals.insert("901".into(), 1500);
        });
    }
    let due = if c.holding {
        "2027-04-13"
    } else {
        "2027-04-06"
    };
    c.step("取り込んだ", "2027-04-05T10:00", &[("J03", "head", due)])
        .await;
    let t = "2027-04-06T10:00";
    c.set(
        deal,
        t,
        &[
            ("hubspot_owner_id", owner.0),
            ("hubspot_owner_assigneddate", &utc(t)),
        ],
    );
    c.step("配った", t, &[]).await;
    c.step(
        "配って 5 営業日、架電が無い",
        "2027-04-13T10:00",
        &[("J04", owner.1, "2027-04-20")],
    )
    .await;
    c.set(deal, "2027-04-14T09:00", &[(call, "2027-04-14")]);
    c.step("架電した", "2027-04-14T10:00", &[]).await;
}

const MEETING: &[(&str, &str)] = &[
    ("scheduled_business_meeting_date", "2027-04-23"),
    ("jikan", "14:00"),
];

/// 商談の日のメモ (録画から作ったものと同じ形)
fn meeting_note(c: &Chain, deal: &str) {
    c.with(|w| {
        let t = utc("2027-04-23T15:30");
        w.set(
            "notes",
            "2001",
            &t,
            &[
                (
                    "hs_note_body",
                    "<p><b>商談日時 2027-04-23 14:00／60分／Zoom主催 架空 fs1／顧客 架空商事</b></p>\
                     <p>決裁者が明確：<b>〇</b>　社長</p><p>予算：<b>×</b>　未確認</p>\
                     <p>出所: Zoom録画 2027-04-23 14:00（uuid abcdef123456…）</p>",
                ),
                ("hs_timestamp", &t),
            ],
        );
        w.link(("deals", deal), ("notes", "2001"));
    });
}

/// 前半 (BPO): 配る → 架電 → アポ → FS に渡す → 前日 → 商談 → 実施処理 → FS の取引がヨミへ
async fn bpo_front(c: &mut Chain) {
    list_to_call(c, BPO_DEAL, BPO, "1095387442", ("301", "bpo1"), "bpo_20").await;
    let t = "2027-04-15T10:00";
    c.set(BPO_DEAL, t, &[("bpo_26", "301")]);
    c.set(BPO_DEAL, t, MEETING);
    c.stage(BPO_DEAL, t, BPO, "1095457875");
    c.step("BPO がアポを取った", t, &[("J06", "sv", "2027-04-16")])
        .await;
    let t = "2027-04-16T10:00";
    c.set(BPO_DEAL, t, &[("hubspot_owner_id", "101")]);
    c.step("FS に渡した", t, &[("J06b", "fs1", "2027-04-16")])
        .await;
    c.done("J06b");
    c.step("会議と案内を用意した", "2027-04-19T10:00", &[])
        .await;
    let before = [("J07", "fs1", "2027-04-22")];
    c.step("商談の前日", "2027-04-22T10:00", &before).await;
    c.step("商談の当日", "2027-04-23T10:00", &before).await;
    meeting_note(c, BPO_DEAL);
    c.step(
        "商談の翌営業日、BPO の取引がそのまま",
        "2027-04-26T10:00",
        &[("J09", "sv", "2027-04-26")],
    )
    .await;
    let t = "2027-04-27T10:00";
    c.stage(BPO_DEAL, t, BPO, "1325086466");
    c.deal(
        FS_DEAL,
        t,
        SHO,
        "52035888",
        &[("hubspot_owner_id", "101"), MEETING[0], MEETING[1]],
    );
    c.with(|w| w.link(("deals", FS_DEAL), ("notes", "2001")));
    c.step("商談実施処理へ移し、FS の取引が D ヨミ", t, &[])
        .await;
}

/// 前半 (新規営業): 配る → 架電 → アポ → 前日 → 商談 → ヨミ
async fn sales_front(c: &mut Chain) {
    list_to_call(
        c,
        FS_DEAL,
        "default",
        "appointmentscheduled",
        ("101", "fs1"),
        "risuto_kadennbi",
    )
    .await;
    let t = "2027-04-15T10:00";
    c.set(FS_DEAL, t, MEETING);
    c.stage(FS_DEAL, t, SHO, "52035886");
    c.step("新規営業がアポを取った", t, &[]).await;
    let before = [("J07", "fs1", "2027-04-22")];
    c.step("商談の前日", "2027-04-22T10:00", &before).await;
    c.step("商談の当日", "2027-04-23T10:00", &before).await;
    meeting_note(c, FS_DEAL);
    c.step(
        "商談の翌営業日、結果が無い",
        "2027-04-26T10:00",
        &[("J08", "fs1", "2027-04-26")],
    )
    .await;
    let t = "2027-04-27T10:00";
    c.stage(FS_DEAL, t, SHO, "52035888");
    c.step("D ヨミにした", t, &[]).await;
}

/// 成約まで進め、ワークフローが計上・納品管理の取引を作った所 (5/7)
async fn won(c: &mut Chain) {
    let t = "2027-04-28T10:00";
    c.stage(FS_DEAL, t, SHO, "52035891");
    // 4/29・5/3〜5/5 は休み。4/30 と 5/6 で 2 営業日
    c.step("A ヨミにした", t, &[("J10", "ops", "2027-05-06")])
        .await;
    let t = "2027-05-07T10:00";
    c.stage(FS_DEAL, t, SHO, "52017683");
    c.deal(KEI_DEAL, t, KEI, "53282375", &[("hubspot_owner_id", "101")]);
    c.deal(
        NOU_DEAL,
        t,
        NOU,
        "52016153",
        &[
            ("hubspot_owner_id", "101"),
            ("contract_start_date", "2027-05-17"),
            ("contract_expiration_date", "2027-11-16"),
        ],
    );
    c.with(|w| w.link(("deals", NOU_DEAL), ("notes", "2001")));
    c.step(
        "成約した",
        t,
        &[
            ("J15", "ops", "2027-05-11"),
            ("J17", "manager", "2027-05-10"),
        ],
    )
    .await;
}

/// 計上 → 引き継ぎ → 初回 MTG → 掲載前の確認 → 掲載 (6/1)
async fn to_listing(c: &mut Chain) {
    let t = "2027-05-10T10:00";
    c.stage(KEI_DEAL, t, KEI, "900001");
    c.step(
        "計上済みにした",
        t,
        &[
            ("J16", "acct", "2027-05-31"),
            ("J17", "manager", "2027-05-10"),
        ],
    )
    .await;
    let t = "2027-05-11T10:00";
    c.stage(KEI_DEAL, t, KEI, "900002");
    c.set(NOU_DEAL, t, &[("consultant", "201")]);
    c.step(
        "MF計上済みにし、CS の担当を決めた",
        t,
        &[("J18", "fs1", "2027-05-17"), ("J17b", "cs1", "2027-05-10")],
    )
    .await;
    c.done("J18");
    c.record(NOU_DEAL, "first_mtg_date", "", "2027-05-21").await;
    c.step("引き継ぎ、初回 MTG の日を決めた", "2027-05-12T10:00", &[])
        .await;
    c.step(
        "契約開始から 3 営業日",
        "2027-05-20T10:00",
        &[("J19", "cs1", "2027-05-20")],
    )
    .await;
    let t = "2027-05-21T15:00";
    c.stage(NOU_DEAL, t, NOU, "52016154");
    c.with(|w| {
        w.set(
            "0-420",
            LISTING,
            &utc(t),
            &[("kyuujin_status", "掲載前"), ("hs_name", "架空の求人")],
        );
        w.link(("deals", NOU_DEAL), ("0-420", LISTING));
    });
    promises(c, t, vec![promise("2027-05-25")]);
    let listing = ("J20", "cs1", "2027-06-04");
    c.step(
        "初回 MTG をした",
        t,
        &[
            listing,
            ("J20b", "cs1", "2027-05-28"),
            (external::JUNCTION, "cs1", "2027-05-25"),
        ],
    )
    .await;
    c.done(external::JUNCTION);
    c.record(NOU_DEAL, "prepublish_ok", LISTING, "2027-05-27")
        .await;
    c.step("掲載前の確認をした", "2027-05-27T10:00", &[listing])
        .await;
    let t = "2027-06-01T10:00";
    c.stage(NOU_DEAL, t, NOU, "52016155");
    c.with(|w| w.set("0-420", LISTING, &utc(t), &[("kyuujin_status", "公開中")]));
    c.step("掲載した", t, &[]).await;
}

fn promise(due: &str) -> ExternalPromise {
    ExternalPromise {
        deal_id: NOU_DEAL.into(),
        deal_name: "架空商事".into(),
        text: "求人の写真を差し替える".into(),
        who: ExternalWho::Ours,
        due: Some(due.into()),
        said_on: "2027-05-21".into(),
        from_minutes: true,
        evidence: None,
        event: false,
        old: false,
        mark: "abc123".into(),
        quote: None,
        link: None,
        link_label: String::new(),
        stale: None,
        assignee: Some(("cs1@example.com".into(), "架空 cs1".into())),
        as_of: None,
    }
}

fn promises(c: &Chain, now: &str, list: Vec<ExternalPromise>) {
    let today = at(&format!("{now}:00+09:00"))
        .with_timezone(&jst())
        .date_naive();
    c.flow.set_promises(
        Ok(Some(PromiseRead {
            list,
            stamp: None,
            phone: PhoneRead::Read,
            has_phone: true,
        })),
        today,
    );
}

/// 応募 → 一次対応 → 顧客への報告
async fn applicant(c: &mut Chain) {
    let t = "2027-06-10T11:00";
    c.with(|w| {
        w.set(
            "0-421",
            APPLICANT,
            &utc(t),
            &[("ichijitaiounoumu", "必要"), ("hs_createdate", &utc(t))],
        );
        w.stage("0-421", APPLICANT, &utc(t), APP, "1343099551");
        w.link(("0-421", APPLICANT), ("0-420", LISTING));
    });
    c.step("応募が来た", t, &[("J21", "sv", "2027-06-11")])
        .await;
    let t = "2027-06-11T10:00";
    c.with(|w| w.stage("0-421", APPLICANT, &utc(t), APP, "999"));
    c.unreported = vec![FlowRecord {
        id: NOU_DEAL.into(),
        title: "架空商事".into(),
        props: [
            ("unreported_since".to_string(), "2027-06-10".to_string()),
            ("consultant".to_string(), "201".to_string()),
        ]
        .into(),
        ..Default::default()
    }];
    c.step(
        "一次対応が済み、顧客への報告が無い",
        t,
        &[("J21b", "cs1", "2027-06-11")],
    )
    .await;
    c.unreported.clear();
    c.step("顧客に報告した", "2027-06-14T10:00", &[]).await;
}

/// 定期 MTG → 90 日前 → 60 日前 → 解約 → 再契約の先
async fn renewal(c: &mut Chain) {
    c.step(
        "定期 MTG の時期",
        "2027-07-06T10:00",
        &[("J22", "cs1", "2027-07-06")],
    )
    .await;
    let t = "2027-07-07T10:00";
    c.stage(NOU_DEAL, t, NOU, "52016156");
    c.step("定期 MTG をした", t, &[]).await;
    let t = "2027-08-10T10:00";
    c.stage(NOU_DEAL, t, NOU, "121846961");
    c.step("次の定期 MTG をした", t, &[]).await;
    c.step(
        "満了の 90 日前",
        "2027-08-18T10:00",
        &[("J23", "cs1", "2027-08-18")],
    )
    .await;
    c.set(NOU_DEAL, "2027-08-19T09:00", &[("teian", "架空の提案")]);
    c.done("J23");
    c.step("継続の材料をそろえた", "2027-08-19T10:00", &[])
        .await;
    let t = "2027-09-13T10:00";
    c.stage(NOU_DEAL, t, NOU, "164378752");
    c.step("3 回目の定期 MTG をした", t, &[]).await;
    c.step(
        "満了の 60 日前",
        "2027-09-17T10:00",
        &[("J24", "cs1", "2027-09-17")],
    )
    .await;
    let t = "2027-09-21T10:00";
    c.stage(NOU_DEAL, t, NOU, "1216616082");
    c.step("継続のヨミを入れた", t, &[]).await;
    // 切れ目: 満了が来ても、ヨミのままの取引には行が出ない
    c.step("満了の日、ヨミのまま", "2027-11-16T09:00", &[])
        .await;
    let t = "2027-11-16T10:00";
    c.stage(NOU_DEAL, t, NOU, "52016159");
    c.step("解約になった", t, &[]).await;
    c.step(
        "解約から 90 日",
        "2028-02-14T10:00",
        &[("J25", "head", "2028-02-21")],
    )
    .await;
    // 2028 年の祝日は暦の表にまだ無いので、祝日をまたがない日にする
    let t = "2028-02-24T10:00";
    c.deal(
        NEXT_DEAL,
        t,
        "default",
        "appointmentscheduled",
        &[
            ("hubspot_owner_id", "102"),
            ("hubspot_owner_assigneddate", &utc(t)),
        ],
    );
    c.step("架電リストに戻した", t, &[]).await;
    c.step(
        "戻して 5 営業日、架電が無い (最初の工程に戻る)",
        "2028-03-02T10:00",
        &[("J04", "fs2", "2028-03-09")],
    )
    .await;
}

/// 分かれ道: BPO の商談が無かった
async fn not_held(c: &mut Chain) {
    c.deal(
        BPO_DEAL,
        "2027-04-15T10:00",
        BPO,
        "1095457875",
        &[
            ("hubspot_owner_id", "101"),
            ("bpo_26", "301"),
            MEETING[0],
            MEETING[1],
        ],
    );
    c.step(
        "商談の翌営業日",
        "2027-04-26T10:00",
        &[("J06b", "fs1", "2027-04-16"), ("J09", "sv", "2027-04-26")],
    )
    .await;
    c.done("J06b");
    let t = "2027-04-27T10:00";
    c.stage(BPO_DEAL, t, BPO, "1330563334");
    c.set(BPO_DEAL, t, &[("bpo_13", "2027-04-28")]);
    // 切れ目: 次回架電日を過ぎても行が出ない (架電一覧だけが頼り)
    c.step("商談未実施処理へ移した", t, &[]).await;
    c.step("次回架電日を過ぎた", "2027-05-14T10:00", &[]).await;
}

/// 分かれ道: 新規営業の商談が流れ、日を決め直した
async fn rescheduled(c: &mut Chain) {
    c.deal(
        FS_DEAL,
        "2027-04-15T10:00",
        SHO,
        "52035886",
        &[("hubspot_owner_id", "101"), MEETING[0], MEETING[1]],
    );
    let late = [("J08", "fs1", "2027-04-26")];
    c.step("商談の翌営業日", "2027-04-26T10:00", &late).await;
    c.set(
        FS_DEAL,
        "2027-04-27T09:00",
        &[("scheduled_business_meeting_date", "2027-05-06")],
    );
    c.step("商談の日を決め直した", "2027-04-27T10:00", &[])
        .await;
    // 5/3〜5/5 は休みなので、前の営業日は 4/30
    c.step(
        "新しい商談の前の営業日",
        "2027-04-30T10:00",
        &[("J07", "fs1", "2027-04-30")],
    )
    .await;
}

/// 分かれ道: 失注 → 90 日 → 架電
async fn lost(c: &mut Chain) {
    c.deal(
        FS_DEAL,
        "2027-04-27T10:00",
        "62583420",
        "1422059151",
        &[("hubspot_owner_id", "101"), MEETING[0]],
    );
    c.step("失注した", "2027-04-28T10:00", &[]).await;
    c.step(
        "失注から 90 日",
        "2027-07-26T10:00",
        &[("J11", "fs1", "2027-08-02")],
    )
    .await;
    c.set(
        FS_DEAL,
        "2027-07-27T09:00",
        &[("risuto_kadennbi", "2027-07-27")],
    );
    c.step("架電した", "2027-07-27T10:00", &[]).await;
}

/// 分かれ道: 成約の後のキャンセル
async fn cancelled(c: &mut Chain) {
    c.deal(
        FS_DEAL,
        "2027-04-15T10:00",
        SHO,
        "52035888",
        &[("hubspot_owner_id", "101")],
    );
    won(c).await;
    let t = "2027-05-10T10:00";
    c.stage(KEI_DEAL, t, KEI, "53292313");
    // 切れ目: 納品管理の取引がそのままなので、キャンセルした契約の CS の担当決めが残る
    let cs = ("J17", "manager", "2027-05-10");
    c.step(
        "キャンセルになった",
        t,
        &[("J15b", "acct", "2027-05-17"), cs],
    )
    .await;
    c.stage(NOU_DEAL, "2027-05-11T09:00", NOU, "52016158");
    c.step(
        "納品管理も解約済にした",
        "2027-05-11T10:00",
        &[("J15b", "acct", "2027-05-17")],
    )
    .await;
}

/// 分かれ道: 入金が無い。いまは行が無い (請求・入金は取引に載っていない)
async fn unpaid(c: &mut Chain) {
    c.deal(
        KEI_DEAL,
        "2027-05-10T10:00",
        KEI,
        "900002",
        &[("hubspot_owner_id", "101")],
    );
    c.step("MF計上済みから 2 か月", "2027-07-09T10:00", &[])
        .await;
}

/// 分かれ道: 掲載したが応募が無い・掲載中の求人が 0 件になった。いまは定期 MTG まで行が無い
async fn no_applicant(c: &mut Chain) {
    c.deal(
        NOU_DEAL,
        "2027-06-01T10:00",
        NOU,
        "52016155",
        &[
            ("consultant", "201"),
            ("hubspot_owner_id", "101"),
            ("contract_start_date", "2027-05-17"),
            ("contract_expiration_date", "2027-11-16"),
        ],
    );
    c.with(|w| {
        w.set(
            "0-420",
            LISTING,
            &utc("2027-06-01T10:00"),
            &[("kyuujin_status", "公開中")],
        );
        w.link(("deals", NOU_DEAL), ("0-420", LISTING));
    });
    c.step("掲載から 2 週間、応募が無い", "2027-06-15T10:00", &[])
        .await;
    c.with(|w| {
        w.set(
            "0-420",
            LISTING,
            &utc("2027-06-16T10:00"),
            &[("kyuujin_status", "公開終了")],
        );
    });
    c.step("掲載中の求人が 0 件", "2027-06-17T10:00", &[]).await;
    c.step(
        "定期 MTG の時期",
        "2027-07-06T10:00",
        &[("J22", "cs1", "2027-07-06")],
    )
    .await;
}

/// 月初の行は、済みにするまで残り、済みにすると翌月まで出ない
async fn month_start(c: &mut Chain) {
    for (now, want) in [
        ("2027-04-01T10:00", Some("2027-04-01")),
        ("2027-04-02T10:00", None),
        // 5/1 は土曜、3〜5 は休み
        ("2027-05-06T10:00", Some("2027-05-06")),
    ] {
        c.step("月初", now, &[]).await;
        let r = c.flow.response(at(&format!("{now}:00+09:00")), |_| true);
        let rows: Vec<&FlowTask> = r.tasks.iter().filter(|t| t.junction == "J01").collect();
        let got: Vec<&str> = rows.iter().map(|t| t.due_on.as_str()).collect();
        if got != want.into_iter().collect::<Vec<_>>()
            || rows
                .iter()
                .any(|t| t.assignee_email.as_deref() != Some("admin@example.com"))
        {
            c.errors
                .push(format!("[月初] {now}: {got:?} / 期待 {want:?}"));
        }
        c.done("J01");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn 取引1件がリストから再契約まで次の人のやることに出る() {
    let mut seen = BTreeSet::new();
    let mut errors = Vec::new();

    // 話どうしは別の偽物・別の監査 DB なので、同時に進める
    let main = |bpo: bool| async move {
        let mut c = Chain::new(if bpo {
            "BPO のアポ"
        } else {
            "新規営業のアポ"
        })
        .await;
        if bpo {
            bpo_front(&mut c).await;
        } else {
            sales_front(&mut c).await;
        }
        won(&mut c).await;
        to_listing(&mut c).await;
        applicant(&mut c).await;
        renewal(&mut c).await;
        c
    };
    macro_rules! branch {
        ($name:literal, $f:ident) => {
            async {
                let mut c = Chain::new($name).await;
                $f(&mut c).await;
                c
            }
        };
    }
    let (a, b, c, d, e, f, g, h, i) = futures::join!(
        main(true),
        main(false),
        branch!("未実施", not_held),
        branch!("日を決め直す", rescheduled),
        branch!("失注", lost),
        branch!("キャンセル", cancelled),
        branch!("未入金", unpaid),
        branch!("応募なし・掲載 0 件", no_applicant),
        branch!("月初", month_start),
    );
    for c in [a, b, c, d, e, f, g, h, i] {
        c.end(&mut seen, &mut errors);
    }

    // 番号の抜け: つなぎ目 J01〜J27・決まりの表・部品が出す番号の全部が、話を通ったか、理由の一覧にある
    let table: BTreeSet<String> = FlowConfig::default_rules()
        .rules
        .into_iter()
        .map(|r| r.id)
        .collect();
    let mut all: BTreeSet<String> = (1..=27).map(|n| format!("J{n:02}")).collect();
    all.extend(table.iter().cloned());
    all.extend(
        drafts::all()
            .iter()
            .filter(|d| d.id() != "sample")
            .flat_map(|d| d.junctions())
            .map(|j| j.to_string()),
    );
    all.insert(external::JUNCTION.into());
    let listed = |l: &[(&str, &str)], j: &str| l.iter().any(|(x, _)| *x == j);
    for j in &all {
        if seen.contains(j) {
            if listed(NO_ROW, j) {
                errors.push(format!("{j} は行が出たのに、行を出さない理由の一覧にある"));
            }
            continue;
        }
        if table.contains(j) {
            errors.push(format!(
                "{j} は決まりの表にあるのに、通しの話に出てこない。工程を足す"
            ));
        } else if !listed(NO_ROW, j) && !listed(PENDING, j) {
            errors.push(format!(
                "{j} は通しの話に無く、理由の一覧 (NO_ROW・PENDING) にも無い"
            ));
        }
    }
    assert!(
        errors.is_empty(),
        "{} 件\n{}",
        errors.len(),
        errors.join("\n")
    );
}
