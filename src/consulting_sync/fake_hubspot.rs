//! テスト用の偽 HubSpot (127.0.0.1)。関連の一括読み取り (`/crm/v4/associations/{from}/{to}/batch/read`) と、
//! 一括読み取り (`/crm/v3/objects/{object}/batch/read`) だけを返す。頼まれた道を全部覚える。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::{
    body::{to_bytes, Body},
    extract::State,
    http::{Request, StatusCode},
    response::Response,
    Router,
};
use serde_json::{json, Value};

use crate::hubspot::{ClientOptions, HubSpotClient};

#[derive(Default)]
pub struct FakeHubSpot {
    /// (from, to) → from の ID → to の ID の一覧
    pub assoc: HashMap<(String, String), HashMap<String, Vec<String>>>,
    /// object → ID → properties
    pub objects: HashMap<String, HashMap<String, Value>>,
    /// 頼まれた道 (POST の path)
    pub paths: Mutex<Vec<String>>,
}

impl FakeHubSpot {
    pub fn link(&mut self, from: &str, to: &str, id: &str, tos: &[&str]) {
        self.assoc
            .entry((from.into(), to.into()))
            .or_default()
            .insert(id.into(), tos.iter().map(|s| s.to_string()).collect());
    }

    pub fn object(&mut self, object: &str, id: &str, props: Value) {
        self.objects
            .entry(object.into())
            .or_default()
            .insert(id.into(), props);
    }

    pub fn paths(&self) -> Vec<String> {
        self.paths.lock().unwrap().clone()
    }

    fn answer(&self, path: &str, body: &Value) -> Value {
        let ids: Vec<String> = body
            .get("inputs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|i| i.get("id").and_then(Value::as_str).map(str::to_string))
            .collect();
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        match parts.as_slice() {
            ["crm", "v4", "associations", from, to, "batch", "read"] => {
                let map = self.assoc.get(&(from.to_string(), to.to_string()));
                let mut results = Vec::new();
                let mut none = Vec::new();
                for id in &ids {
                    match map.and_then(|m| m.get(id)).filter(|t| !t.is_empty()) {
                        Some(tos) => results.push(json!({
                            "from": {"id": id},
                            "to": tos.iter().map(|t| json!({"toObjectId": t})).collect::<Vec<_>>(),
                        })),
                        None => none.push(id.clone()),
                    }
                }
                let mut out = json!({ "results": results });
                if !none.is_empty() {
                    out["errors"] = json!([{
                        "subCategory": "crm.associations.NO_ASSOCIATIONS_FOUND",
                        "context": {"fromObjectId": none},
                    }]);
                }
                out
            }
            ["crm", "v3", "objects", object, "batch", "read"] => {
                let map = self.objects.get(*object);
                let results: Vec<Value> = ids
                    .iter()
                    .filter_map(|id| {
                        map.and_then(|m| m.get(id))
                            .map(|p| json!({"id": id, "properties": p}))
                    })
                    .collect();
                json!({ "results": results })
            }
            _ => json!({ "message": "偽の HubSpot に無い道" }),
        }
    }
}

async fn handle(State(fake): State<Arc<FakeHubSpot>>, req: Request<Body>) -> Response {
    let (parts, body) = req.into_parts();
    let bytes = to_bytes(body, 1 << 20).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let path = parts.uri.path().to_string();
    fake.paths.lock().unwrap().push(path.clone());
    let out = fake.answer(&path, &body);
    let status = if out.get("message").is_some() {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::OK
    };
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Body::from(out.to_string()))
        .unwrap()
}

/// 偽の HubSpot を立てて、そこへ向けたクライアントを返す
pub async fn start(fake: FakeHubSpot) -> (Arc<FakeHubSpot>, HubSpotClient) {
    let fake = Arc::new(fake);
    let app = Router::new().fallback(handle).with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let opts = ClientOptions {
        timeout: Duration::from_secs(5),
        max_retries: 0,
        retry_base_delay: Duration::from_millis(1),
        search_min_interval: Duration::ZERO,
        rate_limited_min_wait: Duration::from_millis(1),
    };
    let client = HubSpotClient::new("tok".into(), &format!("http://{addr}"), opts).unwrap();
    (fake, client)
}
