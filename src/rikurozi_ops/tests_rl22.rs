//! RL22 のテスト。
//!
//! テストごとに一時ディレクトリの DB を作る
//! （`migrate` → `load_sample` → `ingest_file(rl04.jsonl)` → `ingest_file(rl05.jsonl)`
//! → `derive_funnel_events(1)` → `call_match::match_calls`）。
//! `tests_rl13.rs` の組み立ての関数は private なので、並びを写している。
//! `now` は `2027-01-14T03:00:00Z` に固定する。`month` = `2027-01`、`as_of` = `2027-01-31`。
//! サンプルの値はすべて架空（期待値は RL13 のテストの `member_day_calls.csv` の値から手で足したもの）。

use super::{call_match, calls_check_export, cli, db, derive, ingest};
use rusqlite::{params, Connection};
use std::fs;
use std::path::{Path, PathBuf};

const NOW: &str = "2027-01-14T03:00:00Z";

const MONTH: &str = "2027-01";
const AS_OF: &str = "2027-01-31";

/// 設定 `calls_check.min_calls` のキー。
const KEY_MIN_CALLS: &str = "calls_check.min_calls";

const CALLS_CHECK_HEADER: &str = "scope_type,scope_id,zoom_calls,hubspot_calls,matched,zoom_only,hubspot_only,hubspot_per_zoom_pct,member_days,member_days_flagged";
const CALLS_CHECK_DAYS_HEADER: &str =
    "day,member_id,zoom_calls,hubspot_calls,matched,zoom_only,hubspot_only,flag";

/// 既定（`calls_check.min_calls` = 20）の `calls_check.csv`。
///
/// 元は RL13 の `member_day_calls.csv` の 8 行:
/// `2027-01-05` 担当不明 (1,0,0,1,0)、`2027-01-05` m-002 (10,10,0,10,10)、
/// `2027-01-05` m-004 (8,0,0,8,0)、`2027-01-06` m-002 (1,0,0,1,0)、
/// `2027-01-06` m-003 (5,0,0,5,0)、`2027-01-07` m-003 (4,0,0,4,0)、
/// `2027-01-13` m-002 (2,2,0,2,2)、`2027-01-13` m-003 (3,2,1,2,1)。
/// m-003 は `2027-01-06` まで u-fs-1、`2027-01-07` から u-fs-2。
const EXPECTED_CALLS_CHECK_20: &str = "\
scope_type,scope_id,zoom_calls,hubspot_calls,matched,zoom_only,hubspot_only,hubspot_per_zoom_pct,member_days,member_days_flagged
member,m-002,13,12,0,13,12,92.3,3,0
member,m-003,12,2,1,11,1,16.7,3,0
member,m-004,8,0,0,8,0,0.0,1,0
unit,u-bpo-1,8,0,0,8,0,0.0,1,0
unit,u-fs-1,18,12,0,18,12,66.7,4,0
unit,u-fs-2,7,2,1,6,1,28.6,2,0
department,bpo,8,0,0,8,0,0.0,1,0
department,fs,25,14,1,24,13,56.0,6,0
unmapped,,1,0,0,1,0,0.0,1,1
";

/// 既定（20）の `calls_check_days.csv`。印が付くのは担当不明の 1 行だけ。
const EXPECTED_DAYS_20: &str = "\
day,member_id,zoom_calls,hubspot_calls,matched,zoom_only,hubspot_only,flag
2027-01-05,,1,0,0,1,0,unmapped
";

/// 設定 5 の `calls_check.csv`（`member_days_flagged` だけが変わる）。
const EXPECTED_CALLS_CHECK_5: &str = "\
scope_type,scope_id,zoom_calls,hubspot_calls,matched,zoom_only,hubspot_only,hubspot_per_zoom_pct,member_days,member_days_flagged
member,m-002,13,12,0,13,12,92.3,3,0
member,m-003,12,2,1,11,1,16.7,3,1
member,m-004,8,0,0,8,0,0.0,1,1
unit,u-bpo-1,8,0,0,8,0,0.0,1,1
unit,u-fs-1,18,12,0,18,12,66.7,4,1
unit,u-fs-2,7,2,1,6,1,28.6,2,0
department,bpo,8,0,0,8,0,0.0,1,1
department,fs,25,14,1,24,13,56.0,6,1
unmapped,,1,0,0,1,0,0.0,1,1
";

/// 設定 5 の `calls_check_days.csv`（RL13 の `EXPECTED_MEMBER_DAY_CALLS` の印の付いた 3 行）。
const EXPECTED_DAYS_5: &str = "\
day,member_id,zoom_calls,hubspot_calls,matched,zoom_only,hubspot_only,flag
2027-01-05,,1,0,0,1,0,unmapped
2027-01-05,m-004,8,0,0,8,0,hubspot_missing
2027-01-06,m-003,5,0,0,5,0,hubspot_missing
";

/// 設定 1 の `calls_check.csv`。
const EXPECTED_CALLS_CHECK_1: &str = "\
scope_type,scope_id,zoom_calls,hubspot_calls,matched,zoom_only,hubspot_only,hubspot_per_zoom_pct,member_days,member_days_flagged
member,m-002,13,12,0,13,12,92.3,3,1
member,m-003,12,2,1,11,1,16.7,3,3
member,m-004,8,0,0,8,0,0.0,1,1
unit,u-bpo-1,8,0,0,8,0,0.0,1,1
unit,u-fs-1,18,12,0,18,12,66.7,4,2
unit,u-fs-2,7,2,1,6,1,28.6,2,2
department,bpo,8,0,0,8,0,0.0,1,1
department,fs,25,14,1,24,13,56.0,6,4
unmapped,,1,0,0,1,0,0.0,1,1
";

/// 設定 1 の `calls_check_days.csv`（6 行）。
const EXPECTED_DAYS_1: &str = "\
day,member_id,zoom_calls,hubspot_calls,matched,zoom_only,hubspot_only,flag
2027-01-05,,1,0,0,1,0,unmapped
2027-01-05,m-004,8,0,0,8,0,hubspot_missing
2027-01-06,m-002,1,0,0,1,0,hubspot_missing
2027-01-06,m-003,5,0,0,5,0,hubspot_missing
2027-01-07,m-003,4,0,0,4,0,hubspot_missing
2027-01-13,m-003,3,2,1,2,1,hubspot_low
";

/// テスト 6 で足す、Zoom の発信が無い日の HubSpot の通話（m-001・2027-01-08）。
/// `calls_check.csv` の m-001・u-fs-1・fs の行に、この 1 件が足される。
const EXPECTED_CALLS_CHECK_ZOOM_ZERO: &str = "\
scope_type,scope_id,zoom_calls,hubspot_calls,matched,zoom_only,hubspot_only,hubspot_per_zoom_pct,member_days,member_days_flagged
member,m-001,0,1,0,0,1,,1,0
member,m-002,13,12,0,13,12,92.3,3,0
member,m-003,12,2,1,11,1,16.7,3,0
member,m-004,8,0,0,8,0,0.0,1,0
unit,u-bpo-1,8,0,0,8,0,0.0,1,0
unit,u-fs-1,18,13,0,18,13,72.2,5,0
unit,u-fs-2,7,2,1,6,1,28.6,2,0
department,bpo,8,0,0,8,0,0.0,1,0
department,fs,25,15,1,24,14,60.0,7,0
unmapped,,1,0,0,1,0,0.0,1,1
";

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

fn ingest_fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/rikurozi_ops/fixtures/ingest")
        .join(name)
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

fn export(path: &Path, out_dir: &Path) -> calls_check_export::CallsCheckExport {
    let conn = db::open(path).unwrap();
    calls_check_export::export_calls_check(&conn, MONTH, AS_OF, out_dir).unwrap()
}

fn set_min_calls(path: &Path, value: &str) {
    let conn = db::open(path).unwrap();
    conn.execute(
        "UPDATE ops_settings SET value = ?1 WHERE key = ?2",
        params![value, KEY_MIN_CALLS],
    )
    .unwrap();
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

/// 1 行を CSV の欄にする（引用符で囲まれた欄の中の `,` は区切りにしない。`""` は 1 つの `"`）。
fn csv_fields(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                current.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => fields.push(std::mem::take(&mut current)),
            _ => current.push(c),
        }
    }
    fields.push(current);
    fields
}

/// `calls_check.csv` の人レベルの行（`member` と `unmapped`）の `member_days_flagged` の合計。
///
/// 日 × 人の 1 行は、人レベルの行にちょうど 1 つだけ入るので、この合計は
/// `calls_check_days.csv` の行の数と同じになる（unit・department の行は、同じ日 × 人を
/// 別の範囲でも数えているので足さない）。
fn person_flagged_total(lines: &[String]) -> i64 {
    lines
        .iter()
        .skip(1)
        .map(|line| csv_fields(line))
        .filter(|fields| fields[0] == "member" || fields[0] == "unmapped")
        .map(|fields| fields[9].parse::<i64>().unwrap())
        .sum()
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

// ---------------------------------------------------------------------
// 受け入れ条件
// ---------------------------------------------------------------------

/// 1. `calls_check.csv` の member・unit・department・unmapped の行の値。
///    m-003 の `2027-01-04`〜`06` の分は `u-fs-1`、`07` 日以降は `u-fs-2` に入る。
#[test]
fn calls_check_csv_は仕様どおり() {
    let dir = tempfile::tempdir().unwrap();
    let path = prepared_db(&dir);
    let out = dir.path().join("export");

    let result = export(&path, &out);

    assert_eq!(result.rows, 9);
    assert_eq!(result.flagged_days, 1);
    let lines = read_csv(&out.join("calls_check.csv"));
    assert_eq!(lines[0], CALLS_CHECK_HEADER);
    assert_eq!(lines.join("\n") + "\n", EXPECTED_CALLS_CHECK_20);

    // 2 つのファイルだけを書く。
    let mut names: Vec<String> = fs::read_dir(&out)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "calls_check.csv".to_string(),
            "calls_check_days.csv".to_string()
        ]
    );
}

/// 2. 既定（20）: `calls_check_days.csv` は unmapped の 1 行だけ。
///    人レベルの `member_days_flagged` の合計も 1（RL13 のテスト `min_calls_を変えると印が変わる` と同じ）。
#[test]
fn 既定の20なら印は担当不明の1行だけ() {
    let dir = tempfile::tempdir().unwrap();
    let path = prepared_db(&dir);
    let out = dir.path().join("export");

    let result = export(&path, &out);

    assert_eq!(result.flagged_days, 1);
    let days = read_csv(&out.join("calls_check_days.csv"));
    assert_eq!(days[0], CALLS_CHECK_DAYS_HEADER);
    assert_eq!(days.join("\n") + "\n", EXPECTED_DAYS_20);

    let check = read_csv(&out.join("calls_check.csv"));
    assert_eq!(person_flagged_total(&check), 1);
}

/// 3. 設定を `5` にすると、`calls_check_days.csv` は RL13 のテストの `EXPECTED_MEMBER_DAY_CALLS`
///    （`min_calls` = 5 の値）の印の付いた 3 行と同じ。
#[test]
fn 設定5なら印の付いた3行() {
    let dir = tempfile::tempdir().unwrap();
    let path = prepared_db(&dir);
    set_min_calls(&path, "5");
    let out = dir.path().join("export");

    let result = export(&path, &out);

    assert_eq!(result.flagged_days, 3);
    let days = read_csv(&out.join("calls_check_days.csv"));
    assert_eq!(days[0], CALLS_CHECK_DAYS_HEADER);
    assert_eq!(days.join("\n") + "\n", EXPECTED_DAYS_5);

    let check = read_csv(&out.join("calls_check.csv"));
    assert_eq!(check.join("\n") + "\n", EXPECTED_CALLS_CHECK_5);
    assert_eq!(person_flagged_total(&check), 3);
}

/// 4. 設定を `1` にすると 6 行。どの設定でも、人レベルの `member_days_flagged` の合計と
///    `calls_check_days.csv` の行の数が同じ。
#[test]
fn 設定1なら6行で_印の合計と明細の行数が同じ() {
    let dir = tempfile::tempdir().unwrap();
    let path = prepared_db(&dir);

    // 既定（20）。
    let out_20 = dir.path().join("export-20");
    let result_20 = export(&path, &out_20);
    let check_20 = read_csv(&out_20.join("calls_check.csv"));
    assert_eq!(
        person_flagged_total(&check_20),
        i64::try_from(result_20.flagged_days).unwrap()
    );

    // 5。
    set_min_calls(&path, "5");
    let out_5 = dir.path().join("export-5");
    let result_5 = export(&path, &out_5);
    let check_5 = read_csv(&out_5.join("calls_check.csv"));
    assert_eq!(
        person_flagged_total(&check_5),
        i64::try_from(result_5.flagged_days).unwrap()
    );

    // 1。
    set_min_calls(&path, "1");
    let out_1 = dir.path().join("export-1");
    let result_1 = export(&path, &out_1);

    assert_eq!(result_1.flagged_days, 6);
    let days = read_csv(&out_1.join("calls_check_days.csv"));
    assert_eq!(days[0], CALLS_CHECK_DAYS_HEADER);
    assert_eq!(days.join("\n") + "\n", EXPECTED_DAYS_1);

    let check_1 = read_csv(&out_1.join("calls_check.csv"));
    assert_eq!(check_1.join("\n") + "\n", EXPECTED_CALLS_CHECK_1);
    assert_eq!(person_flagged_total(&check_1), 6);
}

/// 5. 設定の行を消す・`0` にするとエラーで何も書かない。CLI の終了コードは 1。
#[test]
fn 設定が無いか0なら_何も書かない() {
    let dir = tempfile::tempdir().unwrap();
    let path = prepared_db(&dir);

    // 値が `0`。
    set_min_calls(&path, "0");
    {
        let conn = db::open(&path).unwrap();
        let out = dir.path().join("out-zero");
        let error = calls_check_export::export_calls_check(&conn, MONTH, AS_OF, &out)
            .unwrap_err()
            .to_string();
        assert!(error.contains(KEY_MIN_CALLS), "{error}");
        assert!(!out.exists(), "設定が 0 なのに書いた");
    }
    let out = dir.path().join("out-cli-zero");
    let (code, stdout, stderr) = run_cli(&[
        "export-calls-check",
        "--db",
        path.to_str().unwrap(),
        "--month",
        MONTH,
        "--as-of",
        AS_OF,
        "--out-dir",
        out.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains(KEY_MIN_CALLS), "{stderr}");
    assert!(!out.exists(), "設定が 0 なのに書いた");

    // 1 以上の整数でない値。
    set_min_calls(&path, "abc");
    {
        let conn = db::open(&path).unwrap();
        let out = dir.path().join("out-shape");
        let error = calls_check_export::export_calls_check(&conn, MONTH, AS_OF, &out)
            .unwrap_err()
            .to_string();
        assert!(error.contains(KEY_MIN_CALLS), "{error}");
        assert!(!out.exists(), "設定の形が違うのに書いた");
    }

    // 行が無い。
    {
        let conn = db::open(&path).unwrap();
        conn.execute(
            "DELETE FROM ops_settings WHERE key = ?1",
            params![KEY_MIN_CALLS],
        )
        .unwrap();
        let out = dir.path().join("out-missing");
        let error = calls_check_export::export_calls_check(&conn, MONTH, AS_OF, &out)
            .unwrap_err()
            .to_string();
        assert!(error.contains(KEY_MIN_CALLS), "{error}");
        assert!(!out.exists(), "設定が無いののに書いた");
    }
    let out = dir.path().join("out-cli-missing");
    let (code, stdout, stderr) = run_cli(&[
        "export-calls-check",
        "--db",
        path.to_str().unwrap(),
        "--month",
        MONTH,
        "--as-of",
        AS_OF,
        "--out-dir",
        out.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains(KEY_MIN_CALLS), "{stderr}");
    assert!(!out.exists(), "設定が無いののに書いた");
}

/// 6. `zoom_calls` が 0 の人の `hubspot_per_zoom_pct` は空。
///    Zoom の発信が無い日の HubSpot の通話を 1 件足して確かめる（架空の 1 件）。
#[test]
fn zoom_calls_が0なら割合は空() {
    let dir = tempfile::tempdir().unwrap();
    let path = prepared_db(&dir);
    {
        let conn = db::open(&path).unwrap();
        conn.execute(
            "INSERT INTO ops_activities
               (source, source_activity_id, activity_type, member_id, occurred_at, occurred_date,
                direction, call_result, raw_id)
             VALUES ('hubspot', 'rl22-hs-only', 'call', 'm-001', '2027-01-08T05:00:00Z', '2027-01-08',
                     'outbound', 'connected', NULL)",
            [],
        )
        .unwrap();
    }
    let out = dir.path().join("export");

    let result = export(&path, &out);

    assert_eq!(result.rows, 10);
    // 印の付く行は変わらない（担当不明の 1 行だけ）。
    assert_eq!(result.flagged_days, 1);
    let lines = read_csv(&out.join("calls_check.csv"));
    assert_eq!(lines[0], CALLS_CHECK_HEADER);
    assert_eq!(lines.join("\n") + "\n", EXPECTED_CALLS_CHECK_ZOOM_ZERO);

    let m_001 = lines
        .iter()
        .map(|line| csv_fields(line))
        .find(|fields| fields[0] == "member" && fields[1] == "m-001")
        .unwrap();
    assert_eq!(m_001[2], "0");
    assert_eq!(m_001[7], "");
}

/// 7. `as_of` が暦に無ければエラー。`out_dir` にファイルがあればエラー。
///    CLI の引数が足りなければ終了コード 2。
#[test]
fn 暦に無い日_出力先がある_引数が足りない() {
    let dir = tempfile::tempdir().unwrap();
    let path = prepared_db(&dir);
    let conn = db::open(&path).unwrap();

    // `as_of` が暦に無い（サンプルの暦は 1 月だけ）。
    let out = dir.path().join("out-calendar");
    let error = calls_check_export::export_calls_check(&conn, "2027-02", "2027-02-01", &out)
        .unwrap_err()
        .to_string();
    assert!(error.contains("暦"), "{error}");
    assert!(!out.exists(), "暦に無い日なのに書いた");

    // `out_dir` にファイルがある（すでにあるファイルは変えない）。
    let out = dir.path().join("not-empty");
    fs::create_dir(&out).unwrap();
    fs::write(out.join("already.csv"), "そのまま").unwrap();
    assert!(calls_check_export::export_calls_check(&conn, MONTH, AS_OF, &out).is_err());
    let mut names: Vec<String> = fs::read_dir(&out)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    assert_eq!(names, vec!["already.csv".to_string()]);
    assert_eq!(
        fs::read_to_string(out.join("already.csv")).unwrap(),
        "そのまま"
    );

    // CLI: 引数が足りなければ終了コード 2（引数を読む段階で止まる）。
    let out = dir.path().join("out-cli");
    let (code, stdout, stderr) = run_cli(&[
        "export-calls-check",
        "--db",
        path.to_str().unwrap(),
        "--month",
        MONTH,
        "--out-dir",
        out.to_str().unwrap(),
    ]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(!out.exists(), "引数が足りないのに書いた");

    // CLI: 揃っていれば `rows=N flagged_days=N` を書いて終了コード 0。
    let (code, stdout, stderr) = run_cli(&[
        "export-calls-check",
        "--db",
        path.to_str().unwrap(),
        "--month",
        MONTH,
        "--as-of",
        AS_OF,
        "--out-dir",
        out.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, "rows=9 flagged_days=1\n");
    assert_eq!(
        read_csv(&out.join("calls_check.csv")).join("\n") + "\n",
        EXPECTED_CALLS_CHECK_20
    );
}

/// 8. DB を変えない（読むだけ）。
#[test]
fn dbを変えない() {
    let dir = tempfile::tempdir().unwrap();
    let path = prepared_db(&dir);
    let out = dir.path().join("export");

    let conn = db::open(&path).unwrap();
    let tables = [
        "ops_funnel_events",
        "ops_activities",
        "ops_raw_records",
        "ops_settings",
        "ops_call_matches",
    ];
    let count = |conn: &Connection| -> Vec<i64> {
        tables
            .iter()
            .map(|table| {
                conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap()
            })
            .collect()
    };
    let before = count(&conn);

    calls_check_export::export_calls_check(&conn, MONTH, AS_OF, &out).unwrap();

    assert_eq!(before, count(&conn));
}
