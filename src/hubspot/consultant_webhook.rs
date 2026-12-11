//! 取引の「コンサル担当」(`consultant`) が変わったら、関連する求人・アポへ即座に写す HubSpot webhook (ADR-039)。
//!
//! - 受け口: `POST /api/hubspot/webhooks` (ログイン不要・CSRF 対象外。署名 v3 で HubSpot からの要求か確かめる)
//! - `HUBSPOT_WEBHOOK_CLIENT_SECRET` と `HUBSPOT_WEBHOOK_PUBLIC_URL` の両方が無ければ 404 (機能 OFF)
//! - 受け取ったらすぐ 200 を返し、処理は背景のタスクで行う (HubSpot の再送を招かない)
//! - 写す先:
//!   - 求人 (`0-420`) のうち `genkeiyaku_deal_id` が変わった取引の ID と同じもの → `tantou_consultant` = 担当者 ID
//!   - それらの求人に関連するアポ (`0-421`) のうち、関連する求人が**全部**その取引のもの → `dandangkonsarutanto` = 担当者の氏名
//! - 「今の契約の取引」の決まりは Python 側 (`sync_consultant.py`、別リポ) が持ち、`genkeiyaku_deal_id` を夜間に整える。
//!   ここはそれを読むだけ。取りこぼし・曖昧なアポは夜間の突き合わせが直す (再送キューは持たない)
//! - 値はイベントの `propertyValue` を信じず、毎回取引の現在値を読み直す (イベントは順不同で届く)
//! - 同じ値は書かない。ほかの項目には触らない (`oubo_kakutokusha` は Python 側の作成時の記録なので書かない)
//! - ログには ID・件数・HTTP ステータスだけを出す (氏名・メール・レコードの中身は出さない)
//! - 重複イベントの除外と取引ごとのまとめはプロセス内のメモリ (単一インスタンス前提)

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::{
    body::Bytes,
    extract::{Extension, OriginalUri},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Router,
};
use base64::Engine as _;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

use super::client::parse_record;
use super::{HubSpotClient, HubSpotError, HubSpotRecord};

/// 受け口のパス (HubSpot の webhook の宛先に登録する URL のパス部分)
pub const ROUTE_PATH: &str = "/api/hubspot/webhooks";

const DEAL_PROPERTY: &str = "consultant";
const LISTING_OBJECT: &str = "0-420";
const APPOINTMENT_OBJECT: &str = "0-421";
const LISTING_DEAL_PROPERTY: &str = "genkeiyaku_deal_id";
const LISTING_CONSULTANT_PROPERTY: &str = "tantou_consultant";
const APPOINTMENT_NAME_PROPERTY: &str = "dandangkonsarutanto";

/// 署名の時刻がこれより古い (未来にずれている) 要求は断る (HubSpot の文書: 5 分)
const MAX_TIMESTAMP_SKEW_MS: u64 = 5 * 60 * 1000;
/// 同じ eventId を覚えておく時間 (HubSpot の再送を捨てる)
const EVENT_TTL: Duration = Duration::from_secs(60 * 60);
/// 覚えておく eventId の上限 (超えたら一番古いものから捨てる)
const MAX_SEEN_EVENTS: usize = 50_000;
/// 求人の Search の 1 ページ (HubSpot の上限 200)
const SEARCH_PAGE: usize = 200;
/// 求人の Search で追うページの上限 (Search は 10,000 件まで)
const MAX_SEARCH_PAGES: usize = 50;

// ---------------------------------------------------------------------------
// 設定
// ---------------------------------------------------------------------------

/// webhook の設定。秘密は Debug に出さない
#[derive(Clone)]
pub struct WebhookConfig {
    client_secret: String,
    /// HubSpot に登録した宛先の URL (https://…/api/hubspot/webhooks)。署名の URI はこれを使う
    /// (Render の proxy の内側では Host ヘッダを信用しない)
    public_url: String,
}

impl std::fmt::Debug for WebhookConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebhookConfig")
            .field("client_secret", &"***")
            .field("public_url", &self.public_url)
            .finish()
    }
}

impl WebhookConfig {
    pub fn new(client_secret: &str, public_url: &str) -> Option<Self> {
        let client_secret = client_secret.trim();
        let public_url = public_url.trim();
        if client_secret.is_empty() || !public_url.starts_with("https://") {
            return None;
        }
        Some(Self {
            client_secret: client_secret.to_string(),
            public_url: public_url.to_string(),
        })
    }

    /// `HUBSPOT_WEBHOOK_CLIENT_SECRET` と `HUBSPOT_WEBHOOK_PUBLIC_URL` (https://) が両方あるときだけ `Some`
    pub fn from_env() -> Option<Self> {
        let secret = std::env::var("HUBSPOT_WEBHOOK_CLIENT_SECRET").unwrap_or_default();
        if secret.trim().is_empty() {
            return None;
        }
        let url = std::env::var("HUBSPOT_WEBHOOK_PUBLIC_URL").unwrap_or_default();
        let cfg = Self::new(&secret, &url);
        if cfg.is_none() {
            tracing::warn!(
                "HubSpot webhook: HUBSPOT_WEBHOOK_PUBLIC_URL が https:// の URL でないため無効にします"
            );
        }
        cfg
    }
}

// ---------------------------------------------------------------------------
// 署名 v3
// ---------------------------------------------------------------------------

fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(k.map(|b| b ^ 0x36));
    inner.update(msg);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(k.map(|b| b ^ 0x5c));
    outer.update(inner);
    outer.finalize().into()
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// HubSpot の文書どおり、URI の中の次の文字の URL エンコードだけを戻す
/// (`%3A : %2F / %3F ? %40 @ %21 ! %24 $ %27 ' %28 ( %29 ) %2A * %2C , %3B ;`)。ほかの `%xx` はそのまま
pub(crate) fn decode_signature_uri(uri: &str) -> String {
    let bytes = uri.as_bytes();
    let mut out = String::with_capacity(uri.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit()
        {
            let code = uri[i + 1..i + 3].to_ascii_uppercase();
            let ch = match code.as_str() {
                "3A" => Some(':'),
                "2F" => Some('/'),
                "3F" => Some('?'),
                "40" => Some('@'),
                "21" => Some('!'),
                "24" => Some('$'),
                "27" => Some('\''),
                "28" => Some('('),
                "29" => Some(')'),
                "2A" => Some('*'),
                "2C" => Some(','),
                "3B" => Some(';'),
                _ => None,
            };
            if let Some(c) = ch {
                out.push(c);
                i += 3;
                continue;
            }
        }
        // ASCII 以外を含みうるので 1 文字ずつ写す
        let c = uri[i..].chars().next().unwrap_or_default();
        out.push(c);
        i += c.len_utf8().max(1);
    }
    out
}

/// 署名に使う URI。登録した URL に、実際の要求の query を足す (登録 URL が query を持たないとき)
pub(crate) fn signature_uri(public_url: &str, query: Option<&str>) -> String {
    let base = match query.filter(|q| !q.is_empty()) {
        Some(q) if !public_url.contains('?') => format!("{public_url}?{q}"),
        _ => public_url.to_string(),
    };
    decode_signature_uri(&base)
}

/// v3 の署名: base64(HMAC-SHA256(secret, method + uri + body + timestamp))
pub(crate) fn sign_v3(
    secret: &str,
    method: &str,
    uri: &str,
    body: &[u8],
    timestamp: &str,
) -> String {
    let mut msg = Vec::with_capacity(method.len() + uri.len() + body.len() + timestamp.len());
    msg.extend_from_slice(method.as_bytes());
    msg.extend_from_slice(uri.as_bytes());
    msg.extend_from_slice(body);
    msg.extend_from_slice(timestamp.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(hmac_sha256(secret.as_bytes(), &msg))
}

/// 署名を確かめる理由 (ログ用。秘密や本文は含めない)
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum VerifyError {
    MissingHeader,
    BadTimestamp,
    Expired,
    Mismatch,
}

/// 時刻 (ミリ秒) の古さと署名を確かめる。`now_ms` は今の UNIX ミリ秒
pub(crate) fn verify_v3(
    cfg: &WebhookConfig,
    method: &str,
    query: Option<&str>,
    body: &[u8],
    signature: Option<&str>,
    timestamp: Option<&str>,
    now_ms: i64,
) -> Result<(), VerifyError> {
    let (Some(signature), Some(timestamp)) = (signature, timestamp) else {
        return Err(VerifyError::MissingHeader);
    };
    let timestamp = timestamp.trim();
    let ts: i64 = timestamp.parse().map_err(|_| VerifyError::BadTimestamp)?;
    if now_ms.abs_diff(ts) > MAX_TIMESTAMP_SKEW_MS {
        return Err(VerifyError::Expired);
    }
    let uri = signature_uri(&cfg.public_url, query);
    let want = sign_v3(&cfg.client_secret, method, &uri, body, timestamp);
    if ct_eq(want.as_bytes(), signature.trim().as_bytes()) {
        Ok(())
    } else {
        Err(VerifyError::Mismatch)
    }
}

// ---------------------------------------------------------------------------
// イベント
// ---------------------------------------------------------------------------

fn id_string(v: &Value) -> Option<String> {
    let s = match v {
        Value::Number(n) => n.as_u64()?.to_string(),
        Value::String(s) => s.trim().to_string(),
        _ => return None,
    };
    (!s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit())).then_some(s)
}

/// 処理する 1 件 (取引の consultant の変更)
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConsultantEvent {
    pub event_id: Option<String>,
    pub deal_id: String,
}

/// 本文 (イベントの配列) から、取引の `consultant` の変更だけを取り出す。配列でなければ `None`
pub(crate) fn parse_events(body: &[u8]) -> Option<Vec<ConsultantEvent>> {
    let v: Value = serde_json::from_slice(body).ok()?;
    let arr = v.as_array()?;
    Some(
        arr.iter()
            .filter(|e| {
                e.get("subscriptionType").and_then(Value::as_str) == Some("deal.propertyChange")
                    && e.get("propertyName").and_then(Value::as_str) == Some(DEAL_PROPERTY)
            })
            .filter_map(|e| {
                Some(ConsultantEvent {
                    event_id: e.get("eventId").and_then(id_string),
                    deal_id: e.get("objectId").and_then(id_string)?,
                })
            })
            .collect(),
    )
}

/// 一度見た eventId (再送の除外)。プロセス内だけ
#[derive(Default)]
pub(crate) struct SeenEvents {
    map: HashMap<String, Instant>,
}

impl SeenEvents {
    /// 初めてなら true (覚える)。期限切れは捨てる
    pub(crate) fn first_time(&mut self, event_id: &str, now: Instant) -> bool {
        self.map
            .retain(|_, at| now.saturating_duration_since(*at) < EVENT_TTL);
        if self.map.contains_key(event_id) {
            return false;
        }
        if self.map.len() >= MAX_SEEN_EVENTS {
            if let Some(oldest) = self
                .map
                .iter()
                .min_by_key(|(_, at)| **at)
                .map(|(k, _)| k.clone())
            {
                self.map.remove(&oldest);
            }
        }
        self.map.insert(event_id.to_string(), now);
        true
    }
}

/// 再送を除き、取引 ID を重複なしで返す (同じ取引の複数イベントは 1 回の処理にまとめる)
pub(crate) fn dedupe_deals(
    events: &[ConsultantEvent],
    seen: &mut SeenEvents,
    now: Instant,
) -> Vec<String> {
    let mut out = BTreeSet::new();
    for e in events {
        if let Some(id) = &e.event_id {
            if !seen.first_time(id, now) {
                continue;
            }
        }
        out.insert(e.deal_id.clone());
    }
    out.into_iter().collect()
}

// ---------------------------------------------------------------------------
// 書く値の決定 (純粋関数)
// ---------------------------------------------------------------------------

/// 担当者の氏名。Python 側と同じ: `NFKC(last.strip() + first.strip())` から半角・全角の空白を除く
pub fn owner_display_name(last: &str, first: &str) -> String {
    format!("{}{}", last.trim(), first.trim())
        .nfkc()
        .collect::<String>()
        .replace([' ', '\u{3000}'], "")
}

fn prop<'a>(r: &'a HubSpotRecord, name: &str) -> &'a str {
    r.properties
        .get(name)
        .and_then(|v| v.as_deref())
        .unwrap_or("")
}

/// 書く求人 (id) の一覧。`genkeiyaku_deal_id` が取引と一致し、`tantou_consultant` が違うものだけ
pub(crate) fn plan_listing_updates(
    listings: &[HubSpotRecord],
    deal_id: &str,
    consultant: &str,
) -> Vec<String> {
    listings
        .iter()
        .filter(|l| prop(l, LISTING_DEAL_PROPERTY).trim() == deal_id)
        .filter(|l| prop(l, LISTING_CONSULTANT_PROPERTY).trim() != consultant)
        .map(|l| l.id.clone())
        .collect()
}

/// アポの書く先の判定結果
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct AppointmentPlan {
    /// 書くアポ
    pub write: Vec<String>,
    /// 値が同じで書かないアポ
    pub unchanged: usize,
    /// 関連する求人に別の取引のものが混ざっていて書かないアポ
    pub ambiguous: usize,
}

/// アポ (id → 現在の氏名) のうち、関連する求人が 1 件以上あって全部 `genkeiyaku_deal_id == deal_id` のものだけ、
/// 氏名が違えば書く。`listing_deal` は求人 id → `genkeiyaku_deal_id` (分からない求人は一致しない扱い)
pub(crate) fn plan_appointment_updates(
    appointments: &BTreeMap<String, String>,
    appointment_listings: &BTreeMap<String, Vec<String>>,
    listing_deal: &HashMap<String, String>,
    deal_id: &str,
    name: &str,
) -> AppointmentPlan {
    let mut plan = AppointmentPlan::default();
    for (appt_id, current) in appointments {
        let listings = appointment_listings
            .get(appt_id)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let all_match = !listings.is_empty()
            && listings
                .iter()
                .all(|l| listing_deal.get(l).is_some_and(|d| d.trim() == deal_id));
        if !all_match {
            plan.ambiguous += 1;
        } else if current.trim() == name {
            plan.unchanged += 1;
        } else {
            plan.write.push(appt_id.clone());
        }
    }
    plan
}

// ---------------------------------------------------------------------------
// HubSpot とのやり取り
// ---------------------------------------------------------------------------

/// 1 取引の処理結果 (ログ用の件数)
#[derive(Debug, Default)]
struct SyncSummary {
    listings_found: usize,
    listings_written: usize,
    listings_failed: usize,
    appointments_found: usize,
    appointments_written: usize,
    appointments_unchanged: usize,
    appointments_ambiguous: usize,
    appointments_failed: usize,
    appointments_skipped_no_name: bool,
}

/// 担当者の氏名。無効になった担当者も `archived=true` で読み直して氏名を返す。見つからなければ `None`
async fn resolve_owner_name(
    client: &HubSpotClient,
    owner_id: &str,
) -> Result<Option<String>, HubSpotError> {
    let owner = match client.owner_by_id(owner_id, false).await {
        Ok(v) => v,
        Err(HubSpotError::NotFound) => match client.owner_by_id(owner_id, true).await {
            Ok(v) => v,
            Err(HubSpotError::NotFound) => return Ok(None),
            Err(e) => return Err(e),
        },
        Err(e) => return Err(e),
    };
    let s = |k: &str| {
        owner
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    Ok(Some(owner_display_name(&s("lastName"), &s("firstName"))))
}

/// `genkeiyaku_deal_id == deal_id` の求人を全ページ読む
async fn search_listings(
    client: &HubSpotClient,
    deal_id: &str,
) -> Result<Vec<HubSpotRecord>, HubSpotError> {
    let mut out = Vec::new();
    let mut after: Option<String> = None;
    for _ in 0..MAX_SEARCH_PAGES {
        let mut body = json!({
            "filterGroups": [{ "filters": [{
                "propertyName": LISTING_DEAL_PROPERTY,
                "operator": "EQ",
                "value": deal_id,
            }]}],
            "properties": [LISTING_DEAL_PROPERTY, LISTING_CONSULTANT_PROPERTY],
            "sorts": [{ "propertyName": "hs_object_id", "direction": "ASCENDING" }],
            "limit": SEARCH_PAGE,
        });
        if let Some(a) = &after {
            body["after"] = json!(a);
        }
        let v = client.search(LISTING_OBJECT, body).await?;
        let results = v
            .get("results")
            .and_then(Value::as_array)
            .ok_or_else(|| HubSpotError::Decode("search without results".into()))?;
        for r in results {
            out.push(parse_record(r)?);
        }
        after = v.pointer("/paging/next/after").and_then(|a| match a {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        });
        if after.is_none() {
            return Ok(out);
        }
    }
    tracing::warn!(
        deal_id,
        "HubSpot webhook: 求人の検索が上限のページ数に達しました"
    );
    Ok(out)
}

async fn patch_one(
    client: &HubSpotClient,
    object: &str,
    id: &str,
    name: &str,
    value: &str,
) -> bool {
    let props = BTreeMap::from([(name.to_string(), Some(value.to_string()))]);
    match client.patch_object(object, id, &props).await {
        Ok(_) => true,
        Err(e) => {
            tracing::warn!(
                object,
                record_id = id,
                error_kind = e.error_kind(),
                status = upstream_status(&e),
                "HubSpot webhook: 書き込みに失敗しました"
            );
            false
        }
    }
}

pub(crate) fn upstream_status(e: &HubSpotError) -> u16 {
    match e {
        HubSpotError::Auth { status } | HubSpotError::Upstream { status } => *status,
        HubSpotError::NotFound => 404,
        HubSpotError::RateLimited => 429,
        _ => 0,
    }
}

/// 1 取引の担当コンサルを求人・アポへ写す
async fn sync_deal(client: &HubSpotClient, deal_id: &str) -> Result<SyncSummary, HubSpotError> {
    let mut sum = SyncSummary::default();
    // イベントの値は使わず現在値を読む (相乗りすると古い値を受け取ることがあるので fresh)
    let deal = client
        .get_object_fresh("deals", deal_id, &[DEAL_PROPERTY])
        .await?;
    let consultant = prop(&deal, DEAL_PROPERTY).trim().to_string();

    // 氏名 (空なら空を書く)。読めなければ求人だけ書いてアポは夜間に任せる
    let name: Option<String> = if consultant.is_empty() {
        Some(String::new())
    } else {
        match resolve_owner_name(client, &consultant).await {
            Ok(n) => n,
            Err(e) => {
                tracing::warn!(
                    deal_id,
                    error_kind = e.error_kind(),
                    "HubSpot webhook: 担当者を読めませんでした"
                );
                None
            }
        }
    };

    let listings = search_listings(client, deal_id).await?;
    sum.listings_found = listings.len();
    for id in plan_listing_updates(&listings, deal_id, &consultant) {
        if patch_one(
            client,
            LISTING_OBJECT,
            &id,
            LISTING_CONSULTANT_PROPERTY,
            &consultant,
        )
        .await
        {
            sum.listings_written += 1;
        } else {
            sum.listings_failed += 1;
        }
    }

    let Some(name) = name else {
        sum.appointments_skipped_no_name = true;
        return Ok(sum);
    };
    let listing_ids: Vec<String> = listings
        .iter()
        .filter(|l| prop(l, LISTING_DEAL_PROPERTY).trim() == deal_id)
        .map(|l| l.id.clone())
        .collect();
    if listing_ids.is_empty() {
        return Ok(sum);
    }
    let to_appts = client
        .batch_associations(LISTING_OBJECT, APPOINTMENT_OBJECT, &listing_ids)
        .await?;
    let appt_ids: Vec<String> = to_appts
        .values()
        .flatten()
        .map(|a| a.id.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    sum.appointments_found = appt_ids.len();
    if appt_ids.is_empty() {
        return Ok(sum);
    }
    let appointment_listings: BTreeMap<String, Vec<String>> = client
        .batch_associations(APPOINTMENT_OBJECT, LISTING_OBJECT, &appt_ids)
        .await?
        .into_iter()
        .map(|(k, v)| (k, v.into_iter().map(|a| a.id).collect()))
        .collect();
    let mut listing_deal: HashMap<String, String> = listings
        .iter()
        .map(|l| (l.id.clone(), prop(l, LISTING_DEAL_PROPERTY).to_string()))
        .collect();
    // 検索で見つからなかった求人 (別の取引のもの、または検索の反映待ち) は値を読んで確かめる
    let unknown: Vec<String> = appointment_listings
        .values()
        .flatten()
        .filter(|l| !listing_deal.contains_key(*l))
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if !unknown.is_empty() {
        for r in client
            .batch_read(LISTING_OBJECT, &unknown, &[LISTING_DEAL_PROPERTY])
            .await?
        {
            let d = prop(&r, LISTING_DEAL_PROPERTY).to_string();
            listing_deal.insert(r.id, d);
        }
    }
    let appointments: BTreeMap<String, String> = client
        .batch_read(APPOINTMENT_OBJECT, &appt_ids, &[APPOINTMENT_NAME_PROPERTY])
        .await?
        .into_iter()
        .map(|r| {
            let v = prop(&r, APPOINTMENT_NAME_PROPERTY).to_string();
            (r.id, v)
        })
        .collect();
    let plan = plan_appointment_updates(
        &appointments,
        &appointment_listings,
        &listing_deal,
        deal_id,
        &name,
    );
    sum.appointments_unchanged = plan.unchanged;
    sum.appointments_ambiguous = plan.ambiguous;
    for id in plan.write {
        if patch_one(
            client,
            APPOINTMENT_OBJECT,
            &id,
            APPOINTMENT_NAME_PROPERTY,
            &name,
        )
        .await
        {
            sum.appointments_written += 1;
        } else {
            sum.appointments_failed += 1;
        }
    }
    Ok(sum)
}

// ---------------------------------------------------------------------------
// 受け口
// ---------------------------------------------------------------------------

/// 取引ごとの処理の状態 (同じ取引の処理は 1 本だけ。処理中に来たら終わってからもう 1 回だけ回す)
#[derive(Default)]
pub(crate) struct DealRuns {
    /// 処理中の取引 → 処理中に新しいイベントが来たか
    running: HashMap<String, bool>,
}

impl DealRuns {
    /// 走らせてよいなら true。処理中なら「もう 1 回」の印を付けて false
    pub(crate) fn start(&mut self, deal_id: &str) -> bool {
        match self.running.get_mut(deal_id) {
            Some(again) => {
                *again = true;
                false
            }
            None => {
                self.running.insert(deal_id.to_string(), false);
                true
            }
        }
    }

    /// 終わった。もう 1 回回すなら true (印を下ろして処理中のまま)
    pub(crate) fn finish(&mut self, deal_id: &str) -> bool {
        match self.running.get_mut(deal_id) {
            Some(again) if *again => {
                *again = false;
                true
            }
            _ => {
                self.running.remove(deal_id);
                false
            }
        }
    }
}

/// 取引ごとの処理を背景で回す役。webhook と定期の読み取り (`consultant_poll`) で共有し、
/// 同じ取引の処理が同時に 2 本走らないようにする (処理中に来た分は終わってから 1 回だけやり直す)
#[derive(Default)]
pub(crate) struct DealRunner {
    runs: Mutex<DealRuns>,
}

impl DealRunner {
    /// プロセスで 1 つ (単一インスタンス前提)
    pub(crate) fn global() -> Arc<DealRunner> {
        static RUNNER: OnceLock<Arc<DealRunner>> = OnceLock::new();
        RUNNER.get_or_init(Arc::default).clone()
    }

    /// 背景で 1 取引を処理する。`source` はログ用 (`webhook` / `poll`)
    pub(crate) fn spawn(
        self: &Arc<Self>,
        client: HubSpotClient,
        deal_id: String,
        source: &'static str,
    ) {
        if !self
            .runs
            .lock()
            .map(|mut r| r.start(&deal_id))
            .unwrap_or(false)
        {
            return;
        }
        let runner = self.clone();
        tokio::spawn(async move {
            loop {
                let started = Instant::now();
                match sync_deal(&client, &deal_id).await {
                    Ok(s) => tracing::info!(
                        source,
                        deal_id = deal_id.as_str(),
                        listings_found = s.listings_found,
                        listings_written = s.listings_written,
                        listings_failed = s.listings_failed,
                        appointments_found = s.appointments_found,
                        appointments_written = s.appointments_written,
                        appointments_unchanged = s.appointments_unchanged,
                        appointments_ambiguous = s.appointments_ambiguous,
                        appointments_failed = s.appointments_failed,
                        appointments_skipped_no_name = s.appointments_skipped_no_name,
                        elapsed_ms = started.elapsed().as_millis() as u64,
                        "HubSpot 担当コンサル: 求人・アポへ写しました"
                    ),
                    Err(e) => tracing::warn!(
                        source,
                        deal_id = deal_id.as_str(),
                        error_kind = e.error_kind(),
                        status = upstream_status(&e),
                        "HubSpot 担当コンサル: 写せませんでした (夜間の突き合わせに任せます)"
                    ),
                }
                let again = runner
                    .runs
                    .lock()
                    .map(|mut r| r.finish(&deal_id))
                    .unwrap_or(false);
                if !again {
                    break;
                }
            }
        });
    }
}

pub struct WebhookContext {
    cfg: Option<WebhookConfig>,
    client: Option<Arc<HubSpotClient>>,
    seen: Mutex<SeenEvents>,
    runner: Arc<DealRunner>,
}

impl WebhookContext {
    pub fn new(cfg: Option<WebhookConfig>, client: Option<Arc<HubSpotClient>>) -> Self {
        Self {
            cfg,
            client,
            seen: Mutex::default(),
            runner: DealRunner::global(),
        }
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

async fn receive(
    Extension(ctx): Extension<Arc<WebhookContext>>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(cfg) = &ctx.cfg else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    if let Err(reason) = verify_v3(
        cfg,
        method.as_str(),
        uri.query(),
        &body,
        header("x-hubspot-signature-v3"),
        header("x-hubspot-request-timestamp"),
        now_ms(),
    ) {
        tracing::warn!(reason = ?reason, "HubSpot webhook: 署名を確かめられないため断りました");
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Some(events) = parse_events(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let deals = match ctx.seen.lock() {
        Ok(mut seen) => dedupe_deals(&events, &mut seen, Instant::now()),
        Err(_) => Vec::new(),
    };
    if deals.is_empty() {
        return StatusCode::OK.into_response();
    }
    let Some(client) = ctx.client.as_ref() else {
        tracing::warn!(
            deals = deals.len(),
            "HubSpot webhook: HUBSPOT_ACCESS_TOKEN が未設定のため処理しません"
        );
        return StatusCode::OK.into_response();
    };
    // 人が待っていない処理なので関所では画面の操作より後ろに並ぶ
    let client = client.background();
    for deal_id in deals {
        ctx.runner.spawn(client.clone(), deal_id, "webhook");
    }
    StatusCode::OK.into_response()
}

pub fn router<S: Clone + Send + Sync + 'static>(ctx: Arc<WebhookContext>) -> Router<S> {
    Router::new()
        .route(ROUTE_PATH, post(receive))
        .layer(Extension(ctx))
}

/// 環境変数と共通の HubSpot クライアントから受け口を作る
pub fn router_from_env<S: Clone + Send + Sync + 'static>(
    client: Option<Arc<HubSpotClient>>,
) -> Router<S> {
    let cfg = WebhookConfig::from_env();
    if cfg.is_some() {
        tracing::info!("HubSpot webhook (担当コンサルの写し): 有効");
    }
    router(Arc::new(WebhookContext::new(cfg, client)))
}

#[cfg(test)]
#[path = "consultant_webhook_tests.rs"]
mod tests;
