//! 修正箇所の「直した」「問題ない」を、巡回のシートとアプリ（求人チェックの画面）で共有する（2026-12-08 ユーザー決定）。
//!
//! 正本は巡回のシートのタブ「チェックの記録」。1 行 = 媒体・求人・区分ごとの対応（直した / 問題ない / 空）と、更新日時・更新した人。
//! - シート: 「修正箇所 一覧」の「直した」「問題ない」のチェックボックスで付ける。一覧を作り直す前と、アプリが読むときに、
//!   一覧の値が記録と違えば「シートで付けた」として記録に写す（アプリは一覧と記録の両方を書くので、違うのはシートで付けたときだけ）。
//! - アプリ: `GET /api/listing-check/checks` で読み、`POST /api/listing-check/checks` で付ける（一覧のその行も書く）。
//!
//! 求人の鍵: HRハッカー・AirWork は HubSpot の求人票 ID、ブルルは媒体の求人 ID。区分は指摘の区分の名前。
//! HubSpot には書かない。単一インスタンス前提（書き込みはプロセス内の鍵で 1 本ずつ）。
use super::listing_fix_list::{self as fix, LIST_TAB};
use super::{authorized_user, Access, ReadError};
use crate::handlers::portal_test::google::{GoogleSa, SHEETS_API};
use crate::portal::sheets::{a1, write_values};
use crate::AppState;
use axum::extract::{Extension, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{NaiveDateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use tower_sessions::Session;

pub(super) const RECORD_TAB: &str = "チェックの記録";
pub(super) const RECORD_HEADER: [&str; 8] = [
    "媒体",
    "求人の鍵",
    "区分",
    "対応",
    "更新日時",
    "更新した人",
    "会社名・事業所名",
    "直すところ（内容）",
];
pub(super) const DONE: &str = "直した";
pub(super) const FINE: &str = "問題ない";
/// シートで付けたときの「更新した人」。
pub(super) const BY_SHEET: &str = "スプシ";
const CACHE_TTL: Duration = Duration::from_secs(20);

/// (媒体, 求人の鍵, 区分)。
pub(super) type Key = (String, String, String);

#[derive(Clone, Debug, Default)]
pub(super) struct Mark {
    pub state: String,
    pub at: String,
    pub by: String,
    /// 記録のタブの行（0 始まり、見出しが 0）。
    row: usize,
}

/// 記録の読み書きは 1 本ずつ（アプリの付け外しと、一覧の作り直しが重ならないように）。
pub(super) fn lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn now_jst() -> String {
    Utc::now()
        .with_timezone(&chrono::FixedOffset::east_opt(9 * 3600).expect("日本時間"))
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

/// HubSpot の求人票の URL の末尾の ID。
pub(super) fn listing_id_of(url: &str) -> Option<String> {
    let id = url.rsplit('/').next()?;
    (!id.is_empty() && id.chars().all(|c| c.is_ascii_digit())).then(|| id.to_string())
}

/// チェックボックスの値（TRUE / FALSE の文字）から対応へ。両方付いていれば「問題ない」。
pub(super) fn state_of(done: &str, fine: &str) -> &'static str {
    let on = |v: &str| v.eq_ignore_ascii_case("TRUE");
    if on(fine) {
        FINE
    } else if on(done) {
        DONE
    } else {
        ""
    }
}

pub(super) struct Records {
    pub marks: HashMap<Key, Mark>,
    rows: usize,
}

/// 記録のタブを読む（無ければ作る）。
pub(super) async fn read(sa: &GoogleSa, sheet: &str) -> Result<Records, String> {
    let metas = fix::sheets_meta(sa, sheet).await?;
    if !metas
        .iter()
        .any(|m| m["properties"]["title"].as_str() == Some(RECORD_TAB))
    {
        let head = vec![RECORD_HEADER.iter().map(|h| json!(h)).collect()];
        fix::rewrite_tab(
            sa,
            sheet,
            &metas,
            RECORD_TAB,
            None,
            50,
            RECORD_HEADER.len(),
            head,
        )
        .await?;
        return Ok(Records {
            marks: HashMap::new(),
            rows: 1,
        });
    }
    let values = fix::read_values(sa, sheet, RECORD_TAB).await?;
    let mut marks = HashMap::new();
    for (i, r) in values.iter().enumerate().skip(1) {
        let cell = |k: usize| r.get(k).cloned().unwrap_or_default();
        if cell(0).is_empty() || cell(1).is_empty() {
            continue;
        }
        marks.insert(
            (cell(0), cell(1), cell(2)),
            Mark {
                state: cell(3),
                at: cell(4),
                by: cell(5),
                row: i,
            },
        );
    }
    Ok(Records {
        marks,
        rows: values.len().max(1),
    })
}

/// 記録に書く対応 1 件。
pub(super) struct Edit {
    pub key: Key,
    pub state: String,
    pub by: String,
    pub company: String,
    pub detail: String,
}

/// 対応をまとめて 1 回で記録に書く（あれば上書き、無ければ末尾に足す）。タブの行が足りなければ増える。
/// 書けなかったときは `rec` を変えない。
pub(super) async fn set(
    sa: &GoogleSa,
    sheet: &str,
    rec: &mut Records,
    edits: Vec<Edit>,
) -> Result<(), String> {
    if edits.is_empty() {
        return Ok(());
    }
    let at = now_jst();
    let mut rows = rec.rows;
    let mut placed: HashMap<Key, Mark> = HashMap::new();
    let mut data = Vec::new();
    for e in edits {
        let known = placed.get(&e.key).or_else(|| rec.marks.get(&e.key));
        let row = known.map_or(rows, |m| m.row);
        let n = row + 1;
        data.push(if known.is_some() {
            json!({"range": a1(RECORD_TAB, &format!("D{n}:F{n}")), "values": [[e.state, at, e.by]]})
        } else {
            rows += 1;
            json!({"range": a1(RECORD_TAB, &format!("A{n}:H{n}")), "values": [[
                e.key.0, e.key.1, e.key.2, e.state, at, e.by, e.company, e.detail]]})
        });
        let mark = Mark {
            state: e.state,
            at: at.clone(),
            by: e.by,
            row,
        };
        placed.insert(e.key, mark);
    }
    let body = json!({"valueInputOption": "RAW", "data": data});
    write_values(sa, sheet, &body)
        .await
        .map_err(|e| format!("チェックの記録に書けなかった ({e:?})"))?;
    rec.rows = rows;
    rec.marks.extend(placed);
    Ok(())
}

/// 一覧の 1 行の鍵（HRハッカー・AirWork は HubSpot の URL から、ブルルは求人 ID）。
pub(super) fn key_of_list_row(head: &[String], row: &[String]) -> Option<Key> {
    let col = |name: &str| {
        head.iter()
            .position(|h| h == name)
            .and_then(|i| row.get(i))
            .map_or("", String::as_str)
    };
    let (media, id) = (col("媒体"), col("求人の鍵"));
    (!media.is_empty() && !id.is_empty())
        .then(|| (media.to_string(), id.to_string(), col("区分").to_string()))
}

/// シートの一覧で付けたチェックを記録に写す。戻り値は写した件数。
pub(super) async fn pull_sheet_edits(
    sa: &GoogleSa,
    sheet: &str,
    rec: &mut Records,
) -> Result<usize, String> {
    let metas = fix::sheets_meta(sa, sheet).await?;
    if !metas
        .iter()
        .any(|m| m["properties"]["title"].as_str() == Some(LIST_TAB))
    {
        return Ok(0);
    }
    let values = fix::read_values(sa, sheet, LIST_TAB).await?;
    let Some(head) = values.first() else {
        return Ok(0);
    };
    let (Some(di), Some(fi)) = (
        head.iter().position(|h| h == DONE),
        head.iter().position(|h| h == FINE),
    ) else {
        return Ok(0); // まだチェックボックスの無い一覧
    };
    let col = |r: &[String], name: &str| {
        head.iter()
            .position(|h| h == name)
            .and_then(|i| r.get(i))
            .cloned()
            .unwrap_or_default()
    };
    let mut edits = Vec::new();
    for r in &values[1..] {
        let Some(key) = key_of_list_row(head, r) else {
            continue;
        };
        let state = state_of(
            r.get(di).map_or("", String::as_str),
            r.get(fi).map_or("", String::as_str),
        );
        let before = rec.marks.get(&key).map_or("", |m| m.state.as_str());
        if state != before {
            edits.push(Edit {
                key,
                state: state.to_string(),
                by: BY_SHEET.to_string(),
                company: col(r, "会社名・事業所名"),
                detail: col(r, "直すところ（内容）"),
            });
        }
    }
    let n = edits.len();
    set(sa, sheet, rec, edits).await?;
    Ok(n)
}

// ---- アプリの API ----

fn patrol() -> Option<(&'static GoogleSa, &'static str)> {
    static SA: OnceLock<Option<(GoogleSa, String)>> = OnceLock::new();
    SA.get_or_init(|| {
        let sheet = std::env::var("LISTING_PATROL_SHEET_ID")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())?;
        Some((GoogleSa::from_env_var("GOOGLE_SA_KEY_B64")?, sheet))
    })
    .as_ref()
    .map(|(sa, s)| (sa, s.as_str()))
}

fn cache() -> &'static Mutex<Option<(Instant, Value)>> {
    static C: OnceLock<Mutex<Option<(Instant, Value)>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

fn unavailable() -> ReadError {
    ReadError(StatusCode::SERVICE_UNAVAILABLE, "checks_unavailable")
}

/// シートで付けたチェックを記録に写せなかったとき、画面に出す文。
const PULL_FAILED: &str = "巡回のシートで付けた「直した」「問題ない」を、記録に移せていません。シートのチェックは消さずに、システムの担当に知らせてください。";

/// 一覧は毎朝作り直す。30 時間より古ければ、止まっているとみなして画面に出す文を返す。
pub(super) fn old_list(made: &str, now: &str) -> Option<String> {
    let time = |s: &str| NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").ok();
    let at = made.trim_end_matches("作成").trim();
    let old = time(now)? - time(at)? > chrono::Duration::hours(30);
    old.then(|| format!("この一覧は {at} から作り直せていません。それより後に見つかった指摘は入っていません。システムの担当に知らせてください。"))
}

fn marks_json(rec: &Records) -> Value {
    let list: Vec<Value> = rec
        .marks
        .iter()
        .filter(|(_, m)| !m.state.is_empty())
        .map(|((media, id, cat), m)| {
            json!({"media": media, "listing_id": id, "category": cat, "state": m.state, "at": m.at, "by": m.by})
        })
        .collect();
    json!({ "checks": list })
}

/// `GET /api/listing-check/checks`: 付いている対応の一覧。シートで付けた分を記録に写してから返す（20 秒共有）。
pub(super) async fn read_checks(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
) -> Result<Response, ReadError> {
    authorized_user(&state, &access, &session).await?;
    let (sa, sheet) = patrol().ok_or(unavailable())?;
    let mut held = cache().lock().await;
    if let Some((at, v)) = held.as_ref() {
        if at.elapsed() < CACHE_TTL {
            return Ok(([(header::CACHE_CONTROL, "no-store")], Json(v.clone())).into_response());
        }
    }
    let _guard = lock().lock().await;
    let mut rec = read(sa, sheet).await.map_err(|e| {
        tracing::warn!("修正箇所のチェック: {e}");
        unavailable()
    })?;
    let pulled = pull_sheet_edits(sa, sheet, &mut rec).await;
    let mut v = marks_json(&rec);
    v["warning"] = Value::Null;
    if let Err(e) = pulled {
        tracing::error!("修正箇所のチェック: シートのチェックを記録に写せなかった（{e}）");
        v["warning"] = json!(PULL_FAILED);
    }
    *held = Some((Instant::now(), v.clone()));
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(v)).into_response())
}

#[derive(Deserialize)]
pub(super) struct SetBody {
    media: String,
    listing_id: String,
    category: String,
    /// 「直した」「問題ない」か空（外す）。
    state: String,
    #[serde(default)]
    company: String,
    #[serde(default)]
    detail: String,
}

/// `POST /api/listing-check/checks`: 1 件の対応を付ける・外す。一覧にその行があれば一覧のチェックボックスも書く。
pub(super) async fn write_check(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    headers: HeaderMap,
    Json(body): Json<SetBody>,
) -> Result<Response, ReadError> {
    let actor = authorized_user(&state, &access, &session)
        .await?
        .to_lowercase();
    if headers
        .get("x-requested-with")
        .and_then(|v| v.to_str().ok())
        != Some("fetch")
    {
        return Err(ReadError(StatusCode::FORBIDDEN, "csrf"));
    }
    if ![DONE, FINE, ""].contains(&body.state.as_str())
        || body.media.is_empty()
        || body.category.is_empty()
        || body.listing_id.is_empty()
        || body.listing_id.len() > 40
    {
        return Err(ReadError(StatusCode::BAD_REQUEST, "invalid_check"));
    }
    let (sa, sheet) = patrol().ok_or(unavailable())?;
    let key: Key = (
        body.media.clone(),
        body.listing_id.clone(),
        body.category.clone(),
    );
    let _guard = lock().lock().await;
    let fail = |e: String| {
        tracing::error!("修正箇所のチェック: アプリで付けた対応を保存できなかった（{e}）");
        unavailable()
    };
    let mut rec = read(sa, sheet).await.map_err(fail)?;
    // 先に一覧のチェックボックスを書く（記録だけ書けなかったときは、次に読むときシートの値として記録に写る）
    write_list_cells(sa, sheet, &key, &body.state)
        .await
        .map_err(fail)?;
    set(
        sa,
        sheet,
        &mut rec,
        vec![Edit {
            key: key.clone(),
            state: body.state,
            by: actor.clone(),
            company: body.company,
            detail: body.detail,
        }],
    )
    .await
    .map_err(fail)?;
    let at = rec.marks[&key].at.clone();
    // 鍵の順（読む側は キャッシュ → 記録）と逆にならないよう、記録の鍵を放してからキャッシュを捨てる
    drop(_guard);
    *cache().lock().await = None;
    *fixes_cache().lock().await = None;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"ok": true, "at": at, "by": actor})),
    )
        .into_response())
}

/// 一覧の同じ鍵の行の「直した」「問題ない」を書く（無ければ何もしない）。
async fn write_list_cells(
    sa: &GoogleSa,
    sheet: &str,
    key: &Key,
    state: &str,
) -> Result<(), String> {
    let values = fix::read_values(sa, sheet, LIST_TAB)
        .await
        .unwrap_or_default();
    let Some(head) = values.first() else {
        return Ok(());
    };
    let (Some(di), Some(fi)) = (
        head.iter().position(|h| h == DONE),
        head.iter().position(|h| h == FINE),
    ) else {
        return Ok(());
    };
    let mut data = Vec::new();
    for (i, r) in values.iter().enumerate().skip(1) {
        if key_of_list_row(head, r).as_ref() == Some(key) {
            for (col, on) in [(di, state == DONE), (fi, state == FINE)] {
                let cell = format!("{}{}", crate::portal::sheets::col_letter(col), i + 1);
                data.push(json!({"range": a1(LIST_TAB, &cell), "values": [[on]]}));
            }
        }
    }
    if data.is_empty() {
        return Ok(());
    }
    sa.post(
        &format!("{SHEETS_API}/{sheet}/values:batchUpdate"),
        &[],
        &json!({"valueInputOption": "RAW", "data": data}),
    )
    .await
    .map(|_| ())
    .map_err(|e| format!("一覧のチェックボックスを書けなかった ({e:?})"))
}

/// `GET /api/listing-check/fixes`: 巡回のシートの「修正箇所 一覧」をアプリで見るための行（3 媒体）。
/// 対応（直した・問題ない）は記録の値。シートで付けた分は先に記録へ写す（20 秒共有、付けたら捨てる）。
pub(super) async fn read_fixes(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
) -> Result<Response, ReadError> {
    let email = authorized_user(&state, &access, &session).await?;
    let (sa, sheet) = patrol().ok_or(unavailable())?;
    // 共有の控えには引用・要約も入っている。人ごとに外してから返す (D281)
    let scope = super::deal_access::promise_scope(&state, &email).await;
    let reply = |v: &Value| {
        let mut v = v.clone();
        gate_rows(&mut v, &scope);
        ([(header::CACHE_CONTROL, "private, no-store")], Json(v)).into_response()
    };
    let mut held = fixes_cache().lock().await;
    if let Some((at, v)) = held.as_ref() {
        if at.elapsed() < CACHE_TTL {
            return Ok(reply(v));
        }
    }
    let guard = lock().lock().await;
    let fail = |e: String| {
        tracing::warn!("修正箇所の一覧: {e}");
        unavailable()
    };
    let mut rec = read(sa, sheet).await.map_err(fail)?;
    let mut warnings = Vec::new();
    if let Err(e) = pull_sheet_edits(sa, sheet, &mut rec).await {
        tracing::error!("修正箇所の一覧: シートのチェックを記録に写せなかった（{e}）");
        warnings.push(PULL_FAILED.to_string());
    }
    let values = fix::read_values(sa, sheet, LIST_TAB).await.map_err(fail)?;
    let hints = super::listing_fix_hints::read_hints(sa, sheet).await;
    let made = fix::read_values(sa, sheet, fix::SUM_TAB)
        .await
        .ok()
        .and_then(|v| v.first().and_then(|r| r.first()).cloned())
        .unwrap_or_default();
    drop(guard);
    let head = values.first().cloned().unwrap_or_default();
    let col = |r: &[String], name: &str| {
        head.iter()
            .position(|h| h == name)
            .and_then(|i| r.get(i))
            .cloned()
            .unwrap_or_default()
    };
    let rows: Vec<Value> = values
        .iter()
        .skip(1)
        .filter_map(|r| {
            let key = key_of_list_row(&head, r)?;
            let m = rec.marks.get(&key).cloned().unwrap_or_default();
            let detail = col(r, "直すところ（内容）");
            // 指摘の内容が変わっていれば、前の内容で作った直し方は出さない
            let hint = hints
                .get(&key)
                .filter(|h| h["detail"].as_str() == Some(detail.as_str()))
                .cloned()
                .unwrap_or(Value::Null);
            Some(json!({
                "owner": col(r, "担当"), "company": col(r, "会社名・事業所名"), "media": key.0,
                "listing_id": key.1, "category": key.2, "detail": col(r, "直すところ（内容）"),
                "status": col(r, "状態"), "severity": col(r, "強さ"), "first_seen": col(r, "初めて出た日"),
                "job_id": col(r, "求人ID"), "title": col(r, "案件名・題名"), "page": col(r, "求人ページのURL"),
                "state": m.state, "at": m.at, "by": m.by, "hint": hint,
            }))
        })
        .collect();
    let mut rows = rows;
    fill_urls(&access, &mut rows).await;
    let made = made.trim_start_matches("修正箇所の集計").trim();
    warnings.extend(old_list(made, &now_jst()));
    let v = json!({ "made": made, "rows": rows, "warnings": warnings });
    let out = reply(&v);
    *held = Some((Instant::now(), v));
    Ok(out)
}

/// 一覧の行ごとに、やり取りの引用と要約を見る人の範囲に合わせて外す。
fn gate_rows(v: &mut Value, scope: &super::deal_access::PromiseScope) {
    for row in v["rows"].as_array_mut().into_iter().flatten() {
        if row["hint"].is_object() {
            super::listing_fix_hints::gate_hint(&mut row["hint"], scope);
        }
    }
}

fn fixes_cache() -> &'static Mutex<Option<(Instant, Value)>> {
    static C: OnceLock<Mutex<Option<(Instant, Value)>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

/// 一覧に URL が無い HRハッカー・AirWork の行は、HubSpot の求人票の URL で補う（読めなければ空のまま）。
async fn fill_urls(access: &Access, rows: &mut [Value]) {
    let Some(service) = access.service.as_ref() else {
        return;
    };
    let missing: Vec<String> = rows
        .iter()
        .filter(|r| {
            !r["page"].as_str().unwrap_or("").starts_with("http")
                && matches!(r["media"].as_str(), Some("HRハッカー" | "AirWork"))
        })
        .filter_map(|r| r["listing_id"].as_str().map(str::to_string))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    if missing.is_empty() {
        return;
    }
    let records = match service
        .batch(
            "0-420",
            &missing,
            &["url_hrhakkaa", "id_hrhakkaa", "url_airwork"],
        )
        .await
    {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("修正箇所の一覧: HubSpot から URL を読めなかった ({})", e.1);
            return;
        }
    };
    let url_of: HashMap<String, String> = records
        .iter()
        .filter_map(|r| {
            let get = |k: &str| r.properties.get(k).cloned().flatten().unwrap_or_default();
            let url = [get("url_hrhakkaa"), get("url_airwork")]
                .into_iter()
                .find(|u| u.starts_with("http"))
                .or_else(|| {
                    let id = get("id_hrhakkaa");
                    (!id.is_empty()).then(|| {
                        format!("https://hr-hacker.com/f-a-c-rikurozi/job-offers/show/{id}")
                    })
                })?;
            Some((r.id.clone(), url))
        })
        .collect();
    for r in rows.iter_mut() {
        if r["page"].as_str().unwrap_or("").starts_with("http") {
            continue;
        }
        if let Some(u) = r["listing_id"].as_str().and_then(|id| url_of.get(id)) {
            r["page"] = json!(u);
        }
    }
}
