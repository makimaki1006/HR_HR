//! 土台の止まりの見張りの心拍の口 (2-14)。
//!
//! GAS の各処理の最後が「動いた」ことを 1 行だけ送るための口。**受け取るだけ**
//! (こちらから GAS へ何かを書く・返す値は `{"ok": true}` だけ)。
//!
//! 決まり:
//!
//! - 鍵が無ければ開かない。鍵は `FLOW_HEARTBEAT_TOKEN`。`X-Api-Token` か `Authorization: Bearer` の
//!   完全一致で比べる (比べ方は `job_gen::handlers::jobgen_auth_middleware` と同じ)
//! - 受け取るのは名前と時刻だけ。**知らない名前・未来の時刻・大きい本文・ほかの欄は断る**
//! - 記録はプロセス内だけ (単一インスタンス前提)。再起動すると消える
//! - 鍵の値・受け取った本文は、ログにもエラーの文にも出さない
//!

use std::collections::BTreeMap;
use std::sync::Mutex;

use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration, FixedOffset, Utc};
use serde::Deserialize;
use serde_json::json;

/// 心拍の口の鍵 (未設定なら口は開かない)。
pub const ENV_TOKEN: &str = "FLOW_HEARTBEAT_TOKEN";
/// 受け付ける心拍の名前 (カンマ区切り)。空なら全部「知らない名前」として断る。
/// `名前:時間` と書くと、その時間より長く心拍が無ければ「止まっている」とする (無ければ [`DEFAULT_MAX_HOURS`])
pub const ENV_NAMES: &str = "FLOW_WATCH_HEARTBEAT_NAMES";
/// 心拍がこれより長く空いたら「止まっている」とする既定 (時間。毎日 1 回の処理を思って 26 時間。仮の値)
pub const DEFAULT_MAX_HOURS: u32 = 26;
/// 本文の上限 (バイト)。名前と時刻だけなので小さい本文しか要らない
pub const BODY_LIMIT: usize = 1024;
/// 未来とみなさないずれ (秒)。GAS の時計が少しずれても止めない (仮の値)
pub const FUTURE_TOLERANCE_SECS: i64 = 300;
/// 名前の長さの上限 (字)
const NAME_MAX: usize = 64;

/// 受け取る本文。名前と時刻だけ (ほかの欄は受け付けない)。
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    name: String,
    at: String,
}

static BEATS: Mutex<BTreeMap<String, DateTime<FixedOffset>>> = Mutex::new(BTreeMap::new());
static STARTED: std::sync::OnceLock<DateTime<FixedOffset>> = std::sync::OnceLock::new();

/// この起動の時刻を覚える (ルーターを作るときに 1 回呼ぶ)。心拍の記録は再起動で消えるので、
/// 「起動してから一度も心拍が無い」を見分けるのに使う
pub fn mark_started() {
    let _ = started_at();
}

/// この起動の時刻 (覚えていなければ今)
pub fn started_at() -> DateTime<FixedOffset> {
    *STARTED.get_or_init(|| Utc::now().fixed_offset())
}

/// 設定の名前と、止まっているとみなす時間 (`名前:時間`。時間が無い・読めなければ [`DEFAULT_MAX_HOURS`])
pub fn configured(get: &dyn Fn(&str) -> Option<String>) -> Vec<(String, u32)> {
    let mut out: Vec<(String, u32)> = Vec::new();
    for item in get(ENV_NAMES).unwrap_or_default().split(',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        let (name, hours) = match item.rsplit_once(':') {
            Some((n, h)) => (
                n.trim(),
                h.trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|h| (1..=24 * 31).contains(h))
                    .unwrap_or(DEFAULT_MAX_HOURS),
            ),
            None => (item, DEFAULT_MAX_HOURS),
        };
        if !name.is_empty() && !out.iter().any(|(n, _)| n == name) {
            out.push((name.to_string(), hours));
        }
    }
    out
}

/// 設定で受け付ける心拍の名前 (空なら設定が無い)。
pub fn known_names() -> Vec<String> {
    configured(&|k| std::env::var(k).ok())
        .into_iter()
        .map(|(n, _)| n)
        .collect()
}

/// 記録された心拍 (名前 → 最後に動いた時刻)。名前の順
pub fn snapshot() -> Vec<(String, DateTime<FixedOffset>)> {
    let g = BEATS.lock().unwrap_or_else(|p| p.into_inner());
    g.iter().map(|(k, v)| (k.clone(), *v)).collect()
}

/// 記録する (同じ名前なら新しい時刻に差し替える)。
pub fn record(name: &str, at: DateTime<FixedOffset>) {
    let mut g = BEATS.lock().unwrap_or_else(|p| p.into_inner());
    g.insert(name.to_string(), at);
}

/// 鍵が合うか。`expected` が空なら、鍵が無いので開かない。
fn key_matches(expected: &str, headers: &HeaderMap) -> bool {
    if expected.is_empty() {
        return false;
    }
    let provided = headers
        .get("x-api-token")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or_else(|| {
            headers
                .get(axum::http::header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.strip_prefix("Bearer "))
                .map(str::to_string)
        });
    provided.as_deref() == Some(expected)
}

/// 受け取った本文を確かめる。通れば (名前, 時刻)。理由は値を含まない文だけ
fn validate(
    body: &Body,
    names: &[String],
    now: DateTime<Utc>,
) -> Result<(String, DateTime<FixedOffset>), &'static str> {
    let name = body.name.trim();
    if name.is_empty() || name.chars().count() > NAME_MAX {
        return Err("名前が空か、長すぎます");
    }
    if !names.iter().any(|n| n == name) {
        return Err("知らない名前です");
    }
    let at = DateTime::parse_from_rfc3339(body.at.trim())
        .map_err(|_| "時刻の形が違います（RFC 3339 で送ってください）")?;
    if at > now + Duration::seconds(FUTURE_TOLERANCE_SECS) {
        return Err("未来の時刻です");
    }
    Ok((name.to_string(), at))
}

fn bad_request(why: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": "bad_request", "message": why })),
    )
        .into_response()
}

/// `POST /api/flow/heartbeat`。鍵・本文の形・名前・時刻を確かめて記録する。
///
/// - 鍵が無い (`FLOW_HEARTBEAT_TOKEN` 未設定) ときは、口を開かない (404)
/// - 鍵が合わないときは 401
/// - 本文の形・名前・時刻が違うときは 400
/// - 大きい本文は、ルートに付けた上限で 413
pub async fn post(headers: HeaderMap, body: Bytes) -> Response {
    let expected = std::env::var(ENV_TOKEN).unwrap_or_default();
    let expected = expected.trim();
    if expected.is_empty() {
        // 鍵が無ければ口は開かない (存在しないかのように返す)
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "not_found" }))).into_response();
    }
    if !key_matches(expected, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        )
            .into_response();
    }
    let Ok(parsed) = serde_json::from_slice::<Body>(&body) else {
        return bad_request("名前と時刻だけを送ってください");
    };
    let names = known_names();
    match validate(&parsed, &names, Utc::now()) {
        Ok((name, at)) => {
            record(&name, at);
            tracing::info!(name = %name, "土台の止まりの見張り: 心拍を受け取りました");
            (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
        }
        Err(why) => bad_request(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(name: &str, at: &str) -> Body {
        Body {
            name: name.to_string(),
            at: at.to_string(),
        }
    }

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-30T00:00:00+09:00")
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn 本文は名前と時刻だけ() {
        // ほかの欄がある本文は読めない (形が違います)
        assert!(
            serde_json::from_str::<Body>(r#"{"name":"a","at":"2026-12-30T00:00:00+09:00"}"#)
                .is_ok()
        );
        assert!(serde_json::from_str::<Body>(
            r#"{"name":"a","at":"2026-12-30T00:00:00+09:00","x":1}"#
        )
        .is_err());
        assert!(serde_json::from_str::<Body>(r#"{"name":"a"}"#).is_err());
        assert!(serde_json::from_str::<Body>(r#"{"at":"2026-12-30T00:00:00+09:00"}"#).is_err());
        assert!(serde_json::from_str::<Body>("not json").is_err());
    }

    #[test]
    fn 知らない名前は断る() {
        let names = vec!["gas.applicant_slack".to_string()];
        assert_eq!(
            validate(
                &body("gas.other", "2026-12-30T00:00:00+09:00"),
                &names,
                now()
            ),
            Err("知らない名前です")
        );
        // 設定が空なら全部断る (設定が無くて見張れていない)
        assert_eq!(
            validate(
                &body("gas.applicant_slack", "2026-12-30T00:00:00+09:00"),
                &[],
                now()
            ),
            Err("知らない名前です")
        );
        // 空の名前・長すぎる名前も断る
        assert!(validate(&body("  ", "2026-12-30T00:00:00+09:00"), &names, now()).is_err());
        let long = "x".repeat(NAME_MAX + 1);
        assert!(validate(
            &body(&long, "2026-12-30T00:00:00+09:00"),
            &[long.clone()],
            now()
        )
        .is_err());
    }

    #[test]
    fn 未来の時刻は断る() {
        let names = vec!["gas.applicant_slack".to_string()];
        // 5 分先のずれは許す (仮)
        assert!(validate(
            &body("gas.applicant_slack", "2026-12-30T00:04:00+09:00"),
            &names,
            now()
        )
        .is_ok());
        // 1 時間先は未来
        assert_eq!(
            validate(
                &body("gas.applicant_slack", "2026-12-30T01:00:00+09:00"),
                &names,
                now()
            ),
            Err("未来の時刻です")
        );
        // 形が違う時刻
        assert_eq!(
            validate(&body("gas.applicant_slack", "2026-12-30"), &names, now()),
            Err("時刻の形が違います（RFC 3339 で送ってください）")
        );
    }

    #[test]
    fn 名前と止まっているとみなす時間を読む() {
        let get =
            |k: &str| (k == ENV_NAMES).then(|| " gas.a:2 , gas.b ,gas.c:x,, gas.a:5".to_string());
        assert_eq!(
            configured(&get),
            vec![
                ("gas.a".to_string(), 2),
                ("gas.b".to_string(), DEFAULT_MAX_HOURS),
                ("gas.c".to_string(), DEFAULT_MAX_HOURS),
            ]
        );
        assert!(configured(&|_| None).is_empty());
    }

    #[test]
    fn 鍵はヘッダで比べる() {
        use axum::http::HeaderValue;
        let mut h = HeaderMap::new();
        // 鍵が無い (空) なら開かない
        assert!(!key_matches("", &h));
        h.insert("x-api-token", HeaderValue::from_static("secret"));
        assert!(key_matches("secret", &h));
        assert!(!key_matches("other", &h));
        let mut h2 = HeaderMap::new();
        h2.insert("authorization", HeaderValue::from_static("Bearer secret"));
        assert!(key_matches("secret", &h2));
        let mut h3 = HeaderMap::new();
        h3.insert("authorization", HeaderValue::from_static("secret"));
        assert!(!key_matches("secret", &h3));
    }
}
