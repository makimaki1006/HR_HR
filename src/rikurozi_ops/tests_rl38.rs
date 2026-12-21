//! RL38 のテスト（1 月の絞り込み: 貼る範囲・比べる値・CS の期限・アポの数え方）。
//!
//! テストごとに一時ディレクトリの DB を作る。サンプルの値はすべて架空
//! （仕様書 `docs/rikurozi_ops/tasks/RL38-jan-scope-narrowing.md`）。
//!
//! - DB は RL35 と同じ: `migrate` → `load_sample` → `ingest_file(rl04.jsonl)` →
//!   `ingest_file(rl05.jsonl)` → `derive_funnel_events(1)` → `cs::sync_engagements`。設定は既定のまま。
//! - `as_of` = `2027-01-14`。

use super::{benchmark_departments, cli, cs, cs_export, db, derive, ingest};
use super::{pace_export, summary_export, views_export};
use rusqlite::{params, Connection};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const NOW: &str = "2027-01-14T03:00:00Z";
const MONTH: &str = "2027-01";
const AS_OF: &str = "2027-01-14";

const BENCHMARKS_HEADER: &str = "scope_type,scope_id,metric,metric_label,actual,department,peer_count,peer_median,peer_top_quartile,gap_to_median,gap_to_top_quartile,note";
const ENGAGEMENTS_BASIC_HEADER: &str = "engagement_id,hubspot_deal_id,received_date,contract_start_date,contract_type,contract_round,support_pattern,member_id,assignment_state,first_assigned_date,days_to_first_assign,kickoff_held_date,meetings_held,applications,interviews,offers,hires,contract_expiration_date";
const NOT_IN_TABLE: &str = "部署分けの表に無いので出さない";
/// `0014` で入れたアポの説明（RL18 のテストと同じ文）。
const APPOINTMENTS_NOTE_0014: &str = "取引がアポのステージに入った日ごとに 1 件（同じ日に何度入っても 1 件。再アポ・再商談も入る）。トークの振り返りのアポ数と同じ数え方。HubSpot の取引の「ステージに入った日」は最後に入った日だけなので、HubSpot の一覧やレポートで数えた数より多くなることがある";
/// `0027` で足したアポの説明。
const APPOINTMENTS_NOTE_0027: &str = "入った回ごとに数える。BPO のアポのステージと FS のアポのステージに別の日に入った取引は、BPO と FS の両方に 1 件ずつ出ることがある（2026-12-21 オーナー決定。同じ日なら 1 件）";

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/rikurozi_ops/fixtures/ingest")
        .join(name)
}

/// RL35 と同じ DB（設定は既定のまま）。
fn engaged_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("ops.db");
    let mut conn = db::open(&path).unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    db::load_sample(&mut conn).unwrap();
    ingest::ingest_file(&mut conn, &fixture("rl04.jsonl"), NOW).unwrap();
    ingest::ingest_file(&mut conn, &fixture("rl05.jsonl"), NOW).unwrap();
    derive::derive_funnel_events(&mut conn, 1).unwrap();
    cs::sync_engagements(&mut conn).unwrap();
    path
}

/// RL35 のテストと同じ: fs に架空のメンバーを 4 人足す（`m-101`〜`m-104`、`u-fs-1` に所属、
/// 2027-01-12 にアポをそれぞれ 1〜4 件）。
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
                params![member_id, format!("rl38-extra-{member_id}-{n}")],
            )
            .unwrap();
        }
    }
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

fn setting(conn: &Connection, key: &str) -> String {
    conn.query_row(
        "SELECT value FROM ops_settings WHERE key = ?1",
        params![key],
        |row| row.get(0),
    )
    .unwrap()
}

/// CSV を読んで行にする（先頭の BOM は取り除く。BOM が無ければ失敗）。
fn read_csv(path: &Path) -> Vec<String> {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert!(bytes.len() >= 3 && bytes[..3] == [0xEF, 0xBB, 0xBF]);
    let text = String::from_utf8(bytes[3..].to_vec()).unwrap();
    text.lines().map(str::to_string).collect()
}

fn fields(line: &str) -> Vec<&str> {
    line.split(',').collect()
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

fn write_text(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
}

/// 部署分けの表を CSV から入れる（成功を確かめる）。
fn import(path: &Path, dir: &Path, text: &str) -> benchmark_departments::DepartmentsImport {
    let file = dir.join("departments.csv");
    write_text(&file, text);
    let mut conn = db::open(path).unwrap();
    benchmark_departments::import_departments(&mut conn, &file, NOW).unwrap()
}

fn table(path: &Path) -> BTreeMap<String, String> {
    let conn = db::open(path).unwrap();
    let mut stmt = conn
        .prepare("SELECT member_id, department FROM ops_benchmark_departments")
        .unwrap();
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .unwrap();
    rows.map(Result::unwrap).collect()
}

/// `benchmarks.csv` を書き出して、(member_id, metric) → 行 にする。
fn benchmarks(path: &Path, out: &Path) -> BTreeMap<(String, String), String> {
    let conn = db::open(path).unwrap();
    pace_export::export_pace(&conn, MONTH, AS_OF, out).unwrap();
    let lines = read_csv(&out.join("benchmarks.csv"));
    assert_eq!(lines[0], BENCHMARKS_HEADER);
    lines[1..]
        .iter()
        .map(|line| {
            let f = fields(line);
            ((f[1].to_string(), f[2].to_string()), line.clone())
        })
        .collect()
}

/// ディレクトリの下のファイル（相対パス → 中身）。
fn tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let rel = path.strip_prefix(root).unwrap().display().to_string();
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    if root.exists() {
        walk(root, root, &mut out);
    }
    out
}

// ---------------------------------------------------------------------
// 1. マイグレーション
// ---------------------------------------------------------------------

#[test]
fn マイグレーションの既定と表() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let conn = db::open(&path).unwrap();
    assert_eq!(setting(&conn, "views.member_folders"), "0");
    assert_eq!(setting(&conn, "benchmark.enabled"), "0");
    assert_eq!(setting(&conn, "benchmark.department_source"), "table");
    assert_eq!(setting(&conn, "cs_export.step_deadlines"), "0");
    let empty: i64 = conn
        .query_row("SELECT COUNT(*) FROM ops_benchmark_departments", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(empty, 0);
}

#[test]
fn 比べる値の既定は手で変えた値を上書きしない() {
    // 0027 の前（0026 まで）を当てた DB で、手で 0 にした行は 0 のまま、0025 の既定（1）は 0 になる。
    for (before, after) in [("1", "0"), ("0", "0")] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ops.db");
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW).unwrap();
        // 0027 を当てる前の状態に戻す: 0027 の記録と、0027 が入れた行・表を消す。
        conn.execute_batch(
            "DELETE FROM ops_schema_migrations WHERE version = '0027_jan_scope_narrowing';
             DELETE FROM ops_settings WHERE key IN
               ('views.member_folders', 'benchmark.department_source', 'cs_export.step_deadlines');
             DROP TABLE ops_benchmark_departments;",
        )
        .unwrap();
        conn.execute(
            "UPDATE ops_settings SET value = ?1 WHERE key = 'benchmark.enabled'",
            params![before],
        )
        .unwrap();
        db::migrate(&mut conn, NOW).unwrap();
        assert_eq!(setting(&conn, "benchmark.enabled"), after, "前は {before}");
    }
}

#[test]
fn アポの説明に入った回ごとに数えることが出る() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let conn = db::open(&path).unwrap();
    let out = dir.path().join("summary");
    summary_export::export_summary(&conn, MONTH, AS_OF, &out).unwrap();
    let metrics = read_csv(&out.join("metrics.csv")).join("\n");
    assert!(metrics.contains(APPOINTMENTS_NOTE_0014), "{metrics}");
    assert!(metrics.contains(APPOINTMENTS_NOTE_0027), "{metrics}");
}

// ---------------------------------------------------------------------
// 2. 比べる値
// ---------------------------------------------------------------------

#[test]
fn 比べる値は既定で見出しだけ() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    add_fs_peers(&path);
    let rows = benchmarks(&path, &dir.path().join("pace"));
    assert!(rows.is_empty());
}

#[test]
fn 表が空なら全部の行が空で注記() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    add_fs_peers(&path);
    set_setting(&path, "benchmark.enabled", "1");
    let rows = benchmarks(&path, &dir.path().join("pace"));
    assert!(!rows.is_empty());
    for line in rows.values() {
        let f = fields(line);
        assert_eq!(f[5], "", "{line}"); // department
        assert_eq!(f[6], "0", "{line}"); // peer_count
        assert_eq!(&f[7..11], &["", "", "", ""], "{line}");
        assert_eq!(f[11], NOT_IN_TABLE, "{line}");
    }
}

#[test]
fn 表の部署で比べる相手が決まる() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    add_fs_peers(&path);
    set_setting(&path, "benchmark.enabled", "1");
    // fs に 5 人（m-002・m-101〜m-104）、bpo に 1 人（m-004）。
    let summary = import(
        &path,
        dir.path(),
        "source,external_id,department\n\
         member,m-101,fs\nmember,m-102,fs\nmember,m-103,fs\nmember,m-104,fs\n\
         hubspot_owner,hs-owner-002,fs\nzoom_phone_user,zp-user-004,bpo\n",
    );
    assert_eq!(summary.members, 6);
    let rows = benchmarks(&path, &dir.path().join("pace"));

    // fs の 5 人のアポ: m-002 は 1 件、m-101〜m-104 は 1〜4 件 → [1,1,2,3,4] の中央 2.0・上位 4 分の 1 3.0。
    let m002 = &rows[&("m-002".to_string(), "appointments".to_string())];
    assert_eq!(
        m002,
        "member,m-002,appointments,アポ数,1,fs,5,2.0,3.0,-1.0,-2.0,"
    );
    let m104 = &rows[&("m-104".to_string(), "appointments".to_string())];
    assert_eq!(
        m104,
        "member,m-104,appointments,アポ数,4,fs,5,2.0,3.0,2.0,1.0,"
    );

    // 表に無い人（組織では fs のユニットにいる m-001・m-003・m-005 など）は空と注記。
    for ((member_id, _), line) in &rows {
        let f = fields(line);
        match member_id.as_str() {
            "m-002" | "m-101" | "m-102" | "m-103" | "m-104" => {
                assert_eq!((f[5], f[6]), ("fs", "5"), "{line}");
            }
            "m-004" => {
                assert_eq!(f[5], "bpo", "{line}");
                assert_eq!(&f[7..11], &["", "", "", ""], "{line}");
            }
            _ => {
                assert_eq!((f[5], f[6], f[11]), ("", "0", NOT_IN_TABLE), "{line}");
            }
        }
    }

    // 組織では fs のユニットにいる m-002 を表で bpo にすると、fs の相手は 4 人になり値が出ない。
    import(
        &path,
        dir.path(),
        "source,external_id,department\n\
         member,m-101,fs\nmember,m-102,fs\nmember,m-103,fs\nmember,m-104,fs\n\
         member,m-002,bpo\n",
    );
    let rows = benchmarks(&path, &dir.path().join("pace2"));
    let m101 = &rows[&("m-101".to_string(), "appointments".to_string())];
    assert_eq!(
        m101,
        "member,m-101,appointments,アポ数,1,fs,4,,,,,比べる相手が 5 人より少ないので出さない"
    );
    let m002 = &rows[&("m-002".to_string(), "appointments".to_string())];
    assert!(
        m002.starts_with("member,m-002,appointments,アポ数,1,bpo,1,,,,,"),
        "{m002}"
    );
}

#[test]
fn 組織に戻すと_rl35_と同じ() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    add_fs_peers(&path);
    set_setting(&path, "benchmark.enabled", "1");
    set_setting(&path, "benchmark.department_source", "org");
    let rows = benchmarks(&path, &dir.path().join("pace"));
    // 組織では m-002 の部署は u-fs-1 の fs。表は空でも値が出る。
    let m002 = &rows[&("m-002".to_string(), "appointments".to_string())];
    let f = fields(m002);
    assert_eq!(f[5], "fs");
    assert!(!f[7].is_empty(), "{m002}");
    assert_ne!(f[11], NOT_IN_TABLE);
}

#[test]
fn 比べる値の部署の設定の誤りはエラーで何も残らない() {
    for value in [None, Some("both")] {
        let dir = tempfile::tempdir().unwrap();
        let path = engaged_db(&dir);
        {
            let conn = db::open(&path).unwrap();
            match value {
                Some(v) => conn
                    .execute(
                        "UPDATE ops_settings SET value = ?1 WHERE key = 'benchmark.department_source'",
                        params![v],
                    )
                    .unwrap(),
                None => conn
                    .execute(
                        "DELETE FROM ops_settings WHERE key = 'benchmark.department_source'",
                        [],
                    )
                    .unwrap(),
            };
        }
        let out = dir.path().join("pace");
        let conn = db::open(&path).unwrap();
        let error = pace_export::export_pace(&conn, MONTH, AS_OF, &out).unwrap_err();
        assert!(
            error.to_string().contains("benchmark.department_source"),
            "{error}"
        );
        assert!(!out.exists());
    }
}

// ---------------------------------------------------------------------
// 3. 部署分けの表の取り込み
// ---------------------------------------------------------------------

#[test]
fn 表の取り込みは結べない行を数えて丸ごと入れ替える() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let summary = import(
        &path,
        dir.path(),
        "\u{feff}source,external_id,department\n\
         member,m-001,fs\n\
         hubspot_owner,hs-owner-004,bpo\n\
         zoom_phone_user,zp-user-002,fs\n\
         hubspot_owner,hs-owner-006,cs\n\
         member,m-001,fs\n\
         member,m-999,fs\n\
         hubspot_owner,hs-owner-999,cs\n\
         \n",
    );
    assert_eq!(
        summary.to_line(),
        "rows=7 members=4 unresolved=2 fs=2 bpo=1 cs=1"
    );
    let expected: BTreeMap<String, String> = [
        ("m-001", "fs"),
        ("m-002", "fs"),
        ("m-004", "bpo"),
        ("m-006", "cs"),
    ]
    .into_iter()
    .map(|(m, d)| (m.to_string(), d.to_string()))
    .collect();
    assert_eq!(table(&path), expected);

    // 2 回目は丸ごと入れ替わる。
    import(
        &path,
        dir.path(),
        "source,external_id,department\nmember,m-007,cs\n",
    );
    let expected: BTreeMap<String, String> = [("m-007".to_string(), "cs".to_string())].into();
    assert_eq!(table(&path), expected);
}

#[test]
fn 表の取り込みの誤りはエラーで表は前のまま() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    import(
        &path,
        dir.path(),
        "source,external_id,department\nmember,m-001,fs\n",
    );
    let before = table(&path);
    for (text, reason) in [
        ("member,external_id,department\nmember,m-002,fs\n", "見出し"),
        (
            "source,external_id,department\nmember,m-002,fs\nhubspot_owner,hs-owner-002,bpo\n",
            "同じ人に違う部署",
        ),
        (
            "source,external_id,department\nmember,m-002,sales\n",
            "department",
        ),
        ("source,external_id,department\ngoogle,x,fs\n", "source"),
        ("source,external_id,department\nmember,,fs\n", "空の欄"),
        ("source,external_id,department\nmember,m-002\n", "欄の数"),
    ] {
        let file = dir.path().join("bad.csv");
        write_text(&file, text);
        let mut conn = db::open(&path).unwrap();
        let error = benchmark_departments::import_departments(&mut conn, &file, NOW).unwrap_err();
        assert!(error.to_string().contains(reason), "{reason}: {error}");
        // 入力の値をエラー文に出さない。
        assert!(!error.to_string().contains("m-002"), "{error}");
        assert_eq!(table(&path), before, "{reason}");
    }
}

#[test]
fn cli_の出力と終了コード() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let db_arg = path.display().to_string();
    let file = dir.path().join("departments.csv");
    write_text(
        &file,
        "source,external_id,department\nmember,m-001,fs\nmember,m-999,cs\n",
    );
    let file_arg = file.display().to_string();

    let (code, out, _) = run_cli(&[
        "benchmark-departments",
        "--db",
        &db_arg,
        "--file",
        &file_arg,
    ]);
    assert_eq!(code, 0);
    assert_eq!(out, "rows=2 members=1 unresolved=1 fs=1 bpo=0 cs=0\n");

    let (code, _, _) = run_cli(&["benchmark-departments", "--db", &db_arg]);
    assert_eq!(code, 2);
    let (code, _, _) = run_cli(&[
        "benchmark-departments",
        "--db",
        &db_arg,
        "--file",
        &file_arg,
        "--unknown",
        "x",
    ]);
    assert_eq!(code, 2);

    write_text(&file, "source,external_id,department\nmember,m-001,xx\n");
    let (code, _, err) = run_cli(&[
        "benchmark-departments",
        "--db",
        &db_arg,
        "--file",
        &file_arg,
    ]);
    assert_eq!(code, 1, "{err}");
}

/// `export-pace` の CLI の出力（1 行）。
fn export_pace_line(path: &Path, out: &Path) -> String {
    let db_arg = path.display().to_string();
    let out_arg = out.display().to_string();
    let (code, stdout, stderr) = run_cli(&[
        "export-pace",
        "--db",
        &db_arg,
        "--month",
        MONTH,
        "--as-of",
        AS_OF,
        "--out-dir",
        &out_arg,
    ]);
    assert_eq!(code, 0, "{stderr}");
    stdout
}

#[test]
fn 書き出しで表に無い人と古い_id_の人の数を出す() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);

    // 比べる値を止めているあいだ（既定）は、表を使わないので数を出さない。
    let line = export_pace_line(&path, &dir.path().join("p0"));
    assert!(!line.contains("not_in_table"), "{line}");

    set_setting(&path, "benchmark.enabled", "1");
    // この月にメンバーの行がある人の数（benchmarks.csv の member_id の種類）。
    let members: BTreeSet<String> = benchmarks(&path, &dir.path().join("p1"))
        .into_keys()
        .map(|(member_id, _)| member_id)
        .collect();
    assert!(members.contains("m-002") && members.len() >= 2);
    let n = members.len();

    // 表が空なら、全員が表に無い。
    let line = export_pace_line(&path, &dir.path().join("p2"));
    assert!(
        line.ends_with(&format!(" not_in_table={n} table_stale=0\n")),
        "{line}"
    );

    // m-002 を表に入れると、表に無い人が 1 人減る。
    import(
        &path,
        dir.path(),
        "source,external_id,department\nhubspot_owner,hs-owner-002,fs\n",
    );
    let line = export_pace_line(&path, &dir.path().join("p3"));
    assert!(
        line.ends_with(&format!(" not_in_table={} table_stale=0\n", n - 1)),
        "{line}"
    );

    // 組織の対応表を入れ直して、m-002 の担当の ID が別の member_id に移ったとき:
    // 表は古い m-002 を指したまま残るので、table_stale が 1 になる。
    {
        let conn = db::open(&path).unwrap();
        conn.execute(
            "INSERT INTO ops_members (member_id, display_name, role, department, cohort, joined_on, left_on)
             VALUES ('m-201', 'サンプル移し先', 'player', 'fs', NULL, NULL, NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE ops_member_identities SET member_id = 'm-201' WHERE member_id = 'm-002'",
            [],
        )
        .unwrap();
    }
    let line = export_pace_line(&path, &dir.path().join("p4"));
    assert!(line.ends_with(" table_stale=1\n"), "{line}");

    // 部署分けの表を流し直すと、新しい ID に結び直して古い人は残らない。
    import(
        &path,
        dir.path(),
        "source,external_id,department\nhubspot_owner,hs-owner-002,fs\n",
    );
    assert_eq!(table(&path).keys().collect::<Vec<_>>(), vec!["m-201"]);
    let line = export_pace_line(&path, &dir.path().join("p5"));
    assert!(line.ends_with(" table_stale=0\n"), "{line}");

    // 組織の部署に戻すと、表を使わないので数を出さない。
    set_setting(&path, "benchmark.department_source", "org");
    let line = export_pace_line(&path, &dir.path().join("p6"));
    assert!(!line.contains("not_in_table"), "{line}");
}

// ---------------------------------------------------------------------
// 4. 見せ分け（メンバーのフォルダ）
// ---------------------------------------------------------------------

/// 書き出し（summary・pace・cs）を 1 つの親の下に作る。
fn export_all(path: &Path, export_dir: &Path) {
    let conn = db::open(path).unwrap();
    summary_export::export_summary(&conn, MONTH, AS_OF, &export_dir.join("summary")).unwrap();
    pace_export::export_pace(&conn, MONTH, AS_OF, &export_dir.join("pace")).unwrap();
    cs_export::export_cs(&conn, AS_OF, &export_dir.join("cs")).unwrap();
}

#[test]
fn 既定ではメンバーのフォルダを作らない() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let export_dir = dir.path().join("export");
    export_all(&path, &export_dir);

    let off = dir.path().join("views-off");
    let result = {
        let conn = db::open(&path).unwrap();
        views_export::export_views(&conn, &export_dir, AS_OF, &off).unwrap()
    };
    assert_eq!(result.members, 0);
    assert!(result.units > 0);
    assert!(!off.join("members").exists());

    set_setting(&path, "views.member_folders", "1");
    let on = dir.path().join("views-on");
    let result_on = {
        let conn = db::open(&path).unwrap();
        views_export::export_views(&conn, &export_dir, AS_OF, &on).unwrap()
    };
    assert!(result_on.members > 0);
    assert!(on.join("members").exists());
    assert_eq!(result_on.units, result.units);

    // all/ と units/ は、メンバーのフォルダを作るときとバイト一致。
    for sub in ["all", "units"] {
        assert_eq!(tree(&off.join(sub)), tree(&on.join(sub)), "{sub}");
    }
    // index.csv はメンバーの行を除いて一致。
    let index_off = read_csv(&off.join("index.csv"));
    let index_on: Vec<String> = read_csv(&on.join("index.csv"))
        .into_iter()
        .filter(|line| !line.starts_with("member,"))
        .collect();
    assert_eq!(index_off, index_on);
    assert!(!index_off.iter().any(|line| line.starts_with("member,")));
}

#[test]
fn メンバーのフォルダの設定の誤りはエラー() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let export_dir = dir.path().join("export");
    export_all(&path, &export_dir);
    set_setting(&path, "views.member_folders", "yes");
    let out = dir.path().join("views");
    let conn = db::open(&path).unwrap();
    let error = views_export::export_views(&conn, &export_dir, AS_OF, &out).unwrap_err();
    assert!(
        error.to_string().contains("views.member_folders"),
        "{error}"
    );
    assert!(!out.exists());
}

// ---------------------------------------------------------------------
// 5. CS の書き出し
// ---------------------------------------------------------------------

#[test]
fn cs_は既定で段の期限を出さない() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);

    let basic = dir.path().join("cs-basic");
    let result = {
        let conn = db::open(&path).unwrap();
        cs_export::export_cs(&conn, AS_OF, &basic).unwrap()
    };
    assert_eq!(result.open_steps, None);
    assert!(!basic.join("cs_steps.csv").exists());
    let basic_lines = read_csv(&basic.join("cs_engagements.csv"));
    assert_eq!(basic_lines[0], ENGAGEMENTS_BASIC_HEADER);
    assert!(basic_lines.len() > 1, "サンプルに CS の案件がある");

    // CLI の出力: 段を数えていないので open_steps は「-」（0 と見せない）。
    let db_arg = path.display().to_string();
    let cli_out = dir.path().join("cs-cli");
    let cli_out_arg = cli_out.display().to_string();
    let (code, stdout, stderr) = run_cli(&[
        "export-cs",
        "--db",
        &db_arg,
        "--as-of",
        AS_OF,
        "--out-dir",
        &cli_out_arg,
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        stdout,
        format!("engagements={} open_steps=-\n", result.engagements)
    );

    set_setting(&path, "cs_export.step_deadlines", "1");
    let full = dir.path().join("cs-full");
    let result_full = {
        let conn = db::open(&path).unwrap();
        cs_export::export_cs(&conn, AS_OF, &full).unwrap()
    };
    assert!(full.join("cs_steps.csv").exists());
    assert_eq!(result_full.engagements, result.engagements);
    let full_lines = read_csv(&full.join("cs_engagements.csv"));
    assert_eq!(full_lines.len(), basic_lines.len());

    // 残す列の値は、RL33 の書き出しの同じ列と同じ。
    let full_header = fields(&full_lines[0]);
    let keep: Vec<usize> = fields(ENGAGEMENTS_BASIC_HEADER)
        .iter()
        .map(|column| full_header.iter().position(|h| h == column).unwrap())
        .collect();
    for (basic_line, full_line) in basic_lines[1..].iter().zip(&full_lines[1..]) {
        let full_fields = fields(full_line);
        let picked: Vec<&str> = keep.iter().map(|i| full_fields[*i]).collect();
        assert_eq!(fields(basic_line), picked);
    }
}

#[test]
fn まとめに期限切れの段の行を出さない() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let export_dir = dir.path().join("export");
    export_all(&path, &export_dir);
    let views = dir.path().join("views");
    {
        let conn = db::open(&path).unwrap();
        views_export::export_views(&conn, &export_dir, AS_OF, &views).unwrap();
    }
    let overview = read_csv(&views.join("all/overview.csv"));
    let cs_items: Vec<&str> = overview
        .iter()
        .filter(|line| line.starts_with("cs_engagements,") || line.starts_with("cs_steps,"))
        .map(|line| fields(line)[1])
        .collect();
    assert_eq!(cs_items, vec!["engagements", "unassigned"]);

    // 段の期限を出す設定なら、期限切れの行と段の節が出る（RL37 のまま）。
    set_setting(&path, "cs_export.step_deadlines", "1");
    let export_full = dir.path().join("export-full");
    export_all(&path, &export_full);
    let views_full = dir.path().join("views-full");
    {
        let conn = db::open(&path).unwrap();
        views_export::export_views(&conn, &export_full, AS_OF, &views_full).unwrap();
    }
    let overview = read_csv(&views_full.join("all/overview.csv"));
    let cs_items: Vec<&str> = overview
        .iter()
        .filter(|line| line.starts_with("cs_engagements,") || line.starts_with("cs_steps,"))
        .map(|line| fields(line)[1])
        .collect();
    assert_eq!(
        cs_items,
        vec![
            "engagements",
            "unassigned",
            "with_overdue_steps",
            "open_steps",
            "overdue_steps"
        ]
    );
}

#[test]
fn cs_の段の期限の設定の誤りはエラー() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    set_setting(&path, "cs_export.step_deadlines", "2");
    let out = dir.path().join("cs");
    let conn = db::open(&path).unwrap();
    let error = cs_export::export_cs(&conn, AS_OF, &out).unwrap_err();
    assert!(
        error.to_string().contains("cs_export.step_deadlines"),
        "{error}"
    );
    assert!(!out.exists());
}
