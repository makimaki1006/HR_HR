//! RL01 のテスト。
//!
//! テストごとにメモリ上の DB を作る（読み取り専用と CLI は一時ディレクトリの DB）。
//! `now` は `2027-01-31T00:00:00Z` に固定する。

use super::{cli, db, readonly, time};
use rusqlite::types::Value;
use rusqlite::Connection;
use std::path::{Path, PathBuf};

const NOW: &str = "2027-01-31T00:00:00Z";

/// 設計 §3.1〜§3.4 の 23 テーブル。
const TABLES: [&str; 23] = [
    "ops_units",
    "ops_members",
    "ops_member_identities",
    "ops_unit_memberships",
    "ops_calendar_days",
    "ops_metrics",
    "ops_metric_definitions",
    "ops_settings",
    "ops_monthly_targets",
    "ops_raw_records",
    "ops_companies",
    "ops_lists",
    "ops_list_sources",
    "ops_list_batches",
    "ops_list_batch_deals",
    "ops_deals",
    "ops_deal_stage_history",
    "ops_deal_roles",
    "ops_deal_links",
    "ops_funnel_events",
    "ops_activities",
    "ops_activity_bodies",
    "ops_call_matches",
];

/// 設計 §4 の RL01 のビュー 4 本。
const VIEWS: [&str; 4] = [
    "ops_v_member_daily_metrics",
    "ops_v_unit_daily_metrics",
    "ops_v_unmapped_activities",
    "ops_v_calendar_gaps",
];

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

fn migrated() -> Connection {
    let mut conn = db::open_in_memory().unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    conn
}

fn with_sample() -> Connection {
    let mut conn = migrated();
    db::load_sample(&mut conn).unwrap();
    conn
}

/// 一時ディレクトリに、 migrate → load_sample した DB を作る。
fn sample_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("ops.db");
    {
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW).unwrap();
        db::load_sample(&mut conn).unwrap();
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

fn to_strings(rows: &[Vec<&str>]) -> Vec<Vec<String>> {
    rows.iter()
        .map(|row| row.iter().map(|s| s.to_string()).collect())
        .collect()
}

/// 順不同で比べる（ビューは ORDER BY を持たない）。
fn sorted(mut rows: Vec<Vec<String>>) -> Vec<Vec<String>> {
    rows.sort();
    rows
}

fn object_exists(conn: &Connection, kind: &str, name: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = ?1 AND name = ?2)",
        [kind, name],
        |row| row.get(0),
    )
    .unwrap()
}

/// `ops_v_member_daily_metrics` の 1 行（列の順は day, member_id, unit_id, 9 指標）。
fn member_row(conn: &Connection, day: &str, member_id: &str) -> Option<Vec<String>> {
    rows(
        conn,
        &format!(
            "SELECT * FROM ops_v_member_daily_metrics WHERE day = '{day}' AND member_id = '{member_id}'"
        ),
    )
    .into_iter()
    .next()
}

/// `ops_v_unit_daily_metrics` の calls（同じ日・ユニットに重複行があれば見分ける）。
fn unit_calls(conn: &Connection, day: &str, unit_id: &str) -> Option<String> {
    let found = rows(
        conn,
        &format!(
            "SELECT calls FROM ops_v_unit_daily_metrics WHERE day = '{day}' AND unit_id = '{unit_id}'"
        ),
    );
    assert!(
        found.len() <= 1,
        "同じ日・ユニットに重複行がある: {found:?}"
    );
    found.into_iter().next().map(|row| row[0].clone())
}

/// rusqlite のエラーの文言（トリガーの RAISE の文言を含む）。
fn error_text<T>(result: rusqlite::Result<T>) -> String {
    match result {
        Ok(_) => panic!("エラーになるはずだった"),
        Err(e) => format!("{e}"),
    }
}

/// SELECT がエラーになるなら、その文言を返す（ビューが設定の不備で失敗するかどうか用）。
fn select_fails(conn: &Connection, sql: &str) -> Option<String> {
    let mut stmt = match conn.prepare(sql) {
        Ok(stmt) => stmt,
        Err(e) => return Some(format!("{e}")),
    };
    let mut query = match stmt.query(rusqlite::params![]) {
        Ok(query) => query,
        Err(e) => return Some(format!("{e}")),
    };
    loop {
        match query.next() {
            Ok(Some(_)) => continue,
            Ok(None) => return None,
            Err(e) => return Some(format!("{e}")),
        }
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

// ---------------------------------------------------------------------
// 時刻
// ---------------------------------------------------------------------

#[test]
fn parse_utc_accepts_only_utc_with_seconds() {
    assert!(time::parse_utc("2027-01-05T01:30:00Z").is_ok());
    for bad in [
        "2027-01-05 01:30:00",
        "2027-01-05T01:30:00+09:00",
        "2027-01-05T01:30Z",
        "",
        // 桁がそろっていないもの（Chrono 単体では読めてしまう）
        "2027-1-5T1:30:00Z",
        "2027-01-5T01:30:00Z",
        "2027-01-05T1:30:00Z",
        "2027-01-05T01:30:0Z",
        // 区切り・末尾が違うもの
        "2027-01-05t01:30:00Z",
        "2027-01-05T01:30:00z",
        "2027/01/05T01:30:00Z",
        "2027-01-05T01:30:00Z ",
        " 2027-01-05T01:30:00Z",
    ] {
        assert!(time::parse_utc(bad).is_err(), "{bad} はエラーになるはず");
    }
}

#[test]
fn jst_date_adds_nine_hours() {
    assert_eq!(
        time::jst_date("2027-01-05T15:30:00Z").unwrap(),
        "2027-01-06"
    );
    assert_eq!(
        time::jst_date("2027-01-05T14:59:59Z").unwrap(),
        "2027-01-05"
    );
}

// ---------------------------------------------------------------------
// マイグレーション
// ---------------------------------------------------------------------

#[test]
fn migrate_applies_only_once() {
    let mut conn = db::open_in_memory().unwrap();
    let first = db::migrate(&mut conn, NOW).unwrap();
    assert_eq!(first.first().map(String::as_str), Some("0001_init"));
    let second = db::migrate(&mut conn, NOW).unwrap();
    assert!(second.is_empty(), "2 回目は空: {second:?}");
}

#[test]
fn migrate_rejects_bad_now_without_creating_table() {
    for bad in [
        "2027-01-31 00:00:00",
        // 桁不足の --now（レビュー指摘: 適用されて applied_at に入力がそのまま保存されていた）
        "2027-1-5T1:30:00Z",
        "2027-01-31T00:00:00",
    ] {
        let mut conn = db::open_in_memory().unwrap();
        assert!(
            db::migrate(&mut conn, bad).is_err(),
            "{bad} はエラーになるはず"
        );
        assert!(
            !object_exists(&conn, "table", "ops_schema_migrations"),
            "{bad} で履歴テーブルが作られてしまった"
        );
    }
}

#[test]
fn cli_init_db_rejects_short_now() {
    let dir = tempfile::tempdir().unwrap();
    // 親ディレクトリも DB ファイルも作られないことを確かめるため、まだ無い場所を指す
    let path = dir.path().join("sub").join("ops.db");
    let path_str = path.to_str().unwrap();

    for subcommand in ["init-db", "load-sample"] {
        let (code, out, err) = run_cli(&[subcommand, "--db", path_str], "2027-1-5T1:30:00Z");
        assert_eq!(code, 1, "{subcommand}");
        assert!(out.is_empty(), "{subcommand}: {out}");
        assert!(!err.contains("2027-1-5"), "入力の本文が出ている: {err}");
        assert!(
            !path.exists(),
            "{subcommand}: DB ファイルが作られてしまった"
        );
        assert!(
            !dir.path().join("sub").exists(),
            "{subcommand}: 親ディレクトリが作られてしまった"
        );
    }

    // 履歴テーブルも作られていない（適用もされていない）
    let mut conn = db::open_in_memory().unwrap();
    assert!(db::migrate(&mut conn, "2027-1-5T1:30:00Z").is_err());
    assert!(!object_exists(&conn, "table", "ops_schema_migrations"));
}

#[test]
fn migrate_with_applies_missing_lower_number() {
    let mut conn = db::open_in_memory().unwrap();
    let b = "CREATE TABLE t_b(x INTEGER) STRICT;";
    let first = db::migrate_with(&mut conn, &[("0002_b", b)], NOW).unwrap();
    assert_eq!(first, vec!["0002_b".to_string()]);

    let second = db::migrate_with(
        &mut conn,
        &[
            ("0001_a", "CREATE TABLE t_a(x INTEGER) STRICT;"),
            ("0002_b", b),
        ],
        NOW,
    )
    .unwrap();
    assert_eq!(second, vec!["0001_a".to_string()]);
}

#[test]
fn migrate_with_rolls_back_failed_file() {
    let mut conn = db::open_in_memory().unwrap();
    let result = db::migrate_with(
        &mut conn,
        &[
            ("0001_ok", "CREATE TABLE ok_t(x INTEGER) STRICT;"),
            (
                "0002_bad",
                "CREATE TABLE bad_t(x INTEGER) STRICT; SELECT * FROM no_such_table;",
            ),
        ],
        NOW,
    );
    assert!(result.is_err());

    let versions = rows(
        &conn,
        "SELECT version FROM ops_schema_migrations ORDER BY version",
    );
    assert_eq!(versions, vec![vec!["0001_ok".to_string()]]);
    assert!(!object_exists(&conn, "table", "bad_t"));
}

// ---------------------------------------------------------------------
// スキーマと制約（サンプルは入れない）
// ---------------------------------------------------------------------

#[test]
fn schema_has_all_tables_and_views() {
    let conn = migrated();
    for name in TABLES {
        assert!(
            object_exists(&conn, "table", name),
            "テーブル {name} が無い"
        );
        assert!(
            !object_exists(&conn, "view", name),
            "{name} がビューになっている"
        );
    }
    for name in VIEWS {
        assert!(object_exists(&conn, "view", name), "ビュー {name} が無い");
        assert!(
            !object_exists(&conn, "table", name),
            "{name} がテーブルになっている"
        );
    }
    // ops_settings は、funnel.rule_version の行がちょうど 1 つあり、値が 1 であることだけを確かめる
    // （後のタスクがほかの設定行を足しても落ちないように、行数全体では比べない）
    let settings = rows(
        &conn,
        "SELECT value FROM ops_settings WHERE key = 'funnel.rule_version'",
    );
    assert_eq!(settings, vec![vec!["1".to_string()]]);
}

#[test]
fn constraints_reject_bad_rows() {
    let conn = migrated();
    conn.execute_batch(
        "INSERT INTO ops_units (unit_id, name, department, active_from)
           VALUES ('u-fs-1', 'FS 第1ユニット', 'fs', '2026-12-01');
         INSERT INTO ops_members (member_id, display_name, role, department)
           VALUES ('m-001', 'サンプルA', 'player', 'fs');
         INSERT INTO ops_companies (company_id, hubspot_company_id, name)
           VALUES (1, 'sample-c-1', '株式会社サンプル物流');
         INSERT INTO ops_deals (deal_id, hubspot_deal_id, company_id, name, pipeline, stage, owner_member_id, created_at)
           VALUES (1, 'sample-d-1', 1, '株式会社サンプル物流_本社', '21724969', '52035887', 'm-001', '2027-01-04T00:00:00Z');
         INSERT INTO ops_lists (list_id, list_key, name) VALUES (1, 'sample-list-1', 'サンプルリスト');
         INSERT INTO ops_list_batches (batch_id, list_id, batch_key, distributed_on)
           VALUES (1, 1, '2027-01', '2027-01-04');",
    )
    .unwrap();

    // ops_units.department に 'sales'
    let e = error_text(conn.execute(
        "INSERT INTO ops_units (unit_id, name, department, active_from)
           VALUES ('u-x', 'x', 'sales', '2026-12-01')",
        [],
    ));
    assert!(e.contains("CHECK"), "{e}");

    // 存在しない member_id の ops_activities
    let e = error_text(conn.execute(
        "INSERT INTO ops_activities (source, source_activity_id, activity_type, member_id, occurred_at, occurred_date)
           VALUES ('zoom_phone', 'a-1', 'call', 'm-999', '2027-01-05T02:00:00Z', '2027-01-05')",
        [],
    ));
    assert!(e.contains("FOREIGN KEY"), "{e}");

    // 同じ (source, source_activity_id) の ops_activities を 2 回
    let activity = "INSERT INTO ops_activities (source, source_activity_id, activity_type, member_id, occurred_at, occurred_date)
           VALUES ('zoom_phone', 'a-2', 'call', 'm-001', '2027-01-05T02:00:00Z', '2027-01-05')";
    conn.execute(activity, []).unwrap();
    let e = error_text(conn.execute(activity, []));
    assert!(e.contains("UNIQUE"), "{e}");

    // ops_funnel_events.decision_level に 'boss'
    let e = error_text(conn.execute(
        "INSERT INTO ops_funnel_events (deal_id, member_id, event_type, occurred_at, occurred_date, decision_level, source, source_event_key)
           VALUES (1, 'm-001', 'contact', '2027-01-05T02:00:00Z', '2027-01-05', 'boss', 'hubspot', 'k-1')",
        [],
    ));
    assert!(e.contains("CHECK"), "{e}");

    // ops_raw_records.payload_json に '{not json'
    let e = error_text(conn.execute(
        "INSERT INTO ops_raw_records (source, object_type, external_id, payload_json, fetched_at, status)
           VALUES ('zoom_phone', 'call', 'raw-1', '{not json', '2027-01-05T02:00:00Z', 'applied')",
        [],
    ));
    assert!(e.contains("CHECK"), "{e}");

    // ops_deal_links で from_deal_id = to_deal_id
    let e = error_text(conn.execute(
        "INSERT INTO ops_deal_links (from_deal_id, to_deal_id, link_type, source)
           VALUES (1, 1, 'accounting', 'hubspot')",
        [],
    ));
    assert!(e.contains("CHECK"), "{e}");

    // 存在しない deal_id の ops_list_batch_deals
    let e = error_text(conn.execute(
        "INSERT INTO ops_list_batch_deals (batch_id, deal_id, member_id) VALUES (1, 999, 'm-001')",
        [],
    ));
    assert!(e.contains("FOREIGN KEY"), "{e}");
}

#[test]
fn raw_records_accepts_zoom_phone_applied() {
    let conn = migrated();
    conn.execute(
        "INSERT INTO ops_raw_records (source, object_type, external_id, payload_json, fetched_at, status)
           VALUES ('zoom_phone', 'call', 'raw-1', '{\"id\":\"raw-1\"}', '2027-01-05T02:00:00Z', 'applied')",
        [],
    )
    .unwrap();
    let status = rows(&conn, "SELECT status FROM ops_raw_records");
    assert_eq!(status, vec![vec!["applied".to_string()]]);
}

// ---------------------------------------------------------------------
// サンプル
// ---------------------------------------------------------------------

#[test]
fn sample_has_no_foreign_key_violations() {
    let conn = with_sample();
    assert!(rows(&conn, "PRAGMA foreign_key_check").is_empty());
}

#[test]
fn member_daily_metrics_match_expected_rows() {
    let conn = with_sample();
    let actual = rows(&conn, "SELECT * FROM ops_v_member_daily_metrics");
    let expected = to_strings(&[
        vec![
            "2027-01-05",
            "m-002",
            "u-fs-1",
            "10",
            "3",
            "2",
            "1",
            "1",
            "0",
            "0",
            "0",
            "0",
        ],
        vec![
            "2027-01-06",
            "m-002",
            "u-fs-1",
            "1",
            "0",
            "0",
            "0",
            "0",
            "0",
            "0",
            "0",
            "0",
        ],
        vec![
            "2027-01-08",
            "m-002",
            "u-fs-1",
            "0",
            "0",
            "0",
            "0",
            "0",
            "2",
            "1",
            "0",
            "0",
        ],
        vec![
            "2027-01-20",
            "m-002",
            "u-fs-1",
            "0",
            "0",
            "0",
            "0",
            "0",
            "0",
            "0",
            "1",
            "0",
        ],
        vec![
            "2027-02-01",
            "m-002",
            "u-fs-1",
            "1",
            "1",
            "0",
            "0",
            "0",
            "0",
            "0",
            "0",
            "0",
        ],
        vec![
            "2027-01-05",
            "m-004",
            "u-bpo-1",
            "8",
            "2",
            "1",
            "1",
            "1",
            "0",
            "0",
            "0",
            "0",
        ],
        vec![
            "2027-01-06",
            "m-003",
            "u-fs-1",
            "5",
            "1",
            "0",
            "0",
            "0",
            "0",
            "0",
            "0",
            "0",
        ],
        vec![
            "2027-01-07",
            "m-003",
            "u-fs-2",
            "4",
            "0",
            "0",
            "0",
            "0",
            "0",
            "0",
            "0",
            "0",
        ],
    ]);
    assert_eq!(sorted(actual), sorted(expected));
    // キャンセルはどの指標にも入らないので、2027-01-07 の m-002 の行は無い。
    assert!(member_row(&conn, "2027-01-07", "m-002").is_none());
}

#[test]
fn unit_daily_metrics_sum_members_of_the_day() {
    let conn = with_sample();
    // 全行で比べる（列の順は day, unit_id, 9 指標）。
    let actual = rows(&conn, "SELECT * FROM ops_v_unit_daily_metrics");
    let expected = to_strings(&[
        vec![
            "2027-01-05",
            "u-bpo-1",
            "8",
            "2",
            "1",
            "1",
            "1",
            "0",
            "0",
            "0",
            "0",
        ],
        vec![
            "2027-01-05",
            "u-fs-1",
            "10",
            "3",
            "2",
            "1",
            "1",
            "0",
            "0",
            "0",
            "0",
        ],
        vec![
            "2027-01-06",
            "u-fs-1",
            "6",
            "1",
            "0",
            "0",
            "0",
            "0",
            "0",
            "0",
            "0",
        ],
        vec![
            "2027-01-07",
            "u-fs-2",
            "4",
            "0",
            "0",
            "0",
            "0",
            "0",
            "0",
            "0",
            "0",
        ],
        vec![
            "2027-01-08",
            "u-fs-1",
            "0",
            "0",
            "0",
            "0",
            "0",
            "2",
            "1",
            "0",
            "0",
        ],
        vec![
            "2027-01-20",
            "u-fs-1",
            "0",
            "0",
            "0",
            "0",
            "0",
            "0",
            "0",
            "1",
            "0",
        ],
        vec![
            "2027-02-01",
            "u-fs-1",
            "1",
            "1",
            "0",
            "0",
            "0",
            "0",
            "0",
            "0",
            "0",
        ],
    ]);
    assert_eq!(sorted(actual), sorted(expected));

    // 仕様書の個別の期待値も同じ
    assert_eq!(
        unit_calls(&conn, "2027-01-06", "u-fs-1").as_deref(),
        Some("6")
    );
    assert_eq!(
        unit_calls(&conn, "2027-01-07", "u-fs-2").as_deref(),
        Some("4")
    );
    assert_eq!(
        unit_calls(&conn, "2027-02-01", "u-fs-1").as_deref(),
        Some("1")
    );
    assert_eq!(unit_calls(&conn, "2027-01-07", "u-fs-1"), None);
}

#[test]
fn unmapped_activities_are_counted() {
    let conn = with_sample();
    let actual = rows(
        &conn,
        "SELECT day, source, activity_type, activity_count FROM ops_v_unmapped_activities",
    );
    assert_eq!(
        actual,
        vec![vec![
            "2027-01-05".to_string(),
            "zoom_phone".to_string(),
            "call".to_string(),
            "1".to_string()
        ]]
    );
}

#[test]
fn calendar_gaps_are_listed() {
    let conn = with_sample();
    let actual = rows(&conn, "SELECT day FROM ops_v_calendar_gaps");
    assert_eq!(actual, vec![vec!["2027-02-01".to_string()]]);
}

#[test]
fn membership_overlap_is_rejected() {
    let conn = with_sample();

    // 既存 u-fs-1（2027-01-04 → 2027-01-07）と重なる
    let e = error_text(conn.execute(
        "INSERT INTO ops_unit_memberships (member_id, unit_id, valid_from, valid_to)
           VALUES ('m-003', 'u-fs-1', '2027-01-05', NULL)",
        [],
    ));
    assert!(e.contains("ops_unit_membership_overlap"), "{e}");

    // 境目が同じ日は重ならない
    conn.execute(
        "INSERT INTO ops_unit_memberships (member_id, unit_id, valid_from, valid_to)
           VALUES ('m-001', 'u-fs-2', '2026-11-01', '2026-12-01')",
        [],
    )
    .unwrap();

    // 2 本目の valid_from を 1 本目の期間の中へ動かすと重なる
    let e = error_text(conn.execute(
        "UPDATE ops_unit_memberships SET valid_from = '2027-01-06'
           WHERE member_id = 'm-003' AND valid_from = '2027-01-07'",
        [],
    ));
    assert!(e.contains("ops_unit_membership_overlap"), "{e}");
}

#[test]
fn metric_definition_versions_switch_by_month() {
    let conn = with_sample();

    // 架電の版 1 を 2027-02 で閉じ、版 2（HubSpot で数える）を足す
    conn.execute(
        "UPDATE ops_metric_definitions SET valid_to_month = '2027-02'
           WHERE metric IN ('calls', 'connected_calls') AND version = 1",
        [],
    )
    .unwrap();
    for metric in ["calls", "connected_calls"] {
        conn.execute(
            "INSERT INTO ops_metric_definitions (metric, version, source, valid_from_month, valid_to_month)
             VALUES (?1, 2, 'hubspot', '2027-02', NULL)",
            [metric],
        )
        .unwrap();
    }

    // 1 月は版 1（Zoom Phone）のまま
    let row = member_row(&conn, "2027-01-05", "m-002").unwrap();
    assert_eq!(row[3], "10", "calls");
    assert_eq!(row[4], "3", "connected_calls");
    let row = member_row(&conn, "2027-01-05", "m-004").unwrap();
    assert_eq!(row[3], "8", "calls");

    // 2 月は HubSpot で数える。HubSpot の 2 月の通話は無いので行ごと無い。
    assert!(member_row(&conn, "2027-02-01", "m-002").is_none());

    // 版 1 の source は書き換えられない
    let e = error_text(conn.execute(
        "UPDATE ops_metric_definitions SET source = 'hubspot' WHERE metric = 'calls' AND version = 1",
        [],
    ));
    assert!(e.contains("ops_metric_definition_"), "{e}");

    // 閉じた版の valid_to_month は動かせない
    let e = error_text(conn.execute(
        "UPDATE ops_metric_definitions SET valid_to_month = '2027-03' WHERE metric = 'calls' AND version = 1",
        [],
    ));
    assert!(e.contains("ops_metric_definition_"), "{e}");

    // 版 2 と重なる版 3 は入れられない
    let e = error_text(conn.execute(
        "INSERT INTO ops_metric_definitions (metric, version, source, valid_from_month, valid_to_month)
           VALUES ('calls', 3, 'zoom_phone', '2027-03', NULL)",
        [],
    ));
    assert!(e.contains("ops_metric_definition_"), "{e}");
}

#[test]
fn funnel_events_are_counted_only_for_the_rule_version() {
    let conn = with_sample();
    assert_eq!(member_row(&conn, "2027-01-05", "m-002").unwrap()[7], "1");

    // ほかの版（v2）で作った出来事は、版が 1 の間は数えない
    conn.execute(
        "INSERT INTO ops_funnel_events (deal_id, member_id, event_type, occurred_at, occurred_date, source, source_event_key)
           VALUES (1, 'm-002', 'appointment', '2027-01-05T02:00:00Z', '2027-01-05', 'hubspot',
                   'derive:v2:appointment:sample-d-1:2027-01-05')",
        [],
    )
    .unwrap();
    assert_eq!(member_row(&conn, "2027-01-05", "m-002").unwrap()[7], "1");

    // 版を 2 にすると、手で入れた出来事と v2 の出来事の 2 件
    conn.execute(
        "UPDATE ops_settings SET value = '2' WHERE key = 'funnel.rule_version'",
        [],
    )
    .unwrap();
    assert_eq!(member_row(&conn, "2027-01-05", "m-002").unwrap()[7], "2");

    // 古い版（v1）の出来事は、版が 2 の間は数えない
    conn.execute(
        "INSERT INTO ops_funnel_events (deal_id, member_id, event_type, occurred_at, occurred_date, source, source_event_key)
           VALUES (1, 'm-002', 'appointment', '2027-01-05T02:00:00Z', '2027-01-05', 'hubspot',
                   'derive:v1:appointment:sample-d-1:2027-01-05')",
        [],
    )
    .unwrap();
    assert_eq!(member_row(&conn, "2027-01-05", "m-002").unwrap()[7], "2");
}

#[test]
fn load_sample_twice_is_rejected() {
    let mut conn = with_sample();
    let e = db::load_sample(&mut conn).unwrap_err();
    assert!(format!("{e:#}").contains("既にデータがあります"), "{e:#}");
    let members = rows(&conn, "SELECT COUNT(*) FROM ops_members");
    assert_eq!(members, vec![vec!["7".to_string()]]);
}

// ---------------------------------------------------------------------
// 読み取り専用の query
// ---------------------------------------------------------------------

#[test]
fn readonly_accepts_selects() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);

    let r = readonly::query_readonly(
        &path,
        "SELECT calls FROM ops_v_member_daily_metrics WHERE day='2027-01-05' AND member_id='m-002'",
    )
    .unwrap();
    assert_eq!(r, vec![vec!["10".to_string()]]);

    let r = readonly::query_readonly(&path, "-- メモ\n select 1").unwrap();
    assert_eq!(r, vec![vec!["1".to_string()]]);

    let r = readonly::query_readonly(&path, "WITH x AS (SELECT 2 AS n) SELECT n FROM x").unwrap();
    assert_eq!(r, vec![vec!["2".to_string()]]);

    let r = readonly::query_readonly(&path, "PRAGMA foreign_key_check").unwrap();
    assert!(r.is_empty());
}

#[test]
fn single_statement_detects_second_statement() {
    for good in [
        "SELECT 1",
        "SELECT 1;",
        "SELECT 1; -- メモ",
        "SELECT 1;/* x */ ",
        "SELECT ';' AS x",
        "SELECT \"a;b\" FROM (SELECT 1 AS \"a;b\")",
        "SELECT 1 -- ; SELECT 2",
    ] {
        assert!(readonly::single_statement(good), "真になるはず: {good}");
    }
    for bad in [
        "SELECT 1; SELECT 2",
        "SELECT 1;;",
        "SELECT 'abc",
        "SELECT 1 /* x",
    ] {
        assert!(!readonly::single_statement(bad), "偽になるはず: {bad}");
    }
}

#[test]
fn readonly_rejects_two_readonly_statements() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    let e = readonly::query_readonly(&path, "SELECT 1; SELECT 2").unwrap_err();
    assert!(format!("{e:#}").contains("1 つの文だけ"), "{e:#}");
}

#[test]
fn readonly_rejects_writes_and_side_effects() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    let other = dir.path().join("other.db");
    let copy = dir.path().join("copy.db");
    let other_sql = format!("ATTACH DATABASE '{}' AS o", other.display());
    let copy_sql = format!("VACUUM INTO '{}'", copy.display());

    let rejected = [
        "DELETE FROM ops_members",
        "INSERT INTO ops_metrics VALUES ('x','x')",
        other_sql.as_str(),
        "PRAGMA writable_schema = 1",
        "PRAGMA journal_mode",
        "SELECT 1; DELETE FROM ops_members",
        copy_sql.as_str(),
        "WITH x AS (SELECT 1) DELETE FROM ops_members",
    ];
    for sql in rejected {
        assert!(
            readonly::query_readonly(&path, sql).is_err(),
            "エラーになるはず: {sql}"
        );
    }

    // 何も変わっていない・余計なファイルも出来ていない
    let conn = db::open(&path).unwrap();
    let members = rows(&conn, "SELECT COUNT(*) FROM ops_members");
    assert_eq!(members, vec![vec!["7".to_string()]]);
    assert!(!other.exists(), "other.db が出来てしまった");
    assert!(!copy.exists(), "copy.db が出来てしまった");
}

#[test]
fn readonly_does_not_create_missing_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nope.db");
    assert!(readonly::query_readonly(&path, "SELECT 1").is_err());
    assert!(!path.exists(), "ファイルが作られてしまった");
}

// ---------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------

#[test]
fn cli_init_db_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ops.db");
    let path_str = path.to_str().unwrap();

    let (code, out, _) = run_cli(&["init-db", "--db", path_str], NOW);
    assert_eq!(code, 0);
    // 後のタスクがマイグレーションを足しても落ちないよう、1 回目は先頭の行だけを確かめる
    assert_eq!(out.lines().next(), Some("0001_init"), "1 回目の出力: {out}");

    let (code, out, _) = run_cli(&["init-db", "--db", path_str], NOW);
    assert_eq!(code, 0);
    assert_eq!(out, "適用するマイグレーションはありません\n");
}

#[test]
fn cli_load_sample_twice_returns_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ops.db");
    let path_str = path.to_str().unwrap();

    let (code, _, _) = run_cli(&["load-sample", "--db", path_str], NOW);
    assert_eq!(code, 0);

    let (code, _, err) = run_cli(&["load-sample", "--db", path_str], NOW);
    assert_eq!(code, 1);
    assert!(err.contains("既にデータがあります"), "{err}");
}

#[test]
fn cli_query_prints_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    let path_str = path.to_str().unwrap();

    let (code, out, _) = run_cli(
        &[
            "query",
            "--db",
            path_str,
            "SELECT calls FROM ops_v_member_daily_metrics WHERE day='2027-01-05' AND member_id='m-002'",
        ],
        NOW,
    );
    assert_eq!(code, 0);
    assert_eq!(out, "10\n");

    let (code, _, err) = run_cli(&["query", "--db", path_str, "DELETE FROM ops_members"], NOW);
    assert_eq!(code, 1);
    assert!(!err.trim().is_empty());
}

#[test]
fn cli_unknown_command_returns_two() {
    let (code, _, err) = run_cli(&["no-such-command"], NOW);
    assert_eq!(code, 2);
    assert!(err.contains("使い方"), "{err}");
}

// ---------------------------------------------------------------------
// PR #604 のレビュー指摘の再現テスト
// ---------------------------------------------------------------------

/// 指標の版: 終了月が開始月以前の版（該当する月が 1 つもない版）は INSERT で拒否する。
#[test]
fn metric_definition_rejects_end_month_before_start() {
    let conn = with_sample();
    // 版 1 を閉じてから、終了月が開始月以前の版を入れようとする（版の重なりではない）
    conn.execute(
        "UPDATE ops_metric_definitions SET valid_to_month = '2027-02'
           WHERE metric = 'won' AND version = 1",
        [],
    )
    .unwrap();

    for (from, to) in [("2027-03", "2027-02"), ("2027-03", "2027-03")] {
        let e = error_text(conn.execute(
            "INSERT INTO ops_metric_definitions (metric, version, source, valid_from_month, valid_to_month)
               VALUES ('won', 2, 'hubspot', ?1, ?2)",
            [from, to],
        ));
        assert!(e.contains("ops_metric_definition_"), "{from}〜{to}: {e}");
    }

    // 終了月が開始月より後なら入る
    conn.execute(
        "INSERT INTO ops_metric_definitions (metric, version, source, valid_from_month, valid_to_month)
           VALUES ('won', 2, 'hubspot', '2027-02', '2027-03')",
        [],
    )
    .unwrap();
}

/// 出来事の版の設定が壊れているとき、ビューを読んだ時点でエラーになる。
///
/// レビュー指摘の再現: v1 のアポを 1 件足すと正常な設定では 2 件。設定を消しても不正値にしても、
/// 修正前は終了 0 で 1 件（過少集計）を返していた。
#[test]
fn broken_rule_version_is_detected() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    let path_str = path.to_str().unwrap();
    let sql = "SELECT appointments FROM ops_v_member_daily_metrics WHERE day='2027-01-05' AND member_id='m-002'";

    // v1 のアポを 1 件足す（手で入れた 1 件と合わせて、正常な設定なら 2 件）
    let conn = db::open(&path).unwrap();
    conn.execute(
        "INSERT INTO ops_funnel_events (deal_id, member_id, event_type, occurred_at, occurred_date, source, source_event_key)
           VALUES (1, 'm-002', 'appointment', '2027-01-05T02:00:00Z', '2027-01-05', 'hubspot',
                   'derive:v1:appointment:sample-d-1:2027-01-05')",
        [],
    )
    .unwrap();
    drop(conn);

    let (code, out, _) = run_cli(&["query", "--db", path_str, sql], NOW);
    assert_eq!(code, 0);
    assert_eq!(out, "2\n");

    // 設定を消すと、ビューを読んだ時点でエラー（0 行を黙って返さない）。CLI も終了 1。
    // ほかの設定行は消さない（後のタスクが足した行があっても落ちないように、対象の行だけ）。
    let conn = db::open(&path).unwrap();
    conn.execute(
        "DELETE FROM ops_settings WHERE key = 'funnel.rule_version'",
        [],
    )
    .unwrap();
    let member_error = select_fails(&conn, "SELECT * FROM ops_v_member_daily_metrics")
        .expect("ビューの SELECT がエラーになるはず");
    assert!(
        member_error.to_lowercase().contains("json"),
        "{member_error}"
    );
    assert!(select_fails(&conn, "SELECT * FROM ops_v_unit_daily_metrics").is_some());
    // 設定を直接読む SQL は通る（原因を調べられる）
    assert!(rows(
        &conn,
        "SELECT key FROM ops_settings WHERE key = 'funnel.rule_version'"
    )
    .is_empty());
    drop(conn);

    let (code, out, err) = run_cli(&["query", "--db", path_str, sql], NOW);
    assert_eq!(code, 1);
    assert!(out.is_empty(), "数字を返してはいけない: {out}");
    assert!(err.contains("funnel.rule_version"), "{err}");
    let (code, out, _) = run_cli(
        &[
            "query",
            "--db",
            path_str,
            "SELECT key FROM ops_settings WHERE key = 'funnel.rule_version'",
        ],
        NOW,
    );
    assert_eq!(code, 0, "設定を調べる SQL は通るはず");
    assert!(out.is_empty());

    // 形が違う値（整数でない・0・先頭 0・空文字・空白入り）も同じ
    for bad in ["abc", "0", "01", "", "9 "] {
        let conn = db::open(&path).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO ops_settings (key, value) VALUES ('funnel.rule_version', ?1)",
            [bad],
        )
        .unwrap();
        assert!(
            select_fails(&conn, "SELECT * FROM ops_v_member_daily_metrics").is_some(),
            "{bad:?} のときエラーになるはず"
        );
        assert!(
            select_fails(&conn, "SELECT * FROM ops_v_unit_daily_metrics").is_some(),
            "{bad:?} のときエラーになるはず"
        );
        drop(conn);

        let (code, out, err) = run_cli(&["query", "--db", path_str, sql], NOW);
        assert_eq!(code, 1, "{bad:?}");
        assert!(out.is_empty(), "{bad:?}: {out}");
        if !bad.is_empty() {
            assert!(!err.contains(bad), "入力の本文が出ている: {err}");
        }
    }

    // 正常な値に戻すと 2 件に戻る
    let conn = db::open(&path).unwrap();
    conn.execute(
        "UPDATE ops_settings SET value = '1' WHERE key = 'funnel.rule_version'",
        [],
    )
    .unwrap();
    assert_eq!(member_row(&conn, "2027-01-05", "m-002").unwrap()[7], "2");
}

/// エラーに CLI の入力本文（サブコマンド名・パス）を出さない。
#[test]
fn errors_do_not_echo_input() {
    // 未知のサブコマンド: 入力した名前は出ない
    let marker = "しらないサブコマンド-サンプルA-0123";
    let (code, _, err) = run_cli(&[marker], NOW);
    assert_eq!(code, 2);
    assert!(!err.contains(marker), "入力の本文が出ている: {err}");
    assert!(err.contains("使い方"), "{err}");

    // 存在しない --db: 入力したパスは出ない（query / init-db とも）
    let dir = tempfile::tempdir().unwrap();
    let marker_path = dir.path().join("架空のパス-サンプルA-0123.db");
    let marker_str = marker_path.to_str().unwrap();
    let (code, _, err) = run_cli(&["query", "--db", marker_str, "SELECT 1"], NOW);
    assert_eq!(code, 1);
    assert!(!err.contains("架空のパス"), "入力の本文が出ている: {err}");

    let e = readonly::query_readonly(&marker_path, "SELECT 1").unwrap_err();
    let text = format!("{e:#}");
    assert!(!text.contains("架空のパス"), "入力の本文が出ている: {text}");
    assert!(!marker_path.exists(), "ファイルが作られてしまった");

    // 親ディレクトリを作れないパスでも出ない
    let blocker = dir.path().join("マーカーの名前");
    std::fs::write(&blocker, "x").unwrap();
    let blocked = blocker.join("ops.db");
    let (code, _, err) = run_cli(&["init-db", "--db", blocked.to_str().unwrap()], NOW);
    assert_eq!(code, 1);
    assert!(
        !err.contains("マーカーの名前"),
        "入力の本文が出ている: {err}"
    );

    // ファイルはあるが開けない（ディレクトリ）: rusqlite の CannotOpen の文に付くパスを出さない
    // （権限を落とす方法は root で動く CI だと通ってしまうので、ディレクトリを使う）
    let marker_dir = dir.path().join("架空のフォルダ_secret.db");
    std::fs::create_dir(&marker_dir).unwrap();
    let (code, _, err) = run_cli(&["init-db", "--db", marker_dir.to_str().unwrap()], NOW);
    assert_eq!(code, 1);
    assert!(
        !err.contains("架空のフォルダ"),
        "入力の本文が出ている: {err}"
    );

    let (code, _, err) = run_cli(&["load-sample", "--db", marker_dir.to_str().unwrap()], NOW);
    assert_eq!(code, 1);
    assert!(
        !err.contains("架空のフォルダ"),
        "入力の本文が出ている: {err}"
    );

    let (code, _, err) = run_cli(
        &["query", "--db", marker_dir.to_str().unwrap(), "SELECT 1"],
        NOW,
    );
    assert_eq!(code, 1);
    assert!(
        !err.contains("架空のフォルダ"),
        "入力の本文が出ている: {err}"
    );

    let e = readonly::query_readonly(&marker_dir, "SELECT 1").unwrap_err();
    let text = format!("{e:#}");
    assert!(
        !text.contains("架空のフォルダ"),
        "入力の本文が出ている: {text}"
    );
}

/// 読み取り専用の接続でも `PRAGMA foreign_keys = ON` と `PRAGMA query_only = ON` が立っている。
#[test]
fn readonly_connection_sets_pragmas() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);

    let conn = readonly::open_readonly(&path).unwrap();
    let foreign_keys: i64 = conn
        .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
        .unwrap();
    let query_only: i64 = conn
        .query_row("PRAGMA query_only", [], |row| row.get(0))
        .unwrap();
    assert_eq!(foreign_keys, 1);
    assert_eq!(query_only, 1);
    // 書き込みはできない
    assert!(conn.execute("DELETE FROM ops_members", []).is_err());
}

/// 子プロセスで走らせる目印（相対パスの検証を CWD を変えて行うため）。
const CHILD_ENV: &str = "RIKUROZI_OPS_TEST_CHILD";

/// 存在確認と SQLite のオープンが同じファイルを開く（URI として解釈させない）。
///
/// 相対パス `file:...` は CWD 基準なので、この検証だけ一時ディレクトリを CWD にして
/// テストバイナリ自身を子プロセスで走らせる（並列のテストの CWD は変えない）。
#[test]
fn readonly_opens_the_same_file_as_the_existence_check() {
    let dir = tempfile::tempdir().unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "rikurozi_ops::tests_rl01::readonly_relative_file_prefix_in_cwd",
            "--nocapture",
        ])
        .env(CHILD_ENV, "1")
        .current_dir(dir.path())
        .status()
        .unwrap();
    assert!(status.success(), "子プロセスの検証が失敗した");
}

/// 子プロセス専用（`RIKUROZI_OPS_TEST_CHILD=1` のときだけ本体を走らせる）。
#[test]
fn readonly_relative_file_prefix_in_cwd() {
    if std::env::var(CHILD_ENV).is_err() {
        return;
    }

    // URI として解釈されると開く先
    let mut conn = db::open(Path::new("sample.db")).unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    conn.execute(
        "INSERT INTO ops_metrics (metric, label) VALUES ('marker', 'URI 側')",
        [],
    )
    .unwrap();
    drop(conn);

    // 存在確認が見る、名前が file: で始まる実在ファイル
    let mut conn = db::open(Path::new("file:sample.db")).unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    conn.execute(
        "INSERT INTO ops_metrics (metric, label) VALUES ('marker', '実在ファイル側')",
        [],
    )
    .unwrap();
    drop(conn);
    assert!(Path::new("file:sample.db").exists());

    // 存在確認が成功したファイルをそのまま読む（URI 側の値が出たら不一致）
    let r = readonly::query_readonly(
        Path::new("file:sample.db"),
        "SELECT label FROM ops_metrics WHERE metric = 'marker'",
    )
    .unwrap();
    assert_eq!(r, vec![vec!["実在ファイル側".to_string()]]);

    // URI 写法（file:<絶対パス>）は、名前が file: で始まるファイルが無いのでエラー。ファイルも作らない。
    let abs = std::fs::canonicalize("sample.db").unwrap();
    let uri_style = format!("file:{}", abs.display());
    assert!(readonly::query_readonly(Path::new(&uri_style), "SELECT 1").is_err());
    assert!(!Path::new(&uri_style).exists());
}
