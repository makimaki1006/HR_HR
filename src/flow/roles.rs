//! 担当の対応表の候補と、確かめる画面 (仕様の 3-2)。
//!
//! - 候補の決まりは [`super::roles_guess`] (純粋関数)。このファイルは読み取り・保存・API だけ。
//! - 読み取り (**HubSpot を読むだけ**): 担当者とチーム、直近の取引の担当の付き方、担当の変更履歴。
//!   読めないものは「読めなかった」と画面に言い、推測で埋めない。Zoom の部署と毎朝の DB の units・members は
//!   この PR では読まない (口だけ用意してあり、未入力として扱う)。
//! - 保存 (監査 Turso の `flow_settings`。**人が押したときだけ** 書く):
//!   - `roles`: 確かめた役割 → メール。1-1 が設定全体 (`config`) より優先して読む
//!   - `role_candidates`: 表示用の候補 (確かめていない。1-1 の表示だけに使う)
//!   - `roles_decisions`: 行ごとの決定の記録 (確かめた・外した・戻した・確かめを外した)
//!   - `roles_snapshot`: 人が押した時点の候補の表 (変わった所の印の基準)
//!   - `roles_guess_config`: 候補の決まりの上書き
//! - 認可: オーナー (環境変数 `NOTICE_DM_OWNER_EMAIL`) と管理者だけ。認可で落ちる人は HubSpot を 1 回も読まない。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{routing, Extension, Json, Router};
use chrono::{Duration as ChronoDuration, NaiveDate, NaiveDateTime, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tower_sessions::Session;
use ts_rs::TS;

use super::detect::{jst, parse_hubspot_time};
use super::roles_guess::{
    candidate_map, guess, mark_changes, AssignmentFact, CandidateRow, ConfirmedFact,
    ConfirmedIssue, DealFact, ExcludedPerson, GuessConfig, GuessInput, GuessOutput, OrgRecords,
    OwnerChangeFact, OwnerFact, RemovedRow, ResolvedStages, StageKey, UnfilledRole, TARGET_ROLES,
};
use super::rules::{PipelineDef, Pipelines, KNOWN_ROLES};
use crate::audit::AuditDb;
use crate::crm::rbac::{self, CrmAccess};
use crate::hubspot::{HubSpotClient, HubSpotError};
use crate::AppState;

/// 確かめた役割 → メール (1-1 が設定全体より優先して読む)
pub const KEY_ROLES: &str = "roles";
/// 表示用の候補 (確かめていない)
pub const KEY_ROLE_CANDIDATES: &str = "role_candidates";
/// 行ごとの決定の記録
pub const KEY_DECISIONS: &str = "roles_decisions";
/// 人が押した時点の候補の表
pub const KEY_SNAPSHOT: &str = "roles_snapshot";
/// 候補の決まりの上書き
pub const KEY_CONFIG: &str = "roles_guess_config";

/// `flow_settings` の定義文。1-1 の `src/audit/schema.rs` と同じ文を 1 字も変えずに写したもの。
/// 1-1 の保存の PR が先に入ったら、この 1 文と [`ensure_table`] の呼び出しを消す。
const DDL_FLOW_SETTINGS: &str = r#"CREATE TABLE IF NOT EXISTS flow_settings (
        key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_by TEXT NOT NULL, updated_at TEXT NOT NULL
    )"#;

/// オーナー (この画面を見られる人) を決める環境変数
const OWNER_ENV: &str = "NOTICE_DM_OWNER_EMAIL";

/// 担当者の一覧で読むページ数の上限 (100 人ごと)
const MAX_OWNER_PAGES: usize = 30;
/// 取引の Search の 1 ページ
const DEAL_PAGE: usize = 100;
/// 取引の Search のページ数の上限 (2,000 件。超えたら「途中まで」と出す)
const MAX_DEAL_PAGES: usize = 20;
/// 担当の変更履歴を読む取引の上限 (新しい順。超えたら「途中まで」と出す)
const MAX_HISTORY_DEALS: usize = 500;
/// 残す決定の記録の上限
const MAX_DECISIONS: usize = 500;
/// 候補の計算を覚えておく時間 (同じ画面を何度も開いても HubSpot を読み直さない)
const CACHE_TTL: Duration = Duration::from_secs(600);

/// 一括操作の記録 (sourceType)。コンサル側の担当履歴 (`consulting_sync::history`) と同じ一覧。
const BULK_SOURCE_TYPES: [&str; 7] = [
    "CRM_UI_BULK_ACTION",
    "BULK_ACTION",
    "IMPORT",
    "MIGRATION",
    "AUTOMATION_PLATFORM",
    "CLONE_OBJECTS",
    "MERGE_OBJECTS",
];

// ---------------------------------------------------------------------------
// 型
// ---------------------------------------------------------------------------

/// 読み取った件数 (どのデータから候補を作ったか)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ReadSummary {
    /// 有効な担当者
    pub owners: u32,
    /// アーカイブ済みの担当者
    pub archived_owners: u32,
    /// 直近に更新された取引
    pub deals: u32,
    /// 担当の変更履歴を読んだ取引
    pub history_deals: u32,
    /// 担当の変更の記録
    pub changes: u32,
    pub truncated_deals: bool,
    pub truncated_history: bool,
}

/// 行ごとの決定の記録。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct RoleDecision {
    pub role: String,
    pub email: String,
    pub unit: String,
    /// `confirm` / `dismiss` / `restore` / `unconfirm`
    pub action: String,
    /// 「直す」で変えた前の役割・人
    pub from_role: String,
    pub from_email: String,
    pub evidence_text: String,
    pub decided_by: String,
    pub decided_at: String,
    /// 決めた時点の HubSpot のチーム (チームの移動に印を付けるため)
    pub teams: Vec<String>,
}

/// 人が押した時点の候補の表。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RolesSnapshot {
    pub computed_at: String,
    pub output: GuessOutput,
    pub read: ReadSummary,
}

/// 確かめた対応 1 行 (画面用)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
pub struct FlowRoleConfirmed {
    pub role: String,
    pub email: String,
    pub name: String,
    pub unit: String,
    pub decided_by: String,
    pub decided_at: String,
    pub teams: Vec<String>,
}

/// `GET /api/flow/roles/candidates` の応答。
#[derive(Debug, Clone, Default, PartialEq, Serialize, TS)]
pub struct FlowRolesResponse {
    /// 候補を作った時刻 (ISO、JST)
    pub as_of: String,
    /// `live` = いま HubSpot を読んで作った / `stored` = 保存された候補を出している
    pub source: String,
    /// 保存された候補を出している (HubSpot を読めなかった)
    pub stale: bool,
    pub read: ReadSummary,
    pub rows: Vec<CandidateRow>,
    pub assignments: Vec<AssignmentFact>,
    pub unfilled_roles: Vec<UnfilledRole>,
    pub excluded: Vec<ExcludedPerson>,
    pub confirmed: Vec<FlowRoleConfirmed>,
    pub confirmed_issues: Vec<ConfirmedIssue>,
    pub removed: Vec<RemovedRow>,
    /// 読めなかった入力・注意 (人に見せる文)
    pub notes: Vec<String>,
    /// 読み取りの失敗 (人に見せる文)
    pub problems: Vec<String>,
    pub config: GuessConfig,
    /// 確かめられる役割 (1-1 の役割の表)
    pub known_roles: Vec<String>,
}

/// `POST /api/flow/roles/decide` の要求。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FlowRoleDecisionRequest {
    pub role: String,
    pub email: String,
    /// `confirm` (確かめた) / `dismiss` (外す) / `restore` (候補に戻す) / `unconfirm` (確かめを外す)
    pub action: String,
    #[serde(default)]
    pub unit: String,
    /// 「直す」で変えた前の役割・人 (元の行を外した記録を残す)
    #[serde(default)]
    pub from_role: String,
    #[serde(default)]
    pub from_email: String,
    #[serde(default)]
    pub evidence_text: String,
}

/// 確かめた対応と、決定の記録。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RolesState {
    /// 役割 → メール (確かめたものだけ)
    pub confirmed: BTreeMap<String, String>,
    pub decisions: Vec<RoleDecision>,
}

/// 決定が通らなかった理由。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecideError {
    BadAction(String),
    UnknownRole(String),
    /// 1-1 の役割の表に無い役割 (確かめても割り当てに使われない)
    RoleNotSupported(String),
    BadEmail,
    /// その役割は別の人が確かめ済み
    RoleTaken {
        role: String,
        current: String,
    },
    /// その役割・人は確かめられていない
    NotConfirmed {
        role: String,
        email: String,
    },
}

impl DecideError {
    pub fn code(&self) -> &'static str {
        match self {
            DecideError::BadAction(_) => "bad_action",
            DecideError::UnknownRole(_) => "unknown_role",
            DecideError::RoleNotSupported(_) => "role_not_supported",
            DecideError::BadEmail => "bad_email",
            DecideError::RoleTaken { .. } => "role_taken",
            DecideError::NotConfirmed { .. } => "not_confirmed",
        }
    }

    pub fn status(&self) -> StatusCode {
        match self {
            DecideError::RoleTaken { .. } | DecideError::NotConfirmed { .. } => {
                StatusCode::CONFLICT
            }
            _ => StatusCode::BAD_REQUEST,
        }
    }

    pub fn message(&self) -> String {
        match self {
            DecideError::BadAction(a) => format!("操作「{a}」は受け付けられません"),
            DecideError::UnknownRole(r) => format!("役割「{r}」は決まった名前ではありません"),
            DecideError::RoleNotSupported(r) => format!(
                "役割「{r}」は流れの見張り役の表にまだ無いため、確かめられません（候補としては表示します）"
            ),
            DecideError::BadEmail => "メールアドレスの形が違います".to_string(),
            DecideError::RoleTaken { role, current } => format!(
                "役割「{role}」はすでに別の人が確かめ済みです。置き換えるには、先に確かめた人を外してください"
            ),
            DecideError::NotConfirmed { role, .. } => {
                format!("役割「{role}」はその人で確かめられていません")
            }
        }
    }
}

fn looks_like_email(s: &str) -> bool {
    let s = s.trim();
    match s.split_once('@') {
        Some((a, b)) => {
            !a.is_empty()
                && b.contains('.')
                && !b.contains('@')
                && !s.contains(' ')
                && s.len() <= 320
        }
        None => false,
    }
}

// ---------------------------------------------------------------------------
// 決定 (純粋関数)
// ---------------------------------------------------------------------------

/// 行ごとの決定を反映する。**確かめた対応に書き込むのは `confirm` と `unconfirm` だけ**。
/// 候補のままの行・外した行は、確かめた対応に一切入らない。
pub fn apply_decision(
    state: &RolesState,
    req: &FlowRoleDecisionRequest,
    by: &str,
    at: &str,
    teams: &[String],
) -> Result<RolesState, DecideError> {
    let role = req.role.trim().to_string();
    let email = req.email.trim().to_string();
    let action = req.action.trim().to_ascii_lowercase();
    if !TARGET_ROLES.contains(&role.as_str()) {
        return Err(DecideError::UnknownRole(role));
    }
    if email.is_empty() {
        return Err(DecideError::BadEmail);
    }
    let mut next = state.clone();
    match action.as_str() {
        "confirm" => {
            if !KNOWN_ROLES.contains(&role.as_str()) {
                return Err(DecideError::RoleNotSupported(role));
            }
            if !looks_like_email(&email) {
                return Err(DecideError::BadEmail);
            }
            if let Some(cur) = next.confirmed.get(&role) {
                if !cur.trim().eq_ignore_ascii_case(&email) {
                    return Err(DecideError::RoleTaken {
                        role,
                        current: cur.clone(),
                    });
                }
            }
            next.confirmed.insert(role.clone(), email.clone());
        }
        "unconfirm" => {
            if !KNOWN_ROLES.contains(&role.as_str()) {
                return Err(DecideError::RoleNotSupported(role));
            }
            if !looks_like_email(&email) {
                return Err(DecideError::BadEmail);
            }
            match next.confirmed.get(&role) {
                Some(cur) if cur.trim().eq_ignore_ascii_case(&email) => {
                    next.confirmed.remove(&role);
                }
                _ => return Err(DecideError::NotConfirmed { role, email }),
            }
        }
        // 外す・戻すは候補の表の印なので、メールアドレスの形は問わない (確かめた対応には触らない)
        "dismiss" | "restore" => {}
        other => return Err(DecideError::BadAction(other.to_string())),
    }

    let from_role = req.from_role.trim();
    let from_email = req.from_email.trim();
    // 「直す」で役割・人を変えたときは、元の行を外した記録も残す (元の候補を出し続けない)
    if action == "confirm"
        && !from_role.is_empty()
        && !from_email.is_empty()
        && (from_role != role || !from_email.eq_ignore_ascii_case(&email))
        && TARGET_ROLES.contains(&from_role)
        && looks_like_email(from_email)
    {
        next.decisions.push(RoleDecision {
            role: from_role.to_string(),
            email: from_email.to_string(),
            unit: req.unit.trim().to_string(),
            action: "dismiss".to_string(),
            from_role: String::new(),
            from_email: String::new(),
            evidence_text: String::new(),
            decided_by: by.to_string(),
            decided_at: at.to_string(),
            teams: Vec::new(),
        });
    }
    next.decisions.push(RoleDecision {
        role,
        email,
        unit: req.unit.trim().to_string(),
        action,
        from_role: from_role.to_string(),
        from_email: from_email.to_string(),
        evidence_text: req.evidence_text.trim().chars().take(400).collect(),
        decided_by: by.to_string(),
        decided_at: at.to_string(),
        teams: teams.to_vec(),
    });
    if next.decisions.len() > MAX_DECISIONS {
        let over = next.decisions.len() - MAX_DECISIONS;
        next.decisions.drain(..over);
    }
    Ok(next)
}

/// 外した行 (役割, メール)。最後の決定が `dismiss` のものだけ。
pub fn dismissed_set(decisions: &[RoleDecision]) -> BTreeSet<(String, String)> {
    let mut last: BTreeMap<(String, String), &str> = BTreeMap::new();
    for d in decisions {
        last.insert(
            (d.role.clone(), d.email.trim().to_lowercase()),
            d.action.as_str(),
        );
    }
    last.into_iter()
        .filter(|(_, action)| *action == "dismiss")
        .map(|(k, _)| k)
        .collect()
}

/// 決まらない役割について、1-1 の「やること」に出す文 (1-1 の周回から呼ぶ口)。
///
/// 1-1 の役割の表に無い役割 (ユニット長) は、確かめても割り当てに使われないので含めない。
/// この PR では 1-1 の周回に組み込んでいない (1-1 の保存の PR が入ったあとに、1-1 側から呼ぶ)。
pub fn missing_role_tasks(unfilled: &[UnfilledRole]) -> Vec<String> {
    unfilled
        .iter()
        .filter(|u| u.confirmable)
        .map(|u| format!("「{}」の人を入れてください（{}）", u.role, u.reason))
        .collect()
}

/// 確かめた対応 (候補の計算に渡す形)。
fn confirmed_facts(state: &RolesState) -> Vec<ConfirmedFact> {
    state
        .confirmed
        .iter()
        .map(|(role, email)| ConfirmedFact {
            role: role.clone(),
            email: email.clone(),
            teams_at_decision: state
                .decisions
                .iter()
                .rev()
                .find(|d| {
                    d.action == "confirm"
                        && &d.role == role
                        && d.email.trim().eq_ignore_ascii_case(email.trim())
                })
                .map(|d| d.teams.clone())
                .unwrap_or_default(),
        })
        .collect()
}

/// 確かめた対応 (画面用)。
fn confirmed_views(state: &RolesState, rows: &[CandidateRow]) -> Vec<FlowRoleConfirmed> {
    state
        .confirmed
        .iter()
        .map(|(role, email)| {
            let d = state.decisions.iter().rev().find(|d| {
                d.action == "confirm"
                    && &d.role == role
                    && d.email.trim().eq_ignore_ascii_case(email.trim())
            });
            let row = rows
                .iter()
                .find(|r| r.email.trim().eq_ignore_ascii_case(email.trim()));
            FlowRoleConfirmed {
                role: role.clone(),
                email: email.clone(),
                name: row.map(|r| r.name.clone()).unwrap_or_default(),
                unit: d.map(|d| d.unit.clone()).unwrap_or_default(),
                decided_by: d.map(|d| d.decided_by.clone()).unwrap_or_default(),
                decided_at: d.map(|d| d.decided_at.clone()).unwrap_or_default(),
                teams: d.map(|d| d.teams.clone()).unwrap_or_default(),
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 保存 (監査 Turso の flow_settings)
// ---------------------------------------------------------------------------

fn ensure_table(audit: &AuditDb) -> Result<(), String> {
    audit
        .turso()
        .execute(DDL_FLOW_SETTINGS, &[])
        .map_err(|e| format!("flow_settings を作れません: {e}"))
}

fn load_raw(audit: &AuditDb, key: &str) -> Result<Option<String>, String> {
    let rows = audit
        .turso()
        .query("SELECT value FROM flow_settings WHERE key = ?1", &[&key])
        .map_err(|e| format!("flow_settings を読めません: {e}"))?;
    Ok(rows
        .into_iter()
        .next()
        .and_then(|r| r.get("value").and_then(Value::as_str).map(str::to_string)))
}

fn save_raw(audit: &AuditDb, key: &str, value: &str, by: &str) -> Result<(), String> {
    let at = chrono::Utc::now().to_rfc3339();
    audit
        .turso()
        .execute(
            "INSERT INTO flow_settings (key, value, updated_by, updated_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_by = excluded.updated_by, updated_at = excluded.updated_at",
            &[&key, &value, &by, &at],
        )
        .map_err(|e| format!("flow_settings に書けません: {e}"))
}

/// 確かめた対応と決定の記録を読む。読めたけれど形が違った所は問題として返す。
pub fn load_state(audit: &AuditDb) -> Result<(RolesState, Vec<String>), String> {
    ensure_table(audit)?;
    let mut problems = Vec::new();
    let mut confirmed = BTreeMap::new();
    if let Some(raw) = load_raw(audit, KEY_ROLES)? {
        match serde_json::from_str::<BTreeMap<String, String>>(&raw) {
            Ok(map) => {
                let mut dropped = 0usize;
                for (role, email) in map {
                    // 1-1 の設定の検査で弾かれる値は、確かめた対応に入れない
                    if !KNOWN_ROLES.contains(&role.as_str()) || !looks_like_email(&email) {
                        dropped += 1;
                        continue;
                    }
                    confirmed.insert(role, email.trim().to_string());
                }
                if dropped > 0 {
                    problems.push(format!(
                        "確かめた対応に、使えない役割・メールが {dropped} 件あります（読み飛ばしました）"
                    ));
                }
            }
            Err(_) => problems
                .push("確かめた対応 (roles) の形が読めませんでした。空として扱います".to_string()),
        }
    }
    let decisions = match load_raw(audit, KEY_DECISIONS)? {
        None => Vec::new(),
        Some(raw) => serde_json::from_str::<Vec<RoleDecision>>(&raw).unwrap_or_else(|_| {
            problems.push(
                "決定の記録 (roles_decisions) の形が読めませんでした。空として扱います".to_string(),
            );
            Vec::new()
        }),
    };
    Ok((
        RolesState {
            confirmed,
            decisions,
        },
        problems,
    ))
}

/// 確かめた対応と決定の記録を書く。
pub fn save_state(audit: &AuditDb, state: &RolesState, by: &str) -> Result<(), String> {
    ensure_table(audit)?;
    let roles = serde_json::to_string(&state.confirmed).map_err(|e| e.to_string())?;
    let decisions = serde_json::to_string(&state.decisions).map_err(|e| e.to_string())?;
    save_raw(audit, KEY_ROLES, &roles, by)?;
    save_raw(audit, KEY_DECISIONS, &decisions, by)
}

/// 表示用の候補 (1-1 の表示だけ) を書く。
pub fn save_candidates(
    audit: &AuditDb,
    map: &BTreeMap<String, String>,
    by: &str,
) -> Result<(), String> {
    ensure_table(audit)?;
    let value = serde_json::to_string(map).map_err(|e| e.to_string())?;
    save_raw(audit, KEY_ROLE_CANDIDATES, &value, by)
}

pub fn load_snapshot(audit: &AuditDb) -> Result<Option<RolesSnapshot>, String> {
    ensure_table(audit)?;
    let Some(raw) = load_raw(audit, KEY_SNAPSHOT)? else {
        return Ok(None);
    };
    Ok(serde_json::from_str::<RolesSnapshot>(&raw).ok())
}

pub fn save_snapshot(audit: &AuditDb, snap: &RolesSnapshot, by: &str) -> Result<(), String> {
    ensure_table(audit)?;
    let value = serde_json::to_string(snap).map_err(|e| e.to_string())?;
    save_raw(audit, KEY_SNAPSHOT, &value, by)
}

/// 候補の決まり (既定 + 上書き)。上書きが読めなければ既定を使い、問題を返す。
pub fn load_config(audit: &AuditDb) -> Result<(GuessConfig, Vec<String>), String> {
    ensure_table(audit)?;
    let default = GuessConfig::default_config();
    let Some(raw) = load_raw(audit, KEY_CONFIG)? else {
        return Ok((default, Vec::new()));
    };
    match serde_json::from_str::<GuessConfig>(&raw) {
        Ok(cfg) => match cfg.validate() {
            Ok(()) => Ok((cfg, Vec::new())),
            Err(problems) => Ok((
                default,
                vec![format!(
                    "候補の決まり (roles_guess_config) が通らないため、既定で計算しています: {}",
                    problems.join("、")
                )],
            )),
        },
        Err(e) => Ok((
            default,
            vec![format!(
                "候補の決まり (roles_guess_config) が読めないため、既定で計算しています: {e}"
            )],
        )),
    }
}

pub fn save_config(audit: &AuditDb, cfg: &GuessConfig, by: &str) -> Result<(), String> {
    ensure_table(audit)?;
    let value = serde_json::to_string(cfg).map_err(|e| e.to_string())?;
    save_raw(audit, KEY_CONFIG, &value, by)
}

// ---------------------------------------------------------------------------
// HubSpot の読み取り (読むだけ)
// ---------------------------------------------------------------------------

fn text(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn opt_text(v: &Value, key: &str) -> Option<String> {
    let t = text(v, key);
    (!t.is_empty()).then_some(t)
}

/// 担当者の一覧 (有効な人を先に、アーカイブ済みは別に読む)。100 人ごと 1 回
async fn read_owners(client: &HubSpotClient) -> Result<(Vec<OwnerFact>, bool), HubSpotError> {
    let mut out: Vec<OwnerFact> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut truncated = false;
    for archived in [false, true] {
        let mut after: Option<String> = None;
        let mut pages = 0usize;
        loop {
            if pages >= MAX_OWNER_PAGES {
                truncated = true;
                break;
            }
            pages += 1;
            let page = client.owners_page(archived, after.as_deref()).await?;
            let results = page
                .get("results")
                .and_then(Value::as_array)
                .ok_or_else(|| HubSpotError::Decode("owners without results".into()))?;
            for r in results {
                let id = text(r, "id");
                if id.is_empty() || !seen.insert(id.clone()) {
                    continue;
                }
                let email = text(r, "email");
                let full = [text(r, "lastName"), text(r, "firstName")]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                let name = if !full.is_empty() {
                    full
                } else {
                    email.split('@').next().unwrap_or("").to_string()
                };
                out.push(OwnerFact {
                    id,
                    email,
                    name,
                    archived,
                    teams: r
                        .get("teams")
                        .and_then(Value::as_array)
                        .map(|ts| ts.iter().filter_map(|t| opt_text(t, "name")).collect())
                        .unwrap_or_default(),
                    user_id: opt_text(r, "userId"),
                });
            }
            after = page
                .pointer("/paging/next/after")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|a| !a.is_empty())
                .map(str::to_string);
            if after.is_none() {
                break;
            }
        }
    }
    Ok((out, truncated))
}

/// 取引のパイプライン定義。
async fn read_pipelines(client: &HubSpotClient) -> Result<Pipelines, HubSpotError> {
    let v = client.deal_pipelines().await?;
    let deals = crate::handlers::crm_metadata::parse_pipelines(&v)?
        .into_iter()
        .map(|p| PipelineDef {
            id: p.id,
            label: p.label,
            stages: p.stages.into_iter().map(|s| (s.id, s.label)).collect(),
        })
        .collect();
    Ok(Pipelines {
        deals,
        applicants: Vec::new(),
    })
}

/// ステージ (表示名か ID) を (パイプライン ID, ステージ ID) に直す。見つからなければ None
fn resolve_stage(pipelines: &Pipelines, key: &StageKey) -> Option<(String, String)> {
    let p = pipelines
        .deals
        .iter()
        .find(|p| p.id == key.pipeline.trim())?;
    let found = if !key.stage_id.trim().is_empty() {
        p.stages.iter().find(|(id, _)| *id == key.stage_id.trim())
    } else {
        p.stages
            .iter()
            .find(|(_, label)| label.trim() == key.stage.trim())
    }?;
    Some((p.id.clone(), found.0.clone()))
}

/// 直近に更新された取引 (新しい順)。上限で打ち切ったら `true`
async fn read_deals(
    client: &HubSpotClient,
    as_of: NaiveDate,
    lookback_days: u32,
) -> Result<(Vec<DealFact>, bool), HubSpotError> {
    let cutoff = as_of - ChronoDuration::days(i64::from(lookback_days));
    let lo_ms = jst()
        .from_local_datetime(&cutoff.and_hms_opt(0, 0, 0).expect("0 時"))
        .single()
        .map(|t| t.timestamp_millis())
        .unwrap_or(0);
    let props = [
        "hubspot_owner_id",
        "consultant",
        "bpo_26",
        "dealstage",
        "pipeline",
        "hs_lastmodifieddate",
    ];
    let mut out: Vec<DealFact> = Vec::new();
    let mut after: Option<String> = None;
    let mut truncated = false;
    loop {
        let mut body = json!({
            "filterGroups": [{
                "filters": [{
                    "propertyName": "hs_lastmodifieddate",
                    "operator": "GTE",
                    "value": lo_ms.to_string(),
                }],
            }],
            "properties": props,
            "sorts": [{ "propertyName": "hs_lastmodifieddate", "direction": "DESCENDING" }],
            "limit": DEAL_PAGE,
        });
        if let Some(a) = &after {
            body["after"] = json!(a);
        }
        let page = client.search("deals", body).await?;
        for r in page
            .get("results")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let id = text(r, "id");
            if id.is_empty() {
                continue;
            }
            let p = r.get("properties").cloned().unwrap_or(Value::Null);
            out.push(DealFact {
                id,
                pipeline: text(&p, "pipeline"),
                stage: text(&p, "dealstage"),
                owner_id: opt_text(&p, "hubspot_owner_id"),
                consultant_id: opt_text(&p, "consultant"),
                bpo_id: opt_text(&p, "bpo_26"),
                updated_on: opt_text(&p, "hs_lastmodifieddate")
                    .as_deref()
                    .and_then(parse_hubspot_time)
                    .map(|t| t.with_timezone(&jst()).date_naive()),
            });
        }
        after = page
            .pointer("/paging/next/after")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .map(str::to_string);
        if after.is_none() {
            break;
        }
        if out.len() >= MAX_DEAL_PAGES * DEAL_PAGE {
            truncated = true;
            break;
        }
    }
    Ok((out, truncated))
}

/// 取引 1 件の担当の変更履歴から、変更の記録を作る (時刻の古い順で比べるので、返る順番に依存しない)。
fn changes_of(rec: &Value, deal_id: &str, property: &str) -> Vec<OwnerChangeFact> {
    let Some(arr) = rec
        .pointer(&format!("/propertiesWithHistory/{property}"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut entries: Vec<(NaiveDateTime, &Value)> = arr
        .iter()
        .filter_map(|e| {
            let t = parse_hubspot_time(&text(e, "timestamp"))?
                .with_timezone(&jst())
                .naive_local();
            Some((t, e))
        })
        .collect();
    entries.sort_by_key(|(t, _)| *t);
    entries
        .windows(2)
        .map(|w| {
            let from = opt_text(w[0].1, "value");
            let to = opt_text(w[1].1, "value");
            OwnerChangeFact {
                deal_id: deal_id.to_string(),
                property: property.to_string(),
                changed_at: w[1].0,
                from_id: from,
                to_id: to,
                by_user_id: opt_text(w[1].1, "updatedByUserId"),
                bulk_source: BULK_SOURCE_TYPES.contains(&text(w[1].1, "sourceType").as_str()),
            }
        })
        .collect()
}

/// 担当の変更履歴 (取引ごとに 50 件までまとめて読む)。
async fn read_changes(
    client: &HubSpotClient,
    ids: &[String],
) -> Result<Vec<OwnerChangeFact>, String> {
    let props = ["hubspot_owner_id", "consultant"];
    let recs = client
        .batch_read_with_history("deals", ids, &props, &props)
        .await
        .map_err(|e| format!("担当の変更履歴を読めませんでした（{}）", e.error_kind()))?;
    let mut out = Vec::new();
    for rec in &recs {
        let deal_id = text(rec, "id");
        if deal_id.is_empty() {
            continue;
        }
        for prop in props {
            out.extend(changes_of(rec, &deal_id, prop));
        }
    }
    Ok(out)
}

/// 候補の計算 1 回ぶん (印を付ける前の状態)。
#[derive(Debug, Clone)]
struct Computed {
    output: GuessOutput,
    read: ReadSummary,
    problems: Vec<String>,
    at: String,
}

/// HubSpot を読んで候補を作る。読めなかった所は問題として言い、推測で埋めない。
async fn compute(
    client: &HubSpotClient,
    cfg: &GuessConfig,
    confirmed: &[ConfirmedFact],
) -> Result<Computed, String> {
    let now = chrono::Utc::now().with_timezone(&jst());
    let as_of = now.date_naive();
    let mut problems: Vec<String> = Vec::new();

    let (owners, owners_truncated) = read_owners(client)
        .await
        .map_err(|e| format!("担当者の一覧を読めませんでした（{}）", e.error_kind()))?;
    if owners_truncated {
        problems.push("担当者の一覧が上限で途中までしか読めていません".to_string());
    }

    let pipelines = match read_pipelines(client).await {
        Ok(p) => p,
        Err(e) => {
            problems.push(format!(
                "パイプライン定義を読めなかったため、ステージでの判定はしていません（{}）",
                e.error_kind()
            ));
            Pipelines::default()
        }
    };
    let stages = ResolvedStages {
        fs_apo: resolve_stage(&pipelines, &cfg.fs_apo_stage),
        bpo_apo: resolve_stage(&pipelines, &cfg.bpo_apo_stage),
    };

    let (deals, deals_truncated) = read_deals(client, as_of, cfg.lookback_days)
        .await
        .map_err(|e| format!("取引を読めませんでした（{}）", e.error_kind()))?;
    if deals_truncated {
        problems.push(format!(
            "取引が上限（{} 件）で途中までしか読めていません",
            MAX_DEAL_PAGES * DEAL_PAGE
        ));
    }

    let ids: Vec<String> = deals
        .iter()
        .take(MAX_HISTORY_DEALS)
        .map(|d| d.id.clone())
        .collect();
    let truncated_history = deals.len() > MAX_HISTORY_DEALS;
    if truncated_history {
        problems.push(format!(
            "担当の変更履歴は新しい {} 件ぶんだけ読んでいます",
            MAX_HISTORY_DEALS
        ));
    }
    let changes = if ids.is_empty() {
        Vec::new()
    } else {
        match read_changes(client, &ids).await {
            Ok(c) => c,
            Err(e) => {
                problems.push(e);
                Vec::new()
            }
        }
    };

    let input = GuessInput {
        as_of,
        config: cfg.clone(),
        owners: owners.clone(),
        deals: deals.clone(),
        owner_changes: changes.clone(),
        // Zoom の部署と毎朝の DB の units・members は、この PR では読まない (未入力として扱う)
        zoom_depts: Vec::new(),
        org: OrgRecords::default(),
        confirmed: confirmed.to_vec(),
        stages,
    };
    let output = guess(&input);
    let read = ReadSummary {
        owners: owners.iter().filter(|o| !o.archived).count() as u32,
        archived_owners: owners.iter().filter(|o| o.archived).count() as u32,
        deals: deals.len() as u32,
        history_deals: ids.len() as u32,
        changes: changes.len() as u32,
        truncated_deals: deals_truncated,
        truncated_history,
    };
    Ok(Computed {
        output,
        read,
        problems,
        at: now.to_rfc3339(),
    })
}

fn cache() -> &'static tokio::sync::Mutex<Option<(Instant, Arc<Computed>)>> {
    static C: OnceLock<tokio::sync::Mutex<Option<(Instant, Arc<Computed>)>>> = OnceLock::new();
    C.get_or_init(|| tokio::sync::Mutex::new(None))
}

fn forget_cache() {
    if let Ok(mut g) = cache().try_lock() {
        *g = None;
    }
}

/// 覚えていればそれを返し、無ければ HubSpot を読んで作る。
async fn cached_or_compute(
    state: &Arc<AppState>,
    cfg: &GuessConfig,
    confirmed: &[ConfirmedFact],
    force: bool,
) -> Result<Arc<Computed>, String> {
    if !force {
        let guard = cache().lock().await;
        if let Some((at, c)) = guard.as_ref() {
            if at.elapsed() < CACHE_TTL {
                return Ok(c.clone());
            }
        }
    }
    let client = state
        .crm_hubspot()
        .ok_or_else(|| "HubSpot の鍵が設定されていません".to_string())?;
    let computed = Arc::new(compute(&client.background(), cfg, confirmed).await?);
    *cache().lock().await = Some((Instant::now(), computed.clone()));
    Ok(computed)
}

// ---------------------------------------------------------------------------
// API
// ---------------------------------------------------------------------------

struct Ctx {
    access: CrmAccess,
}

pub fn router(access: CrmAccess) -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/flow/roles/candidates", routing::get(candidates))
        .route("/api/flow/roles/decide", routing::post(decide))
        .route("/api/flow/roles/config", routing::put(put_config))
        .layer(Extension(Arc::new(Ctx { access })))
}

fn err(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "error": code, "message": message })),
    )
        .into_response()
}

fn json_response<T: Serialize>(body: T) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

struct Who {
    email: String,
}

/// オーナー (`NOTICE_DM_OWNER_EMAIL`) か管理者。どちらでもなければ 403。
/// 認可で落ちる人は HubSpot を 1 回も読まない。
#[allow(clippy::result_large_err)]
async fn who(session: &Session, state: &Arc<AppState>, ctx: &Ctx) -> Result<Who, Response> {
    let p = rbac::authorize(session, state, &ctx.access, None)
        .await
        .map_err(IntoResponse::into_response)?;
    let email = p.email.clone().unwrap_or_default();
    let admin = p.role.is_some_and(|r| r.is_admin());
    if admin || is_owner(&email) {
        Ok(Who { email })
    } else {
        Err(err(
            StatusCode::FORBIDDEN,
            "owner_or_admin_only",
            "この画面は、オーナーと管理者だけが見られます",
        ))
    }
}

fn is_owner(email: &str) -> bool {
    std::env::var(OWNER_ENV)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .is_some_and(|o| o.eq_ignore_ascii_case(email.trim()))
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

#[derive(Debug, Default, Deserialize)]
struct CandidatesQuery {
    /// `1` で、覚えている候補を使わず HubSpot を読み直す
    refresh: Option<String>,
}

struct Loaded {
    state: RolesState,
    snapshot: Option<RolesSnapshot>,
    config: GuessConfig,
    problems: Vec<String>,
}

async fn load_all(audit: &AuditDb) -> Result<Loaded, String> {
    let audit = audit.clone();
    tokio::task::spawn_blocking(move || {
        let (state, mut problems) = load_state(&audit)?;
        let (config, config_problems) = load_config(&audit)?;
        problems.extend(config_problems);
        let snapshot = load_snapshot(&audit)?;
        Ok(Loaded {
            state,
            snapshot,
            config,
            problems,
        })
    })
    .await
    .map_err(|e| format!("設定を読む処理が失敗しました: {e}"))?
}

/// 応答を組み立てる。`prev_rows` は人が押した時点の候補 (変わった所の印の基準)。
fn build_response(
    loaded: &Loaded,
    mut output: GuessOutput,
    read: ReadSummary,
    as_of: String,
    source: &str,
    stale: bool,
    problems: Vec<String>,
    mark: bool,
) -> FlowRolesResponse {
    if mark {
        let prev = loaded
            .snapshot
            .as_ref()
            .map(|s| s.output.rows.clone())
            .unwrap_or_default();
        mark_changes(&prev, &mut output);
    }
    let dismissed = dismissed_set(&loaded.state.decisions);
    for r in &mut output.rows {
        if dismissed.contains(&(r.role.clone(), r.email.trim().to_lowercase())) {
            r.dismissed = true;
        }
        // 確かめた対応は、この応答を作る時点のものを反映する (候補の計算が前の状態で作られていることがある)
        r.confirmed_state = match loaded.state.confirmed.get(&r.role) {
            None => "none".to_string(),
            Some(e) if e.trim().eq_ignore_ascii_case(r.email.trim()) => "same".to_string(),
            Some(_) => "different".to_string(),
        };
    }
    FlowRolesResponse {
        as_of,
        source: source.to_string(),
        stale,
        read,
        confirmed: confirmed_views(&loaded.state, &output.rows),
        rows: output.rows,
        assignments: output.assignments,
        unfilled_roles: output.unfilled_roles,
        excluded: output.excluded,
        confirmed_issues: output.confirmed_issues,
        removed: output.removed,
        notes: output.notes,
        problems,
        config: loaded.config.clone(),
        known_roles: KNOWN_ROLES.iter().map(|r| (*r).to_string()).collect(),
    }
}

async fn candidates(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<Ctx>>,
    session: Session,
    Query(q): Query<CandidatesQuery>,
) -> Response {
    if let Err(r) = who(&session, &state, &ctx).await {
        return r;
    }
    let Some(audit) = state.audit.clone() else {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "audit_unavailable",
            "監査 DB に接続していないため、確かめた対応を読めません",
        );
    };
    let loaded = match load_all(&audit).await {
        Ok(l) => l,
        Err(e) => {
            return err(
                StatusCode::SERVICE_UNAVAILABLE,
                "settings_unreadable",
                &format!("設定を読めませんでした: {e}"),
            )
        }
    };
    let force = q
        .refresh
        .as_deref()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let facts = confirmed_facts(&loaded.state);
    match cached_or_compute(&state, &loaded.config, &facts, force).await {
        Ok(c) => {
            let mut problems = loaded.problems.clone();
            problems.extend(c.problems.clone());
            json_response(build_response(
                &loaded,
                c.output.clone(),
                c.read.clone(),
                c.at.clone(),
                "live",
                false,
                problems,
                true,
            ))
        }
        Err(e) => match loaded.snapshot.clone() {
            Some(snap) => {
                let mut problems = loaded.problems.clone();
                problems.push(format!(
                    "HubSpot を読めなかったため、保存された候補を出しています: {e}"
                ));
                json_response(build_response(
                    &loaded,
                    snap.output,
                    snap.read,
                    snap.computed_at,
                    "stored",
                    true,
                    problems,
                    false,
                ))
            }
            None => err(
                StatusCode::SERVICE_UNAVAILABLE,
                "hubspot_unavailable",
                &format!("候補を作れませんでした: {e}"),
            ),
        },
    }
}

async fn decide(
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
    let Ok(bytes) = axum::body::to_bytes(request.into_body(), 64 * 1024).await else {
        return err(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "送った内容を読めません",
        );
    };
    let req: FlowRoleDecisionRequest = match serde_json::from_slice(&bytes) {
        Ok(r) => r,
        Err(e) => {
            return err(
                StatusCode::BAD_REQUEST,
                "bad_request",
                &format!("送った内容の形が違います: {e}"),
            )
        }
    };
    let Some(audit) = state.audit.clone() else {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "audit_unavailable",
            "いまは保存できません",
        );
    };
    let loaded = match load_all(&audit).await {
        Ok(l) => l,
        Err(e) => {
            return err(
                StatusCode::SERVICE_UNAVAILABLE,
                "settings_unreadable",
                &format!("設定を読めませんでした: {e}"),
            )
        }
    };

    // 候補の表 (根拠の文とチーム)。HubSpot を読めなくても、決めたことは通す
    let facts = confirmed_facts(&loaded.state);
    let computed = cached_or_compute(&state, &loaded.config, &facts, false)
        .await
        .ok();
    let rows: Vec<CandidateRow> = computed
        .as_ref()
        .map(|c| c.output.rows.clone())
        .or_else(|| loaded.snapshot.as_ref().map(|s| s.output.rows.clone()))
        .unwrap_or_default();
    let teams = rows
        .iter()
        .find(|r| r.email.trim().eq_ignore_ascii_case(req.email.trim()))
        .map(|r| r.teams.clone())
        .unwrap_or_default();
    let at = chrono::Utc::now().with_timezone(&jst()).to_rfc3339();
    let next = match apply_decision(&loaded.state, &req, &w.email, &at, &teams) {
        Ok(n) => n,
        Err(e) => return err(e.status(), e.code(), &e.message()),
    };

    // 表示用の候補 (確かめた役割・外した行は入れない) と、候補の表の基準
    let mut marked: Vec<CandidateRow> = rows.clone();
    let dismissed = dismissed_set(&next.decisions);
    for r in &mut marked {
        if dismissed.contains(&(r.role.clone(), r.email.trim().to_lowercase())) {
            r.dismissed = true;
        }
    }
    // 候補の表を読めていないときは、表示用の候補を上書きしない (確かめた対応だけを書く)
    let candidates = (!rows.is_empty()).then(|| candidate_map(&marked, &next.confirmed));
    let snapshot = computed.as_ref().map(|c| RolesSnapshot {
        computed_at: c.at.clone(),
        output: c.output.clone(),
        read: c.read.clone(),
    });

    let by = w.email.clone();
    let next_for_save = next.clone();
    let candidates_for_save = candidates.clone();
    let saved = tokio::task::spawn_blocking(move || {
        save_state(&audit, &next_for_save, &by)?;
        if let Some(map) = &candidates_for_save {
            save_candidates(&audit, map, &by)?;
        }
        if let Some(snap) = &snapshot {
            save_snapshot(&audit, snap, &by)?;
        }
        Ok::<(), String>(())
    })
    .await;
    if !matches!(saved, Ok(Ok(()))) {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "save_failed",
            "保存の途中で失敗しました。画面を開き直して、状態を確認してください",
        );
    }

    // 次の画面は、確かめた対応を変えた後の状態で作り直す (覚えている候補は使わない)
    let fresh = cached_or_compute(&state, &loaded.config, &confirmed_facts(&next), true)
        .await
        .ok();
    let mut loaded = loaded;
    loaded.state = next;
    let (output, read, as_of, source) = match fresh.as_ref() {
        Some(c) => (c.output.clone(), c.read.clone(), c.at.clone(), "live"),
        None => match loaded.snapshot.clone() {
            Some(snap) => (snap.output, snap.read, snap.computed_at, "stored"),
            None => (GuessOutput::default(), ReadSummary::default(), at, "stored"),
        },
    };
    let mut problems = loaded.problems.clone();
    match fresh.as_ref() {
        Some(c) => problems.extend(c.problems.clone()),
        None => problems.push(
            "HubSpot を読めなかったため、保存された候補を出しています（確かめた対応は保存済みです）"
                .to_string(),
        ),
    }
    json_response(build_response(
        &loaded,
        output,
        read,
        as_of,
        source,
        fresh.is_none(),
        problems,
        fresh.is_some(),
    ))
}

async fn put_config(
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
    let Ok(bytes) = axum::body::to_bytes(request.into_body(), 64 * 1024).await else {
        return err(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "送った内容を読めません",
        );
    };
    let cfg: GuessConfig = match serde_json::from_slice(&bytes) {
        Ok(c) => c,
        Err(e) => {
            return err(
                StatusCode::BAD_REQUEST,
                "invalid_config",
                &format!("候補の決まりの形が違います: {e}"),
            )
        }
    };
    if let Err(problems) = cfg.validate() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_config",
                "message": "候補の決まりが通りません。何も保存されていません",
                "problems": problems,
            })),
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
    let by = w.email;
    let saved = tokio::task::spawn_blocking(move || save_config(&audit, &cfg, &by)).await;
    if !matches!(saved, Ok(Ok(()))) {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "save_failed",
            "保存できませんでした。何も保存されていません",
        );
    }
    forget_cache();
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "ok": true })),
    )
        .into_response()
}

/// TS の型を書き出す (`handlers::app_api` のテストから呼ぶ)。
#[cfg(test)]
pub(crate) fn export_ts(cfg: &ts_rs::Config) {
    FlowRolesResponse::export_all(cfg).expect("FlowRolesResponse");
    FlowRoleDecisionRequest::export_all(cfg).expect("FlowRoleDecisionRequest");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::roles_guess::{Confidence, Evidence, EvidenceSource};

    fn req(role: &str, email: &str, action: &str) -> FlowRoleDecisionRequest {
        FlowRoleDecisionRequest {
            role: role.into(),
            email: email.into(),
            action: action.into(),
            ..FlowRoleDecisionRequest::default()
        }
    }

    fn row(role: &str, email: &str) -> CandidateRow {
        CandidateRow {
            role: role.into(),
            unit: "BPO".into(),
            unit_note: String::new(),
            function: String::new(),
            email: email.into(),
            name: "架空 太郎".into(),
            teams: vec!["BPO_リクロジ".into()],
            confidence: Confidence::Mid,
            evidence: vec![Evidence {
                source: EvidenceSource::OwnerHistory,
                count: 12,
                window_days: 90,
                text: "直近 90 日に、ほかの人の取引 12 件の担当をまとめて付け替えた（1 回・担当の変更履歴から）".into(),
            }],
            evidence_text: "直近 90 日に、ほかの人の取引 12 件の担当をまとめて付け替えた".into(),
            also_roles: vec![],
            confirmable: true,
            confirmed_state: "none".into(),
            changed: false,
            change_note: String::new(),
            dismissed: false,
        }
    }

    // --- 決定 (確かめたものだけが確定する) ---

    #[test]
    fn 確かめた行だけが確かめた対応に入る() {
        let state = RolesState::default();
        // 外す・戻すでは確かめた対応は変わらない
        for action in ["dismiss", "restore"] {
            let next = apply_decision(
                &state,
                &req("SV", "a@example.com", action),
                "o@example.com",
                "t",
                &[],
            )
            .expect("通る");
            assert!(next.confirmed.is_empty(), "{action}");
            assert_eq!(next.decisions.len(), 1);
        }
        // 確かめると、その役割だけが入る
        let next = apply_decision(
            &state,
            &req("SV", "a@example.com", "confirm"),
            "o@example.com",
            "t",
            &["BPO_リクロジ".to_string()],
        )
        .expect("通る");
        assert_eq!(next.confirmed.len(), 1);
        assert_eq!(
            next.confirmed.get("SV").map(String::as_str),
            Some("a@example.com")
        );
        assert_eq!(next.decisions[0].teams, vec!["BPO_リクロジ".to_string()]);
        assert_eq!(next.decisions[0].decided_by, "o@example.com");
    }

    #[test]
    fn 同じ役割に別の人は確かめられない() {
        let mut state = RolesState::default();
        state.confirmed.insert("SV".into(), "a@example.com".into());
        let e = apply_decision(
            &state,
            &req("SV", "b@example.com", "confirm"),
            "o",
            "t",
            &[],
        )
        .expect_err("弾く");
        assert_eq!(
            e,
            DecideError::RoleTaken {
                role: "SV".into(),
                current: "a@example.com".into()
            }
        );
        assert_eq!(e.status(), StatusCode::CONFLICT);
        // 同じ人なら通る (大文字小文字は区別しない)
        let ok = apply_decision(
            &state,
            &req("SV", "A@example.com", "confirm"),
            "o",
            "t",
            &[],
        )
        .expect("通る");
        assert_eq!(
            ok.confirmed.get("SV").map(String::as_str),
            Some("A@example.com")
        );
    }

    #[test]
    fn 確かめを外すときは確かめた人しか外せない() {
        let mut state = RolesState::default();
        state.confirmed.insert("SV".into(), "a@example.com".into());
        let e = apply_decision(
            &state,
            &req("SV", "b@example.com", "unconfirm"),
            "o",
            "t",
            &[],
        )
        .expect_err("弾く");
        assert!(matches!(e, DecideError::NotConfirmed { .. }));
        let next = apply_decision(
            &state,
            &req("SV", "a@example.com", "unconfirm"),
            "o",
            "t",
            &[],
        )
        .expect("通る");
        assert!(next.confirmed.is_empty());
    }

    #[test]
    fn 表に無い役割と形のないメールは確かめられない() {
        let state = RolesState::default();
        let e = apply_decision(
            &state,
            &req("ユニット長", "a@example.com", "confirm"),
            "o",
            "t",
            &[],
        )
        .expect_err("弾く");
        assert_eq!(e, DecideError::RoleNotSupported("ユニット長".into()));
        // 外すことはできる (候補の表から外すだけ)
        let next = apply_decision(
            &state,
            &req("ユニット長", "a@example.com", "dismiss"),
            "o",
            "t",
            &[],
        )
        .expect("通る");
        assert!(next.confirmed.is_empty());
        for bad in [
            "",
            "a",
            "a@",
            "@example.com",
            "a@example",
            "a b@example.com",
        ] {
            let e = apply_decision(&state, &req("SV", bad, "confirm"), "o", "t", &[])
                .expect_err("弾く");
            assert_eq!(e, DecideError::BadEmail, "{bad:?}");
        }
        // 外す・戻すは候補の表の印なので、メールアドレスの形は問わない (確かめた対応には触らない)
        let next = apply_decision(&state, &req("SV", "not-an-email", "dismiss"), "o", "t", &[])
            .expect("通る");
        assert!(next.confirmed.is_empty());
        assert_eq!(next.decisions.len(), 1);
        // 空のメールはどの操作でも弾く
        let e =
            apply_decision(&state, &req("SV", "  ", "dismiss"), "o", "t", &[]).expect_err("弾く");
        assert_eq!(e, DecideError::BadEmail);
        let e = apply_decision(
            &state,
            &req("社長", "a@example.com", "confirm"),
            "o",
            "t",
            &[],
        )
        .expect_err("弾く");
        assert_eq!(e, DecideError::UnknownRole("社長".into()));
        let e = apply_decision(&state, &req("SV", "a@example.com", "send"), "o", "t", &[])
            .expect_err("弾く");
        assert_eq!(e, DecideError::BadAction("send".into()));
    }

    #[test]
    fn 直すで変えたときは元の行を外した記録が残る() {
        let state = RolesState::default();
        let mut r = req("マネージャー", "a@example.com", "confirm");
        r.from_role = "SV".into();
        r.from_email = "b@example.com".into();
        r.unit = "BPO".into();
        let next = apply_decision(&state, &r, "o", "t", &[]).expect("通る");
        assert_eq!(
            next.confirmed.get("マネージャー").map(String::as_str),
            Some("a@example.com")
        );
        assert!(
            next.confirmed.get("SV").is_none(),
            "元の候補は確かめた対応に入らない"
        );
        assert_eq!(next.decisions.len(), 2);
        assert_eq!(next.decisions[0].action, "dismiss");
        assert_eq!(next.decisions[0].role, "SV");
        assert_eq!(next.decisions[1].action, "confirm");
        let dismissed = dismissed_set(&next.decisions);
        assert!(dismissed.contains(&("SV".to_string(), "b@example.com".to_string())));
        assert!(!dismissed.contains(&("マネージャー".to_string(), "a@example.com".to_string())));
    }

    #[test]
    fn 戻すと外すが入れ替わる() {
        let state = RolesState::default();
        let s1 = apply_decision(
            &state,
            &req("SV", "a@example.com", "dismiss"),
            "o",
            "t",
            &[],
        )
        .expect("通る");
        assert_eq!(dismissed_set(&s1.decisions).len(), 1);
        let s2 = apply_decision(&s1, &req("SV", "a@example.com", "restore"), "o", "t", &[])
            .expect("通る");
        assert!(dismissed_set(&s2.decisions).is_empty());
    }

    #[test]
    fn 決定の記録は上限で古い分から捨てる() {
        let mut state = RolesState::default();
        for i in 0..(MAX_DECISIONS + 5) {
            state = apply_decision(
                &state,
                &req("SV", &format!("p{i}@example.com"), "dismiss"),
                "o",
                "t",
                &[],
            )
            .expect("通る");
        }
        assert_eq!(state.decisions.len(), MAX_DECISIONS);
        assert_eq!(state.decisions[0].email, "p5@example.com");
    }

    #[test]
    fn 決まらない役割のやることの文は_確かめられる役割だけ出す() {
        let unfilled = vec![
            UnfilledRole {
                role: "経理".into(),
                reason: "HubSpot の担当・チーム・履歴からは出ません。画面で入れてください".into(),
                confirmable: true,
            },
            UnfilledRole {
                role: "ユニット長".into(),
                reason: "候補の材料が足りませんでした".into(),
                confirmable: false,
            },
        ];
        let tasks = missing_role_tasks(&unfilled);
        assert_eq!(tasks.len(), 1);
        assert!(tasks[0].contains("「経理」の人を入れてください"));
    }

    // --- 読み取りの部品 ---

    #[test]
    fn ステージは表示名でも_id_でも直す() {
        let pipelines = Pipelines {
            deals: vec![PipelineDef {
                id: "21724969".into(),
                label: "新規営業".into(),
                stages: vec![
                    ("52035886".into(), "アポ日確定".into()),
                    ("1".into(), "リード".into()),
                ],
            }],
            applicants: vec![],
        };
        let by_id = StageKey {
            pipeline: "21724969".into(),
            stage: String::new(),
            stage_id: "52035886".into(),
        };
        assert_eq!(
            resolve_stage(&pipelines, &by_id),
            Some(("21724969".to_string(), "52035886".to_string()))
        );
        let by_name = StageKey {
            pipeline: "21724969".into(),
            stage: " アポ日確定 ".into(),
            stage_id: String::new(),
        };
        assert_eq!(
            resolve_stage(&pipelines, &by_name),
            Some(("21724969".to_string(), "52035886".to_string()))
        );
        let missing = StageKey {
            pipeline: "999".into(),
            stage: "アポ日確定".into(),
            stage_id: String::new(),
        };
        assert_eq!(resolve_stage(&pipelines, &missing), None);
    }

    #[test]
    fn 担当の変更履歴は時刻の古い順で比べる() {
        // 新しい順で返ってきても、古い順で返ってきても、同じ変更になる
        let newest_first = json!({
            "id": "D1",
            "propertiesWithHistory": {
                "hubspot_owner_id": [
                    {"value": "3", "timestamp": "2026-12-20T01:00:00Z", "updatedByUserId": "u-1", "sourceType": "CRM_UI_BULK_ACTION"},
                    {"value": "2", "timestamp": "2026-12-10T01:00:00Z", "updatedByUserId": "u-9", "sourceType": "CRM_UI"},
                ]
            }
        });
        let oldest_first = json!({
            "id": "D1",
            "propertiesWithHistory": {
                "hubspot_owner_id": [
                    {"value": "2", "timestamp": "2026-12-10T01:00:00Z", "updatedByUserId": "u-9", "sourceType": "CRM_UI"},
                    {"value": "3", "timestamp": "2026-12-20T01:00:00Z", "updatedByUserId": "u-1", "sourceType": "CRM_UI_BULK_ACTION"},
                ]
            }
        });
        for rec in [newest_first, oldest_first] {
            let changes = changes_of(&rec, "D1", "hubspot_owner_id");
            assert_eq!(changes.len(), 1);
            let c = &changes[0];
            assert_eq!(c.from_id.as_deref(), Some("2"));
            assert_eq!(c.to_id.as_deref(), Some("3"));
            assert_eq!(c.by_user_id.as_deref(), Some("u-1"));
            assert!(c.bulk_source);
            assert_eq!(
                c.changed_at.date(),
                NaiveDate::from_ymd_opt(2026, 12, 20).unwrap()
            );
        }
        // 履歴が無ければ何も作らない
        assert!(changes_of(&json!({"id": "D2"}), "D2", "hubspot_owner_id").is_empty());
    }

    // --- 保存 ---

    #[tokio::test]
    async fn 確かめた対応と候補の表を保存して読み戻せる() {
        let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
        let audit2 = audit.clone();
        let saved = tokio::task::spawn_blocking(move || {
            let mut state = RolesState::default();
            state = apply_decision(
                &state,
                &req("SV", "a@example.com", "confirm"),
                "o@example.com",
                "t",
                &["BPO_リクロジ".to_string()],
            )
            .expect("通る");
            save_state(&audit2, &state, "o@example.com")?;
            let mut map = BTreeMap::new();
            map.insert("事業部長".to_string(), "b@example.com".to_string());
            save_candidates(&audit2, &map, "o@example.com")?;
            let snap = RolesSnapshot {
                computed_at: "2026-12-30T09:00:00+09:00".into(),
                output: GuessOutput {
                    rows: vec![row("SV", "a@example.com")],
                    ..GuessOutput::default()
                },
                read: ReadSummary {
                    owners: 3,
                    ..ReadSummary::default()
                },
            };
            save_snapshot(&audit2, &snap, "o@example.com")?;
            let (loaded, problems) = load_state(&audit2)?;
            let (cfg, cfg_problems) = load_config(&audit2)?;
            let snap_back = load_snapshot(&audit2)?;
            let candidates = load_raw(&audit2, KEY_ROLE_CANDIDATES)?;
            Ok::<_, String>((loaded, problems, cfg, cfg_problems, snap_back, candidates))
        })
        .await
        .expect("join")
        .expect("保存できる");

        let (loaded, problems, cfg, cfg_problems, snap, candidates) = saved;
        assert!(problems.is_empty());
        assert!(cfg_problems.is_empty());
        assert_eq!(
            loaded.confirmed.get("SV").map(String::as_str),
            Some("a@example.com")
        );
        assert_eq!(loaded.decisions.len(), 1);
        assert_eq!(cfg.lookback_days, 90);
        let snap = snap.expect("候補の表");
        assert_eq!(snap.output.rows.len(), 1);
        assert_eq!(snap.read.owners, 3);
        assert_eq!(
            candidates.as_deref(),
            Some(r#"{"事業部長":"b@example.com"}"#),
            "表示用の候補は確かめた対応とは別の鍵"
        );
    }

    #[tokio::test]
    async fn 確かめた対応に表に無い役割や壊れた形があっても_確かめた対応に入れない() {
        let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
        let audit2 = audit.clone();
        let (loaded, problems) = tokio::task::spawn_blocking(move || {
            ensure_table(&audit2)?;
            save_raw(
                &audit2,
                KEY_ROLES,
                r#"{"SV":"a@example.com","ユニット長":"b@example.com","経理":"not-an-email"}"#,
                "o",
            )?;
            save_raw(&audit2, KEY_DECISIONS, "{broken", "o")?;
            load_state(&audit2)
        })
        .await
        .expect("join")
        .expect("読める");
        assert_eq!(loaded.confirmed.len(), 1, "使える行だけ");
        assert_eq!(
            loaded.confirmed.get("SV").map(String::as_str),
            Some("a@example.com")
        );
        assert!(loaded.decisions.is_empty());
        assert_eq!(
            problems.len(),
            2,
            "読み飛ばした 2 件のまとめと、決定の記録が読めない 1 件"
        );
        assert!(problems.iter().any(|p| p.contains("2 件")), "{problems:?}");
        assert!(
            problems.iter().any(|p| p.contains("roles_decisions")),
            "{problems:?}"
        );
    }

    #[tokio::test]
    async fn 候補の決まりの上書きを保存して読み戻せる() {
        let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
        let audit2 = audit.clone();
        let (cfg, problems) = tokio::task::spawn_blocking(move || {
            let cfg: GuessConfig =
                serde_json::from_str(r#"{"bulk_min_deals": 8}"#).expect("読める");
            save_config(&audit2, &cfg, "o")?;
            load_config(&audit2)
        })
        .await
        .expect("join")
        .expect("保存できる");
        assert_eq!(cfg.bulk_min_deals, 8);
        assert!(problems.is_empty());
    }

    // --- 応答 ---

    #[test]
    fn 応答では外した行に印が付き_確かめた対応の一覧が出る() {
        let mut state = RolesState::default();
        state = apply_decision(
            &state,
            &req("SV", "a@example.com", "confirm"),
            "o@example.com",
            "2026-12-30T09:00:00+09:00",
            &["BPO_リクロジ".to_string()],
        )
        .expect("通る");
        state = apply_decision(
            &state,
            &req("事業部長", "b@example.com", "dismiss"),
            "o@example.com",
            "2026-12-30T09:05:00+09:00",
            &[],
        )
        .expect("通る");
        let loaded = Loaded {
            state,
            snapshot: None,
            config: GuessConfig::default_config(),
            problems: vec![],
        };
        let output = GuessOutput {
            rows: vec![row("SV", "a@example.com"), row("事業部長", "b@example.com")],
            ..GuessOutput::default()
        };
        let body = build_response(
            &loaded,
            output,
            ReadSummary::default(),
            "2026-12-30T09:00:00+09:00".into(),
            "live",
            false,
            vec![],
            true,
        );
        assert_eq!(body.rows.len(), 2);
        assert!(!body.rows[0].dismissed, "確かめた行は外れていない");
        assert!(body.rows[1].dismissed, "外した行に印が付く");
        assert_eq!(body.confirmed.len(), 1);
        assert_eq!(body.confirmed[0].role, "SV");
        assert_eq!(body.confirmed[0].decided_by, "o@example.com");
        assert_eq!(body.confirmed[0].teams, vec!["BPO_リクロジ".to_string()]);
        assert_eq!(body.known_roles.len(), 6);
        assert!(body
            .notes
            .iter()
            .any(|n| n.contains("前回の一覧が無いため")));
    }

    #[test]
    fn 応答の行は_json_で往復できる() {
        let loaded = Loaded {
            state: RolesState::default(),
            snapshot: None,
            config: GuessConfig::default_config(),
            problems: vec![],
        };
        let body = build_response(
            &loaded,
            GuessOutput {
                rows: vec![row("SV", "a@example.com")],
                ..GuessOutput::default()
            },
            ReadSummary::default(),
            "t".into(),
            "live",
            false,
            vec![],
            false,
        );
        let v = serde_json::to_value(&body).expect("書き出せる");
        assert_eq!(v["rows"][0]["role"], "SV");
        assert_eq!(v["rows"][0]["confidence"], "mid");
        assert_eq!(v["rows"][0]["evidence"][0]["source"], "owner_history");
        assert_eq!(v["rows"][0]["evidence"][0]["count"], 12);
        assert_eq!(v["source"], "live");
        assert_eq!(v["stale"], false);
    }
}
