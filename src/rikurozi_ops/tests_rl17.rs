//! RL17 のテスト。
//!
//! テストごとに一時ディレクトリの DB を作る。サンプルの値はすべて架空
//! （仕様書 `docs/rikurozi_ops/tasks/RL17-jan-run-fixes.md` の期待値）。
//!
//! - 1・2: `ops_deal_properties` の値が NULL の取引がある DB で `detect_batches`
//! - 3・4: `batches.csv` の行の絞り込み（`month` = `2027-02`、`as_of` = `2027-02-28`）
//! - 5: 作り直した `ops_v_batch_outcomes` と `0002_fs_progress.sql` の定義の比べ
//! - 6: RL02・RL02a・RL08・RL14 の既存の期待値が今も同じ
//! - 7: `query` のエラーの文（設定の確認）

use super::{batches, cli, db, ingest, summary_export};
use rusqlite::types::Value;
use rusqlite::{params, Connection};
use std::fs;
use std::path::{Path, PathBuf};

/// `migrate`・`ingest` に渡す `now`（RL08 と同じ）。
const NOW: &str = "2027-03-20T03:00:00Z";
/// RL02 のサンプルを入れるときの `now`。
const NOW_RL02: &str = "2027-01-31T00:00:00Z";

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/rikurozi_ops/fixtures/ingest")
        .join(name)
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

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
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

/// CSV を読んで行にする（先頭の BOM は取り除く）。
fn read_csv(path: &Path) -> Vec<String> {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert!(
        bytes.len() >= 3 && bytes[..3] == [0xEF, 0xBB, 0xBF],
        "{}: 先頭に BOM が無い",
        path.display()
    );
    let text = String::from_utf8(bytes[3..].to_vec()).unwrap();
    text.lines().map(str::to_string).collect()
}

/// 1 行をカンマで分けた欄（テストの値は引用符を含まない）。
fn fields(line: &str) -> Vec<&str> {
    line.split(',').collect()
}

/// `batches.csv` の `batch_id` の列（見出しを除く）。
fn batch_ids(out: &Path) -> Vec<i64> {
    read_csv(&out.join("batches.csv"))
        .iter()
        .skip(1)
        .map(|line| fields(line)[0].parse::<i64>().unwrap())
        .collect()
}

/// 2027-02 の暦（28 日。2027-02-01 は月曜日。土日は休み）。
fn add_february_calendar(conn: &Connection) {
    for day in 1..=28 {
        // 0 = 月曜 … 5 = 土曜、6 = 日曜。
        let weekday = (day - 1) % 7;
        let is_business_day = i64::from(weekday < 5);
        conn.execute(
            "INSERT INTO ops_calendar_days (day, month, is_business_day, note)
             VALUES (?1, '2027-02', ?2, NULL)",
            params![format!("2027-02-{day:02}"), is_business_day],
        )
        .unwrap();
    }
}

/// 外向きの架電を 1 件入れて、`activity_id` を返す。
fn insert_call(
    conn: &Connection,
    source: &str,
    source_activity_id: &str,
    member_id: Option<&str>,
    deal_id: Option<i64>,
    day: &str,
    deal_via: Option<&str>,
) -> i64 {
    conn.execute(
        "INSERT INTO ops_activities
           (source, source_activity_id, activity_type, member_id, deal_id,
            occurred_at, occurred_date, direction, call_result, deal_via)
         VALUES (?1, ?2, 'call', ?3, ?4, ?5, ?6, 'outbound', 'no_answer', ?7)",
        params![
            source,
            source_activity_id,
            member_id,
            deal_id,
            format!("{day}T02:00:00Z"),
            day,
            deal_via
        ],
    )
    .unwrap();
    conn.last_insert_rowid()
}

/// 出来事を 1 件入れる（手で入れた出来事。`source_event_key` は `derive:v` で始めない）。
fn insert_event(
    conn: &Connection,
    deal_id: i64,
    member_id: Option<&str>,
    event_type: &str,
    day: &str,
    source_event_key: &str,
) {
    conn.execute(
        "INSERT INTO ops_funnel_events
           (deal_id, member_id, event_type, occurred_at, occurred_date, source, source_event_key)
         VALUES (?1, ?2, ?3, ?4, ?5, 'hubspot', ?6)",
        params![
            deal_id,
            member_id,
            event_type,
            format!("{day}T02:00:00Z"),
            day,
            source_event_key
        ],
    )
    .unwrap();
}

/// 取引を 1 件入れて、`deal_id` を返す（架空の取引。会社も担当も付けない）。
fn insert_new_deal(conn: &Connection, hubspot_deal_id: &str, name: &str) -> i64 {
    conn.execute(
        "INSERT INTO ops_deals (hubspot_deal_id, company_id, name, pipeline, stage, created_at)
         VALUES (?1, NULL, ?2, 'default', 'appointmentscheduled', '2027-03-01T00:00:00Z')",
        params![hubspot_deal_id, name],
    )
    .unwrap();
    conn.last_insert_rowid()
}

/// 取引を回に入れる（配った相手は付けない）。
fn insert_batch_deal(conn: &Connection, batch_id: i64, deal_id: i64) {
    conn.execute(
        "INSERT INTO ops_list_batch_deals (batch_id, deal_id, member_id) VALUES (?1, ?2, NULL)",
        params![batch_id, deal_id],
    )
    .unwrap();
}

/// 外部 ID から取引の `deal_id` を引く。
fn deal_id_of(conn: &Connection, hubspot_deal_id: &str) -> i64 {
    conn.query_row(
        "SELECT deal_id FROM ops_deals WHERE hubspot_deal_id = ?1",
        params![hubspot_deal_id],
        |row| row.get(0),
    )
    .unwrap()
}

// ---------------------------------------------------------------------
// 1・2. NULL の項目（detect-batches）
// ---------------------------------------------------------------------

/// 取引 1 件と、その取引への付け替え（担当 m-003・2027-02-01）を入れる。
///
/// `properties` は (`name`, `value`) の組。値が `None` のものは NULL の行として入れる
/// （受け渡しのファイルで項目が `null` のものは、取り込みがそのまま行にする）。
fn insert_deal(
    conn: &Connection,
    deal_id: i64,
    hubspot_deal_id: &str,
    properties: &[(&str, Option<&str>)],
) {
    conn.execute(
        "INSERT INTO ops_deals (deal_id, hubspot_deal_id, name, pipeline, stage, created_at)
         VALUES (?1, ?2, ?3, 'default', 'appointmentscheduled', '2027-01-25T00:00:00Z')",
        params![deal_id, hubspot_deal_id, format!("架空取引_{deal_id:02}")],
    )
    .unwrap();
    for &(name, value) in properties {
        conn.execute(
            "INSERT INTO ops_deal_properties (deal_id, name, value) VALUES (?1, ?2, ?3)",
            params![deal_id, name, value],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO ops_deal_roles (deal_id, role, member_id, external_owner_id, valid_from_at)
         VALUES (?1, 'owner', 'm-003', 'hs-owner-003', '2027-02-01T01:00:00Z')",
        params![deal_id],
    )
    .unwrap();
}

/// NULL の項目がある DB（`null_properties` が真なら、値を NULL にして行を入れる）。
fn null_property_db(dir: &tempfile::TempDir, name: &str, null_properties: bool) -> PathBuf {
    let path = dir.path().join(name);
    {
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW).unwrap();
        conn.execute(
            "UPDATE ops_settings SET value = '1' WHERE key = 'list_batch.min_deals'",
            [],
        )
        .unwrap();
        for (member_id, display_name) in [
            ("m-001", "サンプルA"),
            ("m-002", "サンプルB"),
            ("m-003", "サンプルC"),
        ] {
            conn.execute(
                "INSERT INTO ops_members (member_id, display_name, role, department)
                 VALUES (?1, ?2, 'player', 'fs')",
                params![member_id, display_name],
            )
            .unwrap();
        }

        let imported: Vec<(&str, Option<&str>)> = vec![
            ("hs_object_source", Some("IMPORT")),
            (
                "hs_object_source_detail_1",
                Some("架空取り込み_2027-02 (1-10)"),
            ),
        ];
        // 同じ DB で「NULL の行を消した」形（行が無い）にも比べられるようにする。
        let nulled: Vec<(&str, Option<&str>)> = if null_properties {
            vec![
                ("hs_object_source", None),
                ("hs_object_source_detail_1", None),
            ]
        } else {
            Vec::new()
        };
        insert_deal(&conn, 1, "rl17-null-d-01", &imported);
        insert_deal(&conn, 2, "rl17-null-d-02", &imported);
        insert_deal(&conn, 3, "rl17-null-d-03", &nulled);
    }
    path
}

/// `detect_batches` を流して、回の並び（リスト・batch_key・配った日・締め日・取引の数）を返す。
fn detect_and_list(path: &Path) -> (batches::DetectSummary, Vec<Vec<String>>) {
    let mut conn = db::open(path).unwrap();
    let summary = batches::detect_batches(&mut conn).unwrap();
    let listed = rows(
        &conn,
        "SELECT l.list_key, b.batch_key, b.distributed_on, COALESCE(b.closes_on, ''),
                (SELECT COUNT(*) FROM ops_list_batch_deals d WHERE d.batch_id = b.batch_id)
           FROM ops_list_batches b
           JOIN ops_lists l ON l.list_id = b.list_id
          ORDER BY l.list_key, b.batch_key",
    );
    (summary, listed)
}

/// 1. `hs_object_source`・`hs_object_source_detail_1` が NULL の取引があっても
///    `detect_batches` が成功し、その取引は出どころ無し（パイプライン）として扱われる。
#[test]
fn null_の項目があっても_detect_batches_が通り_出どころ無しになる() {
    let dir = tempfile::tempdir().unwrap();
    let path = null_property_db(&dir, "with-null.db", true);

    // 値が無い行が 2 つある（取引 3）。
    {
        let conn = db::open(&path).unwrap();
        assert_eq!(
            count(
                &conn,
                "SELECT COUNT(*) FROM ops_deal_properties WHERE deal_id = 3 AND value IS NULL"
            ),
            2
        );
    }

    let (summary, listed) = detect_and_list(&path);
    assert_eq!(
        summary,
        batches::DetectSummary {
            created: 2,
            skipped_groups: 0
        }
    );
    assert_eq!(
        listed,
        vec![
            vec![
                "hubspot_import:架空取り込み_2027-02".to_string(),
                "owner:2027-02-01:m-003".to_string(),
                "2027-02-01".to_string(),
                String::new(),
                "2".to_string(),
            ],
            // 取引 3 は出どころ無し（パイプライン）の回に入る。
            vec![
                "hubspot_pipeline:default".to_string(),
                "owner:2027-02-01:m-003".to_string(),
                "2027-02-01".to_string(),
                String::new(),
                "1".to_string(),
            ],
        ]
    );
}

/// 2. NULL の行を消した DB と、`detect_batches` の結果（回の数と中身）が同じ。
#[test]
fn null_の行を消した_db_と_detect_batches_の結果が同じ() {
    let dir = tempfile::tempdir().unwrap();
    let with_null = null_property_db(&dir, "with-null.db", true);
    let without_null = null_property_db(&dir, "without-null.db", false);

    let (summary_with, listed_with) = detect_and_list(&with_null);
    let (summary_without, listed_without) = detect_and_list(&without_null);
    assert_eq!(summary_with, summary_without);
    assert_eq!(listed_with, listed_without);
}

// ---------------------------------------------------------------------
// 3・4. batches.csv の行の絞り込み
// ---------------------------------------------------------------------

/// 絞り込みのテスト用。回は `ops_list_batches` に直接入れ、`closes_on` も直接決める。
///
/// - 回 1: `2026-10-03`（2027-02-01 の 121 日前）・`closes_on` = `2026-11-01`
/// - 回 2: `2026-10-04`（120 日前）・`closes_on` = `2026-11-01`
/// - 回 3: `2026-06-01`・`closes_on` = NULL（取引 3 に 2027-02-10 の架電）
/// - 回 4: `2026-06-01`・`closes_on` = `2027-02-01`（月初と同じ日）
/// - 回 5: `2026-06-01`・`closes_on` = `2027-02-02`
/// - 回 6: `2027-01-01`・`closes_on` = `2027-01-20`
/// - 回 7: `2027-01-02`・`closes_on` = `2027-01-20`
fn filter_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("ops.db");
    {
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW).unwrap();
        conn.execute(
            "INSERT INTO ops_lists (list_id, list_key, name, segment)
             VALUES (1, 'rl17-filter', '架空のリスト_絞り込み', NULL)",
            [],
        )
        .unwrap();
        for (batch_id, distributed_on, closes_on) in [
            (1, "2026-10-03", Some("2026-11-01")),
            (2, "2026-10-04", Some("2026-11-01")),
            (3, "2026-06-01", None),
            (4, "2026-06-01", Some("2027-02-01")),
            (5, "2026-06-01", Some("2027-02-02")),
            (6, "2027-01-01", Some("2027-01-20")),
            (7, "2027-01-02", Some("2027-01-20")),
        ] {
            conn.execute(
                "INSERT INTO ops_deals (deal_id, hubspot_deal_id, name, pipeline, stage, created_at)
                 VALUES (?1, ?2, ?3, 'default', 'appointmentscheduled', '2026-06-01T00:00:00Z')",
                params![
                    batch_id,
                    format!("rl17-filter-d-{batch_id}"),
                    format!("架空取引_{batch_id}")
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO ops_list_batches (batch_id, list_id, batch_key, distributed_on, closes_on)
                 VALUES (?1, 1, ?2, ?3, ?4)",
                params![
                    batch_id,
                    format!("rl17-filter-b-{batch_id}"),
                    distributed_on,
                    closes_on
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO ops_list_batch_deals (batch_id, deal_id, member_id)
                 VALUES (?1, ?2, NULL)",
                params![batch_id, batch_id],
            )
            .unwrap();
        }
        // 回 3（closes_on が NULL）の取引 3 への、2027-02-10 の架電。
        insert_call(
            &conn,
            "zoom_phone",
            "rl17-filter-call-1",
            None,
            Some(3),
            "2027-02-10",
            Some("direct"),
        );
        add_february_calendar(&conn);
    }
    path
}

fn export(path: &Path, month: &str, as_of: &str, out_dir: &Path) -> summary_export::SummaryExport {
    let conn = db::open(path).unwrap();
    summary_export::export_summary(&conn, month, as_of, out_dir).unwrap()
}

/// 3. `list_batch.outcome_days` = 120（RL02 の [仮] の値）のときの行の絞り込み。
#[test]
fn batches_csv_の行は数が月の中で変わりうる回だけ() {
    let dir = tempfile::tempdir().unwrap();
    let path = filter_db(&dir);
    {
        let conn = db::open(&path).unwrap();
        assert_eq!(
            rows(
                &conn,
                "SELECT value FROM ops_settings WHERE key = 'list_batch.outcome_days'"
            ),
            vec![vec!["120".to_string()]]
        );
    }

    let out = dir.path().join("out");
    // RL26 で既定が 2026-09-01 になったので、このテストでは設定を空にして外さない（期待値は変えない）。
    {
        let conn = db::open(&path).unwrap();
        conn.execute(
            "UPDATE ops_settings SET value = '' WHERE key = 'list_batch.export_from'",
            [],
        )
        .unwrap();
    }
    export(&path, "2027-02", "2027-02-28", &out);

    // 2026-10-03（121 日前）は出ない。2026-10-04（120 日前）は出る。
    // closes_on が NULL の回と、月初より後の回も出る。月初と同じ日の closes_on は出ない。
    // 9 列とも見る（回 3 の取引 3 への 2027-02-10 の架電は deals_called に数えられている）。
    assert_eq!(
        read_csv(&out.join("batches.csv")),
        vec![
            "batch_id,distributed_on,closes_on,deals_total,deals_called,deals_contact_only,appointments,meetings_held,won,member_id,list_key"
                .to_string(),
            "2,2026-10-04,2026-11-01,1,0,0,0,0,0,,rl17-filter".to_string(),
            "3,2026-06-01,,1,1,0,0,0,0,,rl17-filter".to_string(),
            "5,2026-06-01,2027-02-02,1,0,0,0,0,0,,rl17-filter".to_string(),
            "6,2027-01-01,2027-01-20,1,0,0,0,0,0,,rl17-filter".to_string(),
            "7,2027-01-02,2027-01-20,1,0,0,0,0,0,,rl17-filter".to_string(),
        ]
    );
}

/// 4. `list_batch.outcome_days` = 30 のときの行の絞り込み。行を消すとエラーで何も書かない。
#[test]
fn outcome_days_を変えると行の絞り込みが変わり_行が無ければエラー() {
    let dir = tempfile::tempdir().unwrap();
    let path = filter_db(&dir);
    {
        let conn = db::open(&path).unwrap();
        conn.execute(
            "UPDATE ops_settings SET value = '30' WHERE key = 'list_batch.outcome_days'",
            [],
        )
        .unwrap();
    }

    let out = dir.path().join("out");
    // RL26 で既定が 2026-09-01 になったので、このテストでは設定を空にして外さない（期待値は変えない）。
    {
        let conn = db::open(&path).unwrap();
        conn.execute(
            "UPDATE ops_settings SET value = '' WHERE key = 'list_batch.export_from'",
            [],
        )
        .unwrap();
    }
    export(&path, "2027-02", "2027-02-28", &out);
    // 2027-01-01（31 日前）は出ない。2027-01-02（30 日前）は出る。
    // closes_on が NULL の回 3 と、月初より後の回 5 は残る。
    assert_eq!(
        read_csv(&out.join("batches.csv")),
        vec![
            "batch_id,distributed_on,closes_on,deals_total,deals_called,deals_contact_only,appointments,meetings_held,won,member_id,list_key"
                .to_string(),
            "3,2026-06-01,,1,1,0,0,0,0,,rl17-filter".to_string(),
            "5,2026-06-01,2027-02-02,1,0,0,0,0,0,,rl17-filter".to_string(),
            "7,2027-01-02,2027-01-20,1,0,0,0,0,0,,rl17-filter".to_string(),
        ]
    );

    // 設定の行を消すとエラーで、何も書かない。
    {
        let conn = db::open(&path).unwrap();
        conn.execute(
            "DELETE FROM ops_settings WHERE key = 'list_batch.outcome_days'",
            [],
        )
        .unwrap();
        let out = dir.path().join("out-no-setting");
        let error = summary_export::export_summary(&conn, "2027-02", "2027-02-28", &out)
            .unwrap_err()
            .to_string();
        assert!(error.contains("list_batch.outcome_days"), "{error}");
        assert!(!out.exists(), "設定が無いのに書いた");
    }
}

// ---------------------------------------------------------------------
// 5. ビューの前後の比べ
// ---------------------------------------------------------------------

/// `0002_fs_progress.sql` の `ops_v_batch_outcomes` の定義を、名前だけ差し替えて返す。
fn old_view_sql() -> String {
    const SOURCE: &str = include_str!("migrations/0002_fs_progress.sql");
    const HEAD: &str = "CREATE VIEW ops_v_batch_outcomes AS";
    let start = SOURCE
        .find(HEAD)
        .expect("0002_fs_progress.sql に ops_v_batch_outcomes の定義が無い");
    SOURCE[start..].replace(HEAD, "CREATE VIEW tmp_old_batch_outcomes AS")
}

/// 比べ用の DB に、仕様書の 4 つの場合の架空のデータを足す。
///
/// どの列も `MIN` で決まるので、足した行が効いていることを確かめられるよう、
/// 足す取引は「ほかに架電・出来事が無い」ものにする（同じ取引にもっと早い日付があると、
/// 条件を間違えても結果が変わらず、`EXCEPT` でも見つけられない）。
fn add_outcome_cases(conn: &Connection) {
    // 配り直し: 取引 1（RL02 のサンプル）は回 1 と回 3 に入っている。
    // 期間の中の出来事（2027-02-10）は、後の回 3 にだけ付く。
    insert_event(
        conn,
        1,
        Some("m-002"),
        "appointment",
        "2027-02-10",
        "rl17-ev-in",
    );

    // 2027-03-01 に配った回（締め日は付けない）。
    conn.execute(
        "INSERT INTO ops_lists (list_key, name, segment)
         VALUES ('rl17-cases', '架空のリスト_場合分け', NULL)",
        [],
    )
    .unwrap();
    let list_id = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO ops_list_batches (list_id, batch_key, distributed_on, closes_on)
         VALUES (?1, 'rl17-cases', '2027-03-01', NULL)",
        params![list_id],
    )
    .unwrap();
    let open_batch_id = conn.last_insert_rowid();

    // (1) direct と contact が両方ある通話。架電そのものはコンタクト経由（取引 contact）、
    //     照合した HubSpot の通話は直接（取引 direct）。直接が先なので、direct の取引にだけ付く。
    //     どちらの取引も、この通話以外に架電が無い。
    let direct_deal = insert_new_deal(conn, "rl17-d-direct", "架空取引_直接");
    let contact_deal = insert_new_deal(conn, "rl17-d-contact", "架空取引_コンタクト経由");
    insert_batch_deal(conn, open_batch_id, direct_deal);
    insert_batch_deal(conn, open_batch_id, contact_deal);
    let zoom = insert_call(
        conn,
        "zoom_phone",
        "rl17-zp-direct-wins",
        Some("m-002"),
        Some(contact_deal),
        "2027-03-05",
        Some("contact"),
    );
    let hubspot = insert_call(
        conn,
        "hubspot",
        "rl17-hs-direct-wins",
        Some("m-002"),
        Some(direct_deal),
        "2027-03-05",
        Some("direct"),
    );
    conn.execute(
        "INSERT INTO ops_call_matches (zoom_activity_id, hubspot_activity_id, method, matched_at)
         VALUES (?1, ?2, 'tail9_3min:v1', '2027-03-06T00:00:00Z')",
        params![zoom, hubspot],
    )
    .unwrap();

    // (2) 結果を見る期間（distributed_on + 120 日 = 2027-06-29）の外の出来事だけを持つ取引。
    let outside_deal = insert_new_deal(conn, "rl17-d-outside", "架空取引_期間の外");
    insert_batch_deal(conn, open_batch_id, outside_deal);
    insert_event(
        conn,
        outside_deal,
        Some("m-002"),
        "appointment",
        "2027-07-15",
        "rl17-ev-out",
    );

    // (3) closes_on の境目。締め日の前日の架電は数え、当日の架電は数えない。
    //     2 つの取引に分けて、どちらの日付も MIN に隠れないようにする。
    conn.execute(
        "INSERT INTO ops_list_batches (list_id, batch_key, distributed_on, closes_on)
         VALUES (?1, 'rl17-boundary', '2027-03-01', '2027-03-15')",
        params![list_id],
    )
    .unwrap();
    let boundary_batch_id = conn.last_insert_rowid();
    let before_deal = insert_new_deal(conn, "rl17-d-boundary-before", "架空取引_境目の前日");
    let on_deal = insert_new_deal(conn, "rl17-d-boundary-on", "架空取引_境目の当日");
    insert_batch_deal(conn, boundary_batch_id, before_deal);
    insert_batch_deal(conn, boundary_batch_id, on_deal);
    insert_call(
        conn,
        "zoom_phone",
        "rl17-zp-boundary-before",
        None,
        Some(before_deal),
        "2027-03-14",
        Some("direct"),
    );
    insert_call(
        conn,
        "zoom_phone",
        "rl17-zp-boundary-on",
        None,
        Some(on_deal),
        "2027-03-15",
        Some("direct"),
    );
}

/// 比べ用の DB（RL02・RL02a・RL08 のサンプル + 上の 4 つの場合）。
fn outcomes_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("ops.db");
    {
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW_RL02).unwrap();
        db::load_sample(&mut conn).unwrap();
        cli::load_sample_rl02(&mut conn).unwrap();
        ingest::ingest_file(&mut conn, &fixture("rl08.jsonl"), NOW).unwrap();
        batches::detect_batches(&mut conn).unwrap();
        add_outcome_cases(&conn);
    }
    path
}

/// 5. 作り直したビューと `0002_fs_progress.sql` の定義の結果が同じ（列・行・値）。
#[test]
fn 作り直したビューは_0002_の定義と同じ結果() {
    let dir = tempfile::tempdir().unwrap();
    let path = outcomes_db(&dir);
    let conn = db::open(&path).unwrap();
    conn.execute_batch(&old_view_sql()).unwrap();

    // 比べる DB に、仕様書の 4 つの場合がそれぞれ入っていること。
    // どの場合も見たい行が MIN に隠れていないので、条件を間違えたらここで落ちる。
    //
    // 配り直し: 取引 1 は回 1 と回 3 に入り、期間の中の出来事は回 3 にだけ付く。
    assert_eq!(
        count(
            &conn,
            "SELECT COUNT(*) FROM ops_list_batch_deals WHERE deal_id = 1"
        ),
        2
    );
    assert_eq!(
        rows(
            &conn,
            "SELECT batch_id, appointment_date FROM ops_v_batch_outcomes
              WHERE deal_id = 1 AND appointment_date IS NOT NULL"
        ),
        vec![vec!["3".to_string(), "2027-02-10".to_string()]]
    );
    // 結果を見る期間の外: その出来事だけを持つ取引の appointment_date は NULL。
    let outside = deal_id_of(&conn, "rl17-d-outside");
    assert_eq!(
        rows(
            &conn,
            &format!("SELECT appointment_date FROM ops_v_batch_outcomes WHERE deal_id = {outside}")
        ),
        vec![vec![String::new()]]
    );
    assert_eq!(
        count(
            &conn,
            "SELECT COUNT(*) FROM ops_v_batch_outcomes WHERE appointment_date = '2027-07-15'"
        ),
        0
    );
    // direct と contact が両方ある通話: 直接の取引にだけ付き、コンタクト経由の取引は付かない。
    let direct = deal_id_of(&conn, "rl17-d-direct");
    let contact = deal_id_of(&conn, "rl17-d-contact");
    assert_eq!(
        rows(
            &conn,
            &format!("SELECT first_call_date FROM ops_v_batch_outcomes WHERE deal_id = {direct}")
        ),
        vec![vec!["2027-03-05".to_string()]]
    );
    assert_eq!(
        rows(
            &conn,
            &format!("SELECT first_call_date FROM ops_v_batch_outcomes WHERE deal_id = {contact}")
        ),
        vec![vec![String::new()]]
    );
    // closes_on の境目: 締め日の前日の架電は数え、当日の架電は数えない。
    let before = deal_id_of(&conn, "rl17-d-boundary-before");
    let on = deal_id_of(&conn, "rl17-d-boundary-on");
    assert_eq!(
        rows(
            &conn,
            &format!("SELECT first_call_date FROM ops_v_batch_outcomes WHERE deal_id = {before}")
        ),
        vec![vec!["2027-03-14".to_string()]]
    );
    assert_eq!(
        rows(
            &conn,
            &format!("SELECT first_call_date FROM ops_v_batch_outcomes WHERE deal_id = {on}")
        ),
        vec![vec![String::new()]]
    );
    // RL02 のサンプル: 照合で付く通話（活動 46→47、コンタクト経由）は取引 4 の最初の架電。
    assert_eq!(
        rows(
            &conn,
            "SELECT first_call_date FROM ops_v_batch_outcomes WHERE batch_id = 3 AND deal_id = 4"
        ),
        vec![vec!["2027-02-02".to_string()]]
    );
    assert_eq!(
        rows(
            &conn,
            "SELECT first_call_date FROM ops_v_batch_outcomes WHERE batch_id = 3 AND deal_id = 1"
        ),
        vec![vec!["2027-02-01".to_string()]]
    );

    // 作り直す前と後とで、列・行・値が同じ。
    let new_only = rows(
        &conn,
        "SELECT * FROM ops_v_batch_outcomes EXCEPT SELECT * FROM tmp_old_batch_outcomes",
    );
    assert!(
        new_only.is_empty(),
        "新しいビューにだけある行: {new_only:?}"
    );
    let old_only = rows(
        &conn,
        "SELECT * FROM tmp_old_batch_outcomes EXCEPT SELECT * FROM ops_v_batch_outcomes",
    );
    assert!(old_only.is_empty(), "古いビューにだけある行: {old_only:?}");
    let total = count(&conn, "SELECT COUNT(*) FROM ops_v_batch_outcomes");
    assert!(total > 0, "比べた DB に回が入っていない");
    assert_eq!(
        total,
        count(&conn, "SELECT COUNT(*) FROM tmp_old_batch_outcomes")
    );
}

// ---------------------------------------------------------------------
// 6. 既存の期待値
// ---------------------------------------------------------------------

/// 6. RL14 のテスト B と同じ DB で、`batches.csv` の行（9 列とも）が今も同じ。
#[test]
fn rl14_の回_3_の行は変わらない() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ops.db");
    {
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW_RL02).unwrap();
        db::load_sample(&mut conn).unwrap();
        cli::load_sample_rl02(&mut conn).unwrap();
        add_february_calendar(&conn);
    }

    let out = dir.path().join("out");
    export(&path, "2027-02", "2027-02-28", &out);
    let lines = read_csv(&out.join("batches.csv"));
    assert_eq!(
        lines[0],
        "batch_id,distributed_on,closes_on,deals_total,deals_called,deals_contact_only,appointments,meetings_held,won,member_id,list_key"
    );
    assert_eq!(batch_ids(&out), vec![1, 2, 3]);

    // どの行も、`deals_*` が `consumption` の `total` の行と同じ、
    // `appointments`・`meetings_held`・`won` が `ops_v_batch_outcomes` を SQL で数えた値と同じ。
    let conn = db::open(&path).unwrap();
    for line in lines.iter().skip(1) {
        let f = fields(line);
        let batch_id: i64 = f[0].parse().unwrap();

        let total = super::consumption::list_consumption(&conn, batch_id, "2027-02-28")
            .unwrap()
            .into_iter()
            .find(|row| row.scope == "total")
            .expect("total の行が無い");
        assert_eq!(f[3].parse::<i64>().unwrap(), total.deals_total, "{line}");
        assert_eq!(f[4].parse::<i64>().unwrap(), total.deals_called, "{line}");
        assert_eq!(
            f[5].parse::<i64>().unwrap(),
            total.deals_contact_only,
            "{line}"
        );

        for (column, date_column) in [
            (6, "appointment_date"),
            (7, "meeting_held_date"),
            (8, "won_date"),
        ] {
            let expected = count(
                &conn,
                &format!(
                    "SELECT COUNT(*) FROM ops_v_batch_outcomes
                      WHERE batch_id = {batch_id}
                        AND {date_column} IS NOT NULL
                        AND {date_column} <= '2027-02-28'"
                ),
            );
            assert_eq!(f[column].parse::<i64>().unwrap(), expected, "{line}");
        }
    }

    // 回 3 の行は 9 列とも RL14 のテスト B の期待値のまま
    // （`deals_total,deals_called,deals_contact_only` が `2,2,1`。結果の 3 列は 0）。
    // 後ろの 2 列（配った相手・リスト）は RL20 で足した列。
    let row = lines
        .iter()
        .skip(1)
        .map(|line| fields(line))
        .find(|f| f[0] == "3")
        .expect("回 3 の行が無い");
    assert_eq!(
        row,
        vec![
            "3",
            "2027-02-01",
            "",
            "2",
            "2",
            "1",
            "0",
            "0",
            "0",
            "m-002",
            "hubspot_import:サンプル取り込み_2027-01"
        ]
    );
}

// ---------------------------------------------------------------------
// 7. query のエラーの文
// ---------------------------------------------------------------------

/// 7. 設定の行が無い DB で `query` すると、SQL の誤りではなく設定の理由が出る。
#[test]
fn query_は設定の無い理由を返す() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    let db_path = path.to_str().unwrap();

    // 設定がある（値が空）ときは通る。
    {
        let conn = db::open(&path).unwrap();
        conn.execute(
            "UPDATE ops_settings SET value = '' WHERE key = 'funnel.fs_exclude_contract_prefix'",
            [],
        )
        .unwrap();
    }
    let (code, out, err) = run_cli(
        &[
            "query",
            "--db",
            db_path,
            "SELECT * FROM ops_v_member_daily_metrics",
        ],
        NOW,
    );
    assert_eq!(code, 0, "{err}");
    assert!(!out.is_empty(), "ビューは行を返すはず");

    // `funnel.fs_exclude_contract_prefix` の行を消すと、その名前を含む文で失敗する。
    {
        let conn = db::open(&path).unwrap();
        conn.execute(
            "DELETE FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix'",
            [],
        )
        .unwrap();
    }
    let (code, out, err) = run_cli(
        &[
            "query",
            "--db",
            db_path,
            "SELECT * FROM ops_v_member_daily_metrics",
        ],
        NOW,
    );
    assert_eq!(code, 1);
    assert!(out.is_empty(), "{out}");
    assert!(
        err.contains("設定 funnel.fs_exclude_contract_prefix がありません"),
        "{err}"
    );

    // `list_batch.outcome_days` の行を消すと、その名前を含む文で失敗する
    // （`funnel.fs_exclude_contract_prefix` の行は戻しておく）。
    {
        let conn = db::open(&path).unwrap();
        conn.execute(
            "INSERT INTO ops_settings (key, value, note)
             VALUES ('funnel.fs_exclude_contract_prefix', '', NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "DELETE FROM ops_settings WHERE key = 'list_batch.outcome_days'",
            [],
        )
        .unwrap();
    }
    let (code, out, err) = run_cli(
        &[
            "query",
            "--db",
            db_path,
            "SELECT * FROM ops_v_batch_outcomes",
        ],
        NOW,
    );
    assert_eq!(code, 1);
    assert!(out.is_empty(), "{out}");
    assert!(err.contains("list_batch.outcome_days"), "{err}");
}
