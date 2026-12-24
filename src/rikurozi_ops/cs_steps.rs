//! CS の業務の段階（チェック表と期限）。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL09-cs-workflow-steps.md`
//! 設計: `docs/architecture/rikurozi-ops-data-foundation.md` §3.5・§6.8
//!
//! CS の案件 1 件ごとに、受注から運用までの業務の段階（引き継ぎ・契約開始の連絡・MTG の準備・
//! MTG の後・求人の掲載・週ごとの整理）を並べ、どれが済んだか・期限を過ぎたものはどれかを、
//! 見る日（`as_of`）の時点で出す。マネジメントする人が「漏れ」を見るためのもの。
//!
//! 構成:
//! - 純粋な計算（業務日の形・月曜・期限・証拠の形・1 案件の行の組み立て）: DB を使わない。
//!   単体テストで確かめる。
//! - DB への読み書き: `step_board` は読むだけ。`set_step` は 1 トランザクションで 1 行足すだけ
//!   （途中で失敗したら何も残さない）。
//!
//! 段階の定義（何を・誰が・いつまでに）は表の行（`ops_cs_step_defs`）で持つ（コードに書かない）。
//! 既にある事実（割り振り・MTG の実施・準備・議事・宿題）から分かる段階は自動で済みにし、
//! それ以外は人が `ops_cs_step_marks` に「済み」「対象外」を付ける（最新の行が今の状態）。
//! 同じ事実を 2 か所に持たない。
//! 段階の値・期限の日数・担い手は [仮]（オーナーの業務に合わせて後で行を変えて直す前提）。
//! エラーに、入力の本文や個人情報は出さない（出すのは ID と理由だけ）。

use anyhow::{anyhow, bail, Result};
use chrono::{Datelike, Duration, NaiveDate, Weekday};
use rusqlite::{params, Connection, OptionalExtension, Row};
use std::collections::{HashMap, HashSet};

use super::cs::{self, AssignmentState};
use super::db::sqlite_reason;
use super::time;

/// 契約開始日を読む取引の項目の名前の設定。
const KEY_CONTRACT_START_PROPERTY: &str = "cs_step.contract_start_property";
/// 初回 MTG の実施が無い案件で起点を代える設定。
const KEY_KICKOFF_FALLBACK: &str = "cs_step.kickoff_fallback";

/// 初回 MTG の種類（`ops_cs_meetings.kind`）。
const KIND_KICKOFF: &str = "kickoff";

const SCOPE_ENGAGEMENT: &str = "engagement";
const SCOPE_MEETING: &str = "meeting";
const SCOPE_WEEK: &str = "week";

const AUTO_NONE: &str = "none";
const AUTO_PREP_READY: &str = "prep_ready";

const STATE_DONE: &str = "done";
const STATE_SKIPPED: &str = "skipped";
const STATE_TODO: &str = "todo";

const SOURCE_AUTO: &str = "auto";
const SOURCE_MANUAL: &str = "manual";
const SOURCE_NONE: &str = "none";

// ---------------------------------------------------------------------------
// 型
// ---------------------------------------------------------------------------

/// チェック表の 1 行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepRow {
    pub engagement_id: i64,
    pub step_key: String,
    /// `engagement` は空文字、`meeting` は `cs_meeting_id` の文字列、`week` はその週の月曜の業務日。
    pub scope_ref: String,
    pub phase: String,
    pub actor: String,
    /// `done`（済み）/ `skipped`（対象外）/ `todo`（まだ）。
    pub state: String,
    /// `auto`（事実から自動）/ `manual`（人の記録）/ `none`（記録なし）。
    pub source: String,
    pub due_date: Option<String>,
    /// `state` が `todo` で `due_date < as_of` なら true（当日は期限切れでない）。
    pub overdue: bool,
}

/// 段階の定義 1 行（`ops_cs_step_defs`）。
#[derive(Debug, Clone)]
struct StepDef {
    step_key: String,
    phase: String,
    scope: String,
    meeting_kind: Option<String>,
    actor: String,
    anchor: String,
    offset_days: Option<i64>,
    auto: String,
    auto_arg: Option<String>,
    active: i64,
}

/// 初回 MTG の実施が無い案件で、起点を何で代えるか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KickoffFallback {
    /// 代えない。
    None,
    /// 契約開始日。
    ContractStart,
}

/// MTG 1 件分の材料。
#[derive(Debug, Clone)]
struct MeetingData {
    cs_meeting_id: i64,
    kind: String,
    scheduled_at: Option<String>,
    held_date: Option<NaiveDate>,
    /// 議事の `confirmed_at` が「`as_of` の終わり」より前か。
    minutes_confirmed: bool,
    /// どれかの宿題の `issued_at` が「`as_of` の終わり」より前か。
    followup_issued: bool,
}

impl MeetingData {
    /// `scheduled_at` の業務日。予定が無い・形が違うときは `None`。
    fn scheduled_date(&self) -> Option<NaiveDate> {
        let date = time::jst_date(self.scheduled_at.as_deref()?).ok()?;
        parse_business_date(&date)
    }
}

/// 準備 1 件分の材料。準備は履歴を持たないので、今の状態をそのまま使う。
#[derive(Debug, Clone)]
struct PrepData {
    cs_meeting_id: Option<i64>,
    kind: String,
    status: String,
}

impl PrepData {
    /// 準備ができている（`ready` か `used`）か。
    fn is_ready(&self) -> bool {
        self.status == "ready" || self.status == "used"
    }
}

/// 案件 1 件分の材料（DB から読んだもの）。
#[derive(Debug, Clone)]
struct EngagementData {
    engagement_id: i64,
    received_date: NaiveDate,
    /// 担当が決まっている（RL05 の割り振りの状態が `assigned` か `unmapped`）。
    assigned: bool,
    contract_start: Option<NaiveDate>,
    meetings: Vec<MeetingData>,
    preps: Vec<PrepData>,
    /// (段階, scope_ref) → 「`as_of` の終わり」より前で最新の人の記録の `state`。
    marks: HashMap<(String, String), String>,
}

/// 行の対象（案件に 1 つ / MTG 1 件 / 週 1 つ）。
#[derive(Debug, Clone, Copy)]
enum Target<'a> {
    Engagement,
    Meeting(&'a MeetingData),
    Week(NaiveDate),
}

// ---------------------------------------------------------------------------
// 公開する関数
// ---------------------------------------------------------------------------

/// CS の業務の段階のチェック表を、見る日 `as_of` の時点で出す。
///
/// - 「`as_of` の終わり」＝ 日本時間の `as_of` の翌日 0 時（UTC では `as_of` の 15:00）。
///   これより前の記録だけを見る。
/// - 対象: `status = 'active'` で `received_date <= as_of` の案件（`engagement_id` を渡したらその案件だけ）。
/// - 段階: `active = 1` の定義。案件 × 定義で、案件に 1 つ・MTG ごと・週ごとに 1 行。
/// - 並び: `engagement_id`、定義の `seq`、MTG の段階は `cs_meeting_id` の順、週は古い順。
/// - 設定 `cs_step.contract_start_property`・`cs_step.kickoff_fallback` が無い・値が壊れているときは
///   エラー（黙って既定に戻さない）。
pub fn step_board(
    conn: &Connection,
    as_of: &str,
    engagement_id: Option<i64>,
) -> Result<Vec<StepRow>> {
    let as_of_date = parse_business_date(as_of)
        .ok_or_else(|| anyhow!("業務日の形が違います（YYYY-MM-DD で指定してください）"))?;
    let end = end_of_day_utc(as_of);

    // 設定が壊れていれば、読む前にエラー。
    let contract_property = required_setting(conn, KEY_CONTRACT_START_PROPERTY)?;
    let fallback = kickoff_fallback(conn)?;

    let defs = load_defs(conn)?;
    let assigned = assigned_engagements(conn, as_of)?;
    let engagements = load_engagements(conn, as_of, engagement_id)?;

    let mut rows = Vec::new();
    for (id, deal_id, received_date) in engagements {
        let data = load_engagement_data(
            conn,
            id,
            deal_id,
            &received_date,
            &contract_property,
            &end,
            &assigned,
        )?;
        rows.extend(build_rows(as_of_date, fallback, &defs, &data));
    }
    Ok(rows)
}

/// 人が段階に「済み」「対象外」を付ける（1 行足すだけ。書き換えない）。
///
/// 次はどれもエラーで、何も書かない:
/// - 知らない案件・段階・メンバー。`active = 0` の段階。
/// - `scope_ref` の形が違う（`engagement` は空文字、`meeting` はその案件の MTG の id で
///   `meeting_kind` と種類が合うもの、`week` は月曜の業務日）。
/// - 自動で済みになる段階に `done` を付ける（付けられるのは `skipped` と `todo` だけ）。
/// - 証拠の形が違う（`url` は `https://` で始まる、`hubspot_id` は数字だけ、`none` は参照なし）。
/// - 同じ (案件, 段階, `scope_ref`, `now`) の行がある。
// 引数の数は仕様書の関数の形（`docs/rikurozi_ops/tasks/RL09-*.md`）で決まっている。
#[allow(clippy::too_many_arguments)]
pub fn set_step(
    conn: &mut Connection,
    engagement_id: i64,
    step_key: &str,
    scope_ref: &str,
    state: &str,
    member_id: &str,
    evidence_kind: &str,
    evidence_ref: Option<&str>,
    now: &str,
) -> Result<()> {
    time::parse_utc(now)?;
    if !matches!(state, STATE_DONE | STATE_SKIPPED | STATE_TODO) {
        bail!("状態が違います（done / skipped / todo）");
    }
    check_evidence(evidence_kind, evidence_ref)?;

    let tx = conn.transaction()?;
    if !engagement_exists(&tx, engagement_id)? {
        bail!("知らない案件です（engagement_id {engagement_id}）");
    }
    let Some(def) = step_def(&tx, step_key)? else {
        bail!("知らない段階です");
    };
    if def.active == 0 {
        bail!("使われていない段階です（active = 0）");
    }
    if !member_exists(&tx, member_id)? {
        bail!("知らないメンバーです");
    }
    check_scope_ref(&tx, engagement_id, &def, scope_ref)?;
    if def.auto != AUTO_NONE && state == STATE_DONE {
        bail!("自動で済みになる段階に done は付けられません（skipped / todo だけ）");
    }
    if mark_exists(&tx, engagement_id, step_key, scope_ref, now)? {
        bail!("同じ時刻の記録がすでにあります（engagement_id {engagement_id}）");
    }
    tx.execute(
        "INSERT INTO ops_cs_step_marks
           (engagement_id, step_key, scope_ref, state, decided_by, decided_at,
            evidence_kind, evidence_ref)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            engagement_id,
            step_key,
            scope_ref,
            state,
            member_id,
            now,
            evidence_kind,
            evidence_ref
        ],
    )
    .map_err(|e| anyhow!("記録を入れられません（{}）", sqlite_reason(&e)))?;
    tx.commit()?;
    Ok(())
}

/// 案件の取引の契約開始日（`YYYY-MM-DD`）。段階の起点と同じ読み方（設定
/// `cs_step.contract_start_property` の項目の先頭 10 文字）。値が無い・日付でないときは `None`。
/// RL33 の書き出し（`cs_export`）が使う。設定の行が無いときはエラー。
pub(crate) fn contract_start_date(conn: &Connection, deal_id: i64) -> Result<Option<String>> {
    let property = required_setting(conn, KEY_CONTRACT_START_PROPERTY)?;
    Ok(
        contract_start_of(deal_property(conn, deal_id, &property)?.as_deref())
            .map(|date| date.format("%Y-%m-%d").to_string()),
    )
}

/// 見る日（`YYYY-MM-DD`）の形を検査する（CLI が DB を開く前に呼ぶ）。
pub fn check_as_of(as_of: &str) -> Result<()> {
    parse_business_date(as_of)
        .map(|_| ())
        .ok_or_else(|| anyhow!("業務日の形が違います（YYYY-MM-DD で指定してください）"))
}

// ---------------------------------------------------------------------------
// 純粋な計算（DB を使わない）
// ---------------------------------------------------------------------------

/// 「`as_of` の終わり」＝ 日本時間の `as_of` の翌日 0 時（UTC では `as_of` の 15:00）。
fn end_of_day_utc(as_of: &str) -> String {
    format!("{as_of}T15:00:00Z")
}

/// `YYYY-MM-DD` の業務日として読む。形が違う・日付として正しくないときは `None`
/// （入力の本文は出さない）。
fn parse_business_date(text: &str) -> Option<NaiveDate> {
    let bytes = text.as_bytes();
    let shape = bytes.len() == 10
        && [0, 1, 2, 3, 5, 6, 8, 9]
            .iter()
            .all(|&i| bytes[i].is_ascii_digit())
        && bytes[4] == b'-'
        && bytes[7] == b'-';
    if !shape {
        return None;
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()
}

/// 契約開始日の値（取引の項目）の先頭 10 文字を業務日として読む。値が無い・日付として
/// 正しくないときは `None`（起点なし）。
fn contract_start_of(value: Option<&str>) -> Option<NaiveDate> {
    let head: String = value?.chars().take(10).collect();
    parse_business_date(&head)
}

/// その日を含む週の月曜。
fn monday_of(date: NaiveDate) -> NaiveDate {
    date - Duration::days(i64::from(date.weekday().num_days_from_monday()))
}

/// 期限 ＝ 起点の日付 + `offset_days`（暦の日数。負なら前）。起点か `offset_days` が無ければ `None`。
fn due_of(anchor: Option<NaiveDate>, offset_days: Option<i64>) -> Option<NaiveDate> {
    anchor?.checked_add_signed(Duration::try_days(offset_days?)?)
}

/// 証拠の種類と参照の組み合わせが許されるか。
///
/// - `none`: `evidence_ref` は NULL。
/// - `url`: `https://` で始まる文字列だけ。
/// - `hubspot_id`: 数字だけの文字列だけ。
/// - それ以外の `evidence_kind` はエラー。
fn check_evidence(evidence_kind: &str, evidence_ref: Option<&str>) -> Result<()> {
    match evidence_kind {
        "none" => {
            if evidence_ref.is_some() {
                bail!("evidence_kind が none のときは evidence_ref を渡せません");
            }
        }
        "url" => {
            if !evidence_ref.is_some_and(|reference| reference.starts_with("https://")) {
                bail!("evidence_kind が url のときは https:// で始まる evidence_ref が必要です");
            }
        }
        "hubspot_id" => {
            if !evidence_ref.is_some_and(|reference| {
                !reference.is_empty() && reference.bytes().all(|b| b.is_ascii_digit())
            }) {
                bail!("evidence_kind が hubspot_id のときは数字だけの evidence_ref が必要です");
            }
        }
        _ => bail!("evidence_kind が違います（none / url / hubspot_id）"),
    }
    Ok(())
}

/// 一覧に出す MTG か（実施日が `as_of` 以前か、予定がある）。
fn is_listed(meeting: &MeetingData, as_of: NaiveDate) -> bool {
    meeting.held_date.is_some_and(|date| date <= as_of) || meeting.scheduled_at.is_some()
}

/// 段階の対象の MTG か（`meeting_kind` が NULL ならすべての種類）。
fn kind_matches(def: &StepDef, meeting: &MeetingData) -> bool {
    def.meeting_kind
        .as_deref()
        .is_none_or(|kind| kind == meeting.kind)
}

/// `kickoff_held` の起点（週の行の始まりにも使う）。
///
/// その案件の `kind = 'kickoff'` の MTG のうち `held_date <= as_of` でいちばん早い `held_date`。
/// 無ければ、`cs_step.kickoff_fallback` が `contract_start` のときだけ契約開始日
/// （`as_of` より後なら起点なし）。
fn kickoff_held_origin(
    as_of: NaiveDate,
    fallback: KickoffFallback,
    data: &EngagementData,
) -> Option<NaiveDate> {
    let held = data
        .meetings
        .iter()
        .filter(|meeting| meeting.kind == KIND_KICKOFF)
        .filter_map(|meeting| meeting.held_date)
        .filter(|date| *date <= as_of)
        .min();
    match (held, fallback) {
        (Some(date), _) => Some(date),
        (None, KickoffFallback::ContractStart) => data.contract_start.filter(|date| *date <= as_of),
        (None, KickoffFallback::None) => None,
    }
}

/// 週の行の `scope_ref`（月曜）を、起点の週から `as_of` の週まで古い順に。
///
/// 起点が無ければ出さない。起点が `as_of` より後なら出さない。
fn week_mondays(origin: Option<NaiveDate>, as_of: NaiveDate) -> Vec<NaiveDate> {
    let Some(origin) = origin.filter(|date| *date <= as_of) else {
        return Vec::new();
    };
    let last = monday_of(as_of);
    let mut monday = monday_of(origin);
    let mut out = Vec::new();
    while monday <= last {
        out.push(monday);
        let Some(next) = monday.checked_add_signed(Duration::days(7)) else {
            break;
        };
        monday = next;
    }
    out
}

/// 期限の起点の日付。起点が分からないときは `None`。
fn anchor_date(
    def: &StepDef,
    data: &EngagementData,
    target: Target<'_>,
    kickoff_held: Option<NaiveDate>,
    as_of: NaiveDate,
) -> Option<NaiveDate> {
    match def.anchor.as_str() {
        "received" => Some(data.received_date),
        "contract_start" => data.contract_start,
        "kickoff_held" => kickoff_held,
        "meeting" => match target {
            Target::Meeting(meeting) => meeting.scheduled_date().or(meeting.held_date),
            _ => None,
        },
        "meeting_held" => match target {
            Target::Meeting(meeting) => meeting.held_date.filter(|date| *date <= as_of),
            _ => None,
        },
        "week" => match target {
            Target::Week(monday) => Some(monday),
            _ => None,
        },
        _ => None,
    }
}

/// 自動で済みになる事実があるか。
fn fact_exists(def: &StepDef, data: &EngagementData, target: Target<'_>, as_of: NaiveDate) -> bool {
    match def.auto.as_str() {
        "assigned" => matches!(target, Target::Engagement) && data.assigned,
        AUTO_PREP_READY => {
            let Some(kind) = def.auto_arg.as_deref() else {
                return false;
            };
            match target {
                Target::Engagement => data
                    .preps
                    .iter()
                    .any(|prep| prep.kind == kind && prep.is_ready()),
                Target::Meeting(meeting) => data.preps.iter().any(|prep| {
                    prep.kind == kind
                        && prep.is_ready()
                        && (prep.cs_meeting_id == Some(meeting.cs_meeting_id)
                            || prep.cs_meeting_id.is_none())
                }),
                // 質問: 週ごとの段階（scope = 'week'）の prep_ready は仕様書 §4 に定義が無い
                // （案件ごと・MTG ごとの定義だけ）。表の CHECK では許されるが初期の行には無く、
                // どの準備を数えるかを決めるのは仕様に無い判断なので、ここでは「自動で済みにしない」
                // （人が付けるだけ）とした。決まったらここに足す。
                Target::Week(_) => false,
            }
        }
        "meeting_held" => {
            matches!(target, Target::Meeting(meeting) if meeting.held_date.is_some_and(|date| date <= as_of))
        }
        "minutes_confirmed" => {
            matches!(target, Target::Meeting(meeting) if meeting.minutes_confirmed)
        }
        "followup_issued" => matches!(target, Target::Meeting(meeting) if meeting.followup_issued),
        _ => false,
    }
}

/// チェック表の 1 行を作る。
fn make_row(
    def: &StepDef,
    data: &EngagementData,
    target: Target<'_>,
    kickoff_held: Option<NaiveDate>,
    as_of: NaiveDate,
) -> StepRow {
    let scope_ref = match target {
        Target::Engagement => String::new(),
        Target::Meeting(meeting) => meeting.cs_meeting_id.to_string(),
        Target::Week(monday) => monday.format("%Y-%m-%d").to_string(),
    };
    let fact = fact_exists(def, data, target, as_of);
    let (state, source) = if fact {
        // 事実があれば、人の記録より優先して済み。
        (STATE_DONE.to_string(), SOURCE_AUTO.to_string())
    } else {
        match data.marks.get(&(def.step_key.clone(), scope_ref.clone())) {
            Some(state) => (state.clone(), SOURCE_MANUAL.to_string()),
            None => (STATE_TODO.to_string(), SOURCE_NONE.to_string()),
        }
    };
    let due = due_of(
        anchor_date(def, data, target, kickoff_held, as_of),
        def.offset_days,
    );
    StepRow {
        engagement_id: data.engagement_id,
        step_key: def.step_key.clone(),
        scope_ref,
        phase: def.phase.clone(),
        actor: def.actor.clone(),
        overdue: state == STATE_TODO && due.is_some_and(|date| date < as_of),
        state,
        source,
        due_date: due.map(|date| date.format("%Y-%m-%d").to_string()),
    }
}

/// 1 案件の行を並べる（定義の `seq` の順。MTG は `cs_meeting_id` の順、週は古い順）。
fn build_rows(
    as_of: NaiveDate,
    fallback: KickoffFallback,
    defs: &[StepDef],
    data: &EngagementData,
) -> Vec<StepRow> {
    let kickoff_held = kickoff_held_origin(as_of, fallback, data);
    let mut rows = Vec::new();
    for def in defs {
        match def.scope.as_str() {
            SCOPE_ENGAGEMENT => {
                rows.push(make_row(def, data, Target::Engagement, kickoff_held, as_of));
            }
            SCOPE_MEETING => {
                for meeting in data
                    .meetings
                    .iter()
                    .filter(|meeting| is_listed(meeting, as_of) && kind_matches(def, meeting))
                {
                    rows.push(make_row(
                        def,
                        data,
                        Target::Meeting(meeting),
                        kickoff_held,
                        as_of,
                    ));
                }
            }
            SCOPE_WEEK => {
                for monday in week_mondays(kickoff_held, as_of) {
                    rows.push(make_row(
                        def,
                        data,
                        Target::Week(monday),
                        kickoff_held,
                        as_of,
                    ));
                }
            }
            // 表の CHECK で許されない scope（load_defs は CHECK を信用する）。
            _ => {}
        }
    }
    rows
}

// ---------------------------------------------------------------------------
// DB への読み書き
// ---------------------------------------------------------------------------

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

/// 必須の設定。行が無いときはエラー（既定に戻さない）。
fn required_setting(conn: &Connection, key: &str) -> Result<String> {
    setting(conn, key)?.ok_or_else(|| anyhow!("設定 {key} がありません"))
}

/// 初回 MTG の実施が無い案件で起点を代えるか。行が無い・値が壊れているときはエラー。
fn kickoff_fallback(conn: &Connection) -> Result<KickoffFallback> {
    match required_setting(conn, KEY_KICKOFF_FALLBACK)?.as_str() {
        "none" => Ok(KickoffFallback::None),
        "contract_start" => Ok(KickoffFallback::ContractStart),
        _ => bail!("設定 {KEY_KICKOFF_FALLBACK} の値が違います（none / contract_start）"),
    }
}

/// `active = 1` の段階の定義（`seq` の順）。
fn load_defs(conn: &Connection) -> Result<Vec<StepDef>> {
    let mut stmt = conn.prepare(
        "SELECT step_key, phase, scope, meeting_kind, actor, anchor, offset_days, auto, auto_arg,
                active
           FROM ops_cs_step_defs
          WHERE active = 1
          ORDER BY seq",
    )?;
    let rows = stmt.query_map([], read_def)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// 段階の定義 1 行（`active` の値も含む）。
fn step_def(conn: &Connection, step_key: &str) -> Result<Option<StepDef>> {
    Ok(conn
        .query_row(
            "SELECT step_key, phase, scope, meeting_kind, actor, anchor, offset_days, auto,
                    auto_arg, active
               FROM ops_cs_step_defs
              WHERE step_key = ?1",
            params![step_key],
            read_def,
        )
        .optional()?)
}

fn read_def(row: &Row<'_>) -> rusqlite::Result<StepDef> {
    Ok(StepDef {
        step_key: row.get(0)?,
        phase: row.get(1)?,
        scope: row.get(2)?,
        meeting_kind: row.get(3)?,
        actor: row.get(4)?,
        anchor: row.get(5)?,
        offset_days: row.get(6)?,
        auto: row.get(7)?,
        auto_arg: row.get(8)?,
        active: row.get(9)?,
    })
}

/// 対象の案件（`engagement_id` の順）。`engagement_id` を渡したらその案件だけ。
fn load_engagements(
    conn: &Connection,
    as_of: &str,
    engagement_id: Option<i64>,
) -> Result<Vec<(i64, i64, String)>> {
    let mut stmt = conn.prepare(
        "SELECT engagement_id, deal_id, received_date
           FROM ops_cs_engagements
          WHERE status = 'active' AND received_date <= ?1
            AND (?2 IS NULL OR engagement_id = ?2)
          ORDER BY engagement_id",
    )?;
    let rows = stmt.query_map(params![as_of, engagement_id], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// 担当が決まっている案件（RL05 の割り振りの状態が `assigned` か `unmapped`）。
fn assigned_engagements(conn: &Connection, as_of: &str) -> Result<HashSet<i64>> {
    Ok(cs::assignment_status(conn, as_of)?
        .into_iter()
        .filter(|row| {
            matches!(
                row.state,
                AssignmentState::Assigned | AssignmentState::Unmapped
            )
        })
        .map(|row| row.engagement_id)
        .collect())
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

/// 案件 1 件分の材料を読む。
fn load_engagement_data(
    conn: &Connection,
    engagement_id: i64,
    deal_id: i64,
    received_date: &str,
    contract_property: &str,
    end: &str,
    assigned: &HashSet<i64>,
) -> Result<EngagementData> {
    let received_date = parse_business_date(received_date).ok_or_else(|| {
        anyhow!("案件の受注日の形が壊れています（engagement_id {engagement_id}）")
    })?;
    let contract_start =
        contract_start_of(deal_property(conn, deal_id, contract_property)?.as_deref());
    Ok(EngagementData {
        engagement_id,
        received_date,
        assigned: assigned.contains(&engagement_id),
        contract_start,
        meetings: load_meetings(conn, engagement_id, end)?,
        preps: load_preps(conn, engagement_id)?,
        marks: load_marks(conn, engagement_id, end)?,
    })
}

/// 案件の MTG（`cs_meeting_id` の順）。議事・宿題は「`as_of` の終わり」より前のものだけを見る。
fn load_meetings(conn: &Connection, engagement_id: i64, end: &str) -> Result<Vec<MeetingData>> {
    let mut stmt = conn.prepare(
        "SELECT m.cs_meeting_id, m.kind, m.scheduled_at, m.held_date,
                EXISTS (
                  SELECT 1 FROM ops_cs_minutes n
                   WHERE n.cs_meeting_id = m.cs_meeting_id
                     AND n.confirmed_at IS NOT NULL AND n.confirmed_at < ?2
                ),
                EXISTS (
                  SELECT 1 FROM ops_cs_followup_tasks t
                   WHERE t.cs_meeting_id = m.cs_meeting_id
                     AND t.issued_at IS NOT NULL AND t.issued_at < ?2
                )
           FROM ops_cs_meetings m
          WHERE m.engagement_id = ?1
          ORDER BY m.cs_meeting_id",
    )?;
    let rows = stmt.query_map(params![engagement_id, end], |row| {
        let held_date: Option<String> = row.get(3)?;
        Ok(MeetingData {
            cs_meeting_id: row.get(0)?,
            kind: row.get(1)?,
            scheduled_at: row.get(2)?,
            held_date: held_date.as_deref().and_then(parse_business_date),
            minutes_confirmed: row.get(4)?,
            followup_issued: row.get(5)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// 案件の準備（今の状態）。
fn load_preps(conn: &Connection, engagement_id: i64) -> Result<Vec<PrepData>> {
    let mut stmt = conn.prepare(
        "SELECT cs_meeting_id, kind, status FROM ops_cs_prep_items WHERE engagement_id = ?1",
    )?;
    let rows = stmt.query_map(params![engagement_id], |row| {
        Ok(PrepData {
            cs_meeting_id: row.get(0)?,
            kind: row.get(1)?,
            status: row.get(2)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// 人の記録のうち「`as_of` の終わり」より前のもの（`decided_at` の順。後の行が上書きする）。
fn load_marks(
    conn: &Connection,
    engagement_id: i64,
    end: &str,
) -> Result<HashMap<(String, String), String>> {
    let mut stmt = conn.prepare(
        "SELECT step_key, scope_ref, state FROM ops_cs_step_marks
          WHERE engagement_id = ?1 AND decided_at < ?2
          ORDER BY decided_at",
    )?;
    let rows = stmt.query_map(params![engagement_id, end], |row| {
        Ok((
            (row.get::<_, String>(0)?, row.get::<_, String>(1)?),
            row.get::<_, String>(2)?,
        ))
    })?;
    let mut out = HashMap::new();
    for row in rows {
        let (key, state) = row?;
        out.insert(key, state);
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

fn mark_exists(
    conn: &Connection,
    engagement_id: i64,
    step_key: &str,
    scope_ref: &str,
    now: &str,
) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (
           SELECT 1 FROM ops_cs_step_marks
            WHERE engagement_id = ?1 AND step_key = ?2 AND scope_ref = ?3 AND decided_at = ?4
         )",
        params![engagement_id, step_key, scope_ref, now],
        |row| row.get(0),
    )?)
}

/// MTG が属する案件と種類（知らない MTG なら `None`）。
fn meeting_owner_and_kind(conn: &Connection, cs_meeting_id: i64) -> Result<Option<(i64, String)>> {
    Ok(conn
        .query_row(
            "SELECT engagement_id, kind FROM ops_cs_meetings WHERE cs_meeting_id = ?1",
            params![cs_meeting_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

/// `scope_ref` の形が段階の `scope` と合っているか。
fn check_scope_ref(
    conn: &Connection,
    engagement_id: i64,
    def: &StepDef,
    scope_ref: &str,
) -> Result<()> {
    match def.scope.as_str() {
        SCOPE_ENGAGEMENT => {
            if !scope_ref.is_empty() {
                bail!("案件に 1 つの段階の scope_ref は空文字です");
            }
        }
        SCOPE_MEETING => {
            // 並ぶ行の scope_ref（cs_meeting_id の文字列）と食い違う記録を残さないよう、
            // 余分な 0 や符号の付いた形は受け付けない。
            let Ok(cs_meeting_id) = scope_ref.parse::<i64>() else {
                bail!("MTG ごとの段階の scope_ref は cs_meeting_id の文字列です");
            };
            if cs_meeting_id.to_string() != scope_ref {
                bail!("MTG ごとの段階の scope_ref は cs_meeting_id の文字列です");
            }
            match meeting_owner_and_kind(conn, cs_meeting_id)? {
                None => bail!("知らない MTG です（cs_meeting_id {cs_meeting_id}）"),
                Some((owner, _)) if owner != engagement_id => {
                    bail!("別の案件の MTG です（cs_meeting_id {cs_meeting_id}）")
                }
                Some((_, kind)) => {
                    if def
                        .meeting_kind
                        .as_deref()
                        .is_some_and(|expected| expected != kind)
                    {
                        bail!("MTG の種類が段階の対象と違います（cs_meeting_id {cs_meeting_id}）");
                    }
                }
            }
        }
        SCOPE_WEEK => {
            if parse_business_date(scope_ref).map(|date| date.weekday()) != Some(Weekday::Mon) {
                bail!("週ごとの段階の scope_ref は月曜の業務日です");
            }
        }
        _ => bail!("段階の定義が壊れています"),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 単体テスト（DB を使わない純粋な計算）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn date(text: &str) -> NaiveDate {
        parse_business_date(text).unwrap()
    }

    fn meeting(
        cs_meeting_id: i64,
        kind: &str,
        scheduled_at: Option<&str>,
        held: Option<&str>,
    ) -> MeetingData {
        MeetingData {
            cs_meeting_id,
            kind: kind.to_string(),
            scheduled_at: scheduled_at.map(str::to_string),
            held_date: held.map(date),
            minutes_confirmed: false,
            followup_issued: false,
        }
    }

    fn data(meetings: Vec<MeetingData>, contract_start: Option<&str>) -> EngagementData {
        EngagementData {
            engagement_id: 1,
            received_date: date("2027-01-13"),
            assigned: true,
            contract_start: contract_start.map(date),
            meetings,
            preps: Vec::new(),
            marks: HashMap::new(),
        }
    }

    fn def(
        step_key: &str,
        scope: &str,
        meeting_kind: Option<&str>,
        anchor: &str,
        offset_days: Option<i64>,
        auto: &str,
        auto_arg: Option<&str>,
    ) -> StepDef {
        StepDef {
            step_key: step_key.to_string(),
            phase: "operation".to_string(),
            scope: scope.to_string(),
            meeting_kind: meeting_kind.map(str::to_string),
            actor: "cs".to_string(),
            anchor: anchor.to_string(),
            offset_days,
            auto: auto.to_string(),
            auto_arg: auto_arg.map(str::to_string),
            active: 1,
        }
    }

    fn prep(cs_meeting_id: Option<i64>, kind: &str, status: &str) -> PrepData {
        PrepData {
            cs_meeting_id,
            kind: kind.to_string(),
            status: status.to_string(),
        }
    }

    /// 1 行を `step_key|scope_ref|state|source|due_date|overdue` にする。
    fn line(row: &StepRow) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}",
            row.step_key,
            row.scope_ref,
            row.state,
            row.source,
            row.due_date.as_deref().unwrap_or(""),
            row.overdue
        )
    }

    #[test]
    fn 見る日の終わりは日本時間の翌日0時() {
        assert_eq!(end_of_day_utc("2027-01-21"), "2027-01-21T15:00:00Z");
        assert_eq!(end_of_day_utc("2027-12-31"), "2027-12-31T15:00:00Z");
    }

    #[test]
    fn 業務日の形() {
        assert_eq!(parse_business_date("2027-01-27"), Some(date("2027-01-27")));
        assert_eq!(parse_business_date("2027-1-27"), None);
        assert_eq!(parse_business_date("2027-02-30"), None);
        assert_eq!(parse_business_date("2027-01-27T00:00:00Z"), None);
        assert_eq!(parse_business_date(""), None);
    }

    #[test]
    fn 契約開始日の値は先頭10文字だけ見る() {
        assert_eq!(
            contract_start_of(Some("2027-01-18")),
            Some(date("2027-01-18"))
        );
        assert_eq!(
            contract_start_of(Some("2027-01-18T00:00:00Z")),
            Some(date("2027-01-18"))
        );
        assert_eq!(contract_start_of(Some("2027/01/18")), None);
        assert_eq!(contract_start_of(Some("2027-02-30")), None);
        assert_eq!(contract_start_of(Some("2027-1-18")), None);
        assert_eq!(contract_start_of(Some("")), None);
        assert_eq!(contract_start_of(Some("あいうえおかきくけこ")), None);
        assert_eq!(contract_start_of(None), None);
    }

    #[test]
    fn 週の行は月曜から() {
        assert_eq!(monday_of(date("2027-01-18")), date("2027-01-18"));
        assert_eq!(monday_of(date("2027-01-21")), date("2027-01-18"));
        assert_eq!(monday_of(date("2027-01-17")), date("2027-01-11"));
        assert_eq!(monday_of(date("2027-01-19")), date("2027-01-18"));
    }

    #[test]
    fn 期限は起点に暦の日数を足す() {
        assert_eq!(
            due_of(Some(date("2027-01-13")), Some(3)),
            Some(date("2027-01-16"))
        );
        assert_eq!(
            due_of(Some(date("2027-01-20")), Some(-1)),
            Some(date("2027-01-19"))
        );
        assert_eq!(
            due_of(Some(date("2027-01-31")), Some(1)),
            Some(date("2027-02-01"))
        );
        assert_eq!(due_of(None, Some(3)), None);
        assert_eq!(due_of(Some(date("2027-01-13")), None), None);
        // 極端な日数は panic せず、計算できなければ期限なし。
        assert_eq!(due_of(Some(date("2027-01-13")), Some(i64::MAX)), None);
    }

    #[test]
    fn 証拠の形() {
        assert!(check_evidence("none", None).is_ok());
        assert!(check_evidence("none", Some("https://example.invalid/")).is_err());
        assert!(check_evidence("url", Some("https://example.invalid/call")).is_ok());
        assert!(check_evidence("url", Some("http://example.invalid/")).is_err());
        assert!(check_evidence("url", Some("")).is_err());
        assert!(check_evidence("url", None).is_err());
        assert!(check_evidence("hubspot_id", Some("12345")).is_ok());
        assert!(check_evidence("hubspot_id", Some("12a")).is_err());
        assert!(check_evidence("hubspot_id", Some("")).is_err());
        assert!(check_evidence("hubspot_id", None).is_err());
        assert!(check_evidence("xyz", None).is_err());
    }

    #[test]
    fn 一覧に出すmtgは実施日が見る日以前か予定があるもの() {
        let held = meeting(1, "kickoff", None, Some("2027-01-20"));
        let scheduled = meeting(2, "regular", Some("2027-01-25T05:00:00Z"), None);
        let future = meeting(3, "regular", None, Some("2027-02-17"));
        let none = meeting(4, "regular", None, None);
        assert!(is_listed(&held, date("2027-01-21")));
        assert!(!is_listed(&held, date("2027-01-19")));
        assert!(is_listed(&scheduled, date("2027-01-21")));
        assert!(!is_listed(&future, date("2027-01-21")));
        assert!(is_listed(&future, date("2027-02-17")));
        assert!(!is_listed(&none, date("2027-02-17")));
    }

    #[test]
    fn 予定の業務日は日本時間() {
        // 2027-01-19T20:00:00Z は日本時間 2027-01-20。
        let planned = meeting(1, "kickoff", Some("2027-01-19T20:00:00Z"), None);
        assert_eq!(planned.scheduled_date(), Some(date("2027-01-20")));
        // 形が違う予定は起点なし（エラーにしない）。
        let broken = meeting(2, "kickoff", Some("2027-01-19 20:00"), None);
        assert_eq!(broken.scheduled_date(), None);
        assert_eq!(meeting(3, "kickoff", None, None).scheduled_date(), None);
    }

    #[test]
    fn 初回mtgの起点は実施日のいちばん早いもの_無ければ設定で代える() {
        let as_of = date("2027-01-21");
        let with_kickoff = data(
            vec![
                meeting(1, "regular", None, Some("2027-01-15")),
                meeting(2, "kickoff", None, Some("2027-01-20")),
                meeting(3, "kickoff", None, Some("2027-02-17")),
            ],
            Some("2027-01-18"),
        );
        // 実施済みの初回 MTG があれば、代わりの起点は使わない。
        assert_eq!(
            kickoff_held_origin(as_of, KickoffFallback::None, &with_kickoff),
            Some(date("2027-01-20"))
        );
        assert_eq!(
            kickoff_held_origin(as_of, KickoffFallback::ContractStart, &with_kickoff),
            Some(date("2027-01-20"))
        );

        // 初回 MTG の実施が無い（見る日より後だけ）。
        let no_kickoff = data(
            vec![meeting(3, "kickoff", None, Some("2027-02-17"))],
            Some("2027-01-18"),
        );
        assert_eq!(
            kickoff_held_origin(as_of, KickoffFallback::None, &no_kickoff),
            None
        );
        assert_eq!(
            kickoff_held_origin(as_of, KickoffFallback::ContractStart, &no_kickoff),
            Some(date("2027-01-18"))
        );
        // 契約開始日が見る日より後なら、代わりの起点も使わない。
        let later = data(vec![], Some("2027-01-25"));
        assert_eq!(
            kickoff_held_origin(as_of, KickoffFallback::ContractStart, &later),
            None
        );
        // 契約開始日が無ければ、代える設定でも起点なし。
        assert_eq!(
            kickoff_held_origin(as_of, KickoffFallback::ContractStart, &data(vec![], None)),
            None
        );
    }

    #[test]
    fn 週の行は起点の週から見る日の週まで() {
        let as_of = date("2027-02-17");
        assert_eq!(
            week_mondays(Some(date("2027-01-20")), as_of),
            vec![
                date("2027-01-18"),
                date("2027-01-25"),
                date("2027-02-01"),
                date("2027-02-08"),
                date("2027-02-15"),
            ]
        );
        // 同じ週なら 1 つ。
        assert_eq!(
            week_mondays(Some(date("2027-01-20")), date("2027-01-21")),
            vec![date("2027-01-18")]
        );
        // 起点が無ければ出さない。起点が見る日より後なら出さない。
        assert!(week_mondays(None, as_of).is_empty());
        assert!(week_mondays(Some(date("2027-02-18")), as_of).is_empty());
    }

    #[test]
    fn 行の組み立ては事実が人の記録より優先する() {
        let as_of = date("2027-01-21");
        let mut data = data(
            vec![
                meeting(2, "kickoff", None, Some("2027-01-20")),
                meeting(3, "regular", None, Some("2027-01-21")),
            ],
            Some("2027-01-18"),
        );
        data.assigned = false;
        data.preps = vec![
            prep(Some(2), "mtg_deck", "ready"),
            // MTG に付いていない準備は、どの MTG の段階にも数える。
            prep(None, "job_draft", "used"),
            prep(Some(3), "job_draft", "drafting"),
        ];
        data.marks.insert(
            ("minutes".to_string(), "2".to_string()),
            "skipped".to_string(),
        );
        data.marks.insert(
            ("followups".to_string(), "2".to_string()),
            "skipped".to_string(),
        );
        let mut held = meeting(2, "kickoff", None, Some("2027-01-20"));
        held.followup_issued = true;
        data.meetings[0] = held;

        let defs = vec![
            def(
                "assigned",
                "engagement",
                None,
                "received",
                Some(2),
                "assigned",
                None,
            ),
            def(
                "prep_deck",
                "meeting",
                None,
                "meeting",
                Some(-1),
                "prep_ready",
                Some("mtg_deck"),
            ),
            def(
                "prep_job_draft",
                "meeting",
                Some("kickoff"),
                "meeting",
                Some(-1),
                "prep_ready",
                Some("job_draft"),
            ),
            def(
                "minutes",
                "meeting",
                None,
                "meeting_held",
                Some(1),
                "minutes_confirmed",
                None,
            ),
            def(
                "followups",
                "meeting",
                None,
                "meeting_held",
                Some(1),
                "followup_issued",
                None,
            ),
            def("weekly_review", "week", None, "week", Some(4), "none", None),
        ];

        let rows: Vec<String> = build_rows(as_of, KickoffFallback::None, &defs, &data)
            .iter()
            .map(line)
            .collect();
        assert_eq!(
            rows,
            vec![
                // 事実が無いので todo（担当はいない）。期限は過ぎている。
                "assigned||todo|none|2027-01-15|true",
                // 定義の順 → MTG の id の順。資料は初回 MTG に付いている。
                "prep_deck|2|done|auto|2027-01-19|false",
                "prep_deck|3|todo|none|2027-01-20|true",
                // kickoff だけの段階は定期 MTG には出ない。MTG に付いていない初稿は数える。
                "prep_job_draft|2|done|auto|2027-01-19|false",
                // 事実が無い自動の段階は、人の記録（skipped）が出る。
                "minutes|2|skipped|manual|2027-01-21|false",
                "minutes|3|todo|none|2027-01-22|false",
                // 事実がある自動の段階は、skipped を付けても done・auto のまま。
                "followups|2|done|auto|2027-01-21|false",
                "followups|3|todo|none|2027-01-22|false",
                // 週は初回 MTG の週（01-18）から。
                "weekly_review|2027-01-18|todo|none|2027-01-22|false",
            ]
        );
    }
}
