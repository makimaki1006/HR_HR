//! RL16 のテスト。
//!
//! テストごとに一時ディレクトリの DB を作る（`migrate` → `load_sample`）。
//! `now` は `2027-01-14T03:00:00Z` に固定する。
//! サンプルの値はすべて架空（仕様書の `fixtures/ingest/rl16.jsonl`・`fixtures/rl16_stage_map.csv`）。

use super::{cli, cs, db, derive, ingest, stage_map};
use rusqlite::types::Value;
use rusqlite::Connection;
use std::path::{Path, PathBuf};

const NOW: &str = "2027-01-14T03:00:00Z";

/// ビューが読む設定の検査（`settings_guard` と同じ条件）。
const GUARD_SQL: &str = "SELECT CASE
           WHEN EXISTS (
             SELECT 1 FROM ops_settings
              WHERE key = 'funnel.rule_version'
                AND value GLOB '[1-9]*'
                AND value NOT GLOB '*[^0-9]*'
           ) AND EXISTS (
             SELECT 1 FROM ops_settings
              WHERE key = 'funnel.fs_exclude_contract_prefix'
           ) THEN '1' ELSE 'ops_setting_invalid' END";

/// 決まりの表の CSV（見出し + 2 行）。
const CSV: &str = "pipeline,stage,from_pipeline,event_type,decision_level,agreed,detail,credit_role,credit_date_property,once_per
unknown,gone-stage,,contact,person,,,owner,,deal_day
default,old-stage-1,,contact,person,,,owner,,deal_day
";

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/rikurozi_ops/fixtures/ingest")
        .join(name)
}

fn stage_map_csv() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/rikurozi_ops/fixtures/rl16_stage_map.csv")
}

/// migrate → load_sample まで。
fn sample_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("ops.db");
    {
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW).unwrap();
        db::load_sample(&mut conn).unwrap();
    }
    path
}

/// さらに ingest（rl04.jsonl → rl05.jsonl）→ derive_funnel_events(1) まで。
fn rl05_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = sample_db(dir);
    {
        let mut conn = db::open(&path).unwrap();
        ingest::ingest_file(&mut conn, &fixture("rl04.jsonl"), NOW).unwrap();
        ingest::ingest_file(&mut conn, &fixture("rl05.jsonl"), NOW).unwrap();
        derive::derive_funnel_events(&mut conn, 1).unwrap();
    }
    path
}

/// さらに ingest（rl16.jsonl）まで。
fn rl16_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = sample_db(dir);
    {
        let mut conn = db::open(&path).unwrap();
        let summary = ingest::ingest_file(&mut conn, &fixture("rl16.jsonl"), NOW).unwrap();
        assert_eq!(summary.applied, 2);
    }
    path
}

/// 結果を行ごとに文字列にして返す（NULL は空文字）。
fn rows(conn: &Connection, sql: &str) -> Vec<Vec<String>> {
    let mut stmt = conn.prepare(sql).unwrap();
    let column_count = stmt.column_count();
    let mut query = stmt.query(rusqlite::params![]).unwrap();
    let mut out = Vec::new();
    while let Some(row) = query.next().unwrap() {
        let mut values = Vec::with_capacity(column_count);
        for i in 0..column_count {
            let value: Value = row.get(i).unwrap();
            values.push(match value {
                Value::Null => String::new(),
                Value::Integer(n) => n.to_string(),
                Value::Real(f) => f.to_string(),
                Value::Text(t) => t,
                Value::Blob(_) => "<blob>".to_string(),
            });
        }
        out.push(values);
    }
    out
}

fn query(path: &Path, sql: &str) -> Vec<Vec<String>> {
    let conn = db::open(path).unwrap();
    rows(&conn, sql)
}

fn count(path: &Path, sql: &str) -> i64 {
    let conn = db::open(path).unwrap();
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn to_strings(rows: &[Vec<&str>]) -> Vec<Vec<String>> {
    rows.iter()
        .map(|row| row.iter().map(|s| s.to_string()).collect())
        .collect()
}

/// `ops_v_member_daily_metrics` の 1 行を `|` でつないだ文字列。
fn member_row(path: &Path, day: &str, member_id: &str) -> String {
    let found = query(
        path,
        &format!(
            "SELECT * FROM ops_v_member_daily_metrics WHERE day = '{day}' AND member_id = '{member_id}'"
        ),
    );
    assert_eq!(
        found.len(),
        1,
        "{day} の {member_id} の行が 1 行ではありません"
    );
    found[0].join("|")
}

/// `SELECT` がエラーになるか（`Some(エラー文)` / `None`）。
fn select_fails(conn: &Connection, sql: &str) -> Option<String> {
    match conn.prepare(sql) {
        Err(e) => Some(e.to_string()),
        Ok(mut stmt) => match stmt.query(rusqlite::params![]) {
            Err(e) => Some(e.to_string()),
            Ok(mut rows) => loop {
                match rows.next() {
                    Ok(Some(_)) => continue,
                    Ok(None) => return None,
                    Err(e) => return Some(e.to_string()),
                }
            },
        },
    }
}

fn run_cli(args: &[&str], now: &str) -> (i32, String, String) {
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = cli::run(&args, now, &mut out, &mut err);
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

fn write_csv(dir: &tempfile::TempDir, name: &str, text: &str) -> PathBuf {
    let path = dir.path().join(name);
    std::fs::write(&path, text).unwrap();
    path
}

fn rule_rows(path: &Path) -> i64 {
    count(path, "SELECT COUNT(*) FROM ops_stage_event_map")
}

// ---------------------------------------------------------------------
// 指標の名前・設定
// ---------------------------------------------------------------------

#[test]
fn 指標の名前と設定の行() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);

    assert_eq!(
        query(
            &path,
            "SELECT metric, label FROM ops_metrics
              WHERE metric IN ('calls', 'connected_calls') ORDER BY metric"
        ),
        to_strings(&[vec!["calls", "発信数"], vec!["connected_calls", "架電数"],])
    );
    assert_eq!(
        query(
            &path,
            "SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix'"
        ),
        to_strings(&[vec!["CS-"]])
    );
}

// ---------------------------------------------------------------------
// CS の流れの除外
// ---------------------------------------------------------------------

#[test]
fn csの流れの取引の出来事は人ごとの数から外れる() {
    let dir = tempfile::tempdir().unwrap();
    let path = rl05_db(&dir);

    // r5-d-1（契約種別 CS-継続契約）の 2027-01-13 の商談実施・成約が外れる。発信 2 は残る。
    assert_eq!(
        member_row(&path, "2027-01-13", "m-002"),
        "2027-01-13|m-002|u-fs-1|2|0|0|0|0|0|0|0|0"
    );
}

#[test]
fn 設定を空にすると外さない() {
    let dir = tempfile::tempdir().unwrap();
    let path = rl05_db(&dir);
    {
        let conn = db::open(&path).unwrap();
        conn.execute(
            "UPDATE ops_settings SET value = '' WHERE key = 'funnel.fs_exclude_contract_prefix'",
            [],
        )
        .unwrap();
    }

    // RL05 までと同じ（商談実施 1・成約 1）。
    assert_eq!(
        member_row(&path, "2027-01-13", "m-002"),
        "2027-01-13|m-002|u-fs-1|2|0|0|0|0|1|0|1|0"
    );
}

#[test]
fn fs新規契約の成約は設定によらず残る() {
    let dir = tempfile::tempdir().unwrap();
    let path = rl05_db(&dir);
    let copy = dir.path().join("copy.db");
    std::fs::copy(&path, &copy).unwrap();
    {
        let conn = db::open(&copy).unwrap();
        conn.execute(
            "UPDATE ops_settings SET value = '' WHERE key = 'funnel.fs_exclude_contract_prefix'",
            [],
        )
        .unwrap();
    }

    // r4-d-1（FS-新規契約）の成約（2027-01-12、m-005）。
    for db in [&path, &copy] {
        assert_eq!(
            query(
                db,
                "SELECT won FROM ops_v_member_daily_metrics
                  WHERE day = '2027-01-12' AND member_id = 'm-005'"
            ),
            to_strings(&[vec!["1"]])
        );
    }
}

#[test]
fn 出来事の表は設定によらず同じ() {
    let dir = tempfile::tempdir().unwrap();
    let path = rl05_db(&dir);
    let copy = dir.path().join("copy.db");
    std::fs::copy(&path, &copy).unwrap();
    {
        let conn = db::open(&copy).unwrap();
        conn.execute(
            "UPDATE ops_settings SET value = '' WHERE key = 'funnel.fs_exclude_contract_prefix'",
            [],
        )
        .unwrap();
    }

    // 出来事そのものは消していない（RL05 は成約の出来事から CS の案件を作る）。
    let won = "SELECT COUNT(*) FROM ops_funnel_events WHERE event_type = 'won'";
    assert_eq!(count(&path, won), count(&copy, won));

    let created = {
        let mut conn = db::open(&path).unwrap();
        cs::sync_engagements(&mut conn).unwrap()
    };
    let created_without = {
        let mut conn = db::open(&copy).unwrap();
        cs::sync_engagements(&mut conn).unwrap()
    };
    assert!(created > 0, "成約の出来事から案件が作られるはず");
    assert_eq!(created, created_without);
}

#[test]
fn 設定の行を消すとビューがエラーになる() {
    let dir = tempfile::tempdir().unwrap();
    let path = rl05_db(&dir);
    let conn = db::open(&path).unwrap();
    conn.execute(
        "DELETE FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix'",
        [],
    )
    .unwrap();

    let error = select_fails(&conn, "SELECT * FROM ops_v_member_daily_metrics")
        .expect("ビューの SELECT がエラーになるはず");
    // ビューは json() に壊れた値を渡してエラーを起こす（SQLite のエラー文は JSON の形）。
    assert!(error.to_lowercase().contains("json"), "{error}");
    // 渡す値が ops_setting_invalid であること（行が無ければエラーにする設定の検査）。
    assert_eq!(
        rows(&conn, GUARD_SQL),
        to_strings(&[vec!["ops_setting_invalid"]])
    );
    // 設定を直接読む SQL は通る（原因を調べられる）。
    assert!(rows(
        &conn,
        "SELECT key FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix'"
    )
    .is_empty());
}

// ---------------------------------------------------------------------
// 許可リスト
// ---------------------------------------------------------------------

#[test]
fn 契約開始日と商談予定日を取り込む() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    let summary = {
        let mut conn = db::open(&path).unwrap();
        ingest::ingest_file(&mut conn, &fixture("rl16.jsonl"), NOW).unwrap()
    };
    assert_eq!(summary.applied, 2);

    assert_eq!(
        query(
            &path,
            "SELECT p.name, p.value FROM ops_deal_properties p
               JOIN ops_deals d ON d.deal_id = p.deal_id
              WHERE d.hubspot_deal_id = 'r16-d-1'
                AND p.name IN ('contract_start_date', 'scheduled_business_meeting_date')
              ORDER BY p.name"
        ),
        to_strings(&[
            vec!["contract_start_date", "2027-02-01"],
            vec![
                "scheduled_business_meeting_date",
                "2027-01-20T05:00:00.000Z"
            ],
        ])
    );
}

// ---------------------------------------------------------------------
// 決まりの表の新しい版
// ---------------------------------------------------------------------

#[test]
fn 決まりの表に無いステージは出来事にしない() {
    let dir = tempfile::tempdir().unwrap();
    let path = rl16_db(&dir);
    {
        let mut conn = db::open(&path).unwrap();
        derive::derive_funnel_events(&mut conn, 1).unwrap();
    }

    assert_eq!(
        count(
            &path,
            "SELECT COUNT(*) FROM ops_funnel_events e
               JOIN ops_deals d ON d.deal_id = e.deal_id
              WHERE d.hubspot_deal_id = 'r16-d-1'"
        ),
        0
    );
}

#[test]
fn 決まりの表の新しい版を作る() {
    let dir = tempfile::tempdir().unwrap();
    let path = rl16_db(&dir);
    {
        let mut conn = db::open(&path).unwrap();
        let summary =
            stage_map::new_rule_version(&mut conn, 1, 2, &stage_map_csv(), false).unwrap();
        assert_eq!(summary.copied, 32);
        assert_eq!(summary.added, 2);
        assert!(!summary.activated);
    }

    // 集計に使う版は変わらない（activate していない）。
    assert_eq!(
        query(
            &path,
            "SELECT value FROM ops_settings WHERE key = 'funnel.rule_version'"
        ),
        to_strings(&[vec!["1"]])
    );
    assert_eq!(
        count(
            &path,
            "SELECT COUNT(*) FROM ops_stage_event_map WHERE rule_version = 2"
        ),
        34
    );
    // 足した 2 行。
    assert_eq!(
        query(
            &path,
            "SELECT pipeline, stage, from_pipeline, event_type, decision_level, agreed, detail,
                    credit_role, credit_date_property, once_per
               FROM ops_stage_event_map
              WHERE rule_version = 2 AND stage IN ('gone-stage', 'old-stage-1')
              ORDER BY pipeline, stage"
        ),
        to_strings(&[
            vec![
                "default",
                "old-stage-1",
                "",
                "contact",
                "person",
                "",
                "",
                "owner",
                "",
                "deal_day"
            ],
            vec![
                "unknown",
                "gone-stage",
                "",
                "contact",
                "person",
                "",
                "",
                "owner",
                "",
                "deal_day"
            ],
        ])
    );
}

#[test]
fn 新しい版で出来事を作り版1の出来事は変わらない() {
    let dir = tempfile::tempdir().unwrap();
    let path = rl16_db(&dir);
    {
        let mut conn = db::open(&path).unwrap();
        derive::derive_funnel_events(&mut conn, 1).unwrap();
    }
    let v1_sql = "SELECT COUNT(*) FROM ops_funnel_events
                   WHERE substr(source_event_key, 1, length('derive:v1:')) = 'derive:v1:'";
    let v1_before = count(&path, v1_sql);

    {
        let mut conn = db::open(&path).unwrap();
        stage_map::new_rule_version(&mut conn, 1, 2, &stage_map_csv(), false).unwrap();
        let summary = derive::derive_funnel_events(&mut conn, 2).unwrap();
        assert_eq!(summary.by_event_type.get("contact"), Some(&1));
        assert_eq!(summary.created, 1);
    }

    // 同じ日の 2 つのステージは deal_day で 1 件。
    assert_eq!(
        query(
            &path,
            "SELECT e.source_event_key, e.occurred_date, COALESCE(e.member_id, '')
               FROM ops_funnel_events e
               JOIN ops_deals d ON d.deal_id = e.deal_id
              WHERE d.hubspot_deal_id = 'r16-d-1'"
        ),
        to_strings(&[vec![
            "derive:v2:contact:r16-d-1:2027-01-05",
            "2027-01-05",
            "m-002"
        ]])
    );
    assert_eq!(count(&path, v1_sql), v1_before);
}

#[test]
fn 決まりの表の新しい版のエラー() {
    // 1. 版 2 が既にある。
    {
        let dir = tempfile::tempdir().unwrap();
        let path = rl16_db(&dir);
        {
            let mut conn = db::open(&path).unwrap();
            stage_map::new_rule_version(&mut conn, 1, 2, &stage_map_csv(), false).unwrap();
        }
        let before = rule_rows(&path);
        let mut conn = db::open(&path).unwrap();
        let error = stage_map::new_rule_version(&mut conn, 1, 2, &stage_map_csv(), false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("版 2"), "{error}");
        drop(conn);
        assert_eq!(rule_rows(&path), before);
    }

    // 2. 版 3 が無い。
    {
        let dir = tempfile::tempdir().unwrap();
        let path = rl16_db(&dir);
        let before = rule_rows(&path);
        let mut conn = db::open(&path).unwrap();
        let error = stage_map::new_rule_version(&mut conn, 3, 4, &stage_map_csv(), false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("版 3"), "{error}");
        drop(conn);
        assert_eq!(rule_rows(&path), before);
    }

    // 3. 版 1 にある行を足す（duplicate_rule）。
    {
        let dir = tempfile::tempdir().unwrap();
        let path = rl16_db(&dir);
        let before = rule_rows(&path);
        let csv = write_csv(
            &dir,
            "duplicate.csv",
            &format!("{CSV}default,122445644,,contact,person,,,owner,,deal_day\n"),
        );
        let mut conn = db::open(&path).unwrap();
        let error = stage_map::new_rule_version(&mut conn, 1, 2, &csv, false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("duplicate_rule"), "{error}");
        assert!(error.contains("4 行目"), "{error}");
        drop(conn);
        assert_eq!(rule_rows(&path), before);
    }

    // 4. event_type が表の CHECK に無い値。
    {
        let dir = tempfile::tempdir().unwrap();
        let path = rl16_db(&dir);
        let before = rule_rows(&path);
        let csv = write_csv(&dir, "event_type.csv", &CSV.replace(",contact,", ",xyz,"));
        let mut conn = db::open(&path).unwrap();
        let error = stage_map::new_rule_version(&mut conn, 1, 2, &csv, false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("2 行目"), "{error}");
        drop(conn);
        assert_eq!(rule_rows(&path), before);
    }

    // 5. 見出しが違う。
    {
        let dir = tempfile::tempdir().unwrap();
        let path = rl16_db(&dir);
        let before = rule_rows(&path);
        let csv = write_csv(&dir, "header.csv", &CSV.replace(",once_per", ",once"));
        let mut conn = db::open(&path).unwrap();
        let error = stage_map::new_rule_version(&mut conn, 1, 2, &csv, false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("見出し"), "{error}");
        drop(conn);
        assert_eq!(rule_rows(&path), before);
    }
}

#[test]
fn activateで集計に使う版を切り替える() {
    let dir = tempfile::tempdir().unwrap();
    let path = rl16_db(&dir);
    {
        let mut conn = db::open(&path).unwrap();
        let summary = stage_map::new_rule_version(&mut conn, 1, 3, &stage_map_csv(), true).unwrap();
        assert!(summary.activated);
    }

    assert_eq!(
        query(
            &path,
            "SELECT value FROM ops_settings WHERE key = 'funnel.rule_version'"
        ),
        to_strings(&[vec!["3"]])
    );
}

// ---------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------

#[test]
fn cliのstage_map_version() {
    let dir = tempfile::tempdir().unwrap();
    let path = rl16_db(&dir);
    let db_path = path.to_str().unwrap();
    let csv = stage_map_csv();
    let csv_path = csv.to_str().unwrap();

    let (code, out, err) = run_cli(
        &[
            "stage-map-version",
            "--db",
            db_path,
            "--base",
            "1",
            "--new",
            "2",
            "--file",
            csv_path,
        ],
        NOW,
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "copied=32 added=2 activated=0\n");

    // もう一度（版 2 が既にある）は終了コード 1。
    let (code, out, err) = run_cli(
        &[
            "stage-map-version",
            "--db",
            db_path,
            "--base",
            "1",
            "--new",
            "2",
            "--file",
            csv_path,
        ],
        NOW,
    );
    assert_eq!(code, 1, "{out}");
    assert!(out.is_empty(), "{out}");
    assert!(err.contains("版 2"), "{err}");

    // --activate を付けると activated=1（別の DB で、版 1 から版 3 を作る）。
    let other_dir = tempfile::tempdir().unwrap();
    let other = rl16_db(&other_dir);
    let other_path = other.to_str().unwrap();
    let (code, out, err) = run_cli(
        &[
            "stage-map-version",
            "--db",
            other_path,
            "--base",
            "1",
            "--new",
            "3",
            "--file",
            csv_path,
            "--activate",
        ],
        NOW,
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "copied=32 added=2 activated=1\n");
}

// ---------------------------------------------------------------------
// CSV の読み取り（DB を使わない）
// ---------------------------------------------------------------------

#[test]
fn csvの見出しと列数を検査する() {
    let parsed = stage_map::parse_csv(CSV).unwrap();
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].line, 2);
    assert_eq!(parsed[0].cells[0], "unknown");
    assert_eq!(parsed[0].cells[1], "gone-stage");
    assert_eq!(parsed[0].cells[2], "");
    assert_eq!(parsed[1].line, 3);
    assert_eq!(parsed[1].cells[1], "old-stage-1");

    // BOM と CRLF は外す。空行は飛ばす。
    let with_bom = format!("\u{feff}{}", CSV.replace('\n', "\r\n"));
    let parsed = stage_map::parse_csv(&with_bom).unwrap();
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].cells[9], "deal_day");

    // 見出しの順が違う・列数が違う。
    assert!(stage_map::parse_csv(&CSV.replace("pipeline,stage", "stage,pipeline")).is_err());
    assert!(stage_map::parse_csv("pipeline,stage\ndefault,old-stage-1\n").is_err());
}
