//! RL21 のテスト。
//!
//! テストごとに一時ディレクトリの DB を作る。値はすべて架空
//! （仕様書 `docs/rikurozi_ops/tasks/RL21-export-views.md` の期待値）。
//!
//! - DB は `db::open` → `db::migrate` → `db::load_sample`（ユニット `u-fs-1`・`u-fs-2`・`u-bpo-1`・`u-cs-1`、
//!   メンバー `m-001`〜`m-007`、`m-003` は 2027-01-07 に `u-fs-1` から `u-fs-2` へ異動）。
//! - 入力の CSV はテストの中で書く（`export-summary` を流さない）。`as_of` = `2027-01-14`。
//! - 関数は読み取り専用で開いた接続で呼ぶ（DB に書かないことの確かめ）。

use super::{cli, db, readonly, views_export};
use std::fs;
use std::path::{Path, PathBuf};

const NOW: &str = "2027-01-14T03:00:00Z";
const AS_OF: &str = "2027-01-14";

/// `progress.csv` の見出し（`export-summary` と同じ 9 列）。
const PROGRESS_HEADER: &str = "scope_type,scope_id,metric,metric_label,actual,target,pace_target,business_day_seq,business_days_in_month";
/// `stale.csv` の見出し（`member_id` がある）。
const STALE_HEADER: &str = "deal_id,member_id,days,list_key";
/// `metrics.csv` の見出し（`scope_type` も `member_id` も無い）。
const METRICS_HEADER: &str = "metric,label,source,fallback_source,note";
/// `cs.csv` の見出し（`scope_type` も `member_id` も無い）。
const CS_HEADER: &str =
    "received,assigned,unmapped,unassigned,first_assigned,avg_days_to_first_assign";

/// `progress.csv` の行（元の順）。
const PROGRESS_ROWS: [&str; 5] = [
    "member,m-002,calls,架電,10,20,9,9,20",
    "member,m-003,calls,架電,5,20,9,9,20",
    "unit,u-fs-1,calls,架電,15,40,18,9,20",
    "unit,u-fs-2,calls,架電,5,40,18,9,20",
    "department,fs,calls,架電,20,80,36,9,20",
];

/// `stale.csv` の行（`m-001`・`m-004`・空）。1 行目と 3 行目の `list_key` は引用符でカンマを囲んだ値。
const STALE_ROWS: [&str; 3] = [
    "101,m-001,10,\"サンプル,リスト\"",
    "102,m-004,12,hubspot_import:サンプル",
    "103,,15,\"サンプル,リスト\"",
];

/// `metrics.csv` の行（数え方の説明。人の数を含まない）。
const METRICS_ROWS: [&str; 2] = [
    "calls,架電,zoom,hubspot,数え方の説明",
    "appointments,アポ,hubspot,,取引がアポのステージに入った日ごとに 1 件",
];

/// `cs.csv` の行。
const CS_ROWS: [&str; 1] = ["3,2,0,1,2,1.5"];

/// `scope_type`/`scope_id` と `member_id` の両方を持つ CSV の見出しと行。
const BOTH_HEADER: &str = "scope_type,scope_id,member_id,v";
const BOTH_ROW: &str = "member,m-002,m-001,x";

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

fn sample_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("ops.db");
    {
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW).unwrap();
        db::load_sample(&mut conn).unwrap();
        // RL38 で既定が「メンバーのフォルダを作らない」になった。このテストは今までの作り（作る）で確かめる。
        conn.execute(
            "UPDATE ops_settings SET value = '1' WHERE key = 'views.member_folders'",
            [],
        )
        .unwrap();
    }
    path
}

/// BOM 付きの CSV を書く（行の区切りは `\n`）。
fn write_csv(path: &Path, lines: &[&str]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    for line in lines {
        bytes.extend_from_slice(line.as_bytes());
        bytes.push(b'\n');
    }
    fs::write(path, bytes).unwrap();
}

/// 入力を作る: `summary/` に `progress.csv`・`metrics.csv`・`cs.csv`、`stale/` に `stale.csv`。
fn write_inputs(in_dir: &Path) {
    let mut progress = vec![PROGRESS_HEADER];
    progress.extend_from_slice(&PROGRESS_ROWS);
    write_csv(&in_dir.join("summary/progress.csv"), &progress);

    let mut metrics = vec![METRICS_HEADER];
    metrics.extend_from_slice(&METRICS_ROWS);
    write_csv(&in_dir.join("summary/metrics.csv"), &metrics);

    let mut cs = vec![CS_HEADER];
    cs.extend_from_slice(&CS_ROWS);
    write_csv(&in_dir.join("summary/cs.csv"), &cs);

    let mut stale = vec![STALE_HEADER];
    stale.extend_from_slice(&STALE_ROWS);
    write_csv(&in_dir.join("stale/stale.csv"), &stale);
}

/// 読み取り専用で開いた接続で分ける。
fn export_views(db_path: &Path, in_dir: &Path, out_dir: &Path) -> views_export::ViewsExport {
    let conn = readonly::open_readonly(db_path).unwrap();
    views_export::export_views(&conn, in_dir, AS_OF, out_dir).unwrap()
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

/// 見出し + 行（元の順）の期待値。
fn expected(header: &str, rows: &[&str]) -> Vec<String> {
    let mut lines = vec![header.to_string()];
    lines.extend(rows.iter().map(|row| row.to_string()));
    lines
}

/// `dir` の下のファイルを全部集める（ディレクトリは除く）。
fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in fs::read_dir(&current).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    files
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
// 1. progress.csv（scope_type と scope_id で分ける）
// ---------------------------------------------------------------------

/// 1. `members/m-002/progress.csv` は `m-002` の 1 行だけ。`units/u-fs-1/progress.csv` は
///    `u-fs-1` と `m-002` の 2 行（`m-003` は `as_of` に `u-fs-2` なので入らない）。
///    `units/u-fs-2/progress.csv` は `u-fs-2` と `m-003` の 2 行。`all/progress.csv` は 5 行とも。
///    `members/m-006/` は行が無いのでフォルダもファイルも無い（RL28）。`department` の行は `all/` にだけ入る。
#[test]
fn progress_csv_がメンバーとユニットと全体に分かれる() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let out_dir = dir.path().join("views");

    let result = export_views(&db_path, &in_dir, &out_dir);
    assert_eq!(
        result,
        views_export::ViewsExport {
            members: 4,
            units: 4,
            files: 4,
        }
    );

    assert_eq!(
        read_csv(&out_dir.join("members/m-002/progress.csv")),
        expected(PROGRESS_HEADER, &PROGRESS_ROWS[0..1])
    );
    assert_eq!(
        read_csv(&out_dir.join("members/m-003/progress.csv")),
        expected(PROGRESS_HEADER, &PROGRESS_ROWS[1..2])
    );
    assert!(
        !out_dir.join("members/m-006").exists(),
        "行の無いメンバーのフォルダが作られている"
    );
    assert_eq!(
        read_csv(&out_dir.join("units/u-fs-1/progress.csv")),
        expected(PROGRESS_HEADER, &[PROGRESS_ROWS[0], PROGRESS_ROWS[2]])
    );
    assert_eq!(
        read_csv(&out_dir.join("units/u-fs-2/progress.csv")),
        expected(PROGRESS_HEADER, &[PROGRESS_ROWS[1], PROGRESS_ROWS[3]])
    );
    assert_eq!(
        read_csv(&out_dir.join("units/u-bpo-1/progress.csv")),
        expected(PROGRESS_HEADER, &[])
    );
    assert_eq!(
        read_csv(&out_dir.join("units/u-cs-1/progress.csv")),
        expected(PROGRESS_HEADER, &[])
    );
    assert_eq!(
        read_csv(&out_dir.join("all/progress.csv")),
        expected(PROGRESS_HEADER, &PROGRESS_ROWS)
    );
}

/// 1. `scope_type`/`scope_id` と `member_id` の両方を持つ CSV は、`scope_type`/`scope_id` が先に当たる。
///    `member,m-002,m-001,x` の行は `members/m-002/` に入り、`members/m-001/` には入らない。
#[test]
fn scope_type_と_member_id_の両方があるときは_scope_type_が先に当たる() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    write_csv(&in_dir.join("both/both.csv"), &[BOTH_HEADER, BOTH_ROW]);
    let out_dir = dir.path().join("views");

    let result = export_views(&db_path, &in_dir, &out_dir);
    assert_eq!(result.files, 5);

    // `scope_id`（m-002）で決まり、`member_id`（m-001）では決まらない。
    assert_eq!(
        read_csv(&out_dir.join("members/m-002/both.csv")),
        expected(BOTH_HEADER, &[BOTH_ROW])
    );
    assert_eq!(
        read_csv(&out_dir.join("members/m-001/both.csv")),
        expected(BOTH_HEADER, &[])
    );
    // m-002 の `as_of` の所属は u-fs-1。
    assert_eq!(
        read_csv(&out_dir.join("units/u-fs-1/both.csv")),
        expected(BOTH_HEADER, &[BOTH_ROW])
    );
    assert_eq!(
        read_csv(&out_dir.join("units/u-fs-2/both.csv")),
        expected(BOTH_HEADER, &[])
    );
    assert_eq!(
        read_csv(&out_dir.join("all/both.csv")),
        expected(BOTH_HEADER, &[BOTH_ROW])
    );
}

// ---------------------------------------------------------------------
// 2. stale.csv（member_id で分ける）
// ---------------------------------------------------------------------

/// 2. `members/m-004/` に `m-004` の行、`units/u-fs-1/` に `m-001` の行、`units/u-bpo-1/` に
///    `m-004` の行、`all/` に 3 行。`member_id` が空の行は `all/` だけ。
#[test]
fn stale_csv_がmember_idで分かれる() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let out_dir = dir.path().join("views");
    export_views(&db_path, &in_dir, &out_dir);

    assert_eq!(
        read_csv(&out_dir.join("members/m-001/stale.csv")),
        expected(STALE_HEADER, &STALE_ROWS[0..1])
    );
    assert_eq!(
        read_csv(&out_dir.join("members/m-004/stale.csv")),
        expected(STALE_HEADER, &STALE_ROWS[1..2])
    );
    assert_eq!(
        read_csv(&out_dir.join("units/u-fs-1/stale.csv")),
        expected(STALE_HEADER, &STALE_ROWS[0..1])
    );
    assert_eq!(
        read_csv(&out_dir.join("units/u-bpo-1/stale.csv")),
        expected(STALE_HEADER, &STALE_ROWS[1..2])
    );
    // m-003・m-005（u-fs-2）と m-006・m-007（u-cs-1）は行が無いので見出しだけ。
    assert_eq!(
        read_csv(&out_dir.join("units/u-fs-2/stale.csv")),
        expected(STALE_HEADER, &[])
    );
    assert_eq!(
        read_csv(&out_dir.join("units/u-cs-1/stale.csv")),
        expected(STALE_HEADER, &[])
    );
    assert_eq!(
        read_csv(&out_dir.join("all/stale.csv")),
        expected(STALE_HEADER, &STALE_ROWS)
    );

    // 空の行は `all/` だけ。
    for path in files_under(&out_dir.join("members")) {
        let lines = read_csv(&path);
        assert!(
            !lines.iter().any(|line| line == STALE_ROWS[2]),
            "{}: 空の行が入っている",
            path.display()
        );
    }
    for path in files_under(&out_dir.join("units")) {
        let lines = read_csv(&path);
        assert!(
            !lines.iter().any(|line| line == STALE_ROWS[2]),
            "{}: 空の行が入っている",
            path.display()
        );
    }
}

// ---------------------------------------------------------------------
// 3. metrics.csv と cs.csv
// ---------------------------------------------------------------------

/// 3. `metrics.csv` はどのディレクトリにも同じ中身で置かれる。`cs.csv`（見出しに `scope_type` も
///    `member_id` も無い）は `all/` だけ。`in_dir` 直下のファイルと 2 段より深いものは読まない。
#[test]
fn metrics_csv_はどこでも同じで_cs_csv_は_all_だけ() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    // 読まないもの（`in_dir` 直下・2 段より深い）。
    write_csv(
        &in_dir.join("top.csv"),
        &[PROGRESS_HEADER, PROGRESS_ROWS[0]],
    );
    write_csv(
        &in_dir.join("summary/deep/progress.csv"),
        &[PROGRESS_HEADER, PROGRESS_ROWS[0]],
    );
    let out_dir = dir.path().join("views");
    let result = export_views(&db_path, &in_dir, &out_dir);
    assert_eq!(result.files, 4, "直下と 2 段より深いものは読まない");

    let metrics = expected(METRICS_HEADER, &METRICS_ROWS);
    let mut placed = Vec::new();
    for path in files_under(&out_dir) {
        if path.file_name().and_then(|name| name.to_str()) != Some("metrics.csv") {
            continue;
        }
        assert_eq!(read_csv(&path), metrics, "{}", path.display());
        placed.push(path);
    }
    // all/ 1 つ + ユニット 4 つ + メンバー 4 つ。
    assert_eq!(placed.len(), 9);

    assert_eq!(
        read_csv(&out_dir.join("all/cs.csv")),
        expected(CS_HEADER, &CS_ROWS)
    );
    for path in files_under(&out_dir) {
        if path.file_name().and_then(|name| name.to_str()) == Some("cs.csv") {
            assert_eq!(path, out_dir.join("all/cs.csv"));
        }
    }
}

// ---------------------------------------------------------------------
// 4. 行の文字列が元のまま・BOM
// ---------------------------------------------------------------------

/// 4. `list_key` に `"サンプル,リスト"`（引用符でカンマを囲んだ値）を持つ行が、分けた先でも
///    同じ文字列。どのファイルも先頭が BOM。
#[test]
fn 行の文字列が元のままで_どのファイルも先頭がbom付き() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let out_dir = dir.path().join("views");
    export_views(&db_path, &in_dir, &out_dir);

    // 引用符でカンマを囲んだ行（`all/`・本人・所属ユニット）。
    for path in [
        out_dir.join("all/stale.csv"),
        out_dir.join("members/m-001/stale.csv"),
        out_dir.join("units/u-fs-1/stale.csv"),
    ] {
        let lines = read_csv(&path);
        assert!(
            lines.contains(&STALE_ROWS[0].to_string()),
            "{}: 行の文字列が変わっている: {lines:?}",
            path.display()
        );
    }

    // `all/` は入力と同じ中身（行の順も文字列もそのまま）。
    assert_eq!(
        read_csv(&out_dir.join("all/progress.csv")),
        expected(PROGRESS_HEADER, &PROGRESS_ROWS)
    );
    assert_eq!(
        read_csv(&out_dir.join("all/stale.csv")),
        expected(STALE_HEADER, &STALE_ROWS)
    );

    // どのファイルも先頭が BOM（`read_csv` が確かめる）。
    let files = files_under(&out_dir);
    assert!(!files.is_empty());
    for path in files {
        let _ = read_csv(&path);
    }
}

// ---------------------------------------------------------------------
// 5. index.csv
// ---------------------------------------------------------------------

/// 5. `index.csv` が `all`・ユニット 4 行・メンバー 4 行の順で、`m-003` の `unit_id` は `u-fs-2`。
///    行の無い `m-005`〜`m-007` の行は出ない（RL28）。
#[test]
fn index_csv_が_all_ユニット_メンバーの順() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let out_dir = dir.path().join("views");
    export_views(&db_path, &in_dir, &out_dir);

    assert_eq!(
        read_csv(&out_dir.join("index.csv")),
        vec![
            "view_type,view_id,display_name,unit_id,role",
            "all,,,,",
            "unit,u-bpo-1,コールセンター,u-bpo-1,",
            "unit,u-cs-1,CS 第1ユニット,u-cs-1,",
            "unit,u-fs-1,FS 第1ユニット,u-fs-1,",
            "unit,u-fs-2,FS 第2ユニット,u-fs-2,",
            "member,m-001,サンプルA,u-fs-1,unit_lead",
            "member,m-002,サンプルB,u-fs-1,player",
            "member,m-003,サンプルC,u-fs-2,player",
            "member,m-004,サンプルD,u-bpo-1,player",
        ]
    );
}

/// 5. CSV にだけ出てくる `m-999` があれば、その行が足され、`display_name` は空。
#[test]
fn index_csv_に_csv_だけのメンバーが足される() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    // `m-999` は `ops_members` に無い架空の ID。
    let mut stale = vec![STALE_HEADER];
    stale.extend_from_slice(&STALE_ROWS);
    stale.push("104,m-999,7,hubspot_import:サンプル");
    write_csv(&in_dir.join("stale/stale.csv"), &stale);
    let out_dir = dir.path().join("views");

    let result = export_views(&db_path, &in_dir, &out_dir);
    assert_eq!(result.members, 5);

    let index = read_csv(&out_dir.join("index.csv"));
    assert_eq!(index.len(), 1 + 1 + 4 + 5);
    assert_eq!(index.last().unwrap(), "member,m-999,,,");
    assert_eq!(
        read_csv(&out_dir.join("members/m-999/stale.csv")),
        expected(STALE_HEADER, &["104,m-999,7,hubspot_import:サンプル"])
    );
}

// ---------------------------------------------------------------------
// 6. エラー
// ---------------------------------------------------------------------

/// 6. 2 つのサブディレクトリに同じ名前の CSV があればエラーで、`out_dir` に何も残らない。
#[test]
fn 同じ名前のファイルが2つあればエラーで何も残らない() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    write_csv(
        &in_dir.join("calls_check/progress.csv"),
        &[PROGRESS_HEADER, PROGRESS_ROWS[0]],
    );
    let out_dir = dir.path().join("views");

    let conn = readonly::open_readonly(&db_path).unwrap();
    let error = views_export::export_views(&conn, &in_dir, AS_OF, &out_dir).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("同じ名前のファイルが 2 つあります（progress.csv）"),
        "{error}"
    );
    assert!(!out_dir.exists(), "出力先が作られている");
}

/// 6. `out_dir` にファイルがあればエラー。`out_dir` が `in_dir` の中ならエラー。
#[test]
fn 出力先が空でないときと入力ディレクトリの中のときはエラー() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let conn = readonly::open_readonly(&db_path).unwrap();

    // ファイルがある。
    let out_dir = dir.path().join("views");
    fs::create_dir_all(&out_dir).unwrap();
    fs::write(out_dir.join("dummy.txt"), "x").unwrap();
    let error = views_export::export_views(&conn, &in_dir, AS_OF, &out_dir).unwrap_err();
    assert!(
        error.to_string().contains("出力先が空ではありません"),
        "{error}"
    );
    assert_eq!(
        files_under(&out_dir).len(),
        1,
        "すでにあるファイルは消さない"
    );

    // 入力ディレクトリの中。
    let inside = in_dir.join("views");
    let error = views_export::export_views(&conn, &in_dir, AS_OF, &inside).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("出力先が入力ディレクトリの中にあります"),
        "{error}"
    );
    assert!(!inside.exists(), "入力ディレクトリの中に作られている");
}

/// 6. 読む CSV が無ければエラー。`as_of` の形が違えばエラー（どちらも何も書かない）。
#[test]
fn 読むcsvが無ければエラー_日付の形が違えばエラー() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let conn = readonly::open_readonly(&db_path).unwrap();

    let empty_in = dir.path().join("empty");
    fs::create_dir_all(&empty_in).unwrap();
    let out_dir = dir.path().join("views");
    let error = views_export::export_views(&conn, &empty_in, AS_OF, &out_dir).unwrap_err();
    assert!(
        error.to_string().contains("読む CSV がありません"),
        "{error}"
    );
    assert!(!out_dir.exists());

    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let error = views_export::export_views(&conn, &in_dir, "2027/01/14", &out_dir).unwrap_err();
    assert!(error.to_string().contains("YYYY-MM-DD"), "{error}");
    assert!(!out_dir.exists());
}

/// 6. `member_id` が `..` の行は「ID にディレクトリ名にできない文字があります」でエラーになり、
///    `out_dir` は作られない（出力先の外にディレクトリを作らない）。エラーの文に ID は出ない。
#[test]
fn ディレクトリ名にできないidの行はエラーで出力先が作られない() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let mut stale = vec![STALE_HEADER];
    stale.extend_from_slice(&STALE_ROWS);
    stale.push("104,..,7,hubspot_import:サンプル");
    write_csv(&in_dir.join("stale/stale.csv"), &stale);
    let out_dir = dir.path().join("views");

    let conn = readonly::open_readonly(&db_path).unwrap();
    let error = views_export::export_views(&conn, &in_dir, AS_OF, &out_dir).unwrap_err();
    assert_eq!(
        error.to_string(),
        "ID にディレクトリ名にできない文字があります（stale.csv）"
    );
    assert!(!out_dir.exists(), "出力先が作られている");
}

/// 6. 大文字と小文字だけ違う ID（`M-001` と `m-001`）はエラーになり、`out_dir` は作られない
///    （macOS・Windows では同じディレクトリに重なる）。エラーの文に ID は出ない。
#[test]
fn 大文字と小文字だけ違うidはエラーで出力先が作られない() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let mut stale = vec![STALE_HEADER];
    stale.extend_from_slice(&STALE_ROWS);
    stale.push("104,M-001,7,hubspot_import:サンプル");
    write_csv(&in_dir.join("stale/stale.csv"), &stale);
    let out_dir = dir.path().join("views");

    let conn = readonly::open_readonly(&db_path).unwrap();
    let error = views_export::export_views(&conn, &in_dir, AS_OF, &out_dir).unwrap_err();
    assert_eq!(
        error.to_string(),
        "大文字と小文字だけ違う ID が重なっています（stale.csv）"
    );
    assert!(!out_dir.exists(), "出力先が作られている");
}

/// 6. 見出しと列の数が違う行がある CSV はエラーになり、`out_dir` は作られない
///    （列を緩めて読むと、`member_id` の位置がずれた行を別の人に振り分けるおそれがあるため）。
#[test]
fn 見出しと列の数が違う行はエラーで出力先が作られない() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    // 見出しは 9 列、2 行目は 3 列。
    write_csv(
        &in_dir.join("summary/progress.csv"),
        &[PROGRESS_HEADER, PROGRESS_ROWS[0], "member,m-002,calls"],
    );
    let out_dir = dir.path().join("views");

    let conn = readonly::open_readonly(&db_path).unwrap();
    let error = views_export::export_views(&conn, &in_dir, AS_OF, &out_dir).unwrap_err();
    assert_eq!(error.to_string(), "CSV を読めません（progress.csv）");
    assert!(!out_dir.exists(), "出力先が作られている");
}

// ---------------------------------------------------------------------
// 7. CLI
// ---------------------------------------------------------------------

/// 7. CLI: 引数が足りなければ終了コード 2、`--as-of 2027/01/14` は 1。通れば `files=N members=N units=N`。
#[test]
fn cli_の終了コード() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let db = db_path.to_str().unwrap();
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let in_dir = in_dir.to_str().unwrap();
    let out_dir = dir.path().join("views");
    let out_dir = out_dir.to_str().unwrap();

    // 引数が足りない・知らない引数 → 2。
    let (code, _, _) = run_cli(&["export-views"], NOW);
    assert_eq!(code, 2);
    let (code, _, _) = run_cli(&["export-views", "--db", db, "--in-dir", in_dir], NOW);
    assert_eq!(code, 2);
    let (code, _, _) = run_cli(
        &[
            "export-views",
            "--db",
            db,
            "--in-dir",
            in_dir,
            "--as-of",
            AS_OF,
            "--out-dir",
            out_dir,
            "--month",
            "2027-01",
        ],
        NOW,
    );
    assert_eq!(code, 2);
    assert!(!Path::new(out_dir).exists());

    // 読んだあとの値の誤り → 1。
    let (code, _, err) = run_cli(
        &[
            "export-views",
            "--db",
            db,
            "--in-dir",
            in_dir,
            "--as-of",
            "2027/01/14",
            "--out-dir",
            out_dir,
        ],
        NOW,
    );
    assert_eq!(code, 1, "{err}");
    assert!(!Path::new(out_dir).exists());

    // 通る → 0。
    let (code, out, err) = run_cli(
        &[
            "export-views",
            "--db",
            db,
            "--in-dir",
            in_dir,
            "--as-of",
            AS_OF,
            "--out-dir",
            out_dir,
        ],
        NOW,
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "files=4 members=4 units=4\n");
    assert!(Path::new(out_dir).join("index.csv").exists());
}
