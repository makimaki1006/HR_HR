//! RL14 のテスト。
//!
//! テストごとに一時ディレクトリの DB を作る。サンプルの値はすべて架空
//! （仕様書 `docs/rikurozi_ops/tasks/RL14-summary-export.md` の期待値）。
//!
//! - A: `migrate` → `load_sample` → `ingest_file(rl04.jsonl)` → `ingest_file(rl05.jsonl)`
//!   → `derive_funnel_events(1)` → `cs::sync_engagements`（`now` = `2027-01-14T03:00:00Z`）
//! - B: `migrate` → `load_sample` → `cli::load_sample_rl02` → 2027-02 の暦を足す

use super::summary_export::{self, SummaryExport, METRIC_ORDER};
use super::{cli, cs, db, derive, ingest, report};
use rusqlite::{params, Connection};
use std::fs;
use std::path::{Path, PathBuf};

/// `migrate`・`load_sample`・`ingest` に渡す `now`。
const NOW: &str = "2027-01-14T03:00:00Z";
/// B の DB に入れるときの `now`。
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

/// A の DB（予実と CS）。
fn engaged_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = sample_db(dir);
    {
        let mut conn = db::open(&path).unwrap();
        ingest::ingest_file(&mut conn, &fixture("rl04.jsonl"), NOW).unwrap();
        ingest::ingest_file(&mut conn, &fixture("rl05.jsonl"), NOW).unwrap();
        derive::derive_funnel_events(&mut conn, 1).unwrap();
        cs::sync_engagements(&mut conn).unwrap();
    }
    path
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

/// B の DB（配布の回）。
fn batches_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("ops.db");
    {
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW_RL02).unwrap();
        db::load_sample(&mut conn).unwrap();
        cli::load_sample_rl02(&mut conn).unwrap();
        add_february_calendar(&conn);
    }
    path
}

/// CSV を読んで行にする（先頭の BOM は取り除く。BOM が無ければ失敗）。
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

fn export(path: &Path, month: &str, as_of: &str, out_dir: &Path) -> SummaryExport {
    let conn = db::open(path).unwrap();
    summary_export::export_summary(&conn, month, as_of, out_dir).unwrap()
}

// ---------------------------------------------------------------------
// 純粋な計算
// ---------------------------------------------------------------------

#[test]
fn pace_target_floors_and_handles_empty() {
    // 400 × 8 ÷ 19 = 168.42… → 168
    assert_eq!(summary_export::pace_target(Some(400), 8, 19), Some(168));
    // 10 × 8 ÷ 19 = 4.21… → 4
    assert_eq!(summary_export::pace_target(Some(10), 8, 19), Some(4));
    // 1200 × 8 ÷ 19 = 505.26… → 505
    assert_eq!(summary_export::pace_target(Some(1200), 8, 19), Some(505));
    // 60 × 8 ÷ 19 = 25.26… → 25
    assert_eq!(summary_export::pace_target(Some(60), 8, 19), Some(25));
    // 目標が無ければ空。月の営業日が 0 なら空。
    assert_eq!(summary_export::pace_target(None, 8, 19), None);
    assert_eq!(summary_export::pace_target(Some(400), 0, 0), None);
    // 月の初めの休日（営業日 0 日目）は 0。
    assert_eq!(summary_export::pace_target(Some(400), 0, 19), Some(0));
}

#[test]
fn average_is_rounded_to_one_decimal() {
    assert_eq!(summary_export::average_to_one_decimal(&[]), None);
    assert_eq!(
        summary_export::average_to_one_decimal(&[0, 0, 0]),
        Some("0.0".to_string())
    );
    assert_eq!(
        summary_export::average_to_one_decimal(&[1, 2]),
        Some("1.5".to_string())
    );
    // 2 ÷ 3 = 0.666… → 0.7、1 ÷ 3 = 0.333… → 0.3
    assert_eq!(
        summary_export::average_to_one_decimal(&[1, 1, 2]),
        Some("1.3".to_string())
    );
    assert_eq!(
        summary_export::average_to_one_decimal(&[0, 0, 1]),
        Some("0.3".to_string())
    );
    // 2.25 → 2.3（四捨五入）
    assert_eq!(
        summary_export::average_to_one_decimal(&[2, 2, 2, 3]),
        Some("2.3".to_string())
    );
}

#[test]
fn csv_field_quotes_only_when_needed() {
    assert_eq!(summary_export::csv_field("m-002"), "m-002");
    assert_eq!(summary_export::csv_field("発信数"), "発信数");
    assert_eq!(summary_export::csv_field("a,b"), "\"a,b\"");
    assert_eq!(summary_export::csv_field("a\"b"), "\"a\"\"b\"");
    assert_eq!(summary_export::csv_field(""), "");
    assert_eq!(
        summary_export::csv_line(&["a", "b,c", "d"]),
        "a,\"b,c\",d".to_string()
    );
}

#[test]
fn month_shape_is_checked() {
    assert!(summary_export::parse_month("2027-01").is_ok());
    assert!(summary_export::parse_month("2027-1").is_err());
    assert!(summary_export::parse_month("2027-13").is_err());
    assert!(summary_export::parse_month("2027/01").is_err());
    assert!(summary_export::parse_month("2027-01-01").is_err());
    assert!(summary_export::parse_month("").is_err());
}

/// 指標の並びが RL02 の `report.rs` の `METRICS` と同じであること
/// （`summary_export.rs` の `METRIC_ORDER` はその写し）。
#[test]
fn metric_order_matches_report() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let conn = db::open(&path).unwrap();
    let totals =
        report::period_totals(&conn, "2027-01-01", "2027-01-31", report::ReportScope::All).unwrap();
    let metrics: Vec<&str> = totals.iter().map(|(metric, _)| metric.as_str()).collect();
    assert_eq!(metrics, METRIC_ORDER.to_vec());
}

// ---------------------------------------------------------------------
// A. 予実と CS
// ---------------------------------------------------------------------

/// 1. `progress.csv` に仕様書の行がある（ほかの行もある）。
#[test]
fn progress_csv_has_expected_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let out = dir.path().join("out");
    export(&path, "2027-01", "2027-01-14", &out);

    let lines = read_csv(&out.join("progress.csv"));
    assert_eq!(
        lines[0],
        "scope_type,scope_id,metric,metric_label,actual,target,pace_target,business_day_seq,business_days_in_month"
    );
    // RL16 で契約種別 `CS-` の取引（2027-01-13 の商談・成約）は数えない。
    for expected in [
        "member,m-002,calls,発信数,13,400,168,8,19",
        "member,m-002,appointments,アポ数,1,10,4,8,19",
        "member,m-002,meetings_held,商談数,5,,,8,19",
        "member,m-002,won,成約数,1,,,8,19",
        "unit,u-fs-1,calls,発信数,18,1200,505,8,19",
        "unit,u-fs-1,meetings_held,商談数,6,,,8,19",
        "department,fs,appointments,アポ数,4,60,25,8,19",
    ] {
        assert!(
            lines.iter().any(|line| line == expected),
            "{expected} が無い: {lines:?}"
        );
    }
}

/// 2. 行の数が 3 つのビューの `day = as_of` の行の数の合計と同じ。並びが決まりのとおり。
#[test]
fn progress_csv_row_count_and_order() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let out = dir.path().join("out");
    let summary = export(&path, "2027-01", "2027-01-14", &out);

    let lines = read_csv(&out.join("progress.csv"));
    let rows = &lines[1..];
    let conn = db::open(&path).unwrap();
    let expected = count(
        &conn,
        "SELECT (SELECT COUNT(*) FROM ops_v_member_monthly_progress WHERE day = '2027-01-14')
              + (SELECT COUNT(*) FROM ops_v_unit_monthly_progress WHERE day = '2027-01-14')
              + (SELECT COUNT(*) FROM ops_v_department_monthly_progress WHERE day = '2027-01-14')",
    );
    assert_eq!(rows.len() as i64, expected);
    assert_eq!(summary.progress_rows, rows.len());

    // member の行がすべて unit より前（department は unit より後）。
    let last_member = rows
        .iter()
        .rposition(|line| fields(line)[0] == "member")
        .expect("member の行が無い");
    let first_unit = rows
        .iter()
        .position(|line| fields(line)[0] == "unit")
        .expect("unit の行が無い");
    assert!(last_member < first_unit, "{rows:?}");
    let last_unit = rows
        .iter()
        .rposition(|line| fields(line)[0] == "unit")
        .unwrap();
    let first_department = rows
        .iter()
        .position(|line| fields(line)[0] == "department")
        .expect("department の行が無い");
    assert!(last_unit < first_department, "{rows:?}");

    // 同じ scope_id の中で calls が connected_calls より前。
    let calls = rows
        .iter()
        .position(|line| {
            let f = fields(line);
            f[1] == "m-002" && f[2] == "calls"
        })
        .expect("m-002 の calls が無い");
    let connected = rows
        .iter()
        .position(|line| {
            let f = fields(line);
            f[1] == "m-002" && f[2] == "connected_calls"
        })
        .expect("m-002 の connected_calls が無い");
    assert!(calls < connected, "{rows:?}");

    // 全体としても、scope_type → scope_id → metric（METRICS の順）で並んでいる。
    let mut previous: Option<(usize, &str, usize)> = None;
    for line in rows {
        let f = fields(line);
        let scope = ["member", "unit", "department"]
            .iter()
            .position(|name| *name == f[0])
            .unwrap_or_else(|| panic!("知らない scope_type: {line}"));
        let metric = METRIC_ORDER
            .iter()
            .position(|name| *name == f[2])
            .unwrap_or_else(|| panic!("知らない指標: {line}"));
        let key = (scope, f[1], metric);
        if let Some(previous) = previous {
            assert!(previous < key, "並びが逆: {previous:?} → {key:?}");
        }
        previous = Some(key);
    }
}

/// 3. `cs.csv` の 1 行。
#[test]
fn cs_csv_has_expected_row() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);

    let out = dir.path().join("out");
    export(&path, "2027-01", "2027-01-14", &out);
    assert_eq!(
        read_csv(&out.join("cs.csv")),
        vec![
            "received,assigned,unmapped,unassigned,first_assigned,avg_days_to_first_assign"
                .to_string(),
            "4,1,1,2,3,0.0".to_string(),
        ]
    );

    let out = dir.path().join("out-month-end");
    export(&path, "2027-01", "2027-01-31", &out);
    assert_eq!(
        read_csv(&out.join("cs.csv")),
        vec![
            "received,assigned,unmapped,unassigned,first_assigned,avg_days_to_first_assign"
                .to_string(),
            "6,3,1,2,5,0.0".to_string(),
        ]
    );
}

/// 4. 戻り値の `cs_received` が 4。
#[test]
fn summary_returns_cs_received() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let out = dir.path().join("out");
    let summary = export(&path, "2027-01", "2027-01-14", &out);
    assert_eq!(summary.cs_received, 4);
}

/// 5. エラーのときは `out_dir` に何も書かない。
#[test]
fn errors_write_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let conn = db::open(&path).unwrap();

    // as_of が月の外。
    let out = dir.path().join("out-outside");
    assert!(summary_export::export_summary(&conn, "2027-01", "2027-02-01", &out).is_err());
    assert!(!out.exists(), "月の外なのに書いた");

    // month の形が違う。
    let out = dir.path().join("out-month-shape");
    assert!(summary_export::export_summary(&conn, "2027-1", "2027-01-14", &out).is_err());
    assert!(!out.exists(), "月の形が違うのに書いた");

    // as_of が暦に無い（ops_calendar_days から 2027-01-14 を消した写し）。
    let copy = dir.path().join("copy.db");
    fs::copy(&path, &copy).unwrap();
    {
        let copy_conn = db::open(&copy).unwrap();
        copy_conn
            .execute("DELETE FROM ops_calendar_days WHERE day = '2027-01-14'", [])
            .unwrap();
        let out = dir.path().join("out-no-calendar");
        let error =
            summary_export::export_summary(&copy_conn, "2027-01", "2027-01-14", &out).unwrap_err();
        assert!(
            error.to_string().contains("暦に 2027-01-14 がありません"),
            "{error}"
        );
        assert!(!out.exists(), "暦に無い日なのに書いた");
    }

    // out_dir にファイルがある（何も足さない）。
    let out = dir.path().join("out-not-empty");
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("dummy.txt"), "x").unwrap();
    assert!(summary_export::export_summary(&conn, "2027-01", "2027-01-14", &out).is_err());
    let names: Vec<String> = fs::read_dir(&out)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(names, vec!["dummy.txt".to_string()]);
}

/// 6. 5 つのファイルの先頭 3 バイトが BOM。
#[test]
fn files_start_with_bom() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let out = dir.path().join("out");
    export(&path, "2027-01", "2027-01-14", &out);

    for name in [
        "progress.csv",
        "batches.csv",
        "cs.csv",
        "metrics.csv",
        "calls_source.csv",
    ] {
        let bytes = fs::read(out.join(name)).unwrap();
        assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF], "{name}");
    }
}

// ---------------------------------------------------------------------
// B. 配布の回
// ---------------------------------------------------------------------

/// 7. 回 3 の `deals_total,deals_called,deals_contact_only` が `2,2,1`。
#[test]
fn batches_csv_has_batch3_consumption() {
    let dir = tempfile::tempdir().unwrap();
    let path = batches_db(&dir);
    let out = dir.path().join("out");
    export(&path, "2027-02", "2027-02-28", &out);

    let lines = read_csv(&out.join("batches.csv"));
    assert_eq!(
        lines[0],
        "batch_id,distributed_on,closes_on,deals_total,deals_called,deals_contact_only,appointments,meetings_held,won,member_id,list_key"
    );
    let row = lines
        .iter()
        .skip(1)
        .map(|line| fields(line))
        .find(|f| f[0] == "3")
        .expect("回 3 の行が無い");
    assert_eq!(&row[1..6], &["2027-02-01", "", "2", "2", "1"]);
}

/// 8. どの行も、`deals_*` が `consumption` の `total` の行と同じ、
///    `appointments`・`meetings_held`・`won` が `ops_v_batch_outcomes` を SQL で数えた値と同じ。
#[test]
fn batches_csv_matches_consumption_and_outcomes() {
    let dir = tempfile::tempdir().unwrap();
    let path = batches_db(&dir);
    let out = dir.path().join("out");
    let summary = export(&path, "2027-02", "2027-02-28", &out);

    let lines = read_csv(&out.join("batches.csv"));
    let rows = &lines[1..];
    assert!(!rows.is_empty());
    assert_eq!(summary.batches, rows.len());

    let conn = db::open(&path).unwrap();
    for line in rows {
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
}

/// 9. `distributed_on` が `as_of` より後の回は行に無い。
#[test]
fn batches_csv_excludes_future_batches() {
    let dir = tempfile::tempdir().unwrap();
    let path = batches_db(&dir);
    let out = dir.path().join("out");
    export(&path, "2027-02", "2027-02-28", &out);

    let lines = read_csv(&out.join("batches.csv"));
    for line in lines.iter().skip(1) {
        let f = fields(line);
        assert!(f[1] <= "2027-02-28", "{line}");
    }

    // 2027-01-31 を見ると、2027-02-01 に配った回 3 は出ない。
    let out = dir.path().join("out-january");
    export(&path, "2027-01", "2027-01-31", &out);
    let lines = read_csv(&out.join("batches.csv"));
    assert!(
        lines.iter().skip(1).all(|line| fields(line)[0] != "3"),
        "{lines:?}"
    );
}

// ---------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------

#[test]
fn cli_export_summary_prints_counts() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let out = dir.path().join("out");

    let (code, stdout, stderr) = run_cli(
        &[
            "export-summary",
            "--db",
            path.to_str().unwrap(),
            "--month",
            "2027-01",
            "--as-of",
            "2027-01-14",
            "--out-dir",
            out.to_str().unwrap(),
        ],
        NOW,
    );
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stdout.contains("cs_received=4"),
        "cs_received=4 が無い: {stdout}"
    );
    assert!(
        stdout.starts_with("progress_rows="),
        "出力の形が違う: {stdout}"
    );
    assert!(out.join("progress.csv").exists());
    assert!(out.join("batches.csv").exists());
    assert!(out.join("cs.csv").exists());

    // --month が無いと終了コード 2（引数を読む段階で止まる。2026-12-19 RL18 で揃えた）。
    let (code, stdout, stderr) = run_cli(
        &[
            "export-summary",
            "--db",
            path.to_str().unwrap(),
            "--as-of",
            "2027-01-14",
            "--out-dir",
            dir.path().join("out2").to_str().unwrap(),
        ],
        NOW,
    );
    assert_eq!(code, 2);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(!stderr.is_empty());

    // 形が違う月・暦に無い日も終了コード 1。
    let (code, _, _) = run_cli(
        &[
            "export-summary",
            "--db",
            path.to_str().unwrap(),
            "--month",
            "2027-1",
            "--as-of",
            "2027-01-14",
            "--out-dir",
            dir.path().join("out3").to_str().unwrap(),
        ],
        NOW,
    );
    assert_eq!(code, 1);
}
