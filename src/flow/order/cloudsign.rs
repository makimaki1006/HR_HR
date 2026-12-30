//! CloudSign の口 (読むだけ)。4-1 の入力 (締結済みの書類) を取る。
//!
//! 公開されている Web API 仕様書 (OpenAPI 0.37.5) の GET だけを使う。`POST /token` (鍵の取得) 以外は
//! 全部 GET で、書類・宛先・ファイルに何も書かない・送らない。鍵 (`CLOUDSIGN_CLIENT_ID`) が無ければ
//! [`CloudSignClient::from_env`] が `None` を返し、何もしない。
//!
//! 🔴 契約の範囲で API が使えるかは**未確認** (2026-12-30)。公開情報では:
//! - Web API は管理画面の「Web API 設定」を「利用する」にしたアカウントだけ。契約が無いと 403 (`webapi_option_required`)
//! - `GET /documents` が返すのは、API を実行したユーザーが関係者の書類だけ (全員がやり取りした分は
//!   `GET /team_documents` で、管理者権限が要り、エンタープライズプランでは使えない)
//! - IP アドレス制限を設定していると、Render からの通信が 403 になることがある
//! - 同じ鍵で 1 分に 800 回を超えると 429
//!
//! 🔴 実物にはつながない (この PR では通信の試験をしない)。鍵を Render に入れるのは、オーナーの仕事。
//!
//! 書類と取引の結び付け (4-1): 今の GAS (申込書セルフチェック) は書類に取引 ID を入れていない
//! (2026-11-02 の指示で、メモにも入れない)。書類名は「【申込書】{会社名}御中」、宛先の会社名は取引の
//! 会社名、宛先のメールは取引の「クラウドサイン送付アドレス」。送信履歴シートの「書類ID」は HR_HR から
//! 読めない。だから [`link_keys`] が返す社名とメールアドレスを手掛かりに結ぶ (比較は `first_check` の
//! 社名の正規化を使う)。

use std::fmt;
use std::time::{Duration, Instant};

use serde::Deserialize;
use tokio::sync::RwLock;

/// 本番の API の置き場所
pub const PRODUCTION_BASE: &str = "https://api.cloudsign.jp";
/// お試し環境の API の置き場所
pub const SANDBOX_BASE: &str = "https://api-sandbox.cloudsign.jp";

/// 書類の状態 (仕様書の `documentModel.status`)
pub const STATUS_DRAFT: i64 = 0;
pub const STATUS_WAITING: i64 = 1;
pub const STATUS_SIGNED: i64 = 2;
pub const STATUS_DECLINED: i64 = 3;
pub const STATUS_TEMPLATE: i64 = 4;
pub const STATUS_IMPORTED: i64 = 13;

// ---------------------------------------------------------------------------
// 設定
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudSignEnv {
    Production,
    Sandbox,
}

impl CloudSignEnv {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "production" | "prod" => Some(CloudSignEnv::Production),
            "sandbox" => Some(CloudSignEnv::Sandbox),
            _ => None,
        }
    }

    pub fn base_url(self) -> &'static str {
        match self {
            CloudSignEnv::Production => PRODUCTION_BASE,
            CloudSignEnv::Sandbox => SANDBOX_BASE,
        }
    }
}

/// 接続の設定。鍵は環境変数から読む (公開リポジトリに鍵を書かない)。
/// `Debug` は鍵を伏せ字にする (ログにそのまま出ないように)。
#[derive(Clone, PartialEq, Eq)]
pub struct CloudSignConfig {
    /// クライアント ID (管理画面 > アカウント > クライアントID)
    pub client_id: String,
    pub env: CloudSignEnv,
}

impl fmt::Debug for CloudSignConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CloudSignConfig")
            .field("client_id", &"***")
            .field("env", &self.env)
            .finish()
    }
}

impl CloudSignConfig {
    /// 環境変数から読む。`CLOUDSIGN_CLIENT_ID` が空なら `None` (何もしない)。
    /// `CLOUDSIGN_ENV` は `production` (既定) か `sandbox`。読めない名前は使わない。
    pub fn from_env() -> Option<Self> {
        Self::from_values(
            std::env::var("CLOUDSIGN_CLIENT_ID").ok().as_deref(),
            std::env::var("CLOUDSIGN_ENV").ok().as_deref(),
        )
    }

    /// 値から作る (試験用)。
    pub fn from_values(client_id: Option<&str>, env: Option<&str>) -> Option<Self> {
        let client_id = client_id.map(str::trim).filter(|s| !s.is_empty())?;
        let env = match env.map(str::trim).filter(|s| !s.is_empty()) {
            None => CloudSignEnv::Production,
            Some(s) => match CloudSignEnv::parse(s) {
                Some(e) => e,
                None => {
                    // 値は出さない (鍵や接続先の手がかりにしない)
                    tracing::warn!(
                        "CLOUDSIGN_ENV が読めません（production か sandbox にしてください）。CloudSign にはつながりません"
                    );
                    return None;
                }
            },
        };
        Some(Self {
            client_id: client_id.to_string(),
            env,
        })
    }

    pub fn base_url(&self) -> &'static str {
        self.env.base_url()
    }
}

// ---------------------------------------------------------------------------
// 応答の形 (仕様書のスキーマから、読む所だけ)
// ---------------------------------------------------------------------------

/// `GET /documents` の応答 (`documentListModel`)。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct DocumentList {
    /// 該当する書類の総数
    #[serde(default)]
    pub total: Option<i64>,
    /// 指定したページ番号 (1 ページ最大 100 件)
    #[serde(default)]
    pub page: Option<i64>,
    #[serde(default)]
    pub documents: Vec<Document>,
}

/// 書類 (`documentModel`)。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Document {
    /// 書類 ID
    pub id: String,
    /// 書類のタイトル
    #[serde(default)]
    pub title: String,
    /// 状態 (`STATUS_*`)
    #[serde(default)]
    pub status: Option<i64>,
    /// 送信日時 (RFC3339)
    #[serde(default)]
    pub sent_at: Option<String>,
    /// 最終処理日時 (RFC3339)。締結済みなら最後の同意日時
    #[serde(default)]
    pub last_processed_at: Option<String>,
    /// 宛先 (作成者を含む)
    #[serde(default)]
    pub participants: Vec<Participant>,
    /// ファイル
    #[serde(default)]
    pub files: Vec<File>,
}

impl Document {
    /// 締結済みか (状態を取り直して確かめるための 1 行)。
    pub fn is_signed(&self) -> bool {
        self.status == Some(STATUS_SIGNED)
    }
}

/// 宛先 (`participantModel`)。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Participant {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    /// 宛先の会社名
    #[serde(default)]
    pub organization: Option<String>,
    /// 順番 (送信者は 0)
    #[serde(default)]
    pub order: Option<i64>,
    #[serde(default)]
    pub status: Option<i64>,
    /// 同意/却下日時 (RFC3339)
    #[serde(default)]
    pub processed_at: Option<String>,
}

/// ファイル (`fileModel`)。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct File {
    /// ファイル ID
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    /// 書類内の順番 (アップロードした順)
    #[serde(default)]
    pub order: Option<i64>,
    #[serde(default)]
    pub total_pages: Option<i64>,
}

/// 鍵 (`accessTokenModel`)。`Debug` は鍵を伏せ字にする。
#[derive(Clone, Deserialize)]
struct AccessToken {
    access_token: String,
    #[serde(default)]
    expires_in: Option<i64>,
}

impl fmt::Debug for AccessToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccessToken")
            .field("access_token", &"***")
            .field("expires_in", &self.expires_in)
            .finish()
    }
}

/// エラーの応答 (`errorModel`)。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct ErrorBody {
    /// エラーの種類 (`webapi_option_required` など)
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}

// ---------------------------------------------------------------------------
// 一覧の絞り込み
// ---------------------------------------------------------------------------

/// `GET /documents` の絞り込み (仕様書のパラメータ名)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListQuery {
    /// 状態 (既定は締結済み)
    pub status: i64,
    /// 最終処理日時の始まり (RFC3339)
    pub from: Option<String>,
    /// 最終処理日時の終わり (RFC3339)
    pub to: Option<String>,
    /// ページ番号 (1 から)
    pub page: u32,
}

impl ListQuery {
    /// 締結済み (`status = 2`) を、最終処理日時の範囲とページで絞る。
    pub fn signed(from: Option<String>, to: Option<String>, page: u32) -> Self {
        Self {
            status: STATUS_SIGNED,
            from,
            to,
            page,
        }
    }
}

impl Default for ListQuery {
    fn default() -> Self {
        Self::signed(None, None, 1)
    }
}

/// 一覧のクエリを組み立てる (純粋。試験用)。
pub fn list_query_pairs(q: &ListQuery) -> Vec<(&'static str, String)> {
    let mut v = vec![
        ("status", q.status.to_string()),
        ("page", q.page.max(1).to_string()),
        ("with_files", "y".to_string()),
        ("with_participants", "y".to_string()),
    ];
    if let Some(from) = &q.from {
        v.push(("from", from.clone()));
    }
    if let Some(to) = &q.to {
        v.push(("to", to.clone()));
    }
    v
}

// ---------------------------------------------------------------------------
// 失敗の形
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudSignError {
    /// 通信の失敗・ID の形が読めない
    Transport(String),
    /// 2xx 以外の応答
    Status {
        status: u16,
        error: Option<String>,
        message: Option<String>,
    },
    /// 応答の形が読めない
    Body(String),
}

/// 2xx 以外の応答を失敗の形にする (純粋。試験用)。
pub fn classify(status: u16, body: &str) -> CloudSignError {
    let parsed: ErrorBody = serde_json::from_str(body).unwrap_or_default();
    CloudSignError::Status {
        status,
        error: parsed.error,
        message: parsed.message,
    }
}

impl fmt::Display for CloudSignError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CloudSignError::Transport(m) => write!(f, "CloudSign に届きません: {m}"),
            CloudSignError::Body(m) => write!(f, "CloudSign の応答が読めません: {m}"),
            CloudSignError::Status {
                status,
                error,
                message,
            } => {
                if *status == 403 && error.as_deref() == Some("webapi_option_required") {
                    return write!(
                        f,
                        "CloudSign の API オプションの契約がありません (HTTP 403)。契約の範囲は未確認です"
                    );
                }
                if *status == 401 {
                    return write!(f, "CloudSign の鍵が無効か期限切れです (HTTP 401)");
                }
                let kind = error.as_deref().unwrap_or("");
                let detail: String = message.as_deref().unwrap_or("").chars().take(200).collect();
                write!(
                    f,
                    "CloudSign の応答が失敗しました (HTTP {status}{}{})",
                    if kind.is_empty() {
                        String::new()
                    } else {
                        format!(" {kind}")
                    },
                    if detail.is_empty() {
                        String::new()
                    } else {
                        format!(": {detail}")
                    }
                )
            }
        }
    }
}

impl std::error::Error for CloudSignError {}

// ---------------------------------------------------------------------------
// 読む
// ---------------------------------------------------------------------------

struct CachedToken {
    token: String,
    until: Instant,
}

/// CloudSign の Web API を読むための口。鍵もトークンもログに出さない。
pub struct CloudSignClient {
    cfg: CloudSignConfig,
    http: reqwest::Client,
    token: RwLock<Option<CachedToken>>,
}

impl CloudSignClient {
    pub fn new(cfg: CloudSignConfig) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .unwrap_or_default();
        Self {
            cfg,
            http,
            token: RwLock::new(None),
        }
    }

    /// 環境変数から作る。鍵が無ければ `None` (何もしない)。
    pub fn from_env() -> Option<Self> {
        CloudSignConfig::from_env().map(Self::new)
    }

    pub fn base_url(&self) -> &'static str {
        self.cfg.base_url()
    }

    /// 鍵 (アクセストークン) を取る。期限の 1 分前まで使い回す
    /// (有効期限内に取り直しても新しい鍵は出ないため)。401 のときだけ 1 回取り直す。
    async fn access_token(&self, refresh: bool) -> Result<String, CloudSignError> {
        if !refresh {
            if let Some(c) = self.token.read().await.as_ref() {
                if c.until > Instant::now() {
                    return Ok(c.token.clone());
                }
            }
        }
        let res = self
            .http
            .post(format!("{}/token", self.base_url()))
            .form(&[("client_id", self.cfg.client_id.as_str())])
            .send()
            .await
            .map_err(|e| CloudSignError::Transport(format!("POST /token: {e}")))?;
        let status = res.status();
        if !status.is_success() {
            let body = res.text().await.unwrap_or_default();
            return Err(classify(status.as_u16(), &body));
        }
        let t: AccessToken = res
            .json()
            .await
            .map_err(|e| CloudSignError::Body(format!("POST /token: {e}")))?;
        let secs = t.expires_in.unwrap_or(3600).max(0) as u64;
        let until = Instant::now() + Duration::from_secs(secs.saturating_sub(60));
        *self.token.write().await = Some(CachedToken {
            token: t.access_token.clone(),
            until,
        });
        Ok(t.access_token)
    }

    async fn get(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<reqwest::Response, CloudSignError> {
        let url = reqwest::Url::parse_with_params(
            &format!("{}{}", self.base_url(), path),
            query.iter().map(|(k, v)| (*k, v.as_str())),
        )
        .map_err(|e| CloudSignError::Transport(format!("URL: {e}")))?;
        let mut refreshed = false;
        loop {
            let token = self.access_token(refreshed).await?;
            let res = self
                .http
                .get(url.clone())
                .bearer_auth(&token)
                .send()
                .await
                .map_err(|e| CloudSignError::Transport(format!("GET {path}: {e}")))?;
            if res.status() == reqwest::StatusCode::UNAUTHORIZED && !refreshed {
                refreshed = true;
                continue;
            }
            return Ok(res);
        }
    }

    async fn get_json<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T, CloudSignError> {
        let res = self.get(path, query).await?;
        let status = res.status();
        if !status.is_success() {
            let body = res.text().await.unwrap_or_default();
            return Err(classify(status.as_u16(), &body));
        }
        res.json()
            .await
            .map_err(|e| CloudSignError::Body(format!("GET {path}: {e}")))
    }

    /// 書類の一覧 (1 ページ最大 100 件)。
    pub async fn list_documents(&self, q: &ListQuery) -> Result<DocumentList, CloudSignError> {
        self.get_json("/documents", &list_query_pairs(q)).await
    }

    /// 書類 1 件 (ファイルと宛先つき)。
    pub async fn document(&self, document_id: &str) -> Result<Document, CloudSignError> {
        let path = format!("/documents/{}", path_segment(document_id)?);
        self.get_json(&path, &[]).await
    }

    /// 書類のファイル (PDF のバイト列)。`read_form::read_form_pdf` にそのまま渡せる。
    pub async fn file_pdf(
        &self,
        document_id: &str,
        file_id: &str,
    ) -> Result<Vec<u8>, CloudSignError> {
        let path = format!(
            "/documents/{}/files/{}",
            path_segment(document_id)?,
            path_segment(file_id)?
        );
        let res = self.get(&path, &[]).await?;
        let status = res.status();
        if !status.is_success() {
            let body = res.text().await.unwrap_or_default();
            return Err(classify(status.as_u16(), &body));
        }
        res.bytes()
            .await
            .map(|b| b.to_vec())
            .map_err(|e| CloudSignError::Body(format!("GET {path}: {e}")))
    }
}

/// パスに埋め込む ID。英数字と `-` `_` だけ (それ以外は読まない)。
fn path_segment(id: &str) -> Result<&str, CloudSignError> {
    if !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        Ok(id)
    } else {
        Err(CloudSignError::Transport(
            "書類・ファイルの ID の形が読めません".to_string(),
        ))
    }
}

// ---------------------------------------------------------------------------
// 書類と取引を結ぶ手掛かり
// ---------------------------------------------------------------------------

/// 書類と取引を結ぶ手掛かり (GAS は書類に取引 ID を入れていないため)。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkKeys {
    /// 書類名から抜いた宛名 (「【申込書】株式会社テスト御中」→「株式会社テスト」)
    pub title_company: Option<String>,
    /// 宛先の会社名 (送信者 `order = 0` を除く)
    pub organizations: Vec<String>,
    /// 宛先のメールアドレス (小文字)
    pub emails: Vec<String>,
}

/// 書類名の先頭の【…】を外し、終わりの「御中」「様」を外す。
pub fn title_addressee(title: &str) -> Option<String> {
    let mut s = title.trim();
    while let Some(rest) = s.strip_prefix('【') {
        match rest.find('】') {
            Some(i) => s = rest[i + '】'.len_utf8()..].trim_start(),
            None => break,
        }
    }
    for honorific in ["御中", "様"] {
        if let Some(rest) = s.strip_suffix(honorific) {
            s = rest.trim_end();
        }
    }
    (!s.is_empty()).then(|| s.to_string())
}

/// 書類から、結び付けの手掛かりを抜く (純粋)。
pub fn link_keys(doc: &Document) -> LinkKeys {
    let receivers = doc
        .participants
        .iter()
        .filter(|p| p.order.unwrap_or(0) >= 1);
    let organizations = receivers
        .clone()
        .filter_map(|p| p.organization.as_deref().map(str::trim))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let emails = receivers
        .filter_map(|p| p.email.as_deref().map(str::trim))
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect();
    LinkKeys {
        title_company: title_addressee(&doc.title),
        organizations,
        emails,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_token_debug_hides_the_token() {
        let t = AccessToken {
            access_token: "secret-token-value".into(),
            expires_in: Some(3600),
        };
        let shown = format!("{t:?}");
        assert!(!shown.contains("secret-token-value"), "{shown}");
        assert!(shown.contains("***"), "{shown}");
    }
}
