//! RL13 のテスト。
//!
//! テストごとに一時ディレクトリの DB を作る
//! （`migrate` → `load_sample` → `ingest_file(rl04.jsonl)` → `ingest_file(rl05.jsonl)`
//! → `derive_funnel_events(1)` → `call_match::match_calls`）。
//! `now` は `2027-01-14T03:00:00Z` に固定する。
//! サンプルの値はすべて架空（仕様書の `fixtures/check/hubspot_stages.csv`）。

use super::{call_match, check, cli, db, derive, ingest};
use rusqlite::Connection;
use std::path::{Path, PathBuf};

const NOW: &str = "2027-01-14T03:00:00Z";

const FROM: &str = "2027-01-01";
const TO: &str = "2027-01-31";
const MIN_CALLS: i64 = 5;

const EXPECTED_SUMMARY: &str = "\
item,value
from,2027-01-01
to,2027-01-31
zoom_calls,34
zoom_calls_unmapped,1
zoom_connected,6
zoom_connected_unmapped,0
hubspot_calls,14
hubspot_calls_unmapped,0
events,31
events_unmapped,0
meeting_held,9
meeting_held_unknown_level,6
stage_rows,21
unknown_stage_rows,2
unknown_stages,2
member_days,8
member_days_flagged,3
unmapped_ids,2
unmapped_ids_excluded,0
raw_rejected,0
raw_pending,0
calendar_days_missing,0
bulk_contact_marks,0
list_batch_skips,0
";

const EXPECTED_MEMBER_DAY_CALLS: &str = "\
day,member_id,zoom_calls,hubspot_calls,matched,zoom_only,hubspot_only,flag
2027-01-05,,1,0,0,1,0,unmapped
2027-01-05,m-002,10,10,0,10,10,
2027-01-05,m-004,8,0,0,8,0,hubspot_missing
2027-01-06,m-002,1,0,0,1,0,
2027-01-06,m-003,5,0,0,5,0,hubspot_missing
2027-01-07,m-003,4,0,0,4,0,
2027-01-13,m-002,2,2,0,2,2,
2027-01-13,m-003,3,2,1,2,1,
";

const EXPECTED_UNMAPPED_IDS: &str = "\
source,external_id,where,rows,excluded
hubspot_owner,hs-owner-999,deal_role,1,0
zoom_phone_user,,activity,1,0
";

const EXPECTED_UNKNOWN_STAGES: &str = "\
pipeline,stage,rows,first_entered_date,last_entered_date
22417753,sample-stage-acct-1,1,2027-01-12,2027-01-12
62583420,sample-stage-lead-1,1,2027-01-09,2027-01-09
";

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

fn ingest_fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/rikurozi_ops/fixtures/ingest")
        .join(name)
}

fn stages_fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/rikurozi_ops/fixtures/check/hubspot_stages.csv")
}

/// migrate → load_sample → ingest（rl04.jsonl → rl05.jsonl）→ derive_funnel_events(1) → match_calls。
fn prepared_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("ops.db");
    {
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW).unwrap();
        db::load_sample(&mut conn).unwrap();
        ingest::ingest_file(&mut conn, &ingest_fixture("rl04.jsonl"), NOW).unwrap();
        ingest::ingest_file(&mut conn, &ingest_fixture("rl05.jsonl"), NOW).unwrap();
        derive::derive_funnel_events(&mut conn, 1).unwrap();
        let matched = call_match::match_calls(&mut conn, NOW).unwrap();
        assert_eq!(matched.matched, 1);
        assert_eq!(matched.ambiguous, 1);
    }
    path
}

fn options(stages_file: Option<PathBuf>) -> check::CheckOptions {
    check::CheckOptions {
        from: FROM.to_string(),
        to: TO.to_string(),
        min_calls: MIN_CALLS,
        stages_file,
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// 出力先のファイル名（順不同）。
fn files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    names
}

fn count(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
        row.get(0)
    })
    .unwrap()
}

// ---------------------------------------------------------------------
// 受け入れ条件
// ---------------------------------------------------------------------

/// 1. `summary.csv`。
#[test]
fn summary_csv_は仕様どおり() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = prepared_db(&dir);
    let out_dir = dir.path().join("check");

    let conn = db::open(&db_path).unwrap();
    let summary = check::run_check(&conn, &options(Some(stages_fixture())), &out_dir).unwrap();

    assert_eq!(read(&out_dir.join("summary.csv")), EXPECTED_SUMMARY);
    assert_eq!(summary.zoom_calls, 34);
    assert_eq!(summary.unknown_stage_rows, Some(2));
    assert_eq!(summary.unknown_stages, Some(2));
    assert_eq!(summary.calendar_days_missing, 0);
    assert_eq!(
        files(&out_dir),
        vec![
            "bulk_contact_minutes.csv".to_string(),
            "member_day_calls.csv".to_string(),
            "skipped_batches.csv".to_string(),
            "summary.csv".to_string(),
            "unknown_stages.csv".to_string(),
            "unmapped_ids.csv".to_string(),
        ]
    );
}

/// 2. `member_day_calls.csv`。
#[test]
fn member_day_calls_csv_は仕様どおり() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = prepared_db(&dir);
    let out_dir = dir.path().join("check");

    let conn = db::open(&db_path).unwrap();
    check::run_check(&conn, &options(Some(stages_fixture())), &out_dir).unwrap();

    assert_eq!(
        read(&out_dir.join("member_day_calls.csv")),
        EXPECTED_MEMBER_DAY_CALLS
    );
}

/// 3. `unmapped_ids.csv`。
#[test]
fn unmapped_ids_csv_は仕様どおり() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = prepared_db(&dir);
    let out_dir = dir.path().join("check");

    let conn = db::open(&db_path).unwrap();
    check::run_check(&conn, &options(Some(stages_fixture())), &out_dir).unwrap();

    assert_eq!(
        read(&out_dir.join("unmapped_ids.csv")),
        EXPECTED_UNMAPPED_IDS
    );
}

/// 4. `unknown_stages.csv`。
#[test]
fn unknown_stages_csv_は仕様どおり() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = prepared_db(&dir);
    let out_dir = dir.path().join("check");

    let conn = db::open(&db_path).unwrap();
    check::run_check(&conn, &options(Some(stages_fixture())), &out_dir).unwrap();

    assert_eq!(
        read(&out_dir.join("unknown_stages.csv")),
        EXPECTED_UNKNOWN_STAGES
    );
}

/// 5. 除外の表にある ID は `excluded` が 1。
#[test]
fn 除外の表にあるidは印が付く() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = prepared_db(&dir);
    let out_dir = dir.path().join("check");

    let conn = db::open(&db_path).unwrap();
    conn.execute(
        "INSERT INTO ops_identity_exclusions (source, external_id, reason)
         VALUES ('hubspot_owner', 'hs-owner-999', 'other')",
        [],
    )
    .unwrap();

    let summary = check::run_check(&conn, &options(Some(stages_fixture())), &out_dir).unwrap();

    assert_eq!(
        read(&out_dir.join("unmapped_ids.csv")),
        EXPECTED_UNMAPPED_IDS.replace("hs-owner-999,deal_role,1,0", "hs-owner-999,deal_role,1,1")
    );
    assert_eq!(summary.unmapped_ids_excluded, 1);
}

/// 6. `stages_file` なし。
#[test]
fn stages_file_が無ければ定義の消えたステージは調べない() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = prepared_db(&dir);
    let out_dir = dir.path().join("check");

    let conn = db::open(&db_path).unwrap();
    let summary = check::run_check(&conn, &options(None), &out_dir).unwrap();

    assert_eq!(summary.unknown_stage_rows, None);
    assert_eq!(summary.unknown_stages, None);
    let summary_csv = read(&out_dir.join("summary.csv"));
    assert!(summary_csv.contains("\nunknown_stage_rows,\n"));
    assert!(summary_csv.contains("\nunknown_stages,\n"));
    assert!(!out_dir.join("unknown_stages.csv").exists());
    assert_eq!(
        files(&out_dir),
        vec![
            "bulk_contact_minutes.csv".to_string(),
            "member_day_calls.csv".to_string(),
            "skipped_batches.csv".to_string(),
            "summary.csv".to_string(),
            "unmapped_ids.csv".to_string(),
        ]
    );
}

/// 7. `min_calls` = 20。
#[test]
fn min_calls_を変えると印が変わる() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = prepared_db(&dir);
    let out_dir = dir.path().join("check");

    let conn = db::open(&db_path).unwrap();
    let mut opts = options(Some(stages_fixture()));
    opts.min_calls = 20;
    let summary = check::run_check(&conn, &opts, &out_dir).unwrap();

    assert_eq!(summary.member_days, 8);
    assert_eq!(summary.member_days_flagged, 1);
}

/// 8. 2 月の期間。
#[test]
fn 期間の外は数えない() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = prepared_db(&dir);
    let out_dir = dir.path().join("check");

    let conn = db::open(&db_path).unwrap();
    let mut opts = options(Some(stages_fixture()));
    opts.from = "2027-02-01".to_string();
    opts.to = "2027-02-28".to_string();
    let summary = check::run_check(&conn, &opts, &out_dir).unwrap();

    assert_eq!(summary.zoom_calls, 1);
    assert_eq!(summary.member_days, 1);
    // サンプルの暦は 1 月だけ。
    assert_eq!(summary.calendar_days_missing, 28);
}

/// 9. エラーのときは `out_dir` に何も書かない（すでにあるファイルは変えない）。
#[test]
fn エラーのときは何も書かない() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = prepared_db(&dir);
    let conn = db::open(&db_path).unwrap();

    // from > to
    let out_dir = dir.path().join("from-after-to");
    let mut opts = options(Some(stages_fixture()));
    opts.from = "2027-02-01".to_string();
    assert!(check::run_check(&conn, &opts, &out_dir).is_err());
    assert!(!out_dir.exists());

    // out_dir にファイルがある
    let out_dir = dir.path().join("not-empty");
    std::fs::create_dir(&out_dir).unwrap();
    std::fs::write(out_dir.join("already.csv"), "そのまま").unwrap();
    assert!(check::run_check(&conn, &options(Some(stages_fixture())), &out_dir).is_err());
    assert_eq!(files(&out_dir), vec!["already.csv".to_string()]);
    assert_eq!(read(&out_dir.join("already.csv")), "そのまま");

    // stages_file の見出しが pipeline,stage だけ
    let bad_stages = dir.path().join("bad_stages.csv");
    std::fs::write(&bad_stages, "pipeline,stage\n21596025,52016153\n").unwrap();
    let out_dir = dir.path().join("bad-stages");
    assert!(check::run_check(&conn, &options(Some(bad_stages)), &out_dir).is_err());
    assert!(!out_dir.exists());
}

/// 10. DB を変えない。
#[test]
fn dbを変えない() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = prepared_db(&dir);
    let out_dir = dir.path().join("check");

    let conn = db::open(&db_path).unwrap();
    let tables = ["ops_funnel_events", "ops_activities", "ops_raw_records"];
    let before: Vec<i64> = tables.iter().map(|table| count(&conn, table)).collect();

    check::run_check(&conn, &options(Some(stages_fixture())), &out_dir).unwrap();

    let after: Vec<i64> = tables.iter().map(|table| count(&conn, table)).collect();
    assert_eq!(before, after);
}

/// レビュー指摘: 取り込み元の ID が空文字のときも、値が無いものと同じ 1 行にまとめる。
#[test]
fn 取り込み元のidが空文字でも1行にまとめる() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = prepared_db(&dir);
    let out_dir = dir.path().join("check");

    let conn = db::open(&db_path).unwrap();
    // 取り込み元の行の `data.user_id` が空文字の、担当が分からない発信を 1 件足す
    // （サンプルの 1 件は取り込み元の行が無く、`external_id` が空）。
    conn.execute(
        "INSERT INTO ops_raw_records
           (source, object_type, external_id, payload_json, source_updated_at, fetched_at, status, error_code)
         VALUES ('zoom_phone', 'call_log', 'rl13-empty-user',
                 '{\"source\":\"zoom_phone\",\"object_type\":\"call_log\",\"external_id\":\"rl13-empty-user\",\"data\":{\"user_id\":\"\"}}',
                 NULL, ?1, 'applied', NULL)",
        rusqlite::params![NOW],
    )
    .unwrap();
    let raw_id = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO ops_activities
           (source, source_activity_id, activity_type, member_id, occurred_at, occurred_date,
            direction, call_result, raw_id)
         VALUES ('zoom_phone', 'rl13-zc-empty', 'call', NULL, '2027-01-13T05:00:00Z', '2027-01-13',
                 'outbound', 'no_answer', ?1)",
        rusqlite::params![raw_id],
    )
    .unwrap();

    let summary = check::run_check(&conn, &options(Some(stages_fixture())), &out_dir).unwrap();

    assert_eq!(
        read(&out_dir.join("unmapped_ids.csv")),
        EXPECTED_UNMAPPED_IDS.replace(
            "zoom_phone_user,,activity,1,0",
            "zoom_phone_user,,activity,2,0"
        )
    );
    assert_eq!(summary.unmapped_ids, 2);
    assert_eq!(summary.zoom_calls_unmapped, 2);
}

/// CLI: 出力の 4 行目が `zoom_calls=34`・終了コード 0。`--from` が無いと終了コード 2。
#[test]
fn cli_ops_check() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = prepared_db(&dir);
    let out_dir = dir.path().join("check");

    let args = |extra: &[&str]| -> Vec<String> {
        let mut args = vec![
            "ops-check".to_string(),
            "--db".to_string(),
            db_path.to_string_lossy().to_string(),
        ];
        args.extend(extra.iter().map(|arg| arg.to_string()));
        args
    };

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = cli::run(
        &args(&[
            "--from",
            FROM,
            "--to",
            TO,
            "--out-dir",
            &out_dir.to_string_lossy(),
            "--stages",
            &stages_fixture().to_string_lossy(),
            "--min-calls",
            "5",
        ]),
        NOW,
        &mut out,
        &mut err,
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    let lines: Vec<String> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(lines.len(), 25);
    assert_eq!(lines[3], "zoom_calls=34");
    assert_eq!(read(&out_dir.join("summary.csv")), EXPECTED_SUMMARY);

    // `--from` が無いと終了コード 2（引数を読む段階で止まる。2026-12-19 RL18 で揃えた）。
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = cli::run(
        &args(&["--to", TO, "--out-dir", &out_dir.to_string_lossy()]),
        NOW,
        &mut out,
        &mut err,
    );
    assert_eq!(code, 2);
    assert!(out.is_empty());
}
