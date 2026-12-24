//! Zoom の読み取りの控え (Python の `consulting_mtg_mail/history.ZoomCache`)。
//!
//! 前回の状態 (`CS_日次状態` の `zoom_cache.json`) を引き継ぎ、変わりうるものだけを読み直す。
//! 控えには会議の参加の暗証番号・録画の合言葉・ダウンロードの鍵を入れない (`compact`)。

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;
use std::time::Duration;

use chrono::{DateTime, NaiveDate, Utc};
use fancy_regex::Regex;
use serde_json::{json, Map, Value};

use super::text::{parse_ts, py_iso};
use crate::crm::talk_review::zoom::{ZoomClient, ZoomError};

/// 控えの 1 件
#[derive(Debug, Clone)]
pub struct Entry {
    pub status: u16,
    pub body: Value,
    pub at: f64,
}

fn pick(body: &Value, keys: &[&str]) -> Map<String, Value> {
    let mut m = Map::new();
    if let Some(o) = body.as_object() {
        for k in keys {
            if let Some(v) = o.get(*k) {
                m.insert((*k).to_string(), v.clone());
            }
        }
    }
    m
}

/// 控えに入れる項目だけ (Python の `compact_response`)
pub fn compact(body: &Value) -> Value {
    let mut r = pick(
        body,
        &["uuid", "id", "start_time", "end_time", "topic", "code"],
    );
    let Some(o) = body.as_object() else {
        return Value::Object(r);
    };
    let token = o
        .get("next_page_token")
        .filter(|t| t.as_str().is_some_and(|s| !s.is_empty()));
    if let Some(ps) = o.get("participants") {
        let list: Vec<Value> = ps
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| {
                let g = |k: &str| match p.get(k) {
                    Some(Value::String(s)) if !s.is_empty() => Value::String(s.clone()),
                    Some(v)
                        if !v.is_null()
                            && v != &json!(false)
                            && v != &json!("")
                            && v != &json!(0) =>
                    {
                        v.clone()
                    }
                    _ => Value::String(String::new()),
                };
                json!({"name": g("name"), "user_email": g("user_email")})
            })
            .collect();
        r.insert("participants".into(), Value::Array(list));
        if let Some(t) = token {
            r.insert("next_page_token".into(), t.clone());
        }
    }
    if let Some(ms) = o.get("meetings") {
        let list: Vec<Value> = ms
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| {
                Value::Object(pick(
                    m,
                    &[
                        "uuid",
                        "start_time",
                        "id",
                        "topic",
                        "participants_count",
                        "duration",
                    ],
                ))
            })
            .collect();
        r.insert("meetings".into(), Value::Array(list));
        if let Some(t) = token {
            r.insert("next_page_token".into(), t.clone());
        }
    }
    if let Some(fs) = o.get("recording_files") {
        let list: Vec<Value> = fs
            .as_array()
            .into_iter()
            .flatten()
            .map(|f| {
                Value::Object(pick(
                    f,
                    &[
                        "id",
                        "recording_start",
                        "recording_end",
                        "file_type",
                        "status",
                    ],
                ))
            })
            .collect();
        r.insert("recording_files".into(), Value::Array(list));
    }
    Value::Object(r)
}

static NUMBER_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:/past_meetings/(\d+)/instances|/meetings/(\d+)/recordings)$").expect("regex")
});
static REPORT_TO: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[?&]to=(\d{4}-\d{2}-\d{2})").expect("regex"));

pub struct ZoomCache<'a> {
    zoom: &'a ZoomClient,
    pub data: RefCell<BTreeMap<String, Entry>>,
    pub hot: HashSet<String>,
    now: f64,
    /// 2 日前 (日本時間) の日付
    recent: String,
    pub calls: RefCell<BTreeMap<String, u32>>,
    /// 一時的な失敗のやり直しを含む Zoom の呼び出しの回数
    pub requests: RefCell<u32>,
}

impl<'a> ZoomCache<'a> {
    /// `zoom_cache.json` と `zoom_cache_date.json` (古い控えの読んだ日) から作る
    pub fn load(
        zoom: &'a ZoomClient,
        cache_json: Option<&str>,
        legacy_date: Option<&str>,
        now: DateTime<Utc>,
        today_jst: NaiveDate,
    ) -> Result<Self, String> {
        let legacy_at = legacy_date
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .and_then(|v| v.as_str().map(str::to_string))
            .and_then(|s| parse_ts(&s))
            .map(|d| d.timestamp() as f64)
            .unwrap_or(0.0);
        let mut data = BTreeMap::new();
        if let Some(s) = cache_json {
            let v: Value =
                serde_json::from_str(s).map_err(|_| "zoom_cache.json が読めません".to_string())?;
            for (k, e) in v.as_object().into_iter().flatten() {
                let status = e.get("status").and_then(Value::as_u64).unwrap_or(0) as u16;
                let body = compact(e.get("body").unwrap_or(&Value::Null));
                let at = e.get("at").and_then(Value::as_f64).unwrap_or(legacy_at);
                data.insert(k.clone(), Entry { status, body, at });
            }
        }
        Ok(Self {
            zoom,
            data: RefCell::new(data),
            hot: HashSet::new(),
            now: now.timestamp_micros() as f64 / 1e6,
            recent: (today_jst - chrono::Duration::days(2)).to_string(),
            calls: RefCell::new(BTreeMap::new()),
            requests: RefCell::new(0),
        })
    }

    /// 控えが変わりうるか (Python の `stale`)
    fn stale(&self, path: &str, e: &Entry) -> bool {
        let age = self.now - e.at;
        let (hour, day) = (3600.0, 86400.0);
        if let Ok(Some(m)) = NUMBER_PATH.captures(path) {
            let mid = m.get(1).or(m.get(2)).map_or("", |x| x.as_str());
            let n: u64 = mid.parse().unwrap_or(0);
            return if self.hot.contains(mid) {
                age > 12.0 * hour
            } else {
                age > (7 + n % 7) as f64 * day
            };
        }
        if path.starts_with("/report/users/") {
            return match REPORT_TO.captures(path).ok().flatten() {
                None => true,
                Some(c) => {
                    c.get(1).map_or("", |x| x.as_str()) >= self.recent.as_str() && age > 12.0 * hour
                }
            };
        }
        matches!(e.status, 400 | 403) && age > 7.0 * day
    }

    /// 1 つの読み取り。控えが使えればそれを返す。一時的な失敗は間を空けて 5 回までやり直す
    pub async fn fetch(&self, path: &str) -> Result<Entry, String> {
        if let Some(e) = self.data.borrow().get(path) {
            if !self.stale(path, e) {
                return Ok(e.clone());
            }
        }
        let mut last = String::new();
        for attempt in 0..5u64 {
            *self.requests.borrow_mut() += 1;
            match self.zoom.get_v2(path).await {
                Ok((status, body)) => {
                    if !matches!(status, 200 | 400 | 403 | 404) {
                        return Err(format!("Zoom の読み取りに失敗しました (HTTP {status})"));
                    }
                    let kind = path.split('/').nth(1).unwrap_or("").to_string();
                    *self.calls.borrow_mut().entry(kind).or_default() += 1;
                    let e = Entry {
                        status,
                        body: compact(&body),
                        at: Utc::now().timestamp_micros() as f64 / 1e6,
                    };
                    self.data.borrow_mut().insert(path.to_string(), e.clone());
                    return Ok(e);
                }
                Err(ZoomError::Transient(s)) => {
                    last = s;
                    tokio::time::sleep(Duration::from_secs(2 + attempt * 3)).await;
                }
                Err(_) => return Err("Zoom の設定がありません".into()),
            }
        }
        Err(format!("Zoom の一時的な失敗が続きました ({last})"))
    }

    /// 番号の開催の一覧と録画。`eligible` が偽の開催は詳細を読まない (Python の `meeting`)
    pub async fn meeting(
        &self,
        mid: &str,
        eligible: &dyn Fn(&str, &str) -> bool,
    ) -> Result<(Vec<Held>, Entry), String> {
        let instances = self
            .fetch(&format!("/past_meetings/{mid}/instances"))
            .await?;
        let recording = self.fetch(&format!("/meetings/{mid}/recordings")).await?;
        let mut held = Vec::new();
        for item in instances
            .body
            .get("meetings")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let uuid = item
                .get("uuid")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let start = parse_ts(item.get("start_time").and_then(Value::as_str).unwrap_or(""));
            match &start {
                Some(s) if eligible(&uuid, &py_iso(s)) => {}
                _ => continue,
            }
            let detail = self
                .fetch(&format!("/past_meetings/{}", uuid_path(&uuid)))
                .await?;
            let body = if detail.status == 200 {
                detail.body.clone()
            } else {
                json!({})
            };
            let st = body
                .get("start_time")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or(item.get("start_time").and_then(Value::as_str))
                .unwrap_or("");
            let start = parse_ts(st);
            let end = parse_ts(body.get("end_time").and_then(Value::as_str).unwrap_or(""));
            if let Some(s) = start {
                held.push(Held {
                    uuid,
                    meeting_id: mid.to_string(),
                    start_jst: py_iso(&s),
                    end_jst: end.map(|e| py_iso(&e)).unwrap_or_default(),
                    topic: body
                        .get("topic")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                });
            }
        }
        Ok((held, recording))
    }

    /// 次の回へ引き継ぐ控え (`zoom_cache.json`)
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        for (k, e) in self.data.borrow().iter() {
            m.insert(
                k.clone(),
                json!({"status": e.status, "body": e.body, "at": e.at}),
            );
        }
        Value::Object(m)
    }
}

/// 開催した会議 1 回
#[derive(Debug, Clone, Default)]
pub struct Held {
    pub uuid: String,
    pub meeting_id: String,
    pub start_jst: String,
    pub end_jst: String,
    pub topic: String,
}

/// Python の `quote(s, safe='')`
pub fn quote(s: &str) -> String {
    urlencoding::encode(s).into_owned()
}

/// 会議の UUID をパスに入れる形 (`/` で始まる・`//` を含むものは 2 回)
pub fn uuid_path(uuid: &str) -> String {
    let e = quote(uuid);
    if uuid.starts_with('/') || uuid.contains("//") {
        quote(&e)
    } else {
        e
    }
}

/// 会議の参加者のパス (Python の `participants_path`)
pub fn participants_path(uuid: &str) -> String {
    format!(
        "/report/meetings/{}/participants?page_size=300",
        uuid_path(uuid)
    )
}
