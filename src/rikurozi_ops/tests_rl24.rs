//! RL24 のテスト。
//!
//! テストはネットワークに出ない。受け渡しは RL11・RL12 のテストと同じく `fixtures/hubspot_export/`・
//! `fixtures/zoom_export/` を一時ディレクトリに写して使う（`manifest.json` の期間は HubSpot が
//! `2027-01-01`〜`2027-01-07`、Zoom が `2027-01-05`〜`2027-01-06`）。
//! `--org-provisional` のテストでは `fixtures/org/hubspot_owners.csv` を HubSpot の写しへ、
//! `fixtures/org/zoom_phone_users.csv` を Zoom の写しへ足す。
//! 値はすべて架空。`now` は `2027-01-12T03:00:00Z` に固定する。

use super::{
    batches, call_match, check, cli, cs, daily, db, derive, hubspot_export, ingest, org,
    zoom_export,
};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const NOW: &str = "2027-01-12T03:00:00Z";

/// HubSpot の写しの `manifest.json`（`fixtures/hubspot_export/manifest.json` と同じ値）。
const HUBSPOT_SINCE: &str = "2027-01-01";
const HUBSPOT_UNTIL: &str = "2027-01-07";
const HUBSPOT_FETCHED_AT: &str = "2027-01-08T00:00:00Z";
/// Zoom の写しの `manifest.json`（`fixtures/zoom_export/manifest.json` と同じ値）。
const ZOOM_SINCE: &str = "2027-01-05";
const ZOOM_UNTIL: &str = "2027-01-06";
const ZOOM_FETCHED_AT: &str = "2027-01-07T00:00:00Z";

/// 比べ合わせる表（仕様書のテスト 1）。
const TABLES: [&str; 5] = [
    "ops_raw_records",
    "ops_funnel_events",
    "ops_call_matches",
    "ops_list_batches",
    "ops_unit_memberships",
];

/// 1 回で流したあとの各表の行数（`ops_raw_records`・`ops_funnel_events`・`ops_call_matches`・
/// `ops_list_batches`・`ops_unit_memberships`）。
const EXPECTED_COUNTS: [i64; 5] = [15, 4, 0, 0, 6];

/// 仮のチームの所属の始まり（`org-provisional` の既定）。
const PROVISIONAL_FROM: &str = "2020-01-01";

/// 仮のチームのメンバー（`org-provisional` は `hs-{owner_id}` で作る。`hubspot_owners.csv` の
/// `hs-901` の人）。
const PROVISIONAL_MEMBER: &str = "hs-hs-901";

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

fn fixture_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/rikurozi_ops/fixtures")
        .join(name)
}

/// `fixtures/hubspot_export/` か `fixtures/zoom_export/` を一時ディレクトリに写す。
///
/// 担当者の一覧（`hubspot_owners.csv`・`zoom_phone_users.csv`）も足す（`--org-provisional` 用）。
fn copy_handoff(dir: &tempfile::TempDir, source: &str) -> PathBuf {
    let (from, owners) = match source {
        "hubspot" => ("hubspot_export", "hubspot_owners.csv"),
        _ => ("zoom_export", "zoom_phone_users.csv"),
    };
    let target = dir.path().join(source);
    std::fs::create_dir_all(&target).unwrap();
    for entry in std::fs::read_dir(fixture_dir(from)).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), target.join(entry.file_name())).unwrap();
    }
    std::fs::copy(fixture_dir("org").join(owners), target.join(owners)).unwrap();
    target
}

/// 空の DB を作ってマイグレーションを当てる。
fn open_db(dir: &tempfile::TempDir, name: &str) -> Connection {
    let mut conn = db::open(&dir.path().join(name)).unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    conn
}

/// 両方の写しを `--org-provisional` で流す指定。
fn options(hubspot: &Path, zoom: &Path, work: &Path) -> daily::DailyOptions {
    daily::DailyOptions {
        hubspot_dir: Some(hubspot.to_path_buf()),
        zoom_dir: Some(zoom.to_path_buf()),
        work_dir: work.to_path_buf(),
        org: Some(daily::OrgSource::Provisional),
        holidays: None,
        stages: None,
        allow_gap: false,
    }
}

#[derive(Debug)]
struct Run {
    summary: daily::DailySummary,
    log: String,
}

fn run_daily(conn: &mut Connection, opts: &daily::DailyOptions) -> Result<Run, String> {
    let mut log: Vec<u8> = Vec::new();
    match daily::run_daily(conn, opts, NOW, &mut log) {
        Ok(summary) => Ok(Run {
            summary,
            log: String::from_utf8(log).unwrap(),
        }),
        Err(e) => Err(format!("{e:#}")),
    }
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn write_json(path: &Path, value: &Value) {
    std::fs::write(path, value.to_string()).unwrap();
}

fn sha256_of(path: &Path) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(std::fs::read(path).unwrap()))
}

fn count(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
        row.get(0)
    })
    .unwrap()
}

fn counts(conn: &Connection) -> Vec<i64> {
    TABLES.iter().map(|table| count(conn, table)).collect()
}

/// 台帳の行（`source` の順）。
fn ledger_rows(conn: &Connection) -> Vec<(String, String, String, String, String, String)> {
    let mut stmt = conn
        .prepare(
            "SELECT source, since, until, fetched_at, manifest_sha256, imported_at
               FROM ops_handoff_imports ORDER BY source",
        )
        .unwrap();
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })
        .unwrap();
    rows.map(|row| row.unwrap()).collect()
}

/// 所属の行（`member_id`・`unit_id`・`valid_from`・`valid_to`）。
fn memberships(conn: &Connection) -> Vec<(String, String, String, Option<String>)> {
    let mut stmt = conn
        .prepare(
            "SELECT member_id, unit_id, valid_from, valid_to
               FROM ops_unit_memberships ORDER BY member_id, unit_id, valid_from",
        )
        .unwrap();
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap();
    rows.map(|row| row.unwrap()).collect()
}

/// `ops_list_batch_skips` の行（`day`・`member_id`・`list_key`・`deals`・`reason`・`detected_at`）。
fn skip_rows(conn: &Connection) -> Vec<(String, String, String, i64, String, String)> {
    let mut stmt = conn
        .prepare(
            "SELECT day, member_id, list_key, deals, reason, detected_at
               FROM ops_list_batch_skips ORDER BY day, member_id, list_key",
        )
        .unwrap();
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })
        .unwrap();
    rows.map(|row| row.unwrap()).collect()
}

fn run_cli(args: &[&str]) -> (i32, String, String) {
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = cli::run(&args, NOW, &mut out, &mut err);
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

/// README の「1 月の流し方」を 1 つずつ流す（`run-daily` との比べ合わせ用）。
///
/// 1. 変換して取り込む。
/// 2. 対応表（`org-provisional` を `--from` なしで）→ 付け直し → 暦（祝日の CSV が無いので流さない）。
/// 3. 出来事・照合・配布の回・CS。
/// 4. 点検。
fn manual_flow(conn: &mut Connection, hubspot: &Path, zoom: &Path, work: &Path) {
    std::fs::create_dir_all(work).unwrap();
    let hubspot_jsonl = work.join(format!("{HUBSPOT_UNTIL}-hubspot.jsonl"));
    let zoom_jsonl = work.join(format!("{HUBSPOT_UNTIL}-zoom_phone.jsonl"));
    {
        let mut file = std::fs::File::create(&hubspot_jsonl).unwrap();
        hubspot_export::export_dir(hubspot, &mut file).unwrap();
    }
    {
        let mut file = std::fs::File::create(&zoom_jsonl).unwrap();
        zoom_export::export_dir(zoom, &mut file).unwrap();
    }
    ingest::ingest_file(conn, &hubspot_jsonl, NOW).unwrap();
    ingest::ingest_file(conn, &zoom_jsonl, NOW).unwrap();

    let org_dir = work.join("org");
    org::provisional_org(
        &hubspot.join("hubspot_owners.csv"),
        Some(&zoom.join("zoom_phone_users.csv")),
        PROVISIONAL_FROM,
        &org_dir,
    )
    .unwrap();
    org::import_org(conn, &org_dir).unwrap();
    org::resolve_members(conn).unwrap();

    let rule_version = derive::rule_version_setting(conn).unwrap();
    derive::derive_funnel_events(conn, rule_version).unwrap();
    call_match::match_calls(conn, NOW).unwrap();
    batches::detect_batches_at(conn, NOW).unwrap();
    cs::sync_engagements(conn).unwrap();

    let check_options = check::CheckOptions {
        from: HUBSPOT_SINCE.to_string(),
        to: HUBSPOT_UNTIL.to_string(),
        min_calls: cli::DEFAULT_MIN_CALLS,
        stages_file: None,
    };
    check::run_check(conn, &check_options, &work.join("check")).unwrap();
}

/// 同じ人・同じ日・同じリストへ `deals` 件だけ付け替えた取引を足す（RL18 のテスト 11 と同じ形）。
fn add_assignments(
    conn: &Connection,
    first_deal_id: i64,
    deals: i64,
    member_id: &str,
    external_owner_id: &str,
    day: &str,
    import_name: &str,
) {
    for i in 0..deals {
        let deal_id = first_deal_id + i;
        let hubspot_deal_id = format!("rl24-assign-{deal_id}");
        conn.execute(
            "INSERT INTO ops_deals
               (deal_id, hubspot_deal_id, company_id, name, pipeline, stage, owner_member_id, created_at)
             VALUES (?1, ?2, NULL, ?3, 'default', 'appointmentscheduled', ?4, ?5)",
            params![
                deal_id,
                hubspot_deal_id,
                format!("架空取引 {hubspot_deal_id}"),
                member_id,
                format!("{day}T00:00:00Z"),
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ops_deal_roles (deal_id, role, member_id, external_owner_id, valid_from_at)
             VALUES (?1, 'owner', ?2, ?3, ?4)",
            params![
                deal_id,
                member_id,
                external_owner_id,
                format!("{day}T01:00:00Z")
            ],
        )
        .unwrap();
        for (name, value) in [
            ("hs_object_source", "IMPORT".to_string()),
            (
                "hs_object_source_detail_1",
                format!("{import_name} (1-{deals})"),
            ),
        ] {
            conn.execute(
                "INSERT INTO ops_deal_properties (deal_id, name, value) VALUES (?1, ?2, ?3)",
                params![deal_id, name, value],
            )
            .unwrap();
        }
    }
}

// ---------------------------------------------------------------------
// 1. 空の DB に両方の写しを流す
// ---------------------------------------------------------------------

#[test]
fn 空のdbに両方の写しを流すと台帳に2行入る() {
    let dir = tempfile::tempdir().unwrap();
    let hubspot = copy_handoff(&dir, "hubspot");
    let zoom = copy_handoff(&dir, "zoom");

    let mut conn = open_db(&dir, "daily.db");
    let run = run_daily(
        &mut conn,
        &options(&hubspot, &zoom, &dir.path().join("work-daily")),
    )
    .unwrap();

    // 台帳に 2 行（値は manifest と同じ。`imported_at` は `now`）。
    assert_eq!(
        ledger_rows(&conn),
        vec![
            (
                "hubspot".to_string(),
                HUBSPOT_SINCE.to_string(),
                HUBSPOT_UNTIL.to_string(),
                HUBSPOT_FETCHED_AT.to_string(),
                sha256_of(&hubspot.join("manifest.json")),
                NOW.to_string(),
            ),
            (
                "zoom_phone".to_string(),
                ZOOM_SINCE.to_string(),
                ZOOM_UNTIL.to_string(),
                ZOOM_FETCHED_AT.to_string(),
                sha256_of(&zoom.join("manifest.json")),
                NOW.to_string(),
            ),
        ]
    );
    assert!(run.summary.skipped.is_empty());
    assert_eq!(run.summary.recorded, 2);
    assert_eq!(run.summary.handoffs.len(), 2);
    assert_eq!(run.summary.handoffs[0].source, "hubspot");
    assert_eq!(run.summary.handoffs[1].source, "zoom_phone");

    // 同じ写しを README の「1 月の流し方」で 1 つずつ流した DB と、各表の行の数が同じ。
    let mut manual = open_db(&dir, "manual.db");
    manual_flow(
        &mut manual,
        &hubspot,
        &zoom,
        &dir.path().join("work-manual"),
    );
    assert_eq!(counts(&conn), counts(&manual));
    assert_eq!(counts(&conn), EXPECTED_COUNTS.to_vec());

    // 変換したファイルと点検の出力は `work_dir` に残る。
    assert!(dir
        .path()
        .join("work-daily")
        .join(format!("{HUBSPOT_UNTIL}-hubspot.jsonl"))
        .exists());
    assert!(dir
        .path()
        .join("work-daily")
        .join(format!("{HUBSPOT_UNTIL}-zoom_phone.jsonl"))
        .exists());
    assert!(dir
        .path()
        .join("work-daily")
        .join(format!("check-{HUBSPOT_UNTIL}"))
        .join("summary.csv")
        .exists());

    // 各段のログが 1 行ずつ出る。
    for step in [
        "manifest", "ledger", "export", "ingest", "org", "resolve", "derive", "match", "batches",
        "cs", "check", "record",
    ] {
        assert!(
            run.log
                .lines()
                .any(|line| line.starts_with(&format!("step={step} "))),
            "{step} の行がありません: {}",
            run.log
        );
    }
}

// ---------------------------------------------------------------------
// 2. 同じ写しをもう一度流す
// ---------------------------------------------------------------------

#[test]
fn 同じ写しをもう一度流すと両方飛ばす() {
    let dir = tempfile::tempdir().unwrap();
    let hubspot = copy_handoff(&dir, "hubspot");
    let zoom = copy_handoff(&dir, "zoom");

    let mut conn = open_db(&dir, "daily.db");
    let opts = options(&hubspot, &zoom, &dir.path().join("work"));
    run_daily(&mut conn, &opts).unwrap();
    let before_counts = counts(&conn);
    let before_ledger = ledger_rows(&conn);

    let again = run_daily(&mut conn, &opts).unwrap();
    assert_eq!(again.summary.skipped, vec!["hubspot", "zoom_phone"]);
    assert!(again.summary.ingested.is_empty(), "取り込みは流さない");
    assert!(again.summary.check.is_none(), "点検も流さない");
    assert_eq!(again.summary.recorded, 0);
    assert!(again.log.contains("step=skip source=hubspot"));
    assert!(again.log.contains("step=skip source=zoom_phone"));

    assert_eq!(counts(&conn), before_counts);
    assert_eq!(ledger_rows(&conn), before_ledger);
}

// ---------------------------------------------------------------------
// 3. 抜けと重なり
// ---------------------------------------------------------------------

#[test]
fn 抜けがあれば止まり重なりは流れる() {
    let dir = tempfile::tempdir().unwrap();
    let hubspot = copy_handoff(&dir, "hubspot");
    let zoom = copy_handoff(&dir, "zoom");
    let manifest = hubspot.join("manifest.json");

    let mut conn = open_db(&dir, "daily.db");
    let work = dir.path().join("work");
    run_daily(&mut conn, &options(&hubspot, &zoom, &work)).unwrap();
    let before_counts = counts(&conn);
    let before_ledger = ledger_rows(&conn);

    // 8 日が抜けている（前回の終わり 2027-01-07 の翌日は 2027-01-08）。
    let mut changed = read_json(&manifest);
    changed["since"] = json!("2027-01-09");
    changed["until"] = json!("2027-01-10");
    changed["fetched_at"] = json!("2027-01-11T00:00:00Z");
    write_json(&manifest, &changed);

    let error = run_daily(&mut conn, &options(&hubspot, &zoom, &work)).unwrap_err();
    assert!(error.contains("step=ledger failed"), "{error}");
    assert!(
        error.contains(
            "受け渡しの期間に抜けがあります（hubspot: 前回の終わり 2027-01-07、今回の始まり 2027-01-09）"
        ),
        "{error}"
    );
    assert_eq!(counts(&conn), before_counts, "止めれば何も変えない");
    assert_eq!(ledger_rows(&conn), before_ledger);

    // `--allow-gap` を付けると流れる。
    let mut allowed = options(&hubspot, &zoom, &work);
    allowed.allow_gap = true;
    run_daily(&mut conn, &allowed).unwrap();
    assert_eq!(ledger_rows(&conn).len(), 3);
    assert_eq!(count(&conn, "ops_handoff_imports"), 3);

    // 重なり（since = 2027-01-06）は `--allow-gap` なしで流れる。
    let mut overlap = read_json(&manifest);
    overlap["since"] = json!("2027-01-06");
    overlap["until"] = json!("2027-01-08");
    overlap["fetched_at"] = json!("2027-01-12T00:00:00Z");
    write_json(&manifest, &overlap);
    let run = run_daily(&mut conn, &options(&hubspot, &zoom, &work)).unwrap();
    assert_eq!(
        run.summary.skipped,
        vec!["zoom_phone"],
        "HubSpot だけ取り込む"
    );
    assert_eq!(ledger_rows(&conn).len(), 4);
}

// ---------------------------------------------------------------------
// 4. 変換の段で失敗する
// ---------------------------------------------------------------------

#[test]
fn 変換で止まれば台帳に書かない() {
    let dir = tempfile::tempdir().unwrap();
    let hubspot = copy_handoff(&dir, "hubspot");
    let zoom = copy_handoff(&dir, "zoom");
    let manifest = hubspot.join("manifest.json");
    let original = std::fs::read(&manifest).unwrap();

    let mut conn = open_db(&dir, "daily.db");
    let work = dir.path().join("work");

    // `counts` を中身と合わない値にする（RL11 のテストで失敗になる形）。
    let mut broken = read_json(&manifest);
    broken["counts"]["deals"] = json!(999);
    write_json(&manifest, &broken);

    let error = run_daily(&mut conn, &options(&hubspot, &zoom, &work)).unwrap_err();
    assert!(error.contains("step=export failed"), "{error}");
    assert!(error.contains("manifest の件数と合いません"), "{error}");
    assert_eq!(ledger_rows(&conn).len(), 0, "台帳には書かない");
    assert_eq!(count(&conn, "ops_raw_records"), 0, "取り込みもしていない");
    assert!(
        !work.join(format!("{HUBSPOT_UNTIL}-hubspot.jsonl")).exists(),
        "書きかけたファイルは残さない"
    );

    // `counts` を直して流し直すと最後まで流れる。
    std::fs::write(&manifest, &original).unwrap();
    let run = run_daily(&mut conn, &options(&hubspot, &zoom, &work)).unwrap();
    assert_eq!(run.summary.recorded, 2);
    assert_eq!(ledger_rows(&conn).len(), 2);
    assert_eq!(counts(&conn), EXPECTED_COUNTS.to_vec());
}

// ---------------------------------------------------------------------
// 5. 仮のチームの所属は既定の from から
// ---------------------------------------------------------------------

#[test]
fn 仮のチームの所属は既定のfromから始まる() {
    let dir = tempfile::tempdir().unwrap();
    let hubspot = copy_handoff(&dir, "hubspot");
    let zoom = copy_handoff(&dir, "zoom");
    let manifest = hubspot.join("manifest.json");

    let mut conn = open_db(&dir, "daily.db");
    let work = dir.path().join("work");
    run_daily(&mut conn, &options(&hubspot, &zoom, &work)).unwrap();

    let rows = memberships(&conn);
    assert!(!rows.is_empty(), "所属が入る");
    assert!(rows.iter().all(|row| row.2 == PROVISIONAL_FROM), "{rows:?}");

    // 重なりを流したあとも同じ。
    let mut overlap = read_json(&manifest);
    overlap["since"] = json!("2027-01-06");
    overlap["until"] = json!("2027-01-08");
    overlap["fetched_at"] = json!("2027-01-12T00:00:00Z");
    write_json(&manifest, &overlap);
    run_daily(&mut conn, &options(&hubspot, &zoom, &work)).unwrap();

    let after = memberships(&conn);
    assert_eq!(after, rows, "所属の行は毎日同じになる");
}

// ---------------------------------------------------------------------
// 6. 所属のある DB に流しても所属が動かない
// ---------------------------------------------------------------------

#[test]
fn 所属のあるdbに流しても所属が動かない() {
    let dir = tempfile::tempdir().unwrap();
    let hubspot = copy_handoff(&dir, "hubspot");
    let zoom = copy_handoff(&dir, "zoom");

    // README の「1 月の流し方」で所属を入れた DB。
    let mut conn = open_db(&dir, "ops.db");
    manual_flow(&mut conn, &hubspot, &zoom, &dir.path().join("work-manual"));
    let before = memberships(&conn);
    assert!(!before.is_empty());

    // 同じ受け渡しを `run-daily --org-provisional` で流す（台帳は空なので、変換から流れる）。
    let run = run_daily(
        &mut conn,
        &options(&hubspot, &zoom, &dir.path().join("work-daily")),
    )
    .unwrap();
    assert_eq!(run.summary.recorded, 2);
    assert_eq!(memberships(&conn), before);
    assert_eq!(counts(&conn), EXPECTED_COUNTS.to_vec());
}

// ---------------------------------------------------------------------
// 7. 点検で止まったとき
// ---------------------------------------------------------------------

#[test]
fn 点検で止まれば台帳に書かない() {
    let dir = tempfile::tempdir().unwrap();
    let hubspot = copy_handoff(&dir, "hubspot");
    let zoom = copy_handoff(&dir, "zoom");

    let mut conn = open_db(&dir, "daily.db");
    let work = dir.path().join("work");

    // `--stages` に無いファイルを渡す。
    let mut opts = options(&hubspot, &zoom, &work);
    opts.stages = Some(dir.path().join("ないステージ一覧.csv"));
    let error = run_daily(&mut conn, &opts).unwrap_err();
    assert!(error.contains("step=check failed"), "{error}");
    assert_eq!(ledger_rows(&conn).len(), 0, "台帳には行が無い");

    // `--stages` を直して流し直すと、3 からやり直して最後まで流れる。
    opts.stages = None;
    let run = run_daily(&mut conn, &opts).unwrap();
    assert_eq!(run.summary.recorded, 2);
    assert_eq!(ledger_rows(&conn).len(), 2);
    assert_eq!(counts(&conn), EXPECTED_COUNTS.to_vec());
}

// ---------------------------------------------------------------------
// 8. 同じ受け渡しで中身が違う
// ---------------------------------------------------------------------

#[test]
fn 同じ受け渡しで中身が違えば止まる() {
    let dir = tempfile::tempdir().unwrap();
    let hubspot = copy_handoff(&dir, "hubspot");
    let zoom = copy_handoff(&dir, "zoom");
    let manifest = hubspot.join("manifest.json");

    let mut conn = open_db(&dir, "daily.db");
    let work = dir.path().join("work");
    run_daily(&mut conn, &options(&hubspot, &zoom, &work)).unwrap();
    let before_counts = counts(&conn);
    let before_ledger = ledger_rows(&conn);

    // `since`・`until`・`fetched_at` を変えずに、別の項目（`pipelines` の並び）を変える。
    let mut changed = read_json(&manifest);
    changed["pipelines"] = json!(["default", "22417753", "21724969"]);
    write_json(&manifest, &changed);

    let error = run_daily(&mut conn, &options(&hubspot, &zoom, &work)).unwrap_err();
    assert!(error.contains("step=ledger failed"), "{error}");
    assert!(
        error.contains(&format!(
            "同じ受け渡し（hubspot: {HUBSPOT_SINCE}〜{HUBSPOT_UNTIL}、{HUBSPOT_FETCHED_AT}）の中身が前に取り込んだものと違います"
        )),
        "{error}"
    );
    assert_eq!(counts(&conn), before_counts);
    assert_eq!(ledger_rows(&conn), before_ledger);
}

// ---------------------------------------------------------------------
// 9. 配布の回の検出の時刻
// ---------------------------------------------------------------------

#[test]
fn 配布の回の検出の時刻はnowになる() {
    let dir = tempfile::tempdir().unwrap();
    let hubspot = copy_handoff(&dir, "hubspot");
    let zoom = copy_handoff(&dir, "zoom");

    let mut conn = open_db(&dir, "daily.db");

    // 付け替えの行が人を参照するので、先に仮のチームを入れておく。
    let org_dir = dir.path().join("org");
    org::provisional_org(
        &hubspot.join("hubspot_owners.csv"),
        Some(&zoom.join("zoom_phone_users.csv")),
        PROVISIONAL_FROM,
        &org_dir,
    )
    .unwrap();
    org::import_org(&mut conn, &org_dir).unwrap();

    // 上限を 1 にする（RL18 のテスト 11 と同じ考え方）。
    conn.execute(
        "UPDATE ops_settings SET value = '1' WHERE key = 'list_batch.max_deals'",
        [],
    )
    .unwrap();

    // 1 つのまとまりに 2 件の付け替えがある取引を足す。
    add_assignments(
        &conn,
        5000,
        2,
        PROVISIONAL_MEMBER,
        "hs-901",
        "2027-01-05",
        "RL24リスト",
    );

    run_daily(
        &mut conn,
        &options(&hubspot, &zoom, &dir.path().join("work")),
    )
    .unwrap();

    assert_eq!(
        skip_rows(&conn),
        vec![(
            "2027-01-05".to_string(),
            PROVISIONAL_MEMBER.to_string(),
            "hubspot_import:RL24リスト".to_string(),
            2,
            "too_many".to_string(),
            NOW.to_string(),
        )]
    );
}

// ---------------------------------------------------------------------
// 11. 暦の段（`--holidays`）
// ---------------------------------------------------------------------

/// 暦の段は、今回の `since` の月から `until` の翌月まで入れる（祝日の CSV があるときだけ）。
#[test]
fn 暦はsinceの月からuntilの翌月まで入る() {
    let dir = tempfile::tempdir().unwrap();
    let hubspot = copy_handoff(&dir, "hubspot");
    let zoom = copy_handoff(&dir, "zoom");

    // 祝日の CSV が無ければ暦は入れない。
    let mut without = open_db(&dir, "without.db");
    let run = run_daily(
        &mut without,
        &options(&hubspot, &zoom, &dir.path().join("work-without")),
    )
    .unwrap();
    assert!(run.summary.calendar.is_none(), "暦の段は流さない");
    assert_eq!(count(&without, "ops_calendar_days"), 0);
    assert!(!run.log.contains("step=calendar "), "{}", run.log);

    // あれば、今回の since（2027-01-01）の月から until（2027-01-07）の翌月（2027-02）まで。
    let mut conn = open_db(&dir, "with.db");
    let mut opts = options(&hubspot, &zoom, &dir.path().join("work-with"));
    opts.holidays = Some(fixture_dir("org").join("holidays.csv"));
    let run = run_daily(&mut conn, &opts).unwrap();

    // 2027-01（31 日）と 2027-02（28 日）。営業日は 19 + 19。
    assert_eq!(
        run.summary.calendar,
        Some(org::CalendarSummary {
            days: 59,
            business_days: 38,
            holidays_outside: 0,
        })
    );
    assert!(
        run.log
            .contains("step=calendar days=59 business_days=38 holidays_outside=0"),
        "{}",
        run.log
    );

    let months: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT DISTINCT month FROM ops_calendar_days ORDER BY month")
            .unwrap();
        let rows = stmt.query_map([], |row| row.get(0)).unwrap();
        rows.map(|row| row.unwrap()).collect()
    };
    assert_eq!(months, vec!["2027-01".to_string(), "2027-02".to_string()]);
    assert_eq!(count(&conn, "ops_calendar_days"), 59);

    let (first, last): (String, String) = conn
        .query_row(
            "SELECT MIN(day), MAX(day) FROM ops_calendar_days",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(first, "2027-01-01");
    assert_eq!(last, "2027-02-28", "until の翌月まで。3 月以降は入らない");

    // 祝日の行は CSV のとおり（`is_business_day = 0`・`note` 付き）。
    let holiday_rows: Vec<(String, i64, String)> = {
        let mut stmt = conn
            .prepare(
                "SELECT day, is_business_day, note FROM ops_calendar_days
                  WHERE note IS NOT NULL ORDER BY day",
            )
            .unwrap();
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap();
        rows.map(|row| row.unwrap()).collect()
    };
    assert_eq!(
        holiday_rows,
        vec![
            ("2027-01-01".to_string(), 0, "元日".to_string()),
            ("2027-01-11".to_string(), 0, "成人の日".to_string()),
            ("2027-02-11".to_string(), 0, "建国記念の日".to_string()),
        ]
    );

    // 暦が入るので、点検の「暦の無い日」は 0。
    assert_eq!(run.summary.check.unwrap().calendar_days_missing, 0);
}

// ---------------------------------------------------------------------
// 10. CLI
// ---------------------------------------------------------------------

#[test]
fn cliの引数の誤りは終了コード2() {
    let dir = tempfile::tempdir().unwrap();
    let hubspot = copy_handoff(&dir, "hubspot");
    let zoom = copy_handoff(&dir, "zoom");
    let db = dir.path().join("ops.db");
    let work = dir.path().join("work");
    let org_dir = dir.path().join("org-dir");
    let (db, work, org_dir) = (
        db.to_str().unwrap(),
        work.to_str().unwrap(),
        org_dir.to_str().unwrap(),
    );
    let (hubspot, zoom) = (hubspot.to_str().unwrap(), zoom.to_str().unwrap());

    // `--org-dir` と `--org-provisional` の両方。
    let (code, _, err) = run_cli(&[
        "run-daily",
        "--db",
        db,
        "--hubspot",
        hubspot,
        "--zoom",
        zoom,
        "--work-dir",
        work,
        "--org-dir",
        org_dir,
        "--org-provisional",
    ]);
    assert_eq!(code, 2, "{err}");
    assert!(!db_path_exists(&dir), "DB を作らない");

    // `--hubspot` も `--zoom` も無い。
    let (code, _, err) = run_cli(&["run-daily", "--db", db, "--work-dir", work]);
    assert_eq!(code, 2, "{err}");

    // `--work-dir` が無い。
    let (code, _, _) = run_cli(&["run-daily", "--db", db, "--hubspot", hubspot]);
    assert_eq!(code, 2);

    // 知らない引数。
    let (code, _, _) = run_cli(&[
        "run-daily",
        "--db",
        db,
        "--hubspot",
        hubspot,
        "--work-dir",
        work,
        "--しらない",
        "x",
    ]);
    assert_eq!(code, 2);
}

/// テスト用の DB ファイルが作られたか。
fn db_path_exists(dir: &tempfile::TempDir) -> bool {
    dir.path().join("ops.db").exists()
}

/// `--org-provisional` のときは `--hubspot` と `--zoom` の両方が要る（片方なら終了コード 2）。
///
/// 片方だけの日に組織の段を流すと、`import_org` が対応表を入れ直して Zoom との対応と
/// Zoom だけの人の所属が落ちるため（PR #637 のレビューで (a) に決定）。
#[test]
fn 仮のチームのときは両方の受け渡しが要る() {
    let dir = tempfile::tempdir().unwrap();
    let hubspot = copy_handoff(&dir, "hubspot");
    let zoom = copy_handoff(&dir, "zoom");
    let db = dir.path().join("ops.db");
    let work = dir.path().join("work");
    let (db, work) = (db.to_str().unwrap(), work.to_str().unwrap());
    let (hubspot, zoom) = (hubspot.to_str().unwrap(), zoom.to_str().unwrap());

    // `--zoom` だけ。
    let (code, out, err) = run_cli(&[
        "run-daily",
        "--db",
        db,
        "--zoom",
        zoom,
        "--work-dir",
        work,
        "--org-provisional",
    ]);
    assert_eq!(code, 2, "{err}");
    assert!(out.is_empty(), "何も流さない: {out}");
    assert!(!db_path_exists(&dir), "DB を作らない");

    // `--hubspot` だけ。
    let (code, out, err) = run_cli(&[
        "run-daily",
        "--db",
        db,
        "--hubspot",
        hubspot,
        "--work-dir",
        work,
        "--org-provisional",
    ]);
    assert_eq!(code, 2, "{err}");
    assert!(out.is_empty(), "何も流さない: {out}");
    assert!(!db_path_exists(&dir), "DB を作らない");
    assert!(
        !dir.path().join("work").exists(),
        "作業ディレクトリも作らない"
    );

    // 止めるのは `--org-provisional` のときだけ。`--org-dir` なら片方の受け渡しでも流れる。
    let org_dir = dir.path().join("org-dir");
    org::provisional_org(
        &dir.path().join("hubspot").join("hubspot_owners.csv"),
        Some(&dir.path().join("zoom").join("zoom_phone_users.csv")),
        PROVISIONAL_FROM,
        &org_dir,
    )
    .unwrap();
    let (code, out, err) = run_cli(&[
        "run-daily",
        "--db",
        db,
        "--zoom",
        zoom,
        "--work-dir",
        work,
        "--org-dir",
        org_dir.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.lines().last(), Some("done"));
    assert!(out.contains("step=record written=1"), "{out}");
}

#[test]
fn cliで最後まで流れdoneが出る() {
    let dir = tempfile::tempdir().unwrap();
    let hubspot = copy_handoff(&dir, "hubspot");
    let zoom = copy_handoff(&dir, "zoom");
    let db = dir.path().join("ops.db");
    let work = dir.path().join("work");

    let (code, out, err) = run_cli(&[
        "run-daily",
        "--db",
        db.to_str().unwrap(),
        "--hubspot",
        hubspot.to_str().unwrap(),
        "--zoom",
        zoom.to_str().unwrap(),
        "--work-dir",
        work.to_str().unwrap(),
        "--org-provisional",
    ]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.lines().last(), Some("done"));
    assert!(out.contains("step=record written=2"), "{out}");

    // 2 回目は両方飛ばして `done`。
    let (code, out, err) = run_cli(&[
        "run-daily",
        "--db",
        db.to_str().unwrap(),
        "--hubspot",
        hubspot.to_str().unwrap(),
        "--zoom",
        zoom.to_str().unwrap(),
        "--work-dir",
        work.to_str().unwrap(),
        "--org-provisional",
    ]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("step=skip source=hubspot"), "{out}");
    assert!(out.contains("step=skip source=zoom_phone"), "{out}");
    assert_eq!(out.lines().last(), Some("done"));

    // 失敗は終了コード 1 で、どの段で止まったかを標準エラーへ（台帳の無い別の DB で、変換の段を壊す）。
    let manifest = hubspot.join("manifest.json");
    let original = std::fs::read(&manifest).unwrap();
    let mut broken = read_json(&manifest);
    broken["counts"]["deals"] = json!(999);
    write_json(&manifest, &broken);
    let other_db = dir.path().join("other.db");
    let (code, out, err) = run_cli(&[
        "run-daily",
        "--db",
        other_db.to_str().unwrap(),
        "--hubspot",
        hubspot.to_str().unwrap(),
        "--work-dir",
        work.to_str().unwrap(),
    ]);
    assert_eq!(code, 1);
    assert!(err.contains("step=export failed"), "{err}");
    // 止まるまでの段の行は標準出力へ、`done` は出さない。
    assert!(out.contains("step=manifest "), "{out}");
    assert!(out.contains("step=ledger "), "{out}");
    assert!(!out.contains("done"), "{out}");
    std::fs::write(&manifest, &original).unwrap();
}
