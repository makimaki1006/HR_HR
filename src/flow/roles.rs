//! 担当の対応表の候補と、確かめる画面 (仕様の 3-2)。
//!
//! - 候補の決まりは [`super::roles_guess`] (純粋関数)。このファイルは読み取り・保存・API だけ。
//! - 読み取り (**HubSpot を読むだけ**、背景の優先度): 担当者とチーム、担当の付き方、担当の変更履歴。
//!   要求とは切り離した 1 本で走らせ、画面は「作っています」から取り直す。結果は 6 時間覚える。
//!   読めないものは「読めなかった」と画面に言い、推測で埋めない。Zoom の部署と毎朝の記録の units・members は
//!   まだ読まない (口だけ用意してある)。
//! - 保存 (監査 Turso の `flow_settings`。**人が押したときだけ** 書く):
//!   - `roles`: 確かめた役割 → メール。1-1 が設定全体 (`config`) より優先して読む
//!   - `holders`: 確かめた預かり役 (`roles` と同じ形。前の版に戻しても `roles` が読めるよう分ける。D287)
//!   - `role_candidates`: 表示用の候補 (確かめていない。1-1 の表示だけに使う)
//!   - `roles_decisions`: 行ごとの決定の記録 (確かめた・外した・戻した・確かめを外した)
//!   - `roles_snapshot`: 人が押した時点の候補の表 (変わった所の印の基準)
//!   - `roles_guess_config`: 候補の決まりの上書き
//!   決定は保存だけで返す (HubSpot を読まない)。読んだ後にほかの保存が入っていたら書かずに 409
//! - 認可: オーナー (環境変数 `NOTICE_DM_OWNER_EMAIL`) と管理者だけ。認可で落ちる人は HubSpot を 1 回も読まない。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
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
    ConfirmedIssue, DealFact, ExcludedPerson, Function, GuessConfig, GuessInput, GuessOutput,
    HistoryRead, OrgRecords, OwnerChangeFact, OwnerFact, RemovedRow, StageKey, UnfilledRole,
    HISTORY_CONSULTANT, HISTORY_OWNER, TARGET_ROLES,
};
use super::rules::{
    is_many, known_role_key, parse_holders, role_key, role_label, split_holders, split_role_key,
    FlowConfig, PipelineDef, Pipelines, KNOWN_ROLES,
};
use super::worker::{HOLDERS_KEY, ROLES_KEY, SETTINGS_KEY};
use crate::audit::AuditDb;
use crate::crm::rbac::{self, CrmAccess};
use crate::db::turso_http::ToSqlTurso;
use crate::hubspot::{HubSpotClient, HubSpotError};
use crate::AppState;

/// 表示用の候補 (確かめていない)
pub const KEY_ROLE_CANDIDATES: &str = "role_candidates";
/// 行ごとの決定の記録
pub const KEY_DECISIONS: &str = "roles_decisions";
/// 人が押した時点の候補の表
pub const KEY_SNAPSHOT: &str = "roles_snapshot";
/// 候補の決まりの上書き
pub const KEY_CONFIG: &str = "roles_guess_config";

/// オーナー (この画面を見られる人) を決める環境変数
const OWNER_ENV: &str = "NOTICE_DM_OWNER_EMAIL";

/// 担当者の一覧で読むページ数の上限 (100 人ごと)
const MAX_OWNER_PAGES: usize = 30;
/// 納品管理のパイプライン (`consultant` を見る)
const DELIVERY_PIPELINE: &str = "21596025";
/// 取引の Search の 1 ページ
const DEAL_PAGE: usize = 200;
/// 1 つの目的で読む取引の上限 (超えたら行の文にも「読めた範囲で」と出す)
const MAX_DEALS: usize = 2_000;
/// 担当の付け替えを見る期間を、いくつに区切るか (1 つに集まった大きな配り直しで、ほかの日が見えなくならないように)
const ASSIGN_WINDOWS: i64 = 90;
/// 1 区切りで履歴を読む取引の数
const ASSIGN_SAMPLE: usize = 50;
/// 残す決定の記録の上限
const MAX_DECISIONS: usize = 500;
/// 候補の材料を覚えておく時間 (同じ画面を何度も開いても HubSpot を読み直さない)
const CACHE_TTL: Duration = Duration::from_secs(6 * 3600);
/// 読めなかった後、自動では読み直さない時間
const RETRY_AFTER: Duration = Duration::from_secs(60);
/// 1 回の計算の上限
const COMPUTE_LIMIT: Duration = Duration::from_secs(15 * 60);

/// 一括操作の記録 (sourceType)
const BULK_SOURCE_TYPES: [&str; 3] = ["CRM_UI_BULK_ACTION", "BULK_ACTION", "IMPORT"];
/// 人の 1 件ずつの操作。これと一括操作のほか (ワークフロー・連携・複製・移行) は、付け替えた人に数えない
const PERSON_SOURCE_TYPE: &str = "CRM_UI";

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
    /// 担当の付き方を読んだ取引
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
    /// `live` = HubSpot を読んで作った / `stored` = 保存された候補を出している / `none` = まだ無い
    pub source: String,
    /// いま HubSpot を読んで候補を作っている (少し待って取り直す)
    pub computing: bool,
    /// 保存された候補を出している (HubSpot を読めなかった)
    pub stale: bool,
    pub read: ReadSummary,
    pub rows: Vec<CandidateRow>,
    pub assignments: Vec<AssignmentFact>,
    pub unfilled_roles: Vec<UnfilledRole>,
    pub excluded: Vec<ExcludedPerson>,
    pub confirmed: Vec<FlowRoleConfirmed>,
    pub confirmed_issues: Vec<ConfirmedIssue>,
    /// 確かめていないが、決まりの表 (設定) の値が使われている役割 (人に見せる文)
    pub config_roles: Vec<String>,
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
    /// 「直す」で変えた前のユニット (ユニット長はユニットごとに 1 人なので、元の行を決めるのに要る)
    #[serde(default)]
    pub from_unit: String,
    #[serde(default)]
    pub evidence_text: String,
    /// HubSpot の有効な担当者に見つからない人でも確かめる (画面でもう一度確かめたとき)
    #[serde(default)]
    pub accept_unlisted: bool,
}

/// 確かめた対応と、決定の記録。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RolesState {
    /// 役割 → メール (確かめたものだけ)。ユニット長はユニットごと (鍵は [`role_key`])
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
    /// ユニット長なのにユニットの名前が無い
    UnitRequired,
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
            DecideError::UnitRequired => "unit_required",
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
            DecideError::UnitRequired => {
                "ユニット長はユニットごとに 1 人です。ユニットの名前を入れてください".to_string()
            }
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
    // 一次対応の担当・預かり役は何人でも選べるので、鍵はその人のメール (D245・D287)
    let unit_of = |role: &str, unit: &str, email: &str| {
        if is_many(role) {
            email.trim().to_ascii_lowercase()
        } else {
            unit.trim().to_string()
        }
    };
    let unit = unit_of(&role, &req.unit, &email);
    let unit = unit.as_str();
    let key = role_key(&role, unit);
    let from_role = req.from_role.trim();
    let from_email = req.from_email.trim();
    let from_unit = unit_of(from_role, &req.from_unit, from_email);
    let from_unit = from_unit.as_str();
    let from_key = role_key(from_role, from_unit);
    // 「直す」で、役割・ユニット・人のどれかを変えたか
    let changed = from_key != key || !from_email.eq_ignore_ascii_case(&email);
    // 「直す」で、確かめた人の役割か人を変えたときは、元の確かめを外してから新しい方を入れる
    let moved = action == "confirm"
        && changed
        && next
            .confirmed
            .get(&from_key)
            .is_some_and(|e| e.trim().eq_ignore_ascii_case(from_email));
    if moved {
        next.confirmed.remove(&from_key);
        next.decisions.push(RoleDecision {
            role: from_role.to_string(),
            email: from_email.to_string(),
            unit: from_unit.to_string(),
            action: "unconfirm".to_string(),
            decided_by: by.to_string(),
            decided_at: at.to_string(),
            ..RoleDecision::default()
        });
    }
    match action.as_str() {
        "confirm" => {
            if !KNOWN_ROLES.contains(&role.as_str()) {
                return Err(DecideError::RoleNotSupported(role));
            }
            if !looks_like_email(&email) {
                return Err(DecideError::BadEmail);
            }
            if !known_role_key(&key) {
                return Err(DecideError::UnitRequired);
            }
            if let Some(cur) = next.confirmed.get(&key) {
                if !cur.trim().eq_ignore_ascii_case(&email) {
                    return Err(DecideError::RoleTaken {
                        role: role_label(&role, unit),
                        current: cur.clone(),
                    });
                }
            }
            next.confirmed.insert(key, email.clone());
        }
        "unconfirm" => {
            if !KNOWN_ROLES.contains(&role.as_str()) {
                return Err(DecideError::RoleNotSupported(role));
            }
            if !looks_like_email(&email) {
                return Err(DecideError::BadEmail);
            }
            match next.confirmed.get(&key) {
                Some(cur) if cur.trim().eq_ignore_ascii_case(&email) => {
                    next.confirmed.remove(&key);
                }
                _ => {
                    return Err(DecideError::NotConfirmed {
                        role: role_label(&role, unit),
                        email,
                    })
                }
            }
        }
        // 外す・戻すは候補の表の印なので、メールアドレスの形は問わない (確かめた対応には触らない)
        "dismiss" | "restore" => {}
        other => return Err(DecideError::BadAction(other.to_string())),
    }

    // 「直す」で役割・人を変えたときは、元の行を外した記録も残す (元の候補を出し続けない)
    if action == "confirm"
        && !from_role.is_empty()
        && !from_email.is_empty()
        && changed
        && TARGET_ROLES.contains(&from_role)
        && looks_like_email(from_email)
    {
        next.decisions.push(RoleDecision {
            role: from_role.to_string(),
            email: from_email.to_string(),
            unit: from_unit.to_string(),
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
        unit: unit.to_string(),
        role,
        email,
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

/// 外した行 (役割の鍵, メール)。最後の決定が `dismiss` のものだけ。
pub fn dismissed_set(decisions: &[RoleDecision]) -> BTreeSet<(String, String)> {
    let mut last: BTreeMap<(String, String), &str> = BTreeMap::new();
    for d in decisions {
        last.insert(
            (role_key(&d.role, &d.unit), d.email.trim().to_lowercase()),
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

/// 確かめた対応 1 件の、最後の「確かめた」の記録
fn confirm_of<'a>(state: &'a RolesState, key: &str, email: &str) -> Option<&'a RoleDecision> {
    state.decisions.iter().rev().find(|d| {
        d.action == "confirm"
            && role_key(&d.role, &d.unit) == key
            && d.email.trim().eq_ignore_ascii_case(email.trim())
    })
}

/// 確かめた対応 (候補の計算に渡す形)。
fn confirmed_facts(state: &RolesState) -> Vec<ConfirmedFact> {
    state
        .confirmed
        .iter()
        .map(|(key, email)| {
            let (role, unit) = split_role_key(key);
            ConfirmedFact {
                role: role.to_string(),
                unit: unit.to_string(),
                email: email.clone(),
                teams_at_decision: confirm_of(state, key, email)
                    .map(|d| d.teams.clone())
                    .unwrap_or_default(),
            }
        })
        .collect()
}

/// 確かめた対応 (画面用)。
fn confirmed_views(state: &RolesState, rows: &[CandidateRow]) -> Vec<FlowRoleConfirmed> {
    state
        .confirmed
        .iter()
        .map(|(key, email)| {
            let (role, unit) = split_role_key(key);
            let d = confirm_of(state, key, email);
            let row = rows
                .iter()
                .find(|r| r.email.trim().eq_ignore_ascii_case(email.trim()));
            FlowRoleConfirmed {
                role: role.to_string(),
                email: email.clone(),
                name: row.map(|r| r.name.clone()).unwrap_or_default(),
                // 何人でも選べる役割の鍵はメールなので、ユニットとして出さない
                unit: if is_many(role) {
                    String::new()
                } else if unit.is_empty() {
                    d.map(|d| d.unit.clone()).unwrap_or_default()
                } else {
                    unit.to_string()
                },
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

/// 保存されている値 (キー → 値)
type Stored = BTreeMap<String, (String, String)>;

fn read_all(audit: &AuditDb) -> Result<Stored, String> {
    let rows = audit
        .turso()
        .query(
            "SELECT key, value, updated_at FROM flow_settings WHERE key IN (?1, ?2, ?3, ?4, ?5, ?6)",
            &[
                &ROLES_KEY,
                &HOLDERS_KEY,
                &KEY_DECISIONS,
                &KEY_SNAPSHOT,
                &KEY_CONFIG,
                &SETTINGS_KEY,
            ],
        )
        .map_err(|e| format!("設定の記録を読めません: {e}"))?;
    let cell = |r: &HashMap<String, Value>, k: &str| {
        r.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    Ok(rows
        .iter()
        .map(|r| (cell(r, "key"), (cell(r, "value"), cell(r, "updated_at"))))
        .collect())
}

/// 確かめた対応と決定の記録を読む。形が違った所は問題として返す (**問題があれば保存しない**。
/// 読めなかった分を消してしまうため)。
pub fn parse_state(
    roles: Option<&str>,
    holders: Option<&str>,
    decisions: Option<&str>,
) -> (RolesState, Vec<String>) {
    let mut problems = Vec::new();
    let mut confirmed = BTreeMap::new();
    if let Some(raw) = roles {
        match serde_json::from_str::<BTreeMap<String, String>>(raw) {
            Ok(map) => {
                let all = map.len();
                confirmed = map
                    .into_iter()
                    .filter(|(role, email)| known_role_key(role) && looks_like_email(email))
                    .map(|(role, email)| (role, email.trim().to_string()))
                    .collect();
                if confirmed.len() < all {
                    problems.push(format!(
                        "確かめた対応に、使えない役割・メールが {} 件あります",
                        all - confirmed.len()
                    ));
                }
            }
            Err(_) => problems.push("確かめた対応 (roles) の形が読めませんでした".to_string()),
        }
    }
    if let Some(raw) = holders {
        match parse_holders(raw) {
            Ok(m) => confirmed.extend(m),
            Err(_) => problems.push("預かり役 (holders) の形が読めませんでした".to_string()),
        }
    }
    let decisions = decisions.map_or_else(Vec::new, |raw| {
        serde_json::from_str::<Vec<RoleDecision>>(raw).unwrap_or_else(|_| {
            problems.push("決定の記録 (roles_decisions) の形が読めませんでした".to_string());
            Vec::new()
        })
    });
    (
        RolesState {
            confirmed,
            decisions,
        },
        problems,
    )
}

/// 決まりの表 (設定) に入っている役割 → メール (確かめていない役割は、この値が使われる)
fn roles_in_config(raw: Option<&str>) -> BTreeMap<String, String> {
    raw.and_then(|r| FlowConfig::parse(r).ok())
        .map(|cfg| cfg.roles)
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, email)| !email.trim().is_empty())
        .collect()
}

/// 確かめた対応・決定の記録・候補を **1 つの文で** 書く。読んだときの版 (`version`、決定の記録の
/// 更新時刻。無ければ空) から変わっていたら、何も書かずに `false`。
fn save_decision(
    audit: &AuditDb,
    values: &[(&str, String)],
    version: &str,
    by: &str,
) -> Result<bool, String> {
    let at = chrono::Utc::now().to_rfc3339();
    let mut args: Vec<&dyn ToSqlTurso> = vec![&by, &at, &version];
    let mut rows = Vec::new();
    for (key, value) in values {
        let n = args.len();
        rows.push(format!("SELECT ?{} AS k, ?{} AS v", n + 1, n + 2));
        args.push(key);
        args.push(value);
    }
    let sql = format!(
        "INSERT INTO flow_settings (key, value, updated_by, updated_at)
         SELECT t.k, t.v, ?1, ?2 FROM ({}) t
         WHERE IFNULL((SELECT updated_at FROM flow_settings WHERE key = '{KEY_DECISIONS}'), '') = ?3
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_by = excluded.updated_by, updated_at = excluded.updated_at
         RETURNING key",
        rows.join(" UNION ALL ")
    );
    audit
        .turso()
        .query(&sql, &args)
        .map(|written| !written.is_empty())
        .map_err(|e| format!("設定の記録に書けません: {e}"))
}

/// 候補の決まり (既定 + 上書き)。上書きが読めなければ既定を使い、問題を返す。
fn parse_config(raw: Option<&str>) -> (GuessConfig, Vec<String>) {
    let default = GuessConfig::default_config();
    let Some(raw) = raw else {
        return (default, Vec::new());
    };
    let why = match serde_json::from_str::<GuessConfig>(raw) {
        Ok(cfg) => match cfg.validate() {
            Ok(()) => return (cfg, Vec::new()),
            Err(problems) => problems.join("、"),
        },
        Err(e) => e.to_string(),
    };
    (
        default,
        vec![format!(
            "候補の決まり (roles_guess_config) が使えないため、既定で計算しています: {why}"
        )],
    )
}

pub fn save_config(audit: &AuditDb, cfg: &GuessConfig, by: &str) -> Result<(), String> {
    let value = serde_json::to_string(cfg).map_err(|e| e.to_string())?;
    let at = chrono::Utc::now().to_rfc3339();
    audit
        .turso()
        .execute(
            "INSERT INTO flow_settings (key, value, updated_by, updated_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_by = excluded.updated_by, updated_at = excluded.updated_at",
            &[&KEY_CONFIG, &value, &by, &at],
        )
        .map_err(|e| format!("設定の記録に書けません: {e}"))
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
pub(super) async fn read_owners(
    client: &HubSpotClient,
) -> Result<(Vec<OwnerFact>, bool), HubSpotError> {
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

/// `days` 日前 (JST の 0 時) の時刻 (UNIX ミリ秒)
fn ms_before(as_of: NaiveDate, days: i64) -> i64 {
    let day = as_of - ChronoDuration::days(days);
    jst()
        .from_local_datetime(&day.and_hms_opt(0, 0, 0).expect("0 時"))
        .single()
        .map(|t| t.timestamp_millis())
        .unwrap_or(0)
}

fn filter(property: &str, operator: &str, value: impl ToString) -> Value {
    json!({ "propertyName": property, "operator": operator, "value": value.to_string() })
}

fn has(property: &str) -> Value {
    json!({ "propertyName": property, "operator": "HAS_PROPERTY" })
}

/// 条件に合う取引。
struct DealRead {
    /// 取引 ID → 見たい項目の値
    deals: BTreeMap<String, String>,
    total: u32,
    partial: bool,
}

/// 条件に合う取引を `cap` 件まで読み、`property` の値を取る。
/// 読んでいる間に更新された取引が 2 回返っても、ID で 1 回にする。
async fn read_deals(
    client: &HubSpotClient,
    filters: Vec<Value>,
    property: &str,
    sort: &str,
    cap: usize,
) -> Result<DealRead, HubSpotError> {
    let mut deals = BTreeMap::new();
    let mut total = 0u32;
    let mut after: Option<String> = None;
    let mut seen = 0usize;
    loop {
        let mut body = json!({
            "filterGroups": [{ "filters": filters }],
            "properties": [property],
            "sorts": [{ "propertyName": sort, "direction": "DESCENDING" }],
            "limit": DEAL_PAGE.min(cap),
        });
        if let Some(a) = &after {
            body["after"] = json!(a);
        }
        let page = client.search("deals", body).await?;
        let results = page
            .get("results")
            .and_then(Value::as_array)
            .ok_or_else(|| HubSpotError::Decode("search without results".into()))?;
        total = total.max(page.get("total").and_then(Value::as_u64).unwrap_or(0) as u32);
        for r in results {
            seen += 1;
            let id = text(r, "id");
            if !id.is_empty() {
                let value = r.get("properties").map(|p| text(p, property));
                deals.insert(id, value.unwrap_or_default());
            }
        }
        after = page
            .pointer("/paging/next/after")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .map(str::to_string);
        if after.is_none() || seen >= cap {
            break;
        }
    }
    Ok(DealRead {
        partial: after.is_some(),
        total: total.max(deals.len() as u32),
        deals,
    })
}

/// 直近に担当が割り当てられた取引。期間を区切り、区切りごとに新しい `ASSIGN_SAMPLE` 件まで読む
/// (全部は数万件になりうるため)。
async fn read_assigned(
    client: &HubSpotClient,
    as_of: NaiveDate,
    lookback_days: u32,
) -> Result<DealRead, HubSpotError> {
    const ASSIGNED: &str = "hubspot_owner_assigneddate";
    let mut out = DealRead {
        deals: BTreeMap::new(),
        total: 0,
        partial: false,
    };
    let days = i64::from(lookback_days) + 1;
    let step = (days + ASSIGN_WINDOWS - 1) / ASSIGN_WINDOWS;
    let mut newer = -1; // 今日の終わり
    while newer < days - 1 {
        let older = (newer + step).min(days - 1);
        let read = read_deals(
            client,
            vec![
                filter(ASSIGNED, "GTE", ms_before(as_of, older)),
                filter(ASSIGNED, "LT", ms_before(as_of, newer)),
            ],
            HISTORY_OWNER,
            ASSIGNED,
            ASSIGN_SAMPLE,
        )
        .await?;
        out.total += read.total;
        out.partial |= read.partial;
        out.deals.extend(read.deals);
        newer = older;
    }
    Ok(out)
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
            let source = text(w[1].1, "sourceType");
            let bulk_source = BULK_SOURCE_TYPES.contains(&source.as_str());
            OwnerChangeFact {
                deal_id: deal_id.to_string(),
                property: property.to_string(),
                changed_at: w[1].0,
                from_id: from,
                to_id: to,
                by_user_id: opt_text(w[1].1, "updatedByUserId"),
                bulk_source,
                by_person: bulk_source || source == PERSON_SOURCE_TYPE,
            }
        })
        .collect()
}

/// 取引の担当の変更履歴 (50 件ずつまとめて読む)。
async fn read_history(
    client: &HubSpotClient,
    read: &DealRead,
    property: &str,
) -> Result<HistoryRead, HubSpotError> {
    let ids: Vec<String> = read.deals.keys().cloned().collect();
    let records = if ids.is_empty() {
        Vec::new()
    } else {
        client
            .batch_read_with_history("deals", &ids, &[property], &[property])
            .await?
    };
    Ok(HistoryRead {
        changes: records
            .iter()
            .flat_map(|rec| changes_of(rec, &text(rec, "id"), property))
            .collect(),
        deals: ids.len() as u32,
        total: read.total,
        partial: read.partial,
    })
}

/// 読み取り 1 回ぶん。確かめた対応・候補の決まりは、応答を作るときに今のものを当てる
#[derive(Debug, Clone)]
struct Computed {
    input: GuessInput,
    read: ReadSummary,
    problems: Vec<String>,
    at: String,
}

impl Computed {
    /// 担当の変更履歴を両方読めたか (欠けた結果を、次に比べる元にしないため)
    fn complete(&self) -> bool {
        self.input.owner_history.is_some() && self.input.consultant_history.is_some()
    }

    fn guess(&self, loaded: &Loaded) -> GuessOutput {
        guess(&GuessInput {
            config: loaded.config.clone(),
            confirmed: confirmed_facts(&loaded.state),
            ..self.input.clone()
        })
    }
}

/// HubSpot を読む。担当者の一覧のほかは、読めなかった所を問題として言って続ける (推測で埋めない)。
async fn compute(client: &HubSpotClient, cfg: &GuessConfig) -> Result<Computed, String> {
    let now = chrono::Utc::now().with_timezone(&jst());
    let as_of = now.date_naive();
    let since = ms_before(as_of, i64::from(cfg.lookback_days));
    let mut problems: Vec<String> = Vec::new();
    let why =
        |what: &str, e: HubSpotError| format!("{what}を読めませんでした（{}）", e.error_kind());

    let (owners, owners_truncated) = read_owners(client)
        .await
        .map_err(|e| why("担当者の一覧", e))?;
    if owners_truncated {
        problems.push("担当者の一覧が上限で途中までしか読めていません".to_string());
    }
    let pipelines = match read_pipelines(client).await {
        Ok(p) => Some(p),
        Err(e) => {
            problems.push(why("パイプライン定義", e));
            None
        }
    };

    // 担当の付け替え (事業部長・SV の手がかり)
    let owner_history = match read_assigned(client, as_of, cfg.lookback_days).await {
        Ok(read) => read_history(client, &read, HISTORY_OWNER).await,
        Err(e) => Err(e),
    };
    let owner_history = owner_history
        .map_err(|e| problems.push(why("担当（hubspot_owner_id）の変更履歴", e)))
        .ok();

    let mut deals: Vec<DealFact> = Vec::new();
    let mut partial_deals = Vec::new();
    let mut add = |function: Function, read: &DealRead| {
        if read.partial {
            partial_deals.push(function);
        }
        deals.extend(read.deals.iter().map(|(id, person)| DealFact {
            id: id.clone(),
            function,
            person_id: person.clone(),
        }));
    };

    // 納品管理のコンサル担当と、その付け替え (マネージャーの手がかり)
    const UPDATED: &str = "hs_lastmodifieddate";
    let consultant = read_deals(
        client,
        vec![
            filter("pipeline", "EQ", DELIVERY_PIPELINE),
            has(HISTORY_CONSULTANT),
            filter(UPDATED, "GTE", since),
        ],
        HISTORY_CONSULTANT,
        UPDATED,
        MAX_DEALS,
    )
    .await;
    let consultant_history = match consultant {
        Ok(read) => {
            add(Function::Cs, &read);
            read_history(client, &read, HISTORY_CONSULTANT).await
        }
        Err(e) => Err(e),
    };
    let consultant_history = consultant_history
        .map_err(|e| problems.push(why("納品管理のコンサル担当と、その変更履歴", e)))
        .ok();

    // BPO のアポインターと FS (所属の表)
    for (function, key) in [
        (Function::Bpo, &cfg.bpo_apo_stage),
        (Function::Fs, &cfg.fs_apo_stage),
    ] {
        let Some(defs) = &pipelines else {
            continue; // 定義を読めなかったことは上で言っている
        };
        let label = function.label();
        let Some((pipeline, stage)) = resolve_stage(defs, key) else {
            problems.push(format!(
                "{label} のステージ（候補の決まりの設定）が HubSpot に見つからないため、件数を数えていません"
            ));
            continue;
        };
        let (filters, property, sort) = if function == Function::Bpo {
            let entered = format!("hs_v2_date_entered_{stage}");
            let filters = vec![has("bpo_26"), filter(&entered, "GTE", since)];
            (filters, "bpo_26", entered)
        } else {
            let filters = vec![
                filter("pipeline", "EQ", pipeline),
                filter("dealstage", "EQ", stage),
            ];
            (filters, HISTORY_OWNER, UPDATED.to_string())
        };
        match read_deals(client, filters, property, &sort, MAX_DEALS).await {
            Ok(read) => add(function, &read),
            Err(e) => problems.push(why(&format!("{label} の取引"), e)),
        }
    }

    let histories = [&owner_history, &consultant_history];
    let sum =
        |f: fn(&HistoryRead) -> u32| -> u32 { histories.iter().copied().flatten().map(f).sum() };
    let read = ReadSummary {
        owners: owners.iter().filter(|o| !o.archived).count() as u32,
        archived_owners: owners.iter().filter(|o| o.archived).count() as u32,
        deals: deals.len() as u32,
        history_deals: sum(|h| h.deals),
        changes: sum(|h| h.changes.len() as u32),
        truncated_deals: !partial_deals.is_empty(),
        truncated_history: histories.iter().copied().flatten().any(|h| h.partial),
    };
    Ok(Computed {
        input: GuessInput {
            as_of,
            config: cfg.clone(),
            owners,
            deals,
            partial_deals,
            owner_history,
            consultant_history,
            zoom_depts: Vec::new(),
            org: OrgRecords::default(),
            confirmed: Vec::new(),
        },
        read,
        problems,
        at: now.to_rfc3339(),
    })
}

/// 覚えている材料と、いま走っている計算 (プロセスで 1 つ。単一インスタンス前提)
#[derive(Default)]
struct Slot {
    ready: Option<(Instant, Arc<Computed>)>,
    failed: Option<(Instant, String)>,
    running: bool,
    /// 候補の決まりを変えた回数 (変える前に始めた計算の結果を使わない)
    generation: u64,
}

fn slot() -> MutexGuard<'static, Slot> {
    static SLOT: OnceLock<Mutex<Slot>> = OnceLock::new();
    SLOT.get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// いま出せるもの。**待たない** (計算は裏の 1 本)。
struct Now {
    computed: Option<Arc<Computed>>,
    computing: bool,
    failed: Option<String>,
}

/// 覚えている材料を返す。無い・古い・`force` なら、裏で読み始める。
fn current(state: &Arc<AppState>, cfg: &GuessConfig, force: bool) -> Now {
    let mut s = slot();
    let fresh = matches!(&s.ready, Some((at, _)) if at.elapsed() < CACHE_TTL);
    let just_failed = matches!(&s.failed, Some((at, _)) if at.elapsed() < RETRY_AFTER);
    if !s.running && (force || (!fresh && !just_failed)) {
        match state.crm_hubspot() {
            None => {
                s.failed = Some((
                    Instant::now(),
                    "HubSpot の鍵が設定されていません".to_string(),
                ));
            }
            Some(client) => {
                s.running = true;
                s.failed = None;
                let (cfg, generation) = (cfg.clone(), s.generation);
                tokio::spawn(async move {
                    // 途中で落ちても「作っています」のまま残らないよう、別のタスクにして待つ
                    let task = tokio::spawn(async move {
                        let client = client.background();
                        tokio::time::timeout(COMPUTE_LIMIT, compute(&client, &cfg)).await
                    });
                    let result = match task.await {
                        Ok(Ok(r)) => r,
                        Ok(Err(_)) => Err("時間がかかりすぎたため止めました".to_string()),
                        Err(_) => Err("途中で止まりました".to_string()),
                    };
                    let mut s = slot();
                    s.running = false;
                    match result {
                        _ if s.generation != generation => {}
                        Ok(c) => s.ready = Some((Instant::now(), Arc::new(c))),
                        Err(e) => {
                            tracing::warn!(reason = %e, "flow roles: 候補を作れませんでした");
                            s.failed = Some((Instant::now(), e));
                        }
                    }
                });
            }
        }
    }
    Now {
        computed: s.ready.as_ref().map(|(_, c)| c.clone()),
        computing: s.running,
        failed: s.failed.as_ref().map(|(_, e)| e.clone()),
    }
}

// ---------------------------------------------------------------------------
// API
// ---------------------------------------------------------------------------

pub(super) struct Ctx {
    access: CrmAccess,
}

pub fn router(access: CrmAccess) -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/flow/roles/candidates", routing::get(candidates))
        .route("/api/flow/roles/decide", routing::post(decide))
        .route("/api/flow/roles/config", routing::put(put_config))
        .merge(super::units::routes())
        .layer(Extension(Arc::new(Ctx { access })))
}

pub(super) fn err(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "error": code, "message": message })),
    )
        .into_response()
}

pub(super) fn json_response<T: Serialize>(body: T) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

pub(super) struct Who {
    pub(super) email: String,
}

/// オーナー (`NOTICE_DM_OWNER_EMAIL`) か管理者。どちらでもなければ 403。
/// 認可で落ちる人は HubSpot を 1 回も読まない。
#[allow(clippy::result_large_err)]
pub(super) async fn who(
    session: &Session,
    state: &Arc<AppState>,
    ctx: &Ctx,
) -> Result<Who, Response> {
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

pub(in crate::flow) fn csrf_ok(request: &axum::extract::Request) -> bool {
    fetch_request(request.headers()) && crate::check_csrf(request).is_ok()
}

#[derive(Debug, Default, Deserialize)]
struct CandidatesQuery {
    /// `1` で、覚えている候補があっても HubSpot を読み直す
    refresh: Option<String>,
}

struct Loaded {
    state: RolesState,
    /// 決定の記録の更新時刻 (保存するときに、変わっていないことを確かめる)
    version: String,
    snapshot: Option<RolesSnapshot>,
    config: GuessConfig,
    config_roles: BTreeMap<String, String>,
    problems: Vec<String>,
    /// 確かめた対応か決定の記録が読めない (保存しない)
    broken: bool,
}

fn loaded_of(stored: &Stored) -> Loaded {
    let value = |key: &str| stored.get(key).map(|(v, _)| v.as_str());
    let (state, mut problems) =
        parse_state(value(ROLES_KEY), value(HOLDERS_KEY), value(KEY_DECISIONS));
    let broken = !problems.is_empty();
    if broken {
        problems.push(
            "読めなかった分を消さないよう、直るまで保存を止めています。管理者に知らせてください"
                .to_string(),
        );
    }
    let (config, config_problems) = parse_config(value(KEY_CONFIG));
    problems.extend(config_problems);
    Loaded {
        config_roles: roles_in_config(value(SETTINGS_KEY)),
        version: stored
            .get(KEY_DECISIONS)
            .map(|(_, at)| at.clone())
            .unwrap_or_default(),
        snapshot: value(KEY_SNAPSHOT).and_then(|v| serde_json::from_str(v).ok()),
        state,
        config,
        problems,
        broken,
    }
}

async fn load_all(audit: &AuditDb) -> Result<Loaded, String> {
    let audit = audit.clone();
    let stored = tokio::task::spawn_blocking(move || read_all(&audit))
        .await
        .map_err(|e| format!("設定を読む処理が失敗しました: {e}"))??;
    Ok(loaded_of(&stored))
}

/// いま出ている「やること」の行の数 (前から残っているもの・済みを除く。D250)
#[derive(Debug, Clone, Default)]
struct RowsNow {
    /// メール (小文字) → その人の行
    person: BTreeMap<String, u32>,
    /// 役割 → その役割に出る行
    role: BTreeMap<String, u32>,
}

/// 見張り役の今の一覧から、人ごと・役割ごとの行を数える。まだ一覧が無ければ空
async fn rows_now(flow: &super::worker::FlowState, audit: &AuditDb) -> RowsNow {
    use super::rules::Assignee;
    let cfg = super::worker::FlowState::effective(&flow.settings(Some(audit)).await);
    let now = chrono::Utc::now().with_timezone(&jst());
    let mut out = RowsNow::default();
    for t in flow.response(now, |_| true).tasks {
        if let Some(e) = &t.assignee_email {
            *out.person.entry(e.trim().to_lowercase()).or_default() += 1;
        }
        let named = t.assignee_name.as_deref().unwrap_or("");
        let role = (cfg.rules.iter().filter(|r| r.id == t.junction))
            .flat_map(|r| &r.assignee)
            .find_map(|a| match a {
                Assignee::Role(r) | Assignee::Instead(r) if r == named => Some(r),
                // 役割の人が決まっていない行
                Assignee::Role(r) if t.assignee_missing => Some(r),
                _ => None,
            });
        if let Some(r) = role {
            *out.role.entry(r.clone()).or_default() += 1;
        }
    }
    out
}

/// 応答を組み立てる (HubSpot は読まない)。
fn respond(loaded: &Loaded, now: &Now, rows_now: &RowsNow) -> FlowRolesResponse {
    let mut problems = loaded.problems.clone();
    if let Some(e) = &now.failed {
        problems.push(format!("候補を作れませんでした: {e}"));
    }
    let (mut output, read, as_of, source) = match (&now.computed, &loaded.snapshot) {
        (Some(c), snapshot) => {
            problems.extend(c.problems.iter().cloned());
            let mut output = c.guess(loaded);
            let prev = snapshot.as_ref().map(|s| s.output.rows.as_slice());
            mark_changes(prev.unwrap_or_default(), &mut output);
            (output, c.read.clone(), c.at.clone(), "live")
        }
        (None, Some(s)) => (
            s.output.clone(),
            s.read.clone(),
            s.computed_at.clone(),
            "stored",
        ),
        (None, None) => Default::default(),
    };
    let dismissed = dismissed_set(&loaded.state.decisions);
    for r in &mut output.rows {
        r.dismissed =
            dismissed.contains(&(role_key(&r.role, &r.unit), r.email.trim().to_lowercase()));
        r.confirmed_state = match loaded.state.confirmed.get(&role_key(&r.role, &r.unit)) {
            None => "none".to_string(),
            Some(e) if e.trim().eq_ignore_ascii_case(r.email.trim()) => "same".to_string(),
            Some(_) => "different".to_string(),
        };
        // ほかの役割をもう持つ人には、この役もしたときの量を出す (D250)
        let others = super::roles_guess::other_confirmed_roles(r, &loaded.state.confirmed);
        r.load_note = if others.is_empty() {
            String::new()
        } else {
            let held = format!("もう「{}」に確かめてある人です", others.join("・"));
            let own = rows_now.person.get(&r.email.trim().to_lowercase());
            match (own, rows_now.role.get(&r.role)) {
                // 一覧がまだ無ければ、数は書かない
                _ if rows_now.person.is_empty() => held,
                (own, role) => {
                    let (own, role) = (own.copied().unwrap_or(0), role.copied().unwrap_or(0));
                    format!(
                        "{held}。この役もすると 1 日 {} 行です（いまの {own} 行と、この役の {role} 行）",
                        own + role
                    )
                }
            }
        };
    }
    // ほかの役割をもう持つ人は、その役割の候補の下に回す
    (output.rows).sort_by_key(|r| {
        (
            super::roles_guess::role_order(&r.role),
            !r.load_note.is_empty(),
        )
    });
    // 確かめておらず、選べる候補も無い役割は、人を入れられるように必ず出す
    let has = |role: &str| {
        loaded
            .state
            .confirmed
            .keys()
            .any(|k| split_role_key(k).0 == role)
    };
    output.unfilled_roles.retain(|u| !has(&u.role));
    for role in KNOWN_ROLES {
        let rows = || output.rows.iter().filter(|r| r.role == role);
        if has(role)
            || rows().any(|r| !r.dismissed)
            || output.unfilled_roles.iter().any(|u| u.role == role)
        {
            continue;
        }
        let reason = if rows().next().is_some() {
            "候補を全部外しています"
        } else {
            "候補はまだありません"
        };
        output.unfilled_roles.push(UnfilledRole {
            role: role.to_string(),
            reason: reason.to_string(),
            confirmable: true,
        });
    }
    FlowRolesResponse {
        as_of,
        source: if source.is_empty() { "none" } else { source }.to_string(),
        computing: now.computing,
        stale: source == "stored",
        read,
        confirmed: confirmed_views(&loaded.state, &output.rows),
        rows: output.rows,
        assignments: output.assignments,
        unfilled_roles: output.unfilled_roles,
        excluded: output.excluded,
        confirmed_issues: output.confirmed_issues,
        config_roles: loaded
            .config_roles
            .iter()
            .filter(|(role, _)| !loaded.state.confirmed.contains_key(*role))
            .map(|(role, email)| format!("{role}（{}）", email.trim()))
            .collect(),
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
    let force = q.refresh.as_deref() == Some("1");
    let now = current(&state, &loaded.config, force);
    let rows = rows_now(&super::worker::FlowState::global(), &audit).await;
    json_response(respond(&loaded, &now, &rows))
}

/// 確かめる人が、HubSpot の有効な担当者にいるか。いなければ、もう一度確かめてもらう文
fn unlisted_reason(now: &Now, email: &str) -> Option<&'static str> {
    let Some(c) = &now.computed else {
        return Some(
            "HubSpot の担当者の一覧をまだ読めていないため、この人がいるか確かめられません",
        );
    };
    let mut same = c
        .input
        .owners
        .iter()
        .filter(|o| o.email.trim().eq_ignore_ascii_case(email.trim()))
        .peekable();
    if same.peek().is_none() {
        Some("このメールの人は、HubSpot の担当者に見つかりません")
    } else if same.all(|o| o.archived) {
        Some("この人は、HubSpot でアーカイブ済み（退職など）です")
    } else {
        None
    }
}

/// 1 回の決定で書く値 (1 つの文でまとめて書く)
fn values_to_save(
    next: &Loaded,
    now: &Now,
) -> Result<Vec<(&'static str, String)>, serde_json::Error> {
    // 全員外したときも空で書き、前の預かり役を残さない
    let (roles, holders) = split_holders(&next.state.confirmed);
    let mut values = vec![
        (ROLES_KEY, serde_json::to_string(&roles)?),
        (HOLDERS_KEY, serde_json::to_string(&holders)?),
        (KEY_DECISIONS, serde_json::to_string(&next.state.decisions)?),
    ];
    // 欠けた読み取りの結果を、次に比べる元・表示用の候補にしない
    if let Some(c) = now.computed.as_ref().filter(|c| c.complete()) {
        let mut rows = c.guess(next).rows;
        // 比べるのに要るのは候補の行だけ (退職者・所属の表は残さない)
        let snapshot = RolesSnapshot {
            computed_at: c.at.clone(),
            output: GuessOutput {
                rows: rows.clone(),
                ..GuessOutput::default()
            },
            read: c.read.clone(),
        };
        values.push((KEY_SNAPSHOT, serde_json::to_string(&snapshot)?));
        let dismissed = dismissed_set(&next.state.decisions);
        for r in &mut rows {
            r.dismissed =
                dismissed.contains(&(role_key(&r.role, &r.unit), r.email.trim().to_lowercase()));
        }
        let map = candidate_map(&rows, &next.state.confirmed);
        values.push((KEY_ROLE_CANDIDATES, serde_json::to_string(&map)?));
    }
    Ok(values)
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
    let mut loaded = match load_all(&audit).await {
        Ok(l) => l,
        Err(e) => {
            return err(
                StatusCode::SERVICE_UNAVAILABLE,
                "settings_unreadable",
                &format!("設定を読めませんでした: {e}"),
            )
        }
    };
    if loaded.broken {
        return err(
            StatusCode::CONFLICT,
            "state_broken",
            &loaded.problems.join("。"),
        );
    }

    let now = current(&state, &loaded.config, false);
    if req.action.trim() == "confirm" && !req.accept_unlisted {
        if let Some(why) = unlisted_reason(&now, &req.email) {
            return err(StatusCode::CONFLICT, "needs_ack", why);
        }
    }
    let same = |email: &str| email.trim().eq_ignore_ascii_case(req.email.trim());
    let teams = now
        .computed
        .as_ref()
        .and_then(|c| c.input.owners.iter().find(|o| same(&o.email)))
        .map(|o| o.teams.clone())
        .unwrap_or_default();
    let at = chrono::Utc::now().with_timezone(&jst()).to_rfc3339();
    loaded.state = match apply_decision(&loaded.state, &req, &w.email, &at, &teams) {
        Ok(n) => n,
        Err(e) => return err(e.status(), e.code(), &e.message()),
    };
    let Ok(values) = values_to_save(&loaded, &now) else {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "save_failed",
            "保存する形を作れませんでした。何も保存されていません",
        );
    };
    let version = loaded.version.clone();
    let rows = rows_now(&super::worker::FlowState::global(), &audit).await;
    let saved =
        tokio::task::spawn_blocking(move || save_decision(&audit, &values, &version, &w.email))
            .await;
    match saved {
        Ok(Ok(true)) => json_response(respond(&loaded, &now, &rows)),
        Ok(Ok(false)) => err(
            StatusCode::CONFLICT,
            "changed",
            "ほかの保存が先に入ったため、保存していません。最新の状態を出しました。確かめてから、もう一度押してください",
        ),
        _ => err(
            StatusCode::SERVICE_UNAVAILABLE,
            "save_failed",
            "保存できたか確かめられません。画面を開き直して、状態を確かめてください",
        ),
    }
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
    {
        let mut s = slot();
        s.ready = None;
        s.failed = None;
        s.generation += 1;
    }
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
    use super::super::rules::{FIRST_CONTACT, HOLDER, UNIT_LEAD};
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

    fn lead(unit: &str, email: &str, action: &str) -> FlowRoleDecisionRequest {
        FlowRoleDecisionRequest {
            unit: unit.into(),
            ..req(UNIT_LEAD, email, action)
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
            load_note: String::new(),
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
    fn ユニット長はユニットごとに1人() {
        let run = |s: &RolesState, r: &FlowRoleDecisionRequest| apply_decision(s, r, "o", "t", &[]);
        let one = run(
            &RolesState::default(),
            &lead("第1", "a@example.com", "confirm"),
        )
        .unwrap();
        // 別のユニットには別の人も、同じ人も確かめられる
        let two = run(&one, &lead("第2", "b@example.com", "confirm")).unwrap();
        assert_eq!(
            two.confirmed.keys().collect::<Vec<_>>(),
            ["ユニット長:第1", "ユニット長:第2"]
        );
        // 同じユニットの 2 人目と、ユニットの無いものは断る
        assert_eq!(
            run(&two, &lead("第1", "c@example.com", "confirm")),
            Err(DecideError::RoleTaken {
                role: "ユニット長（第1）".into(),
                current: "a@example.com".into()
            })
        );
        assert_eq!(
            run(&two, &lead(" ", "c@example.com", "confirm")),
            Err(DecideError::UnitRequired)
        );
        // 確かめを外すのは、そのユニットの分だけ
        assert!(run(&two, &lead("第2", "a@example.com", "unconfirm")).is_err());
        // 「直す」でユニットだけを変えたら、元のユニットからは外れる
        let mut r = lead("第3", "a@example.com", "confirm");
        r.from_role = UNIT_LEAD.into();
        r.from_unit = "第1".into();
        r.from_email = "a@example.com".into();
        let moved = run(&two, &r).unwrap();
        assert_eq!(
            moved.confirmed.keys().collect::<Vec<_>>(),
            ["ユニット長:第2", "ユニット長:第3"]
        );
        let views = confirmed_views(&moved, &[]);
        assert_eq!(
            (views[1].role.as_str(), views[1].unit.as_str()),
            ("ユニット長", "第3")
        );
        assert!(dismissed_set(&moved.decisions)
            .contains(&("ユニット長:第1".into(), "a@example.com".into())));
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
    fn ユニット長も確かめられ_形のないメールは確かめられない() {
        let state = RolesState::default();
        let next = apply_decision(
            &state,
            &lead("第1", "a@example.com", "confirm"),
            "o",
            "t",
            &[],
        )
        .expect("通る");
        assert_eq!(next.confirmed.len(), 1);
        // 流れの見張り役が読める形で書く
        let raw = serde_json::to_string(&next.confirmed).unwrap();
        assert_eq!(
            crate::flow::rules::parse_confirmed_roles(&raw).unwrap(),
            next.confirmed
        );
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
    fn 確かめた行を直すと元の確かめを外して新しい方だけが残る() {
        let mut state = RolesState::default();
        state.confirmed.insert("SV".into(), "a@example.com".into());
        // 役割を変える
        let mut r = req("マネージャー", "a@example.com", "confirm");
        r.from_role = "SV".into();
        r.from_email = "A@example.com".into();
        let next = apply_decision(&state, &r, "o", "t", &[]).expect("通る");
        assert_eq!(
            next.confirmed.keys().collect::<Vec<_>>(),
            vec!["マネージャー"]
        );
        let actions: Vec<&str> = next.decisions.iter().map(|d| d.action.as_str()).collect();
        assert_eq!(actions, vec!["unconfirm", "dismiss", "confirm"]);
        // 同じ役割のまま人を変える
        let mut r = req("SV", "b@example.com", "confirm");
        r.from_role = "SV".into();
        r.from_email = "a@example.com".into();
        let next = apply_decision(&state, &r, "o", "t", &[]).expect("通る");
        assert_eq!(
            next.confirmed.get("SV").map(String::as_str),
            Some("b@example.com")
        );
        // 移る先に別の人がいれば何も変えない
        state
            .confirmed
            .insert("マネージャー".into(), "c@example.com".into());
        let mut r = req("マネージャー", "a@example.com", "confirm");
        r.from_role = "SV".into();
        r.from_email = "a@example.com".into();
        assert!(matches!(
            apply_decision(&state, &r, "o", "t", &[]),
            Err(DecideError::RoleTaken { .. })
        ));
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
            assert!(c.bulk_source && c.by_person);
            assert_eq!(
                c.changed_at.date(),
                NaiveDate::from_ymd_opt(2026, 12, 20).unwrap()
            );
        }
        // ワークフロー・連携の変更は、人の操作ではない
        let rec = json!({"id": "D3", "propertiesWithHistory": {"consultant": [
            {"value": "2", "timestamp": "2026-12-10T01:00:00Z", "sourceType": "CRM_UI"},
            {"value": "3", "timestamp": "2026-12-20T01:00:00Z", "updatedByUserId": "u-1", "sourceType": "AUTOMATION_PLATFORM"},
        ]}});
        assert!(!changes_of(&rec, "D3", "consultant")[0].by_person);
        // 履歴が無ければ何も作らない
        assert!(changes_of(&json!({"id": "D2"}), "D2", "hubspot_owner_id").is_empty());
    }

    // --- 保存 ---

    fn owner(email: &str, archived: bool) -> OwnerFact {
        OwnerFact {
            id: email.into(),
            email: email.into(),
            name: "架空 太郎".into(),
            archived,
            teams: vec!["新規営業".into()],
            user_id: Some("u-1".into()),
        }
    }

    /// `u-1` (a@example.com) が 12 件をまとめて付け替えた読み取り
    fn computed() -> Computed {
        let day = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();
        Computed {
            input: GuessInput {
                as_of: NaiveDate::from_ymd_opt(2026, 12, 30).unwrap(),
                config: GuessConfig::default_config(),
                owners: vec![
                    owner("a@example.com", false),
                    owner("old@example.com", true),
                ],
                deals: vec![],
                partial_deals: vec![],
                owner_history: Some(HistoryRead {
                    changes: (0..12)
                        .map(|n| OwnerChangeFact {
                            deal_id: format!("D{n}"),
                            property: HISTORY_OWNER.into(),
                            changed_at: day.and_hms_opt(10, 0, 0).unwrap(),
                            from_id: Some("x".into()),
                            to_id: Some("y".into()),
                            by_user_id: Some("u-1".into()),
                            bulk_source: true,
                            by_person: true,
                        })
                        .collect(),
                    deals: 12,
                    total: 12,
                    partial: false,
                }),
                consultant_history: Some(HistoryRead::default()),
                zoom_depts: vec![],
                org: OrgRecords::default(),
                confirmed: vec![],
            },
            read: ReadSummary::default(),
            problems: vec![],
            at: "2026-12-30T09:00:00+09:00".into(),
        }
    }

    fn now(computed: Option<Computed>) -> Now {
        Now {
            computed: computed.map(Arc::new),
            computing: false,
            failed: None,
        }
    }

    fn stored(values: &[(&str, &str)]) -> Loaded {
        loaded_of(
            &values
                .iter()
                .map(|(k, v)| (k.to_string(), (v.to_string(), "t1".to_string())))
                .collect(),
        )
    }

    #[tokio::test]
    async fn 先に入った保存を後の保存で消さない() {
        let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
        let decide = |loaded: &Loaded, role: &str| {
            let state = apply_decision(
                &loaded.state,
                &req(role, "a@example.com", "confirm"),
                "o",
                "t",
                &[],
            )
            .expect("通る");
            let next = Loaded {
                state,
                version: loaded.version.clone(),
                ..loaded_of(&Stored::new())
            };
            values_to_save(&next, &now(Some(computed()))).expect("書き出せる")
        };
        tokio::task::spawn_blocking(move || {
            // 2 人が同じ状態を読んでから、別々の役割を確かめる
            let first = loaded_of(&read_all(&audit).unwrap());
            let second = loaded_of(&read_all(&audit).unwrap());
            assert!(
                save_decision(&audit, &decide(&first, "SV"), &first.version, "o").expect("書ける")
            );
            let late = decide(&second, "経理");
            assert!(!save_decision(&audit, &late, &second.version, "p").expect("書ける"));
            // 先の保存がそのまま残る (対応も記録も)
            let after = loaded_of(&read_all(&audit).unwrap());
            assert_eq!(after.state.confirmed.keys().collect::<Vec<_>>(), vec!["SV"]);
            assert_eq!(after.state.decisions.len(), 1);
            assert!(!after.broken && after.snapshot.is_some());
            // 読み直してからなら両方残る
            assert!(
                save_decision(&audit, &decide(&after, "経理"), &after.version, "p")
                    .expect("書ける")
            );
            let after = loaded_of(&read_all(&audit).unwrap());
            assert_eq!(after.state.confirmed.len(), 2);
            assert_eq!(after.state.decisions.len(), 2);
        })
        .await
        .expect("join");
    }

    /// 預かり役を知らない前の版の読み方の写し (役割 8 つだけ。知らない役割が 1 つでもあれば全体を読めないものとする)。
    /// 前の版が読む鍵は config・roles・role_candidates・unit_members と、画面の記録だけ。
    /// 出したときの版と同じであることが大事なので、今の決まりに合わせて直さない
    fn old_version_reads(json: &str) -> Result<BTreeMap<String, String>, String> {
        const OLD: [&str; 8] = [
            "事業部長",
            "マネージャー",
            "SV",
            "業務管理部",
            "経理",
            "管理",
            "ユニット長",
            "一次対応の担当",
        ];
        let m: BTreeMap<String, String> = serde_json::from_str(json).map_err(|e| e.to_string())?;
        for k in m.keys() {
            let (role, unit) = match k.split_once(':') {
                Some((r @ ("ユニット長" | "一次対応の担当"), unit)) => (r, unit),
                _ => (k.as_str(), ""),
            };
            let needs_unit = ["ユニット長", "一次対応の担当"].contains(&role);
            if !OLD.contains(&role) || (needs_unit && unit.trim().is_empty()) {
                return Err(format!("役割「{role}」は決まった名前ではありません"));
            }
        }
        Ok(m)
    }

    #[tokio::test]
    async fn 預かり役を選んでも_前の版はほかの確かめた役割をそのまま読める() {
        let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
        tokio::task::spawn_blocking(move || {
            let save = |r: FlowRoleDecisionRequest| {
                let mut l = loaded_of(&read_all(&audit).unwrap());
                l.state = apply_decision(&l.state, &r, "o", "t", &[]).expect("通る");
                let values = values_to_save(&l, &now(Some(computed()))).unwrap();
                assert!(save_decision(&audit, &values, &l.version, "o").unwrap());
                std::thread::sleep(Duration::from_millis(2));
            };
            let settings = || super::super::worker::load_settings(&audit).unwrap();
            let raw = |key: &str| read_all(&audit).unwrap()[key].0.clone();
            save(req("SV", "sv@example.com", "confirm"));
            save(lead("第1", "lead@example.com", "confirm"));
            save(req(FIRST_CONTACT, "first@example.com", "confirm"));
            save(req(HOLDER, "h1@example.com", "confirm"));
            save(req(HOLDER, "h2@example.com", "confirm"));
            // 前の版: 預かり役は見えず、ほかの 3 つはそのまま
            let old = old_version_reads(&raw(ROLES_KEY)).expect("前の版でも読める");
            assert_eq!(old.len(), 3);
            assert_eq!(old["SV"], "sv@example.com");
            // 混ぜて書くと前の版が読めなくなること (この試験が見分けられること) も確かめる
            assert!(old_version_reads(&raw(HOLDERS_KEY)).is_err());
            // 今の版: 周回も画面も、5 つとも読む
            let s = settings();
            assert_eq!(s.confirmed_roles.unwrap().len(), 5);
            assert!(!s.roles_unreadable && !s.holders_unreadable);
            let l = loaded_of(&read_all(&audit).unwrap());
            assert!(!l.broken);
            assert_eq!(l.state.confirmed.len(), 5);
            // 前の版で役割を直しても (鍵 `roles` だけを書く)、預かり役は残る
            let at = "2027-01-01T00:00:00Z";
            let by_old = r#"{"SV":"sv2@example.com"}"#;
            let put = |key: &str, value: &str| {
                audit
                    .turso()
                    .execute(
                        "UPDATE flow_settings SET value = ?1, updated_at = ?2 WHERE key = ?3",
                        &[&value, &at, &key],
                    )
                    .unwrap();
            };
            put(ROLES_KEY, by_old);
            assert_eq!(settings().confirmed_roles.unwrap().len(), 3);
            // 預かり役だけが読めないとき: ほかの役割は使い続け、画面の保存は止める
            put(HOLDERS_KEY, "{broken");
            let s = settings();
            assert!(s.holders_unreadable && !s.roles_unreadable);
            assert_eq!(s.confirmed_roles.unwrap().len(), 1);
            assert!(loaded_of(&read_all(&audit).unwrap()).broken);
            // 全員外したら残らない
            put(
                HOLDERS_KEY,
                r#"{"預かり役:h1@example.com":"h1@example.com"}"#,
            );
            save(req(HOLDER, "h1@example.com", "unconfirm"));
            assert_eq!(raw(HOLDERS_KEY), "{}");
        })
        .await
        .expect("join");
    }

    #[test]
    fn 読めない保存があれば保存を止める() {
        let l = stored(&[(ROLES_KEY, r#"{"SV":"a@example.com","経理":"not-an-email"}"#)]);
        assert_eq!(l.state.confirmed.len(), 1);
        assert!(l.broken);
        assert!(stored(&[(ROLES_KEY, "{broken")]).broken);
        // ユニットの無いユニット長は使わない
        assert!(stored(&[(ROLES_KEY, r#"{"ユニット長":"b@example.com"}"#)]).broken);
        assert!(stored(&[(KEY_DECISIONS, "{broken")]).broken);
        let ok = stored(&[(
            ROLES_KEY,
            r#"{"SV":"a@example.com","ユニット長:第1":"b@example.com"}"#,
        )]);
        assert!(!ok.broken);
        assert_eq!(ok.state.confirmed.len(), 2);
    }

    #[test]
    fn 欠けた読み取りは次に比べる元にせず_残すのは候補の行だけ() {
        let next = stored(&[]);
        let keys = |c: Computed| -> Vec<&'static str> {
            values_to_save(&next, &now(Some(c)))
                .unwrap()
                .into_iter()
                .map(|(k, _)| k)
                .collect()
        };
        assert_eq!(
            keys(computed()),
            vec![
                ROLES_KEY,
                HOLDERS_KEY,
                KEY_DECISIONS,
                KEY_SNAPSHOT,
                KEY_ROLE_CANDIDATES
            ]
        );
        let mut c = computed();
        c.input.owner_history = None;
        assert_eq!(keys(c), vec![ROLES_KEY, HOLDERS_KEY, KEY_DECISIONS]);
        let values = values_to_save(&next, &now(Some(computed()))).unwrap();
        assert!(values[3].1.contains("a@example.com"));
        assert!(!values[3].1.contains("old@example.com"), "退職者は残さない");
    }

    #[test]
    fn 担当者にいない人と退職者はもう一度確かめてもらう() {
        let n = now(Some(computed()));
        assert_eq!(unlisted_reason(&n, "A@example.com"), None);
        assert!(unlisted_reason(&n, "old@example.com")
            .unwrap()
            .contains("アーカイブ済み"));
        assert!(unlisted_reason(&n, "typo@example.com")
            .unwrap()
            .contains("見つかりません"));
        assert!(unlisted_reason(&now(None), "a@example.com")
            .unwrap()
            .contains("まだ読めていない"));
    }

    #[test]
    fn 候補の決まりの上書きを読む() {
        let (cfg, problems) = parse_config(Some(r#"{"bulk_min_deals": 8}"#));
        assert_eq!(cfg.bulk_min_deals, 8);
        assert!(problems.is_empty());
        let (cfg, problems) = parse_config(Some("{broken"));
        assert_eq!(cfg, GuessConfig::default_config());
        assert_eq!(problems.len(), 1);
    }

    // --- 応答 ---

    #[test]
    fn 応答では外した行に印が付き_確かめた対応の一覧が出る() {
        let mut loaded = stored(&[]);
        for r in [
            req("SV", "a@example.com", "confirm"),
            req("事業部長", "a@example.com", "dismiss"),
        ] {
            loaded.state = apply_decision(
                &loaded.state,
                &r,
                "o@example.com",
                "t",
                &["新規営業".into()],
            )
            .expect("通る");
        }
        let body = respond(&loaded, &now(Some(computed())), &RowsNow::default());
        assert_eq!(body.source, "live");
        let of = |role: &str| body.rows.iter().find(|r| r.role == role).expect("行");
        assert!(!of("SV").dismissed);
        assert_eq!(of("SV").confirmed_state, "same");
        assert!(of("事業部長").dismissed);
        assert_eq!(body.confirmed.len(), 1);
        assert_eq!(body.confirmed[0].decided_by, "o@example.com");
        assert_eq!(body.confirmed[0].teams, vec!["新規営業".to_string()]);
        assert_eq!(body.known_roles.len(), KNOWN_ROLES.len());
        // 確かめておらず、選べる候補も無い役割は全部、人を入れられるように出す
        let unfilled: Vec<&str> = body
            .unfilled_roles
            .iter()
            .map(|u| u.role.as_str())
            .collect();
        for role in ["事業部長", "業務管理部", "経理", "管理", "ユニット長"] {
            assert!(unfilled.contains(&role), "{role}: {unfilled:?}");
        }
        assert!(!unfilled.contains(&"SV"));
        let v = serde_json::to_value(&body).expect("書き出せる");
        assert_eq!(v["rows"][0]["evidence"][0]["source"], "owner_history");
        assert_eq!(v["computing"], false);
    }

    #[test]
    fn まだ読めていないときも_保存された候補か空で答える() {
        // 何も無い: 作っていることと、人を入れられる役割を出す
        let mut n = now(None);
        n.computing = true;
        let body = respond(&stored(&[]), &n, &RowsNow::default());
        assert_eq!(body.source, "none");
        assert!(body.computing && !body.stale);
        assert_eq!(body.unfilled_roles.len(), KNOWN_ROLES.len());
        // 前の候補がある
        let snap = RolesSnapshot {
            computed_at: "2026-12-29T09:00:00+09:00".into(),
            output: GuessOutput {
                rows: vec![row("SV", "a@example.com")],
                ..GuessOutput::default()
            },
            read: ReadSummary::default(),
        };
        let raw = serde_json::to_string(&snap).unwrap();
        let mut n = now(None);
        n.failed = Some("担当者の一覧を読めませんでした".into());
        let body = respond(
            &stored(&[(KEY_SNAPSHOT, raw.as_str())]),
            &n,
            &RowsNow::default(),
        );
        assert_eq!((body.source.as_str(), body.stale), ("stored", true));
        assert_eq!(body.rows.len(), 1);
        assert!(body.problems[0].contains("担当者の一覧を読めませんでした"));
    }

    #[test]
    fn 決まりの表に値がある役割を知らせる() {
        let mut cfg = FlowConfig::default_rules();
        cfg.roles.insert("SV".into(), "a@example.com".into());
        cfg.roles.insert("経理".into(), "b@example.com".into());
        let raw = serde_json::to_string(&cfg).unwrap();
        let l = stored(&[
            (SETTINGS_KEY, raw.as_str()),
            (ROLES_KEY, r#"{"SV":"c@example.com"}"#),
        ]);
        let body = respond(&l, &now(None), &RowsNow::default());
        assert_eq!(body.config_roles, vec!["経理（b@example.com）".to_string()]);
    }

    /// D250: ほかの役をもう持つ人は、その役割の候補の下に回し、この役もしたときの量を添える
    #[test]
    fn ほかの役を持つ人は候補の下に回し_1日の行の数を添える() {
        let l = stored(&[(ROLES_KEY, r#"{"SV":"a@example.com"}"#)]);
        let mut held = row("事業部長", "A@example.com");
        held.confidence = Confidence::High;
        let saved = RolesSnapshot {
            output: GuessOutput {
                rows: vec![
                    held,
                    row("事業部長", "b@example.com"),
                    row("SV", "a@example.com"),
                ],
                ..Default::default()
            },
            ..Default::default()
        };
        let l = Loaded {
            snapshot: Some(saved),
            ..l
        };
        let counts = RowsNow {
            person: [("a@example.com".to_string(), 10)].into(),
            role: [("事業部長".to_string(), 20)].into(),
        };
        let body = respond(&l, &now(None), &counts);
        let got: Vec<(&str, &str, &str)> = (body.rows.iter())
            .map(|r| (r.role.as_str(), r.email.as_str(), r.load_note.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("事業部長", "b@example.com", ""),
                (
                    "事業部長",
                    "A@example.com",
                    "もう「SV」に確かめてある人です。この役もすると 1 日 30 行です（いまの 10 行と、この役の 20 行）"
                ),
                // 自分の役の行には添えない
                ("SV", "a@example.com", ""),
            ]
        );
        // 一覧がまだ無ければ、数は書かない
        let body = respond(&l, &now(None), &RowsNow::default());
        assert_eq!(body.rows[1].load_note, "もう「SV」に確かめてある人です");
    }
}
