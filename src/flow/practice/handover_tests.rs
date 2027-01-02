//! アポの引き渡しの試験。偽の HubSpot・偽の Zoom・SQLite の監査 DB を使う。値はすべて架空。

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde_json::{json, Value};

use super::config::PracticeEnv;
use super::gate::{Act, Gate, Out, Pass, StageTo, Stopped};
use super::handover::{advance, candidates, resume_all, view, Plan};
use super::letters::Us;
use super::out::{perform, put_event, Tools};
use super::store;
use crate::audit::fake_turso::{start_sqlite_audit, SharedConn};
use crate::audit::AuditDb;
use crate::crm::applicant_calendar::google::{CalError, CalendarApi, Inserted};
use crate::flow::actions::{self, FlowActionState as S, BY_AUTO};
use crate::flow::records::Who;
use crate::flow::zoom_meeting::{
    CreatedMeeting, MeetingCreator, MeetingError, MeetingFuture, MeetingRequest,
};
use crate::hubspot::{ClientOptions, HubSpotClient};

pub(super) const DEAL: &str = "7001";
pub(super) const BOSS: &str = "boss@f-a-c.co.jp";
pub(super) const CUSTOMER: &str = "boss+kokyaku@f-a-c.co.jp";
const BPO: &str = "1095457875";
const OWN: &str = "52035886";

pub(super) type Shared<T> = Arc<Mutex<T>>;

#[derive(Default)]
pub(super) struct Fake {
    pub(super) owner: String,
    /// 書き込みの返事 (空なら 200)。`lost` は、書けたのに 502 を返す
    pub(super) patch: &'static str,
    pub(super) patches: Vec<Value>,
    pub(super) customer: &'static str,
    pub(super) reads: usize,
    /// 取引の、そのほかの項目
    pub(super) extra: Vec<(&'static str, &'static str)>,
}

async fn hs(State(f): State<Shared<Fake>>, req: Request) -> Response {
    let (method, path) = (req.method().to_string(), req.uri().path().to_string());
    let body = to_bytes(req.into_body(), 1 << 20).await.unwrap();
    let mut f = f.lock().unwrap();
    f.reads += 1;
    if path.contains("/owners") {
        let o = |id: &str, name: &str, mail: &str, team: &str| json!({"id": id, "lastName": name, "email": mail, "teams": [{"name": team}]});
        return Json(json!({"results": [
            o("501", "架空 太郎", BOSS, "管理"),
            o("601", "架空 花子", "hanako@f-a-c.co.jp", "新規営業"),
            o("602", "架空 次郎", "jiro@f-a-c.co.jp", "BPO_リクロジ"),
        ]}))
        .into_response();
    }
    if path.ends_with("/search") {
        return Json(json!({"total": 0, "results": []})).into_response();
    }
    if method == "PATCH" {
        let v: Value = serde_json::from_slice(&body).unwrap();
        f.patches.push(v.clone());
        if f.patch == "refused" {
            return StatusCode::BAD_REQUEST.into_response();
        }
        f.owner = v["properties"]["hubspot_owner_id"].as_str().unwrap().into();
        if f.patch == "lost" {
            return StatusCode::BAD_GATEWAY.into_response();
        }
    }
    if path.ends_with("/companies/batch/read") || path.contains("/companies/") {
        let c = json!({"id": "801", "properties": {"name": "株式会社架空運輸"}});
        let batch = path.ends_with("read");
        return Json(if batch { json!({"results": [c]}) } else { c }).into_response();
    }
    if path.ends_with("/contacts/batch/read") {
        let p = json!({"lastname": "見本", "firstname": "一郎", "email": f.customer});
        return Json(json!({"results": [{"id": "901", "properties": p}]})).into_response();
    }
    let mut deal = json!({"id": DEAL, "associations": {
        "contacts": {"results": [{"id": "901", "type": "deal_to_contact"}]},
        "companies": {"results": [{"id": "801", "type": "deal_to_company"}]},
    }, "properties": {
        "dealname": "【練習】架空運輸", "dealstage": "1095387442", "company_name": "架空運輸",
        "hubspot_owner_id": f.owner, "scheduled_business_meeting_date": null, "bpo_23": null,
        "jikan": null, "hs_v2_date_entered_1095457875": null, "hs_v2_date_entered_52035886": null,
        "hs_v2_date_entered_4766327533": null, "consultant": null, "contract_start_date": null,
        "contract_type": null,
    }});
    for (k, v) in &f.extra {
        deal["properties"][*k] = json!(v);
    }
    Json(deal).into_response()
}

#[derive(Default)]
pub(super) struct Zoom {
    pub(super) asked: Mutex<Vec<MeetingRequest>>,
    pub(super) answer: Mutex<Option<MeetingError>>,
}

impl MeetingCreator for Zoom {
    fn create_or_find<'a>(
        &'a self,
        req: &'a MeetingRequest,
    ) -> MeetingFuture<'a, Result<CreatedMeeting, MeetingError>> {
        Box::pin(async move {
            let mut asked = self.asked.lock().unwrap();
            asked.push(req.clone());
            match self.answer.lock().unwrap().clone() {
                Some(e) => Err(e),
                None => Ok(CreatedMeeting {
                    id: "1".into(),
                    join_url: format!("https://zoom.example/j/{}", asked.len()),
                }),
            }
        })
    }
}

pub(super) struct Kit {
    pub(super) gate: Gate,
    pub(super) audit: AuditDb,
    pub(super) conn: SharedConn,
    pub(super) hs: Shared<Fake>,
    pub(super) zoom: Arc<Zoom>,
    /// 届いた予定とメール
    pub(super) sent: Shared<Vec<Act>>,
    pub(super) answer: Shared<Option<Out>>,
    /// メールの口が、返事をしないまま止まる
    pub(super) hang: Arc<std::sync::atomic::AtomicBool>,
}

pub(super) fn env(on: &str) -> PracticeEnv {
    PracticeEnv::from_values(
        Some(on),
        Some(CUSTOMER),
        Some(BOSS),
        Some("501"),
        Some(BOSS),
    )
}

pub(super) async fn kit_with(env: PracticeEnv, owner: &str) -> Kit {
    let (audit, conn) = start_sqlite_audit().await;
    let fake: Shared<Fake> = Arc::default();
    fake.lock().unwrap().owner = owner.into();
    fake.lock().unwrap().customer = CUSTOMER;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(hs).with_state(fake.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let ms = Duration::from_millis(1);
    let options = ClientOptions {
        timeout: Duration::from_secs(5),
        max_retries: 0,
        retry_base_delay: ms,
        search_min_interval: ms,
        rate_limited_min_wait: ms,
    };
    let client = HubSpotClient::new("fake-key".into(), &base, options).unwrap();
    let client = Arc::new(client);
    let zoom: Arc<Zoom> = Arc::default();
    assert!(store::add(&audit, DEAL, BOSS).await.unwrap());
    let tools = Arc::new(Tools {
        audit: Some(audit.clone()),
        hubspot: Some(client.clone()),
        zoom: Some(zoom.clone()),
        calendar: None,
    });
    // 予定とメールだけは、本物の口の代わりに、届いた中身を残す
    let sent: Shared<Vec<Act>> = Arc::default();
    let answer: Shared<Option<Out>> = Arc::default();
    let hang: Arc<std::sync::atomic::AtomicBool> = Arc::default();
    let (to, a, h) = (sent.clone(), answer.clone(), hang.clone());
    let hands = Arc::new(
        move |p: Pass| -> std::pin::Pin<Box<dyn std::future::Future<Output = Out> + Send>> {
            let (tools, to, a, h) = (tools.clone(), to.clone(), a.clone(), h.clone());
            Box::pin(async move {
                if !matches!(p.act(), Act::Event { .. } | Act::Mail { .. }) {
                    return perform(p, &tools).await;
                }
                to.lock().unwrap().push(p.act().clone());
                let mail = matches!(p.act(), Act::Mail { .. });
                if mail && h.load(std::sync::atomic::Ordering::SeqCst) {
                    std::future::pending::<()>().await;
                }
                a.lock().unwrap().clone().unwrap_or(Out::Done {
                    text: "できました".into(),
                    made: "x-1".into(),
                })
            })
        },
    );
    let us = Us {
        company: "架空社".into(),
        division: "架空部".into(),
    };
    Kit {
        gate: Gate::for_test(env, Some(audit.clone()), Some(client), hands).with_us(us),
        sent,
        answer,
        hang,
        audit,
        conn,
        hs: fake,
        zoom,
    }
}

pub(super) async fn kit(owner: &str) -> Kit {
    kit_with(env("1"), owner).await
}

impl Kit {
    pub(super) async fn frame(&self, op: &str, stage: Option<&str>, values: &[(&str, &str)]) {
        let values: BTreeMap<String, Option<String>> = (values.iter())
            .map(|(k, v)| (k.to_string(), Some(v.to_string())))
            .collect();
        let stage = stage.map(|id| StageTo {
            pipeline_id: "1".into(),
            stage_id: id.into(),
            label: "架空のステージ".into(),
        });
        let act = Act::Frame {
            applicant: None,
            stage,
            values,
        };
        let r = self.gate.run(DEAL, op, act, BOSS).await.unwrap();
        assert_eq!(r.action.state, S::Done);
    }

    pub(super) async fn apo(&self, stage: &str) {
        let v = [
            ("scheduled_business_meeting_date", "2099-01-06"),
            ("jikan", "14:00"),
        ];
        self.frame("op-1", Some(stage), &v).await;
    }

    pub(super) async fn go(&self, pick: Option<&str>) -> Plan {
        advance(&self.gate, DEAL, pick, BOSS).await.unwrap();
        view(&self.gate, DEAL).await.unwrap()
    }

    /// 枠の値が変わってから時間がたったことにする
    pub(super) fn wait(&self) {
        let sql = "UPDATE flow_practice_log SET started_at = '2026-01-01T00:00:00Z' WHERE drafter = 'practice_frame'";
        self.conn.lock().unwrap().execute(sql, []).unwrap();
    }

    /// 届いた (予定, メール) の数
    pub(super) fn sent(&self) -> (usize, usize) {
        let s = self.sent.lock().unwrap();
        let events = s.iter().filter(|a| matches!(a, Act::Event { .. })).count();
        (events, s.len() - events)
    }

    pub(super) fn did(&self) -> (usize, usize) {
        let patches = self.hs.lock().unwrap().patches.len();
        (patches, self.zoom.asked.lock().unwrap().len())
    }
}

/// 担当替えと会議の段 (後ろの予定と案内を除く)
fn states(p: &Plan) -> Vec<Option<S>> {
    p.steps[..p.steps.len() - 2]
        .iter()
        .map(|s| s.state)
        .collect()
}

/// 予定と案内の段
fn rest(p: &Plan) -> Vec<Option<S>> {
    p.steps[p.steps.len() - 2..]
        .iter()
        .map(|s| s.state)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn fsを選ぶと_担当替えと会議が続けて1回ずつ動く() {
    let k = kit("602").await;
    k.apo(BPO).await;
    // 選ぶまでは動かない
    let p = k.go(None).await;
    assert!(p.needs_pick && !p.can_run() && p.message.contains("選んでください"));
    assert_eq!(k.did(), (0, 0));
    let c = candidates(&k.gate, &p).await;
    let c: Vec<_> = (c.iter())
        .map(|c| (c.id.as_str(), c.allowed, c.meetings))
        .collect();
    assert_eq!(c, [("501", true, Some(0)), ("601", false, Some(0))]);

    let p = k.go(Some("501")).await;
    assert_eq!(states(&p), [Some(S::Done), Some(S::Done)], "{p:?}");
    assert_eq!(p.steps[1].url, "https://zoom.example/j/1");
    assert_eq!(p.fs, "架空 太郎");
    assert_eq!(
        k.hs.lock().unwrap().patches,
        [json!({"properties": {"hubspot_owner_id": "501"}})]
    );
    let asked = k.zoom.asked.lock().unwrap()[0].clone();
    assert_eq!(
        (asked.host_email.as_str(), asked.topic.as_str()),
        (BOSS, "お打ち合わせ（架空運輸 様）")
    );
    assert_eq!(asked.start.to_rfc3339(), "2099-01-06T14:00:00+09:00");
    // FS のカレンダーの予定と、顧客への案内が 1 つずつ。顧客は予定に招かない
    assert_eq!(rest(&p), [Some(S::Done), Some(S::Done)]);
    assert_eq!(p.message, "案内まで送りました");
    {
        let sent = k.sent.lock().unwrap();
        let Act::Event {
            host, guests, body, ..
        } = &sent[0]
        else {
            panic!("{sent:?}")
        };
        assert!(host == BOSS && guests.is_empty() && body.contains("https://zoom.example/j/1"));
        let Act::Mail {
            from,
            to,
            cc,
            bcc,
            body,
            ..
        } = &sent[1]
        else {
            panic!("{sent:?}")
        };
        assert_eq!(
            (from.as_str(), to.as_slice()),
            (BOSS, &[CUSTOMER.to_string()][..])
        );
        assert!(cc.is_empty() && bcc.is_empty());
        for w in [
            "株式会社架空運輸",
            "見本 一郎様",
            "架空 太郎",
            "14:00〜15:00",
            "URL：https://zoom.example/j/1",
        ] {
            assert!(body.contains(w), "{w} が無い: {body}");
        }
        assert!(!body.contains("【練習】"));
    }
    // もう一度押しても、自動で回っても、増えない
    k.go(Some("501")).await;
    k.go(None).await;
    resume_all(&k.gate).await;
    assert_eq!((k.did(), k.sent()), ((1, 1), (1, 1)));
}

#[tokio::test(flavor = "multi_thread")]
async fn 予定や案内で止まっても_前の段はやり直さない() {
    let k = kit("501").await;
    k.apo(OWN).await;
    *k.answer.lock().unwrap() = Some(Out::Failed("許可がありません".into()));
    let p = k.go(None).await;
    assert_eq!(rest(&p), [Some(S::Failed), None]);
    *k.answer.lock().unwrap() = None;
    // 送ってよいアドレスの担当者が決まらなければ、案内は送らない
    k.hs.lock().unwrap().customer = "stranger@example.com";
    let p = k.go(None).await;
    assert_eq!(rest(&p), [Some(S::Done), None]);
    assert!(!p.can_run() && p.message.contains("1 人に決まらない"));
    k.hs.lock().unwrap().customer = CUSTOMER;
    *k.answer.lock().unwrap() = Some(Out::Unknown("返事なし".into()));
    let p = k.go(None).await;
    assert_eq!(rest(&p), [Some(S::Done), Some(S::Unknown)]);
    // 分からないものは、送り直さない
    *k.answer.lock().unwrap() = None;
    k.go(None).await;
    resume_all(&k.gate).await;
    assert_eq!((k.did(), k.sent()), ((0, 1), (2, 1)));
}

/// 偽のカレンダー。入れた番号と、入れ直しを数える
#[derive(Default)]
struct Cal {
    ids: Mutex<Vec<String>>,
    patched: Mutex<usize>,
    lost: bool,
}

impl CalendarApi for Cal {
    async fn list_ours(&self, _: chrono::DateTime<chrono::Utc>) -> Result<Vec<Value>, CalError> {
        unreachable!()
    }
    async fn get(&self, _: &str) -> Result<Option<Value>, CalError> {
        unreachable!()
    }
    async fn insert(&self, body: &Value) -> Result<Inserted, CalError> {
        let id = body["id"].as_str().unwrap().to_string();
        let mut ids = self.ids.lock().unwrap();
        if ids.contains(&id) {
            return Ok(Inserted::Exists);
        }
        ids.push(id);
        if self.lost {
            return Err(CalError::Network);
        }
        Ok(Inserted::Created)
    }
    async fn patch(&self, _: &str, _: &Value) -> Result<(), CalError> {
        *self.patched.lock().unwrap() += 1;
        Ok(())
    }
    async fn delete(&self, _: &str) -> Result<(), CalError> {
        unreachable!()
    }
}

#[tokio::test]
async fn 予定は_返事が無くても_入れ直して2つにならない() {
    let body = json!({"id": "hrhr1"});
    let cal = Cal {
        lost: true,
        ..Default::default()
    };
    assert!(matches!(put_event(&cal, &body).await, Out::Failed(_)));
    assert!(matches!(put_event(&cal, &body).await, Out::Done { .. }));
    assert_eq!(cal.ids.lock().unwrap().len(), 1);
    assert_eq!(*cal.patched.lock().unwrap(), 1);
}

/// 練習の日付を先へ進めてからアポに入れても、選んだ FS を覚えている
#[tokio::test(flavor = "multi_thread")]
async fn 練習の日付が先でも_選ぶと続く() {
    let k = kit("602").await;
    let day = chrono::NaiveDate::from_ymd_opt(2028, 1, 5);
    store::set_clock(&k.audit, day, BOSS).await.unwrap();
    k.apo(BPO).await;
    let p = k.go(Some("501")).await;
    assert!(!p.needs_pick, "{p:?}");
    assert_eq!(states(&p), [Some(S::Done), Some(S::Done)]);
}

/// 練習の日付を進めてからアポに入っても、選んだ FS で会議まで進む。日付を戻しても選び直しにならず、
/// 次のアポには引き継がない
#[tokio::test(flavor = "multi_thread")]
async fn 日付を10日進めてからアポに入っても_fsを選ぶと会議まで進む() {
    let k = kit("602").await;
    let today = store::now_at(None).date_naive();
    let clock = |n| Some(today + chrono::Duration::days(n));
    store::set_clock(&k.audit, clock(10), BOSS).await.unwrap();
    k.apo(BPO).await;
    assert!(k.go(None).await.needs_pick);
    let p = k.go(Some("501")).await;
    assert_eq!(states(&p), [Some(S::Done), Some(S::Done)], "{p:?}");
    assert_eq!(k.did(), (1, 1));
    store::set_clock(&k.audit, None, BOSS).await.unwrap();
    assert!(!k.go(None).await.needs_pick);
    assert_eq!(k.did(), (1, 1));
    store::set_clock(&k.audit, clock(20), BOSS).await.unwrap();
    k.frame("op-2", Some(BPO), &[]).await;
    assert!(view(&k.gate, DEAL).await.unwrap().needs_pick);
}

#[tokio::test(flavor = "multi_thread")]
async fn 同時に押しても1回ずつ() {
    let k = kit("602").await;
    k.apo(BPO).await;
    let run = || advance(&k.gate, DEAL, Some("501"), BOSS);
    let _ = tokio::join!(run(), run(), run());
    k.go(None).await;
    assert_eq!(k.did(), (1, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn 自分で取ったアポと_担当がもうfsのアポは_選ばず会議から() {
    let k = kit("501").await;
    k.apo(OWN).await;
    let p = k.go(None).await;
    assert!(!p.bpo && !p.needs_pick);
    assert_eq!(states(&p), [Some(S::Done)]);
    assert_eq!(k.did(), (0, 1));
    // BPO のアポでも、担当が FS のチームの人なら選ばない。許していない人の Zoom では作らない
    let k = kit("601").await;
    k.apo(BPO).await;
    let r = advance(&k.gate, DEAL, None, BOSS).await;
    assert!(matches!(r, Err(Stopped(m)) if m.contains("許していない持ち主")));
    assert!(!view(&k.gate, DEAL).await.unwrap().needs_pick);
    assert_eq!(k.did(), (0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn 途中で止まったら_止まった段から続く() {
    let k = kit("602").await;
    k.apo(BPO).await;
    *k.zoom.answer.lock().unwrap() = Some(MeetingError::Rejected("断られました".into()));
    let p = k.go(Some("501")).await;
    assert_eq!(states(&p), [Some(S::Done), Some(S::Failed)]);
    assert!(p.can_run());
    // 自動ではやり直さない
    k.wait();
    resume_all(&k.gate).await;
    assert_eq!(k.did(), (1, 1));
    *k.zoom.answer.lock().unwrap() = None;
    let p = k.go(None).await;
    assert_eq!(states(&p), [Some(S::Done), Some(S::Done)]);
    assert_eq!(k.did(), (1, 2), "担当替えはやり直さない");
}

#[tokio::test(flavor = "multi_thread")]
async fn 分からないときは止まり_結果を入れると続く() {
    let k = kit("602").await;
    k.apo(BPO).await;
    *k.zoom.answer.lock().unwrap() = Some(MeetingError::Unknown("時間切れ".into()));
    let p = k.go(Some("501")).await;
    assert!(!p.can_run() && p.message.contains("分からない"));
    k.go(None).await;
    k.go(Some("501")).await;
    assert_eq!(k.did(), (1, 1));
    let row = store::log(&k.audit, chrono::Utc::now()).await.unwrap();
    let row = row.iter().find(|r| r.can_settle).unwrap();
    let id = super::gate::action_id(DEAL, &row.drafter, &row.draft_id);
    let who = Who {
        email: BOSS.into(),
        account_id: String::new(),
        session_id: String::new(),
    };
    let settle = |done| actions::settle(&k.audit, &id, done, "見た", &who, chrono::Utc::now());
    assert!(settle(false).await.unwrap().is_some());
    *k.zoom.answer.lock().unwrap() = None;
    let p = k.go(None).await;
    assert_eq!(states(&p), [Some(S::Done), Some(S::Done)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn 日時が変わると新しい会議を作り_前の会議は残して知らせる() {
    let k = kit("501").await;
    k.apo(OWN).await;
    k.go(None).await;
    k.frame("op-2", None, &[("jikan", "16:00")]).await;
    // 変わった直後は、自動では動かさない
    resume_all(&k.gate).await;
    assert_eq!(k.did(), (0, 1));
    k.wait();
    resume_all(&k.gate).await;
    assert_eq!(k.did(), (0, 2));
    let p = view(&k.gate, DEAL).await.unwrap();
    assert_eq!(p.steps[0].url, "https://zoom.example/j/2");
    // 新しい日時の予定と案内も出る
    assert_eq!(k.sent(), (2, 2));
    assert_eq!(p.notes.len(), 1);
    assert!(
        p.notes[0].contains("カレンダーの予定")
            && p.notes[0].contains("14:00")
            && p.notes[0].contains("https://zoom.example/j/1")
    );
    let log = store::log(&k.audit, chrono::Utc::now()).await.unwrap();
    assert_eq!(log[0].by, BY_AUTO);
}

#[tokio::test(flavor = "multi_thread")]
async fn 担当替えの結果は_読み直して決める() {
    // 書けたのに返事が失敗だった: 読み直して「できた」
    let k = kit("602").await;
    k.apo(BPO).await;
    k.hs.lock().unwrap().patch = "lost";
    let p = k.go(Some("501")).await;
    assert_eq!(states(&p), [Some(S::Done), Some(S::Done)]);
    // 断られた: 会議へ進まない
    let k = kit("602").await;
    k.apo(BPO).await;
    k.hs.lock().unwrap().patch = "refused";
    let p = k.go(Some("501")).await;
    assert_eq!(states(&p), [Some(S::Failed), None]);
    assert!(p.needs_pick);
    assert_eq!(k.did(), (1, 0));
    // もうその担当なら、書かずに続ける
    let k = kit("501").await;
    k.apo(BPO).await;
    let p = k.go(Some("501")).await;
    assert_eq!(states(&p), [Some(S::Done), Some(S::Done)]);
    assert_eq!(k.did(), (0, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn そろっていなければ動かない() {
    // 許していない担当
    let k = kit("602").await;
    k.apo(BPO).await;
    let r = advance(&k.gate, DEAL, Some("601"), BOSS).await;
    assert!(matches!(r, Err(Stopped(m)) if m.contains("許していない担当")));
    // 止めている
    store::set_stopped(&k.audit, true, BOSS).await.unwrap();
    assert!(advance(&k.gate, DEAL, Some("501"), BOSS).await.is_err());
    resume_all(&k.gate).await;
    store::set_stopped(&k.audit, false, BOSS).await.unwrap();
    // 過ぎた日・時刻なし
    for (k1, v) in [
        ("jikan", "未定"),
        ("scheduled_business_meeting_date", "2026-01-05"),
    ] {
        k.frame(k1, None, &[("jikan", "14:00"), (k1, v)]).await;
        assert!(!k.go(Some("501")).await.can_run());
    }
    // アポ日確定でない
    k.frame("op-9", Some("1095387442"), &[]).await;
    assert!(k.go(Some("501")).await.steps.is_empty());
    assert_eq!(k.did(), (0, 0));
    // スイッチが切なら、HubSpot も読まない
    let k = kit_with(env("0"), "602").await;
    assert!(advance(&k.gate, DEAL, Some("501"), BOSS).await.is_err());
    assert_eq!(k.hs.lock().unwrap().reads, 0);
}
