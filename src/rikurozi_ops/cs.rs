//! CS の案件・案件分類・割り振り。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL05-cs-engagement-classification-assignment.md`
//! 設計: `docs/architecture/rikurozi-ops-data-foundation.md` §3.5・§6.8
//!
//! CS の流れ「受注 → 案件分類 → CS 割り振り」の最初の 3 つを支える。
//!
//! 構成:
//! - 純粋な計算（見る日の終わり・契約の回・進め方の型の決定・候補の並び）: DB を使わない。
//!   単体テストで確かめる。
//! - DB への読み書き: 1 トランザクション。途中で失敗したら何も残さない。
//!
//! 値・決まり・重みはコードに書かず、表（`ops_cs_class_values`・`ops_cs_pattern_rules`）と
//! `ops_settings` の行で持つ（[仮・一般論]。オーナーの業務に合わせて後で行を変えて直す前提）。
//! エラーに、入力の本文や個人情報は出さない（出すのは ID と理由だけ）。
//! 割り振りの候補は提案だけで、HubSpot にも `ops_deal_roles` にも書かない。

use anyhow::{anyhow, bail, Result};
use chrono::NaiveDate;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BTreeSet, HashMap, HashSet};

use super::time;

/// 自動の分類（`contract_type`・`contract_round`）の手順の版。
const AUTO_BY: &str = "auto:v1";
/// 割り振りの候補の決まり。
const SUGGESTION_RULE: &str = "score:v1";

const AXIS_CONTRACT_TYPE: &str = "contract_type";
const AXIS_CONTRACT_ROUND: &str = "contract_round";
const AXIS_SUPPORT_PATTERN: &str = "support_pattern";

const KEY_PATTERN_VERSION: &str = "cs_pattern.rule_version";
const KEY_PATTERN_DEFAULT: &str = "cs_pattern.default";
const KEY_MAX_CANDIDATES: &str = "cs_assign.max_candidates";
const KEY_LOAD_WEIGHT: &str = "cs_assign.load_weight";
/// 得意で見る軸は、この接頭辞で始まるキーで決まる（軸を足すときはキーを足すだけ）。
const MATCH_WEIGHT_PREFIX: &str = "cs_assign.match_weight.";

// ---------------------------------------------------------------------------
// 型
// ---------------------------------------------------------------------------

/// 担当の状態（設計 §3.5）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignmentState {
    /// 対応表にいる人が担当。
    Assigned,
    /// HubSpot に担当はいるが、対応表に無い。
    Unmapped,
    /// 担当なし。
    Unassigned,
}

impl AssignmentState {
    /// 表や CLI に出す名前。
    pub fn as_str(self) -> &'static str {
        match self {
            AssignmentState::Assigned => "assigned",
            AssignmentState::Unmapped => "unmapped",
            AssignmentState::Unassigned => "unassigned",
        }
    }
}

/// 割り振りの状態（見る日の時点）の 1 行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssignmentStatusRow {
    pub engagement_id: i64,
    pub deal_id: i64,
    pub received_date: String,
    pub state: AssignmentState,
    pub consultant_member_id: Option<String>,
    pub external_owner_id: Option<String>,
    /// 初めて割り振った時刻（受注の時点で担当がいれば受注の時刻）。
    pub first_assigned_at: Option<String>,
    /// `first_assigned_at` の業務日。
    pub first_assigned_date: Option<String>,
    /// `first_assigned_date` と `received_date` の暦の日数の差。
    pub days_to_first_assign: Option<i64>,
    /// 今の担当になった時刻（`unassigned` なら NULL）。
    pub current_since_at: Option<String>,
}

/// 割り振りの候補の 1 行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestionRow {
    pub engagement_id: i64,
    pub rank: i64,
    pub member_id: String,
    pub score: i64,
    pub open_load: i64,
    pub reason_code: String,
}

/// 取引の担当（`ops_deal_roles` の 1 行）。
#[derive(Debug, Clone)]
struct RoleRow {
    member_id: Option<String>,
    external_owner_id: Option<String>,
    valid_from_at: String,
}

impl RoleRow {
    /// 担当が空（`member_id` も `external_owner_id` も NULL）か。
    fn is_empty(&self) -> bool {
        self.member_id.is_none() && self.external_owner_id.is_none()
    }
}

/// 進め方の型の決まりの 1 行。
#[derive(Debug, Clone)]
struct PatternRule {
    priority: i64,
    axis1: String,
    value1: String,
    axis2: Option<String>,
    value2: Option<String>,
    pattern: String,
}

/// 進め方の型の決定。
#[derive(Debug, Clone, PartialEq, Eq)]
enum PatternDecision {
    /// 決まりに当たった（決まりの行の `pattern`）。
    Rule(String),
    /// 決まりに当たらず、決まりに出てくる軸のどれかに今の分類がある（設定の既定を使う）。
    Default,
    /// 書かない。
    None,
}

/// 割り振りの候補 1 人分（並べる前の形）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Candidate {
    member_id: String,
    score: i64,
    open_load: i64,
    matched_axes: Vec<String>,
}

/// 案件・軸の今の分類。
struct Current {
    value: String,
    method: String,
}

// ---------------------------------------------------------------------------
// 公開する関数
// ---------------------------------------------------------------------------

/// 成約（`won`）の出来事がある取引ごとに、CS の案件を 1 件作る（新しく作った数を返す）。
///
/// - 同じ取引に `won` が複数あれば、いちばん早い出来事を受注とする。
/// - 取引 1 件につき 1 案件。既に案件がある取引は変えない（何度流しても同じ）。
/// - `ended` にする処理は作らない（終わりの決め方は未決）。
pub fn sync_engagements(conn: &mut Connection) -> Result<usize> {
    let tx = conn.transaction()?;
    let mut created = 0usize;
    for (deal_id, received_at, received_date) in earliest_won_events(&tx)? {
        created += tx.execute(
            "INSERT INTO ops_cs_engagements (deal_id, received_at, received_date, status)
             SELECT ?1, ?2, ?3, 'active'
              WHERE NOT EXISTS (SELECT 1 FROM ops_cs_engagements WHERE deal_id = ?1)",
            params![deal_id, received_at, received_date],
        )?;
    }
    tx.commit()?;
    Ok(created)
}

/// 自動の分類を書く（書いた行の数を返す）。
///
/// - 軸 `contract_type`: 取引の `contract_type` の値（値の候補に無い・無いときは書かない）。
/// - 軸 `contract_round`: `number_of_sales` が 1 なら `first`、2 以上の整数なら `repeat`。
/// - 軸 `support_pattern`: 上の 2 軸を書いたあと、決まりの表（`ops_cs_pattern_rules`）から決める。
///
/// 次のときは書かない: その案件・軸の今の分類が `manual` / 今の分類と同じ値。
/// 設定のキーが無い・値が候補に無い・設定の版の決まりの行が無いときはエラーで、何も書かない。
pub fn classify_auto(conn: &mut Connection, now: &str) -> Result<usize> {
    time::parse_utc(now)?;
    let tx = conn.transaction()?;

    // 決まりの版（設定が壊れていれば、何も書かずにエラー）。
    let rule_version = pattern_rule_version(&tx)?;
    let rules = load_pattern_rules(&tx, rule_version)?;
    let decided_by = format!("auto:pattern:v{rule_version}");

    let mut written = 0usize;
    for (engagement_id, deal_id) in engagements(&tx)? {
        // 軸 contract_type
        if let Some(value) = deal_property(&tx, deal_id, AXIS_CONTRACT_TYPE)? {
            if class_value_exists(&tx, AXIS_CONTRACT_TYPE, &value)? {
                written += usize::from(write_auto(
                    &tx,
                    engagement_id,
                    AXIS_CONTRACT_TYPE,
                    &value,
                    AUTO_BY,
                    now,
                )?);
            }
        }

        // 軸 contract_round
        let number_of_sales = deal_property(&tx, deal_id, "number_of_sales")?;
        if let Some(value) = contract_round_of(number_of_sales.as_deref()) {
            written += usize::from(write_auto(
                &tx,
                engagement_id,
                AXIS_CONTRACT_ROUND,
                value,
                AUTO_BY,
                now,
            )?);
        }

        // 軸 support_pattern（上の 2 軸を書いたあとに決める。人が決めた分類も使う）
        let current = current_values(&tx, engagement_id)?;
        match decide_pattern(&rules, &current) {
            PatternDecision::Rule(pattern) => {
                written += usize::from(write_auto(
                    &tx,
                    engagement_id,
                    AXIS_SUPPORT_PATTERN,
                    &pattern,
                    &decided_by,
                    now,
                )?);
            }
            PatternDecision::Default => {
                let default = pattern_default(&tx)?;
                written += usize::from(write_auto(
                    &tx,
                    engagement_id,
                    AXIS_SUPPORT_PATTERN,
                    &default,
                    &decided_by,
                    now,
                )?);
            }
            PatternDecision::None => {}
        }
    }

    tx.commit()?;
    Ok(written)
}

/// 人の分類を書く（同じ値でも、人が確かめた記録として書く）。
///
/// 値の候補に無い組み合わせ・知らない案件・知らないメンバーはエラーで、何も書かない。
pub fn classify_manual(
    conn: &mut Connection,
    engagement_id: i64,
    axis: &str,
    value: &str,
    member_id: &str,
    now: &str,
) -> Result<()> {
    time::parse_utc(now)?;
    let tx = conn.transaction()?;

    if !class_value_exists(&tx, axis, value)? {
        bail!("値の候補に無い組み合わせです");
    }
    if !engagement_exists(&tx, engagement_id)? {
        bail!("知らない案件です（engagement_id {engagement_id}）");
    }
    if !member_exists(&tx, member_id)? {
        bail!("知らないメンバーです");
    }

    insert_classification(&tx, engagement_id, axis, value, "manual", member_id, now)?;
    tx.commit()?;
    Ok(())
}

/// 割り振りの状態（見る日 `as_of` の時点）。`engagement_id` の順。
///
/// - 「`as_of` の終わり」＝ 日本時間の `as_of` の翌日 0 時（UTC では `as_of` の 15:00）。
///   これより前の記録だけを見る。
/// - 対象: `status = 'active'` で `received_date <= as_of` の案件。
pub fn assignment_status(conn: &Connection, as_of: &str) -> Result<Vec<AssignmentStatusRow>> {
    let end = end_of_day_utc(as_of)?;

    let mut stmt = conn.prepare(
        "SELECT engagement_id, deal_id, received_at, received_date
           FROM ops_cs_engagements
          WHERE status = 'active' AND received_date <= ?1
          ORDER BY engagement_id",
    )?;
    let rows = stmt.query_map(params![as_of], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;

    let mut out = Vec::new();
    for row in rows {
        let (engagement_id, deal_id, received_at, received_date) = row?;
        let roles = consultant_roles(conn, deal_id, &end)?;
        out.push(status_row(
            engagement_id,
            deal_id,
            &received_at,
            &received_date,
            &roles,
        )?);
    }
    Ok(out)
}

/// 担当 `member_id` の負荷（`as_of` の時点で担当している進行中の案件の数）。
pub fn open_load(conn: &Connection, member_id: &str, as_of: &str) -> Result<i64> {
    let status = assignment_status(conn, as_of)?;
    Ok(open_load_in(&status, member_id))
}

/// 見る日（`YYYY-MM-DD`）の形を検査する（CLI が DB を開く前に呼ぶ）。
pub fn check_as_of(as_of: &str) -> Result<()> {
    end_of_day_utc(as_of).map(|_| ())
}

/// 割り振りの候補を出す（その `now` の候補が 1 行でもある案件の数を返す）。
///
/// - 対象: `assignment_status(as_of)` で `unassigned` の案件（`unmapped` は担当がいるので出さない）。
/// - 候補になる人: `department = 'cs'`・`role = 'player'`・`as_of` に在籍。
/// - 点数 ＝ 一致の加点の合計 − `cs_assign.load_weight` × `open_load`。
/// - 並び: 点数の高い順、同じなら負荷の少ない順、同じなら `member_id` の順。
///   上から `cs_assign.max_candidates` 人まで。
/// - 同じ案件に前の候補があっても消さない（`generated_at` が違う行として足す）。
/// - 同じ `now` で 2 回流したら 2 回目は何もしない（候補を足さない・消さない）。
/// - 候補は提案だけで、HubSpot にも `ops_deal_roles` にも書かない。
pub fn suggest_assignments(conn: &mut Connection, as_of: &str, now: &str) -> Result<usize> {
    time::parse_utc(now)?;
    check_as_of(as_of)?;
    let tx = conn.transaction()?;

    // 設定が壊れていれば、何も書かずにエラー。
    let max_candidates = max_candidates(&tx)?;
    let load_weight = setting_int(&tx, KEY_LOAD_WEIGHT)?;
    let weights = match_weights(&tx)?;

    // 同じ `now` の再実行では何もしない（候補を足さない・消さない）。
    if !suggestions_exist_at(&tx, now)? {
        // 状態・負荷・候補を同じ時点（as_of）で決める。
        let status = assignment_status(&tx, as_of)?;
        let members = candidate_members(&tx, as_of)?;
        let specialties = load_specialties(&tx)?;

        for row in status
            .iter()
            .filter(|row| row.state == AssignmentState::Unassigned)
        {
            let current = current_values(&tx, row.engagement_id)?;
            let mut candidates: Vec<Candidate> = members
                .iter()
                .map(|member_id| {
                    candidate_of(
                        member_id,
                        &current,
                        &weights,
                        &specialties,
                        &status,
                        load_weight,
                    )
                })
                .collect();
            rank_candidates(&mut candidates);

            for (index, candidate) in candidates.iter().take(max_candidates as usize).enumerate() {
                let rank = index as i64 + 1;
                tx.execute(
                    "INSERT INTO ops_cs_assignment_suggestions
                       (engagement_id, generated_at, rank, member_id, score, open_load, reason_code, rule)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        row.engagement_id,
                        now,
                        rank,
                        candidate.member_id,
                        candidate.score,
                        candidate.open_load,
                        reason_code(&candidate.matched_axes),
                        SUGGESTION_RULE
                    ],
                )?;
            }
        }
    }

    // 戻り値はその `now` の候補がある案件の数（CLI が出力する行とそろう）。
    let engagements = engagements_with_suggestions(&tx, now)?;
    tx.commit()?;
    Ok(engagements)
}

/// `generated_at` の候補を、案件・順位の順に読む（CLI の出力用）。
pub fn suggestions_at(conn: &Connection, generated_at: &str) -> Result<Vec<SuggestionRow>> {
    let mut stmt = conn.prepare(
        "SELECT engagement_id, rank, member_id, score, open_load, reason_code
           FROM ops_cs_assignment_suggestions
          WHERE generated_at = ?1
          ORDER BY engagement_id, rank",
    )?;
    let rows = stmt.query_map(params![generated_at], |row| {
        Ok(SuggestionRow {
            engagement_id: row.get(0)?,
            rank: row.get(1)?,
            member_id: row.get(2)?,
            score: row.get(3)?,
            open_load: row.get(4)?,
            reason_code: row.get(5)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// 純粋な計算（DB を使わない）
// ---------------------------------------------------------------------------

/// 「`as_of` の終わり」＝ 日本時間の `as_of` の翌日 0 時（UTC では `as_of` の 15:00）。
fn end_of_day_utc(as_of: &str) -> Result<String> {
    parse_date(as_of)?;
    Ok(format!("{as_of}T15:00:00Z"))
}

/// `YYYY-MM-DD` の業務日として読む。それ以外はエラー（入力の本文は出さない）。
fn parse_date(text: &str) -> Result<NaiveDate> {
    let bytes = text.as_bytes();
    let shape = bytes.len() == 10
        && [0, 1, 2, 3, 5, 6, 8, 9]
            .iter()
            .all(|&i| bytes[i].is_ascii_digit())
        && bytes[4] == b'-'
        && bytes[7] == b'-';
    if !shape {
        return Err(anyhow!(
            "業務日の形が違います（YYYY-MM-DD で指定してください）"
        ));
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .map_err(|_| anyhow!("業務日の形が違います（YYYY-MM-DD で指定してください）"))
}

/// 2 つの業務日の暦の日数の差（`to` − `from`）。
fn days_between(from: &str, to: &str) -> Result<i64> {
    Ok((parse_date(to)? - parse_date(from)?).num_days())
}

/// 売上回数（`number_of_sales`）→ 契約の回。
///
/// 1 なら `first`、2 以上の整数なら `repeat`。無い・数字でない・それ以外は `None`。
fn contract_round_of(number_of_sales: Option<&str>) -> Option<&'static str> {
    let count: i64 = number_of_sales?.parse().ok()?;
    match count {
        1 => Some("first"),
        n if n >= 2 => Some("repeat"),
        _ => None,
    }
}

/// 進め方の型を決める（`priority` の小さい順に、最初に当たった行）。
///
/// どれにも当たらず、決まりに出てくる軸（`axis1`・`axis2`）のどれかに今の分類があれば既定。
/// どれも分類が無ければ書かない。
fn decide_pattern(rules: &[PatternRule], current: &HashMap<String, String>) -> PatternDecision {
    for rule in rules {
        if current.get(&rule.axis1).map(String::as_str) != Some(rule.value1.as_str()) {
            continue;
        }
        if let (Some(axis2), Some(value2)) = (&rule.axis2, &rule.value2) {
            if current.get(axis2).map(String::as_str) != Some(value2.as_str()) {
                continue;
            }
        }
        return PatternDecision::Rule(rule.pattern.clone());
    }

    let mut rule_axes: BTreeSet<&str> = BTreeSet::new();
    for rule in rules {
        rule_axes.insert(rule.axis1.as_str());
        if let Some(axis2) = rule.axis2.as_deref() {
            rule_axes.insert(axis2);
        }
    }
    if rule_axes.iter().any(|axis| current.contains_key(*axis)) {
        PatternDecision::Default
    } else {
        PatternDecision::None
    }
}

/// 候補 1 人分の点数・負荷・一致した軸。
fn candidate_of(
    member_id: &str,
    current: &HashMap<String, String>,
    weights: &[(String, i64)],
    specialties: &HashMap<String, HashSet<(String, String)>>,
    status: &[AssignmentStatusRow],
    load_weight: i64,
) -> Candidate {
    let open_load = open_load_in(status, member_id);
    let member_specialties = specialties.get(member_id);
    let mut matched_axes = Vec::new();
    let mut bonus = 0i64;
    for (axis, weight) in weights {
        let Some(value) = current.get(axis) else {
            continue;
        };
        let matched =
            member_specialties.is_some_and(|set| set.contains(&(axis.clone(), value.clone())));
        if matched {
            matched_axes.push(axis.clone());
            bonus += weight;
        }
    }
    Candidate {
        member_id: member_id.to_string(),
        score: bonus - load_weight * open_load,
        open_load,
        matched_axes,
    }
}

/// 点数の高い順、同じなら負荷の少ない順、同じなら `member_id` の順。
fn rank_candidates(candidates: &mut [Candidate]) {
    candidates.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| left.open_load.cmp(&right.open_load))
            .then_with(|| left.member_id.cmp(&right.member_id))
    });
}

/// 一致した軸を名前の順に `,` でつなぐ。一致が無ければ `match:none`。
fn reason_code(matched_axes: &[String]) -> String {
    if matched_axes.is_empty() {
        return "match:none".to_string();
    }
    let mut axes: Vec<&str> = matched_axes.iter().map(String::as_str).collect();
    axes.sort_unstable();
    format!("match:{}", axes.join(","))
}

/// `status` のうち、`assigned` で担当が `member_id` の行の数。
fn open_load_in(status: &[AssignmentStatusRow], member_id: &str) -> i64 {
    status
        .iter()
        .filter(|row| {
            row.state == AssignmentState::Assigned
                && row.consultant_member_id.as_deref() == Some(member_id)
        })
        .count() as i64
}

/// 割り振りの状態の 1 行を作る。
///
/// - 今の担当 ＝ `as_of` の終わりより前で最新の行。
/// - 初めて割り振った時刻: 受注の時刻の時点で担当が空でなければ受注の時刻。空なら、受注の時刻より後で
///   `as_of` の終わりより前の、最初の空でない行の `valid_from_at`。
/// - 今の担当になった時刻: `unassigned` なら NULL。それ以外は最新の行の `valid_from_at` と
///   受注の時刻の遅い方。
fn status_row(
    engagement_id: i64,
    deal_id: i64,
    received_at: &str,
    received_date: &str,
    roles: &[RoleRow],
) -> Result<AssignmentStatusRow> {
    let latest = roles.last();
    let (state, consultant_member_id, external_owner_id) = match latest {
        Some(row) if row.member_id.is_some() => (
            AssignmentState::Assigned,
            row.member_id.clone(),
            row.external_owner_id.clone(),
        ),
        Some(row) if row.external_owner_id.is_some() => (
            AssignmentState::Unmapped,
            None,
            row.external_owner_id.clone(),
        ),
        _ => (AssignmentState::Unassigned, None, None),
    };

    let at_received = roles
        .iter()
        .rfind(|row| row.valid_from_at.as_str() <= received_at);
    let first_assigned_at = match at_received {
        Some(row) if !row.is_empty() => Some(received_at.to_string()),
        _ => roles
            .iter()
            .find(|row| row.valid_from_at.as_str() > received_at && !row.is_empty())
            .map(|row| row.valid_from_at.clone()),
    };

    let first_assigned_date = match &first_assigned_at {
        Some(at) => Some(time::jst_date(at)?),
        None => None,
    };
    let days_to_first_assign = match &first_assigned_date {
        Some(date) => Some(days_between(received_date, date)?),
        None => None,
    };

    let current_since_at = match (latest, state) {
        (Some(row), AssignmentState::Assigned | AssignmentState::Unmapped) => Some(std::cmp::max(
            row.valid_from_at.clone(),
            received_at.to_string(),
        )),
        _ => None,
    };

    Ok(AssignmentStatusRow {
        engagement_id,
        deal_id,
        received_date: received_date.to_string(),
        state,
        consultant_member_id,
        external_owner_id,
        first_assigned_at,
        first_assigned_date,
        days_to_first_assign,
        current_since_at,
    })
}

// ---------------------------------------------------------------------------
// DB への読み書き
// ---------------------------------------------------------------------------

/// 取引ごとの、いちばん早い `won` の出来事（`deal_id` の順）。
fn earliest_won_events(conn: &Connection) -> Result<Vec<(i64, String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT deal_id, occurred_at, occurred_date
           FROM ops_funnel_events
          WHERE event_type = 'won'
          ORDER BY deal_id, occurred_at, event_id",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    let mut out: Vec<(i64, String, String)> = Vec::new();
    for row in rows {
        let row = row?;
        // 取引ごとに最初の行（いちばん早い時刻）だけを残す。
        if out.last().map(|last| last.0) != Some(row.0) {
            out.push(row);
        }
    }
    Ok(out)
}

/// 案件の一覧（`engagement_id` の順）。
fn engagements(conn: &Connection) -> Result<Vec<(i64, i64)>> {
    let mut stmt = conn
        .prepare("SELECT engagement_id, deal_id FROM ops_cs_engagements ORDER BY engagement_id")?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn engagement_exists(conn: &Connection, engagement_id: i64) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM ops_cs_engagements WHERE engagement_id = ?1)",
        params![engagement_id],
        |row| row.get(0),
    )?)
}

fn member_exists(conn: &Connection, member_id: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM ops_members WHERE member_id = ?1)",
        params![member_id],
        |row| row.get(0),
    )?)
}

/// 軸と値の組み合わせが候補にあるか。
fn class_value_exists(conn: &Connection, axis: &str, value: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM ops_cs_class_values WHERE axis = ?1 AND value = ?2)",
        params![axis, value],
        |row| row.get(0),
    )?)
}

/// 取引の項目の今の値。
fn deal_property(conn: &Connection, deal_id: i64, name: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT value FROM ops_deal_properties WHERE deal_id = ?1 AND name = ?2",
            params![deal_id, name],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten())
}

/// 案件・軸の今の分類（最新の行）。
fn current_classification(
    conn: &Connection,
    engagement_id: i64,
    axis: &str,
) -> Result<Option<Current>> {
    Ok(conn
        .query_row(
            "SELECT value, method FROM ops_v_cs_current_classification
              WHERE engagement_id = ?1 AND axis = ?2",
            params![engagement_id, axis],
            |row| {
                Ok(Current {
                    value: row.get(0)?,
                    method: row.get(1)?,
                })
            },
        )
        .optional()?)
}

/// 案件の今の分類（軸 → 値）。人が決めたものも含む。
fn current_values(conn: &Connection, engagement_id: i64) -> Result<HashMap<String, String>> {
    let mut stmt = conn.prepare(
        "SELECT axis, value FROM ops_v_cs_current_classification WHERE engagement_id = ?1",
    )?;
    let rows = stmt.query_map(params![engagement_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut out = HashMap::new();
    for row in rows {
        let (axis, value) = row?;
        out.insert(axis, value);
    }
    Ok(out)
}

/// 自動の分類を 1 行書く（書いたかどうか）。
///
/// 今の分類が `manual` のとき・今の分類と同じ値のときは書かない。
fn write_auto(
    conn: &Connection,
    engagement_id: i64,
    axis: &str,
    value: &str,
    decided_by: &str,
    now: &str,
) -> Result<bool> {
    if let Some(current) = current_classification(conn, engagement_id, axis)? {
        if current.method == "manual" || current.value == value {
            return Ok(false);
        }
    }
    insert_classification(conn, engagement_id, axis, value, "auto", decided_by, now)?;
    Ok(true)
}

/// 分類の行を 1 行入れる。
///
/// 値の候補に無い組み合わせ・同じ時刻の行が既にあればエラー（何も書かない）。
fn insert_classification(
    conn: &Connection,
    engagement_id: i64,
    axis: &str,
    value: &str,
    method: &str,
    decided_by: &str,
    now: &str,
) -> Result<()> {
    if !class_value_exists(conn, axis, value)? {
        bail!("値の候補に無い組み合わせです");
    }
    let same_time: bool = conn.query_row(
        "SELECT EXISTS (
           SELECT 1 FROM ops_cs_classifications
            WHERE engagement_id = ?1 AND axis = ?2 AND decided_at = ?3
         )",
        params![engagement_id, axis, now],
        |row| row.get(0),
    )?;
    if same_time {
        bail!("同じ時刻の分類がすでにあります（engagement_id {engagement_id}）");
    }
    conn.execute(
        "INSERT INTO ops_cs_classifications
           (engagement_id, axis, value, method, decided_by, decided_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![engagement_id, axis, value, method, decided_by, now],
    )?;
    Ok(())
}

/// `ops_settings` の値。
fn setting(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT value FROM ops_settings WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()?)
}

/// `ops_settings` の整数の値。無い・整数でないときはエラー。
fn setting_int(conn: &Connection, key: &str) -> Result<i64> {
    let value = setting(conn, key)?.ok_or_else(|| anyhow!("設定 {key} がありません"))?;
    value
        .parse::<i64>()
        .map_err(|_| anyhow!("設定 {key} が整数ではありません"))
}

/// 進め方の型の決まりの版（1 以上の整数）。
fn pattern_rule_version(conn: &Connection) -> Result<i64> {
    let version = setting(conn, KEY_PATTERN_VERSION)?
        .filter(|text| is_rule_version(text))
        .and_then(|text| text.parse::<i64>().ok());
    match version {
        Some(version) if version >= 1 => Ok(version),
        _ => bail!(
            "設定 {KEY_PATTERN_VERSION} が無い、または形が違います（1 以上の整数で指定してください）"
        ),
    }
}

/// 決まりの版の行（1 以上の整数。先頭 0 なし）か。
fn is_rule_version(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) && !value.starts_with('0')
}

/// 進め方の型の既定（`cs_pattern.default`）。無い・候補に無いときはエラー。
fn pattern_default(conn: &Connection) -> Result<String> {
    let value = setting(conn, KEY_PATTERN_DEFAULT)?
        .ok_or_else(|| anyhow!("設定 {KEY_PATTERN_DEFAULT} がありません"))?;
    if !class_value_exists(conn, AXIS_SUPPORT_PATTERN, &value)? {
        bail!("設定 {KEY_PATTERN_DEFAULT} の値が候補にありません");
    }
    Ok(value)
}

/// 版の決まりの行（`priority` の小さい順）。
///
/// その版の行が 1 つも無ければエラー。`pattern` が `support_pattern` の候補に無ければエラー
/// （黙って既定に戻さない）。
fn load_pattern_rules(conn: &Connection, rule_version: i64) -> Result<Vec<PatternRule>> {
    let mut stmt = conn.prepare(
        "SELECT priority, axis1, value1, axis2, value2, pattern
           FROM ops_cs_pattern_rules
          WHERE rule_version = ?1
          ORDER BY priority",
    )?;
    let rows = stmt.query_map(params![rule_version], |row| {
        Ok(PatternRule {
            priority: row.get(0)?,
            axis1: row.get(1)?,
            value1: row.get(2)?,
            axis2: row.get(3)?,
            value2: row.get(4)?,
            pattern: row.get(5)?,
        })
    })?;
    let mut rules = Vec::new();
    for row in rows {
        rules.push(row?);
    }
    // 設定の版が行の無い版を指しているのは設定の誤り（RL04 の derive_funnel_events と同じ）。
    if rules.is_empty() {
        bail!("進め方の型の決まりに版 {rule_version} の行がありません");
    }
    for rule in &rules {
        if !class_value_exists(conn, AXIS_SUPPORT_PATTERN, &rule.pattern)? {
            bail!(
                "進め方の型の決まり（版 {rule_version}・優先 {}）の型が値の候補にありません",
                rule.priority
            );
        }
    }
    Ok(rules)
}

/// 取引の担当（`consultant`）の行のうち、`end` より前のもの（`valid_from_at` の順）。
fn consultant_roles(conn: &Connection, deal_id: i64, end: &str) -> Result<Vec<RoleRow>> {
    let mut stmt = conn.prepare(
        "SELECT member_id, external_owner_id, valid_from_at
           FROM ops_deal_roles
          WHERE deal_id = ?1 AND role = 'consultant' AND valid_from_at < ?2
          ORDER BY valid_from_at",
    )?;
    let rows = stmt.query_map(params![deal_id, end], |row| {
        Ok(RoleRow {
            member_id: row.get(0)?,
            external_owner_id: row.get(1)?,
            valid_from_at: row.get(2)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// 候補の人数（1 以上の整数）。
fn max_candidates(conn: &Connection) -> Result<i64> {
    let value = setting_int(conn, KEY_MAX_CANDIDATES)?;
    if value < 1 {
        bail!("設定 {KEY_MAX_CANDIDATES} は 1 以上の整数で指定してください");
    }
    Ok(value)
}

/// 得意で見る軸と重み（軸の名前の順）。
///
/// 重みは整数でなければエラー。軸が `ops_cs_class_axes` に無ければエラー
/// （キーの綴りを間違えたときに、黙って一致しないままにしない）。
fn match_weights(conn: &Connection) -> Result<Vec<(String, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT key, value FROM ops_settings
          WHERE substr(key, 1, length(?1)) = ?1
          ORDER BY key",
    )?;
    let rows = stmt.query_map(params![MATCH_WEIGHT_PREFIX], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (key, value) = row?;
        let axis = key
            .strip_prefix(MATCH_WEIGHT_PREFIX)
            .filter(|axis| !axis.is_empty())
            .ok_or_else(|| anyhow!("設定 {key} の軸の名前が空です"))?;
        if !axis_exists(conn, axis)? {
            bail!("設定 {key} の軸が ops_cs_class_axes にありません");
        }
        let weight = value
            .parse::<i64>()
            .map_err(|_| anyhow!("設定 {key} が整数ではありません"))?;
        out.push((axis.to_string(), weight));
    }
    Ok(out)
}

/// 軸が `ops_cs_class_axes` にあるか。
fn axis_exists(conn: &Connection, axis: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM ops_cs_class_axes WHERE axis = ?1)",
        params![axis],
        |row| row.get(0),
    )?)
}

/// 候補になる人（CS の player で、`as_of` に在籍。`member_id` の順）。
fn candidate_members(conn: &Connection, as_of: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT member_id FROM ops_members
          WHERE department = 'cs' AND role = 'player'
            AND (joined_on IS NULL OR joined_on <= ?1)
            AND (left_on IS NULL OR left_on > ?1)
          ORDER BY member_id",
    )?;
    let rows = stmt.query_map(params![as_of], |row| row.get::<_, String>(0))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// メンバーの得意（`member_id` → (軸, 値) の集合）。
fn load_specialties(conn: &Connection) -> Result<HashMap<String, HashSet<(String, String)>>> {
    let mut stmt = conn.prepare("SELECT member_id, axis, value FROM ops_cs_member_specialties")?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    let mut out: HashMap<String, HashSet<(String, String)>> = HashMap::new();
    for row in rows {
        let (member_id, axis, value) = row?;
        out.entry(member_id).or_default().insert((axis, value));
    }
    Ok(out)
}

/// `generated_at` の候補が 1 行でもあるか（同じ `now` の再実行かどうか）。
fn suggestions_exist_at(conn: &Connection, generated_at: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (
           SELECT 1 FROM ops_cs_assignment_suggestions WHERE generated_at = ?1
         )",
        params![generated_at],
        |row| row.get(0),
    )?)
}

/// `generated_at` の候補が 1 行でもある案件の数。
fn engagements_with_suggestions(conn: &Connection, generated_at: &str) -> Result<usize> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(DISTINCT engagement_id)
           FROM ops_cs_assignment_suggestions
          WHERE generated_at = ?1",
        params![generated_at],
        |row| row.get(0),
    )?;
    Ok(count as usize)
}

// ---------------------------------------------------------------------------
// 単体テスト（DB を使わない純粋な計算）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(
        priority: i64,
        axis1: &str,
        value1: &str,
        axis2: Option<&str>,
        value2: Option<&str>,
        pattern: &str,
    ) -> PatternRule {
        PatternRule {
            priority,
            axis1: axis1.to_string(),
            value1: value1.to_string(),
            axis2: axis2.map(str::to_string),
            value2: value2.map(str::to_string),
            pattern: pattern.to_string(),
        }
    }

    fn rules_v1() -> Vec<PatternRule> {
        vec![
            rule(10, "hiring_difficulty", "high", None, None, "intensive"),
            rule(20, "headcount_band", "10_plus", None, None, "intensive"),
            rule(
                30,
                "hiring_difficulty",
                "low",
                Some("headcount_band"),
                Some("1"),
                "light",
            ),
        ]
    }

    fn current(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(axis, value)| (axis.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn 見る日の終わりは日本時間の翌日0時() {
        assert_eq!(
            end_of_day_utc("2027-01-15").unwrap(),
            "2027-01-15T15:00:00Z"
        );
        assert_eq!(
            end_of_day_utc("2027-12-31").unwrap(),
            "2027-12-31T15:00:00Z"
        );
        assert!(end_of_day_utc("2027-1-15").is_err());
        assert!(end_of_day_utc("2027-02-30").is_err());
        assert!(end_of_day_utc("2027-01-15T00:00:00Z").is_err());
    }

    #[test]
    fn 業務日の差は暦の日数() {
        assert_eq!(days_between("2027-01-14", "2027-01-14").unwrap(), 0);
        assert_eq!(days_between("2027-01-14", "2027-01-17").unwrap(), 3);
        assert_eq!(days_between("2027-01-31", "2027-02-01").unwrap(), 1);
        assert!(days_between("2027-01-14", "2027-13-01").is_err());
    }

    #[test]
    fn 契約の回は売上回数で決める() {
        assert_eq!(contract_round_of(Some("1")), Some("first"));
        assert_eq!(contract_round_of(Some("2")), Some("repeat"));
        assert_eq!(contract_round_of(Some("10")), Some("repeat"));
        assert_eq!(contract_round_of(Some("0")), None);
        assert_eq!(contract_round_of(Some("1.5")), None);
        assert_eq!(contract_round_of(Some("abc")), None);
        assert_eq!(contract_round_of(Some("")), None);
        assert_eq!(contract_round_of(None), None);
    }

    #[test]
    fn 進め方の型は優先の小さい順に最初に当たった行() {
        let rules = rules_v1();
        assert_eq!(
            decide_pattern(&rules, &current(&[("hiring_difficulty", "high")])),
            PatternDecision::Rule("intensive".to_string())
        );
        assert_eq!(
            decide_pattern(&rules, &current(&[("headcount_band", "10_plus")])),
            PatternDecision::Rule("intensive".to_string())
        );
        assert_eq!(
            decide_pattern(
                &rules,
                &current(&[("hiring_difficulty", "low"), ("headcount_band", "1")])
            ),
            PatternDecision::Rule("light".to_string())
        );
        // 難易度が高い かつ 人数が 1 名（優先 10 が先）。
        assert_eq!(
            decide_pattern(
                &rules,
                &current(&[("hiring_difficulty", "high"), ("headcount_band", "1")])
            ),
            PatternDecision::Rule("intensive".to_string())
        );
        // 決まりに当たらず、決まりに出てくる軸に分類がある。
        assert_eq!(
            decide_pattern(
                &rules,
                &current(&[("hiring_difficulty", "low"), ("headcount_band", "5_9")])
            ),
            PatternDecision::Default
        );
        // 決まりに出てくる軸に分類が無い。
        assert_eq!(
            decide_pattern(&rules, &current(&[("contract_type", "CS-継続契約")])),
            PatternDecision::None
        );
        assert_eq!(decide_pattern(&rules, &current(&[])), PatternDecision::None);
        // 決まりが無い版は DB 側でエラーにする（ここでは何も返さない）。
        assert_eq!(
            decide_pattern(&[], &current(&[("hiring_difficulty", "high")])),
            PatternDecision::None
        );
    }

    #[test]
    fn 候補は点数の高い順_負荷の少ない順_メンバー名の順() {
        let mut candidates = vec![
            Candidate {
                member_id: "m-007".to_string(),
                score: 1,
                open_load: 1,
                matched_axes: vec!["job_category".to_string()],
            },
            Candidate {
                member_id: "m-006".to_string(),
                score: 1,
                open_load: 0,
                matched_axes: vec!["region".to_string()],
            },
            Candidate {
                member_id: "m-005".to_string(),
                score: 3,
                open_load: 2,
                matched_axes: vec![],
            },
        ];
        rank_candidates(&mut candidates);
        assert_eq!(
            candidates
                .iter()
                .map(|candidate| candidate.member_id.as_str())
                .collect::<Vec<_>>(),
            vec!["m-005", "m-006", "m-007"]
        );
    }

    #[test]
    fn 一致の理由は軸の名前の順() {
        assert_eq!(reason_code(&[]), "match:none");
        assert_eq!(
            reason_code(&["region".to_string(), "job_category".to_string()]),
            "match:job_category,region"
        );
    }
}
