//! 週 1 の案件の見直し（項目 109）。CS が週 1 回、自分の担当の案件のうち「今週見る案件」だけを理由つきで並べる。
//!
//! - 入力は案件管理の既存の計算だけ。危ない案件の名札・最後の接触・満了までの日数・MTG の途絶は
//!   `consultant_risk::rows`（コンサルKPI の `deal_rows` を呼ぶ）、応募の減り方は `proactive` の結果。
//!   同じ計算をここに書き写さない。出す数字は案件管理の画面と同じになる。
//! - ここで決めるのは「どの理由を載せるか（点数としきい値）・並び・1 人あたりの件数」だけ。
//!   点としきい値は仮で、環境変数 `WEEKLY_REVIEW_SETTINGS` の JSON で変える。読む所は [`settings`] 1 か所
//!   （あとで監査 Turso の設定表へ移すときは、この関数だけを変える）。
//! - 次の手（CS アクションの予定日 `actionyotei`・内容 `actionnaiyou`）の保存は、
//!   `WEEKLY_REVIEW_WRITES_ENABLED` が無いと**何も起きない**（HubSpot にも台帳にも触らない）。
//!   保存するときも、案件管理の既存の書き込みの経路（`PATCH /api/crm/deals/{id}`）をそのまま呼ぶ
//!   （認可・台帳・再送・監査はそちらのまま）。
//! - 人の順位は作らない（ADR-049）。担当は名前の順に並べる。
use super::consultant_risk;
use super::listings::tools::proactive::{self, ProactiveItem, ProactiveResponse, ProactiveStatus};
use super::owner_todo::OwnerQuery;
use super::*;
use crate::handlers::cs_dashboard as cs;
use axum::{
    body::{Body, Bytes},
    extract::Path,
    http::{Method, Request as HttpRequest},
    routing::post,
};
use std::sync::OnceLock;
use tower::ServiceExt;

/// 設定の JSON（環境変数）。値はすべて仮。
pub(super) const SETTINGS_ENV: &str = "WEEKLY_REVIEW_SETTINGS";
/// 次の手の保存を開く環境変数。無ければ保存しない。
pub(super) const WRITES_ENV: &str = "WEEKLY_REVIEW_WRITES_ENABLED";
/// 次の手として書ける取引の項目（HubSpot の内部名。`src/crm/stage_rule_property_defs.json` の定義と一致）。
pub(super) const ACTION_FIELDS: [&str; 2] = ["actionyotei", "actionnaiyou"];

/// 理由ごとの点数としきい値、1 人あたりの件数。すべて仮（設定で変える）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Settings {
    /// MTG がこの日数以上空いていたら理由にする。
    pub(super) mtg_gap_days: i64,
    pub(super) mtg_gap_points: i64,
    /// 最後の接触がこの日数を超えて空いていたら理由にする。
    pub(super) contact_gap_days: i64,
    pub(super) contact_gap_points: i64,
    /// 満了までこの日数以内なら理由にする。
    pub(super) expiry_days: i64,
    pub(super) expiry_points: i64,
    /// 応募が急に減った案件（`proactive` の既存の判定）の点数。しきい値は既存の計算のものを使う。
    pub(super) applications_drop_points: i64,
    /// 危ない案件の名札 1 本あたりの点数。
    pub(super) flag_points: i64,
    /// 1 人あたりに出す件数。
    pub(super) max_per_consultant: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mtg_gap_days: 30,
            mtg_gap_points: 3,
            contact_gap_days: 30,
            contact_gap_points: 2,
            expiry_days: 90,
            expiry_points: 2,
            applications_drop_points: 3,
            flag_points: 1,
            max_per_consultant: 10,
        }
    }
}

impl Settings {
    /// 変な値（負の数・0 件など）で画面が壊れないように整える。
    fn sanitized(mut self) -> Self {
        self.mtg_gap_days = self.mtg_gap_days.clamp(0, 3_650);
        self.contact_gap_days = self.contact_gap_days.clamp(0, 3_650);
        self.expiry_days = self.expiry_days.clamp(0, 3_650);
        for points in [
            &mut self.mtg_gap_points,
            &mut self.contact_gap_points,
            &mut self.expiry_points,
            &mut self.applications_drop_points,
            &mut self.flag_points,
        ] {
            *points = (*points).clamp(0, 100);
        }
        self.max_per_consultant = self.max_per_consultant.clamp(1, 200);
        self
    }
}

/// 設定を読む。**ここ 1 か所だけ**が環境変数を読む（後で設定を移すときはここを変える）。
/// 読めなかったときは既定値を使い、そのことを人向けの文で返す。
pub(super) fn settings() -> (Settings, Option<String>) {
    settings_from(std::env::var(SETTINGS_ENV).ok().as_deref())
}

/// 設定の JSON を読み分ける（環境変数に触らずに確かめられるように分けてある）。
pub(super) fn settings_from(raw: Option<&str>) -> (Settings, Option<String>) {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return (Settings::default(), None);
    };
    match serde_json::from_str::<Settings>(raw) {
        Ok(settings) => (settings.sanitized(), None),
        Err(_) => (
            Settings::default(),
            Some(format!(
                "{SETTINGS_ENV} を読めなかったため、仮の値（1 人 {max} 件まで）で表示しています。",
                max = Settings::default().max_per_consultant
            )),
        ),
    }
}

/// 次の手の保存が開いているか。`1` か `true` のときだけ true。
pub(super) fn writes_enabled() -> bool {
    writes_enabled_from(std::env::var(WRITES_ENV).ok().as_deref())
}

/// 環境変数の値から保存の栓を決める（テストで環境変数を触らずに確かめるため分けてある）。
pub(super) fn writes_enabled_from(raw: Option<&str>) -> bool {
    raw.map(str::trim)
        .is_some_and(|v| matches!(v, "1" | "true" | "TRUE"))
}

/// 1 案件の、既存の計算の値（。ここで作らない）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Facts {
    /// 危ない案件の名札（案件管理と同じ文言）。
    pub(super) flags: Vec<String>,
    /// 満了までの日数。
    pub(super) days_left: Option<i64>,
    /// 最後の接触からの日数（記録が無ければ None、読めていなければ None）。
    pub(super) days_since_contact: Option<i64>,
    /// 最後の MTG からの日数（記録が無ければ None）。
    pub(super) mtg_days: Option<i64>,
    /// 応募が急に減った案件の文面（`proactive` が作ったもの）。
    pub(super) applications_drop: Option<String>,
}

/// 理由 1 つ。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Reason {
    pub(super) key: String,
    pub(super) text: String,
    pub(super) points: i64,
}

/// 既存の値から理由を作る（純粋関数）。
pub(super) fn reasons(facts: &Facts, settings: &Settings) -> Vec<Reason> {
    let mut out = Vec::new();
    if let Some(text) = facts
        .applications_drop
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        out.push(Reason {
            key: "applications_drop".into(),
            text: format!("応募が急に減った（{text}）"),
            points: settings.applications_drop_points,
        });
    }
    if let Some(days) = facts.mtg_days.filter(|d| *d >= settings.mtg_gap_days) {
        out.push(Reason {
            key: "mtg_gap".into(),
            text: format!("MTG が {days} 日無い"),
            points: settings.mtg_gap_points,
        });
    }
    if let Some(days) = facts
        .days_since_contact
        .filter(|d| *d > settings.contact_gap_days)
    {
        out.push(Reason {
            key: "contact_gap".into(),
            text: format!("最後の接触から {days} 日"),
            points: settings.contact_gap_points,
        });
    }
    if let Some(days) = facts
        .days_left
        .filter(|d| (0..=settings.expiry_days).contains(d))
    {
        out.push(Reason {
            key: "expiry".into(),
            text: format!("満了まで {days} 日"),
            points: settings.expiry_points,
        });
    }
    for flag in &facts.flags {
        out.push(Reason {
            key: "flag".into(),
            text: flag.clone(),
            points: settings.flag_points,
        });
    }
    out
}

/// 並べ替える前の 1 案件。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Candidate {
    pub(super) deal_id: String,
    pub(super) name: Option<String>,
    pub(super) company: Option<String>,
    pub(super) consultant: Option<String>,
    pub(super) facts: Facts,
    /// 接触の記録の数。接触の記録を読めていないときは None（画面は「未取得」と出す）。
    pub(super) n_contact: Option<i64>,
    pub(super) actionyotei: Option<String>,
    pub(super) actionnaiyou: Option<String>,
}

/// 画面に出す 1 行。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct ReviewRow {
    pub(super) deal_id: String,
    pub(super) name: Option<String>,
    pub(super) company: Option<String>,
    pub(super) consultant: Option<String>,
    pub(super) score: i64,
    pub(super) reasons: Vec<Reason>,
    pub(super) days_left: Option<i64>,
    pub(super) days_since_contact: Option<i64>,
    /// 接触の記録の数。読めていないときは null。
    pub(super) n_contact: Option<i64>,
    pub(super) mtg_days: Option<i64>,
    pub(super) actionyotei: Option<String>,
    pub(super) actionnaiyou: Option<String>,
}

/// 担当ごとの束。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct ReviewGroup {
    pub(super) consultant: String,
    pub(super) rows: Vec<ReviewRow>,
}

/// 理由の重さ → 満了の近さの順に並べ、担当ごとに件数で切る（純粋関数）。
/// 理由が 1 つも無い案件は出さない（全件の表にはしない）。
pub(super) fn review(candidates: Vec<Candidate>, settings: &Settings) -> Vec<ReviewGroup> {
    let mut groups: BTreeMap<String, Vec<ReviewRow>> = BTreeMap::new();
    for candidate in candidates {
        let reasons = reasons(&candidate.facts, settings);
        if reasons.is_empty() {
            continue;
        }
        let score = reasons.iter().map(|r| r.points).sum();
        let row = ReviewRow {
            deal_id: candidate.deal_id,
            name: candidate.name,
            company: candidate.company,
            consultant: candidate.consultant.clone(),
            score,
            reasons,
            days_left: candidate.facts.days_left,
            days_since_contact: candidate.facts.days_since_contact,
            n_contact: candidate.n_contact,
            mtg_days: candidate.facts.mtg_days,
            actionyotei: candidate.actionyotei,
            actionnaiyou: candidate.actionnaiyou,
        };
        groups
            .entry(
                candidate
                    .consultant
                    .filter(|c| !c.trim().is_empty())
                    .unwrap_or_else(|| "担当未登録".into()),
            )
            .or_default()
            .push(row);
    }
    groups
        .into_iter()
        .map(|(consultant, mut rows)| {
            rows.sort_by(|a, b| {
                b.score
                    .cmp(&a.score)
                    .then_with(|| match (a.days_left, b.days_left) {
                        (Some(x), Some(y)) => x.cmp(&y),
                        (Some(_), None) => std::cmp::Ordering::Less,
                        (None, Some(_)) => std::cmp::Ordering::Greater,
                        (None, None) => std::cmp::Ordering::Equal,
                    })
                    .then_with(|| a.deal_id.cmp(&b.deal_id))
            });
            rows.truncate(settings.max_per_consultant);
            ReviewGroup { consultant, rows }
        })
        .collect()
}

/// 既存の計算の行（`consultant_risk::rows` の 1 行）から、並べ替える前の 1 案件を作る。
/// 数字は既存の行から写すだけ（ここで数え直さない）。
pub(super) fn candidate_of(
    row: &Value,
    company: Option<&str>,
    actionyotei: Option<&str>,
    actionnaiyou: Option<&str>,
    applications_drop: Option<&str>,
) -> Candidate {
    let text = |key: &str| {
        row[key]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let number = |key: &str| row[key].as_i64();
    Candidate {
        deal_id: text("deal_id").unwrap_or_default(),
        name: text("name"),
        company: company
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        consultant: text("consultant"),
        facts: Facts {
            flags: row["flags"]
                .as_array()
                .map(|flags| {
                    flags
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            days_left: number("days_left"),
            days_since_contact: number("days_since_contact"),
            mtg_days: number("mtg_days"),
            applications_drop: applications_drop
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        },
        n_contact: number("n_contact"),
        actionyotei: actionyotei
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        actionnaiyou: actionnaiyou
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
    }
}

/// `proactive` の結果から、案件番号 → 応募の減り方の文面。既存の判定をそのまま使う。
pub(super) fn drops_of(response: &ProactiveResponse) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    let mut put = |item: &ProactiveItem| {
        out.entry(item.deal_id.clone())
            .or_insert_with(|| item.counts.clone());
    };
    for owner in &response.open {
        for item in &owner.items {
            put(item);
        }
    }
    for item in &response.acted {
        put(item);
    }
    for item in &response.expiring {
        put(item);
    }
    for item in &response.long {
        put(item);
    }
    for expired in &response.expired {
        if let Some(item) = &expired.item {
            put(item);
        }
    }
    out
}

fn applications_status(response: &ProactiveResponse) -> &'static str {
    match response.status {
        ProactiveStatus::Ready => "ready",
        ProactiveStatus::Preparing => "preparing",
        ProactiveStatus::Failed => "failed",
    }
}

/// テスターか管理者だけを通す（案件管理と同じ認可を通したあとに呼ぶ）。
async fn require_tester_or_admin(state: &AppState, session: &Session) -> Result<(), ReadError> {
    if crate::auth::consulting_testers::require(session, state)
        .await
        .is_ok()
    {
        return Ok(());
    }
    let email: String = session
        .get(SESSION_USER_KEY)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    if crate::handlers::nav::is_admin(&state.config, &email) {
        return Ok(());
    }
    Err(ReadError(
        crate::auth::consulting_testers::NotTester::STATUS,
        crate::auth::consulting_testers::NotTester::CODE,
    ))
}

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/job-copy/weekly-review", get(read))
        .route(
            "/api/job-copy/weekly-review/{deal_id}/next-action",
            post(save).route_layer(axum::middleware::from_fn(csrf)),
        )
}

/// 書き込みの CSRF（`/api/crm/*` と同じ規則）。
async fn csrf(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    if let Err(message) = crate::check_csrf(&request) {
        return (StatusCode::FORBIDDEN, format!("Forbidden: {message}")).into_response();
    }
    next.run(request).await
}

async fn read(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Query(query): Query<OwnerQuery>,
) -> Result<impl IntoResponse, ReadError> {
    let email = authorized_user(&state, &access, &session).await?;
    require_tester_or_admin(&state, &session).await?;
    query.validate()?;
    let service = listings::service(&access)?;
    let (settings, settings_problem) = settings();
    let view = owner_todo::work_view(service).await;
    let Some(snapshot) = view.snapshot.filter(|s| s.complete) else {
        return Ok((
            [(header::CACHE_CONTROL, "private, no-store")],
            Json(json!({
                "status": if view.failed { "failed" } else { "preparing" },
                "writes_enabled": writes_enabled(),
            })),
        ));
    };
    let cq = crate::handlers::call_quality::routes::cq_state()
        .map_err(|_| ReadError(StatusCode::SERVICE_UNAVAILABLE, "consulting_unavailable"))?;
    // コンサルKPI と同じシートを読むので「見ている」に数える（案件管理のアラート案件と同じ）。
    cs::note_view(Some(cs::VIEW_WAIT)).await;
    let sheets = Arc::new(
        cs::load(&cq.client, &cq.store)
            .await
            .map_err(|_| ReadError(StatusCode::SERVICE_UNAVAILABLE, "consulting_unavailable"))?,
    );
    let day = cs::data_as_of(&sheets.meta).and_then(|d| cs::date10(&d));
    let today = day.unwrap_or_else(|| owner_todo::today(chrono::Utc::now()));
    let (snapshot_copy, read_sheets) = (snapshot.clone(), sheets.clone());
    // 危ない案件の名札・最後の接触・満了までの日数・MTG の途絶は、案件管理と同じ計算を呼ぶ。
    let rows = tokio::task::spawn_blocking(move || {
        consultant_risk::rows(&read_sheets, today, &snapshot_copy)
    })
    .await
    .map_err(|_| ReadError(StatusCode::INTERNAL_SERVER_ERROR, "consulting_unavailable"))?;
    // 応募の減り方は、応募が急に減った案件の画面と同じ計算の結果（12 時間ごとの控え）を呼ぶだけ。
    let drops = proactive::current(service).await;
    let drop_texts = drops_of(&drops);
    let (owner, notice) = snapshot.selection(&query, &email);
    let field = query.field();
    let candidates: Vec<Candidate> = rows
        .iter()
        .filter(|row| {
            snapshot.matches(
                row["deal_id"].as_str().unwrap_or_default(),
                field,
                owner.as_deref(),
            )
        })
        .map(|row| {
            let id = row["deal_id"].as_str().unwrap_or_default();
            let deal = snapshot.deals.get(id);
            candidate_of(
                row,
                snapshot.companies.get(id).and_then(|c| c.1.as_deref()),
                deal.and_then(|d| d.assignment.actionyotei.as_deref()),
                deal.and_then(|d| snapshot.action_label(d.assignment.actionnaiyou.as_deref())),
                drop_texts.get(id).map(String::as_str),
            )
        })
        .collect();
    let groups = review(candidates, &settings);
    let mut problems: Vec<String> = settings_problem.into_iter().collect();
    if let Some(notice) = notice {
        problems.push(notice.to_owned());
    }
    if drops.status != ProactiveStatus::Ready {
        problems.push(
            "応募の減り方はまだ読み込めていません（応募が急に減った案件の画面と同じ集計です）。"
                .into(),
        );
    }
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(json!({
            "status": "ready",
            "as_of": day.map(|d| d.to_string()),
            "writes_enabled": writes_enabled(),
            "applications_status": applications_status(&drops),
            "applications_period": drops.recent,
            "problems": problems,
            "groups": groups,
            "settings": settings,
            "hubspot_portal_id": crate::hubspot::deep_link::hubspot_portal_id(),
            "refreshing": view.refreshing,
            "refresh_failed": view.failed,
        })),
    ))
}

#[derive(Deserialize)]
struct SaveRequest {
    operation_id: String,
    #[serde(default)]
    base: BTreeMap<String, Option<String>>,
    #[serde(default)]
    set: BTreeMap<String, Option<String>>,
}

fn save_error(status: StatusCode, code: &'static str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"code": code})),
    )
        .into_response()
}

fn valid_operation_id(id: &str) -> bool {
    (8..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// 次の手を保存する。`WEEKLY_REVIEW_WRITES_ENABLED` が無いときは、HubSpot にも台帳にも触らずに断る。
/// 開いているときは、案件管理の既存の書き込みの経路（`PATCH /api/crm/deals/{id}`）をそのまま呼ぶ。
async fn save(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Path(deal_id): Path<String>,
    body: Bytes,
) -> Response {
    if let Err(denied) = authorized_user(&state, &access, &session).await {
        return denied.into_response();
    }
    if let Err(denied) = require_tester_or_admin(&state, &session).await {
        return denied.into_response();
    }
    if let Err(denied) = valid_id(&deal_id) {
        return denied.into_response();
    }
    // 栓: 閉じていれば HubSpot も台帳も触らない。
    if !writes_enabled() {
        return save_error(StatusCode::FORBIDDEN, "weekly_review_writes_disabled");
    }
    let request: SaveRequest = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(_) => return save_error(StatusCode::BAD_REQUEST, "invalid_json"),
    };
    if !valid_operation_id(&request.operation_id) {
        return save_error(StatusCode::BAD_REQUEST, "invalid_operation_id");
    }
    let only_action_fields = |keys: &BTreeMap<String, Option<String>>| {
        keys.keys().all(|key| ACTION_FIELDS.contains(&key.as_str()))
    };
    if request.set.is_empty()
        || !only_action_fields(&request.set)
        || !only_action_fields(&request.base)
    {
        return save_error(StatusCode::BAD_REQUEST, "invalid_fields");
    }
    if request
        .set
        .keys()
        .any(|key| !request.base.contains_key(key))
    {
        return save_error(StatusCode::BAD_REQUEST, "base_required");
    }
    let forwarded = json!({
        "operation_id": request.operation_id,
        "base": request.base,
        "set": request.set,
        "stage": Value::Null,
        "objects": Value::Null,
    });
    let Ok(request) = HttpRequest::builder()
        .method(Method::PATCH)
        .uri(format!("/api/crm/deals/{deal_id}"))
        .header(header::CONTENT_TYPE, "application/json")
        // 利用者からの要求は、このハンドラに入る前に CSRF を通っている。
        .header("x-requested-with", crate::CSRF_REQUESTED_WITH_VALUE)
        .body(Body::from(forwarded.to_string()))
    else {
        return save_error(StatusCode::BAD_REQUEST, "invalid_request");
    };
    let mut request = request;
    request.extensions_mut().insert(session.clone());
    match crm_router()
        .clone()
        .with_state(state)
        .oneshot(request)
        .await
    {
        Ok(response) => response,
        Err(_) => save_error(StatusCode::BAD_GATEWAY, "crm_write_unavailable"),
    }
}

/// 既存の書き込みの経路（CRM の路由器）。書き込みの栓を開けたあとに初めて作る。
fn crm_router() -> &'static Router<Arc<AppState>> {
    static ROUTER: OnceLock<Router<Arc<AppState>>> = OnceLock::new();
    ROUTER.get_or_init(|| crate::crm::router(crate::crm::rbac::CrmAccess::from_env()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request as HttpRequest;
    use tower_sessions::{MemoryStore, Session};

    fn facts(
        flags: &[&str],
        days_left: Option<i64>,
        days_since_contact: Option<i64>,
        mtg_days: Option<i64>,
        applications_drop: Option<&str>,
    ) -> Facts {
        Facts {
            flags: flags.iter().map(|f| (*f).to_owned()).collect(),
            days_left,
            days_since_contact,
            mtg_days,
            applications_drop: applications_drop.map(str::to_owned),
        }
    }

    fn candidate(id: &str, consultant: &str, facts: Facts) -> Candidate {
        Candidate {
            deal_id: id.into(),
            name: Some(format!("架空の採用支援{id}")),
            company: Some("架空の運輸".into()),
            consultant: Some(consultant.into()),
            facts,
            n_contact: Some(1),
            actionyotei: None,
            actionnaiyou: None,
        }
    }

    /// 仮の点数としきい値で、既存の値から理由が並ぶ（数字は既存の値のまま）。
    #[test]
    fn reasons_come_from_existing_values() {
        let settings = Settings::default();
        let reasons = reasons(
            &facts(
                &["接触が30日を超えて空いている"],
                Some(52),
                Some(31),
                Some(45),
                Some("前の 8 週（9/28〜11/22）20 件 → 直近 4 週（11/23〜12/20）2 件（1 週あたり 前の 20%）"),
            ),
            &settings,
        );
        let texts: Vec<&str> = reasons.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(
            texts,
            vec![
                "応募が急に減った（前の 8 週（9/28〜11/22）20 件 → 直近 4 週（11/23〜12/20）2 件（1 週あたり 前の 20%））",
                "MTG が 45 日無い",
                "最後の接触から 31 日",
                "満了まで 52 日",
                "接触が30日を超えて空いている",
            ]
        );
        assert_eq!(
            reasons.iter().map(|r| r.points).collect::<Vec<_>>(),
            vec![3, 3, 2, 2, 1]
        );
    }

    /// しきい値の境目（ちょうどは含める・超えるは含めない）と、記録が無いときの扱い。
    #[test]
    fn reason_thresholds_follow_the_settings() {
        let settings = Settings {
            mtg_gap_days: 30,
            contact_gap_days: 30,
            expiry_days: 90,
            ..Settings::default()
        };
        let keys = |f: &Facts| {
            reasons(f, &settings)
                .iter()
                .map(|r| r.key.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            keys(&facts(&[], Some(90), Some(31), Some(30), None)),
            vec!["mtg_gap", "contact_gap", "expiry"]
        );
        assert!(keys(&facts(&[], Some(91), Some(30), Some(29), None)).is_empty());
        assert!(keys(&facts(&[], Some(-1), None, None, None)).is_empty());
        assert_eq!(
            keys(&facts(&[], None, None, None, Some("  "))),
            Vec::<String>::new(),
            "空の文面は理由にしない"
        );
        // しきい値を変えれば理由も変わる（設定で変えられる）。
        let strict = Settings {
            mtg_gap_days: 60,
            contact_gap_days: 10,
            expiry_days: 30,
            ..Settings::default()
        };
        assert_eq!(
            reasons(&facts(&[], Some(52), Some(31), Some(45), None), &strict)
                .iter()
                .map(|r| r.key.clone())
                .collect::<Vec<_>>(),
            vec!["contact_gap"]
        );
    }

    /// 理由の重さ → 満了の近さ。1 人 10 件まで。理由が無い案件は出さない。担当は名前の順。
    #[test]
    fn rows_are_sorted_by_weight_then_expiry_and_capped_per_consultant() {
        let settings = Settings::default();
        let mut candidates = vec![
            // 担当 A: 軽い（満了だけ）・満了が遠い
            candidate(
                "201",
                "架空の担当A",
                facts(&[], Some(80), None, Some(29), None),
            ),
            // 担当 A: 重い（MTG と満了）・満了が近い
            candidate(
                "202",
                "架空の担当A",
                facts(&[], Some(10), None, Some(30), None),
            ),
            // 担当 A: 同じ重さ・満了が遠い
            candidate(
                "203",
                "架空の担当A",
                facts(&[], Some(80), None, Some(45), None),
            ),
            // 担当 A: 理由なし（出さない）
            candidate("204", "架空の担当A", Facts::default()),
            // 担当 B
            candidate(
                "301",
                "架空の担当B",
                facts(&["満足度が4以下"], None, None, None, None),
            ),
        ];
        // 担当 A に、軽い案件を 11 件足す（合計 14 件。10 件で切れる）。
        for id in 400..411 {
            candidates.push(candidate(
                &id.to_string(),
                "架空の担当A",
                facts(&["満足度が4以下"], None, None, None, None),
            ));
        }
        let groups = review(candidates, &settings);
        assert_eq!(
            groups
                .iter()
                .map(|g| g.consultant.as_str())
                .collect::<Vec<_>>(),
            vec!["架空の担当A", "架空の担当B"]
        );
        let a = &groups[0].rows;
        assert_eq!(a.len(), 10, "1 人 10 件まで");
        assert_eq!(a[0].deal_id, "202", "重い・満了が近い");
        assert_eq!(a[1].deal_id, "203", "同じ重さなら満了が近い順");
        assert_eq!(a[2].deal_id, "201", "軽い案件は後ろ");
        assert!(
            !a.iter().any(|r| r.deal_id == "204"),
            "理由が無い案件は出さない"
        );
        assert!(!a.iter().any(|r| r.deal_id == "410"), "11 件目以降は切れる");
        assert_eq!(groups[1].rows.len(), 1);
        // 点数は理由の点数の合計。
        assert_eq!(a[0].score, 3 + 2);
        assert_eq!(a[2].score, 2);
    }

    /// 既存の計算の行から数字をそのまま写す（数え直さない）。
    #[test]
    fn candidate_copies_the_existing_row_values() {
        let row = json!({
            "deal_id": "101",
            "name": "架空の採用支援A",
            "consultant": "架空の担当A",
            "flags": ["満了まで60日以内", "接触の記録が無い"],
            "days_left": 13,
            "days_since_contact": 1,
            "n_contact": 3,
            "mtg_days": 45,
        });
        let candidate = candidate_of(
            &row,
            Some("架空の運輸A"),
            Some("2026-10-21"),
            Some("電話"),
            Some("前の 8 週 20 件 → 直近 4 週 2 件"),
        );
        assert_eq!(candidate.deal_id, "101");
        assert_eq!(candidate.facts.days_left, Some(13));
        assert_eq!(candidate.facts.days_since_contact, Some(1));
        assert_eq!(candidate.facts.mtg_days, Some(45));
        assert_eq!(candidate.n_contact, Some(3));
        assert_eq!(
            candidate.facts.flags,
            vec!["満了まで60日以内", "接触の記録が無い"]
        );
        assert_eq!(candidate.company.as_deref(), Some("架空の運輸A"));
        assert_eq!(candidate.actionyotei.as_deref(), Some("2026-10-21"));
        assert_eq!(candidate.actionnaiyou.as_deref(), Some("電話"));
        // 記録が無い・読めていない値は None のまま（0 にしない）。
        let empty = candidate_of(&json!({"deal_id": "102"}), None, None, None, None);
        assert_eq!(empty.facts, Facts::default());
        assert_eq!(empty.consultant, None);
    }

    /// 設定の JSON。読めないときは既定値に戻し、そのことを知らせる。
    #[test]
    fn settings_are_read_from_json_and_fall_back() {
        let (defaults, problem) = settings_from(None);
        assert_eq!(defaults, Settings::default());
        assert!(problem.is_none());
        let (custom, problem) = settings_from(Some(
            r#"{"mtg_gap_days":45,"mtg_gap_points":5,"max_per_consultant":3}"#,
        ));
        assert_eq!(custom.mtg_gap_days, 45);
        assert_eq!(custom.mtg_gap_points, 5);
        assert_eq!(custom.max_per_consultant, 3);
        assert_eq!(custom.expiry_days, Settings::default().expiry_days);
        assert!(problem.is_none());
        let (broken, problem) = settings_from(Some("{"));
        assert_eq!(broken, Settings::default());
        assert!(problem.is_some());
        // 変な値は整える（0 件・負の点数で画面が壊れない）。
        let (fixed, _) = settings_from(Some(
            r#"{"max_per_consultant":0,"mtg_gap_points":-5,"expiry_days":-1}"#,
        ));
        assert_eq!(fixed.max_per_consultant, 1);
        assert_eq!(fixed.mtg_gap_points, 0);
        assert_eq!(fixed.expiry_days, 0);
    }

    /// 保存の栓。`WEEKLY_REVIEW_WRITES_ENABLED` が無ければ・`1`/`true` 以外なら開かない。
    #[test]
    fn writes_are_off_unless_the_environment_variable_says_so() {
        for raw in [
            None,
            Some(""),
            Some("  "),
            Some("0"),
            Some("false"),
            Some("yes"),
            Some("on"),
        ] {
            assert!(!writes_enabled_from(raw), "{raw:?}");
        }
        for raw in [Some("1"), Some("true"), Some("TRUE"), Some(" 1 ")] {
            assert!(writes_enabled_from(raw), "{raw:?}");
        }
    }

    /// 環境変数を触る試験は 1 本ずつ動かす（並走すると、ほかの試験が外した栓を読んでしまう）。
    static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    async fn env_lock() -> tokio::sync::MutexGuard<'static, ()> {
        ENV_LOCK.lock().await
    }

    async fn session(email: &str) -> Session {
        let session = Session::new(None, Arc::new(MemoryStore::default()), None);
        session.insert(SESSION_USER_KEY, email).await.unwrap();
        session
            .insert(SESSION_LOGIN_METHOD_KEY, LOGIN_METHOD_GOOGLE_OIDC)
            .await
            .unwrap();
        session
    }

    fn access() -> Access {
        Access {
            service: None,
            images: None,
            drive_listings: BTreeSet::new(),
            drive_config_error: None,
            snapshot_reader: None,
            snapshot_cache: Arc::new(tokio::sync::Mutex::new(None)),
            resolved_jobs: Arc::new(tokio::sync::Mutex::new(BTreeMap::new())),
            moc_drive: Ok(None),
            moc_path: None,
        }
    }

    async fn save_request(state: Arc<AppState>, body: Value) -> (StatusCode, Value) {
        let session = session("tester@example.test").await;
        let mut request = HttpRequest::builder()
            .method(Method::POST)
            .uri("/api/job-copy/weekly-review/101/next-action")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-requested-with", crate::CSRF_REQUESTED_WITH_VALUE)
            .body(Body::from(body.to_string()))
            .unwrap();
        request.extensions_mut().insert(session);
        let response = router()
            .layer(Extension(access()))
            .with_state(state)
            .oneshot(request)
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn state_with_fake_hubspot() -> (
        Arc<AppState>,
        Arc<crate::consulting_sync::fake_hubspot::FakeHubSpot>,
    ) {
        let mut state = super::super::integration_tests::moc_state();
        let (fake, client) = crate::consulting_sync::fake_hubspot::start(Default::default()).await;
        let inner = Arc::get_mut(&mut state).unwrap();
        inner.crm_hubspot = Some(Arc::new(client));
        inner.config.consulting_testers =
            crate::auth::consulting_testers::ConsultingTesters::from_list("tester@example.test");
        (state, fake)
    }

    fn body() -> Value {
        json!({
            "operation_id": "weekly-review-1",
            "base": {"actionyotei": null, "actionnaiyou": null},
            "set": {"actionyotei": "2027-01-08", "actionnaiyou": "call"},
        })
    }

    /// 栓が閉じているときは、HubSpot に 1 回も飛ばずに断る（保存は起きない）。
    #[tokio::test]
    async fn saving_is_refused_without_the_environment_variable() {
        let _guard = env_lock().await;
        let (state, fake) = state_with_fake_hubspot().await;
        std::env::remove_var(WRITES_ENV);
        let (status, body) = save_request(state, body()).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["code"], "weekly_review_writes_disabled");
        assert!(
            fake.paths().is_empty(),
            "HubSpot に何も送っていない: {:?}",
            fake.paths()
        );
    }

    /// 栓が開いていても、CRM の既存の栓が閉じていれば保存は起きない（既存の経路をそのまま通す）。
    #[tokio::test]
    async fn saving_goes_through_the_existing_write_path_and_keeps_its_gate() {
        let _guard = env_lock().await;
        let (state, fake) = state_with_fake_hubspot().await;
        std::env::set_var(WRITES_ENV, "1");
        std::env::remove_var("CRM_WRITES_ENABLED");
        std::env::remove_var("CRM_WRITE_DEAL_ALLOWLIST");
        let (status, body) = save_request(state, body()).await;
        std::env::remove_var(WRITES_ENV);
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(
            body["error"], "writes_disabled",
            "既存の経路の応答がそのまま返る"
        );
        assert!(
            fake.paths().is_empty(),
            "HubSpot に何も送っていない: {:?}",
            fake.paths()
        );
    }

    /// 次の手以外の項目は、この口からは書けない。
    #[tokio::test]
    async fn only_the_next_action_fields_can_be_written() {
        let _guard = env_lock().await;
        let (state, fake) = state_with_fake_hubspot().await;
        std::env::set_var(WRITES_ENV, "1");
        for (body, code) in [
            (
                json!({"operation_id": "weekly-review-1", "base": {"teian": null}, "set": {"teian": "x"}}),
                "invalid_fields",
            ),
            (
                json!({"operation_id": "weekly-review-1", "base": {}, "set": {"actionyotei": "2027-01-08"}}),
                "base_required",
            ),
            (
                json!({"operation_id": "short", "base": {}, "set": {"actionyotei": "2027-01-08"}}),
                "invalid_operation_id",
            ),
            (
                json!({"set": {"actionyotei": "2027-01-08"}}),
                "invalid_json",
            ),
        ] {
            let (status, answer) = save_request(state.clone(), body).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{code}");
            assert_eq!(answer["code"], code);
        }
        std::env::remove_var(WRITES_ENV);
        assert!(
            fake.paths().is_empty(),
            "HubSpot に何も送っていない: {:?}",
            fake.paths()
        );
    }

    /// CSRF の規則は案件管理のほかの書き込みと同じ（ヘッダーの無い書き込みは通さない）。
    #[tokio::test]
    async fn saving_needs_the_csrf_header() {
        let _guard = env_lock().await;
        let (state, _fake) = state_with_fake_hubspot().await;
        std::env::set_var(WRITES_ENV, "1");
        let session = session("tester@example.test").await;
        let mut request = HttpRequest::builder()
            .method(Method::POST)
            .uri("/api/job-copy/weekly-review/101/next-action")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body().to_string()))
            .unwrap();
        request.extensions_mut().insert(session);
        let response = router()
            .layer(Extension(access()))
            .with_state(state)
            .oneshot(request)
            .await
            .unwrap();
        std::env::remove_var(WRITES_ENV);
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
}
