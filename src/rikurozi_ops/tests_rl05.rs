//! RL05 のテスト。
//!
//! テストごとに一時ディレクトリの DB を作る
//! （`migrate` → `load_sample` → `ingest_file(rl04.jsonl)` → `ingest_file(rl05.jsonl)`
//!   → `derive_funnel_events(1)` → `sync_engagements`）。
//! サンプルの値はすべて架空（仕様書の `fixtures/ingest/rl05.jsonl`・`fixtures/sample_rl05.sql`）。

use super::{cli, cs, db, derive, ingest};
use rusqlite::types::Value;
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};

/// `ingest`（rl04.jsonl）に渡す `now`。
const NOW_RL04: &str = "2027-01-14T03:00:00Z";
/// `ingest`（rl05.jsonl）に渡す `now`。
const NOW_RL05: &str = "2027-01-14T03:10:00Z";
/// 自動の分類の `now`。
const NOW_CLASSIFY: &str = "2027-01-15T00:00:00Z";
/// 候補を出す `now`。
const NOW_SUGGEST: &str = "2027-01-15T02:00:00Z";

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

/// さらに得意（`sample_rl05.sql`）と、r4-d-1 の人の分類（job_category・region）を入れた DB。
fn specialty_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = engaged_db(dir);
    {
        let conn = db::open(&path).unwrap();
        conn.execute_batch(include_str!("fixtures/sample_rl05.sql"))
            .unwrap();
    }
    {
        let mut conn = db::open(&path).unwrap();
        let engagement_id = engagement_id_of(&path, "r4-d-1");
        cs::classify_manual(
            &mut conn,
            engagement_id,
            "job_category",
            "driver_logistics",
            "m-006",
            "2027-01-15T01:30:00Z",
        )
        .unwrap();
        cs::classify_manual(
            &mut conn,
            engagement_id,
            "region",
            "kanto",
            "m-006",
            "2027-01-15T01:30:00Z",
        )
        .unwrap();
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

fn set_setting(path: &Path, key: &str, value: &str) {
    let conn = db::open(path).unwrap();
    conn.execute(
        "UPDATE ops_settings SET value = ?2 WHERE key = ?1",
        params![key, value],
    )
    .unwrap();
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

/// 案件の今の分類（値・方法・決めた人・時刻）。
fn current(path: &Path, hubspot_deal_id: &str, axis: &str) -> Option<Vec<String>> {
    query(
        path,
        &format!(
            "SELECT c.value, c.method, c.decided_by, c.decided_at
               FROM ops_v_cs_current_classification c
               JOIN ops_cs_engagements e ON e.engagement_id = c.engagement_id
               JOIN ops_deals d ON d.deal_id = e.deal_id
              WHERE d.hubspot_deal_id = '{hubspot_deal_id}' AND c.axis = '{axis}'"
        ),
    )
    .into_iter()
    .next()
}

/// 割り振りの状態（取引の HubSpot の ID つき。`engagement_id` の順）。
fn status_rows(path: &Path, as_of: &str) -> Vec<(String, cs::AssignmentStatusRow)> {
    let conn = db::open(path).unwrap();
    cs::assignment_status(&conn, as_of)
        .unwrap()
        .into_iter()
        .map(|row| {
            let key: String = conn
                .query_row(
                    "SELECT hubspot_deal_id FROM ops_deals WHERE deal_id = ?1",
                    params![row.deal_id],
                    |r| r.get(0),
                )
                .unwrap();
            (key, row)
        })
        .collect()
}

/// 割り振りの候補（取引の HubSpot の ID・順位・メンバー・点数・負荷・理由・決まり）。
/// 取引の名前の順に並べて返す（`engagement_id` は環境で決まるため）。
fn suggestion_rows(path: &Path, generated_at: &str) -> Vec<Vec<String>> {
    let mut out = query(
        path,
        &format!(
            "SELECT d.hubspot_deal_id, s.rank, s.member_id, s.score, s.open_load, s.reason_code, s.rule
               FROM ops_cs_assignment_suggestions s
               JOIN ops_cs_engagements e ON e.engagement_id = s.engagement_id
               JOIN ops_deals d ON d.deal_id = e.deal_id
              WHERE s.generated_at = '{generated_at}'"
        ),
    );
    out.sort();
    out
}

// ---------------------------------------------------------------------
// 案件
// ---------------------------------------------------------------------

#[test]
fn 案件は6件で二度目は0() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    {
        let mut conn = db::open(&path).unwrap();
        ingest::ingest_file(&mut conn, &fixture("rl04.jsonl"), NOW_RL04).unwrap();
        ingest::ingest_file(&mut conn, &fixture("rl05.jsonl"), NOW_RL05).unwrap();
        derive::derive_funnel_events(&mut conn, 1).unwrap();
        assert_eq!(cs::sync_engagements(&mut conn).unwrap(), 6);
        // 既にある案件は変えない（作り直さない）。何度流しても同じ。
        assert_eq!(cs::sync_engagements(&mut conn).unwrap(), 0);
    }

    assert_eq!(
        query(
            &path,
            "SELECT d.hubspot_deal_id, e.received_at, e.received_date, e.status
               FROM ops_cs_engagements e
               JOIN ops_deals d ON d.deal_id = e.deal_id
              ORDER BY e.received_at, d.hubspot_deal_id"
        ),
        to_strings(&[
            vec!["r4-d-1", "2027-01-12T01:00:00Z", "2027-01-12", "active"],
            vec!["r5-d-1", "2027-01-13T01:00:00Z", "2027-01-13", "active"],
            vec!["r5-d-2", "2027-01-14T01:00:00Z", "2027-01-14", "active"],
            vec!["r5-d-4", "2027-01-14T05:00:00Z", "2027-01-14", "active"],
            vec!["r5-d-3", "2027-01-16T01:00:00Z", "2027-01-16", "active"],
            vec!["sample-d-3", "2027-01-20T02:00:00Z", "2027-01-20", "active",],
        ])
    );
    // 取引 1 件につき 1 案件。
    assert_eq!(
        count(
            &path,
            "SELECT COUNT(*) FROM (SELECT deal_id FROM ops_cs_engagements GROUP BY deal_id)"
        ),
        6
    );
}

// ---------------------------------------------------------------------
// 割り振りの状態（PR #602 レビュー 必-6）
// ---------------------------------------------------------------------

#[test]
fn 割り振りの状態_2027年1月15日() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let rows = status_rows(&path, "2027-01-15");

    // 取引 3 と r5-d-3 はまだ受注していないので出ない。
    assert_eq!(
        rows.iter().map(|(key, _)| key.as_str()).collect::<Vec<_>>(),
        vec!["r4-d-1", "r5-d-1", "r5-d-2", "r5-d-4"]
    );

    // r4-d-1: 担当なし。
    let (_, row) = &rows[0];
    assert_eq!(row.state, cs::AssignmentState::Unassigned);
    assert_eq!(row.consultant_member_id, None);
    assert_eq!(row.external_owner_id, None);
    assert_eq!(row.first_assigned_at, None);
    assert_eq!(row.first_assigned_date, None);
    assert_eq!(row.days_to_first_assign, None);
    assert_eq!(row.current_since_at, None);
    assert_eq!(row.received_date, "2027-01-12");

    // r5-d-1: 01-13 に m-007 が入った。
    let (_, row) = &rows[1];
    assert_eq!(row.state, cs::AssignmentState::Assigned);
    assert_eq!(row.consultant_member_id.as_deref(), Some("m-007"));
    assert_eq!(row.external_owner_id.as_deref(), Some("hs-owner-007"));
    assert_eq!(
        row.first_assigned_at.as_deref(),
        Some("2027-01-13T02:00:00Z")
    );
    assert_eq!(row.first_assigned_date.as_deref(), Some("2027-01-13"));
    assert_eq!(row.days_to_first_assign, Some(0));
    assert_eq!(
        row.current_since_at.as_deref(),
        Some("2027-01-13T02:00:00Z")
    );

    // r5-d-2: 受注前の 01-10 に m-006 が入り、01-14T03:00 に空にした。
    let (_, row) = &rows[2];
    assert_eq!(row.state, cs::AssignmentState::Unassigned);
    assert_eq!(row.consultant_member_id, None);
    assert_eq!(row.external_owner_id, None);
    // 受注の時点では担当がいたので、受注の時刻に割り振ったとみなす。
    assert_eq!(
        row.first_assigned_at.as_deref(),
        Some("2027-01-14T01:00:00Z")
    );
    assert_eq!(row.first_assigned_date.as_deref(), Some("2027-01-14"));
    assert_eq!(row.days_to_first_assign, Some(0));
    assert_eq!(row.current_since_at, None);

    // r5-d-4: HubSpot に担当はいるが対応表に無い。
    let (_, row) = &rows[3];
    assert_eq!(row.state, cs::AssignmentState::Unmapped);
    assert_eq!(row.consultant_member_id, None);
    assert_eq!(row.external_owner_id.as_deref(), Some("hs-owner-999"));

    // 負荷。
    let conn = db::open(&path).unwrap();
    assert_eq!(cs::open_load(&conn, "m-006", "2027-01-15").unwrap(), 0);
    assert_eq!(cs::open_load(&conn, "m-007", "2027-01-15").unwrap(), 1);
}

#[test]
fn 割り振りの状態_2027年1月17日() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let rows = status_rows(&path, "2027-01-17");

    assert_eq!(
        rows.iter().map(|(key, _)| key.as_str()).collect::<Vec<_>>(),
        vec!["r4-d-1", "r5-d-1", "r5-d-2", "r5-d-3", "r5-d-4"]
    );

    // r5-d-1: 01-17 に m-006 に替わった。初めて割り振った時刻は変わらない。
    let (_, row) = &rows[1];
    assert_eq!(row.state, cs::AssignmentState::Assigned);
    assert_eq!(row.consultant_member_id.as_deref(), Some("m-006"));
    assert_eq!(
        row.first_assigned_at.as_deref(),
        Some("2027-01-13T02:00:00Z")
    );
    assert_eq!(
        row.current_since_at.as_deref(),
        Some("2027-01-17T00:00:00Z")
    );

    // r5-d-3: 01-16 に受注し、01-16T02:00 に m-006 が入った。
    let (_, row) = &rows[3];
    assert_eq!(row.state, cs::AssignmentState::Assigned);
    assert_eq!(row.consultant_member_id.as_deref(), Some("m-006"));
    assert_eq!(
        row.first_assigned_at.as_deref(),
        Some("2027-01-16T02:00:00Z")
    );
    assert_eq!(row.first_assigned_date.as_deref(), Some("2027-01-16"));
    assert_eq!(row.days_to_first_assign, Some(0));
    assert_eq!(
        row.current_since_at.as_deref(),
        Some("2027-01-16T02:00:00Z")
    );

    let conn = db::open(&path).unwrap();
    assert_eq!(cs::open_load(&conn, "m-006", "2027-01-17").unwrap(), 2);
    assert_eq!(cs::open_load(&conn, "m-007", "2027-01-17").unwrap(), 0);
}

#[test]
fn 割り振りの状態_2027年1月20日() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let rows = status_rows(&path, "2027-01-20");

    assert_eq!(rows.len(), 6);
    let (key, row) = &rows[0];
    assert_eq!(key, "sample-d-3");
    assert_eq!(row.state, cs::AssignmentState::Assigned);
    assert_eq!(row.consultant_member_id.as_deref(), Some("m-006"));
    assert_eq!(row.first_assigned_date.as_deref(), Some("2027-01-20"));
    assert_eq!(row.days_to_first_assign, Some(0));
}

#[test]
fn 同じデータベースで前の日を見直しても結果は変わらない() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);

    let first = status_rows(&path, "2027-01-15");
    let later = status_rows(&path, "2027-01-17");
    let again = status_rows(&path, "2027-01-15");

    assert_ne!(first, later);
    // 後の日の記録を見ない。
    assert_eq!(first, again);
}

// ---------------------------------------------------------------------
// 自動の分類
// ---------------------------------------------------------------------

#[test]
fn 自動の分類は4行() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();

    assert_eq!(cs::classify_auto(&mut conn, NOW_CLASSIFY).unwrap(), 4);
    assert_eq!(
        query(
            &path,
            "SELECT d.hubspot_deal_id, c.axis, c.value, c.method, c.decided_by, c.decided_at
               FROM ops_v_cs_current_classification c
               JOIN ops_cs_engagements e ON e.engagement_id = c.engagement_id
               JOIN ops_deals d ON d.deal_id = e.deal_id
              ORDER BY d.hubspot_deal_id, c.axis"
        ),
        to_strings(&[
            vec![
                "r4-d-1",
                "contract_round",
                "first",
                "auto",
                "auto:v1",
                NOW_CLASSIFY,
            ],
            vec![
                "r4-d-1",
                "contract_type",
                "FS-新規契約",
                "auto",
                "auto:v1",
                NOW_CLASSIFY,
            ],
            vec![
                "r5-d-1",
                "contract_round",
                "repeat",
                "auto",
                "auto:v1",
                NOW_CLASSIFY,
            ],
            vec![
                "r5-d-1",
                "contract_type",
                "CS-継続契約",
                "auto",
                "auto:v1",
                NOW_CLASSIFY,
            ],
        ])
    );
    // r5-d-2 は値が候補に無いので書かない。取引 3・r5-d-3・r5-d-4 は項目が無いので書かない。
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_cs_classifications"),
        4
    );

    // 同じ now の 1 秒後にもう一度呼んでも、同じ値は書かない。
    assert_eq!(
        cs::classify_auto(&mut conn, "2027-01-15T00:00:01Z").unwrap(),
        0
    );
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_cs_classifications"),
        4
    );
}

#[test]
fn 人が決めた分類は自動で上書きしない() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let engagement_id = engagement_id_of(&path, "r4-d-1");

    assert_eq!(cs::classify_auto(&mut conn, NOW_CLASSIFY).unwrap(), 4);
    cs::classify_manual(
        &mut conn,
        engagement_id,
        "contract_round",
        "repeat",
        "m-006",
        "2027-01-15T01:00:00Z",
    )
    .unwrap();

    // 自動を呼んでも、人が決めた分類のまま。
    assert_eq!(
        cs::classify_auto(&mut conn, "2027-01-15T02:00:00Z").unwrap(),
        0
    );
    assert_eq!(
        current(&path, "r4-d-1", "contract_round"),
        Some(row(&["repeat", "manual", "m-006", "2027-01-15T01:00:00Z"]))
    );
    // 人が確かめた記録として、同じ値でも書く（履歴は残る）。
    assert_eq!(
        query(
            &path,
            "SELECT c.value, c.method, c.decided_by, c.decided_at
               FROM ops_cs_classifications c
               JOIN ops_cs_engagements e ON e.engagement_id = c.engagement_id
               JOIN ops_deals d ON d.deal_id = e.deal_id
              WHERE d.hubspot_deal_id = 'r4-d-1' AND c.axis = 'contract_round'
              ORDER BY c.decided_at"
        ),
        to_strings(&[
            vec!["first", "auto", "auto:v1", NOW_CLASSIFY],
            vec!["repeat", "manual", "m-006", "2027-01-15T01:00:00Z"],
        ])
    );
}

#[test]
fn 人の分類のエラーは何も書かない() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let engagement_id = engagement_id_of(&path, "r4-d-1");
    let before = count(&path, "SELECT COUNT(*) FROM ops_cs_classifications");

    // 候補に無い値。
    assert!(cs::classify_manual(
        &mut conn,
        engagement_id,
        "support_pattern",
        "fast",
        "m-006",
        "2027-01-15T01:00:00Z"
    )
    .is_err());
    // 知らない案件。
    assert!(cs::classify_manual(
        &mut conn,
        999,
        "support_pattern",
        "light",
        "m-006",
        "2027-01-15T01:00:00Z"
    )
    .is_err());
    // 知らないメンバー。
    assert!(cs::classify_manual(
        &mut conn,
        engagement_id,
        "support_pattern",
        "light",
        "m-999",
        "2027-01-15T01:00:00Z"
    )
    .is_err());
    // 候補に無い軸。
    assert!(cs::classify_manual(
        &mut conn,
        engagement_id,
        "unknown_axis",
        "light",
        "m-006",
        "2027-01-15T01:00:00Z"
    )
    .is_err());

    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_cs_classifications"),
        before
    );
}

// ---------------------------------------------------------------------
// 進め方の型
// ---------------------------------------------------------------------

#[test]
fn 進め方の型は決まりと既定で決まる() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let engagement_id = engagement_id_of(&path, "r4-d-1");

    // 採用難易度が高い → 重点。
    cs::classify_manual(
        &mut conn,
        engagement_id,
        "hiring_difficulty",
        "high",
        "m-006",
        "2027-01-15T01:00:00Z",
    )
    .unwrap();
    cs::classify_auto(&mut conn, "2027-01-15T01:01:00Z").unwrap();
    assert_eq!(
        current(&path, "r4-d-1", "support_pattern"),
        Some(row(&[
            "intensive",
            "auto",
            "auto:pattern:v1",
            "2027-01-15T01:01:00Z"
        ]))
    );

    // 採用難易度が低い かつ 募集人数が 1 名 → 軽め。
    cs::classify_manual(
        &mut conn,
        engagement_id,
        "hiring_difficulty",
        "low",
        "m-006",
        "2027-01-15T01:02:00Z",
    )
    .unwrap();
    cs::classify_manual(
        &mut conn,
        engagement_id,
        "headcount_band",
        "1",
        "m-006",
        "2027-01-15T01:03:00Z",
    )
    .unwrap();
    cs::classify_auto(&mut conn, "2027-01-15T01:04:00Z").unwrap();
    assert_eq!(
        current(&path, "r4-d-1", "support_pattern"),
        Some(row(&[
            "light",
            "auto",
            "auto:pattern:v1",
            "2027-01-15T01:04:00Z"
        ]))
    );

    // どの行にも当たらない → 既定（標準）。
    cs::classify_manual(
        &mut conn,
        engagement_id,
        "headcount_band",
        "5_9",
        "m-006",
        "2027-01-15T01:05:00Z",
    )
    .unwrap();
    cs::classify_auto(&mut conn, "2027-01-15T01:06:00Z").unwrap();
    assert_eq!(
        current(&path, "r4-d-1", "support_pattern"),
        Some(row(&[
            "standard",
            "auto",
            "auto:pattern:v1",
            "2027-01-15T01:06:00Z"
        ]))
    );

    // 人が決めた型は自動で上書きしない。
    cs::classify_manual(
        &mut conn,
        engagement_id,
        "support_pattern",
        "intensive",
        "m-006",
        "2027-01-15T01:07:00Z",
    )
    .unwrap();
    assert_eq!(
        cs::classify_auto(&mut conn, "2027-01-15T01:08:00Z").unwrap(),
        0
    );
    assert_eq!(
        current(&path, "r4-d-1", "support_pattern"),
        Some(row(&[
            "intensive",
            "manual",
            "m-006",
            "2027-01-15T01:07:00Z"
        ]))
    );
}

#[test]
fn 表の行を変えると結果が変わる() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let other = engagement_id_of(&path, "r5-d-1");

    // 決まりの行（優先 10）の型を standard に変える。
    conn.execute(
        "UPDATE ops_cs_pattern_rules SET pattern = 'standard'
          WHERE rule_version = 1 AND priority = 10",
        [],
    )
    .unwrap();
    cs::classify_manual(
        &mut conn,
        other,
        "hiring_difficulty",
        "high",
        "m-006",
        "2027-01-15T01:00:00Z",
    )
    .unwrap();
    cs::classify_auto(&mut conn, "2027-01-15T01:01:00Z").unwrap();
    assert_eq!(
        current(&path, "r5-d-1", "support_pattern"),
        Some(row(&[
            "standard",
            "auto",
            "auto:pattern:v1",
            "2027-01-15T01:01:00Z"
        ]))
    );

    // 既定を消して、決まりに当たらない案件で自動を呼ぶとエラー（何も書かない）。
    conn.execute(
        "DELETE FROM ops_settings WHERE key = 'cs_pattern.default'",
        [],
    )
    .unwrap();
    let third = engagement_id_of(&path, "r5-d-2");
    cs::classify_manual(
        &mut conn,
        third,
        "hiring_difficulty",
        "low",
        "m-006",
        "2027-01-15T01:02:00Z",
    )
    .unwrap();
    let before = count(&path, "SELECT COUNT(*) FROM ops_cs_classifications");
    assert!(cs::classify_auto(&mut conn, "2027-01-15T01:03:00Z").is_err());
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_cs_classifications"),
        before
    );

    // 決まりの版が壊れていてもエラー（何も書かない）。
    conn.execute(
        "UPDATE ops_settings SET value = 'abc' WHERE key = 'cs_pattern.rule_version'",
        [],
    )
    .unwrap();
    assert!(cs::classify_auto(&mut conn, "2027-01-15T01:04:00Z").is_err());
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_cs_classifications"),
        before
    );
}

#[test]
fn 決まりの版に行が無ければエラーで何も書かない() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();

    // 設定の版（1）の行を消すと、support_pattern が黙って書かれなくなるのでエラーにする。
    conn.execute(
        "DELETE FROM ops_cs_pattern_rules WHERE rule_version = 1",
        [],
    )
    .unwrap();
    let before = count(&path, "SELECT COUNT(*) FROM ops_cs_classifications");
    assert!(cs::classify_auto(&mut conn, NOW_CLASSIFY).is_err());
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_cs_classifications"),
        before
    );
}

// ---------------------------------------------------------------------
// 割り振りの候補
// ---------------------------------------------------------------------

#[test]
fn 候補は未割り振りの案件だけに出る() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let roles_before = count(&path, "SELECT COUNT(*) FROM ops_deal_roles");

    // r4-d-1 と r5-d-2 の 2 件（r5-d-4 は unmapped なので出さない）。
    assert_eq!(
        cs::suggest_assignments(&mut conn, "2027-01-15", NOW_SUGGEST).unwrap(),
        2
    );
    // 候補は 2 人だけ（CS の player が 2 人）。m-007 は r5-d-1 を担当しているので負荷 1。
    assert_eq!(
        suggestion_rows(&path, NOW_SUGGEST),
        to_strings(&[
            vec!["r4-d-1", "1", "m-006", "0", "0", "match:none", "score:v1"],
            vec!["r4-d-1", "2", "m-007", "-1", "1", "match:none", "score:v1"],
            vec!["r5-d-2", "1", "m-006", "0", "0", "match:none", "score:v1"],
            vec!["r5-d-2", "2", "m-007", "-1", "1", "match:none", "score:v1"],
        ])
    );

    // 同じ now でもう一度呼んでも行は増えない。ops_deal_roles も変えない。
    cs::suggest_assignments(&mut conn, "2027-01-15", NOW_SUGGEST).unwrap();
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_cs_assignment_suggestions"),
        4
    );
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_deal_roles"),
        roles_before
    );

    // 負荷は 01-15 の時点（取引 3 は 01-20 受注なので入らない）。
    assert_eq!(cs::open_load(&conn, "m-006", "2027-01-15").unwrap(), 0);
    assert_eq!(cs::open_load(&conn, "m-007", "2027-01-15").unwrap(), 1);
}

#[test]
fn 同じnowで流し直しても候補は混ざらない() {
    let dir = tempfile::tempdir().unwrap();
    let path = specialty_db(&dir);
    let mut conn = db::open(&path).unwrap();

    // 候補の人数 1 で流す（r4-d-1 も r5-d-2 も 1 位は m-006）。
    set_setting(&path, "cs_assign.max_candidates", "1");
    assert_eq!(
        cs::suggest_assignments(&mut conn, "2027-01-15", NOW_SUGGEST).unwrap(),
        2
    );
    let first = suggestion_rows(&path, NOW_SUGGEST);
    assert_eq!(
        first,
        to_strings(&[
            vec!["r4-d-1", "1", "m-006", "1", "0", "match:region", "score:v1"],
            vec!["r5-d-2", "1", "m-006", "0", "0", "match:none", "score:v1"],
        ])
    );

    // 人数を 3 に戻して、同じ now で流し直しても、2 回目は何もしない。
    // 1 回目の候補のまま（主キーが空いている順位 2 に新しい計算の候補が足されない）。
    set_setting(&path, "cs_assign.max_candidates", "3");
    assert_eq!(
        cs::suggest_assignments(&mut conn, "2027-01-15", NOW_SUGGEST).unwrap(),
        2
    );
    assert_eq!(suggestion_rows(&path, NOW_SUGGEST), first);
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_cs_assignment_suggestions"),
        2
    );

    // 別の now の候補は消さない（別の now なら、その時点の計算で出す）。
    set_setting(&path, "cs_assign.max_candidates", "1");
    assert_eq!(
        cs::suggest_assignments(&mut conn, "2027-01-15", "2027-01-15T03:00:00Z").unwrap(),
        2
    );
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_cs_assignment_suggestions"),
        4
    );
    // 同じ now をもう一度流しても、別の now の行はそのまま。
    assert_eq!(
        cs::suggest_assignments(&mut conn, "2027-01-15", NOW_SUGGEST).unwrap(),
        2
    );
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_cs_assignment_suggestions"),
        4
    );
    assert_eq!(
        suggestion_rows(&path, "2027-01-15T03:00:00Z"),
        to_strings(&[
            vec!["r4-d-1", "1", "m-006", "1", "0", "match:region", "score:v1"],
            vec!["r5-d-2", "1", "m-006", "0", "0", "match:none", "score:v1"],
        ])
    );
}

#[test]
fn 間に担当が付いた案件があっても2回目は何も変えない() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();

    assert_eq!(
        cs::suggest_assignments(&mut conn, "2027-01-15", NOW_SUGGEST).unwrap(),
        2
    );
    let first = suggestion_rows(&path, NOW_SUGGEST);
    assert_eq!(
        first,
        to_strings(&[
            vec!["r4-d-1", "1", "m-006", "0", "0", "match:none", "score:v1"],
            vec!["r4-d-1", "2", "m-007", "-1", "1", "match:none", "score:v1"],
            vec!["r5-d-2", "1", "m-006", "0", "0", "match:none", "score:v1"],
            vec!["r5-d-2", "2", "m-007", "-1", "1", "match:none", "score:v1"],
        ])
    );

    // 1 回目と 2 回目の間に、r4-d-1 に担当（m-007）が付く。
    conn.execute(
        "INSERT INTO ops_deal_roles (deal_id, role, member_id, external_owner_id, valid_from_at)
         SELECT deal_id, 'consultant', 'm-007', 'hs-owner-007', '2027-01-15T01:00:00Z'
           FROM ops_deals WHERE hubspot_deal_id = 'r4-d-1'",
        [],
    )
    .unwrap();

    // 同じ now で流し直しても、足さない・消さない（1 回目の候補のまま。違う時点の計算が混ざらない）。
    // 戻り値はその now の候補がある案件の数で、出力される行（2 案件 4 行）とそろう。
    assert_eq!(
        cs::suggest_assignments(&mut conn, "2027-01-15", NOW_SUGGEST).unwrap(),
        2
    );
    assert_eq!(suggestion_rows(&path, NOW_SUGGEST), first);
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_cs_assignment_suggestions"),
        4
    );

    // 別の now なら、その時点の計算で出す（r4-d-1 は担当が付いたので出ない。m-007 の負荷は 2）。
    assert_eq!(
        cs::suggest_assignments(&mut conn, "2027-01-15", "2027-01-15T03:00:00Z").unwrap(),
        1
    );
    assert_eq!(
        suggestion_rows(&path, "2027-01-15T03:00:00Z"),
        to_strings(&[
            vec!["r5-d-2", "1", "m-006", "0", "0", "match:none", "score:v1"],
            vec!["r5-d-2", "2", "m-007", "-2", "2", "match:none", "score:v1"],
        ])
    );
    // 1 回目の now の行は消さない。
    assert_eq!(suggestion_rows(&path, NOW_SUGGEST), first);
}

#[test]
fn 得意の重みの軸が未知ならエラーで行が増えない() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let before = count(&path, "SELECT COUNT(*) FROM ops_cs_assignment_suggestions");

    // ops_cs_class_axes に無い軸の重みキーはエラー（黙って一致しないままにしない）。
    conn.execute(
        "INSERT INTO ops_settings (key, value, note)
         VALUES ('cs_assign.match_weight.unknown_axis', '1', NULL)",
        [],
    )
    .unwrap();
    assert!(cs::suggest_assignments(&mut conn, "2027-01-15", NOW_SUGGEST).is_err());
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_cs_assignment_suggestions"),
        before
    );
}

#[test]
fn 得意があると加点される() {
    let dir = tempfile::tempdir().unwrap();
    let path = specialty_db(&dir);
    let mut conn = db::open(&path).unwrap();

    assert_eq!(
        cs::suggest_assignments(&mut conn, "2027-01-15", "2027-01-15T03:00:00Z").unwrap(),
        2
    );
    assert_eq!(
        suggestion_rows(&path, "2027-01-15T03:00:00Z"),
        to_strings(&[
            // 点数が同じなので、負荷の少ない方が先。
            vec!["r4-d-1", "1", "m-006", "1", "0", "match:region", "score:v1"],
            vec![
                "r4-d-1",
                "2",
                "m-007",
                "1",
                "1",
                "match:job_category",
                "score:v1"
            ],
            // 分類が無い案件は一致なし。
            vec!["r5-d-2", "1", "m-006", "0", "0", "match:none", "score:v1"],
            vec!["r5-d-2", "2", "m-007", "-1", "1", "match:none", "score:v1"],
        ])
    );
}

#[test]
fn 重みと候補の人数を変えると結果が変わる() {
    let dir = tempfile::tempdir().unwrap();
    let path = specialty_db(&dir);
    let mut conn = db::open(&path).unwrap();

    // 職種の重みを 4 にする。
    set_setting(&path, "cs_assign.match_weight.job_category", "4");
    assert_eq!(
        cs::suggest_assignments(&mut conn, "2027-01-15", "2027-01-15T04:00:00Z").unwrap(),
        2
    );
    assert_eq!(
        suggestion_rows(&path, "2027-01-15T04:00:00Z"),
        to_strings(&[
            vec![
                "r4-d-1",
                "1",
                "m-007",
                "3",
                "1",
                "match:job_category",
                "score:v1"
            ],
            vec!["r4-d-1", "2", "m-006", "1", "0", "match:region", "score:v1"],
            vec!["r5-d-2", "1", "m-006", "0", "0", "match:none", "score:v1"],
            vec!["r5-d-2", "2", "m-007", "-1", "1", "match:none", "score:v1"],
        ])
    );

    // 候補の人数を 1 にする（各案件 1 人）。
    set_setting(&path, "cs_assign.max_candidates", "1");
    assert_eq!(
        cs::suggest_assignments(&mut conn, "2027-01-15", "2027-01-15T05:00:00Z").unwrap(),
        2
    );
    assert_eq!(
        suggestion_rows(&path, "2027-01-15T05:00:00Z"),
        to_strings(&[
            vec![
                "r4-d-1",
                "1",
                "m-007",
                "3",
                "1",
                "match:job_category",
                "score:v1"
            ],
            vec!["r5-d-2", "1", "m-006", "0", "0", "match:none", "score:v1"],
        ])
    );
    // 前の候補は消さない。
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_cs_assignment_suggestions"),
        6
    );

    // 負荷の重みが整数でなければエラー（行が増えない）。
    set_setting(&path, "cs_assign.load_weight", "abc");
    assert!(cs::suggest_assignments(&mut conn, "2027-01-15", "2027-01-15T06:00:00Z").is_err());
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_cs_assignment_suggestions"),
        6
    );

    // 得意の重みが整数でなければエラー（行が増えない）。
    set_setting(&path, "cs_assign.load_weight", "1");
    set_setting(&path, "cs_assign.match_weight.region", "x");
    assert!(cs::suggest_assignments(&mut conn, "2027-01-15", "2027-01-15T07:00:00Z").is_err());
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_cs_assignment_suggestions"),
        6
    );
}

#[test]
fn 退職した人は候補に出ない() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();

    conn.execute(
        "UPDATE ops_members SET left_on = '2027-01-15' WHERE member_id = 'm-007'",
        [],
    )
    .unwrap();
    assert_eq!(
        cs::suggest_assignments(&mut conn, "2027-01-15", NOW_SUGGEST).unwrap(),
        2
    );
    assert_eq!(
        suggestion_rows(&path, NOW_SUGGEST),
        to_strings(&[
            vec!["r4-d-1", "1", "m-006", "0", "0", "match:none", "score:v1"],
            vec!["r5-d-2", "1", "m-006", "0", "0", "match:none", "score:v1"],
        ])
    );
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
    let (code, _, err) = run_cli(
        &[
            "ingest",
            "--db",
            db,
            "--file",
            fixture("rl04.jsonl").to_str().unwrap(),
        ],
        NOW_RL04,
    );
    assert_eq!(code, 0, "{err}");
    let (code, _, err) = run_cli(
        &[
            "ingest",
            "--db",
            db,
            "--file",
            fixture("rl05.jsonl").to_str().unwrap(),
        ],
        NOW_RL05,
    );
    assert_eq!(code, 0, "{err}");
    let (code, _, err) = run_cli(&["derive-events", "--db", db], NOW_RL05);
    assert_eq!(code, 0, "{err}");

    let (code, out, err) = run_cli(&["cs-sync", "--db", db], NOW_RL05);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "created=6\n");

    let (code, out, err) = run_cli(&["cs-classify", "--db", db], NOW_CLASSIFY);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "written=4\n");

    let (code, out, err) = run_cli(
        &["cs-suggest", "--db", db, "--as-of", "2027-01-15"],
        NOW_SUGGEST,
    );
    assert_eq!(code, 0, "{err}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.first().copied(), Some("engagements=2"));
    // engagement_id は環境で決まるので、2 列目以降だけを比べる。
    let tails: Vec<&str> = lines[1..]
        .iter()
        .map(|line| line.split_once('|').map(|(_, tail)| tail).unwrap_or(""))
        .collect();
    assert_eq!(
        tails,
        vec![
            "1|m-006|0|0|match:none",
            "2|m-007|-1|1|match:none",
            "1|m-006|0|0|match:none",
            "2|m-007|-1|1|match:none",
        ]
    );
}

#[test]
fn cli_cs_status() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let db = path.to_str().unwrap();

    let (code, out, err) = run_cli(
        &["cs-status", "--db", db, "--as-of", "2027-01-15"],
        NOW_RL05,
    );
    assert_eq!(code, 0, "{err}");
    // engagement_id は環境で決まるので、2 列目以降だけを比べる（NULL は空）。
    let tails: Vec<&str> = out
        .lines()
        .map(|line| line.split_once('|').map(|(_, tail)| tail).unwrap_or(""))
        .collect();
    assert_eq!(
        tails,
        vec![
            "unassigned|||",
            "assigned|m-007|2027-01-13|0",
            "unassigned||2027-01-14|0",
            "unmapped||2027-01-14|0",
        ]
    );

    // --as-of が無いときは使い方（終了コード 2）、形が違うときはエラー（終了コード 1）。
    let (code, _, _) = run_cli(&["cs-status", "--db", db], NOW_RL05);
    assert_eq!(code, 2);
    let (code, _, _) = run_cli(&["cs-status", "--db", db, "--as-of", "2027-1-15"], NOW_RL05);
    assert_eq!(code, 1);
}

#[test]
fn cli_人の分類() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let db = path.to_str().unwrap();
    let engagement_id = engagement_id_of(&path, "r4-d-1");
    let id = engagement_id.to_string();

    let (code, out, err) = run_cli(
        &[
            "cs-classify",
            "--db",
            db,
            "--engagement",
            &id,
            "--axis",
            "hiring_difficulty",
            "--value",
            "high",
            "--member",
            "m-006",
        ],
        "2027-01-15T01:00:00Z",
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "written=1\n");

    // 候補に無い値はエラー（終了コード 1）で、何も書かない。
    let before = count(&path, "SELECT COUNT(*) FROM ops_cs_classifications");
    let (code, _, _) = run_cli(
        &[
            "cs-classify",
            "--db",
            db,
            "--engagement",
            &id,
            "--axis",
            "support_pattern",
            "--value",
            "fast",
            "--member",
            "m-006",
        ],
        "2027-01-15T01:01:00Z",
    );
    assert_eq!(code, 1);
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_cs_classifications"),
        before
    );

    // 4 項目の一部だけのときは使い方（終了コード 2）。
    let (code, _, _) = run_cli(
        &["cs-classify", "--db", db, "--engagement", &id],
        "2027-01-15T01:02:00Z",
    );
    assert_eq!(code, 2);
}
