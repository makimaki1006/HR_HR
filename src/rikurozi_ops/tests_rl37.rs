//! RL37 のテスト。
//!
//! テストごとに一時ディレクトリの DB を作る。値はすべて架空
//! （仕様書 `docs/rikurozi_ops/tasks/RL37-overview-more.md` の期待値）。
//!
//! - DB は `db::open` → `db::migrate` → `db::load_sample`（RL32 と同じ。`as_of` = `2027-01-14` の所属:
//!   `u-fs-1` = `m-001`・`m-002`、`u-fs-2` = `m-003`・`m-005`、`u-cs-1` = `m-006`・`m-007`）。
//! - 入力の CSV はテストの中で書く（`export-pace` などを流さない）。見出しは各書き出しのまま。

use super::{db, readonly, views_export};
use rusqlite::params;
use std::fs;
use std::path::{Path, PathBuf};

const NOW: &str = "2027-01-14T03:00:00Z";
const AS_OF: &str = "2027-01-14";

const KEY_MANAGE_ONLY_FILES: &str = "views.manage_only_files";

const OVERVIEW_HEADER: &str = "section,item,label,scope_type,scope_id,value,target,note";

const PROGRESS_HEADER: &str = "scope_type,scope_id,metric,metric_label,actual,target,pace_target,business_day_seq,business_days_in_month";
const PACE_HEADER: &str = "scope_type,scope_id,metric,metric_label,actual,target,pace_target,shortfall,status,business_day_seq,business_days_in_month,note";
const BENCHMARKS_HEADER: &str = "scope_type,scope_id,metric,metric_label,actual,department,peer_count,peer_median,peer_top_quartile,gap_to_median,gap_to_top_quartile,note";
const YOMI_HEADER: &str =
    "scope_type,scope_id,yomi,yomi_a,yomi_b,yomi_c,yomi_d,yomi_unknown,decision_maker,note";
const APPOINTMENTS_HEADER: &str = "scope_type,scope_id,appointments,rank_s,rank_a,rank_b,rank_c,rank_no_call,rank_unavailable,rank_unknown,ai_attend,ai_normal,ai_warning,ai_no_transcript,ai_judge_failed,ai_unknown,note";
const ENGAGEMENTS_HEADER: &str = "engagement_id,hubspot_deal_id,received_date,contract_start_date,contract_type,contract_round,support_pattern,member_id,assignment_state,first_assigned_date,days_to_first_assign,current_phase,next_step,next_due_date,steps_total,steps_done,steps_todo,steps_overdue,prep_ready,prep_total,kickoff_held_date,meetings_held,minutes_confirmed,minutes_unconfirmed,followups_open,followups_overdue";
const STEPS_HEADER: &str = "engagement_id,hubspot_deal_id,member_id,step_key,step_label,phase,actor,scope_ref,due_date,overdue,days_overdue,source";

const PROGRESS_ROWS: [&str; 3] = [
    "department,fs,calls,発信数,100,300,135,9,20",
    "unit,u-fs-1,calls,発信数,70,,,9,20",
    "member,m-002,calls,発信数,40,,,9,20",
];

const PACE_ROWS: [&str; 8] = [
    "department,fs,calls,発信数,100,300,135,35,behind,9,20,",
    "department,fs,connected_calls,架電数,60,100,45,,on_pace,9,20,",
    "department,fs,appointments,アポ数,4,,,,no_target,9,20,月の目標が無いので判定しない（目標が入れば判定する）",
    "department,fs,won,成約,1,,,,not_checked,9,20,判定しない指標（設定 pace.alert_metrics）",
    "unit,u-fs-1,calls,発信数,70,200,90,20,behind,9,20,",
    "unit,u-fs-1,appointments,アポ数,3,10,5,2,behind,9,20,",
    "member,m-002,calls,発信数,40,80,36,,on_pace,9,20,",
    "member,m-002,appointments,アポ数,2,,,,no_target,9,20,月の目標が無いので判定しない（目標が入れば判定する）",
];

const BENCHMARKS_ROWS: [&str; 3] = [
    "member,m-001,calls,発信数,30,fs,3,,,,,比べる相手が 5 人より少ないので出さない",
    "member,m-002,calls,発信数,40,fs,6,20.0,35.5,20.0,4.5,",
    "member,m-002,appointments,アポ数,2,fs,6,1.5,2.0,0.5,0.0,",
];

const YOMI_ROWS: [&str; 3] = [
    "department,fs,7,2,1,3,1,0,6,注記",
    "unit,u-fs-1,4,1,1,1,1,0,3,注記",
    "member,m-002,2,1,0,1,0,0,2,注記",
];

const APPOINTMENTS_ROWS: [&str; 2] = [
    "department,fs,4,1,1,0,0,0,0,2,0,0,0,0,0,4,注記",
    "member,m-002,2,1,0,0,0,0,0,1,0,0,0,0,0,2,注記",
];

// 仕様書の表の `note` の文。
const NOTE_BEHIND: &str = "営業日の進みに対して実績が pace_target を下回った指標の数（判定するのは設定 pace.alert_metrics の指標）";
const NOTE_NO_TARGET: &str = "月の目標が空の指標の数（目標が入れば判定する）";
const NOTE_MEDIAN: &str = "同じ部署の人の中央の値（名前なし）。比べる相手が少ないときと設定 benchmark.enabled が 0 のときは空";
const NOTE_TOP: &str = "同じ部署の人の上位 4 分の 1 の値（名前なし）";
const NOTE_YOMI: &str = "その月にヨミのステージに入った数（今ヨミにいる数ではない）";
const NOTE_APPOINTMENTS: &str = "ランクは取引の今の値（同じ取引の前のアポにも今のランクが付く）";
const NOTE_RANK_UNKNOWN: &str =
    "ランクが空の取引・まだ受け渡しで項目を読んでいない取引（受け渡しに項目が無いときは全部）";
const NOTE_ENGAGEMENTS: &str = "受注日が直近の案件（設定 cs_export.recent_days。既定 180 日）";
const NOTE_UNASSIGNED: &str = "担当のいない案件（unassigned。cs-suggest が割り振りの候補を出す対象と同じ）。HubSpot に担当はいるが対応表に無い案件（unmapped）は入れない。管理のまとめにだけ出す";
const NOTE_OVERDUE_STEPS: &str =
    "1 月は段の済みを付けないので期限の来た段は全部期限切れに数える（§5 の項目 31）";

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

fn write_csv(path: &Path, lines: &[String]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    for line in lines {
        bytes.extend_from_slice(line.as_bytes());
        bytes.push(b'\n');
    }
    fs::write(path, bytes).unwrap();
}

fn with_header(header: &str, rows: &[&str]) -> Vec<String> {
    let mut lines = vec![header.to_string()];
    lines.extend(rows.iter().map(|row| row.to_string()));
    lines
}

/// `cs_engagements.csv` の 1 行（26 列。使う列だけ値を入れる）。
fn engagement(id: &str, member_id: &str, state: &str, steps_overdue: &str) -> String {
    let mut fields = vec![String::new(); 26];
    fields[0] = id.to_string();
    fields[2] = "2026-12-20".to_string();
    fields[7] = member_id.to_string();
    fields[8] = state.to_string();
    fields[17] = steps_overdue.to_string();
    fields.join(",")
}

/// `cs_steps.csv` の 1 行。
fn step(id: &str, member_id: &str, key: &str, overdue: &str) -> String {
    format!("{id},,{member_id},{key},段 {key},handover,cs,,2027-01-10,{overdue},,none")
}

fn engagement_rows() -> Vec<String> {
    vec![
        engagement("e-1", "m-006", "assigned", "2"),
        engagement("e-2", "m-006", "assigned", "0"),
        engagement("e-3", "", "unassigned", "1"),
        engagement("e-4", "", "unmapped", ""),
    ]
}

fn step_rows() -> Vec<String> {
    vec![
        step("e-1", "m-006", "s-1", "1"),
        step("e-1", "m-006", "s-2", "1"),
        step("e-1", "m-006", "s-3", "0"),
        step("e-3", "", "s-1", "1"),
    ]
}

/// 基本の入力を作る。
fn write_inputs(in_dir: &Path) {
    write_csv(
        &in_dir.join("summary/progress.csv"),
        &with_header(PROGRESS_HEADER, &PROGRESS_ROWS),
    );
    write_csv(
        &in_dir.join("pace/pace_alerts.csv"),
        &with_header(PACE_HEADER, &PACE_ROWS),
    );
    write_csv(
        &in_dir.join("pace/benchmarks.csv"),
        &with_header(BENCHMARKS_HEADER, &BENCHMARKS_ROWS),
    );
    write_csv(
        &in_dir.join("quality/yomi_level.csv"),
        &with_header(YOMI_HEADER, &YOMI_ROWS),
    );
    write_csv(
        &in_dir.join("quality/appointments_quality.csv"),
        &with_header(APPOINTMENTS_HEADER, &APPOINTMENTS_ROWS),
    );
    let mut engagements = vec![ENGAGEMENTS_HEADER.to_string()];
    engagements.extend(engagement_rows());
    write_csv(&in_dir.join("cs/cs_engagements.csv"), &engagements);
    let mut steps = vec![STEPS_HEADER.to_string()];
    steps.extend(step_rows());
    write_csv(&in_dir.join("cs/cs_steps.csv"), &steps);
}

fn set_manage_only(db_path: &Path, value: &str) {
    let conn = db::open(db_path).unwrap();
    conn.execute(
        "UPDATE ops_settings SET value = ?1 WHERE key = ?2",
        params![value, KEY_MANAGE_ONLY_FILES],
    )
    .unwrap();
}

fn export_views(db_path: &Path, in_dir: &Path, out_dir: &Path) {
    let conn = readonly::open_readonly(db_path).unwrap();
    views_export::export_views(&conn, in_dir, AS_OF, out_dir).unwrap();
}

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

fn overview(out_dir: &Path, relative: &str) -> Vec<String> {
    read_csv(&out_dir.join(relative).join("overview.csv"))
}

fn section(rows: &[String], name: &str) -> Vec<String> {
    rows.iter()
        .filter(|row| row.starts_with(&format!("{name},")))
        .cloned()
        .collect()
}

/// 遅れの印の 3 行（値は `behind`・`on_pace`・`no_target` の順）。
fn pace(scope_type: &str, scope_id: &str, values: [&str; 3]) -> Vec<String> {
    vec![
        format!(
            "pace,behind,遅れている指標,{scope_type},{scope_id},{},,{NOTE_BEHIND}",
            values[0]
        ),
        format!(
            "pace,on_pace,進みどおりの指標,{scope_type},{scope_id},{},,",
            values[1]
        ),
        format!(
            "pace,no_target,目標が無く判定しない指標,{scope_type},{scope_id},{},,{NOTE_NO_TARGET}",
            values[2]
        ),
    ]
}

/// ヨミの 6 行（合計・A・B・C・D・不明）。
fn yomi(scope_type: &str, scope_id: &str, values: [&str; 6]) -> Vec<String> {
    let labels = [
        ("yomi", "ヨミ（合計）", NOTE_YOMI),
        ("yomi_a", "ヨミ A", ""),
        ("yomi_b", "ヨミ B", ""),
        ("yomi_c", "ヨミ C", ""),
        ("yomi_d", "ヨミ D", ""),
        ("yomi_unknown", "ヨミ（区分不明）", ""),
    ];
    labels
        .iter()
        .zip(values)
        .map(|((item, label, note), value)| {
            format!("yomi_level,{item},{label},{scope_type},{scope_id},{value},,{note}")
        })
        .collect()
}

/// アポのランクの 8 行。
fn ranks(scope_type: &str, scope_id: &str, values: [&str; 8]) -> Vec<String> {
    let labels = [
        (
            "appointments",
            "アポ（ランクの内訳の合計）",
            NOTE_APPOINTMENTS,
        ),
        ("rank_s", "ランク S", ""),
        ("rank_a", "ランク A", ""),
        ("rank_b", "ランク B", ""),
        ("rank_c", "ランク C", ""),
        ("rank_no_call", "ランク 電話なし", ""),
        ("rank_unavailable", "ランク 取れない", ""),
        ("rank_unknown", "ランク 不明", NOTE_RANK_UNKNOWN),
    ];
    labels
        .iter()
        .zip(values)
        .map(|((item, label, note), value)| {
            format!("appointments_quality,{item},{label},{scope_type},{scope_id},{value},,{note}")
        })
        .collect()
}

/// 比べる値の 12 行（予実の 6 指標 × 中央の値・上位 4 分の 1）。値は (指標, 中央, 上位) で渡す。
fn benchmarks(member_id: &str, values: &[(&str, &str, &str)]) -> Vec<String> {
    let metrics = [
        ("calls", "発信"),
        ("connected_calls", "架電"),
        ("contacts", "接触"),
        ("appointments", "アポ"),
        ("meetings_held", "商談"),
        ("won", "成約"),
    ];
    let mut rows = Vec::new();
    for (metric, label) in metrics {
        let (median, top) = values
            .iter()
            .find(|(m, _, _)| *m == metric)
            .map(|(_, median, top)| (*median, *top))
            .unwrap_or(("", ""));
        rows.push(format!(
            "benchmarks,{metric}_peer_median,{label}（部署の中央の値）,member,{member_id},{median},,{NOTE_MEDIAN}"
        ));
        rows.push(format!(
            "benchmarks,{metric}_peer_top_quartile,{label}（部署の上位 4 分の 1）,member,{member_id},{top},,{NOTE_TOP}"
        ));
    }
    rows
}

/// `all/overview.csv` の期待値（仕様書 1.）。
fn expected_all() -> Vec<String> {
    let mut rows = vec![
        OVERVIEW_HEADER.to_string(),
        "as_of,as_of,見る日,,,2027-01-14,,".to_string(),
        "progress,business_day_seq,営業日（何日目）,department,fs,9,,".to_string(),
        "progress,business_days_in_month,月の営業日,department,fs,20,,".to_string(),
        "progress,calls,発信,department,fs,100,300,".to_string(),
        "progress,connected_calls,架電,department,fs,,,".to_string(),
        "progress,contacts,接触,department,fs,,,".to_string(),
        "progress,appointments,アポ,department,fs,,,".to_string(),
        "progress,meetings_held,商談,department,fs,,,".to_string(),
        "progress,won,成約,department,fs,,,".to_string(),
    ];
    rows.extend(pace("department", "fs", ["1", "1", "1"]));
    rows.extend(yomi("department", "fs", ["7", "2", "1", "3", "1", "0"]));
    rows.extend(ranks(
        "department",
        "fs",
        ["4", "1", "1", "0", "0", "0", "0", "2"],
    ));
    rows.extend([
        format!("cs_engagements,engagements,CS の案件,all,,4,,{NOTE_ENGAGEMENTS}"),
        // 割り振り待ちは `unassigned` の e-3 だけ（`unmapped` の e-4 は入れない。RL37b）。
        format!("cs_engagements,unassigned,割り振り待ちの案件,all,,1,,{NOTE_UNASSIGNED}"),
        "cs_engagements,with_overdue_steps,期限切れの段がある案件,all,,2,,".to_string(),
        "cs_steps,open_steps,まだ済んでいない段,all,,4,,".to_string(),
        format!("cs_steps,overdue_steps,期限切れの段,all,,3,,{NOTE_OVERDUE_STEPS}"),
    ]);
    rows
}

// ---------------------------------------------------------------------
// テスト
// ---------------------------------------------------------------------

#[test]
fn 管理のまとめに遅れの印と質と_cs_の数が出る() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let out_dir = dir.path().join("views");

    export_views(&db_path, &in_dir, &out_dir);

    // 比べる値は `all/` のまとめに出ない。`not_checked` は数えない。
    assert_eq!(overview(&out_dir, "all"), expected_all());
}

#[test]
fn ユニットのまとめは自分の範囲と配下の案件だけ() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let out_dir = dir.path().join("views");

    export_views(&db_path, &in_dir, &out_dir);

    let rows = overview(&out_dir, "units/u-fs-1");
    assert_eq!(
        section(&rows, "pace"),
        pace("unit", "u-fs-1", ["2", "0", "0"])
    );
    assert_eq!(
        section(&rows, "yomi_level"),
        yomi("unit", "u-fs-1", ["4", "1", "1", "1", "1", "0"])
    );
    // ユニットの行が無いので値は空（label・note は同じ文）。
    assert_eq!(
        section(&rows, "appointments_quality"),
        ranks("unit", "u-fs-1", [""; 8])
    );
    assert!(section(&rows, "benchmarks").is_empty());
    // CS の案件も段も無いユニットには CS の節を出さない（RL37b）。
    assert!(section(&rows, "cs_engagements").is_empty());
    assert!(section(&rows, "cs_steps").is_empty());

    // 行が 1 つも無いユニットも、同じ label の行が空で出る。
    let rows = overview(&out_dir, "units/u-fs-2");
    assert_eq!(section(&rows, "pace"), pace("unit", "u-fs-2", ["", "", ""]));
    assert_eq!(
        section(&rows, "yomi_level"),
        yomi("unit", "u-fs-2", [""; 6])
    );

    // CS のユニットは担当の CS の案件だけ（担当のいない案件は入らない）。
    let rows = overview(&out_dir, "units/u-cs-1");
    assert_eq!(
        section(&rows, "cs_engagements"),
        vec![
            format!("cs_engagements,engagements,CS の案件,unit,u-cs-1,2,,{NOTE_ENGAGEMENTS}"),
            "cs_engagements,with_overdue_steps,期限切れの段がある案件,unit,u-cs-1,1,,".to_string(),
        ]
    );
    assert_eq!(
        section(&rows, "cs_steps"),
        vec![
            "cs_steps,open_steps,まだ済んでいない段,unit,u-cs-1,3,,".to_string(),
            format!("cs_steps,overdue_steps,期限切れの段,unit,u-cs-1,2,,{NOTE_OVERDUE_STEPS}"),
        ]
    );
}

#[test]
fn メンバーのまとめは本人の数と比べる値だけ() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let out_dir = dir.path().join("views");

    export_views(&db_path, &in_dir, &out_dir);

    let rows = overview(&out_dir, "members/m-002");
    assert_eq!(
        section(&rows, "pace"),
        pace("member", "m-002", ["0", "1", "1"])
    );
    assert_eq!(
        section(&rows, "benchmarks"),
        benchmarks(
            "m-002",
            &[("calls", "20.0", "35.5"), ("appointments", "1.5", "2.0")]
        )
    );
    assert_eq!(
        section(&rows, "yomi_level"),
        yomi("member", "m-002", ["2", "1", "0", "1", "0", "0"])
    );
    assert_eq!(
        section(&rows, "appointments_quality"),
        ranks("member", "m-002", ["2", "1", "0", "0", "0", "0", "0", "1"])
    );

    // 比べる相手が少ない人は値が空（label・note は同じ文）。
    let rows = overview(&out_dir, "members/m-001");
    assert_eq!(section(&rows, "benchmarks"), benchmarks("m-001", &[]));
    assert_eq!(
        section(&rows, "pace"),
        pace("member", "m-001", ["", "", ""])
    );

    // CS の担当は自分の案件だけ。
    let rows = overview(&out_dir, "members/m-006");
    assert_eq!(
        section(&rows, "cs_engagements"),
        vec![
            format!("cs_engagements,engagements,CS の案件,member,m-006,2,,{NOTE_ENGAGEMENTS}"),
            "cs_engagements,with_overdue_steps,期限切れの段がある案件,member,m-006,1,,".to_string(),
        ]
    );

    // どのメンバーのまとめにも、本人以外の ID が出ない。
    let members: Vec<String> = fs::read_dir(out_dir.join("members"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(members.len() >= 3, "メンバーのフォルダ: {members:?}");
    for member in &members {
        let text = overview(&out_dir, &format!("members/{member}")).join("\n");
        for other in ["m-001", "m-002", "m-003", "m-005", "m-006", "m-007"] {
            if other != member {
                assert!(
                    !text.contains(other),
                    "members/{member}/overview.csv に {other} が出ている"
                );
            }
        }
        assert!(!text.contains("u-fs-1") && !text.contains("u-cs-1"));
        assert!(text.contains(&format!(",member,{member},")));
    }
}

#[test]
fn 比べる値を止めたときは値が空で同じ行が出る() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    // `benchmark.enabled = 0` の書き出しは見出しだけ。
    write_csv(
        &in_dir.join("pace/benchmarks.csv"),
        &[BENCHMARKS_HEADER.to_string()],
    );
    let out_dir = dir.path().join("views");

    export_views(&db_path, &in_dir, &out_dir);

    let rows = overview(&out_dir, "members/m-002");
    assert_eq!(section(&rows, "benchmarks"), benchmarks("m-002", &[]));
}

#[test]
fn ほかのファイルにだけある部署も組になる() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    let mut yomi_rows: Vec<&str> = YOMI_ROWS.to_vec();
    yomi_rows.push("department,dept-b,1,0,0,0,1,0,0,注記");
    write_csv(
        &in_dir.join("quality/yomi_level.csv"),
        &with_header(YOMI_HEADER, &yomi_rows),
    );
    let out_dir = dir.path().join("views");

    export_views(&db_path, &in_dir, &out_dir);

    let rows = overview(&out_dir, "all");
    let mut expected_pace = pace("department", "fs", ["1", "1", "1"]);
    expected_pace.extend(pace("department", "dept-b", ["", "", ""]));
    assert_eq!(section(&rows, "pace"), expected_pace);
    let mut expected_yomi = yomi("department", "fs", ["7", "2", "1", "3", "1", "0"]);
    expected_yomi.extend(yomi("department", "dept-b", ["1", "0", "0", "0", "1", "0"]));
    assert_eq!(section(&rows, "yomi_level"), expected_yomi);
    // RL32 の節も、後ろに足された部署の組を空で出す。
    let progress = section(&rows, "progress");
    assert_eq!(progress.len(), 16);
    assert_eq!(
        progress[8],
        "progress,business_day_seq,営業日（何日目）,department,dept-b,,,"
    );
}

#[test]
fn 管理向けにしたファイルはユニットとメンバーのまとめに出ない() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    set_manage_only(
        &db_path,
        "calls_check.csv,calls_check_days.csv,pace_alerts.csv,cs_steps.csv",
    );
    let out_dir = dir.path().join("views");

    export_views(&db_path, &in_dir, &out_dir);

    let base = expected_all();
    let all = overview(&out_dir, "all");
    assert_eq!(section(&all, "pace"), section(&base, "pace"));
    assert_eq!(section(&all, "cs_steps"), section(&base, "cs_steps"));
    for relative in [
        "units/u-fs-1",
        "units/u-cs-1",
        "members/m-002",
        "members/m-006",
    ] {
        let rows = overview(&out_dir, relative);
        assert!(section(&rows, "pace").is_empty(), "{relative}: pace");
        assert!(
            section(&rows, "cs_steps").is_empty(),
            "{relative}: cs_steps"
        );
        // 管理向けにしていないファイルの節はそのまま出る。
        assert!(!section(&rows, "yomi_level").is_empty(), "{relative}: yomi");
    }
    // CS の案件を担当しているフォルダには、管理向けにしていない cs_engagements の節が出る。
    for relative in ["units/u-cs-1", "members/m-006"] {
        let rows = overview(&out_dir, relative);
        assert!(
            !section(&rows, "cs_engagements").is_empty(),
            "{relative}: cs_engagements"
        );
    }
}

#[test]
fn cs_の節は担当の案件か段のあるフォルダにだけ出る() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    // m-007 は案件だけあって、まだ済んでいない段が無い。
    let mut engagements = vec![ENGAGEMENTS_HEADER.to_string()];
    engagements.extend(engagement_rows());
    engagements.push(engagement("e-5", "m-007", "assigned", "0"));
    write_csv(&in_dir.join("cs/cs_engagements.csv"), &engagements);
    let out_dir = dir.path().join("views");

    export_views(&db_path, &in_dir, &out_dir);

    // FS の人・ユニットのまとめには CS の行が 1 つも無い（0 の行も出さない）。
    for relative in [
        "units/u-fs-1",
        "units/u-fs-2",
        "members/m-001",
        "members/m-002",
    ] {
        let rows = overview(&out_dir, relative);
        assert!(
            section(&rows, "cs_engagements").is_empty(),
            "{relative}: cs_engagements"
        );
        assert!(
            section(&rows, "cs_steps").is_empty(),
            "{relative}: cs_steps"
        );
        // CS のファイル自体は見出しだけで置かれている（見せ分けは変えない）。
        assert!(out_dir.join(relative).join("cs_engagements.csv").exists());
    }

    // 案件があって段が無い CS の人は、段の節が 0 で出る（日によって形を変えない）。
    let rows = overview(&out_dir, "members/m-007");
    assert_eq!(
        section(&rows, "cs_engagements"),
        vec![
            format!("cs_engagements,engagements,CS の案件,member,m-007,1,,{NOTE_ENGAGEMENTS}"),
            "cs_engagements,with_overdue_steps,期限切れの段がある案件,member,m-007,0,,".to_string(),
        ]
    );
    assert_eq!(
        section(&rows, "cs_steps"),
        vec![
            "cs_steps,open_steps,まだ済んでいない段,member,m-007,0,,".to_string(),
            format!("cs_steps,overdue_steps,期限切れの段,member,m-007,0,,{NOTE_OVERDUE_STEPS}"),
        ]
    );
    // CS のユニットは配下 2 人の案件。
    let rows = overview(&out_dir, "units/u-cs-1");
    assert_eq!(
        section(&rows, "cs_engagements")[0],
        format!("cs_engagements,engagements,CS の案件,unit,u-cs-1,3,,{NOTE_ENGAGEMENTS}")
    );
}

#[test]
fn 割り振り待ちは_unassigned_だけを数え管理は案件が無くても_0_で出る() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    // unmapped だけ（HubSpot に担当はいるが対応表に無い）なら割り振り待ちは 0。
    let engagements = vec![
        ENGAGEMENTS_HEADER.to_string(),
        engagement("e-1", "", "unmapped", "0"),
        engagement("e-2", "", "unmapped", "1"),
    ];
    write_csv(&in_dir.join("cs/cs_engagements.csv"), &engagements);
    write_csv(&in_dir.join("cs/cs_steps.csv"), &[STEPS_HEADER.to_string()]);
    let out_dir = dir.path().join("views");

    export_views(&db_path, &in_dir, &out_dir);

    let all = overview(&out_dir, "all");
    assert_eq!(
        section(&all, "cs_engagements"),
        vec![
            format!("cs_engagements,engagements,CS の案件,all,,2,,{NOTE_ENGAGEMENTS}"),
            format!("cs_engagements,unassigned,割り振り待ちの案件,all,,0,,{NOTE_UNASSIGNED}"),
            "cs_engagements,with_overdue_steps,期限切れの段がある案件,all,,1,,".to_string(),
        ]
    );
    // 段が無くても all/ には 0 の行が出る。
    assert_eq!(
        section(&all, "cs_steps"),
        vec![
            "cs_steps,open_steps,まだ済んでいない段,all,,0,,".to_string(),
            format!("cs_steps,overdue_steps,期限切れの段,all,,0,,{NOTE_OVERDUE_STEPS}"),
        ]
    );
    // 担当が付いていない案件しか無いので、どのユニット・メンバーにも CS の節が無い。
    for relative in ["units/u-cs-1", "units/u-fs-1"] {
        let rows = overview(&out_dir, relative);
        assert!(section(&rows, "cs_engagements").is_empty(), "{relative}");
    }
    assert!(!out_dir.join("members/m-006").exists());
}

#[test]
fn rl33_から_35_のファイルが無ければ節が無い() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_csv(
        &in_dir.join("summary/progress.csv"),
        &with_header(PROGRESS_HEADER, &PROGRESS_ROWS),
    );
    let out_dir = dir.path().join("views");

    export_views(&db_path, &in_dir, &out_dir);

    for relative in ["all", "units/u-fs-1", "members/m-002"] {
        let rows = overview(&out_dir, relative);
        for name in [
            "pace",
            "benchmarks",
            "yomi_level",
            "appointments_quality",
            "cs_engagements",
            "cs_steps",
        ] {
            assert!(section(&rows, name).is_empty(), "{relative}: {name}");
        }
    }
}

/// 入力を直して分けるとエラーになり、出力先が作られないこと。
fn assert_error(change: impl FnOnce(&Path), message: &str) {
    let dir = tempfile::tempdir().unwrap();
    let db_path = sample_db(&dir);
    let in_dir = dir.path().join("in");
    write_inputs(&in_dir);
    change(&in_dir);
    let out_dir = dir.path().join("views");

    let conn = readonly::open_readonly(&db_path).unwrap();
    let error = views_export::export_views(&conn, &in_dir, AS_OF, &out_dir).unwrap_err();
    assert!(
        format!("{error:#}").contains(message),
        "エラーの文: {error:#}"
    );
    assert!(!out_dir.exists(), "出力先が作られている");
}

#[test]
fn 読めない値や足りない列はエラーで何も残らない() {
    // 遅れの印の status に知らない値。
    assert_error(
        |in_dir| {
            let mut rows: Vec<&str> = PACE_ROWS.to_vec();
            rows.push("department,fs,contacts,接触数,1,2,1,,late,9,20,");
            write_csv(
                &in_dir.join("pace/pace_alerts.csv"),
                &with_header(PACE_HEADER, &rows),
            );
        },
        "pace_alerts.csv の status に知らない値があります",
    );
    // 同じ範囲と指標の行が 2 つ。
    assert_error(
        |in_dir| {
            let mut rows: Vec<&str> = PACE_ROWS.to_vec();
            rows.push("department,fs,calls,発信数,100,300,135,35,behind,9,20,");
            write_csv(
                &in_dir.join("pace/pace_alerts.csv"),
                &with_header(PACE_HEADER, &rows),
            );
        },
        "pace_alerts.csv に同じ範囲と指標の行が 2 つあります",
    );
    // ヨミの列が足りない。
    assert_error(
        |in_dir| {
            write_csv(
                &in_dir.join("quality/yomi_level.csv"),
                &with_header(
                    "scope_type,scope_id,yomi,yomi_a,yomi_b,yomi_c,yomi_unknown",
                    &["department,fs,1,1,0,0,0"],
                ),
            );
        },
        "yomi_level.csv に yomi_d の列がありません",
    );
    // 割り振りの状態に知らない値。
    assert_error(
        |in_dir| {
            let mut rows = vec![ENGAGEMENTS_HEADER.to_string()];
            rows.extend(engagement_rows());
            rows.push(engagement("e-9", "", "waiting", "0"));
            write_csv(&in_dir.join("cs/cs_engagements.csv"), &rows);
        },
        "cs_engagements.csv の assignment_state に知らない値があります",
    );
    // 期限切れの印が整数でない。
    assert_error(
        |in_dir| {
            let mut rows = vec![STEPS_HEADER.to_string()];
            rows.extend(step_rows());
            rows.push(step("e-1", "m-006", "s-9", "yes"));
            write_csv(&in_dir.join("cs/cs_steps.csv"), &rows);
        },
        "cs_steps.csv の overdue に整数として読めない値があります",
    );
}
