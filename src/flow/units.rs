//! ユニットに所属する人の一覧 (担当の対応表 (3-2) に足す)。
//!
//! - 役割 (1 役割 1 人) とは別に、「この人はこのユニット」を持つ。1 人は 1 つのユニットにだけ入る
//! - 候補は HubSpot の担当者のチームの名前。**管理者が画面で確かめた人だけ** を保存し、ほかの部品にはそれだけを渡す
//! - HubSpot は担当者の一覧を読むだけ (10 分覚える)。保存は監査 Turso の `flow_settings` の 1 行 (`unit_members`)
//! - 確かめた後に、チームが変わった・退職した・一覧に見つからない人には「確かめ直してください」と出す。
//!   保存した所属は自動で書き換えない
//!
//! ほかの部品が使う口は [`load`] と [`Units`] だけ。ユニットの名前は、ユニット長の鍵
//! (`roles` の「ユニット長:名前」) と同じ文字で合わせる。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::{routing, Extension, Router};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tower_sessions::Session;
use ts_rs::TS;

use super::detect::jst;
use super::roles::{csrf_ok, err, json_response, read_owners, who, Ctx};
use super::roles_guess::OwnerFact;
use super::worker::ROLES_KEY;
use crate::audit::AuditDb;
use crate::AppState;

/// 保存する鍵 (`flow_settings`)
pub const KEY: &str = "unit_members";
/// ユニット長の鍵の頭 (`roles` の「ユニット長:名前」)
const LEAD_PREFIX: &str = "ユニット長:";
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

/// 確かめた所属と、確かめたユニット長。確かめていない人・ユニットは入らない (= 分からない)。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Units {
    members: Vec<Member>,
    /// ユニット → ユニット長のメール
    leads: BTreeMap<String, String>,
}

fn same(a: &str, b: &str) -> bool {
    !a.trim().is_empty() && a.trim().eq_ignore_ascii_case(b.trim())
}

impl Units {
    /// ユニットの人のメール (メールの順)。確かめた人がいなければ空
    pub fn members(&self, unit: &str) -> Vec<&str> {
        self.members
            .iter()
            .filter(|m| m.unit == unit.trim())
            .map(|m| m.email.as_str())
            .collect()
    }

    /// その人のユニット。確かめていなければ `None`
    pub fn unit_of(&self, email: &str) -> Option<&str> {
        self.members
            .iter()
            .find(|m| same(&m.email, email))
            .map(|m| m.unit.as_str())
    }

    /// 確かめたユニット長のユニットの人 (本人は除く)。ユニット長でなければ空
    pub fn people_of_lead(&self, email: &str) -> Vec<&str> {
        self.leads
            .iter()
            .filter(|(_, lead)| same(lead, email))
            .flat_map(|(unit, _)| self.members(unit))
            .filter(|m| !same(m, email))
            .collect()
    }

    /// 人かユニット長が確かまっているユニットの名前
    pub fn unit_names(&self) -> Vec<&str> {
        let names: BTreeSet<&str> = self
            .members
            .iter()
            .map(|m| m.unit.as_str())
            .chain(self.leads.keys().map(String::as_str))
            .collect();
        names.into_iter().collect()
    }
}

/// 保存された値から作る。形が読めなければ `Err` (空とみなして「だれもいない」と出さないため)。
fn units_from(members: Option<&str>, roles: Option<&str>) -> Result<Units, String> {
    let mut members: Vec<Member> = match members {
        None => Vec::new(),
        Some(raw) => {
            serde_json::from_str(raw).map_err(|_| "ユニットの所属の形が読めません".to_string())?
        }
    };
    members.sort_by_key(|m| m.email.to_lowercase());
    let roles: BTreeMap<String, String> = match roles {
        None => BTreeMap::new(),
        Some(raw) => serde_json::from_str(raw)
            .map_err(|_| "確かめた対応 (roles) の形が読めません".to_string())?,
    };
    let leads = roles
        .into_iter()
        .filter_map(|(key, email)| {
            let unit = key.strip_prefix(LEAD_PREFIX)?.trim().to_string();
            (!unit.is_empty() && !email.trim().is_empty()).then(|| (unit, email.trim().to_string()))
        })
        .collect();
    Ok(Units { members, leads })
}

fn load_with_version(audit: &AuditDb) -> Result<(Units, String), String> {
    let rows = audit
        .turso()
        .query(
            "SELECT key, value, updated_at FROM flow_settings WHERE key IN (?1, ?2)",
            &[&KEY, &ROLES_KEY],
        )
        .map_err(|e| format!("flow_settings を読めません: {e}"))?;
    let get = |key: &str, col: &str| {
        rows.iter()
            .find(|r| r.get("key").and_then(Value::as_str) == Some(key))
            .and_then(|r| r.get(col).and_then(Value::as_str))
    };
    let units = units_from(get(KEY, "value"), get(ROLES_KEY, "value"))?;
    Ok((
        units,
        get(KEY, "updated_at").unwrap_or_default().to_string(),
    ))
}

/// 確かめた所属を読む (監査 Turso の SELECT 1 回。`spawn_blocking` の中で呼ぶ)。
pub fn load(audit: &AuditDb) -> Result<Units, String> {
    load_with_version(audit).map(|(units, _)| units)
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
    pub members: u32,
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
    units: &Units,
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
    let summary = units
        .unit_names()
        .into_iter()
        .map(|unit| {
            let lead = units.leads.get(unit).cloned().unwrap_or_default();
            let members = units.members(unit).len() as u32;
            let note = if members == 0 {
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
    units: &Units,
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
        .map_err(|e| format!("flow_settings に書けません: {e}"))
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
async fn stored(state: &AppState) -> Result<(AuditDb, Units, String), Response> {
    let audit = state.audit.clone().ok_or_else(|| {
        unavailable(
            "audit_unavailable",
            "監査 DB に接続していないため、所属を読めません",
        )
    })?;
    let db = audit.clone();
    match tokio::task::spawn_blocking(move || load_with_version(&db)).await {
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
    let next = Units { members, ..units };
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
        let base = units_from(
            None,
            Some(r#"{"ユニット長:第1":"Lead@example.com","SV":"x@example.com"}"#),
        )
        .unwrap();
        // チームが同じでも、確かめるまでは分からない
        assert!(base.members("第1").is_empty() && base.unit_of(A).is_none());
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
        let units = Units { members, ..base };
        assert_eq!(units.members("第1"), [A, LEAD]);
        assert_eq!(units.unit_of("B@EXAMPLE.com"), Some("第2"));
        assert_eq!(units.people_of_lead(LEAD), [A]);
        assert!(units.people_of_lead(A).is_empty());
        assert_eq!(units.unit_names(), ["第1", "第2"]);
        // 移すと前のユニットから外れ、空にすると分からないに戻る
        let moved = apply(&units, &[set(A, "第2"), set(B, "")], &owners, "x", "t").unwrap();
        assert_eq!(moved.iter().filter(|m| m.email == A).count(), 1);
        assert!(!moved.iter().any(|m| m.email == B));
    }

    #[test]
    fn チームが変わった人と退職した人は確かめ直しになり_所属は消えない() {
        let member = |email: &str| Member {
            email: email.into(),
            unit: "第1".into(),
            teams: vec!["架空チーム".into()],
            ..Default::default()
        };
        let units = Units {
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
        assert_eq!(r.units[0].members, 4);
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
            assert_eq!(load(&db).unwrap(), Units::default());
            assert!(save(&db, &list, "", "x", "t1").unwrap());
            // 古い版からの保存は書かない
            assert!(!save(&db, &[], "", "x", "t2").unwrap());
            let (units, version) = load_with_version(&db).unwrap();
            assert_eq!((units.unit_of(A), version.as_str()), (Some("第1"), "t1"));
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
        assert!(tokio::task::spawn_blocking(move || load(&audit))
            .await
            .unwrap()
            .is_err());
    }
}
