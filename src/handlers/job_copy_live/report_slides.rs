//! 報告書を Google スライドに出す（2026-12-08・12-09 ユーザー決定: 出力は Google スライド、作り方は B =
//! 文字と表はスライドの部品、図だけ画像）。
//!
//! 流れ（許可を保存しない。押すたびに Google の許可画面を通す。2 回目以降は確認なしで戻ってくる）:
//! 1. 画面がスライドの組み立て（Slides API の batchUpdate の要求）と図の画像を `POST /start` に送る。
//!    サーバーはプロセスの中に 10 分だけ持ち、Google の許可の URL を返す。
//! 2. Google から `GET /callback` に戻る。HR_HR のログインの Cookie は Strict で届かないので、
//!    1 回だけ使える state（Lax の Cookie と一致）と ID token で、出力を始めた本人かを確かめる。
//! 3. 本人の Google ドライブに新しいスライドを作り（drive.file: このアプリが作ったファイルだけを触れる）、
//!    組み立てを流し込んで、そのスライドを開く。図は `GET /image/{token}` から Google が取りに来る
//!    （推測できない 1 回限りの URL、10 分で消える）。
//!
//! Google の設定（クライアント・鍵の暗号化の鍵）は CRM のメールの許可と同じものを使う。新しい表・保存先は作らない。
//! 単一インスタンス前提（受付と画像はプロセスの中に持つ）。
use super::{authorized_user, Access, ReadError};
use crate::auth::google_oidc::LoginTx;
use crate::crm::email::{EmailConfig, EmailService};
use crate::AppState;
use axum::{
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Extension, Json, Router,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tower_sessions::{
    cookie::{Cookie, SameSite},
    Session,
};

pub(super) const CALLBACK: &str = "/api/job-copy/report/slides/callback";
const IMAGE_PATH: &str = "/api/job-copy/report/slides/image/";
const DEFAULT_REDIRECT: &str = "https://hr-hw.onrender.com/api/job-copy/report/slides/callback";
const TX_COOKIE: &str = "hrhr_slides_tx";
/// 本人のドライブの、このアプリが作ったファイルだけ（スライドを作って書き込むのに足りる最小の範囲）。
const SCOPE: &str = "https://www.googleapis.com/auth/drive.file";
const SLIDES_URL: &str = "https://slides.googleapis.com/v1/presentations";
const KEEP: Duration = Duration::from_secs(600);
const MAX_REQUESTS: usize = 4000;
const MAX_IMAGES: usize = 80;
const MAX_IMAGE_BYTES: usize = 2 * 1024 * 1024;
const MAX_BODY: usize = 40 * 1024 * 1024;
const MAX_JOBS: usize = 50;

/// 画面から受け付けてよい要求の種類（作ったスライドの中の部品を作る・整えるものだけ）。
const ALLOWED: &[&str] = &[
    "createSlide",
    "createShape",
    "createTable",
    "createImage",
    "createLine",
    "insertText",
    "updateTextStyle",
    "updateParagraphStyle",
    "createParagraphBullets",
    "updateShapeProperties",
    "updateLineProperties",
    "updatePageProperties",
    "updateTableCellProperties",
    "updateTableColumnProperties",
    "updateTableRowProperties",
    "updateTableBorderProperties",
    "mergeTableCells",
];

struct Job {
    login: LoginTx,
    operator: String,
    title: String,
    requests: Vec<Value>,
    images: HashMap<String, Vec<u8>>,
    created: Instant,
}

#[derive(Default)]
struct Store {
    jobs: Mutex<HashMap<String, Job>>,
    images: Mutex<HashMap<String, (Instant, Vec<u8>)>>,
}

fn store() -> &'static Store {
    static S: OnceLock<Store> = OnceLock::new();
    S.get_or_init(Store::default)
}

fn service() -> Option<&'static EmailService> {
    static S: OnceLock<Option<EmailService>> = OnceLock::new();
    S.get_or_init(|| {
        let redirect = std::env::var("REPORT_SLIDES_REDIRECT_URL")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_REDIRECT.to_string());
        let cfg = EmailConfig::from_env_with_redirect(Some(redirect), CALLBACK);
        if cfg.is_none() {
            tracing::warn!("[report-slides] Google の設定（CRM_EMAIL_TOKEN_KEY・Google のクライアント）がそろわないので、Google スライドには出せない");
        }
        cfg.map(EmailService::new)
    })
    .as_ref()
}

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/api/job-copy/report/slides/start",
            post(start).layer(DefaultBodyLimit::max(MAX_BODY)),
        )
        .route(CALLBACK, get(callback))
        .route("/api/job-copy/report/slides/image/{token}", get(image))
}

fn err(status: StatusCode, code: &'static str) -> ReadError {
    ReadError(status, code)
}

#[derive(Deserialize)]
struct StartBody {
    title: String,
    requests: Vec<Value>,
    #[serde(default)]
    images: HashMap<String, String>,
}

/// 要求の形を確かめる。許した種類だけ・画像はこの受付の画像だけを指す。
fn check_requests(
    requests: &[Value],
    images: &HashMap<String, Vec<u8>>,
) -> Result<(), &'static str> {
    if requests.is_empty() || requests.len() > MAX_REQUESTS {
        return Err("invalid_requests");
    }
    for request in requests {
        let Some(obj) = request.as_object() else {
            return Err("invalid_requests");
        };
        if obj.len() != 1 {
            return Err("invalid_requests");
        }
        let (kind, body) = obj.iter().next().ok_or("invalid_requests")?;
        if !ALLOWED.contains(&kind.as_str()) {
            return Err("request_not_allowed");
        }
        if kind == "createImage" {
            let url = body.get("url").and_then(Value::as_str).unwrap_or_default();
            let key = url.strip_prefix("image:").ok_or("invalid_image")?;
            if !images.contains_key(key) {
                return Err("invalid_image");
            }
        }
    }
    Ok(())
}

fn tx_cookie(value: &str, age: i64) -> HeaderValue {
    HeaderValue::from_str(
        &Cookie::build((TX_COOKIE, value.to_string()))
            .path(CALLBACK)
            .http_only(true)
            .same_site(SameSite::Lax)
            .secure(crate::config::is_production_env())
            .max_age(time::Duration::seconds(age))
            .build()
            .to_string(),
    )
    .unwrap_or_else(|_| HeaderValue::from_static(""))
}

async fn start(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    headers: HeaderMap,
    Json(body): Json<StartBody>,
) -> Result<Response, ReadError> {
    let operator = authorized_user(&state, &access, &session)
        .await?
        .to_lowercase();
    if headers
        .get("x-requested-with")
        .and_then(|v| v.to_str().ok())
        != Some("fetch")
    {
        return Err(err(StatusCode::FORBIDDEN, "csrf_required"));
    }
    let (Some(svc), Some(_)) = (service(), state.google_oidc.as_ref()) else {
        return Err(err(
            StatusCode::SERVICE_UNAVAILABLE,
            "slides_not_configured",
        ));
    };
    let title: String = body.title.trim().chars().take(200).collect();
    if title.is_empty() || body.images.len() > MAX_IMAGES {
        return Err(err(StatusCode::BAD_REQUEST, "invalid_requests"));
    }
    let mut images = HashMap::new();
    for (key, value) in body.images {
        let data = value
            .strip_prefix("data:image/png;base64,")
            .unwrap_or(&value);
        let bytes = STANDARD
            .decode(data)
            .map_err(|_| err(StatusCode::BAD_REQUEST, "invalid_image"))?;
        if bytes.len() > MAX_IMAGE_BYTES || !bytes.starts_with(b"\x89PNG") || key.len() > 40 {
            return Err(err(StatusCode::BAD_REQUEST, "invalid_image"));
        }
        images.insert(key, bytes);
    }
    check_requests(&body.requests, &images).map_err(|code| err(StatusCode::BAD_REQUEST, code))?;
    let login = LoginTx::generate();
    let tx = login.state.clone();
    let url = reqwest::Url::parse_with_params(
        &svc.cfg.authorization_url,
        &[
            ("response_type", "code"),
            ("client_id", svc.cfg.google.client_id.as_str()),
            ("redirect_uri", svc.cfg.redirect_url.as_str()),
            ("scope", &format!("openid email {SCOPE}")),
            ("include_granted_scopes", "true"),
            ("login_hint", operator.as_str()),
            ("hd", svc.cfg.google.hosted_domain.as_str()),
            ("state", tx.as_str()),
            ("nonce", login.nonce.as_str()),
            ("code_challenge", login.code_challenge().as_str()),
            ("code_challenge_method", "S256"),
        ],
    )
    .map_err(|_| err(StatusCode::SERVICE_UNAVAILABLE, "slides_not_configured"))?;
    {
        let mut jobs = store()
            .jobs
            .lock()
            .map_err(|_| err(StatusCode::SERVICE_UNAVAILABLE, "slides_busy"))?;
        jobs.retain(|_, job| job.created.elapsed() < KEEP);
        if jobs.len() >= MAX_JOBS {
            return Err(err(StatusCode::SERVICE_UNAVAILABLE, "slides_busy"));
        }
        jobs.insert(
            tx.clone(),
            Job {
                login,
                operator,
                title,
                requests: body.requests,
                images,
                created: Instant::now(),
            },
        );
    }
    let mut resp = (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"url": url.to_string()})),
    )
        .into_response();
    resp.headers_mut()
        .append(header::SET_COOKIE, tx_cookie(&tx, 600));
    Ok(resp)
}

#[derive(Deserialize)]
struct CallbackQuery {
    state: Option<String>,
    code: Option<String>,
    error: Option<String>,
}

fn page(status: StatusCode, message: &str) -> Response {
    let mut r = Html(format!(
        "<!doctype html><html lang=\"ja\"><meta charset=\"utf-8\"><title>Google スライドに出す</title><body style=\"font-family:sans-serif;padding:24px\"><p>{message}</p><p>このタブは閉じてかまいません。報告書の画面から、もう一度「Google スライドに出す」を押してください。</p></body></html>"
    ))
    .into_response();
    *r.status_mut() = status;
    r
}

fn take_job(state: &str, headers: &HeaderMap) -> Option<Job> {
    let cookie = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|v| v.trim().split_once('='))
        .find(|(name, _)| *name == TX_COOKIE)?
        .1;
    if state.is_empty() || state != cookie {
        return None;
    }
    store()
        .jobs
        .lock()
        .ok()?
        .remove(state)
        .filter(|job| job.created.elapsed() < KEEP)
}

async fn callback(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<CallbackQuery>,
) -> Response {
    let mut resp = callback_inner(&state, &headers, q).await;
    resp.headers_mut()
        .append(header::SET_COOKIE, tx_cookie("", 0));
    resp
}

async fn callback_inner(state: &AppState, headers: &HeaderMap, q: CallbackQuery) -> Response {
    let Some(job) = take_job(q.state.as_deref().unwrap_or_default(), headers) else {
        return page(
            StatusCode::BAD_REQUEST,
            "この出力の手続きは使えません（10 分を過ぎたか、別のブラウザで開きました）。",
        );
    };
    if q.error.is_some() {
        return page(
            StatusCode::BAD_REQUEST,
            "Google で許可されなかったため、スライドは作っていません。",
        );
    }
    let (Some(svc), Some(oidc)) = (service(), state.google_oidc.as_ref()) else {
        return page(
            StatusCode::SERVICE_UNAVAILABLE,
            "いまは Google スライドに出せません。",
        );
    };
    let Some(code) = q.code.filter(|s| !s.is_empty()) else {
        return page(
            StatusCode::BAD_REQUEST,
            "Google から許可を受け取れませんでした。スライドは作っていません。",
        );
    };
    let Ok(tokens) = svc
        .tokens(&[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", &svc.cfg.redirect_url),
            ("code_verifier", &job.login.verifier),
        ])
        .await
    else {
        return page(
            StatusCode::BAD_GATEWAY,
            "Google から許可を受け取れませんでした。スライドは作っていません。",
        );
    };
    let Ok(identity) = oidc
        .verify_for_client(
            tokens.id_token.as_deref().unwrap_or_default(),
            &job.login.nonce,
            &svc.cfg.google.client_id,
        )
        .await
    else {
        return page(
            StatusCode::FORBIDDEN,
            "本人を確かめられませんでした。スライドは作っていません。",
        );
    };
    if !identity.email.eq_ignore_ascii_case(&job.operator)
        || crate::account_is_disabled_fresh(state, &identity.email).await
    {
        return page(
            StatusCode::FORBIDDEN,
            "出力を始めた人と同じ Google アカウントで許可してください。スライドは作っていません。",
        );
    }
    if !tokens
        .scope
        .as_deref()
        .unwrap_or_default()
        .split_whitespace()
        .any(|s| s == SCOPE)
    {
        return page(StatusCode::FORBIDDEN, "Google ドライブにファイルを作る許可が選ばれていませんでした。スライドは作っていません。");
    }
    match build(svc, &tokens.access_token, job).await {
        Ok(id) => (
            StatusCode::SEE_OTHER,
            [(
                header::LOCATION,
                format!("https://docs.google.com/presentation/d/{id}/edit"),
            )],
        )
            .into_response(),
        Err(message) => page(StatusCode::BAD_GATEWAY, &message),
    }
}

/// スライドを作り、組み立てを流し込む。図の URL はここで 1 回限りの URL に置き換える。
async fn build(svc: &EmailService, access: &str, job: Job) -> Result<String, String> {
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(90))
        .build()
        .map_err(|_| "いまは Google スライドに出せません。".to_string())?;
    let created: Value = http
        .post(SLIDES_URL)
        .bearer_auth(access)
        .json(&json!({"title": job.title}))
        .send()
        .await
        .map_err(|_| "Google スライドに接続できませんでした。".to_string())?
        .error_for_status()
        .map_err(|e| {
            if e.status() == Some(reqwest::StatusCode::FORBIDDEN) {
                "Google スライドを作れませんでした（Google Slides API が使えない設定です）。"
                    .to_string()
            } else {
                "Google スライドを作れませんでした。".to_string()
            }
        })?
        .json()
        .await
        .map_err(|_| "Google スライドの応答を読めませんでした。".to_string())?;
    let id = created
        .get("presentationId")
        .and_then(Value::as_str)
        .ok_or_else(|| "Google スライドの応答を読めませんでした。".to_string())?
        .to_string();
    let first = created
        .pointer("/slides/0/objectId")
        .and_then(Value::as_str)
        .map(str::to_string);
    // 図を 1 回限りの URL で取り出せるようにする
    let mut urls = HashMap::new();
    {
        let mut images = store()
            .images
            .lock()
            .map_err(|_| "いまは図を渡せません。".to_string())?;
        images.retain(|_, (at, _)| at.elapsed() < KEEP);
        for (key, bytes) in job.images {
            let token = LoginTx::generate().state;
            urls.insert(key, format!("{}{IMAGE_PATH}{token}", svc.cfg.base_url));
            images.insert(token, (Instant::now(), bytes));
        }
    }
    let mut requests: Vec<Value> = job
        .requests
        .into_iter()
        .map(|mut request| {
            if let Some(url) = request.pointer_mut("/createImage/url") {
                let key = url
                    .as_str()
                    .and_then(|u| u.strip_prefix("image:"))
                    .unwrap_or_default();
                if let Some(real) = urls.get(key) {
                    *url = Value::String(real.clone());
                }
            }
            request
        })
        .collect();
    if let Some(first) = first {
        requests.push(json!({"deleteObject": {"objectId": first}}));
    }
    let result = http
        .post(format!("{SLIDES_URL}/{id}:batchUpdate"))
        .bearer_auth(access)
        .json(&json!({"requests": requests}))
        .send()
        .await;
    // Google が取り終えたら図は消す
    if let Ok(mut images) = store().images.lock() {
        images.retain(|_, (at, _)| at.elapsed() < KEEP);
        for url in urls.values() {
            if let Some(token) = url.rsplit('/').next() {
                images.remove(token);
            }
        }
    }
    match result {
        Ok(r) if r.status().is_success() => Ok(id),
        Ok(r) => {
            let status = r.status();
            let text = r.text().await.unwrap_or_default();
            let message: String = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| {
                    v.pointer("/error/message")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .unwrap_or_default()
                .chars()
                .take(300)
                .collect();
            tracing::warn!(status = %status, "[report-slides] batchUpdate に失敗: {message}");
            Err(format!(
                "スライドは作りましたが、中身を入れられませんでした（Google の応答 {status}）。作りかけのスライドは Google ドライブに残っています。"
            ))
        }
        Err(_) => Err(
            "スライドは作りましたが、中身を入れる途中で Google との接続が切れました。".to_string(),
        ),
    }
}

/// Google が図を取りに来る道。推測できない 1 回限りの URL で、10 分で消える。ログインは要らない。
async fn image(Path(token): Path<String>) -> Response {
    let bytes = store().images.lock().ok().and_then(|images| {
        images
            .get(&token)
            .filter(|(at, _)| at.elapsed() < KEEP)
            .map(|(_, bytes)| bytes.clone())
    });
    match bytes {
        Some(bytes) => (
            [
                (header::CONTENT_TYPE, "image/png"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            bytes,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_limited_to_allowed_kinds_and_own_images() {
        let mut images = HashMap::new();
        images.insert("a".to_string(), vec![0x89]);
        let ok = vec![
            json!({"createSlide": {"objectId": "s1"}}),
            json!({"createImage": {"url": "image:a"}}),
        ];
        assert_eq!(check_requests(&ok, &images), Ok(()));
        assert_eq!(
            check_requests(&[json!({"deleteObject": {"objectId": "x"}})], &images),
            Err("request_not_allowed")
        );
        assert_eq!(
            check_requests(
                &[json!({"createImage": {"url": "https://example.com/x.png"}})],
                &images
            ),
            Err("invalid_image")
        );
        assert_eq!(
            check_requests(&[json!({"createImage": {"url": "image:b"}})], &images),
            Err("invalid_image")
        );
        assert_eq!(
            check_requests(&[json!({"createSlide": {}, "insertText": {}})], &images),
            Err("invalid_requests")
        );
    }
}
