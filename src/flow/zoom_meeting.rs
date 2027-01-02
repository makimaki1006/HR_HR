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
//! - [`MeetingError::Rejected`] = **確かに**作れていない (4xx、作る要求を出す前の失敗 = 鍵を取れない・予定が読めない)。
//!   人がもう一度押せる
//! - [`MeetingError::Unknown`] = 作る要求を出した後の 429・5xx・通信断。起きたかどうか分からないので、やり直さない
//!
//! 鍵・会議の URL・ホストのメールはログに出さない。

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, FixedOffset};
use serde_json::{json, Value};

use super::watch::{WatchRow, WatchState};

/// トークンを取りに行く所
pub const TOKEN_URL: &str = "https://zoom.us/oauth/token";
/// API の土台
pub const API_BASE: &str = "https://api.zoom.us/v2";
/// 「これからの会議」を 1 ページで読む件数
const PAGE_SIZE: u32 = 100;
/// 予定を読むページ数の上限。これでも続きがあれば、同じ会議が無いと言い切れないので作らない
const MAX_PAGES: usize = 10;
/// 見張りの表で、権限の返事を待つ上限 (画面は 15 秒で切り上げて表を全部消すので、それより十分短くする)
const SCOPE_WAIT: Duration = Duration::from_secs(5);
/// 通信を待つ上限
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);

/// 会議を作る口が使う権限 (何に使うか, 足りる権限の名前。左が新しいアプリの名前、右が古いアプリの名前)
const NEEDED: [(&str, [&str; 2]); 2] = [
    (
        "会議を作る",
        ["meeting:write:meeting:admin", "meeting:write:admin"],
    ),
    (
        "これからの会議を読む",
        ["meeting:read:list_meetings:admin", "meeting:read:admin"],
    ),
];

/// 権限の一覧 (空白区切り) に足りないもの。足す名前は新しいアプリの方で書く
pub fn missing_scopes(scope: &str) -> Vec<String> {
    let have: std::collections::HashSet<&str> = scope.split_whitespace().collect();
    NEEDED
        .iter()
        .filter(|(_, names)| !names.iter().any(|n| have.contains(n)))
        .map(|(what, names)| format!("{what}（{}）", names[0]))
        .collect()
}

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
    /// 確かに何も起きていない (4xx・作る要求を出す前の失敗)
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

/// 作る要求を出す前の失敗。会議は確かに作れていないので、人がもう一度押せる
fn before_create(what: &str) -> MeetingError {
    MeetingError::Rejected(format!(
        "{what}。会議は作っていません。少し待ってからもう一度押してください"
    ))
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
        let v = self.fetch_token().await?;
        let value = v
            .get("access_token")
            .and_then(Value::as_str)
            .ok_or_else(|| before_create("Zoom の鍵の応答が読めませんでした"))?
            .to_string();
        let ttl = v.get("expires_in").and_then(Value::as_u64).unwrap_or(3600);
        *g = Some((
            value.clone(),
            Instant::now() + Duration::from_secs(ttl.saturating_sub(60)),
        ));
        Ok(value)
    }

    /// この鍵に足りない権限 (何に使うかと名前だけ)。会議は作らない・読まない
    pub async fn missing(&self) -> Result<Vec<String>, String> {
        let v = match self.fetch_token().await {
            Ok(v) => v,
            Err(_) => return Err("Zoom の鍵を取れなかったので、権限を見られませんでした".into()),
        };
        v.get("scope")
            .and_then(Value::as_str)
            .map(missing_scopes)
            .ok_or_else(|| "Zoom の応答に権限の一覧がありませんでした".into())
    }

    /// 見張りの表のほかの行を待たせないよう、`wait` で切り上げる (切れたら「見られなかった」)
    async fn missing_within(&self, wait: Duration) -> Result<Vec<String>, String> {
        tokio::time::timeout(wait, self.missing())
            .await
            .unwrap_or_else(|_| {
                Err("Zoom の返事が遅いので、権限を見られませんでした（10 分後に見直します）".into())
            })
    }

    /// 鍵を取りに行く (応答には鍵の値が入るので、ログにも画面にも出さない)
    async fn fetch_token(&self) -> Result<Value, MeetingError> {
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
            .map_err(|_| before_create("Zoom の鍵を取りに行けませんでした"))?;
        if !r.status().is_success() {
            return Err(before_create("Zoom の鍵を取れませんでした"));
        }
        r.json()
            .await
            .map_err(|_| before_create("Zoom の鍵の応答が読めませんでした"))
    }

    /// ホストの「これからの会議」から、同じアポの会議を探す (続きのページも読む)
    async fn find(&self, req: &MeetingRequest) -> Result<Option<CreatedMeeting>, MeetingError> {
        let url = format!("{}/users/{}/meetings", self.base, req.host_email);
        let page_size = PAGE_SIZE.to_string();
        let mut next = String::new();
        for _ in 0..MAX_PAGES {
            let tok = self.bearer().await?;
            let mut query = vec![("type", "upcoming"), ("page_size", page_size.as_str())];
            if !next.is_empty() {
                query.push(("next_page_token", next.as_str()));
            }
            let r = self
                .http
                .get(&url)
                .query(&query)
                .bearer_auth(&tok)
                .send()
                .await
                .map_err(|_| before_create("Zoom の予定を読めませんでした"))?;
            // 一覧が読めないのに作ると、同じ会議をもう 1 つ作るかもしれない
            match r.status().as_u16() {
                200..=299 => {}
                s @ (401 | 403) => return Err(classify(s)),
                _ => return Err(before_create("Zoom の予定を読めませんでした")),
            }
            let page: Value = r
                .json()
                .await
                .map_err(|_| before_create("Zoom の予定の応答が読めませんでした"))?;
            if let Some(found) = find_existing(&page, req) {
                return Ok(Some(found));
            }
            next = page
                .get("next_page_token")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if next.is_empty() {
                return Ok(None);
            }
        }
        Err(MeetingError::Rejected(
            "ホストの予定が多すぎて、同じ会議が無いかを確かめきれませんでした。会議は作っていません"
                .into(),
        ))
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
                    "ホストのメールの形が正しくありません。会議は作っていません".into(),
                ));
            }
            if req.topic.trim().is_empty() || req.minutes == 0 || req.minutes > 24 * 60 {
                return Err(MeetingError::Rejected(
                    "件名か会議の長さが正しくありません。会議は作っていません".into(),
                ));
            }
            // 先に探す。読めないときは作らない (二重に作らないため)
            if let Some(found) = self.find(req).await? {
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

/// 見張りの表に出す 1 行 (管理者だけ)。本番の鍵で会議を作れるかを、**権限の名前だけ**で見る。
/// 朝の知らせには入れない (会議の作成はまだ始めていないため)。読めなかったときも含めて 10 分覚える
pub async fn scope_row() -> WatchRow {
    static LAST: tokio::sync::Mutex<Option<(Instant, WatchRow)>> =
        tokio::sync::Mutex::const_new(None);
    let mut last = LAST.lock().await;
    if let Some((at, row)) = last.as_ref() {
        if at.elapsed() < Duration::from_secs(600) {
            return row.clone();
        }
    }
    let row = row_of(match ZoomMeetings::from_env() {
        Some(z) => Some(z.missing_within(SCOPE_WAIT).await),
        None => None,
    });
    *last = Some((Instant::now(), row.clone()));
    row
}

fn row_of(read: Option<Result<Vec<String>, String>>) -> WatchRow {
    let (state, note) = match read {
        None => (
            WatchState::NotConfigured,
            "Zoom の鍵がありません".to_string(),
        ),
        Some(Err(why)) => (WatchState::Unseen, why),
        Some(Ok(m)) if m.is_empty() => (
            WatchState::Ok,
            "会議を作るのに要る権限はそろっています（名前だけを見ました。会議は作っていません）"
                .to_string(),
        ),
        Some(Ok(m)) => (
            WatchState::Stopped,
            format!("Zoom のアプリに足りない権限: {}", m.join("・")),
        ),
    };
    WatchRow {
        source: "Zoom".into(),
        name: "会議を作る権限".into(),
        state,
        last_at: None,
        stopped_days: None,
        note,
    }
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
        /// 予定の 1 ページの件数 (0 なら 1 ページに全部)
        per_page: usize,
        /// 鍵・予定の応答を失敗させる
        token_down: bool,
        list_down: bool,
    }

    type Shared = Arc<Mutex<Fake>>;

    async fn token(State(st): State<Shared>) -> Response {
        if st.lock().unwrap().token_down {
            return (StatusCode::SERVICE_UNAVAILABLE, "no").into_response();
        }
        Json(json!({"access_token": "t", "expires_in": 3600})).into_response()
    }

    async fn list(
        State(st): State<Shared>,
        axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
    ) -> Response {
        let mut s = st.lock().unwrap();
        s.lists += 1;
        if s.list_down {
            return (StatusCode::SERVICE_UNAVAILABLE, "no").into_response();
        }
        let from: usize = q
            .get("next_page_token")
            .and_then(|t| t.parse().ok())
            .unwrap_or(0);
        let size = if s.per_page == 0 {
            usize::MAX
        } else {
            s.per_page
        };
        let page: Vec<Value> = s.meetings.iter().skip(from).take(size).cloned().collect();
        let to = from + page.len();
        let next = if to < s.meetings.len() {
            to.to_string()
        } else {
            String::new()
        };
        Json(json!({"meetings": page, "next_page_token": next})).into_response()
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
    fn 足りない権限を名前で出す() {
        let all = "phone:read:admin meeting:write:meeting:admin meeting:read:list_meetings:admin";
        assert!(missing_scopes(all).is_empty());
        assert!(missing_scopes("meeting:write:admin meeting:read:admin").is_empty());
        // 似た名前 (1 件を読む権限) では足りない
        let m = missing_scopes("meeting:write:meeting:admin meeting:read:meeting:admin");
        assert_eq!(
            m,
            ["これからの会議を読む（meeting:read:list_meetings:admin）"]
        );
        let row = row_of(Some(Ok(m)));
        assert_eq!(row.state, WatchState::Stopped);
        assert!(row.note.contains("meeting:read:list_meetings:admin"));
        assert_eq!(row_of(None).state, WatchState::NotConfigured);
    }

    /// Zoom が返事をしなくても、見張りの表を待たせない
    #[tokio::test]
    async fn 返事が遅ければ切り上げて見られなかったにする() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let zoom = ZoomMeetings::for_test(&format!("http://{}", listener.local_addr().unwrap()));
        // つながるが、応答を返さない
        tokio::spawn(async move {
            let _held = listener.accept().await;
            std::future::pending::<()>().await;
        });
        let at = Instant::now();
        let row = row_of(Some(zoom.missing_within(Duration::from_millis(100)).await));
        assert!(at.elapsed() < Duration::from_secs(3));
        assert_eq!(row.state, WatchState::Unseen);
        assert!(row.note.contains("返事が遅い"), "{}", row.note);
    }

    /// **本物の Zoom に会議を 1 件作って消す**。人が決めて動かすときだけ (ふだんの試験では動かない)。
    /// `ZOOM_TRIAL_HOST` にホストのメールと、`ZOOM_*` の鍵を入れて `--ignored` で動かす。
    /// 招待は送らない。30 日後の朝 7 時に作り、二重にならないことを見て消す
    #[tokio::test]
    #[ignore = "本物の Zoom に会議を作る"]
    async fn 本物で1件作り二重にならず消せる() {
        let host = std::env::var("ZOOM_TRIAL_HOST").expect("ZOOM_TRIAL_HOST");
        let zoom = ZoomMeetings::from_env().expect("ZOOM_* の鍵");
        let day = (chrono::Utc::now() + chrono::Duration::days(30)).format("%Y-%m-%d");
        let req = MeetingRequest {
            host_email: host,
            topic: "HR_HR の試し（すぐ消します）".into(),
            start: DateTime::parse_from_rfc3339(&format!("{day}T07:00:00+09:00")).unwrap(),
            minutes: 15,
        };
        let first = zoom.create_or_find(&req).await.expect("1 回目");
        // Zoom の一覧に出るまで少し待つ
        tokio::time::sleep(Duration::from_secs(5)).await;
        let second = zoom.create_or_find(&req).await;
        let tok = zoom.bearer().await.expect("鍵");
        let mut ids = vec![first.id.clone()];
        ids.extend(second.iter().map(|m| m.id.clone()));
        ids.dedup();
        for id in &ids {
            let r = (zoom.http.delete(format!("{API_BASE}/meetings/{id}")))
                .bearer_auth(&tok)
                .send()
                .await
                .expect("消す");
            assert!(r.status().is_success(), "消せない: {}", r.status());
        }
        assert_eq!(ids.len(), 1, "2 回目も同じ会議");
        assert!(zoom.find(&req).await.expect("一覧").is_none(), "消えている");
    }

    #[test]
    fn 本文は開始をutcで送り長さを持つ() {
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

    fn other(id: usize) -> Value {
        json!({
            "id": id, "join_url": format!("https://example.zoom.us/j/{id}"),
            "topic": "別の会議", "start_time": "2026-12-21T01:00:00Z"
        })
    }

    #[tokio::test]
    async fn 続きのページにある同じ会議も見つける() {
        let mut meetings: Vec<Value> = (1..=4).map(other).collect();
        meetings.push(json!({
            "id": 77, "join_url": "https://example.zoom.us/j/77",
            "topic": "架空取引1001", "start_time": "2026-12-20T01:00:00Z"
        }));
        let (zoom, st) = start(Fake {
            meetings,
            per_page: 2,
            ..Default::default()
        })
        .await;
        assert_eq!(zoom.create_or_find(&req()).await.unwrap().id, "77");
        let s = st.lock().unwrap();
        assert_eq!((s.lists, s.creates), (3, 0));
    }

    #[tokio::test]
    async fn 予定を読み切れなければ作らない() {
        let (zoom, st) = start(Fake {
            meetings: (1..=MAX_PAGES + 1).map(other).collect(),
            per_page: 1,
            ..Default::default()
        })
        .await;
        assert!(matches!(
            zoom.create_or_find(&req()).await,
            Err(MeetingError::Rejected(_))
        ));
        assert_eq!(st.lock().unwrap().creates, 0);
    }

    /// 作る要求を出す前の失敗は「できなかった」(人がもう一度押せる)
    #[tokio::test]
    async fn 鍵と予定の失敗は確かに作れていない() {
        for (token_down, list_down) in [(true, false), (false, true)] {
            let (zoom, st) = start(Fake {
                token_down,
                list_down,
                ..Default::default()
            })
            .await;
            let out = zoom.create_or_find(&req()).await;
            assert!(matches!(out, Err(MeetingError::Rejected(_))), "{out:?}");
            assert_eq!(st.lock().unwrap().creates, 0);
        }
    }
}
