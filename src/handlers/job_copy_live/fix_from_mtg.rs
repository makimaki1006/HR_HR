//! MTG の文字起こしから、求人の修正案を出す画面 `/app/fix-from-mtg` の API（まずテスターだけ）。
//!
//! 1. `GET /api/fix-from-mtg/meetings?deal=` 取引の録画 MTG の一覧（コンサルKPI のシート `CS_MTG`）。
//! 2. `POST /api/fix-from-mtg/run` 選んだ MTG の文字起こしを Zoom から取り、取引の求人の文と一緒に MiniMax に渡し、
//!    「求人のこの項目を、こう直す」を発言の引用つきで受け取る。答えはコードで確かめる（`fix_from_mtg_core`）。
//! 3. `POST /api/fix-from-mtg/handoff` 人が OK にした直しを、求人の下書き（手で直した案）に渡せる形の JSON にする。
//!
//! 決まり:
//! - 求人・HubSpot・媒体には書かない。下書きの形を返すだけで、保存もしない。
//! - AI に渡す前に、応募者の氏名（取引の求人の応募から読む）・電話・メールを伏せ、話し手の名前は「話者A」などにする。
//! - MiniMax は MTG 1 件につき 1 回（長い文字起こしは分けた数だけ）。同じ MTG の結果は 30 分覚える。
//! - 見られるのは案件管理の認可を通ったテスターだけ。
#[path = "fix_from_mtg_core.rs"]
mod core;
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

const LISTING_PROPS: [&str; 8] = [
    "hs_name",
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
const CALL_TIMEOUT: Duration = Duration::from_secs(420);
const RUN_TIMEOUT: Duration = Duration::from_secs(600);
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

pub use self::core::{Decision, FixConsidering, FixDropped, FixProposal, FixQuote, FixState, Side};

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
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HandoffChange {
    field: String,
    before: String,
    after: String,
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
}

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/fix-from-mtg/meetings", get(meetings))
        .route("/api/fix-from-mtg/run", post(run))
        .route("/api/fix-from-mtg/handoff", post(handoff))
        .layer(DefaultBodyLimit::max(512 * 1024))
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

fn no_store(v: impl Serialize) -> Response {
    ([(header::CACHE_CONTROL, "private, no-store")], Json(v)).into_response()
}

async fn deal_meetings(deal: &str) -> Result<Vec<FixMeeting>, ReadError> {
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
    allow(&state, &access, &session, &headers).await?;
    valid_id(&body.deal_id)?;
    let service = listings::service(&access)?;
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
    let out = tokio::time::timeout(RUN_TIMEOUT, make(service, &body.deal_id, meeting))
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
    cache.insert(key, (Instant::now(), out.clone()));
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

/// 取引の求人（AI に見せる分と、画面に出す一覧）と、応募者の氏名。
async fn read_listings(
    service: &JobReadService,
    deal: &str,
) -> Result<(Vec<ListingText>, Vec<FixListingBrief>, Vec<String>), ReadError> {
    let ids = service.all_associations("deals", deal, "0-420").await?;
    let records = service.batch("0-420", &ids, &LISTING_PROPS).await?;
    let mut rows: Vec<(u8, ListingText)> = Vec::new();
    for r in &records {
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
    Ok((shown, briefs, names))
}

/// MiniMax を 1 回呼ぶ（混雑・通信の失敗は 1 回だけ送り直す。送り直しも回数に数える）。
/// 戻り値は (答え, 途中で切れたか)。
async fn call_ai(prompt: &str) -> Result<(String, bool), ReadError> {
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
        .timeout(CALL_TIMEOUT)
        .build()
        .map_err(|_| ReadError(StatusCode::INTERNAL_SERVER_ERROR, "http_client"))?;
    let body = json!({"model": model, "temperature": 0, "max_tokens": MAX_TOKENS,
        "reasoning_effort": "high", "messages": [{"role": "user", "content": prompt}]});
    for attempt in 0..2u64 {
        if CALLS.load(Ordering::SeqCst) >= CALL_LIMIT.load(Ordering::SeqCst) {
            return Err(ReadError(StatusCode::TOO_MANY_REQUESTS, "fix_ai_limit"));
        }
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
        CALLS.fetch_add(1, Ordering::SeqCst);
        let t0 = Instant::now();
        let r = http
            .post(format!("{BASE_URL}/chat/completions"))
            .bearer_auth(&key)
            .json(&body)
            .send()
            .await;
        let r = match r {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %e.without_url(), "fix_from_mtg: MiniMax に送れない");
                continue;
            }
        };
        let st = r.status().as_u16();
        if !r.status().is_success() {
            tracing::warn!(status = st, "fix_from_mtg: MiniMax が失敗");
            if matches!(st, 429 | 500 | 502 | 503 | 504) {
                continue;
            }
            return Err(ReadError(StatusCode::BAD_GATEWAY, "fix_ai_failed"));
        }
        let Ok(v) = r.json::<Value>().await else {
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

/// 1 件の MTG から修正案を作る（読むだけ。書かない）。
async fn make(
    service: &JobReadService,
    deal: &str,
    meeting: FixMeeting,
) -> Result<FixRunResponse, ReadError> {
    let started = Instant::now();
    let (rec, listing_read) =
        tokio::join!(read_recording(&meeting.uuid), read_listings(service, deal));
    let rec = rec?;
    let (shown, briefs, names) = listing_read?;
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
    let answers = futures::future::join_all(prompts.iter().map(|p| call_ai(p))).await;
    let calls = (CALLS.load(Ordering::SeqCst) - before) as u32;
    for answer in answers {
        let (text, cut) = answer?;
        truncated |= cut;
        let (r, b) = core::parse_answer(&text);
        broken += b;
        raws.extend(r);
    }
    let ng = crate::job_gen::handlers::load_ng_rules()
        .map_err(|e| tracing::warn!(error = %e, "fix_from_mtg: 使えない表現の決まりを読めない"))
        .ok();
    let FixChecked {
        proposals,
        considering,
        dropped,
    } = core::check(&raws, &cues, &masked, &sides, &shown, ng.as_ref());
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
    let mut list = Vec::new();
    for c in changes {
        let editable = media != "hrh" || core::editable_hrh_column(&c.field);
        let Some(now) = row.get(&c.field).filter(|_| editable) else {
            return Err(ReadError(StatusCode::BAD_REQUEST, "field_unknown"));
        };
        if now.trim() != c.before.trim() {
            return Err(ReadError(StatusCode::CONFLICT, "listing_changed"));
        }
        list.push(json!({"field": c.field, "before": now, "after": c.after}));
        row.insert(c.field.clone(), c.after.clone());
    }
    let fields: Vec<&str> = changes.iter().map(|c| c.field.as_str()).collect();
    Ok(json!({
        "format": "fix-from-mtg/1",
        "note": "媒体・HubSpot には何も送っていません。求人の下書き（手で直した案）に渡すときは、受け取る画面が operation_id と base_revision を付けます。",
        "listing_id": record.id,
        "media": media,
        "base_body_hash": crate::job_gen::drafts::hash(body),
        "row": row,
        "reason": format!("MTG（{}「{}」）で決まったことから直す: {}", meeting.date, meeting.subject, fields.join("・")),
        "changes": list,
        "meeting": {"uuid": meeting.uuid, "date": meeting.date, "subject": meeting.subject},
        "accepted_by": email,
        "accepted_at": now_jst(),
    }))
}
