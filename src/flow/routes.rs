//! 流れの見張り役の API。
//!
//! - `GET /api/flow/tasks?owner=me|all|<担当者ID>&junction=<J..>`: 今の「やること」(テスターと管理者だけ)
//!   全員分・ほかの人の分は管理者だけ。管理者でなければ、だれを指しても自分の分だけを返す
//! - `GET /api/flow/tasks/{key}/members`: 件数だけの行に入っている取引 (その行の担当と管理者だけ)
//! - `POST /api/flow/tasks/{key}/done`: 「済み」(その行の担当と管理者だけ。CSRF・`X-Requested-With`。暦の決まりと、決まりで許した行だけ)
//! - `GET /api/flow/done`: 自分が最近「済み」にしたものと、自分が担当の行をほかの人が「済み」にしたもの
//! - `POST /api/flow/tasks/{key}/undo`: 「済み」を戻す (済みにした本人と、その行の担当だけ。CSRF・`X-Requested-With`)。だれが・いつ戻したかは印と同じ表に残す
//! - `GET /api/flow/rules`・`PUT /api/flow/rules`: 決まりの表と役割の対応 (管理者だけ。保存の前に形とステージ名を確かめる)
//! - `GET /api/flow/watch`: 土台の止まりの見張りの表 (管理者だけ。2-14)
//! - `POST /api/flow/heartbeat`: GAS の心拍 (鍵つき。ログインの外。2-14)
//! - `POST /api/flow/numbers`: 毎朝の数の集計 (鍵つき。ログインの外。中身を返す口は無い)
//!
//! 認可は CRM と同じ (Google ログイン・会社ドメイン・無効化されていない) うえで、テスター (`CONSULTING_TESTER_EMAILS`) か管理者。
//! `auth_middleware` の外に置き、未ログインは JSON の 401 で返す。

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{routing, Extension, Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tower_sessions::Session;

use super::detect::{jst, BusinessCalendar};
use super::read::search_limit_problems;
use super::rules::{
    resolve, split_role_key, Assignee, FlowConfig, Pipelines, ResolvedRule, STAGE_DROPPED,
};
use super::worker::{
    recent_marks, save_settings, unconfirmed_units, FlowState, Mark, Snapshot, Undo,
};
use super::{FlowDoneItem, FlowDoneList, FlowTask};
use crate::crm::rbac::{self, CrmAccess};
use crate::handlers::job_copy_live::deal_access;
use crate::AppState;

struct Ctx {
    access: CrmAccess,
    flow: Arc<FlowState>,
}

pub fn router(access: CrmAccess) -> Router<Arc<AppState>> {
    router_with(access, FlowState::global())
}

pub(crate) fn router_with(access: CrmAccess, flow: Arc<FlowState>) -> Router<Arc<AppState>> {
    Router::new()
        // GAS の心拍の口 (2-14)。ログインの外で、鍵 (FLOW_HEARTBEAT_TOKEN) が無ければ開かない。本文は小さいものだけ
        .route(
            "/api/flow/heartbeat",
            routing::post(super::heartbeat::post).layer(axum::extract::DefaultBodyLimit::max(
                super::heartbeat::BODY_LIMIT,
            )),
        )
        // 毎朝の数の集計を受け取る口 (A01・A15)。ログインの外で、鍵 (FLOW_NUMBERS_TOKEN) が無ければ開かない
        .route(
            "/api/flow/numbers",
            routing::post(super::numbers::post).layer(axum::extract::DefaultBodyLimit::max(
                super::numbers::BODY_LIMIT,
            )),
        )
        // 土台の止まりの見張りの表 (2-14)。管理者だけ
        .route("/api/flow/watch", routing::get(watch))
        .route("/api/flow/tasks", routing::get(tasks))
        .route("/api/flow/tasks/{key}/members", routing::get(members))
        .route("/api/flow/tasks/{key}/done", routing::post(done))
        .route("/api/flow/tasks/{key}/undo", routing::post(undo))
        .route("/api/flow/done", routing::get(done_list))
        .route("/api/flow/rules", routing::get(get_rules).put(put_rules))
        .layer(Extension(Arc::new(Ctx { access, flow })))
}

fn err(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "error": code, "message": message })),
    )
        .into_response()
}

struct Who {
    email: String,
    admin: bool,
}

/// テスターか管理者。テスターでも管理者でもなければ 403
#[allow(clippy::result_large_err)]
async fn who(session: &Session, state: &Arc<AppState>, ctx: &Ctx) -> Result<Who, Response> {
    let p = rbac::authorize(session, state, &ctx.access, None)
        .await
        .map_err(IntoResponse::into_response)?;
    let email = p.email.clone().unwrap_or_default();
    let admin = p.role.is_some_and(|r| r.is_admin());
    if !admin && !state.config.consulting_testers.contains(&email) {
        return Err(err(
            StatusCode::FORBIDDEN,
            "consulting_tester_only",
            "この機能は、いまは決まったテスターと管理者だけが使えます",
        ));
    }
    Ok(Who { email, admin })
}

#[allow(clippy::result_large_err)]
async fn admin(session: &Session, state: &Arc<AppState>, ctx: &Ctx) -> Result<Who, Response> {
    let w = who(session, state, ctx).await?;
    if !w.admin {
        return Err(err(
            StatusCode::FORBIDDEN,
            "forbidden",
            "管理者だけが使えます",
        ));
    }
    Ok(w)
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

fn csrf_ok(request: &axum::extract::Request) -> bool {
    fetch_request(request.headers()) && crate::check_csrf(request).is_ok()
}

#[derive(Deserialize)]
struct TasksQuery {
    owner: Option<String>,
    junction: Option<String>,
}

async fn tasks(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Query(q): Query<TasksQuery>,
) -> Response {
    let w = match who(&session, &state, &ctx).await {
        Ok(w) => w,
        Err(r) => return r,
    };
    let owner = q.owner.as_deref().map(str::trim).unwrap_or("me");
    let target: Option<String> = match owner {
        "all" => None,
        "me" | "" => Some(w.email.to_ascii_lowercase()),
        id if id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit()) => Some(
            ctx.flow
                .snapshot()
                .owner_emails
                .get(id)
                .cloned()
                // 知らない担当者は誰にも当たらない値にする
                .unwrap_or_else(|| format!("#{id}")),
        ),
        _ => {
            return err(
                StatusCode::BAD_REQUEST,
                "bad_owner",
                "owner は me・all・担当者の番号のどれかです",
            )
        }
    };
    // 全員分・ほかの人の分は管理者だけ
    let target = if w.admin {
        target
    } else {
        Some(w.email.to_ascii_lowercase())
    };
    let junction = q
        .junction
        .as_deref()
        .map(str::trim)
        .filter(|j| !j.is_empty());
    let now = chrono::Utc::now().with_timezone(&jst());
    let mut body = ctx.flow.response(now, |t| {
        target.as_deref().is_none_or(|e| {
            t.assignee_email
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(e))
        }) && junction.is_none_or(|j| t.junction.eq_ignore_ascii_case(j))
    });
    let settings = ctx.flow.settings(state.audit.as_ref()).await;
    if w.admin {
        body.problems
            .extend(FlowState::stored_table_problems(&settings));
        body.problems.extend(unconfirmed_units(&settings));
    } else {
        let snap = ctx.flow.snapshot();
        let mine: Vec<&FlowTask> = (snap.tasks.iter())
            .filter(|t| is_mine(t, &w.email) && !ctx.flow.is_hidden(t))
            .collect();
        let cfg = FlowState::effective(&settings);
        let consultant = deal_access::is_consultant(&w.email).await;
        // 出す行が 0 件のとき (前から残っているもの・「済み」の行だけのとき) は、行が無い人と同じに、
        // 担当の項目で決まる決まりの注意を全部返す (0 件と言い切る根拠が足りないことを隠さない)
        let none_shown = body.tasks.is_empty();
        body.problems.retain(|p| {
            concerns(p, &cfg, &mine, &w.email, consultant)
                || (none_shown && concerns(p, &cfg, &[], &w.email, consultant))
        });
    }
    ([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

/// その行の担当か (担当が決まらず代わりの宛先に出した行は、その宛先の人)
fn is_mine(t: &FlowTask, email: &str) -> bool {
    t.assignee_email
        .as_deref()
        .is_some_and(|a| a.eq_ignore_ascii_case(email))
}

/// 注意書き 1 つが、この人の仕事の種類に関わるか。
///
/// 決まりの注意は「「見出し」: …」で始まる。その決まりの行を持っている・役割の担当・
/// 自分の行と同じ担当の項目 (取引の担当・コンサル担当など) で決まる決まりなら関わる。
/// 見出しの無い注意 (HubSpot を読めないなど) は全員に関わる。
/// 自分の行から担当の項目が 1 つも分からない人 (行が無い・役割の行だけの人) は、役割を持っていても、
/// 項目で決まる決まりは全部関わるとみなす (たまたま 0 件のときに、読めていないことを隠さない)。
/// `consultant` は、続いている契約のコンサル担当か。取引の担当の行だけがある人でも、コンサル担当なら
/// コンサル担当の決まりの注意を出す。分からない (None) ときも、隠さずに出す
pub(super) fn concerns(
    problem: &str,
    cfg: &FlowConfig,
    mine: &[&FlowTask],
    email: &str,
    consultant: Option<bool>,
) -> bool {
    let Some(label) = problem
        .strip_prefix('「')
        .and_then(|p| p.split_once("」:"))
        .map(|(l, _)| l)
    else {
        return true;
    };
    // 入金の行の CS の宛先 (`cs_owner`) は、取引のコンサル担当から作ったもの
    let properties = |a: &[Assignee]| -> Vec<String> {
        a.iter()
            .filter_map(|a| match a {
                Assignee::OwnerProperty(p) if p == "cs_owner" => Some("consultant".to_string()),
                Assignee::OwnerProperty(p) => Some(p.clone()),
                Assignee::Role(_) | Assignee::Instead(_) | Assignee::RoleWhile(_) => None,
            })
            .collect()
    };
    let has_role = |role: &str| {
        cfg.roles
            .iter()
            .any(|(k, v)| split_role_key(k).0 == role && v.trim().eq_ignore_ascii_case(email))
    };
    let mut my_properties: Vec<String> = cfg
        .rules
        .iter()
        .filter(|r| mine.iter().any(|t| t.junction == r.id))
        .flat_map(|r| properties(&r.assignee))
        .collect();
    // 議事の約束は決まりの表に無い (コンサル担当の仕事)
    if mine.iter().any(|t| t.junction == super::external::JUNCTION) {
        my_properties.push("consultant".into());
    }
    // 空のままなら全部出すので、ほかの項目が分かっているときだけ足す
    if !my_properties.is_empty() && consultant != Some(false) {
        my_properties.push("consultant".into());
    }
    let mut named: Vec<(&str, Vec<String>, bool)> = cfg
        .rules
        .iter()
        .filter(|r| r.label == label)
        .map(|r| {
            let role = r.assignee.iter().any(|a| match a {
                Assignee::Role(role) | Assignee::Instead(role) => has_role(role),
                Assignee::RoleWhile(w) => has_role(&w.role),
                Assignee::OwnerProperty(_) => false,
            });
            (r.id.as_str(), properties(&r.assignee), role)
        })
        .collect();
    if label == super::external::LABEL {
        named.push((
            super::external::JUNCTION,
            vec!["consultant".to_string()],
            false,
        ));
    }
    // 知らない見出しは、隠さずに出す
    named.is_empty()
        || named.iter().any(|(id, props, role)| {
            *role
                || mine.iter().any(|t| t.junction == *id)
                || props
                    .iter()
                    .any(|p| my_properties.is_empty() || my_properties.contains(p))
        })
}

/// `GET /api/flow/tasks/{key}/members`: 件数だけの行に入っている取引。その行の担当と管理者だけ
async fn members(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Path(key): Path<String>,
) -> Response {
    let w = match who(&session, &state, &ctx).await {
        Ok(w) => w,
        Err(r) => return r,
    };
    let snap = ctx.flow.snapshot();
    // ほかの人の行は、あることも知らせない
    let shown = |t: &&FlowTask| t.key == key && (w.admin || is_mine(t, &w.email));
    // 額が並ぶ一覧は、確かめた担当と管理者だけ
    if let Some(t) = snap.tasks.iter().find(shown) {
        if !w.admin
            && super::drafts::access::shows_money(t)
            && !super::drafts::access::confirmed_only(t, &w.email)
        {
            return err(
                StatusCode::FORBIDDEN,
                "forbidden",
                "請求の額が並ぶ一覧なので、確かめた担当と管理者だけが見られます",
            );
        }
    }
    // 1 行にまとめた行の中のまとまりは、その行を見られる人だけ (D248)
    let inside = (snap.parts.iter())
        .find(|(_, parts)| parts.iter().any(|p| p.key == key))
        .map(|(parent, _)| parent.clone());
    let listed = |t: &FlowTask| {
        shown(&t) || (inside.as_ref() == Some(&t.key) && (w.admin || is_mine(t, &w.email)))
    };
    if !ctx.flow.enabled || !snap.tasks.iter().any(listed) {
        return err(
            StatusCode::NOT_FOUND,
            "not_found",
            "そのやることは今の一覧にありません",
        );
    }
    if let Some(parts) = snap.parts.get(&key) {
        let body = super::members::FlowMembersResponse {
            total: parts.iter().map(|p| p.count).sum(),
            parts: parts.clone(),
            ..Default::default()
        };
        return ([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response();
    }
    // 周回で並べてある行 (ユニット長ごとの商談) は、HubSpot を読まない
    if let Some(items) = snap.lists.get(&key) {
        let body = super::members::FlowMembersResponse {
            total: items.len() as u32,
            items: items.iter().take(super::members::SHOWN).cloned().collect(),
            ..Default::default()
        };
        return ([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response();
    }
    let (Some(client), Some(pipelines)) = (state.crm_hubspot(), ctx.flow.pipelines().await) else {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "hubspot_unavailable",
            "いまは HubSpot を読めません",
        );
    };
    let client = super::practice::cycle::real_only(&client, state.audit.as_ref()).await;
    let cfg = FlowState::effective(&ctx.flow.settings(state.audit.as_ref()).await);
    let portal = crate::hubspot::deep_link::hubspot_portal_id();
    let now = chrono::Utc::now().with_timezone(&jst());
    let prev = (key.split(':').next()).and_then(|id| ctx.flow.rule_records(id));
    let retired = ctx.flow.retired_owner_ids().await;
    match super::members::read(
        &client, &cfg, &pipelines, &key, &portal, now, prev, &retired,
    )
    .await
    {
        Ok(body) => ([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response(),
        Err(why) => err(StatusCode::SERVICE_UNAVAILABLE, "unreadable", &why),
    }
}

async fn done(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Path(key): Path<String>,
    request: axum::extract::Request,
) -> Response {
    if !csrf_ok(&request) {
        return err(
            StatusCode::FORBIDDEN,
            "csrf",
            "書き込みの確認に失敗しました",
        );
    }
    let w = match who(&session, &state, &ctx).await {
        Ok(w) => w,
        Err(r) => return r,
    };
    if !ctx.flow.enabled {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "disabled",
            "流れの見張り役は止めてあります",
        );
    }
    let snap = ctx.flow.snapshot();
    // ほかの人の行は、あることも知らせない
    let Some(task) =
        (snap.tasks.iter()).find(|t| t.key == key && (w.admin || is_mine(t, &w.email)))
    else {
        return err(
            StatusCode::NOT_FOUND,
            "not_found",
            "そのやることは今の一覧にありません",
        );
    };
    if !task.can_mark_done {
        return err(
            StatusCode::BAD_REQUEST,
            "not_markable",
            "このやることは、状態が進むと自動で消えます（「済み」は押せません）",
        );
    }
    let Some(audit) = state.audit.clone() else {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "audit_unavailable",
            "いまは「済み」を残せません",
        );
    };
    // 出し直した行 (D191) は、前の印の人と時刻を置き換える
    let again = ctx.flow.is_done(&key) && !ctx.flow.is_hidden(task);
    let (flow, k, by) = (ctx.flow.clone(), key.clone(), w.email.clone());
    let saved = tokio::task::spawn_blocking(move || {
        flow.save_mark(&audit, &k, &by, again, chrono::Utc::now())
    })
    .await;
    if !matches!(saved, Ok(Ok(()))) {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "save_failed",
            "「済み」を残せませんでした。何も変わっていません",
        );
    }
    ctx.flow.mark_done_local(&key);
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "ok": true })),
    )
        .into_response()
}

/// 「済み」を戻せる一覧に出す日数と件数 (仮)
const DONE_DAYS: u32 = 30;
const DONE_MAX: usize = 50;

/// `GET /api/flow/done`: 自分が最近「済み」にしたものと、自分が担当の行をほかの人が「済み」にしたもの。
/// どちらでもない分は、管理者にも出さない
async fn done_list(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
) -> Response {
    let w = match who(&session, &state, &ctx).await {
        Ok(w) => w,
        Err(r) => return r,
    };
    let failed = || {
        err(
            StatusCode::SERVICE_UNAVAILABLE,
            "unreadable",
            "いまは済みにした分を読めません",
        )
    };
    let Some(audit) = state.audit.clone() else {
        return failed();
    };
    let since = chrono::Utc::now() - chrono::Duration::days(DONE_DAYS.into());
    let snap = ctx.flow.snapshot();
    let mine: Vec<String> = (snap.tasks.iter())
        .filter(|t| is_mine(t, &w.email) && ctx.flow.is_hidden(t))
        .map(|t| t.key.clone())
        .collect();
    let by = w.email.clone();
    let read =
        tokio::task::spawn_blocking(move || recent_marks(&audit, &by, &mine, since, DONE_MAX + 1))
            .await;
    let Ok(Ok(mut marks)) = read else {
        return failed();
    };
    // 印があっても今出ている行 (出し直した行・「済み」を押せなくなった行) は、戻すものが無い
    marks.retain(|m| {
        (snap.tasks.iter().find(|t| t.key == m.key)).is_none_or(|t| ctx.flow.is_hidden(t))
    });
    let more = marks.len() > DONE_MAX;
    marks.truncate(DONE_MAX);
    let cfg = FlowState::effective(&ctx.flow.settings(state.audit.as_ref()).await);
    let items = marks
        .into_iter()
        .map(|m| done_item(&cfg, &snap, m, &w.email))
        .collect();
    let body = FlowDoneList {
        days: DONE_DAYS,
        items,
        more,
        others_unread: ctx.flow.enabled && snap.as_of.is_none(),
    };
    ([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

/// 済みの 1 件。今の一覧の対象に無いものは、番号から分かることだけを書く
fn done_item(cfg: &FlowConfig, snap: &Snapshot, mark: Mark, viewer: &str) -> FlowDoneItem {
    let Mark { key, by, at } = mark;
    let marked_by = if by.eq_ignore_ascii_case(viewer) {
        String::new()
    } else {
        let owner = (snap.owners.iter())
            .flat_map(|(_, o)| o.values())
            .find(|o| o.email.eq_ignore_ascii_case(&by) && !o.name.is_empty());
        owner.map(|o| o.name.clone()).unwrap_or(by)
    };
    if let Some(t) = snap.tasks.iter().find(|t| t.key == key) {
        let assignee = if is_mine(t, viewer) {
            None
        } else {
            t.assignee_name.clone().or_else(|| t.assignee_email.clone())
        };
        return FlowDoneItem {
            key,
            marked_at: at,
            marked_by,
            assignee: assignee.unwrap_or_default(),
            junction_label: t.junction_label.clone(),
            action: t.action.clone(),
            title: t.title.clone(),
            due_on: t.due_on.clone(),
            hubspot_url: t.hubspot_url.clone(),
            listed: true,
        };
    }
    let mut parts = key.splitn(3, ':');
    let (junction, id) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let rest = parts.next().unwrap_or("").to_string();
    let rule = cfg.rules.iter().find(|r| r.id == junction);
    let label = match rule {
        Some(r) => r.label.clone(),
        None if junction == super::external::JUNCTION => super::external::LABEL.to_string(),
        None => String::new(),
    };
    let number = !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit());
    let applicant = rule.is_some_and(|r| r.object == super::rules::ObjectKind::Applicant);
    let (title, hubspot_url) = match (number, applicant) {
        (true, true) => (format!("応募 {id}"), String::new()),
        (true, false) => (
            format!("取引 {id}"),
            crate::hubspot::deep_link::record_url(
                &crate::hubspot::deep_link::hubspot_portal_id(),
                crate::hubspot::RecordType::Deal,
                id,
            ),
        ),
        // 暦の決まり: 残りは「ユニット:日付」か日付
        (false, _) => (rest.replace(':', " "), String::new()),
    };
    FlowDoneItem {
        key,
        marked_at: at,
        marked_by,
        junction_label: label,
        title,
        hubspot_url,
        ..Default::default()
    }
}

/// `POST /api/flow/tasks/{key}/undo`: 「済み」を戻す (済みにした本人と、その行の担当だけ)。HubSpot には書かない
async fn undo(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Path(key): Path<String>,
    request: axum::extract::Request,
) -> Response {
    if !csrf_ok(&request) {
        return err(
            StatusCode::FORBIDDEN,
            "csrf",
            "書き込みの確認に失敗しました",
        );
    }
    let w = match who(&session, &state, &ctx).await {
        Ok(w) => w,
        Err(r) => return r,
    };
    if !ctx.flow.enabled {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "disabled",
            "流れの見張り役は止めてあります",
        );
    }
    // 起動の直後に戻すと、読んでいる途中の古い印がまた付くことがある
    let (Some(audit), true) = (state.audit.clone(), ctx.flow.marks_ready()) else {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "audit_unavailable",
            "いまは「済み」を戻せません。少し待ってからもう一度押してください",
        );
    };
    let mine = (ctx.flow.snapshot().tasks.iter()).any(|t| t.key == key && is_mine(t, &w.email));
    let (flow, k, by) = (ctx.flow.clone(), key.clone(), w.email.clone());
    match tokio::task::spawn_blocking(move || flow.undo_mark(&audit, &k, &by, mine)).await {
        Ok(Ok(Undo::Undone)) => {}
        Ok(Ok(Undo::NotYours)) => {
            return err(
                StatusCode::FORBIDDEN,
                "not_yours",
                "ほかの人が済みにしたものは戻せません",
            )
        }
        _ => {
            return err(
                StatusCode::SERVICE_UNAVAILABLE,
                "undo_failed",
                "戻せたか確かめられませんでした。もう一度押してください",
            )
        }
    }
    ctx.flow.unmark_done_local(&key);
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "ok": true })),
    )
        .into_response()
}

/// `GET /api/flow/watch`: 土台の止まりの見張りの表 (管理者だけ)。
/// Mac の毎朝の回の行は、オーナー (`NOTICE_DM_OWNER_EMAIL`) が開いたときだけ出す
async fn watch(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
) -> Response {
    let w = match admin(&session, &state, &ctx).await {
        Ok(w) => w,
        Err(r) => return r,
    };
    let owner = std::env::var("NOTICE_DM_OWNER_EMAIL")
        .ok()
        .is_some_and(|o| !o.trim().is_empty() && o.trim().eq_ignore_ascii_case(&w.email));
    let now = chrono::Utc::now().with_timezone(&jst());
    let mut body = super::watch::check(
        state.audit.as_ref(),
        now,
        owner,
        super::watch::FRESH_FOR_SCREEN,
    )
    .await;
    body.rows.push(super::zoom_meeting::scope_row().await);
    ([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

#[derive(Serialize)]
struct RulesBody {
    config: FlowConfig,
    defaults: FlowConfig,
    /// 保存された値があるか (無ければ既定)
    stored: bool,
    /// 保存した表を使っているか (動かし始める日の無い古い表なら使わず、`config` は既定の表。D140)
    stored_used: bool,
    /// 既定の表にあって、保存した表に無い決まりの ID (保存が無い・使っていなければ空)
    missing_from_default: Vec<String>,
    unreadable: bool,
    updated_by: String,
    updated_at: String,
    /// `FLOW_FALLBACK_EMAIL` で fallback を決めているか (値は返さない)
    fallback_from_env: bool,
    /// 担当の対応表が確かめた役割 (決まりの表の roles より先に使う)。無ければ null
    confirmed_roles: Option<std::collections::BTreeMap<String, String>>,
    roles_unreadable: bool,
    problems: Vec<String>,
}

/// HubSpot の検索の上限を超える決まり
fn over_search_limit(
    cfg: &FlowConfig,
    rules: &[ResolvedRule],
    pipelines: &Pipelines,
) -> Vec<String> {
    let (days, yearly) = cfg.holiday_set();
    search_limit_problems(
        rules,
        pipelines,
        chrono::Utc::now().with_timezone(&jst()).date_naive(),
        &BusinessCalendar::new(days, yearly),
        cfg.lookback_days,
    )
}

async fn get_rules(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
) -> Response {
    if let Err(r) = admin(&session, &state, &ctx).await {
        return r;
    }
    let s = ctx.flow.settings(state.audit.as_ref()).await;
    let config = FlowState::base_config(&s);
    let problems = match ctx.flow.pipelines().await {
        Some(p) => {
            // 前に保存した表も、検索の上限を超えていないか見る
            let (rules, mut problems) = resolve(&config, &p);
            problems.extend(over_search_limit(&config, &rules, &p));
            problems
        }
        None => vec!["パイプライン定義をまだ読めていないので、ステージ名は確かめていません".into()],
    };
    let mut problems = problems;
    problems.extend(FlowState::stored_table_problems(&s));
    let stored_used = s.config.as_ref().is_some_and(|c| !c.is_outdated());
    let missing_from_default = match &s.config {
        Some(c) if stored_used => c.missing_from_default().into_iter().map(|r| r.id).collect(),
        _ => Vec::new(),
    };
    let body = RulesBody {
        stored: s.config.is_some(),
        stored_used,
        missing_from_default,
        unreadable: s.unreadable,
        updated_by: s.updated_by.clone(),
        updated_at: s.updated_at.clone(),
        config,
        defaults: FlowConfig::default_rules(),
        fallback_from_env: std::env::var("FLOW_FALLBACK_EMAIL").is_ok_and(|v| !v.trim().is_empty()),
        confirmed_roles: s.confirmed_roles.clone(),
        roles_unreadable: s.roles_unreadable,
        problems,
    };
    ([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

async fn put_rules(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    request: axum::extract::Request,
) -> Response {
    if !csrf_ok(&request) {
        return err(
            StatusCode::FORBIDDEN,
            "csrf",
            "書き込みの確認に失敗しました",
        );
    }
    let w = match admin(&session, &state, &ctx).await {
        Ok(w) => w,
        Err(r) => return r,
    };
    let Ok(bytes) = axum::body::to_bytes(request.into_body(), 256 * 1024).await else {
        return err(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "送った内容を読めません",
        );
    };
    let cfg = match FlowConfig::parse(&String::from_utf8_lossy(&bytes)) {
        Ok(c) => c,
        Err(problems) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "invalid_rules", "message": "決まりの表の形が違います", "problems": problems })),
            )
                .into_response()
        }
    };
    if cfg.is_outdated() {
        return err(
            StatusCode::BAD_REQUEST,
            "missing_go_live_date",
            "決まりの表に動かし始める日（go_live_date）がありません。何も保存されていません",
        );
    }
    let Some(pipelines) = ctx.flow.pipelines().await else {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "pipelines_unavailable",
            "HubSpot のパイプライン定義をまだ読めていないので、保存できません。何も保存されていません",
        );
    };
    // 足した側のステージが HubSpot から消えただけなら、残りで動くので保存できる (D203)。外した分は応答で知らせる
    let (rules, problems) = resolve(&cfg, &pipelines);
    let (dropped, problems): (Vec<String>, Vec<String>) = problems
        .into_iter()
        .partition(|p| p.contains(STAGE_DROPPED));
    if !problems.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "unknown_stages", "message": "ステージの名前が HubSpot と合いません。何も保存されていません", "problems": problems })),
        )
            .into_response();
    }
    let problems = over_search_limit(&cfg, &rules, &pipelines);
    if !problems.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "too_many_conditions", "message": "条件が多すぎて HubSpot で検索できない決まりがあります。何も保存されていません", "problems": problems })),
        )
            .into_response();
    }
    let Some(audit) = state.audit.clone() else {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "audit_unavailable",
            "いまは保存できません",
        );
    };
    // 確かめた役割は別の鍵なので、保存しても今の値を引き継ぐ
    let prev = ctx.flow.settings(Some(&audit)).await;
    let (c, by) = (cfg.clone(), w.email.clone());
    let saved = tokio::task::spawn_blocking(move || save_settings(&audit, &c, &by)).await;
    match saved {
        Ok(Ok(mut s)) => {
            s.confirmed_roles = prev.confirmed_roles;
            s.roles_unreadable = prev.roles_unreadable;
            s.holders_unreadable = prev.holders_unreadable;
            s.units = prev.units;
            ctx.flow.set_settings(s).await;
            (
                [(header::CACHE_CONTROL, "no-store")],
                Json(json!({ "ok": true, "problems": dropped })),
            )
                .into_response()
        }
        _ => err(
            StatusCode::SERVICE_UNAVAILABLE,
            "save_failed",
            "保存できませんでした。何も保存されていません",
        ),
    }
}
