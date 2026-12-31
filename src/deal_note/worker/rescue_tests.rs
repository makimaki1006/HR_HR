//! 拾い直し (救済) を、偽のシート・Zoom・HubSpot・MiniMax につないで通しで確かめる。値はすべて架空。

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use tokio::sync::Notify;

use super::super::holds::{self, HoldApi};
use super::super::note::Stage;
use super::super::sheet::{self, NoteReservation, Sheet};
use super::super::zoom::{self, Zoom};
use super::super::{Config, Mode};
use super::{Ctx, Roster};
use crate::handlers::portal_test::google::GoogleSa;
use crate::hubspot::{ClientOptions, HubSpotClient};

mod hold_tests;

const DEAL: &str = "111";
const UUID: &str = "rec-uuid-000001";

/// 偽の接続先が持つもの
#[derive(Default)]
struct World {
    tabs: HashMap<String, Vec<Vec<Value>>>,
    metadata: Vec<Value>,
    /// 録画 → (会議ID, 件名, 開始 UTC, 文字起こし)
    recordings: HashMap<String, (String, String, String, Option<String>)>,
    /// 取引 → 項目
    deals: HashMap<String, Value>,
    /// 取引 → 案内メールの本文
    mails: HashMap<String, String>,
    /// (取引ID, 本文)
    notes: Vec<(String, String)>,
    /// 取引 → 関連する会社 (名前, 主の会社か)。会社の ID は並びの番号
    companies: HashMap<String, Vec<(String, bool)>>,
    ai_ok: bool,
    /// 先に返す応答 (文, 終わり方)。無くなったら `ai_ok` のとおり
    ai_script: VecDeque<(String, &'static str)>,
    /// 届いた頼みの本文
    ai_asked: Vec<String>,
    /// MiniMax の枠を使い切っている (429)
    ai_used_up: bool,
    /// あと何回読めたら枠を使い切るか
    ai_left: Option<usize>,
    ai_calls: usize,
    /// MiniMax が応答を返さない (読み取りの途中で落ちた形を作る)
    hang_ai: bool,
    ai_started: Arc<Notify>,
    /// メモを作ったあと応答を返さない (送信中に落ちた形を作る)
    hang_after_create: bool,
    created: Arc<Notify>,
    /// 読み書きできないタブ
    broken: BTreeSet<String>,
}

type Shared = Arc<std::sync::Mutex<World>>;

fn col(s: &str) -> usize {
    s.bytes()
        .take_while(u8::is_ascii_uppercase)
        .fold(0, |n, b| n * 26 + usize::from(b - b'A') + 1)
        - 1
}

/// "'tab'!F3:G3" → (tab, 行, 列)。行の指定が無ければ 1
fn start_of(range: &str) -> (String, usize, usize) {
    let (tab, cell) = range.rsplit_once('!').unwrap();
    let first = cell.split(':').next().unwrap();
    let row = first
        .trim_start_matches(|c: char| c.is_ascii_uppercase())
        .parse()
        .unwrap_or(1);
    (tab.trim_matches('\'').into(), row, col(first))
}

impl World {
    fn put(&mut self, range: &str, rows: &[Value]) {
        let (tab, row, c) = start_of(range);
        let t = self.tabs.entry(tab).or_default();
        for (i, r) in rows.iter().enumerate() {
            let y = row - 1 + i;
            if t.len() <= y {
                t.resize(y + 1, Vec::new());
            }
            for (j, v) in r.as_array().unwrap().iter().enumerate() {
                if t[y].len() <= c + j {
                    t[y].resize(c + j + 1, json!(""));
                }
                t[y][c + j] = v.clone();
            }
        }
    }

    /// 見出しを除いた行を文字列で
    fn rows(&self, tab: &str) -> Vec<Vec<String>> {
        self.tabs[tab][1..]
            .iter()
            .map(|r| {
                let mut r: Vec<String> = r.iter().map(super::sheet_str).collect();
                r.resize(20, String::new());
                r
            })
            .collect()
    }

    fn sheets(&mut self, method: &Method, path: &str, body: &Value) -> Value {
        if let Some(range) = path.strip_prefix("/values/") {
            if let Some(range) = range.strip_suffix(":append") {
                let (tab, _, _) = start_of(range);
                let n = self.tabs[&tab].len() + 1;
                let rows = body["values"].as_array().unwrap().clone();
                self.put(&format!("'{tab}'!A{n}"), &rows);
                return json!({"updates": {"updatedRange": format!("'{tab}'!A{n}:Z{n}")}});
            }
            assert_eq!(method, Method::GET);
            let (tab, row, c) = start_of(range);
            let rows: Vec<Value> = self.tabs[&tab]
                .iter()
                .skip(row - 1)
                .map(|r| json!(r.iter().skip(c).collect::<Vec<_>>()))
                .collect();
            return json!({"values": rows});
        }
        match path {
            "/values:batchUpdate" => {
                for d in body["data"].as_array().unwrap() {
                    self.put(
                        d["range"].as_str().unwrap(),
                        d["values"].as_array().unwrap(),
                    );
                }
                json!({})
            }
            "/values:batchClear" => json!({}),
            "/developerMetadata:search" => json!({"matchedDeveloperMetadata":
                self.metadata.iter().map(|m| json!({"developerMetadata": m})).collect::<Vec<_>>()}),
            ":batchUpdate" => {
                let req = &body["requests"][0];
                if let Some(m) = req.pointer("/createDeveloperMetadata/developerMetadata") {
                    // 本物と同じく、同じ metadataId は 2 つ作れない
                    if self
                        .metadata
                        .iter()
                        .any(|x| x["metadataId"] == m["metadataId"])
                    {
                        return json!({});
                    }
                    self.metadata.push(m.clone());
                    return json!({"replies": [{"createDeveloperMetadata": {"developerMetadata": m}}]});
                }
                let look = &req["deleteDeveloperMetadata"]["dataFilter"]["developerMetadataLookup"];
                self.metadata
                    .retain(|m| m["metadataValue"] != look["metadataValue"]);
                json!({})
            }
            other => panic!("sheets {other}"),
        }
    }

    fn hubspot(&mut self, path: &str, body: &Value) -> Value {
        let ids = |b: &Value| -> Vec<String> {
            b["inputs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x["id"].as_str().unwrap().to_string())
                .collect()
        };
        match path {
            "/crm/v3/objects/deals/search" => {
                let f = &body["filterGroups"][0]["filters"][1];
                let ms = |k: &str| f[k].as_str().unwrap().parse::<i64>().unwrap();
                let hit: Vec<Value> = self
                    .deals
                    .iter()
                    .filter(|(_, p)| {
                        p["scheduled_business_meeting_date"]
                            .as_str()
                            .and_then(|d| format!("{d}T00:00:00Z").parse::<DateTime<Utc>>().ok())
                            .is_some_and(|t| {
                                (ms("value")..=ms("highValue")).contains(&t.timestamp_millis())
                            })
                    })
                    .map(|(id, p)| json!({"id": id, "properties": p}))
                    .collect();
                json!({"results": hit})
            }
            "/crm/v3/objects/deals/batch/read" => json!({"results": ids(body).iter()
                .filter_map(|id| Some(json!({"id": id, "properties": self.deals.get(id)?})))
                .collect::<Vec<_>>()}),
            "/crm/v3/objects/emails/batch/read" => json!({"results": ids(body).iter().map(|id|
                json!({"id": id, "properties": {"hs_email_text": self.mails[id], "hs_email_direction": "EMAIL"}}))
                .collect::<Vec<_>>()}),
            "/crm/v3/objects/notes/batch/read" => {
                json!({"status": "COMPLETE", "results": ids(body).iter()
                .map(|id| json!({"id": id, "properties":
                    {"hs_note_body": self.notes[id.parse::<usize>().unwrap() - 1].1}}))
                .collect::<Vec<_>>()})
            }
            "/crm/v3/objects/notes" => {
                let deal = body["associations"][0]["to"]["id"].as_str().unwrap();
                let text = body["properties"]["hs_note_body"].as_str().unwrap();
                self.notes.push((deal.into(), text.into()));
                self.created.notify_one();
                json!({"id": self.notes.len().to_string()})
            }
            p => {
                let parts: Vec<&str> = p.trim_matches('/').split('/').collect();
                match parts.as_slice() {
                    ["crm", "v4", "objects", "deals", deal, "associations", "notes"] => {
                        json!({"results": self.notes.iter().enumerate()
                            .filter(|(_, (d, _))| d == deal)
                            .map(|(i, _)| json!({"toObjectId": i + 1})).collect::<Vec<_>>()})
                    }
                    ["crm", "v4", "objects", "deals", deal, "associations", "emails"] => {
                        json!({"results": self.mails.keys().filter(|d| *d == deal)
                            .map(|d| json!({"toObjectId": d})).collect::<Vec<_>>()})
                    }
                    ["crm", "v4", "objects", "deals", deal, "associations", "companies"] => {
                        let of = self.companies.get(*deal).cloned().unwrap_or_default();
                        json!({"results": of.iter().enumerate().map(|(i, (_, primary))| {
                            let label = if *primary { json!("Primary") } else { Value::Null };
                            json!({"toObjectId": i + 1, "associationTypes": [{"label": label}]})
                        }).collect::<Vec<_>>()})
                    }
                    ["crm", "v3", "objects", "companies", id] => {
                        let i = id.parse::<usize>().unwrap() - 1;
                        json!({"id": id, "properties": {"name": self.companies[DEAL][i].0}})
                    }
                    ["crm", "v3", "objects", "notes", id] => {
                        let d = &self.notes[id.parse::<usize>().unwrap() - 1].0;
                        json!({"id": id, "associations": {"deals": {"results": [{"id": d}]}}})
                    }
                    ["crm", "v3", "objects", "deals", id] => {
                        json!({"id": id, "properties": self.deals[*id]})
                    }
                    _ => panic!("hubspot {p}"),
                }
            }
        }
    }
}

async fn serve(State(w): State<Shared>, method: Method, uri: Uri, body: Bytes) -> Response {
    let path = urlencoding::decode(uri.path()).unwrap().into_owned();
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let hang = 'hang: {
        let mut w = w.lock().unwrap();
        if let Some(p) = path.strip_prefix("/sheets/book") {
            if w.broken.iter().any(|t| p.contains(&format!("'{t}'!"))) {
                return StatusCode::BAD_REQUEST.into_response();
            }
            return Json(w.sheets(&method, p, &body)).into_response();
        }
        if path == "/chat/completions" {
            w.ai_calls += 1;
            if w.hang_ai {
                w.ai_started.notify_one();
                break 'hang true;
            }
            if w.ai_used_up || w.ai_left == Some(0) {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(
                        json!({"type": "error", "error": {"type": "rate_limit_error",
                        "message": "Token Plan usage limit reached (2056)"}}),
                    ),
                )
                    .into_response();
            }
            if let Some(n) = w.ai_left.as_mut() {
                *n -= 1;
            }
            let out: serde_json::Map<String, Value> = [Stage::One, Stage::Two]
                .iter()
                .flat_map(|s| s.keys())
                .map(|k| (k.to_string(), json!("")))
                .collect();
            let asked = body["messages"][0]["content"].as_str().unwrap();
            w.ai_asked.push(asked.to_string());
            let (text, end) = match w.ai_script.pop_front() {
                Some(x) => x,
                None if w.ai_ok => (Value::Object(out).to_string(), "stop"),
                None => ("読み取れません".into(), "stop"),
            };
            // 少しずつ届く形 (2026-12-27 に本物の MiniMax-M3 で見た形。空の文から始まり、数文字ずつ届き、終わりの理由の行で終わる。`[DONE]` は無い)
            let event = |choice: Value| {
                let e = json!({"id": "x", "choices": [choice], "created": 0, "model": "MiniMax-M3",
                    "object": "chat.completion.chunk", "usage": null, "service_tier": "standard"});
                format!("data: {e}\n\n")
            };
            let delta = |t: &str| json!({"content": t, "role": "assistant"});
            let mut sse = event(json!({"index": 0, "delta": delta("")}));
            for p in text.chars().collect::<Vec<_>>().chunks(8) {
                let p: String = p.iter().collect();
                sse += &event(json!({"index": 0, "delta": delta(&p)}));
            }
            if end == LIMITED {
                // 途中で枠を使い切った形 (本物では見ていない。まとめて返る上限のエラーと同じ中身)
                let e = json!({"type": "error", "error": {"type": "rate_limit_error",
                    "message": "Token Plan usage limit reached (2056)"}});
                sse += &format!("data: {e}\n\n");
            } else {
                sse += &event(
                    json!({"index": 0, "finish_reason": end, "delta": {"role": "assistant"}}),
                );
            }
            return sse.into_response();
        }
        if let Some(uuid) = path.strip_prefix("/vtt/") {
            return w.recordings[uuid].3.clone().unwrap().into_response();
        }
        if let Some(p) = path.strip_prefix("/zoom/meetings/") {
            let uuid = p.strip_suffix("/recordings").unwrap();
            let (id, topic, start, vtt) = w.recordings[uuid].clone();
            let host = uri_base(&w);
            let files = match vtt {
                Some(_) => {
                    json!([{"file_type": "TRANSCRIPT", "download_url": format!("{host}/vtt/{uuid}")}])
                }
                None => json!([{"file_type": "MP4"}]),
            };
            return Json(
                json!({"id": id, "topic": topic, "start_time": start, "duration": 30,
                "recording_files": files}),
            )
            .into_response();
        }
        if path.starts_with("/zoom/past_meetings/") {
            return Json(json!({"participants": [
                {"name": "社内の人", "user_email": "a@f-a-c.co.jp"},
                {"name": "架空 太郎", "user_email": ""}]}))
            .into_response();
        }
        if !path.starts_with("/crm/") {
            return StatusCode::NOT_FOUND.into_response();
        }
        let r = w.hubspot(&path, &body);
        if !(w.hang_after_create && path == "/crm/v3/objects/notes") {
            return Json(r).into_response();
        }
        true
    };
    if hang {
        std::future::pending::<()>().await;
    }
    unreachable!()
}

fn uri_base(w: &World) -> String {
    w.tabs["base"][0][0].as_str().unwrap().to_string()
}

struct Bed {
    w: Shared,
    base: String,
    now: DateTime<Utc>,
    mode: Mode,
    /// 話した秒数を残す先 (D129)
    audit: Option<crate::audit::AuditDb>,
}

impl Bed {
    /// 40 分前に始まった 30 分の商談が 1 本、行列に入っている
    async fn new(mode: Mode) -> Self {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let w: Shared = Arc::default();
        let app = Router::new().fallback(serve).with_state(w.clone());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        // 日をまたがないよう、日本時間 15:00 開始に固定する
        let now: DateTime<Utc> = format!(
            "{}T06:40:00Z",
            (Utc::now() - chrono::Duration::days(1)).format("%Y-%m-%d")
        )
        .parse()
        .unwrap();
        let bed = Self {
            w,
            base,
            now,
            mode,
            audit: None,
        };
        {
            let mut w = bed.w.lock().unwrap();
            w.tabs.insert("base".into(), vec![vec![json!(bed.base)]]);
            for t in [
                sheet::MAPPING,
                sheet::DONE,
                sheet::REC_QUEUE,
                sheet::RESCUE,
                sheet::DRYRUN,
                sheet::LOG,
                sheet::HEARTBEAT,
                sheet::QUEUE,
                holds::TAB,
            ] {
                w.tabs.insert(t.into(), vec![vec![json!("見出し")]]);
            }
            w.ai_ok = true;
        }
        bed.add_deal(DEAL, "株式会社架空商店", "15:00");
        bed.add_recording(UUID, "900000001", "架空商店様");
        bed
    }

    fn day(&self) -> String {
        zoom::jst_day(self.now, 0)
    }

    fn add_deal(&self, id: &str, name: &str, jikan: &str) {
        let mut w = self.w.lock().unwrap();
        w.deals.insert(
            id.into(),
            json!({"dealname": name, "scheduled_business_meeting_date": self.day(), "jikan": jikan,
                "pipeline": "p1", "dealstage": "s1", "hubspot_owner_id": "9"}),
        );
        let n = w.tabs[sheet::MAPPING].len() + 1;
        w.put(
            &format!("'mapping'!A{n}"),
            &[json!([
                id,
                name,
                self.day(),
                "p1",
                "900000001",
                "",
                name,
                "",
                "9",
                "s1",
                jikan
            ])],
        );
    }

    fn add_recording(&self, uuid: &str, meeting_id: &str, topic: &str) {
        let mut w = self.w.lock().unwrap();
        let start = (self.now - chrono::Duration::minutes(40)).to_rfc3339();
        w.recordings.insert(
            uuid.into(),
            (meeting_id.into(), topic.into(), start.clone(), None),
        );
        let n = w.tabs[sheet::REC_QUEUE].len() + 1;
        w.put(
            &format!("'rec_queue'!A{n}"),
            &[json!([
                uuid,
                meeting_id,
                zoom::to_jst_minute(&start),
                "a@f-a-c.co.jp",
                topic,
                "",
                0,
                self.now.to_rfc3339(),
                ""
            ])],
        );
    }

    fn transcript(&self, uuid: &str) {
        let mut w = self.w.lock().unwrap();
        w.recordings.get_mut(uuid).unwrap().3 = Some(format!(
            "WEBVTT\n\n架空 太郎: {}",
            "人が足りなくて困っています。".repeat(30)
        ));
    }

    /// 発言の時刻と話し手のある文字起こし (社内の人 60 秒・架空 太郎 120 秒)
    fn timed_transcript(&self, uuid: &str) {
        let mut w = self.w.lock().unwrap();
        w.recordings.get_mut(uuid).unwrap().3 = Some(format!(
            "WEBVTT\n\n1\n00:00:00.000 --> 00:01:00.000\n社内の人: {}\n\n2\n00:01:00.000 --> 00:03:00.000\n架空 太郎: {}\n",
            "本日はよろしくお願いします。".repeat(15),
            "人が足りなくて困っています。".repeat(15)
        ));
    }

    fn sheet(&self) -> Arc<Sheet> {
        Arc::new(Sheet::with_api(
            GoogleSa::for_test(self.base.clone()),
            "book".into(),
            &format!("{}/sheets", self.base),
        ))
    }

    /// アプリを起動し直した形 (メモリは空)
    fn ctx(&self) -> Arc<Ctx> {
        let opts = ClientOptions {
            search_min_interval: Duration::ZERO,
            ..Default::default()
        };
        let one = |s: &str| BTreeMap::from([(s.to_string(), String::new())]);
        let sheet = self.sheet();
        Arc::new(Ctx {
            hold_api: Arc::new(HoldApi::new(sheet.clone(), self.mode == Mode::Live)),
            holds: Default::default(),
            cfg: Config {
                mode: self.mode,
                spreadsheet_id: "book".into(),
                search_pipelines: one("p1"),
                write_pipelines: BTreeSet::from(["p1".to_string()]),
                out_of_scope_stages: BTreeSet::new(),
                target_roles: BTreeSet::new(),
                slack_webhook: None,
                concurrency: 2,
                discover_every: Duration::from_secs(600),
                idle: Duration::from_secs(60),
                notify_every: Duration::from_secs(1800),
                minimax_base_url: self.base.clone(),
            },
            sheet,
            zoom: Zoom::for_test(&format!("{}/zoom", self.base)),
            hs: HubSpotClient::new("test".into(), &self.base, opts).unwrap(),
            http: reqwest::Client::new(),
            minimax_key: "test".into(),
            done: Default::default(),
            logs: Default::default(),
            fails: Default::default(),
            ok_count: Default::default(),
            dry_queue: Default::default(),
            dry_done: Default::default(),
            dry_zmap: Default::default(),
            dry_fails: Default::default(),
            ai_rest: Default::default(),
            ai_waiting: Default::default(),
            inflight: Default::default(),
            busy: Default::default(),
            audit: self.audit.clone(),
        })
    }

    fn after(&self, min: i64) -> DateTime<Utc> {
        self.now + chrono::Duration::minutes(min)
    }

    async fn first_pass(&self, min: i64) {
        let n = self
            .ctx()
            .process_once(self.after(min), &Roster::default())
            .await;
        n.unwrap();
    }

    async fn first_pass_with(&self, min: i64, roster: &Roster) {
        self.ctx()
            .process_once(self.after(min), roster)
            .await
            .unwrap();
    }

    async fn rescue(&self, min: i64) -> usize {
        self.ctx()
            .rescue_round(self.after(min), &Roster::default())
            .await
            .unwrap()
    }

    fn notes(&self) -> Vec<String> {
        let w = self.w.lock().unwrap();
        w.notes.iter().map(|(d, _)| d.clone()).collect()
    }

    fn row(&self, tab: &str) -> Vec<String> {
        self.w.lock().unwrap().rows(tab)[0].clone()
    }

    fn ai_calls(&self) -> usize {
        self.w.lock().unwrap().ai_calls
    }
}

#[tokio::test]
async fn 文字起こしが後からできた録画は一度だけメモになる() {
    let bed = Bed::new(Mode::Live).await;
    bed.first_pass(0).await;
    assert_eq!(bed.row(sheet::DONE)[7], "no_vtt");
    assert_eq!(bed.rescue(5).await, 0, "見つけた直後は 1 時間待つ");
    assert_eq!(bed.rescue(70).await, 1);
    let r = bed.row(sheet::RESCUE);
    assert_eq!(
        (r[3].as_str(), r[5].as_str(), r[7].as_str()),
        ("no_vtt", "1", "no_vtt")
    );
    assert_eq!(r[8], "文字起こしが無いか短すぎる (0 字)");
    assert_eq!(
        bed.rescue(80).await,
        0,
        "再起動しても前の回から 1 時間は待つ"
    );

    // 1 回目の周回は、拾い直しを待つ録画に触らない
    bed.first_pass(90).await;
    assert_eq!(bed.row(sheet::REC_QUEUE)[5], "no_vtt");

    bed.transcript(UUID);
    assert_eq!(bed.rescue(135).await, 1);
    assert_eq!(bed.notes(), [DEAL]);
    let d = bed.row(sheet::DONE);
    assert_eq!(
        (d[1].as_str(), d[3].as_str(), d[7].as_str()),
        (DEAL, "1", "ok")
    );
    assert_eq!(bed.row(sheet::REC_QUEUE)[5], "ok");
    let r = bed.row(sheet::RESCUE);
    assert_eq!(
        (r[5].as_str(), r[11].as_str()),
        ("2", "拾い直し 2回目でメモを作った")
    );
    assert!(!r[10].is_empty());

    // 終わった録画にはもう触らない
    let calls = bed.ai_calls();
    assert_eq!(bed.rescue(300).await, 0);
    bed.first_pass(300).await;
    assert_eq!((bed.notes().len(), bed.ai_calls()), (1, calls));
}

#[tokio::test]
async fn 文字起こしが最後まで無ければ二十四時間で終えて理由を残す() {
    let bed = Bed::new(Mode::Live).await;
    bed.first_pass(0).await;
    bed.rescue(0).await;
    let mut tries = 0;
    for h in 1..=30 {
        tries += bed.rescue(h * 60).await;
    }
    // 録画の終わりは now の 10 分前。24 時間後の回が最後
    assert_eq!(tries, 24);
    let r = bed.row(sheet::RESCUE);
    assert_eq!(r[5], "24");
    assert_eq!(
        r[11],
        "録画の終わりから 24 時間、24回拾い直しても拾えなかった: 文字起こしが無いか短すぎる (0 字)"
    );
    let q = bed.row(sheet::REC_QUEUE);
    assert_eq!((q[5].as_str(), q[8].as_str()), ("no_vtt", r[11].as_str()));
    // 終わったあとに文字起こしができても拾わない
    bed.transcript(UUID);
    assert_eq!(bed.rescue(31 * 60).await, 0);
    assert!(bed.notes().is_empty());
}

#[tokio::test]
async fn アプリが止まっていて期限を過ぎても一回は拾い直す() {
    let bed = Bed::new(Mode::Live).await;
    bed.first_pass(0).await;
    bed.rescue(0).await;
    bed.transcript(UUID);
    assert_eq!(bed.rescue(40 * 60).await, 1);
    assert_eq!(bed.notes(), [DEAL]);
}

#[tokio::test]
async fn aiの失敗は一回目も拾い直しも三回まで() {
    let bed = Bed::new(Mode::Live).await;
    bed.transcript(UUID);
    bed.w.lock().unwrap().ai_ok = false;
    for i in 0..5 {
        bed.first_pass(i).await;
        if i < 2 {
            assert_eq!(bed.rescue(i).await, 0);
            assert!(
                bed.w.lock().unwrap().rows(sheet::RESCUE).is_empty(),
                "打ち切るまでは対象にしない"
            );
        }
    }
    let q = bed.row(sheet::REC_QUEUE);
    assert_eq!((q[5].as_str(), q[6].as_str()), ("extract_failed", "3"));
    assert_eq!(bed.ai_calls(), 9);
    bed.rescue(5).await;
    assert_eq!(bed.rescue(66).await, 1);
    let q = bed.row(sheet::REC_QUEUE);
    assert_eq!(
        (q[5].as_str(), q[6].as_str()),
        ("extract_failed", "3"),
        "1 回目に拾われない"
    );
    assert!(bed.row(sheet::RESCUE)[8].starts_with("AI の読み取りに失敗"));

    assert_eq!(bed.ai_calls(), 12);

    // 前の失敗から 4 時間、その次は 12 時間空ける
    let mut at = Vec::new();
    for m in (76..48 * 60).step_by(10) {
        if bed.rescue(m).await == 1 {
            at.push(m);
        }
    }
    assert_eq!(at, [306, 1026]);
    assert_eq!(bed.ai_calls(), 18, "拾い直しは 3 回 × 3");
    let r = bed.row(sheet::RESCUE);
    assert_eq!((r[5].as_str(), r[12].as_str()), ("3", "3"));
    assert!(r[11].starts_with("AI の読み取りを 3回拾い直しても拾えなかった: AI の読み取りに失敗"));
    assert_eq!(bed.row(sheet::REC_QUEUE)[8], r[11]);
    assert!(bed.notes().is_empty());

    // 途中で読めるようになれば、メモになる
    let bed = Bed::new(Mode::Live).await;
    bed.transcript(UUID);
    bed.w.lock().unwrap().ai_ok = false;
    for i in 0..3 {
        bed.first_pass(i).await;
    }
    bed.rescue(3).await;
    bed.w.lock().unwrap().ai_ok = true;
    bed.rescue(70).await;
    assert_eq!(bed.notes(), [DEAL]);
}

#[tokio::test]
async fn 保留は今の取引の値で決まればメモになり決まらなければ保留のまま() {
    let bed = Bed::new(Mode::Live).await;
    bed.transcript(UUID);
    {
        // 朝の対応表: 予定がまだ無く、名前も件名と違う
        let mut w = bed.w.lock().unwrap();
        w.recordings.get_mut(UUID).unwrap().1 = "商談".into();
        w.put("'rec_queue'!E2", &[json!(["商談"])]);
        w.put("'mapping'!C2", &[json!([""])]);
        w.put("'mapping'!K2", &[json!([""])]);
        let d = w.deals.get_mut(DEAL).unwrap();
        d["jikan"] = json!("");
        d["scheduled_business_meeting_date"] = json!("");
    }
    bed.first_pass(0).await;
    assert_eq!(bed.row(sheet::REC_QUEUE)[5], "hold:中");
    bed.rescue(0).await;
    assert_eq!(bed.rescue(61).await, 1);
    assert_eq!(bed.row(sheet::RESCUE)[7], "hold:中");
    assert_eq!(bed.row(sheet::DONE)[7], "hold:中");
    assert!(bed.notes().is_empty());
    {
        let day = bed.day();
        let mut w = bed.w.lock().unwrap();
        let d = w.deals.get_mut(DEAL).unwrap();
        d["scheduled_business_meeting_date"] = json!(day);
        d["jikan"] = json!("15:00");
    }
    assert_eq!(bed.rescue(125).await, 1);
    assert_eq!(bed.notes(), [DEAL]);
    assert_eq!(bed.row(sheet::DONE)[7], "ok");
}

#[tokio::test]
async fn 会議idが表に無い保留は当日に入った案内メールで決まる() {
    let bed = Bed::new(Mode::Live).await;
    bed.transcript(UUID);
    bed.w
        .lock()
        .unwrap()
        .put("'mapping'!E2", &[json!(["900000999"])]);
    bed.first_pass(0).await;
    assert_eq!(bed.row(sheet::REC_QUEUE)[5], "hold:低");
    bed.rescue(0).await;
    bed.w.lock().unwrap().mails.insert(
        DEAL.into(),
        "架空様\nhttps://us02web.zoom.us/j/900000001".into(),
    );
    bed.rescue(61).await;
    assert_eq!(bed.notes(), [DEAL]);
}

#[tokio::test]
async fn 同じ日に同じ取引へ付いた録画があれば弱い手がかりの保留は保留のまま() {
    let bed = Bed::new(Mode::Live).await;
    bed.transcript(UUID);
    bed.first_pass(0).await;
    assert_eq!(bed.notes(), [DEAL]);
    // 予定だけが手がかりの 2 本目
    bed.add_recording("rec-uuid-000002", "900000001", "商談");
    bed.transcript("rec-uuid-000002");
    bed.first_pass(10).await;
    bed.rescue(10).await;
    bed.rescue(75).await;
    assert_eq!(bed.notes(), [DEAL]);
    assert!(bed.row(sheet::RESCUE)[8].contains("同じ取引へ付いた別の録画がすでにある"));
}

#[tokio::test]
async fn 送信中に落ちてもメモは二つにならない() {
    let bed = Bed::new(Mode::Live).await;
    bed.first_pass(0).await;
    bed.rescue(0).await;
    bed.transcript(UUID);
    // HubSpot にメモができた直後、応答を受け取る前にアプリが落ちる
    let created = {
        let mut w = bed.w.lock().unwrap();
        w.hang_after_create = true;
        w.created.clone()
    };
    let ctx = bed.ctx();
    let roster = Roster::default();
    tokio::select! {
        _ = ctx.rescue_round(bed.after(61), &roster) => panic!("落ちる前に終わった"),
        _ = created.notified() => {}
    }
    drop(ctx);
    assert_eq!(bed.notes(), [DEAL]);
    assert_eq!(
        bed.row(sheet::DONE)[7],
        "no_vtt",
        "done にはまだ書けていない"
    );
    bed.w.lock().unwrap().hang_after_create = false;

    // 起動し直しても、送信の予約がある録画には触らない
    assert_eq!(bed.rescue(125).await, 0);
    // 1 回目の周回がメモを見つけて済みにする (予約の時刻は実時刻)
    let later = Utc::now() + chrono::Duration::minutes(3);
    bed.ctx()
        .process_once(later, &Roster::default())
        .await
        .unwrap();
    assert_eq!(bed.row(sheet::DONE)[7], "ok");
    bed.rescue(190).await;
    assert_eq!(bed.row(sheet::RESCUE)[11], "メモがある");
    assert_eq!(bed.notes(), [DEAL]);
}

#[tokio::test]
async fn 書く前に落ちた予約が残っても勝手に送り直さない() {
    let bed = Bed::new(Mode::Live).await;
    bed.first_pass(0).await;
    bed.rescue(0).await;
    bed.transcript(UUID);
    bed.ctx()
        .sheet
        .reserve_note(&NoteReservation::new(UUID, DEAL))
        .await
        .unwrap();
    assert_eq!(bed.rescue(61).await, 0);
    let later = Utc::now() + chrono::Duration::minutes(3);
    bed.ctx()
        .process_once(later, &Roster::default())
        .await
        .unwrap();
    bed.rescue(125).await;
    assert_eq!(bed.row(sheet::REC_QUEUE)[5], "note_write_review");
    assert!(bed.row(sheet::RESCUE)[11].contains("人が確かめる"));
    assert!(bed.notes().is_empty());
}

#[tokio::test]
async fn 書けた録画と人が直したメモには触らない() {
    let bed = Bed::new(Mode::Live).await;
    bed.transcript(UUID);
    bed.first_pass(0).await;
    assert_eq!(bed.notes(), [DEAL]);
    // 人が本文を書き直して、録画の印が消えていても
    bed.w.lock().unwrap().notes[0].1 = "人が書き直したメモ".into();
    for h in 0..4 {
        assert_eq!(bed.rescue(h * 61).await, 0);
        bed.first_pass(h * 61).await;
    }
    assert!(bed.w.lock().unwrap().rows(sheet::RESCUE).is_empty());
    assert_eq!(
        bed.w.lock().unwrap().notes,
        [(DEAL.to_string(), "人が書き直したメモ".to_string())]
    );

    // done に無くても、取引に同じ録画のメモがあれば作らない
    let bed = Bed::new(Mode::Live).await;
    bed.first_pass(0).await;
    bed.rescue(0).await;
    bed.transcript(UUID);
    let mark = format!("<p>{}</p>", &UUID[..12]);
    bed.w
        .lock()
        .unwrap()
        .notes
        .push((DEAL.into(), mark.clone()));
    bed.rescue(61).await;
    assert_eq!(bed.w.lock().unwrap().notes, [(DEAL.to_string(), mark)]);
    assert_eq!(bed.row(sheet::DONE)[7], "already_has_note");
    assert_eq!(bed.ai_calls(), 0);
}

#[tokio::test]
async fn 一回目が触っている録画は拾い直さない() {
    let bed = Bed::new(Mode::Live).await;
    bed.first_pass(0).await;
    bed.rescue(0).await;
    bed.transcript(UUID);
    let ctx = bed.ctx();
    ctx.inflight
        .lock()
        .await
        .insert(UUID.into(), Default::default());
    let n = ctx.rescue_round(bed.after(61), &Roster::default()).await;
    assert_eq!(n, Ok(0));
    assert_eq!(bed.row(sheet::RESCUE)[5], "0", "試していないので数えない");
    assert!(bed.notes().is_empty());
}

#[tokio::test]
async fn 毎朝の再突合は拾い直しの対象を戻さない() {
    let bed = Bed::new(Mode::Live).await;
    let hold = |n: usize, uuid: &str| {
        (
            format!("'rec_queue'!A{n}"),
            [json!([
                uuid,
                "1",
                format!("{}T10:00", bed.day()),
                "",
                "",
                "hold:中",
                0,
                "",
                ""
            ])],
        )
    };
    {
        let mut w = bed.w.lock().unwrap();
        for (r, v) in [hold(2, UUID), hold(3, "rec-uuid-000002")] {
            w.put(&r, &v);
        }
        w.put(
            "'hrhr_rescue'!A2",
            &[json!([
                UUID,
                "",
                "",
                "hold:中",
                "",
                24,
                "",
                "",
                "",
                "",
                "終わり",
                ""
            ])],
        );
    }
    bed.ctx().run_mapping(bed.now).await.unwrap();
    let w = bed.w.lock().unwrap();
    let st: Vec<String> = w
        .rows(sheet::REC_QUEUE)
        .iter()
        .map(|r| r[5].clone())
        .collect();
    assert_eq!(st, ["hold:中", "relink"]);
}

#[tokio::test]
async fn 読むだけのときも同じ決まりで拾い直しhubspotには書かない() {
    let bed = Bed::new(Mode::DryRun).await;
    let dry = |st: &str| {
        json!([
            bed.now.to_rfc3339(),
            UUID,
            format!("{}T15:00", bed.day()),
            "a@f-a-c.co.jp",
            "架空商店様",
            "社外商談",
            st,
            DEAL,
            "株式会社架空商店"
        ])
    };
    bed.w
        .lock()
        .unwrap()
        .put("'hrhr_dryrun'!A2", &[dry("no_vtt")]);
    bed.rescue(0).await;
    assert_eq!(bed.rescue(61).await, 1);
    bed.transcript(UUID);
    assert_eq!(bed.rescue(122).await, 1);
    let rows = bed.w.lock().unwrap().rows(sheet::DRYRUN);
    let last = rows.last().unwrap();
    assert_eq!((last[6].as_str(), last[7].as_str()), ("ok(読むだけ)", DEAL));
    assert!(last[16].starts_with("拾い直し2回目"));
    assert!(bed.notes().is_empty());
    assert_eq!(bed.rescue(190).await, 0);

    // AI の失敗は、本番と同じく 3 回目から対象になる
    let bed = Bed::new(Mode::DryRun).await;
    bed.w.lock().unwrap().put(
        "'hrhr_dryrun'!A2",
        &[dry("stage1_failed"), dry("stage1_failed")],
    );
    bed.rescue(0).await;
    assert!(bed.w.lock().unwrap().rows(sheet::RESCUE).is_empty());
    bed.w
        .lock()
        .unwrap()
        .put("'hrhr_dryrun'!A4", &[dry("stage1_failed")]);
    bed.rescue(1).await;
    assert_eq!(bed.row(sheet::RESCUE)[3], "stage1_failed");
}

#[tokio::test]
async fn 枠の上限は一回目の失敗に数えず戻れば続きからメモになる() {
    let bed = Bed::new(Mode::Live).await;
    bed.transcript(UUID);
    bed.w.lock().unwrap().ai_used_up = true;
    // 起動し直すたびに 1 回だけ確かめる。何度当たっても打ち切らない
    for i in 0..6 {
        bed.first_pass(i).await;
    }
    assert_eq!(bed.ai_calls(), 6);
    let q = bed.row(sheet::REC_QUEUE);
    assert_eq!((q[5].as_str(), q[6].as_str()), ("", "0"));
    assert!(q[8].starts_with("MiniMax の枠の上限"));
    assert!(bed.w.lock().unwrap().rows(sheet::DONE).is_empty());
    bed.rescue(7).await;
    assert!(bed.w.lock().unwrap().rows(sheet::RESCUE).is_empty());

    // 休む間は 1 回も呼ばず、待っている録画の処理もしない
    let ctx = bed.ctx();
    let roster = Roster::default();
    assert_eq!(ctx.process_once(bed.after(8), &roster).await, Ok(1));
    assert_eq!(ctx.process_once(bed.after(9), &roster).await, Ok(0));
    assert_eq!(bed.ai_calls(), 7);
    // 休みが明けて枠が戻っていれば続ける。前段で当たれば前段から、後段で当たれば後段から
    {
        let mut w = bed.w.lock().unwrap();
        w.ai_used_up = false;
        w.ai_left = Some(1);
    }
    *ctx.ai_rest.lock().await = None;
    assert_eq!(ctx.process_once(bed.after(40), &roster).await, Ok(1));
    assert_eq!(bed.row(sheet::REC_QUEUE)[5], "s1_done");
    assert_eq!(bed.ai_calls(), 9);
    bed.w.lock().unwrap().ai_left = None;
    bed.first_pass(70).await;
    assert_eq!(bed.ai_calls(), 10, "前段は読み直さない");
    assert_eq!(bed.notes(), [DEAL]);
}

#[tokio::test]
async fn 応答の途中で枠の上限になっても失敗に数えない() {
    let bed = Bed::new(Mode::Live).await;
    bed.transcript(UUID);
    bed.w.lock().unwrap().ai_script = vec![("{\"途中\": \"".to_string(), LIMITED)].into();
    bed.first_pass(0).await;
    assert_eq!(bed.ai_calls(), 1);
    let q = bed.row(sheet::REC_QUEUE);
    assert_eq!((q[5].as_str(), q[6].as_str()), ("", "0"));
    assert!(q[8].starts_with("MiniMax の枠の上限"));
    bed.first_pass(40).await;
    assert_eq!(bed.notes(), [DEAL]);
}

#[tokio::test]
async fn 読むだけでも枠の上限は失敗に数えない() {
    let bed = Bed::new(Mode::DryRun).await;
    bed.transcript(UUID);
    bed.w.lock().unwrap().ai_used_up = true;
    let (ctx, roster) = (bed.ctx(), Roster::default());
    let item = super::QItem {
        row: 0,
        uuid: UUID.into(),
        meeting_id: "900000001".into(),
        start_jst: format!("{}T15:00", bed.day()),
        host_email: "a@f-a-c.co.jp".into(),
        topic: "架空商店様".into(),
        attempts: 0,
        status: String::new(),
        last_error: String::new(),
        stage1: String::new(),
        rescue: false,
    };
    ctx.dry_queue.lock().await.insert(UUID.into(), item);
    ctx.dry_zmap.lock().await.insert(
        "900000001".into(),
        vec![super::Cand {
            deal_id: DEAL.into(),
            dealname: "株式会社架空商店".into(),
            meeting_date: bed.day(),
            pipeline: "p1".into(),
            dealstage: "s1".into(),
            jikan: "15:00".into(),
            ..Default::default()
        }],
    );
    for i in 0..5 {
        *ctx.ai_rest.lock().await = None;
        assert_eq!(ctx.process_once(bed.after(i), &roster).await, Ok(1));
    }
    assert_eq!(bed.ai_calls(), 5);
    assert!(bed.w.lock().unwrap().rows(sheet::DRYRUN).is_empty());
    bed.w.lock().unwrap().ai_used_up = false;
    *ctx.ai_rest.lock().await = None;
    ctx.process_once(bed.after(6), &roster).await.unwrap();
    assert_eq!(bed.row(sheet::DRYRUN)[6], "ok(読むだけ)");
}

#[tokio::test]
async fn 枠の上限の間は拾い直しのaiをまとめて休み二十四時間を過ぎても戻れば続ける() {
    let bed = Bed::new(Mode::Live).await;
    let second = "rec-uuid-000002";
    bed.add_deal("222", "株式会社見本工業", "15:00");
    bed.add_recording(second, "900000001", "見本工業様");
    bed.first_pass(0).await;
    bed.rescue(0).await;
    bed.transcript(UUID);
    bed.transcript(second);
    bed.w.lock().unwrap().ai_used_up = true;
    assert_eq!(bed.rescue(61).await, 2);
    assert_eq!(bed.ai_calls(), 1, "1 本目で当たれば 2 本目は呼ばない");
    let rows = bed.w.lock().unwrap().rows(sheet::RESCUE);
    assert!(rows
        .iter()
        .all(|r| r[7] == "ai_wait" && r[12] == "0" && r[13].is_empty() && r[10].is_empty()));

    // 休む間は Zoom も見に行かない
    let ctx = bed.ctx();
    ctx.rest_ai().await;
    let at = bed.after(130);
    assert_eq!(ctx.rescue_round(at, &Roster::default()).await, Ok(0));
    // 明けて確かめ、まだ上限なら 1 回だけでまた休む。24 時間を過ぎても終えない
    assert_eq!(bed.rescue(30 * 60).await, 1);
    assert_eq!(bed.ai_calls(), 2);
    assert!(bed.row(sheet::RESCUE)[10].is_empty());

    bed.w.lock().unwrap().ai_used_up = false;
    assert_eq!(bed.rescue(31 * 60).await, 2);
    let mut notes = bed.notes();
    notes.sort();
    assert_eq!(notes, [DEAL, "222"]);
    assert_eq!(bed.ai_calls(), 6);
}

#[tokio::test]
async fn 文字起こしが無い間と保留の間はaiを呼ばず後で読めても失敗は三回まで() {
    let bed = Bed::new(Mode::Live).await;
    bed.first_pass(0).await;
    bed.rescue(0).await;
    for h in 1..=5 {
        assert_eq!(bed.rescue(h * 60).await, 1);
    }
    assert_eq!(bed.ai_calls(), 0);
    // 文字起こしができたら、間を空けずに AI へ。そこからは 4 時間・12 時間
    bed.transcript(UUID);
    bed.w.lock().unwrap().ai_ok = false;
    let mut at = Vec::new();
    for h in 6..=60 {
        if bed.rescue(h * 60).await == 1 {
            at.push(h);
        }
    }
    assert_eq!(at, [6, 10, 22]);
    assert_eq!(bed.ai_calls(), 9);

    let bed = Bed::new(Mode::Live).await;
    bed.transcript(UUID);
    {
        let mut w = bed.w.lock().unwrap();
        w.recordings.get_mut(UUID).unwrap().1 = "打ち合わせ".into();
        w.deals.get_mut(DEAL).unwrap()["jikan"] = json!("10:00");
        w.tabs.get_mut(sheet::MAPPING).unwrap()[1][10] = json!("10:00");
    }
    bed.first_pass(0).await;
    assert_eq!(bed.row(sheet::REC_QUEUE)[5], "hold:中");
    bed.rescue(0).await;
    for h in 1..=25 {
        bed.rescue(h * 60).await;
    }
    assert!(!bed.row(sheet::RESCUE)[10].is_empty());
    assert_eq!(bed.ai_calls(), 0);
}

#[tokio::test]
async fn 拾い直しの途中で落ちてもaiの回数は残る() {
    let bed = Bed::new(Mode::Live).await;
    bed.transcript(UUID);
    bed.w.lock().unwrap().hang_after_create = true;
    bed.w.lock().unwrap().ai_ok = false;
    for i in 0..3 {
        bed.first_pass(i).await;
    }
    bed.rescue(3).await;
    bed.w.lock().unwrap().ai_ok = true;
    let created = bed.w.lock().unwrap().created.clone();
    let (ctx, roster) = (bed.ctx(), Roster::default());
    tokio::select! {
        _ = ctx.rescue_round(bed.after(70), &roster) => panic!("止まるはず"),
        _ = created.notified() => {}
    }
    let r = bed.row(sheet::RESCUE);
    assert_eq!((r[12].as_str(), r[13].is_empty()), ("1", false));
}

#[tokio::test]
async fn 再起動で途中になった回はaiの回数に数えず戻すのは三回まで() {
    let bed = Bed::new(Mode::Live).await;
    bed.transcript(UUID);
    bed.w.lock().unwrap().ai_ok = false;
    for i in 0..3 {
        bed.first_pass(i).await;
    }
    bed.rescue(3).await;
    // 読み取りの途中で落ちる。時間の来た回で必ず落ちるとき、始めた回は 3 (戻した分) + 3 で終わる
    let (mut started, calls) = (0, bed.ai_calls());
    for h in 1..=80 {
        let stop = {
            let mut w = bed.w.lock().unwrap();
            w.hang_ai = true;
            w.ai_started.clone()
        };
        let (ctx, roster) = (bed.ctx(), Roster::default());
        tokio::select! {
            r = ctx.rescue_round(bed.after(h * 60 + 5), &roster) => assert_eq!(r, Ok(0)),
            _ = stop.notified() => started += 1,
        }
        if started == 3 {
            assert!(bed.row(sheet::RESCUE)[10].is_empty());
        }
    }
    assert_eq!((started, bed.ai_calls() - calls), (6, 6));
    let r = bed.row(sheet::RESCUE);
    assert_eq!((r[12].as_str(), r[15].as_str()), ("3", "3"));
    assert_eq!(r[11], "AI の読み取りを決めた回数まで拾い直した");

    // 3 回続けて途中で落ちても、そのあと読めればメモになる
    let bed = Bed::new(Mode::Live).await;
    bed.transcript(UUID);
    bed.w.lock().unwrap().ai_ok = false;
    for i in 0..3 {
        bed.first_pass(i).await;
    }
    bed.rescue(3).await;
    for h in 1..=3 {
        let stop = {
            let mut w = bed.w.lock().unwrap();
            w.hang_ai = true;
            w.ai_started.clone()
        };
        let (ctx, roster) = (bed.ctx(), Roster::default());
        tokio::select! {
            _ = ctx.rescue_round(bed.after(h * 61 + 5), &roster) => panic!("止まるはず"),
            _ = stop.notified() => {}
        }
    }
    {
        let mut w = bed.w.lock().unwrap();
        (w.hang_ai, w.ai_ok) = (false, true);
    }
    assert_eq!(bed.rescue(4 * 61 + 5).await, 1);
    assert_eq!(bed.notes(), [DEAL]);
    let r = bed.row(sheet::RESCUE);
    assert_eq!((r[12].as_str(), r[14].as_str()), ("1", ""));
}

/// 読むだけの間に「拾えた」と終えた記録
fn dry_finished(bed: &Bed, uuid: &str, result: &str) -> Value {
    let at = bed.now.to_rfc3339();
    json!([
        uuid,
        "",
        "架空商店様",
        "no_vtt",
        at,
        2,
        at,
        "ok(読むだけ)",
        "",
        at,
        at,
        result,
        1,
        at
    ])
}

#[tokio::test]
async fn 読むだけの間に終わった録画は書き込みに切り替わると一度だけ対象に戻る() {
    for result in [
        "拾い直し 2回目でメモを作った",
        "AI の読み取りを決めた回数まで拾い直した",
    ] {
        let bed = Bed::new(Mode::Live).await;
        bed.first_pass(0).await;
        bed.w
            .lock()
            .unwrap()
            .put("'hrhr_rescue'!A2", &[dry_finished(&bed, UUID, result)]);
        assert_eq!(bed.rescue(1).await, 0);
        let r = bed.row(sheet::RESCUE);
        assert_eq!(
            (r[5].as_str(), r[10].as_str(), r[12].as_str()),
            ("0", "", "0")
        );
        bed.transcript(UUID);
        assert_eq!(bed.rescue(65).await, 1);
        assert_eq!(bed.notes(), [DEAL]);
        assert_eq!(bed.row(sheet::RESCUE)[16], "live");
    }

    // 書き込みの設定で終えたものは戻さない
    let bed = Bed::new(Mode::Live).await;
    bed.first_pass(0).await;
    bed.rescue(0).await;
    bed.rescue(25 * 60).await;
    let r = bed.row(sheet::RESCUE);
    assert_eq!((r[10].is_empty(), r[16].as_str()), (false, "live"));
    assert_eq!(bed.rescue(26 * 60).await, 0);
    assert_eq!(bed.row(sheet::RESCUE), r);
}

#[tokio::test]
async fn gasのメモがある録画と四十八時間を過ぎた録画は対象に戻さない() {
    // GAS がメモを作った
    let bed = Bed::new(Mode::Live).await;
    let day = bed.day();
    {
        let row = dry_finished(&bed, UUID, "拾い直し 2回目でメモを作った");
        let mut w = bed.w.lock().unwrap();
        w.put("'hrhr_rescue'!A2", &[row]);
        w.put("'rec_queue'!F2", &[json!(["ok"])]);
        w.put(
            "'done'!A2",
            &[json!([
                UUID,
                DEAL,
                "",
                "77",
                format!("{day}T15:00"),
                "",
                "x",
                "ok",
                0
            ])],
        );
    }
    let before = bed.row(sheet::RESCUE);
    assert_eq!(bed.rescue(65).await, 0);
    assert_eq!(bed.row(sheet::RESCUE), before);

    // 見つけてから 48 時間を過ぎた
    let bed = Bed::new(Mode::Live).await;
    bed.first_pass(0).await;
    bed.transcript(UUID);
    let row = dry_finished(&bed, UUID, "拾い直し 2回目でメモを作った");
    bed.w.lock().unwrap().put("'hrhr_rescue'!A2", &[row]);
    let before = bed.row(sheet::RESCUE);
    assert_eq!(bed.rescue(48 * 60 + 1).await, 0);
    assert_eq!(bed.row(sheet::RESCUE), before);
    assert!(bed.notes().is_empty());
}

/// GAS が文字起こし無しで終え、取引 `id` に付けていた形。文字起こしはそのあとにできた
async fn left_by_gas(id: &str, name: &str) -> Bed {
    let bed = Bed::new(Mode::Live).await;
    let day = bed.day();
    bed.transcript(UUID);
    let mut w = bed.w.lock().unwrap();
    w.put("'rec_queue'!F2", &[json!(["no_vtt"])]);
    w.put(
        "'done'!A2",
        &[json!([
            UUID,
            id,
            name,
            "",
            format!("{day}T15:00"),
            "",
            format!("{day}T07:00:00.000Z"),
            "no_vtt",
            0
        ])],
    );
    drop(w);
    bed
}

#[tokio::test]
async fn gasが付けた取引は決め直して合えば使い合わなければ保留にする() {
    let bed = left_by_gas(DEAL, "株式会社架空商店").await;
    bed.rescue(0).await;
    bed.rescue(61).await;
    assert_eq!(bed.notes(), [DEAL], "今の決め方でも同じ取引");
    assert!(bed.w.lock().unwrap().rows(holds::TAB).is_empty());

    let bed = left_by_gas("222", "見本工業").await;
    bed.add_deal("222", "見本工業", "10:00");
    bed.rescue(0).await;
    // 何度やり直しても、人が選ぶまでどちらにも書かない。1 回目の周回が一覧から消すこともない
    for h in 1..=3 {
        assert_eq!(bed.rescue(h * 61).await, 1);
        bed.first_pass(h * 61 + 1).await;
        assert!(bed.notes().is_empty());
        let rows = bed.w.lock().unwrap().rows(holds::TAB);
        assert_eq!(rows.len(), 1);
        let h = &rows[0];
        assert_eq!((h[0].as_str(), h[2].as_str()), (UUID, "900000001"));
        assert_eq!((h[5].as_str(), h[12].as_str()), ("架空 太郎", ""));
        assert_eq!(
            h[6],
            "GAS は「見本工業」に付けたが、今の決め方では「株式会社架空商店」になる"
        );
    }
    assert_eq!(bed.row(sheet::DONE)[7], "hold:中");
    assert_eq!(bed.row(sheet::REC_QUEUE)[5], "hold:中");
    assert_eq!(bed.ai_calls(), 0);

    // 人が選べば、選んだ取引に書く
    let pick = json!(["222", "", "boss@f-a-c.co.jp", "2026-01-01T00:00:00Z"]);
    bed.w
        .lock()
        .unwrap()
        .put(&format!("'{}'!I2", holds::TAB), &[pick]);
    bed.first_pass(250).await;
    assert_eq!(bed.notes(), ["222"]);
    assert!(!bed.w.lock().unwrap().rows(holds::TAB)[0][12].is_empty());
    bed.rescue(320).await;
    assert_eq!(bed.notes(), ["222"]);
}

#[tokio::test]
async fn 切り替えの前に一覧から済みにした録画もgasと合わなければ選べる形に戻す() {
    let bed = left_by_gas("222", "見本工業").await;
    bed.add_deal("222", "見本工業", "10:00");
    let row = json!([
        UUID,
        "",
        "900000001",
        "",
        "",
        "",
        "前の理由",
        bed.now.to_rfc3339()
    ]);
    bed.w
        .lock()
        .unwrap()
        .put(&format!("'{}'!A2", holds::TAB), &[row]);
    bed.first_pass(0).await;
    let closed = |bed: &Bed| !bed.w.lock().unwrap().rows(holds::TAB)[0][12].is_empty();
    assert!(closed(&bed), "GAS の結果を見て済みになっている");
    bed.rescue(0).await;
    bed.rescue(61).await;
    bed.first_pass(62).await;
    assert!(!closed(&bed));
    let rows = bed.w.lock().unwrap().rows(holds::TAB);
    assert_eq!(rows.len(), 1);
    assert!(rows[0][6].starts_with("GAS は「見本工業」"));
}

#[tokio::test]
async fn 一回目にhr_hrが決めた取引は決め直さない() {
    let bed = Bed::new(Mode::Live).await;
    bed.first_pass(0).await;
    bed.rescue(0).await;
    // 1 回目のあとに予定が動き、今の値では決まらない
    {
        let mut w = bed.w.lock().unwrap();
        w.recordings.get_mut(UUID).unwrap().1 = "打ち合わせ".into();
        w.deals.get_mut(DEAL).unwrap()["jikan"] = json!("10:00");
    }
    bed.transcript(UUID);
    bed.rescue(61).await;
    assert_eq!(bed.notes(), [DEAL]);
}

/// 「13時30分」の商談を 13:00 と読んで、30 分前に始まった別の録画に結び付けない
#[test]
fn 分のある予定時刻で結び付ける() {
    use super::super::link::{link_one, LinkInput};
    let link = |jikan: &str, start: &str| {
        let cand = |id: &str, name: &str, jikan: &str| super::Cand {
            deal_id: id.into(),
            dealname: name.into(),
            meeting_date: "2027-01-12".into(),
            jikan: jikan.into(),
            ..Default::default()
        };
        // 同じ会議 ID の取引が 2 件。もう 1 件は時刻が違う
        let cands = vec![
            cand("1", "架空アルファ商会", jikan),
            cand("2", "架空ベータ工房", "9:00"),
        ];
        let input = LinkInput {
            meeting_id: "900",
            start_jst: start,
            topic: "お打ち合わせ",
            guest_names: vec![],
        };
        let got = link_one(&input, &[("900".to_string(), cands)].into());
        if got.linked() {
            got.deal_id
        } else {
            String::new()
        }
    };
    // 13:00 と読んでいたら、12:40 の録画に結び付いてしまう
    assert_eq!(link("13:00", "2027-01-12T12:40"), "1");
    for jikan in [
        "13時30分",
        "13時半",
        "13時30分〜",
        "午後1時30分",
        "１３時３０分",
    ] {
        assert_eq!(link(jikan, "2027-01-12T13:55"), "1", "{jikan}");
        assert_eq!(link(jikan, "2027-01-12T12:40"), "", "{jikan}");
    }
    // 分が読めない時刻は、予定の手がかりに使わない
    assert_eq!(link("13時三十分", "2027-01-12T13:00"), "");
}

#[test]
fn 予定時刻の読み方() {
    use super::super::link::parse_jikan;
    let min = |h: i64, m: i64| Some(h * 60 + m);
    for (s, want) in [
        ("900", min(9, 0)),
        ("930", min(9, 30)),
        ("900~1000", min(9, 0)),
        ("0900", min(9, 0)),
        ("1630", min(16, 30)),
        ("9:30", min(9, 30)),
        ("11：00", min(11, 0)),
        ("１１：００", min(11, 0)),
        ("１３:３０", min(13, 30)),
        ("１６３０", min(16, 30)),
        ("９時", min(9, 0)),
        ("１６：００～１７：００", min(16, 0)),
        ("１３０", None),
        ("２５：００", None),
        ("午後３時", min(15, 0)),
        // 分のある書き方
        ("13時30分", min(13, 30)),
        ("１３時３０分", min(13, 30)),
        ("13 時 30 分", min(13, 30)),
        ("13時30分〜", min(13, 30)),
        ("13時30分～14時30分", min(13, 30)),
        ("13時30", min(13, 30)),
        ("13時5分", min(13, 5)),
        ("13時半", min(13, 30)),
        ("13時半から", min(13, 30)),
        ("午後1時30分", min(13, 30)),
        ("午後1時半", min(13, 30)),
        ("午後1:30", min(13, 30)),
        ("PM1:30", min(13, 30)),
        ("1:30PM", min(13, 30)),
        ("午後13時30分", min(13, 30)),
        ("午後12時30分", min(12, 30)),
        ("午後0時30分", min(12, 30)),
        ("午前9時30分", min(9, 30)),
        ("10:00〜午後1時", min(10, 0)),
        // 分を書いていないもの・打ち間違い
        ("13時〜", min(13, 0)),
        ("13時～14時", min(13, 0)),
        ("13時頃", min(13, 0)),
        ("13時から", min(13, 0)),
        ("11時:", min(11, 0)),
        ("14;00", min(14, 0)),
        ("11::00", min(11, 0)),
        ("14:000", min(14, 0)),
        ("13 :3 0", min(13, 30)),
        ("11:00ー12:00", min(11, 0)),
        ("1000-1100", min(10, 0)),
        ("10-", min(10, 0)),
        // 分が読めないものを 00 分にしない
        ("13時三十分", None),
        ("13時3", None),
        ("13時75分", None),
        ("13時15か30分", None),
        ("13時か14時", None),
        ("13時前", None),
        ("13時過ぎ", None),
        ("13:3", None),
        ("13:", None),
        ("13:半", None),
        ("13:305", None),
        // 点で区切った時刻。月日とも金額とも読めるものは読まない
        ("11.00", min(11, 0)),
        ("１５．００", min(15, 0)),
        ("13.30", min(13, 30)),
        ("11.00〜12.00", min(11, 0)),
        ("午後1.30", min(13, 30)),
        ("12.25", None),
        ("10.30", None),
        ("2.29", None),
        ("11.5", None),
        ("11.000", None),
        ("11.00万円", None),
        ("13.75", None),
        ("16700", None),
        ("10zz", None),
        ("12/20 13:00", None),
        ("20261220", None),
        ("午前12時", None),
        ("午前13時", None),
        ("13時", min(13, 0)),
        ("9", min(9, 0)),
        ("16:00~17:00", min(16, 0)),
        ("990", None),
        ("2560", None),
        ("130", None),
        ("", None),
        ("未定", None),
    ] {
        assert_eq!(parse_jikan(s), want, "{s}");
    }
}

#[test]
fn 四二九の見分け() {
    use super::ai_limited;
    let used = r#"{"error":{"message":"Token Plan usage limit reached: Upgrade (2056)"}}"#;
    assert_eq!(ai_limited(429, used), Some(true));
    assert_eq!(ai_limited(429, "busy"), Some(false));
    let body = |c: i64| json!({"base_resp": {"status_code": c}}).to_string();
    assert_eq!(ai_limited(200, &body(2056)), Some(true));
    assert_eq!(ai_limited(200, &body(1002)), Some(false));
    assert_eq!(ai_limited(200, &body(0)), None);
    assert_eq!(ai_limited(500, "x"), None);
    // 途中の行で届くエラー (HTTP は 200)
    let line = |e: Value| json!({"error": e}).to_string();
    let used = json!({"type": "rate_limit_error", "message": "usage limit reached (2056)"});
    assert_eq!(ai_limited(200, &line(used)), Some(true));
    assert_eq!(
        ai_limited(200, &line(json!({"http_code": "429"}))),
        Some(false)
    );
    assert_eq!(
        ai_limited(200, &line(json!({"type": "server_error"}))),
        None
    );
}

/// `ai_script` の終わり方: 途中まで届いて枠の上限のエラーになる
const LIMITED: &str = "limited";

/// 後段の答え。`set` の項目だけ中身を入れる
fn answer(set: &[(&str, Value)]) -> String {
    let mut out: serde_json::Map<String, Value> = Stage::Two
        .keys()
        .iter()
        .map(|k| (k.to_string(), json!("")))
        .collect();
    for (k, v) in set {
        out.insert(k.to_string(), v.clone());
    }
    Value::Object(out).to_string()
}

async fn note_of(script: Vec<(String, &'static str)>, companies: &[(&str, bool)]) -> (Bed, String) {
    let bed = Bed::new(Mode::Live).await;
    bed.transcript(UUID);
    {
        let mut w = bed.w.lock().unwrap();
        w.ai_script = script.into();
        let of = companies.iter().map(|(n, p)| (n.to_string(), *p)).collect();
        w.companies.insert(DEAL.into(), of);
    }
    bed.first_pass(0).await;
    let html = bed.w.lock().unwrap().notes[0].1.clone();
    (bed, html)
}

fn stage1_ok() -> (String, &'static str) {
    let keys = Stage::One.keys();
    let out: serde_json::Map<String, Value> =
        keys.iter().map(|k| (k.to_string(), json!(""))).collect();
    (Value::Object(out).to_string(), "stop")
}

#[tokio::test]
async fn 見出しの顧客は取引の会社名で決まらなければ取引名() {
    let two = |name: &str| (answer(&[("customer_name", json!(name))]), "stop");
    let script = || vec![stage1_ok(), two("聞き間違いの社名")];
    let deal = {
        let (bed, html) = note_of(script(), &[("架空物流株式会社", false)]).await;
        assert!(html.contains("／顧客 架空物流株式会社</b>"), "{html}");
        let w = bed.w.lock().unwrap();
        w.deals[DEAL]["dealname"].as_str().unwrap().to_string()
    };
    let (_, html) = note_of(script(), &[("架空A", false), ("架空B", true)]).await;
    assert!(html.contains("／顧客 架空B</b>"), "主の会社: {html}");
    for companies in [&[][..], &[("架空A", false), ("架空B", false)][..]] {
        let (_, html) = note_of(script(), companies).await;
        assert!(html.contains(&format!("／顧客 {deal}</b>")), "{html}");
    }
}

#[tokio::test]
async fn 日本語以外が混ざった項目だけ作り直し直らなければ載せない() {
    let two = answer(&[
        ("kadai", json!("応募が少なく比较している")),
        ("hankyou", json!("月に2名ほど応募がある")),
        ("haikei", json!("欠員の补充")),
        ("saiyou_shuhou", json!("Kazamidoriを利用")),
        ("kenen", json!("Hoshinoboとの違い")),
        ("ai_shokan", json!("Hoshinoboと比べて決める")),
        (
            "d_iine",
            json!({"mark": "〇", "naiyou": "提案に兴味", "quote": "人が足りなくて困っています。"}),
        ),
    ]);
    let redo = |kadai: &str, haikei: &str, shuhou: &str| {
        let v = json!({"kadai": kadai, "haikei": haikei, "saiyou_shuhou": shuhou,
            "d_iine": "〇。提案に関心を示した"});
        (v.to_string(), "stop")
    };
    let script = vec![
        stage1_ok(),
        (two, "stop"),
        redo("応募が少なく比べている", "欠員の补充", "Kazamidoriを利用中"),
        (json!({"haikei": "欠員の补充"}).to_string(), "stop"),
    ];
    let (bed, html) = note_of(script, &[]).await;
    assert!(html.contains("課題：応募が少なく比べている"), "{html}");
    assert!(html.contains("反響：月に2名ほど応募がある"));
    assert!(html.contains("採用手法：Kazamidoriを利用中"), "{html}");
    assert!(html.contains("<b>〇</b>　提案に関心を示した"), "{html}");
    assert!(html.contains("懸念：Hoshinoboとの違い"), "{html}");
    assert!(html.contains("募集背景：</p>"), "{html}");
    assert!(html.contains("載せていない項目: 募集背景<"), "{html}");
    let w = bed.w.lock().unwrap();
    assert_eq!(w.ai_asked.len(), 5, "前段・後段・作り直し 3 回");
    let last = w.ai_asked[3].split("【作り直し】").nth(1).unwrap();
    assert!(last.contains("haikei") && !last.contains("kadai"), "{last}");
}

#[tokio::test]
async fn 前段が上限で切れたら同じ頼みを繰り返さず後段だけで読む() {
    let script = vec![
        ("<think>長い".to_string(), "length"),
        (answer(&[("kadai", json!("応募が少ない"))]), "stop"),
    ];
    let (bed, html) = note_of(script, &[]).await;
    assert!(html.contains("課題：応募が少ない"), "{html}");
    assert_eq!(bed.ai_calls(), 2);
    assert_eq!(bed.row(sheet::DONE)[7], "ok");
}

#[tokio::test]
async fn aiを一回しか試せていない録画は期限を過ぎてももう一回試す() {
    let bed = Bed::new(Mode::Live).await;
    bed.first_pass(0).await;
    bed.rescue(0).await;
    bed.transcript(UUID);
    bed.w.lock().unwrap().ai_ok = false;
    assert_eq!(bed.rescue(40 * 60).await, 1);
    // 前の失敗から 4 時間空ける
    let r = bed.row(sheet::RESCUE);
    assert_eq!((r[12].as_str(), r[10].as_str()), ("1", ""), "まだ終えない");
    assert_eq!(bed.rescue(44 * 60 + 10).await, 1);
    assert!(!bed.row(sheet::RESCUE)[10].is_empty(), "2 回で終える");

    // 終えた行の K・L・N・Q 列を空に、M 列を 1 に戻すと、もう 1 回だけ試す
    let reopen = || {
        let mut w = bed.w.lock().unwrap();
        w.put("'hrhr_rescue'!K2", &[json!(["", "", 1, ""])]);
        w.put("'hrhr_rescue'!Q2", &[json!([""])]);
    };
    reopen();
    assert_eq!(bed.rescue(50 * 60).await, 1);
    assert_eq!(bed.rescue(90 * 60).await, 0);
    reopen();
    bed.w.lock().unwrap().ai_ok = true;
    assert_eq!(bed.rescue(91 * 60).await, 1);
    assert_eq!(bed.notes(), [DEAL]);
}

#[tokio::test]
async fn 話した秒数を残し_残せなくてもメモは作る() {
    use super::super::talk_share::{between, TalkSeconds};
    let (audit, conn) = crate::audit::fake_turso::start_sqlite_audit().await;
    let mut bed = Bed::new(Mode::Live).await;
    bed.audit = Some(audit.clone());
    bed.timed_transcript(UUID);
    // 社員の名簿 (読めた回)
    let roster = Roster {
        name: HashMap::from([("a@f-a-c.co.jp".to_string(), "社内の人".to_string())]),
        ..Default::default()
    };
    bed.first_pass_with(0, &roster).await;
    assert_eq!(bed.notes(), [DEAL]);
    let rows = between(&audit, "2000-01-01", "2100-01-01").await.unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        (rows[0].recording.as_str(), rows[0].deal_id.as_str()),
        (UUID, DEAL)
    );
    assert_eq!(
        rows[0].seconds,
        TalkSeconds {
            ours: 60,
            theirs: 120,
            unknown: 0,
        }
    );
    // HubSpot のメモには書かない
    assert!(!bed
        .w
        .lock()
        .unwrap()
        .notes
        .iter()
        .any(|(_, body)| body.contains("話す割合")));

    // 名簿を読めなかった回 (名前が無い) は残さない。メモは作る
    let (no_roster, _) = crate::audit::fake_turso::start_sqlite_audit().await;
    let mut bed = Bed::new(Mode::Live).await;
    bed.audit = Some(no_roster.clone());
    bed.timed_transcript(UUID);
    bed.first_pass(0).await;
    assert_eq!(bed.notes(), [DEAL]);
    assert!(between(&no_roster, "2000-01-01", "2100-01-01")
        .await
        .unwrap()
        .is_empty());

    // 読むだけ (DEAL_NOTE_MODE が live でない) のときは残さない
    let (dry_audit, _) = crate::audit::fake_turso::start_sqlite_audit().await;
    let mut bed = Bed::new(Mode::DryRun).await;
    bed.audit = Some(dry_audit.clone());
    bed.timed_transcript(UUID);
    bed.first_pass_with(0, &roster).await;
    assert!(bed.notes().is_empty());
    assert!(between(&dry_audit, "2000-01-01", "2100-01-01")
        .await
        .unwrap()
        .is_empty());

    // 残せなくても、メモは今までどおり作る
    conn.lock()
        .unwrap()
        .execute("DROP TABLE deal_talk_shares", [])
        .unwrap();
    let mut bed = Bed::new(Mode::Live).await;
    bed.audit = Some(audit);
    bed.timed_transcript(UUID);
    bed.first_pass_with(0, &roster).await;
    assert_eq!(bed.notes(), [DEAL]);
}
