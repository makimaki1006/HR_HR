//! RL06 のテスト。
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

/// 準備 1 行（状態・外部の種類・参照・更新時刻・更新した人）。
fn prep_row(path: &Path, prep_id: i64) -> Vec<String> {
    query(
        path,
        &format!(
            "SELECT status, external_kind, external_ref, updated_at, updated_by
               FROM ops_cs_prep_items WHERE prep_id = {prep_id}"
        ),
    )
    .into_iter()
    .next()
    .unwrap()
}

/// 議事 1 行（要約・決定・リスク・状態・作った人・確定した人・確定時刻・更新時刻）。
fn minutes_row(path: &Path, cs_meeting_id: i64) -> Vec<String> {
    query(
        path,
        &format!(
            "SELECT summary, decisions, risks, status, produced_by, confirmed_by, confirmed_at,
                    updated_at
               FROM ops_cs_minutes WHERE cs_meeting_id = {cs_meeting_id}"
        ),
    )
    .into_iter()
    .next()
    .unwrap()
}

/// 未完了の宿題（task_id・状態・期限切れ）。
fn open_rows(conn: &Connection, as_of: &str) -> Vec<(i64, String, bool)> {
    cs_meetings::open_followups(conn, as_of)
        .unwrap()
        .into_iter()
        .map(|row| (row.task_id, row.status, row.overdue))
        .collect()
}

// ---------------------------------------------------------------------
// MTG
// ---------------------------------------------------------------------

#[test]
fn mtgは実施の記録から3件できる() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);
    let mut conn = db::open(&path).unwrap();

    assert_eq!(
        cs_meetings::sync_meetings(&mut conn).unwrap(),
        cs_meetings::SyncMeetingsSummary {
            created: 3,
            filled: 0
        }
    );
    assert_eq!(
        meetings(&path),
        to_strings(&[
            vec![
                "r4-d-1",
                "kickoff",
                "",
                "",
                "2027-01-19T01:00:00Z",
                "2027-01-19",
                "hubspot",
                "stage:r4-d-1:52016154:2027-01-19T01:00:00Z",
                ""
            ],
            vec![
                "r5-d-1",
                "kickoff",
                "",
                "",
                "2027-01-20T05:00:00Z",
                "2027-01-20",
                "hubspot",
                "stage:r5-d-1:52016154:2027-01-20T05:00:00Z",
                ""
            ],
            vec![
                "r5-d-1",
                "regular",
                // 定期 MTG は回の番号で分けない（RL41）。
                "",
                "",
                "2027-02-17T05:00:00Z",
                "2027-02-17",
                "hubspot",
                "stage:r5-d-1:52016156:2027-02-17T05:00:00Z",
                ""
            ],
        ])
    );
    // 52016153（実施前）からは作らない。CS の案件が無い取引からも作らない。
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_cs_meetings"), 3);

    // もう一度呼ぶと 0・0（既にある MTG は変えない）。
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
fn 予定のあとの実施は同じ行に入る() {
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
    let prep_id = cs_meetings::upsert_prep(
        &mut conn,
        engagement_id,
        Some(cs_meeting_id),
        "mtg_deck",
        "ready",
        "url",
        Some("https://example.invalid/r4"),
        "m-006",
        "2027-01-18T01:00:00Z",
    )
    .unwrap();

    assert_eq!(
        cs_meetings::sync_meetings(&mut conn).unwrap(),
        cs_meetings::SyncMeetingsSummary {
            created: 2,
            filled: 1
        }
    );

    // r4-d-1 の kickoff は 1 行だけで、その行は人が入れた予定の行。
    assert_eq!(
        query(
            &path,
            "SELECT m.source, m.source_key, m.scheduled_at, m.held_at, m.held_date, m.held_source_key
               FROM ops_cs_meetings m
               JOIN ops_cs_engagements e ON e.engagement_id = m.engagement_id
               JOIN ops_deals d ON d.deal_id = e.deal_id
              WHERE d.hubspot_deal_id = 'r4-d-1'"
        ),
        to_strings(&[vec![
            "manual",
            "manual:r4-1:kickoff",
            "2027-01-18T00:00:00Z",
            "2027-01-19T01:00:00Z",
            "2027-01-19",
            "stage:r4-d-1:52016154:2027-01-19T01:00:00Z"
        ]])
    );
    // 準備はその行に付いたまま。
    assert_eq!(
        query(
            &path,
            &format!("SELECT cs_meeting_id FROM ops_cs_prep_items WHERE prep_id = {prep_id}")
        ),
        vec![vec![cs_meeting_id.to_string()]]
    );

    // もう一度呼ぶと 0・0。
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
fn 予定を足せる_同じsource_keyはエラー() {
    let dir = tempfile::tempdir().unwrap();
    let path = meetings_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let engagement_id = engagement_id_of(&path, "r5-d-1");
    let before = count(&path, "SELECT COUNT(*) FROM ops_cs_meetings");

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
        count(&path, "SELECT COUNT(*) FROM ops_cs_meetings"),
        before + 1
    );
    assert_eq!(
        query(
            &path,
            &format!(
                "SELECT kind, seq, scheduled_at, held_at, held_date, source, source_key,
                        held_source_key
                   FROM ops_cs_meetings WHERE cs_meeting_id = {cs_meeting_id}"
            )
        ),
        to_strings(&[vec![
            "regular",
            "2",
            "2027-03-17T05:00:00Z",
            "",
            "",
            "manual",
            "manual:r5-1:regular-2",
            ""
        ]])
    );

    // 同じ source_key でもう一度呼ぶとエラーで、増えない。
    assert!(cs_meetings::add_meeting(
        &mut conn,
        engagement_id,
        "regular",
        Some(2),
        "2027-03-17T05:00:00Z",
        "manual:r5-1:regular-2"
    )
    .is_err());
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_cs_meetings"),
        before + 1
    );

    // 知らない案件・時刻の形が違う・種類が違うときはエラーで、増えない。
    assert!(cs_meetings::add_meeting(
        &mut conn,
        999,
        "regular",
        None,
        "2027-03-17T05:00:00Z",
        "k-1"
    )
    .is_err());
    assert!(cs_meetings::add_meeting(
        &mut conn,
        engagement_id,
        "regular",
        None,
        "2027-03-17 05:00:00",
        "k-2"
    )
    .is_err());
    assert!(cs_meetings::add_meeting(
        &mut conn,
        engagement_id,
        "xyz",
        None,
        "2027-03-17T05:00:00Z",
        "k-3"
    )
    .is_err());
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_cs_meetings"),
        before + 1
    );

    // 表の CHECK: source は hubspot / manual だけ（直接入れた行も入らない）。
    assert!(conn
        .execute(
            "INSERT INTO ops_cs_meetings (engagement_id, kind, source, source_key)
             VALUES (?1, 'kickoff', 'xyz', 'k-9')",
            params![engagement_id],
        )
        .is_err());
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_cs_meetings"),
        before + 1
    );
}

// ---------------------------------------------------------------------
// 準備
// ---------------------------------------------------------------------

#[test]
fn 準備は状態を先へ進めるか同じ状態だけ() {
    let dir = tempfile::tempdir().unwrap();
    let path = meetings_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let engagement_id = engagement_id_of(&path, "r5-d-1");
    let cs_meeting_id = meeting_id_of(&path, "r5-d-1", "kickoff", None);

    let prep_id = cs_meetings::upsert_prep(
        &mut conn,
        engagement_id,
        Some(cs_meeting_id),
        "mtg_deck",
        "not_started",
        "none",
        None,
        "m-006",
        "2027-01-20T06:00:00Z",
    )
    .unwrap();
    assert_eq!(
        prep_row(&path, prep_id),
        row(&["not_started", "none", "", "2027-01-20T06:00:00Z", "m-006"])
    );

    // ready・url に更新できる（状態を飛ばしてもよい）。同じ行。
    assert_eq!(
        cs_meetings::upsert_prep(
            &mut conn,
            engagement_id,
            Some(cs_meeting_id),
            "mtg_deck",
            "ready",
            "url",
            Some("https://example.invalid/deck"),
            "m-007",
            "2027-01-20T07:00:00Z",
        )
        .unwrap(),
        prep_id
    );
    assert_eq!(
        prep_row(&path, prep_id),
        row(&[
            "ready",
            "url",
            "https://example.invalid/deck",
            "2027-01-20T07:00:00Z",
            "m-007"
        ])
    );

    // drafting に戻すとエラーで、状態は ready のまま。
    assert!(cs_meetings::upsert_prep(
        &mut conn,
        engagement_id,
        Some(cs_meeting_id),
        "mtg_deck",
        "drafting",
        "url",
        Some("https://example.invalid/deck"),
        "m-006",
        "2027-01-20T08:00:00Z",
    )
    .is_err());
    assert_eq!(
        prep_row(&path, prep_id),
        row(&[
            "ready",
            "url",
            "https://example.invalid/deck",
            "2027-01-20T07:00:00Z",
            "m-007"
        ])
    );

    // 同じ状態はもう一度書ける。
    assert_eq!(
        cs_meetings::upsert_prep(
            &mut conn,
            engagement_id,
            Some(cs_meeting_id),
            "mtg_deck",
            "ready",
            "url",
            Some("https://example.invalid/deck"),
            "m-006",
            "2027-01-20T09:00:00Z",
        )
        .unwrap(),
        prep_id
    );
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_cs_prep_items"), 1);
}

#[test]
fn 外部の参照の形が違うとエラー() {
    let dir = tempfile::tempdir().unwrap();
    let path = meetings_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let engagement_id = engagement_id_of(&path, "r5-d-1");
    let cs_meeting_id = meeting_id_of(&path, "r5-d-1", "kickoff", None);
    let now = "2027-01-20T06:00:00Z";

    // url に http:// はエラー。
    assert!(cs_meetings::upsert_prep(
        &mut conn,
        engagement_id,
        Some(cs_meeting_id),
        "job_draft",
        "not_started",
        "url",
        Some("http://example.invalid/"),
        "m-006",
        now,
    )
    .is_err());
    // none に external_ref を渡すとエラー。
    assert!(cs_meetings::upsert_prep(
        &mut conn,
        engagement_id,
        Some(cs_meeting_id),
        "job_draft",
        "not_started",
        "none",
        Some("https://example.invalid/"),
        "m-006",
        now,
    )
    .is_err());
    // 知らない external_kind はエラー。
    assert!(cs_meetings::upsert_prep(
        &mut conn,
        engagement_id,
        Some(cs_meeting_id),
        "job_draft",
        "not_started",
        "xyz",
        None,
        "m-006",
        now,
    )
    .is_err());
    // 知らない状態はエラー。
    assert!(cs_meetings::upsert_prep(
        &mut conn,
        engagement_id,
        Some(cs_meeting_id),
        "job_draft",
        "xyz",
        "none",
        None,
        "m-006",
        now,
    )
    .is_err());
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_cs_prep_items"), 0);

    // 求人の自動作成の実行・報告書のスライドは空でない参照が要る。
    assert!(cs_meetings::upsert_prep(
        &mut conn,
        engagement_id,
        Some(cs_meeting_id),
        "job_draft",
        "not_started",
        "jobgen_auto_run",
        None,
        "m-006",
        now,
    )
    .is_err());
    assert!(cs_meetings::upsert_prep(
        &mut conn,
        engagement_id,
        Some(cs_meeting_id),
        "job_draft",
        "not_started",
        "jobgen_auto_run",
        Some("架空の実行 1"),
        "m-006",
        now,
    )
    .is_ok());
    assert!(cs_meetings::upsert_prep(
        &mut conn,
        engagement_id,
        Some(cs_meeting_id),
        "mtg_deck",
        "not_started",
        "report_slides",
        Some("架空のスライド 1"),
        "m-006",
        now,
    )
    .is_ok());
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_cs_prep_items"), 2);
}

#[test]
fn 別の案件のmtgの準備はエラー() {
    let dir = tempfile::tempdir().unwrap();
    let path = meetings_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let other_meeting = meeting_id_of(&path, "r4-d-1", "kickoff", None);
    let engagement_id = engagement_id_of(&path, "r5-d-1");

    assert!(cs_meetings::upsert_prep(
        &mut conn,
        engagement_id,
        Some(other_meeting),
        "mtg_deck",
        "not_started",
        "none",
        None,
        "m-006",
        "2027-01-20T06:00:00Z",
    )
    .is_err());
    // 知らない MTG もエラー。
    assert!(cs_meetings::upsert_prep(
        &mut conn,
        engagement_id,
        Some(999),
        "mtg_deck",
        "not_started",
        "none",
        None,
        "m-006",
        "2027-01-20T06:00:00Z",
    )
    .is_err());
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_cs_prep_items"), 0);
}

#[test]
fn mtgなしの準備は1行() {
    let dir = tempfile::tempdir().unwrap();
    let path = meetings_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let engagement_id = engagement_id_of(&path, "r5-d-1");

    let first = cs_meetings::upsert_prep(
        &mut conn,
        engagement_id,
        None,
        "job_draft",
        "not_started",
        "none",
        None,
        "m-006",
        "2027-01-20T06:00:00Z",
    )
    .unwrap();
    // 2 回目は更新（行は増えない）。
    let second = cs_meetings::upsert_prep(
        &mut conn,
        engagement_id,
        None,
        "job_draft",
        "drafting",
        "none",
        None,
        "m-007",
        "2027-01-20T07:00:00Z",
    )
    .unwrap();
    assert_eq!(first, second);
    assert_eq!(
        query(
            &path,
            &format!(
                "SELECT status, updated_by, cs_meeting_id FROM ops_cs_prep_items
                  WHERE prep_id = {first}"
            )
        ),
        to_strings(&[vec!["drafting", "m-007", ""]])
    );
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_cs_prep_items"), 1);

    // MTG がある行とは別の行。
    let cs_meeting_id = meeting_id_of(&path, "r5-d-1", "kickoff", None);
    let with_meeting = cs_meetings::upsert_prep(
        &mut conn,
        engagement_id,
        Some(cs_meeting_id),
        "job_draft",
        "not_started",
        "none",
        None,
        "m-006",
        "2027-01-20T08:00:00Z",
    )
    .unwrap();
    assert_ne!(with_meeting, first);
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_cs_prep_items"), 2);
}

#[test]
fn 準備を更新した人は実在するメンバーだけ() {
    let dir = tempfile::tempdir().unwrap();
    let path = meetings_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let engagement_id = engagement_id_of(&path, "r5-d-1");

    // 知らないメンバーでは作れず、行も増えない。
    assert!(cs_meetings::upsert_prep(
        &mut conn,
        engagement_id,
        None,
        "job_draft",
        "not_started",
        "none",
        None,
        "m-999",
        "2027-01-20T06:00:00Z",
    )
    .is_err());
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_cs_prep_items"), 0);

    // 実在するメンバーなら作れる。
    let prep_id = cs_meetings::upsert_prep(
        &mut conn,
        engagement_id,
        None,
        "job_draft",
        "not_started",
        "none",
        None,
        "m-006",
        "2027-01-20T06:00:00Z",
    )
    .unwrap();

    // 既存の行の更新も、知らないメンバーならエラーで何も変わらない
    // （メンバーの検査が働かなければ drafting に進んで、この行で落ちる）。
    assert!(cs_meetings::upsert_prep(
        &mut conn,
        engagement_id,
        None,
        "job_draft",
        "drafting",
        "none",
        None,
        "m-999",
        "2027-01-20T07:00:00Z",
    )
    .is_err());
    assert_eq!(
        prep_row(&path, prep_id),
        row(&["not_started", "none", "", "2027-01-20T06:00:00Z", "m-006"])
    );
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_cs_prep_items"), 1);
}

#[test]
fn 準備の種類は表の行で足せる() {
    let dir = tempfile::tempdir().unwrap();
    let path = meetings_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let engagement_id = engagement_id_of(&path, "r5-d-1");
    let now = "2027-01-20T06:00:00Z";

    // MTG なしで handoff_sheet・plan を作れる（not_started・none）。
    cs_meetings::upsert_prep(
        &mut conn,
        engagement_id,
        None,
        "handoff_sheet",
        "not_started",
        "none",
        None,
        "m-006",
        now,
    )
    .unwrap();
    cs_meetings::upsert_prep(
        &mut conn,
        engagement_id,
        None,
        "plan",
        "not_started",
        "none",
        None,
        "m-006",
        now,
    )
    .unwrap();
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_cs_prep_items"), 2);

    // kind に xyz はエラーで行が増えない。
    assert!(cs_meetings::upsert_prep(
        &mut conn,
        engagement_id,
        None,
        "xyz",
        "not_started",
        "none",
        None,
        "m-006",
        now,
    )
    .is_err());
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_cs_prep_items"), 2);

    // ops_cs_prep_kinds に (xyz, 試し) を足すと作れる。
    conn.execute(
        "INSERT INTO ops_cs_prep_kinds (kind, label) VALUES ('xyz', '試し')",
        [],
    )
    .unwrap();
    cs_meetings::upsert_prep(
        &mut conn,
        engagement_id,
        None,
        "xyz",
        "not_started",
        "none",
        None,
        "m-006",
        now,
    )
    .unwrap();
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_cs_prep_items"), 3);
}

// ---------------------------------------------------------------------
// 議事
// ---------------------------------------------------------------------

#[test]
fn 議事は下書きを書き換えられ確定後は変えられない() {
    let dir = tempfile::tempdir().unwrap();
    let path = meetings_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let cs_meeting_id = meeting_id_of(&path, "r5-d-1", "kickoff", None);

    cs_meetings::save_minutes_draft(
        &mut conn,
        cs_meeting_id,
        "架空の要約 1",
        "架空の決定 1",
        "架空のリスク 1",
        "auto:v1",
        "2027-01-20T06:00:00Z",
    )
    .unwrap();
    assert_eq!(
        minutes_row(&path, cs_meeting_id),
        row(&[
            "架空の要約 1",
            "架空の決定 1",
            "架空のリスク 1",
            "draft",
            "auto:v1",
            "",
            "",
            "2027-01-20T06:00:00Z"
        ])
    );

    // 同じ MTG にもう一度（m-007）で書き換わる。
    cs_meetings::save_minutes_draft(
        &mut conn,
        cs_meeting_id,
        "架空の要約 2",
        "架空の決定 2",
        "架空のリスク 2",
        "m-007",
        "2027-01-20T07:00:00Z",
    )
    .unwrap();
    assert_eq!(
        minutes_row(&path, cs_meeting_id),
        row(&[
            "架空の要約 2",
            "架空の決定 2",
            "架空のリスク 2",
            "draft",
            "m-007",
            "",
            "",
            "2027-01-20T07:00:00Z"
        ])
    );

    // 確定。produced_by は m-007 のまま、confirmed_by は m-006。
    cs_meetings::confirm_minutes(&mut conn, cs_meeting_id, "m-006", "2027-01-21T00:00:00Z")
        .unwrap();
    assert_eq!(
        minutes_row(&path, cs_meeting_id),
        row(&[
            "架空の要約 2",
            "架空の決定 2",
            "架空のリスク 2",
            "confirmed",
            "m-007",
            "m-006",
            "2027-01-21T00:00:00Z",
            "2027-01-21T00:00:00Z"
        ])
    );

    // 確定のあとの下書きはエラーで、summary は変わらない。
    assert!(cs_meetings::save_minutes_draft(
        &mut conn,
        cs_meeting_id,
        "架空の要約 3",
        "架空の決定 3",
        "架空のリスク 3",
        "m-006",
        "2027-01-21T01:00:00Z",
    )
    .is_err());
    assert_eq!(
        minutes_row(&path, cs_meeting_id),
        row(&[
            "架空の要約 2",
            "架空の決定 2",
            "架空のリスク 2",
            "confirmed",
            "m-007",
            "m-006",
            "2027-01-21T00:00:00Z",
            "2027-01-21T00:00:00Z"
        ])
    );

    // 既に確定した議事は、もう一度確定できない。
    assert!(cs_meetings::confirm_minutes(
        &mut conn,
        cs_meeting_id,
        "m-006",
        "2027-01-21T02:00:00Z"
    )
    .is_err());
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_cs_minutes"), 1);
}

#[test]
fn 議事のエラーは何も書かない() {
    let dir = tempfile::tempdir().unwrap();
    let path = meetings_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let cs_meeting_id = meeting_id_of(&path, "r5-d-1", "kickoff", None);
    let other_meeting = meeting_id_of(&path, "r4-d-1", "kickoff", None);
    let now = "2027-01-20T06:00:00Z";

    // produced_by に bot はエラー。
    assert!(cs_meetings::save_minutes_draft(
        &mut conn,
        cs_meeting_id,
        "架空の要約",
        "架空の決定",
        "架空のリスク",
        "bot",
        now,
    )
    .is_err());
    // 知らないメンバーもエラー。
    assert!(cs_meetings::save_minutes_draft(
        &mut conn,
        cs_meeting_id,
        "架空の要約",
        "架空の決定",
        "架空のリスク",
        "m-999",
        now,
    )
    .is_err());
    // 知らない MTG もエラー。
    assert!(cs_meetings::save_minutes_draft(
        &mut conn,
        999,
        "架空の要約",
        "架空の決定",
        "架空のリスク",
        "m-006",
        now,
    )
    .is_err());
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_cs_minutes"), 0);

    // 議事が無い MTG は確定できない（知らないメンバーの検査は下のテストで確かめる）。
    assert!(cs_meetings::confirm_minutes(&mut conn, cs_meeting_id, "m-006", now).is_err());
    assert!(cs_meetings::confirm_minutes(&mut conn, other_meeting, "m-006", now).is_err());
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_cs_minutes"), 0);
}

#[test]
fn 議事の確定は実在するメンバーだけ() {
    let dir = tempfile::tempdir().unwrap();
    let path = meetings_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let cs_meeting_id = meeting_id_of(&path, "r5-d-1", "kickoff", None);

    cs_meetings::save_minutes_draft(
        &mut conn,
        cs_meeting_id,
        "架空の要約",
        "架空の決定",
        "架空のリスク",
        "m-006",
        "2027-01-20T06:00:00Z",
    )
    .unwrap();

    // 下書きのある MTG に知らないメンバーを渡すとエラーで、下書きのまま
    // （メンバーの検査が働かなければ confirmed になって、この行で落ちる）。
    assert!(cs_meetings::confirm_minutes(
        &mut conn,
        cs_meeting_id,
        "m-999",
        "2027-01-20T07:00:00Z"
    )
    .is_err());
    assert_eq!(
        minutes_row(&path, cs_meeting_id),
        row(&[
            "架空の要約",
            "架空の決定",
            "架空のリスク",
            "draft",
            "m-006",
            "",
            "",
            "2027-01-20T06:00:00Z"
        ])
    );

    // 実在するメンバーなら確定できる。
    cs_meetings::confirm_minutes(&mut conn, cs_meeting_id, "m-007", "2027-01-20T08:00:00Z")
        .unwrap();
    assert_eq!(
        minutes_row(&path, cs_meeting_id),
        row(&[
            "架空の要約",
            "架空の決定",
            "架空のリスク",
            "confirmed",
            "m-006",
            "m-007",
            "2027-01-20T08:00:00Z",
            "2027-01-20T08:00:00Z"
        ])
    );
}

// ---------------------------------------------------------------------
// 宿題
// ---------------------------------------------------------------------

#[test]
fn 宿題の状態と期限切れ() {
    let dir = tempfile::tempdir().unwrap();
    let path = meetings_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let cs_meeting_id = meeting_id_of(&path, "r5-d-1", "kickoff", None);
    let engagement_id = engagement_id_of(&path, "r5-d-1");
    let now = "2027-01-20T06:00:00Z";

    let a = cs_meetings::create_followup(
        &mut conn,
        cs_meeting_id,
        "customer",
        "架空の宿題 A",
        "架空の明細 A",
        Some("2027-01-27"),
        "t-a",
        now,
    )
    .unwrap();
    let b = cs_meetings::create_followup(
        &mut conn,
        cs_meeting_id,
        "us",
        "架空の宿題 B",
        "",
        Some("2027-01-22"),
        "t-b",
        now,
    )
    .unwrap();
    let c = cs_meetings::create_followup(
        &mut conn,
        cs_meeting_id,
        "us",
        "架空の宿題 C",
        "",
        None,
        "t-c",
        now,
    )
    .unwrap();

    // 作った直後は下書き。案件は MTG から決める。
    assert_eq!(
        query(
            &path,
            &format!(
                "SELECT engagement_id, party, status, issued_at, closed_at
                   FROM ops_cs_followup_tasks WHERE task_id = {a}"
            )
        ),
        to_strings(&[vec![
            &engagement_id.to_string(),
            "customer",
            "draft",
            "",
            ""
        ]])
    );

    cs_meetings::issue_followup(&mut conn, a, "2027-01-21T00:00:00Z").unwrap();
    cs_meetings::issue_followup(&mut conn, b, "2027-01-21T00:00:00Z").unwrap();
    cs_meetings::complete_followup(&mut conn, b, "2027-01-23T00:00:00Z").unwrap();

    // 期限の早い順（NULL は最後）。当日は期限切れでない。
    assert_eq!(
        open_rows(&conn, "2027-01-27"),
        vec![
            (a, "issued".to_string(), false),
            (c, "draft".to_string(), false)
        ]
    );
    assert_eq!(
        open_rows(&conn, "2027-01-28"),
        vec![
            (a, "issued".to_string(), true),
            (c, "draft".to_string(), false)
        ]
    );

    // 許されない変更（どれもエラーで変わらない）。
    assert!(cs_meetings::complete_followup(&mut conn, c, "2027-01-27T00:00:00Z").is_err());
    assert!(cs_meetings::cancel_followup(&mut conn, b, "2027-01-27T00:00:00Z").is_err());
    assert!(
        cs_meetings::edit_followup(&mut conn, a, "架空の宿題 A2", "架空の明細 A2", None).is_err()
    );
    assert!(cs_meetings::issue_followup(&mut conn, a, "2027-01-27T00:00:00Z").is_err());
    assert!(cs_meetings::issue_followup(&mut conn, 999, "2027-01-27T00:00:00Z").is_err());
    assert_eq!(
        query(
            &path,
            &format!(
                "SELECT status, issued_at, closed_at FROM ops_cs_followup_tasks
                  WHERE task_id IN ({a}, {b}, {c}) ORDER BY task_id"
            )
        ),
        to_strings(&[
            vec!["issued", "2027-01-21T00:00:00Z", ""],
            vec!["done", "2027-01-21T00:00:00Z", "2027-01-23T00:00:00Z"],
            vec!["draft", "", ""],
        ])
    );

    // 下書きは書き換えられる。
    cs_meetings::edit_followup(
        &mut conn,
        c,
        "架空の宿題 C2",
        "架空の明細 C2",
        Some("2027-01-30"),
    )
    .unwrap();
    assert_eq!(
        query(
            &path,
            &format!(
                "SELECT title, detail, due_date, status FROM ops_cs_followup_tasks
                  WHERE task_id = {c}"
            )
        ),
        to_strings(&[vec![
            "架空の宿題 C2",
            "架空の明細 C2",
            "2027-01-30",
            "draft"
        ]])
    );

    // 取りやめると一覧から消える。
    cs_meetings::cancel_followup(&mut conn, c, "2027-01-27T00:00:00Z").unwrap();
    assert_eq!(
        query(
            &path,
            &format!("SELECT status, issued_at, closed_at FROM ops_cs_followup_tasks WHERE task_id = {c}")
        ),
        to_strings(&[vec!["cancelled", "", "2027-01-27T00:00:00Z"]])
    );
    assert_eq!(
        open_rows(&conn, "2027-01-28"),
        vec![(a, "issued".to_string(), true)]
    );
}

#[test]
fn 宿題のエラーは何も作らない() {
    let dir = tempfile::tempdir().unwrap();
    let path = meetings_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let cs_meeting_id = meeting_id_of(&path, "r5-d-1", "kickoff", None);
    let now = "2027-01-20T06:00:00Z";

    let task_id = cs_meetings::create_followup(
        &mut conn,
        cs_meeting_id,
        "us",
        "架空の宿題",
        "",
        None,
        "t-1",
        now,
    )
    .unwrap();

    // 同じ source_key はエラー。
    assert!(cs_meetings::create_followup(
        &mut conn,
        cs_meeting_id,
        "us",
        "架空の宿題 2",
        "",
        None,
        "t-1",
        now,
    )
    .is_err());
    // 業務日の形が違う due_date はエラー。
    assert!(cs_meetings::create_followup(
        &mut conn,
        cs_meeting_id,
        "us",
        "架空の宿題 2",
        "",
        Some("2027-1-27"),
        "t-2",
        now,
    )
    .is_err());
    // 知らない MTG はエラー。
    assert!(cs_meetings::create_followup(
        &mut conn,
        999,
        "us",
        "架空の宿題 2",
        "",
        None,
        "t-3",
        now,
    )
    .is_err());
    // 相手が customer / us 以外はエラー。
    assert!(cs_meetings::create_followup(
        &mut conn,
        cs_meeting_id,
        "xyz",
        "架空の宿題 2",
        "",
        None,
        "t-4",
        now,
    )
    .is_err());
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_cs_followup_tasks"),
        1
    );

    // 下書きの編集も、業務日の形が違う due_date はエラー。
    assert!(
        cs_meetings::edit_followup(&mut conn, task_id, "架空の宿題", "", Some("2027-02-30"))
            .is_err()
    );
    assert_eq!(
        query(
            &path,
            &format!("SELECT title, due_date FROM ops_cs_followup_tasks WHERE task_id = {task_id}")
        ),
        to_strings(&[vec!["架空の宿題", ""]])
    );

    // 見る日の形が違うとエラー。
    assert!(cs_meetings::open_followups(&conn, "2027-1-27").is_err());
}

// ---------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------

#[test]
fn cli_受け入れ条件の流れ() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ops.db");
    let db = path.to_str().unwrap();

    let (code, _, err) = run_cli(&["load-sample", "--db", db], NOW_RL04);
    assert_eq!(code, 0, "{err}");
    for (name, now) in [
        ("rl04.jsonl", NOW_RL04),
        ("rl05.jsonl", NOW_RL05),
        ("rl06.jsonl", NOW_RL06),
    ] {
        let (code, _, err) = run_cli(
            &[
                "ingest",
                "--db",
                db,
                "--file",
                fixture(name).to_str().unwrap(),
            ],
            now,
        );
        assert_eq!(code, 0, "{err}");
    }
    let (code, _, err) = run_cli(&["derive-events", "--db", db], NOW_RL05);
    assert_eq!(code, 0, "{err}");
    let (code, out, err) = run_cli(&["cs-sync", "--db", db], NOW_RL05);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "created=6\n");

    let (code, out, err) = run_cli(&["cs-meetings-sync", "--db", db], NOW_RL06);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "created=3 filled=0\n");
    // もう一度流しても同じ。
    let (code, out, err) = run_cli(&["cs-meetings-sync", "--db", db], NOW_RL06);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "created=0 filled=0\n");

    let engagement_id = engagement_id_of(&path, "r5-d-1").to_string();
    let cs_meeting_id = meeting_id_of(&path, "r5-d-1", "kickoff", None).to_string();

    // 予定を足す。
    let (code, out, err) = run_cli(
        &[
            "cs-meeting-add",
            "--db",
            db,
            "--engagement",
            &engagement_id,
            "--kind",
            "regular",
            "--seq",
            "2",
            "--scheduled-at",
            "2027-03-17T05:00:00Z",
            "--key",
            "manual:r5-1:regular-2",
        ],
        NOW_RL06,
    );
    assert_eq!(code, 0, "{err}");
    assert!(out.starts_with("cs_meeting_id="), "{out}");

    // 準備。
    let (code, out, err) = run_cli(
        &[
            "cs-prep",
            "--db",
            db,
            "--engagement",
            &engagement_id,
            "--meeting",
            &cs_meeting_id,
            "--kind",
            "mtg_deck",
            "--status",
            "ready",
            "--external-kind",
            "url",
            "--external-ref",
            "https://example.invalid/deck",
            "--member",
            "m-006",
        ],
        NOW_RL06,
    );
    assert_eq!(code, 0, "{err}");
    assert!(out.starts_with("prep_id="), "{out}");

    // 議事（下書き → 確定）。
    let (code, out, err) = run_cli(
        &[
            "cs-minutes-save",
            "--db",
            db,
            "--meeting",
            &cs_meeting_id,
            "--summary",
            "架空の要約",
            "--decisions",
            "架空の決定",
            "--risks",
            "架空のリスク",
            "--by",
            "auto:v1",
        ],
        NOW_RL06,
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "status=draft\n");

    let (code, out, err) = run_cli(
        &[
            "cs-minutes-confirm",
            "--db",
            db,
            "--meeting",
            &cs_meeting_id,
            "--member",
            "m-006",
        ],
        "2027-02-18T02:00:00Z",
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "status=confirmed\n");

    // 確定した議事の下書きはエラー（終了コード 1）で、中身は変わらない。
    let (code, _, err) = run_cli(
        &[
            "cs-minutes-save",
            "--db",
            db,
            "--meeting",
            &cs_meeting_id,
            "--summary",
            "架空の要約 2",
            "--decisions",
            "架空の決定 2",
            "--risks",
            "架空のリスク 2",
            "--by",
            "m-006",
        ],
        "2027-02-18T03:00:00Z",
    );
    assert_eq!(code, 1);
    assert!(!err.contains("架空の要約"), "{err}");

    // 宿題。
    let (code, out, err) = run_cli(
        &[
            "cs-followup-add",
            "--db",
            db,
            "--meeting",
            &cs_meeting_id,
            "--party",
            "customer",
            "--title",
            "架空の宿題 A",
            "--detail",
            "架空の明細 A",
            "--due",
            "2027-01-27",
            "--key",
            "t-a",
        ],
        NOW_RL06,
    );
    assert_eq!(code, 0, "{err}");
    let task_id = out.trim().strip_prefix("task_id=").unwrap().to_string();

    let (code, out, err) = run_cli(
        &[
            "cs-followup-set",
            "--db",
            db,
            "--task",
            &task_id,
            "--to",
            "issued",
        ],
        "2027-01-21T00:00:00Z",
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "status=issued\n");

    // 発行済みの取りやめ（cancelled）。
    let (code, out, err) = run_cli(
        &[
            "cs-followup-set",
            "--db",
            db,
            "--task",
            &task_id,
            "--to",
            "cancelled",
        ],
        "2027-01-22T00:00:00Z",
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "status=cancelled\n");

    // 期限切れの印（見る日）。
    let (code, _, err) = run_cli(
        &[
            "cs-followup-add",
            "--db",
            db,
            "--meeting",
            &cs_meeting_id,
            "--party",
            "us",
            "--title",
            "架空の宿題 B",
            "--key",
            "t-b",
        ],
        NOW_RL06,
    );
    assert_eq!(code, 0, "{err}");
    let (code, out, err) = run_cli(
        &["cs-followups", "--db", db, "--as-of", "2027-01-28"],
        NOW_RL06,
    );
    assert_eq!(code, 0, "{err}");
    let tails: Vec<&str> = out
        .lines()
        .map(|line| line.split_once('|').map(|(_, tail)| tail).unwrap_or(""))
        .collect();
    // 期限なしは空、期限切れは 1。
    assert_eq!(tails, vec!["us|draft||0"]);

    // --as-of が無いときは使い方（終了コード 2）、形が違うときはエラー（終了コード 1）。
    let (code, _, _) = run_cli(&["cs-followups", "--db", db], NOW_RL06);
    assert_eq!(code, 2);
    let (code, _, _) = run_cli(
        &["cs-followups", "--db", db, "--as-of", "2027-1-28"],
        NOW_RL06,
    );
    assert_eq!(code, 1);

    // --to が違うときはエラー（終了コード 1）。
    let (code, _, _) = run_cli(
        &[
            "cs-followup-set",
            "--db",
            db,
            "--task",
            &task_id,
            "--to",
            "xyz",
        ],
        NOW_RL06,
    );
    assert_eq!(code, 1);

    // 必須の項目が足りないときは使い方（終了コード 2）。
    let (code, _, _) = run_cli(
        &["cs-prep", "--db", db, "--engagement", &engagement_id],
        NOW_RL06,
    );
    assert_eq!(code, 2);
}
