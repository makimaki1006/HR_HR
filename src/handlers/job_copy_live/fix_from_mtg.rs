//! MTG の文字起こしから、求人の修正案を出す画面 `/app/fix-from-mtg` の API（まずテスターだけ）。
//!
//! 1. `GET /api/fix-from-mtg/meetings?deal=` 取引の録画 MTG の一覧（コンサルKPI のシート `CS_MTG`）。
//! 2. `POST /api/fix-from-mtg/run` 選んだ MTG の文字起こしを Zoom から取り、取引の求人の文と一緒に MiniMax に渡し、
//!    「求人のこの項目を、こう直す」を発言の引用つきで受け取る。答えはコードで確かめる（`fix_from_mtg_core`）。
//! 3. `POST /api/fix-from-mtg/handoff` 人が OK にした直しを、求人の下書き（手で直した案）に渡せる形の JSON にする。
//! 4. `POST /api/fix-from-mtg/draft/preview`・`POST /api/fix-from-mtg/draft` OK にした直しを、確かめてから求人の下書きに入れる
//!    （`fix_from_mtg_draft`。保存は案件管理の手で直した案と同じ道だけを使う）。
//!
//! 決まり:
//! - 掲載中の求人と媒体には書かない。HubSpot に書くのは、人が確かめて押した下書きの保存（4）だけ。
//! - AI に渡す前に、応募者の氏名（取引の求人の応募から読む）・電話・メールを伏せ、話し手の名前は「話者A」などにする。
//! - MiniMax は MTG 1 件につき 1 回（長い文字起こしは分けた数だけ）。同じ MTG の結果は 30 分覚える。
//!   ただし、AI の答えが読めなかった・途中で切れた・読めない行があった結果は覚えない。
//! - 時間は全体で 600 秒の 1 つの枠。1 回の呼び出しは残りの時間まで待ち、時間切れはやり直さない
//!   （やり直す時間が残らず、枠を 2 回使うだけになるため）。すぐ返った失敗（送れない・混雑）だけ、
//!   残りが [`RETRY_MIN`] 以上あれば 1 回送り直す。考えるうちに長さの上限に達して 1 件も読めなかったときも、
//!   残りが [`RETRY_MIN`] 以上あれば 1 回だけ送り直す。
//! - 見られるのは案件管理の認可を通ったテスターだけ。
#[path = "fix_from_mtg_core.rs"]
mod core;
#[path = "fix_from_mtg_draft.rs"]
mod draft;
#[cfg(test)]
#[path = "fix_from_mtg_tests.rs"]
mod tests;

use self::core::{FixChecked, ListingText};
use super::*;
use axum::{extract::DefaultBodyLimit, http::HeaderMap, routing::post};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    LazyLock, Mutex as StdMutex,
};
use ts_rs::TS;

const LISTING_PROPS: [&str; 9] = [
    "hs_name",
    "hs_createdate",
    "kyuujin_status",
    "baitai_genjoukyou_hrhakkaa",
    "baitai_genjoukyou_airwork",
    "id_hrhakkaa",
    "id_airwork",
    "hrh_kyuujinhyou_honbun",
    "aw_kyuujinhyou_honbun",
];
/// AI に見せる求人の上限（掲載中から）。
const MAX_LISTINGS: usize = 6;
/// 名前を伏せるために読む応募の上限。
const MAX_APPLICANTS: usize = 2000;
/// 1 回の呼び出しに渡す文字起こしの上限（文字）。超えたら分けて呼ぶ。
const PART_CHARS: usize = 60_000;
/// 1 回の答えの上限（考える部分を含む）。答えが長すぎて切れたら、画面に出す。
const MAX_TOKENS: u32 = 40_000;
const BASE_URL: &str = "https://api.minimax.io/v1";
const DEFAULT_MODEL: &str = "MiniMax-M3";
/// 全体の打ち切り。1 回の呼び出しもこの中に収める。
const RUN_TIMEOUT: Duration = Duration::from_secs(600);
/// 送り直すのに要る残りの時間（試しで成功した呼び出しの長いもので 341 秒）。
const RETRY_MIN: Duration = Duration::from_secs(360);
/// 打ち切りの手前に残す余裕。
const DEADLINE_MARGIN: Duration = Duration::from_secs(5);
const CACHE_TTL: Duration = Duration::from_secs(30 * 60);
const CACHE_MAX: usize = 50;
const INTERNAL_DOMAINS: [&str; 2] = ["f-a-c.co.jp", "cyxen.co.jp"];

/// 起動してから MiniMax を呼んだ回数（送り直しを含む）。
static CALLS: AtomicUsize = AtomicUsize::new(0);
/// 呼んでよい回数の上限（試しのときに絞る）。
static CALL_LIMIT: AtomicUsize = AtomicUsize::new(usize::MAX);
/// 同時に作るのは 2 件まで（MiniMax の枠を守る）。
static RUNNING: LazyLock<tokio::sync::Semaphore> = LazyLock::new(|| tokio::sync::Semaphore::new(2));
type CacheKey = (String, String);
static CACHE: LazyLock<StdMutex<BTreeMap<CacheKey, (Instant, FixRunResponse)>>> =
    LazyLock::new(Default::default);
static ZOOM: LazyLock<Option<crate::deal_note::zoom::Zoom>> =
    LazyLock::new(crate::deal_note::zoom::Zoom::from_env);

pub use self::core::{
    Decision, FixConsidering, FixDropped, FixLeftOut, FixProposal, FixQuote, FixState, FixTarget,
    Side,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct FixMeeting {
    pub uuid: String,
    pub date: String,
    pub at: String,
    pub subject: String,
    pub host: String,
    pub minutes: String,
    pub mtg_type: String,
    /// この取引の録画だという確かさ（高・中など）。
    pub link_certainty: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub struct FixMeetingsResponse {
    pub deal_id: String,
    pub meetings: Vec<FixMeeting>,
}
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub struct FixListingBrief {
    pub listing_id: String,
    pub title: String,
    pub media: String,
    pub publication: String,
    /// AI に見せたか（掲載中から上限まで）。
    pub shown: bool,
    /// MTG のあとに作られた・本文が変わった求人なら、その説明。
    pub changed_after: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub struct FixAi {
    pub calls: u32,
    /// 答えが長すぎて途中で切れた回があった。
    pub truncated: bool,
    /// 形が崩れて読めなかった行の数。
    pub broken_lines: u32,
    pub elapsed_ms: u32,
    /// 文字起こしを分けた数。
    pub parts: u32,
}
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub struct FixRunResponse {
    pub deal_id: String,
    pub meeting: FixMeeting,
    /// 録画の共有の URL（無ければ null）。
    pub share_url: Option<String>,
    /// 録画の始まりの時刻（UTC の RFC 3339）。
    pub recording_start: Option<String>,
    pub utterances: u32,
    pub transcript_chars: u32,
    pub listings: Vec<FixListingBrief>,
    pub ai: FixAi,
    pub proposals: Vec<FixProposal>,
    pub considering: Vec<FixConsidering>,
    pub dropped: Vec<FixDropped>,
    /// 作った時刻（JST）。覚えていた結果を返したときは、その時刻。
    pub made_at: String,
    pub cached: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MeetingsQuery {
    deal: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunBody {
    deal_id: String,
    uuid: String,
    #[serde(default)]
    fresh: bool,
}
/// OK にした直し 1 つ。同じ項目の直しは、送った順に `core::apply` で重ねる（画面の見せる文も同じ関数で作る）。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HandoffChange {
    field: String,
    before: String,
    replace_from: String,
    replace_to: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HandoffBody {
    deal_id: String,
    listing_id: String,
    meeting_uuid: String,
    changes: Vec<HandoffChange>,
}

/// TS の型を書き出す（`app_api` のテストから呼ぶ）。
#[cfg(test)]
pub(crate) fn export_ts(cfg: &ts_rs::Config) {
    FixMeetingsResponse::export_all(cfg).expect("FixMeetingsResponse");
    FixRunResponse::export_all(cfg).expect("FixRunResponse");
    draft::export_ts(cfg);
}

pub(super) fn router() -> Router<Arc<AppState>> {
    router_with(super::drafts::Writes::from_env())
}

/// `writes` は下書きの書き込みの設定（試験は環境変数を変えずに渡す）。
pub(super) fn router_with(writes: super::drafts::Writes) -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/fix-from-mtg/meetings", get(meetings))
        .route("/api/fix-from-mtg/run", post(run))
        .route("/api/fix-from-mtg/handoff", post(handoff))
        .route("/api/fix-from-mtg/draft/preview", post(draft::preview))
        .route("/api/fix-from-mtg/draft", post(draft::save))
        .layer(DefaultBodyLimit::max(512 * 1024))
        // 下書きの保存は、手で直した案と同じ書き込みの設定に従う
        .layer(Extension(writes))
}

/// 案件管理と同じ認可を通したうえで、テスターだけを通す。
async fn allow(
    state: &AppState,
    access: &Access,
    session: &Session,
    headers: &HeaderMap,
) -> Result<String, ReadError> {
    let email = authorized_user(state, access, session).await?;
    crate::auth::consulting_testers::require(session, state).await?;
    if headers
        .get("x-requested-with")
        .and_then(|v| v.to_str().ok())
        != Some("fetch")
    {
        return Err(ReadError(StatusCode::FORBIDDEN, "csrf_required"));
    }
    Ok(email)
}

/// MTG の文字起こし（発言の全文）を使えるのは、その案件の担当コンサルと管理者だけ（ADR-046。電話の文字起こし・
/// 連絡の本文と同じ判定 `deal_access`）。テスターであることに加えて確かめる。担当の情報をまだ読めていないときは管理者だけを通す。
async fn require_deal_access(
    state: &AppState,
    service: &JobReadService,
    deal: &str,
    email: &str,
) -> Result<(), ReadError> {
    match super::deal_access::deal_access_with(state, Some(service), deal, email).await {
        super::deal_access::DealAccess::Full => Ok(()),
        super::deal_access::DealAccess::Limited => {
            Err(ReadError(StatusCode::FORBIDDEN, "deal_not_yours"))
        }
        super::deal_access::DealAccess::Unknown => Err(ReadError(
            StatusCode::SERVICE_UNAVAILABLE,
            "deal_access_unknown",
        )),
    }
}

fn no_store(v: impl Serialize) -> Response {
    ([(header::CACHE_CONTROL, "private, no-store")], Json(v)).into_response()
}

/// 試験用の偽のシート（`CS_MTG` を読んだあとの行と同じ形）。取引の番号ごとに置く。
#[cfg(test)]
pub(super) static TEST_MTG_ROWS: LazyLock<StdMutex<BTreeMap<String, Vec<Value>>>> =
    LazyLock::new(Default::default);

async fn deal_meetings(deal: &str) -> Result<Vec<FixMeeting>, ReadError> {
    #[cfg(test)]
    if let Some(rows) = TEST_MTG_ROWS.lock().unwrap().get(deal).cloned() {
        return Ok(rows
            .into_iter()
            .filter_map(|v| serde_json::from_value(v).ok())
            .collect());
    }
    let rows = crate::handlers::cs_dashboard::routes::deal_recordings(deal)
        .await
        .map_err(|e| {
            tracing::warn!(error = %e, "fix_from_mtg: CS_MTG を読めない");
            ReadError(StatusCode::SERVICE_UNAVAILABLE, "mtg_sheet_unavailable")
        })?;
    Ok(rows
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect())
}

async fn meetings(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    headers: HeaderMap,
    Query(q): Query<MeetingsQuery>,
) -> Result<Response, ReadError> {
    allow(&state, &access, &session, &headers).await?;
    valid_id(&q.deal)?;
    let mut meetings = deal_meetings(&q.deal).await?;
    meetings.truncate(30);
    Ok(no_store(FixMeetingsResponse {
        deal_id: q.deal,
        meetings,
    }))
}

fn now_jst() -> String {
    chrono::Utc::now()
        .with_timezone(&chrono::FixedOffset::east_opt(9 * 3600).expect("JST"))
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

async fn run(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    headers: HeaderMap,
    Json(body): Json<RunBody>,
) -> Result<Response, ReadError> {
    let email = allow(&state, &access, &session, &headers).await?;
    valid_id(&body.deal_id)?;
    let service = listings::service(&access)?;
    // 覚えた結果を返す前にも確かめる（ほかの人が作った結果を、担当でない人に見せない）
    require_deal_access(&state, service, &body.deal_id, &email).await?;
    let key = (body.deal_id.clone(), body.uuid.clone());
    if !body.fresh {
        let mut cache = CACHE.lock().expect("cache");
        cache.retain(|_, (at, _)| at.elapsed() < CACHE_TTL);
        if let Some((_, r)) = cache.get(&key) {
            let mut r = r.clone();
            r.cached = true;
            return Ok(no_store(r));
        }
    }
    let meeting = deal_meetings(&body.deal_id)
        .await?
        .into_iter()
        .find(|m| m.uuid == body.uuid)
        .ok_or(ReadError(StatusCode::NOT_FOUND, "mtg_not_in_deal"))?;
    let _permit = RUNNING
        .try_acquire()
        .map_err(|_| ReadError(StatusCode::TOO_MANY_REQUESTS, "fix_busy"))?;
    let deadline = Instant::now() + RUN_TIMEOUT;
    let out = tokio::time::timeout(
        RUN_TIMEOUT + DEADLINE_MARGIN,
        make(service, &body.deal_id, meeting, deadline),
    )
    .await
    .map_err(|_| ReadError(StatusCode::GATEWAY_TIMEOUT, "fix_timeout"))??;
    let mut cache = CACHE.lock().expect("cache");
    if cache.len() >= CACHE_MAX {
        if let Some(oldest) = cache
            .iter()
            .min_by_key(|(_, (at, _))| *at)
            .map(|(k, _)| k.clone())
        {
            cache.remove(&oldest);
        }
    }
    // 欠けがあるかもしれない結果は覚えない（作り直したとき、同じ欠けを見せないため）
    if !out.ai.truncated && out.ai.broken_lines == 0 {
        cache.insert(key, (Instant::now(), out.clone()));
    }
    Ok(no_store(out))
}

/// 録画の情報と文字起こし（VTT）。
struct Recording {
    pub share_url: Option<String>,
    pub start: Option<String>,
    pub vtt: String,
    pub participants: Vec<(String, String)>,
}

async fn read_recording(uuid: &str) -> Result<Recording, ReadError> {
    use crate::deal_note::zoom::encode_uuid;
    let zoom = ZOOM.as_ref().ok_or(ReadError(
        StatusCode::SERVICE_UNAVAILABLE,
        "zoom_not_configured",
    ))?;
    let r = zoom
        .get(&format!("/meetings/{}/recordings", encode_uuid(uuid)), &[])
        .await
        .ok_or(ReadError(StatusCode::BAD_GATEWAY, "zoom_unreachable"))?;
    if r.status == 404 {
        return Err(ReadError(StatusCode::NOT_FOUND, "recording_not_found"));
    }
    if r.status != 200 {
        tracing::warn!(status = r.status, "fix_from_mtg: 録画を読めない");
        return Err(ReadError(StatusCode::BAD_GATEWAY, "zoom_failed"));
    }
    let files = r
        .body
        .get("recording_files")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let (vtt, state) = zoom.transcript_vtt(&files).await;
    let Some(vtt) = vtt else {
        tracing::info!(state, "fix_from_mtg: 文字起こしが無い");
        return Err(ReadError(StatusCode::NOT_FOUND, "transcript_not_found"));
    };
    let start = files
        .iter()
        .filter_map(|f| f.get("recording_start").and_then(Value::as_str))
        .min()
        .map(str::to_owned)
        .or_else(|| {
            r.body
                .get("start_time")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    Ok(Recording {
        share_url: r
            .body
            .get("share_url")
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("https://"))
            .map(str::to_owned),
        start,
        vtt,
        participants: zoom.participants(uuid).await,
    })
}

/// 本文の項目。値の変わった時刻を、変更の記録から読む。
const BODY_PROPS: [&str; 2] = ["hrh_kyuujinhyou_honbun", "aw_kyuujinhyou_honbun"];

/// いまの値になった時刻（変更の記録は新しい順。同じ値を書き直しただけの記録は変更に数えない）。
fn value_since(history: &Value) -> Option<String> {
    let mut rows: Vec<(&str, &str)> = history
        .as_array()?
        .iter()
        .filter_map(|h| {
            Some((
                h.get("timestamp")?.as_str()?,
                h.get("value").and_then(Value::as_str).unwrap_or(""),
            ))
        })
        .collect();
    rows.sort_by(|a, b| b.0.cmp(a.0));
    let now = rows.first()?.1;
    rows.iter()
        .take_while(|(_, v)| *v == now)
        .last()
        .map(|(t, _)| (*t).to_string())
}

/// 求人を読む（本文の変更の記録も。HubSpot の決まりで 1 回 50 件まで）。
/// 戻り値は (求人, 本文がいまの値になった時刻)。
async fn read_listing_records(
    service: &JobReadService,
    ids: &[String],
) -> Result<Vec<(Record, Option<String>)>, ReadError> {
    let mut out = Vec::new();
    for chunk in ids.chunks(50) {
        let data = service
            .request(
                "/crm/v3/objects/0-420/batch/read",
                &[],
                Some(json!({
                    "properties": LISTING_PROPS,
                    "propertiesWithHistory": BODY_PROPS,
                    "inputs": chunk.iter().map(|id| json!({"id": id})).collect::<Vec<_>>(),
                })),
            )
            .await?;
        if data
            .get("errors")
            .and_then(Value::as_array)
            .is_some_and(|v| !v.is_empty())
        {
            return Err(fail("hubspot_partial_read"));
        }
        for row in data["results"]
            .as_array()
            .ok_or_else(|| fail("hubspot_invalid_response"))?
        {
            let record: Record = serde::Deserialize::deserialize(row)
                .map_err(|_| fail("hubspot_invalid_response"))?;
            let key = if record.value("hrh_kyuujinhyou_honbun").is_some()
                && record.value("id_hrhakkaa").is_some()
            {
                BODY_PROPS[0]
            } else {
                BODY_PROPS[1]
            };
            let since = row
                .pointer(&format!("/propertiesWithHistory/{key}"))
                .and_then(value_since);
            out.push((record, since));
        }
    }
    Ok(out)
}

/// MTG のあとに作られた・本文が変わった求人の説明。時刻は HubSpot の記録（UTC の RFC 3339）。
fn changed_after(
    recording_start: Option<&str>,
    created: Option<&str>,
    body_since: Option<&str>,
) -> Option<String> {
    use chrono::{DateTime, FixedOffset};
    let at = |s: &str| DateTime::parse_from_rfc3339(s.trim()).ok();
    let start = at(recording_start?)?;
    let jst = FixedOffset::east_opt(9 * 3600).expect("JST");
    let day = |t: DateTime<FixedOffset>| t.with_timezone(&jst).format("%m/%d").to_string();
    if let Some(c) = created.and_then(at).filter(|c| *c > start) {
        return Some(format!(
            "この求人は MTG のあと（{}）に作られています。MTG で話した直しが、もう入っているかもしれません",
            day(c)
        ));
    }
    body_since.and_then(at).filter(|b| *b > start).map(|b| {
        format!(
            "この求人の本文は MTG のあと（{}）に変わっています。MTG で話した直しが、もう入っているかもしれません",
            day(b)
        )
    })
}

/// 読んだ求人 1 件の作成時刻と、本文がいまの値になった時刻。
type ListingTimes = BTreeMap<String, (Option<String>, Option<String>)>;

/// 取引の求人（AI に見せる分と、画面に出す一覧）と、応募者の氏名。
async fn read_listings(
    service: &JobReadService,
    deal: &str,
) -> Result<
    (
        Vec<ListingText>,
        Vec<FixListingBrief>,
        Vec<String>,
        ListingTimes,
    ),
    ReadError,
> {
    let ids = service.all_associations("deals", deal, "0-420").await?;
    let records = read_listing_records(service, &ids).await?;
    let times: ListingTimes = records
        .iter()
        .map(|(r, since)| {
            (
                r.id.clone(),
                (r.value("hs_createdate").map(str::to_owned), since.clone()),
            )
        })
        .collect();
    let mut rows: Vec<(u8, ListingText)> = Vec::new();
    for (r, _) in &records {
        let (media, fields): (&str, Vec<(String, String)>) = if let Some(body) = r
            .value("hrh_kyuujinhyou_honbun")
            .filter(|_| r.value("id_hrhakkaa").is_some())
        {
            let parsed = super::hrh_copy::fields84(body);
            (
                "hrh",
                crate::job_gen::hrhacker::HRHACKER_COLUMNS
                    .iter()
                    .filter(|c| core::editable_hrh_column(c))
                    .map(|c| {
                        (
                            c.to_string(),
                            parsed
                                .get(c)
                                .cloned()
                                .unwrap_or_default()
                                .trim()
                                .to_string(),
                        )
                    })
                    .collect(),
            )
        } else if let Some(body) = r
            .value("aw_kyuujinhyou_honbun")
            .filter(|_| r.value("id_airwork").is_some())
        {
            let parsed: BTreeMap<&str, String> = crate::listing_airwork_check::parse_body(body)
                .into_iter()
                .collect();
            (
                "airwork",
                crate::listing_airwork_check::AIRWORK_COLUMNS
                    .iter()
                    .map(|c| {
                        (
                            c.to_string(),
                            parsed
                                .get(c)
                                .cloned()
                                .unwrap_or_default()
                                .trim()
                                .to_string(),
                        )
                    })
                    .collect(),
            )
        } else {
            continue;
        };
        // 案件管理の一覧と同じ決め方（listings の publication）
        let publication = crate::job_gen::publication::label(
            r.value("kyuujin_status"),
            r.value(if media == "hrh" {
                "baitai_genjoukyou_hrhakkaa"
            } else {
                "baitai_genjoukyou_airwork"
            }),
            media,
        )
        .to_owned();
        let rank = match publication.as_str() {
            "掲載中" => 0,
            "掲載前" => 1,
            _ => 2,
        };
        rows.push((
            rank,
            ListingText {
                key: String::new(),
                id: r.id.clone(),
                media: media.into(),
                title: r.value("hs_name").unwrap_or("").trim().to_string(),
                publication,
                fields,
                changed_after: None,
            },
        ));
    }
    // 掲載中を先に、新しい求人（番号の大きい順）から
    rows.sort_by(|a, b| {
        (a.0, std::cmp::Reverse(a.1.id.parse::<u64>().unwrap_or(0)))
            .cmp(&(b.0, std::cmp::Reverse(b.1.id.parse::<u64>().unwrap_or(0))))
    });
    let live_any = rows.iter().any(|(rank, _)| *rank < 2);
    let mut shown = Vec::new();
    let mut briefs = Vec::new();
    for (rank, mut l) in rows {
        let show = shown.len() < MAX_LISTINGS && (rank < 2 || !live_any);
        briefs.push(FixListingBrief {
            listing_id: l.id.clone(),
            title: l.title.clone(),
            media: l.media.clone(),
            publication: l.publication.clone(),
            shown: show,
            changed_after: None,
        });
        if show {
            l.key = format!("L{}", shown.len() + 1);
            shown.push(l);
        }
    }
    // 応募者の氏名（伏せるためだけに読み、返さない）
    let apps = service.association_map("0-420", &ids, "0-421").await?;
    let mut app_ids: Vec<String> = apps
        .values()
        .flatten()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    app_ids.sort_by_key(|id| std::cmp::Reverse(id.parse::<u64>().unwrap_or(0)));
    app_ids.truncate(MAX_APPLICANTS);
    let names = service
        .batch("0-421", &app_ids, &["ouboshashimei", "ouboshashimei_kana"])
        .await?
        .iter()
        .flat_map(|r| {
            ["ouboshashimei", "ouboshashimei_kana"]
                .iter()
                .filter_map(|k| r.value(k).map(str::to_owned))
                .collect::<Vec<_>>()
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    Ok((shown, briefs, names, times))
}

/// MiniMax を 1 回呼ぶ。待つのは `deadline` まで。時間切れはやり直さない。
/// すぐ返った失敗（送れない・混雑）は、残りが [`RETRY_MIN`] 以上あるときだけ 1 回送り直す（送り直しも回数に数える）。
/// 戻り値は (答え, 途中で切れたか)。
async fn call_ai(prompt: &str, deadline: Instant) -> Result<(String, bool), ReadError> {
    let key = std::env::var("MINIMAX_API_KEY")
        .ok()
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
        .ok_or(ReadError(
            StatusCode::SERVICE_UNAVAILABLE,
            "fix_ai_not_configured",
        ))?;
    let model = std::env::var("JOBGEN_AUTO_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.into());
    let http = reqwest::Client::builder()
        .build()
        .map_err(|_| ReadError(StatusCode::INTERNAL_SERVER_ERROR, "http_client"))?;
    let body = json!({"model": model, "temperature": 0, "max_tokens": MAX_TOKENS,
        "reasoning_effort": "high", "messages": [{"role": "user", "content": prompt}]});
    let timed_out = || ReadError(StatusCode::GATEWAY_TIMEOUT, "fix_ai_timeout");
    for attempt in 0..2u64 {
        if CALLS.load(Ordering::SeqCst) >= CALL_LIMIT.load(Ordering::SeqCst) {
            return Err(ReadError(StatusCode::TOO_MANY_REQUESTS, "fix_ai_limit"));
        }
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(10)).await;
            // 送り直しても、成功に要る時間が残っていなければ、すぐ知らせる
            if deadline.saturating_duration_since(Instant::now()) < RETRY_MIN {
                return Err(ReadError(StatusCode::BAD_GATEWAY, "fix_ai_unreachable"));
            }
        }
        let left = deadline
            .saturating_duration_since(Instant::now())
            .saturating_sub(DEADLINE_MARGIN);
        if left.is_zero() {
            return Err(timed_out());
        }
        CALLS.fetch_add(1, Ordering::SeqCst);
        let t0 = Instant::now();
        let sent = tokio::time::timeout(left, async {
            let r = http
                .post(format!("{BASE_URL}/chat/completions"))
                .bearer_auth(&key)
                .json(&body)
                .send()
                .await?;
            let st = r.status();
            Ok::<_, reqwest::Error>((st, r.json::<Value>().await))
        })
        .await;
        let (st, v) = match sent {
            Err(_) => {
                tracing::warn!(
                    ms = t0.elapsed().as_millis() as u64,
                    "fix_from_mtg: MiniMax が時間内に返さない"
                );
                return Err(timed_out());
            }
            Ok(Err(e)) => {
                tracing::warn!(error = %e.without_url(), "fix_from_mtg: MiniMax に送れない");
                continue;
            }
            Ok(Ok(x)) => x,
        };
        if !st.is_success() {
            let st = st.as_u16();
            tracing::warn!(status = st, "fix_from_mtg: MiniMax が失敗");
            if matches!(st, 429 | 500 | 502 | 503 | 504) {
                continue;
            }
            return Err(ReadError(StatusCode::BAD_GATEWAY, "fix_ai_failed"));
        }
        let Ok(v) = v else {
            continue;
        };
        let content = v
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .unwrap_or("");
        let truncated = v
            .pointer("/choices/0/finish_reason")
            .and_then(Value::as_str)
            == Some("length");
        let text = strip_think(content);
        tracing::info!(
            ms = t0.elapsed().as_millis() as u64,
            prompt_chars = prompt.chars().count(),
            answer_chars = text.chars().count(),
            truncated,
            "fix_from_mtg: MiniMax"
        );
        return Ok((text, truncated));
    }
    Err(ReadError(StatusCode::BAD_GATEWAY, "fix_ai_unreachable"))
}

/// 1 つの頼みを MiniMax に送り、答えを読む。空・断りの文・別の形の答えは「直す所なし」にせず失敗にする。
/// 考えるうちに長さの上限に達して 1 件も読めなかったときは、残りが [`RETRY_MIN`] 以上あれば 1 回だけ送り直す。
async fn ask(prompt: &str, deadline: Instant) -> Result<(core::Answer, bool), ReadError> {
    for attempt in 0..2 {
        let (text, cut) = call_ai(prompt, deadline).await?;
        let a = core::parse_answer(&text);
        if a.understood {
            return Ok((a, cut));
        }
        tracing::warn!(
            attempt,
            answer_chars = text.chars().count(),
            broken = a.broken,
            truncated = cut,
            "fix_from_mtg: AI の答えを読めない"
        );
        let left = deadline.saturating_duration_since(Instant::now());
        if !cut || attempt > 0 || left < RETRY_MIN {
            return Err(ReadError(
                StatusCode::BAD_GATEWAY,
                if cut {
                    "fix_ai_cut_off"
                } else {
                    "fix_ai_bad_answer"
                },
            ));
        }
    }
    Err(ReadError(StatusCode::BAD_GATEWAY, "fix_ai_cut_off"))
}

fn strip_think(s: &str) -> String {
    let mut out = s.to_string();
    while let Some(a) = out.find("<think>") {
        match out[a..].find("</think>") {
            Some(b) => out.replace_range(a..a + b + "</think>".len(), ""),
            None => out.truncate(a),
        }
    }
    out
}

/// 試しで、AI の答えと確かめに使った材料を残す（MiniMax を呼ばずに確かめ直すため）。
#[cfg(test)]
static TRACE: LazyLock<StdMutex<Option<Value>>> = LazyLock::new(Default::default);

/// 1 件の MTG から修正案を作る（読むだけ。書かない）。
async fn make(
    service: &JobReadService,
    deal: &str,
    meeting: FixMeeting,
    deadline: Instant,
) -> Result<FixRunResponse, ReadError> {
    let started = Instant::now();
    let (rec, listing_read) =
        tokio::join!(read_recording(&meeting.uuid), read_listings(service, deal));
    let rec = rec?;
    let (mut shown, mut briefs, names, times) = listing_read?;
    let after = |id: &str| {
        let (created, since) = times.get(id).cloned().unwrap_or_default();
        changed_after(rec.start.as_deref(), created.as_deref(), since.as_deref())
    };
    for l in &mut shown {
        l.changed_after = after(&l.id);
    }
    for b in &mut briefs {
        b.changed_after = after(&b.listing_id);
    }
    if shown.is_empty() {
        return Err(ReadError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "no_listing_in_deal",
        ));
    }
    let cues = core::parse_vtt(&rec.vtt);
    if cues.is_empty() {
        return Err(ReadError(StatusCode::NOT_FOUND, "transcript_not_found"));
    }
    let sides = core::sides(&cues, &meeting.host, &rec.participants, &INTERNAL_DOMAINS);
    let aliases = core::aliases(&cues);
    let lines = core::transcript_lines(&cues, &sides, &aliases, &names);
    let masked: Vec<String> = cues.iter().map(|c| core::mask(&c.text, &names)).collect();
    let parts = core::split_lines(&lines, PART_CHARS);
    let n_parts = parts.len();
    let mut raws = Vec::new();
    let (mut truncated, mut broken) = (false, 0usize);
    // 分けた分は同時に呼ぶ（1 回が数分かかるので、順に呼ぶと全体の上限を超える）
    let before = CALLS.load(Ordering::SeqCst);
    let prompts: Vec<String> = parts
        .iter()
        .enumerate()
        .map(|(i, part)| {
            core::build_prompt(&shown, part, (n_parts > 1).then_some((i + 1, n_parts)))
        })
        .collect();
    let answers = futures::future::join_all(prompts.iter().map(|p| ask(p, deadline))).await;
    let calls = (CALLS.load(Ordering::SeqCst) - before) as u32;
    for answer in answers {
        let (a, cut) = answer?;
        truncated |= cut;
        broken += a.broken;
        raws.extend(a.raws);
    }
    let ng = crate::job_gen::handlers::load_ng_rules()
        .map_err(|e| tracing::warn!(error = %e, "fix_from_mtg: 使えない表現の決まりを読めない"))
        .ok();
    let FixChecked {
        proposals,
        considering,
        dropped,
    } = core::check(&raws, &cues, &masked, &sides, &shown, ng.as_ref());
    #[cfg(test)]
    {
        *TRACE.lock().expect("trace") = Some(json!({
            "raws": raws, "masked": masked, "sides": sides, "listings": shown,
        }));
    }
    tracing::info!(
        proposals = proposals.len(),
        considering = considering.len(),
        dropped = dropped.len(),
        calls,
        "fix_from_mtg: made"
    );
    Ok(FixRunResponse {
        deal_id: deal.into(),
        meeting,
        share_url: rec.share_url,
        recording_start: rec.start,
        utterances: cues.len() as u32,
        transcript_chars: cues.iter().map(|c| c.text.chars().count()).sum::<usize>() as u32,
        listings: briefs,
        ai: FixAi {
            calls,
            truncated,
            broken_lines: broken as u32,
            elapsed_ms: started.elapsed().as_millis() as u32,
            parts: n_parts as u32,
        },
        proposals,
        considering,
        dropped,
        made_at: now_jst(),
        cached: false,
    })
}

/// 人が OK にした直しを、求人の下書き（手で直した案）に渡せる形にする。保存も送信もしない。
async fn handoff(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    headers: HeaderMap,
    Json(body): Json<HandoffBody>,
) -> Result<Response, ReadError> {
    let email = allow(&state, &access, &session, &headers).await?;
    valid_id(&body.deal_id)?;
    valid_id(&body.listing_id)?;
    if body.changes.is_empty() || body.changes.len() > 40 {
        return Err(ReadError(StatusCode::BAD_REQUEST, "changes_invalid"));
    }
    let service = listings::service(&access)?;
    require_deal_access(&state, service, &body.deal_id, &email).await?;
    let deals_of = service
        .association_map("0-420", std::slice::from_ref(&body.listing_id), "deals")
        .await?;
    if !deals_of
        .get(&body.listing_id)
        .is_some_and(|d| d.contains(&body.deal_id))
    {
        return Err(ReadError(StatusCode::FORBIDDEN, "listing_not_in_deal"));
    }
    let meeting = deal_meetings(&body.deal_id)
        .await?
        .into_iter()
        .find(|m| m.uuid == body.meeting_uuid)
        .ok_or(ReadError(StatusCode::NOT_FOUND, "mtg_not_in_deal"))?;
    let record = service
        .batch(
            "0-420",
            std::slice::from_ref(&body.listing_id),
            &LISTING_PROPS,
        )
        .await?
        .pop()
        .ok_or(ReadError(StatusCode::NOT_FOUND, "listing_not_found"))?;
    let out = handoff_file(&record, &meeting, &body.changes, &email)?;
    Ok((
        [
            (header::CACHE_CONTROL, "private, no-store".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!(
                    "attachment; filename=\"fix-from-mtg-{}-{}.json\"",
                    body.listing_id, meeting.date
                ),
            ),
        ],
        Json(out),
    )
        .into_response())
}

fn handoff_file(
    record: &Record,
    meeting: &FixMeeting,
    changes: &[HandoffChange],
    email: &str,
) -> Result<Value, ReadError> {
    let (media, body, mut row): (&str, &str, BTreeMap<String, String>) =
        if let (Some(body), Some(_)) = (
            record.value("hrh_kyuujinhyou_honbun"),
            record.value("id_hrhakkaa"),
        ) {
            let parsed = super::hrh_copy::fields84(body);
            (
                "hrh",
                body,
                crate::job_gen::hrhacker::HRHACKER_COLUMNS
                    .iter()
                    .map(|c| (c.to_string(), parsed.get(c).cloned().unwrap_or_default()))
                    .collect(),
            )
        } else if let (Some(body), Some(_)) = (
            record.value("aw_kyuujinhyou_honbun"),
            record.value("id_airwork"),
        ) {
            let parsed: BTreeMap<&str, String> = crate::listing_airwork_check::parse_body(body)
                .into_iter()
                .collect();
            (
                "airwork",
                body,
                crate::listing_airwork_check::AIRWORK_COLUMNS
                    .iter()
                    .map(|c| (c.to_string(), parsed.get(c).cloned().unwrap_or_default()))
                    .collect(),
            )
        } else {
            return Err(ReadError(
                StatusCode::UNPROCESSABLE_ENTITY,
                "listing_body_missing",
            ));
        };
    // 同じ項目の直しは、送った順に重ねる。先の直しで直す元が変わって当てられないものは、黙って捨てずに返す
    let mut list: Vec<(String, String, String)> = Vec::new();
    let mut not_applied = Vec::new();
    for c in changes {
        let editable = media != "hrh" || core::editable_hrh_column(&c.field);
        let Some(now) = row.get(&c.field).filter(|_| editable).cloned() else {
            return Err(ReadError(StatusCode::BAD_REQUEST, "field_unknown"));
        };
        let i = match list.iter().position(|(f, ..)| *f == c.field) {
            Some(i) => i,
            None => {
                if now.trim() != c.before.trim() {
                    return Err(ReadError(StatusCode::CONFLICT, "listing_changed"));
                }
                // 画面の文と同じく、前後の空白を落とした文に当てる
                let now = now.trim().to_string();
                list.push((c.field.clone(), now.clone(), now));
                list.len() - 1
            }
        };
        match core::apply(&list[i].2, &c.replace_from, &c.replace_to) {
            Some(after) => list[i].2 = after,
            None => not_applied.push(json!({
                "field": c.field, "replace_from": c.replace_from, "replace_to": c.replace_to,
            })),
        }
    }
    if list.iter().all(|(_, before, after)| before == after) {
        return Err(ReadError(StatusCode::CONFLICT, "change_not_applicable"));
    }
    for (field, _, after) in &list {
        row.insert(field.clone(), after.clone());
    }
    let list: Vec<Value> = list
        .iter()
        .map(|(field, before, after)| json!({"field": field, "before": before, "after": after}))
        .collect();
    let fields: Vec<&str> = changes
        .iter()
        .map(|c| c.field.as_str())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    Ok(json!({
        "format": "fix-from-mtg/1",
        "note": "媒体・HubSpot には何も送っていません。求人の下書き（手で直した案）に渡すときは、受け取る画面が operation_id と base_revision を付けます。",
        "listing_id": record.id,
        "media": media,
        "base_body_hash": crate::job_gen::drafts::hash(body),
        "row": row,
        "reason": format!("MTG（{}「{}」）で決まったことから直す: {}", meeting.date, meeting.subject, fields.join("・")),
        "changes": list,
        "not_applied": not_applied,
        "meeting": {"uuid": meeting.uuid, "date": meeting.date, "subject": meeting.subject},
        "accepted_by": email,
        "accepted_at": now_jst(),
    }))
}
