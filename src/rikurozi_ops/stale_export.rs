//! ステータスの更新漏れの候補を書き出す（RL23。RL27 で直近の日数に絞る）。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL23-export-stale-deals.md`・`docs/rikurozi_ops/tasks/RL27-stale-recent-days.md`
//! 決定: `docs/architecture/rikurozi-ops-jan-mock-plan.md` §1.1（ユニット長・MGR に見せる「ステータスの更新の漏れの候補」）。
//!       候補の決まりと日数（`stale.meeting_grace_days`・`stale.no_date_days`）は設計役の案（オーナー未合意）。
//!       値の既定は `migrations/0017_stale_deals_export.sql` の設定の行（行を変えれば戻せる）。
//!       直近の日数で絞ること（`stale.recent_days`）は §5 の項目 23（2026-12-19 オーナー、仮）。
//!       どちらの日を見るかと、設定の組み合わせの検査は設計役の案（オーナー未合意）。
//!       値の既定は `migrations/0021_stale_recent_days.sql` の設定の行（行を変えれば戻せる）。
//!
//! - アポのステージに入ったまま、商談予定日を過ぎても商談実施・失注などへ動いていない取引を、
//!   取引の担当ごとに候補として出す。取引名・会社名は出さない（ID と数だけ。§5 の項目 5）。
//! - DB には書かない。書き出したファイルは手元にだけ置く（`data/rikurozi_ops/` の下。コミットしない）。
//! - DB を読む処理と、純粋な計算（候補の判定・並び・集計・CSV の 1 行）を分ける。

use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Duration, NaiveDate};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

use super::consumption::parse_day;
use super::db::sqlite_reason;
use super::derive;
use super::readonly::is_non_negative_integer;
use super::summary_export::csv_line;
use super::time;

/// 書き出した結果（CLI の出力に使う数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StaleExport {
    /// `stale_deals.csv` の行の数（見出しを除く）。
    pub deals: usize,
}

/// 書くファイルの名前。途中で失敗したときに、この 2 つを消す。
const FILE_NAMES: [&str; 2] = ["stale_deals.csv", "stale_summary.csv"];

/// 表計算で文字化けしないよう、ファイルの先頭に付ける BOM。
const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

const DEALS_HEADER: &str = "kind,deal_id,hubspot_deal_id,pipeline,stage,stage_entered_date,meeting_date,days_overdue,member_id,appointment_member_id";
const SUMMARY_HEADER: &str = "scope_type,scope_id,meeting_overdue,meeting_date_missing";

/// 設定 `stale.meeting_grace_days` のキー（[仮] の値。RL23）。
const KEY_MEETING_GRACE_DAYS: &str = "stale.meeting_grace_days";
/// 設定 `stale.no_date_days` のキー（[仮] の値。RL23）。
const KEY_NO_DATE_DAYS: &str = "stale.no_date_days";
/// 設定 `stale.recent_days` のキー（[仮] の値。RL27）。
const KEY_RECENT_DAYS: &str = "stale.recent_days";
/// 設定 `funnel.fs_exclude_contract_prefix` のキー（RL16。FS の数から外す契約種別の頭）。
const KEY_FS_EXCLUDE_CONTRACT_PREFIX: &str = "funnel.fs_exclude_contract_prefix";

/// 商談予定日の項目名（RL16 で取り込みの許可リストに足した）。
const PROPERTY_MEETING_DATE: &str = "scheduled_business_meeting_date";
/// 契約種別の項目名（RL16 と同じ）。
const PROPERTY_CONTRACT_TYPE: &str = "contract_type";

/// `stale_summary.csv` の `scope_type` の並びの順（`member` → `unit` → `department`）。
const SCOPE_TYPES: [&str; 3] = ["member", "unit", "department"];

/// 候補の種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// 商談予定日を過ぎても商談の結果が無い。
    MeetingOverdue,
    /// 商談予定日が無いまま、アポのステージに入って日数がたっている。
    MeetingDateMissing,
}

impl Kind {
    /// CSV の `kind` の値。
    fn as_str(self) -> &'static str {
        match self {
            Kind::MeetingOverdue => "meeting_overdue",
            Kind::MeetingDateMissing => "meeting_date_missing",
        }
    }

    /// 並びの順（`meeting_overdue` → `meeting_date_missing`）。
    fn rank(self) -> usize {
        match self {
            Kind::MeetingOverdue => 0,
            Kind::MeetingDateMissing => 1,
        }
    }
}

/// DB から読んだ、アポのステージにいる取引 1 件。
#[derive(Debug, Clone, PartialEq, Eq)]
struct DealRow {
    deal_id: i64,
    hubspot_deal_id: Option<String>,
    pipeline: String,
    stage: String,
    /// 今のステージに入った時刻（`ops_deal_stage_history.entered_at` の最大）。記録が無ければ `None`。
    entered_at: Option<String>,
    /// 商談予定日の項目の値（`ops_deal_properties.value`）。行が無ければ `None`。
    meeting_date_raw: Option<String>,
    /// 取引の担当（`ops_deal_roles` の `owner`）。無ければ `None`。
    member_id: Option<String>,
    /// 最新の `appointment` の出来事の人（`ops_funnel_events.member_id`）。無ければ `None`。
    appointment_member_id: Option<String>,
}

/// `stale_deals.csv` の 1 行。
#[derive(Debug, Clone, PartialEq, Eq)]
struct StaleRow {
    kind: Kind,
    deal_id: i64,
    hubspot_deal_id: String,
    pipeline: String,
    stage: String,
    /// 今のステージに入った業務日。記録が無ければ空。
    stage_entered_date: String,
    /// 商談予定日。無ければ空。
    meeting_date: String,
    days_overdue: i64,
    member_id: String,
    appointment_member_id: String,
}

/// `stale_summary.csv` の 1 行。
#[derive(Debug, Clone, PartialEq, Eq)]
struct SummaryRow {
    scope_type: String,
    /// 決まらないときは `None`（CSV では空。並びでは先頭）。
    scope_id: Option<String>,
    meeting_overdue: i64,
    meeting_date_missing: i64,
}

/// 候補の取引の人の、`as_of` の所属と部署。
#[derive(Debug, Clone, PartialEq, Eq)]
struct MemberScope {
    unit_id: Option<String>,
    /// ユニットの `department`、所属が無ければメンバーの `department`。どれも無ければ `None`。
    department: Option<String>,
}

/// ステータスの更新漏れの候補を、`out_dir` に 2 つの CSV として書き出す。
///
/// - `as_of` は `YYYY-MM-DD`（形が違えばエラー）。
/// - `out_dir` は無いか空のディレクトリ（何かあればエラーで、何も書かない）。
/// - DB には書かない。途中でエラーになったら、書きかけのファイルを消す。
/// - 2 つのファイルは UTF-8・見出しあり・カンマ区切り。先頭に BOM を付ける。
/// - 設定 `stale.recent_days` は `stale.meeting_grace_days` と `stale.no_date_days` より大きくないとエラー（RL27）。
pub fn export_stale(conn: &Connection, as_of: &str, out_dir: &Path) -> Result<StaleExport> {
    let as_of_day = parse_day(as_of)?;
    let as_of = as_of_day.format("%Y-%m-%d").to_string();

    // 出力先は何か書く前に確かめる（何かあればエラーで、何も書かない）。
    check_out_dir(out_dir)?;

    // 設定。行が無い・形が違えばエラー（ここで止まったら何も書かない）。
    let grace_days = read_non_negative_integer(conn, KEY_MEETING_GRACE_DAYS)?;
    let no_date_days = read_non_negative_integer(conn, KEY_NO_DATE_DAYS)?;
    let recent_days = read_non_negative_integer(conn, KEY_RECENT_DAYS)?;
    // 片方の種類の候補が必ず 0 件になる組み合わせは黙って通さない（RL27）。
    if recent_days <= grace_days || recent_days <= no_date_days {
        bail!("設定 {KEY_RECENT_DAYS} は {KEY_MEETING_GRACE_DAYS} と {KEY_NO_DATE_DAYS} より大きくしてください");
    }
    let rule_version = derive::rule_version_setting(conn)?;
    let exclude_prefix = read_contract_prefix(conn)?;

    // 読む（ここでエラーになっても、まだ何も書いていない）。
    let deals = read_deals(conn, &as_of, rule_version, &exclude_prefix)?;
    let mut rows = Vec::new();
    for deal in &deals {
        if let Some(row) = classify_deal(as_of_day, deal, grace_days, no_date_days, recent_days)? {
            rows.push(row);
        }
    }
    sort_stale_rows(&mut rows);
    let scopes = read_member_scopes(conn, &rows, &as_of)?;
    let summary = build_summary(&rows, &scopes);

    // 書く。途中で失敗したら、書きかけのファイルを消す（自分で作ったディレクトリも消す）。
    let created_dir = !out_dir.exists();
    if let Err(e) = write_all(out_dir, &rows, &summary) {
        for name in FILE_NAMES {
            let _ = fs::remove_file(out_dir.join(name));
        }
        if created_dir {
            let _ = fs::remove_dir(out_dir);
        }
        return Err(e);
    }

    Ok(StaleExport { deals: rows.len() })
}

// ---------------------------------------------------------------------------
// 純粋な計算（DB を使わない）
// ---------------------------------------------------------------------------

/// UTC の時刻 `YYYY-MM-DDTHH:MM:SSZ` を日本時間の業務日にする。
///
/// 形が違えばエラー（取り込みは `time::jst_date` で同じ形を検査しているので、DB には正しい形しか入らない）。
fn jst_day(entered_at: &str) -> Result<NaiveDate> {
    let at = time::parse_utc(entered_at)?;
    Ok((at + Duration::hours(9)).date_naive())
}

/// 商談予定日の項目の値を業務日にする。空・NULL・どちらの形でもない値は「無い」（`None`）。
///
/// - `YYYY-MM-DD` ならその日。
/// - ISO 8601 の日時（`Z` か時差付き。秒の端数ありも可）なら日本時間の日付。
pub(crate) fn parse_meeting_date(raw: Option<&str>) -> Option<NaiveDate> {
    let text = raw?;
    if text.is_empty() {
        return None;
    }
    if let Ok(day) = parse_day(text) {
        return Some(day);
    }
    let at = DateTime::parse_from_rfc3339(text).ok()?;
    Some((at.naive_utc() + Duration::hours(9)).date())
}

/// 取引 1 件が候補かを判定する（候補なら `stale_deals.csv` の行を返す）。
///
/// - `as_of` より後に入った取引は対象にしない。
/// - 商談予定日がある: 商談予定日 + `grace_days` 日 < `as_of` なら `meeting_overdue`（日数は `as_of` − 商談予定日）。
/// - 商談予定日が無い: 入った日 + `no_date_days` 日 < `as_of` なら `meeting_date_missing`
///   （日数は `as_of` − 入った日）。入った日が分からない取引は候補にしない。
/// - 商談予定日が入った日より前（前の商談の日が残っている）でも、決まりどおりに扱う（取り除かない）。
/// - RL27: どちらの種類も、日数（`days_overdue`）が `recent_days` 以下のものだけ候補にする
///   （`days_overdue` > `recent_days` なら候補でない）。商談予定日がある取引は、入った日が新しくても
///   商談予定日で判定する（RL23 で `meeting_overdue` を商談予定日だけで決めているのと揃える）。
fn classify_deal(
    as_of: NaiveDate,
    deal: &DealRow,
    grace_days: i64,
    no_date_days: i64,
    recent_days: i64,
) -> Result<Option<StaleRow>> {
    let entered_date = match deal.entered_at.as_deref() {
        Some(entered_at) => Some(jst_day(entered_at)?),
        None => None,
    };
    if let Some(entered) = entered_date {
        if entered > as_of {
            return Ok(None);
        }
    }

    let meeting_date = parse_meeting_date(deal.meeting_date_raw.as_deref());
    let (kind, days_overdue) = match meeting_date {
        Some(meeting) => {
            // 商談予定日 + grace_days < as_of ⇔ as_of − 商談予定日 > grace_days。
            let days = (as_of - meeting).num_days();
            if days <= grace_days || days > recent_days {
                return Ok(None);
            }
            (Kind::MeetingOverdue, days)
        }
        None => {
            let Some(entered) = entered_date else {
                return Ok(None);
            };
            let days = (as_of - entered).num_days();
            if days <= no_date_days || days > recent_days {
                return Ok(None);
            }
            (Kind::MeetingDateMissing, days)
        }
    };

    Ok(Some(StaleRow {
        kind,
        deal_id: deal.deal_id,
        hubspot_deal_id: deal.hubspot_deal_id.clone().unwrap_or_default(),
        pipeline: deal.pipeline.clone(),
        stage: deal.stage.clone(),
        stage_entered_date: entered_date
            .map(|day| day.format("%Y-%m-%d").to_string())
            .unwrap_or_default(),
        meeting_date: meeting_date
            .map(|day| day.format("%Y-%m-%d").to_string())
            .unwrap_or_default(),
        days_overdue,
        member_id: deal.member_id.clone().unwrap_or_default(),
        appointment_member_id: deal.appointment_member_id.clone().unwrap_or_default(),
    }))
}

/// `stale_deals.csv` の行を、`kind` → `days_overdue` の大きい順 → `deal_id` の順に並べ替える。
fn sort_stale_rows(rows: &mut [StaleRow]) {
    rows.sort_by(|a, b| {
        a.kind
            .rank()
            .cmp(&b.kind.rank())
            .then_with(|| b.days_overdue.cmp(&a.days_overdue))
            .then_with(|| a.deal_id.cmp(&b.deal_id))
    });
}

/// `scope_type` の並びの順（`member` → `unit` → `department`）。
fn scope_rank(scope_type: &str) -> usize {
    SCOPE_TYPES
        .iter()
        .position(|name| *name == scope_type)
        .unwrap_or(SCOPE_TYPES.len())
}

/// `stale_summary.csv` の行を作る。
///
/// - `member`: `stale_deals.csv` の `member_id` ごとの数（`member_id` が空の候補は入れない）。
/// - `unit`: `member_id` の `as_of` の所属ごと。
/// - `department`: ユニットの `department`、所属が無ければメンバーの `department`。
///   `member_id` が空の候補は `scope_id` 空で入れる（全体の合計が候補の数と合うように）。
fn build_summary(rows: &[StaleRow], scopes: &HashMap<String, MemberScope>) -> Vec<SummaryRow> {
    // (scope_type, scope_id) → (meeting_overdue, meeting_date_missing)。
    let mut totals: BTreeMap<(&'static str, Option<String>), (i64, i64)> = BTreeMap::new();
    for row in rows {
        let mut add = |scope_type: &'static str, scope_id: Option<String>| {
            let entry = totals.entry((scope_type, scope_id)).or_insert((0, 0));
            match row.kind {
                Kind::MeetingOverdue => entry.0 += 1,
                Kind::MeetingDateMissing => entry.1 += 1,
            }
        };
        if row.member_id.is_empty() {
            add("department", None);
            continue;
        }
        let scope = scopes.get(&row.member_id);
        add("member", Some(row.member_id.clone()));
        if let Some(unit_id) = scope.and_then(|scope| scope.unit_id.clone()) {
            add("unit", Some(unit_id));
        }
        add(
            "department",
            scope.and_then(|scope| scope.department.clone()),
        );
    }

    let mut summary: Vec<SummaryRow> = totals
        .into_iter()
        .map(
            |((scope_type, scope_id), (meeting_overdue, meeting_date_missing))| SummaryRow {
                scope_type: scope_type.to_string(),
                scope_id,
                meeting_overdue,
                meeting_date_missing,
            },
        )
        .collect();
    summary.sort_by(|a, b| {
        scope_rank(&a.scope_type)
            .cmp(&scope_rank(&b.scope_type))
            .then_with(|| {
                a.scope_id
                    .as_deref()
                    .unwrap_or("")
                    .cmp(b.scope_id.as_deref().unwrap_or(""))
            })
    });
    summary
}

fn stale_line(row: &StaleRow) -> String {
    let deal_id = row.deal_id.to_string();
    let days_overdue = row.days_overdue.to_string();
    csv_line(&[
        row.kind.as_str(),
        &deal_id,
        &row.hubspot_deal_id,
        &row.pipeline,
        &row.stage,
        &row.stage_entered_date,
        &row.meeting_date,
        &days_overdue,
        &row.member_id,
        &row.appointment_member_id,
    ])
}

fn summary_line(row: &SummaryRow) -> String {
    let scope_id = row.scope_id.as_deref().unwrap_or("");
    let meeting_overdue = row.meeting_overdue.to_string();
    let meeting_date_missing = row.meeting_date_missing.to_string();
    csv_line(&[
        &row.scope_type,
        scope_id,
        &meeting_overdue,
        &meeting_date_missing,
    ])
}

// ---------------------------------------------------------------------------
// DB を読む
// ---------------------------------------------------------------------------

/// 出力先の検査。存在しないか、空のディレクトリなら良い。何かあればエラー。
fn check_out_dir(out_dir: &Path) -> Result<()> {
    if !out_dir.exists() {
        return Ok(());
    }
    if !out_dir.is_dir() {
        bail!("出力先がディレクトリではありません");
    }
    let mut entries = fs::read_dir(out_dir).map_err(|_| anyhow!("出力先を読めません"))?;
    if entries.next().is_some() {
        bail!("出力先が空ではありません");
    }
    Ok(())
}

/// 設定 `key` の値（0 以上の整数）。行が無い・形が違うときはエラー。
///
/// 形の確かめは `readonly::is_non_negative_integer`（`check_settings` と同じ）を使い回す。
/// i64 に入らない桁数の値も「形が違う」として止める。
fn read_non_negative_integer(conn: &Connection, key: &str) -> Result<i64> {
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM ops_settings WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| anyhow!("設定 {key} を読めません（{}）", sqlite_reason(&e)))?;
    match value
        .as_deref()
        .filter(|value| is_non_negative_integer(value))
        .and_then(|value| value.parse::<i64>().ok())
    {
        Some(number) => Ok(number),
        None => bail!("設定 {key} が無い、または形が違います（0 以上の整数で指定してください）"),
    }
}

/// 設定 `funnel.fs_exclude_contract_prefix` の値（RL16 と同じ。空なら外さない）。
///
/// 行が無いときはエラー（RL16 のビューと同じ。黙って外さない側に倒さない）。
fn read_contract_prefix(conn: &Connection) -> Result<String> {
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM ops_settings WHERE key = ?1",
            params![KEY_FS_EXCLUDE_CONTRACT_PREFIX],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| {
            anyhow!(
                "設定 {KEY_FS_EXCLUDE_CONTRACT_PREFIX} を読めません（{}）",
                sqlite_reason(&e)
            )
        })?;
    value.ok_or_else(|| {
        anyhow!("設定 {KEY_FS_EXCLUDE_CONTRACT_PREFIX} がありません（migrate をしてください）")
    })
}

/// アポのステージにいる取引（候補になる前の全部）を読む。
///
/// - 今のステージ（`ops_deals.pipeline`・`ops_deals.stage`）が、有効な決まりの表の版
///   （設定 `funnel.rule_version`）の `ops_stage_event_map` で `event_type = 'appointment'`・
///   `from_pipeline IS NULL` の行に当たる。`stage` が NULL の行はパイプラインだけで当たる（RL04 と同じ）。
/// - 契約種別が設定 `funnel.fs_exclude_contract_prefix` の値で始まる取引は外す（RL16 と同じ。空なら外さない）。
///   取引の値と設定の値の両方から半角の空白を除いてから比べる（本物の書き方は「CS - 」。`0026` のビューと同じ）。
/// - `member_id` は `ops_deal_roles` の `role = 'owner'` の行のうち、`valid_from_at` が
///   `as_of` の終わり（翌日の日本時間 0 時）より前で最新のものの `member_id`。
///   `as_of` の終わりは UTC ではその日の 15:00 なので、20 バイト固定の UTC 表記どうしの文字列比較で足りる。
/// - `appointment_member_id` は `ops_funnel_events` の `appointment` のうち `occurred_at` が最新のものの
///   `member_id`。同じ時刻の出来事が 2 件あるときの決め方は仕様書に無いので、`event_id` の大きい方にする
///   （結果を毎回同じにするため）。
fn read_deals(
    conn: &Connection,
    as_of: &str,
    rule_version: i64,
    exclude_prefix: &str,
) -> Result<Vec<DealRow>> {
    let owner_cutoff = format!("{as_of}T15:00:00Z");

    let mut stmt = conn
        .prepare(
            "SELECT
               d.deal_id,
               d.hubspot_deal_id,
               d.pipeline,
               d.stage,
               (
                 SELECT MAX(h.entered_at)
                   FROM ops_deal_stage_history h
                  WHERE h.deal_id = d.deal_id
                    AND h.pipeline = d.pipeline
                    AND h.stage = d.stage
               ) AS entered_at,
               (
                 SELECT p.value
                   FROM ops_deal_properties p
                  WHERE p.deal_id = d.deal_id
                    AND p.name = ?3
               ) AS meeting_date_raw,
               (
                 SELECT r.member_id
                   FROM ops_deal_roles r
                  WHERE r.deal_id = d.deal_id
                    AND r.role = 'owner'
                    AND r.valid_from_at < ?4
                  ORDER BY r.valid_from_at DESC
                  LIMIT 1
               ) AS member_id,
               (
                 SELECT e.member_id
                   FROM ops_funnel_events e
                  WHERE e.deal_id = d.deal_id
                    AND e.event_type = 'appointment'
                  ORDER BY e.occurred_at DESC, e.event_id DESC
                  LIMIT 1
               ) AS appointment_member_id
             FROM ops_deals d
            WHERE EXISTS (
                    SELECT 1
                      FROM ops_stage_event_map m
                     WHERE m.rule_version = ?1
                       AND m.event_type = 'appointment'
                       AND m.from_pipeline IS NULL
                       AND m.pipeline = d.pipeline
                       AND (m.stage IS NULL OR m.stage = d.stage)
                  )
              AND NOT EXISTS (
                    SELECT 1
                      FROM ops_deal_properties p
                     WHERE p.deal_id = d.deal_id
                       AND p.name = ?5
                       AND replace(?2, ' ', '') <> ''
                       AND substr(replace(p.value, ' ', ''), 1, length(replace(?2, ' ', '')))
                           = replace(?2, ' ', '')
                  )
            ORDER BY d.deal_id",
        )
        .map_err(|e| anyhow!("取引を読めません（{}）", sqlite_reason(&e)))?;
    let found = stmt
        .query_map(
            params![
                rule_version,
                exclude_prefix,
                PROPERTY_MEETING_DATE,
                owner_cutoff,
                PROPERTY_CONTRACT_TYPE,
            ],
            |row| {
                Ok(DealRow {
                    deal_id: row.get(0)?,
                    hubspot_deal_id: row.get(1)?,
                    pipeline: row.get(2)?,
                    stage: row.get(3)?,
                    entered_at: row.get(4)?,
                    meeting_date_raw: row.get(5)?,
                    member_id: row.get(6)?,
                    appointment_member_id: row.get(7)?,
                })
            },
        )
        .map_err(|e| anyhow!("取引を読めません（{}）", sqlite_reason(&e)))?;

    let mut deals = Vec::new();
    for deal in found {
        deals.push(deal.map_err(|e| anyhow!("取引を読めません（{}）", sqlite_reason(&e)))?);
    }
    Ok(deals)
}

/// 候補に出た人の `as_of` の所属と部署を読む（RL21 と同じ決め方: `as_of` に有効な所属）。
fn read_member_scopes(
    conn: &Connection,
    rows: &[StaleRow],
    as_of: &str,
) -> Result<HashMap<String, MemberScope>> {
    let mut scopes = HashMap::new();
    for member_id in rows
        .iter()
        .map(|row| row.member_id.as_str())
        .filter(|member_id| !member_id.is_empty())
    {
        if scopes.contains_key(member_id) {
            continue;
        }
        let scope = read_member_scope(conn, member_id, as_of)?;
        scopes.insert(member_id.to_string(), scope);
    }
    Ok(scopes)
}

/// 1 人の `as_of` の所属と部署。
///
/// - 所属は `valid_from <= as_of` かつ `valid_to` が NULL か `as_of < valid_to` の行（重ならないので 1 行）。
/// - 部署はユニットの `department`、所属が無ければメンバーの `department`。
fn read_member_scope(conn: &Connection, member_id: &str, as_of: &str) -> Result<MemberScope> {
    let unit_id: Option<String> = conn
        .query_row(
            "SELECT unit_id FROM ops_unit_memberships
              WHERE member_id = ?1
                AND valid_from <= ?2
                AND (valid_to IS NULL OR ?2 < valid_to)
              ORDER BY valid_from DESC
              LIMIT 1",
            params![member_id, as_of],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| anyhow!("所属を読めません（{}）", sqlite_reason(&e)))?;

    let unit_department: Option<String> = match &unit_id {
        Some(unit_id) => conn
            .query_row(
                "SELECT department FROM ops_units WHERE unit_id = ?1",
                params![unit_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| anyhow!("ユニットを読めません（{}）", sqlite_reason(&e)))?,
        None => None,
    };

    let member_department: Option<String> = conn
        .query_row(
            "SELECT department FROM ops_members WHERE member_id = ?1",
            params![member_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| anyhow!("メンバーを読めません（{}）", sqlite_reason(&e)))?;

    Ok(MemberScope {
        unit_id,
        department: unit_department.or(member_department),
    })
}

// ---------------------------------------------------------------------------
// ファイルを書く
// ---------------------------------------------------------------------------

/// 2 つのファイルを書く（見出し → 行の順。行の区切りは `\n`）。
fn write_all(out_dir: &Path, rows: &[StaleRow], summary: &[SummaryRow]) -> Result<()> {
    fs::create_dir_all(out_dir).map_err(|_| anyhow!("出力先を作成できません"))?;

    let deal_lines: Vec<String> = rows.iter().map(stale_line).collect();
    write_csv(&out_dir.join(FILE_NAMES[0]), DEALS_HEADER, &deal_lines)?;

    let summary_lines: Vec<String> = summary.iter().map(summary_line).collect();
    write_csv(&out_dir.join(FILE_NAMES[1]), SUMMARY_HEADER, &summary_lines)?;
    Ok(())
}

/// BOM + 見出し + 行を 1 つのファイルに書く。エラーにパス（入力）は出さない。
fn write_csv(path: &Path, header: &str, lines: &[String]) -> Result<()> {
    let mut body = String::with_capacity(header.len() + 1);
    body.push_str(header);
    body.push('\n');
    for line in lines {
        body.push_str(line);
        body.push('\n');
    }

    let mut bytes = Vec::with_capacity(BOM.len() + body.len());
    bytes.extend_from_slice(BOM);
    bytes.extend_from_slice(body.as_bytes());
    fs::write(path, bytes).map_err(|_| anyhow!("ファイルを書き込めません"))
}
