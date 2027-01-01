//! 担当の対応表の候補の決まり (純粋関数。HubSpot も時計も DB も読まない)。
//!
//! 入力 (HubSpot の担当者とチーム、直近の取引の担当の付き方、担当の変更履歴、Zoom の部署、
//! 毎朝の DB の units・members、確かめた対応) から、役割ごとの候補を **根拠つきで** 作る。
//!
//! 守ること:
//! - 候補は候補のまま出す。確かめた対応 (`confirmed`) は読むだけで、書き換えない。
//! - すべての候補行に根拠 (どのデータから、何件で) を付ける。件数の無い根拠も「1 件」と数える。
//! - アーカイブされた担当者・メールアドレスの無い担当者は候補にしない (割り当てに使えないため)。
//!   ただし「外した理由」は一覧に残す。
//! - チームに入っていない人を、ほかの人のチームに寄せて作らない (ユニットの欄は空のまま、理由を書く)。
//!
//! しきい値・役割の割り当て・部署名は [`GuessConfig`] で変える (コードを直さない)。

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Duration, NaiveDate, NaiveDateTime};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::rules::{known_role_key, role_key, split_role_key, FIRST_CONTACT, HOLDER, KNOWN_ROLES};

/// 候補の表に出す役割 (仕様の 3-2 の 7 つと、応募の一次対応の担当・預かり役)。
pub const TARGET_ROLES: [&str; 9] = [
    "事業部長",
    "マネージャー",
    "SV",
    "ユニット長",
    "業務管理部",
    "経理",
    "管理",
    FIRST_CONTACT,
    HOLDER,
];

/// 担当の変更履歴で「まとめて付け替えた」と数える項目。
pub const HISTORY_OWNER: &str = "hubspot_owner_id";
pub const HISTORY_CONSULTANT: &str = "consultant";

fn d_lookback() -> u32 {
    90
}
fn d_bulk_min() -> u32 {
    5
}
fn d_mid() -> u32 {
    10
}
fn d_high() -> u32 {
    30
}
fn d_assign_min() -> u32 {
    3
}
fn d_bpo_teams() -> Vec<String> {
    vec!["BPO_リクロジ".to_string()]
}
fn d_fs_teams() -> Vec<String> {
    vec!["新規営業".to_string()]
}
fn d_fs_apo() -> StageKey {
    StageKey {
        pipeline: "21724969".to_string(),
        stage: String::new(),
        stage_id: "52035886".to_string(),
    }
}
fn d_bpo_apo() -> StageKey {
    StageKey {
        pipeline: "753186575".to_string(),
        stage: "アポ日確定".to_string(),
        stage_id: String::new(),
    }
}
fn d_bulk_owner_roles() -> Vec<String> {
    vec!["事業部長".to_string(), "SV".to_string()]
}
fn d_bulk_consultant_roles() -> Vec<String> {
    vec!["マネージャー".to_string()]
}
fn d_unit_leader_role() -> String {
    "ユニット長".to_string()
}
fn d_unit_leader_keywords() -> Vec<String> {
    vec!["ユニット長".to_string()]
}

/// 候補の決まり (すべて仮。`flow_settings` の `roles_guess_config` で上書きできる)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct GuessConfig {
    /// 取引の担当の付き方・変更履歴を何日前まで見るか
    #[serde(default = "d_lookback")]
    pub lookback_days: u32,
    /// 同じ日に何人分かの取引を付け替えたら「まとめて付け替えた」と数えるか
    #[serde(default = "d_bulk_min")]
    pub bulk_min_deals: u32,
    /// 確からしさ「中」の件数
    #[serde(default = "d_mid")]
    pub mid_deals: u32,
    /// 確からしさ「高」の件数
    #[serde(default = "d_high")]
    pub high_deals: u32,
    /// 所属の表 (CS・BPO のアポインター・FS) に出す最小件数
    #[serde(default = "d_assign_min")]
    pub assign_min_deals: u32,
    /// BPO 側のチーム名
    #[serde(default = "d_bpo_teams")]
    pub bpo_teams: Vec<String>,
    /// FS (新規営業) 側のチーム名
    #[serde(default = "d_fs_teams")]
    pub fs_teams: Vec<String>,
    /// FS と数えるステージ (新規営業のアポ日確定)
    #[serde(default = "d_fs_apo")]
    pub fs_apo_stage: StageKey,
    /// BPO のアポと数えるステージ
    #[serde(default = "d_bpo_apo")]
    pub bpo_apo_stage: StageKey,
    /// 担当 (`hubspot_owner_id`) をまとめて付け替えた人に出す役割
    #[serde(default = "d_bulk_owner_roles")]
    pub bulk_owner_roles: Vec<String>,
    /// 担当 (`consultant`) をまとめて付け替えた人に出す役割
    #[serde(default = "d_bulk_consultant_roles")]
    pub bulk_consultant_roles: Vec<String>,
    /// 毎朝の記録で「ユニット長」と読む役割名
    #[serde(default = "d_unit_leader_role")]
    pub unit_leader_role: String,
    /// 毎朝の記録の肩書きにこの言葉が入っていたらユニット長と読む
    #[serde(default = "d_unit_leader_keywords")]
    pub unit_leader_keywords: Vec<String>,
    /// Zoom の部署名の一部 → 出す役割 (既定は空。推測で埋めない)
    #[serde(default)]
    pub dept_role_hints: BTreeMap<String, String>,
}

/// ステージの指定 (表示名か ID のどちらでも)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct StageKey {
    pub pipeline: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stage: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stage_id: String,
}

impl Default for GuessConfig {
    fn default() -> Self {
        Self::default_config()
    }
}

impl GuessConfig {
    /// 既定の候補の決まり (値はすべて仮)
    pub fn default_config() -> GuessConfig {
        GuessConfig {
            lookback_days: d_lookback(),
            bulk_min_deals: d_bulk_min(),
            mid_deals: d_mid(),
            high_deals: d_high(),
            assign_min_deals: d_assign_min(),
            bpo_teams: d_bpo_teams(),
            fs_teams: d_fs_teams(),
            fs_apo_stage: d_fs_apo(),
            bpo_apo_stage: d_bpo_apo(),
            bulk_owner_roles: d_bulk_owner_roles(),
            bulk_consultant_roles: d_bulk_consultant_roles(),
            unit_leader_role: d_unit_leader_role(),
            unit_leader_keywords: d_unit_leader_keywords(),
            dept_role_hints: BTreeMap::new(),
        }
    }

    /// 形の検査 (保存の前に呼ぶ)。問題を全部並べて返す
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut e = Vec::new();
        if !(1..=3650).contains(&self.lookback_days) {
            e.push("見る日数 (lookback_days) は 1〜3650 にしてください".into());
        }
        for (name, v) in [
            ("bulk_min_deals", self.bulk_min_deals),
            ("mid_deals", self.mid_deals),
            ("high_deals", self.high_deals),
            ("assign_min_deals", self.assign_min_deals),
        ] {
            if !(1..=100_000).contains(&v) {
                e.push(format!("{name} は 1〜100000 にしてください"));
            }
        }
        if self.high_deals < self.mid_deals {
            e.push("high_deals は mid_deals 以上にしてください".into());
        }
        for (name, list) in [
            ("bulk_owner_roles", &self.bulk_owner_roles),
            ("bulk_consultant_roles", &self.bulk_consultant_roles),
        ] {
            for r in list {
                if !TARGET_ROLES.contains(&r.as_str()) {
                    e.push(format!("{name} の役割「{r}」は決まった名前ではありません"));
                }
            }
        }
        if !TARGET_ROLES.contains(&self.unit_leader_role.as_str()) {
            e.push(format!(
                "unit_leader_role「{}」は決まった名前ではありません",
                self.unit_leader_role
            ));
        }
        for (dept, role) in &self.dept_role_hints {
            if dept.trim().is_empty() {
                e.push("dept_role_hints の部署名が空です".into());
            }
            if !TARGET_ROLES.contains(&role.as_str()) {
                e.push(format!(
                    "dept_role_hints の役割「{role}」は決まった名前ではありません"
                ));
            }
        }
        for (name, s) in [
            ("fs_apo_stage", &self.fs_apo_stage),
            ("bpo_apo_stage", &self.bpo_apo_stage),
        ] {
            if s.pipeline.trim().is_empty()
                || (s.stage.trim().is_empty() && s.stage_id.trim().is_empty())
            {
                e.push(format!(
                    "{name} はパイプラインと、表示名か ID を書いてください"
                ));
            }
        }
        if e.is_empty() {
            Ok(())
        } else {
            Err(e)
        }
    }
}

// ---------------------------------------------------------------------------
// 入力
// ---------------------------------------------------------------------------

/// HubSpot の担当者 1 人。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnerFact {
    pub id: String,
    pub email: String,
    pub name: String,
    /// アーカイブ済み (退職など)
    pub archived: bool,
    pub teams: Vec<String>,
    /// HubSpot のユーザー ID (担当の変更履歴の更新者と結ぶ)
    pub user_id: Option<String>,
}

/// 取引の担当の付き方から分かる仕事の種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Function {
    /// 納品管理の `consultant`
    Cs,
    /// BPO のアポ日確定に入った取引の `bpo_26`
    Bpo,
    /// 新規営業のアポ日確定にいる取引の `hubspot_owner_id`
    Fs,
}

impl Function {
    const ALL: [Function; 3] = [Function::Cs, Function::Bpo, Function::Fs];

    pub fn label(self) -> &'static str {
        match self {
            Function::Cs => "CS",
            Function::Bpo => "BPO のアポインター",
            Function::Fs => "FS",
        }
    }

    /// 根拠の文 (件数の前まで)
    fn what(self, days: u32) -> String {
        match self {
            Function::Cs => format!(
                "直近 {days} 日に更新された納品管理の取引で、コンサル担当（consultant）になっているもの"
            ),
            Function::Bpo => format!(
                "直近 {days} 日に BPO のアポ日確定へ入った取引で、アポ獲得者（bpo_26）になっているもの"
            ),
            Function::Fs => {
                "いま新規営業のアポ日確定にいる取引で、担当になっているもの".to_string()
            }
        }
    }
}

/// 取引 1 件の、仕事の種類ごとの担当。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DealFact {
    pub id: String,
    pub function: Function,
    pub person_id: String,
}

/// 担当の変更履歴 1 件 (誰から誰へ、いつ、誰が)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerChangeFact {
    pub deal_id: String,
    /// `hubspot_owner_id` か `consultant`
    pub property: String,
    /// JST
    pub changed_at: NaiveDateTime,
    pub from_id: Option<String>,
    pub to_id: Option<String>,
    /// 更新者の HubSpot ユーザー ID
    pub by_user_id: Option<String>,
    /// 一括操作の記録 (sourceType が一括操作のもの)
    pub bulk_source: bool,
    /// 人の操作 (画面・一括操作・取り込み)。ワークフロー・連携・複製などは false
    pub by_person: bool,
}

/// 担当の変更履歴を読めた範囲。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HistoryRead {
    pub changes: Vec<OwnerChangeFact>,
    /// 履歴を読んだ取引
    pub deals: u32,
    /// 条件に合う取引の全部
    pub total: u32,
    /// 全部は読めていない
    pub partial: bool,
}

/// Zoom の部署 (メール → 部署名)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZoomDeptFact {
    pub email: String,
    pub dept: String,
}

/// 毎朝の DB の units。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgUnit {
    pub id: String,
    pub name: String,
}

/// 毎朝の DB の members (ユニットと肩書き)。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgMember {
    pub email: String,
    pub name: String,
    pub unit_id: Option<String>,
    /// 肩書き (「ユニット長」など)
    pub role: Option<String>,
}

/// 毎朝の DB の units・members (任意。空でもよい)。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgRecords {
    pub units: Vec<OrgUnit>,
    pub members: Vec<OrgMember>,
}

/// 確かめた対応 1 行 (読むだけ。書き換えない)。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfirmedFact {
    pub role: String,
    /// ユニット長だけ。ほかの役割は空
    pub unit: String,
    pub email: String,
    /// 確かめた時点のチーム (チームの移動に印を付けるため)
    pub teams_at_decision: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct GuessInput {
    /// 基準日 (この日の時点で見る)
    pub as_of: NaiveDate,
    pub config: GuessConfig,
    pub owners: Vec<OwnerFact>,
    pub deals: Vec<DealFact>,
    /// 全部は読めていない仕事の種類
    pub partial_deals: Vec<Function>,
    /// `hubspot_owner_id` の変更履歴。読めなかったら None (0 件とは別)
    pub owner_history: Option<HistoryRead>,
    /// `consultant` の変更履歴。読めなかったら None
    pub consultant_history: Option<HistoryRead>,
    pub zoom_depts: Vec<ZoomDeptFact>,
    pub org: OrgRecords,
    pub confirmed: Vec<ConfirmedFact>,
}

impl GuessInput {
    fn history(&self, property: &str) -> Option<&HistoryRead> {
        if property == HISTORY_OWNER {
            self.owner_history.as_ref()
        } else {
            self.consultant_history.as_ref()
        }
    }
}

// ---------------------------------------------------------------------------
// 出力
// ---------------------------------------------------------------------------

/// 確からしさ (3 段)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    Low,
    Mid,
    High,
}

/// 根拠の出どころ。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceSource {
    /// 取引の担当の変更履歴
    OwnerHistory,
    /// 取引の担当の付き方
    Deals,
    /// HubSpot のチーム
    Teams,
    /// Zoom の部署
    ZoomDept,
    /// 毎朝の DB の units・members
    OrgRecords,
}

/// 根拠 1 つ (どのデータから、何件で)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct Evidence {
    pub source: EvidenceSource,
    /// 件数 (記録が 1 件のものは 1)
    pub count: u32,
    /// 何日分のデータか (時点のデータ・所属の記録は 0)
    pub window_days: u32,
    /// 人に見せる文
    pub text: String,
}

/// 確かめた対応と、今読み取れることの食い違い。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmedIssueKind {
    /// HubSpot の担当者の一覧に見つからない
    NotFound,
    /// アーカイブ済み (退職など)
    Archived,
    /// チームが変わった
    TeamChanged,
    /// 確かめた人は候補に出ず、ほかの人が候補に出ている
    NoCandidate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ConfirmedIssue {
    pub role: String,
    pub email: String,
    pub kind: ConfirmedIssueKind,
    pub text: String,
}

/// 候補行 (役割・ユニット・人・根拠・確からしさ)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct CandidateRow {
    pub role: String,
    /// ユニット (毎朝の記録のユニット名、無ければチームから読んだ BPO・FS。どちらも無ければ空)
    pub unit: String,
    /// ユニットの欄がなぜ空か (空のときだけ)
    pub unit_note: String,
    /// 担当の種類 (CS・BPO のアポインター・FS)
    pub function: String,
    pub email: String,
    pub name: String,
    /// HubSpot のチーム (確かめた時点の記録とくらべるため)
    pub teams: Vec<String>,
    pub confidence: Confidence,
    pub evidence: Vec<Evidence>,
    /// 根拠の文 (人が読む)
    pub evidence_text: String,
    /// 同じ人が候補になっているほかの役割
    pub also_roles: Vec<String>,
    /// 流れの見張り役 (1-1) の役割の表にあり、確かめられるか
    pub confirmable: bool,
    /// 確かめた対応と同じ人か (none / same / different)
    pub confirmed_state: String,
    /// 前回の候補から変わった
    pub changed: bool,
    pub change_note: String,
    /// 外した行 (画面の操作で付ける。候補の計算では常に false)
    pub dismissed: bool,
    /// ほかの役割をもう確かめてある人なら、その役割と、この役もしたときの行の数 (画面で付ける。D250)。ふつうは空
    #[serde(default)]
    pub load_note: String,
}

/// 候補が出なかった役割。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct UnfilledRole {
    pub role: String,
    pub reason: String,
    pub confirmable: bool,
}

/// 候補にできなかった人。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ExcludedPerson {
    pub email: String,
    pub name: String,
    pub reason: String,
}

/// 所属の事実 (候補の材料。役割の行ではない)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AssignmentFact {
    pub email: String,
    pub name: String,
    /// CS / BPO のアポインター / FS
    pub function: String,
    pub count: u32,
    pub text: String,
}

/// 前回の候補から消えた行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct RemovedRow {
    pub role: String,
    pub email: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct GuessOutput {
    pub rows: Vec<CandidateRow>,
    pub assignments: Vec<AssignmentFact>,
    pub unfilled_roles: Vec<UnfilledRole>,
    pub excluded: Vec<ExcludedPerson>,
    pub confirmed_issues: Vec<ConfirmedIssue>,
    pub removed: Vec<RemovedRow>,
    /// 読めなかった入力・注意 (人に見せる文)
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------------------
// 候補の計算
// ---------------------------------------------------------------------------

fn trim(s: &str) -> &str {
    s.trim()
}

fn non_empty(s: Option<&str>) -> Option<&str> {
    s.map(trim).filter(|s| !s.is_empty())
}

/// 割り当てに使えるメールアドレスの形か (空・@ の無いもの・ドメインに点が無いものは使えない)
fn usable_email(s: &str) -> bool {
    let s = trim(s);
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

pub(super) fn role_order(role: &str) -> usize {
    TARGET_ROLES
        .iter()
        .position(|r| *r == role)
        .unwrap_or(usize::MAX)
}

/// 役割の材料になる根拠の確からしさ (所属・チームの根拠は数えない)。
fn signal_confidence(e: &Evidence, cfg: &GuessConfig) -> Confidence {
    match e.source {
        EvidenceSource::OwnerHistory => {
            if e.count >= cfg.high_deals {
                Confidence::High
            } else if e.count >= cfg.mid_deals {
                Confidence::Mid
            } else {
                Confidence::Low
            }
        }
        EvidenceSource::OrgRecords => Confidence::Mid,
        EvidenceSource::ZoomDept | EvidenceSource::Deals | EvidenceSource::Teams => Confidence::Low,
    }
}

fn property_label(property: &str) -> &'static str {
    match property {
        HISTORY_CONSULTANT => "担当（consultant）",
        "bpo_26" => "担当（bpo_26）",
        _ => "担当",
    }
}

/// 担当者のユニット欄 (毎朝の記録のユニット名 → チームの BPO・FS → 空)。
fn unit_of(o: &OwnerFact, cfg: &GuessConfig, org_unit: Option<&str>) -> (String, String) {
    if let Some(u) = org_unit.map(trim).filter(|u| !u.is_empty()) {
        return (u.to_string(), String::new());
    }
    if o.teams.is_empty() {
        return (
            String::new(),
            "HubSpot のチームに入っていません".to_string(),
        );
    }
    let has = |list: &[String]| o.teams.iter().any(|t| list.iter().any(|n| n == t));
    let mut labels = Vec::new();
    if has(&cfg.bpo_teams) {
        labels.push("BPO");
    }
    if has(&cfg.fs_teams) {
        labels.push("FS");
    }
    if !labels.is_empty() {
        return (labels.join("・"), String::new());
    }
    (o.teams.join("・"), String::new())
}

struct RowDraft {
    role: String,
    owner: OwnerFact,
    evidence: Vec<Evidence>,
    /// 一部しか読めていない件数を根拠にしている
    partial: bool,
}

/// 候補を作る。`input.confirmed` は読むだけで書き換えない。
pub fn guess(input: &GuessInput) -> GuessOutput {
    let cfg = &input.config;
    let window_start = input.as_of - Duration::days(i64::from(cfg.lookback_days));
    let mut notes: Vec<String> = Vec::new();

    // --- 担当者の索引
    let mut by_id: BTreeMap<&str, &OwnerFact> = BTreeMap::new();
    let mut by_user: BTreeMap<&str, &OwnerFact> = BTreeMap::new();
    let mut by_email: BTreeMap<String, &OwnerFact> = BTreeMap::new();
    for o in &input.owners {
        by_id.insert(o.id.as_str(), o);
        if let Some(u) = non_empty(o.user_id.as_deref()) {
            // 有効な人を先に読んでいるので、同じユーザーのアーカイブ済みの記録で上書きしない
            by_user.entry(u).or_insert(o);
        }
        let e = trim(&o.email).to_lowercase();
        if !e.is_empty() {
            by_email.entry(e).or_insert(o);
        }
    }
    let eligible = |o: &OwnerFact| !o.archived && usable_email(&o.email);

    // --- 候補にできない人 (外した理由を残す)
    let mut excluded = Vec::new();
    for o in &input.owners {
        if o.archived {
            excluded.push(ExcludedPerson {
                email: trim(&o.email).to_string(),
                name: o.name.clone(),
                reason: "アーカイブ済み（退職など）のため、割り当てに使えません".to_string(),
            });
        } else if trim(&o.email).is_empty() {
            excluded.push(ExcludedPerson {
                email: String::new(),
                name: o.name.clone(),
                reason: "メールアドレスが無いため、割り当てに使えません".to_string(),
            });
        } else if !usable_email(&o.email) {
            excluded.push(ExcludedPerson {
                email: trim(&o.email).to_string(),
                name: o.name.clone(),
                reason: "メールアドレスの形が使えないため、割り当てに使えません".to_string(),
            });
        }
    }

    // --- 取引の担当の付き方 (同じ取引が 2 回読めても 1 回だけ数える)
    let mut held: BTreeMap<(Function, &str), BTreeSet<&str>> = BTreeMap::new();
    let mut unknown_ids: BTreeSet<&str> = BTreeSet::new();
    for d in &input.deals {
        let id = trim(&d.person_id);
        if id.is_empty() {
            continue;
        }
        // 担当者の一覧に無い ID は数えない (誰のことか分からないため)
        if by_id.contains_key(id) {
            held.entry((d.function, id))
                .or_default()
                .insert(d.id.as_str());
        } else {
            unknown_ids.insert(id);
        }
    }
    let held_by =
        |f: Function, o: &OwnerFact| held.get(&(f, o.id.as_str())).map_or(0, |s| s.len() as u32);
    let held_text = |f: Function, n: u32| {
        let scope = if input.partial_deals.contains(&f) {
            "（読めた範囲で）"
        } else {
            ""
        };
        format!("{} {n} 件{scope}", f.what(cfg.lookback_days))
    };
    if !unknown_ids.is_empty() {
        notes.push(format!(
            "取引の担当に、HubSpot の担当者の一覧に無い ID が {} 件あります（数えていません）",
            unknown_ids.len()
        ));
    }

    // --- 担当の変更履歴 (まとめて付け替えた人)
    let mut batches: BTreeMap<(String, String, NaiveDate), (BTreeSet<String>, bool)> =
        BTreeMap::new();
    let mut no_actor = 0usize;
    let mut unknown_users: BTreeSet<&str> = BTreeSet::new();
    let mut outside_window = 0usize;
    let mut automatic = 0usize;
    let histories = [&input.owner_history, &input.consultant_history];
    for c in histories.into_iter().flatten().flat_map(|h| &h.changes) {
        let day = c.changed_at.date();
        if day < window_start || day > input.as_of {
            outside_window += 1;
            continue;
        }
        if !c.by_person {
            automatic += 1;
            continue;
        }
        let Some(user_id) = non_empty(c.by_user_id.as_deref()) else {
            no_actor += 1;
            continue;
        };
        let Some(by) = by_user.get(user_id) else {
            unknown_users.insert(user_id);
            continue;
        };
        let (Some(from), Some(to)) = (
            non_empty(c.from_id.as_deref()),
            non_empty(c.to_id.as_deref()),
        ) else {
            continue;
        };
        if from == to || from == by.id {
            // 自分の取引の付け替え・同じ担当への上書きは「ほかの人の取引を付けた替え」ではない
            continue;
        }
        let entry = batches
            .entry((by.id.clone(), c.property.clone(), day))
            .or_default();
        entry.0.insert(c.deal_id.clone());
        entry.1 |= c.bulk_source;
    }
    struct Bulk {
        deals: BTreeSet<String>,
        batches: u32,
        bulk_source_batches: u32,
    }
    let mut bulk: BTreeMap<(String, String), Bulk> = BTreeMap::new();
    for ((by, property, _day), (deals, bulk_source)) in batches {
        if (deals.len() as u32) < cfg.bulk_min_deals {
            continue;
        }
        let b = bulk.entry((by, property)).or_insert(Bulk {
            deals: BTreeSet::new(),
            batches: 0,
            bulk_source_batches: 0,
        });
        b.batches += 1;
        if bulk_source {
            b.bulk_source_batches += 1;
        }
        b.deals.extend(deals);
    }
    if no_actor > 0 {
        notes.push(format!(
            "担当の変更履歴 {} 件に更新者の ID が無いため、まとめて付け替えた人の判定には使っていません",
            no_actor
        ));
    }
    if !unknown_users.is_empty() {
        notes.push(format!(
            "担当の変更履歴の更新者 {} 件が、HubSpot の担当者の一覧にありません",
            unknown_users.len()
        ));
    }
    if automatic > 0 {
        notes.push(format!(
            "ワークフロー・連携などの自動の変更 {automatic} 件は、付け替えた人の判定に使っていません"
        ));
    }
    if outside_window > 0 {
        notes.push(format!(
            "範囲（{} 日）より外の担当の変更 {} 件は数えていません",
            cfg.lookback_days, outside_window
        ));
    }

    // --- 候補行の組み立て (同じ役割・同じ人は 1 行にまとめ、根拠を足す)
    let mut drafts: BTreeMap<(String, String), RowDraft> = BTreeMap::new();
    let org_units: BTreeMap<&str, &str> = input
        .org
        .units
        .iter()
        .map(|u| (u.id.as_str(), u.name.as_str()))
        .collect();
    let org_unit_by_email: BTreeMap<String, &str> = input
        .org
        .members
        .iter()
        .filter_map(|m| {
            let unit = non_empty(m.unit_id.as_deref())?;
            let name = org_units.get(unit).copied().unwrap_or(unit);
            Some((trim(&m.email).to_lowercase(), name))
        })
        .collect();
    let add = |drafts: &mut BTreeMap<(String, String), RowDraft>,
               role: &str,
               o: &OwnerFact,
               evidence: Evidence| {
        let key = (role.to_string(), trim(&o.email).to_lowercase());
        let d = drafts.entry(key).or_insert_with(|| RowDraft {
            role: role.to_string(),
            owner: o.clone(),
            evidence: Vec::new(),
            partial: false,
        });
        if !d.evidence.iter().any(|e| e.text == evidence.text) {
            d.evidence.push(evidence);
        }
    };

    // まとめて付け替えた人 → 設定された役割
    for ((by_owner, property), b) in &bulk {
        let Some(o) = by_id.get(by_owner.as_str()) else {
            continue;
        };
        if !eligible(o) {
            continue;
        }
        let roles = if property == HISTORY_OWNER {
            &cfg.bulk_owner_roles
        } else {
            &cfg.bulk_consultant_roles
        };
        let n = b.deals.len() as u32;
        let mut text = format!(
            "直近 {} 日に、ほかの人の取引 {} 件の{}をまとめて付け替えた（{} 回・担当の変更履歴から）",
            cfg.lookback_days,
            n,
            property_label(property),
            b.batches
        );
        if b.bulk_source_batches > 0 {
            text.push_str(&format!(
                "。うち {} 回が一括操作の記録",
                b.bulk_source_batches
            ));
        }
        let partial = input.history(property).filter(|h| h.partial);
        if let Some(h) = partial {
            text.push_str(&format!(
                "。この期間の取引 {} 件のうち、読めた {} 件の中での数",
                h.total, h.deals
            ));
        }
        for role in roles {
            add(
                &mut drafts,
                role,
                o,
                Evidence {
                    source: EvidenceSource::OwnerHistory,
                    count: n,
                    window_days: cfg.lookback_days,
                    text: text.clone(),
                },
            );
            if let Some(d) = drafts.get_mut(&(role.clone(), trim(&o.email).to_lowercase())) {
                d.partial |= partial.is_some();
            }
        }
    }

    // 毎朝の記録のユニット長
    let mut org_not_in_hubspot = 0usize;
    for m in &input.org.members {
        let title = trim(m.role.as_deref().unwrap_or(""));
        if title.is_empty()
            || !cfg
                .unit_leader_keywords
                .iter()
                .any(|k| !trim(k).is_empty() && title.contains(trim(k)))
        {
            continue;
        }
        let Some(o) = by_email.get(&trim(&m.email).to_lowercase()) else {
            org_not_in_hubspot += 1;
            continue;
        };
        if !eligible(o) {
            continue;
        }
        let unit = non_empty(m.unit_id.as_deref())
            .map(|u| org_units.get(u).copied().unwrap_or(u))
            .unwrap_or("");
        let text = if unit.is_empty() {
            format!("毎朝の記録の units・members で「{title}」")
        } else {
            format!("毎朝の記録の units・members でユニット「{unit}」の「{title}」")
        };
        add(
            &mut drafts,
            &cfg.unit_leader_role,
            o,
            Evidence {
                source: EvidenceSource::OrgRecords,
                count: 1,
                window_days: 0,
                text,
            },
        );
    }
    if org_not_in_hubspot > 0 {
        notes.push(format!(
            "毎朝の記録のユニット長 {} 人が、HubSpot の担当者の一覧にいません（候補にしていません）",
            org_not_in_hubspot
        ));
    }

    // Zoom の部署 (設定されたときだけ)
    for z in &input.zoom_depts {
        let Some(o) = by_email.get(&trim(&z.email).to_lowercase()) else {
            continue;
        };
        if !eligible(o) {
            continue;
        }
        for (needle, role) in &cfg.dept_role_hints {
            if trim(needle).is_empty() || !z.dept.contains(trim(needle)) {
                continue;
            }
            add(
                &mut drafts,
                role,
                o,
                Evidence {
                    source: EvidenceSource::ZoomDept,
                    count: 1,
                    window_days: 0,
                    text: format!("Zoom の部署「{}」", z.dept),
                },
            );
        }
    }

    // --- 行にまとめる (所属・チームの根拠を足し、確からしさを決める)
    let mut rows: Vec<CandidateRow> = Vec::new();
    for ((role, _email), mut d) in drafts {
        let o = &d.owner;
        let email_l = trim(&o.email).to_lowercase();
        let (unit, unit_note) = unit_of(o, cfg, org_unit_by_email.get(&email_l).copied());

        let mut functions: Vec<String> = Vec::new();
        for f in Function::ALL {
            let n = held_by(f, o);
            if n == 0 {
                continue;
            }
            functions.push(f.label().to_string());
            d.evidence.push(Evidence {
                source: EvidenceSource::Deals,
                count: n,
                window_days: if f == Function::Fs {
                    0
                } else {
                    cfg.lookback_days
                },
                text: held_text(f, n),
            });
        }
        if !o.teams.is_empty() {
            d.evidence.push(Evidence {
                source: EvidenceSource::Teams,
                count: o.teams.len() as u32,
                window_days: 0,
                text: format!("HubSpot のチーム「{}」", o.teams.join("・")),
            });
        }

        let confidence = d
            .evidence
            .iter()
            .map(|e| signal_confidence(e, cfg))
            .max()
            .unwrap_or(Confidence::Low);
        // 一部しか読めていない件数では「高」にしない
        let confidence = if d.partial {
            confidence.min(Confidence::Mid)
        } else {
            confidence
        };
        let evidence_text = d
            .evidence
            .iter()
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>()
            .join("／");
        let confirmed_state = match input
            .confirmed
            .iter()
            .find(|c| c.role == role)
            .map(|c| trim(&c.email).to_lowercase())
        {
            None => "none",
            Some(e) if e == email_l => "same",
            Some(_) => "different",
        };
        rows.push(CandidateRow {
            confirmable: KNOWN_ROLES.contains(&role.as_str()),
            role,
            unit,
            unit_note,
            function: functions.join("・"),
            email: trim(&o.email).to_string(),
            name: o.name.clone(),
            teams: o.teams.clone(),
            confidence,
            evidence: d.evidence,
            evidence_text,
            also_roles: Vec::new(),
            confirmed_state: confirmed_state.to_string(),
            changed: false,
            change_note: String::new(),
            dismissed: false,
            load_note: String::new(),
        });
    }

    // 同じ人が複数の役割の候補になっていることを知らせる
    let mut roles_by_email: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for r in &rows {
        roles_by_email
            .entry(trim(&r.email).to_lowercase())
            .or_default()
            .insert(r.role.clone());
    }
    for r in &mut rows {
        let mut others: Vec<String> = roles_by_email
            .get(&trim(&r.email).to_lowercase())
            .map(|set| set.iter().filter(|x| **x != r.role).cloned().collect())
            .unwrap_or_default();
        others.sort_by_key(|x| role_order(x));
        // 「高」は付け替えたことの確かさで、どちらの役割かの確かさではない。BPO のチームの人は SV を先にする
        if !others.is_empty() {
            let bpo = r.teams.iter().any(|t| cfg.bpo_teams.contains(t));
            let cap = if bpo && r.role != "SV" && others.iter().any(|o| o == "SV") {
                Confidence::Low
            } else {
                Confidence::Mid
            };
            r.confidence = r.confidence.min(cap);
        }
        r.also_roles = others;
    }

    rows.sort_by(|a, b| {
        role_order(&a.role)
            .cmp(&role_order(&b.role))
            .then_with(|| b.confidence.cmp(&a.confidence))
            .then_with(|| b.evidence.len().cmp(&a.evidence.len()))
            .then_with(|| a.email.cmp(&b.email))
    });

    // --- 所属の事実 (役割の行ではない)
    let mut assignments = Vec::new();
    let mut below_min = 0usize;
    for o in input.owners.iter().filter(|o| eligible(o)) {
        for f in Function::ALL {
            let n = held_by(f, o);
            if n == 0 {
                continue;
            }
            if n < cfg.assign_min_deals {
                below_min += 1;
                continue;
            }
            assignments.push(AssignmentFact {
                email: trim(&o.email).to_string(),
                name: o.name.clone(),
                function: f.label().to_string(),
                count: n,
                text: held_text(f, n),
            });
        }
    }
    assignments.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.function.cmp(&b.function))
            .then_with(|| a.email.cmp(&b.email))
    });
    if below_min > 0 {
        notes.push(format!(
            "所属の表は {} 件未満の人を省いています（{} 件）",
            cfg.assign_min_deals, below_min
        ));
    }

    // --- 候補が出なかった役割
    let mut unfilled_roles = Vec::new();
    for role in TARGET_ROLES {
        if rows.iter().any(|r| r.role == role) {
            continue;
        }
        if input.confirmed.iter().any(|c| c.role == role) {
            continue;
        }
        let used: Vec<Option<&HistoryRead>> = [
            (&cfg.bulk_owner_roles, HISTORY_OWNER),
            (&cfg.bulk_consultant_roles, HISTORY_CONSULTANT),
        ]
        .into_iter()
        .filter(|(roles, _)| roles.iter().any(|r| r == role))
        .map(|(_, property)| input.history(property))
        .collect();
        let reason = if used.is_empty() {
            "HubSpot の担当・チーム・履歴からは出ません。人を入れてください".to_string()
        } else if used.iter().any(Option::is_none) {
            "担当の変更履歴を読めなかったため、候補を作れていません".to_string()
        } else {
            format!(
                "担当をまとめて付け替えた人が見つかりませんでした（変更履歴を読めた取引 {} 件の中で）",
                used.iter().flatten().map(|h| h.deals).sum::<u32>()
            )
        };
        unfilled_roles.push(UnfilledRole {
            role: role.to_string(),
            reason,
            confirmable: KNOWN_ROLES.contains(&role),
        });
    }

    // --- 確かめた対応との食い違い (印だけ。確かめた対応は書き換えない)
    let mut confirmed_issues = Vec::new();
    for c in &input.confirmed {
        let email_l = trim(&c.email).to_lowercase();
        match by_email.get(&email_l) {
            None => {
                confirmed_issues.push(ConfirmedIssue {
                    role: c.role.clone(),
                    email: trim(&c.email).to_string(),
                    kind: ConfirmedIssueKind::NotFound,
                    text: "HubSpot の担当者の一覧に見つかりません".to_string(),
                });
            }
            Some(o) if o.archived => {
                confirmed_issues.push(ConfirmedIssue {
                    role: c.role.clone(),
                    email: trim(&c.email).to_string(),
                    kind: ConfirmedIssueKind::Archived,
                    text: "アーカイブ済み（退職など）です".to_string(),
                });
            }
            Some(o) => {
                let before: BTreeSet<&str> = c.teams_at_decision.iter().map(|t| trim(t)).collect();
                let now: BTreeSet<&str> = o.teams.iter().map(|t| trim(t)).collect();
                if !before.is_empty() && before != now {
                    confirmed_issues.push(ConfirmedIssue {
                        role: c.role.clone(),
                        email: trim(&c.email).to_string(),
                        kind: ConfirmedIssueKind::TeamChanged,
                        text: format!(
                            "チームが変わりました（{} → {}）",
                            c.teams_at_decision.join("・"),
                            o.teams.join("・")
                        ),
                    });
                }
            }
        }
        let mine = rows
            .iter()
            .any(|r| r.role == c.role && trim(&r.email).to_lowercase() == email_l);
        let others = rows.iter().any(|r| {
            r.role == c.role
                && (c.unit.is_empty() || trim(&r.unit) == c.unit)
                && trim(&r.email).to_lowercase() != email_l
        });
        if !mine && others {
            confirmed_issues.push(ConfirmedIssue {
                role: c.role.clone(),
                email: trim(&c.email).to_string(),
                kind: ConfirmedIssueKind::NoCandidate,
                text: "確かめた人は今の候補に出ず、ほかの人が候補に出ています".to_string(),
            });
        }
    }

    // --- まだ読んでいない入力
    if input.org.units.is_empty() && input.org.members.is_empty() {
        notes.push("毎朝の記録の units・members はまだ読んでいません（ユニットの欄はチームから読むか、空になります）".to_string());
    }
    if input.zoom_depts.is_empty() {
        notes.push("Zoom の部署はまだ読んでいません".to_string());
    }

    GuessOutput {
        rows,
        assignments,
        unfilled_roles,
        excluded,
        confirmed_issues,
        removed: Vec::new(),
        notes,
    }
}

/// 前回の候補とくらべて、変わった所に印を付ける (新しい候補・ユニットや確からしさが変わった行・消えた行)。
/// 件数は毎日動くので、件数だけの違いには印を付けない。
/// 前回の一覧が空のときは印を付けない (比べる元が無いため)。
pub fn mark_changes(prev: &[CandidateRow], next: &mut GuessOutput) {
    if prev.is_empty() {
        next.notes
            .push("前回の一覧が無いため、変わった所の印は出ません".to_string());
        return;
    }
    let key = |r: &CandidateRow| (r.role.clone(), trim(&r.email).to_lowercase());
    let prev_by_key: BTreeMap<(String, String), &CandidateRow> =
        prev.iter().map(|r| (key(r), r)).collect();
    for r in &mut next.rows {
        match prev_by_key.get(&key(r)) {
            None => {
                r.changed = true;
                r.change_note = "前回の一覧に無かった候補です".to_string();
            }
            Some(p) => {
                if p.unit != r.unit || p.function != r.function || p.confidence != r.confidence {
                    r.changed = true;
                    r.change_note =
                        "前回からユニット・担当の種類・確からしさのどれかが変わりました"
                            .to_string();
                }
            }
        }
    }
    let next_keys: BTreeSet<(String, String)> = next.rows.iter().map(key).collect();
    for p in prev {
        if !next_keys.contains(&key(p)) {
            next.removed.push(RemovedRow {
                role: p.role.clone(),
                email: p.email.clone(),
                name: p.name.clone(),
            });
        }
    }
}

/// この人が、もう確かめてあるほかの役割 (D250)。預かり役は仕事が増えない印なので数えない (D287)
pub fn other_confirmed_roles(
    row: &CandidateRow,
    confirmed: &BTreeMap<String, String>,
) -> Vec<String> {
    let mut out: Vec<String> = (confirmed.iter())
        .filter(|(_, e)| trim(e).eq_ignore_ascii_case(trim(&row.email)))
        .map(|(k, _)| split_role_key(k).0.to_string())
        .filter(|r| *r != row.role && r != HOLDER)
        .collect();
    out.sort_by_key(|r| role_order(r));
    out.dedup();
    out
}

/// 流れの見張り役 (1-1) の表示に使う「役割 → メールの候補」。
///
/// - 確かめた役割・外した行・1-1 の役割の表に無い役割は入れない。
/// - ユニット長はユニットごと (鍵は [`role_key`])。ユニットの分からない候補は入れない。
/// - 同じ役割に複数の候補があるときは、ほかの役割をまだ持たない人 → 確からしさ → 根拠の数 → メールの順で 1 人だけ選ぶ。
pub fn candidate_map(
    rows: &[CandidateRow],
    confirmed: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut best: BTreeMap<String, &CandidateRow> = BTreeMap::new();
    for r in rows {
        if r.dismissed || !r.confirmable {
            continue;
        }
        let key = role_key(&r.role, &r.unit);
        if !known_role_key(&key) || confirmed.get(&key).is_some_and(|e| !trim(e).is_empty()) {
            continue;
        }
        let better = match best.get(&key) {
            None => true,
            Some(cur) => {
                let free = |r: &CandidateRow| other_confirmed_roles(r, confirmed).is_empty();
                (
                    free(r),
                    r.confidence,
                    r.evidence.len(),
                    std::cmp::Reverse(trim(&r.email)),
                ) > (
                    free(cur),
                    cur.confidence,
                    cur.evidence.len(),
                    std::cmp::Reverse(trim(&cur.email)),
                )
            }
        };
        if better {
            best.insert(key, r);
        }
    }
    best.into_iter()
        .map(|(key, r)| (key, r.email.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> GuessConfig {
        GuessConfig {
            lookback_days: 90,
            bulk_min_deals: 5,
            mid_deals: 10,
            high_deals: 30,
            assign_min_deals: 3,
            bpo_teams: vec!["BPO_リクロジ".into()],
            fs_teams: vec!["新規営業".into()],
            fs_apo_stage: d_fs_apo(),
            bpo_apo_stage: d_bpo_apo(),
            bulk_owner_roles: vec!["事業部長".into(), "SV".into()],
            bulk_consultant_roles: vec!["マネージャー".into()],
            unit_leader_role: "ユニット長".into(),
            unit_leader_keywords: vec!["ユニット長".into()],
            dept_role_hints: BTreeMap::new(),
        }
    }

    fn as_of() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 30).expect("日")
    }

    fn owner(id: &str, email: &str, teams: &[&str]) -> OwnerFact {
        OwnerFact {
            id: id.into(),
            email: email.into(),
            name: format!("架空 {id}"),
            archived: false,
            teams: teams.iter().map(|t| (*t).to_string()).collect(),
            user_id: Some(format!("u-{id}")),
        }
    }

    fn change(deal: &str, by: &str, from: &str, to: &str, day: u32) -> OwnerChangeFact {
        OwnerChangeFact {
            deal_id: deal.into(),
            property: HISTORY_OWNER.into(),
            changed_at: NaiveDate::from_ymd_opt(2026, 12, day)
                .expect("日")
                .and_hms_opt(10, 0, 0)
                .expect("時"),
            from_id: Some(from.into()),
            to_id: Some(to.into()),
            by_user_id: Some(format!("u-{by}")),
            bulk_source: true,
            by_person: true,
        }
    }

    fn read(changes: Vec<OwnerChangeFact>) -> Option<HistoryRead> {
        Some(HistoryRead {
            changes,
            deals: 50,
            total: 50,
            partial: false,
        })
    }

    fn held(id: &str, function: Function, person: &str) -> DealFact {
        DealFact {
            id: id.into(),
            function,
            person_id: person.into(),
        }
    }

    fn input() -> GuessInput {
        GuessInput {
            as_of: as_of(),
            config: cfg(),
            owners: vec![
                owner("1", "leader@example.com", &["BPO_リクロジ"]),
                owner("2", "bpo1@example.com", &["BPO_リクロジ"]),
                owner("3", "fs1@example.com", &["新規営業"]),
            ],
            deals: vec![],
            partial_deals: vec![],
            owner_history: read(vec![]),
            consultant_history: read(vec![]),
            zoom_depts: vec![],
            org: OrgRecords::default(),
            confirmed: vec![],
        }
    }

    fn bulk_changes(by: &str, from: &str, to: &str, n: u32, day: u32) -> Vec<OwnerChangeFact> {
        (0..n)
            .map(|i| change(&format!("D{i}"), by, from, to, day))
            .collect()
    }

    // --- 必ず試す 3 つ ---

    #[test]
    fn 一人が二つの役割に当てはまるときは両方の行が出て印が付く() {
        let mut i = input();
        i.owner_history = read(bulk_changes("1", "2", "3", 12, 20));
        let out = guess(&i);
        let mine: Vec<&CandidateRow> = out
            .rows
            .iter()
            .filter(|r| r.email == "leader@example.com")
            .collect();
        assert_eq!(
            mine.len(),
            2,
            "事業部長と SV の両方の候補が出る: {:?}",
            out.rows
        );
        let roles: BTreeSet<&str> = mine.iter().map(|r| r.role.as_str()).collect();
        assert_eq!(roles, BTreeSet::from(["事業部長", "SV"]));
        for r in &mine {
            let other = if r.role == "SV" { "事業部長" } else { "SV" };
            assert_eq!(r.also_roles, vec![other.to_string()]);
            assert!(r.evidence_text.contains("12 件"), "{}", r.evidence_text);
            assert!(r.evidence_text.contains("担当の変更履歴"));
            assert_eq!(r.evidence[0].source, EvidenceSource::OwnerHistory);
            assert_eq!(r.evidence[0].count, 12);
            assert_eq!(r.evidence[0].window_days, 90);
            // 同じ根拠で 2 つに出るとき、BPO のチームの人は SV を先にする
            let want = if r.role == "SV" {
                Confidence::Mid
            } else {
                Confidence::Low
            };
            assert_eq!(r.confidence, want);
            assert!(r.confirmable);
            assert_eq!(r.confirmed_state, "none");
        }
        // 表示用の候補は役割ごとに 1 人
        let map = candidate_map(&out.rows, &BTreeMap::new());
        assert_eq!(
            map.get("SV").map(String::as_str),
            Some("leader@example.com")
        );
        assert_eq!(
            map.get("事業部長").map(String::as_str),
            Some("leader@example.com")
        );
    }

    #[test]
    fn チームに入っていない人は_team_を割り当てられず理由が出る() {
        let mut i = input();
        i.owners.push(owner("9", "noteam@example.com", &[]));
        i.owner_history = read(bulk_changes("9", "2", "3", 6, 20));
        let out = guess(&i);
        let row = out
            .rows
            .iter()
            .find(|r| r.email == "noteam@example.com")
            .expect("候補の行");
        assert_eq!(row.unit, "", "チームを割り当てない");
        assert!(
            row.unit_note.contains("チームに入っていません"),
            "{}",
            row.unit_note
        );
        assert!(
            !row.evidence_text.contains("HubSpot のチーム"),
            " team's evidence must not be invented: {}",
            row.evidence_text
        );
        // チームの無いだけで候補にしない (材料が無ければ行は出ない)
        let mut j = input();
        j.owners.push(owner("9", "noteam@example.com", &[]));
        let out = guess(&j);
        assert!(!out.rows.iter().any(|r| r.email == "noteam@example.com"));
        assert!(!out.excluded.iter().any(|p| p.email == "noteam@example.com"));
    }

    #[test]
    fn アーカイブされた担当者は候補にならず外した理由に残る() {
        let mut i = input();
        let mut archived = owner("8", "retired@example.com", &["BPO_リクロジ"]);
        archived.archived = true;
        i.owners.push(archived);
        i.owner_history = read(bulk_changes("8", "2", "3", 40, 20));
        let out = guess(&i);
        assert!(
            !out.rows.iter().any(|r| r.email == "retired@example.com"),
            "アーカイブ済みは候補にしない"
        );
        let ex = out
            .excluded
            .iter()
            .find(|p| p.email == "retired@example.com")
            .expect("外した一覧");
        assert!(ex.reason.contains("アーカイブ済み"));
        // 確かめた対応がアーカイブ済みの人を指していたら印を出す (書き換えない)
        let mut j = i.clone();
        j.confirmed = vec![ConfirmedFact {
            role: "SV".into(),
            email: "retired@example.com".into(),
            teams_at_decision: vec!["BPO_リクロジ".into()],
            ..Default::default()
        }];
        let out = guess(&j);
        let issue = out
            .confirmed_issues
            .iter()
            .find(|c| c.role == "SV")
            .expect("食い違いの印");
        assert_eq!(issue.kind, ConfirmedIssueKind::Archived);
        assert_eq!(
            j.confirmed[0].email, "retired@example.com",
            "確かめた対応は変わらない"
        );
    }

    #[test]
    fn メールアドレスの形が使えない担当者は候補にせず理由を残す() {
        let mut i = input();
        i.owners.push(owner("9", "broken", &["BPO_リクロジ"]));
        i.owner_history = read(bulk_changes("9", "2", "3", 12, 20));
        let out = guess(&i);
        assert!(!out.rows.iter().any(|r| r.email == "broken"));
        let ex = out
            .excluded
            .iter()
            .find(|p| p.email == "broken")
            .expect("外した一覧");
        assert!(ex.reason.contains("メールアドレスの形"));
    }

    // --- 候補の決まり ---

    #[test]
    fn まとめて付け替えたとは自分の取引と少数を数えない() {
        let mut i = input();
        // 自分の取引の付け替え (from = 自分)
        i.owner_history = read(bulk_changes("1", "1", "3", 12, 20));
        assert!(guess(&i).rows.is_empty());
        // しきい値未満
        let mut i = input();
        i.owner_history = read(bulk_changes("1", "2", "3", 4, 20));
        assert!(guess(&i).rows.is_empty());
        // 同じ担当への上書き
        let mut i = input();
        i.owner_history = read(bulk_changes("1", "2", "2", 12, 20));
        assert!(guess(&i).rows.is_empty());
    }

    #[test]
    fn 同じ日でも別の日でも数え_範囲の外は数えない() {
        let mut i = input();
        let mut changes = bulk_changes("1", "2", "3", 6, 20);
        changes.extend((0..7).map(|i| change(&format!("E{i}"), "1", "2", "3", 21)));
        // 90 日より前
        changes.extend((0..9).map(|n| {
            OwnerChangeFact {
                changed_at: NaiveDate::from_ymd_opt(2026, 8, 1)
                    .expect("日")
                    .and_hms_opt(10, 0, 0)
                    .expect("時"),
                ..change(&format!("OLD{n}"), "1", "2", "3", 1)
            }
        }));
        i.owner_history = read(changes);
        let out = guess(&i);
        let row = out.rows.iter().find(|r| r.role == "SV").expect("SV の候補");
        assert_eq!(
            row.evidence[0].count, 13,
            "2 回ぶん (6 + 7) を数え、範囲外は数えない"
        );
        assert!(row.evidence_text.contains("2 回"));
        assert!(out.notes.iter().any(|n| n.contains("範囲")));
    }

    #[test]
    fn 確からしさは件数で三段になる() {
        for (n, want) in [
            (5, Confidence::Low),
            (10, Confidence::Mid),
            (30, Confidence::High),
        ] {
            let mut i = input();
            i.config.bulk_owner_roles = vec!["SV".into()];
            i.owner_history = read(bulk_changes("1", "2", "3", n, 20));
            let out = guess(&i);
            let row = out.rows.iter().find(|r| r.role == "SV").expect("候補");
            assert_eq!(row.confidence, want, "{n} 件");
        }
    }

    #[test]
    fn 一部しか読めていない件数は_行に書き_高にしない() {
        let mut i = input();
        i.config.bulk_owner_roles = vec!["SV".into()];
        i.owner_history = Some(HistoryRead {
            changes: bulk_changes("1", "2", "3", 40, 20),
            deals: 50,
            total: 9_000,
            partial: true,
        });
        let out = guess(&i);
        let row = &out.rows[0];
        assert_eq!(row.confidence, Confidence::Mid);
        assert!(
            row.evidence_text
                .contains("取引 9000 件のうち、読めた 50 件の中での数"),
            "{}",
            row.evidence_text
        );
    }

    #[test]
    fn 自動の変更は付け替えた人に数えない() {
        let mut i = input();
        let mut changes = bulk_changes("1", "2", "3", 12, 20);
        for c in &mut changes {
            c.by_person = false;
        }
        i.owner_history = read(changes);
        let out = guess(&i);
        assert!(out.rows.is_empty());
        assert!(out.notes.iter().any(|n| n.contains("自動の変更 12 件")));
    }

    #[test]
    fn 読めなかったことと見つからなかったことを分ける() {
        let reason = |i: &GuessInput, role: &str| {
            guess(i)
                .unfilled_roles
                .into_iter()
                .find(|u| u.role == role)
                .expect("候補の無い役割")
                .reason
        };
        let mut i = input();
        assert!(reason(&i, "SV").contains("見つかりませんでした（変更履歴を読めた取引 50 件"));
        i.owner_history = None;
        assert!(reason(&i, "SV").contains("読めなかったため"));
        // consultant の方は読めている
        assert!(reason(&i, "マネージャー").contains("見つかりませんでした"));
    }

    #[test]
    fn 担当の付き方とチームが根拠に付く() {
        let mut i = input();
        i.owner_history = read(bulk_changes("1", "2", "3", 6, 20));
        // 同じ取引が 2 回読めても 1 回だけ数える
        i.deals = ["D0", "D1", "D2", "D3", "D3"]
            .map(|id| held(id, Function::Cs, "1"))
            .to_vec();
        let out = guess(&i);
        let row = out.rows.iter().find(|r| r.role == "SV").expect("候補");
        assert_eq!(row.unit, "BPO");
        assert_eq!(row.function, "CS");
        assert!(row
            .evidence_text
            .contains("コンサル担当（consultant）になっているもの 4 件"));
        assert!(row
            .evidence_text
            .contains("HubSpot のチーム「BPO_リクロジ」"));
        let sources: BTreeSet<EvidenceSource> = row.evidence.iter().map(|e| e.source).collect();
        assert!(sources.contains(&EvidenceSource::OwnerHistory));
        assert!(sources.contains(&EvidenceSource::Deals));
        assert!(sources.contains(&EvidenceSource::Teams));
        // 所属の表 (役割の行ではない)
        assert!(out
            .assignments
            .iter()
            .any(|a| a.email == "leader@example.com" && a.function == "CS" && a.count == 4));
    }

    #[test]
    fn fs_の件数と_unknown_の担当者を数える() {
        let mut i = input();
        i.config.assign_min_deals = 1;
        i.deals = vec![held("A", Function::Fs, "3"), held("C", Function::Fs, "77")];
        let out = guess(&i);
        let fs = out
            .assignments
            .iter()
            .find(|a| a.function == "FS")
            .expect("FS の所属");
        assert_eq!(fs.count, 1);
        assert!(out.notes.iter().any(|n| n.contains("一覧に無い ID")));
    }

    #[test]
    fn consultant_の付け替えは設定された役割に出す() {
        let mut i = input();
        i.consultant_history = read(
            (0..8)
                .map(|n| OwnerChangeFact {
                    property: HISTORY_CONSULTANT.into(),
                    ..change(&format!("D{n}"), "1", "2", "3", 20)
                })
                .collect(),
        );
        let out = guess(&i);
        let roles: BTreeSet<&str> = out.rows.iter().map(|r| r.role.as_str()).collect();
        assert_eq!(roles, BTreeSet::from(["マネージャー"]));
        assert!(out.rows[0].evidence_text.contains("consultant"));
    }

    #[test]
    fn 毎朝の記録のユニット長は候補になり_確かめられる() {
        let mut i = input();
        i.org = OrgRecords {
            units: vec![OrgUnit {
                id: "u1".into(),
                name: "第1ユニット".into(),
            }],
            members: vec![OrgMember {
                email: "bpo1@example.com".into(),
                name: "架空 2".into(),
                unit_id: Some("u1".into()),
                role: Some("ユニット長".into()),
            }],
        };
        let out = guess(&i);
        let row = out
            .rows
            .iter()
            .find(|r| r.role == "ユニット長")
            .expect("ユニット長の候補");
        assert_eq!(row.email, "bpo1@example.com");
        assert_eq!(row.unit, "第1ユニット");
        assert!(row.evidence_text.contains("第1ユニット"));
        assert!(row.confirmable);
        assert!(out.unfilled_roles.iter().all(|u| u.role != "ユニット長"));
        let map = candidate_map(&out.rows, &BTreeMap::new());
        assert!(map.contains_key("ユニット長:第1ユニット"));
    }

    #[test]
    fn 候補が出ない役割は理由つきで出る() {
        let out = guess(&input());
        let roles: Vec<&str> = out.unfilled_roles.iter().map(|u| u.role.as_str()).collect();
        assert_eq!(
            roles,
            vec![
                "事業部長",
                "マネージャー",
                "SV",
                "ユニット長",
                "業務管理部",
                "経理",
                "管理",
                "一次対応の担当",
                "預かり役"
            ]
        );
        let keiri = out
            .unfilled_roles
            .iter()
            .find(|u| u.role == "経理")
            .expect("経理");
        assert!(keiri.reason.contains("HubSpot"));
        assert!(keiri.confirmable);
        assert!(out.unfilled_roles.iter().all(|u| u.confirmable));
    }

    #[test]
    fn 確かめた対応は書き換えず_食い違いに印を付ける() {
        let mut i = input();
        i.owner_history = read(bulk_changes("1", "2", "3", 12, 20));
        i.confirmed = vec![
            ConfirmedFact {
                role: "SV".into(),
                email: "bpo1@example.com".into(),
                teams_at_decision: vec!["新規営業".into()],
                ..Default::default()
            },
            ConfirmedFact {
                role: "経理".into(),
                email: "keiri@example.com".into(),
                teams_at_decision: vec![],
                ..Default::default()
            },
        ];
        let before = i.confirmed.clone();
        let out = guess(&i);
        assert_eq!(i.confirmed, before, "確かめた対応は変わらない");
        let sv = out.rows.iter().find(|r| r.role == "SV").expect("SV の候補");
        assert_eq!(sv.confirmed_state, "different");
        let kinds: Vec<ConfirmedIssueKind> = out.confirmed_issues.iter().map(|c| c.kind).collect();
        assert!(kinds.contains(&ConfirmedIssueKind::TeamChanged));
        assert!(kinds.contains(&ConfirmedIssueKind::NoCandidate));
        assert!(kinds.contains(&ConfirmedIssueKind::NotFound));
        // 確かめた役割の候補は表示用に出さない (確かめた人が優先される)
        let confirmed: BTreeMap<String, String> = i
            .confirmed
            .iter()
            .map(|c| (c.role.clone(), c.email.clone()))
            .collect();
        let map = candidate_map(&out.rows, &confirmed);
        assert!(!map.contains_key("SV"));
        assert!(map.contains_key("事業部長"));
    }

    #[test]
    fn 確かめた人と同じ候補には印が付く() {
        let mut i = input();
        i.owner_history = read(bulk_changes("1", "2", "3", 12, 20));
        i.confirmed = vec![ConfirmedFact {
            role: "SV".into(),
            email: "Leader@example.com".into(),
            teams_at_decision: vec!["BPO_リクロジ".into()],
            ..Default::default()
        }];
        let out = guess(&i);
        assert!(
            out.confirmed_issues.is_empty(),
            "{:?}",
            out.confirmed_issues
        );
        assert_eq!(
            out.rows
                .iter()
                .find(|r| r.role == "SV")
                .expect("SV")
                .confirmed_state,
            "same"
        );
    }

    #[test]
    fn 外した行と確かめた役割は表示用の候補にしない() {
        let mut i = input();
        i.owner_history = read(bulk_changes("1", "2", "3", 12, 20));
        let mut out = guess(&i);
        for r in &mut out.rows {
            if r.role == "SV" {
                r.dismissed = true;
            }
        }
        let map = candidate_map(&out.rows, &BTreeMap::new());
        assert!(!map.contains_key("SV"));
        assert!(map.contains_key("事業部長"));
    }

    #[test]
    fn 同じ役割に複数の候補があれば確からしさ順で一人だけ表示用に出す() {
        let mut i = input();
        i.owners
            .push(owner("4", "sub@example.com", &["BPO_リクロジ"]));
        let mut changes = bulk_changes("1", "2", "3", 30, 20);
        changes.extend(bulk_changes("4", "2", "3", 6, 20));
        i.owner_history = read(changes);
        let out = guess(&i);
        assert_eq!(out.rows.iter().filter(|r| r.role == "SV").count(), 2);
        let map = candidate_map(&out.rows, &BTreeMap::new());
        assert_eq!(
            map.get("SV").map(String::as_str),
            Some("leader@example.com")
        );
    }

    #[test]
    fn 変わった所に印を付ける() {
        let mut i = input();
        i.owner_history = read(bulk_changes("1", "2", "3", 12, 20));
        let prev = guess(&i).rows;
        // 同じまま
        let mut same = guess(&i);
        mark_changes(&prev, &mut same);
        assert!(same.rows.iter().all(|r| !r.changed));
        assert!(same.removed.is_empty());
        // 件数だけの違いには印を付けない
        let mut j = i.clone();
        j.owner_history = read(bulk_changes("1", "2", "3", 20, 20));
        let mut count_only = guess(&j);
        mark_changes(&prev, &mut count_only);
        assert!(count_only.rows.iter().all(|r| !r.changed));
        // 確からしさが変わった (SV: 中 → 低)
        j.owner_history = read(bulk_changes("1", "2", "3", 6, 20));
        let mut changed = guess(&j);
        mark_changes(&prev, &mut changed);
        assert!(changed.rows.iter().any(|r| r.role == "SV" && r.changed));
        // 消えた
        let mut k = i.clone();
        k.owner_history = read(vec![]);
        let mut removed = guess(&k);
        mark_changes(&prev, &mut removed);
        assert!(removed.rows.is_empty());
        assert_eq!(removed.removed.len(), 2);
        // 比べる元が無い
        let mut fresh = guess(&i);
        mark_changes(&[], &mut fresh);
        assert!(fresh.rows.iter().all(|r| !r.changed));
        assert!(fresh
            .notes
            .iter()
            .any(|n| n.contains("前回の一覧が無いため")));
    }

    #[test]
    fn 更新者の_id_が無い履歴は数えないと知らせる() {
        let mut i = input();
        i.owner_history = read(
            (0..9)
                .map(|n| OwnerChangeFact {
                    by_user_id: None,
                    ..change(&format!("D{n}"), "1", "2", "3", 20)
                })
                .collect(),
        );
        let out = guess(&i);
        assert!(out.rows.is_empty());
        assert!(out.notes.iter().any(|n| n.contains("更新者の ID が無い")));
    }

    #[test]
    fn 設定は一部だけ上書きでき_形を検査する() {
        let c: GuessConfig = serde_json::from_str(r#"{"bulk_min_deals": 8, "lookback_days": 60}"#)
            .expect("既定で埋まる");
        assert_eq!(c.bulk_min_deals, 8);
        assert_eq!(c.lookback_days, 60);
        assert_eq!(
            c.bulk_owner_roles,
            vec!["事業部長".to_string(), "SV".to_string()]
        );
        assert!(c.validate().is_ok());
        assert!(serde_json::from_str::<GuessConfig>(r#"{"typo": 1}"#).is_err());
        let bad: GuessConfig =
            serde_json::from_str(r#"{"bulk_owner_roles": ["社長"]}"#).expect("読める");
        assert!(bad.validate().is_err());
        let bad2: GuessConfig =
            serde_json::from_str(r#"{"high_deals": 1, "mid_deals": 5}"#).expect("読める");
        assert!(bad2.validate().is_err());
        let empty: GuessConfig =
            serde_json::from_str(r#"{"fs_apo_stage": {"pipeline": ""}}"#).expect("読める");
        assert!(empty.validate().is_err());
    }

    #[test]
    fn 出力は_json_で往復できる() {
        let mut i = input();
        i.owner_history = read(bulk_changes("1", "2", "3", 12, 20));
        let out = guess(&i);
        let json = serde_json::to_string(&out).expect("書き出せる");
        let back: GuessOutput = serde_json::from_str(&json).expect("読み戻せる");
        assert_eq!(out, back);
    }
}
