//! ステージの記録・役割の履歴・項目の履歴から、商流の出来事（`ops_funnel_events`）を作る。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL04-funnel-derivation-and-call-matching.md`
//! 設計: `docs/architecture/rikurozi-ops-data-foundation.md` §3.4・§6.1〜§6.6
//!
//! どのステージを何にするかはコードに書かず、`ops_stage_event_map` の行（版）で持つ。
//! 構成:
//! - 純粋な計算（決まりの行が当たるか・`source_event_key`・区分の変換・候補を 1 件にまとめる）:
//!   DB を使わない。単体テストで確かめる。
//! - DB への読み書き: 1 トランザクション。同じ版の出来事を全部消してから作り直す（何度流しても同じ結果）。
//!
//! エラーに、入力の本文や個人情報は出さない（出すのは版の番号だけ）。

use anyhow::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use std::collections::{BTreeMap, HashMap, HashSet};

use super::time;

/// 設定 `funnel.bulk_contact_min_per_minute` のキー（RL18）。
const KEY_BULK_CONTACT: &str = "funnel.bulk_contact_min_per_minute";

/// 一斉の更新とみなす 1 分の記録数（`YYYY-MM-DDTHH:MM` の先頭 16 文字）。
const BULK_MINUTE_LEN: usize = 16;

/// 設定 `funnel.meeting_held_count` のキー（RL39）。
const KEY_MEETING_HELD_COUNT: &str = "funnel.meeting_held_count";

/// 設定 `funnel.skip_created_stage` のキー（RL39）。
const KEY_SKIP_CREATED_STAGE: &str = "funnel.skip_created_stage";

/// 作成時の記録とみなす、取引の作成時刻からの秒数（RL39。設計役の案）。
///
/// 取引の最初のステージの記録の入った時刻が、作成時刻からこの秒数以内なら作成時の記録とする。
const CREATED_STAGE_TOLERANCE_SECONDS: i64 = 60;

/// 商談の数え方（設定 `funnel.meeting_held_count`。RL39）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeetingHeldCount {
    /// 商談の段の外から入った記録だけ。同じ取引の同じ月（日本時間）は 1 件（`entry_month`）。
    EntryMonth,
    /// 決まりの表の `once_per` のまま（`rule`。RL04 の作り）。
    Rule,
}

/// 出来事の種類（`ops_funnel_events.event_type` の CHECK と同じ。名前の順）。
const EVENT_TYPES: [&str; 7] = [
    "appointment",
    "appointment_cancelled",
    "contact",
    "lost",
    "meeting_held",
    "won",
    "yomi",
];

/// 作った出来事の件数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeriveSummary {
    /// 作った出来事の数。
    pub created: i64,
    /// event_type ごとの数（名前の順。作らなかった種類も 0 で入れる）。
    pub by_event_type: BTreeMap<String, i64>,
}

impl DeriveSummary {
    /// 何も作っていない状態（7 種類すべて 0 件）。
    fn empty() -> Self {
        Self {
            created: 0,
            by_event_type: EVENT_TYPES
                .iter()
                .map(|event_type| ((*event_type).to_string(), 0))
                .collect(),
        }
    }
}

/// 決まりの表（`ops_stage_event_map`）の 1 行。
#[derive(Debug, Clone)]
struct Rule {
    pipeline: String,
    stage: Option<String>,
    from_pipeline: Option<String>,
    event_type: String,
    decision_level: Option<String>,
    agreed: Option<i64>,
    detail: Option<String>,
    credit_role: String,
    credit_date_property: Option<String>,
    once_per: String,
}

/// ステージの記録（`ops_deal_stage_history`）の 1 行。
#[derive(Debug, Clone)]
struct StageRecord {
    pipeline: String,
    stage: String,
    entered_at: String,
}

/// 出来事の候補（作る前に、同じキーのものを 1 件にまとめる）。
#[derive(Debug, Clone)]
struct Candidate {
    source_event_key: String,
    deal_id: i64,
    event_type: String,
    occurred_at: String,
    occurred_date: String,
    /// 決まりの行の値。`from_property` は入れる前に商談属性から決める。
    decision_level: Option<String>,
    agreed: Option<i64>,
    detail: Option<String>,
    credit_role: String,
    credit_date_property: Option<String>,
    /// ステージの記録からの候補か（項目の履歴 `bpo_51` からの接触より優先する）。
    from_stage: bool,
}

// ---------------------------------------------------------------------------
// 公開する関数
// ---------------------------------------------------------------------------

/// 取引のステージの記録・役割の履歴・項目の履歴から、その版の出来事を作る。
///
/// - `ops_stage_event_map` にその版の行が 1 つも無ければエラーで、何も消さない。
/// - 同じ版の `derive:v{rule_version}:` で始まる出来事を全部消してから作り直す。
///   ほかのキーの出来事（手で入れたもの・ほかの版）には触らない。
/// - 接触の項目（`bpo_51`）が同じ 1 分に設定の件数以上まとめて `true` になった記録からは
///   接触を作らない（RL18。設定 `funnel.bulk_contact_min_per_minute`）。設定の行が無い・
///   0 以上の整数でないときはエラーで、何も変えない。ステージから作る接触は外さない。
/// - 商談は設定 `funnel.meeting_held_count` が `entry_month` なら、商談の段の外から入った記録だけを
///   数え、同じ取引の同じ月（日本時間）は 1 件にする（RL39。`rule` なら決まりの表の `once_per` のまま）。
/// - 設定 `funnel.skip_created_stage` の種類は、作成時の記録（取引の最初の記録で、作成時刻から
///   60 秒以内）から作らない（RL39）。どちらの設定も、行が無い・形が違うときはエラーで何も変えない。
pub fn derive_funnel_events(conn: &mut Connection, rule_version: i64) -> Result<DeriveSummary> {
    let tx = conn.transaction()?;

    // 消す前に、決まりの行があるかを確かめる（無ければ何も消さない）。
    let rules = load_rules(&tx, rule_version)?;
    if rules.is_empty() {
        bail!("決まりの表に版 {rule_version} の行がありません");
    }

    // 設定は、候補を集める前に読む（壊れていれば何も変えない）。
    let bulk_min = bulk_contact_min_per_minute_setting(&tx)?;
    let bulk_minutes = load_bulk_minutes(&tx, bulk_min)?;
    let counting = Counting {
        meeting_held: meeting_held_count_setting(&tx)?,
        skip_created: skip_created_stage_setting(&tx)?,
    };

    let events = choose_events(collect_candidates(
        &tx,
        &rules,
        rule_version,
        &bulk_minutes,
        &counting,
    )?);

    let prefix = format!("derive:v{rule_version}:");
    tx.prepare_cached(
        "DELETE FROM ops_funnel_events
          WHERE substr(source_event_key, 1, length(?1)) = ?1",
    )?
    .execute(params![prefix])?;

    let mut summary = DeriveSummary::empty();
    let mut insert = tx.prepare_cached(
        "INSERT INTO ops_funnel_events
           (deal_id, member_id, event_type, occurred_at, occurred_date,
            decision_level, agreed, detail, source, source_event_key)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'hubspot', ?9)",
    )?;
    for event in events {
        let decision_level = match event.decision_level.as_deref() {
            Some("from_property") => {
                let value = property_at(&tx, event.deal_id, "shoudanzokusei", &event.occurred_at)?;
                decision_level_of(value.as_deref()).map(str::to_string)
            }
            other => other.map(str::to_string),
        };
        let member_id = credit_member(&tx, &event)?;

        insert.execute(params![
            event.deal_id,
            member_id,
            event.event_type,
            event.occurred_at,
            event.occurred_date,
            decision_level,
            event.agreed,
            event.detail,
            event.source_event_key
        ])?;
        summary.created += 1;
        *summary.by_event_type.entry(event.event_type).or_insert(0) += 1;
    }
    drop(insert);

    tx.commit()?;
    Ok(summary)
}

/// `ops_settings` の `funnel.rule_version`（集計に使う出来事の版）。
///
/// 無い・形が違う（1 以上の整数でない）ときはエラー。
pub fn rule_version_setting(conn: &Connection) -> Result<i64> {
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM ops_settings WHERE key = 'funnel.rule_version'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let version = value
        .as_deref()
        .filter(|text| is_rule_version(text))
        .and_then(|text| text.parse::<i64>().ok());
    match version {
        Some(version) if version >= 1 => Ok(version),
        _ => bail!(
            "設定 funnel.rule_version が無い、または形が違います（1 以上の整数で指定してください）"
        ),
    }
}

/// `funnel.rule_version` の形（1 以上の整数。先頭 0 なし）か。ビュー（SQL）の条件と同じ。
fn is_rule_version(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) && !value.starts_with('0')
}

/// 設定 `funnel.bulk_contact_min_per_minute`（0 以上の整数）。無い・形が違うときはエラー。
///
/// 値はエラー文に出さない（設定のキーと理由だけ）。`0` は「外さない」。
pub fn bulk_contact_min_per_minute_setting(conn: &Connection) -> Result<i64> {
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM ops_settings WHERE key = ?1",
            params![KEY_BULK_CONTACT],
            |row| row.get(0),
        )
        .optional()?;
    match value.as_deref().and_then(parse_zero_or_more_integer) {
        Some(min) => Ok(min),
        None => bail!(
            "設定 {KEY_BULK_CONTACT} が無い、または形が違います（0 以上の整数で指定してください）"
        ),
    }
}

/// 設定 `funnel.meeting_held_count`（`entry_month` か `rule`）。無い・形が違うときはエラー。
pub fn meeting_held_count_setting(conn: &Connection) -> Result<MeetingHeldCount> {
    match read_setting(conn, KEY_MEETING_HELD_COUNT)?.as_deref() {
        Some("entry_month") => Ok(MeetingHeldCount::EntryMonth),
        Some("rule") => Ok(MeetingHeldCount::Rule),
        _ => bail!(
            "設定 {KEY_MEETING_HELD_COUNT} が無い、または形が違います（entry_month か rule で指定してください）"
        ),
    }
}

/// 設定 `funnel.skip_created_stage`（出来事の種類のカンマ区切り。空なら外さない）。
///
/// 無い・知らない種類があるときはエラー（値はエラー文に出さない）。
pub fn skip_created_stage_setting(conn: &Connection) -> Result<HashSet<String>> {
    let Some(value) = read_setting(conn, KEY_SKIP_CREATED_STAGE)? else {
        bail!("設定 {KEY_SKIP_CREATED_STAGE} がありません");
    };
    match parse_event_type_list(&value) {
        Some(types) => Ok(types),
        None => bail!(
            "設定 {KEY_SKIP_CREATED_STAGE} の形が違います（出来事の種類をカンマで区切って指定してください）"
        ),
    }
}

/// 設定の値（行が無ければ `None`）。
fn read_setting(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT value FROM ops_settings WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()?)
}

/// 出来事の種類のカンマ区切り（前後の半角の空白は除く。空なら空の集まり）。
///
/// 知らない種類・空の要素（`a,,b`）があれば `None`。
fn parse_event_type_list(value: &str) -> Option<HashSet<String>> {
    let mut types = HashSet::new();
    if value.trim().is_empty() {
        return Some(types);
    }
    for part in value.split(',') {
        let part = part.trim();
        if !EVENT_TYPES.contains(&part) {
            return None;
        }
        types.insert(part.to_string());
    }
    Some(types)
}

/// 0 以上の整数（数字だけ。`+5` や `-0` は受け付けない）か。
fn parse_zero_or_more_integer(value: &str) -> Option<i64> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

// ---------------------------------------------------------------------------
// 純粋な計算（DB を使わない）
// ---------------------------------------------------------------------------

/// 決まりの行が、ステージの記録に当たるか。
///
/// - `stage` が NULL の行は、パイプラインだけで当たる。
/// - `from_pipeline` がある行は、その取引の直前の記録のパイプラインが一致するときだけ当たる。
fn rule_matches(rule: &Rule, record: &StageRecord, previous_pipeline: Option<&str>) -> bool {
    if rule.pipeline != record.pipeline {
        return false;
    }
    if let Some(stage) = &rule.stage {
        if stage != &record.stage {
            return false;
        }
    }
    match &rule.from_pipeline {
        Some(from) => previous_pipeline == Some(from.as_str()),
        None => true,
    }
}

/// `source_event_key`（`derive:v{版}:{event_type}:{取引の hubspot_deal_id}:{区切り}`）。
///
/// 区切りは `once_per` が `deal_day` なら業務日、`deal` なら `-`、`deal_detail` なら detail、
/// `deal_month` なら業務日の月（`YYYY-MM`。RL39 の商談の数え方。決まりの表には書かない値）。
fn source_event_key(
    rule_version: i64,
    event_type: &str,
    deal_key: &str,
    once_per: &str,
    occurred_date: &str,
    detail: Option<&str>,
) -> String {
    let separator = match once_per {
        "deal_day" => occurred_date,
        "deal_month" => occurred_date.get(..7).unwrap_or(occurred_date),
        "deal_detail" => detail.unwrap_or(""),
        _ => "-",
    };
    format!("derive:v{rule_version}:{event_type}:{deal_key}:{separator}")
}

/// 取引のキー（`source_event_key` に入れる）。
///
/// 質問: HubSpot の ID が無い取引（`hubspot_deal_id` が NULL）のキーは仕様書に無い。
/// 出来事を落とさないよう主キーで代用した（`deal:{deal_id}`）。実データでは取り込みの取引に
/// 必ず HubSpot の ID が入るので、この代用は起こらない想定。
fn deal_key(deal_id: i64, hubspot_deal_id: Option<&str>) -> String {
    match hubspot_deal_id {
        Some(id) => id.to_string(),
        None => format!("deal:{deal_id}"),
    }
}

/// 商談属性 `shoudanzokusei` の値 → 区分。それ以外・無しは NULL。
fn decision_level_of(value: Option<&str>) -> Option<&'static str> {
    match value {
        Some("担当者商談") => Some("person"),
        Some("決定者商談") => Some("decider"),
        Some("決裁者商談") => Some("approver"),
        _ => None,
    }
}

/// 取得日の値 → 日本時間の日付。`YYYY-MM-DD` はそのまま、時刻つきは `time::jst_date`。
///
/// 読めない（空・形が違う・無効な日付）ときは `None`。
fn credit_date(value: Option<&str>) -> Option<String> {
    let value = value?;
    if is_date_shape(value) && chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok() {
        return Some(value.to_string());
    }
    time::jst_date(value).ok()
}

/// `YYYY-MM-DD` の桁と区切り（10 バイト）か。
fn is_date_shape(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10 {
        return false;
    }
    let digits = [0, 1, 2, 3, 5, 6, 8, 9];
    digits.iter().all(|&i| bytes[i].is_ascii_digit()) && bytes[4] == b'-' && bytes[7] == b'-'
}

/// 作成時の記録か（RL39）。取引の最初の記録で、入った時刻が作成時刻から
/// `CREATED_STAGE_TOLERANCE_SECONDS` 秒以内（前後どちらも）のもの。
///
/// 時刻の形が違うときは作成時の記録とみなさない（外さない）。
fn is_created_stage(index: usize, entered_at: &str, created_at: &str) -> bool {
    if index != 0 {
        return false;
    }
    match (time::parse_utc(entered_at), time::parse_utc(created_at)) {
        (Ok(entered), Ok(created)) => {
            (entered - created).num_seconds().abs() <= CREATED_STAGE_TOLERANCE_SECONDS
        }
        _ => false,
    }
}

/// 記録が、決まりのうち `event_type` の行のどれかに当たるか。
fn matches_event_type(
    rules: &[Rule],
    event_type: &str,
    record: &StageRecord,
    previous_pipeline: Option<&str>,
) -> bool {
    rules
        .iter()
        .any(|rule| rule.event_type == event_type && rule_matches(rule, record, previous_pipeline))
}

/// 失注の行き先から、失注の元のパイプラインへ戻った移りか（RL39b）。
///
/// 決まりの表の `lost` の行（行き先 `pipeline`・元 `from_pipeline`）を逆向きに辿る。
/// 版 1 では 商談済リード・新 商談実施済リード → 商談パイプライン。
/// 行き先どうし（商談済リード → 新 商談実施済リード）の移りは当たらない。
fn returns_from_lost(rules: &[Rule], previous: &StageRecord, record: &StageRecord) -> bool {
    rules.iter().any(|rule| {
        rule.event_type == "lost"
            && rule.pipeline == previous.pipeline
            && rule.from_pipeline.as_deref() == Some(record.pipeline.as_str())
    })
}

/// 同じ月か（`YYYY-MM`）。
fn same_month(date: &str, other: &str) -> bool {
    match (date.get(..7), other.get(..7)) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

/// 同じ `source_event_key` の候補どうしで、新しい方を残すか。
///
/// - ステージの記録からの候補を、項目の履歴からの候補より優先する。
/// - 同じ種類の候補どうしでは、いちばん早い時刻のものを残す（同じ時刻なら先に来た方）。
fn prefers(new: &Candidate, current: &Candidate) -> bool {
    if new.from_stage != current.from_stage {
        return new.from_stage;
    }
    new.occurred_at < current.occurred_at
}

/// 同じ `source_event_key` の候補を 1 件にまとめ、時刻の順に並べる。
fn choose_events(candidates: Vec<Candidate>) -> Vec<Candidate> {
    let mut chosen: HashMap<String, Candidate> = HashMap::new();
    for candidate in candidates {
        match chosen.get_mut(&candidate.source_event_key) {
            Some(current) => {
                if prefers(&candidate, current) {
                    *current = candidate;
                }
            }
            None => {
                chosen.insert(candidate.source_event_key.clone(), candidate);
            }
        }
    }
    let mut events: Vec<Candidate> = chosen.into_values().collect();
    events.sort_by(|left, right| {
        left.occurred_at
            .cmp(&right.occurred_at)
            .then_with(|| left.source_event_key.cmp(&right.source_event_key))
    });
    events
}

// ---------------------------------------------------------------------------
// DB への読み書き
// ---------------------------------------------------------------------------

fn load_rules(tx: &Transaction, rule_version: i64) -> Result<Vec<Rule>> {
    let mut stmt = tx.prepare_cached(
        "SELECT pipeline, stage, from_pipeline, event_type, decision_level, agreed, detail,
                credit_role, credit_date_property, once_per
           FROM ops_stage_event_map
          WHERE rule_version = ?1
          ORDER BY rowid",
    )?;
    let rows = stmt.query_map(params![rule_version], |row| {
        Ok(Rule {
            pipeline: row.get(0)?,
            stage: row.get(1)?,
            from_pipeline: row.get(2)?,
            event_type: row.get(3)?,
            decision_level: row.get(4)?,
            agreed: row.get(5)?,
            detail: row.get(6)?,
            credit_role: row.get(7)?,
            credit_date_property: row.get(8)?,
            once_per: row.get(9)?,
        })
    })?;
    let mut rules = Vec::new();
    for row in rows {
        rules.push(row?);
    }
    Ok(rules)
}

/// 出来事を作る取引（計上の取引は除く。設計 §6.4）。`ops_deal_links` の `accounting` の `to` 側。
///
/// 返すのは (主キー, HubSpot の ID, 作成時刻)。
fn load_deals(tx: &Transaction) -> Result<Vec<(i64, Option<String>, String)>> {
    let mut stmt = tx.prepare_cached(
        "SELECT d.deal_id, d.hubspot_deal_id, d.created_at
           FROM ops_deals d
          WHERE NOT EXISTS (
            SELECT 1 FROM ops_deal_links l
             WHERE l.to_deal_id = d.deal_id AND l.link_type = 'accounting'
          )
          ORDER BY d.deal_id",
    )?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    let mut deals = Vec::new();
    for row in rows {
        deals.push(row?);
    }
    Ok(deals)
}

/// 取引のステージの記録（`entered_at` の順。同じ時刻はステージ ID の文字列順）。
fn load_stage_history(tx: &Transaction, deal_id: i64) -> Result<Vec<StageRecord>> {
    let mut stmt = tx.prepare_cached(
        "SELECT pipeline, stage, entered_at
           FROM ops_deal_stage_history
          WHERE deal_id = ?1
          ORDER BY entered_at, stage",
    )?;
    let rows = stmt.query_map(params![deal_id], |row| {
        Ok(StageRecord {
            pipeline: row.get(0)?,
            stage: row.get(1)?,
            entered_at: row.get(2)?,
        })
    })?;
    let mut records = Vec::new();
    for row in rows {
        records.push(row?);
    }
    Ok(records)
}

/// 項目の履歴 `bpo_51` が `true` になった記録の時刻（設計 §6.2）。
///
/// `bulk_minutes` にある 1 分（`changed_at` の先頭 16 文字）の記録は除く（RL18: 一斉の更新）。
fn load_contact_marks(
    tx: &Transaction,
    deal_id: i64,
    bulk_minutes: &HashSet<String>,
) -> Result<Vec<String>> {
    let mut stmt = tx.prepare_cached(
        "SELECT changed_at
           FROM ops_deal_property_history
          WHERE deal_id = ?1 AND name = 'bpo_51' AND value = 'true'
          ORDER BY changed_at",
    )?;
    let rows = stmt.query_map(params![deal_id], |row| row.get::<_, String>(0))?;
    let mut marks = Vec::new();
    for changed_at in rows {
        let changed_at = changed_at?;
        if bulk_minutes.contains(&minute_of(&changed_at)) {
            continue;
        }
        marks.push(changed_at);
    }
    Ok(marks)
}

/// 時刻の 1 分（`YYYY-MM-DDTHH:MM`）。SQL の `substr(changed_at, 1, 16)` と同じ（文字数で数える）。
fn minute_of(changed_at: &str) -> String {
    changed_at.chars().take(BULK_MINUTE_LEN).collect()
}

/// 一斉の更新とみなす 1 分の集まり（`bpo_51` が `true` になった記録が 1 分に `min` 件以上）。
///
/// `min` が 0 以下なら何も外さない。1 回の SQL で読む。
fn load_bulk_minutes(tx: &Transaction, min: i64) -> Result<HashSet<String>> {
    if min <= 0 {
        return Ok(HashSet::new());
    }
    let mut stmt = tx.prepare_cached(
        "SELECT substr(changed_at, 1, 16)
           FROM ops_deal_property_history
          WHERE name = 'bpo_51' AND value = 'true'
          GROUP BY substr(changed_at, 1, 16)
         HAVING COUNT(*) >= ?1",
    )?;
    let rows = stmt.query_map(params![min], |row| row.get::<_, String>(0))?;
    let mut minutes = HashSet::new();
    for minute in rows {
        minutes.insert(minute?);
    }
    Ok(minutes)
}

/// 商談・作成時の記録の数え方の設定（RL39）。
struct Counting {
    meeting_held: MeetingHeldCount,
    /// 作成時の記録から作らない出来事の種類。
    skip_created: HashSet<String>,
}

/// 出来事の候補を集める（まだ DB には書かない）。
fn collect_candidates(
    tx: &Transaction,
    rules: &[Rule],
    rule_version: i64,
    bulk_minutes: &HashSet<String>,
    counting: &Counting,
) -> Result<Vec<Candidate>> {
    let mut candidates = Vec::new();
    for (deal_id, hubspot_deal_id, created_at) in load_deals(tx)? {
        let key = deal_key(deal_id, hubspot_deal_id.as_deref());

        // ステージの記録ごとに、当たる決まりの行の数だけ候補を作る。
        let records = load_stage_history(tx, deal_id)?;
        for (index, record) in records.iter().enumerate() {
            let previous = index.checked_sub(1).map(|i| records[i].pipeline.as_str());
            let occurred_date = time::jst_date(&record.entered_at)?;
            let created_stage = is_created_stage(index, &record.entered_at, &created_at);
            // 前の記録が商談の決まりに当たるか（RL39: 商談は段の外から入った記録だけ）。
            // ただし失注の行き先（商談済リードなど）から、失注の元のパイプラインへ戻った記録は
            // 段の外から入り直したとみなす（2026-12-21 オーナー決定: アポを通らずに戻った再商談も数える）。
            let previous_in_meeting = index.checked_sub(1).is_some_and(|i| {
                let before = i.checked_sub(1).map(|j| records[j].pipeline.as_str());
                matches_event_type(rules, "meeting_held", &records[i], before)
                    && !returns_from_lost(rules, &records[i], record)
            });
            for rule in rules {
                if !rule_matches(rule, record, previous) {
                    continue;
                }
                // 作成時の記録からは、設定の種類の出来事を作らない（RL39）。
                if created_stage && counting.skip_created.contains(&rule.event_type) {
                    continue;
                }
                let mut once_per = rule.once_per.as_str();
                if rule.event_type == "meeting_held"
                    && counting.meeting_held == MeetingHeldCount::EntryMonth
                {
                    // 商談の段の中の進み（ヨミ → 受注など）は再商談に数えない。
                    if previous_in_meeting {
                        continue;
                    }
                    once_per = "deal_month";
                }
                candidates.push(Candidate {
                    source_event_key: source_event_key(
                        rule_version,
                        &rule.event_type,
                        &key,
                        once_per,
                        &occurred_date,
                        rule.detail.as_deref(),
                    ),
                    deal_id,
                    event_type: rule.event_type.clone(),
                    occurred_at: record.entered_at.clone(),
                    occurred_date: occurred_date.clone(),
                    decision_level: rule.decision_level.clone(),
                    agreed: rule.agreed,
                    detail: rule.detail.clone(),
                    credit_role: rule.credit_role.clone(),
                    credit_date_property: rule.credit_date_property.clone(),
                    from_stage: true,
                });
            }
        }

        // 接触はステージのほかに、項目の履歴 `bpo_51` が `true` になった記録からも作る。
        // ステージからの接触と同じ取引・同じ日なら作らない（`choose_events` がステージの候補を残す）。
        // 一斉の更新（同じ 1 分に設定の件数以上の記録）は除く。
        for changed_at in load_contact_marks(tx, deal_id, bulk_minutes)? {
            let occurred_date = time::jst_date(&changed_at)?;
            candidates.push(Candidate {
                source_event_key: source_event_key(
                    rule_version,
                    "contact",
                    &key,
                    "deal_day",
                    &occurred_date,
                    None,
                ),
                deal_id,
                event_type: "contact".to_string(),
                occurred_at: changed_at,
                occurred_date,
                decision_level: None,
                agreed: None,
                detail: None,
                credit_role: "contact_recorder".to_string(),
                credit_date_property: None,
                from_stage: false,
            });
        }
    }
    Ok(candidates)
}

/// 項目の値。出来事の時刻以前で最新の変更履歴の値、無ければ今の値。
///
/// 履歴の行があって値が NULL のときは「空」（今の値には戻さない）。
fn property_at(tx: &Transaction, deal_id: i64, name: &str, at: &str) -> Result<Option<String>> {
    let history: Option<Option<String>> = tx
        .prepare_cached(
            "SELECT value FROM ops_deal_property_history
              WHERE deal_id = ?1 AND name = ?2 AND changed_at <= ?3
              ORDER BY changed_at DESC
              LIMIT 1",
        )?
        .query_row(params![deal_id, name, at], |row| row.get(0))
        .optional()?;
    match history {
        Some(value) => Ok(value),
        None => Ok(tx
            .prepare_cached(
                "SELECT value FROM ops_deal_properties WHERE deal_id = ?1 AND name = ?2",
            )?
            .query_row(params![deal_id, name], |row| row.get(0))
            .optional()?
            .flatten()),
    }
}

/// 取引の役割の、出来事の時刻以前で最新の行の状態。
enum RoleState {
    /// 行が無い。
    Missing,
    /// 最新の行が空（`member_id` も `external_owner_id` も NULL）。
    Empty,
    /// 対応表にある人。
    Member(String),
    /// 対応表に無い人（`external_owner_id` だけある）。
    Unmapped,
}

fn role_state(tx: &Transaction, deal_id: i64, role: &str, at: &str) -> Result<RoleState> {
    let row: Option<(Option<String>, Option<String>)> = tx
        .prepare_cached(
            "SELECT member_id, external_owner_id FROM ops_deal_roles
              WHERE deal_id = ?1 AND role = ?2 AND valid_from_at <= ?3
              ORDER BY valid_from_at DESC
              LIMIT 1",
        )?
        .query_row(params![deal_id, role, at], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()?;
    Ok(match row {
        None => RoleState::Missing,
        Some((None, None)) => RoleState::Empty,
        Some((Some(member), _)) => RoleState::Member(member),
        Some((None, Some(_))) => RoleState::Unmapped,
    })
}

/// 出来事の成果を持つ人。
///
/// - `credit_role` の役割の、出来事の時刻以前で最新の行の `member_id`。
/// - 行が無い、または最新の行が空なら、同じ決め方で `owner` を使う。`owner` も無ければ NULL。
/// - 対応表に無い人（`member_id` が NULL で `external_owner_id` だけある）は NULL のまま（推測しない）。
fn member_of_role(tx: &Transaction, deal_id: i64, role: &str, at: &str) -> Result<Option<String>> {
    match role_state(tx, deal_id, role, at)? {
        RoleState::Member(member) => Ok(Some(member)),
        RoleState::Unmapped => Ok(None),
        RoleState::Missing | RoleState::Empty => match role_state(tx, deal_id, "owner", at)? {
            RoleState::Member(member) => Ok(Some(member)),
            RoleState::Missing | RoleState::Empty | RoleState::Unmapped => Ok(None),
        },
    }
}

/// 接触の印が付いた後、接触入力者が入るのを待つ時間。
///
/// 印が付くと、HubSpot のワークフローが数秒後に接触入力者を入れる。印の時刻の値は、前に接触した人のまま。
const RECORDER_SETTLE: &str = "+10 minutes";

/// 接触の印から [`RECORDER_SETTLE`] の間に最初に入った接触入力者。入らなければ `None`（前と同じ人のときは記録が増えない）。
fn recorder_after(tx: &Transaction, deal_id: i64, at: &str) -> Result<Option<Option<String>>> {
    Ok(tx
        .prepare_cached(
            "SELECT member_id FROM ops_deal_roles
              WHERE deal_id = ?1 AND role = 'contact_recorder'
                AND valid_from_at > ?2
                AND julianday(valid_from_at) <= julianday(?2, ?3)
                AND (member_id IS NOT NULL OR external_owner_id IS NOT NULL)
              ORDER BY valid_from_at
              LIMIT 1",
        )?
        .query_row(params![deal_id, at, RECORDER_SETTLE], |row| row.get(0))
        .optional()?)
}

/// 出来事の成果を持つ人（取得日の月を見る行は、月が同じときだけ `credit_role` の人）。
///
/// 接触の印から作った接触は、印の後に入った接触入力者を先に見る。
fn credit_member(tx: &Transaction, event: &Candidate) -> Result<Option<String>> {
    if event.credit_role == "contact_recorder" && !event.from_stage {
        if let Some(member) = recorder_after(tx, event.deal_id, &event.occurred_at)? {
            return Ok(member);
        }
    }
    let role = match &event.credit_date_property {
        Some(name) => {
            let value = property_at(tx, event.deal_id, name, &event.occurred_at)?;
            let same = credit_date(value.as_deref())
                .map(|date| same_month(&date, &event.occurred_date))
                .unwrap_or(false);
            if same {
                event.credit_role.as_str()
            } else {
                "owner"
            }
        }
        None => event.credit_role.as_str(),
    };
    member_of_role(tx, event.deal_id, role, &event.occurred_at)
}
