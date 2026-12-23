//! RL36 のテスト（`run-daily` に CS の分類と MTG の取り込みを足す）。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL36-run-daily-cs.md`
//!
//! DB は RL09 のテストと同じ準備（`migrate` → `load_sample` → `ingest(rl04/rl05)` →
//! `derive_funnel_events(1)` → `sync_engagements` → `ingest(rl06)`）で、CS の案件と納品管理の
//! ステージの記録はあるが、分類と MTG はまだ無い状態にする。受け渡しは RL24 のテストと同じく
//! `fixtures/hubspot_export/`・`fixtures/zoom_export/` を一時ディレクトリに写して使う。
//! 値はすべて架空。

use super::{cli, cs, cs_meetings, daily, db, derive, ingest};
use rusqlite::{params, Connection};
use serde_json::Value;
use std::path::{Path, PathBuf};

const NOW_RL04: &str = "2027-01-14T03:00:00Z";
const NOW_RL05: &str = "2027-01-14T03:10:00Z";
const NOW_RL06: &str = "2027-02-18T01:00:00Z";
/// 1 回目の `run-daily` の時刻。
const NOW_DAILY: &str = "2027-02-19T03:00:00Z";
/// 2 回目の `run-daily` の時刻。
const NOW_DAILY_2: &str = "2027-02-20T03:00:00Z";

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

fn fixture_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/rikurozi_ops/fixtures")
        .join(name)
}

/// `fixtures/hubspot_export/` か `fixtures/zoom_export/` を一時ディレクトリの `name` に写す。
fn copy_handoff(dir: &Path, source: &str, name: &str) -> PathBuf {
    let from = match source {
        "hubspot" => "hubspot_export",
        _ => "zoom_export",
    };
    let target = dir.join(name);
    std::fs::create_dir_all(&target).unwrap();
    for entry in std::fs::read_dir(fixture_dir(from)).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), target.join(entry.file_name())).unwrap();
    }
    target
}

/// 受け渡しの `manifest.json` の `fetched_at` を変える（同じ期間を出し直した受け渡しにする）。
fn set_fetched_at(handoff: &Path, fetched_at: &str) {
    let path = handoff.join("manifest.json");
    let mut value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    value["fetched_at"] = Value::String(fetched_at.to_string());
    std::fs::write(&path, value.to_string()).unwrap();
}

/// CS の案件と納品管理のステージの記録がある DB（分類と MTG はまだ無い）。
fn prepared(path: &Path) -> Connection {
    let mut conn = db::open(path).unwrap();
    db::migrate(&mut conn, NOW_RL04).unwrap();
    db::load_sample(&mut conn).unwrap();
    for (file, now) in [("rl04.jsonl", NOW_RL04), ("rl05.jsonl", NOW_RL05)] {
        ingest::ingest_file(&mut conn, &fixture_dir("ingest").join(file), now).unwrap();
    }
    derive::derive_funnel_events(&mut conn, 1).unwrap();
    assert_eq!(cs::sync_engagements(&mut conn).unwrap(), 6);
    ingest::ingest_file(
        &mut conn,
        &fixture_dir("ingest").join("rl06.jsonl"),
        NOW_RL06,
    )
    .unwrap();
    assert_eq!(count(&conn, "ops_cs_classifications"), 0);
    assert_eq!(count(&conn, "ops_cs_meetings"), 0);
    conn
}

/// 両方の受け渡しを流す指定（組織は流さない。`load_sample` の組織のまま）。
fn options(hubspot: &Path, zoom: &Path, work: &Path) -> daily::DailyOptions {
    daily::DailyOptions {
        hubspot_dir: Some(hubspot.to_path_buf()),
        zoom_dir: Some(zoom.to_path_buf()),
        work_dir: work.to_path_buf(),
        org: None,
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

fn run_daily(conn: &mut Connection, opts: &daily::DailyOptions, now: &str) -> Result<Run, String> {
    let mut log: Vec<u8> = Vec::new();
    match daily::run_daily(conn, opts, now, &mut log) {
        Ok(summary) => Ok(Run {
            summary,
            log: String::from_utf8(log).unwrap(),
        }),
        Err(e) => Err(format!("{e:#}")),
    }
}

fn count(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
        row.get(0)
    })
    .unwrap()
}

/// 分類の行（取引の番号・軸・値・方法・決めた人。時刻は除く）。
fn classifications(conn: &Connection) -> Vec<(String, String, String, String, String)> {
    let mut stmt = conn
        .prepare(
            "SELECT d.hubspot_deal_id, c.axis, c.value, c.method, c.decided_by
               FROM ops_cs_classifications c
               JOIN ops_cs_engagements e ON e.engagement_id = c.engagement_id
               JOIN ops_deals d ON d.deal_id = e.deal_id
              ORDER BY d.hubspot_deal_id, c.axis, c.decided_at, c.value",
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
            ))
        })
        .unwrap();
    rows.map(|row| row.unwrap()).collect()
}

/// 分類の行（時刻も含めて全部の列）。
fn classification_rows(conn: &Connection) -> Vec<(i64, String, String, String, String, String)> {
    let mut stmt = conn
        .prepare(
            "SELECT engagement_id, axis, value, method, decided_by, decided_at
               FROM ops_cs_classifications ORDER BY engagement_id, axis, decided_at",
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

type MeetingRow = (
    String,
    String,
    Option<i64>,
    Option<String>,
    Option<String>,
    String,
    Option<String>,
);

/// MTG の行（取引の番号・種類・回・実施の時刻・実施日・出どころ・記録のキー）。
fn meetings(conn: &Connection) -> Vec<MeetingRow> {
    let mut stmt = conn
        .prepare(
            "SELECT d.hubspot_deal_id, m.kind, m.seq, m.held_at, m.held_date, m.source, m.source_key
               FROM ops_cs_meetings m
               JOIN ops_cs_engagements e ON e.engagement_id = m.engagement_id
               JOIN ops_deals d ON d.deal_id = e.deal_id
              ORDER BY d.hubspot_deal_id, m.kind, m.seq, m.source_key",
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
                row.get(6)?,
            ))
        })
        .unwrap();
    rows.map(|row| row.unwrap()).collect()
}

fn ledger_count(conn: &Connection) -> i64 {
    count(conn, "ops_handoff_imports")
}

/// `log` の中で `step=<名前> ` で始まる行の位置。
fn line_index(log: &str, step: &str) -> usize {
    log.lines()
        .position(|line| line.starts_with(&format!("step={step} ")))
        .unwrap_or_else(|| panic!("step={step} の行がありません: {log}"))
}

// ---------------------------------------------------------------------
// 1. 1 回目で分類と MTG が入る（手で流したときと同じ）
// ---------------------------------------------------------------------

#[test]
fn run_dailyで分類とmtgが入り手で流したときと同じ() {
    let dir = tempfile::tempdir().unwrap();
    let hubspot = copy_handoff(dir.path(), "hubspot", "hubspot");
    let zoom = copy_handoff(dir.path(), "zoom", "zoom");

    let mut conn = prepared(&dir.path().join("daily.db"));
    let run = run_daily(
        &mut conn,
        &options(&hubspot, &zoom, &dir.path().join("work")),
        NOW_DAILY,
    )
    .unwrap();

    // 比べる相手: 同じ準備の DB で、CLI の `cs-classify`・`cs-meetings-sync` と同じ関数を手で流す。
    let mut manual = prepared(&dir.path().join("manual.db"));
    let written = cs::classify_auto(&mut manual, NOW_DAILY).unwrap();
    let synced = cs_meetings::sync_meetings(&mut manual).unwrap();

    assert!(written > 0, "架空のサンプルで分類が 1 行以上書かれる");
    assert!(synced.created > 0, "架空のサンプルで MTG が 1 件以上できる");
    assert_eq!(run.summary.classified, Some(written));
    assert_eq!(run.summary.meetings, Some(synced));
    assert_eq!(classifications(&conn), classifications(&manual));
    assert_eq!(meetings(&conn), meetings(&manual));
    // 自動の分類の時刻は `run-daily` の `now`。
    assert_eq!(
        classification_rows(&conn)
            .iter()
            .filter(|row| row.5 != NOW_DAILY)
            .count(),
        0
    );

    // ログの行と順（CS の案件 → 分類 → MTG → 点検 → 台帳）。
    assert!(run
        .log
        .contains(&format!("step=cs_classify written={written}\n")));
    assert!(run.log.contains(&format!(
        "step=cs_meetings created={} filled={}\n",
        synced.created, synced.filled
    )));
    let order: Vec<usize> = ["cs", "cs_classify", "cs_meetings", "check", "record"]
        .iter()
        .map(|step| line_index(&run.log, step))
        .collect();
    assert!(
        order.windows(2).all(|pair| pair[0] < pair[1]),
        "{}",
        run.log
    );
    assert_eq!(run.summary.recorded, 2);
    assert_eq!(ledger_count(&conn), 2);
}

// ---------------------------------------------------------------------
// 2. 2 回目（出し直した受け渡し）では分類と MTG が増えない
// ---------------------------------------------------------------------

#[test]
fn 出し直した受け渡しで2回目を流しても分類とmtgは変わらない() {
    let dir = tempfile::tempdir().unwrap();
    let hubspot = copy_handoff(dir.path(), "hubspot", "hubspot");
    let zoom = copy_handoff(dir.path(), "zoom", "zoom");

    let mut conn = prepared(&dir.path().join("daily.db"));
    run_daily(
        &mut conn,
        &options(&hubspot, &zoom, &dir.path().join("work")),
        NOW_DAILY,
    )
    .unwrap();
    let before_classifications = classification_rows(&conn);
    let before_meetings = meetings(&conn);

    // 同じ期間を出し直した受け渡し（`fetched_at` だけ違う）。台帳に無いので、取り込みから流れる。
    let hubspot2 = copy_handoff(dir.path(), "hubspot", "hubspot-2");
    let zoom2 = copy_handoff(dir.path(), "zoom", "zoom-2");
    set_fetched_at(&hubspot2, "2027-02-20T00:00:00Z");
    set_fetched_at(&zoom2, "2027-02-20T00:00:00Z");
    let again = run_daily(
        &mut conn,
        &options(&hubspot2, &zoom2, &dir.path().join("work")),
        NOW_DAILY_2,
    )
    .unwrap();

    assert!(again.summary.skipped.is_empty());
    assert_eq!(again.summary.classified, Some(0));
    assert_eq!(
        again.summary.meetings,
        Some(cs_meetings::SyncMeetingsSummary {
            created: 0,
            filled: 0
        })
    );
    assert!(again.log.contains("step=cs_classify written=0\n"));
    assert!(again.log.contains("step=cs_meetings created=0 filled=0\n"));
    assert_eq!(classification_rows(&conn), before_classifications);
    assert_eq!(meetings(&conn), before_meetings);
    assert_eq!(ledger_count(&conn), 4);
}

// ---------------------------------------------------------------------
// 3. 同じ受け渡しをもう一度流すと、分類と MTG も流さない
// ---------------------------------------------------------------------

#[test]
fn 取り込み済みの受け渡しなら分類とmtgも流さない() {
    let dir = tempfile::tempdir().unwrap();
    let hubspot = copy_handoff(dir.path(), "hubspot", "hubspot");
    let zoom = copy_handoff(dir.path(), "zoom", "zoom");
    let opts = options(&hubspot, &zoom, &dir.path().join("work"));

    let mut conn = prepared(&dir.path().join("daily.db"));
    run_daily(&mut conn, &opts, NOW_DAILY).unwrap();
    let before_classifications = classification_rows(&conn);
    let before_meetings = meetings(&conn);

    let again = run_daily(&mut conn, &opts, NOW_DAILY_2).unwrap();
    assert_eq!(again.summary.skipped, vec!["hubspot", "zoom_phone"]);
    assert_eq!(again.summary.classified, None);
    assert_eq!(again.summary.meetings, None);
    assert!(!again.log.contains("step=cs_classify "), "{}", again.log);
    assert!(!again.log.contains("step=cs_meetings "), "{}", again.log);
    assert_eq!(classification_rows(&conn), before_classifications);
    assert_eq!(meetings(&conn), before_meetings);
}

// ---------------------------------------------------------------------
// 4. 人の分類は上書きしない
// ---------------------------------------------------------------------

#[test]
fn 人の分類はrun_dailyで上書きしない() {
    let dir = tempfile::tempdir().unwrap();
    let hubspot = copy_handoff(dir.path(), "hubspot", "hubspot");
    let zoom = copy_handoff(dir.path(), "zoom", "zoom");

    let mut conn = prepared(&dir.path().join("daily.db"));
    run_daily(
        &mut conn,
        &options(&hubspot, &zoom, &dir.path().join("work")),
        NOW_DAILY,
    )
    .unwrap();

    // 契約の回が自動で付いた案件を 1 つ選び、人が別の値に直す。
    let (engagement_id, value): (i64, String) = conn
        .query_row(
            "SELECT engagement_id, value FROM ops_cs_classifications
              WHERE axis = 'contract_round' ORDER BY engagement_id LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let other: String = conn
        .query_row(
            "SELECT value FROM ops_cs_class_values
              WHERE axis = 'contract_round' AND value <> ?1 ORDER BY value LIMIT 1",
            params![value],
            |row| row.get(0),
        )
        .unwrap();
    cs::classify_manual(
        &mut conn,
        engagement_id,
        "contract_round",
        &other,
        "m-006",
        "2027-02-19T05:00:00Z",
    )
    .unwrap();
    let before = classification_rows(&conn);

    let hubspot2 = copy_handoff(dir.path(), "hubspot", "hubspot-2");
    let zoom2 = copy_handoff(dir.path(), "zoom", "zoom-2");
    set_fetched_at(&hubspot2, "2027-02-20T00:00:00Z");
    set_fetched_at(&zoom2, "2027-02-20T00:00:00Z");
    let again = run_daily(
        &mut conn,
        &options(&hubspot2, &zoom2, &dir.path().join("work")),
        NOW_DAILY_2,
    )
    .unwrap();
    assert_eq!(again.summary.classified, Some(0));
    assert_eq!(classification_rows(&conn), before);
    let current: (String, String) = conn
        .query_row(
            "SELECT value, method FROM ops_v_cs_current_classification
              WHERE engagement_id = ?1 AND axis = 'contract_round'",
            params![engagement_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(current, (other, "manual".to_string()));
}

// ---------------------------------------------------------------------
// 5. 分類で止まったとき
// ---------------------------------------------------------------------

#[test]
fn 分類で止まれば台帳に書かずmtgも流さない() {
    let dir = tempfile::tempdir().unwrap();
    let hubspot = copy_handoff(dir.path(), "hubspot", "hubspot");
    let zoom = copy_handoff(dir.path(), "zoom", "zoom");
    let opts = options(&hubspot, &zoom, &dir.path().join("work"));

    let mut conn = prepared(&dir.path().join("daily.db"));
    let version: String = conn
        .query_row(
            "SELECT value FROM ops_settings WHERE key = 'cs_pattern.rule_version'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    conn.execute(
        "UPDATE ops_settings SET value = 'x' WHERE key = 'cs_pattern.rule_version'",
        [],
    )
    .unwrap();

    let error = run_daily(&mut conn, &opts, NOW_DAILY).unwrap_err();
    assert!(error.starts_with("step=cs_classify failed"), "{error}");
    assert_eq!(ledger_count(&conn), 0, "台帳には行が無い");
    assert_eq!(
        count(&conn, "ops_cs_classifications"),
        0,
        "分類は 1 行も書かない"
    );
    assert_eq!(count(&conn, "ops_cs_meetings"), 0, "MTG の段は流さない");

    // 設定を直して流し直すと、最後まで流れる。
    conn.execute(
        "UPDATE ops_settings SET value = ?1 WHERE key = 'cs_pattern.rule_version'",
        params![version],
    )
    .unwrap();
    let run = run_daily(&mut conn, &opts, NOW_DAILY).unwrap();
    assert_eq!(run.summary.recorded, 2);
    assert!(run.summary.classified.unwrap() > 0);
    assert!(run.summary.meetings.unwrap().created > 0);
    assert_eq!(ledger_count(&conn), 2);
}

// ---------------------------------------------------------------------
// 6. MTG の取り込みで止まったとき
// ---------------------------------------------------------------------

#[test]
fn mtgで止まれば台帳に書かず流し直すと重ならない() {
    let dir = tempfile::tempdir().unwrap();
    let hubspot = copy_handoff(dir.path(), "hubspot", "hubspot");
    let zoom = copy_handoff(dir.path(), "zoom", "zoom");
    let opts = options(&hubspot, &zoom, &dir.path().join("work"));

    let mut conn = prepared(&dir.path().join("daily.db"));
    // MTG を足そうとすると失敗するようにする（DB の障害の代わり）。
    conn.execute_batch(
        "CREATE TRIGGER rl36_block BEFORE INSERT ON ops_cs_meetings
         BEGIN SELECT RAISE(ABORT, 'blocked'); END;",
    )
    .unwrap();

    let error = run_daily(&mut conn, &opts, NOW_DAILY).unwrap_err();
    assert!(error.starts_with("step=cs_meetings failed"), "{error}");
    assert_eq!(ledger_count(&conn), 0, "台帳には行が無い");
    assert_eq!(count(&conn, "ops_cs_meetings"), 0, "MTG は 1 件も残らない");
    // 分類はその前の段で書かれて残る。
    let classified = classification_rows(&conn);
    assert!(!classified.is_empty());

    // 直して流し直すと、分類は重ならず、MTG が入って最後まで流れる。
    conn.execute_batch("DROP TRIGGER rl36_block;").unwrap();
    let run = run_daily(&mut conn, &opts, NOW_DAILY_2).unwrap();
    assert_eq!(run.summary.classified, Some(0));
    assert_eq!(classification_rows(&conn), classified);
    assert!(run.summary.meetings.unwrap().created > 0);
    assert_eq!(ledger_count(&conn), 2);
}

// ---------------------------------------------------------------------
// 7. CLI
// ---------------------------------------------------------------------

#[test]
fn cliのrun_dailyが分類とmtgの行を出す() {
    let dir = tempfile::tempdir().unwrap();
    let hubspot = copy_handoff(dir.path(), "hubspot", "hubspot");
    let zoom = copy_handoff(dir.path(), "zoom", "zoom");
    let db_path = dir.path().join("daily.db");
    drop(prepared(&db_path));

    let args: Vec<String> = [
        "run-daily",
        "--db",
        db_path.to_str().unwrap(),
        "--hubspot",
        hubspot.to_str().unwrap(),
        "--zoom",
        zoom.to_str().unwrap(),
        "--work-dir",
        dir.path().join("work").to_str().unwrap(),
    ]
    .iter()
    .map(|arg| arg.to_string())
    .collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = cli::run(&args, NOW_DAILY, &mut out, &mut err);
    let out = String::from_utf8(out).unwrap();
    assert_eq!(code, 0, "{}", String::from_utf8(err).unwrap());
    assert!(
        out.lines()
            .any(|line| line.starts_with("step=cs_classify written=")),
        "{out}"
    );
    assert!(
        out.lines()
            .any(|line| line.starts_with("step=cs_meetings created=")),
        "{out}"
    );
    assert!(out.ends_with("done\n"), "{out}");

    let conn = db::open(&db_path).unwrap();
    assert!(count(&conn, "ops_cs_classifications") > 0);
    assert!(count(&conn, "ops_cs_meetings") > 0);
}
