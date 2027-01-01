//! Zoom Phone の録音・文字起こし。Server-to-Server OAuth (`grant_type=account_credentials`) で読み取るだけ。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, NaiveDate, Utc};
use serde_json::Value;

use super::transcript::turns_from;
use super::types::TalkTurn;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZoomError {
    /// 録音・文字起こしがまだできていない (後で再試行)
    NotReady,
    /// 録音が残っていない (古くて消えた)
    Gone,
    /// 文字起こしが作れない (10 秒未満で短すぎる = code 12000、管理者が無効にしている = 12001)。何度取っても変わらない
    Untranscribable,
    /// 通信・混雑・認証の一時的な失敗 (後で再試行)
    Transient(String),
    /// Zoom の設定 (環境変数) が無い
    NotConfigured,
}

/// HTTP の状態から分類する (純粋。テスト用に分離)
pub fn classify_status(status: u16) -> ZoomError {
    match status {
        400 => ZoomError::NotReady,
        404 | 410 => ZoomError::Gone,
        s => ZoomError::Transient(format!("http {s}")),
    }
}

/// 400 の本文 (`{"code":12000,...}`) を読んで分類する。12000・12001 は恒久、それ以外・読めない本文は `NotReady`
pub fn classify_400(body: &str) -> ZoomError {
    let code = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("code").and_then(Value::as_i64));
    match code {
        Some(12000 | 12001) => ZoomError::Untranscribable,
        _ => ZoomError::NotReady,
    }
}

/// 文字起こしの取得元 (テストで偽物に差し替える)
pub trait TranscriptSource: Send + Sync {
    fn fetch(
        &self,
        call_log_id: &str,
    ) -> impl std::future::Future<Output = Result<Vec<TalkTurn>, ZoomError>> + Send;

    /// HubSpot の通話の文字起こし。既定は Zoom から取るだけ (`hs_store::Stored` は HubSpot に残したものを先に読む)。
    /// 録音 ID が無ければ `Gone`
    fn fetch_call(
        &self,
        _hubspot_call_id: &str,
        call_log_id: Option<&str>,
    ) -> impl std::future::Future<Output = Result<Vec<TalkTurn>, ZoomError>> + Send {
        async move {
            match call_log_id {
                Some(id) => self.fetch(id).await,
                None => Err(ZoomError::Gone),
            }
        }
    }

    /// HubSpot の Call に録音 URL が無いとき、通話履歴から録音 ID を探す (Call Queue 経由の発信)。
    /// 相手番号と開始時刻 (ミリ秒) で照合する。見つからなければ `None`
    fn find_recording(
        &self,
        to_number: &str,
        at_ms: i64,
    ) -> impl std::future::Future<Output = Result<Option<String>, ZoomError>> + Send;

    /// 相手番号と開始時刻 (ミリ秒) の発信を、Zoom で実際にかけた人のメール (小文字)。
    /// HubSpot の担当者が、かけた人と違う名前で記録されることがあるため (2026-10-22 の調査)。
    /// 見つからなければ `None`
    fn find_caller(
        &self,
        _to_number: &str,
        _at_ms: i64,
    ) -> impl std::future::Future<Output = Result<Option<String>, ZoomError>> + Send {
        async { Ok(None) }
    }
}

/// 行の `zoom_call_log_id` に録音 ID を直接入れるときの印 (通話履歴から見つけたもの)
pub const REC_PREFIX: &str = "rec:";
/// 通話履歴の一覧のページ数の上限 (1 ページ 300 件。2026-10-23 は 1 日 10,807 件 = 37 ページ)
const MAX_HISTORY_PAGES: usize = 80;
/// 今日の架電数を数える通話ログのページ数の上限 (営業KPI の同期と同じ)
const MAX_LIVE_PAGES: usize = 200;
const MAX_USER_PAGES: usize = 50;
const HISTORY_TTL: Duration = Duration::from_secs(600);
const HISTORY_MAX_DAYS: usize = 16;
/// HubSpot の通話の時刻と Zoom の開始時刻を同じ電話とみなす差
pub const MATCH_WINDOW_MS: i64 = 60_000;
/// かけた人を探すときの差 (通話ログの時刻と HubSpot の時刻。照合の調査と同じ 3 分)
pub const CALLER_WINDOW_MS: i64 = 180_000;

/// 電話番号を数字だけにして下 9 桁にする (+81 の有無・ハイフンの違いを吸収)。9 桁に満たなければ `None`
pub fn normalize_number(s: &str) -> Option<String> {
    let d: Vec<char> = s.chars().filter(char::is_ascii_digit).collect();
    (d.len() >= 9).then(|| d[d.len() - 9..].iter().collect())
}

/// 通話履歴の 1 件 (発信の相手番号と開始時刻、詳細を引く ID の候補)
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryEntry {
    pub ids: Vec<String>,
    pub number9: String,
    pub start_ms: i64,
}

/// `call_history` の応答の `call_logs[]` から取り出す。着信・番号なし・時刻なしは除く
pub fn history_entries(v: &Value) -> Vec<HistoryEntry> {
    let text = |e: &Value, k: &str| e.get(k).and_then(Value::as_str).map(str::to_string);
    v.get("call_logs")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|e| {
                    if text(e, "direction").is_some_and(|d| d.eq_ignore_ascii_case("inbound")) {
                        return None;
                    }
                    // 一覧の相手番号は `callee_did_number` (2026-10-20 本番の応答で確認)
                    let number9 = normalize_number(
                        &text(e, "callee_did_number").or_else(|| text(e, "callee_number"))?,
                    )?;
                    let start_ms = DateTime::parse_from_rfc3339(&text(e, "start_time")?)
                        .ok()?
                        .timestamp_millis();
                    let mut ids: Vec<String> = Vec::new();
                    for k in ["id", "call_path_id"] {
                        if let Some(i) = text(e, k).filter(|i| !i.is_empty() && !ids.contains(i)) {
                            ids.push(i);
                        }
                    }
                    (!ids.is_empty()).then_some(HistoryEntry {
                        ids,
                        number9,
                        start_ms,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 相手番号が同じで、開始時刻の差が `MATCH_WINDOW_MS` 以内のうち最も近いもの
pub fn pick_match<'a>(
    entries: &'a [HistoryEntry],
    number9: &str,
    at_ms: i64,
) -> Option<&'a HistoryEntry> {
    entries
        .iter()
        .filter(|e| e.number9 == number9 && (e.start_ms - at_ms).abs() <= MATCH_WINDOW_MS)
        .min_by_key(|e| (e.start_ms - at_ms).abs())
}

/// 通話ログの利用側が読む欄だけを保持する。
/// `Value::as_str` と同じく、欠損・null・文字列以外は None として扱う。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CallLog {
    pub id: Option<String>,
    pub call_id: Option<String>,
    pub direction: Option<String>,
    pub result: Option<String>,
    pub date_time: Option<String>,
    pub start_time: Option<String>,
    pub user_id: Option<String>,
    pub path: Option<String>,
    pub callee_number: Option<String>,
    pub callee_did_number: Option<String>,
    /// 通話の長さ (ミリ秒。Zoom の `duration` 秒 × 1000)。営業KPI の「5分超」を数える (数でなければ None)
    pub duration_ms: Option<i64>,
}

/// 検証済みの 1 ページから必要な欄だけを追加する。非オブジェクトの行は全欄 None。
fn append_call_log_page(page: &Value, logs: &mut Vec<CallLog>) -> Option<String> {
    if let Some(rows) = page.get("call_logs").and_then(Value::as_array) {
        logs.extend(rows.iter().map(|row| {
            let text = |key: &str| row.get(key).and_then(Value::as_str).map(str::to_string);
            CallLog {
                id: text("id"),
                call_id: text("call_id"),
                direction: text("direction"),
                result: text("result"),
                date_time: text("date_time"),
                start_time: text("start_time"),
                user_id: text("user_id"),
                path: text("path"),
                callee_number: text("callee_number"),
                callee_did_number: text("callee_did_number"),
                duration_ms: row
                    .get("duration")
                    .and_then(Value::as_f64)
                    .map(|d| (d * 1000.0).round() as i64),
            }
        }));
    }
    page.get("next_page_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
pub(super) fn logs_from_json_pages(pages: &[Value]) -> Vec<CallLog> {
    let mut logs = Vec::new();
    for page in pages {
        append_call_log_page(page, &mut logs);
    }
    logs
}

/// 通話ログの 1 件 (発信の相手番号・開始時刻・かけた人のメール)
#[derive(Debug, Clone, PartialEq)]
pub struct CallerEntry {
    pub number9: String,
    pub start_ms: i64,
    pub email: String,
}

/// `phone/call_logs` のページから、発信ごとのかけた人。Call Queue からの発信も `user_id` に本人が入る。
/// 着信・番号なし・時刻なし・メールが分からない人は除く
pub fn caller_entries(logs: &[CallLog], user_email: &HashMap<String, String>) -> Vec<CallerEntry> {
    let mut out = Vec::new();
    for log in logs {
        if log.direction.as_deref().filter(|s| !s.is_empty()) != Some("outbound") {
            continue;
        }
        let (Some(number9), Some(start_ms), Some(email)) = (
            log.callee_number
                .as_deref()
                .filter(|s| !s.is_empty())
                .and_then(normalize_number),
            log.date_time
                .as_deref()
                .filter(|s| !s.is_empty())
                .or_else(|| log.start_time.as_deref().filter(|s| !s.is_empty()))
                .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                .map(|t| t.timestamp_millis()),
            log.user_id
                .as_deref()
                .filter(|s| !s.is_empty())
                .and_then(|u| user_email.get(u)),
        ) else {
            continue;
        };
        out.push(CallerEntry {
            number9,
            start_ms,
            email: email.clone(),
        });
    }
    out
}

/// 相手番号が同じで、開始時刻の差が `CALLER_WINDOW_MS` 以内のうち最も近い発信のかけた人
pub fn pick_caller<'a>(entries: &'a [CallerEntry], number9: &str, at_ms: i64) -> Option<&'a str> {
    entries
        .iter()
        .filter(|e| e.number9 == number9 && (e.start_ms - at_ms).abs() <= CALLER_WINDOW_MS)
        .min_by_key(|e| (e.start_ms - at_ms).abs())
        .map(|e| e.email.as_str())
}

/// 通話履歴の詳細 (`call_elements[]`) から録音 ID を取る。Call Queue の要素を先に見る
pub fn recording_id_from(detail: &Value) -> Option<String> {
    let els = detail.get("call_elements").and_then(Value::as_array)?;
    let rec = |e: &Value| {
        e.get("recording_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    els.iter()
        .filter(|e| e.get("caller_ext_type").and_then(Value::as_str) == Some("call_queue"))
        .find_map(rec)
        .or_else(|| els.iter().find_map(rec))
}

struct Token {
    value: String,
    until: Instant,
}

type HistoryCache = HashMap<NaiveDate, (Instant, Arc<Vec<HistoryEntry>>)>;
type CallerCache = HashMap<NaiveDate, (Instant, Arc<Vec<CallerEntry>>)>;

pub struct ZoomClient {
    account_id: String,
    client_id: String,
    client_secret: String,
    http: reqwest::Client,
    token: tokio::sync::Mutex<Option<Token>>,
    /// JST の日ごとの通話履歴 (Call ごとに取り直さない)
    history: tokio::sync::Mutex<HistoryCache>,
    /// JST の日ごとの、発信とかけた人 (通話ログから)
    callers: tokio::sync::Mutex<CallerCache>,
    /// 文字起こしが日本語になっていない電話を録音から起こし直す (`asr`)。MiniMax の鍵が無ければ None
    asr: Option<super::asr::Asr>,
    /// 起こし直した結果 (鍵は `asr::cache_key`)。接触の判定と 9 項目の判定で同じ電話を二度起こさない
    asr_cache: tokio::sync::Mutex<HashMap<String, (Instant, Vec<TalkTurn>)>>,
}

/// 起こし直した結果を覚える時間と件数
const ASR_CACHE_TTL: Duration = Duration::from_secs(36 * 3600);
const ASR_CACHE_MAX: usize = 3000;

impl ZoomClient {
    pub fn from_env() -> Option<Arc<Self>> {
        Self::build(super::asr::Asr::from_env())
    }

    /// 文字起こしが日本語になっていなくても、録音から起こし直さない (MiniMax を呼ばない)
    pub fn from_env_without_asr() -> Option<Arc<Self>> {
        Self::build(None)
    }

    fn build(asr: Option<super::asr::Asr>) -> Option<Arc<Self>> {
        let get = |k: &str| {
            std::env::var(k)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        Some(Arc::new(Self {
            account_id: get("ZOOM_ACCOUNT_ID")?,
            client_id: get("ZOOM_CLIENT_ID")?,
            client_secret: get("ZOOM_CLIENT_SECRET")?,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .build()
                .ok()?,
            token: tokio::sync::Mutex::new(None),
            history: tokio::sync::Mutex::new(HashMap::new()),
            callers: tokio::sync::Mutex::new(HashMap::new()),
            asr,
            asr_cache: tokio::sync::Mutex::new(HashMap::new()),
        }))
    }

    /// 録音 (mp3) の中身。`call_log_id` は通話ログ ID か録音 ID (`rec:` 付き)。
    /// 長すぎる録音・取り出し先が無い録音は `Untranscribable`
    async fn recording_audio(
        &self,
        call_log_id: &str,
        rec_obj: Option<&Value>,
    ) -> Result<Vec<u8>, ZoomError> {
        let fetched;
        let rec = match rec_obj {
            Some(r) => r,
            None => {
                let raw = call_log_id.strip_prefix(REC_PREFIX).unwrap_or(call_log_id);
                let uuid = super::asr::call_log_uuid(raw).unwrap_or_else(|| raw.to_string());
                let v = self
                    .get_json(&format!(
                        "https://api.zoom.us/v2/phone/call_logs/{uuid}/recordings"
                    ))
                    .await?;
                fetched = v.as_array().and_then(|a| a.first()).cloned().unwrap_or(v);
                &fetched
            }
        };
        let secs = rec.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
        if secs > super::asr::MAX_AUDIO_SECS {
            return Err(ZoomError::Untranscribable);
        }
        let url = rec
            .get("download_url")
            .and_then(Value::as_str)
            .filter(|u| {
                u.starts_with("https://") && (u.contains(".zoom.us/") || u.contains("//zoom.us/"))
            })
            .ok_or(ZoomError::Untranscribable)?;
        let tok = self.bearer().await?;
        let r = self
            .http
            .get(url)
            .bearer_auth(&tok)
            .send()
            .await
            .map_err(|e| ZoomError::Transient(format!("audio: {}", e.without_url())))?;
        if !r.status().is_success() {
            return Err(classify_status(r.status().as_u16()));
        }
        let b = r
            .bytes()
            .await
            .map_err(|_| ZoomError::Transient("audio body".into()))?;
        crate::mem_watch::received(crate::mem_watch::Peer::Zoom, b.len());
        if b.is_empty() || b.len() > super::asr::MAX_AUDIO_BYTES {
            return Err(ZoomError::Untranscribable);
        }
        Ok(b.to_vec())
    }

    /// Zoom の文字起こしが日本語になっていなければ、録音から日本語で起こし直す。
    /// 起こし直せないとき (長すぎる・音が無い・使えない) は Zoom の文字起こしのまま返す (判定側が「日本語でない」にする)
    async fn japanese_turns(
        &self,
        call_log_id: &str,
        rec_obj: Option<&Value>,
        tx: &Value,
        turns: Vec<TalkTurn>,
    ) -> Result<Vec<TalkTurn>, ZoomError> {
        if super::graph::ja_ratio(&turns) >= 0.5 {
            return Ok(turns);
        }
        let Some(asr) = self.asr.as_ref() else {
            return Ok(turns);
        };
        let key = super::asr::cache_key(call_log_id);
        if let Some((at, t)) = self.asr_cache.lock().await.get(&key) {
            if at.elapsed() < ASR_CACHE_TTL {
                return Ok(t.clone());
            }
        }
        let audio = match self.recording_audio(call_log_id, rec_obj).await {
            Ok(a) => a,
            Err(ZoomError::Untranscribable) | Err(ZoomError::Gone) => return Ok(turns),
            Err(e) => return Err(e),
        };
        let fixed = match asr.turns(&audio, &super::asr::spans_from(tx)).await {
            Ok(t) if super::graph::ja_ratio(&t) >= 0.5 => t,
            Ok(_) => {
                tracing::info!("talk review: asr result not japanese");
                return Ok(turns);
            }
            Err(super::asr::AsrError::Unusable(why)) => {
                tracing::info!(why, "talk review: asr unusable");
                return Ok(turns);
            }
            Err(super::asr::AsrError::Transient(why)) => {
                return Err(ZoomError::Transient(why));
            }
        };
        tracing::info!(
            turns = fixed.len(),
            "talk review: re-transcribed in japanese"
        );
        let mut g = self.asr_cache.lock().await;
        if g.len() >= ASR_CACHE_MAX {
            g.retain(|_, (at, _)| at.elapsed() < ASR_CACHE_TTL);
            if g.len() >= ASR_CACHE_MAX {
                g.clear();
            }
        }
        g.insert(key, (Instant::now(), fixed.clone()));
        Ok(fixed)
    }

    async fn bearer(&self) -> Result<String, ZoomError> {
        let mut g = self.token.lock().await;
        if let Some(t) = g.as_ref() {
            if Instant::now() < t.until {
                return Ok(t.value.clone());
            }
        }
        let r = self
            .http
            .post("https://zoom.us/oauth/token")
            .query(&[
                ("grant_type", "account_credentials"),
                ("account_id", self.account_id.as_str()),
            ])
            .basic_auth(&self.client_id, Some(&self.client_secret))
            .send()
            .await
            .map_err(|e| ZoomError::Transient(format!("token: {}", e.without_url())))?;
        if !r.status().is_success() {
            return Err(ZoomError::Transient(format!(
                "token http {}",
                r.status().as_u16()
            )));
        }
        let v: Value = r
            .json()
            .await
            .map_err(|_| ZoomError::Transient("token body".into()))?;
        let value = v
            .get("access_token")
            .and_then(Value::as_str)
            .ok_or_else(|| ZoomError::Transient("token missing".into()))?
            .to_string();
        let ttl = v.get("expires_in").and_then(Value::as_u64).unwrap_or(3600);
        *g = Some(Token {
            value: value.clone(),
            until: Instant::now() + Duration::from_secs(ttl.saturating_sub(60)),
        });
        Ok(value)
    }

    async fn get_json(&self, url: &str) -> Result<Value, ZoomError> {
        let tok = self.bearer().await?;
        let r = self
            .http
            .get(url)
            .bearer_auth(&tok)
            .send()
            .await
            .map_err(|e| ZoomError::Transient(format!("get: {}", e.without_url())))?;
        let st = r.status();
        if st.as_u16() == 401 {
            // トークンが失効していた。捨てて次の試行でやり直す
            *self.token.lock().await = None;
        }
        if !st.is_success() {
            if st.as_u16() == 400 {
                let body = r.text().await.unwrap_or_default();
                return Err(classify_400(&body));
            }
            return Err(classify_status(st.as_u16()));
        }
        let body = r
            .bytes()
            .await
            .map_err(|_| ZoomError::Transient("body".into()))?;
        crate::mem_watch::received(crate::mem_watch::Peer::Zoom, body.len());
        serde_json::from_slice(&body).map_err(|_| ZoomError::Transient("body".into()))
    }
}

impl ZoomClient {
    /// その日 (JST) の通話履歴。ページ送りには上限がある
    async fn history_for(&self, day: NaiveDate) -> Result<Arc<Vec<HistoryEntry>>, ZoomError> {
        let mut g = self.history.lock().await;
        if let Some((at, v)) = g.get(&day) {
            if at.elapsed() < HISTORY_TTL {
                return Ok(v.clone());
            }
        }
        let d = day.to_string();
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_HISTORY_PAGES {
            let mut q = vec![
                ("from", d.as_str()),
                ("to", d.as_str()),
                ("page_size", "300"),
            ];
            if let Some(t) = token.as_deref() {
                q.push(("next_page_token", t));
            }
            let url =
                reqwest::Url::parse_with_params("https://api.zoom.us/v2/phone/call_history", &q)
                    .map_err(|_| ZoomError::Transient("url".into()))?;
            let v = self.get_json(url.as_str()).await?;
            out.extend(history_entries(&v));
            match v
                .get("next_page_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                Some(t) => token = Some(t.to_string()),
                None => break,
            }
        }
        let out = Arc::new(out);
        if g.len() >= HISTORY_MAX_DAYS {
            g.clear();
        }
        g.insert(day, (Instant::now(), out.clone()));
        Ok(out)
    }
}

impl ZoomClient {
    /// その日 (JST) の発信とかけた人。`HISTORY_TTL` の間は取り直さない
    async fn callers_for(&self, day: NaiveDate) -> Result<Arc<Vec<CallerEntry>>, ZoomError> {
        let mut g = self.callers.lock().await;
        if let Some((at, v)) = g.get(&day) {
            if at.elapsed() < HISTORY_TTL {
                return Ok(v.clone());
            }
        }
        let (from, to) = super::live_dials::utc_range(day);
        let pages = self.call_log_pages(&from, &to).await?;
        let users = self.active_user_emails().await?;
        let out = Arc::new(caller_entries(&pages, &users));
        if g.len() >= HISTORY_MAX_DAYS {
            g.clear();
        }
        g.insert(day, (Instant::now(), out.clone()));
        Ok(out)
    }

    /// `GET /phone/recordings` (アカウントの録音の一覧。`from`/`to` は UTC の日付)。全ページを読み、
    /// 録音 1 件の JSON をそのまま返す (コンサルKPI の夜の更新の通話の突き合わせが使う)。上限 400 ページで止める
    pub async fn phone_recordings(&self, from: &str, to: &str) -> Result<Vec<Value>, ZoomError> {
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..400 {
            let mut q = vec![("from", from), ("to", to), ("page_size", "300")];
            if let Some(t) = token.as_deref() {
                q.push(("next_page_token", t));
            }
            let url =
                reqwest::Url::parse_with_params("https://api.zoom.us/v2/phone/recordings", &q)
                    .map_err(|_| ZoomError::Transient("url".into()))?;
            let mut page = self.get_json(url.as_str()).await?;
            if let Some(a) = page.get_mut("recordings").and_then(Value::as_array_mut) {
                out.append(a);
            }
            match page
                .get("next_page_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                Some(t) => token = Some(t.to_string()),
                None => return Ok(out),
            }
        }
        Err(ZoomError::Transient("recordings: too many pages".into()))
    }

    /// `GET https://api.zoom.us/v2{path}` (読み取り)。状態と本文の JSON をそのまま返す
    /// (コンサルKPI の夜の更新の MTG の突き合わせが、400・403・404 も結果として控えるため)。
    /// `path` は `/` で始まり、空白・`..`・`//`・`#` を含まないもの (呼び出し側で値を百分率符号化する)。
    /// 429・5xx・通信の失敗と、成功の応答で本文が JSON でないときは `Transient`。
    /// 失敗の応答 (400・403・404 など) で本文が JSON でなければ空の JSON
    pub async fn get_v2(&self, path: &str) -> Result<(u16, Value), ZoomError> {
        let safe = path.starts_with('/')
            && !path.contains("..")
            && !path.contains("//")
            && !path.contains('#')
            && path.bytes().all(|b| b.is_ascii_graphic());
        if !safe {
            return Err(ZoomError::Transient("invalid path".into()));
        }
        let tok = self.bearer().await?;
        let r = self
            .http
            .get(format!("https://api.zoom.us/v2{path}"))
            .bearer_auth(&tok)
            .send()
            .await
            .map_err(|e| ZoomError::Transient(format!("get: {}", e.without_url())))?;
        let st = r.status().as_u16();
        if st == 401 {
            *self.token.lock().await = None;
            return Err(ZoomError::Transient("http 401".into()));
        }
        if st == 429 || st >= 500 {
            return Err(ZoomError::Transient(format!("http {st}")));
        }
        let body = r
            .bytes()
            .await
            .map_err(|_| ZoomError::Transient("body".into()))?;
        crate::mem_watch::received(crate::mem_watch::Peer::Zoom, body.len());
        match serde_json::from_slice(&body) {
            Ok(v) => Ok((st, v)),
            // 成功の応答で中身が読めないときは空として進めない (参加者 0 人・録画 0 件にしない)。やり直す
            Err(_) if (200..300).contains(&st) && !(st == 204 && body.is_empty()) => Err(
                ZoomError::Transient(format!("http {st} の本文が JSON でない")),
            ),
            Err(_) => Ok((st, serde_json::json!({}))),
        }
    }

    /// 録画のファイル (`recording_files[].download_url`) を文字として読む (コンサルKPI の夜の更新の文字起こし)。
    /// Zoom のホストの https の URL だけ。先に認証の見出しで読み、読めなければ `access_token` を付けて読み直す
    /// (非公開リポジトリの `download_vtt_raw` と同じ順)。(状態, 中身)。中身は 200 で空でないときだけ
    pub async fn download_text(&self, url: &str) -> Result<(u16, Option<String>), ZoomError> {
        let zoom_host = url.starts_with("https://")
            && url
                .split('/')
                .nth(2)
                .is_some_and(|h| h == "zoom.us" || h.ends_with(".zoom.us"));
        if !zoom_host {
            return Ok((0, None));
        }
        let tok = self.bearer().await?;
        let read = |r: reqwest::Response| async move {
            let st = r.status().as_u16();
            if st != 200 {
                return (st, None);
            }
            match crate::mem_watch::read_body(crate::mem_watch::Peer::Zoom, r).await {
                Ok(b) if !b.is_empty() => (st, Some(String::from_utf8_lossy(&b).into_owned())),
                _ => (st, None),
            }
        };
        let mut first = 0;
        if let Ok(r) = self
            .http
            .get(url)
            .bearer_auth(&tok)
            .timeout(Duration::from_secs(120))
            .send()
            .await
        {
            let (st, body) = read(r).await;
            if body.is_some() {
                return Ok((st, body));
            }
            first = st;
        }
        if let Ok(r) = self
            .http
            .get(url)
            .query(&[("access_token", tok.as_str())])
            .timeout(Duration::from_secs(120))
            .send()
            .await
        {
            let (st, body) = read(r).await;
            if body.is_some() {
                return Ok((st, body));
            }
        }
        Ok((first, None))
    }

    /// 1 日分 (UTC の `from`/`to`) の軽い通話ログ。上限 `MAX_LIVE_PAGES` ページ
    pub async fn call_log_pages(&self, from: &str, to: &str) -> Result<Vec<CallLog>, ZoomError> {
        let mut pages = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_LIVE_PAGES {
            let mut q = vec![("from", from), ("to", to), ("page_size", "300")];
            if let Some(t) = token.as_deref() {
                q.push(("next_page_token", t));
            }
            let url = reqwest::Url::parse_with_params("https://api.zoom.us/v2/phone/call_logs", &q)
                .map_err(|_| ZoomError::Transient("url".into()))?;
            let next = {
                // 従来と同じ Value の検証を通し、次の取得前にページ全体を破棄する。
                let page = self.get_json(url.as_str()).await?;
                append_call_log_page(&page, &mut pages)
            };
            match next {
                Some(t) => token = Some(t),
                None => break,
            }
        }
        Ok(pages)
    }

    /// 有効な Zoom ユーザーの `user_id -> (メール (小文字), 部署)`。営業KPI の架電日次が使う
    pub async fn active_users_with_dept(
        &self,
    ) -> Result<HashMap<String, (String, String)>, ZoomError> {
        let mut out = HashMap::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_USER_PAGES {
            let mut q = vec![("page_size", "300"), ("status", "active")];
            if let Some(t) = token.as_deref() {
                q.push(("next_page_token", t));
            }
            let url = reqwest::Url::parse_with_params("https://api.zoom.us/v2/users", &q)
                .map_err(|_| ZoomError::Transient("url".into()))?;
            let v = self.get_json(url.as_str()).await?;
            if let Some(a) = v.get("users").and_then(Value::as_array) {
                for u in a {
                    if let Some(id) = u.get("id").and_then(Value::as_str) {
                        let text = |k: &str| u.get(k).and_then(Value::as_str).unwrap_or("");
                        out.insert(
                            id.to_string(),
                            (text("email").to_lowercase(), text("dept").to_string()),
                        );
                    }
                }
            }
            match v
                .get("next_page_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                Some(t) => token = Some(t.to_string()),
                None => break,
            }
        }
        Ok(out)
    }

    /// 有効な Zoom ユーザーの `user_id -> メール (小文字)`
    pub async fn active_user_emails(&self) -> Result<HashMap<String, String>, ZoomError> {
        let mut out = HashMap::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_USER_PAGES {
            let mut q = vec![("page_size", "300"), ("status", "active")];
            if let Some(t) = token.as_deref() {
                q.push(("next_page_token", t));
            }
            let url = reqwest::Url::parse_with_params("https://api.zoom.us/v2/users", &q)
                .map_err(|_| ZoomError::Transient("url".into()))?;
            let v = self.get_json(url.as_str()).await?;
            if let Some(a) = v.get("users").and_then(Value::as_array) {
                for u in a {
                    if let Some(id) = u.get("id").and_then(Value::as_str) {
                        let email = u.get("email").and_then(Value::as_str).unwrap_or("");
                        out.insert(id.to_string(), email.to_lowercase());
                    }
                }
            }
            match v
                .get("next_page_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                Some(t) => token = Some(t.to_string()),
                None => break,
            }
        }
        Ok(out)
    }
}

/// ある番号への発信 1 件 (応募の画面の「この番号への発信」)
#[derive(Debug, Clone, PartialEq)]
pub struct NumberDial {
    /// 開始時刻 (RFC 3339)
    pub start_time: String,
    pub start_ms: i64,
    /// かけた人の名前 (分からなければ空)
    pub caller: String,
    /// 相手が出たか (`answer_time` がある)
    pub answered: bool,
    pub seconds: u32,
}

/// `call_history` の 1 ページから、下 9 桁が `number9` の番号への発信だけを取り出す
pub fn number_dials(v: &Value, number9: &str) -> Vec<NumberDial> {
    let text = |e: &Value, k: &str| {
        e.get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let Some(rows) = v.get("call_logs").and_then(Value::as_array) else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|e| {
            if !text(e, "direction")?.eq_ignore_ascii_case("outbound") {
                return None;
            }
            let to = text(e, "callee_did_number").or_else(|| text(e, "callee_number"))?;
            if normalize_number(&to)? != number9 {
                return None;
            }
            let start_time = text(e, "start_time")?;
            let start_ms = DateTime::parse_from_rfc3339(&start_time)
                .ok()?
                .timestamp_millis();
            let seconds = e
                .get("duration")
                .and_then(|d| d.as_u64().or_else(|| d.as_str()?.parse().ok()))
                .unwrap_or(0);
            Some(NumberDial {
                start_time,
                start_ms,
                caller: text(e, "caller_name").unwrap_or_default(),
                answered: text(e, "answer_time").is_some(),
                seconds: u32::try_from(seconds).unwrap_or(u32::MAX),
            })
        })
        .collect()
}

/// 番号で引くときの 1 ページの件数と、ページ数の上限 (1 つの番号への発信は多くても数十件)
const NUMBER_DIAL_MAX_PAGES: usize = 3;

/// 番号で探すときの国内の形 (0 始まり)。`+81…` でも `0…` でも Zoom の結果は同じ
fn domestic(number: &str) -> String {
    let digits: String = number.chars().filter(char::is_ascii_digit).collect();
    // `+810…` (国番号のあとに頭の 0 が残った形) は 0 を重ねない
    match digits.strip_prefix("81") {
        Some(rest) if number.trim_start().starts_with('+') && rest.starts_with('0') => {
            rest.to_string()
        }
        Some(rest) if number.trim_start().starts_with('+') => format!("0{rest}"),
        _ => digits,
    }
}

impl ZoomClient {
    /// [`TranscriptSource::find_recording`] と同じ。その日の履歴を全部読まず、番号で絞って 1 回で探す
    /// (数本だけ調べるとき用)
    pub async fn find_recording_by_number(
        &self,
        number: &str,
        at_ms: i64,
    ) -> Result<Option<String>, ZoomError> {
        let (Some(n9), Some(at)) = (
            normalize_number(number),
            DateTime::<Utc>::from_timestamp_millis(at_ms),
        ) else {
            return Ok(None);
        };
        // Zoom の日付の区切りが UTC でも日本時間でも入るように、前後 12 時間の日を見る
        let day = |h: i64| (at + chrono::Duration::hours(h)).date_naive().to_string();
        let (from, to, keyword) = (day(-12), day(12), domestic(number));
        let q = [
            ("from", from.as_str()),
            ("to", to.as_str()),
            ("page_size", "300"),
            ("keyword", keyword.as_str()),
        ];
        let url = reqwest::Url::parse_with_params("https://api.zoom.us/v2/phone/call_history", &q)
            .map_err(|_| ZoomError::Transient("url".into()))?;
        let list = history_entries(&self.get_json(url.as_str()).await?);
        match pick_match(&list, &n9, at_ms) {
            Some(entry) => self.recording_of(entry).await,
            None => Ok(None),
        }
    }

    /// 通話履歴の 1 件の録音 ID
    async fn recording_of(&self, entry: &HistoryEntry) -> Result<Option<String>, ZoomError> {
        for id in &entry.ids {
            match self
                .get_json(&format!("https://api.zoom.us/v2/phone/call_history/{id}"))
                .await
            {
                Ok(v) => return Ok(recording_id_from(&v)),
                Err(ZoomError::Gone) => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(None)
    }

    /// `from`〜`to` (日付。Zoom は 1 回に 1 か月までで、それより長いと新しい側の 1 か月に切り詰める) の、
    /// その番号への発信。`keyword` に番号を渡すと Zoom 側で絞られる (2026-11-21 本番で確認)
    pub async fn dials_to_number(
        &self,
        number: &str,
        from: NaiveDate,
        to: NaiveDate,
    ) -> Result<Vec<NumberDial>, ZoomError> {
        let Some(number9) = normalize_number(number) else {
            return Ok(Vec::new());
        };
        let keyword = domestic(number);
        let (from, to) = (from.to_string(), to.to_string());
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..NUMBER_DIAL_MAX_PAGES {
            let mut q = vec![
                ("from", from.as_str()),
                ("to", to.as_str()),
                ("page_size", "300"),
                ("keyword", keyword.as_str()),
            ];
            if let Some(t) = token.as_deref() {
                q.push(("next_page_token", t));
            }
            let url =
                reqwest::Url::parse_with_params("https://api.zoom.us/v2/phone/call_history", &q)
                    .map_err(|_| ZoomError::Transient("url".into()))?;
            let v = self.get_json(url.as_str()).await?;
            out.extend(number_dials(&v, &number9));
            match v
                .get("next_page_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                Some(t) => token = Some(t.to_string()),
                None => break,
            }
        }
        Ok(out)
    }
}

impl TranscriptSource for ZoomClient {
    async fn find_caller(&self, to_number: &str, at_ms: i64) -> Result<Option<String>, ZoomError> {
        let (Some(n9), Some(at)) = (
            normalize_number(to_number),
            DateTime::<Utc>::from_timestamp_millis(at_ms),
        ) else {
            return Ok(None);
        };
        let list = self
            .callers_for(crate::crm::caller_metrics::jst_day(at).0)
            .await?;
        Ok(pick_caller(&list, &n9, at_ms).map(str::to_string))
    }

    async fn find_recording(
        &self,
        to_number: &str,
        at_ms: i64,
    ) -> Result<Option<String>, ZoomError> {
        let (Some(n9), Some(at)) = (
            normalize_number(to_number),
            DateTime::<Utc>::from_timestamp_millis(at_ms),
        ) else {
            return Ok(None);
        };
        let list = self
            .history_for(crate::crm::caller_metrics::jst_day(at).0)
            .await?;
        match pick_match(&list, &n9, at_ms) {
            Some(entry) => self.recording_of(entry).await,
            None => Ok(None),
        }
    }

    async fn fetch(&self, call_log_id: &str) -> Result<Vec<TalkTurn>, ZoomError> {
        // 通話履歴から見つけた録音 ID は、そのまま文字起こしを取る
        let mut rec_obj: Option<Value> = None;
        let id = if let Some(rec) = call_log_id.strip_prefix(REC_PREFIX) {
            rec.to_string()
        } else {
            let rec = self
                .get_json(&format!(
                    "https://api.zoom.us/v2/phone/call_logs/{call_log_id}/recordings"
                ))
                .await?;
            // 応答は録音 1 件のオブジェクト (試作は rec["id"])。配列で返る場合は先頭
            let rec = rec
                .as_array()
                .and_then(|a| a.first())
                .cloned()
                .unwrap_or(rec);
            let id = rec
                .get("id")
                .and_then(Value::as_str)
                .ok_or(ZoomError::NotReady)?
                .to_string();
            rec_obj = Some(rec);
            id
        };
        let tx = self
            .get_json(&format!(
                "https://api.zoom.us/v2/phone/recording_transcript/download/{id}"
            ))
            .await?;
        let turns = turns_from(&tx);
        // 200 でも発言が 1 件も無ければ、文字起こしがまだ空 (後で取り直す)
        if turns.is_empty() {
            return Err(ZoomError::NotReady);
        }
        self.japanese_turns(call_log_id, rec_obj.as_ref(), &tx, turns)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn status_classification() {
        assert_eq!(classify_status(400), ZoomError::NotReady);
        assert_eq!(classify_status(404), ZoomError::Gone);
        assert_eq!(
            classify_status(429),
            ZoomError::Transient("http 429".into())
        );
        assert_eq!(
            classify_status(503),
            ZoomError::Transient("http 503".into())
        );
    }

    #[test]
    fn body_code_decides_400() {
        let m = |c: i64| format!(r#"{{"code":{c},"message":"x"}}"#);
        assert_eq!(classify_400(&m(12000)), ZoomError::Untranscribable);
        assert_eq!(classify_400(&m(12001)), ZoomError::Untranscribable);
        assert_eq!(classify_400(&m(300)), ZoomError::NotReady);
        assert_eq!(classify_400(""), ZoomError::NotReady);
        assert_eq!(classify_400("<html>"), ZoomError::NotReady);
        assert_eq!(classify_400(r#"{"message":"x"}"#), ZoomError::NotReady);
    }

    // API 相当の余分な欄・call queue 情報を含む。保持する欄は CallLog の定義だけ。
    const REALISTIC_PAGE: &str = r#"{
      "page_size": 300, "total_records": 10000, "next_page_token": "next",
      "call_logs": [
        {"id":"L1", "call_id":"C1", "direction":"outbound", "result":"Auto Recorded",
         "date_time":"2026-10-20T00:00:00Z", "user_id":"U1", "path":"pstn",
         "callee_number":"+81312345678", "duration":123, "caller_number":"+815012345678",
         "caller_name":"Example Caller", "callee_name":"Example Company",
         "owner":{"id":"queue1", "type":"call_queue", "name":"Sales Queue"},
         "recordings":[{"id":"recording1", "download_url":"https://example.invalid/audio"}],
         "billing":{"cost":1.25, "currency":"JPY"}},
        {"id":"", "call_id":"C2", "direction":"outbound", "result":"Recorded",
         "date_time":null, "start_time":"2026-10-20T01:00:00Z", "user_id":"U2",
         "path":"extension", "callee_number":"03-9876-5432"},
        {"id":"L3", "direction":"inbound", "result":"Auto Recorded",
         "date_time":"2026-10-20T02:00:00Z", "user_id":"U1", "callee_number":"0312345678"},
        {"id":"L4", "direction":"outbound", "result":"Auto Recorded",
         "date_time":"2026-10-19T15:00:00Z", "user_id":"U1",
         "callee_number":false, "callee_did_number":"+81311112222"},
        {"id":"L5", "direction":"outbound", "result":"Call Cancel",
         "date_time":"2026-10-20T14:59:59Z", "user_id":"U2", "path":"pstn"},
        {"id":"L6", "direction":"outbound", "result":"Auto Recorded",
         "date_time":"2026-10-20T15:00:00Z", "user_id":"U1", "callee_number":"0312345678"},
        {"id":"L7", "direction":"outbound", "result":"Auto Recorded",
         "date_time":"2026-10-20T02:00:00Z", "user_id":"UNKNOWN", "callee_number":"0312345678"}
      ]
    }"#;

    #[test]
    fn realistic_json_keeps_counts_contacts_and_caller_matches() {
        use super::super::{contact, live_dials};
        let first: Value = serde_json::from_str(REALISTIC_PAGE).unwrap();
        let mut logs = Vec::new();
        assert_eq!(
            append_call_log_page(&first, &mut logs).as_deref(),
            Some("next")
        );
        let second: Value = serde_json::from_str(
            r#"{
          "next_page_token":"", "call_logs":[
            {"id":"L1", "direction":"outbound", "result":"Auto Recorded",
             "date_time":"2026-10-20T00:00:00Z", "user_id":"U1", "callee_number":"0312345678"},
            {"id":"L8", "direction":"outbound", "result":"Auto Recorded", "date_time":"bad"},
            {"id":"L8", "direction":"outbound", "result":"Auto Recorded",
             "date_time":"2026-10-20T03:00:00Z", "user_id":"U1"}
          ]}"#,
        )
        .unwrap();
        assert_eq!(append_call_log_page(&second, &mut logs), None);
        let users = HashMap::from([
            ("U1".into(), "a@example.test".into()),
            ("U2".into(), "b@example.test".into()),
        ]);
        let owners = HashMap::from([
            ("a@example.test".into(), "11".into()),
            ("b@example.test".into(), "22".into()),
        ]);
        let day = NaiveDate::from_ymd_opt(2026, 10, 20).unwrap();
        let counts = live_dials::count_calls(&logs, day, &users, &owners);
        assert_eq!(
            counts.calls,
            HashMap::from([("11".into(), 2), ("22".into(), 2)])
        );
        assert_eq!(
            counts.connected,
            HashMap::from([("11".into(), 2), ("22".into(), 0)])
        );
        assert_eq!(counts.breakdown["11"].connected, 2);
        assert_eq!(counts.breakdown["22"].extension, 1);
        assert_eq!(counts.breakdown["22"].cancelled, 1);
        let candidates = contact::discover(
            &logs,
            day,
            &users,
            &owners,
            &std::collections::HashSet::from(["11".into()]),
        );
        assert_eq!(
            candidates,
            vec![
                contact::Candidate {
                    id: "L1".into(),
                    owner_id: "11".into(),
                    call_at: "2026-10-20T00:00:00Z".into(),
                    callee9: Some("312345678".into())
                },
                contact::Candidate {
                    id: "L4".into(),
                    owner_id: "11".into(),
                    call_at: "2026-10-19T15:00:00Z".into(),
                    callee9: Some("311112222".into())
                }
            ]
        );
        let callers = caller_entries(&logs, &users);
        // かけた人の照合は従来どおり、ID の重複除外や JST の日の絞り込みをしない。
        assert_eq!(callers.len(), 4);
        assert_eq!(
            pick_caller(&callers, "312345678", ms("2026-10-20T00:00:01Z")),
            Some("a@example.test")
        );
        assert_eq!(
            pick_caller(&callers, "398765432", ms("2026-10-20T01:00:01Z")),
            Some("b@example.test")
        );
    }

    #[test]
    fn typed_logs_preserve_missing_wrong_types_and_empty_fallbacks() {
        for raw in [
            "null",
            "true",
            "123",
            "1.5",
            "[]",
            "\"text\"",
            "{}",
            r#"{"call_logs": null}"#,
            r#"{"call_logs": {"ignored":[1,2]}}"#,
            r#"{"call_logs": false}"#,
            r#"{"call_logs": 1}"#,
            r#"{"call_logs": "bad"}"#,
        ] {
            let page: Value = serde_json::from_str(raw).unwrap();
            let mut logs = Vec::new();
            assert_eq!(append_call_log_page(&page, &mut logs), None, "{raw}");
            assert!(logs.is_empty(), "{raw}");
        }
        let page: Value = serde_json::from_str(
            r#"{
          "next_page_token":42,
          "call_logs":[null, false, 12, 1.5, "bad", [1,{}], {
            "id":42, "call_id":"fallback", "direction":"outbound", "result":{},
            "date_time":[], "start_time":"2026-10-20T00:00:00Z", "user_id":"U1",
            "callee_number":"", "callee_did_number":"0312345678", "path":null,
            "unused":{"large":[{"more":"ignored"}]}
          }] }"#,
        )
        .unwrap();
        let mut logs = Vec::new();
        assert_eq!(append_call_log_page(&page, &mut logs), None);
        assert_eq!(logs.len(), 7);
        for log in &logs[..6] {
            assert_eq!(log, &CallLog::default());
        }
        let log = &logs[6];
        assert!(log.id.is_none());
        assert!(log.result.is_none());
        assert!(log.date_time.is_none());
        assert_eq!(log.call_id.as_deref(), Some("fallback"));
        assert_eq!(log.callee_number.as_deref(), Some(""));
        let users = HashMap::from([("U1".into(), "a@example.test".into())]);
        let owners = HashMap::from([("a@example.test".into(), "11".into())]);
        let day = NaiveDate::from_ymd_opt(2026, 10, 20).unwrap();
        let counts = super::super::live_dials::count_calls(&logs, day, &users, &owners);
        assert_eq!(counts.calls["11"], 1);
        assert_eq!(counts.connected["11"], 0);
        assert!(caller_entries(&logs, &users).is_empty());
    }

    const LOG_FIELDS: [&str; 10] = [
        "id",
        "call_id",
        "direction",
        "result",
        "date_time",
        "start_time",
        "user_id",
        "path",
        "callee_number",
        "callee_did_number",
    ];

    #[test]
    fn duplicate_page_and_log_keys_use_the_last_value() {
        // 生 JSON から読む。json! で作ると重複キーがパース前に失われる。
        let fields = LOG_FIELDS
            .iter()
            .map(|key| format!(r#""{key}":"old","{key}":"{key}""#))
            .collect::<Vec<_>>()
            .join(",");
        let raw = format!(
            r#"{{"call_logs":[{{"id":"discarded"}}],"call_logs":[{{{fields}}}],
                "next_page_token":"old","next_page_token":"next"}}"#
        );
        let page: Value = serde_json::from_str(&raw).unwrap();
        let mut logs = Vec::new();
        assert_eq!(
            append_call_log_page(&page, &mut logs).as_deref(),
            Some("next")
        );
        assert_eq!(
            logs,
            vec![CallLog {
                id: Some("id".into()),
                call_id: Some("call_id".into()),
                direction: Some("direction".into()),
                result: Some("result".into()),
                date_time: Some("date_time".into()),
                start_time: Some("start_time".into()),
                user_id: Some("user_id".into()),
                path: Some("path".into()),
                callee_number: Some("callee_number".into()),
                callee_did_number: Some("callee_did_number".into()),
                duration_ms: None,
            }]
        );

        let page = serde_json::from_str(
            r#"{"call_logs":[{"id":"discarded"}],"call_logs":false,
                "next_page_token":"next","next_page_token":42}"#,
        )
        .unwrap();
        let mut logs = Vec::new();
        assert_eq!(append_call_log_page(&page, &mut logs), None);
        assert!(logs.is_empty());
    }

    #[test]
    fn every_non_string_field_is_none() {
        for value in [
            json!(42),
            json!(1.5),
            json!(true),
            json!(["text"]),
            json!({"nested":"text"}),
            Value::Null,
        ] {
            let row: serde_json::Map<String, Value> = LOG_FIELDS
                .iter()
                .map(|key| (key.to_string(), value.clone()))
                .collect();
            let page = json!({"call_logs": [row], "next_page_token": value});
            let mut logs = Vec::new();
            assert_eq!(append_call_log_page(&page, &mut logs), None, "{page}");
            assert_eq!(logs, vec![CallLog::default()], "{page}");
        }
    }

    fn invalid_unused_pages() -> Vec<String> {
        let deep = format!("{}0{}", "[".repeat(150), "]".repeat(150));
        ["1e400", r#""\uD800""#, deep.as_str()]
            .into_iter()
            .flat_map(|value| {
                [
                    format!(r#"{{"call_logs":[],"unused":{value}}}"#),
                    format!(r#"{{"call_logs":[{{"id":"L1","unused":{value}}}]}}"#),
                ]
            })
            .collect()
    }

    #[test]
    fn invalid_unused_values_fail_page_parsing() {
        for raw in invalid_unused_pages() {
            let error = serde_json::from_str::<Value>(&raw).unwrap_err();
            assert_eq!(
                error.classify(),
                serde_json::error::Category::Syntax,
                "{raw}"
            );
        }
    }

    #[tokio::test]
    async fn get_json_rejects_invalid_unused_values_as_body_errors() {
        let bodies = invalid_unused_pages();
        let mut app = axum::Router::new();
        for (i, body) in bodies.iter().enumerate() {
            let body = body.clone();
            app = app.route(
                &format!("/{i}"),
                axum::routing::get(move || async move { body }),
            );
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = ZoomClient {
            account_id: String::new(),
            client_id: String::new(),
            client_secret: String::new(),
            http: reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap(),
            token: tokio::sync::Mutex::new(Some(Token {
                value: "test-token".into(),
                until: Instant::now() + Duration::from_secs(60),
            })),
            history: tokio::sync::Mutex::new(HashMap::new()),
            callers: tokio::sync::Mutex::new(HashMap::new()),
            asr: None,
            asr_cache: tokio::sync::Mutex::new(HashMap::new()),
        };
        for (i, raw) in bodies.iter().enumerate() {
            assert_eq!(
                client.get_json(&format!("http://{address}/{i}")).await,
                Err(ZoomError::Transient("body".into())),
                "{raw}"
            );
        }
        server.abort();
    }

    fn ms(s: &str) -> i64 {
        DateTime::parse_from_rfc3339(s).unwrap().timestamp_millis()
    }

    #[test]
    fn numbers_match_on_the_last_nine_digits() {
        assert_eq!(
            normalize_number("+81 3-1234-5678").as_deref(),
            Some("312345678")
        );
        assert_eq!(
            normalize_number("03-1234-5678").as_deref(),
            Some("312345678")
        );
        assert_eq!(
            normalize_number("+819012345678").as_deref(),
            Some("012345678")
        );
        assert_eq!(
            normalize_number("090-1234-5678").as_deref(),
            Some("012345678")
        );
        assert_eq!(normalize_number("1234"), None);
        assert_eq!(normalize_number(""), None);
    }

    #[test]
    fn history_entries_skip_inbound_and_incomplete() {
        let v = json!({"call_logs": [
            {"id": "L1", "call_path_id": "P1", "direction": "outbound",
             "callee_did_number": "+81312345678", "start_time": "2026-10-15T01:00:05Z"},
            {"id": "L2", "direction": "inbound", "callee_number": "+81312345678",
             "start_time": "2026-10-15T01:00:05Z"},
            {"id": "L3", "callee_number": "", "start_time": "2026-10-15T01:00:05Z"},
            {"id": "L4", "callee_number": "0312345678"},
            {"call_path_id": "P5", "callee_number": "0398765432", "start_time": "2026-10-15T02:00:00Z"},
        ]});
        let e = history_entries(&v);
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].ids, vec!["L1", "P1"]);
        assert_eq!(e[0].number9, "312345678");
        assert_eq!(e[0].start_ms, ms("2026-10-15T01:00:05Z"));
        assert_eq!(e[1].ids, vec!["P5"]);
        assert!(history_entries(&json!({})).is_empty());
    }

    #[test]
    fn pick_match_takes_the_closest_within_sixty_seconds() {
        let e = |id: &str, n: &str, t: &str| HistoryEntry {
            ids: vec![id.into()],
            number9: n.into(),
            start_ms: ms(t),
        };
        let list = vec![
            e("far", "312345678", "2026-10-15T01:01:01Z"),
            e("near2", "312345678", "2026-10-15T01:00:50Z"),
            e("near1", "312345678", "2026-10-15T01:00:04Z"),
            e("other", "399999999", "2026-10-15T01:00:00Z"),
        ];
        let at = ms("2026-10-15T01:00:00Z");
        // 差 4 秒が最も近い。61 秒差は窓の外、別の番号は除く
        assert_eq!(pick_match(&list, "312345678", at).unwrap().ids[0], "near1");
        assert_eq!(
            pick_match(&list[..1], "312345678", at),
            None,
            "61 秒差は別の電話"
        );
        assert_eq!(pick_match(&list, "311111111", at), None);
        // ちょうど 60 秒は含む
        let edge = vec![e("edge", "312345678", "2026-10-15T01:01:00Z")];
        assert_eq!(pick_match(&edge, "312345678", at).unwrap().ids[0], "edge");
    }

    #[test]
    fn caller_is_the_zoom_user_of_the_closest_outbound_log() {
        let users: HashMap<String, String> = [
            ("U1".to_string(), "kono@x".to_string()),
            ("U2".to_string(), "otsuno@x".to_string()),
        ]
        .into();
        let pages = vec![
            json!({"call_logs": [
                {"direction": "outbound", "user_id": "U1", "callee_number": "+81312345678",
                 "date_time": "2026-10-15T01:00:05Z"},
                {"direction": "inbound", "user_id": "U2", "callee_number": "+81312345678",
                 "date_time": "2026-10-15T01:00:00Z"},
                {"direction": "outbound", "user_id": "GONE", "callee_number": "0399999999",
                 "date_time": "2026-10-15T01:00:00Z"},
            ]}),
            json!({"call_logs": [
                {"direction": "outbound", "user_id": "U2", "callee_number": "03-1234-5678",
                 "date_time": "2026-10-15T01:02:30Z"},
            ]}),
        ];
        let e = caller_entries(&logs_from_json_pages(&pages), &users);
        // 着信と、メールが分からない人は除く
        assert_eq!(e.len(), 2);
        let at = ms("2026-10-15T01:00:00Z");
        // 5 秒差の甲野さんが、150 秒差の乙野さんより近い
        assert_eq!(pick_caller(&e, "312345678", at), Some("kono@x"));
        // 3 分を超えたら別の電話
        assert_eq!(
            pick_caller(&e[1..], "312345678", ms("2026-10-15T00:59:29Z")),
            None
        );
        assert_eq!(
            pick_caller(&e[1..], "312345678", ms("2026-10-15T00:59:30Z")),
            Some("otsuno@x")
        );
        assert_eq!(pick_caller(&e, "311111111", at), None);
    }

    #[test]
    fn recording_id_comes_from_the_call_queue_element() {
        let v = json!({"call_elements": [
            {"caller_ext_type": "user", "recording_id": "USER_REC"},
            {"caller_ext_type": "call_queue", "recording_id": "CQ_REC"},
        ]});
        assert_eq!(recording_id_from(&v).as_deref(), Some("CQ_REC"));
        // Call Queue の要素に無ければ、録音のある他の要素
        let v2 = json!({"call_elements": [
            {"caller_ext_type": "call_queue"},
            {"caller_ext_type": "user", "recording_id": "USER_REC"},
        ]});
        assert_eq!(recording_id_from(&v2).as_deref(), Some("USER_REC"));
        assert_eq!(
            recording_id_from(&json!({"call_elements": [{"caller_ext_type": "call_queue"}]})),
            None
        );
        assert_eq!(recording_id_from(&json!({})), None);
    }
}
