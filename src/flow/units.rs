//! ユニットに所属する人の一覧 (担当の対応表 (3-2) に足す)。
//!
//! - 役割 (1 役割 1 人) とは別に、「この人はこのユニット」を持つ。1 人は 1 つのユニットにだけ入る
//! - 候補は HubSpot の担当者のチームの名前。**管理者が画面で確かめた人だけ** を保存し、ほかの部品にはそれだけを渡す
//! - HubSpot は担当者の一覧を読むだけ (10 分覚える)。保存は監査 Turso の `flow_settings` の 1 行 (`unit_members`)
//! - 確かめた後に、チームが変わった・退職した・一覧に見つからない人には「確かめ直してください」と出す。
//!   保存した所属は自動で書き換えないが、確かめ直すまではどのユニットにも入れない (D106。異動した人の中身を
//!   前のユニット長に見せないため)。ほかの部品には、ユニットごとの人数だけを渡す
//! - ユニット長は、判定に使う決まりの表の役割 (確かめた対応を重ねたもの) から読む ([`leads_of`] の 1 か所)
//!
//! ほかの部品が使う口は [`load`] と [`Units`] だけ。ユニットの名前は、ユニット長の鍵
//! (「ユニット長:名前」) と同じ文字で合わせる。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::{routing, Extension, Router};
use serde::{Deserialize, Serialize};
use tower_sessions::Session;
use ts_rs::TS;

use super::detect::{jst, OwnerInfo};
use super::roles::{csrf_ok, err, json_response, read_owners, who, Ctx};
use super::roles_guess::OwnerFact;
use super::rules::{split_role_key, UNIT_LEAD};
use super::worker::{load_settings, FlowState, StoredSettings};
use crate::audit::AuditDb;
use crate::AppState;

/// 保存する鍵 (`flow_settings`)
pub const KEY: &str = "unit_members";
/// ユニットの名前の長さの上限
const MAX_UNIT_CHARS: usize = 40;
/// 担当者の一覧を覚える時間
const OWNERS_TTL: Duration = Duration::from_secs(10 * 60);

// ---------------------------------------------------------------------------
// ほかの部品が使う口
// ---------------------------------------------------------------------------

/// 確かめた所属 1 人分。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub email: String,
    pub unit: String,
    /// 確かめた時点の HubSpot のチーム (変わったら印を付けるため)
    #[serde(default)]
    pub teams: Vec<String>,
    #[serde(default)]
    pub decided_by: String,
    #[serde(default)]
    pub decided_at: String,
}

/// いま使ってよい所属と、ユニット長。確かめていない人・確かめ直しが要る人は入らない (= 分からない)。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Units {
    members: Vec<Member>,
    /// ユニット → 確かめ直しが要る人の数
    rechecks: BTreeMap<String, usize>,
    /// ユニット → ユニット長のメール
    leads: BTreeMap<String, String>,
}

fn same(a: &str, b: &str) -> bool {
    !a.trim().is_empty() && a.trim().eq_ignore_ascii_case(b.trim())
}

impl Units {
    /// 試験用: 人 (メール, ユニット)・ユニット長 (ユニット, メール)・確かめ直し (ユニット, 人数)
    #[cfg(test)]
    pub(crate) fn for_test(
        members: &[(&str, &str)],
        leads: &[(&str, &str)],
        rechecks: &[(&str, usize)],
    ) -> Self {
        Units {
            members: members
                .iter()
                .map(|(email, unit)| Member {
                    email: email.to_string(),
                    unit: unit.to_string(),
                    ..Default::default()
                })
                .collect(),
            rechecks: rechecks.iter().map(|(u, n)| (u.to_string(), *n)).collect(),
            leads: leads
                .iter()
                .map(|(u, e)| (u.to_string(), e.to_string()))
                .collect(),
        }
    }

    /// ユニットの人のメール (メールの順)。確かめた人がいなければ空
    pub fn members(&self, unit: &str) -> Vec<&str> {
        self.members
            .iter()
            .filter(|m| m.unit == unit.trim())
            .map(|m| m.email.as_str())
            .collect()
    }

    /// 前にこのユニットで確かめたが、確かめ直すまで入れない人の数
    pub fn rechecks(&self, unit: &str) -> usize {
        self.rechecks.get(unit.trim()).copied().unwrap_or(0)
    }

    /// その人のユニット。確かめていない・確かめ直しが要るなら `None`
    pub fn unit_of(&self, email: &str) -> Option<&str> {
        self.members
            .iter()
            .find(|m| same(&m.email, email))
            .map(|m| m.unit.as_str())
    }

    /// ユニットのユニット長のメール。確かめていなければ `None`
    pub fn lead(&self, unit: &str) -> Option<&str> {
        self.leads.get(unit.trim()).map(String::as_str)
    }

    /// その人がユニット長のユニット
    pub fn units_of_lead(&self, email: &str) -> Vec<&str> {
        self.leads
            .iter()
            .filter(|(_, lead)| same(lead, email))
            .map(|(unit, _)| unit.as_str())
            .collect()
    }

    /// ユニット長のユニットの人 (本人は除く)。ユニット長でなければ空
    pub fn people_of_lead(&self, email: &str) -> Vec<&str> {
        self.units_of_lead(email)
            .into_iter()
            .flat_map(|unit| self.members(unit))
            .filter(|m| !same(m, email))
            .collect()
    }
}

/// 保存された所属を読む。形が読めなければ `Err` (空とみなして「だれもいない」と出さないため)
pub(super) fn parse_members(raw: &str) -> Result<Vec<Member>, String> {
    let mut members: Vec<Member> =
        serde_json::from_str(raw).map_err(|_| "ユニットの所属の形が読めません".to_string())?;
    members.sort_by_key(|m| m.email.to_lowercase());
    Ok(members)
}

/// ユニット → ユニット長のメール。ユニット長を読むのはここだけ。
/// 決まりの表か確かめた対応を読めないときは `None` (だれもユニット長とみなさない)
pub(super) fn leads_of(s: &StoredSettings) -> Option<BTreeMap<String, String>> {
    if s.unreadable || s.roles_unreadable {
        return None;
    }
    Some(
        FlowState::effective(s)
            .roles
            .into_iter()
            .filter_map(|(key, email)| {
                let (role, unit) = split_role_key(&key);
                let (unit, email) = (unit.trim(), email.trim());
                (role == UNIT_LEAD && !unit.is_empty() && !email.is_empty())
                    .then(|| (unit.to_string(), email.to_string()))
            })
            .collect(),
    )
}

/// 保存された所属の全部 (確かめ直しが要る人も入る。この中だけで使う)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Stored {
    members: Vec<Member>,
    leads: BTreeMap<String, String>,
}

impl Stored {
    /// いまの担当者の一覧と比べて、使ってよい分だけにする
    fn current(self, owners: &Owners) -> Units {
        let mut rechecks = BTreeMap::new();
        let mut members = Vec::new();
        for m in self.members {
            if recheck_reason(&m, owners).is_empty() {
                members.push(m);
            } else {
                *rechecks.entry(m.unit).or_default() += 1;
            }
        }
        Units {
            members,
            rechecks,
            leads: self.leads,
        }
    }
}

fn load_stored(audit: &AuditDb) -> Result<(Stored, String), String> {
    let s = load_settings(audit).ok_or("設定の記録を読めません")?;
    if s.unit_members_unreadable {
        return Err("ユニットの所属の形が読めません".into());
    }
    let leads = leads_of(&s).ok_or("決まりの表か、確かめた対応の形が読めません")?;
    Ok((
        Stored {
            members: s.unit_members,
            leads,
        },
        s.unit_members_version,
    ))
}

/// いま使ってよい所属を読む (監査 Turso の SELECT 1 回。`spawn_blocking` の中で呼ぶ)。
/// `owners` は [`super::read::read_owners`] の結果。チームが変わった・退職した・見つからない人を外すために要る
pub fn load(audit: &AuditDb, owners: &HashMap<String, OwnerInfo>) -> Result<Units, String> {
    let owners = owner_facts(owners);
    load_stored(audit).map(|(stored, _)| stored.current(&owners))
}

/// 担当者の一覧を、所属と比べる形にする
fn owner_facts(owners: &HashMap<String, OwnerInfo>) -> Owners {
    let list = owners
        .iter()
        .map(|(id, o)| OwnerFact {
            id: id.clone(),
            email: o.email.clone(),
            name: o.name.clone(),
            archived: !o.active,
            teams: o.teams.clone(),
            user_id: None,
        })
        .collect();
    Owners {
        list,
        truncated: false,
    }
}

/// 読んである設定から、いま使ってよい所属を作る (DB は読まない)。
/// 所属・ユニット長の形が読めないか、担当者の一覧がまだ無ければ `None`
pub(super) fn from_settings(
    s: &StoredSettings,
    owners: &HashMap<String, OwnerInfo>,
) -> Option<Units> {
    if s.unit_members_unreadable || owners.is_empty() {
        return None;
    }
    let stored = Stored {
        members: s.unit_members.clone(),
        leads: leads_of(s)?,
    };
    Some(stored.current(&owner_facts(owners)))
}

// ---------------------------------------------------------------------------
// 画面
// ---------------------------------------------------------------------------

/// 画面の 1 行 (1 人)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
pub struct FlowUnitPerson {
    pub email: String,
    pub name: String,
    /// いまの HubSpot のチーム
    pub teams: Vec<String>,
    /// 確かめたユニット (確かめていなければ空)
    pub unit: String,
    /// 確かめ直してほしい理由 (無ければ空)
    pub recheck: String,
    pub decided_by: String,
    pub decided_at: String,
}

/// ユニット 1 つ。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
pub struct FlowUnitSummary {
    pub unit: String,
    /// 確かめたユニット長のメール (いなければ空)
    pub lead: String,
    /// いま使っている人数 (確かめ直しが要る人は入らない)
    pub members: u32,
    /// 確かめ直しが要る人数
    pub rechecks: u32,
    /// 気を付けること (無ければ空)
    pub note: String,
}

/// `GET /api/flow/units` の応答。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
pub struct FlowUnitsResponse {
    /// 保存するときに、ほかの保存が先に入っていないかを確かめる印
    pub version: String,
    pub people: Vec<FlowUnitPerson>,
    pub units: Vec<FlowUnitSummary>,
    /// 読めなかったこと
    pub problems: Vec<String>,
}

/// 1 人分の保存。`unit` が空なら、確かめを外す。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, TS)]
pub struct FlowUnitChange {
    pub email: String,
    pub unit: String,
}

/// `PUT /api/flow/units` の要求。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, TS)]
pub struct FlowUnitsSave {
    pub version: String,
    pub changes: Vec<FlowUnitChange>,
}

#[cfg(test)]
pub(crate) fn export_ts(cfg: &ts_rs::Config) {
    FlowUnitsResponse::export_all(cfg).expect("FlowUnitsResponse");
    FlowUnitsSave::export_all(cfg).expect("FlowUnitsSave");
}

/// 担当者の一覧 (1 人 1 行。同じメールなら有効な方)
#[derive(Debug, Clone, Default)]
struct Owners {
    list: Vec<OwnerFact>,
    /// 上限で途中までしか読めていない (見つからない人を退職とみなさない)
    truncated: bool,
}

impl Owners {
    fn find(&self, email: &str) -> Option<&OwnerFact> {
        let mut hits = self.list.iter().filter(|o| same(&o.email, email));
        let first = hits.next()?;
        if first.archived {
            hits.find(|o| !o.archived).or(Some(first))
        } else {
            Some(first)
        }
    }
}

fn team_set(teams: &[String]) -> BTreeSet<&str> {
    teams.iter().map(|t| t.trim()).collect()
}

/// 確かめ直してほしい理由 (無ければ空)。
fn recheck_reason(m: &Member, owners: &Owners) -> &'static str {
    match owners.find(&m.email) {
        None if owners.truncated => "",
        None => "HubSpot の担当者に見つかりません。確かめ直してください",
        Some(o) if o.archived => "HubSpot でアーカイブ済み（退職など）です。確かめ直してください",
        Some(o) if team_set(&o.teams) != team_set(&m.teams) => {
            "確かめた後に HubSpot のチームが変わりました。確かめ直してください"
        }
        Some(_) => "",
    }
}

/// 画面の中身を作る (純粋関数)。`owners` が無ければ、確かめた人だけを出す。
fn respond(
    units: &Stored,
    version: &str,
    owners: Option<&Owners>,
    problems: Vec<String>,
) -> FlowUnitsResponse {
    let person = |email: &str, o: Option<&OwnerFact>| {
        let m = units.members.iter().find(|m| same(&m.email, email));
        FlowUnitPerson {
            email: email.trim().to_string(),
            name: o.map(|o| o.name.clone()).unwrap_or_default(),
            teams: o.map(|o| o.teams.clone()).unwrap_or_default(),
            unit: m.map(|m| m.unit.clone()).unwrap_or_default(),
            recheck: match (m, owners) {
                (Some(m), Some(owners)) => recheck_reason(m, owners).to_string(),
                _ => String::new(),
            },
            decided_by: m.map(|m| m.decided_by.clone()).unwrap_or_default(),
            decided_at: m.map(|m| m.decided_at.clone()).unwrap_or_default(),
        }
    };
    let mut people: BTreeMap<String, FlowUnitPerson> = BTreeMap::new();
    for o in owners.iter().flat_map(|o| &o.list) {
        if !o.archived && o.email.contains('@') {
            people
                .entry(o.email.trim().to_lowercase())
                .or_insert_with(|| person(&o.email, Some(o)));
        }
    }
    for m in &units.members {
        people
            .entry(m.email.trim().to_lowercase())
            .or_insert_with(|| person(&m.email, owners.and_then(|o| o.find(&m.email))));
    }
    let mut people: Vec<FlowUnitPerson> = people.into_values().collect();
    // 確かめ直す人を先に。後は名前の順
    people.sort_by(|a, b| {
        (a.recheck.is_empty(), &a.name, &a.email).cmp(&(b.recheck.is_empty(), &b.name, &b.email))
    });
    let names: BTreeSet<&str> = units
        .members
        .iter()
        .map(|m| m.unit.as_str())
        .chain(units.leads.keys().map(String::as_str))
        .collect();
    let summary = names
        .into_iter()
        .map(|unit| {
            let lead = units.leads.get(unit).cloned().unwrap_or_default();
            let all = units.members.iter().filter(|m| m.unit == unit);
            let (keep, again): (Vec<&Member>, Vec<&Member>) =
                all.partition(|m| owners.is_none_or(|o| recheck_reason(m, o).is_empty()));
            let (members, rechecks) = (keep.len() as u32, again.len() as u32);
            let note = if members + rechecks == 0 {
                "ユニット長だけが確かまっていて、人がいません。ユニットの名前が違っていないか見てください"
            } else if lead.is_empty() {
                "ユニット長が確かまっていません"
            } else {
                ""
            };
            FlowUnitSummary {
                unit: unit.to_string(),
                lead,
                members,
                rechecks,
                note: note.to_string(),
            }
        })
        .collect();
    FlowUnitsResponse {
        version: version.to_string(),
        people,
        units: summary,
        problems,
    }
}

/// 変更を当てる (純粋関数)。1 つでも通らなければ、何も変えない。
fn apply(
    units: &Stored,
    changes: &[FlowUnitChange],
    owners: &Owners,
    by: &str,
    at: &str,
) -> Result<Vec<Member>, String> {
    if changes.is_empty() {
        return Err("変える人を選んでください".into());
    }
    let mut members = units.members.clone();
    let mut seen = BTreeSet::new();
    for c in changes {
        let (email, unit) = (c.email.trim(), c.unit.trim());
        if !seen.insert(email.to_lowercase()) {
            return Err("同じ人が 2 回入っています".into());
        }
        members.retain(|m| !same(&m.email, email));
        if unit.is_empty() {
            continue;
        }
        if unit.chars().count() > MAX_UNIT_CHARS || unit.chars().any(char::is_control) {
            return Err(format!(
                "ユニットの名前は {MAX_UNIT_CHARS} 字までの 1 行にしてください"
            ));
        }
        let owner = owners
            .find(email)
            .filter(|o| !o.archived)
            .ok_or("HubSpot の有効な担当者にいない人は、確かめられません")?;
        members.push(Member {
            email: owner.email.trim().to_string(),
            unit: unit.to_string(),
            teams: owner.teams.clone(),
            decided_by: by.to_string(),
            decided_at: at.to_string(),
        });
    }
    members.sort_by_key(|m| m.email.to_lowercase());
    Ok(members)
}

/// 読んだときの版から変わっていなければ書く。変わっていたら何も書かずに `false`。
fn save(
    audit: &AuditDb,
    members: &[Member],
    version: &str,
    by: &str,
    at: &str,
) -> Result<bool, String> {
    let value = serde_json::to_string(members).map_err(|e| e.to_string())?;
    audit
        .turso()
        .query(
            "INSERT INTO flow_settings (key, value, updated_by, updated_at)
             SELECT ?1, ?2, ?3, ?4
             WHERE IFNULL((SELECT updated_at FROM flow_settings WHERE key = ?1), '') = ?5
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_by = excluded.updated_by, updated_at = excluded.updated_at
             RETURNING key",
            &[&KEY, &value, &by, &at, &version],
        )
        .map(|rows| !rows.is_empty())
        .map_err(|e| format!("設定の記録に書けません: {e}"))
}

/// 担当者の一覧 (10 分覚える。`fresh` で読み直す)。
async fn owners(state: &AppState, fresh: bool) -> Result<Arc<Owners>, String> {
    static CACHE: OnceLock<Mutex<Option<(Instant, Arc<Owners>)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Mutex::default);
    let lock = || cache.lock().unwrap_or_else(|e| e.into_inner());
    if !fresh {
        if let Some((at, o)) = lock().as_ref() {
            if at.elapsed() < OWNERS_TTL {
                return Ok(o.clone());
            }
        }
    }
    let client = state
        .crm_hubspot()
        .ok_or("HubSpot の鍵が設定されていません")?;
    let (list, truncated) = read_owners(&client).await.map_err(|e| {
        format!(
            "HubSpot の担当者の一覧を読めませんでした（{}）",
            e.error_kind()
        )
    })?;
    let owners = Arc::new(Owners { list, truncated });
    *lock() = Some((Instant::now(), owners.clone()));
    Ok(owners)
}

/// ルート (認可は [`super::roles::router`] と同じ。オーナーと管理者だけ)。
pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/flow/units", routing::get(read).put(put))
}

#[derive(Debug, Default, Deserialize)]
struct ReadQuery {
    /// `1` で、担当者の一覧を読み直す
    refresh: Option<String>,
}

fn unavailable(code: &str, message: &str) -> Response {
    err(StatusCode::SERVICE_UNAVAILABLE, code, message)
}

#[allow(clippy::result_large_err)]
async fn stored(state: &AppState) -> Result<(AuditDb, Stored, String), Response> {
    let audit = state.audit.clone().ok_or_else(|| {
        unavailable(
            "audit_unavailable",
            "監査 DB に接続していないため、所属を読めません",
        )
    })?;
    let db = audit.clone();
    match tokio::task::spawn_blocking(move || load_stored(&db)).await {
        Ok(Ok((units, version))) => Ok((audit, units, version)),
        Ok(Err(e)) => Err(unavailable("units_unreadable", &e)),
        Err(_) => Err(unavailable("units_unreadable", "所属を読めませんでした")),
    }
}

async fn read(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Query(q): Query<ReadQuery>,
) -> Response {
    if let Err(r) = who(&session, &state, &ctx).await {
        return r;
    }
    let (_, units, version) = match stored(&state).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    match owners(&state, q.refresh.as_deref() == Some("1")).await {
        Ok(o) => {
            let problems = o
                .truncated
                .then(|| "担当者の一覧が上限で途中までしか読めていません".to_string());
            json_response(respond(
                &units,
                &version,
                Some(&o),
                problems.into_iter().collect(),
            ))
        }
        Err(e) => json_response(respond(&units, &version, None, vec![e])),
    }
}

async fn put(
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
    let w = match who(&session, &state, &ctx).await {
        Ok(w) => w,
        Err(r) => return r,
    };
    let bad = |m: &str| err(StatusCode::BAD_REQUEST, "bad_request", m);
    let Ok(bytes) = axum::body::to_bytes(request.into_body(), 256 * 1024).await else {
        return bad("送った内容を読めません");
    };
    let Ok(req) = serde_json::from_slice::<FlowUnitsSave>(&bytes) else {
        return bad("送った内容の形が違います");
    };
    let (audit, units, version) = match stored(&state).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let conflict = || {
        err(
            StatusCode::CONFLICT,
            "changed",
            "ほかの保存が先に入ったため、保存していません。読み直して、もう一度押してください",
        )
    };
    if version != req.version {
        return conflict();
    }
    // 確かめた時点のチームを残すので、担当者の一覧が読めなければ保存しない
    let owners = match owners(&state, false).await {
        Ok(o) => o,
        Err(e) => return unavailable("owners_unreadable", &format!("{e}。何も保存されていません")),
    };
    let at = chrono::Utc::now().with_timezone(&jst()).to_rfc3339();
    let members = match apply(&units, &req.changes, &owners, &w.email, &at) {
        Ok(m) => m,
        Err(e) => return bad(&format!("{e}。何も保存されていません")),
    };
    let next = Stored { members, ..units };
    let (to_save, stamp) = (next.members.clone(), at.clone());
    let saved =
        tokio::task::spawn_blocking(move || save(&audit, &to_save, &version, &w.email, &stamp))
            .await;
    match saved {
        Ok(Ok(true)) => json_response(respond(&next, &at, Some(&owners), Vec::new())),
        Ok(Ok(false)) => conflict(),
        _ => unavailable(
            "save_failed",
            "保存できたか確かめられません。画面を開き直して、状態を確かめてください",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEAD: &str = "lead@example.com";
    const A: &str = "a@example.com";
    const B: &str = "b@example.com";

    fn owner(email: &str, teams: &[&str], archived: bool) -> OwnerFact {
        OwnerFact {
            id: email.into(),
            email: email.into(),
            name: format!("架空 {email}"),
            archived,
            teams: teams.iter().map(|t| t.to_string()).collect(),
            user_id: None,
        }
    }

    fn owners_of(list: Vec<OwnerFact>) -> Owners {
        Owners {
            list,
            truncated: false,
        }
    }

    fn set(email: &str, unit: &str) -> FlowUnitChange {
        FlowUnitChange {
            email: email.into(),
            unit: unit.into(),
        }
    }

    #[test]
    fn 確かめた人だけを返し_ユニット長から自分のユニットの人を引ける() {
        let owners = owners_of(vec![
            owner(LEAD, &["架空チーム"], false),
            owner(A, &["架空チーム"], false),
            owner(B, &["架空チーム"], false),
        ]);
        // 確かめた対応は、決まりの表の役割に重ねて読む (決まりの表にだけあるユニット長も入る)
        let mut cfg = crate::flow::rules::FlowConfig::default_rules();
        cfg.roles
            .insert("ユニット長:第2".into(), "lead2@example.com".into());
        let mut settings = StoredSettings {
            config: Some(cfg),
            confirmed_roles: Some(BTreeMap::from([
                ("ユニット長:第1".to_string(), "Lead@example.com".to_string()),
                ("SV".to_string(), "x@example.com".to_string()),
            ])),
            ..Default::default()
        };
        let leads = leads_of(&settings).unwrap();
        assert_eq!(leads.len(), 2);
        assert_eq!(leads["第2"], "lead2@example.com");
        settings.roles_unreadable = true;
        assert!(leads_of(&settings).is_none());
        let base = Stored {
            members: vec![],
            leads,
        };
        // チームが同じでも、確かめるまでは分からない
        assert!(base.clone().current(&owners).unit_of(A).is_none());
        let members = apply(
            &base,
            &[
                set(LEAD, "第1"),
                set("A@example.com", " 第1 "),
                set(B, "第2"),
            ],
            &owners,
            "admin@example.com",
            "2026-12-30T10:00:00+09:00",
        )
        .unwrap();
        let stored = Stored { members, ..base };
        let units = stored.clone().current(&owners);
        assert_eq!(units.members("第1"), [A, LEAD]);
        assert_eq!(units.unit_of("B@EXAMPLE.com"), Some("第2"));
        assert_eq!(units.people_of_lead(LEAD), [A]);
        assert!(units.people_of_lead(A).is_empty());
        assert_eq!(units.people_of_lead("lead2@example.com"), [B]);
        // 移すと前のユニットから外れ、空にすると分からないに戻る
        let moved = apply(&stored, &[set(A, "第2"), set(B, "")], &owners, "x", "t").unwrap();
        assert_eq!(moved.iter().filter(|m| m.email == A).count(), 1);
        assert!(!moved.iter().any(|m| m.email == B));
    }

    #[test]
    fn 確かめ直しが要る人は_直すまでどのユニットにも入れず人数だけ出す() {
        let member = |email: &str| Member {
            email: email.into(),
            unit: "第1".into(),
            teams: vec!["架空チーム".into()],
            ..Default::default()
        };
        let units = Stored {
            members: vec![
                member(A),
                member(B),
                member("gone@example.com"),
                member(LEAD),
            ],
            leads: BTreeMap::new(),
        };
        let mut owners = owners_of(vec![
            owner(A, &["別のチーム"], false),
            owner(B, &["架空チーム"], true),
            owner(LEAD, &["架空チーム"], false),
        ]);
        let r = respond(&units, "", Some(&owners), vec![]);
        let why = |r: &FlowUnitsResponse, e: &str| {
            r.people
                .iter()
                .find(|p| p.email == e)
                .unwrap()
                .recheck
                .clone()
        };
        assert!(why(&r, A).contains("チームが変わりました"));
        assert!(why(&r, B).contains("アーカイブ済み"));
        assert!(why(&r, "gone@example.com").contains("見つかりません"));
        assert_eq!(why(&r, LEAD), "");
        assert_eq!((r.units[0].members, r.units[0].rechecks), (1, 3));
        let now = units.clone().current(&owners);
        assert_eq!(now.members("第1"), [LEAD]);
        assert_eq!((now.unit_of(A), now.rechecks("第1")), (None, 3));
        assert_eq!(r.units[0].note, "ユニット長が確かまっていません");
        // 一覧が途中までなら、見つからない人を退職とみなさない
        owners.truncated = true;
        assert_eq!(
            why(
                &respond(&units, "", Some(&owners), vec![]),
                "gone@example.com"
            ),
            ""
        );
        // 退職した人は確かめられない (外すことはできる)
        assert!(apply(&units, &[set(B, "第1")], &owners, "x", "t").is_err());
        assert!(apply(&units, &[set(B, "")], &owners, "x", "t").is_ok());
    }

    #[tokio::test]
    async fn 保存は先に入った保存を上書きせず_壊れた値は空とみなさない() {
        let (audit, conn) = crate::audit::fake_turso::start_sqlite_audit().await;
        let member = Member {
            email: A.into(),
            unit: "第1".into(),
            ..Default::default()
        };
        let db = audit.clone();
        let list = vec![member];
        tokio::task::spawn_blocking(move || {
            assert!(load_stored(&db).unwrap().0.members.is_empty());
            assert!(save(&db, &list, "", "x", "t1").unwrap());
            // 古い版からの保存は書かない
            assert!(!save(&db, &[], "", "x", "t2").unwrap());
            let (stored, version) = load_stored(&db).unwrap();
            assert_eq!(stored.members[0].unit, "第1");
            assert_eq!(version, "t1");
            assert!(save(&db, &[], &version, "x", "t3").unwrap());
        })
        .await
        .unwrap();
        conn.lock()
            .unwrap()
            .execute(
                "UPDATE flow_settings SET value = 'x' WHERE key = 'unit_members'",
                [],
            )
            .unwrap();
        assert!(
            tokio::task::spawn_blocking(move || load(&audit, &HashMap::new()))
                .await
                .unwrap()
                .is_err()
        );
    }
}
