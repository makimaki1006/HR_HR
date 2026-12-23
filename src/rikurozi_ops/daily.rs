//! 毎日の受け渡しを、決まった順に 1 回で流し、取り込んだ期間を台帳に残す。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL24-run-daily.md`、`docs/rikurozi_ops/tasks/RL36-run-daily-cs.md`
//!   （CS の分類と MTG の取り込みを足した。2026-12-20 オーナー決定。順・止め方は設計役の案）
//! 設計: `docs/architecture/rikurozi-ops-data-foundation.md` §4.3「受け渡しのたびに足す」
//!   （毎日の頻度・重ねる日数・この順は設計役の案。オーナー未合意）
//!
//! - 外部サービスにはつながらない（読むのは受け渡しのファイルと手元の SQLite だけ）。
//! - 既存の段（変換・取り込み・組織・人の付け直し・暦・出来事・照合・配布の回・CS の案件・
//!   CS の分類・CS の MTG・点検）を決まった順に呼ぶだけ（RL36 で CS の分類・MTG の取り込みを足した）。
//!   既存の段の決まり・出力・エラーは変えない。
//! - どの段も何度流しても同じ結果になるので、途中で止まったら同じコマンドを流し直せばよい。
//! - 台帳（`ops_handoff_imports`）は最後の段でだけ書く。途中で止まったら台帳には残らない。
//! - エラー・ログに、入力の中身（名前・メール・番号・本文）は出さない。
//!   出すのは段の名前・理由・source・期間・件数だけ。

use anyhow::{anyhow, bail, Result};
use chrono::{Datelike, Duration, NaiveDate};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};

use super::{
    batches, call_match, check, cli, cs, cs_meetings, db, derive, hubspot_export, ingest, org,
    time, zoom_export,
};

/// 台帳の `source`（HubSpot）。
const SOURCE_HUBSPOT: &str = "hubspot";
/// 台帳の `source`（Zoom Phone）。
const SOURCE_ZOOM: &str = "zoom_phone";

/// 受け渡しのディレクトリの中で読むファイル。
const MANIFEST_FILE: &str = "manifest.json";
const OWNERS_FILE: &str = "hubspot_owners.csv";
const ZOOM_USERS_FILE: &str = "zoom_phone_users.csv";

/// 段の名前（`step=<名前>`）。
const STEP_MANIFEST: &str = "manifest";
const STEP_LEDGER: &str = "ledger";
const STEP_EXPORT: &str = "export";
const STEP_INGEST: &str = "ingest";
const STEP_ORG: &str = "org";
const STEP_RESOLVE: &str = "resolve";
const STEP_CALENDAR: &str = "calendar";
const STEP_DERIVE: &str = "derive";
const STEP_MATCH: &str = "match";
const STEP_BATCHES: &str = "batches";
const STEP_CS: &str = "cs";
const STEP_CS_CLASSIFY: &str = "cs_classify";
const STEP_CS_MEETINGS: &str = "cs_meetings";
const STEP_CHECK: &str = "check";
const STEP_RECORD: &str = "record";

/// 出力先に番号を足すときの上限（`check-<日>-2` … の最大）。
const MAX_DIR_NUMBERS: u32 = 1000;

// ---------------------------------------------------------------------------
// 公開する型
// ---------------------------------------------------------------------------

/// 組織の指定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrgSource {
    /// 組織の対応表のディレクトリ（RL10 の `org-import` と同じ）。
    Dir(PathBuf),
    /// 受け渡しの担当者の一覧から仮の 1 チームを作る（RL18 の `org-provisional` と同じ）。
    Provisional,
}

/// `run_daily` の指定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DailyOptions {
    /// HubSpot の受け渡しのディレクトリ。
    pub hubspot_dir: Option<PathBuf>,
    /// Zoom Phone の受け渡しのディレクトリ。
    pub zoom_dir: Option<PathBuf>,
    /// 変換した JSONL と点検の出力を置くディレクトリ（無ければ作る）。
    pub work_dir: PathBuf,
    /// 組織（`None` なら流さない）。
    pub org: Option<OrgSource>,
    /// 祝日の CSV（任意）。あれば暦を入れる。
    pub holidays: Option<PathBuf>,
    /// 点検に渡すステージの一覧（任意）。
    pub stages: Option<PathBuf>,
    /// 受け渡しの期間の抜けを許すか。
    pub allow_gap: bool,
}

/// 受け渡し 1 つ（`manifest.json` の期間と SHA-256）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handoff {
    /// 台帳の `source`（`hubspot` / `zoom_phone`）。
    pub source: &'static str,
    /// `manifest.json` の `since`（日本時間の日付 `YYYY-MM-DD`）。
    pub since: String,
    /// `manifest.json` の `until`（日本時間の日付 `YYYY-MM-DD`）。
    pub until: String,
    /// `manifest.json` の `fetched_at`。
    pub fetched_at: String,
    /// `manifest.json` の SHA-256（小文字の 16 進）。
    pub manifest_sha256: String,
}

/// `run_daily` の結果（各段の件数）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DailySummary {
    /// 読んだ受け渡し（HubSpot → Zoom Phone の順）。
    pub handoffs: Vec<Handoff>,
    /// すでに取り込み済みで、変換と取り込みを飛ばした source。
    pub skipped: Vec<String>,
    /// 変換した行の数（source ごと。HubSpot → Zoom Phone の順）。
    pub exported: Vec<(String, usize)>,
    /// 取り込みの結果（HubSpot → Zoom Phone の順）。
    pub ingested: Vec<ingest::IngestSummary>,
    /// 組織の対応表の取り込み（流したときだけ）。
    pub org: Option<org::OrgImportSummary>,
    /// 仮の 1 チームを作ったときの結果（`--org-provisional` のときだけ）。
    pub provisional: Option<org::ProvisionalSummary>,
    /// 人の付け直しの結果。
    pub resolved: Option<org::ResolveSummary>,
    /// 暦の結果（祝日の CSV を渡したときだけ）。
    pub calendar: Option<org::CalendarSummary>,
    /// 出来事の結果。
    pub events: Option<derive::DeriveSummary>,
    /// 照合の結果。
    pub matches: Option<call_match::MatchSummary>,
    /// 配布の回の検出の結果。
    pub batches: Option<batches::DetectSummary>,
    /// CS の案件の数（新しく作った数）。
    pub engagements: Option<usize>,
    /// CS の自動の分類で書いた行の数（RL36）。
    pub classified: Option<usize>,
    /// CS の MTG の取り込みの結果（RL36）。
    pub meetings: Option<cs_meetings::SyncMeetingsSummary>,
    /// 点検の結果。
    pub check: Option<check::CheckSummary>,
    /// 台帳に書いた行の数。
    pub recorded: usize,
}

// ---------------------------------------------------------------------------
// 公開する関数
// ---------------------------------------------------------------------------

/// 1 日分の受け渡しを、決まった順に最後まで流す。
///
/// 順: manifest → 台帳 → 変換 → 取り込み → 組織 → 人の付け直し → 暦 → 出来事 → 照合 →
/// 配布の回 → CS の案件 → CS の分類 → CS の MTG → 点検 → 台帳に書く。
///
/// - どこかで失敗したらそこで止め、`step=<名前> failed: <理由>` の形のエラーを返す。
///   台帳には書かない（最後の段でだけ書く）ので、流し直すと変換からやり直す。どの段も冪等なので害は無い。
/// - 各段の終わりに `log` へ 1 行（`step=<名前> <件数の要約>`）を書く。
/// - 渡された受け渡しがすべて取り込み済みなら、変換より先（点検も）は流さずに終わる。
pub fn run_daily(
    conn: &mut Connection,
    opts: &DailyOptions,
    now: &str,
    log: &mut dyn Write,
) -> Result<DailySummary> {
    let mut summary = DailySummary::default();

    // 1. manifest を読む（時刻の形もここで確かめる。何か書く前に止める）。
    time::parse_utc(now).map_err(|e| step_error(STEP_MANIFEST, e))?;
    let handoffs = read_handoffs(opts).map_err(|e| step_error(STEP_MANIFEST, e))?;
    log_line(
        log,
        &format!("step={STEP_MANIFEST} sources={}", handoffs.len()),
    );
    summary.handoffs = handoffs.clone();

    // 2. 台帳を確かめる（取り込み済みなら飛ばす。中身が違えば止める。抜けがあれば止める）。
    let mut targets: Vec<Handoff> = Vec::new();
    for handoff in &handoffs {
        match ledger_state(conn, handoff).map_err(|e| step_error(STEP_LEDGER, e))? {
            LedgerState::Imported => {
                log_line(log, &format!("step=skip source={}", handoff.source));
                summary.skipped.push(handoff.source.to_string());
            }
            LedgerState::New => {
                check_gap(conn, handoff, opts.allow_gap).map_err(|e| step_error(STEP_LEDGER, e))?;
                targets.push(handoff.clone());
            }
        }
    }
    log_line(
        log,
        &format!(
            "step={STEP_LEDGER} sources={} skipped={} imports={}",
            handoffs.len(),
            summary.skipped.len(),
            targets.len()
        ),
    );
    if targets.is_empty() {
        // すべて取り込み済み。5 以降（点検も）は流さない（前の回の結果がある）。
        return Ok(summary);
    }

    // 今回の受け渡しの期間（ファイル名・点検の範囲・暦の範囲に使う）。
    let since_min = handoffs
        .iter()
        .map(|handoff| handoff.since.as_str())
        .min()
        .unwrap_or_default()
        .to_string();
    let until_max = handoffs
        .iter()
        .map(|handoff| handoff.until.as_str())
        .max()
        .unwrap_or_default()
        .to_string();

    // 3. 変換（`work_dir/<until>-<source>.jsonl`。既にあれば上書き）。
    std::fs::create_dir_all(&opts.work_dir)
        .map_err(|_| step_error(STEP_EXPORT, anyhow!("作業ディレクトリを作成できません")))?;
    let mut files: Vec<PathBuf> = Vec::new();
    for handoff in &targets {
        let path = opts
            .work_dir
            .join(format!("{until_max}-{}.jsonl", handoff.source));
        let rows = export_handoff(handoff, opts, &path).map_err(|e| step_error(STEP_EXPORT, e))?;
        summary.exported.push((handoff.source.to_string(), rows));
        files.push(path);
    }
    let exported: Vec<String> = summary
        .exported
        .iter()
        .map(|(source, rows)| format!("{source}_rows={rows}"))
        .collect();
    log_line(log, &format!("step={STEP_EXPORT} {}", exported.join(" ")));

    // 4. 取り込み（HubSpot → Zoom Phone の順）。
    for path in &files {
        let ingested =
            ingest::ingest_file(conn, path, now).map_err(|e| step_error(STEP_INGEST, e))?;
        summary.ingested.push(ingested);
    }
    let sum = |pick: fn(&ingest::IngestSummary) -> i64| -> i64 {
        summary.ingested.iter().map(pick).sum()
    };
    log_line(
        log,
        &format!(
            "step={STEP_INGEST} lines={} applied={} rejected={} pending_ref={} stale={} errors={}",
            sum(|row| row.lines_total),
            sum(|row| row.applied),
            sum(|row| row.rejected),
            sum(|row| row.pending_ref),
            sum(|row| row.stale),
            sum(|row| row.errors)
        ),
    );

    // 5. 組織（指定が無ければ流さない）。
    match &opts.org {
        None => {}
        Some(OrgSource::Dir(dir)) => {
            let imported = org::import_org(conn, dir).map_err(|e| step_error(STEP_ORG, e))?;
            summary.org = Some(imported);
        }
        Some(OrgSource::Provisional) => {
            let (provisional, imported) =
                import_provisional(conn, opts, &until_max).map_err(|e| step_error(STEP_ORG, e))?;
            summary.provisional = Some(provisional);
            summary.org = Some(imported);
        }
    }
    if let Some(imported) = &summary.org {
        let provisional = match &summary.provisional {
            Some(made) => format!(
                "provisional_members={} provisional_zoom_matched={} provisional_zoom_only={} ",
                made.members, made.zoom_matched, made.zoom_only
            ),
            None => String::new(),
        };
        log_line(
            log,
            &format!("step={STEP_ORG} {provisional}{}", imported.to_line()),
        );
    }

    // 6. 人の付け直し。
    let resolved = org::resolve_members(conn).map_err(|e| step_error(STEP_RESOLVE, e))?;
    log_line(log, &format!("step={STEP_RESOLVE} {}", resolved.to_line()));
    summary.resolved = Some(resolved);

    // 7. 暦（祝日の CSV があれば。今回の since の月から until の翌月まで）。
    if let Some(holidays) = &opts.holidays {
        let from_month = month_of(&since_min).map_err(|e| step_error(STEP_CALENDAR, e))?;
        let to_month = next_month_of(&until_max).map_err(|e| step_error(STEP_CALENDAR, e))?;
        let calendar = org::fill_calendar(conn, &from_month, &to_month, Some(holidays))
            .map_err(|e| step_error(STEP_CALENDAR, e))?;
        log_line(log, &format!("step={STEP_CALENDAR} {}", calendar.to_line()));
        summary.calendar = Some(calendar);
    }

    // 8. 出来事（版は設定 `funnel.rule_version`）。
    let rule_version =
        derive::rule_version_setting(conn).map_err(|e| step_error(STEP_DERIVE, e))?;
    let events =
        derive::derive_funnel_events(conn, rule_version).map_err(|e| step_error(STEP_DERIVE, e))?;
    let by_type: Vec<String> = events
        .by_event_type
        .iter()
        .map(|(event_type, count)| format!("{event_type}={count}"))
        .collect();
    log_line(
        log,
        &format!(
            "step={STEP_DERIVE} created={} {}",
            events.created,
            by_type.join(" ")
        ),
    );
    summary.events = Some(events);

    // 9. 照合。
    let matches = call_match::match_calls(conn, now).map_err(|e| step_error(STEP_MATCH, e))?;
    log_line(
        log,
        &format!(
            "step={STEP_MATCH} matched={} ambiguous={}",
            matches.matched, matches.ambiguous
        ),
    );
    summary.matches = Some(matches);

    // 10. 配布の回（CLI の `detect-batches` と同じ。検出した時刻は `now`）。
    let detected =
        batches::detect_batches_at(conn, now).map_err(|e| step_error(STEP_BATCHES, e))?;
    log_line(
        log,
        &format!(
            "step={STEP_BATCHES} created={} skipped_groups={}",
            detected.created, detected.skipped_groups
        ),
    );
    summary.batches = Some(detected);

    // 11. CS の案件。
    let engagements = cs::sync_engagements(conn).map_err(|e| step_error(STEP_CS, e))?;
    log_line(log, &format!("step={STEP_CS} created={engagements}"));
    summary.engagements = Some(engagements);

    // 12. CS の自動の分類（RL36。CLI の `cs-classify` と同じ。今の分類と同じ値・人の分類は書かないので、
    //     重ねて流しても行は増えない）。
    let classified = cs::classify_auto(conn, now).map_err(|e| step_error(STEP_CS_CLASSIFY, e))?;
    log_line(
        log,
        &format!("step={STEP_CS_CLASSIFY} written={classified}"),
    );
    summary.classified = Some(classified);

    // 13. CS の MTG（RL36。CLI の `cs-meetings-sync` と同じ。記録のキーが使われていれば何もしないので、
    //     重ねて流しても行は増えない）。
    let meetings = cs_meetings::sync_meetings(conn).map_err(|e| step_error(STEP_CS_MEETINGS, e))?;
    let duplicates =
        cs_meetings::renewal_duplicates(conn).map_err(|e| step_error(STEP_CS_MEETINGS, e))?;
    log_line(
        log,
        &format!(
            "step={STEP_CS_MEETINGS} created={} filled={}{}",
            meetings.created,
            meetings.filled,
            cs_meetings::duplicates_suffix(duplicates)
        ),
    );
    summary.meetings = Some(meetings);

    // 14. 点検（今回の since の小さい方から until の大きい方まで）。
    let check_dir = numbered_dir(&opts.work_dir, &format!("check-{until_max}"))
        .map_err(|e| step_error(STEP_CHECK, e))?;
    let check_options = check::CheckOptions {
        from: since_min,
        to: until_max,
        min_calls: cli::DEFAULT_MIN_CALLS,
        stages_file: opts.stages.clone(),
    };
    let checked = check::run_check(conn, &check_options, &check_dir)
        .map_err(|e| step_error(STEP_CHECK, e))?;
    let items: Vec<String> = checked
        .items()
        .into_iter()
        .map(|(item, value)| format!("{item}={value}"))
        .collect();
    log_line(log, &format!("step={STEP_CHECK} {}", items.join(" ")));
    summary.check = Some(checked);

    // 15. 台帳に書く（変換と取り込みを流した source ごとに 1 行。1 トランザクション）。
    record_imports(conn, &targets, now).map_err(|e| step_error(STEP_RECORD, e))?;
    summary.recorded = targets.len();
    log_line(
        log,
        &format!("step={STEP_RECORD} written={}", targets.len()),
    );

    Ok(summary)
}

// ---------------------------------------------------------------------------
// 段の失敗
// ---------------------------------------------------------------------------

/// 段の失敗を `step=<名前> failed: <理由>` の形にする（CLI がそのまま標準エラーへ出す）。
fn step_error(step: &str, error: anyhow::Error) -> anyhow::Error {
    anyhow!("step={step} failed: {error:#}")
}

/// `log` へ 1 行書く（書けなくても処理は続ける）。
fn log_line(log: &mut dyn Write, line: &str) {
    let _ = writeln!(log, "{line}");
}

// ---------------------------------------------------------------------------
// 1. manifest
// ---------------------------------------------------------------------------

/// 渡されたディレクトリごとに `manifest.json` を読む（HubSpot → Zoom Phone の順）。
fn read_handoffs(opts: &DailyOptions) -> Result<Vec<Handoff>> {
    let mut handoffs = Vec::new();
    if let Some(dir) = &opts.hubspot_dir {
        handoffs.push(read_handoff(SOURCE_HUBSPOT, dir)?);
    }
    if let Some(dir) = &opts.zoom_dir {
        handoffs.push(read_handoff(SOURCE_ZOOM, dir)?);
    }
    if handoffs.is_empty() {
        bail!("受け渡しのディレクトリ（hubspot / zoom）が 1 つも指定されていません");
    }
    Ok(handoffs)
}

/// `manifest.json` の `since`・`until`・`fetched_at` と、ファイルの SHA-256 を読む。
///
/// - ファイルが無い・JSON として読めない・形が違うときはエラー（エラーに中身は出さない）。
/// - `since`・`until` は `YYYY-MM-DD`、`fetched_at` は UTC の ISO 8601（RFC 3339）。
///
/// 質問: `fetched_at` の検査は `time::parse_utc`（`YYYY-MM-DDTHH:MM:SSZ` だけ）ではなく
/// RFC 3339 で受ける形にしました。受け渡しの側（`data-request.md` 3.2・4.2）は
/// 「`<UTC の ISO 8601>`」としか書いておらず、ミリ秒や `+00:00` が付いた本物の受け渡しで
/// 止まらないためです。`time::parse_utc` に揃えるべきなら `required_timestamp` の 1 行を直すだけです。
fn read_handoff(source: &'static str, dir: &Path) -> Result<Handoff> {
    let path = dir.join(MANIFEST_FILE);
    let bytes = std::fs::read(&path).map_err(|_| anyhow!("{MANIFEST_FILE} がありません"))?;
    let manifest_sha256 = hex_of(&Sha256::digest(&bytes));
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow!("{MANIFEST_FILE} を JSON として読めません"))?;
    let object = value
        .as_object()
        .ok_or_else(|| anyhow!("{MANIFEST_FILE} の形が違います"))?;
    let since = required_date(object, "since")?;
    let until = required_date(object, "until")?;
    if since > until {
        bail!("{MANIFEST_FILE} の期間が逆です（since <= until で指定してください）");
    }
    let fetched_at = required_timestamp(object, "fetched_at")?;
    Ok(Handoff {
        source,
        since,
        until,
        fetched_at,
        manifest_sha256,
    })
}

/// `manifest.json` の日付（`YYYY-MM-DD`）。
fn required_date(object: &Map<String, Value>, key: &str) -> Result<String> {
    let text = object
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("{MANIFEST_FILE} の {key} がありません"))?;
    if parse_date(text).is_none() {
        bail!("{MANIFEST_FILE} の {key} の形が違います（YYYY-MM-DD で指定してください）");
    }
    Ok(text.to_string())
}

/// `manifest.json` の時刻（UTC の ISO 8601）。
fn required_timestamp(object: &Map<String, Value>, key: &str) -> Result<String> {
    let text = object
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("{MANIFEST_FILE} の {key} がありません"))?;
    if chrono::DateTime::parse_from_rfc3339(text).is_err() {
        bail!("{MANIFEST_FILE} の {key} の形が違います（UTC の ISO 8601 で指定してください）");
    }
    Ok(text.to_string())
}

/// SHA-256 の 16 進（小文字）。
fn hex_of(digest: &[u8]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

// ---------------------------------------------------------------------------
// 2. 台帳
// ---------------------------------------------------------------------------

/// 台帳を見た結果。
enum LedgerState {
    /// 同じ受け渡し（同じ SHA-256）を取り込み済み。
    Imported,
    /// 台帳に無い。
    New,
}

/// 同じ (`source`, `since`, `until`, `fetched_at`) の行が台帳にあるかを確かめる。
///
/// 同じ行があって SHA-256 が違うときはエラー（直して出し直したのに `fetched_at` が同じ、
/// という取り違えに気づくため。出し直すときは `fetched_at` を変えてもらう）。
fn ledger_state(conn: &Connection, handoff: &Handoff) -> Result<LedgerState> {
    let existing: Option<String> = conn
        .query_row(
            "SELECT manifest_sha256 FROM ops_handoff_imports
              WHERE source = ?1 AND since = ?2 AND until = ?3 AND fetched_at = ?4",
            params![
                handoff.source,
                handoff.since,
                handoff.until,
                handoff.fetched_at
            ],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| anyhow!("台帳を読めません（{}）", db::sqlite_reason(&e)))?;
    match existing {
        Some(sha256) if sha256 == handoff.manifest_sha256 => Ok(LedgerState::Imported),
        Some(_) => bail!(
            "同じ受け渡し（{}: {}〜{}、{}）の中身が前に取り込んだものと違います",
            handoff.source,
            handoff.since,
            handoff.until,
            handoff.fetched_at
        ),
        None => Ok(LedgerState::New),
    }
}

/// その source の台帳の `until` の最大（`prev`）と今回の `since` を比べる。
///
/// `prev` があり、今回の `since` が `prev` の翌日より後（間に取り込んでいない日がある）なら、
/// `allow_gap` が無い限りエラー。重なり（`since <= prev`）はよい。
fn check_gap(conn: &Connection, handoff: &Handoff, allow_gap: bool) -> Result<()> {
    if allow_gap {
        return Ok(());
    }
    let prev: Option<String> = conn
        .query_row(
            "SELECT MAX(until) FROM ops_handoff_imports WHERE source = ?1",
            params![handoff.source],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| anyhow!("台帳を読めません（{}）", db::sqlite_reason(&e)))?
        .flatten();
    let Some(prev) = prev else {
        return Ok(());
    };
    let next = next_day(&prev)?;
    if handoff.since > next {
        bail!(
            "受け渡しの期間に抜けがあります（{}: 前回の終わり {}、今回の始まり {}）",
            handoff.source,
            prev,
            handoff.since
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 3. 変換 / 4. 取り込み
// ---------------------------------------------------------------------------

/// 受け渡しを `path` に変換する（既にあれば上書き）。書いた行の数を返す。
///
/// 途中で失敗したら、書きかけた `path` を消して残さない。
fn export_handoff(handoff: &Handoff, opts: &DailyOptions, path: &Path) -> Result<usize> {
    let dir = match handoff.source {
        SOURCE_HUBSPOT => opts.hubspot_dir.as_deref(),
        _ => opts.zoom_dir.as_deref(),
    }
    .ok_or_else(|| anyhow!("受け渡しのディレクトリが指定されていません"))?;

    let result = (|| -> Result<usize> {
        let mut file =
            std::fs::File::create(path).map_err(|_| anyhow!("変換したファイルを作成できません"))?;
        let mut writer = std::io::BufWriter::new(&mut file);
        let rows = if handoff.source == SOURCE_HUBSPOT {
            let exported = hubspot_export::export_dir(dir, &mut writer)?;
            exported.companies
                + exported.deals
                + exported.deal_histories
                + exported.deal_links
                + exported.calls
        } else {
            zoom_export::export_dir(dir, &mut writer)?.calls
        };
        writer
            .flush()
            .map_err(|_| anyhow!("変換したファイルに書けません"))?;
        Ok(rows)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(path);
    }
    result
}

// ---------------------------------------------------------------------------
// 5. 組織
// ---------------------------------------------------------------------------

/// 受け渡しの担当者の一覧から仮の 1 チームを作って取り込む（RL18 の `org-provisional` → `org-import`）。
///
/// - 読むのは HubSpot の受け渡しの `hubspot_owners.csv` と、あれば Zoom の `zoom_phone_users.csv`。
/// - 作るのは `work_dir/org-<until>/`（既にあれば `-2` のように番号を足す。
///   `provisional_org` は空のディレクトリを求める）。
/// - 仮のチームの `from` は `org-provisional` の既定と同じ `DEFAULT_PROVISIONAL_FROM`
///   （`2020-01-01`。過去の取引の担当も所属に入るように）。
fn import_provisional(
    conn: &mut Connection,
    opts: &DailyOptions,
    until: &str,
) -> Result<(org::ProvisionalSummary, org::OrgImportSummary)> {
    let hubspot_dir = opts.hubspot_dir.as_deref().ok_or_else(|| {
        anyhow!("仮のチームを作るには HubSpot の受け渡し（{OWNERS_FILE}）が必要です")
    })?;
    let owners = hubspot_dir.join(OWNERS_FILE);
    let zoom_users = opts
        .zoom_dir
        .as_deref()
        .map(|dir| dir.join(ZOOM_USERS_FILE))
        .filter(|path| path.exists());
    let out_dir = numbered_dir(&opts.work_dir, &format!("org-{until}"))?;
    let provisional = org::provisional_org(
        &owners,
        zoom_users.as_deref(),
        cli::DEFAULT_PROVISIONAL_FROM,
        &out_dir,
    )?;
    let imported = org::import_org(conn, &out_dir)?;
    Ok((provisional, imported))
}

/// `parent/name` が既にあれば `-2`・`-3`… と番号を足した、まだ無いパス。
fn numbered_dir(parent: &Path, name: &str) -> Result<PathBuf> {
    let first = parent.join(name);
    if !first.exists() {
        return Ok(first);
    }
    for number in 2..=MAX_DIR_NUMBERS {
        let candidate = parent.join(format!("{name}-{number}"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    bail!("出力先に同じ名前のディレクトリが多すぎます")
}

// ---------------------------------------------------------------------------
// 15. 台帳に書く
// ---------------------------------------------------------------------------

/// 変換と取り込みを流した受け渡しを、1 トランザクションで台帳に書く。
fn record_imports(conn: &mut Connection, targets: &[Handoff], now: &str) -> Result<()> {
    let tx = conn
        .transaction()
        .map_err(|e| anyhow!("台帳を書けません（{}）", db::sqlite_reason(&e)))?;
    for handoff in targets {
        tx.execute(
            "INSERT INTO ops_handoff_imports
               (source, since, until, fetched_at, manifest_sha256, imported_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                handoff.source,
                handoff.since,
                handoff.until,
                handoff.fetched_at,
                handoff.manifest_sha256,
                now
            ],
        )
        .map_err(|e| anyhow!("台帳を書けません（{}）", db::sqlite_reason(&e)))?;
    }
    tx.commit()
        .map_err(|e| anyhow!("台帳を書けません（{}）", db::sqlite_reason(&e)))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// 純粋な計算（DB を使わない）
// ---------------------------------------------------------------------------

/// `YYYY-MM-DD` の形と値。形が違えば `None`。
fn parse_date(text: &str) -> Option<NaiveDate> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 {
        return None;
    }
    if ![0, 1, 2, 3, 5, 6, 8, 9]
        .iter()
        .all(|&index| bytes[index].is_ascii_digit())
    {
        return None;
    }
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()
}

/// `YYYY-MM-DD` の翌日。
fn next_day(date: &str) -> Result<String> {
    let parsed =
        parse_date(date).ok_or_else(|| anyhow!("台帳の until の形が違います（YYYY-MM-DD）"))?;
    Ok((parsed + Duration::days(1)).format("%Y-%m-%d").to_string())
}

/// `YYYY-MM-DD` の月（`YYYY-MM`）。
fn month_of(date: &str) -> Result<String> {
    let parsed = parse_date(date).ok_or_else(|| anyhow!("期間の形が違います（YYYY-MM-DD）"))?;
    Ok(parsed.format("%Y-%m").to_string())
}

/// `YYYY-MM-DD` の翌月（`YYYY-MM`）。
fn next_month_of(date: &str) -> Result<String> {
    let parsed = parse_date(date).ok_or_else(|| anyhow!("期間の形が違います（YYYY-MM-DD）"))?;
    let (year, month) = if parsed.month() == 12 {
        (parsed.year() + 1, 1)
    } else {
        (parsed.year(), parsed.month() + 1)
    };
    Ok(format!("{year:04}-{month:02}"))
}

// ---------------------------------------------------------------------------
// 単体テスト（DB を使わない）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 日付の形を確かめる() {
        assert!(parse_date("2027-01-07").is_some());
        assert!(parse_date("2027-1-7").is_none());
        assert!(parse_date("2027-02-30").is_none());
        assert!(parse_date("2027-01-07T00:00:00Z").is_none());
    }

    #[test]
    fn 翌日と月を計算する() {
        assert_eq!(next_day("2027-01-07").unwrap(), "2027-01-08");
        assert_eq!(next_day("2027-12-31").unwrap(), "2028-01-01");
        assert_eq!(month_of("2027-01-07").unwrap(), "2027-01");
        assert_eq!(next_month_of("2027-01-07").unwrap(), "2027-02");
        assert_eq!(next_month_of("2027-12-01").unwrap(), "2028-01");
    }

    #[test]
    fn 番号を足した出力先を選ぶ() {
        let dir = tempfile::tempdir().unwrap();
        let first = numbered_dir(dir.path(), "check-2027-01-07").unwrap();
        assert_eq!(first, dir.path().join("check-2027-01-07"));
        std::fs::create_dir_all(&first).unwrap();
        let second = numbered_dir(dir.path(), "check-2027-01-07").unwrap();
        assert_eq!(second, dir.path().join("check-2027-01-07-2"));
    }

    #[test]
    fn manifest_の期間とshaを読む() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(MANIFEST_FILE),
            br#"{"format":1,"since":"2027-01-01","until":"2027-01-07","fetched_at":"2027-01-08T00:00:00Z"}"#,
        )
        .unwrap();
        let handoff = read_handoff(SOURCE_HUBSPOT, dir.path()).unwrap();
        assert_eq!(handoff.since, "2027-01-01");
        assert_eq!(handoff.until, "2027-01-07");
        assert_eq!(handoff.fetched_at, "2027-01-08T00:00:00Z");
        assert_eq!(handoff.manifest_sha256.len(), 64);
        assert!(handoff
            .manifest_sha256
            .bytes()
            .all(|b| b.is_ascii_hexdigit()));
    }

    #[test]
    fn manifest_の形が違えばエラー() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(MANIFEST_FILE);
        // 無い。
        assert!(read_handoff(SOURCE_HUBSPOT, dir.path()).is_err());
        // JSON でない。
        std::fs::write(&path, b"{").unwrap();
        assert!(read_handoff(SOURCE_HUBSPOT, dir.path()).is_err());
        // since が無い。
        std::fs::write(
            &path,
            br#"{"format":1,"until":"2027-01-07","fetched_at":"2027-01-08T00:00:00Z"}"#,
        )
        .unwrap();
        assert!(read_handoff(SOURCE_HUBSPOT, dir.path()).is_err());
        // until の形が違う。
        std::fs::write(
            &path,
            br#"{"format":1,"since":"2027-01-01","until":"2027-1-7","fetched_at":"2027-01-08T00:00:00Z"}"#,
        )
        .unwrap();
        assert!(read_handoff(SOURCE_HUBSPOT, dir.path()).is_err());
        // fetched_at の形が違う。
        std::fs::write(
            &path,
            r#"{"format":1,"since":"2027-01-01","until":"2027-01-07","fetched_at":"きのう"}"#
                .as_bytes(),
        )
        .unwrap();
        assert!(read_handoff(SOURCE_HUBSPOT, dir.path()).is_err());
        // 期間が逆。
        std::fs::write(
            &path,
            br#"{"format":1,"since":"2027-01-08","until":"2027-01-07","fetched_at":"2027-01-08T00:00:00Z"}"#,
        )
        .unwrap();
        assert!(read_handoff(SOURCE_HUBSPOT, dir.path()).is_err());
    }
}
