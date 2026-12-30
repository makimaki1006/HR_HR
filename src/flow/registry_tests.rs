//! 部品の登録が全部そろったときの試験 (1 つずつの試験では分からない、重なりと合計)。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::extract::State;
use axum::http::{Method, Request};
use axum::{Json, Router};
use serde_json::{json, Value};

use super::drafts::{self, switch::FlowSwitchMode, DraftCtx, Drafter};
use super::rules::FlowConfig;
use super::{external, FlowObjectType};
use crate::hubspot::{ClientOptions, HubSpotClient};

/// 受けた要求 (書き込みの方法・本文)
type Seen = Arc<Mutex<Vec<(Method, String)>>>;

/// 何を聞かれても、空の項目の記録を返す偽の HubSpot
async fn any_hubspot(State(seen): State<Seen>, req: Request<Body>) -> Json<Value> {
    let (method, path) = (req.method().clone(), req.uri().path().to_string());
    let body = to_bytes(req.into_body(), 1 << 20).await.unwrap();
    seen.lock().unwrap().push((method, path.clone()));
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    if path.ends_with("/batch/read") {
        let results: Vec<Value> = body["inputs"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|i| json!({"id": i["id"], "properties": {}}))
            .collect();
        return Json(json!({ "results": results }));
    }
    if path.contains("/associations/") || path.ends_with("/search") || path.contains("/pipelines") {
        return Json(json!({"total": 0, "results": []}));
    }
    let id = path.rsplit('/').next().unwrap_or("1").to_string();
    Json(json!({"id": id, "properties": {}, "results": []}))
}

#[test]
fn 部品と設定の名前が重ならない() {
    let mut ids = BTreeSet::new();
    let mut settings: BTreeMap<&str, (&str, &drafts::settings::SettingSpec)> = BTreeMap::new();
    for d in drafts::all() {
        assert!(ids.insert(d.id()), "部品の名前が重なっている: {}", d.id());
        assert!(!d.junctions().is_empty(), "{} が出す所が無い", d.id());
        for s in d.settings() {
            // 同じ設定を 2 つの部品が共有するのはよい。別の設定が同じ名前なのは誤り
            if let Some((other, spec)) = settings.insert(s.key, (d.id(), s)) {
                assert!(
                    std::ptr::eq(spec, s),
                    "設定 {} を {other} と {} が別々に決めている",
                    s.key,
                    d.id()
                );
            }
            (s.check)(&(s.default)()).unwrap_or_else(|e| panic!("{} の既定の形: {e}", s.key));
        }
    }
}

#[test]
fn 決まりの表と議事の約束の番号が重ならない() {
    let rules = FlowConfig::default_rules();
    let ids: BTreeSet<&str> = rules.rules.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids.len(), rules.rules.len());
    assert!(!ids.contains(external::JUNCTION));
}

/// 議事の約束の番号には、約束の下書きと、同じ議事から作るまとめのメール (顧客あて) だけ。ほかの行には約束の下書きを出さない。
/// 同じ番号を 2 つの意味で使うと、別の「やること」の下書きが付く (`J20b` で起きた)
#[test]
fn 議事の約束の番号をほかの意味で使わない() {
    let on_promise: Vec<&str> = drafts::for_junction(external::JUNCTION)
        .map(|d| d.id())
        .collect();
    let promise = &drafts::mtg_promise::DRAFTER;
    assert_eq!(
        on_promise,
        [drafts::mtg_summary::DRAFTER.id(), promise.id()]
    );
    assert_eq!(promise.junctions(), [external::JUNCTION]);
    // 掲載前の確認の番号 (D97)。決まりの表に入る前でも、約束には使わない
    assert_ne!(external::JUNCTION, "J20b");
}

/// 部品が出す所 (決まりID) が、全部、決まりの表か議事の約束 (`external`) にある。
/// 決まりの表にまだ行の無い番号は、ここに理由と一緒に書く (黙って画面に出ない部品を作らない)
#[test]
fn 部品が使う番号は全部_決まりの表か議事の約束にある() {
    // 決まりの行をまだ足していない番号 (2 本目の PR で決まりの表に足す)
    // J13・J16e は受注の後半 (#802) の部品。行は flow-gap-cs が足す
    const PENDING: &[&str] = &[
        "J06c", "J08b", "J10c", "J13", "J14b", "J16e", "J22b", "J22c", "J22d",
    ];
    // 試験用の見本の部品
    const SAMPLE: &str = "TEST1";
    let rules = FlowConfig::default_rules();
    let mut known: BTreeSet<&str> = rules.rules.iter().map(|r| r.id.as_str()).collect();
    known.insert(external::JUNCTION);
    let mut missing = Vec::new();
    for d in drafts::all() {
        for j in d.junctions() {
            if !known.contains(j) && !PENDING.contains(j) && *j != SAMPLE {
                missing.push(format!("{} → {j}", d.id()));
            }
        }
    }
    assert!(missing.is_empty(), "決まりの表に無い番号: {missing:?}");
    // 決まりの表に入った番号は、待ちの一覧から外す
    for j in PENDING {
        assert!(
            !known.contains(j),
            "{j} は決まりの表にあるので PENDING から外す"
        );
    }
}

/// 決まりの表と議事の約束の番号は、全部、画面の工程の分け方 (`flowModel.ts` の `JUNCTION_STAGE`) にある
/// (無いと画面の「そのほか」に出る)
#[test]
fn 決まりの表の番号は全部_画面の工程の分け方にある() {
    const MODEL: &str = include_str!("../../frontend/src/screens/flow/flowModel.ts");
    let start = MODEL
        .find("const JUNCTION_STAGE")
        .expect("flowModel.ts に JUNCTION_STAGE がある");
    let body = &MODEL[start..];
    let body = &body[..body.find("};").expect("JUNCTION_STAGE の終わり")];
    let missing: Vec<String> = FlowConfig::default_rules()
        .rules
        .iter()
        .map(|r| r.id.clone())
        .chain(std::iter::once(external::JUNCTION.to_string()))
        .filter(|id| !body.contains(&format!("\n  {id}: \"")))
        .collect();
    assert!(
        missing.is_empty(),
        "画面の工程の分け方に無い番号: {missing:?}"
    );
}

/// 全部の部品の下書きを作っても、HubSpot に書かない。書く・送る案のスイッチは既定で off
#[tokio::test]
async fn 全部の部品を作っても書き込みと送信は0回() {
    for (name, _) in std::env::vars().filter(|(k, _)| {
        k.starts_with("FLOW_") && !k.starts_with("FLOW_TEST_") // 見本の部品のスイッチは別の試験が使う
    }) {
        assert!(name.is_empty(), "試験の環境に {name} がある");
    }
    let seen: Seen = Arc::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(any_hubspot).with_state(seen.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = HubSpotClient::new(
        "fake-key".into(),
        &base,
        ClientOptions {
            timeout: Duration::from_secs(5),
            max_retries: 0,
            retry_base_delay: Duration::from_millis(1),
            search_min_interval: Duration::from_millis(1),
            rate_limited_min_wait: Duration::from_millis(1),
        },
    )
    .unwrap();
    let ctx = DraftCtx::for_test(Some(Arc::new(client)), None);
    for d in drafts::all().iter().filter(|d| d.id() != "sample") {
        for junction in d.junctions() {
            let mut task = super::drafts_tests::task("900");
            task.junction = (*junction).to_string();
            if *junction == "J21" {
                task.object_type = FlowObjectType::Applicant;
            }
            // 材料が無いので、できない・理由だけでもよい。見るのは書き込みとスイッチ
            let made = d.build(&task, &ctx).await.unwrap_or_default();
            for x in made {
                let acts = !x.would_write.is_empty() || !x.would_send.is_empty();
                let mode = x.switch.as_ref().map(|s| s.mode);
                assert!(
                    !acts || mode == Some(FlowSwitchMode::Off),
                    "{} の {} は既定で動く: {mode:?}",
                    d.id(),
                    x.id
                );
            }
        }
    }
    let seen = seen.lock().unwrap();
    assert!(!seen.is_empty(), "どの部品も読んでいない");
    for (method, path) in seen.iter() {
        assert!(
            *method == Method::GET || path.ends_with("/search") || path.ends_with("/batch/read"),
            "書き込み: {method} {path}"
        );
    }
}
