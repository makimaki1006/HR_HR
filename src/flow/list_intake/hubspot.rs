//! 受け取ったリストを、HubSpot の会社・取引と照らす (点検の抜け 9、D60)。**読むだけ**。
//!
//! 会社と取引は合わせて約 61 万件あるので、全部は読まない。リストの側の電話番号と社名を、HubSpot に入っている
//! 主な書き方に開き ([`phone_forms`]・[`name_forms`])、検索の IN (100 個ずつ) でまとめて探す。
//! 当たった記録を [`super::classify`] に渡し、比べ方はそちらに任せる。
//!
//! - 始まり: 管理者が画面の「HubSpot と照らす」を押したときだけ。起動時・定期には読まない。背景の優先度
//! - 見つからないことがあるもの: どの書き方にも当たらない社名 (略称・前方一致だけの社名など)。
//!   「HubSpot に無い」とは言わず、行ごとに「何で探したか」を出す ([`note_searched`])
//! - 1 回でも読めなければ、結果を出さない。途中までの記録で照らすと、重なっている会社を「新しい」と出すため
//! - 結果はプロセス内に 2 時間だけ持つ (保存しない)。同時に照らすのは 1 本。単一インスタンス前提

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures::stream::{StreamExt, TryStreamExt};
use serde::Serialize;
use serde_json::{json, Value};
use ts_rs::TS;
use unicode_normalization::UnicodeNormalization;

use super::{
    error_response, first_number, intake_error_response, name_key, parse_received, phone_tail9,
    respond, strip_branch, strip_corporate_forms, AssignConfig, ClassifiedRow, ExistingEntry,
    ExistingKind, HubspotSource, IntakeLimits, ListIntakeResponse, OverlapBucket, ParsedList,
    ReceivedRow, CORPORATE_FORMS,
};
use crate::hubspot::{HubSpotClient, HubSpotError};
use crate::AppState;

const PAGE: usize = 200;
/// 1 回の検索に入れる値の数 (HubSpot の IN の上限) と、本文の長さ (上限 3,000 字)
const IN_VALUES: usize = 100;
const BODY_CHARS: usize = 2_900;
/// 同時に投げる検索 (関所の Search の枠は 1 秒 3 回)
const CONCURRENCY: usize = 3;
/// 1 度に照らせる行数。これより多いと、検索が 3,000 回を超える
const MAX_CHECK_ROWS: usize = 10_000;
/// 1 ページの一時的な失敗 (混雑・429・5xx) をやり直す回数
const PAGE_RETRIES: u32 = 8;
/// 1 回の照らしの上限 (関所の待ちを含む)
const DEADLINE: Duration = Duration::from_secs(60 * 60);
/// 結果を持つ時間
const KEEP: Duration = Duration::from_secs(2 * 60 * 60);

// ---------------------------------------------------------------------------
// 探す書き方
// ---------------------------------------------------------------------------

/// 電話番号の、HubSpot に入っている主な書き方 (数字だけ・ハイフンつき・`+81`)。比べられない番号なら空
fn phone_forms(raw: &str) -> Vec<String> {
    if phone_tail9(raw).is_none() {
        return Vec::new();
    }
    let digits = first_number(raw);
    let mut out = vec![raw.trim().to_lowercase()];
    if let Some(rest) = digits.strip_prefix('0') {
        out.push(format!("+81{rest}"));
    }
    // 市外局番の桁数は番号だけでは決まらないので、ありうる区切りを全部入れる
    let cuts: &[(usize, usize)] = match digits.len() {
        11 if digits.starts_with("0800") => &[(4, 3), (3, 4)],
        11 => &[(3, 4)],
        10 if digits.starts_with("03") || digits.starts_with("06") => &[(2, 4)],
        10 if digits.starts_with("0120") || digits.starts_with("0570") => &[(4, 3)],
        10 => &[(3, 3), (4, 2), (2, 4), (5, 1)],
        _ => &[],
    };
    for (a, b) in cuts {
        let (x, rest) = digits.split_at(*a);
        let (y, z) = rest.split_at(*b);
        out.push(format!("{x}-{y}-{z}"));
    }
    out.push(digits);
    out
}

fn full_width(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '!'..='~' => char::from_u32(c as u32 + 0xFEE0).unwrap_or(c),
            _ => c,
        })
        .collect()
}

/// 社名の、HubSpot に入っている主な書き方 (法人格の前後・空白・全角の英数字・支店の名前の有無)。
/// 検索の IN は小文字で比べるので、小文字にそろえる
fn name_forms(raw: &str) -> Vec<String> {
    let key = name_key(raw);
    if key.name.is_empty() {
        return Vec::new();
    }
    let folded = raw
        .nfkc()
        .collect::<String>()
        .to_lowercase()
        .replace("(株)", "株式会社")
        .replace("(有)", "有限会社");
    let whole = strip_corporate_forms(&folded).to_string();
    let head = strip_corporate_forms(strip_branch(&whole)).to_string();
    let mut cores: BTreeSet<String> = [whole, head, key.name.clone()].into();
    cores.extend(key.core().map(str::to_string));
    let tight: Vec<String> = cores
        .iter()
        .map(|c| c.chars().filter(|c| !c.is_whitespace()).collect())
        .collect();
    cores.extend(tight);
    let wide: Vec<String> = cores
        .iter()
        .filter(|c| c.chars().any(|c| c.is_ascii_alphanumeric()))
        .map(|c| full_width(c))
        .collect();
    cores.extend(wide);
    cores.retain(|c| c.chars().count() >= 2);

    let own: Vec<&str> = CORPORATE_FORMS
        .iter()
        .copied()
        .filter(|f| folded.starts_with(f) || folded.ends_with(f))
        .take(1)
        .collect();
    let forms = if own.is_empty() {
        vec!["株式会社", "有限会社"]
    } else {
        own
    };
    let mut out = vec![raw.trim().to_lowercase(), folded];
    for c in &cores {
        for f in &forms {
            for gap in ["", "\u{3000}", " "] {
                out.push(format!("{f}{gap}{c}"));
                out.push(format!("{c}{gap}{f}"));
            }
        }
    }
    out.extend(cores);
    out
}

/// 1 回分の検索 (対象, 項目の組, 値)
#[derive(Debug, Clone)]
struct Lookup {
    kind: ExistingKind,
    /// どれかの項目が値のどれかと同じもの
    fields: &'static [&'static str],
    values: Vec<String>,
}

const COMPANY_PROPS: &[&str] = &["name", "phone"];
/// 取引の電話番号は「担当者接続電話番号」。代表番号は会社の側にある
const DEAL_PROPS: &[&str] = &["dealname", "company_name", "bpo_29"];

impl Lookup {
    fn body(&self, after: Option<&str>) -> Value {
        let groups: Vec<Value> = self
            .fields
            .iter()
            .map(|f| {
                json!({ "filters": [
                    { "propertyName": f, "operator": "IN", "values": self.values }
                ]})
            })
            .collect();
        let mut body = json!({
            "filterGroups": groups,
            "sorts": [{ "propertyName": "hs_object_id", "direction": "ASCENDING" }],
            "properties": match self.kind {
                ExistingKind::Company => COMPANY_PROPS,
                ExistingKind::Deal => DEAL_PROPS,
            },
            "limit": PAGE,
        });
        if let Some(a) = after {
            body["after"] = json!(a);
        }
        body
    }
}

fn lookups(rows: &[ReceivedRow]) -> Vec<Lookup> {
    let collect = |f: &dyn Fn(&ReceivedRow) -> Vec<String>| -> BTreeSet<String> {
        rows.iter().flat_map(f).filter(|v| !v.is_empty()).collect()
    };
    let phones = collect(&|r| phone_forms(&r.phone));
    let names = collect(&|r| name_forms(&r.company_name));
    let mut out = Vec::new();
    for (kind, fields, all) in [
        (ExistingKind::Company, &["phone"][..], &phones),
        (ExistingKind::Company, &["name"][..], &names),
        (ExistingKind::Deal, &["bpo_29"][..], &phones),
        (
            ExistingKind::Deal,
            &["dealname", "company_name"][..],
            &names,
        ),
    ] {
        let empty = || Lookup {
            kind,
            fields,
            values: Vec::new(),
        };
        // 続きのページの位置の分も空けておく
        let base = empty().body(Some("10000")).to_string().chars().count();
        let (mut cur, mut len) = (empty(), base);
        for v in all {
            let add = (json!(v).to_string().chars().count() + 1) * fields.len();
            if !cur.values.is_empty() && (cur.values.len() >= IN_VALUES || len + add > BODY_CHARS) {
                out.push(std::mem::replace(&mut cur, empty()));
                len = base;
            }
            cur.values.push(v.clone());
            len += add;
        }
        if !cur.values.is_empty() {
            out.push(cur);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// HubSpot を読む
// ---------------------------------------------------------------------------

/// 照らせなかった理由
#[derive(Debug)]
enum ReadError {
    HubSpot(HubSpotError),
    /// 当たった件数より、読めた件数が少ない
    Short,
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
        }
    }
}

/// 1 件の記録を、比べる形にする。取引は、取引名と「会社名」の項目が違えば 2 つにする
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
    let (names, phone) = match kind {
        ExistingKind::Company => (vec![prop("name")], prop("phone")),
        ExistingKind::Deal => (vec![prop("dealname"), prop("company_name")], prop("bpo_29")),
    };
    let mut out: Vec<ExistingEntry> = Vec::new();
    for (i, name) in names.into_iter().enumerate() {
        // 名前が空でも、番号だけは比べられるように 1 つ目は残す
        if i > 0 && (name.is_empty() || out.iter().any(|e| e.name == name)) {
            continue;
        }
        out.push(ExistingEntry {
            kind,
            id: id.to_string(),
            name: name.to_string(),
            phone: phone.to_string(),
        });
    }
    out
}

/// 1 回分の検索を、続きのページまで読み切る。戻り値の数は当たった記録の数
async fn find(
    client: &HubSpotClient,
    lookup: &Lookup,
    retry_wait: Duration,
) -> Result<Vec<ExistingEntry>, ReadError> {
    let object = match lookup.kind {
        ExistingKind::Company => "companies",
        ExistingKind::Deal => "deals",
    };
    let mut out = Vec::new();
    let mut read = 0u64;
    let mut after: Option<String> = None;
    loop {
        let body = lookup.body(after.as_deref());
        let mut attempt = 0u32;
        let page = loop {
            match client.search(object, body.clone()).await {
                Ok(v) => break v,
                Err(e) if e.is_transient() && attempt < PAGE_RETRIES => {
                    attempt += 1;
                    tokio::time::sleep(retry_wait * attempt.min(6)).await;
                }
                Err(e) => return Err(e.into()),
            }
        };
        let results = page
            .get("results")
            .and_then(Value::as_array)
            .ok_or_else(|| HubSpotError::Decode("search without results".into()))?;
        let total = page
            .get("total")
            .and_then(Value::as_u64)
            .ok_or_else(|| HubSpotError::Decode("search without total".into()))?;
        read += results.len() as u64;
        out.extend(results.iter().flat_map(|r| entries_of(lookup.kind, r)));
        after = page
            .pointer("/paging/next/after")
            .and_then(Value::as_str)
            .map(str::to_string);
        if after.is_none() || results.is_empty() {
            return if read < total {
                Err(ReadError::Short)
            } else {
                Ok(out)
            };
        }
    }
}

/// リストの電話番号と社名で、会社と取引を探す。`progress` は検索が 1 つ終わるたびに呼ぶ
async fn read_hubspot(
    client: &HubSpotClient,
    lookups: &[Lookup],
    retry_wait: Duration,
    progress: &(dyn Fn() + Sync),
) -> Result<Vec<ExistingEntry>, ReadError> {
    // 参照の列をそのまま流すと、裏のタスクに渡せない型になるので、番号で引く
    let found: Vec<Vec<ExistingEntry>> = futures::stream::iter(0..lookups.len())
        .map(|i| async move {
            let r = find(client, &lookups[i], retry_wait).await;
            progress();
            r
        })
        .buffer_unordered(CONCURRENCY)
        .try_collect()
        .await?;
    // 同じ記録が、電話番号と社名の両方の検索で当たる
    let mut out: Vec<ExistingEntry> = found.into_iter().flatten().collect();
    let key = |e: &ExistingEntry| (e.kind == ExistingKind::Deal, e.id.clone(), e.name.clone());
    out.sort_by_key(key);
    out.dedup_by_key(|e| key(e));
    Ok(out)
}

/// 行ごとに、何で探したかを書く
fn note_searched(rows: &mut [ClassifiedRow]) {
    for r in rows {
        r.reasons.push(
            match (
                phone_tail9(&r.phone).is_some(),
                !name_key(&r.company_name).name.is_empty(),
            ) {
                (true, true) => "HubSpot で探した項目: 電話番号・社名",
                (false, true) => "HubSpot で探した項目: 社名だけ",
                (true, false) => "HubSpot で探した項目: 電話番号だけ",
                (false, false) => "HubSpot で探した項目: なし",
            }
            .to_string(),
        );
        if r.bucket == OverlapBucket::New {
            r.reasons
                .push("社名の書き方が大きく違う記録は、見つからないことがある".to_string());
        }
    }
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
    /// 終わった検索の数 / 全部の検索の数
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
    if parsed.rows.len() > MAX_CHECK_ROWS {
        return error_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_many_rows",
            "HubSpot と照らせるのは、一度に 10,000 行までです。ファイルを分けてください。",
        );
    }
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
    let lookups = lookups(&parsed.rows);
    let searches = lookups.len();
    with_slot(|s| s.view.expected = u32::try_from(searches).unwrap_or(u32::MAX));
    let progress = || with_slot(|s| s.view.read += 1);
    let retry_wait = Duration::from_secs(10);
    let read = tokio::time::timeout(
        DEADLINE,
        read_hubspot(&client, &lookups, retry_wait, &progress),
    )
    .await;
    let found = match read {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            tracing::warn!(error_kind = e.kind(), "list intake: hubspot read failed");
            return Err(
                "HubSpot の会社・取引を読み切れませんでした。途中までの記録では照らしていません。時間をおいてやり直してください。"
                    .to_string(),
            );
        }
        Err(_) => {
            tracing::warn!("list intake: hubspot read timed out");
            return Err(
                "HubSpot を読むのに60 分で終わらなかったので止めました。途中までの記録では照らしていません。時間をおいてやり直してください。"
                    .to_string(),
            );
        }
    };
    let portal_id = crate::hubspot::deep_link::hubspot_portal_id();
    let mut response = tokio::task::spawn_blocking(move || {
        respond(
            &parsed,
            Some(&found),
            HubspotSource::Hubspot,
            &assign,
            &limits,
            &portal_id,
        )
    })
    .await
    .map_err(|_| "計算の途中で失敗しました。もう一度やり直してください。".to_string())?;
    note_searched(&mut response.rows);
    tracing::info!(
        rows = response.counts.total,
        new = response.counts.new,
        existing = response.counts.existing,
        needs_review = response.counts.needs_review,
        found = response.existing_count,
        searches,
        "list intake: checked against hubspot"
    );
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::super::classify;
    use super::*;
    use axum::extract::{Path, State};
    use axum::routing::post;
    use axum::Router;
    use std::sync::Arc;

    fn received(rows: &[(&str, &str)]) -> Vec<ReceivedRow> {
        rows.iter()
            .enumerate()
            .map(|(i, (name, phone))| ReceivedRow {
                row_no: i as u32 + 1,
                company_name: (*name).to_string(),
                address: String::new(),
                phone: (*phone).to_string(),
                has_job: None,
                industry: String::new(),
                employees: None,
            })
            .collect()
    }

    /// HubSpot に入っている書き方のどれでも当たる (値はすべて架空)
    #[test]
    fn 電話番号と社名を主な書き方に開く() {
        for (raw, wants) in [
            ("03-0000-0001", vec!["0300000001", "+81300000001"]),
            ("＋８１ 45 000 0002", vec!["045-000-0002", "0450000002"]),
            ("0466000003", vec!["0466-00-0003", "+81466000003"]),
            ("09000000004", vec!["090-0000-0004"]),
            ("0120000005", vec!["0120-000-005"]),
        ] {
            let forms = phone_forms(raw);
            for w in wants {
                assert!(forms.iter().any(|f| f == w), "{raw} {w}: {forms:?}");
            }
        }
        assert!(phone_forms("12345").is_empty());
        for (raw, wants) in [
            (
                "サンプル測量",
                vec![
                    "株式会社サンプル測量",
                    "サンプル測量有限会社",
                    "株式会社\u{3000}サンプル測量",
                ],
            ),
            (
                "(株)ＡＢＣ測量",
                vec!["abc測量株式会社", "株式会社ａｂｃ測量"],
            ),
            (
                "サンプル測量株式会社 東京支店",
                vec!["サンプル測量株式会社", "サンプル測量"],
            ),
            ("医療法人サンプル会", vec!["医療法人 サンプル会"]),
        ] {
            let forms = name_forms(raw);
            for w in wants {
                assert!(forms.iter().any(|f| f == w), "{raw} {w}: {forms:?}");
            }
        }
        assert!(name_forms("株式会社").is_empty());
    }

    #[derive(Default)]
    struct Fake {
        companies: Vec<Value>,
        deals: Vec<Value>,
        /// 件数の見せかけ (読める件数より多くする)
        extra_total: u64,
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
        let all = if object == "companies" {
            &s.companies
        } else {
            &s.deals
        };
        let hit = |v: &Value| {
            body["filterGroups"].as_array().unwrap().iter().any(|g| {
                let f = &g["filters"][0];
                let name = f["propertyName"].as_str().unwrap();
                let have = v["properties"][name].as_str().map(str::to_lowercase);
                have.is_some_and(|h| f["values"].as_array().unwrap().contains(&json!(h)))
            })
        };
        let from: usize = body["after"].as_str().map_or(0, |a| a.parse().unwrap());
        let hits: Vec<Value> = all.iter().filter(|v| hit(v)).cloned().collect();
        let page: Vec<Value> = hits.iter().skip(from).take(PAGE).cloned().collect();
        let mut out = json!({ "total": hits.len() as u64 + s.extra_total, "results": page });
        if from + PAGE < hits.len() {
            out["paging"] = json!({ "next": { "after": (from + PAGE).to_string() } });
        }
        Json(out).into_response()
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
    ) -> (Result<Vec<ExistingEntry>, ReadError>, Vec<Value>) {
        let (c, st) = client(fake).await;
        let ms = Duration::from_millis(1);
        let out = read_hubspot(&c, &lookups(rows), ms, &|| {}).await;
        let bodies = st.lock().unwrap().bodies.clone();
        (out, bodies)
    }

    #[tokio::test]
    async fn リストの値で探し_当たった記録を続きのページまで読む() {
        let mut rows = received(&[
            ("サンプル測量", "03-0000-0001"),
            ("テスト商事", "06-0000-0002"),
            ("架空工業", "092-000-0003"),
            ("代表番号の会社", "0450000004"),
        ]);
        // 同じ番号の会社が 1 ページを超えて並ぶ
        let mut companies: Vec<Value> = (1..=450)
            .map(|i| company(i, &format!("無関係{i}番"), "045-000-0004"))
            .collect();
        companies.push(company(451, "株式会社サンプル測量", "+81300000001"));
        companies.push(company(452, "当たらない会社", "0450000009"));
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
        let (found, _) = check(fake, &rows).await;
        let found = found.unwrap();
        assert_eq!(found.len(), 453, "会社 451 件と、取引の 2 つの名前");
        let mut out = classify(&rows, Some(&found), "1");
        let buckets: Vec<_> = out.iter().map(|r| r.bucket).collect();
        assert_eq!(
            buckets,
            [
                OverlapBucket::Existing,
                OverlapBucket::NeedsReview,
                OverlapBucket::New,
                OverlapBucket::NeedsReview
            ]
        );
        assert_eq!(out[1].matched[0].id, "9001");

        note_searched(&mut out);
        let has = |r: &ClassifiedRow, t: &str| r.reasons.iter().any(|x| x.contains(t));
        assert!(has(&out[2], "電話番号・社名") && has(&out[2], "見つからないことがある"));
        assert!(!has(&out[0], "見つからないことがある"));
        rows[2].phone.clear();
        let mut out = classify(&rows, Some(&found), "1");
        note_searched(&mut out);
        assert!(has(&out[2], "社名だけ"));
    }

    /// 3,000 行でも、検索の決まり (100 個・3,000 字) を守り、全件を読むより少ない
    #[test]
    fn 検索の決まりを守って値を分ける() {
        let rows: Vec<ReceivedRow> = (0..3000)
            .flat_map(|i| {
                received(&[(
                    &format!("株式会社サンプル測量設計{i:04}"),
                    &format!("045-{:03}-{:04}", i % 1000, i),
                )])
            })
            .collect();
        let all = lookups(&rows);
        for l in &all {
            assert!(l.values.len() <= IN_VALUES);
            assert!(l.body(Some("10000")).to_string().chars().count() <= 3_000);
        }
        assert!(all.len() < 1_500, "{}", all.len());
    }

    /// 当たった件数を読み切れない・検索に失敗したときは、照らしたことにしない
    #[tokio::test]
    async fn 読み切れなければ結果を出さない() {
        let rows = received(&[("サンプル測量", "03-0000-0001")]);
        let short = Fake {
            extra_total: 1,
            ..Default::default()
        };
        assert!(matches!(check(short, &rows).await.0, Err(ReadError::Short)));
        let down = Fake {
            fail: 1000,
            ..Default::default()
        };
        assert!(matches!(
            check(down, &rows).await.0,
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
