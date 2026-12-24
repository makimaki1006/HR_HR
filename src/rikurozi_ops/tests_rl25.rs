//! RL25 のテスト（商談の役職の内訳と、回の列の数え方の説明）。
//!
//! テストごとに一時ディレクトリの DB を作る。値はすべて架空（取引は「架空取引…」と
//! サンプルの取引、人は `m-001` のようなサンプルの ID）。日付は 2027 年。
//!
//! - DB は RL18 のテストの `engaged_db` と同じ並び（private なので写した）。
//! - `month` = `2027-01`、`as_of` = `2027-01-14`。

use super::{cs, db, derive, ingest, summary_export};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const NOW: &str = "2027-01-14T03:00:00Z";
const MONTH: &str = "2027-01";
const AS_OF: &str = "2027-01-14";

/// `meetings_level.csv` の見出し。
const MEETINGS_LEVEL_HEADER: &str =
    "scope_type,scope_id,meetings_held,decision_maker,non_decision_maker,unknown_level";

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

/// RL14 のテスト A の DB（予実と CS）。RL18 のテストの `engaged_db` と同じ並び。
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

fn open(path: &Path) -> Connection {
    db::open(path).unwrap()
}

/// 商談の出来事を 1 件足す。`source` は `meetings_held` の定義の値（`hubspot`）。
fn add_meeting_event(
    conn: &Connection,
    deal_id: i64,
    member_id: &str,
    day: &str,
    decision_level: Option<&str>,
    source_event_key: &str,
) {
    conn.execute(
        "INSERT INTO ops_funnel_events
           (deal_id, member_id, event_type, occurred_at, occurred_date,
            decision_level, agreed, detail, source, source_event_key)
         VALUES (?1, ?2, 'meeting_held', ?3, ?4, ?5, NULL, NULL, 'hubspot', ?6)",
        params![
            deal_id,
            member_id,
            format!("{day}T02:00:00Z"),
            day,
            decision_level,
            source_event_key
        ],
    )
    .unwrap();
}

/// 同じ日・同じ人（`m-001`・`2027-01-14`）に、区分が `decider`・`approver`・`person`・NULL の
/// 商談を 1 件ずつ足す（集計に使う版 `derive:v1:` のキー）。
fn add_four_levels(conn: &Connection) {
    for (i, level) in [Some("decider"), Some("approver"), Some("person"), None]
        .into_iter()
        .enumerate()
    {
        add_meeting_event(
            conn,
            1,
            "m-001",
            "2027-01-14",
            level,
            &format!("derive:v1:meeting_held:rl25-level-{i}:-"),
        );
    }
}

/// `ops_v_member_daily_meeting_levels` の 1 行（`meetings_held`, `decision_maker`,
/// `non_decision_maker`, `unknown_level`）。
fn levels_row(conn: &Connection, day: &str, member_id: &str) -> Option<(i64, i64, i64, i64)> {
    conn.query_row(
        "SELECT meetings_held, decision_maker, non_decision_maker, unknown_level
           FROM ops_v_member_daily_meeting_levels
          WHERE day = ?1 AND member_id = ?2",
        params![day, member_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )
    .optional()
    .unwrap()
}

/// `ops_v_member_daily_meeting_levels` の全部の行（(業務日, メンバー) → `meetings_held`）。
fn levels_all(conn: &Connection) -> BTreeMap<(String, String), i64> {
    let mut stmt = conn
        .prepare(
            "SELECT day, member_id, meetings_held
               FROM ops_v_member_daily_meeting_levels
              ORDER BY day, member_id",
        )
        .unwrap();
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })
        .unwrap();
    rows.map(|row| {
        let (day, member_id, meetings_held) = row.unwrap();
        ((day, member_id), meetings_held)
    })
    .collect()
}

/// `ops_v_member_daily_metrics` の全部の行（(業務日, メンバー) → `meetings_held`）。
fn daily_metrics_all(conn: &Connection) -> BTreeMap<(String, String), i64> {
    let mut stmt = conn
        .prepare(
            "SELECT day, member_id, meetings_held
               FROM ops_v_member_daily_metrics
              ORDER BY day, member_id",
        )
        .unwrap();
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })
        .unwrap();
    rows.map(|row| {
        let (day, member_id, meetings_held) = row.unwrap();
        ((day, member_id), meetings_held)
    })
    .collect()
}

/// 書き出した CSV を読む（先頭の BOM は取り除く）。
fn read_export(path: &Path) -> String {
    let text = fs::read_to_string(path).unwrap();
    text.strip_prefix('\u{feff}').unwrap_or(&text).to_string()
}

/// `export_summary` を流す。
fn export(path: &Path, out: &Path) -> summary_export::SummaryExport {
    let conn = open(path);
    summary_export::export_summary(&conn, MONTH, AS_OF, out).unwrap()
}

// ---------------------------------------------------------------------
// 1. ビュー: 同じ日・同じ人の 4 件
// ---------------------------------------------------------------------

/// 1. 区分が `decider`・`approver`・`person`・NULL の商談を 1 件ずつ足すと、
///    その行が `meetings_held = 4`・`decision_maker = 2`・`non_decision_maker = 1`・`unknown_level = 1`。
#[test]
fn 同じ日と同じ人の4件が分かれる() {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(&engaged_db(&dir));
    add_four_levels(&conn);

    assert_eq!(levels_row(&conn, "2027-01-14", "m-001"), Some((4, 2, 1, 1)));

    // 足した 4 件以外は変わらない（`engaged_db` の行）。
    assert_eq!(
        levels_row(&conn, "2027-01-08", "m-002"),
        Some((4, 3, 0, 1)),
        "2027-01-08 の m-002（決裁者 2 件・決定者 1 件・役職不明 1 件）"
    );
    assert_eq!(levels_row(&conn, "2027-01-06", "m-003"), Some((1, 0, 0, 1)));
    assert_eq!(levels_row(&conn, "2027-01-14", "m-002"), Some((1, 0, 0, 1)));
    assert_eq!(levels_row(&conn, "2027-01-14", "m-005"), Some((1, 0, 0, 1)));
    assert_eq!(levels_row(&conn, "2027-01-16", "m-002"), Some((1, 0, 0, 1)));
}

// ---------------------------------------------------------------------
// 2. ビュー: 日次指標の meetings_held と同じ
// ---------------------------------------------------------------------

/// 2. どの (業務日, メンバー) でも、ビューの `meetings_held` が `ops_v_member_daily_metrics` の
///    `meetings_held` と同じ。契約種別が `CS-` で始まる取引の商談・別の版の出来事は、どちらにも入らない。
#[test]
fn ビューのmeetings_heldは日次指標と同じ() {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(&engaged_db(&dir));
    add_four_levels(&conn);
    // 契約種別が `CS-` で始まる取引（deal_id = 11 は `CS-継続契約`）の商談。
    add_meeting_event(
        &conn,
        11,
        "m-006",
        "2027-01-14",
        Some("decider"),
        "derive:v1:meeting_held:rl25-cs-1:-",
    );
    // 別の版（`derive:v2:`）で作った出来事。
    add_meeting_event(
        &conn,
        1,
        "m-007",
        "2027-01-14",
        Some("decider"),
        "derive:v2:meeting_held:rl25-v2-1:-",
    );

    // どちらにも入らない（行が無い）。
    assert_eq!(levels_row(&conn, "2027-01-14", "m-006"), None);
    assert_eq!(levels_row(&conn, "2027-01-14", "m-007"), None);

    let levels = levels_all(&conn);
    let daily = daily_metrics_all(&conn);

    // テストの DB の全部の行で比べる（片方にしか行が無い (業務日, メンバー) は 0 として比べる）。
    let mut keys: Vec<(String, String)> = levels.keys().chain(daily.keys()).cloned().collect();
    keys.sort();
    keys.dedup();
    assert!(!keys.is_empty());
    for key in &keys {
        assert_eq!(
            levels.get(key).copied().unwrap_or(0),
            daily.get(key).copied().unwrap_or(0),
            "{key:?}"
        );
    }

    // 見比べる行がある（`engaged_db` の行と、足した 4 件）。
    assert_eq!(
        levels.get(&("2027-01-08".to_string(), "m-002".to_string())),
        Some(&4)
    );
    assert_eq!(
        levels.get(&("2027-01-14".to_string(), "m-001".to_string())),
        Some(&4)
    );
    assert!(
        !levels.contains_key(&("2027-01-13".to_string(), "m-002".to_string())),
        "CS- の取引の商談"
    );
}

// ---------------------------------------------------------------------
// 3. meetings_level.csv
// ---------------------------------------------------------------------

/// 3. `meetings_level.csv` の見出し・行。各行で `meetings_held` = 3 つの和。
///    `meetings_held` が `progress.csv` の同じ範囲の `actual` と同じ。
#[test]
fn meetings_level_csvの内訳が予実と合う() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let out = dir.path().join("out");
    export(&path, &out);

    let level = read_export(&out.join("meetings_level.csv"));
    let lines: Vec<&str> = level.lines().collect();
    assert_eq!(lines[0], MEETINGS_LEVEL_HEADER);
    assert_eq!(
        &lines[1..],
        &[
            "member,m-002,5,3,0,2",
            "member,m-003,1,0,0,1",
            "member,m-005,1,0,0,1",
            "unit,u-fs-1,6,3,0,3",
            "unit,u-fs-2,1,0,0,1",
            "department,fs,7,3,0,4",
        ]
    );

    // 各行で meetings_held = decision_maker + non_decision_maker + unknown_level。
    for line in &lines[1..] {
        let fields: Vec<&str> = line.split(',').collect();
        assert_eq!(fields.len(), 6, "{line}");
        let meetings_held: i64 = fields[2].parse().unwrap();
        let decision_maker: i64 = fields[3].parse().unwrap();
        let non_decision_maker: i64 = fields[4].parse().unwrap();
        let unknown_level: i64 = fields[5].parse().unwrap();
        assert_eq!(
            meetings_held,
            decision_maker + non_decision_maker + unknown_level,
            "{line}"
        );
    }

    // progress.csv の同じ範囲（scope_type, scope_id）の meetings_held の actual と同じ。
    let progress = read_export(&out.join("progress.csv"));
    let mut actuals: BTreeMap<(String, String), i64> = BTreeMap::new();
    for line in progress.lines().skip(1) {
        let fields: Vec<&str> = line.split(',').collect();
        if fields[2] == "meetings_held" {
            actuals.insert(
                (fields[0].to_string(), fields[1].to_string()),
                fields[4].parse().unwrap(),
            );
        }
    }
    for line in &lines[1..] {
        let fields: Vec<&str> = line.split(',').collect();
        let key = (fields[0].to_string(), fields[1].to_string());
        assert_eq!(
            Some(fields[2].parse::<i64>().unwrap()),
            actuals.get(&key).copied(),
            "{line}"
        );
    }

    // 商談が 1 件も無い DB では見出しだけ。
    let empty_dir = tempfile::tempdir().unwrap();
    let empty_path = sample_db(&empty_dir);
    {
        let conn = open(&empty_path);
        conn.execute(
            "DELETE FROM ops_funnel_events WHERE event_type = 'meeting_held'",
            [],
        )
        .unwrap();
    }
    let empty_out = empty_dir.path().join("out");
    export(&empty_path, &empty_out);
    let empty = read_export(&empty_out.join("meetings_level.csv"));
    assert_eq!(
        empty.lines().collect::<Vec<&str>>(),
        vec![MEETINGS_LEVEL_HEADER]
    );
}

// ---------------------------------------------------------------------
// 4. metrics.csv
// ---------------------------------------------------------------------

/// 4. `metrics.csv` が 21 行（見出し + 20）。後ろの 11 行の並びと `source`・`fallback_source`。
#[test]
fn metrics_csvに回数え方の説明が足る() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let out = dir.path().join("out");
    export(&path, &out);

    let metrics = read_export(&out.join("metrics.csv"));
    let lines: Vec<&str> = metrics.lines().collect();
    assert_eq!(lines[0], "metric,label,source,fallback_source,note");
    assert_eq!(
        lines.len(),
        21,
        "見出し + 9 指標 + 9 行（RL25）+ 2 行（RL26）"
    );
    let names: Vec<&str> = lines[1..]
        .iter()
        .map(|line| line.split(',').next().unwrap())
        .collect();
    assert_eq!(
        &names[..9],
        &[
            "calls",
            "connected_calls",
            "contacts",
            "decision_maker_contacts",
            "appointments",
            "meetings_held",
            "yomi",
            "won",
            "lost"
        ]
    );
    assert_eq!(
        &names[9..],
        &[
            "meetings_held.decision_maker",
            "meetings_held.non_decision_maker",
            "meetings_held.unknown_level",
            "batches.deals_total",
            "batches.deals_called",
            "batches.deals_contact_only",
            "batches.appointments",
            "batches.meetings_held",
            "batches.won",
            "batches_old.deals_called",
            "batches_old.deals_called_in_month"
        ]
    );

    // 後ろの 9 行: source は元の指標の版、fallback_source は空。
    let expected_sources = [
        ("meetings_held.decision_maker", "hubspot"),
        ("meetings_held.non_decision_maker", "hubspot"),
        ("meetings_held.unknown_level", "hubspot"),
        ("batches.deals_total", ""),
        ("batches.deals_called", "zoom_phone"),
        ("batches.deals_contact_only", "zoom_phone"),
        ("batches.appointments", "hubspot"),
        ("batches.meetings_held", "hubspot"),
        ("batches.won", "hubspot"),
    ];
    for (line, (metric, source)) in lines[10..].iter().zip(expected_sources) {
        let fields: Vec<&str> = line.split(',').collect();
        assert_eq!(fields.len(), 5, "{line}");
        assert_eq!(fields[0], metric);
        assert_eq!(fields[2], source, "{line}");
        assert_eq!(fields[3], "", "{line}");
    }

    // 設定 metrics.calls_fallback_source が既定の hubspot のとき。
    let calls_fields: Vec<&str> = lines[1].split(',').collect();
    assert_eq!(calls_fields[0], "calls");
    assert_eq!(calls_fields[3], "hubspot");
    let called_fields: Vec<&str> = lines[14].split(',').collect();
    assert_eq!(called_fields[0], "batches.deals_called");
    assert_eq!(called_fields[2], "zoom_phone");
    assert_eq!(called_fields[3], "");

    // 設定を空にしても、batches.deals_called の fallback_source は空のまま。
    let conn = open(&path);
    conn.execute(
        "UPDATE ops_settings SET value = '' WHERE key = 'metrics.calls_fallback_source'",
        [],
    )
    .unwrap();
    drop(conn);
    let out_empty = dir.path().join("out-empty");
    export(&path, &out_empty);
    let metrics = read_export(&out_empty.join("metrics.csv"));
    let lines: Vec<&str> = metrics.lines().collect();
    assert_eq!(lines.len(), 21);
    let calls_fields: Vec<&str> = lines[1].split(',').collect();
    assert_eq!(calls_fields[0], "calls");
    assert_eq!(calls_fields[3], "", "calls の行は設定の値");
    let called_fields: Vec<&str> = lines[14].split(',').collect();
    assert_eq!(called_fields[0], "batches.deals_called");
    assert_eq!(called_fields[2], "zoom_phone");
    assert_eq!(called_fields[3], "", "batches.deals_called は補わない");
}

// ---------------------------------------------------------------------
// 5. BOM と出力先
// ---------------------------------------------------------------------

/// 5. `meetings_level.csv` の先頭が BOM。`out_dir` にファイルがあればエラーで何も足さない。
#[test]
fn meetings_level_csvのbomと出力先の検査() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let out = dir.path().join("out");
    export(&path, &out);

    let bytes = fs::read(out.join("meetings_level.csv")).unwrap();
    assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF]);

    // out_dir にファイルがある（何も足さない）。
    let not_empty = dir.path().join("not-empty");
    fs::create_dir_all(&not_empty).unwrap();
    fs::write(not_empty.join("dummy.txt"), "x").unwrap();
    let conn = open(&path);
    assert!(summary_export::export_summary(&conn, MONTH, AS_OF, &not_empty).is_err());
    let names: Vec<String> = fs::read_dir(&not_empty)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(names, vec!["dummy.txt".to_string()]);
}
