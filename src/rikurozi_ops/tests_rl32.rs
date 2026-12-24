//! RL32 のテスト。
//!
//! テストごとに一時ディレクトリの DB を作る。値はすべて架空
//! （仕様書 `docs/rikurozi_ops/tasks/RL32-views-overview.md` の期待値）。
//!
//! - DB は `db::open` → `db::migrate` → `db::load_sample`（RL21 と同じ。`as_of` = `2027-01-14` の所属:
//!   `u-fs-1` = `m-001`・`m-002`、`u-fs-2` = `m-003`・`m-005`、`u-bpo-1` = `m-004`、`u-cs-1` = `m-006`・`m-007`）。
//! - 入力の CSV はテストの中で書く（`export-summary` などを流さない）。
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

/// 入力の CSV の見出し（各書き出しのまま）。
const PROGRESS_HEADER: &str = "scope_type,scope_id,metric,metric_label,actual,target,pace_target,business_day_seq,business_days_in_month";
const CALLS_SOURCE_HEADER: &str = "scope_type,scope_id,calls,calls_from_zoom,calls_from_fallback";
const MEETINGS_LEVEL_HEADER: &str =
    "scope_type,scope_id,meetings_held,decision_maker,non_decision_maker,unknown_level";
const BATCHES_HEADER: &str = "batch_id,distributed_on,closes_on,deals_total,deals_called,deals_contact_only,appointments,meetings_held,won,member_id,list_key";
const BATCHES_OLD_HEADER: &str =
    "batch_id,distributed_on,closes_on,deals_total,deals_called,deals_called_in_month,member_id,list_key";
const CS_HEADER: &str =
    "received,assigned,unmapped,unassigned,first_assigned,avg_days_to_first_assign";
const METRICS_HEADER: &str = "metric,label,source,fallback_source,note";
const CALLS_CHECK_HEADER: &str = "scope_type,scope_id,zoom_calls,hubspot_calls,matched,zoom_only,hubspot_only,hubspot_per_zoom_pct,member_days,member_days_flagged";
const STALE_SUMMARY_HEADER: &str = "scope_type,scope_id,meeting_overdue,meeting_date_missing";

/// `summary/progress.csv` の行（元の順）。
const PROGRESS_ROWS: [&str; 9] = [
    "department,fs,calls,発信数,100,,,9,20",
    "department,fs,connected_calls,架電数,60,,,9,20",
    "department,fs,appointments,アポ数,4,10,5,9,20",
    "unit,u-fs-1,calls,発信数,70,,,9,20",
    "unit,u-fs-1,connected_calls,架電数,35,,,9,20",
    "unit,u-fs-1,appointments,アポ数,3,,,9,20",
    "member,m-002,calls,発信数,40,,,9,20",
    "member,m-002,connected_calls,架電数,25,,,9,20",
    "member,m-002,appointments,アポ数,2,,,9,20",
];

/// `summary/calls_source.csv` の行。
const CALLS_SOURCE_ROWS: [&str; 2] = ["department,fs,100,90,10", "member,m-002,40,40,0"];

/// `summary/meetings_level.csv` の行。
const MEETINGS_LEVEL_ROWS: [&str; 2] = ["department,fs,5,2,1,2", "unit,u-fs-1,3,1,1,1"];

/// `summary/batches.csv` の行。
const BATCHES_ROWS: [&str; 3] = [
    "b-1,2027-01-05,,10,6,1,2,1,0,m-002,list-a",
    "b-2,2026-12-01,2027-01-10,20,10,0,1,1,1,m-002,list-a",
    "b-3,2026-12-15,,30,3,0,0,0,0,m-005,list-b",
];

/// `summary/batches_old.csv` の行。
const BATCHES_OLD_ROWS: [&str; 1] = ["o-1,2026-06-01,,50,5,2,m-002,list-c"];

/// `summary/cs.csv` の行。
const CS_ROWS: [&str; 1] = ["3,2,0,1,2,1.5"];

/// `summary/metrics.csv` の行。
const METRICS_ROWS: [&str; 1] = ["calls,発信,zoom,hubspot,数え方の説明"];

/// `calls_check/calls_check.csv` の行。
const CALLS_CHECK_ROWS: [&str; 2] = [
    "department,fs,120,100,95,25,5,83.3,40,3",
    "member,m-002,50,45,44,6,1,90.0,10,1",
];

/// `stale/stale_summary.csv` の行。
const STALE_SUMMARY_ROWS: [&str; 3] = ["department,fs,4,2", "unit,u-fs-1,3,1", "member,m-002,1,0"];

/// まとめの見出し。
const OVERVIEW_HEADER: &str = "section,item,label,scope_type,scope_id,value,target,note";

/// `index.csv` の見出し。
const INDEX_HEADER: &str = "view_type,view_id,display_name,unit_id,role";

// 仕様書の表の `note` の文（テストでは文そのもので比べる）。
const NOTE_FALLBACK: &str =
    "Zoom のデータが無い日・人の発信を HubSpot の通話で補った分（2026-12-19 仮決定）";
const NOTE_UNKNOWN_LEVEL: &str = "商談属性の入力は 2026-10 から。それより前は不明が多い";
const NOTE_BATCH_COUNT: &str = "list_batch.export_from（既定 2026-09-01）から見る日までに配った回のうち今月に数が動きうる回（今月配った回だけではない）";
const NOTE_DEALS_CALLED: &str = "Zoom Phone の架電だけで数える（HubSpot の通話では補わない）";
const NOTE_BATCH_APPOINTMENTS: &str =
    "配った日から数えるので今月の予実のアポとは合わない（理由は metrics の batches.appointments）";
const NOTE_BATCH_WON: &str = "同じ理由で今月の予実の成約とは合わない";
const NOTE_OLD_BATCH_COUNT: &str = "消化の割合には入れない";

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

/// 見出しと行を 1 つの配列にする。
fn with_header<'a>(header: &'a str, rows: &[&'a str]) -> Vec<&'a str> {
    let mut lines = vec![header];
    lines.extend_from_slice(rows);
    lines
}

/// 基本の入力を作る。
fn write_inputs(in_dir: &Path) {
    write_csv(
        &in_dir.join("summary/progress.csv"),
        &with_header(PROGRESS_HEADER, &PROGRESS_ROWS),
    );
    write_csv(
        &in_dir.join("summary/calls_source.csv"),
        &with_header(CALLS_SOURCE_HEADER, &CALLS_SOURCE_ROWS),
    );
    write_csv(
        &in_dir.join("summary/meetings_level.csv"),
        &with_header(MEETINGS_LEVEL_HEADER, &MEETINGS_LEVEL_ROWS),
    );
    write_csv(
        &in_dir.join("summary/batches.csv"),
        &with_header(BATCHES_HEADER, &BATCHES_ROWS),
    );
    write_csv(
        &in_dir.join("summary/batches_old.csv"),
        &with_header(BATCHES_OLD_HEADER, &BATCHES_OLD_ROWS),
    );
    write_csv(
        &in_dir.join("summary/cs.csv"),
        &with_header(CS_HEADER, &CS_ROWS),
    );
    write_csv(
        &in_dir.join("summary/metrics.csv"),
        &with_header(METRICS_HEADER, &METRICS_ROWS),
    );
    write_csv(
        &in_dir.join("calls_check/calls_check.csv"),
        &with_header(CALLS_CHECK_HEADER, &CALLS_CHECK_ROWS),
    );
    write_csv(
        &in_dir.join("stale/stale_summary.csv"),
        &with_header(STALE_SUMMARY_HEADER, &STALE_SUMMARY_ROWS),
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

/// `out_dir` からの相対で読んだ `overview.csv` の行。
fn overview(out_dir: &Path, relative: &str) -> Vec<String> {
    read_csv(&out_dir.join(relative).join("overview.csv"))
}

fn lines(rows: &[String]) -> Vec<String> {
    rows.to_vec()
}

/// 節が同じ行だけ取り出す。
fn section(rows: &[String], name: &str) -> Vec<String> {
    rows.iter()
        .filter(|row| row.starts_with(&format!("{name},")))
        .cloned()
        .collect()
}

/// `all/overview.csv` の期待値（仕様書 1.）。
fn expected_all() -> Vec<String> {
    vec![
        OVERVIEW_HEADER.to_string(),
        "as_of,as_of,見る日,,,2027-01-14,,".to_string(),
        "progress,business_day_seq,営業日（何日目）,department,fs,9,,".to_string(),
        "progress,business_days_in_month,月の営業日,department,fs,20,,".to_string(),
        "progress,calls,発信,department,fs,100,,".to_string(),
        "progress,connected_calls,架電,department,fs,60,,".to_string(),
        "progress,contacts,接触,department,fs,,,".to_string(),
        "progress,appointments,アポ,department,fs,4,10,".to_string(),
        "progress,meetings_held,商談,department,fs,,,".to_string(),
        "progress,won,成約,department,fs,,,".to_string(),
        format!("progress,calls_from_fallback,うち HubSpot の通話で補った発信,department,fs,10,,{NOTE_FALLBACK}"),
        "meetings_level,decision_maker,商談（決裁者）,department,fs,2,,".to_string(),
        "meetings_level,non_decision_maker,商談（決裁者以外）,department,fs,1,,".to_string(),
        format!("meetings_level,unknown_level,商談（役職不明）,department,fs,2,,{NOTE_UNKNOWN_LEVEL}"),
        format!("batches,batch_count,配った回,all,,3,,{NOTE_BATCH_COUNT}"),
        "batches,deals_total,配った取引,all,,60,,".to_string(),
        format!("batches,deals_called,架電した取引,all,,19,,{NOTE_DEALS_CALLED}"),
        "batches,consumption_pct,消化の割合（%）,all,,31.7,,".to_string(),
        format!("batches,appointments,回のアポ,all,,3,,{NOTE_BATCH_APPOINTMENTS}"),
        format!("batches,won,回の成約,all,,1,,{NOTE_BATCH_WON}"),
        format!("batches_old,batch_count,今月も使った古い回,all,,1,,{NOTE_OLD_BATCH_COUNT}"),
        "batches_old,deals_called_in_month,そのうち今月架電した取引,all,,2,,".to_string(),
        "calls_check,zoom_calls,Zoom の発信,department,fs,120,,".to_string(),
        "calls_check,hubspot_calls,HubSpot の通話,department,fs,100,,".to_string(),
        "calls_check,hubspot_per_zoom_pct,HubSpot ÷ Zoom（%）,department,fs,83.3,,".to_string(),
        "calls_check,member_days_flagged,印の付いた人 × 日,department,fs,3,,".to_string(),
        "stale,meeting_overdue,予定日を過ぎた,department,fs,4,,".to_string(),
        "stale,meeting_date_missing,予定日が無い,department,fs,2,,".to_string(),
        "cs,received,受注,all,,3,,".to_string(),
        "cs,assigned,割り振り済み,all,,2,,".to_string(),
        "cs,avg_days_to_first_assign,割り振りまでの平均日数,all,,1.5,,".to_string(),
    ]
}

/// `units/u-fs-2/overview.csv` の期待値（仕様書 3.）。
fn expected_fs2() -> Vec<String> {
    vec![
        OVERVIEW_HEADER.to_string(),
        "as_of,as_of,見る日,,,2027-01-14,,".to_string(),
        "progress,business_day_seq,営業日（何日目）,unit,u-fs-2,,,".to_string(),
        "progress,business_days_in_month,月の営業日,unit,u-fs-2,,,".to_string(),
        "progress,calls,発信,unit,u-fs-2,,,".to_string(),
        "progress,connected_calls,架電,unit,u-fs-2,,,".to_string(),
        "progress,contacts,接触,unit,u-fs-2,,,".to_string(),
        "progress,appointments,アポ,unit,u-fs-2,,,".to_string(),
        "progress,meetings_held,商談,unit,u-fs-2,,,".to_string(),
        "progress,won,成約,unit,u-fs-2,,,".to_string(),
        format!("progress,calls_from_fallback,うち HubSpot の通話で補った発信,unit,u-fs-2,,,{NOTE_FALLBACK}"),
        "meetings_level,decision_maker,商談（決裁者）,unit,u-fs-2,,,".to_string(),
        "meetings_level,non_decision_maker,商談（決裁者以外）,unit,u-fs-2,,,".to_string(),
        format!("meetings_level,unknown_level,商談（役職不明）,unit,u-fs-2,,,{NOTE_UNKNOWN_LEVEL}"),
        format!("batches,batch_count,配った回,unit,u-fs-2,1,,{NOTE_BATCH_COUNT}"),
        "batches,deals_total,配った取引,unit,u-fs-2,30,,".to_string(),
        format!("batches,deals_called,架電した取引,unit,u-fs-2,3,,{NOTE_DEALS_CALLED}"),
        "batches,consumption_pct,消化の割合（%）,unit,u-fs-2,10.0,,".to_string(),
        format!("batches,appointments,回のアポ,unit,u-fs-2,0,,{NOTE_BATCH_APPOINTMENTS}"),
        format!("batches,won,回の成約,unit,u-fs-2,0,,{NOTE_BATCH_WON}"),
        format!("batches_old,batch_count,今月も使った古い回,unit,u-fs-2,0,,{NOTE_OLD_BATCH_COUNT}"),
        "batches_old,deals_called_in_month,そのうち今月架電した取引,unit,u-fs-2,0,,".to_string(),
        "stale,meeting_overdue,予定日を過ぎた,unit,u-fs-2,,,".to_string(),
        "stale,meeting_date_missing,予定日が無い,unit,u-fs-2,,,".to_string(),
    ]
}

// ---------------------------------------------------------------------
// 1. `all/overview.csv`
// ---------------------------------------------------------------------

/// 1. `all/overview.csv` が仕様書の行と同じ（BOM のあと。文字列で全部比べる）。
#[test]
fn all_overview_csv_が仕様書どおり() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let out_dir = dir.path().join("views");

    export_views(&db_path, &in_dir, &out_dir);

    assert_eq!(overview(&out_dir, "all"), lines(&expected_all()));
}

// ---------------------------------------------------------------------
// 2. `units/u-fs-1/overview.csv`
// ---------------------------------------------------------------------

/// 2. `units/u-fs-1/overview.csv`: `progress` が `unit`・`u-fs-1` の値（`calls` `70`・
///    `connected_calls` `35`・`appointments` `3`）。`calls_from_fallback` の行は値が空。
///    `batches` が `unit`・`u-fs-1` で `2`・`30`・`16`・`53.3`・`3`・`1`。`stale` が `3`・`1`。
///    `calls_check`・`cs` の節が無い。
#[test]
fn units_u_fs_1_の_overview_csv() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let out_dir = dir.path().join("views");

    export_views(&db_path, &in_dir, &out_dir);

    let rows = overview(&out_dir, "units/u-fs-1");
    assert_eq!(rows[0], OVERVIEW_HEADER);
    assert_eq!(rows[1], "as_of,as_of,見る日,,,2027-01-14,,");
    assert_eq!(
        section(&rows, "progress"),
        vec![
            "progress,business_day_seq,営業日（何日目）,unit,u-fs-1,9,,",
            "progress,business_days_in_month,月の営業日,unit,u-fs-1,20,,",
            "progress,calls,発信,unit,u-fs-1,70,,",
            "progress,connected_calls,架電,unit,u-fs-1,35,,",
            "progress,contacts,接触,unit,u-fs-1,,,",
            "progress,appointments,アポ,unit,u-fs-1,3,,",
            "progress,meetings_held,商談,unit,u-fs-1,,,",
            "progress,won,成約,unit,u-fs-1,,,",
            &format!("progress,calls_from_fallback,うち HubSpot の通話で補った発信,unit,u-fs-1,,,{NOTE_FALLBACK}"),
        ]
    );
    assert_eq!(
        section(&rows, "meetings_level"),
        vec![
            "meetings_level,decision_maker,商談（決裁者）,unit,u-fs-1,1,,",
            "meetings_level,non_decision_maker,商談（決裁者以外）,unit,u-fs-1,1,,",
            &format!(
                "meetings_level,unknown_level,商談（役職不明）,unit,u-fs-1,1,,{NOTE_UNKNOWN_LEVEL}"
            ),
        ]
    );
    assert_eq!(
        section(&rows, "batches"),
        vec![
            &format!("batches,batch_count,配った回,unit,u-fs-1,2,,{NOTE_BATCH_COUNT}"),
            "batches,deals_total,配った取引,unit,u-fs-1,30,,",
            &format!("batches,deals_called,架電した取引,unit,u-fs-1,16,,{NOTE_DEALS_CALLED}"),
            "batches,consumption_pct,消化の割合（%）,unit,u-fs-1,53.3,,",
            &format!("batches,appointments,回のアポ,unit,u-fs-1,3,,{NOTE_BATCH_APPOINTMENTS}"),
            &format!("batches,won,回の成約,unit,u-fs-1,1,,{NOTE_BATCH_WON}"),
        ]
    );
    assert_eq!(
        section(&rows, "batches_old"),
        vec![
            &format!(
                "batches_old,batch_count,今月も使った古い回,unit,u-fs-1,1,,{NOTE_OLD_BATCH_COUNT}"
            ),
            "batches_old,deals_called_in_month,そのうち今月架電した取引,unit,u-fs-1,2,,",
        ]
    );
    assert_eq!(
        section(&rows, "stale"),
        vec![
            "stale,meeting_overdue,予定日を過ぎた,unit,u-fs-1,3,,",
            "stale,meeting_date_missing,予定日が無い,unit,u-fs-1,1,,",
        ]
    );
    assert!(section(&rows, "calls_check").is_empty());
    assert!(section(&rows, "cs").is_empty());
}

// ---------------------------------------------------------------------
// 3. `units/u-fs-2/overview.csv`
// ---------------------------------------------------------------------

/// 3. `units/u-fs-2/overview.csv` が仕様書の行と同じ（自分の範囲の行が無い節も、
///    `label`・`note` は同じ文で出る）。
#[test]
fn units_u_fs_2_の_overview_csv_が仕様書どおり() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let out_dir = dir.path().join("views");

    export_views(&db_path, &in_dir, &out_dir);

    assert_eq!(overview(&out_dir, "units/u-fs-2"), lines(&expected_fs2()));
}

// ---------------------------------------------------------------------
// 4. `members/m-002/overview.csv`
// ---------------------------------------------------------------------

/// 4. `members/m-002/overview.csv`: `progress` が `member`・`m-002` の値。`calls_from_fallback` が `0`。
///    `batches` は 2. と同じ数で `member`・`m-002`。`batches_old` が `1`・`2`。`stale` の節が無い
///    （`members/m-002/stale_summary.csv` には `m-002` の行があるが、メンバーのまとめには出さない）。
///    `calls_check`・`cs` の節が無い。
#[test]
fn members_m_002_の_overview_csv() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let out_dir = dir.path().join("views");

    export_views(&db_path, &in_dir, &out_dir);

    // 元のファイルには `m-002` の行がある。
    assert_eq!(
        read_csv(&out_dir.join("members/m-002/stale_summary.csv")),
        with_header(STALE_SUMMARY_HEADER, &["member,m-002,1,0"])
    );

    let rows = overview(&out_dir, "members/m-002");
    assert_eq!(rows[0], OVERVIEW_HEADER);
    assert_eq!(
        section(&rows, "progress"),
        vec![
            "progress,business_day_seq,営業日（何日目）,member,m-002,9,,",
            "progress,business_days_in_month,月の営業日,member,m-002,20,,",
            "progress,calls,発信,member,m-002,40,,",
            "progress,connected_calls,架電,member,m-002,25,,",
            "progress,contacts,接触,member,m-002,,,",
            "progress,appointments,アポ,member,m-002,2,,",
            "progress,meetings_held,商談,member,m-002,,,",
            "progress,won,成約,member,m-002,,,",
            &format!("progress,calls_from_fallback,うち HubSpot の通話で補った発信,member,m-002,0,,{NOTE_FALLBACK}"),
        ]
    );
    assert_eq!(
        section(&rows, "batches"),
        vec![
            &format!("batches,batch_count,配った回,member,m-002,2,,{NOTE_BATCH_COUNT}"),
            "batches,deals_total,配った取引,member,m-002,30,,",
            &format!("batches,deals_called,架電した取引,member,m-002,16,,{NOTE_DEALS_CALLED}"),
            "batches,consumption_pct,消化の割合（%）,member,m-002,53.3,,",
            &format!("batches,appointments,回のアポ,member,m-002,3,,{NOTE_BATCH_APPOINTMENTS}"),
            &format!("batches,won,回の成約,member,m-002,1,,{NOTE_BATCH_WON}"),
        ]
    );
    assert_eq!(
        section(&rows, "batches_old"),
        vec![
            &format!(
                "batches_old,batch_count,今月も使った古い回,member,m-002,1,,{NOTE_OLD_BATCH_COUNT}"
            ),
            "batches_old,deals_called_in_month,そのうち今月架電した取引,member,m-002,2,,",
        ]
    );
    assert!(section(&rows, "stale").is_empty());
    assert!(section(&rows, "calls_check").is_empty());
    assert!(section(&rows, "cs").is_empty());
}

// ---------------------------------------------------------------------
// 5. `members/m-005/overview.csv`
// ---------------------------------------------------------------------

/// 5. `members/m-005/overview.csv`: `batches` が 3. と同じ数で `member`・`m-005`。
///    `batches_old` は 0 行のファイルなので回の数 `0`。`stale` の節が無い。
#[test]
fn members_m_005_の_overview_csv() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let out_dir = dir.path().join("views");

    export_views(&db_path, &in_dir, &out_dir);

    // 元のファイルは 0 行。
    assert_eq!(
        read_csv(&out_dir.join("members/m-005/batches_old.csv")),
        vec![BATCHES_OLD_HEADER.to_string()]
    );

    let rows = overview(&out_dir, "members/m-005");
    assert_eq!(
        section(&rows, "batches"),
        vec![
            &format!("batches,batch_count,配った回,member,m-005,1,,{NOTE_BATCH_COUNT}"),
            "batches,deals_total,配った取引,member,m-005,30,,",
            &format!("batches,deals_called,架電した取引,member,m-005,3,,{NOTE_DEALS_CALLED}"),
            "batches,consumption_pct,消化の割合（%）,member,m-005,10.0,,",
            &format!("batches,appointments,回のアポ,member,m-005,0,,{NOTE_BATCH_APPOINTMENTS}"),
            &format!("batches,won,回の成約,member,m-005,0,,{NOTE_BATCH_WON}"),
        ]
    );
    assert_eq!(
        section(&rows, "batches_old"),
        vec![
            &format!(
                "batches_old,batch_count,今月も使った古い回,member,m-005,0,,{NOTE_OLD_BATCH_COUNT}"
            ),
            "batches_old,deals_called_in_month,そのうち今月架電した取引,member,m-005,0,,",
        ]
    );
    assert!(section(&rows, "stale").is_empty());
}

// ---------------------------------------------------------------------
// 6. 部署が複数
// ---------------------------------------------------------------------

/// 6. 部署の集まりは `fs`・`dept-b`・`dept-c` の順。`progress`・`meetings_level`・`calls_check`・`stale` の
///    どの節も、`fs` の組・`dept-b` の組・`dept-c` の組をこの順に出す（節ごとの行の数は基本の入力の
///    ときの 3 倍。`calls_from_fallback` も部署ごとに 1 行）。`batches`・`batches_old`・`cs` は部署で
///    分けず、`all`・空の 1 組のまま。
#[test]
fn 部署が複数でも節ごとに部署の組を同じ順で出す() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    // `progress.csv` に `dept-b`、`calls_check.csv` に `dept-c` を足す（`meetings_level.csv` には
    // `fs` の行しか無い）。
    let mut progress = with_header(PROGRESS_HEADER, &PROGRESS_ROWS);
    progress.push("department,dept-b,calls,発信数,5,,,9,20");
    write_csv(&in_dir.join("summary/progress.csv"), &progress);
    let mut calls_check = with_header(CALLS_CHECK_HEADER, &CALLS_CHECK_ROWS);
    calls_check.push("department,dept-c,10,9,9,1,0,90.0,4,0");
    write_csv(&in_dir.join("calls_check/calls_check.csv"), &calls_check);
    let out_dir = dir.path().join("views");

    export_views(&db_path, &in_dir, &out_dir);

    let rows = overview(&out_dir, "all");

    // 部署の集まり（`progress` の節の並び）。
    assert_eq!(
        section(&rows, "progress"),
        vec![
            // fs
            "progress,business_day_seq,営業日（何日目）,department,fs,9,,",
            "progress,business_days_in_month,月の営業日,department,fs,20,,",
            "progress,calls,発信,department,fs,100,,",
            "progress,connected_calls,架電,department,fs,60,,",
            "progress,contacts,接触,department,fs,,,",
            "progress,appointments,アポ,department,fs,4,10,",
            "progress,meetings_held,商談,department,fs,,,",
            "progress,won,成約,department,fs,,,",
            &format!("progress,calls_from_fallback,うち HubSpot の通話で補った発信,department,fs,10,,{NOTE_FALLBACK}"),
            // dept-b
            "progress,business_day_seq,営業日（何日目）,department,dept-b,9,,",
            "progress,business_days_in_month,月の営業日,department,dept-b,20,,",
            "progress,calls,発信,department,dept-b,5,,",
            "progress,connected_calls,架電,department,dept-b,,,",
            "progress,contacts,接触,department,dept-b,,,",
            "progress,appointments,アポ,department,dept-b,,,",
            "progress,meetings_held,商談,department,dept-b,,,",
            "progress,won,成約,department,dept-b,,,",
            &format!("progress,calls_from_fallback,うち HubSpot の通話で補った発信,department,dept-b,,,{NOTE_FALLBACK}"),
            // dept-c（`progress.csv` に行が無い）
            "progress,business_day_seq,営業日（何日目）,department,dept-c,,,",
            "progress,business_days_in_month,月の営業日,department,dept-c,,,",
            "progress,calls,発信,department,dept-c,,,",
            "progress,connected_calls,架電,department,dept-c,,,",
            "progress,contacts,接触,department,dept-c,,,",
            "progress,appointments,アポ,department,dept-c,,,",
            "progress,meetings_held,商談,department,dept-c,,,",
            "progress,won,成約,department,dept-c,,,",
            &format!("progress,calls_from_fallback,うち HubSpot の通話で補った発信,department,dept-c,,,{NOTE_FALLBACK}"),
        ]
    );

    // `meetings_level` の `dept-b`・`dept-c` の組は値が空。
    assert_eq!(
        section(&rows, "meetings_level"),
        vec![
            "meetings_level,decision_maker,商談（決裁者）,department,fs,2,,",
            "meetings_level,non_decision_maker,商談（決裁者以外）,department,fs,1,,",
            &format!("meetings_level,unknown_level,商談（役職不明）,department,fs,2,,{NOTE_UNKNOWN_LEVEL}"),
            "meetings_level,decision_maker,商談（決裁者）,department,dept-b,,,",
            "meetings_level,non_decision_maker,商談（決裁者以外）,department,dept-b,,,",
            &format!("meetings_level,unknown_level,商談（役職不明）,department,dept-b,,,{NOTE_UNKNOWN_LEVEL}"),
            "meetings_level,decision_maker,商談（決裁者）,department,dept-c,,,",
            "meetings_level,non_decision_maker,商談（決裁者以外）,department,dept-c,,,",
            &format!("meetings_level,unknown_level,商談（役職不明）,department,dept-c,,,{NOTE_UNKNOWN_LEVEL}"),
        ]
    );

    // `calls_check` の `dept-b` の組は値が空、`dept-c` の組は `10`・`9`・`90.0`・`0`。
    assert_eq!(
        section(&rows, "calls_check"),
        vec![
            "calls_check,zoom_calls,Zoom の発信,department,fs,120,,",
            "calls_check,hubspot_calls,HubSpot の通話,department,fs,100,,",
            "calls_check,hubspot_per_zoom_pct,HubSpot ÷ Zoom（%）,department,fs,83.3,,",
            "calls_check,member_days_flagged,印の付いた人 × 日,department,fs,3,,",
            "calls_check,zoom_calls,Zoom の発信,department,dept-b,,,",
            "calls_check,hubspot_calls,HubSpot の通話,department,dept-b,,,",
            "calls_check,hubspot_per_zoom_pct,HubSpot ÷ Zoom（%）,department,dept-b,,,",
            "calls_check,member_days_flagged,印の付いた人 × 日,department,dept-b,,,",
            "calls_check,zoom_calls,Zoom の発信,department,dept-c,10,,",
            "calls_check,hubspot_calls,HubSpot の通話,department,dept-c,9,,",
            "calls_check,hubspot_per_zoom_pct,HubSpot ÷ Zoom（%）,department,dept-c,90.0,,",
            "calls_check,member_days_flagged,印の付いた人 × 日,department,dept-c,0,,",
        ]
    );

    // `stale` も 3 組。
    assert_eq!(
        section(&rows, "stale"),
        vec![
            "stale,meeting_overdue,予定日を過ぎた,department,fs,4,,",
            "stale,meeting_date_missing,予定日が無い,department,fs,2,,",
            "stale,meeting_overdue,予定日を過ぎた,department,dept-b,,,",
            "stale,meeting_date_missing,予定日が無い,department,dept-b,,,",
            "stale,meeting_overdue,予定日を過ぎた,department,dept-c,,,",
            "stale,meeting_date_missing,予定日が無い,department,dept-c,,,",
        ]
    );

    // `batches`・`batches_old`・`cs` は部署で分けず、`all`・空の 1 組のまま。
    let base = expected_all();
    assert_eq!(section(&rows, "batches"), section(&base, "batches"));
    assert_eq!(section(&rows, "batches_old"), section(&base, "batches_old"));
    assert_eq!(section(&rows, "cs"), section(&base, "cs"));
}

// ---------------------------------------------------------------------
// 7. 管理向けにしたファイル
// ---------------------------------------------------------------------

/// 7. 設定 `views.manage_only_files` を `calls_check.csv,calls_check_days.csv,batches.csv` にすると、
///    `all/overview.csv` の `batches` の節は 1. と同じで、`units/u-fs-1/`・`units/u-fs-2/`・
///    `members/m-002/` には `batches` の節が無い（`all/` の `batches.csv` を所属で絞って数えていない）。
#[test]
fn 管理向けにしたファイルはユニットとメンバーのまとめに出ない() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    set_manage_only(&db_path, "calls_check.csv,calls_check_days.csv,batches.csv");
    let out_dir = dir.path().join("views");

    export_views(&db_path, &in_dir, &out_dir);

    let base = expected_all();
    assert_eq!(
        section(&overview(&out_dir, "all"), "batches"),
        section(&base, "batches")
    );
    for relative in ["units/u-fs-1", "units/u-fs-2", "members/m-002"] {
        let rows = overview(&out_dir, relative);
        assert!(
            section(&rows, "batches").is_empty(),
            "{relative}: batches の節が出ている"
        );
        assert!(!out_dir.join(relative).join("batches.csv").exists());
    }
}

// ---------------------------------------------------------------------
// 8. 入力に無いファイル
// ---------------------------------------------------------------------

/// 8. 入力から `batches_old.csv` を外すと、どのまとめにも `batches_old` の節が無い。
#[test]
fn 入力から_batches_old_csv_を外すと節が無い() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    fs::remove_file(in_dir.join("summary/batches_old.csv")).unwrap();
    let out_dir = dir.path().join("views");

    export_views(&db_path, &in_dir, &out_dir);

    for relative in ["all", "units/u-fs-1", "units/u-fs-2", "members/m-002"] {
        let rows = overview(&out_dir, relative);
        assert!(
            section(&rows, "batches_old").is_empty(),
            "{relative}: batches_old の節が出ている"
        );
    }
}

// ---------------------------------------------------------------------
// 9. エラー
// ---------------------------------------------------------------------

/// 9. 入力に `summary/overview.csv` があるとエラーで、`out_dir` に何も残らない。
#[test]
fn 入力に同じ名前のファイルがあればエラーで何も残らない() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    write_csv(
        &in_dir.join("summary/overview.csv"),
        &["section,item,label", "as_of,as_of,見る日"],
    );
    let out_dir = dir.path().join("views");

    let conn = readonly::open_readonly(&db_path).unwrap();
    let error = views_export::export_views(&conn, &in_dir, AS_OF, &out_dir).unwrap_err();
    assert_eq!(
        error.to_string(),
        "入力に overview.csv があります。export-views が作るファイルと同じ名前なので、入力から外してください"
    );
    assert!(!out_dir.exists(), "出力先が作られている");
}

/// 9. `batches.csv` の `deals_total` に `abc` があるとエラーで、`out_dir` に何も残らない。
#[test]
fn 合計する列に整数として読めない値があればエラーで何も残らない() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let mut batches = with_header(BATCHES_HEADER, &BATCHES_ROWS);
    batches.push("b-4,2027-01-06,,abc,1,0,0,0,0,m-002,list-a");
    write_csv(&in_dir.join("summary/batches.csv"), &batches);
    let out_dir = dir.path().join("views");

    let conn = readonly::open_readonly(&db_path).unwrap();
    let error = views_export::export_views(&conn, &in_dir, AS_OF, &out_dir).unwrap_err();
    assert_eq!(
        error.to_string(),
        "batches.csv の deals_total に整数として読めない値があります"
    );
    assert!(!out_dir.exists(), "出力先が作られている");
}

// ---------------------------------------------------------------------
// 10. 変えないもの
// ---------------------------------------------------------------------

/// 10. RL31 の `members_wide.csv` はユニットのフォルダにそのままある（まとめを足しても変わらない）。`index.csv` と `ViewsExport` の数は RL32 の前と同じ。
#[test]
fn members_wide_csv_と_index_csv_と数は変わらない() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let out_dir = dir.path().join("views");

    let result = export_views(&db_path, &in_dir, &out_dir);
    assert_eq!(
        result,
        views_export::ViewsExport {
            members: 2,
            units: 4,
            files: 9,
        }
    );

    // RL31 の横長の表（`u-fs-1`: `unit_total` と `m-002` の列）。
    assert_eq!(
        read_csv(&out_dir.join("units/u-fs-1/members_wide.csv")),
        vec![
            "metric,label,unit_total,m-002",
            "calls,発信,70,40",
            "connected_calls,架電,35,25",
            "contacts,接触,,",
            "appointments,アポ,3,2",
            "meetings_held,商談,,",
            "won,成約,,",
            "appointments_per_connected_calls_pct,アポ ÷ 架電（%）,8.6,8.0",
        ]
    );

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
            "member,m-002,サンプルB,u-fs-1,player",
            "member,m-005,サンプルE,u-fs-2,unit_lead",
        ]
    );

    // どのフォルダにも `overview.csv` が 1 つずつある。
    for relative in [
        "all",
        "units/u-bpo-1",
        "units/u-cs-1",
        "units/u-fs-1",
        "units/u-fs-2",
        "members/m-002",
        "members/m-005",
    ] {
        assert!(
            out_dir.join(relative).join("overview.csv").exists(),
            "{relative}: overview.csv が無い"
        );
    }
}
