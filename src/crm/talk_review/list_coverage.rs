//! リストの架電状況 (`/api/crm/talk-review/list-coverage*`)。
//! 取引の項目で絞ったリスト (bpo_リクロジ / リクロジ受注管理_アポ前) のうち、直近 N 日に Zoom で発信した取引がどれだけあるか。
//! ステージ (未済かどうか) とは別の見方 (2026-12-15 ユーザー依頼)。
//!
//! - 発信: HubSpot に Zoom の純正連携で記録された発信の Call (`hs_call_source` = INTEGRATIONS_PLATFORM、OUTBOUND)。
//!   直近 90 日 (JST) を日ごとに Search で読み、Call → 取引と Call → コンタクト → 取引の関連で取引に結び付け、
//!   日ごとに (取引, その日の発信数) だけをプロセス内に持つ (約 50 万組・十数 MB の見込み)。保存はしない (ADR-006)。
//!   過去の日は日が締まってから (翌日 2 時以降に読んだら) 読み直さない。今日・締まっていない日は 30 分おき。
//! - リスト (母数): 項目の条件があれば、条件に合う取引の ID を Search で ID 順に全部読む (30 分覚える)。
//!   条件が無ければ母数は Search の件数、発信した取引のパイプラインは batch read で読む (6 時間覚える)。
//! - 読み込みは画面が開かれたときだけ始める (起動時には読まない)。終わるまでは進み具合を返す。
//! - HubSpot は読み取りだけ、すべて `Background` 優先度。最初の 90 日の読み込みは Search 約 2,000 回 + 関連の読み取り
//!   約 2,500 回 (見積もり。2026-12-15 の本番で約 40 分)。以後は今日の分だけ 30 分に 1 回 (Search 約 25 回 + 関連約 30 回)。
//! - **単一インスタンス前提** (他の worker と同じ)。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::{
    extract::{Extension, RawQuery, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use tower_sessions::Session;
use ts_rs::TS;

use super::routes::login_gate;
use crate::crm::caller_metrics::jst_day;
use crate::crm::routes::{error_json, hubspot_error_response, CrmCtx, CRM_REQUEST_DEADLINE};
use crate::hubspot::{HubSpotClient, HubSpotError};
use crate::AppState;

/// 対象のパイプライン (bpo_リクロジ / リクロジ受注管理_アポ前)
pub const PIPELINES: [&str; 2] = ["753186575", "default"];
/// さかのぼる日数
const DAYS: i64 = 90;
/// 締まっていない日を読み直す間隔
const OPEN_DAY_TTL: Duration = Duration::from_secs(30 * 60);
/// 条件に合う取引の ID を覚える時間・数
const IDS_TTL: Duration = Duration::from_secs(30 * 60);
const IDS_MAX: usize = 6;
/// 発信した取引のパイプラインを覚える時間
const PIPE_TTL: Duration = Duration::from_secs(6 * 60 * 60);
/// 失敗したあと読み直さない時間
const FAILED_WAIT: Duration = Duration::from_secs(60);
/// 一時的な失敗をやり直す回数
const RETRIES: u32 = 8;
const PAGE: u32 = 200;
const MAX_VALUES: usize = 50;
const MAX_VALUE_CHARS: usize = 200;

// ------------------------------------------------------------ 応答の型

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
pub struct ListCoveragePipeline {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
pub struct ListCoverageOption {
    pub value: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
pub struct ListCoverageProp {
    pub name: String,
    pub label: String,
    /// `string` / `enumeration` / `number` / `date` / `datetime` / `bool`
    pub property_type: String,
    pub options: Vec<ListCoverageOption>,
}

/// GET /api/crm/talk-review/list-coverage/props
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
pub struct ListCoverageDefs {
    pub props: Vec<ListCoverageProp>,
    pub pipelines: Vec<ListCoveragePipeline>,
}

/// GET /api/crm/talk-review/list-coverage/values?prop=&pipelines=
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
pub struct ListCoverageValues {
    /// [値, 件数] (最近更新された 1,000 件から多い順に 40 まで)
    pub values: Vec<(String, u32)>,
}

/// GET /api/crm/talk-review/list-coverage?pipelines=&prop=&op=&values=&lo=&hi=
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
pub struct ListCoverageResponse {
    /// "loading" (読み込み中。下の進み具合だけ) / "ready"
    pub status: String,
    /// 読み込み中の段階: "calls" (発信を日ごとに読んでいる) / "deals" (リストの取引を読んでいる)
    pub progress_step: String,
    pub progress_done: u32,
    pub progress_total: u32,
    /// 発信の期間 (JST)
    pub from: String,
    pub to: String,
    /// 今日の発信を最後に読んだ時刻 (RFC 3339)
    pub built_at: String,
    /// 期間に読んだ発信の本数
    pub calls_read: u32,
    /// リストの取引の件数
    pub total: u32,
    /// curve[i] = 直近 i+1 日に 1 回以上発信した取引の件数
    pub curve: Vec<u32>,
    /// 直近 7 / 30 / 90 日の発信の本数 (リストの取引に付いたもの)
    pub calls_7: u32,
    pub calls_30: u32,
    pub calls_90: u32,
    /// 直近 7 / 30 日に、1 回・2 回・3 回・4 回以上発信した取引の件数
    pub times_7: Vec<u32>,
    pub times_30: Vec<u32>,
}

// ------------------------------------------------------------ 持ち物

/// 1 日分の発信を取引に結び付けたもの
struct Day {
    read_at: DateTime<Utc>,
    /// (取引 ID, その日の発信数)
    deals: Vec<(u64, u16)>,
    calls: u32,
}

#[derive(Default)]
struct Index {
    days: BTreeMap<NaiveDate, Arc<Day>>,
    loading: bool,
    failed_at: Option<Instant>,
}

struct IdSlot {
    ids: Option<Arc<HashSet<u64>>>,
    at: Instant,
    loading: bool,
    failed: bool,
    done: Arc<AtomicU32>,
    total: Arc<AtomicU32>,
}

#[derive(Default)]
struct PipeMap {
    /// 取引 → パイプラインの番号 (PIPELINES の添字。ほか・消えた取引は 255)
    map: HashMap<u64, u8>,
    at: Option<Instant>,
    loading: bool,
    failed_at: Option<Instant>,
}

#[derive(Default)]
struct Store {
    index: Mutex<Index>,
    days_done: AtomicU32,
    days_total: AtomicU32,
    ids: Mutex<HashMap<String, IdSlot>>,
    pipes: Mutex<PipeMap>,
    pipes_done: AtomicU32,
    pipes_total: AtomicU32,
}

fn store() -> &'static Store {
    static S: OnceLock<Store> = OnceLock::new();
    S.get_or_init(Store::default)
}

// ------------------------------------------------------------ HubSpot の読み取り

async fn retry<T, F, Fut>(mut f: F) -> Result<T, HubSpotError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, HubSpotError>>,
{
    let mut attempt = 0u32;
    loop {
        match f().await {
            Ok(v) => return Ok(v),
            Err(e) if e.is_transient() && attempt < RETRIES => {
                attempt += 1;
                tokio::time::sleep(Duration::from_secs(u64::from(attempt.min(6)) * 10)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

fn f_op(prop: &str, op: &str, v: &str) -> Value {
    json!({ "propertyName": prop, "operator": op, "value": v })
}

/// JST の `day` の [開始, 終了) の UTC ms
fn day_ms(day: NaiveDate) -> (i64, i64) {
    let start = day
        .and_hms_opt(0, 0, 0)
        .expect("midnight")
        .and_utc()
        .timestamp_millis()
        - 9 * 3_600_000;
    (start, start + 86_400_000)
}

/// [a, b) ms の Zoom の発信の Call の ID。1 回の Search は 1 万件までなので、9,000 件を超える窓は半分に割る
async fn call_ids(client: &HubSpotClient, a: i64, b: i64) -> Result<Vec<String>, HubSpotError> {
    let mut out = Vec::new();
    let mut windows = vec![(a, b)];
    while let Some((a, b)) = windows.pop() {
        let mut after: Option<String> = None;
        let mut first = true;
        loop {
            let mut body = json!({
                "filterGroups": [{ "filters": [
                    f_op("hs_call_source", "EQ", "INTEGRATIONS_PLATFORM"),
                    f_op("hs_call_direction", "EQ", "OUTBOUND"),
                    f_op("hs_timestamp", "GTE", &a.to_string()),
                    f_op("hs_timestamp", "LT", &b.to_string()),
                ]}],
                "properties": ["hs_timestamp"],
                "sorts": [{ "propertyName": "hs_timestamp", "direction": "ASCENDING" }],
                "limit": PAGE,
            });
            if let Some(x) = &after {
                body["after"] = json!(x);
            }
            let v = retry(|| client.search("calls", body.clone())).await?;
            if first {
                first = false;
                let total = v.get("total").and_then(Value::as_u64).unwrap_or(0);
                if total > 9000 && b - a > 60_000 {
                    let m = a + (b - a) / 2;
                    windows.push((a, m));
                    windows.push((m, b));
                    break;
                }
            }
            for r in v
                .get("results")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(id) = r.get("id").and_then(Value::as_str) {
                    out.push(id.to_string());
                }
            }
            after = v.pointer("/paging/next/after").and_then(|x| {
                x.as_str()
                    .map(str::to_string)
                    .or_else(|| x.as_u64().map(|n| n.to_string()))
            });
            if after.is_none() {
                break;
            }
        }
    }
    Ok(out)
}

/// 1 日分の発信を読み、取引ごとの発信数にする
async fn read_day(client: &HubSpotClient, day: NaiveDate) -> Result<Day, HubSpotError> {
    let (a, b) = day_ms(day);
    let mut ids = call_ids(client, a, b).await?;
    ids.sort();
    ids.dedup();
    let c2d = retry(|| client.batch_association_ids("calls", "deals", &ids)).await?;
    let c2c = retry(|| client.batch_association_ids("calls", "contacts", &ids)).await?;
    let mut contacts: Vec<String> = c2c.values().flatten().cloned().collect();
    contacts.sort();
    contacts.dedup();
    let ct2d = retry(|| client.batch_association_ids("contacts", "deals", &contacts)).await?;
    let mut per: HashMap<u64, u16> = HashMap::new();
    for c in &ids {
        let mut ds: HashSet<&str> = HashSet::new();
        ds.extend(c2d.get(c).into_iter().flatten().map(String::as_str));
        for ct in c2c.get(c).into_iter().flatten() {
            ds.extend(ct2d.get(ct).into_iter().flatten().map(String::as_str));
        }
        for d in ds {
            if let Ok(n) = d.parse::<u64>() {
                let e = per.entry(n).or_insert(0);
                *e = e.saturating_add(1);
            }
        }
    }
    let mut deals: Vec<(u64, u16)> = per.into_iter().collect();
    deals.sort_unstable();
    Ok(Day {
        read_at: Utc::now(),
        deals,
        calls: u32::try_from(ids.len()).unwrap_or(u32::MAX),
    })
}

/// 読み直しの要る日: 無い日、または締まっていない (日の終わり + 2 時間より前に読んだ) で 30 分より古い日
fn needed_days(idx: &Index, today: NaiveDate, now: DateTime<Utc>) -> Vec<NaiveDate> {
    let first = today - ChronoDuration::days(DAYS - 1);
    let mut out = Vec::new();
    for d in first.iter_days().take_while(|d| *d <= today) {
        match idx.days.get(&d) {
            None => out.push(d),
            Some(day) => {
                let (_, end) = day_ms(d);
                let closed = day.read_at.timestamp_millis() >= end + 2 * 3_600_000;
                let age = (now - day.read_at).to_std().unwrap_or_default();
                if !closed && age >= OPEN_DAY_TTL {
                    out.push(d);
                }
            }
        }
    }
    // 新しい日から読む (今日の数字を先にそろえる)
    out.reverse();
    out
}

/// 足りない日があれば背景で読み始める (同時に 1 本)。90 日そろっていれば true
fn ensure_index(client: &HubSpotClient, today: NaiveDate) -> bool {
    let st = store();
    let now = Utc::now();
    let mut idx = st.index.lock().expect("list coverage index");
    let first = today - ChronoDuration::days(DAYS - 1);
    idx.days.retain(|d, _| *d >= first);
    let need = needed_days(&idx, today, now);
    let complete = (0..DAYS).all(|i| idx.days.contains_key(&(first + ChronoDuration::days(i))));
    let waiting = idx.failed_at.is_some_and(|t| t.elapsed() < FAILED_WAIT);
    if !need.is_empty() && !idx.loading && !waiting {
        idx.loading = true;
        st.days_done.store(0, Ordering::Relaxed);
        st.days_total
            .store(u32::try_from(need.len()).unwrap_or(0), Ordering::Relaxed);
        let bg = client.background();
        tokio::spawn(async move {
            let _task = crate::mem_watch::task("talk_review.list_coverage_calls");
            let st = store();
            for d in need {
                match read_day(&bg, d).await {
                    Ok(day) => {
                        st.index
                            .lock()
                            .expect("list coverage index")
                            .days
                            .insert(d, Arc::new(day));
                        st.days_done.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(e) => {
                        tracing::warn!(error_kind = e.error_kind(), %d, "list coverage: calls read failed");
                        let mut idx = st.index.lock().expect("list coverage index");
                        idx.loading = false;
                        idx.failed_at = Some(Instant::now());
                        return;
                    }
                }
            }
            let mut idx = st.index.lock().expect("list coverage index");
            idx.loading = false;
            idx.failed_at = None;
        });
    }
    complete
}

/// 条件に合う取引の ID を全部読む (ID の昇順で、前のページの最後より大きいものを読み続ける)
async fn load_ids(
    client: &HubSpotClient,
    filters: Vec<Value>,
    done: Arc<AtomicU32>,
    total: Arc<AtomicU32>,
) -> Result<HashSet<u64>, HubSpotError> {
    let mut out = HashSet::new();
    let mut last: Option<String> = None;
    loop {
        let mut fs = filters.clone();
        if let Some(l) = &last {
            fs.push(f_op("hs_object_id", "GT", l));
        }
        let body = json!({
            "filterGroups": [{ "filters": fs }],
            "sorts": [{ "propertyName": "hs_object_id", "direction": "ASCENDING" }],
            "properties": ["hs_object_id"],
            "limit": PAGE,
        });
        let v = retry(|| client.search("deals", body.clone())).await?;
        if last.is_none() {
            let t = v.get("total").and_then(Value::as_u64).unwrap_or(0);
            total.store(u32::try_from(t).unwrap_or(u32::MAX), Ordering::Relaxed);
        }
        let rs = v
            .get("results")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for r in &rs {
            if let Some(id) = r.get("id").and_then(Value::as_str) {
                last = Some(id.to_string());
                if let Ok(n) = id.parse::<u64>() {
                    out.insert(n);
                }
            }
        }
        done.store(
            u32::try_from(out.len()).unwrap_or(u32::MAX),
            Ordering::Relaxed,
        );
        if rs.len() < PAGE as usize {
            return Ok(out);
        }
    }
}

/// 条件の ID の一覧。そろっていれば Some、読み込み中は None (背景で読み始める)。失敗なら Err
fn ids_for(
    client: &HubSpotClient,
    filters: Vec<Value>,
) -> Result<Option<Arc<HashSet<u64>>>, (u32, u32)> {
    let key = serde_json::to_string(&filters).unwrap_or_default();
    let st = store();
    let mut map = st.ids.lock().expect("list coverage ids");
    if let Some(s) = map.get(&key) {
        if let Some(ids) = &s.ids {
            if s.at.elapsed() < IDS_TTL {
                return Ok(Some(ids.clone()));
            }
        }
        if s.loading {
            return Err((
                s.done.load(Ordering::Relaxed),
                s.total.load(Ordering::Relaxed),
            ));
        }
        if s.failed && s.at.elapsed() < FAILED_WAIT {
            return Err((u32::MAX, 0));
        }
    }
    // 古いものから捨てる
    while map.len() >= IDS_MAX {
        let oldest = map
            .iter()
            .filter(|(_, s)| !s.loading)
            .min_by_key(|(_, s)| s.at)
            .map(|(k, _)| k.clone());
        match oldest {
            Some(k) => {
                map.remove(&k);
            }
            None => break,
        }
    }
    let done = Arc::new(AtomicU32::new(0));
    let total = Arc::new(AtomicU32::new(0));
    map.insert(
        key.clone(),
        IdSlot {
            ids: None,
            at: Instant::now(),
            loading: true,
            failed: false,
            done: done.clone(),
            total: total.clone(),
        },
    );
    let bg = client.background();
    tokio::spawn(async move {
        let _task = crate::mem_watch::task("talk_review.list_coverage_ids");
        let r = load_ids(&bg, filters, done, total).await;
        let mut map = store().ids.lock().expect("list coverage ids");
        if let Some(s) = map.get_mut(&key) {
            s.loading = false;
            s.at = Instant::now();
            match r {
                Ok(ids) => s.ids = Some(Arc::new(ids)),
                Err(e) => {
                    tracing::warn!(
                        error_kind = e.error_kind(),
                        "list coverage: ids read failed"
                    );
                    s.failed = true;
                }
            }
        }
    });
    Err((0, 0))
}

/// 発信した取引のパイプライン。そろっていれば Some。足りなければ背景で読む
fn pipes_ready(client: &HubSpotClient, called: Vec<u64>) -> Option<HashMap<u64, u8>> {
    let st = store();
    let mut p = st.pipes.lock().expect("list coverage pipes");
    if p.at.is_some_and(|t| t.elapsed() >= PIPE_TTL) && !p.loading {
        p.map.clear();
        p.at = None;
    }
    let missing: Vec<u64> = called
        .into_iter()
        .filter(|d| !p.map.contains_key(d))
        .collect();
    if missing.is_empty() {
        return Some(p.map.clone());
    }
    let waiting = p.failed_at.is_some_and(|t| t.elapsed() < FAILED_WAIT);
    if !p.loading && !waiting {
        p.loading = true;
        st.pipes_done.store(0, Ordering::Relaxed);
        st.pipes_total.store(
            u32::try_from(missing.len()).unwrap_or(u32::MAX),
            Ordering::Relaxed,
        );
        let bg = client.background();
        tokio::spawn(async move {
            let _task = crate::mem_watch::task("talk_review.list_coverage_pipes");
            let st = store();
            for chunk in missing.chunks(1000) {
                let ids: Vec<String> = chunk.iter().map(u64::to_string).collect();
                let r = retry(|| bg.batch_read("deals", &ids, &["pipeline"])).await;
                let mut p = st.pipes.lock().expect("list coverage pipes");
                match r {
                    Ok(recs) => {
                        let got: HashMap<String, Option<String>> = recs
                            .into_iter()
                            .map(|r| (r.id, r.properties.get("pipeline").cloned().flatten()))
                            .collect();
                        for d in chunk {
                            let pl = got.get(&d.to_string()).cloned().flatten();
                            let i = pl
                                .and_then(|x| PIPELINES.iter().position(|p| *p == x))
                                .map_or(255, |i| i as u8);
                            p.map.insert(*d, i);
                        }
                        if p.at.is_none() {
                            p.at = Some(Instant::now());
                        }
                        st.pipes_done
                            .fetch_add(u32::try_from(chunk.len()).unwrap_or(0), Ordering::Relaxed);
                    }
                    Err(e) => {
                        tracing::warn!(
                            error_kind = e.error_kind(),
                            "list coverage: pipelines read failed"
                        );
                        p.loading = false;
                        p.failed_at = Some(Instant::now());
                        return;
                    }
                }
            }
            let mut p = st.pipes.lock().expect("list coverage pipes");
            p.loading = false;
            p.failed_at = None;
        });
    }
    None
}

// ------------------------------------------------------------ 条件

#[derive(Debug, Default, PartialEq)]
struct Query {
    pipelines: Vec<String>,
    prop: String,
    op: String,
    values: Vec<String>,
    lo: String,
    hi: String,
}

fn parse_query(raw: &str) -> Result<Query, &'static str> {
    let url = reqwest::Url::parse(&format!("http://x/?{raw}")).map_err(|_| "query")?;
    let mut q = Query::default();
    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "pipelines" => {
                q.pipelines = v
                    .split(',')
                    .filter(|x| PIPELINES.contains(x))
                    .map(str::to_string)
                    .collect();
            }
            "prop" => q.prop = v.to_string(),
            "op" => q.op = v.to_string(),
            "values" => {
                q.values = v
                    .split('\n')
                    .filter(|x| !x.is_empty())
                    .map(str::to_string)
                    .collect();
                if q.values.len() > MAX_VALUES
                    || q.values.iter().any(|x| x.chars().count() > MAX_VALUE_CHARS)
                {
                    return Err("values");
                }
            }
            "lo" => q.lo = v.to_string(),
            "hi" => q.hi = v.to_string(),
            _ => {}
        }
    }
    if q.pipelines.is_empty() {
        q.pipelines = PIPELINES.iter().map(|s| s.to_string()).collect();
    }
    q.pipelines.sort();
    q.pipelines.dedup();
    Ok(q)
}

/// JST の日付 (YYYY-MM-DD) の 0 時の UTC ms
fn jst_ms(s: &str) -> Option<i64> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .ok()
        .map(|d| day_ms(d).0)
}
/// UTC の 0 時の ms (日付型の項目)
fn utc_ms(s: &str) -> Option<i64> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok().map(|d| {
        d.and_hms_opt(0, 0, 0)
            .expect("midnight")
            .and_utc()
            .timestamp_millis()
    })
}

/// 項目の条件 → HubSpot の Search の filter
fn build_filters(q: &Query, kind: &str) -> Result<Vec<Value>, &'static str> {
    let name = q.prop.as_str();
    match q.op.as_str() {
        "has" => Ok(vec![
            json!({ "propertyName": name, "operator": "HAS_PROPERTY" }),
        ]),
        "not_has" => Ok(vec![
            json!({ "propertyName": name, "operator": "NOT_HAS_PROPERTY" }),
        ]),
        "in" | "eq" => {
            if q.values.is_empty() {
                return Err("values");
            }
            if q.values.len() == 1 {
                Ok(vec![f_op(name, "EQ", &q.values[0])])
            } else {
                Ok(vec![
                    json!({ "propertyName": name, "operator": "IN", "values": q.values }),
                ])
            }
        }
        "between" => {
            let (lo, hi) = match kind {
                "number" => {
                    let ok = |s: &str| s.is_empty() || s.parse::<f64>().is_ok_and(f64::is_finite);
                    if !ok(&q.lo) || !ok(&q.hi) {
                        return Err("range");
                    }
                    (q.lo.clone(), q.hi.clone())
                }
                "date" => (
                    if q.lo.is_empty() {
                        String::new()
                    } else {
                        utc_ms(&q.lo).ok_or("range")?.to_string()
                    },
                    if q.hi.is_empty() {
                        String::new()
                    } else {
                        utc_ms(&q.hi).ok_or("range")?.to_string()
                    },
                ),
                "datetime" => (
                    if q.lo.is_empty() {
                        String::new()
                    } else {
                        jst_ms(&q.lo).ok_or("range")?.to_string()
                    },
                    if q.hi.is_empty() {
                        String::new()
                    } else {
                        (jst_ms(&q.hi).ok_or("range")? + 86_399_999).to_string()
                    },
                ),
                _ => return Err("op"),
            };
            if lo.is_empty() && hi.is_empty() {
                return Err("range");
            }
            let mut fs = Vec::new();
            if !lo.is_empty() {
                fs.push(f_op(name, "GTE", &lo));
            }
            if !hi.is_empty() {
                fs.push(f_op(name, "LTE", &hi));
            }
            Ok(fs)
        }
        _ => Err("op"),
    }
}

// ------------------------------------------------------------ 数える

/// 発信のキャッシュとリストの判定から、曲線・本数・回数を数える (純粋な計算)
fn tally(
    days: &BTreeMap<NaiveDate, Arc<Day>>,
    today: NaiveDate,
    ok: impl Fn(u64) -> bool,
) -> (Vec<u32>, [u32; 3], [Vec<u32>; 2]) {
    let mut last = vec![0u32; DAYS as usize];
    let mut calls = [0u32; 3];
    // 取引ごとの (直近 7 日の本数, 直近 30 日の本数)
    let mut per: HashMap<u64, (u32, u32)> = HashMap::new();
    for (d, day) in days.iter().rev() {
        let ago = (today - *d).num_days();
        if !(0..DAYS).contains(&ago) {
            continue;
        }
        for &(deal, n) in &day.deals {
            if !ok(deal) {
                continue;
            }
            let n = u32::from(n);
            let e = per.entry(deal).or_insert_with(|| {
                last[ago as usize] += 1;
                (0, 0)
            });
            if ago < 7 {
                e.0 += n;
                calls[0] += n;
            }
            if ago < 30 {
                e.1 += n;
                calls[1] += n;
            }
            calls[2] += n;
        }
    }
    let mut curve = Vec::with_capacity(last.len());
    let mut acc = 0u32;
    for v in last {
        acc += v;
        curve.push(acc);
    }
    let mut t7 = vec![0u32; 4];
    let mut t30 = vec![0u32; 4];
    for (c7, c30) in per.values() {
        if *c7 > 0 {
            t7[(*c7).min(4) as usize - 1] += 1;
        }
        if *c30 > 0 {
            t30[(*c30).min(4) as usize - 1] += 1;
        }
    }
    (curve, calls, [t7, t30])
}

// ------------------------------------------------------------ API

fn bad(name: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": "invalid_param", "param": name })),
    )
        .into_response()
}

#[allow(clippy::result_large_err)]
async fn pipelines_of(
    ctx: &CrmCtx,
    client: &HubSpotClient,
) -> Result<Vec<ListCoveragePipeline>, Response> {
    let defs =
        match tokio::time::timeout(CRM_REQUEST_DEADLINE, ctx.queue.pipeline_defs(client)).await {
            Ok(Ok(d)) => d,
            Ok(Err(e)) => return Err(hubspot_error_response(&e)),
            Err(_) => return Err(crate::crm::routes::timeout_response()),
        };
    Ok(PIPELINES
        .iter()
        .map(|id| ListCoveragePipeline {
            id: (*id).to_string(),
            label: defs
                .iter()
                .find(|p| p.id == *id)
                .map_or_else(|| (*id).to_string(), |p| p.label.clone()),
        })
        .collect())
}

const KINDS: [&str; 6] = [
    "string",
    "enumeration",
    "number",
    "date",
    "datetime",
    "bool",
];

pub(in crate::crm) async fn get_defs(
    session: Session,
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<CrmCtx>>,
) -> Response {
    if let Err(r) = login_gate(&session, &state, &ctx).await {
        return r;
    }
    let Some(client) = state.crm_hubspot() else {
        return error_json(StatusCode::SERVICE_UNAVAILABLE, "not_configured");
    };
    let pipelines = match pipelines_of(&ctx, &client).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    let cat = match tokio::time::timeout(CRM_REQUEST_DEADLINE, ctx.catalog.get(&client)).await {
        Ok(Ok((c, _))) => c,
        Ok(Err(e)) => return hubspot_error_response(&e),
        Err(_) => return crate::crm::routes::timeout_response(),
    };
    let mut props: Vec<ListCoverageProp> = cat
        .response
        .objects
        .iter()
        .filter(|o| o.object_type == "deals")
        .flat_map(|o| o.groups.iter().flat_map(|g| g.properties.iter()))
        .filter(|p| KINDS.contains(&p.property_type.as_str()) && !p.owner_ref)
        .map(|p| ListCoverageProp {
            name: p.name.clone(),
            label: p.label.clone(),
            property_type: p.property_type.clone(),
            options: p
                .options
                .iter()
                .map(|o| ListCoverageOption {
                    value: o.value.clone(),
                    label: o.label.clone(),
                })
                .collect(),
        })
        .collect();
    props.sort_by(|a, b| a.label.cmp(&b.label));
    props.dedup_by(|a, b| a.name == b.name);
    Json(ListCoverageDefs { props, pipelines }).into_response()
}

pub(in crate::crm) async fn get_values(
    session: Session,
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<CrmCtx>>,
    RawQuery(raw): RawQuery,
) -> Response {
    if let Err(r) = login_gate(&session, &state, &ctx).await {
        return r;
    }
    let q = match parse_query(raw.as_deref().unwrap_or("")) {
        Ok(q) => q,
        Err(n) => return bad(n),
    };
    if !crate::crm::property_catalog::valid_property_name(&q.prop) {
        return bad("prop");
    }
    let Some(client) = state.crm_hubspot() else {
        return error_json(StatusCode::SERVICE_UNAVAILABLE, "not_configured");
    };
    let mut cnt: HashMap<String, u32> = HashMap::new();
    let mut after: Option<String> = None;
    for _ in 0..5 {
        let mut body = json!({
            "filterGroups": [{ "filters": [
                { "propertyName": "pipeline", "operator": "IN", "values": q.pipelines },
                { "propertyName": q.prop, "operator": "HAS_PROPERTY" },
            ]}],
            "properties": [q.prop],
            "sorts": [{ "propertyName": "hs_lastmodifieddate", "direction": "DESCENDING" }],
            "limit": PAGE,
        });
        if let Some(a) = &after {
            body["after"] = json!(a);
        }
        let v = match tokio::time::timeout(CRM_REQUEST_DEADLINE, client.search("deals", body)).await
        {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => return hubspot_error_response(&e),
            Err(_) => return crate::crm::routes::timeout_response(),
        };
        for r in v
            .get("results")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let s = r
                .pointer(&format!("/properties/{}", q.prop))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if !s.is_empty() {
                *cnt.entry(s.to_string()).or_insert(0) += 1;
            }
        }
        after = v.pointer("/paging/next/after").and_then(|x| {
            x.as_str()
                .map(str::to_string)
                .or_else(|| x.as_u64().map(|n| n.to_string()))
        });
        if after.is_none() {
            break;
        }
    }
    let mut values: Vec<(String, u32)> = cnt.into_iter().collect();
    values.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    values.truncate(40);
    Json(ListCoverageValues { values }).into_response()
}

fn loading(step: &str, done: u32, total: u32) -> Response {
    Json(ListCoverageResponse {
        status: "loading".to_string(),
        progress_step: step.to_string(),
        progress_done: done,
        progress_total: total,
        from: String::new(),
        to: String::new(),
        built_at: String::new(),
        calls_read: 0,
        total: 0,
        curve: Vec::new(),
        calls_7: 0,
        calls_30: 0,
        calls_90: 0,
        times_7: Vec::new(),
        times_30: Vec::new(),
    })
    .into_response()
}

pub(in crate::crm) async fn get_coverage(
    session: Session,
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<CrmCtx>>,
    RawQuery(raw): RawQuery,
) -> Response {
    if let Err(r) = login_gate(&session, &state, &ctx).await {
        return r;
    }
    let q = match parse_query(raw.as_deref().unwrap_or("")) {
        Ok(q) => q,
        Err(n) => return bad(n),
    };
    let Some(client) = state.crm_hubspot() else {
        return error_json(StatusCode::SERVICE_UNAVAILABLE, "not_configured");
    };
    let (today, _, _) = jst_day(ctx.queue.now());
    let mut base =
        vec![json!({ "propertyName": "pipeline", "operator": "IN", "values": q.pipelines })];
    if !q.prop.is_empty() {
        let cat = match tokio::time::timeout(CRM_REQUEST_DEADLINE, ctx.catalog.get(&client)).await {
            Ok(Ok((c, _))) => c,
            Ok(Err(e)) => return hubspot_error_response(&e),
            Err(_) => return crate::crm::routes::timeout_response(),
        };
        let Some(p) = cat.property("deals", &q.prop) else {
            return bad("prop");
        };
        if !KINDS.contains(&p.property_type.as_str()) {
            return bad("prop");
        }
        match build_filters(&q, &p.property_type) {
            Ok(fs) => base.extend(fs),
            Err(n) => return bad(n),
        }
    }
    let st = store();
    // 発信 (90 日) がそろうまでは進み具合
    if !ensure_index(&client, today) {
        let failed = {
            let idx = st.index.lock().expect("list coverage index");
            !idx.loading && idx.failed_at.is_some()
        };
        if failed {
            return error_json(StatusCode::SERVICE_UNAVAILABLE, "calls_unavailable");
        }
        return loading(
            "calls",
            st.days_done.load(Ordering::Relaxed),
            st.days_total.load(Ordering::Relaxed),
        );
    }
    let days: BTreeMap<NaiveDate, Arc<Day>> =
        st.index.lock().expect("list coverage index").days.clone();
    let (total, keep): (u32, Box<dyn Fn(u64) -> bool + Send>) = if q.prop.is_empty() {
        let called: Vec<u64> = {
            let mut s: HashSet<u64> = HashSet::new();
            for d in days.values() {
                s.extend(d.deals.iter().map(|x| x.0));
            }
            s.into_iter().collect()
        };
        let Some(pipes) = pipes_ready(&client, called) else {
            let failed = {
                let p = st.pipes.lock().expect("list coverage pipes");
                !p.loading && p.failed_at.is_some()
            };
            if failed {
                return error_json(StatusCode::SERVICE_UNAVAILABLE, "deals_unavailable");
            }
            return loading(
                "deals",
                st.pipes_done.load(Ordering::Relaxed),
                st.pipes_total.load(Ordering::Relaxed),
            );
        };
        let body = json!({ "filterGroups": [{ "filters": base }], "limit": 1 });
        let v = match tokio::time::timeout(CRM_REQUEST_DEADLINE, client.search("deals", body)).await
        {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => return hubspot_error_response(&e),
            Err(_) => return crate::crm::routes::timeout_response(),
        };
        let total =
            u32::try_from(v.get("total").and_then(Value::as_u64).unwrap_or(0)).unwrap_or(u32::MAX);
        let want: Vec<u8> = q
            .pipelines
            .iter()
            .filter_map(|p| PIPELINES.iter().position(|x| x == p).map(|i| i as u8))
            .collect();
        (
            total,
            Box::new(move |d| pipes.get(&d).is_some_and(|i| want.contains(i))),
        )
    } else {
        match ids_for(&client, base) {
            Ok(Some(ids)) => (
                u32::try_from(ids.len()).unwrap_or(u32::MAX),
                Box::new(move |d| ids.contains(&d)),
            ),
            Ok(None) => return loading("deals", 0, 0),
            Err((u32::MAX, _)) => {
                return error_json(StatusCode::SERVICE_UNAVAILABLE, "deals_unavailable")
            }
            Err((done, total)) => return loading("deals", done, total),
        }
    };
    let (curve, calls, [t7, t30]) = tally(&days, today, keep);
    let from = today - ChronoDuration::days(DAYS - 1);
    let built_at = days
        .get(&today)
        .map(|d| d.read_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .unwrap_or_default();
    Json(ListCoverageResponse {
        status: "ready".to_string(),
        progress_step: String::new(),
        progress_done: 0,
        progress_total: 0,
        from: from.to_string(),
        to: today.to_string(),
        built_at,
        calls_read: days.values().map(|d| d.calls).sum(),
        total,
        curve,
        calls_7: calls[0],
        calls_30: calls[1],
        calls_90: calls[2],
        times_7: t7,
        times_30: t30,
    })
    .into_response()
}
