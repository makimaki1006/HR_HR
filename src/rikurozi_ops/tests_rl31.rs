//! RL31 のテスト。
//!
//! テストごとに一時ディレクトリの DB を作る。値はすべて架空
//! （仕様書 `docs/rikurozi_ops/tasks/RL31-unit-members-wide.md` の期待値）。
//!
//! - DB は `db::open` → `db::migrate` → `db::load_sample`（RL21 と同じ。`as_of` = `2027-01-14` の所属:
//!   `u-fs-1` = `m-001`・`m-002`、`u-fs-2` = `m-003`・`m-005`、`u-bpo-1` = `m-004`、`u-cs-1` = `m-006`・`m-007`）。
//! - 入力の CSV はテストの中で書く（`export-summary` を流さない）。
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

/// `progress.csv` の見出し（RL14 のまま 9 列）。
const PROGRESS_HEADER: &str = "scope_type,scope_id,metric,metric_label,actual,target,pace_target,business_day_seq,business_days_in_month";

/// `progress.csv` の行（元の順）。
const PROGRESS_ROWS: [&str; 11] = [
    "member,m-001,calls,発信数,30,,,9,20",
    "member,m-001,connected_calls,架電数,10,,,9,20",
    "member,m-001,appointments,アポ数,1,,,9,20",
    "member,m-002,calls,発信数,40,,,9,20",
    "member,m-002,connected_calls,架電数,25,,,9,20",
    "member,m-002,appointments,アポ数,2,,,9,20",
    "member,m-003,connected_calls,架電数,7,,,9,20",
    "unit,u-fs-1,calls,発信数,70,,,9,20",
    "unit,u-fs-1,connected_calls,架電数,35,,,9,20",
    "unit,u-fs-1,appointments,アポ数,3,,,9,20",
    "department,fs,connected_calls,架電数,42,,,9,20",
];

/// `units/u-fs-1/members_wide.csv` の期待値（見出し + 7 行）。
const EXPECTED_FS1: [&str; 8] = [
    "metric,label,unit_total,m-002,m-001",
    "calls,発信,70,40,30",
    "connected_calls,架電,35,25,10",
    "contacts,接触,,,",
    "appointments,アポ,3,2,1",
    "meetings_held,商談,,,",
    "won,成約,,,",
    "appointments_per_connected_calls_pct,アポ ÷ 架電（%）,8.6,8.0,10.0",
];

/// メンバーの列も `unit_total` の値も無いユニットの期待値（見出し + 7 行。値は空）。
const EXPECTED_EMPTY: [&str; 8] = [
    "metric,label,unit_total",
    "calls,発信,",
    "connected_calls,架電,",
    "contacts,接触,",
    "appointments,アポ,",
    "meetings_held,商談,",
    "won,成約,",
    "appointments_per_connected_calls_pct,アポ ÷ 架電（%）,",
];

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

/// 入力を作る: `summary/progress.csv`。
fn write_inputs(in_dir: &Path) {
    let mut progress = vec![PROGRESS_HEADER];
    progress.extend_from_slice(&PROGRESS_ROWS);
    write_csv(&in_dir.join("summary/progress.csv"), &progress);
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

/// `dir` の下のファイルを全部集める（ディレクトリは除く）。
fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in fs::read_dir(&current).unwrap_or_else(|e| panic!("{}: {e}", current.display()))
        {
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

/// `members_wide.csv` が置かれた場所（`out_dir` からの相対。ファイル名の順に返す）。
fn members_wide_paths(out_dir: &Path) -> Vec<PathBuf> {
    files_under(out_dir)
        .into_iter()
        .filter(|path| path.file_name().and_then(|name| name.to_str()) == Some("members_wide.csv"))
        .map(|path| path.strip_prefix(out_dir).unwrap().to_path_buf())
        .collect()
}

fn lines(rows: &[&str]) -> Vec<String> {
    rows.iter().map(|row| row.to_string()).collect()
}

// ---------------------------------------------------------------------
// 1. `units/u-fs-1/members_wide.csv`
// ---------------------------------------------------------------------

/// 1. `units/u-fs-1/members_wide.csv` が 8 行（見出し + 7 行）で、メンバーの列は架電の多い順
///    （`m-002` → `m-001`）。`unit_total` はユニットの行の値、割合の行は `8.6`・`8.0`・`10.0`。
#[test]
fn u_fs_1_の_members_wide_csv_が仕様書どおり() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let out_dir = dir.path().join("views");

    export_views(&db_path, &in_dir, &out_dir);

    assert_eq!(
        read_csv(&out_dir.join("units/u-fs-1/members_wide.csv")),
        lines(&EXPECTED_FS1)
    );
}

// ---------------------------------------------------------------------
// 2. `units/u-fs-2/members_wide.csv`
// ---------------------------------------------------------------------

/// 2. `units/u-fs-2/members_wide.csv` の見出しが `metric,label,unit_total,m-003`
///    （`m-005` は行が無いので列も無い）。`connected_calls` の行が `connected_calls,架電,,7`、
///    割合の行が `appointments_per_connected_calls_pct,アポ ÷ 架電（%）,,`。
#[test]
fn u_fs_2_の_members_wide_csv_は行の無いメンバーを列に出さない() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let out_dir = dir.path().join("views");

    export_views(&db_path, &in_dir, &out_dir);

    let rows = read_csv(&out_dir.join("units/u-fs-2/members_wide.csv"));
    assert_eq!(rows[0], "metric,label,unit_total,m-003");
    assert_eq!(rows[1], "calls,発信,,");
    assert_eq!(rows[2], "connected_calls,架電,,7");
    assert_eq!(rows[3], "contacts,接触,,");
    assert_eq!(rows[4], "appointments,アポ,,");
    assert_eq!(rows[5], "meetings_held,商談,,");
    assert_eq!(rows[6], "won,成約,,");
    assert_eq!(
        rows[7],
        "appointments_per_connected_calls_pct,アポ ÷ 架電（%）,,"
    );
    assert_eq!(rows.len(), 8);
}

// ---------------------------------------------------------------------
// 3. 行の無いユニット
// ---------------------------------------------------------------------

/// 3. `units/u-bpo-1/members_wide.csv`・`units/u-cs-1/members_wide.csv` は見出しが
///    `metric,label,unit_total` で 7 行（`label` は 1. と同じ。値は空）。
#[test]
fn 行の無いユニットは見出しが_unit_total_だけで7行() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let out_dir = dir.path().join("views");

    export_views(&db_path, &in_dir, &out_dir);

    for unit_id in ["u-bpo-1", "u-cs-1"] {
        let rows = read_csv(&out_dir.join("units").join(unit_id).join("members_wide.csv"));
        assert_eq!(rows, lines(&EXPECTED_EMPTY), "{unit_id}");
        // 見出し + 7 行。
        assert_eq!(rows.len(), 8, "{unit_id}");
    }
}

// ---------------------------------------------------------------------
// 4. 同じ架電の数のとき
// ---------------------------------------------------------------------

/// 4. 同じ架電の数のときは `member_id` の順: `m-001` の `connected_calls` を `25` にすると、
///    `u-fs-1` の見出しが `metric,label,unit_total,m-001,m-002`。
#[test]
fn 同じ架電の数のときは_member_id_の順() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    let mut progress = vec![PROGRESS_HEADER];
    for row in PROGRESS_ROWS {
        if row == "member,m-001,connected_calls,架電数,10,,,9,20" {
            progress.push("member,m-001,connected_calls,架電数,25,,,9,20");
        } else {
            progress.push(row);
        }
    }
    write_csv(&in_dir.join("summary/progress.csv"), &progress);
    let out_dir = dir.path().join("views");

    export_views(&db_path, &in_dir, &out_dir);

    let rows = read_csv(&out_dir.join("units/u-fs-1/members_wide.csv"));
    assert_eq!(rows[0], "metric,label,unit_total,m-001,m-002");
}

// ---------------------------------------------------------------------
// 5. 置く場所と、変えないもの
// ---------------------------------------------------------------------

/// 5. `all/`・`members/` の下に `members_wide.csv` が無い。`index.csv` と `ViewsExport` の数
///    （`files`・`members`・`units`）は、RL31 の前と同じ値（`files=1 members=3 units=4`）。
#[test]
fn members_wide_csv_はユニットのフォルダだけで_数と_index_csv_は変わらない() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let out_dir = dir.path().join("views");

    let result = export_views(&db_path, &in_dir, &out_dir);
    assert_eq!(
        result,
        views_export::ViewsExport {
            members: 3,
            units: 4,
            files: 1,
        }
    );

    // ユニットのフォルダにだけある（4 つ）。
    assert_eq!(
        members_wide_paths(&out_dir),
        vec![
            PathBuf::from("units/u-bpo-1/members_wide.csv"),
            PathBuf::from("units/u-cs-1/members_wide.csv"),
            PathBuf::from("units/u-fs-1/members_wide.csv"),
            PathBuf::from("units/u-fs-2/members_wide.csv"),
        ]
    );
    assert!(!out_dir.join("all/members_wide.csv").exists());
    assert!(!out_dir.join("members/m-001/members_wide.csv").exists());

    // `index.csv` は RL21 のまま。
    assert_eq!(
        read_csv(&out_dir.join("index.csv")),
        vec![
            INDEX_HEADER,
            "all,,,,",
            "unit,u-bpo-1,コールセンター,u-bpo-1,",
            "unit,u-cs-1,CS 第1ユニット,u-cs-1,",
            "unit,u-fs-1,FS 第1ユニット,u-fs-1,",
            "unit,u-fs-2,FS 第2ユニット,u-fs-2,",
            "member,m-001,サンプルA,u-fs-1,unit_lead",
            "member,m-002,サンプルB,u-fs-1,player",
            "member,m-003,サンプルC,u-fs-2,player",
        ]
    );

    // 分けたほかのファイルは元のまま（`all/progress.csv` は入力と同じ）。
    let mut progress = vec![PROGRESS_HEADER];
    progress.extend_from_slice(&PROGRESS_ROWS);
    assert_eq!(
        read_csv(&out_dir.join("all/progress.csv")),
        lines(&progress)
    );
}

// ---------------------------------------------------------------------
// 6. 作らないとき
// ---------------------------------------------------------------------

/// 6. 設定 `views.manage_only_files` に `progress.csv` を足すと、どのフォルダにも
///    `members_wide.csv` が無い。入力に `progress.csv` が無いときも無い。
#[test]
fn 管理向けだけのときと入力に_progress_csv_が無いときは作らない() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);

    // 設定で管理向けだけになったとき。
    set_manage_only(
        &db_path,
        "calls_check.csv,calls_check_days.csv,progress.csv",
    );
    let out_dir = dir.path().join("views");
    export_views(&db_path, &in_dir, &out_dir);
    assert!(
        members_wide_paths(&out_dir).is_empty(),
        "管理向けだけのときでも作られている"
    );

    // 入力に `progress.csv` が無いとき。
    let in_dir_without = dir.path().join("in-without-progress");
    write_csv(
        &in_dir_without.join("stale/stale.csv"),
        &["deal_id,member_id,days,list_key", "101,m-001,10,サンプル"],
    );
    let out_dir_without = dir.path().join("views-without-progress");
    export_views(&db_path, &in_dir_without, &out_dir_without);
    assert!(
        members_wide_paths(&out_dir_without).is_empty(),
        "入力に progress.csv が無くても作られている"
    );
}

// ---------------------------------------------------------------------
// 7. エラー
// ---------------------------------------------------------------------

/// 7. 入力に `summary/members_wide.csv` があるとエラーで、`out_dir` に何も残らない。
#[test]
fn 入力に同じ名前のファイルがあればエラーで何も残らない() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    write_csv(
        &in_dir.join("summary/members_wide.csv"),
        &["metric,label,unit_total,m-001", "calls,発信,70,30"],
    );
    let out_dir = dir.path().join("views");

    let conn = readonly::open_readonly(&db_path).unwrap();
    let error = views_export::export_views(&conn, &in_dir, AS_OF, &out_dir).unwrap_err();
    assert_eq!(
        error.to_string(),
        "入力に members_wide.csv があります。export-views が作るファイルと同じ名前なので、入力から外してください"
    );
    assert!(!out_dir.exists(), "出力先が作られている");
}

/// 7. `progress.csv` から `actual` の列を除くとエラーで、`out_dir` に何も残らない。
#[test]
fn progress_csv_に_actual_の列が無ければエラーで何も残らない() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_csv(
        &in_dir.join("summary/progress.csv"),
        &[
            "scope_type,scope_id,metric,metric_label,target,pace_target,business_day_seq,business_days_in_month",
            "member,m-001,calls,発信数,,,9,20",
            "unit,u-fs-1,calls,発信数,,,9,20",
        ],
    );
    let out_dir = dir.path().join("views");

    let conn = readonly::open_readonly(&db_path).unwrap();
    let error = views_export::export_views(&conn, &in_dir, AS_OF, &out_dir).unwrap_err();
    assert_eq!(error.to_string(), "progress.csv に actual の列がありません");
    assert!(!out_dir.exists(), "出力先が作られている");
}

/// 7. 同じ `member,m-001,calls` の行を 2 つにするとエラーで、`out_dir` に何も残らない。
#[test]
fn 同じ範囲と指標の行が2つあればエラーで何も残らない() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    let mut progress = vec![PROGRESS_HEADER];
    progress.extend_from_slice(&PROGRESS_ROWS);
    progress.push("member,m-001,calls,発信数,30,,,9,20");
    write_csv(&in_dir.join("summary/progress.csv"), &progress);
    let out_dir = dir.path().join("views");

    let conn = readonly::open_readonly(&db_path).unwrap();
    let error = views_export::export_views(&conn, &in_dir, AS_OF, &out_dir).unwrap_err();
    assert_eq!(
        error.to_string(),
        "progress.csv に同じ範囲と指標の行が 2 つあります"
    );
    assert!(!out_dir.exists(), "出力先が作られている");
}
