//! 録画を借りる画面の API。**オーナーだけ** (`routes` と同じ確かめ)。スイッチが切なら、消す 2 つのほかは、
//! 何も読まない・変えない。
//!
//! - `GET /api/flow/practice/recordings?deal_id=`: 借りている録画・言葉の一覧・段ごとの進み
//! - `POST /api/flow/practice/recordings`: 元の取引と録画の番号を登録し、言葉を集める
//! - `POST .../words`: 言葉を足す・外す・戻す
//! - `POST .../read`: 1 本の文字起こしを読み、置き換えた文だけを残す
//! - `GET .../text?deal_id=&part=`: 置き換えた文 (元の文を返す口は無い)
//! - `POST .../ok`: 通して読んだ文に OK を付ける・外す
//! - `POST .../make`: OK の付いた文から、商談メモか議事を裏で作る
//! - `POST .../note`: 作った商談メモを、門を通して練習の取引に付ける
//! - `POST .../clear`: 置き換えた文と作ったものを消す (言葉の一覧は残す)
//! - `POST .../forget`: 言葉の一覧も含めて全部消す
//!
//! 消す 2 つは、スイッチが切でも、練習の一覧に無い取引でも使える (消し残しを作らないため)

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::{Query, Request, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{routing, Extension, Json, Router};
use serde::{Deserialize, Serialize};
use tower_sessions::Session;
use ts_rs::TS;

use super::gate::Gate;
use super::recording::{self, MakeState, Part, Rec};
use super::routes::{boss, err, write, Ctx, UNAVAILABLE};
use super::words::{self, Word};
use super::{store, MARK};
use crate::audit::AuditDb;
use crate::deal_note::zoom::Zoom;
use crate::AppState;

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/api/flow/practice/recordings",
            routing::get(get).merge(routing::post(register)),
        )
        .route(
            "/api/flow/practice/recordings/words",
            routing::post(edit_words),
        )
        .route("/api/flow/practice/recordings/read", routing::post(read))
        .route("/api/flow/practice/recordings/text", routing::get(text))
        .route("/api/flow/practice/recordings/ok", routing::post(ok))
        .route("/api/flow/practice/recordings/make", routing::post(make))
        .route("/api/flow/practice/recordings/note", routing::post(note))
        .route("/api/flow/practice/recordings/clear", routing::post(clear))
        .route(
            "/api/flow/practice/recordings/forget",
            routing::post(forget),
        )
}

/// 練習の取引 1 件が借りている録画
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
pub struct FlowPracticeRecordings {
    pub deal_id: String,
    /// 元の取引の番号。まだ登録していなければ空
    pub source_deal: String,
    pub words: Vec<Word>,
    /// 機械では探せない言葉 (短すぎるなど) と出どころ。人が見る
    pub short: Vec<String>,
    /// 集めるときに読めなかったもの
    pub notes: Vec<String>,
    /// 段の順。登録していない段も入る
    pub parts: Vec<FlowPracticeRecording>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct FlowPracticeRecording {
    pub part: Part,
    pub label: String,
    /// 録画の番号。登録していなければ空
    pub uuid: String,
    pub starts_at: String,
    /// 置き換えた文の字数。まだ読んでいなければ 0
    pub chars: usize,
    pub read_at: String,
    /// OK が今の文に付いている
    pub ok: bool,
    pub ok_by: String,
    pub ok_at: String,
    /// 作ったもの。まだなら None
    pub made: Option<FlowPracticeMade>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct FlowPracticeMade {
    pub state: MakeState,
    pub at: String,
    pub error: String,
    pub lines: Vec<String>,
    /// 作った後に文が変わった (作り直しが要る)
    pub old: bool,
}

/// 置き換えた文
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct FlowPracticeText {
    pub text: String,
    /// OK を押すときに送り返す
    pub hash: String,
    /// 「〇〇さん」の形で残っている名前の候補
    pub hints: Vec<String>,
}

pub(super) fn export_ts(cfg: &ts_rs::Config) {
    FlowPracticeRecordings::export_all(cfg).expect("FlowPracticeRecordings");
    FlowPracticeText::export_all(cfg).expect("FlowPracticeText");
}

fn refuse(message: &str) -> Response {
    err(StatusCode::UNPROCESSABLE_ENTITY, "refused", message)
}

/// スイッチが入っていて、練習の一覧にある取引か
#[allow(clippy::result_large_err)]
async fn listed(ctx: &Ctx, audit: &AuditDb, deal: &str) -> Result<(), Response> {
    if !(ctx.env)().on {
        return Err(refuse("練習のスイッチが切れています"));
    }
    match super::any_listed(&(ctx.env)(), audit, &[deal]).await {
        Ok(true) => Ok(()),
        Ok(false) => Err(refuse("練習の一覧に無い取引です")),
        Err(_) => Err(err(
            UNAVAILABLE,
            "unavailable",
            "練習の一覧を読めませんでした",
        )),
    }
}

async fn view(audit: &AuditDb, deal: &str) -> Response {
    match view_of(audit, deal).await {
        Ok(v) => ([(header::CACHE_CONTROL, "no-store")], Json(v)).into_response(),
        Err(_) => err(
            UNAVAILABLE,
            "unavailable",
            "録画の記録を読めませんでした。画面を開き直してください",
        ),
    }
}

async fn view_of(audit: &AuditDb, deal: &str) -> Result<FlowPracticeRecordings, String> {
    let b = recording::load(audit, deal).await?;
    let mut v = FlowPracticeRecordings {
        deal_id: deal.into(),
        ..Default::default()
    };
    for part in Part::ALL {
        let rec = b.as_ref().and_then(|b| b.recs.get(&part));
        let t = recording::load_text(audit, deal, part).await?;
        let now = t.as_ref().map(|t| recording::hash(&t.text));
        let made = recording::load_made(audit, deal, part).await?;
        v.parts.push(FlowPracticeRecording {
            part,
            label: part.label().into(),
            uuid: rec.map_or(String::new(), |r| r.uuid.clone()),
            starts_at: rec.map_or(String::new(), |r| r.starts_at.clone()),
            chars: t.as_ref().map_or(0, |t| t.text.chars().count()),
            read_at: t.as_ref().map_or(String::new(), |t| t.read_at.clone()),
            ok: t.as_ref().is_some_and(|t| t.is_ok()),
            ok_by: t.as_ref().map_or(String::new(), |t| t.ok_by.clone()),
            ok_at: t.as_ref().map_or(String::new(), |t| t.ok_at.clone()),
            made: made.map(|m| FlowPracticeMade {
                old: m.state == MakeState::Done && Some(&m.text_hash) != now.as_ref(),
                state: m.state,
                at: m.at,
                error: m.error,
                lines: m.lines,
            }),
        });
    }
    if let Some(b) = b {
        (v.source_deal, v.words, v.notes) = (b.source_deal, b.words, b.notes);
        v.short = b.short;
    }
    Ok(v)
}

/// 変えた後の全体か、できなかった理由
async fn after(r: Result<(), String>, audit: &AuditDb, deal: &str) -> Response {
    match r {
        Ok(()) => view(audit, deal).await,
        Err(m) => refuse(&m),
    }
}

#[derive(Deserialize)]
struct DealQuery {
    deal_id: String,
}

async fn get(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Query(q): Query<DealQuery>,
) -> Response {
    let (_, audit) = match boss(&session, &state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    match listed(&ctx, &audit, &q.deal_id).await {
        Ok(()) => view(&audit, &q.deal_id).await,
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct RecBody {
    part: Part,
    uuid: String,
    starts_at: String,
}

#[derive(Deserialize)]
struct RegisterBody {
    deal_id: String,
    source_deal: String,
    recs: Vec<RecBody>,
}

/// 登録の中身の誤り
fn recs_of(b: &RegisterBody) -> Result<BTreeMap<Part, Rec>, &'static str> {
    let source = b.source_deal.trim();
    if source.is_empty() || !source.bytes().all(|c| c.is_ascii_digit()) {
        return Err("元の取引の番号は、数字だけで入れてください");
    }
    if source == b.deal_id {
        return Err("元の取引と練習の取引が同じです");
    }
    let mut out = BTreeMap::new();
    for r in &b.recs {
        let uuid = r.uuid.trim();
        if uuid.is_empty() {
            continue;
        }
        let good = |c: u8| c.is_ascii_alphanumeric() || b"+/=-_".contains(&c);
        if uuid.len() > 64 || !uuid.bytes().all(good) {
            return Err("録画の番号の形が違います");
        }
        let at = r.starts_at.trim();
        if chrono::NaiveDateTime::parse_from_str(at, "%Y-%m-%dT%H:%M").is_err() {
            return Err("練習での日時を入れてください");
        }
        out.insert(
            r.part,
            Rec {
                uuid: uuid.into(),
                starts_at: at.into(),
            },
        );
    }
    if out.is_empty() {
        return Err("録画の番号を 1 つ以上入れてください");
    }
    Ok(out)
}

async fn register(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    request: Request,
) -> Response {
    let (email, audit, b) = match write::<RegisterBody>(&session, &state, &ctx, request).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = listed(&ctx, &audit, &b.deal_id).await {
        return r;
    }
    let recs = match recs_of(&b) {
        Ok(v) => v,
        Err(m) => return refuse(m),
    };
    let source = b.source_deal.trim();
    match store::load(&audit).await {
        Ok(s) if s.deals.iter().all(|d| d.id != source) => {}
        Ok(_) => return refuse("元の取引が練習の一覧に入っています。一覧から外してください"),
        Err(_) => return refuse("練習の一覧を読めませんでした"),
    }
    let env = (ctx.env)();
    let name = match Gate::with_env(&state, env.clone())
        .practice_deal(&b.deal_id)
        .await
    {
        Ok((n, _)) => n,
        Err(e) => return refuse(&e.0),
    };
    let company = name.replace(MARK, " ");
    let company = company.split_whitespace().next().unwrap_or("");
    if !words::usable(company) {
        return refuse("練習の取引の名前から、会社名を読めません");
    }
    let (Some(hs), Some(zoom)) = (state.crm_hubspot(), Zoom::from_env()) else {
        return refuse("HubSpot か Zoom の鍵がありません");
    };
    let r = match recording::collect(&hs, &zoom, &env, source, company, recs).await {
        Ok(v) => {
            // 集めている間に一覧から外されていれば、残さない
            if let Err(r) = listed(&ctx, &audit, &b.deal_id).await {
                return r;
            }
            recording::save_borrow(&audit, &b.deal_id, v, &email).await
        }
        Err(e) => Err(e),
    };
    after(r, &audit, &b.deal_id).await
}

#[derive(Deserialize)]
struct WordsBody {
    deal_id: String,
    from: String,
    /// 足すときの置き換え先 (空なら「（伏せた言葉）」)
    #[serde(default)]
    to: String,
    /// 一覧の言葉を外す・戻す。無ければ足す
    off: Option<bool>,
}

async fn edit_words(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    request: Request,
) -> Response {
    let (email, audit, b) = match write::<WordsBody>(&session, &state, &ctx, request).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = listed(&ctx, &audit, &b.deal_id).await {
        return r;
    }
    let (add, off) = match b.off {
        None => (Some((b.from.as_str(), b.to.as_str())), None),
        Some(v) => (None, Some((b.from.as_str(), v))),
    };
    let r = recording::edit_words(&audit, &b.deal_id, add, off, &email).await;
    after(r, &audit, &b.deal_id).await
}

#[derive(Deserialize)]
struct PartBody {
    deal_id: String,
    part: Part,
}

async fn read(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    request: Request,
) -> Response {
    let (email, audit, b) = match write::<PartBody>(&session, &state, &ctx, request).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = listed(&ctx, &audit, &b.deal_id).await {
        return r;
    }
    let Some(zoom) = Zoom::from_env() else {
        return refuse("Zoom の鍵がありません");
    };
    let r = recording::read_part(&audit, &zoom, &(ctx.env)(), &b.deal_id, b.part, &email).await;
    after(r.map(|_| ()), &audit, &b.deal_id).await
}

async fn text(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Query(q): Query<PartBody>,
) -> Response {
    let (_, audit) = match boss(&session, &state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = listed(&ctx, &audit, &q.deal_id).await {
        return r;
    }
    match recording::load_text(&audit, &q.deal_id, q.part).await {
        Ok(Some(m)) => (
            [(header::CACHE_CONTROL, "no-store")],
            Json(FlowPracticeText {
                hash: recording::hash(&m.text),
                hints: words::name_hints(&m.text),
                text: m.text,
            }),
        )
            .into_response(),
        Ok(None) => refuse("まだ文字起こしを読んでいません"),
        Err(_) => err(UNAVAILABLE, "unavailable", "文を読めませんでした"),
    }
}

#[derive(Deserialize)]
struct OkBody {
    deal_id: String,
    part: Part,
    #[serde(default)]
    hash: String,
    ok: bool,
}

async fn ok(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    request: Request,
) -> Response {
    let (email, audit, b) = match write::<OkBody>(&session, &state, &ctx, request).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = listed(&ctx, &audit, &b.deal_id).await {
        return r;
    }
    let r = recording::set_ok(&audit, &b.deal_id, b.part, &b.hash, b.ok, &email).await;
    after(r, &audit, &b.deal_id).await
}

async fn make(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    request: Request,
) -> Response {
    let (email, audit, b) = match write::<PartBody>(&session, &state, &ctx, request).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = listed(&ctx, &audit, &b.deal_id).await {
        return r;
    }
    let Some(mm) = recording::minimax() else {
        return refuse("AI の鍵がありません");
    };
    let r = recording::start(&audit, &b.deal_id, b.part, &email).await;
    if r.is_ok() {
        let (a, deal) = (audit.clone(), b.deal_id.clone());
        tokio::spawn(async move { recording::make(&a, &mm, &deal, b.part, &email).await });
    }
    after(r, &audit, &b.deal_id).await
}

async fn note(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    request: Request,
) -> Response {
    let (email, audit, b) = match write::<DealQuery>(&session, &state, &ctx, request).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = listed(&ctx, &audit, &b.deal_id).await {
        return r;
    }
    let (name, act) = match recording::note_act(&audit, &b.deal_id).await {
        Ok(v) => v,
        Err(m) => return refuse(&m),
    };
    match Gate::with_env(&state, (ctx.env)())
        .run(&b.deal_id, &name, act, &email)
        .await
    {
        // 前に付けていればその結果が返る。結果は実行の記録に出る
        Ok(r) => ([(header::CACHE_CONTROL, "no-store")], Json(r)).into_response(),
        Err(e) => refuse(&e.0),
    }
}

async fn clear(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    request: Request,
) -> Response {
    wipe(false, state, ctx, session, request).await
}

async fn forget(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    request: Request,
) -> Response {
    wipe(true, state, ctx, session, request).await
}

/// 消すだけ。返すのは番号だけで、残っているものの中身は返さない
async fn wipe(
    all: bool,
    state: Arc<AppState>,
    ctx: Arc<Ctx>,
    session: Session,
    request: Request,
) -> Response {
    let (_, audit, b) = match write::<DealQuery>(&session, &state, &ctx, request).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let r = if all {
        recording::forget(&audit, &b.deal_id).await
    } else {
        recording::clear(&audit, &b.deal_id).await
    };
    match r {
        Ok(()) => (
            [(header::CACHE_CONTROL, "no-store")],
            Json(serde_json::json!({ "deal_id": b.deal_id })),
        )
            .into_response(),
        Err(_) => err(
            UNAVAILABLE,
            "save_failed",
            "消せたか確かめられません。もう一度押してください",
        ),
    }
}
