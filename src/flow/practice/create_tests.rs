//! 取引を新しく作る口の試験。偽の HubSpot に、作られた中身をそのまま残して見る。値はすべて架空。

use super::*;
use crate::flow::practice::create::NewKind;

const WON: &str = "8001";
const COMPANY: &str = "9101";
const CONTACT: &str = "9201";

/// 偽の HubSpot。`made` に作られた取引の本文が残る
#[derive(Default)]
struct Box2 {
    /// (種類, 番号) → 項目
    records: HashMap<(String, String), Value>,
    links: Value,
    made: Vec<Value>,
    /// 作る要求への答え (200 のほか)
    status: Option<u16>,
}

async fn any(State(b): State<Shared<Box2>>, req: Request<Body>) -> Response {
    let (method, path) = (req.method().clone(), req.uri().path().to_string());
    let body = to_bytes(req.into_body(), 1 << 20).await.unwrap();
    // 同時に押したときに、重なる時間を作る
    if method == "POST" {
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let mut b = b.lock().unwrap();
    if method == "POST" {
        assert_eq!(path, "/crm/v3/objects/deals");
        let v: Value = serde_json::from_slice(&body).unwrap();
        let id = format!("{}", 8100 + b.made.len());
        b.records
            .insert(("deals".into(), id.clone()), v["properties"].clone());
        b.made.push(v);
        return match b.status {
            Some(s) => StatusCode::from_u16(s).unwrap().into_response(),
            None => (
                StatusCode::CREATED,
                Json(json!({"id": id, "properties": {}})),
            )
                .into_response(),
        };
    }
    assert_eq!(method, "GET", "{path}");
    if path == "/crm/v3/properties/deals" {
        let p = |name: &str, calc: bool, ro: bool| json!({"name": name, "calculated": calc, "modificationMetadata": {"readOnlyValue": ro}});
        return Json(json!({"results": [
            p("hubspot_owner_id", false, false), p("consultant", false, false), p("company_name", false, false),
            p("contract_plan", false, false), p("sales_amount", true, true), p("contract_period", false, true),
            p("unit_price", false, false),
        ]}))
        .into_response();
    }
    if path.contains("/owners") {
        return Json(json!({"results": [{"id": "501", "lastName": "架空 太郎", "email": BOSS}]}))
            .into_response();
    }
    let mut at = path.rsplit('/');
    let (id, object) = (at.next().unwrap(), at.next().unwrap());
    match b.records.get(&(object.to_string(), id.to_string())) {
        Some(p) => {
            Json(json!({"id": id, "properties": p, "associations": b.links})).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// 成約にいる (枠の中だけで進めた) 練習の取引が 1 件
async fn setup() -> (Kit, Shared<Box2>) {
    let mut k = kit().await;
    let b: Shared<Box2> = Arc::default();
    {
        let mut b = b.lock().unwrap();
        let mut put = |o: &str, id: &str, v: Value| b.records.insert((o.into(), id.into()), v);
        put(
            "deals",
            WON,
            json!({
                "dealname": "【練習】架空運輸", "pipeline": "21724969", "dealstage": "52035886",
                "company_name": "【練習】架空運輸", "hubspot_owner_id": "501", "consultant": "501",
                "contract_plan": "架空プラン", "sales_amount": "100", "contract_period": "6", "unit_price": "100",
                "contract_start_date": "2027-01-12T00:00:00Z", "contract_expiration_date": "2027-07-11",
                // 読んでも写さないもの
                "conclusion_date_of_cloud_sign": "2027-01-10",
            }),
        );
        put("companies", COMPANY, json!({"name": "【練習】架空運輸"}));
        put("contacts", CONTACT, json!({"email": CUSTOMER}));
        b.links = json!({
            "companies": {"results": [{"id": COMPANY, "type": "deal_to_company"}]},
            "contacts": {"results": [{"id": CONTACT, "type": "deal_to_contact"}]},
        });
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().fallback(any).with_state(b.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let options = ClientOptions {
        timeout: Duration::from_secs(5),
        max_retries: 2,
        retry_base_delay: Duration::from_millis(1),
        search_min_interval: Duration::from_millis(1),
        rate_limited_min_wait: Duration::from_millis(1),
    };
    k.client = Arc::new(HubSpotClient::new("fake-key".into(), &base, options).unwrap());
    assert!(store::add(&k.audit, WON, BOSS).await.unwrap());
    enter(&k, WON, "21724969", "52017683").await;
    (k, b)
}

/// 枠の中だけで進める
async fn enter(k: &Kit, id: &str, pipeline: &str, stage: &str) {
    let to = StageTo {
        pipeline_id: pipeline.into(),
        stage_id: stage.into(),
        label: "枠の中".into(),
    };
    let none = BTreeMap::new();
    assert!(store::advance(&k.audit, id, None, Some(&to), &none)
        .await
        .unwrap());
}

async fn press(app: &Router, c: &str, id: &str, kind: &str) -> (StatusCode, Value) {
    let body = json!({"deal_id": id, "kind": kind});
    send(app, "POST", "/make", c, true, body).await
}

fn deal<'a>(v: &'a Value, id: &str) -> &'a Value {
    (v["deals"].as_array().unwrap().iter())
        .find(|d| d["id"] == id)
        .unwrap()
}

fn kinds(d: &Value) -> Vec<&str> {
    (d["can_make"].as_array().unwrap().iter())
        .map(|k| k["kind"].as_str().unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn 成約から納品管理と計上_継続済から次の契約を_1件ずつ作る() {
    let (k, b) = setup().await;
    let app = app(&k, penv);
    let c = login(&app, BOSS).await;
    let (_, v) = send(&app, "GET", "", &c, false, Value::Null).await;
    assert_eq!(kinds(deal(&v, WON)), ["delivery", "billing"]);

    // 同時に 2 回押しても 1 件
    let (x, y) = tokio::join!(
        press(&app, &c, WON, "delivery"),
        press(&app, &c, WON, "delivery")
    );
    assert!([x.0, y.0].contains(&StatusCode::OK), "{x:?} {y:?}");
    assert_eq!(b.lock().unwrap().made.len(), 1);
    // もう一度押しても増えない
    let (s, v) = press(&app, &c, WON, "delivery").await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(v["message"].as_str().unwrap().contains("もう"), "{v}");

    let (s, v) = press(&app, &c, WON, "billing").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(kinds(deal(&v, WON)).is_empty());
    // 計上は、枠の中では 1 次チェックから始まる
    assert_eq!(deal(&v, "8101")["frame_stage"], "1次チェック待ち");
    assert_eq!(deal(&v, "8100")["made"], "納品管理の取引");
    {
        let b = b.lock().unwrap();
        assert_eq!(
            b.made[0]["properties"],
            json!({
                "dealname": "【練習】納品_架空運輸", "pipeline": "21596025", "dealstage": "52016153",
                "company_name": "【練習】架空運輸", "hubspot_owner_id": "501", "consultant": "501",
                "contract_plan": "架空プラン", "unit_price": "100", "contract_type": "新規契約",
                "contract_start_date": "2027-01-12", "contract_expiration_date": "2027-07-11",
            })
        );
        assert_eq!(b.made[1]["properties"]["dealname"], "【練習】計上_架空運輸");
        assert_eq!(b.made[1]["properties"]["dealstage"], "53282376");
        let to = |i: usize| -> Vec<(String, u64)> {
            (b.made[i]["associations"].as_array().unwrap().iter())
                .map(|a| {
                    let t = a["types"].as_array().unwrap().last().unwrap();
                    (
                        a["to"]["id"].as_str().unwrap().into(),
                        t["associationTypeId"].as_u64().unwrap(),
                    )
                })
                .collect()
        };
        let base = [(COMPANY, 341), (CONTACT, 3), (WON, 451)].map(|(a, t)| (a.to_string(), t));
        assert_eq!(to(0), base);
        // 計上は、先に作った納品管理の取引とも結び付く
        assert_eq!(to(1)[..3], base);
        assert_eq!(to(1)[3..], [("8100".to_string(), 451)]);
    }

    // 継続済になるまで、次の契約は作れない
    let (s, _) = press(&app, &c, "8100", "next_contract").await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    enter(&k, "8100", "21596025", "66848546").await;
    let (s, v) = press(&app, &c, "8100", "next_contract").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let b = b.lock().unwrap();
    assert_eq!(b.made.len(), 3);
    let p = &b.made[2]["properties"];
    assert_eq!(
        [
            &p["dealname"],
            &p["contract_type"],
            &p["contract_start_date"],
            &p["contract_expiration_date"]
        ],
        [
            "【練習】次の契約_架空運輸",
            "継続契約",
            "2027-07-12",
            "2028-01-11"
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn 練習の物でなければ_作らない() {
    type Edit = fn(&mut Box2);
    fn set(b: &mut Box2, o: &str, id: &str, k: &str, v: Value) {
        b.records.get_mut(&(o.into(), id.into())).unwrap()[k] = v;
    }
    let cases: [(Edit, &str); 9] = [
        (
            |b| set(b, "companies", COMPANY, "name", json!("架空運輸")),
            "会社の名前",
        ),
        (
            |b| set(b, "contacts", CONTACT, "email", json!(STRANGER)),
            "許した送り先",
        ),
        (
            |b| set(b, "deals", WON, "consultant", json!("999")),
            "許していない担当",
        ),
        (
            |b| set(b, "deals", WON, "hubspot_owner_id", json!("999")),
            "許していない担当",
        ),
        (
            |b| set(b, "deals", WON, "company_name", json!("架空運輸")),
            "会社名に",
        ),
        (
            |b| set(b, "deals", WON, "dealname", json!("架空運輸")),
            "取引名に",
        ),
        (
            |b| set(b, "deals", WON, "contract_start_date", Value::Null),
            "契約開始日",
        ),
        (|b| b.links = json!({}), "そろっていません"),
        (
            |b| {
                b.records.remove(&("companies".into(), COMPANY.into()));
            },
            "会社を読めません",
        ),
    ];
    for (edit, why) in cases {
        let (k, b) = setup().await;
        edit(&mut b.lock().unwrap());
        let app = app(&k, penv);
        let c = login(&app, BOSS).await;
        for kind in ["delivery", "billing"] {
            let (s, v) = press(&app, &c, WON, kind).await;
            assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{why}");
            assert!(
                v["message"].as_str().unwrap().contains(why),
                "{v} に「{why}」が無い"
            );
        }
        assert!(b.lock().unwrap().made.is_empty(), "{why}");
        assert_eq!(k.count("flow_actions"), 0, "{why}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn スイッチ_止めるボタン_ステージ_一覧で止まる() {
    let (k, b) = setup().await;
    let on = app(&k, penv);
    let off = app(&k, || {
        PracticeEnv::from_values(None, Some(CUSTOMER), Some(BOSS), Some("501"), Some(BOSS))
    });
    for who in [ADMIN, STRANGER] {
        let c = login(&on, who).await;
        assert_eq!(
            press(&on, &c, WON, "delivery").await.0,
            StatusCode::FORBIDDEN
        );
    }
    let c = login(&off, BOSS).await;
    assert_eq!(
        press(&off, &c, WON, "delivery").await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let c = login(&on, BOSS).await;
    let (s, _) = send(
        &on,
        "POST",
        "/make",
        &c,
        false,
        json!({"deal_id": WON, "kind": "delivery"}),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "CSRF");
    assert_eq!(
        press(&on, &c, WON, "other").await.0,
        StatusCode::BAD_REQUEST
    );
    // 一覧に無い取引・ステージの違う取引
    for (id, kind) in [(OTHER_DEAL, "delivery"), (WON, "next_contract")] {
        assert_eq!(
            press(&on, &c, id, kind).await.0,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    send(&on, "PUT", "/stop", &c, true, json!({"stopped": true})).await;
    assert_eq!(
        press(&on, &c, WON, "delivery").await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    send(&on, "PUT", "/stop", &c, true, json!({"stopped": false})).await;
    // 一覧がいっぱいなら、作る前に止まる
    for i in 0..store::MAX_DEALS - 3 {
        assert!(store::add(&k.audit, &format!("{}", 7100 + i), BOSS)
            .await
            .unwrap());
    }
    let (_, v) = press(&on, &c, WON, "delivery").await;
    assert!(v["message"].as_str().unwrap().contains("いっぱい"), "{v}");
    assert!(b.lock().unwrap().made.is_empty());
    assert_eq!(k.count("flow_actions"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn できたか分からないときは_送り直さず_番号を入れると一覧に入る() {
    let (k, b) = setup().await;
    let app = app(&k, penv);
    let c = login(&app, BOSS).await;
    b.lock().unwrap().status = Some(502);
    let (_, v) = press(&app, &c, WON, "billing").await;
    assert_eq!(v["log"][0]["state"], "unknown", "{v}");
    b.lock().unwrap().status = None;
    press(&app, &c, WON, "billing").await;
    assert_eq!(b.lock().unwrap().made.len(), 1, "やり直さない");

    let settle = |made: &'static str| {
        let body = json!({"deal_id": WON, "drafter": "practice_new_deal", "draft_id": "billing", "done": true, "made": made});
        send(&app, "POST", "/settle", &c, true, body)
    };
    // 番号が無い・読めない・元の取引そのものは断る
    for made in ["", "9999", WON] {
        assert_eq!(
            settle(made).await.0,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{made}"
        );
    }
    let (s, v) = settle("8100").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let d = deal(&v, "8100");
    assert_eq!(
        (&d["made"], &d["frame_stage"]),
        (&json!("計上の取引"), &json!("1次チェック待ち"))
    );
    assert_eq!(kinds(deal(&v, WON)), ["delivery"]);

    // HubSpot が受け付けなかったときは「できなかった」。直してもう一度押せる
    b.lock().unwrap().status = Some(400);
    let (_, v) = press(&app, &c, WON, "delivery").await;
    assert_eq!(v["log"][0]["state"], "failed", "{v}");
    b.lock().unwrap().status = None;
    let (_, v) = press(&app, &c, WON, "delivery").await;
    assert_eq!(v["log"][0]["state"], "done", "{v}");
}

/// 商談の取引で決めた担当と日時は、作った納品管理の取引に入る (結果を人が入れたときも)
#[tokio::test(flavor = "multi_thread")]
async fn 決めてある担当と日時を_作った納品管理の取引に写す() {
    for lost in [false, true] {
        let (k, b) = setup().await;
        // 担当はまだ HubSpot に無い。無くても納品管理の取引は作れ、計上は作れない
        let won = ("deals".to_string(), WON.to_string());
        b.lock().unwrap().records.get_mut(&won).unwrap()["consultant"] = Value::Null;
        let app = app(&k, penv);
        let c = login(&app, BOSS).await;
        let (_, v) = press(&app, &c, WON, "billing").await;
        assert!(
            v["message"].as_str().unwrap().contains("コンサル担当"),
            "{v}"
        );
        let body = json!({"deal_id": WON, "cs_id": "501", "at": "2099-01-06T14:00"});
        let (s, v) = send(&app, "POST", "/first-mtg", &c, true, body).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        b.lock().unwrap().status = lost.then_some(502);
        press(&app, &c, WON, "delivery").await;
        if lost {
            b.lock().unwrap().status = None;
            let body = json!({"deal_id": WON, "drafter": "practice_new_deal", "draft_id": "delivery", "done": true, "made": "8100"});
            let (s, v) = send(&app, "POST", "/settle", &c, true, body).await;
            assert_eq!(s, StatusCode::OK, "{v}");
        }
        assert_eq!(b.lock().unwrap().made.len(), 1);
        assert_eq!(b.lock().unwrap().made[0]["properties"]["consultant"], "501");
        let s = store::load(&k.audit).await.unwrap();
        let d = s.deals.iter().find(|d| d.id == "8100").unwrap();
        assert_eq!(d.values["consultant"].as_deref(), Some("501"));
        let r = crate::flow::records::of_deal(&k.audit, "8100").await;
        let r: Vec<_> = r.unwrap().into_iter().map(|r| r.value).collect();
        assert_eq!(r, ["2099-01-06T14:00", "2099-01-06"]);
    }
}

#[test]
fn 作るステージは_成約_計上済み_1次チェック待ちではない() {
    // 社内へ知らせが出る・シートに行が出るステージ
    for k in NewKind::ALL {
        assert!(!["52017683", "53282378", "53282375"].contains(&k.stage().1));
    }
}
