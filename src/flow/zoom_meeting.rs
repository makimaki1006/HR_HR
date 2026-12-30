//! Zoom の会議を作る口 (2-2 アポの引き継ぎ)。
//!
//! 既存の Zoom の鍵 (`ZOOM_ACCOUNT_ID` / `ZOOM_CLIENT_ID` / `ZOOM_CLIENT_SECRET`。Zoom Phone の
//! 読み取りと同じ Server-to-Server OAuth) を使う。**既定は off** (スイッチ `FLOW_ZOOM_CREATE`)。
//!
//! ## 同じアポで 2 つ作らない
//! 作る前に、そのホストの「これからの会議」を読み、**同じ開始時刻・同じ件名**の会議があれば
//! それを返す (作らない)。これは一度だけの記録 (`flow_actions`) が失われても二重に作らないための保険で、
//! 記録があるときは [`super::drafts::Drafter::send`] 側が先に止める。
//!
//! ## 失敗の分け方
//! - [`MeetingError::Rejected`] = **確かに**作れていない (4xx。人がもう一度押せる)
//! - [`MeetingError::Unknown`] = 起きたかどうか分からない (429・5xx・通信断・一覧が読めない)。やり直さない
//!
//! 鍵・会議の URL・ホストのメールはログに出さない。

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, FixedOffset};
use serde_json::{json, Value};

/// トークンを取りに行く所
pub const TOKEN_URL: &str = "https://zoom.us/oauth/token";
/// API の土台
pub const API_BASE: &str = "https://api.zoom.us/v2";
/// 「これからの会議」を 1 ページで読む件数
const PAGE_SIZE: u32 = 100;
/// 通信を待つ上限
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);

/// 作りたい会議。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeetingRequest {
    /// ホスト (Zoom ユーザーのメール)
    pub host_email: String,
    /// 件名 (取引名から作る)
    pub topic: String,
    /// 開始 (JST)
    pub start: DateTime<FixedOffset>,
    /// 長さ (分)
    pub minutes: u32,
}

/// できた (または見つけた) 会議。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedMeeting {
    pub id: String,
    /// 参加の URL (下書きの本文に入れる)
    pub join_url: String,
}

/// 会議を作れなかった理由。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MeetingError {
    /// 鍵が無い
    NotConfigured,
    /// 確かに何も起きていない (4xx)
    Rejected(String),
    /// 起きたかどうか分からない。やり直さない
    Unknown(String),
}

pub type MeetingFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 会議を作る部品 (試験で偽物に差し替える)。
pub trait MeetingCreator: Send + Sync {
    /// 同じアポの会議があればそれを返し、無ければ 1 つだけ作る。
    fn create_or_find<'a>(
        &'a self,
        req: &'a MeetingRequest,
    ) -> MeetingFuture<'a, Result<CreatedMeeting, MeetingError>>;
}

// ---------------------------------------------------------------------------
// 純粋な部分 (試験はここを見る)
// ---------------------------------------------------------------------------

/// ホストのメールとして渡してよい形か (URL のパスにそのまま入れるため)
pub fn safe_email(email: &str) -> bool {
    !email.is_empty()
        && email.len() <= 320
        && email.contains('@')
        && !email.contains("..")
        && email
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'@' | b'.' | b'-' | b'_' | b'+'))
}

/// 会議を作る本文。開始は UTC で送り、時間帯も一緒に送る (Zoom は日本時間で表示する)
pub fn create_body(req: &MeetingRequest) -> Value {
    json!({
        "topic": req.topic,
        "type": 2,
        "start_time": req.start.with_timezone(&chrono::Utc).format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        "duration": req.minutes,
        "timezone": "Asia/Tokyo",
    })
}

/// 会議 1 件を読む。`id` と `join_url` が無い行は捨てる
pub fn parse_meeting(v: &Value) -> Option<CreatedMeeting> {
    let id = match v.get("id") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => return None,
    };
    let join_url = v
        .get("join_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|u| u.starts_with("https://"))?
        .to_string();
    Some(CreatedMeeting { id, join_url })
}

/// 一覧の応答から、同じアポの会議 (同じ開始時刻・同じ件名) を探す
pub fn find_existing(page: &Value, req: &MeetingRequest) -> Option<CreatedMeeting> {
    let meetings = page.get("meetings").and_then(Value::as_array)?;
    meetings.iter().find_map(|m| {
        let same_topic = m
            .get("topic")
            .and_then(Value::as_str)
            .map(str::trim)
            .is_some_and(|t| t == req.topic.trim());
        let same_start = m
            .get("start_time")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .is_some_and(|t| t == req.start);
        (same_topic && same_start)
            .then(|| parse_meeting(m))
            .flatten()
    })
}

/// HTTP の状態から失敗を分ける。429・5xx は「分からない」、ほかの 4xx は「確かに作れていない」
pub fn classify(status: u16) -> MeetingError {
    match status {
        429 => MeetingError::Unknown(
            "Zoom が混み合っています。できたかどうかは確かめられません".into(),
        ),
        s if s >= 500 => MeetingError::Unknown(format!(
            "Zoom がエラーを返しました ({s})。できたかどうかは確かめられません"
        )),
        401 | 403 => MeetingError::Rejected(
            "Zoom の鍵に会議を作る権限がありません（鍵の設定を確かめてください）".into(),
        ),
        s => MeetingError::Rejected(format!("Zoom が会議を作りませんでした ({s})")),
    }
}

// ---------------------------------------------------------------------------
// 本物 (Zoom の API)
// ---------------------------------------------------------------------------

pub struct ZoomMeetings {
    http: reqwest::Client,
    account_id: String,
    client_id: String,
    client_secret: String,
    token_url: String,
    base: String,
    token: tokio::sync::Mutex<Option<(String, Instant)>>,
}

impl ZoomMeetings {
    /// 鍵が 3 つそろっていなければ `None`
    pub fn from_env() -> Option<Self> {
        let get = |k: &str| {
            std::env::var(k)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        Some(Self::with_base(
            get("ZOOM_ACCOUNT_ID")?,
            get("ZOOM_CLIENT_ID")?,
            get("ZOOM_CLIENT_SECRET")?,
            TOKEN_URL,
            API_BASE,
        )?)
    }

    fn with_base(
        account_id: String,
        client_id: String,
        client_secret: String,
        token_url: &str,
        base: &str,
    ) -> Option<Self> {
        Some(Self {
            http: reqwest::Client::builder()
                .timeout(HTTP_TIMEOUT)
                .build()
                .ok()?,
            account_id,
            client_id,
            client_secret,
            token_url: token_url.to_string(),
            base: base.trim_end_matches('/').to_string(),
            token: tokio::sync::Mutex::new(None),
        })
    }

    /// 試験用。偽の Zoom を指す (鍵は形だけ)
    #[cfg(test)]
    pub(crate) fn for_test(base: &str) -> Self {
        Self::with_base(
            "account".into(),
            "client".into(),
            "secret".into(),
            &format!("{base}/oauth/token"),
            base,
        )
        .expect("偽の Zoom のクライアント")
    }

    async fn bearer(&self) -> Result<String, MeetingError> {
        let mut g = self.token.lock().await;
        if let Some((t, until)) = g.as_ref() {
            if Instant::now() < *until {
                return Ok(t.clone());
            }
        }
        let r = self
            .http
            .post(&self.token_url)
            .query(&[
                ("grant_type", "account_credentials"),
                ("account_id", self.account_id.as_str()),
            ])
            .basic_auth(&self.client_id, Some(&self.client_secret))
            .send()
            .await
            .map_err(|e| {
                MeetingError::Unknown(format!(
                    "Zoom の鍵を取りに行けませんでした ({})",
                    e.without_url()
                ))
            })?;
        if !r.status().is_success() {
            return Err(classify(r.status().as_u16()));
        }
        let v: Value = r
            .json()
            .await
            .map_err(|_| MeetingError::Unknown("Zoom の鍵の応答が読めません".into()))?;
        let value = v
            .get("access_token")
            .and_then(Value::as_str)
            .ok_or_else(|| MeetingError::Unknown("Zoom の鍵の応答に令牌がありません".into()))?
            .to_string();
        let ttl = v.get("expires_in").and_then(Value::as_u64).unwrap_or(3600);
        *g = Some((
            value.clone(),
            Instant::now() + Duration::from_secs(ttl.saturating_sub(60)),
        ));
        Ok(value)
    }

    /// ホストの「これからの会議」1 ページ
    async fn upcoming(&self, host_email: &str) -> Result<Value, MeetingError> {
        let tok = self.bearer().await?;
        let url = format!("{}/users/{host_email}/meetings", self.base);
        let page_size = PAGE_SIZE.to_string();
        let r = self
            .http
            .get(&url)
            .query(&[("type", "upcoming"), ("page_size", page_size.as_str())])
            .bearer_auth(&tok)
            .send()
            .await
            .map_err(|e| {
                MeetingError::Unknown(format!(
                    "Zoom の予定を読めませんでした ({})。二重に作らないため作りません",
                    e.without_url()
                ))
            })?;
        let st = r.status().as_u16();
        if !r.status().is_success() {
            // 一覧が読めないのに作るのは危ない (同じ会議をもう 1 つ作るかもしれない)
            return Err(classify(st));
        }
        r.json()
            .await
            .map_err(|_| MeetingError::Unknown("Zoom の予定の応答が読めません".into()))
    }

    async fn create(&self, req: &MeetingRequest) -> Result<CreatedMeeting, MeetingError> {
        let tok = self.bearer().await?;
        let url = format!("{}/users/{}/meetings", self.base, req.host_email);
        let r = self
            .http
            .post(&url)
            .bearer_auth(&tok)
            .json(&create_body(req))
            .send()
            .await
            // 通信が切れたときは、作られたかどうか分からない
            .map_err(|e| {
                MeetingError::Unknown(format!(
                    "Zoom との通信が切れました ({})。できたかどうかは確かめられません",
                    e.without_url()
                ))
            })?;
        let st = r.status().as_u16();
        if !r.status().is_success() {
            return Err(classify(st));
        }
        let v: Value = r.json().await.map_err(|_| {
            MeetingError::Unknown("会議はできた可能性がありますが、応答が読めません".into())
        })?;
        parse_meeting(&v).ok_or_else(|| {
            MeetingError::Unknown("会議はできた可能性がありますが、URL が読めません".into())
        })
    }
}

impl MeetingCreator for ZoomMeetings {
    fn create_or_find<'a>(
        &'a self,
        req: &'a MeetingRequest,
    ) -> MeetingFuture<'a, Result<CreatedMeeting, MeetingError>> {
        Box::pin(async move {
            if !safe_email(&req.host_email) {
                return Err(MeetingError::Rejected(
                    "ホストのメールの形でありません。会議を作りません".into(),
                ));
            }
            if req.topic.trim().is_empty() || req.minutes == 0 || req.minutes > 24 * 60 {
                return Err(MeetingError::Rejected(
                    "件名か会議の長さがおかしいので、会議を作りません".into(),
                ));
            }
            // 先に探す。読めないときは作らない (二重に作らないため)
            let page = self.upcoming(&req.host_email).await?;
            if let Some(found) = find_existing(&page, req) {
                return Ok(found);
            }
            self.create(req).await
        })
    }
}

/// 会議を作る部品を 1 つ作る (鍵が無ければ `None`)
pub fn from_env() -> Option<Arc<dyn MeetingCreator>> {
    ZoomMeetings::from_env().map(|c| Arc::new(c) as Arc<dyn MeetingCreator>)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        extract::{Path, State},
        http::StatusCode,
        response::{IntoResponse, Response},
        routing::{get, post},
        Json, Router,
    };
    use serde_json::json;
    use std::sync::Mutex;

    fn req() -> MeetingRequest {
        MeetingRequest {
            host_email: "fs1@example.com".into(),
            topic: "架空取引1001".into(),
            start: DateTime::parse_from_rfc3339("2026-12-20T10:00:00+09:00").unwrap(),
            minutes: 60,
        }
    }

    #[derive(Default)]
    struct Fake {
        meetings: Vec<Value>,
        creates: usize,
        lists: usize,
        /// 作る要求が来たときの応答 (既定は 201)
        create_status: Option<u16>,
    }

    type Shared = Arc<Mutex<Fake>>;

    async fn token() -> Response {
        Json(json!({"access_token": "t", "expires_in": 3600})).into_response()
    }

    async fn list(State(st): State<Shared>) -> Response {
        let mut s = st.lock().unwrap();
        s.lists += 1;
        Json(json!({"meetings": s.meetings.clone()})).into_response()
    }

    async fn create(
        State(st): State<Shared>,
        Path(email): Path<String>,
        body: axum::body::Bytes,
    ) -> Response {
        let mut s = st.lock().unwrap();
        s.creates += 1;
        if let Some(code) = s.create_status {
            return (StatusCode::from_u16(code).unwrap(), "no").into_response();
        }
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(email, "fs1@example.com");
        let made = json!({
            "id": 900 + s.creates,
            "join_url": format!("https://example.zoom.us/j/{}", 900 + s.creates),
            "topic": v["topic"],
            "start_time": v["start_time"],
        });
        s.meetings.push(made.clone());
        (StatusCode::CREATED, Json(made)).into_response()
    }

    async fn start(fake: Fake) -> (ZoomMeetings, Shared) {
        let st: Shared = Arc::new(Mutex::new(fake));
        let router = Router::new()
            .route("/oauth/token", post(token))
            .route("/users/{email}/meetings", get(list).post(create))
            .with_state(st.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        (ZoomMeetings::for_test(&format!("http://{addr}")), st)
    }

    #[test]
    fn 本文は開始をUTCで送り長さを持つ() {
        let b = create_body(&req());
        assert_eq!(b["topic"], "架空取引1001");
        assert_eq!(b["type"], 2);
        assert_eq!(b["start_time"], "2026-12-20T01:00:00Z");
        assert_eq!(b["duration"], 60);
        assert_eq!(b["timezone"], "Asia/Tokyo");
    }

    #[test]
    fn 同じ時刻と同じ件名の会議だけ見つける() {
        let page = json!({"meetings": [
            {"id": 1, "join_url": "https://example.zoom.us/j/1", "topic": "別の件名", "start_time": "2026-12-20T01:00:00Z"},
            {"id": 2, "join_url": "https://example.zoom.us/j/2", "topic": "架空取引1001", "start_time": "2026-12-20T02:00:00Z"},
            {"id": 3, "join_url": "https://example.zoom.us/j/3", "topic": "架空取引1001", "start_time": "2026-12-20T01:00:00Z"},
            {"id": 4, "topic": "架空取引1001", "start_time": "2026-12-20T01:00:00Z"}
        ]});
        let found = find_existing(&page, &req()).expect("見つかる");
        assert_eq!(found.id, "3", "URL の無い 4 番は使わない");
        assert_eq!(found.join_url, "https://example.zoom.us/j/3");
        assert!(find_existing(&json!({"meetings": []}), &req()).is_none());
    }

    #[test]
    fn 失敗の分け方() {
        assert!(matches!(classify(400), MeetingError::Rejected(_)));
        assert!(matches!(classify(403), MeetingError::Rejected(_)));
        assert!(matches!(classify(429), MeetingError::Unknown(_)));
        assert!(matches!(classify(503), MeetingError::Unknown(_)));
    }

    #[test]
    fn メールの形の検査() {
        assert!(safe_email("fs1@example.com"));
        assert!(!safe_email(""));
        assert!(!safe_email("fs1"));
        assert!(!safe_email("a/../b@example.com"));
        assert!(!safe_email("fs1@example.com?x=1"));
    }

    #[tokio::test]
    async fn 同じアポで2つ作らない() {
        let (zoom, st) = start(Fake::default()).await;
        let first = zoom.create_or_find(&req()).await.expect("1 回目");
        let second = zoom.create_or_find(&req()).await.expect("2 回目は同じ会議");
        assert_eq!(first, second, "2 回目は 1 回目と同じ会議を返す");
        let s = st.lock().unwrap();
        assert_eq!(s.creates, 1, "作るのは 1 回だけ");
        assert_eq!(s.lists, 2, "毎回先に探す");
        assert_eq!(s.meetings.len(), 1);
    }

    #[tokio::test]
    async fn すでに同じ会議があれば作らない() {
        let (zoom, st) = start(Fake {
            meetings: vec![json!({
                "id": 7, "join_url": "https://example.zoom.us/j/7",
                "topic": "架空取引1001", "start_time": "2026-12-20T01:00:00Z"
            })],
            ..Default::default()
        })
        .await;
        let found = zoom.create_or_find(&req()).await.expect("見つかる");
        assert_eq!(found.id, "7");
        assert_eq!(st.lock().unwrap().creates, 0, "作らない");
    }

    #[tokio::test]
    async fn 作る要求が失敗したら確かに作れていないと分かる() {
        let (zoom, st) = start(Fake {
            create_status: Some(400),
            ..Default::default()
        })
        .await;
        assert!(matches!(
            zoom.create_or_find(&req()).await,
            Err(MeetingError::Rejected(_))
        ));
        assert_eq!(st.lock().unwrap().creates, 1);
    }

    #[tokio::test]
    async fn ホストのメールが変なら作らない() {
        let (zoom, st) = start(Fake::default()).await;
        let bad = MeetingRequest {
            host_email: "../etc".into(),
            ..req()
        };
        assert!(matches!(
            zoom.create_or_find(&bad).await,
            Err(MeetingError::Rejected(_))
        ));
        assert_eq!(st.lock().unwrap().lists, 0, "Zoom を 1 回も呼ばない");
    }
}
