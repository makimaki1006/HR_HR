//! RL28 のテスト。
//!
//! テストごとに一時ディレクトリの DB を作る。値はすべて架空
//! （仕様書 `docs/rikurozi_ops/tasks/RL28-views-members-with-rows.md` の期待値）。
//!
//! - DB は `db::open` → `db::migrate` → `db::load_sample`（RL21 と同じ。ユニット `u-fs-1`・`u-fs-2`・
//!   `u-bpo-1`・`u-cs-1`、メンバー `m-001`〜`m-007`、`m-003` は 2027-01-07 に `u-fs-1` から `u-fs-2` へ異動）。
//! - 入力の CSV はテストの中で書く（`export-summary`・`export-calls-check` を流さない）。`as_of` = `2027-01-14`。
//! - 分ける関数は読み取り専用で開いた接続で呼ぶ（DB に書かないことの確かめ）。
//!   設定 `views.manage_only_files` の行の直しだけ、書き込みで開く。

use super::{db, readonly, views_export};
use rusqlite::params;
use std::fs;
use std::path::{Path, PathBuf};

const NOW: &str = "2027-01-14T03:00:00Z";
const AS_OF: &str = "2027-01-14";

/// 設定 `views.manage_only_files` のキー。
const KEY_MANAGE_ONLY_FILES: &str = "views.manage_only_files";

/// `progress.csv` の見出し（`export-summary` と同じ 9 列）。
const PROGRESS_HEADER: &str = "scope_type,scope_id,metric,metric_label,actual,target,pace_target,business_day_seq,business_days_in_month";
/// `progress.csv` の行（元の順）。行があるのは `m-002` だけ。
const PROGRESS_ROWS: [&str; 3] = [
    "member,m-002,calls,架電,10,20,9,9,20",
    "unit,u-fs-1,calls,架電,10,40,18,9,20",
    "department,fs,calls,架電,10,80,36,9,20",
];

/// `calls_check.csv` の見出し（RL22 と同じ 10 列）。
const CALLS_CHECK_HEADER: &str = "scope_type,scope_id,zoom_calls,hubspot_calls,matched,zoom_only,hubspot_only,hubspot_per_zoom_pct,member_days,member_days_flagged";
/// `calls_check.csv` の行（元の順）。行があるのは `m-005` だけ。
const CALLS_CHECK_ROWS: [&str; 3] = [
    "member,m-005,30,10,10,20,0,33.3,3,3",
    "unit,u-fs-2,30,10,10,20,0,33.3,3,3",
    "department,fs,30,10,10,20,0,33.3,3,3",
];

/// `calls_check_days.csv` の見出し（RL22 と同じ 8 列）。
const CALLS_CHECK_DAYS_HEADER: &str =
    "day,member_id,zoom_calls,hubspot_calls,matched,zoom_only,hubspot_only,flag";
/// `calls_check_days.csv` の行（`m-006` の 1 行と `member_id` が空の 1 行）。
const CALLS_CHECK_DAYS_ROWS: [&str; 2] = [
    "2027-01-05,m-006,30,0,0,30,0,hubspot_missing",
    "2027-01-05,,12,0,0,12,0,unmapped",
];

/// `metrics.csv` の見出し（`scope_type` も `member_id` も無い）。
const METRICS_HEADER: &str = "metric,label,source,fallback_source,note";
/// `metrics.csv` の行（数え方の説明。人の数を含まない）。
const METRICS_ROWS: [&str; 1] = ["calls,架電,zoom,hubspot,数え方の説明"];

/// `index.csv` の見出し。
const INDEX_HEADER: &str = "view_type,view_id,display_name,unit_id,role";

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

/// 入力を作る: `summary/` に `progress.csv`・`metrics.csv`、
/// `calls_check/` に `calls_check.csv`・`calls_check_days.csv`。
fn write_inputs(in_dir: &Path) {
    let mut progress = vec![PROGRESS_HEADER];
    progress.extend_from_slice(&PROGRESS_ROWS);
    write_csv(&in_dir.join("summary/progress.csv"), &progress);

    let mut metrics = vec![METRICS_HEADER];
    metrics.extend_from_slice(&METRICS_ROWS);
    write_csv(&in_dir.join("summary/metrics.csv"), &metrics);

    let mut calls_check = vec![CALLS_CHECK_HEADER];
    calls_check.extend_from_slice(&CALLS_CHECK_ROWS);
    write_csv(&in_dir.join("calls_check/calls_check.csv"), &calls_check);

    let mut calls_check_days = vec![CALLS_CHECK_DAYS_HEADER];
    calls_check_days.extend_from_slice(&CALLS_CHECK_DAYS_ROWS);
    write_csv(
        &in_dir.join("calls_check/calls_check_days.csv"),
        &calls_check_days,
    );
}

/// 設定 `views.manage_only_files` の値を書き換える。
fn set_manage_only(db_path: &Path, value: &str) {
    let conn = db::open(db_path).unwrap();
    conn.execute(
        "UPDATE ops_settings SET value = ?1 WHERE key = ?2",
        params![value, KEY_MANAGE_ONLY_FILES],
    )
    .unwrap();
}

/// 設定 `views.manage_only_files` の行を消す。
fn delete_manage_only(db_path: &Path) {
    let conn = db::open(db_path).unwrap();
    conn.execute(
        "DELETE FROM ops_settings WHERE key = ?1",
        params![KEY_MANAGE_ONLY_FILES],
    )
    .unwrap();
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

/// `dir` の直下のディレクトリの名前（名前の順）。
fn dir_names(dir: &Path) -> Vec<String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.unwrap().path();
        if path.is_dir() {
            names.push(path.file_name().unwrap().to_str().unwrap().to_string());
        }
    }
    names.sort();
    names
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

// ---------------------------------------------------------------------
// 1. 既定（`calls_check.csv,calls_check_days.csv`）
// ---------------------------------------------------------------------

/// 1. `members/` の下は `m-002` だけ（`m-005`・`m-006` は照合のファイルにしか行が無いのでフォルダが無い）。
///    照合の 2 ファイルは `all/` にだけあり、ユニットのフォルダにも `members/m-002/` にも無い。
///    `all/` の 2 ファイルは元の CSV とバイト単位で同じ。`index.csv` のメンバーの行は `m-002` だけ。
#[test]
fn 照合の2ファイルは_all_だけで_行のある人だけフォルダを作る() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let out_dir = dir.path().join("views");

    let result = export_views(&db_path, &in_dir, &out_dir);
    assert_eq!(
        result,
        views_export::ViewsExport {
            members: 1,
            units: 4,
            files: 4,
        }
    );

    // `members/` の下は `m-002` だけ。
    assert_eq!(dir_names(&out_dir.join("members")), vec!["m-002"]);
    assert!(!out_dir.join("members/m-005").exists());
    assert!(!out_dir.join("members/m-006").exists());

    // 照合の 2 ファイルは `all/` にだけある。
    for path in files_under(&out_dir) {
        let name = path.file_name().and_then(|name| name.to_str());
        if name == Some("calls_check.csv") || name == Some("calls_check_days.csv") {
            assert_eq!(
                path.parent().unwrap(),
                out_dir.join("all"),
                "{}",
                path.display()
            );
        }
    }
    for unit_id in ["u-fs-1", "u-fs-2", "u-bpo-1", "u-cs-1"] {
        let unit_dir = out_dir.join("units").join(unit_id);
        assert!(!unit_dir.join("calls_check.csv").exists());
        assert!(!unit_dir.join("calls_check_days.csv").exists());
        // ユニットのフォルダは今のまま（行が無くても見出しだけで作る）。
        assert!(unit_dir.join("progress.csv").exists());
    }
    assert!(!out_dir.join("members/m-002/calls_check.csv").exists());
    assert!(!out_dir.join("members/m-002/calls_check_days.csv").exists());

    // `all/` の 2 ファイルは元とバイト単位で同じ。
    assert_eq!(
        fs::read(out_dir.join("all/calls_check.csv")).unwrap(),
        fs::read(in_dir.join("calls_check/calls_check.csv")).unwrap()
    );
    assert_eq!(
        fs::read(out_dir.join("all/calls_check_days.csv")).unwrap(),
        fs::read(in_dir.join("calls_check/calls_check_days.csv")).unwrap()
    );

    // `index.csv` のメンバーの行は `m-002` だけ。
    assert_eq!(
        read_csv(&out_dir.join("index.csv")),
        vec![
            INDEX_HEADER,
            "all,,,,",
            "unit,u-bpo-1,コールセンター,u-bpo-1,",
            "unit,u-cs-1,CS 第1ユニット,u-cs-1,",
            "unit,u-fs-1,FS 第1ユニット,u-fs-1,",
            "unit,u-fs-2,FS 第2ユニット,u-fs-2,",
            "member,m-002,サンプルB,u-fs-1,player",
        ]
    );

    // `metrics.csv` は `all/`・ユニット 4 つ・メンバー 1 つの 6 つに同じ中身で置かれる。
    let metrics = expected(METRICS_HEADER, &METRICS_ROWS);
    let mut placed = 0;
    for path in files_under(&out_dir) {
        if path.file_name().and_then(|name| name.to_str()) == Some("metrics.csv") {
            assert_eq!(read_csv(&path), metrics, "{}", path.display());
            placed += 1;
        }
    }
    assert_eq!(placed, 1 + 4 + 1);
}

// ---------------------------------------------------------------------
// 2. 設定を空にする（RL21 の決まり）
// ---------------------------------------------------------------------

/// 2. 設定を `''` にすると、照合のファイルは RL21 の決まりで分かれる。
///    `units/u-fs-2/calls_check.csv` は、行が元の順のまま `member,m-005,…`・`unit,u-fs-2,…` の 2 行。
#[test]
fn 設定が空なら照合のファイルも_rl21_の決まりで分かれる() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    set_manage_only(&db_path, "");
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let out_dir = dir.path().join("views");

    let result = export_views(&db_path, &in_dir, &out_dir);
    assert_eq!(result.members, 3);
    assert_eq!(
        dir_names(&out_dir.join("members")),
        vec!["m-002", "m-005", "m-006"]
    );

    assert_eq!(
        read_csv(&out_dir.join("members/m-005/calls_check.csv")),
        expected(CALLS_CHECK_HEADER, &CALLS_CHECK_ROWS[0..1])
    );
    assert_eq!(
        read_csv(&out_dir.join("members/m-006/calls_check_days.csv")),
        expected(CALLS_CHECK_DAYS_HEADER, &CALLS_CHECK_DAYS_ROWS[0..1])
    );
    // `m-005` の `as_of` の所属は `u-fs-2`。行は元の順のまま。
    assert_eq!(
        read_csv(&out_dir.join("units/u-fs-2/calls_check.csv")),
        expected(
            CALLS_CHECK_HEADER,
            &[CALLS_CHECK_ROWS[0], CALLS_CHECK_ROWS[1]]
        )
    );
    // `m-006` の `as_of` の所属は `u-cs-1`。`member_id` が空の行は `all/` だけ。
    assert_eq!(
        read_csv(&out_dir.join("units/u-cs-1/calls_check_days.csv")),
        expected(CALLS_CHECK_DAYS_HEADER, &CALLS_CHECK_DAYS_ROWS[0..1])
    );
    assert_eq!(
        read_csv(&out_dir.join("all/calls_check_days.csv")),
        expected(CALLS_CHECK_DAYS_HEADER, &CALLS_CHECK_DAYS_ROWS)
    );
    // `department` の行は `all/` だけ。
    assert_eq!(
        read_csv(&out_dir.join("units/u-fs-1/calls_check.csv")),
        expected(CALLS_CHECK_HEADER, &[])
    );
}

// ---------------------------------------------------------------------
// 3. 前後の空白と空の要素
// ---------------------------------------------------------------------

/// 3. 設定を ` progress.csv , ,calls_check.csv` にすると、`progress.csv` と `calls_check.csv` が
///    `all/` だけになる。`calls_check_days.csv` は RL21 の決まりで分かれる。
///    メンバーのフォルダは `m-006` だけ（`m-002` の行は管理向けだけになった `progress.csv` にしか無い）。
#[test]
fn 前後の空白と空の要素を無視して_指定したファイルだけ_all_になる() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    set_manage_only(&db_path, " progress.csv , ,calls_check.csv");
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let out_dir = dir.path().join("views");

    let result = export_views(&db_path, &in_dir, &out_dir);
    assert_eq!(result.members, 1);
    assert_eq!(dir_names(&out_dir.join("members")), vec!["m-006"]);
    assert!(!out_dir.join("members/m-002").exists());

    // `progress.csv` と `calls_check.csv` は `all/` だけ。
    for path in files_under(&out_dir) {
        let name = path.file_name().and_then(|name| name.to_str());
        if name == Some("progress.csv") || name == Some("calls_check.csv") {
            assert_eq!(
                path.parent().unwrap(),
                out_dir.join("all"),
                "{}",
                path.display()
            );
        }
    }
    assert_eq!(
        fs::read(out_dir.join("all/progress.csv")).unwrap(),
        fs::read(in_dir.join("summary/progress.csv")).unwrap()
    );
    assert_eq!(
        fs::read(out_dir.join("all/calls_check.csv")).unwrap(),
        fs::read(in_dir.join("calls_check/calls_check.csv")).unwrap()
    );

    // `calls_check_days.csv` は RL21 の決まりで分かれる。
    assert_eq!(
        read_csv(&out_dir.join("members/m-006/calls_check_days.csv")),
        expected(CALLS_CHECK_DAYS_HEADER, &CALLS_CHECK_DAYS_ROWS[0..1])
    );
    assert_eq!(
        read_csv(&out_dir.join("units/u-cs-1/calls_check_days.csv")),
        expected(CALLS_CHECK_DAYS_HEADER, &CALLS_CHECK_DAYS_ROWS[0..1])
    );
    assert_eq!(
        read_csv(&out_dir.join("units/u-fs-1/calls_check_days.csv")),
        expected(CALLS_CHECK_DAYS_HEADER, &[])
    );
    // `metrics.csv` はどこでも同じ。
    assert!(out_dir.join("members/m-006/metrics.csv").exists());
}

// ---------------------------------------------------------------------
// 4. エラー
// ---------------------------------------------------------------------

/// 4. 設定に `summary/progress.csv` か `progress` を入れるとエラーで、`out_dir` に何も残らない。
///    設定の行を消してもエラー。
#[test]
fn 設定の値がファイル名でないときと行が無いときはエラーで何も残らない() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let out_dir = dir.path().join("views");

    // ディレクトリを含む値。
    set_manage_only(&db_path, "summary/progress.csv");
    let conn = readonly::open_readonly(&db_path).unwrap();
    let error = views_export::export_views(&conn, &in_dir, AS_OF, &out_dir).unwrap_err();
    assert_eq!(
        error.to_string(),
        "設定 views.manage_only_files にファイル名でない値があります"
    );
    assert!(!out_dir.exists(), "出力先が作られている");

    // `.csv` で終わらない値。
    set_manage_only(&db_path, "progress");
    let conn = readonly::open_readonly(&db_path).unwrap();
    let error = views_export::export_views(&conn, &in_dir, AS_OF, &out_dir).unwrap_err();
    assert_eq!(
        error.to_string(),
        "設定 views.manage_only_files にファイル名でない値があります"
    );
    assert!(!out_dir.exists(), "出力先が作られている");

    // 行が無い。
    delete_manage_only(&db_path);
    let conn = readonly::open_readonly(&db_path).unwrap();
    let error = views_export::export_views(&conn, &in_dir, AS_OF, &out_dir).unwrap_err();
    assert_eq!(
        error.to_string(),
        "設定 views.manage_only_files がありません。init-db を流してください"
    );
    assert!(!out_dir.exists(), "出力先が作られている");
}

// ---------------------------------------------------------------------
// 5. マイグレーション
// ---------------------------------------------------------------------

/// 5. マイグレーションのあとの `views.manage_only_files` の行は
///    `calls_check.csv,calls_check_days.csv`。
#[test]
fn マイグレーションで設定の行が入る() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);

    let conn = db::open(&db_path).unwrap();
    let value: String = conn
        .query_row(
            "SELECT value FROM ops_settings WHERE key = ?1",
            params![KEY_MANAGE_ONLY_FILES],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(value, "calls_check.csv,calls_check_days.csv");
}

// ---------------------------------------------------------------------
// 6. ID の検査の範囲
// ---------------------------------------------------------------------

/// 6. ID の検査は、フォルダを作るメンバーの集まりだけに行う。`as_of` の所属だけの人（行の無い人）の ID が
///    ディレクトリ名にできない文字でも、エラーにならない（その ID でディレクトリを作らない）。
///    同じ ID でも、行があってフォルダを作る集まりに入れば RL21 のとおりエラーになる。
#[test]
fn 所属だけで行の無い人のidは検査に入らない() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    // `as_of` の所属だけあって、行の無いメンバー（ID はディレクトリ名にできない）。
    {
        let conn = db::open(&db_path).unwrap();
        conn.execute(
            "INSERT INTO ops_members (member_id, display_name, role, department)
             VALUES ('m/001', 'サンプルH', 'player', 'fs')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ops_unit_memberships (member_id, unit_id, valid_from, valid_to)
             VALUES ('m/001', 'u-fs-1', '2026-12-01', NULL)",
            [],
        )
        .unwrap();
    }
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let out_dir = dir.path().join("views");

    // エラーにならず、フォルダも `index.csv` の行も作らない。
    let result = export_views(&db_path, &in_dir, &out_dir);
    assert_eq!(result.members, 1);
    assert_eq!(dir_names(&out_dir.join("members")), vec!["m-002"]);
    let index = read_csv(&out_dir.join("index.csv"));
    assert!(
        !index.iter().any(|line| line.contains("m/001")),
        "{index:?}"
    );

    // 同じ ID でも、行があってフォルダを作る集まりに入ればエラーになる（RL21 のまま）。
    write_csv(&in_dir.join("extra/extra.csv"), &["member_id,v", "m/001,x"]);
    let out_dir_with_row = dir.path().join("views-with-row");
    let conn = readonly::open_readonly(&db_path).unwrap();
    let error = views_export::export_views(&conn, &in_dir, AS_OF, &out_dir_with_row).unwrap_err();
    assert_eq!(
        error.to_string(),
        "ID にディレクトリ名にできない文字があります（extra.csv）"
    );
    assert!(!out_dir_with_row.exists(), "出力先が作られている");
}
