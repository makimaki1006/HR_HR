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

/// 手元に持つ控えの 1 件。本文は詰めた JSON の文字のまま持ち、使うときに読む
/// (JSON の値のまま全部を持つと、控え 30MB ほどで 0.4GB 近くになる)
#[derive(Debug, Clone)]
pub struct Stored {
    status: u16,
    body: Box<str>,
    at: f64,
}

impl Stored {
    fn new(status: u16, body: &Value, at: f64) -> Self {
        Self {
            status,
            body: compact(body).to_string().into_boxed_str(),
            at,
        }
    }

    fn entry(&self) -> Entry {
        Entry {
            status: self.status,
            // 自分で書いた JSON なので読めないことは無い
            body: serde_json::from_str(&self.body).unwrap_or(Value::Null),
            at: self.at,
        }
    }
}

/// `zoom_cache.json` を 1 件ずつ読む (全体を JSON の値にしない)。一番外が null なら空
struct Loader {
    legacy_at: f64,
}

impl<'de> serde::de::Visitor<'de> for Loader {
    type Value = BTreeMap<String, Stored>;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("zoom_cache.json の形")
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(BTreeMap::new())
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut a: A) -> Result<Self::Value, A::Error> {
        let mut data = BTreeMap::new();
        while let Some((k, e)) = a.next_entry::<String, Value>()? {
            let status = e.get("status").and_then(Value::as_u64).unwrap_or(0) as u16;
            let at = e
                .get("at")
                .and_then(Value::as_f64)
                .unwrap_or(self.legacy_at);
            data.insert(
                k,
                Stored::new(status, e.get("body").unwrap_or(&Value::Null), at),
            );
        }
        Ok(data)
    }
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
    pub data: RefCell<BTreeMap<String, Stored>>,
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
            data = load_data(s, legacy_at)?;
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
        if let Some(e) = self.data.borrow().get(path).map(Stored::entry) {
            if !self.stale(path, &e) {
                return Ok(e);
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
                    let stored =
                        Stored::new(status, &body, Utc::now().timestamp_micros() as f64 / 1e6);
                    let e = stored.entry();
                    self.data.borrow_mut().insert(path.to_string(), stored);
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
    pub fn to_json_string(&self) -> String {
        dump_data(&self.data.borrow())
    }
}

/// `{"status", "body", "at"}` を 1 件ずつ文字でつなぐ (JSON の値の全体を作らない。
/// 出る文字は値を作って書いたときと同じ)
fn dump_data(data: &BTreeMap<String, Stored>) -> String {
    let mut out = String::from("{");
    for (i, (k, e)) in data.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&Value::from(k.as_str()).to_string());
        out.push_str(&format!(
            ":{{\"status\":{},\"body\":{},\"at\":{}}}",
            e.status,
            e.body,
            Value::from(e.at)
        ));
    }
    out.push('}');
    out
}

fn load_data(s: &str, legacy_at: f64) -> Result<BTreeMap<String, Stored>, String> {
    let mut d = serde_json::Deserializer::from_str(s);
    serde::Deserializer::deserialize_any(&mut d, Loader { legacy_at })
        .and_then(|m| d.end().map(|_| m))
        .map_err(|_| "zoom_cache.json が読めません".to_string())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 控えは一件ずつ読み書きしても値で読み書きしたときと同じ文字になる() {
        let src = r#"{"/b":{"status":200,"body":{"topic":"会議\u00e9","id":12,"passcode":"x","meetings":[{"uuid":"u/1","start_time":"2026-12-01T00:00:00Z","join_url":"y"}],"next_page_token":"t"},"at":1733000000.5},
                     "/a":{"status":404,"body":null},"/c":{"body":{"participants":[{"name":"","user_email":null}]},"at":1733000000}}"#;
        // 前の作り: 全体を値で読み、本文を詰め、値を作って書く
        let v: Value = serde_json::from_str(src).unwrap();
        let mut m = Map::new();
        for (k, e) in v.as_object().unwrap() {
            let status = e.get("status").and_then(Value::as_u64).unwrap_or(0) as u16;
            let body = compact(e.get("body").unwrap_or(&Value::Null));
            let at = e.get("at").and_then(Value::as_f64).unwrap_or(7.0);
            m.insert(k.clone(), json!({"status": status, "body": body, "at": at}));
        }
        let sorted: BTreeMap<String, Value> = m.into_iter().collect();
        let expected = Value::Object(sorted.into_iter().collect()).to_string();
        assert_eq!(dump_data(&load_data(src, 7.0).unwrap()), expected);
        assert!(load_data("null", 0.0).unwrap().is_empty());
        assert!(load_data("[1]", 0.0).is_err());
    }
}
