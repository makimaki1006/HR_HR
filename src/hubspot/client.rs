//! HubSpot CRM API の async クライアント (読み取りのみ)。
//!
//! - `Authorization: Bearer <token>`。トークンは Debug・エラー・ログに出さない
//! - HubSpot の応答本文はエラーに載せない (入力値が反映される場合があるため)
//! - 429 / 5xx / タイムアウトのみ `max_retries` 回まで retry (指数待ち。429 は Retry-After 優先)
//! - `X-HubSpot-RateLimit-*` を最後の値として記録し、残りが 10% 未満なら warn
//! - batch_read / search は POST だが読み取りのみ。retry しても副作用は無い (書き込み API はここに置かない)
//! - Search API は `search_min_interval` 以上の間隔で開始する (5 req/s/アカウント)
//! - object / id はパスに入るため、既知の api_name と ASCII 数字 (1〜20 桁) 以外は送らない
//! - **全ての HTTP 送信は関所 ([`super::gateway::Gateway`]) の許可を得てから行う** (retry も 1 回と数える)。
//!   本番のクライアントは [`HubSpotClient::for_production`] でプロセス共有の関所に繋ぐ。待ちの上限を超えたら
//!   [`HubSpotError::Busy`] (呼び出しはしない)。429 は関所に伝えて全員を止める
//! - 同じ読み取り (優先度・メソッド・パス・query・本文が同じ) が同時に走っているときは 1 回にまとめる
//! - 優先度は [`HubSpotClient::background`] で切り替える (同じ関所・同じ相乗りの表を共有する軽い複製)

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex, OnceLock,
};
use std::time::{Duration, Instant};

use reqwest::header::{HeaderMap, AUTHORIZATION, RETRY_AFTER};
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};

use super::gateway::{endpoint_group, Gateway, GatewayConfig, Lane, Priority};
use super::lens::DealLens;
use super::types::{
    AssociationLabelDef, AssociationRef, EngagementType, HubSpotError, HubSpotRecord,
    RateLimitSnapshot, RecordType, TokenInfo,
};

// 本番の全クライアントで共有。画面を離れた後の再送完了も、読み取りキャッシュへ伝える。
static DEAL_WRITE_REVISION: OnceLock<Arc<AtomicU64>> = OnceLock::new();

pub const DEFAULT_BASE_URL: &str = "https://api.hubapi.com";

/// 求人の項目「比べる Indeed 職種」。値は Indeed の職種名、または「市場と比べない」を表す印。
pub(crate) const INDEED_TITLE_PROPERTY: &str = "jobcopy_indeed_title";
/// その項目が HubSpot に無いときの `HubSpotError::Decode` の中身。
pub(crate) const INDEED_TITLE_PROPERTY_MISSING: &str = "indeed_title_property_missing";
/// 競合調査の記録を持つ求人 (0-420) の項目。先頭が月ごとの記録 (JSON)、残りは人が読む要約。
/// 作成は `scripts/ensure_competitor_properties.py`。
pub(crate) const COMPETITOR_PROPERTIES: [&str; 6] = [
    "competitor_monthly",
    "competitor_last_date",
    "competitor_count",
    "competitor_salary_median",
    "competitor_salary_gap",
    "competitor_summary",
];
/// 競合調査の項目が HubSpot に無い (書き込みが 400、定義が 404)。
pub(crate) const COMPETITOR_PROPERTY_MISSING: &str = "competitor_property_missing";

/// HubSpot API の接続先。`HUBSPOT_BASE_URL` (負荷試験の偽 HubSpot 用) が `http://` / `https://` で
/// 始まればそれを、そうでなければ [`DEFAULT_BASE_URL`]。**鍵 (Bearer) はこの接続先に送られる**ので本番では設定しない
pub fn base_url_from_env() -> String {
    match std::env::var("HUBSPOT_BASE_URL") {
        Ok(v) => {
            let v = v.trim().trim_end_matches('/');
            if v.starts_with("https://") || v.starts_with("http://") {
                tracing::warn!("HubSpot API の接続先を HUBSPOT_BASE_URL で差し替えています");
                v.to_string()
            } else {
                if !v.is_empty() {
                    tracing::warn!(
                        "HUBSPOT_BASE_URL が http(s):// で始まらないため既定の接続先を使います"
                    );
                }
                DEFAULT_BASE_URL.to_string()
            }
        }
        Err(_) => DEFAULT_BASE_URL.to_string(),
    }
}

/// `access_token_info` の結果を使い回す時間
pub const TOKEN_INFO_TTL: Duration = Duration::from_secs(300);

/// batch read 1 回あたりの上限 (HubSpot の仕様)
const BATCH_READ_LIMIT: usize = 100;
/// 履歴付きの batch read は 1 回 50 件まで (HubSpot の上限)
const HISTORY_READ_LIMIT: usize = 50;
/// Retry-After / 指数待ちの上限
const MAX_RETRY_WAIT: Duration = Duration::from_secs(10);

/// retry・タイムアウトの設定 (テストでは待ち時間を短くする)。
#[derive(Debug, Clone)]
pub struct ClientOptions {
    pub timeout: Duration,
    /// 初回を除く retry 回数 (429 / 5xx / タイムアウトのみ)
    pub max_retries: u32,
    /// retry の待ち時間の基準 (指数的に増やす。429 の Retry-After があればそちらを優先し上限で切る)
    pub retry_base_delay: Duration,
    /// Search API の開始間隔。HubSpot の上限は 5 req/s/アカウントだが、
    /// 鍵を既存バッチと共有しているため既定は 1000ms (当アプリは 1 req/s まで) に抑える
    pub search_min_interval: Duration,
    /// 429 の retry の最低待ち時間。Retry-After が 0 や小さい値でも `max(Retry-After, これ)` 待つ。
    /// 鍵を既存バッチと共有しているため (100 req/10 秒の窓をアカウントで共有)、
    /// 1 秒未満で retry しても枠は空いておらず無意味。
    pub rate_limited_min_wait: Duration,
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(10),
            max_retries: 2,
            retry_base_delay: Duration::from_millis(500),
            // 鍵を既存バッチと共有しているため (5 req/s の枠を残しておく)
            search_min_interval: Duration::from_millis(1000),
            rate_limited_min_wait: Duration::from_secs(1),
        }
    }
}

/// 生の読み取り 1 回の結果 ([`HubSpotClient::read_raw`])。失敗の status も返す (retry と解釈は呼び出し側)
#[derive(Debug, Clone, PartialEq)]
pub struct RawReply {
    pub status: u16,
    /// `Retry-After` (秒。数字でなければ None)
    pub retry_after_secs: Option<u64>,
    /// 2xx のときだけ JSON
    pub body: Option<Value>,
}

/// 同時に走っている同じ読み取りの表 (結果の型ごと)
struct Flights<T> {
    map: Mutex<HashMap<String, Arc<tokio::sync::OnceCell<T>>>>,
}

impl<T> Default for Flights<T> {
    fn default() -> Self {
        Self {
            map: Mutex::new(HashMap::new()),
        }
    }
}

/// 抜けるとき (終わった・取り消された) に表から外す。結果が出ていれば外す。
/// まだなら、待っているのが自分だけのときだけ外す (ほかの人は同じ項目で続ける)
struct FlightGuard<'a, T> {
    flights: &'a Flights<T>,
    key: &'a str,
    cell: &'a Arc<tokio::sync::OnceCell<T>>,
}

impl<T> Drop for FlightGuard<'_, T> {
    fn drop(&mut self) {
        if let Ok(mut m) = self.flights.map.lock() {
            let same = m.get(self.key).is_some_and(|c| Arc::ptr_eq(c, self.cell));
            // 表の 1 + この参加者の 1 = 2 なら、待っているのは自分だけ
            if same && (self.cell.initialized() || Arc::strong_count(self.cell) <= 2) {
                m.remove(self.key);
            }
        }
    }
}

impl<T: Clone> Flights<T> {
    /// `key` の読み取りが走っていればその結果を待ち、無ければ `f` を走らせる
    async fn run<F, Fut>(&self, key: String, gateway: &Gateway, f: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        let (cell, joined) = {
            let Ok(mut m) = self.map.lock() else {
                return f().await;
            };
            match m.get(&key) {
                Some(c) => (c.clone(), true),
                None => {
                    let c = Arc::new(tokio::sync::OnceCell::new());
                    m.insert(key.clone(), c.clone());
                    (c, false)
                }
            }
        };
        if joined {
            gateway.record_coalesced();
        }
        let _guard = FlightGuard {
            flights: self,
            key: &key,
            cell: &cell,
        };
        // 先に走らせた人が取り消されたら、待っていた人の `f` が走る (OnceCell の決まり)
        cell.get_or_init(f).await.clone()
    }
}

struct Inner {
    http: reqwest::Client,
    /// Bearer トークン。Authorization ヘッダを組む以外に使わない
    token: String,
    base_url: String,
    opts: ClientOptions,
    gateway: Arc<Gateway>,
    deal_write_revision: Arc<AtomicU64>,
    applicant_write_revision: AtomicU64,
    rate_limit: Mutex<Option<RateLimitSnapshot>>,
    /// `access_token_info` の結果 (成功のみ。`TOKEN_INFO_TTL` の間使い回す。ロックは呼び出しの間持つ=同時に 1 本)
    token_info_cache: tokio::sync::Mutex<Option<(Instant, TokenInfo)>>,
    flights: Flights<Result<Value, HubSpotError>>,
    raw_flights: Flights<Result<RawReply, HubSpotError>>,
}

/// 関連先の ID の 1 ページ目 ([`HubSpotClient::batch_association_id_pages`])
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssociationPage {
    pub ids: Vec<String>,
    /// 続きがある (読んでいない)
    pub more: bool,
}

/// Debug にトークンを出さない。複製は軽い (中身は共有し、優先度だけ違う)。
#[derive(Clone)]
pub struct HubSpotClient {
    inner: Arc<Inner>,
    priority: Priority,
    /// 読み取りの回数の上限 (付けた複製だけ。[`Self::with_budget`])
    budget: Option<Arc<Budget>>,
    /// 429 のときに長く待つ時間の残り (付けた複製だけ。[`Self::with_rate_limit_patience`])
    patience: Option<Arc<std::sync::atomic::AtomicU64>>,
    /// 練習の取引だけを見せる見え方 (付けた複製だけ。[`Self::with_lens`])
    lens: Option<Arc<DealLens>>,
}

/// [`HubSpotClient::with_rate_limit_patience`] の複製が、429 のときに足すやり直しの回数
pub const PATIENT_EXTRA_RETRIES: u32 = 3;
/// [`HubSpotClient::with_rate_limit_patience`] の複製の、429 のやり直し 1 回の待ちの上限
pub const PATIENT_MAX_WAIT: Duration = Duration::from_secs(30);

/// 回数の上限。使った回数と、上限に当たって断ったか
struct Budget {
    limit: u32,
    used: std::sync::atomic::AtomicU32,
    exceeded: std::sync::atomic::AtomicBool,
}

impl std::fmt::Debug for HubSpotClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HubSpotClient")
            .field("priority", &self.priority)
            .finish_non_exhaustive()
    }
}

/// 1 回の試行の結果 (retry 判定用)
enum Attempt {
    Ok(Value),
    /// retry してよい失敗。`wait` は Retry-After 由来の待ち時間
    Retryable {
        err: HubSpotError,
        wait: Option<Duration>,
    },
    Fatal(HubSpotError),
}

fn is_known_object(object: &str) -> bool {
    matches!(object, "0-421" | "0-420")
        || RecordType::ALL.iter().any(|t| t.api_name() == object)
        || EngagementType::ALL.iter().any(|t| t.api_name() == object)
}

fn check_object(object: &str) -> Result<(), HubSpotError> {
    if is_known_object(object) {
        Ok(())
    } else {
        Err(HubSpotError::Decode("invalid object".into()))
    }
}

fn check_id(id: &str) -> Result<(), HubSpotError> {
    if !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit()) {
        Ok(())
    } else {
        Err(HubSpotError::Decode("invalid id".into()))
    }
}

fn header_u64(headers: &HeaderMap, name: &str) -> Option<u64> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    header_u64(headers, RETRY_AFTER.as_str()).map(|s| Duration::from_secs(s).min(MAX_RETRY_WAIT))
}

/// reqwest のエラーを URL 抜きで文字列化する
fn transport_message(e: reqwest::Error) -> String {
    let e = e.without_url();
    if e.is_connect() {
        "connect error".into()
    } else if e.is_request() {
        "request error".into()
    } else if e.is_body() || e.is_decode() {
        "body error".into()
    } else {
        e.to_string()
    }
}

/// JSON の値を文字列か null にそろえる (HubSpot は数値も文字列で返すが念のため)
fn value_to_opt_string(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

/// メールに対応する HubSpot owner (ID と所属チーム名。チーム名は画面の参考表示だけに使う)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerRef {
    pub id: String,
    pub teams: Vec<String>,
}

fn id_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// batch 系の応答の `results`。全 ID が見つからないときは `results` が無く `errors` だけの
/// 207 が返りうる (HubSpot の multi-status)。その場合は 0 件。どちらも無ければ想定外の形。
fn batch_results<'a>(v: &'a Value, what: &str) -> Result<&'a [Value], HubSpotError> {
    match v.get("results").and_then(Value::as_array) {
        Some(results) => Ok(results),
        None if v.get("errors").is_some_and(Value::is_array) => Ok(&[]),
        None => Err(HubSpotError::Decode(format!("{what} without results"))),
    }
}

pub(crate) fn parse_record(v: &Value) -> Result<HubSpotRecord, HubSpotError> {
    let id = v
        .get("id")
        .and_then(id_string)
        .ok_or_else(|| HubSpotError::Decode("record without id".into()))?;
    let properties = match v.get("properties") {
        Some(Value::Object(map)) => map
            .iter()
            .map(|(k, v)| (k.clone(), value_to_opt_string(v)))
            .collect(),
        None | Some(Value::Null) => BTreeMap::new(),
        Some(_) => return Err(HubSpotError::Decode("properties is not an object".into())),
    };
    let text = |key: &str| v.get(key).and_then(|x| x.as_str()).map(str::to_string);
    Ok(HubSpotRecord {
        id,
        properties,
        created_at: text("createdAt"),
        updated_at: text("updatedAt"),
        archived: v.get("archived").and_then(Value::as_bool).unwrap_or(false),
    })
}

fn parse_associations(v: &Value) -> Result<(Vec<AssociationRef>, bool), HubSpotError> {
    let results = v
        .get("results")
        .and_then(Value::as_array)
        .ok_or_else(|| HubSpotError::Decode("associations without results".into()))?;
    let mut out = Vec::with_capacity(results.len());
    for r in results {
        // 関連 1 件の形が崩れていても全体は失敗させない (その 1 件だけ飛ばす)
        let Some(id) = r.get("toObjectId").and_then(id_string) else {
            continue;
        };
        let labels = r
            .get("associationTypes")
            .and_then(Value::as_array)
            .map(|types| {
                types
                    .iter()
                    .filter_map(|t| t.get("label").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        out.push(AssociationRef {
            id,
            labels,
            type_names: Vec::new(),
        });
    }
    let has_more = v
        .pointer("/paging/next/after")
        .is_some_and(|a| !a.is_null());
    Ok((out, has_more))
}

impl HubSpotClient {
    /// `access_token` が空白だけなら `Err(NotConfigured)`。
    ///
    /// このクライアント専用の関所を持つ (流量の制限なし。Search の間隔は `opts.search_min_interval`、
    /// 429 の最短停止は `opts.rate_limited_min_wait`)。本番では [`Self::for_production`] を使う。
    pub fn new(
        access_token: String,
        base_url: &str,
        opts: ClientOptions,
    ) -> Result<Self, HubSpotError> {
        let gateway = Arc::new(Gateway::new(GatewayConfig::unlimited(
            opts.search_min_interval,
            opts.rate_limited_min_wait,
        )));
        Self::with_gateway(access_token, base_url, opts, gateway)
    }

    /// 本番用: 接続先は [`base_url_from_env`]、関所は同じ鍵で共有 ([`Gateway::shared_for_token`])。
    /// Search の間隔は関所の設定 (`HUBSPOT_APP_SEARCH_PER_SEC`) で決まり、`opts.search_min_interval` は使わない。
    pub fn for_production(access_token: String, opts: ClientOptions) -> Result<Self, HubSpotError> {
        let gateway = Gateway::shared_for_token(&access_token);
        Self::with_revision(
            access_token,
            &base_url_from_env(),
            opts,
            gateway,
            DEAL_WRITE_REVISION.get_or_init(Arc::default).clone(),
        )
    }

    /// 関所を指定して作る (テストで共有の関所を再現する)
    pub fn with_gateway(
        access_token: String,
        base_url: &str,
        opts: ClientOptions,
        gateway: Arc<Gateway>,
    ) -> Result<Self, HubSpotError> {
        Self::with_revision(access_token, base_url, opts, gateway, Arc::default())
    }

    fn with_revision(
        access_token: String,
        base_url: &str,
        opts: ClientOptions,
        gateway: Arc<Gateway>,
        deal_write_revision: Arc<AtomicU64>,
    ) -> Result<Self, HubSpotError> {
        let token = access_token.trim().to_string();
        if token.is_empty() {
            return Err(HubSpotError::NotConfigured);
        }
        let http = reqwest::Client::builder()
            .timeout(opts.timeout)
            .connect_timeout(opts.timeout.min(Duration::from_secs(5)))
            // 固定の api.hubapi.com 以外へ Bearer を持ち出さない (リダイレクトは辿らない)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| HubSpotError::Transport(transport_message(e)))?;
        Ok(Self {
            inner: Arc::new(Inner {
                http,
                token,
                base_url: base_url.trim_end_matches('/').to_string(),
                opts,
                gateway,
                deal_write_revision,
                applicant_write_revision: AtomicU64::new(0),
                rate_limit: Mutex::new(None),
                token_info_cache: tokio::sync::Mutex::new(None),
                flights: Flights::default(),
                raw_flights: Flights::default(),
            }),
            priority: Priority::Interactive,
            budget: None,
            patience: None,
            lens: None,
        })
    }

    /// 呼び出しの回数に上限を付けた複製。上限を超える呼び出しは HubSpot に送らず [`HubSpotError::Busy`] を返す
    /// (429・5xx の retry も回数に入れるが、始めた呼び出しの途中では止めない)
    pub fn with_budget(&self, limit: u32) -> Self {
        Self {
            budget: Some(Arc::new(Budget {
                limit,
                used: Default::default(),
                exceeded: Default::default(),
            })),
            ..self.clone()
        }
    }

    /// [`Self::with_budget`] の複製で使った回数
    pub fn budget_used(&self) -> u32 {
        self.budget
            .as_ref()
            .map_or(0, |b| b.used.load(Ordering::Acquire))
    }

    /// 上限に当たって断った呼び出しがあるか
    pub fn budget_exceeded(&self) -> bool {
        self.budget
            .as_ref()
            .is_some_and(|b| b.exceeded.load(Ordering::Acquire))
    }

    /// 1 回分を使う。上限に達していたら断る
    fn spend(&self) -> Result<(), HubSpotError> {
        let Some(b) = &self.budget else {
            return Ok(());
        };
        let ok = b
            .used
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < b.limit).then_some(n + 1)
            })
            .is_ok();
        if ok {
            Ok(())
        } else {
            b.exceeded.store(true, Ordering::Release);
            Err(HubSpotError::Busy)
        }
    }

    /// 案件の保存試行の世代。成功・通信不明の後に進め、古い集計を失効させる。
    pub(crate) fn applicant_write_revision(&self) -> u64 {
        self.inner.applicant_write_revision.load(Ordering::Acquire)
    }

    /// 応募の値が変わった (HubSpot に書かない練習の保存でも、前に読んだ内容を捨てるため)
    pub(crate) fn applicant_changed(&self) {
        self.inner
            .applicant_write_revision
            .fetch_add(1, Ordering::AcqRel);
    }

    pub(crate) fn deal_write_revision(&self) -> u64 {
        self.inner.deal_write_revision.load(Ordering::Acquire)
    }

    /// 同じクライアントの背景用の複製 (関所の列で画面の操作より後ろに並び、待てる時間が長い)
    pub fn background(&self) -> Self {
        self.with_priority(Priority::Background)
    }

    pub fn with_priority(&self, priority: Priority) -> Self {
        Self {
            inner: self.inner.clone(),
            priority,
            budget: self.budget.clone(),
            patience: self.patience.clone(),
            lens: self.lens.clone(),
        }
    }

    /// 決まった取引だけを、値を重ねて見せる複製 ([`DealLens`])。書き込みは全部断る
    pub(crate) fn with_lens(&self, lens: Arc<DealLens>) -> Self {
        Self {
            lens: Some(lens),
            ..self.clone()
        }
    }

    /// この取引を見てよいか (見え方を付けていなければ、いつも `true`)
    pub(crate) fn sees_deal(&self, id: &str) -> bool {
        self.lens.as_ref().is_none_or(|l| l.sees(id))
    }

    /// 無いものとして扱う取引か (見え方を付けていなければ、いつも `false`)
    pub(crate) fn hides_deal(&self, id: &str, name: &str) -> bool {
        self.lens.as_ref().is_some_and(|l| l.hides(id, name))
    }

    /// 読んだ応答に、見え方の値を重ねる
    fn lay(&self, path: &str, query: &[(&str, String)], body: Option<&Value>, v: &mut Value) {
        if let Some(l) = &self.lens {
            l.after(path, query, body, v);
        }
    }

    /// 裏の読み取り ([`Priority::Background`]) だけ、429 のときに長く待つ複製 (D136)。
    /// やり直しを [`PATIENT_EXTRA_RETRIES`] 回足し、待ちを `rate_limited_min_wait` の 2・4・8… 倍 (上限 [`PATIENT_MAX_WAIT`]) に延ばす。
    /// 延ばした待ちの合計が `total` に達したら、ふだんの待ち方に戻す (周回が長くなりすぎないように)。
    /// 画面の操作の優先度 ([`Priority::Interactive`] など) では何も変わらない
    pub fn with_rate_limit_patience(&self, total: Duration) -> Self {
        Self {
            patience: Some(Arc::new(std::sync::atomic::AtomicU64::new(
                total.as_millis() as u64,
            ))),
            ..self.clone()
        }
    }

    /// 429 のやり直し `attempt` 回目 (0 から) を長く待つなら、その待ち時間。残りがあれば差し引く
    fn patient_wait(&self, attempt: u32, normal: Duration) -> Option<Duration> {
        if self.priority != Priority::Background
            || attempt >= self.inner.opts.max_retries + PATIENT_EXTRA_RETRIES
        {
            return None;
        }
        let left = self.patience.as_ref()?;
        let wait = (self.inner.opts.rate_limited_min_wait)
            .saturating_mul(2u32.saturating_pow(attempt + 1))
            .max(normal)
            .min(PATIENT_MAX_WAIT);
        let ms = wait.as_millis() as u64;
        left.fetch_update(Ordering::AcqRel, Ordering::Acquire, |r| r.checked_sub(ms))
            .ok()
            .map(|_| wait)
    }

    pub fn priority(&self) -> Priority {
        self.priority
    }

    /// このクライアントが使う関所 (観測用)
    pub fn gateway(&self) -> &Arc<Gateway> {
        &self.inner.gateway
    }

    /// 鍵の scope とポータル ID を HubSpot に問い合わせる (`POST /oauth/v2/private-apps/get/access-token-info`)。
    /// 戻りの bool は「キャッシュから返したか」。
    ///
    /// - HubSpot への呼び出しは 1 回だけ (retry しない)。`timeout` はこの 1 回に掛ける
    /// - 成功だけを 5 分キャッシュする。失敗は次回また問い合わせる
    /// - 返すのは scope・ポータル ID・確認時刻だけ。鍵そのものは (本文に入れて送る以外) 外に出さない
    pub async fn access_token_info(
        &self,
        timeout: Duration,
    ) -> Result<(TokenInfo, bool), HubSpotError> {
        let mut cache = self.inner.token_info_cache.lock().await;
        if let Some((at, info)) = cache.as_ref() {
            if at.elapsed() < TOKEN_INFO_TTL {
                return Ok((info.clone(), true));
            }
        }
        const PATH: &str = "/oauth/v2/private-apps/get/access-token-info";
        self.inner
            .gateway
            .acquire(Lane::General, self.priority)
            .await
            .map_err(|_| HubSpotError::Busy)?;
        self.inner
            .gateway
            .record_call(endpoint_group(PATH), Lane::General);
        let url = format!("{}{PATH}", self.inner.base_url);
        let resp = self
            .inner
            .http
            .post(url)
            .header(AUTHORIZATION, format!("Bearer {}", self.inner.token))
            .timeout(timeout)
            .json(&json!({ "tokenKey": self.inner.token }))
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    HubSpotError::Timeout
                } else {
                    HubSpotError::Transport(transport_message(e))
                }
            })?;
        self.inner.gateway.record_headers(resp.headers());
        let status = resp.status();
        if !status.is_success() {
            let code = status.as_u16();
            if status == StatusCode::TOO_MANY_REQUESTS {
                self.inner
                    .gateway
                    .on_rate_limited(retry_after(resp.headers()));
            }
            return Err(match status {
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                    HubSpotError::Auth { status: code }
                }
                StatusCode::NOT_FOUND => HubSpotError::NotFound,
                StatusCode::TOO_MANY_REQUESTS => HubSpotError::RateLimited,
                _ => HubSpotError::Upstream { status: code },
            });
        }
        let bytes = resp.bytes().await.map_err(|e| {
            if e.is_timeout() {
                HubSpotError::Timeout
            } else {
                HubSpotError::Transport(transport_message(e))
            }
        })?;
        crate::mem_watch::received(crate::mem_watch::Peer::HubSpot, bytes.len());
        let v: Value = serde_json::from_slice(&bytes)
            .map_err(|_| HubSpotError::Decode("invalid json".into()))?;
        let scopes = v
            .get("scopes")
            .and_then(Value::as_array)
            .ok_or_else(|| HubSpotError::Decode("token info without scopes".into()))?
            .iter()
            .filter_map(|s| s.as_str().map(str::to_string))
            .collect::<Vec<_>>();
        let info = TokenInfo {
            portal_id: v.get("hubId").and_then(id_string),
            scopes,
            checked_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        };
        *cache = Some((Instant::now(), info.clone()));
        Ok((info, false))
    }

    /// `GET /crm/v3/properties/{object}` (プロパティ定義の一覧。Contact / Company / Deal のみ)。
    /// 応答の `results` をそのまま返す。値の解釈は呼び出し側 (`handlers::crm_metadata`)。
    pub async fn property_definitions(&self, object: RecordType) -> Result<Value, HubSpotError> {
        let path = format!("/crm/v3/properties/{}", object.api_name());
        self.send(Method::GET, &path, &[], None).await
    }

    /// `GET /crm/v3/properties/{object}/groups` (プロパティのグループ = HubSpot の画面の見出し。Contact / Company / Deal のみ)。
    /// 応答の JSON をそのまま返す。値の解釈は呼び出し側 (`crm::property_catalog`)。
    pub async fn property_groups(&self, object: RecordType) -> Result<Value, HubSpotError> {
        let path = format!("/crm/v3/properties/{}/groups", object.api_name());
        self.send(Method::GET, &path, &[], None).await
    }

    /// `GET /crm/v3/pipelines/deals` (Deal のパイプラインとステージ定義)。
    pub async fn deal_pipelines(&self) -> Result<Value, HubSpotError> {
        self.send(Method::GET, "/crm/v3/pipelines/deals", &[], None)
            .await
    }

    /// `GET /crm/v3/owners?limit=100&archived={archived}[&after=..]` の 1 ページ (応答の JSON をそのまま返す)。
    /// 退職者 (archived=true) は別の呼び出しでしか返ってこない。ページを追うのは呼び出し側。
    /// Search ではないので `search_min_interval` の対象外 (呼び出し回数は呼び出し側が数える)。
    pub async fn owners_page(
        &self,
        archived: bool,
        after: Option<&str>,
    ) -> Result<Value, HubSpotError> {
        let mut query: Vec<(&str, String)> = vec![
            ("limit", "100".to_string()),
            ("archived", archived.to_string()),
        ];
        if let Some(a) = after {
            query.push(("after", a.to_string()));
        }
        self.send(Method::GET, "/crm/v3/owners", &query, None).await
    }

    /// `GET /crm/v3/owners/{id}?idProperty=id&archived=..` (読み取り)。担当者 1 人の JSON をそのまま返す。
    /// 無ければ `Err(NotFound)`。退職者は `archived=true` でしか返らない (呼び出し側で読み直す)。
    pub async fn owner_by_id(&self, id: &str, archived: bool) -> Result<Value, HubSpotError> {
        check_id(id)?;
        let path = format!("/crm/v3/owners/{id}");
        self.send(
            Method::GET,
            &path,
            &[
                ("idProperty", "id".to_string()),
                ("archived", archived.to_string()),
            ],
            None,
        )
        .await
    }

    /// `GET /crm/v3/objects/{object}/{id}?properties=...`
    /// `object` は `RecordType::api_name()` / `EngagementType::api_name()`。
    pub async fn get_object(
        &self,
        object: &str,
        id: &str,
        properties: &[&str],
    ) -> Result<HubSpotRecord, HubSpotError> {
        self.get_object_inner(object, id, properties, false).await
    }

    /// `get_object` と同じ読み取りを、**他の読み取りと相乗りせずに**必ず HubSpot へ送る。
    /// 書き込み前の競合確認用 (相乗りすると、直前の書き込み前の値を受け取って比べてしまう)。
    /// 結果をキャッシュしない (この層にキャッシュは無く、呼び出し側も使わないこと)。
    pub async fn get_object_fresh(
        &self,
        object: &str,
        id: &str,
        properties: &[&str],
    ) -> Result<HubSpotRecord, HubSpotError> {
        self.get_object_inner(object, id, properties, true).await
    }

    async fn get_object_inner(
        &self,
        object: &str,
        id: &str,
        properties: &[&str],
        fresh: bool,
    ) -> Result<HubSpotRecord, HubSpotError> {
        check_object(object)?;
        check_id(id)?;
        let path = format!("/crm/v3/objects/{object}/{id}");
        let query: Vec<(&str, String)> = if properties.is_empty() {
            Vec::new()
        } else {
            vec![("properties", properties.join(","))]
        };
        let v = if fresh {
            self.spend()?;
            let mut v = self
                .send_uncoalesced(&Method::GET, &path, &query, None)
                .await?;
            self.lay(&path, &query, None, &mut v);
            v
        } else {
            self.send(Method::GET, &path, &query, None).await?
        };
        parse_record(&v)
    }

    /// 求人の案だけが使う読み取り。関所の相乗りをせず競合確認する。
    pub(crate) async fn get_listing_fresh(
        &self,
        id: &str,
        properties: &[&str],
    ) -> Result<HubSpotRecord, HubSpotError> {
        check_id(id)?;
        let path = format!("/crm/v3/objects/0-420/{id}");
        self.spend()?;
        let value = self
            .send_uncoalesced(
                &Method::GET,
                &path,
                &[("properties", properties.join(","))],
                None,
            )
            .await?;
        parse_record(&value)
    }

    /// 求人の案の固定5項目だけを書ける。CRMの汎用PATCHの対象は広げない。
    pub(crate) async fn patch_listing_draft(
        &self,
        id: &str,
        properties: &BTreeMap<String, Option<String>>,
    ) -> Result<HubSpotRecord, HubSpotError> {
        if properties.is_empty()
            || properties
                .keys()
                .any(|key| !crate::job_gen::drafts::PROPERTIES.contains(&key.as_str()))
        {
            return Err(HubSpotError::Decode("invalid draft properties".into()));
        }
        self.patch_object_inner("0-420", id, properties).await
    }

    /// 求人に「比べる Indeed 職種」だけを書く (`jobcopy_indeed_title`)。1 回だけ送り、retry しない。
    /// 項目が HubSpot に無いときは `Decode(INDEED_TITLE_PROPERTY_MISSING)`。
    pub(crate) async fn patch_listing_indeed_title(
        &self,
        id: &str,
        value: &str,
    ) -> Result<HubSpotRecord, HubSpotError> {
        check_id(id)?;
        let body = json!({ "properties": { INDEED_TITLE_PROPERTY: value } });
        let path = format!("/crm/v3/objects/0-420/{id}");
        let priority = match self.priority {
            Priority::Interactive => Priority::Continuation,
            other => other,
        };
        let reply = self
            .raw_once_with(priority, &Method::PATCH, &path, &[], Some(&body))
            .await?;
        match reply.status {
            200..=299 => {
                let v = reply
                    .body
                    .ok_or_else(|| HubSpotError::Decode("empty body".into()))?;
                parse_record(&v)
            }
            // 失敗の本文は読めないので、項目の有無を定義で確かめる (無ければ 404)。
            400 => {
                let definition = self
                    .read_raw(
                        false,
                        &format!("/crm/v3/properties/0-420/{INDEED_TITLE_PROPERTY}"),
                        &[],
                        None,
                    )
                    .await?;
                if definition.status == 404 {
                    Err(HubSpotError::Decode(INDEED_TITLE_PROPERTY_MISSING.into()))
                } else {
                    Err(HubSpotError::Upstream { status: 400 })
                }
            }
            401 | 403 => Err(HubSpotError::Auth {
                status: reply.status,
            }),
            404 => Err(HubSpotError::NotFound),
            429 => Err(HubSpotError::RateLimited),
            s => Err(HubSpotError::Upstream { status: s }),
        }
    }

    /// リクロジメディア向けの新しい求人 (0-420) を 1 件作る。**1 回だけ送り、retry しない**
    /// (結果が分からない失敗でも二重に作らないため。重複の確認は呼び出し側が検索で行う)。
    pub(crate) async fn create_rikurozi_listing(
        &self,
        properties: &BTreeMap<String, String>,
    ) -> Result<String, HubSpotError> {
        if properties.is_empty() {
            return Err(HubSpotError::Decode("empty properties".into()));
        }
        let body = json!({ "properties": properties });
        let reply = self
            .raw_once_with(
                self.priority,
                &Method::POST,
                "/crm/v3/objects/0-420",
                &[],
                Some(&body),
            )
            .await?;
        let value = email_reply(reply)?;
        value["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .ok_or(HubSpotError::Decode("missing listing id".into()))
    }

    /// 求人 (0-420) と取引の既定の関連を作る (同じ組を何度送っても 1 本のまま)。
    pub(crate) async fn associate_listing_deal(
        &self,
        listing_id: &str,
        deal_id: &str,
    ) -> Result<(), HubSpotError> {
        check_id(listing_id)?;
        check_id(deal_id)?;
        let path =
            format!("/crm/v4/objects/0-420/{listing_id}/associations/default/deals/{deal_id}");
        email_reply(
            self.raw_once_with(self.priority, &Method::PUT, &path, &[], None)
                .await?,
        )
        .map(|_| ())
    }

    /// 求人に競合調査の記録 (`competitor_*` の 6 項目) だけを書く。1 回だけ送り、retry しない。
    /// 項目が HubSpot に無いときは `Decode(COMPETITOR_PROPERTY_MISSING)`。
    pub(crate) async fn patch_listing_competitor(
        &self,
        id: &str,
        properties: &BTreeMap<String, Option<String>>,
    ) -> Result<HubSpotRecord, HubSpotError> {
        if properties.is_empty()
            || properties
                .keys()
                .any(|key| !COMPETITOR_PROPERTIES.contains(&key.as_str()))
        {
            return Err(HubSpotError::Decode("invalid competitor properties".into()));
        }
        match self.patch_object_inner("0-420", id, properties).await {
            // 失敗の本文は読めないので、書こうとした項目の定義を 1 つずつ確かめる (1 つでも 404 なら「項目が無い」)。
            // 一部の項目だけ作られていない場合も、項目が無いと分かるように全部見る (失敗のときだけ、最大 6 回)。
            Err(HubSpotError::Upstream { status: 400 }) => {
                for name in properties.keys() {
                    let definition = self
                        .read_raw(
                            false,
                            &format!("/crm/v3/properties/0-420/{name}"),
                            &[],
                            None,
                        )
                        .await?;
                    if definition.status == 404 {
                        return Err(HubSpotError::Decode(COMPETITOR_PROPERTY_MISSING.into()));
                    }
                }
                Err(HubSpotError::Upstream { status: 400 })
            }
            other => other,
        }
    }

    /// リクロジの求人ID (`id_reclogi`) だけを書く。
    pub(crate) async fn patch_listing_reclogi_id(
        &self,
        id: &str,
        value: &str,
    ) -> Result<HubSpotRecord, HubSpotError> {
        let props = BTreeMap::from([("id_reclogi".to_owned(), Some(value.to_owned()))]);
        self.patch_object_inner("0-420", id, &props).await
    }

    /// `PATCH /crm/v3/objects/{object}/{id}` (プロパティの書き込み。Contact / Company / Deal のみ)。
    ///
    /// **1 回だけ送る** (retry しない・他の呼び出しと相乗りしない)。失敗の扱い (キューに積むか) は呼び出し側が決める
    /// (`crm::write`)。関所と 429 の全員停止は読み取りと同じ。`None` は値の消去 (HubSpot には空文字を送る)。
    /// 成功したら更新後のレコードを返す。
    pub async fn patch_object(
        &self,
        object: &str,
        id: &str,
        properties: &BTreeMap<String, Option<String>>,
    ) -> Result<HubSpotRecord, HubSpotError> {
        // 0-420 (求人) は担当コンサルの webhook (`consultant_webhook`) が `tantou_consultant` を書く
        if !matches!(object, "0-420" | "0-421")
            && !RecordType::ALL.iter().any(|t| t.api_name() == object)
        {
            return Err(HubSpotError::Decode("invalid object".into()));
        }
        self.patch_object_inner(object, id, properties).await
    }

    /// 通話 (Call) のプロパティを書く。HR_HR が作ったプロパティ (文字起こし) だけに使う
    pub async fn patch_call(
        &self,
        id: &str,
        properties: &BTreeMap<String, Option<String>>,
    ) -> Result<HubSpotRecord, HubSpotError> {
        self.patch_object_inner("calls", id, properties).await
    }

    /// 取引の、HR_HR だけが読む項目 (トークの振り返りのランク) を書く。
    /// 画面・案件管理が読む項目ではないので、取引の書き込みの印 (`deal_write_revision`) を動かさない
    /// (動かすと案件管理の読み直しが捨てられる)
    pub async fn patch_deal_own(
        &self,
        id: &str,
        properties: &BTreeMap<String, Option<String>>,
    ) -> Result<HubSpotRecord, HubSpotError> {
        self.patch_object_with("deals", id, properties, false).await
    }

    async fn patch_object_inner(
        &self,
        object: &str,
        id: &str,
        properties: &BTreeMap<String, Option<String>>,
    ) -> Result<HubSpotRecord, HubSpotError> {
        self.patch_object_with(object, id, properties, true).await
    }

    /// `mark_deal_write` が false なら、取引に書いても書き込みの印を動かさない
    async fn patch_object_with(
        &self,
        object: &str,
        id: &str,
        properties: &BTreeMap<String, Option<String>>,
        mark_deal_write: bool,
    ) -> Result<HubSpotRecord, HubSpotError> {
        check_id(id)?;
        let props: serde_json::Map<String, Value> = properties
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone().unwrap_or_default())))
            .collect();
        let body = json!({ "properties": props });
        let path = format!("/crm/v3/objects/{object}/{id}");
        // 書き込みの続き: 同じ保存の読み取りは済んでいるので、新しい読み取りより先に関所を通す
        // (背景の再送 worker は背景のまま)
        let priority = match self.priority {
            Priority::Interactive => Priority::Continuation,
            other => other,
        };
        let result = self
            .raw_once_with(priority, &Method::PATCH, &path, &[], Some(&body))
            .await;
        // 通信不明も保存された可能性がある。再送 worker を含め、古い読み取りを残さない。
        if object == "deals"
            && mark_deal_write
            && result
                .as_ref()
                .map_or(true, |reply| (200..=299).contains(&reply.status))
        {
            self.inner
                .deal_write_revision
                .fetch_add(1, Ordering::AcqRel);
        }
        if object == "0-421" {
            self.inner
                .applicant_write_revision
                .fetch_add(1, Ordering::AcqRel);
        }
        let reply = result?;
        match reply.status {
            200..=299 => {
                let v = reply
                    .body
                    .ok_or_else(|| HubSpotError::Decode("empty body".into()))?;
                parse_record(&v)
            }
            401 | 403 => Err(HubSpotError::Auth {
                status: reply.status,
            }),
            404 => Err(HubSpotError::NotFound),
            429 => Err(HubSpotError::RateLimited),
            s => Err(HubSpotError::Upstream { status: s }),
        }
    }

    /// Email CREATE is never retried by the transport. Caller persists/reconciles its Message-ID.
    pub async fn create_email(
        &self,
        properties: Value,
        deal_id: &str,
        contact_ids: &[String],
    ) -> Result<String, HubSpotError> {
        check_id(deal_id)?;
        let mut associations = vec![
            json!({"to":{"id":deal_id},"types":[{"associationCategory":"HUBSPOT_DEFINED","associationTypeId":210}]}),
        ];
        for id in contact_ids {
            check_id(id)?;
            associations.push(json!({"to":{"id":id},"types":[{"associationCategory":"HUBSPOT_DEFINED","associationTypeId":198}]}));
        }
        let reply = self
            .raw_once_with(
                self.priority,
                &Method::POST,
                "/crm/v3/objects/emails",
                &[],
                Some(&json!({"properties":properties,"associations":associations})),
            )
            .await?;
        let body = email_reply(reply)?;
        body["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .ok_or(HubSpotError::Decode("missing email id".into()))
    }

    /// 取引を 1 件、会社・担当者・ほかの取引と結び付けて新しく作る。**1 回だけ送り、retry しない**。
    /// 呼ぶのは練習の枠 (`flow::practice::out`) だけ。関連の番号は HubSpot の既定
    /// (取引 → 主の会社 5・会社 341・担当者 3・取引 451)
    pub(crate) async fn create_deal(
        &self,
        properties: &BTreeMap<String, String>,
        companies: &[String],
        contacts: &[String],
        deals: &[String],
    ) -> Result<String, HubSpotError> {
        let mut links = Vec::new();
        let mut link = |id: &str, types: &[u16]| -> Result<(), HubSpotError> {
            check_id(id)?;
            let types: Vec<Value> = (types.iter())
                .map(|t| json!({"associationCategory": "HUBSPOT_DEFINED", "associationTypeId": t}))
                .collect();
            links.push(json!({"to": {"id": id}, "types": types}));
            Ok(())
        };
        for (i, id) in companies.iter().enumerate() {
            link(id, if i == 0 { &[5, 341] } else { &[341] })?;
        }
        for id in contacts {
            link(id, &[3])?;
        }
        for id in deals {
            link(id, &[451])?;
        }
        let reply = self
            .raw_once_with(
                self.priority,
                &Method::POST,
                "/crm/v3/objects/deals",
                &[],
                Some(&json!({"properties": properties, "associations": links})),
            )
            .await;
        // 結果が分からないときも、できている可能性がある。案件管理などの古い読み取りを残さない
        self.inner
            .deal_write_revision
            .fetch_add(1, Ordering::AcqRel);
        email_reply(reply?)?["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .ok_or(HubSpotError::Decode("missing deal id".into()))
    }

    /// 商談後メモの Note を取引と関連付けて作る。**1 回だけ送る**。
    pub async fn create_note(
        &self,
        body_html: &str,
        timestamp_iso: &str,
        deal_id: &str,
    ) -> Result<RawReply, HubSpotError> {
        check_id(deal_id)?;
        let body = json!({
            "properties": {"hs_note_body": body_html, "hs_timestamp": timestamp_iso},
            "associations": [{
                "to": {"id": deal_id},
                "types": [{"associationCategory": "HUBSPOT_DEFINED", "associationTypeId": 214}]
            }]
        });
        self.raw_once_with(
            self.priority,
            &Method::POST,
            "/crm/v3/objects/notes",
            &[],
            Some(&body),
        )
        .await
    }

    pub async fn associate_email(
        &self,
        email_id: &str,
        object: &str,
        id: &str,
        association_type: u16,
    ) -> Result<(), HubSpotError> {
        check_id(email_id)?;
        check_id(id)?;
        if !matches!(
            (object, association_type),
            ("deals", 210) | ("contacts", 198)
        ) {
            return Err(HubSpotError::Decode("invalid email association".into()));
        }
        let path = format!(
            "/crm/v3/objects/emails/{email_id}/associations/{object}/{id}/{association_type}"
        );
        email_reply(
            self.raw_once_with(self.priority, &Method::PUT, &path, &[], None)
                .await?,
        )
        .map(|_| ())
    }

    /// `POST /crm/v3/objects/{object}/batch/read` (読み取り。最大 100 件ずつに分割)。
    /// 見つからない ID は結果に含まれないだけでエラーにしない。
    pub async fn batch_read(
        &self,
        object: &str,
        ids: &[String],
        properties: &[&str],
    ) -> Result<Vec<HubSpotRecord>, HubSpotError> {
        check_object(object)?;
        for id in ids {
            check_id(id)?;
        }
        let path = format!("/crm/v3/objects/{object}/batch/read");
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(BATCH_READ_LIMIT) {
            let body = json!({
                "properties": properties,
                "inputs": chunk.iter().map(|id| json!({ "id": id })).collect::<Vec<_>>(),
            });
            let v = self.send(Method::POST, &path, &[], Some(&body)).await?;
            for r in batch_results(&v, "batch read")? {
                out.push(parse_record(r)?);
            }
        }
        Ok(out)
    }

    /// `POST /crm/v3/objects/{object}/batch/read` に `propertiesWithHistory` を付けた読み取り (最大 50 件ずつ)。
    /// 応答の `results[]` をそのまま返す (履歴は `propertiesWithHistory.{名前}[]` の `value` / `timestamp`、新しい順)。
    /// 見つからない ID は結果に含まれないだけでエラーにしない。
    pub async fn batch_read_with_history(
        &self,
        object: &str,
        ids: &[String],
        properties: &[&str],
        history: &[&str],
    ) -> Result<Vec<Value>, HubSpotError> {
        check_object(object)?;
        for id in ids {
            check_id(id)?;
        }
        let path = format!("/crm/v3/objects/{object}/batch/read");
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(HISTORY_READ_LIMIT) {
            let body = json!({
                "properties": properties,
                "propertiesWithHistory": history,
                "inputs": chunk.iter().map(|id| json!({ "id": id })).collect::<Vec<_>>(),
            });
            let v = self.send(Method::POST, &path, &[], Some(&body)).await?;
            out.extend(
                batch_results(&v, "batch read with history")?
                    .iter()
                    .cloned(),
            );
        }
        Ok(out)
    }

    /// `GET /crm/v3/objects/{object}/{id}?properties=..&associations=a,b,..`
    /// 1 回の呼び出しで本体と関連 ID を取る (呼び出し回数を抑えるため)。
    ///
    /// 応答の `associations.{type}.results[].id` (文字列) を関連 ID として返す。`{type}` は
    /// 要求した型名 (複数形: `contacts`, `calls` ...)。次ページがあれば
    /// `associations.{type}.paging.next` が付く → truncated = true。
    /// v3 のこの形では関連ラベルの名前は取れないので `labels` は常に空 Vec。代わりに `type_names` に
    /// `results[].type` (例 `deal_to_company`) を入れる (ラベルは [`Self::association_labels`] の定義から引く)。
    /// 戻り値には要求した型すべてのキーが入る (関連が無ければ空 Vec・false)。
    ///
    /// [推測] 応答のキー名・paging の位置は HubSpot v3 の公開仕様からの想定で、
    /// 実データでの確認はユーザー承認後。偽 HubSpot (テスト) も同じ形を使う。
    pub async fn get_object_with_associations(
        &self,
        object: &str,
        id: &str,
        properties: &[&str],
        to_types: &[&str],
    ) -> Result<(HubSpotRecord, BTreeMap<String, (Vec<AssociationRef>, bool)>), HubSpotError> {
        check_object(object)?;
        check_id(id)?;
        for t in to_types {
            check_object(t)?;
        }
        let path = format!("/crm/v3/objects/{object}/{id}");
        let mut query: Vec<(&str, String)> = Vec::new();
        if !properties.is_empty() {
            query.push(("properties", properties.join(",")));
        }
        if !to_types.is_empty() {
            query.push(("associations", to_types.join(",")));
        }
        let v = self.send(Method::GET, &path, &query, None).await?;
        let record = parse_record(&v)?;
        let mut out: BTreeMap<String, (Vec<AssociationRef>, bool)> = to_types
            .iter()
            .map(|t| (t.to_string(), (Vec::new(), false)))
            .collect();
        for t in to_types {
            let Some(entry) = v.pointer(&format!("/associations/{t}")) else {
                continue;
            };
            // `results` が無い / null (形が崩れた型) は関連 0 件として扱い、本体は返す
            let results = entry
                .get("results")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let mut refs: Vec<AssociationRef> = Vec::with_capacity(results.len());
            for r in results {
                // id の無い 1 件は飛ばす
                let Some(rid) = r.get("id").and_then(id_string) else {
                    continue;
                };
                let ty = r.get("type").and_then(Value::as_str).map(str::to_string);
                // 関連タイプ違いで同じ id が繰り返されることがあるので 1 件にする (型名はまとめて持つ)
                match refs.iter_mut().find(|x| x.id == rid) {
                    Some(existing) => {
                        if let Some(t) = ty {
                            if !existing.type_names.contains(&t) {
                                existing.type_names.push(t);
                            }
                        }
                    }
                    None => refs.push(AssociationRef {
                        id: rid,
                        labels: Vec::new(),
                        type_names: ty.into_iter().collect(),
                    }),
                }
            }
            let more = entry.pointer("/paging/next").is_some_and(|n| !n.is_null());
            out.insert(t.to_string(), (refs, more));
        }
        Ok((record, out))
    }

    /// `POST /crm/v4/associations/{from}/{to}/batch/read` (読み取り。100 件ずつに分割)。
    /// 戻り値は from の ID → 関連 (ラベル付き)。関連の無い from は空 Vec か、キー自体が無い。
    /// 1 from あたりの関連の次ページは追わない (1 ページ分のみ)。
    pub async fn batch_associations(
        &self,
        from: &str,
        to: &str,
        ids: &[String],
    ) -> Result<BTreeMap<String, Vec<AssociationRef>>, HubSpotError> {
        check_object(from)?;
        check_object(to)?;
        for id in ids {
            check_id(id)?;
        }
        let path = format!("/crm/v4/associations/{from}/{to}/batch/read");
        let mut out: BTreeMap<String, Vec<AssociationRef>> = BTreeMap::new();
        for chunk in ids.chunks(BATCH_READ_LIMIT) {
            let body = json!({
                "inputs": chunk.iter().map(|id| json!({ "id": id })).collect::<Vec<_>>(),
            });
            let v = self.send(Method::POST, &path, &[], Some(&body)).await?;
            for r in batch_results(&v, "batch associations")? {
                let Some(from_id) = r.pointer("/from/id").and_then(id_string) else {
                    continue;
                };
                let to_list = r
                    .get("to")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                let (refs, _) = parse_associations(&json!({ "results": to_list }))?;
                out.entry(from_id).or_default().extend(refs);
            }
        }
        Ok(out)
    }

    /// `POST /crm/v4/associations/{from}/{to}/batch/read` を 500 件ずつ (読み取り)。関連先の ID だけを返す。
    /// 大量の ID の関連をまとめて読むとき用 (リストの架電状況)。1 from あたりの関連の次ページは追わない。
    pub async fn batch_association_ids(
        &self,
        from: &str,
        to: &str,
        ids: &[String],
    ) -> Result<std::collections::HashMap<String, Vec<String>>, HubSpotError> {
        self.association_ids(from, to, ids, false).await
    }

    /// `batch_association_ids` と同じだが、「関連が無い」(`NO_ASSOCIATIONS_FOUND`) 以外の失敗が
    /// 1 件でもあれば `Err` にする (一部だけ読めた関連で表を作らないため)。
    pub async fn batch_association_ids_strict(
        &self,
        from: &str,
        to: &str,
        ids: &[String],
    ) -> Result<std::collections::HashMap<String, Vec<String>>, HubSpotError> {
        self.association_ids(from, to, ids, true).await
    }

    /// 関連先の ID を 1 ページ目 (1 件につき 500 件) だけ読む。続きがあれば `more`。関連の無い ID は空で返す。
    /// 失敗した・返らなかった ID は応答に入れない (呼び出し側が「読めなかった」とみなす)
    pub async fn batch_association_id_pages(
        &self,
        from: &str,
        to: &str,
        ids: &[String],
    ) -> Result<std::collections::HashMap<String, AssociationPage>, HubSpotError> {
        check_object(from)?;
        check_object(to)?;
        for id in ids {
            check_id(id)?;
        }
        let path = format!("/crm/v4/associations/{from}/{to}/batch/read");
        let mut out: std::collections::HashMap<String, AssociationPage> =
            std::collections::HashMap::new();
        for chunk in ids.chunks(500) {
            let body = json!({
                "inputs": chunk.iter().map(|id| json!({ "id": id })).collect::<Vec<_>>(),
            });
            let v = self.send(Method::POST, &path, &[], Some(&body)).await?;
            let none = v
                .get("errors")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|e| {
                    e.get("subCategory").and_then(Value::as_str)
                        == Some("crm.associations.NO_ASSOCIATIONS_FOUND")
                })
                .filter_map(|e| e.pointer("/context/fromObjectId")?.as_array())
                .flatten()
                .filter_map(id_string);
            for id in none {
                out.entry(id).or_default();
            }
            for r in batch_results(&v, "batch association id pages")? {
                let Some(from_id) = r.pointer("/from/id").and_then(id_string) else {
                    continue;
                };
                let page = out.entry(from_id).or_default();
                let tos = r.get("to").and_then(Value::as_array).into_iter().flatten();
                page.ids
                    .extend(tos.filter_map(|t| t.get("toObjectId").and_then(id_string)));
                page.more |= r.pointer("/paging/next/after").is_some();
            }
        }
        Ok(out)
    }

    /// `batch_association_ids_strict` に加えて、聞いた ID が全部 (関連あり・関連なしのどちらかで) 返ったかを確かめ、
    /// 1 件に 500 を超える関連があれば続き (`paging.next.after`) を 1 件ずつ読む。関連の無い ID は空の一覧で返す。
    /// 返らなかった ID がある・続きの位置が進まないときは `Err` (取りこぼした関連で表を作らない)
    pub async fn batch_association_ids_complete(
        &self,
        from: &str,
        to: &str,
        ids: &[String],
    ) -> Result<std::collections::HashMap<String, Vec<String>>, HubSpotError> {
        check_object(from)?;
        check_object(to)?;
        for id in ids {
            check_id(id)?;
        }
        let path = format!("/crm/v4/associations/{from}/{to}/batch/read");
        let mut out: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        for chunk in ids.chunks(500) {
            let body = json!({
                "inputs": chunk.iter().map(|id| json!({ "id": id })).collect::<Vec<_>>(),
            });
            let v = self.send(Method::POST, &path, &[], Some(&body)).await?;
            let mut answered: std::collections::HashSet<String> = std::collections::HashSet::new();
            for e in v
                .get("errors")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if e.get("subCategory").and_then(Value::as_str)
                    != Some("crm.associations.NO_ASSOCIATIONS_FOUND")
                {
                    return Err(HubSpotError::Decode(
                        "関連を読めなかったものがあります".into(),
                    ));
                }
                for id in e
                    .pointer("/context/fromObjectId")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(id_string)
                {
                    out.entry(id.clone()).or_default();
                    answered.insert(id);
                }
            }
            let mut more: Vec<(String, String)> = Vec::new();
            for r in batch_results(&v, "batch association ids")? {
                let Some(from_id) = r.pointer("/from/id").and_then(id_string) else {
                    continue;
                };
                let tos = r
                    .get("to")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|t| t.get("toObjectId").and_then(id_string))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                out.entry(from_id.clone()).or_default().extend(tos);
                if let Some(after) = r.pointer("/paging/next/after").and_then(id_string) {
                    more.push((from_id.clone(), after));
                }
                answered.insert(from_id);
            }
            if chunk.iter().any(|id| !answered.contains(id)) {
                return Err(HubSpotError::Decode(
                    "関連の応答に返らなかった ID があります".into(),
                ));
            }
            for (key, first) in more {
                let item = format!("/crm/v4/objects/{from}/{key}/associations/{to}");
                let mut after = Some(first);
                let mut seen = std::collections::HashSet::new();
                while let Some(a) = after {
                    if !seen.insert(a.clone()) {
                        return Err(HubSpotError::Decode("関連の続きの位置が進みません".into()));
                    }
                    let page = self
                        .send(
                            Method::GET,
                            &item,
                            &[("limit", "500".to_string()), ("after", a)],
                            None,
                        )
                        .await?;
                    let tos = page
                        .get("results")
                        .and_then(Value::as_array)
                        .ok_or_else(|| HubSpotError::Decode("associations without results".into()))?
                        .iter()
                        .filter_map(|t| t.get("toObjectId").and_then(id_string));
                    out.entry(key.clone()).or_default().extend(tos);
                    after = page.pointer("/paging/next/after").and_then(id_string);
                }
            }
        }
        Ok(out)
    }

    async fn association_ids(
        &self,
        from: &str,
        to: &str,
        ids: &[String],
        strict: bool,
    ) -> Result<std::collections::HashMap<String, Vec<String>>, HubSpotError> {
        check_object(from)?;
        check_object(to)?;
        for id in ids {
            check_id(id)?;
        }
        let path = format!("/crm/v4/associations/{from}/{to}/batch/read");
        let mut out: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        for chunk in ids.chunks(500) {
            let body = json!({
                "inputs": chunk.iter().map(|id| json!({ "id": id })).collect::<Vec<_>>(),
            });
            let v = self.send(Method::POST, &path, &[], Some(&body)).await?;
            if strict {
                let failed = v
                    .get("errors")
                    .and_then(Value::as_array)
                    .map(|e| {
                        e.iter()
                            .filter(|e| {
                                e.get("subCategory").and_then(Value::as_str)
                                    != Some("crm.associations.NO_ASSOCIATIONS_FOUND")
                            })
                            .count()
                    })
                    .unwrap_or(0);
                if failed > 0 {
                    return Err(HubSpotError::Decode(format!(
                        "関連を読めなかったものがあります ({failed} 件)"
                    )));
                }
            }
            for r in batch_results(&v, "batch association ids")? {
                let Some(from_id) = r.pointer("/from/id").and_then(id_string) else {
                    continue;
                };
                let tos = r
                    .get("to")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|t| t.get("toObjectId").and_then(id_string))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                out.entry(from_id).or_default().extend(tos);
            }
        }
        Ok(out)
    }

    /// `GET /crm/v4/associations/{from}/{to}/labels` (関連ラベルの定義。読み取り)。
    /// `results[]` の `category` / `typeId` / `label` (null は無ラベル)。typeId の無い 1 件は飛ばす。
    pub async fn association_labels(
        &self,
        from: &str,
        to: &str,
    ) -> Result<Vec<AssociationLabelDef>, HubSpotError> {
        check_object(from)?;
        check_object(to)?;
        let path = format!("/crm/v4/associations/{from}/{to}/labels");
        let v = self.send(Method::GET, &path, &[], None).await?;
        let results = v
            .get("results")
            .and_then(Value::as_array)
            .ok_or_else(|| HubSpotError::Decode("association labels without results".into()))?;
        Ok(results
            .iter()
            .filter_map(|r| {
                let type_id = r.get("typeId").and_then(Value::as_u64)?;
                Some(AssociationLabelDef {
                    category: r
                        .get("category")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    type_id,
                    label: r
                        .get("label")
                        .and_then(Value::as_str)
                        .filter(|l| !l.trim().is_empty())
                        .map(str::to_string),
                })
            })
            .collect())
    }

    /// `GET /crm/v4/objects/{from}/{id}/associations/{to}?limit=500`。
    /// 多対多をそのまま返す (1 件に潰さない)。戻り値の bool は次ページが残っていたか。
    pub async fn list_associations(
        &self,
        from: &str,
        id: &str,
        to: &str,
    ) -> Result<(Vec<AssociationRef>, bool), HubSpotError> {
        check_object(from)?;
        check_object(to)?;
        check_id(id)?;
        let path = format!("/crm/v4/objects/{from}/{id}/associations/{to}");
        let v = self
            .send(Method::GET, &path, &[("limit", "500".to_string())], None)
            .await?;
        parse_associations(&v)
    }

    /// `POST /crm/v3/objects/{object}/search` (読み取り)。関所の Search の窓 (本番の既定は 1 秒に 3 回、
    /// [`Self::new`] では `search_min_interval`) で、同時に来た Search を 1 本ずつ間隔を空けて開始する。
    pub async fn search(&self, object: &str, body: Value) -> Result<Value, HubSpotError> {
        check_object(object)?;
        if let Some(l) = &self.lens {
            let plain = Self {
                lens: None,
                ..self.clone()
            };
            // 見え方の側も `search` を呼ぶので、大きさが決まるように箱に入れる
            return Box::pin(l.search(&plain, object, body)).await;
        }
        let path = format!("/crm/v3/objects/{object}/search");
        self.send(Method::POST, &path, &[], Some(&body)).await
    }

    /// `GET /crm/v3/owners?email=..` (読み取り)。メールに対応する HubSpot owner の ID と所属チーム名を返す。
    /// 応答の `email` が要求と (大文字小文字を除いて) 一致する有効な (archived でない) ものだけ採用する (曖昧一致を避ける)。
    /// 見つからなければ `Ok(None)`。`teams` は応答の `teams[].name` (空・欠落は空の一覧)。
    pub async fn owner_by_email(&self, email: &str) -> Result<Option<OwnerRef>, HubSpotError> {
        let email = email.trim();
        if email.is_empty() || email.len() > 320 {
            return Ok(None);
        }
        let v = self
            .send(
                Method::GET,
                "/crm/v3/owners",
                &[("email", email.to_string()), ("limit", "10".to_string())],
                None,
            )
            .await?;
        let results = v
            .get("results")
            .and_then(Value::as_array)
            .ok_or_else(|| HubSpotError::Decode("owners without results".into()))?;
        Ok(results.iter().find_map(|r| {
            let same = r
                .get("email")
                .and_then(Value::as_str)
                .is_some_and(|e| e.trim().eq_ignore_ascii_case(email));
            let archived = r.get("archived").and_then(Value::as_bool).unwrap_or(false);
            if !same || archived {
                return None;
            }
            let id = r.get("id").and_then(id_string)?;
            let teams = r
                .get("teams")
                .and_then(Value::as_array)
                .map(|ts| {
                    ts.iter()
                        .filter_map(|t| t.get("name").and_then(Value::as_str))
                        .map(|n| n.trim().to_string())
                        .filter(|n| !n.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            Some(OwnerRef { id, teams })
        }))
    }

    /// 最後に観測したレート制限ヘッダ
    pub fn last_rate_limit(&self) -> Option<RateLimitSnapshot> {
        self.inner.rate_limit.lock().ok().and_then(|g| g.clone())
    }

    /// 型を決めていない読み取り 1 回 (求人票コピーの読み取りが使う)。**retry しない** (呼び出し側の決まりで行う)。
    /// 関所・相乗り・429 の全員停止・ヘッダの記録はほかの呼び出しと同じ。
    ///
    /// `path` は `/crm/` で始まり、英数字と `/ - _ .` だけ・`..` / `//` を含まないものに限る
    /// (ID をパスに入れる前に呼び出し側でも確かめる)。`post` は HubSpot の batch/read 等の読み取りだけに使う。
    pub async fn read_raw(
        &self,
        post: bool,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> Result<RawReply, HubSpotError> {
        let safe = path.starts_with("/crm/")
            && !path.contains("..")
            && !path.contains("//")
            && path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.'));
        if !safe {
            return Err(HubSpotError::Decode("invalid path".into()));
        }
        let method = if post { Method::POST } else { Method::GET };
        self.spend()?;
        let key = flight_key("raw", self.priority, &method, path, query, body);
        let mut reply = self
            .inner
            .raw_flights
            .run(key, &self.inner.gateway, || {
                self.raw_once(&method, path, query, body)
            })
            .await?;
        if let Some(v) = &mut reply.body {
            self.lay(path, query, body, v);
        }
        Ok(reply)
    }

    async fn raw_once(
        &self,
        method: &Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> Result<RawReply, HubSpotError> {
        self.raw_once_with(self.priority, method, path, query, body)
            .await
    }

    async fn raw_once_with(
        &self,
        priority: Priority,
        method: &Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> Result<RawReply, HubSpotError> {
        // 見え方を付けた複製は読むだけ
        let reads =
            *method == Method::GET || path.ends_with("/batch/read") || path.ends_with("/search");
        if self.lens.is_some() && !reads {
            return Err(HubSpotError::Auth { status: 403 });
        }
        let lane = lane_of(path);
        self.inner
            .gateway
            .acquire(lane, priority)
            .await
            .map_err(|_| HubSpotError::Busy)?;
        self.inner.gateway.record_call(endpoint_group(path), lane);
        let url = format!("{}{}", self.inner.base_url, path);
        let mut req = self
            .inner
            .http
            .request(method.clone(), url)
            .header(AUTHORIZATION, format!("Bearer {}", self.inner.token));
        if !query.is_empty() {
            req = req.query(query);
        }
        if let Some(b) = body {
            req = req.json(b);
        }
        let resp = req.send().await.map_err(|e| {
            if e.is_timeout() {
                HubSpotError::Timeout
            } else {
                HubSpotError::Transport(transport_message(e))
            }
        })?;
        self.record_rate_limit(resp.headers());
        let status = resp.status();
        let retry_after_secs = header_u64(resp.headers(), RETRY_AFTER.as_str());
        if status == StatusCode::TOO_MANY_REQUESTS {
            self.inner
                .gateway
                .on_rate_limited(retry_after(resp.headers()));
        }
        if !status.is_success() {
            return Ok(RawReply {
                status: status.as_u16(),
                retry_after_secs,
                body: None,
            });
        }
        let bytes = resp.bytes().await.map_err(|e| {
            if e.is_timeout() {
                HubSpotError::Timeout
            } else {
                HubSpotError::Transport(transport_message(e))
            }
        })?;
        crate::mem_watch::received(crate::mem_watch::Peer::HubSpot, bytes.len());
        let v = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice::<Value>(&bytes)
                .map_err(|_| HubSpotError::Decode("invalid json".into()))?
        };
        Ok(RawReply {
            status: status.as_u16(),
            retry_after_secs,
            body: Some(v),
        })
    }

    /// retry 込みで 1 リクエストを送り、JSON を返す。同じ読み取りが走っていれば相乗りする。
    async fn send(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> Result<Value, HubSpotError> {
        self.spend()?;
        let key = flight_key("json", self.priority, &method, path, query, body);
        let mut v = self
            .inner
            .flights
            .run(key, &self.inner.gateway, || {
                self.send_uncoalesced(&method, path, query, body)
            })
            .await?;
        self.lay(path, query, body, &mut v);
        Ok(v)
    }

    async fn send_uncoalesced(
        &self,
        method: &Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> Result<Value, HubSpotError> {
        let url = format!("{}{}", self.inner.base_url, path);
        let lane = lane_of(path);
        let group = endpoint_group(path);
        let mut attempt: u32 = 0;
        loop {
            // 1 回の送信ごとに関所の許可を得る (retry も数える。429 の停止中はここで待つ)
            self.inner
                .gateway
                .acquire(lane, self.priority)
                .await
                .map_err(|_| HubSpotError::Busy)?;
            self.inner.gateway.record_call(group, lane);
            match self.try_once(method, &url, query, body).await {
                Attempt::Ok(v) => return Ok(v),
                Attempt::Fatal(e) => return Err(e),
                Attempt::Retryable { err, wait } => {
                    let exp = self
                        .inner
                        .opts
                        .retry_base_delay
                        .saturating_mul(2u32.saturating_pow(attempt));
                    let mut backoff = wait.unwrap_or(exp);
                    if err == HubSpotError::RateLimited {
                        // Retry-After が 0 や小さい値でも最低待ち時間は守る
                        backoff = backoff.max(self.inner.opts.rate_limited_min_wait);
                    }
                    let backoff = backoff.min(MAX_RETRY_WAIT);
                    // 裏の読み取りは、混んでいる (429) ときだけ長く待ってやり直す
                    let patient = (err == HubSpotError::RateLimited)
                        .then(|| self.patient_wait(attempt, backoff))
                        .flatten();
                    if attempt >= self.inner.opts.max_retries && patient.is_none() {
                        return Err(err);
                    }
                    if let Some(b) = &self.budget {
                        b.used.fetch_add(1, Ordering::AcqRel);
                    }
                    let backoff = patient.unwrap_or(backoff);
                    tracing::warn!(
                        error_kind = err.error_kind(),
                        attempt = attempt + 1,
                        wait_ms = backoff.as_millis() as u64,
                        "HubSpot API を retry します"
                    );
                    tokio::time::sleep(backoff).await;
                    attempt += 1;
                }
            }
        }
    }

    async fn try_once(
        &self,
        method: &Method,
        url: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> Attempt {
        let mut req = self
            .inner
            .http
            .request(method.clone(), url)
            .header(AUTHORIZATION, format!("Bearer {}", self.inner.token));
        if !query.is_empty() {
            req = req.query(query);
        }
        if let Some(b) = body {
            req = req.json(b);
        }
        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) if e.is_timeout() => {
                return Attempt::Retryable {
                    err: HubSpotError::Timeout,
                    wait: None,
                }
            }
            Err(e) => return Attempt::Fatal(HubSpotError::Transport(transport_message(e))),
        };
        self.record_rate_limit(resp.headers());
        let status = resp.status();
        if status.is_success() {
            return match resp.bytes().await {
                Ok(bytes) => {
                    crate::mem_watch::received(crate::mem_watch::Peer::HubSpot, bytes.len());
                    match serde_json::from_slice::<Value>(&bytes) {
                        Ok(v) => Attempt::Ok(v),
                        Err(_) => Attempt::Fatal(HubSpotError::Decode("invalid json".into())),
                    }
                }
                Err(e) if e.is_timeout() => Attempt::Retryable {
                    err: HubSpotError::Timeout,
                    wait: None,
                },
                Err(e) => Attempt::Fatal(HubSpotError::Transport(transport_message(e))),
            };
        }
        let code = status.as_u16();
        match status {
            StatusCode::TOO_MANY_REQUESTS => {
                let wait = retry_after(resp.headers());
                // この要求だけでなく、関所を通る全員を Retry-After の間止める
                self.inner.gateway.on_rate_limited(wait);
                Attempt::Retryable {
                    err: HubSpotError::RateLimited,
                    wait,
                }
            }
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                Attempt::Fatal(HubSpotError::Auth { status: code })
            }
            StatusCode::NOT_FOUND => Attempt::Fatal(HubSpotError::NotFound),
            s if s.is_server_error() => Attempt::Retryable {
                err: HubSpotError::Upstream { status: code },
                wait: None,
            },
            _ => Attempt::Fatal(HubSpotError::Upstream { status: code }),
        }
    }

    fn record_rate_limit(&self, headers: &HeaderMap) {
        self.inner.gateway.record_headers(headers);
        let snap = RateLimitSnapshot {
            max: header_u64(headers, "x-hubspot-ratelimit-max"),
            remaining: header_u64(headers, "x-hubspot-ratelimit-remaining"),
            daily_remaining: header_u64(headers, "x-hubspot-ratelimit-daily-remaining"),
        };
        if snap.max.is_none() && snap.remaining.is_none() && snap.daily_remaining.is_none() {
            // Search の応答などヘッダが無い場合は前回値を残す
            return;
        }
        if let (Some(max), Some(remaining)) = (snap.max, snap.remaining) {
            if max > 0 && remaining.saturating_mul(10) < max {
                tracing::warn!(
                    max,
                    remaining,
                    daily_remaining = snap.daily_remaining,
                    "HubSpot API のレート制限の残りが 10% 未満です"
                );
            }
        }
        if let Ok(mut g) = self.inner.rate_limit.lock() {
            *g = Some(snap);
        }
    }
}

/// Search の窓を使うパスか
fn lane_of(path: &str) -> Lane {
    if path.ends_with("/search") {
        Lane::Search
    } else {
        Lane::General
    }
}

/// 相乗りの鍵 (種類・優先度・メソッド・パス・query・本文)。優先度を入れるのは、画面の操作が背景の取得に
/// 相乗りして背景の列で待たされないようにするため
fn flight_key(
    kind: &str,
    priority: Priority,
    method: &Method,
    path: &str,
    query: &[(&str, String)],
    body: Option<&Value>,
) -> String {
    let q = serde_json::to_string(query).unwrap_or_default();
    let b = body.map(Value::to_string).unwrap_or_default();
    format!(
        "{kind}\u{1f}{}\u{1f}{method}\u{1f}{path}\u{1f}{q}\u{1f}{b}",
        priority.as_str()
    )
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod client_tests;

fn email_reply(reply: RawReply) -> Result<Value, HubSpotError> {
    match reply.status {
        200..=299 => Ok(reply.body.unwrap_or(Value::Null)),
        401 | 403 => Err(HubSpotError::Auth {
            status: reply.status,
        }),
        429 => Err(HubSpotError::RateLimited),
        status => Err(HubSpotError::Upstream { status }),
    }
}
