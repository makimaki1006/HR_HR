//! 会議の録画の読み取り (GAS の `Zoom.gs`)。Server-to-Server OAuth (`ZOOM_ACCOUNT_ID` ほか、トークの振り返りと同じ鍵)。
//! 応答の状態と本文をそのまま返し、扱い (処理中の 404・権限なし など) は呼び出し側で決める。

use std::time::{Duration, Instant};

use chrono::{DateTime, FixedOffset, TimeZone, Utc};
use serde_json::Value;
use tokio::sync::Mutex;

const API: &str = "https://api.zoom.us/v2";
const MAX_PAGES: usize = 50;
/// 録画詳細の 404 のうち「Zoom がまだ処理中」の code
pub const CODE_PROCESSING: i64 = 3301;
const MIN_MINUTES_EXTERNAL: i64 = 5;
const NOSHOW_MAX_MINUTES: i64 = 5;
const INTERNAL_DOMAINS: &[&str] = &["f-a-c.co.jp", "cyxen.co.jp"];
const INTERNAL_TOPIC: &[&str] = &[
    "ロープレ",
    "ロールプレイ",
    "パーソナルミーティング",
    "1on1",
    "1 on 1",
    "面談",
    "定例会議",
    "全体会",
    "朝礼",
    "研修",
    "勉強会",
    "引継ぎ",
    "引き継ぎ",
    "MTG練習",
];

#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub body: Value,
}

pub struct Zoom {
    account_id: String,
    client_id: String,
    client_secret: String,
    http: reqwest::Client,
    api: String,
    token: Mutex<Option<(String, Instant)>>,
}

impl Zoom {
    pub fn from_env() -> Option<Self> {
        let get = |k: &str| {
            std::env::var(k)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        Some(Self {
            account_id: get("ZOOM_ACCOUNT_ID")?,
            client_id: get("ZOOM_CLIENT_ID")?,
            client_secret: get("ZOOM_CLIENT_SECRET")?,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(120))
                .build()
                .ok()?,
            api: API.to_string(),
            token: Mutex::new(None),
        })
    }

    /// 偽の Zoom につなぐ (トークンは取得済みにする)
    #[cfg(test)]
    pub fn for_test(api: &str) -> Self {
        Self {
            account_id: String::new(),
            client_id: String::new(),
            client_secret: String::new(),
            http: reqwest::Client::new(),
            api: api.to_string(),
            token: Mutex::new(Some((
                "test".into(),
                Instant::now() + Duration::from_secs(3600),
            ))),
        }
    }

    async fn bearer(&self) -> Result<String, String> {
        let mut g = self.token.lock().await;
        if let Some((t, until)) = g.as_ref() {
            if Instant::now() < *until {
                return Ok(t.clone());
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
            .map_err(|e| format!("Zoom OAuth: {}", e.without_url()))?;
        if !r.status().is_success() {
            return Err(format!("Zoom OAuth {}", r.status().as_u16()));
        }
        let v: Value = r.json().await.map_err(|_| "Zoom OAuth body".to_string())?;
        let t = v
            .get("access_token")
            .and_then(Value::as_str)
            .ok_or("Zoom access_token 取得失敗")?
            .to_string();
        // GAS と同じく 50 分で取り直す
        *g = Some((t.clone(), Instant::now() + Duration::from_secs(50 * 60)));
        Ok(t)
    }

    /// GET を最大 4 回 (通信例外・429・5xx は待って再試行)。全部だめなら None (`zgetZoom_`)
    pub async fn get(&self, path: &str, params: &[(&str, String)]) -> Option<Reply> {
        let url = if path.starts_with("http") {
            path.to_string()
        } else {
            format!("{}{path}", self.api)
        };
        let tok = self.bearer().await.ok()?;
        let mut last: Option<Reply> = None;
        for i in 0..4u32 {
            let resp = self
                .http
                .get(&url)
                .query(params)
                .bearer_auth(&tok)
                .send()
                .await;
            let r = match resp {
                Ok(r) => r,
                Err(_) => {
                    tokio::time::sleep(Duration::from_secs(1 << i)).await;
                    continue;
                }
            };
            let status = r.status().as_u16();
            if status == 429 {
                let wait = r
                    .headers()
                    .get("Retry-After")
                    .and_then(|h| h.to_str().ok())
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(1 << i);
                last = Some(Reply {
                    status,
                    body: Value::Null,
                });
                tokio::time::sleep(Duration::from_secs(wait.min(60))).await;
                continue;
            }
            if status >= 500 {
                last = Some(Reply {
                    status,
                    body: Value::Null,
                });
                tokio::time::sleep(Duration::from_secs(1 << i)).await;
                continue;
            }
            let bytes = crate::mem_watch::read_body(crate::mem_watch::Peer::Zoom, r)
                .await
                .ok()?;
            let body = serde_json::from_slice::<Value>(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
            return Some(Reply { status, body });
        }
        last
    }

    /// 有効なユーザー全員 (ページ送り。進まなければ止める)
    pub async fn users(&self) -> Vec<Value> {
        let mut out = Vec::new();
        let mut next: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut p = vec![
                ("page_size", "300".to_string()),
                ("status", "active".to_string()),
            ];
            if let Some(t) = &next {
                p.push(("next_page_token", t.clone()));
            }
            let Some(r) = self.get("/users", &p).await.filter(|r| r.status == 200) else {
                break;
            };
            out.extend(
                r.body
                    .get("users")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default(),
            );
            let t = r
                .body
                .get("next_page_token")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if t.is_empty() || Some(&t) == next.as_ref() {
                break;
            }
            next = Some(t);
        }
        out
    }

    /// ユーザーの録画一覧 (`/users/{id}/recordings?from&to`)。取れなければ Err(理由)
    pub async fn user_recordings(
        &self,
        user_id: &str,
        from: &str,
        to: &str,
    ) -> Result<Vec<Value>, String> {
        let mut out = Vec::new();
        let mut next: Option<String> = None;
        let path = format!("/users/{}/recordings", urlencoding::encode(user_id));
        for _ in 0..MAX_PAGES {
            let mut p = vec![
                ("from", from.to_string()),
                ("to", to.to_string()),
                ("page_size", "300".to_string()),
            ];
            if let Some(t) = &next {
                p.push(("next_page_token", t.clone()));
            }
            match self.get(&path, &p).await {
                Some(r) if r.status == 200 => {
                    out.extend(
                        r.body
                            .get("meetings")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default(),
                    );
                    let t = r
                        .body
                        .get("next_page_token")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if t.is_empty() || Some(&t) == next.as_ref() {
                        break;
                    }
                    next = Some(t);
                }
                Some(r) => {
                    let b = match &r.body {
                        Value::String(s) => s.clone(),
                        v => v.to_string(),
                    };
                    return Err(format!(
                        "HTTP {} {}",
                        r.status,
                        b.chars().take(150).collect::<String>()
                    ));
                }
                None => return Err("HTTP 応答なし".into()),
            }
        }
        Ok(out)
    }

    /// 参加者 (名前 + 小文字のメール)。名前とメールで重複を除く。取れなかった分は空のまま続ける
    pub async fn participants(&self, uuid: &str) -> Vec<(String, String)> {
        let mut ps: Vec<(String, String)> = Vec::new();
        let mut next: Option<String> = None;
        let path = format!("/past_meetings/{}/participants", encode_uuid(uuid));
        for _ in 0..MAX_PAGES {
            let mut p = vec![("page_size", "300".to_string())];
            if let Some(t) = &next {
                p.push(("next_page_token", t.clone()));
            }
            let Some(r) = self.get(&path, &p).await.filter(|r| r.status == 200) else {
                break;
            };
            for x in r
                .body
                .get("participants")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
            {
                let name = x
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let email = x
                    .get("user_email")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_lowercase();
                if !ps.iter().any(|(n, e)| *n == name && *e == email) {
                    ps.push((name, email));
                }
            }
            let t = r
                .body
                .get("next_page_token")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if t.is_empty() || Some(&t) == next.as_ref() {
                break;
            }
            next = Some(t);
        }
        ps
    }

    /// 文字起こし (VTT をテキストにしたもの) と状態
    pub async fn transcript(&self, files: &[Value]) -> (Option<String>, String) {
        let (vtt, state) = self.transcript_vtt(files).await;
        (vtt.map(|t| vtt_to_text(&t)), state)
    }

    /// 文字起こしの VTT をそのまま (発言の時刻と話し手を残す) と状態
    pub async fn transcript_vtt(&self, files: &[Value]) -> (Option<String>, String) {
        let ft = |f: &Value, k: &str| f.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let tf = files
            .iter()
            .find(|f| {
                ft(f, "file_type") == "TRANSCRIPT" || ft(f, "recording_type") == "audio_transcript"
            })
            .or_else(|| files.iter().find(|f| ft(f, "file_type") == "CC"));
        let Some(tf) = tf else {
            return (None, "TRANSCRIPTファイルなし".into());
        };
        let url = ft(tf, "download_url");
        if url.is_empty() {
            return (None, "download_url空".into());
        }
        let Ok(tok) = self.bearer().await else {
            return (None, "DL失敗 http=トークン".into());
        };
        let r1 = self
            .http
            .get(&url)
            .query(&[("access_token", tok.as_str())])
            .send()
            .await;
        let mut code = 0u16;
        if let Ok(r) = r1 {
            code = r.status().as_u16();
            if code == 200 {
                if let Ok(b) = crate::mem_watch::read_body(crate::mem_watch::Peer::Zoom, r).await {
                    let t = String::from_utf8_lossy(&b).into_owned();
                    if !t.is_empty() {
                        return (Some(t), "ok".into());
                    }
                }
            }
        }
        if let Ok(r) = self.http.get(&url).bearer_auth(&tok).send().await {
            if r.status().as_u16() == 200 {
                if let Ok(b) = crate::mem_watch::read_body(crate::mem_watch::Peer::Zoom, r).await {
                    let t = String::from_utf8_lossy(&b).into_owned();
                    if !t.is_empty() {
                        return (Some(t), "ok".into());
                    }
                }
            }
        }
        (None, format!("DL失敗 http={code}"))
    }
}

/// UUID が `/` で始まる・`//` を含む・`+` を含むなら二重に URL エンコード
pub fn encode_uuid(u: &str) -> String {
    if u.starts_with('/') || u.contains("//") || u.contains('+') {
        urlencoding::encode(&urlencoding::encode(u)).into_owned()
    } else {
        urlencoding::encode(u).into_owned()
    }
}

pub fn is_processing_404(r: &Option<Reply>) -> bool {
    match r {
        Some(r) if r.status == 404 => {
            let b = match &r.body {
                Value::String(s) => serde_json::from_str::<Value>(s).unwrap_or(Value::Null),
                v => v.clone(),
            };
            b.get("code")
                .and_then(|c| c.as_i64().or_else(|| c.as_str()?.parse().ok()))
                == Some(CODE_PROCESSING)
        }
        _ => false,
    }
}

/// 一覧の録画がまだ処理中か (processing があり completed が1つも無い)
pub fn listing_still_processing(m: &Value) -> bool {
    let files = m
        .get("recording_files")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut processing = false;
    for f in &files {
        match f.get("status").and_then(Value::as_str).unwrap_or("") {
            "completed" => return false,
            "processing" => processing = true,
            _ => {}
        }
    }
    processing
}

pub fn error_text(r: &Option<Reply>) -> String {
    let Some(r) = r else {
        return "応答なし".into();
    };
    let mut s = format!("HTTP {}", r.status);
    let b = match &r.body {
        Value::String(t) => serde_json::from_str::<Value>(t).unwrap_or(Value::Null),
        v => v.clone(),
    };
    if b.get("code").is_some() || b.get("message").is_some() {
        let code = b
            .get("code")
            .map(|c| c.to_string().trim_matches('"').to_string())
            .unwrap_or("-".into());
        let msg: String = b
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .take(120)
            .collect();
        s += &format!(" code {code}: {msg}");
    }
    s
}

pub fn vtt_to_text(vtt: &str) -> String {
    vtt.lines()
        .map(str::trim)
        .filter(|s| {
            !s.is_empty()
                && *s != "WEBVTT"
                && !s.contains("-->")
                && !s.chars().all(|c| c.is_ascii_digit())
                && !s.starts_with("NOTE")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn is_internal(email: &str) -> bool {
    let e = email.to_lowercase();
    !e.is_empty()
        && INTERNAL_DOMAINS
            .iter()
            .any(|d| e.ends_with(&format!("@{d}")))
}

/// 社外商談か (`classifyMeetingZoom_`)。(種類, 理由)
pub fn classify(topic: &str, duration: i64, participants: &[(String, String)]) -> (String, String) {
    let n_internal = participants.iter().filter(|(_, e)| is_internal(e)).count();
    let n_guest = participants.len() - n_internal;
    let n_total = participants.len();
    if n_guest > 0 && duration >= MIN_MINUTES_EXTERNAL {
        return (
            "社外商談".into(),
            format!("社外ゲスト{n_guest}名/{duration}分"),
        );
    }
    if n_guest > 0 {
        return (
            "社外(短時間)".into(),
            format!("社外ゲスト{n_guest}名だが{duration}分"),
        );
    }
    if n_total <= 1 && duration < NOSHOW_MAX_MINUTES {
        return (
            "不成立".into(),
            format!("参加者{n_total}名/{duration}分(相手不在の可能性)"),
        );
    }
    let lower = topic.to_lowercase();
    if INTERNAL_TOPIC
        .iter()
        .any(|w| lower.contains(&w.to_lowercase()))
    {
        return ("社内MTG".into(), "全員社内+トピック語彙".into());
    }
    if n_total == 0 {
        return ("不明".into(), "参加者情報が取得できず".into());
    }
    ("社内MTG".into(), format!("全員社内({n_internal}名)"))
}

fn jst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).unwrap()
}

/// ISO → "YYYY-MM-DDTHH:MM" (JST)。読めなければ元の文字列 (`toJstDayZoom_`)
pub fn to_jst_minute(iso: &str) -> String {
    match DateTime::parse_from_rfc3339(iso) {
        Ok(d) => d.with_timezone(&jst()).format("%Y-%m-%dT%H:%M").to_string(),
        Err(_) => iso.to_string(),
    }
}

/// "YYYY-MM-DD[THH:MM[:SS]]" を JST として UTC にした時刻 (`jstMsZoom_`)
pub fn jst_to_utc(s: &str) -> Option<DateTime<Utc>> {
    let date = chrono::NaiveDate::parse_from_str(s.get(..10)?, "%Y-%m-%d").ok()?;
    let rest = s.get(10..).unwrap_or("");
    let mut hms = [0u32; 3];
    if let Some(r) = rest.strip_prefix(['T', ' ']) {
        for (i, part) in r.split(':').take(3).enumerate() {
            let d: String = part.chars().take(2).collect();
            if d.len() != 2 {
                break;
            }
            hms[i] = d.parse().ok()?;
        }
    }
    let naive = date.and_hms_opt(hms[0], hms[1], hms[2])?;
    jst()
        .from_local_datetime(&naive)
        .single()
        .map(|d| d.with_timezone(&Utc))
}

/// JST の日付 (YYYY-MM-DD)。`days` 日ずらす
pub fn jst_day(now: DateTime<Utc>, days: i64) -> String {
    (now + chrono::Duration::days(days))
        .with_timezone(&jst())
        .format("%Y-%m-%d")
        .to_string()
}

/// 状態シートの日時の値を "YYYY-MM-DDTHH:MM" にそろえる (`toQueueTimeStr_`)
pub fn queue_time(v: &str) -> String {
    let t = v.trim();
    if t.is_empty() {
        return String::new();
    }
    let re_ok = t.len() >= 10
        && t.as_bytes()[4] == b'-'
        && t.as_bytes()[7] == b'-'
        && t[..4].bytes().all(|b| b.is_ascii_digit());
    if re_ok {
        return t.replacen(' ', "T", 1);
    }
    // シートの表示形式 (2026/11/01 10:00 など)
    for f in ["%Y/%m/%d %H:%M:%S", "%Y/%m/%d %H:%M", "%Y/%m/%d"] {
        if let Ok(d) = chrono::NaiveDateTime::parse_from_str(t, f) {
            return d.format("%Y-%m-%dT%H:%M").to_string();
        }
        if let Ok(d) = chrono::NaiveDate::parse_from_str(t, f) {
            return d.format("%Y-%m-%dT00:00").to_string();
        }
    }
    t.to_string()
}
