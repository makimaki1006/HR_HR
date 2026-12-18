//! RL06a のテスト（人が MTG を「実施した」と付ける）。
//!
//! テストごとに一時ディレクトリの DB を作る
//! （`migrate` → `load_sample` → `ingest_file(rl04.jsonl)` → `ingest_file(rl05.jsonl)`
//!   → `derive_funnel_events(1)` → `sync_engagements` → `ingest_file(rl06.jsonl)`）。
//! サンプルの値はすべて架空（仕様書の `fixtures/ingest/rl06.jsonl`）。

use super::{cli, cs, cs_meetings, db, derive, ingest};
use rusqlite::types::Value;
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};

/// `ingest`（rl04.jsonl）に渡す `now`。
const NOW_RL04: &str = "2027-01-14T03:00:00Z";
/// `ingest`（rl05.jsonl）に渡す `now`。
const NOW_RL05: &str = "2027-01-14T03:10:00Z";
/// `ingest`（rl06.jsonl）に渡す `now`。
const NOW_RL06: &str = "2027-02-18T01:00:00Z";
/// 人が実施を付けるときの `now`。
const NOW: &str = "2027-02-18T01:00:00Z";

// ---------------------------------------------------------------------
// 道具（tests_rl06.rs と同じ手順）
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
        db::migrate(&mut conn, NOW_RL04).unwrap();
        db::load_sample(&mut conn).unwrap();
    }
    path
}

/// さらに ingest（rl04.jsonl → rl05.jsonl）→ derive_funnel_events(1) → sync_engagements まで。
fn engaged_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = sample_db(dir);
    {
        let mut conn = db::open(&path).unwrap();
        ingest::ingest_file(&mut conn, &fixture("rl04.jsonl"), NOW_RL04).unwrap();
        ingest::ingest_file(&mut conn, &fixture("rl05.jsonl"), NOW_RL05).unwrap();
        derive::derive_funnel_events(&mut conn, 1).unwrap();
        assert_eq!(cs::sync_engagements(&mut conn).unwrap(), 6);
    }
    path
}

/// さらに ingest（rl06.jsonl）まで（`sync_meetings` はまだ）。
fn ingested_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = engaged_db(dir);
    {
        let mut conn = db::open(&path).unwrap();
        ingest::ingest_file(&mut conn, &fixture("rl06.jsonl"), NOW_RL06).unwrap();
    }
    path
}

/// さらに `sync_meetings` まで。
fn meetings_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = ingested_db(dir);
    {
        let mut conn = db::open(&path).unwrap();
        assert_eq!(
            cs_meetings::sync_meetings(&mut conn).unwrap(),
            cs_meetings::SyncMeetingsSummary {
                created: 3,
                filled: 0
            }
        );
    }
    path
}

/// 結果を行ごとに文字列にして返す（NULL は空文字）。
fn rows(conn: &Connection, sql: &str) -> Vec<Vec<String>> {
    let mut stmt = conn.prepare(sql).unwrap();
    let column_count = stmt.column_count();
    let mut query = stmt.query(rusqlite::params![]).unwrap();
    let mut out = Vec::new();
    while let Some(row) = query.next().unwrap() {
        let mut values = Vec::with_capacity(column_count);
        for i in 0..column_count {
            let value: Value = row.get(i).unwrap();
            values.push(match value {
                Value::Null => String::new(),
                Value::Integer(n) => n.to_string(),
                Value::Real(f) => f.to_string(),
                Value::Text(t) => t,
                Value::Blob(_) => "<blob>".to_string(),
            });
        }
        out.push(values);
    }
    out
}

fn query(path: &Path, sql: &str) -> Vec<Vec<String>> {
    let conn = db::open(path).unwrap();
    rows(&conn, sql)
}

fn count(path: &Path, sql: &str) -> i64 {
    let conn = db::open(path).unwrap();
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn to_strings(rows: &[Vec<&str>]) -> Vec<Vec<String>> {
    rows.iter()
        .map(|row| row.iter().map(|s| s.to_string()).collect())
        .collect()
}

/// 1 行分の期待値。
fn row(values: &[&str]) -> Vec<String> {
    values.iter().map(|s| s.to_string()).collect()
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

/// 取引（HubSpot の ID）から案件の ID を引く。
fn engagement_id_of(path: &Path, hubspot_deal_id: &str) -> i64 {
    let conn = db::open(path).unwrap();
    conn.query_row(
        "SELECT e.engagement_id
           FROM ops_cs_engagements e
           JOIN ops_deals d ON d.deal_id = e.deal_id
          WHERE d.hubspot_deal_id = ?1",
        params![hubspot_deal_id],
        |row| row.get(0),
    )
    .unwrap()
}

/// 取引（HubSpot の ID）・種類・回から MTG の ID を引く。
fn meeting_id_of(path: &Path, hubspot_deal_id: &str, kind: &str, seq: Option<i64>) -> i64 {
    let conn = db::open(path).unwrap();
    conn.query_row(
        "SELECT m.cs_meeting_id
           FROM ops_cs_meetings m
           JOIN ops_cs_engagements e ON e.engagement_id = m.engagement_id
           JOIN ops_deals d ON d.deal_id = e.deal_id
          WHERE d.hubspot_deal_id = ?1 AND m.kind = ?2 AND m.seq IS ?3",
        params![hubspot_deal_id, kind, seq],
        |row| row.get(0),
    )
    .unwrap()
}

/// MTG の一覧（取引の HubSpot の ID つき。取引・種類・回の順）。
fn meetings(path: &Path) -> Vec<Vec<String>> {
    query(
        path,
        "SELECT d.hubspot_deal_id, m.kind, m.seq, m.scheduled_at, m.held_at, m.held_date,
                m.source, m.source_key, m.held_source_key
           FROM ops_cs_meetings m
           JOIN ops_cs_engagements e ON e.engagement_id = m.engagement_id
           JOIN ops_deals d ON d.deal_id = e.deal_id
          ORDER BY d.hubspot_deal_id, m.kind, m.seq",
    )
}

/// MTG 1 行（予定・実施・由来）。
fn meeting_row(path: &Path, cs_meeting_id: i64) -> Vec<String> {
    query(
        path,
        &format!(
            "SELECT scheduled_at, held_at, held_date, source, source_key, held_source_key
               FROM ops_cs_meetings WHERE cs_meeting_id = {cs_meeting_id}"
        ),
    )
    .into_iter()
    .next()
    .unwrap()
}

/// 人が付けた実施の記録（MTG・付けた人・実施の時刻・付けた時刻）。
fn held_marks(path: &Path) -> Vec<Vec<String>> {
    query(
        path,
        "SELECT cs_meeting_id, member_id, held_at, marked_at
           FROM ops_cs_meeting_held_marks ORDER BY cs_meeting_id",
    )
}

/// `mark_meeting_held` がエラーのときの文言。
fn error_text(result: anyhow::Result<String>) -> String {
    result.unwrap_err().to_string()
}

// ---------------------------------------------------------------------
// 人が実施を付ける
// ---------------------------------------------------------------------

#[test]
fn 付けたあとの同期は同じ行を使う() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let engagement_id = engagement_id_of(&path, "r4-d-1");

    let cs_meeting_id = cs_meetings::add_meeting(
        &mut conn,
        engagement_id,
        "kickoff",
        None,
        "2027-01-18T00:00:00Z",
        "manual:r4-1:kickoff",
    )
    .unwrap();
    assert_eq!(
        cs_meetings::mark_meeting_held(
            &mut conn,
            cs_meeting_id,
            "2027-01-18T05:00:00Z",
            "m-006",
            NOW
        )
        .unwrap(),
        "2027-01-18"
    );

    // 付けた行: held_at・held_date は人が入れた値、held_source_key は NULL、source は manual のまま。
    assert_eq!(
        meeting_row(&path, cs_meeting_id),
        row(&[
            "2027-01-18T00:00:00Z",
            "2027-01-18T05:00:00Z",
            "2027-01-18",
            "manual",
            "manual:r4-1:kickoff",
            ""
        ])
    );
    assert_eq!(
        held_marks(&path),
        vec![vec![
            cs_meeting_id.to_string(),
            "m-006".to_string(),
            "2027-01-18T05:00:00Z".to_string(),
            NOW.to_string()
        ]]
    );

    // 後からステージの記録が来ても、同じ行に記録のキーだけを入れる。
    assert_eq!(
        cs_meetings::sync_meetings(&mut conn).unwrap(),
        cs_meetings::SyncMeetingsSummary {
            created: 2,
            filled: 1
        }
    );
    assert_eq!(
        query(
            &path,
            "SELECT m.held_at, m.held_date, m.held_source_key
               FROM ops_cs_meetings m
               JOIN ops_cs_engagements e ON e.engagement_id = m.engagement_id
               JOIN ops_deals d ON d.deal_id = e.deal_id
              WHERE d.hubspot_deal_id = 'r4-d-1'"
        ),
        to_strings(&[vec![
            "2027-01-18T05:00:00Z",
            "2027-01-18",
            "stage:r4-d-1:52016154:2027-01-19T01:00:00Z"
        ]])
    );
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_cs_meetings"), 3);

    // もう一度呼んでも 0・0。
    assert_eq!(
        cs_meetings::sync_meetings(&mut conn).unwrap(),
        cs_meetings::SyncMeetingsSummary {
            created: 0,
            filled: 0
        }
    );
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_cs_meetings"), 3);
}

#[test]
fn 人が付けた行を予定の行より先に使う() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let engagement_id = engagement_id_of(&path, "r4-d-1");

    let meeting_a = cs_meetings::add_meeting(
        &mut conn,
        engagement_id,
        "kickoff",
        None,
        "2027-01-10T00:00:00Z",
        "manual:a",
    )
    .unwrap();
    let meeting_b = cs_meetings::add_meeting(
        &mut conn,
        engagement_id,
        "kickoff",
        None,
        "2027-01-15T00:00:00Z",
        "manual:b",
    )
    .unwrap();
    assert_eq!(
        cs_meetings::mark_meeting_held(&mut conn, meeting_b, "2027-01-15T03:00:00Z", "m-006", NOW)
            .unwrap(),
        "2027-01-15"
    );

    // 予定が先（scheduled_at が早い）にあっても、人が付けた行に記録のキーが入る。
    assert_eq!(
        cs_meetings::sync_meetings(&mut conn).unwrap(),
        cs_meetings::SyncMeetingsSummary {
            created: 2,
            filled: 1
        }
    );
    assert_eq!(
        meeting_row(&path, meeting_b),
        row(&[
            "2027-01-15T00:00:00Z",
            "2027-01-15T03:00:00Z",
            "2027-01-15",
            "manual",
            "manual:b",
            "stage:r4-d-1:52016154:2027-01-19T01:00:00Z"
        ])
    );
    // 予定のままの行は実施が入らない。
    assert_eq!(
        meeting_row(&path, meeting_a),
        row(&["2027-01-10T00:00:00Z", "", "", "manual", "manual:a", ""])
    );
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_cs_meetings"), 4);
}

#[test]
fn エラーは何も変えない() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let engagement_id = engagement_id_of(&path, "r4-d-1");

    let cs_meeting_id = cs_meetings::add_meeting(
        &mut conn,
        engagement_id,
        "kickoff",
        None,
        "2027-01-18T00:00:00Z",
        "manual:r4-1:kickoff",
    )
    .unwrap();
    let before = meetings(&path);

    // 知らない MTG。
    assert_eq!(
        error_text(cs_meetings::mark_meeting_held(
            &mut conn,
            9999,
            "2027-01-18T05:00:00Z",
            "m-006",
            NOW
        )),
        "知らない MTG です（cs_meeting_id 9999）"
    );
    // 知らないメンバー。
    assert_eq!(
        error_text(cs_meetings::mark_meeting_held(
            &mut conn,
            cs_meeting_id,
            "2027-01-18T05:00:00Z",
            "m-999",
            NOW
        )),
        "知らないメンバーです"
    );
    // 実施の時刻の形が違う。
    assert_eq!(
        error_text(cs_meetings::mark_meeting_held(
            &mut conn,
            cs_meeting_id,
            "2027/01/18 05:00",
            "m-006",
            NOW
        )),
        "時刻の形が違います（YYYY-MM-DDTHH:MM:SSZ で指定してください）"
    );
    // 実施の時刻が今より後。
    assert_eq!(
        error_text(cs_meetings::mark_meeting_held(
            &mut conn,
            cs_meeting_id,
            "2027-02-18T01:00:01Z",
            "m-006",
            NOW
        )),
        "実施の時刻が今より後です"
    );

    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_cs_meeting_held_marks"),
        0
    );
    assert_eq!(meetings(&path), before);
}

#[test]
fn 既に実施の記録があるmtgには付けられない() {
    let dir = tempfile::tempdir().unwrap();
    let path = meetings_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let before = meetings(&path);
    // sync_meetings で作った r5-d-1 の kickoff（held_at が入っている）。
    let cs_meeting_id = meeting_id_of(&path, "r5-d-1", "kickoff", None);

    assert_eq!(
        error_text(cs_meetings::mark_meeting_held(
            &mut conn,
            cs_meeting_id,
            "2027-01-18T05:00:00Z",
            "m-006",
            NOW
        )),
        "既に実施の記録があります"
    );
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_cs_meeting_held_marks"),
        0
    );
    assert_eq!(meetings(&path), before);
}

#[test]
fn 予定に後から実施を付ける_seqあり() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let engagement_id = engagement_id_of(&path, "r5-d-1");

    let cs_meeting_id = cs_meetings::add_meeting(
        &mut conn,
        engagement_id,
        "regular",
        Some(2),
        "2027-03-17T05:00:00Z",
        "manual:r5-1:regular-2",
    )
    .unwrap();
    assert_eq!(
        cs_meetings::mark_meeting_held(
            &mut conn,
            cs_meeting_id,
            "2027-03-17T06:00:00Z",
            "m-007",
            "2027-03-18T00:00:00Z"
        )
        .unwrap(),
        "2027-03-17"
    );

    assert_eq!(
        meeting_row(&path, cs_meeting_id),
        row(&[
            "2027-03-17T05:00:00Z",
            "2027-03-17T06:00:00Z",
            "2027-03-17",
            "manual",
            "manual:r5-1:regular-2",
            ""
        ])
    );
    assert_eq!(
        held_marks(&path),
        vec![vec![
            cs_meeting_id.to_string(),
            "m-007".to_string(),
            "2027-03-17T06:00:00Z".to_string(),
            "2027-03-18T00:00:00Z".to_string()
        ]]
    );
}

#[test]
fn cliで人が実施を付けられる() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);
    let engagement_id = engagement_id_of(&path, "r4-d-1");
    let cs_meeting_id = {
        let mut conn = db::open(&path).unwrap();
        cs_meetings::add_meeting(
            &mut conn,
            engagement_id,
            "kickoff",
            None,
            "2027-01-18T00:00:00Z",
            "manual:r4-1:kickoff",
        )
        .unwrap()
    };

    let db_arg = path.to_str().unwrap();
    let meeting_arg = cs_meeting_id.to_string();
    let args = [
        "cs-meeting-held",
        "--db",
        db_arg,
        "--meeting",
        &meeting_arg,
        "--held-at",
        "2027-01-18T05:00:00Z",
        "--member",
        "m-006",
    ];

    let (code, out, err) = run_cli(&args, NOW);
    assert_eq!(code, 0);
    assert_eq!(
        out,
        format!("cs_meeting_id={cs_meeting_id} held_date=2027-01-18\n")
    );
    assert_eq!(err, "");

    // もう一度同じものを流すと、上書きせずにエラー。
    let (code, out, err) = run_cli(&args, NOW);
    assert_eq!(code, 1);
    assert_eq!(out, "");
    assert_eq!(err, "既に実施の記録があります\n");
    assert_eq!(held_marks(&path).len(), 1);
}
