//! 保留 (hold:中) の録画の取引を、人が管理画面で選ぶ (2026-12-14 ユーザー決定「保留の2件は人が選ぶ形にして」、
//! 選ぶ場所は「HR_HR の管理画面」)。
//!
//! 置き場所は状態シートのタブ `hrhr_hold_pick` (HR_HR だけが読み書きする。GAS は読まない)。
//! - 周回が録画を hold:中 にしたとき、録画の日時・件名・社外の参加者・理由を 1 行足す。
//! - 管理画面で候補の取引 (または「付けない」) を選ぶと、同じ行の pick 列に書く。
//! - 次の周回が、選んだ取引に結び付けて処理し (読むだけのときは `hrhr_dryrun` に出す)、反映した時刻と結果を書く。
//! - 人が選んだ録画 (「付けない」も) は、拾い直し (`worker/rescue.rs`) も自動の結び付けもしない。
//!   選ばれる前に別の手順で結び付いたときも、その結果を書いて一覧から「済み」にする。
//! - 読むだけのときは済みにせず、試した時刻 (dry_at) と結果だけを書く。選んだ内容は残り、書き込みに切り替わったら作る。
//! - 選んだ取引が会議IDの候補から外れていたら、未選択に戻して選び直せるようにする。
//! - 社外の参加者の名前は、保留にしてから 30 日で消す。
//!
//! 会議IDが表に無い hold:低 は候補が無いので対象外 (同日決定)。
//!
//! - `GET  /api/admin/deal-note/holds`: 保留の一覧 (直近 30 日)
//! - `GET  /api/admin/deal-note/holds/candidates?uuid=`: その録画の会議IDの候補の取引
//! - `POST /api/admin/deal-note/holds/pick` `{uuid, deal_id}`: 取引を選ぶ (`deal_id: null` は「付けない」)
//!
//! 管理者だけ (CRM と同じ会社の Google ログイン + 管理者)。**単一インスタンス前提** (worker と同じ)。
#![allow(clippy::result_large_err)]

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing;
use axum::{Extension, Json, Router};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::Mutex;
use tower_sessions::Session;
use ts_rs::TS;

use super::link::{self, Cand};
use super::sheet::{a1, Sheet};
use crate::crm::rbac::{self, CrmAccess};
use crate::AppState;

pub const TAB: &str = "hrhr_hold_pick";
pub const HEADERS: &[&str] = &[
    "uuid",
    "start_jst",
    "meeting_id",
    "host_email",
    "topic",
    "guests",
    "reason",
    "held_at",
    "pick",
    "pick_dealname",
    "picked_by",
    "picked_at",
    "applied_at",
    "result",
    "ai_fails",
    "dry_at",
];
const COLS: usize = 16;
/// pick 列の「付けない」
pub const PICK_NONE: &str = "none";
/// 一覧に出す期間 (保留にした日から)
const LIST_DAYS: i64 = 30;
/// 社外の参加者の名前を残す期間 (保留にした日から)
const GUEST_DAYS: i64 = 30;

/// タブの 1 行
#[derive(Debug, Clone, Default)]
pub struct HoldRow {
    /// シートの行番号
    pub row: usize,
    pub uuid: String,
    pub start_jst: String,
    pub meeting_id: String,
    pub host_email: String,
    pub topic: String,
    pub guests: String,
    pub reason: String,
    pub held_at: String,
    /// 選んだ取引ID。`none` は付けない。空は未選択
    pub pick: String,
    pub pick_dealname: String,
    pub picked_by: String,
    pub picked_at: String,
    pub applied_at: String,
    pub result: String,
    /// 選んだあとに AI の読み取りに失敗した回数 (選んだ録画は拾い直しに回らないので、ここで数える)
    pub ai_fails: i64,
    /// 読むだけのときに試した時刻。HubSpot には書いていないので、済みにはしない
    pub dry_at: String,
}

impl HoldRow {
    /// 人が選んだ (「付けない」も)。拾い直しも自動の結び付けもしない
    pub fn picked(&self) -> bool {
        !self.pick.is_empty()
    }

    /// 取引を選ばれていて、まだ反映していない
    pub fn waiting(&self) -> bool {
        self.picked() && self.pick != PICK_NONE && self.applied_at.is_empty()
    }

    /// 周回が処理する番か。読むだけのときは一度試したら、選び直されるまで試さない
    pub fn todo(&self, live: bool) -> bool {
        self.waiting() && (live || self.dry_at.is_empty())
    }

    /// 社外の参加者の名前を消す時期が来たか
    pub fn guests_expired(&self, now: DateTime<Utc>) -> bool {
        !self.guests.is_empty()
            && DateTime::parse_from_rfc3339(&self.held_at)
                .is_ok_and(|t| now.signed_duration_since(t).num_days() >= GUEST_DAYS)
    }
}

pub async fn read_rows(sheet: &Sheet) -> Result<Vec<HoldRow>, String> {
    let rows = sheet
        .read(TAB, COLS)
        .await
        .map_err(|e| format!("{TAB} を読めない {e:?}"))?;
    let mut seen = HashSet::new();
    Ok(rows
        .into_iter()
        .enumerate()
        // 同じ録画の行が 2 つあれば上の行だけを使う (選ぶ側と周回で同じ行を見る)
        .filter(|(_, r)| !r[0].is_empty() && seen.insert(r[0].clone()))
        .map(|(i, r)| HoldRow {
            row: i + 2,
            uuid: r[0].clone(),
            start_jst: r[1].clone(),
            meeting_id: r[2].clone(),
            host_email: r[3].clone(),
            topic: r[4].clone(),
            guests: r[5].clone(),
            reason: r[6].clone(),
            held_at: r[7].clone(),
            pick: r[8].trim().to_string(),
            pick_dealname: r[9].clone(),
            picked_by: r[10].clone(),
            picked_at: r[11].clone(),
            applied_at: r[12].clone(),
            result: r[13].clone(),
            ai_fails: r[14].trim().parse().unwrap_or(0),
            dry_at: r[15].clone(),
        })
        .collect())
}

/// 保留の行を足す (周回から)
pub async fn append_row(sheet: &Sheet, row: &HoldRow) -> Result<Option<usize>, String> {
    let v = vec![
        json!(row.uuid),
        json!(row.start_jst),
        json!(row.meeting_id),
        json!(row.host_email),
        json!(row.topic),
        json!(row.guests),
        json!(row.reason),
        json!(row.held_at),
    ];
    sheet
        .append(TAB, vec![v])
        .await
        .map_err(|e| format!("{TAB} に書けない {e:?}"))
}

/// 処理した時刻と結果を書く (周回・拾い直しから)。読むだけのときは済みにせず、試した時刻だけを残す
pub async fn mark_result(
    sheet: &Sheet,
    h: &mut HoldRow,
    live: bool,
    result: &str,
) -> Result<(), String> {
    let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let mut x = h.clone();
    x.result = result.into();
    if live {
        x.applied_at = now;
    } else {
        // 書き込みに切り替わったあとの失敗の回数は、0 から数える
        (x.dry_at, x.ai_fails) = (now, 0);
    }
    write_state(sheet, &x).await?;
    *h = x;
    Ok(())
}

/// 選んだ取引が候補から外れていたので、未選択に戻す (画面から選び直せる)
pub async fn reopen(sheet: &Sheet, h: &mut HoldRow) -> Result<(), String> {
    let x = HoldRow {
        pick: String::new(),
        pick_dealname: String::new(),
        picked_by: String::new(),
        picked_at: String::new(),
        applied_at: String::new(),
        result: format!(
            "前に選んだ「{}」は、この録画の会議IDの候補から外れていました。選び直してください。",
            h.pick_dealname
        ),
        ai_fails: 0,
        dry_at: String::new(),
        ..h.clone()
    };
    write_state(sheet, &x).await?;
    *h = x;
    Ok(())
}

/// 人が選ばないうちに済みになった行を、保留として一覧に戻す
pub async fn relist(sheet: &Sheet, h: &HoldRow, reason: &str) -> Result<(), String> {
    let x = HoldRow {
        reason: reason.into(),
        applied_at: String::new(),
        result: String::new(),
        dry_at: String::new(),
        ..h.clone()
    };
    write_state(sheet, &x).await?;
    sheet
        .update(vec![(
            a1(TAB, &format!("G{}", h.row)),
            vec![vec![json!(reason)]],
        )])
        .await
        .map_err(|e| format!("{TAB} に書けない {e:?}"))
}

/// 選んだ内容と処理の状態 (pick から dry_at まで) を書く
async fn write_state(sheet: &Sheet, h: &HoldRow) -> Result<(), String> {
    let r = h.row;
    sheet
        .update(vec![(
            a1(TAB, &format!("I{r}:P{r}")),
            vec![vec![
                json!(h.pick),
                json!(h.pick_dealname),
                json!(h.picked_by),
                json!(h.picked_at),
                json!(h.applied_at),
                json!(h.result),
                json!(h.ai_fails),
                json!(h.dry_at),
            ]],
        )])
        .await
        .map_err(|e| format!("{TAB} に書けない {e:?}"))
}

/// 社外の参加者の名前を消す
pub async fn clear_guests(sheet: &Sheet, rows: &[usize]) -> Result<(), String> {
    sheet
        .update(
            rows.iter()
                .map(|r| (a1(TAB, &format!("F{r}")), vec![vec![json!("")]]))
                .collect(),
        )
        .await
        .map_err(|e| format!("{TAB} に書けない {e:?}"))
}

/// AI の読み取りに失敗した回数を書く (周回から)
pub async fn save_ai_fails(sheet: &Sheet, row: usize, n: i64) -> Result<(), String> {
    sheet
        .update(vec![(a1(TAB, &format!("O{row}")), vec![vec![json!(n)]])])
        .await
        .map_err(|e| format!("{TAB} に書けない {e:?}"))
}

/// 結び付いた取引で処理した結果の状態を、シートと画面に出す文にする
pub fn result_text(status: &str, live: bool, picked: bool) -> String {
    let base = match status {
        "ok" if live => "メモを作成した".to_string(),
        "ok" | "ok(読むだけ)" => "読むだけ: メモを hrhr_dryrun に出した".to_string(),
        "already_has_note" => "取引にこの商談のメモがすでにあった".to_string(),
        "no_vtt" => "文字起こしが無いためメモを作らなかった".to_string(),
        "no_recording_files" => "Zoom の録画の詳細を取れなかった".to_string(),
        "note_write_review" => {
            "メモの送信結果を確かめられていない (状態シートの rec_queue を人が確かめる)".to_string()
        }
        "hold:out_of_pipeline" => "メモを書かないパイプラインの取引だった".to_string(),
        "hold:out_of_stage" => "メモを書かないステージの取引だった".to_string(),
        "hold:中" | "hold:低" => "保留のまま".to_string(),
        s if s.starts_with("skipped:") => format!("商談ではなかった ({})", &s[8..]),
        s => s.to_string(),
    };
    if picked {
        base
    } else {
        format!("選ぶ前に自動で処理した: {base}")
    }
}

/// 一時的な失敗・待ち (次の周回でもう一度やるので、まだ反映済みにしない)
pub fn transient(status: &str) -> bool {
    matches!(
        status,
        "stage1_failed"
            | "extract_failed"
            | "fetch_failed"
            | "error"
            | "processing"
            | "relink"
            | "note_check_wait"
            | "note_write_pending"
            | "note_write_review"
            | "ai_wait"
    )
}

/// 選んだ取引で結び付ける。候補から外れていれば保留にする (周回が未選択に戻す)。
/// `zmap` は読めた表だけを渡す (読めないときに外れたと見なさないため)
pub fn picked_link(
    meeting_id: &str,
    row: &HoldRow,
    zmap: &HashMap<String, Vec<Cand>>,
) -> link::LinkResult {
    match zmap
        .get(meeting_id)
        .and_then(|v| v.iter().find(|c| c.deal_id == row.pick))
    {
        Some(c) => link::LinkResult {
            deal_id: c.deal_id.clone(),
            dealname: c.dealname.clone(),
            pipeline_id: c.pipeline.clone(),
            dealstage: c.dealstage.clone(),
            zoom_id_check: "人が選んだ".into(),
            confidence: "高".into(),
            reason: format!("管理画面で {} が選んだ", row.picked_by),
            candidates: String::new(),
            strength: 3,
        },
        None => link::LinkResult {
            zoom_id_check: "選んだ取引が候補に無い".into(),
            confidence: "中".into(),
            reason: "管理画面で選んだ取引が、会議IDの候補から外れていた".into(),
            ..Default::default()
        },
    }
}

// ─── 管理画面の API ─────────────────────────────

/// 周回と管理画面で共有するもの (周回が起動したときだけ入る)
pub struct HoldApi {
    pub sheet: Arc<Sheet>,
    pub live: bool,
    /// 周回が最後に使った会議ID → 候補 (画面の候補と周回の結び付けをそろえる)
    zmap: Mutex<Arc<HashMap<String, Vec<Cand>>>>,
    zmap_at: Mutex<Option<Instant>>,
    /// 周回・拾い直しがいま処理している録画。この間は選べない。
    /// 周回は「タブを読む → 印を付ける」を、管理画面は「印を見る → 選んだ取引を書く」を、これを持ったまま行う
    pub working: Mutex<HashSet<String>>,
}

static API: OnceLock<Arc<HoldApi>> = OnceLock::new();

impl HoldApi {
    pub fn install(sheet: Arc<Sheet>, live: bool) -> Arc<HoldApi> {
        API.get_or_init(|| Arc::new(Self::new(sheet, live))).clone()
    }

    pub fn new(sheet: Arc<Sheet>, live: bool) -> Self {
        Self {
            sheet,
            live,
            zmap: Default::default(),
            zmap_at: Mutex::new(None),
            working: Default::default(),
        }
    }

    pub async fn cands_stale(&self) -> bool {
        self.zmap_at
            .lock()
            .await
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(3600))
    }

    pub async fn set_zmap(&self, zmap: &HashMap<String, Vec<Cand>>) {
        *self.zmap.lock().await = Arc::new(zmap.clone());
        *self.zmap_at.lock().await = Some(Instant::now());
    }

    async fn zmap(&self) -> Arc<HashMap<String, Vec<Cand>>> {
        self.zmap.lock().await.clone()
    }
}

#[derive(Clone)]
struct Ctx {
    access: CrmAccess,
    /// テストで差し替える。None なら周回が入れたもの
    api: Option<Arc<HoldApi>>,
}

impl Ctx {
    fn api(&self) -> Option<&Arc<HoldApi>> {
        self.api.as_ref().or_else(|| API.get())
    }
}

pub fn router(access: CrmAccess) -> Router<Arc<AppState>> {
    router_with(access, None)
}

pub(super) fn router_with(access: CrmAccess, api: Option<Arc<HoldApi>>) -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/admin/deal-note/holds", routing::get(list))
        .route(
            "/api/admin/deal-note/holds/candidates",
            routing::get(candidates),
        )
        .route("/api/admin/deal-note/holds/pick", routing::post(pick))
        .layer(Extension(Arc::new(Ctx { access, api })))
}

fn err(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({ "error": code, "message": message }))).into_response()
}

async fn admin_email(
    session: &Session,
    state: &Arc<AppState>,
    ctx: &Ctx,
) -> Result<String, Response> {
    let p = rbac::authorize(session, state, &ctx.access, None)
        .await
        .map_err(IntoResponse::into_response)?;
    if !p.role.is_some_and(|r| r.is_admin()) {
        return Err(err(
            StatusCode::FORBIDDEN,
            "forbidden",
            "管理者だけが使えます",
        ));
    }
    Ok(p.email.unwrap_or_default())
}

#[derive(Serialize, TS)]
pub struct DealNoteHold {
    pub uuid: String,
    /// 録画の開始 (日本時間 "YYYY-MM-DD HH:MM" など、状態シートのまま)
    pub start_jst: String,
    pub host_email: String,
    pub topic: String,
    /// 社外の参加者の表示名 (「、」区切り)
    pub guests: String,
    /// 保留にした理由
    pub reason: String,
    pub held_at: String,
    /// 選んだ取引ID。`none` は付けない。空は未選択
    pub pick: String,
    pub pick_dealname: String,
    pub picked_by: String,
    pub picked_at: String,
    /// 周回が反映した時刻 (空は未反映)
    pub applied_at: String,
    /// 読むだけの設定のときに試した時刻 (空は試していない)。HubSpot には書いていない
    pub dry_at: String,
    /// 反映の結果・試した結果・未選択に戻した理由 (平易な文)
    pub result: String,
}

#[derive(Serialize, TS)]
pub struct DealNoteHolds {
    /// 商談メモの周回が動いているか (動いていなければ一覧は出せない)
    pub configured: bool,
    /// HubSpot に書く設定か (false は読むだけ)
    pub live: bool,
    /// HubSpot の取引ページへのリンク用
    pub portal_id: String,
    pub rows: Vec<DealNoteHold>,
}

async fn list(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
) -> Response {
    if let Err(r) = admin_email(&session, &state, &ctx).await {
        return r;
    }
    let portal_id = crate::hubspot::deep_link::hubspot_portal_id();
    let Some(api) = ctx.api() else {
        return Json(DealNoteHolds {
            configured: false,
            live: false,
            portal_id,
            rows: Vec::new(),
        })
        .into_response();
    };
    let rows = match read_rows(&api.sheet).await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("deal note holds: {e}");
            return err(
                StatusCode::SERVICE_UNAVAILABLE,
                "sheet_unavailable",
                "状態シートを読めませんでした。少し待ってからもう一度開いてください。",
            );
        }
    };
    let since = (Utc::now() - chrono::Duration::days(LIST_DAYS))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let mut out: Vec<DealNoteHold> = rows
        .into_iter()
        .filter(|r| r.applied_at.is_empty() || r.held_at.as_str() >= since.as_str())
        .map(|r| DealNoteHold {
            uuid: r.uuid,
            start_jst: r.start_jst,
            host_email: r.host_email,
            topic: r.topic,
            guests: r.guests,
            reason: r.reason,
            held_at: r.held_at,
            pick: r.pick,
            pick_dealname: r.pick_dealname,
            picked_by: r.picked_by,
            picked_at: r.picked_at,
            applied_at: r.applied_at,
            dry_at: r.dry_at,
            result: r.result,
        })
        .collect();
    out.sort_by(|a, b| b.start_jst.cmp(&a.start_jst));
    Json(DealNoteHolds {
        configured: true,
        live: api.live,
        portal_id,
        rows: out,
    })
    .into_response()
}

#[derive(Serialize, TS)]
pub struct DealNoteCand {
    pub deal_id: String,
    pub dealname: String,
    /// 取引の商談日 (mapping のまま)
    pub meeting_date: String,
    /// 商談の予定時刻 (自由記述)
    pub jikan: String,
    /// 案内メールの宛名
    pub mail_persons: Vec<String>,
    /// 録画の日との差 (日)。商談日が読めなければ null
    pub day_diff: Option<i32>,
}

#[derive(Serialize, TS)]
pub struct DealNoteHoldCandidates {
    pub uuid: String,
    pub cands: Vec<DealNoteCand>,
}

#[derive(Deserialize)]
struct UuidQuery {
    uuid: String,
}

fn day_diff(meeting_date: &str, rec_day: &str) -> Option<i32> {
    let a = NaiveDate::parse_from_str(&link::day_of(meeting_date)?, "%Y-%m-%d").ok()?;
    let b = NaiveDate::parse_from_str(rec_day, "%Y-%m-%d").ok()?;
    Some((a - b).num_days() as i32)
}

/// 会議IDの候補を、録画の日に近い順 (同じ差なら新しい商談日から) に並べる
pub fn sorted_cands(cands: &[Cand], start_jst: &str) -> Vec<DealNoteCand> {
    let rec_day = link::day_of(start_jst).unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    let mut v: Vec<DealNoteCand> = cands
        .iter()
        .filter(|c| seen.insert(c.deal_id.clone()))
        .map(|c| DealNoteCand {
            deal_id: c.deal_id.clone(),
            dealname: c.dealname.clone(),
            meeting_date: c.meeting_date.clone(),
            jikan: c.jikan.clone(),
            mail_persons: c.mail_persons.clone(),
            day_diff: day_diff(&c.meeting_date, &rec_day),
        })
        .collect();
    v.sort_by(|a, b| {
        let ka = a.day_diff.map(|d| d.abs()).unwrap_or(i32::MAX);
        let kb = b.day_diff.map(|d| d.abs()).unwrap_or(i32::MAX);
        ka.cmp(&kb)
            .then_with(|| b.meeting_date.cmp(&a.meeting_date))
    });
    v
}

async fn find_row(api: &HoldApi, uuid: &str) -> Result<Option<HoldRow>, Response> {
    match read_rows(&api.sheet).await {
        Ok(rows) => Ok(rows.into_iter().find(|r| r.uuid == uuid)),
        Err(e) => {
            tracing::warn!("deal note holds: {e}");
            Err(err(
                StatusCode::SERVICE_UNAVAILABLE,
                "sheet_unavailable",
                "状態シートを読めませんでした。少し待ってからもう一度お試しください。",
            ))
        }
    }
}

fn not_running() -> Response {
    err(
        StatusCode::NOT_FOUND,
        "deal_note_not_running",
        "商談メモの周回が動いていません",
    )
}

fn not_found() -> Response {
    err(
        StatusCode::NOT_FOUND,
        "hold_not_found",
        "この録画は保留の一覧にありません",
    )
}

async fn candidates(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Query(q): Query<UuidQuery>,
) -> Response {
    if let Err(r) = admin_email(&session, &state, &ctx).await {
        return r;
    }
    let Some(api) = ctx.api() else {
        return not_running();
    };
    let row = match find_row(api, &q.uuid).await {
        Ok(Some(r)) => r,
        Ok(None) => return not_found(),
        Err(r) => return r,
    };
    let zmap = api.zmap().await;
    let cands = zmap
        .get(&row.meeting_id)
        .map(|v| sorted_cands(v, &row.start_jst))
        .unwrap_or_default();
    Json(DealNoteHoldCandidates {
        uuid: row.uuid,
        cands,
    })
    .into_response()
}

#[derive(Deserialize)]
struct PickBody {
    uuid: String,
    /// null は「付けない」
    deal_id: Option<String>,
}

fn fetch_request(headers: &HeaderMap) -> bool {
    headers
        .get("x-requested-with")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.trim()
                .eq_ignore_ascii_case(crate::CSRF_REQUESTED_WITH_VALUE)
        })
}

async fn pick(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    request: axum::extract::Request,
) -> Response {
    if !fetch_request(request.headers()) || crate::check_csrf(&request).is_err() {
        return err(
            StatusCode::FORBIDDEN,
            "csrf",
            "書き込みの確認に失敗しました",
        );
    }
    let me = match admin_email(&session, &state, &ctx).await {
        Ok(e) => e,
        Err(r) => return r,
    };
    let Ok(bytes) = axum::body::to_bytes(request.into_body(), 16 * 1024).await else {
        return err(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "送った内容を読めません",
        );
    };
    let Ok(body) = serde_json::from_slice::<PickBody>(&bytes) else {
        return err(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "送った内容を読めません",
        );
    };
    let Some(api) = ctx.api() else {
        return not_running();
    };
    // 書き終えるまで持つ (この間に周回・拾い直しが同じ録画を始めない)
    let working = api.working.lock().await;
    if working.contains(&body.uuid) {
        return err(
            StatusCode::CONFLICT,
            "processing",
            "この録画はいま自動で処理しています。数分待ってから、一覧を開き直してください。",
        );
    }
    let row = match find_row(api, &body.uuid).await {
        Ok(Some(r)) => r,
        Ok(None) => return not_found(),
        Err(r) => return r,
    };
    if !row.applied_at.is_empty() {
        return err(
            StatusCode::CONFLICT,
            "already_applied",
            "この録画はもう反映済みです。選び直せません。",
        );
    }
    // 送信の結果を確かめている録画に別の取引を選ばせない
    if api.live {
        match api.sheet.note_reservations().await {
            Ok(m) if !m.contains_key(&row.uuid) => {}
            Ok(_) => {
                return err(
                    StatusCode::CONFLICT,
                    "note_sending",
                    "この録画のメモは送信の結果を確かめています。しばらく待ってから、一覧を開き直してください。",
                )
            }
            Err(e) => {
                tracing::warn!(error = ?e, "deal note holds: 送信の予約を読めない");
                return err(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "sheet_unavailable",
                    "状態シートを読めませんでした。少し待ってからもう一度お試しください。",
                );
            }
        }
    }
    let (pick, dealname) = match body.deal_id.as_deref().map(str::trim) {
        None | Some("") => (PICK_NONE.to_string(), String::new()),
        Some(id) => {
            let zmap = api.zmap().await;
            match zmap
                .get(&row.meeting_id)
                .and_then(|v| v.iter().find(|c| c.deal_id == id))
            {
                Some(c) => (c.deal_id.clone(), c.dealname.clone()),
                None => {
                    return err(
                        StatusCode::BAD_REQUEST,
                        "not_candidate",
                        "その取引はこの録画の会議IDの候補にありません",
                    )
                }
            }
        }
    };
    let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    // 前に試した結果と失敗の回数は消し、選び直した取引で初めからやる
    let next = HoldRow {
        pick: pick.clone(),
        pick_dealname: dealname.clone(),
        picked_by: me.clone(),
        picked_at: now.clone(),
        result: String::new(),
        ai_fails: 0,
        dry_at: String::new(),
        ..row.clone()
    };
    if let Err(e) = write_state(&api.sheet, &next).await {
        tracing::warn!("deal note holds: {e}");
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "sheet_unavailable",
            "状態シートに書けませんでした。少し待ってからもう一度お試しください。",
        );
    }
    drop(working);
    // タブには最後に選んだ人と時刻だけが残る。選び直しの前の分も含めて、操作の記録に 1 件ずつ残す
    crate::audit::record_event(
        &state.audit,
        &session,
        "deal_note_hold_pick",
        "recording",
        &row.uuid,
        &json!({ "pick": pick, "before": row.pick }).to_string(),
    )
    .await;
    Json(json!({ "uuid": row.uuid, "pick": pick, "pick_dealname": dealname, "picked_by": me, "picked_at": now }))
        .into_response()
}
