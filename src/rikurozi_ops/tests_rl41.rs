//! RL41 のテスト（CS の応募〜採用の数の取り込み・定期 MTG を定期1〜11 まとめて数える）。
//!
//! テストごとに一時ディレクトリの DB を作る。値はすべて架空（取引はサンプルの取引、日付は 2027 年）。
//! 仕様: `docs/rikurozi_ops/tasks/RL41-cs-results-and-regular-meetings.md`

use super::{cs, cs_export, cs_meetings, db, derive, hubspot_export, ingest};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

const NOW_RL04: &str = "2027-01-14T03:00:00Z";
const NOW_RL05: &str = "2027-01-14T03:10:00Z";
const NOW_RL06: &str = "2027-02-18T01:00:00Z";

/// 定期1〜定期11 のステージ（リクロジ_納品管理）。
const REGULAR_STAGES: [&str; 11] = [
    "52016156",
    "121846961",
    "164378752",
    "164378755",
    "164378758",
    "1177549843",
    "1177549844",
    "1177549845",
    "1177549846",
    "1177549847",
    "1177549848",
];

/// MTG として数えないステージ（求人出稿完了・継続MTG前_壁打ち済・継続_定期実施前（早巻き））。
/// ヨミ 4 段は RL42（0033）で継続 MTG のステージに入った。
const NOT_MEETING_STAGES: [&str; 3] = ["52016155", "164378760", "1281184160"];

/// ヨミ 4 段（RL42 で継続 MTG のステージに足した）。
const YOMI_STAGES: [&str; 4] = ["1216616080", "1216616081", "1216616082", "1216616083"];

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/rikurozi_ops/fixtures/ingest")
        .join(name)
}

/// migrate → サンプル → RL04・RL05・RL06 の取り込み → 出来事 → CS の案件（MTG はまだ作らない）。
fn engaged_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("ops.db");
    let mut conn = db::open(&path).unwrap();
    db::migrate(&mut conn, NOW_RL04).unwrap();
    db::load_sample(&mut conn).unwrap();
    ingest::ingest_file(&mut conn, &fixture("rl04.jsonl"), NOW_RL04).unwrap();
    ingest::ingest_file(&mut conn, &fixture("rl05.jsonl"), NOW_RL05).unwrap();
    derive::derive_funnel_events(&mut conn, 1).unwrap();
    assert_eq!(cs::sync_engagements(&mut conn).unwrap(), 6);
    ingest::ingest_file(&mut conn, &fixture("rl06.jsonl"), NOW_RL06).unwrap();
    path
}

fn deal_id_of(conn: &Connection, hubspot_deal_id: &str) -> i64 {
    conn.query_row(
        "SELECT deal_id FROM ops_deals WHERE hubspot_deal_id = ?1",
        params![hubspot_deal_id],
        |row| row.get(0),
    )
    .unwrap()
}

/// ステージの記録を 1 件足す（リクロジ_納品管理）。
fn add_stage(conn: &Connection, deal_id: i64, stage: &str, entered_at: &str) {
    conn.execute(
        "INSERT INTO ops_deal_stage_history (deal_id, pipeline, stage, entered_at, entered_date)
         VALUES (?1, '21596025', ?2, ?3, substr(?3, 1, 10))",
        params![deal_id, stage, entered_at],
    )
    .unwrap();
}

/// 取引ごとの MTG の数（種類・回の番号つき）。
fn meetings_of(conn: &Connection, deal_id: i64) -> Vec<(String, Option<i64>, String)> {
    let mut stmt = conn
        .prepare(
            "SELECT m.kind, m.seq, m.held_date FROM ops_cs_meetings m
               JOIN ops_cs_engagements e ON e.engagement_id = m.engagement_id
              WHERE e.deal_id = ?1
              ORDER BY m.held_date, m.cs_meeting_id",
        )
        .unwrap();
    stmt.query_map(params![deal_id], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })
    .unwrap()
    .map(|row| row.unwrap())
    .collect()
}

/// BOM を外して行に分ける（1 行目は見出し）。
fn lines(path: &Path) -> Vec<String> {
    let bytes = fs::read(path).unwrap();
    assert!(bytes.starts_with(&[0xEF, 0xBB, 0xBF]), "先頭が BOM でない");
    String::from_utf8(bytes[3..].to_vec())
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

fn column(header: &str, line: &str, name: &str) -> String {
    let index = header.split(',').position(|h| h == name).unwrap();
    line.split(',').nth(index).unwrap().to_string()
}

// ---------------------------------------------------------------------
// 1. 定期 MTG のステージの対応
// ---------------------------------------------------------------------

/// 1. 対応表: 初回MTG = 運用MTG実施済、定期MTG = 定期1〜11（回の番号なし）、継続MTG = 継続MTG
///    （RL42 でヨミ 4 段も継続 MTG）。求人出稿完了・継続MTG前_壁打ち済・早巻きは入っていない。
#[test]
fn 対応表は初回と定期1から11と継続の3つ() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ops.db");
    let mut conn = db::open(&path).unwrap();
    db::migrate(&mut conn, NOW_RL04).unwrap();

    let mut stmt = conn
        .prepare("SELECT stage, kind, seq FROM ops_cs_meeting_stage_map ORDER BY kind, stage")
        .unwrap();
    let rows: Vec<(String, String, Option<i64>)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();

    let mut expected: Vec<(String, String, Option<i64>)> = vec![
        ("52016154".to_string(), "kickoff".to_string(), None),
        ("52016157".to_string(), "renewal".to_string(), None),
    ];
    for stage in REGULAR_STAGES {
        expected.push((stage.to_string(), "regular".to_string(), None));
    }
    for stage in YOMI_STAGES {
        expected.push((stage.to_string(), "renewal".to_string(), None));
    }
    expected.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));
    assert_eq!(rows, expected);
    for stage in NOT_MEETING_STAGES {
        assert!(!rows.iter().any(|row| row.0 == stage), "{stage}");
    }
}

/// 2. 定期3・定期6・定期11 に入った記録も定期 MTG になり、回の番号は付かない。
///    MTG として数えないステージの記録からは作らない。2 度流しても増えない。
#[test]
fn 定期3以降も定期mtgとして数え回で分けない() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let deal = deal_id_of(&conn, "r5-d-1");
    add_stage(&conn, deal, "164378752", "2027-03-17T05:00:00Z"); // 定期3
    add_stage(&conn, deal, "1177549843", "2027-06-16T05:00:00Z"); // 定期6
    add_stage(&conn, deal, "1177549848", "2027-11-17T05:00:00Z"); // 定期11
    add_stage(&conn, deal, "52016155", "2027-01-25T05:00:00Z"); // 求人出稿完了
    add_stage(&conn, deal, "164378760", "2027-12-01T05:00:00Z"); // 継続MTG前_壁打ち済
    add_stage(&conn, deal, "1281184160", "2027-12-10T05:00:00Z"); // 早巻き（ヨミは RL42 で継続 MTG）

    let first = cs_meetings::sync_meetings(&mut conn).unwrap();
    // rl06 の記録（初回 2 件・定期1 1 件）と、足した定期 3 件。
    assert_eq!(first.created, 6);
    assert_eq!(
        cs_meetings::sync_meetings(&mut conn).unwrap(),
        cs_meetings::SyncMeetingsSummary {
            created: 0,
            filled: 0
        }
    );

    let rows = meetings_of(&conn, deal);
    let regular: Vec<&str> = rows
        .iter()
        .filter(|row| row.0 == "regular")
        .map(|row| row.2.as_str())
        .collect();
    assert_eq!(
        regular,
        ["2027-02-17", "2027-03-17", "2027-06-16", "2027-11-17"]
    );
    assert!(rows.iter().all(|row| row.1.is_none()), "{rows:?}");
    assert!(!rows
        .iter()
        .any(|row| row.2 == "2027-01-25" || row.2 == "2027-12-01" || row.2 == "2027-12-10"));
}

/// 3. 人が入れた定期 MTG の予定は、回の番号が違っても定期のステージの記録で実施になる。
#[test]
fn 定期の予定は回の番号によらず実施の記録とつながる() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let deal = deal_id_of(&conn, "r5-d-1");
    let engagement_id: i64 = conn
        .query_row(
            "SELECT engagement_id FROM ops_cs_engagements WHERE deal_id = ?1",
            params![deal],
            |row| row.get(0),
        )
        .unwrap();
    // 予定は回の番号 5 で入れ、記録は定期1（rl06 の 02-17）。
    let planned = cs_meetings::add_meeting(
        &mut conn,
        engagement_id,
        "regular",
        Some(5),
        "2027-02-17T04:00:00Z",
        "manual:rl41-1",
    )
    .unwrap();
    let summary = cs_meetings::sync_meetings(&mut conn).unwrap();
    assert_eq!(summary.filled, 1);
    let held: Option<String> = conn
        .query_row(
            "SELECT held_date FROM ops_cs_meetings WHERE cs_meeting_id = ?1",
            params![planned],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(held.as_deref(), Some("2027-02-17"));
    let regular_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM ops_cs_meetings m
               JOIN ops_cs_engagements e ON e.engagement_id = m.engagement_id
              WHERE e.deal_id = ?1 AND m.kind = 'regular'",
            params![deal],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(regular_count, 1);
}

/// 4. 前からある DB（0030 まで当てて MTG を作った後）に 0031 を当てると、ステージの記録から作った
///    定期 MTG の回の番号が消え、人の予定の回の番号は残る。
#[test]
fn 前からある定期mtgの回の番号を外す() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();
    // 0031 より前の形に戻す（定期1 = 回 1）。
    conn.execute(
        "UPDATE ops_cs_meeting_stage_map SET seq = 1 WHERE stage = '52016156'",
        [],
    )
    .unwrap();
    cs_meetings::sync_meetings(&mut conn).unwrap();
    let engagement_id: i64 = conn
        .query_row(
            "SELECT engagement_id FROM ops_cs_engagements e JOIN ops_deals d ON d.deal_id = e.deal_id
              WHERE d.hubspot_deal_id = 'r5-d-1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    cs_meetings::add_meeting(
        &mut conn,
        engagement_id,
        "regular",
        Some(2),
        "2027-03-17T05:00:00Z",
        "manual:rl41-2",
    )
    .unwrap();
    conn.execute_batch(include_str!("migrations/0031_cs_regular_meetings.sql"))
        .unwrap();
    // 当て直したあとにもう一度流しても、記録のキーで止まって増えない。
    assert_eq!(
        cs_meetings::sync_meetings(&mut conn).unwrap(),
        cs_meetings::SyncMeetingsSummary {
            created: 0,
            filled: 0
        }
    );
    let mut stmt = conn
        .prepare("SELECT source, seq FROM ops_cs_meetings WHERE kind = 'regular' ORDER BY source")
        .unwrap();
    let rows: Vec<(String, Option<i64>)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(
        rows,
        vec![
            ("hubspot".to_string(), None),
            ("manual".to_string(), Some(2))
        ]
    );
}

// ---------------------------------------------------------------------
// 2. 応募〜採用の数の取り込み
// ---------------------------------------------------------------------

/// 5. 受け渡しの取引に 4 項目と変更履歴があれば、変換と取り込みを通って
///    `ops_deal_properties`・`ops_deal_property_history` に入る。
#[test]
fn 応募から採用の数と履歴が取り込まれる() {
    let dir = tempfile::tempdir().unwrap();
    let handoff = dir.path().join("hubspot");
    fs::create_dir_all(&handoff).unwrap();
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/rikurozi_ops/fixtures/hubspot_export");
    for entry in fs::read_dir(&source).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), handoff.join(entry.file_name())).unwrap();
    }
    let batch_path = handoff.join("deals-batch-0001.json");
    let mut batch: Value = serde_json::from_slice(&fs::read(&batch_path).unwrap()).unwrap();
    assert_eq!(batch["results"][0]["id"], Value::String("101".to_string()));
    {
        let deal = &mut batch["results"][0];
        let properties = deal["properties"].as_object_mut().unwrap();
        properties.insert("oubo".to_string(), json!("12"));
        properties.insert("mensetu".to_string(), json!("5"));
        properties.insert("naite".to_string(), json!(""));
        properties.insert("syoudaku".to_string(), json!("1"));
        let history = deal["propertiesWithHistory"].as_object_mut().unwrap();
        history.insert(
            "oubo".to_string(),
            json!([
                {"value": "12", "timestamp": "2027-02-01T00:00:00.000Z"},
                {"value": "7", "timestamp": "2027-01-15T00:00:00.000Z"}
            ]),
        );
        history.insert(
            "syoudaku".to_string(),
            json!([{"value": "1", "timestamp": "2027-02-01T00:00:00.000Z"}]),
        );
    }
    fs::write(&batch_path, batch.to_string()).unwrap();

    let mut buffer = Vec::new();
    hubspot_export::export_dir(&handoff, &mut buffer).unwrap();
    let text = String::from_utf8(buffer.clone()).unwrap();
    let rows: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect();
    let deal = rows
        .iter()
        .find(|row| row["object_type"] == "deal" && row["external_id"] == "101")
        .unwrap();
    assert_eq!(deal["data"]["properties"]["oubo"], "12");
    assert_eq!(deal["data"]["properties"]["naite"], Value::Null);
    let history = rows
        .iter()
        .find(|row| row["object_type"] == "deal_history" && row["external_id"] == "101")
        .unwrap();
    assert_eq!(
        history["data"]["properties"]["oubo"],
        json!([
            {"value": "7", "at": "2027-01-15T00:00:00.000Z"},
            {"value": "12", "at": "2027-02-01T00:00:00.000Z"}
        ])
    );

    let file = dir.path().join("rl41.jsonl");
    fs::write(&file, &buffer).unwrap();
    let mut conn = db::open(&dir.path().join("ops.db")).unwrap();
    db::migrate(&mut conn, NOW_RL04).unwrap();
    ingest::ingest_file(&mut conn, &file, NOW_RL04).unwrap();
    let deal_id = deal_id_of(&conn, "101");

    let mut stmt = conn
        .prepare(
            "SELECT name, value FROM ops_deal_properties
              WHERE deal_id = ?1 AND name IN ('oubo', 'mensetu', 'naite', 'syoudaku')
              ORDER BY name",
        )
        .unwrap();
    let properties: Vec<(String, Option<String>)> = stmt
        .query_map(params![deal_id], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(
        properties,
        vec![
            ("mensetu".to_string(), Some("5".to_string())),
            ("naite".to_string(), None),
            ("oubo".to_string(), Some("12".to_string())),
            ("syoudaku".to_string(), Some("1".to_string())),
        ]
    );

    let mut stmt = conn
        .prepare(
            "SELECT name, value, changed_at FROM ops_deal_property_history
              WHERE deal_id = ?1 AND name IN ('oubo', 'mensetu', 'naite', 'syoudaku')
              ORDER BY name, changed_at",
        )
        .unwrap();
    let history: Vec<(String, Option<String>, String)> = stmt
        .query_map(params![deal_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(
        history,
        vec![
            (
                "oubo".to_string(),
                Some("7".to_string()),
                "2027-01-15T00:00:00Z".to_string()
            ),
            (
                "oubo".to_string(),
                Some("12".to_string()),
                "2027-02-01T00:00:00Z".to_string()
            ),
            (
                "syoudaku".to_string(),
                Some("1".to_string()),
                "2027-02-01T00:00:00Z".to_string()
            ),
        ]
    );
}

// ---------------------------------------------------------------------
// 3. CS の書き出し
// ---------------------------------------------------------------------

/// 6. 書き出す文字: 整数はそのまま（`3.0` は `3`）、整数でない数はそのまま、読めない・負・空は空。
#[test]
fn 応募の数の書き出す文字() {
    assert_eq!(cs_export::result_count(Some("12")), "12");
    assert_eq!(cs_export::result_count(Some(" 3.0 ")), "3");
    assert_eq!(cs_export::result_count(Some("0")), "0");
    assert_eq!(cs_export::result_count(Some("2.5")), "2.5");
    assert_eq!(cs_export::result_count(Some("-1")), "");
    assert_eq!(cs_export::result_count(Some("abc")), "");
    assert_eq!(cs_export::result_count(Some("")), "");
    assert_eq!(cs_export::result_count(Some("NaN")), "");
    assert_eq!(cs_export::result_count(Some("inf")), "");
    assert_eq!(cs_export::result_count(None), "");
}

/// 7. `cs_engagements.csv` の末尾 4 列に取引の項目の今の値が出る（無い取引は空）。
#[test]
fn cs_の一覧に応募から採用の数が出る() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    {
        let mut conn = db::open(&path).unwrap();
        cs_meetings::sync_meetings(&mut conn).unwrap();
        let deal = deal_id_of(&conn, "r5-d-1");
        for (name, value) in [
            ("oubo", "20"),
            ("mensetu", "8.0"),
            ("naite", "x"),
            ("syoudaku", "2"),
        ] {
            conn.execute(
                "INSERT INTO ops_deal_properties (deal_id, name, value) VALUES (?1, ?2, ?3)",
                params![deal, name, value],
            )
            .unwrap();
        }
    }
    let out = dir.path().join("out");
    {
        let conn = db::open(&path).unwrap();
        cs_export::export_cs(&conn, "2027-01-20", &out).unwrap();
    }
    let rows = lines(&out.join("cs_engagements.csv"));
    let header = rows[0].clone();
    assert_eq!(header, cs_export::ENGAGEMENTS_BASIC_HEADER);
    assert!(header.contains(",applications,interviews,offers,hires"));
    let target = rows
        .iter()
        .find(|line| line.split(',').nth(1) == Some("r5-d-1"))
        .unwrap();
    assert_eq!(column(&header, target, "applications"), "20");
    assert_eq!(column(&header, target, "interviews"), "8");
    assert_eq!(column(&header, target, "offers"), "");
    assert_eq!(column(&header, target, "hires"), "2");
    let other = rows
        .iter()
        .find(|line| line.split(',').nth(1) == Some("r4-d-1"))
        .unwrap();
    for name in ["applications", "interviews", "offers", "hires"] {
        assert_eq!(column(&header, other, name), "", "{name}");
    }
}

/// 8. JSON の整数でない数（`2.5`）を直接取り込んでも取引ごと止まらず、文字で入る。
///    ほかの項目（`number_of_sales`）の検査は変わらない。
#[test]
fn 整数でない数でも取引ごと止まらない() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("rl41-float.jsonl");
    let line = json!({
        "source": "hubspot",
        "object_type": "deal",
        "external_id": "rl41-d-1",
        "source_updated_at": "2027-01-13T00:00:00Z",
        "data": {
            "name": "架空取引RL41",
            "pipeline": "21596025",
            "stage": "52016156",
            "created_at": "2027-01-04T00:00:00Z",
            "owner_id": null,
            "properties": {"oubo": 2.5, "syoudaku": 1}
        }
    });
    fs::write(&file, format!("{line}\n")).unwrap();
    let mut conn = db::open(&dir.path().join("ops.db")).unwrap();
    db::migrate(&mut conn, NOW_RL04).unwrap();
    ingest::ingest_file(&mut conn, &file, NOW_RL04).unwrap();
    let deal_id = deal_id_of(&conn, "rl41-d-1");
    let mut stmt = conn
        .prepare(
            "SELECT name, value FROM ops_deal_properties WHERE deal_id = ?1
              AND name IN ('oubo', 'syoudaku') ORDER BY name",
        )
        .unwrap();
    let rows: Vec<(String, Option<String>)> = stmt
        .query_map(params![deal_id], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(
        rows,
        vec![
            ("oubo".to_string(), Some("2.5".to_string())),
            ("syoudaku".to_string(), Some("1".to_string())),
        ]
    );
}
