//! RL35 のテスト。
//!
//! テストごとに一時ディレクトリの DB を作る。サンプルの値はすべて架空
//! （仕様書 `docs/rikurozi_ops/tasks/RL35-pace-alerts-and-benchmarks.md` の期待値）。
//!
//! - DB は RL14 の A と同じ: `migrate` → `load_sample` → `ingest_file(rl04.jsonl)` →
//!   `ingest_file(rl05.jsonl)` → `derive_funnel_events(1)` → `cs::sync_engagements`。
//! - `as_of` = `2027-01-14`（2027-01 の 8 営業日目、月の営業日は 19 日）。

use super::pace_export::{
    self, build_benchmarks, one_decimal, pace_status, quantile, MemberActuals, PaceExport,
    PaceStatus,
};
use super::{cli, cs, db, derive, ingest, summary_export, views_export};
use rusqlite::{params, Connection};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

/// `migrate`・`load_sample`・`ingest` に渡す `now`。
const NOW: &str = "2027-01-14T03:00:00Z";
const MONTH: &str = "2027-01";
const AS_OF: &str = "2027-01-14";

const ALERTS_HEADER: &str = "scope_type,scope_id,metric,metric_label,actual,target,pace_target,shortfall,status,business_day_seq,business_days_in_month,note";
const BENCHMARKS_HEADER: &str = "scope_type,scope_id,metric,metric_label,actual,department,peer_count,peer_median,peer_top_quartile,gap_to_median,gap_to_top_quartile,note";

/// 既定の `benchmark.metrics`（8 指標、`lost` を除く）。
const BENCHMARK_METRICS: [&str; 8] = [
    "calls",
    "connected_calls",
    "contacts",
    "decision_maker_contacts",
    "appointments",
    "meetings_held",
    "yomi",
    "won",
];

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/rikurozi_ops/fixtures/ingest")
        .join(name)
}

/// RL14 の A の DB（予実と CS）。
fn engaged_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("ops.db");
    let mut conn = db::open(&path).unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    db::load_sample(&mut conn).unwrap();
    ingest::ingest_file(&mut conn, &fixture("rl04.jsonl"), NOW).unwrap();
    ingest::ingest_file(&mut conn, &fixture("rl05.jsonl"), NOW).unwrap();
    derive::derive_funnel_events(&mut conn, 1).unwrap();
    cs::sync_engagements(&mut conn).unwrap();
    // RL38 で既定が「比べる値を出さない・部署は部署分けの表・メンバーのフォルダを作らない」になった。
    // このテストは今までの作り（RL35: 比べる値を所属のユニットの部署で出す）で確かめる。
    for (key, value) in [
        ("benchmark.enabled", "1"),
        ("benchmark.department_source", "org"),
        ("views.member_folders", "1"),
    ] {
        conn.execute(
            "UPDATE ops_settings SET value = ?2 WHERE key = ?1",
            params![key, value],
        )
        .unwrap();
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

fn export(path: &Path, out_dir: &Path) -> PaceExport {
    let conn = db::open(path).unwrap();
    pace_export::export_pace(&conn, MONTH, AS_OF, out_dir).unwrap()
}

fn set_setting(path: &Path, key: &str, value: &str) {
    let conn = db::open(path).unwrap();
    let changed = conn
        .execute(
            "UPDATE ops_settings SET value = ?2 WHERE key = ?1",
            params![key, value],
        )
        .unwrap();
    assert_eq!(changed, 1, "{key} の行が無い");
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

/// `ops_v_member_monthly_progress` の `as_of` の行（member_id → metric → actual）。
fn member_progress(conn: &Connection) -> BTreeMap<String, BTreeMap<String, i64>> {
    let mut stmt = conn
        .prepare(
            "SELECT member_id, metric, actual FROM ops_v_member_monthly_progress
              WHERE day = ?1 AND member_id IS NOT NULL",
        )
        .unwrap();
    let rows = stmt
        .query_map(params![AS_OF], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })
        .unwrap();
    let mut map: BTreeMap<String, BTreeMap<String, i64>> = BTreeMap::new();
    for row in rows {
        let (member, metric, actual) = row.unwrap();
        map.entry(member).or_default().insert(metric, actual);
    }
    map
}

/// fs の比べる相手を人数の下限（5 人）以上にするため、架空のメンバーを 4 人足す
/// （`m-101`〜`m-104`、`u-fs-1` に所属、2027-01-12 にアポをそれぞれ 1〜4 件。取引はサンプルの取引 1）。
fn add_fs_peers(path: &Path) {
    let conn = db::open(path).unwrap();
    for (i, member_id) in ["m-101", "m-102", "m-103", "m-104"].iter().enumerate() {
        conn.execute(
            "INSERT INTO ops_members (member_id, display_name, role, department, cohort, joined_on, left_on)
             VALUES (?1, ?2, 'player', 'fs', NULL, NULL, NULL)",
            params![member_id, format!("サンプル追加{}", i + 1)],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ops_unit_memberships (member_id, unit_id, valid_from, valid_to)
             VALUES (?1, 'u-fs-1', '2026-12-01', NULL)",
            params![member_id],
        )
        .unwrap();
        for n in 0..=i {
            conn.execute(
                "INSERT INTO ops_funnel_events
                   (deal_id, member_id, event_type, occurred_at, occurred_date, decision_level, agreed, detail, source, source_event_key)
                 VALUES (1, ?1, 'appointment', '2027-01-12T02:00:00Z', '2027-01-12', NULL, NULL, NULL, 'hubspot', ?2)",
                params![member_id, format!("rl35-extra-{member_id}-{n}")],
            )
            .unwrap();
        }
    }
}

fn member(id: &str, department: Option<&str>, actuals: &[(&str, i64)]) -> MemberActuals {
    MemberActuals {
        member_id: id.to_string(),
        department: department.map(str::to_string),
        actuals: actuals.iter().map(|(m, v)| (m.to_string(), *v)).collect(),
    }
}

fn metric_set(metrics: &[&str]) -> BTreeSet<String> {
    metrics.iter().map(|m| m.to_string()).collect()
}

// ---------------------------------------------------------------------
// 1. 純粋な計算
// ---------------------------------------------------------------------

#[test]
fn 遅れの判定() {
    assert_eq!(
        pace_status(true, 13, Some(400), Some(168)),
        PaceStatus::Behind
    );
    // 同じ値は遅れでない。
    assert_eq!(
        pace_status(true, 168, Some(400), Some(168)),
        PaceStatus::OnPace
    );
    assert_eq!(
        pace_status(true, 200, Some(400), Some(168)),
        PaceStatus::OnPace
    );
    // 目標が無い。
    assert_eq!(pace_status(true, 0, None, None), PaceStatus::NoTarget);
    // 営業日が 0 で pace_target が空。
    assert_eq!(pace_status(true, 0, Some(400), None), PaceStatus::NoTarget);
    // 判定しない指標は、目標があっても not_checked。
    assert_eq!(
        pace_status(false, 13, Some(400), Some(168)),
        PaceStatus::NotChecked
    );
    assert_eq!(PaceStatus::Behind.as_str(), "behind");
    assert_eq!(PaceStatus::OnPace.as_str(), "on_pace");
    assert_eq!(PaceStatus::NoTarget.as_str(), "no_target");
    assert_eq!(PaceStatus::NotChecked.as_str(), "not_checked");
}

#[test]
fn 分位は線形補間() {
    assert_eq!(quantile(&[1, 2, 3, 4], 0.5), Some(2.5));
    assert_eq!(quantile(&[1, 2, 3, 4], 0.75), Some(3.25));
    // 並んでいない入力でも同じ。
    assert_eq!(quantile(&[4, 1, 3, 2], 0.75), Some(3.25));
    assert_eq!(quantile(&[5], 0.5), Some(5.0));
    assert_eq!(quantile(&[5], 0.75), Some(5.0));
    assert_eq!(quantile(&[0, 0, 10, 20, 30], 0.5), Some(10.0));
    assert_eq!(quantile(&[0, 0, 10, 20, 30], 0.75), Some(20.0));
    assert_eq!(quantile(&[30, 20, 10, 0, 0], 0.75), Some(20.0));
    assert_eq!(quantile(&[], 0.5), None);
}

#[test]
fn 小数1桁の書き方() {
    assert_eq!(one_decimal(3.25), "3.3");
    assert_eq!(one_decimal(2.5), "2.5");
    assert_eq!(one_decimal(12.0), "12.0");
    assert_eq!(one_decimal(-0.04), "0.0");
    assert_eq!(one_decimal(-2.25), "-2.3");
    assert_eq!(one_decimal(0.0), "0.0");
}

#[test]
fn 比べる値は同じ部署の動いている人で数える() {
    let members = vec![
        member("m-a", Some("fs"), &[("calls", 10), ("appointments", 1)]),
        member("m-b", Some("fs"), &[("calls", 20)]),
        member("m-c", Some("fs"), &[("calls", 30), ("appointments", 3)]),
        member("m-d", Some("fs"), &[("calls", 40), ("appointments", 2)]),
        // 動いていない人（全部 0）は比べる相手に入らない。
        member("m-e", Some("fs"), &[("calls", 0)]),
        // 別の部署の人は入らない。
        member("m-f", Some("bpo"), &[("calls", 1000), ("appointments", 50)]),
        // 部署の分からない人。
        member("m-g", None, &[("calls", 5)]),
    ];
    // 純粋な計算は下限を受け取るだけ（5 より小さい値を拒むのは設定を読む所。テストでは計算を見るために 4 を渡す）。
    let rows = build_benchmarks(&members, &metric_set(&["appointments", "calls"]), 4);
    let labels: HashMap<String, String> = [
        ("calls".to_string(), "発信数".to_string()),
        ("appointments".to_string(), "アポ数".to_string()),
    ]
    .into_iter()
    .collect();
    let lines: Vec<String> = rows
        .iter()
        .map(|row| pace_export::benchmark_line(row, &labels).unwrap())
        .collect();

    // member_id の順、指標は METRIC_ORDER の順（calls → appointments）。
    // fs の calls: [10,20,30,40] → 中央 25.0・上位 4 分の 1 32.5。
    // fs の appointments: [1,0,3,2] → [0,1,2,3] → 中央 1.5・上位 4 分の 1 2.25（2.3）。
    assert_eq!(
        lines,
        vec![
            "member,m-a,calls,発信数,10,fs,4,25.0,32.5,-15.0,-22.5,",
            "member,m-a,appointments,アポ数,1,fs,4,1.5,2.3,-0.5,-1.3,",
            "member,m-b,calls,発信数,20,fs,4,25.0,32.5,-5.0,-12.5,",
            "member,m-b,appointments,アポ数,0,fs,4,1.5,2.3,-1.5,-2.3,",
            "member,m-c,calls,発信数,30,fs,4,25.0,32.5,5.0,-2.5,",
            "member,m-c,appointments,アポ数,3,fs,4,1.5,2.3,1.5,0.8,",
            "member,m-d,calls,発信数,40,fs,4,25.0,32.5,15.0,7.5,",
            "member,m-d,appointments,アポ数,2,fs,4,1.5,2.3,0.5,-0.3,",
            // 動いていない人も自分の行はある（比べる相手には入らない）。
            "member,m-e,calls,発信数,0,fs,4,25.0,32.5,-25.0,-32.5,",
            "member,m-e,appointments,アポ数,0,fs,4,1.5,2.3,-1.5,-2.3,",
            // bpo は 1 人なので下限 4 人より少ない。
            "member,m-f,calls,発信数,1000,bpo,1,,,,,比べる相手が 4 人より少ないので出さない",
            "member,m-f,appointments,アポ数,50,bpo,1,,,,,比べる相手が 4 人より少ないので出さない",
            "member,m-g,calls,発信数,5,,0,,,,,部署が分からないので出さない",
            "member,m-g,appointments,アポ数,0,,0,,,,,部署が分からないので出さない",
        ]
    );
}

#[test]
fn 指標のリストの設定() {
    let known = metric_set(&["calls", "won", "lost"]);
    assert_eq!(
        pace_export::parse_metric_list("k", " calls, ,won ", &known).unwrap(),
        metric_set(&["calls", "won"])
    );
    assert!(pace_export::parse_metric_list("k", "", &known)
        .unwrap()
        .is_empty());
    assert!(pace_export::parse_metric_list("k", "calls,unknown", &known).is_err());
}

// ---------------------------------------------------------------------
// 2. DB から書き出す
// ---------------------------------------------------------------------

#[test]
fn pace_alerts_csv_に遅れの印が付く() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let out = dir.path().join("out");
    let summary = export(&path, &out);

    let lines = read_csv(&out.join("pace_alerts.csv"));
    assert_eq!(lines[0], ALERTS_HEADER);
    for expected in [
        "member,m-002,calls,発信数,13,400,168,155,behind,8,19,",
        "member,m-002,appointments,アポ数,1,10,4,3,behind,8,19,",
        "member,m-002,meetings_held,商談数,5,,,,no_target,8,19,月の目標が無いので判定しない（目標が入れば判定する）",
        "unit,u-fs-1,calls,発信数,18,1200,505,487,behind,8,19,",
        "department,fs,appointments,アポ数,4,60,25,21,behind,8,19,",
    ] {
        assert!(
            lines.iter().any(|line| line == expected),
            "{expected} が無い: {lines:?}"
        );
    }
    // lost は判定しない指標。
    let lost: Vec<&String> = lines[1..]
        .iter()
        .filter(|line| fields(line)[2] == "lost")
        .collect();
    for line in &lost {
        let f = fields(line);
        assert_eq!(f[8], "not_checked", "{line}");
        assert_eq!(f[11], "判定しない指標（設定 pace.alert_metrics）");
    }

    // 数（behind はサンプルの目標 4 つ全部）。
    let rows = &lines[1..];
    assert_eq!(summary.rows, rows.len());
    assert_eq!(summary.behind, 4);
    assert_eq!(
        summary.no_target,
        rows.iter()
            .filter(|line| fields(line)[8] == "no_target")
            .count()
    );
    assert!(summary.no_target > 0);
}

#[test]
fn pace_alerts_csv_は_progress_csv_と同じ行と並び() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let out = dir.path().join("out");
    export(&path, &out);

    let summary_out = dir.path().join("summary");
    let conn = db::open(&path).unwrap();
    summary_export::export_summary(&conn, MONTH, AS_OF, &summary_out).unwrap();

    let alerts = read_csv(&out.join("pace_alerts.csv"));
    let progress = read_csv(&summary_out.join("progress.csv"));
    assert_eq!(alerts.len(), progress.len());
    for (a, p) in alerts[1..].iter().zip(&progress[1..]) {
        let a = fields(a);
        let p = fields(p);
        // scope_type・scope_id・metric・metric_label・actual・target・pace_target が同じ。
        assert_eq!(a[..7], p[..7]);
        // 営業日の 2 列も同じ。
        assert_eq!(a[9..11], p[7..9]);
    }
}

#[test]
fn 目標が無ければ遅れの印は出ない() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    {
        let conn = db::open(&path).unwrap();
        conn.execute("DELETE FROM ops_monthly_targets", []).unwrap();
    }
    let out = dir.path().join("out");
    let summary = export(&path, &out);

    let lines = read_csv(&out.join("pace_alerts.csv"));
    assert_eq!(summary.behind, 0);
    assert!(lines.len() > 1);
    for line in &lines[1..] {
        let status = fields(line)[8];
        assert!(status == "no_target" || status == "not_checked", "{line}");
    }
}

#[test]
fn benchmarks_csv_の行と値() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    add_fs_peers(&path);
    let out = dir.path().join("out");
    let summary = export(&path, &out);

    let conn = db::open(&path).unwrap();
    let progress = member_progress(&conn);
    for added in ["m-101", "m-102", "m-103", "m-104"] {
        assert!(progress.contains_key(added), "{added} の行が無い");
    }

    let lines = read_csv(&out.join("benchmarks.csv"));
    assert_eq!(lines[0], BENCHMARKS_HEADER);
    let rows = &lines[1..];
    // 行は「progress に行のあるメンバー × 8 指標」。
    assert_eq!(rows.len(), progress.len() * BENCHMARK_METRICS.len());
    assert_eq!(summary.benchmarks, rows.len());

    // 同じ部署の動いている人数を DB から数える（サンプルは全員が所属のユニットの部署）。
    let mut department_of: HashMap<String, String> = HashMap::new();
    for member_id in progress.keys() {
        let department: String = conn
            .query_row(
                "SELECT u.department FROM ops_unit_memberships um
                   JOIN ops_units u ON u.unit_id = um.unit_id
                  WHERE um.member_id = ?1 AND um.valid_from <= ?2
                    AND (um.valid_to IS NULL OR um.valid_to > ?2)",
                params![member_id, AS_OF],
                |row| row.get(0),
            )
            .unwrap();
        department_of.insert(member_id.clone(), department);
    }
    let active = |department: &str| {
        progress
            .iter()
            .filter(|(id, actuals)| {
                department_of[*id] == department && actuals.values().any(|v| *v >= 1)
            })
            .count()
    };

    // fs は足した 4 人とサンプルの人で 5 人以上になる。ほかの部署は 5 人より少ない。
    assert!(active("fs") >= 5, "fs の動いている人が 5 人より少ない");

    // 部署 × 指標の、動いている人の数の並び（中央の値・上位 4 分の 1 の値の期待値を作る）。
    let peer_values = |department: &str, metric: &str| -> Vec<i64> {
        progress
            .iter()
            .filter(|(id, actuals)| {
                department_of[*id] == department && actuals.values().any(|v| *v >= 1)
            })
            .map(|(_, actuals)| actuals.get(metric).copied().unwrap_or(0))
            .collect()
    };

    let mut i = 0;
    let mut with_values = 0;
    for (member_id, actuals) in &progress {
        for metric in BENCHMARK_METRICS {
            let f = fields(&rows[i]);
            assert_eq!(f[0], "member");
            assert_eq!(f[1], member_id);
            assert_eq!(f[2], metric);
            let actual = actuals.get(metric).copied().unwrap_or(0);
            assert_eq!(f[4], actual.to_string(), "{}", rows[i]);
            let department = &department_of[member_id];
            assert_eq!(f[5], department);
            assert_eq!(f[6], active(department).to_string());
            if active(department) >= 5 {
                let values = peer_values(department, metric);
                let median = quantile(&values, 0.5).unwrap();
                let top = quantile(&values, 0.75).unwrap();
                assert_eq!(f[7], one_decimal(median), "{}", rows[i]);
                assert_eq!(f[8], one_decimal(top), "{}", rows[i]);
                assert_eq!(f[9], one_decimal(actual as f64 - median), "{}", rows[i]);
                assert_eq!(f[10], one_decimal(actual as f64 - top), "{}", rows[i]);
                assert_eq!(f[11], "");
                with_values += 1;
            } else {
                assert_eq!(f[7..11], ["", "", "", ""], "{}", rows[i]);
                assert_eq!(f[11], "比べる相手が 5 人より少ないので出さない");
            }
            i += 1;
        }
    }
    assert!(with_values > 0);

    // 同じ部署の人は、同じ指標の中央の値が同じ。
    let mut by_department_metric: HashMap<(String, String), BTreeSet<String>> = HashMap::new();
    for row in rows {
        let f = fields(row);
        by_department_metric
            .entry((f[5].to_string(), f[2].to_string()))
            .or_default()
            .insert(format!("{}|{}", f[7], f[8]));
    }
    for (key, values) in &by_department_metric {
        assert_eq!(values.len(), 1, "{key:?}: {values:?}");
    }
}

#[test]
fn 既定の人数の下限ではサンプルの部署は値が空() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let out = dir.path().join("out");
    export(&path, &out);

    let lines = read_csv(&out.join("benchmarks.csv"));
    assert!(lines.len() > 1);
    for line in &lines[1..] {
        let f = fields(line);
        // サンプルの部署は 5 人より少ない。
        assert!(f[6].parse::<usize>().unwrap() < 5, "{line}");
        assert_eq!(f[7..11], ["", "", "", ""], "{line}");
        assert_eq!(f[11], "比べる相手が 5 人より少ないので出さない");
    }
}

#[test]
fn 人数の下限は上げられる() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    add_fs_peers(&path);
    set_setting(&path, "benchmark.min_peers", "100");
    let out = dir.path().join("out");
    export(&path, &out);

    let lines = read_csv(&out.join("benchmarks.csv"));
    assert!(lines.len() > 1);
    for line in &lines[1..] {
        let f = fields(line);
        assert_eq!(f[7..11], ["", "", "", ""], "{line}");
        assert_eq!(f[11], "比べる相手が 100 人より少ないので出さない");
    }
}

#[test]
fn 比べる値は設定で止められる() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    set_setting(&path, "benchmark.enabled", "0");
    let out = dir.path().join("out");
    let summary = export(&path, &out);

    assert_eq!(summary.benchmarks, 0);
    assert_eq!(
        read_csv(&out.join("benchmarks.csv")),
        vec![BENCHMARKS_HEADER]
    );
    // 遅れの印は出る。
    assert_eq!(summary.behind, 4);
}

#[test]
fn 設定が無い_形が違うとエラーで何も残らない() {
    for (key, value) in [
        ("pace.alert_metrics", None),
        ("benchmark.enabled", None),
        ("benchmark.metrics", None),
        ("benchmark.min_peers", None),
        ("benchmark.metrics", Some("calls,unknown_metric")),
        ("pace.alert_metrics", Some("unknown_metric")),
        ("benchmark.min_peers", Some("0")),
        // 5 より小さい値は、ほかの人の数が計算で分かるのでエラー。
        ("benchmark.min_peers", Some("1")),
        ("benchmark.min_peers", Some("2")),
        ("benchmark.min_peers", Some("3")),
        ("benchmark.min_peers", Some("4")),
        ("benchmark.min_peers", Some("-1")),
        ("benchmark.min_peers", Some("")),
        ("benchmark.enabled", Some("yes")),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = engaged_db(&dir);
        match value {
            None => {
                let conn = db::open(&path).unwrap();
                conn.execute("DELETE FROM ops_settings WHERE key = ?1", params![key])
                    .unwrap();
            }
            Some(value) => set_setting(&path, key, value),
        }
        let out = dir.path().join("out");
        let conn = db::open(&path).unwrap();
        let result = pace_export::export_pace(&conn, MONTH, AS_OF, &out);
        assert!(result.is_err(), "{key} = {value:?} でエラーにならない");
        let message = format!("{:#}", result.unwrap_err());
        assert!(message.contains(key), "{message}");
        assert!(!out.exists(), "{key} = {value:?} で出力が残った");
    }
}

#[test]
fn 出力先が空でないとエラー() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let out = dir.path().join("out");
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("x.txt"), "x").unwrap();
    let conn = db::open(&path).unwrap();
    assert!(pace_export::export_pace(&conn, MONTH, AS_OF, &out).is_err());
    assert!(!out.join("pace_alerts.csv").exists());
}

// ---------------------------------------------------------------------
// 3. 見せ分け
// ---------------------------------------------------------------------

#[test]
fn export_views_で比べる値は本人のフォルダにだけ入る() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    // 既定の下限（5 人）で値が入るよう、fs に 4 人足す。
    add_fs_peers(&path);
    let export_dir = dir.path().join("export");
    export(&path, &export_dir.join("pace"));

    let views = dir.path().join("views");
    let conn = db::open(&path).unwrap();
    views_export::export_views(&conn, &export_dir, AS_OF, &views).unwrap();

    let all = read_csv(&views.join("all/benchmarks.csv"));
    let source = read_csv(&export_dir.join("pace/benchmarks.csv"));
    assert_eq!(all, source);
    // 値の入った行がある（下限を超える部署がある）。
    assert!(all[1..].iter().any(|line| !fields(line)[7].is_empty()));

    let progress = member_progress(&conn);
    let ids: Vec<&String> = progress.keys().collect();

    // members/ の下の全部のフォルダで、benchmarks.csv・pace_alerts.csv の行が本人の行だけ。
    let mut folders_with_benchmarks = BTreeSet::new();
    for entry in fs::read_dir(views.join("members")).unwrap() {
        let entry = entry.unwrap();
        let folder = entry.file_name().into_string().unwrap();
        for name in ["benchmarks.csv", "pace_alerts.csv"] {
            let file = entry.path().join(name);
            if !file.exists() {
                continue;
            }
            let lines = read_csv(&file);
            for line in &lines[1..] {
                let f = fields(line);
                assert_eq!(
                    (f[0], f[1]),
                    ("member", folder.as_str()),
                    "{folder}/{name}: {line}"
                );
            }
            // ほかのメンバーの ID がファイルのどこにも出ない。
            let text = lines.join("\n");
            for other in ids.iter().filter(|id| ***id != folder) {
                assert!(
                    !text.contains(other.as_str()),
                    "{folder}/{name} に {other} が出ている"
                );
            }
            if name == "benchmarks.csv" && lines.len() > 1 {
                assert_eq!(lines.len(), 1 + BENCHMARK_METRICS.len(), "{folder}");
                folders_with_benchmarks.insert(folder.clone());
            }
        }
    }
    // progress に行のあるメンバー全員のフォルダに、本人の比べる値がある。
    let expected: BTreeSet<String> = ids.iter().map(|id| id.to_string()).collect();
    assert_eq!(folders_with_benchmarks, expected);
    assert!(folders_with_benchmarks.len() >= 5);

    // ユニットのフォルダには、as_of にそのユニットに所属する人の行だけが入る。
    for entry in fs::read_dir(views.join("units")).unwrap() {
        let entry = entry.unwrap();
        let unit = entry.file_name().into_string().unwrap();
        let file = entry.path().join("benchmarks.csv");
        if !file.exists() {
            continue;
        }
        for line in &read_csv(&file)[1..] {
            let member_id = fields(line)[1];
            let in_unit: bool = conn
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM ops_unit_memberships
                      WHERE member_id = ?1 AND unit_id = ?2 AND valid_from <= ?3
                        AND (valid_to IS NULL OR valid_to > ?3))",
                    params![member_id, unit, AS_OF],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(in_unit, "{unit} に {member_id} の行がある");
        }
    }
}

// ---------------------------------------------------------------------
// 4. CLI
// ---------------------------------------------------------------------

#[test]
fn cli_の終了コード() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let db_arg = path.to_str().unwrap();
    let out = dir.path().join("out");
    let out_arg = out.to_str().unwrap();

    let (code, stdout, stderr) = run_cli(&[
        "export-pace",
        "--db",
        db_arg,
        "--month",
        MONTH,
        "--as-of",
        AS_OF,
        "--out-dir",
        out_arg,
    ]);
    assert_eq!(code, 0, "{stderr}");
    let conn = db::open(&path).unwrap();
    let members = member_progress(&conn).len();
    let rows = read_csv(&out.join("pace_alerts.csv")).len() - 1;
    let no_target = read_csv(&out.join("pace_alerts.csv"))[1..]
        .iter()
        .filter(|line| fields(line)[8] == "no_target")
        .count();
    assert_eq!(
        stdout,
        format!(
            "rows={rows} behind=4 no_target={no_target} benchmarks={}\n",
            members * BENCHMARK_METRICS.len()
        )
    );

    // 引数の不足は 2。
    let (code, _, _) = run_cli(&["export-pace", "--db", db_arg, "--month", MONTH]);
    assert_eq!(code, 2);
    // 知らない引数は 2。
    let (code, _, _) = run_cli(&[
        "export-pace",
        "--db",
        db_arg,
        "--month",
        MONTH,
        "--as-of",
        AS_OF,
        "--out-dir",
        dir.path().join("out2").to_str().unwrap(),
        "--x",
        "1",
    ]);
    assert_eq!(code, 2);
    // as_of が月の外は 1。
    let (code, _, stderr) = run_cli(&[
        "export-pace",
        "--db",
        db_arg,
        "--month",
        MONTH,
        "--as-of",
        "2027-02-01",
        "--out-dir",
        dir.path().join("out3").to_str().unwrap(),
    ]);
    assert_eq!(code, 1);
    assert!(stderr.contains("month"), "{stderr}");
}

// ---------------------------------------------------------------------
// 5. マイグレーション
// ---------------------------------------------------------------------

#[test]
fn マイグレーションで設定の行が入る() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let conn = db::open(&path).unwrap();
    let value = |key: &str| -> String {
        conn.query_row(
            "SELECT value FROM ops_settings WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .unwrap()
    };
    let eight = BENCHMARK_METRICS.join(",");
    assert_eq!(value("pace.alert_metrics"), eight);
    // RL38 の前は `1`。このテストの DB は今までの作りに戻している（`engaged_db`）。
    // マイグレーションの既定（`0`）は tests_rl38 で確かめる。
    assert_eq!(value("benchmark.enabled"), "1");
    assert_eq!(value("benchmark.metrics"), eight);
    assert_eq!(value("benchmark.min_peers"), "5");
}
