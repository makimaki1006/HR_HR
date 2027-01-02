//! 受け取ったリストを、HubSpot の会社・取引と照らす (点検の抜け 9、D60)。**読むだけ**。
//!
//! HubSpot の検索は日本語の社名の部分一致に使えないので、会社と取引を全部読み、社名と電話番号の比べ方は
//! [`super::classify`] に任せる。
//!
//! - 始まり: 管理者が画面の「HubSpot と照らす」を押したときだけ。起動時・定期には読まない
//! - 読み方: 会社と取引を 2 本並べて、ID 順に 200 件ずつ (`hs_object_id > 前のページの最後`)。背景の優先度なので、
//!   画面の操作の検索が先に通る。合わせて数十万件あるので 20〜40 分ほどかかる見込み
//! - 持つもの: 受け取ったリストのどれかの行に当たりうる記録の、ID・社名・電話番号・法人番号だけ ([`Wanted`])。
//!   応答はページごとに捨てる。数にも上限を置く ([`MAX_KEPT`])
//! - 読み切れなかった (失敗・時間切れ・件数が足りない) ときは、結果を出さない。途中までの記録で照らすと、
//!   重なっている会社を「新しい」と出してしまうため
//! - 結果はプロセス内に 2 時間だけ持つ (保存しない)。同時に照らすのは 1 本。単一インスタンス前提

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;
use serde_json::{json, Value};
use ts_rs::TS;

use super::{
    error_response, intake_error_response, name_key, parse_received, phone_tail9, respond,
    shorter_prefixes, AssignConfig, ExistingEntry, ExistingKind, HubspotSource, IntakeLimits,
    ListIntakeResponse, ParsedList, ReceivedRow,
};
use crate::consulting_sync::deals::norm_houjin;
use crate::hubspot::{HubSpotClient, HubSpotError};
use crate::AppState;

const PAGE: usize = 200;
/// 1 ページの一時的な失敗 (混雑・429・5xx) をやり直す回数
const PAGE_RETRIES: u32 = 8;
/// 持つ記録の数の上限。1 件 約 300 バイトなので約 60 MB (照らすときの索引を入れて 2〜3 倍)
const MAX_KEPT: usize = 200_000;
/// 1 回の読み込みの上限 (関所の待ちを含む)
const DEADLINE: Duration = Duration::from_secs(60 * 60);
/// 結果を持つ時間
const KEEP: Duration = Duration::from_secs(2 * 60 * 60);

const COMPANY_PROPS: &[&str] = &["name", "phone", "houjinnbanngou"];
/// 取引の電話番号は「電話」(リストの取り込みで入る番号) と「担当者接続電話番号」の 2 つ
const DEAL_PROPS: &[&str] = &["dealname", "company_name", "dennwa", "bpo_29", "houjin"];

// ---------------------------------------------------------------------------
// 当たりうる記録だけを残す
// ---------------------------------------------------------------------------

/// 受け取ったリストのどれかの行に当たりうる記録かを見る索引。
///
/// ここで落とした記録は [`super::classify`] の結果を変えない (試験で、全件を渡したときと同じになることを確かめる)。
pub(super) struct Wanted {
    names: HashSet<String>,
    /// 受け取った社名の先頭 (HubSpot の側が短い社名のとき)
    prefixes: HashSet<String>,
    branches: HashSet<String>,
    phones: HashSet<String>,
    houjin: HashSet<String>,
}

impl Wanted {
    pub(super) fn of(rows: &[ReceivedRow]) -> Self {
        let mut w = Self {
            names: HashSet::new(),
            prefixes: HashSet::new(),
            branches: HashSet::new(),
            phones: HashSet::new(),
            houjin: HashSet::new(),
        };
        for row in rows {
            let key = name_key(&row.company_name);
            w.prefixes
                .extend(shorter_prefixes(&key).map(str::to_string));
            w.branches.extend(key.branch_keys());
            if !key.name.is_empty() {
                w.names.insert(key.name);
            }
            w.phones.extend(phone_tail9(&row.phone));
            w.houjin.extend(norm_houjin(&row.houjin));
        }
        w
    }

    pub(super) fn hits(&self, entry: &ExistingEntry) -> bool {
        if norm_houjin(&entry.houjin).is_some_and(|h| self.houjin.contains(&h))
            || phone_tail9(&entry.phone).is_some_and(|t| self.phones.contains(&t))
        {
            return true;
        }
        let key = name_key(&entry.name);
        !key.name.is_empty()
            && (self.names.contains(&key.name)
                || self.prefixes.contains(&key.name)
                || shorter_prefixes(&key).any(|p| self.names.contains(p))
                || key.branch_keys().iter().any(|k| self.branches.contains(k)))
    }
}

// ---------------------------------------------------------------------------
// HubSpot を読む
// ---------------------------------------------------------------------------

/// 照らせなかった理由
#[derive(Debug)]
enum ReadError {
    HubSpot(HubSpotError),
    /// HubSpot にある件数より、読めた件数が少ない
    Short,
    /// 当たりうる記録が多すぎて、持ちきれない
    TooMany,
}

impl From<HubSpotError> for ReadError {
    fn from(e: HubSpotError) -> Self {
        Self::HubSpot(e)
    }
}

impl ReadError {
    fn kind(&self) -> &'static str {
        match self {
            Self::HubSpot(e) => e.error_kind(),
            Self::Short => "short",
            Self::TooMany => "too_many",
        }
    }
}

/// 1 件の記録を、比べる形にする。取引は、取引名と「会社名」の項目、2 つの電話番号が違えば、その組だけ作る
fn entries_of(kind: ExistingKind, record: &Value) -> Vec<ExistingEntry> {
    let prop = |k: &str| {
        record
            .pointer(&format!("/properties/{k}"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
    };
    let Some(id) = record.get("id").and_then(Value::as_str) else {
        return Vec::new();
    };
    let (names, phones, houjin) = match kind {
        ExistingKind::Company => (
            vec![prop("name")],
            vec![prop("phone")],
            prop("houjinnbanngou"),
        ),
        ExistingKind::Deal => (
            vec![prop("dealname"), prop("company_name")],
            vec![prop("dennwa"), prop("bpo_29")],
            prop("houjin"),
        ),
    };
    // 名前・番号が空でも、もう片方だけで比べられるように 1 つは残す
    let distinct = |all: Vec<&str>| -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for x in all {
            if !x.is_empty() && !out.iter().any(|o| o == x) {
                out.push(x.to_string());
            }
        }
        if out.is_empty() {
            out.push(String::new());
        }
        out
    };
    let phones = distinct(phones);
    let mut out: Vec<ExistingEntry> = Vec::new();
    for name in distinct(names) {
        for phone in &phones {
            out.push(ExistingEntry {
                kind,
                id: id.to_string(),
                name: name.clone(),
                phone: phone.clone(),
                houjin: houjin.to_string(),
            });
        }
    }
    out
}

/// 1 種類の記録を ID 順に、0 件のページが返るまで読み、当たりうるものだけを返す。戻り値の数は読んだ件数
async fn read_all(
    client: &HubSpotClient,
    kind: ExistingKind,
    wanted: &Wanted,
    retry_wait: Duration,
    progress: &(dyn Fn(u64, u64) + Sync),
) -> Result<(Vec<ExistingEntry>, u64), ReadError> {
    let (object, props) = match kind {
        ExistingKind::Company => ("companies", COMPANY_PROPS),
        ExistingKind::Deal => ("deals", DEAL_PROPS),
    };
    let mut kept = Vec::new();
    let mut last = "0".to_string();
    let mut read = 0u64;
    let mut expected = 0u64;
    let page_after = |last: String| async move {
        let body = json!({
            "filterGroups": [{ "filters": [
                { "propertyName": "hs_object_id", "operator": "GT", "value": last }
            ]}],
            "sorts": [{ "propertyName": "hs_object_id", "direction": "ASCENDING" }],
            "properties": props,
            "limit": PAGE,
        });
        let mut attempt = 0u32;
        loop {
            match client.search(object, body.clone()).await {
                Ok(v) => {
                    // 件数が読めなければ、読み切れたかを確かめられない
                    return match v.get("total").and_then(Value::as_u64) {
                        Some(total) => Ok((v, total)),
                        None => Err(HubSpotError::Decode("search without total".into())),
                    };
                }
                Err(e) if e.is_transient() && attempt < PAGE_RETRIES => {
                    attempt += 1;
                    tokio::time::sleep(retry_wait * attempt.min(6)).await;
                }
                Err(e) => return Err(e),
            }
        }
    };
    loop {
        let (page, total) = page_after(last.clone()).await?;
        let results = page
            .get("results")
            .and_then(Value::as_array)
            .ok_or_else(|| HubSpotError::Decode("search without results".into()))?;
        let first = read == 0;
        if first {
            expected = total;
        }
        let n = results.len() as u64;
        read += n;
        progress(n, if first { total } else { 0 });
        for record in results {
            kept.extend(
                entries_of(kind, record)
                    .into_iter()
                    .filter(|e| wanted.hits(e)),
            );
        }
        let next = results
            .last()
            .and_then(|r| r.get("id"))
            .and_then(Value::as_str);
        if kept.len() > MAX_KEPT {
            return Err(ReadError::TooMany);
        }
        match next {
            Some(id) if id != last => last = id.to_string(),
            // ID が進まないか読めない。まだ残りがあれば、読み切れていない
            _ if total > 0 => return Err(ReadError::Short),
            _ => break,
        }
    }
    // 読んでいる間に消えた・増えた分は、今の件数を聞き直して見分ける
    if read < expected {
        let (_, now) = page_after("0".to_string()).await?;
        if read < now {
            return Err(ReadError::Short);
        }
    }
    Ok((kept, read))
}

/// 会社と取引を全部読む (2 本並べる)
async fn read_hubspot(
    client: &HubSpotClient,
    wanted: &Wanted,
    retry_wait: Duration,
    progress: &(dyn Fn(u64, u64) + Sync),
) -> Result<(Vec<ExistingEntry>, u64), ReadError> {
    let ((mut kept, a), (deals, b)) = tokio::try_join!(
        read_all(client, ExistingKind::Company, wanted, retry_wait, progress),
        read_all(client, ExistingKind::Deal, wanted, retry_wait, progress),
    )?;
    kept.extend(deals);
    Ok((kept, a + b))
}

// ---------------------------------------------------------------------------
// 1 本ずつの仕事と口
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ListIntakeCheckStatus {
    /// 照らしたことが無い (か、2 時間を過ぎて捨てた)
    None,
    /// HubSpot を読んでいる
    Reading,
    Ready,
    Failed,
}

/// `GET /api/admin/flow/list-intake` と、照らし始めたときの応答。
#[derive(Debug, Clone, Serialize, TS)]
pub struct ListIntakeCheckResponse {
    pub status: ListIntakeCheckStatus,
    /// 照らし始めた時刻 (JST)
    pub started_at: Option<String>,
    /// 照らし終わった時刻 (JST)
    pub finished_at: Option<String>,
    /// 読んだ件数 / 見込みの件数
    pub read: u32,
    pub expected: u32,
    /// 照らせなかったときの文
    pub message: Option<String>,
    pub result: Option<ListIntakeResponse>,
}

impl ListIntakeCheckResponse {
    const fn empty() -> Self {
        Self {
            status: ListIntakeCheckStatus::None,
            started_at: None,
            finished_at: None,
            read: 0,
            expected: 0,
            message: None,
            result: None,
        }
    }
}

struct Slot {
    view: ListIntakeCheckResponse,
    done: Option<Instant>,
}

static SLOT: Mutex<Slot> = Mutex::new(Slot {
    view: ListIntakeCheckResponse::empty(),
    done: None,
});

fn with_slot<T>(f: impl FnOnce(&mut Slot) -> T) -> T {
    let mut slot = SLOT.lock().unwrap_or_else(|e| e.into_inner());
    if slot.done.is_some_and(|t| t.elapsed() > KEEP) {
        *slot = Slot {
            view: ListIntakeCheckResponse::empty(),
            done: None,
        };
    }
    f(&mut slot)
}

fn now_text() -> String {
    chrono::Utc::now()
        .with_timezone(&crate::flow::detect::jst())
        .format("%Y/%m/%d %H:%M")
        .to_string()
}

fn no_store<T: Serialize>(status: StatusCode, body: T) -> Response {
    (
        status,
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(body),
    )
        .into_response()
}

/// `GET /api/admin/flow/list-intake` (管理者だけ): 照らしている仕事の今の様子と結果。
pub async fn api_admin_list_intake_check() -> Response {
    no_store(StatusCode::OK, with_slot(|s| s.view.clone()))
}

/// 照らし始める。ファイルが読めないときは、HubSpot を呼ばずにその場で断る。
pub(super) async fn start(
    state: &AppState,
    bytes: Vec<u8>,
    assign: AssignConfig,
    limits: IntakeLimits,
) -> Response {
    let Some(client) = state.crm_hubspot() else {
        return error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "not_configured",
            "HubSpot につながる設定がありません。",
        );
    };
    let parsed = match tokio::task::spawn_blocking(move || parse_received(&bytes, &limits)).await {
        Ok(Ok(p)) => p,
        Ok(Err(e)) => return intake_error_response(&e),
        Err(_) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed",
                "計算の途中で失敗しました。もう一度やり直してください。",
            )
        }
    };
    let started = with_slot(|s| {
        if s.view.status == ListIntakeCheckStatus::Reading {
            return None;
        }
        *s = Slot {
            view: ListIntakeCheckResponse {
                status: ListIntakeCheckStatus::Reading,
                started_at: Some(now_text()),
                ..ListIntakeCheckResponse::empty()
            },
            done: None,
        };
        Some(s.view.clone())
    });
    let Some(view) = started else {
        return error_response(
            StatusCode::CONFLICT,
            "busy",
            "ほかのリストを HubSpot と照らしている途中です。終わってからやり直してください。",
        );
    };
    let client = client.background();
    tokio::spawn(async move {
        // 途中で落ちても「照らしている途中」のまま残さない
        let done = tokio::spawn(run(client, parsed, assign, limits)).await;
        let result = done.unwrap_or_else(|_| {
            tracing::error!("list intake: hubspot check panicked");
            Err("照らす途中で失敗しました。もう一度やり直してください。".to_string())
        });
        with_slot(|s| {
            s.view.finished_at = Some(now_text());
            s.done = Some(Instant::now());
            match result {
                Ok(r) => {
                    s.view.status = ListIntakeCheckStatus::Ready;
                    s.view.result = Some(r);
                }
                Err(message) => {
                    s.view.status = ListIntakeCheckStatus::Failed;
                    s.view.message = Some(message);
                }
            }
        });
    });
    no_store(StatusCode::ACCEPTED, view)
}

async fn run(
    client: HubSpotClient,
    parsed: ParsedList,
    assign: AssignConfig,
    limits: IntakeLimits,
) -> Result<ListIntakeResponse, String> {
    let wanted = Wanted::of(&parsed.rows);
    let progress = |read: u64, expected: u64| {
        with_slot(|s| {
            let add = |v: u32, n: u64| v.saturating_add(u32::try_from(n).unwrap_or(u32::MAX));
            s.view.read = add(s.view.read, read);
            s.view.expected = add(s.view.expected, expected);
        });
    };
    let retry_wait = Duration::from_secs(10);
    let read = tokio::time::timeout(
        DEADLINE,
        read_hubspot(&client, &wanted, retry_wait, &progress),
    )
    .await;
    let (kept, total) = match read {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            tracing::warn!(error_kind = e.kind(), "list intake: hubspot read failed");
            return Err(match e {
                ReadError::TooMany => {
                    "似た社名の会社・取引が多すぎるので止めました。照らし終わっていません。ファイルを分けてやり直してください。"
                }
                _ => {
                    "HubSpot の会社・取引を読み切れませんでした。照らし終わっていません。時間をおいてやり直してください。"
                }
            }
            .to_string());
        }
        Err(_) => {
            tracing::warn!("list intake: hubspot read timed out");
            return Err(
                "HubSpot を読むのに 60 分で終わらなかったので止めました。照らし終わっていません。時間をおいてやり直してください。"
                    .to_string(),
            );
        }
    };
    let portal_id = crate::hubspot::deep_link::hubspot_portal_id();
    let candidates = kept.len();
    let response = tokio::task::spawn_blocking(move || {
        respond(
            &parsed,
            Some(&kept),
            HubspotSource::Hubspot,
            u32::try_from(total).unwrap_or(u32::MAX),
            &assign,
            &limits,
            &portal_id,
        )
    })
    .await
    .map_err(|_| "計算の途中で失敗しました。もう一度やり直してください。".to_string())?;
    tracing::info!(
        rows = response.counts.total,
        new = response.counts.new,
        existing = response.counts.existing,
        needs_review = response.counts.needs_review,
        hubspot_read = total,
        candidates,
        "list intake: checked against hubspot"
    );
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::super::{classify, OverlapBucket};
    use super::*;
    use axum::extract::{Path, State};
    use axum::routing::post;
    use axum::Router;

    fn received(rows: &[(&str, &str)]) -> Vec<ReceivedRow> {
        rows.iter()
            .enumerate()
            .map(|(i, (name, phone))| ReceivedRow {
                row_no: i as u32 + 1,
                company_name: (*name).to_string(),
                address: String::new(),
                phone: (*phone).to_string(),
                houjin: String::new(),
                has_job: None,
                industry: String::new(),
                employees: None,
                decided_new: false,
            })
            .collect()
    }

    fn entry(id: &str, name: &str, phone: &str) -> ExistingEntry {
        ExistingEntry {
            kind: ExistingKind::Company,
            id: id.into(),
            name: name.into(),
            phone: phone.into(),
            houjin: String::new(),
        }
    }

    /// 当たりうる記録だけで照らしても、全件で照らしたときと同じ結果になる
    #[test]
    fn 絞った記録で照らしても全件と同じ結果になる() {
        let names = [
            "株式会社サンプル測量",
            "サンプル測量 東京支店",
            "サンプル測量横浜営業所",
            "サンプル",
            "大和",
            "大和横浜支店",
            "大和物流サービス",
            "テスト商事",
            "テスト商事ホールディングス",
            "テスト食堂 駅前店",
            "テスト食堂 南口店",
            "まったく別の工業",
            "株式会社",
        ];
        let phones = ["03-0000-0001", "", "06-0000-0002", "0900000"];
        let mut all = Vec::new();
        for (i, n) in names.iter().enumerate() {
            for (j, p) in phones.iter().enumerate() {
                all.push(entry(&format!("{}", 100 + i * 10 + j), n, p));
            }
        }
        for name in names {
            for phone in phones {
                let rows = received(&[(name, phone)]);
                let wanted = Wanted::of(&rows);
                let some: Vec<_> = all.iter().filter(|e| wanted.hits(e)).cloned().collect();
                assert_eq!(
                    classify(&rows, Some(&some), "1"),
                    classify(&rows, Some(&all), "1"),
                    "{name} {phone}"
                );
            }
        }
        let rows = received(&[("まったく別の工業", "03-0000-0009")]);
        let kept = all.iter().filter(|e| Wanted::of(&rows).hits(e)).count();
        assert_eq!(kept, phones.len(), "同じ社名の記録だけが残る");
    }

    #[derive(Default)]
    struct Fake {
        companies: Vec<Value>,
        deals: Vec<Value>,
        /// この ID の会社は、件数には入るが結果に出ない
        hidden: Option<u64>,
        /// 1 ページに返す数 (0 なら頼まれた数)
        page: usize,
        /// この回数だけ 503 を返す
        fail: usize,
        bodies: Vec<Value>,
    }

    async fn search(
        State(st): State<Arc<Mutex<Fake>>>,
        Path(object): Path<String>,
        Json(body): Json<Value>,
    ) -> Response {
        let mut s = st.lock().unwrap();
        s.bodies.push(body.clone());
        if s.fail > 0 {
            s.fail -= 1;
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        let after: u64 = body["filterGroups"][0]["filters"][0]["value"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let all = if object == "companies" {
            &s.companies
        } else {
            &s.deals
        };
        let id = |v: &Value| v["id"].as_str().unwrap().parse::<u64>().unwrap();
        let rest: Vec<Value> = all.iter().filter(|v| id(v) > after).cloned().collect();
        let size = if s.page == 0 { PAGE } else { s.page };
        let page: Vec<Value> = rest
            .iter()
            .filter(|v| Some(id(v)) != s.hidden)
            .take(size)
            .cloned()
            .collect();
        Json(json!({ "total": rest.len(), "results": page })).into_response()
    }

    async fn client(fake: Fake) -> (HubSpotClient, Arc<Mutex<Fake>>) {
        let st = Arc::new(Mutex::new(fake));
        let app = Router::new()
            .route("/crm/v3/objects/{object}/search", post(search))
            .with_state(st.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let ms = Duration::from_millis(1);
        let opts = crate::hubspot::ClientOptions {
            timeout: Duration::from_secs(3),
            max_retries: 0,
            retry_base_delay: ms,
            search_min_interval: ms,
            rate_limited_min_wait: ms,
        };
        let c = HubSpotClient::new("test-token".into(), &format!("http://{addr}"), opts).unwrap();
        (c, st)
    }

    fn company(id: usize, name: &str, phone: &str) -> Value {
        json!({ "id": id.to_string(), "properties": { "name": name, "phone": phone } })
    }

    async fn check(
        fake: Fake,
        rows: &[ReceivedRow],
    ) -> Result<(Vec<ExistingEntry>, u64), ReadError> {
        let (c, _) = client(fake).await;
        let ms = Duration::from_millis(1);
        read_hubspot(&c, &Wanted::of(rows), ms, &|_, _| {}).await
    }

    #[tokio::test]
    async fn 会社と取引を最後まで読んで照らす() {
        let rows = received(&[
            ("サンプル測量", "03-0000-0001"),
            ("テスト商事", "06-0000-0002"),
            ("架空工業", "092-000-0003"),
        ]);
        // 当たる会社は 3 ページ目に置く (途中で止まれば見つからない)
        let mut companies: Vec<Value> = (1..=450)
            .map(|i| company(i, &format!("無関係{i}番"), ""))
            .collect();
        companies.push(company(451, "株式会社サンプル測量", "0300000001"));
        // 取引名には会社名が無く、「会社名」の項目にある
        let deals = vec![json!({ "id": "9001", "properties": {
            "dealname": "十二月の案件", "company_name": "テスト商事株式会社", "bpo_29": null
        }})];
        let fake = Fake {
            companies,
            deals,
            fail: 1,
            ..Default::default()
        };
        let (kept, read) = check(fake, &rows).await.unwrap();
        assert_eq!(read, 452);
        assert_eq!(kept.len(), 2, "{kept:?}");
        let out = classify(&rows, Some(&kept), "1");
        let buckets: Vec<_> = out.iter().map(|r| r.bucket).collect();
        assert_eq!(
            buckets,
            [
                OverlapBucket::Existing,
                OverlapBucket::NeedsReview,
                OverlapBucket::New
            ]
        );
        assert_eq!(out[1].matched[0].id, "9001");
    }

    /// HubSpot の側だけに拠点の名前がある記録・国番号のあとに 0 が残った番号を「新しい」にしない
    #[tokio::test]
    async fn 拠点の名前と国番号つきの番号を見落とさない() {
        let mut rows = received(&[
            ("架空工業", "03-0000-0001"),
            ("テスト商事", "03-0000-0002"),
            ("サンプル測量", "03-0000-0003"),
            ("見本運輸", "03-0000-0004"),
            ("今の名前の会社", "03-0000-0005"),
            ("無い会社", "03-0000-0006"),
            ("会社の側にだけ法人番号", "03-0000-0007"),
        ]);
        rows[6].houjin = "9876543210987".into();
        rows[4].houjin = "1234567890123".into();
        let deal = |id: &str, name: &str, phone: &str, houjin: &str| json!({ "id": id, "properties": { "dealname": name, "bpo_29": phone, "houjin": houjin } });
        let fake = Fake {
            companies: vec![
                company(1, "架空工業株式会社 大阪営業所", "06-0000-0009"),
                // 取引に法人番号が無くても、会社の法人番号で当たる
                json!({ "id": "6", "properties": { "name": "前の名前", "houjinnbanngou": "9876543210987" } }),
            ],
            deals: vec![
                deal("2", "テスト商事株式会社＿本社", "", ""),
                deal("3", "別の名前", "+810300000003", ""),
                deal("4", "別の名前", "+81 3-0000-0004", ""),
                deal("5", "前の名前の会社", "", "1234567890123"),
            ],
            // 頼んだ数より少ないページが返っても、最後まで読む
            page: 1,
            ..Default::default()
        };
        let (kept, read) = check(fake, &rows).await.unwrap();
        assert_eq!(read, 6);
        let out = classify(&rows, Some(&kept), "1");
        let buckets: Vec<_> = out.iter().map(|r| r.bucket).collect();
        use OverlapBucket::{Existing, NeedsReview, New};
        assert_eq!(
            buckets,
            [
                NeedsReview,
                NeedsReview,
                NeedsReview,
                NeedsReview,
                Existing,
                New,
                Existing
            ]
        );
    }

    /// 1 件でも少ない件数しか読めなければ、照らしたことにしない
    #[tokio::test]
    async fn 読み切れなければ結果を出さない() {
        let rows = received(&[("サンプル測量", "03-0000-0001")]);
        let short = Fake {
            companies: (1..=450).map(|i| company(i, "無関係", "")).collect(),
            hidden: Some(300),
            ..Default::default()
        };
        assert!(matches!(check(short, &rows).await, Err(ReadError::Short)));
        let down = Fake {
            fail: 1000,
            ..Default::default()
        };
        assert!(matches!(
            check(down, &rows).await,
            Err(ReadError::HubSpot(_))
        ));
    }

    /// 同じ取引が 2 つの名前で当たっても、一致した記録は 1 件にまとめる
    #[test]
    fn 取引名と会社名の両方が当たっても一致した記録は1件() {
        let deal = json!({ "id": "9001", "properties": {
            "dealname": "サンプル測量", "company_name": "株式会社サンプル測量", "bpo_29": "03-0000-0001"
        }});
        let entries = entries_of(ExistingKind::Deal, &deal);
        assert_eq!(entries.len(), 2);
        let out = classify(
            &received(&[("サンプル測量", "03-0000-0001")]),
            Some(&entries),
            "1",
        );
        assert_eq!(out[0].bucket, OverlapBucket::Existing);
        assert_eq!(out[0].matched.len(), 1);
        assert_eq!(out[0].matched[0].matched_on, ["name", "phone"]);
    }
}
