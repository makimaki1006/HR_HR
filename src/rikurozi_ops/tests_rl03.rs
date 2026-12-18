//! RL03 のテスト。
//!
//! テストごとに一時ディレクトリの DB を作る（`migrate` → `load_sample`）。
//! `now` は `2027-01-12T03:00:00Z` に固定する。

use super::{db, ingest};
use rusqlite::types::Value;
use rusqlite::Connection;
use std::path::{Path, PathBuf};

const NOW: &str = "2027-01-12T03:00:00Z";

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/rikurozi_ops/fixtures/ingest")
        .join(name)
}

/// 一時ディレクトリに、 migrate → load_sample した DB を作る。
fn sample_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("ops.db");
    {
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW).unwrap();
        db::load_sample(&mut conn).unwrap();
    }
    path
}

/// サンプルファイルの先頭 `lines` 行だけを、別のファイルに書く。
fn head_of(dir: &tempfile::TempDir, name: &str, lines: usize) -> PathBuf {
    let text = std::fs::read_to_string(fixture(name)).unwrap();
    let head: String = text
        .lines()
        .take(lines)
        .map(|line| format!("{line}\n"))
        .collect();
    let path = dir.path().join(format!("head_{name}"));
    std::fs::write(&path, head).unwrap();
    path
}

fn ingest_into(path: &Path, file: &Path) -> ingest::IngestSummary {
    let mut conn = db::open(path).unwrap();
    ingest::ingest_file(&mut conn, file, NOW).unwrap()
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

fn to_strings(rows: &[Vec<&str>]) -> Vec<Vec<String>> {
    rows.iter()
        .map(|row| row.iter().map(|s| s.to_string()).collect())
        .collect()
}

/// 順不同で比べる。
fn sorted(mut rows: Vec<Vec<String>>) -> Vec<Vec<String>> {
    rows.sort();
    rows
}

fn count(path: &Path, sql: &str) -> i64 {
    let conn = db::open(path).unwrap();
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

/// 取り込んだ活動（`raw_id` が有るもの）の中身。取引は HubSpot の ID で見る。
const ACTIVITIES_SQL: &str = "SELECT a.source, a.source_activity_id, a.activity_type, a.member_id,
        COALESCE(d.hubspot_deal_id, ''), a.occurred_at, a.occurred_date, COALESCE(a.duration_sec, -1),
        COALESCE(a.direction, ''), COALESCE(a.call_result, ''), COALESCE(a.counterpart_tail, ''),
        COALESCE(a.deal_via, '')
   FROM ops_activities a
   LEFT JOIN ops_deals d ON d.deal_id = a.deal_id
  WHERE a.raw_id IS NOT NULL
  ORDER BY a.source, a.source_activity_id";

/// `ops_call_matches` に (zl-2 の活動, ing-call-1 の活動) を 1 行入れる。
fn insert_call_match(path: &Path) {
    let conn = db::open(path).unwrap();
    conn.execute(
        "INSERT INTO ops_call_matches (zoom_activity_id, hubspot_activity_id, method, matched_at)
         VALUES (
           (SELECT activity_id FROM ops_activities WHERE source = 'zoom_phone' AND source_activity_id = 'zl-2'),
           (SELECT activity_id FROM ops_activities WHERE source = 'hubspot' AND source_activity_id = 'ing-call-1'),
           'tail9_3min:v1', ?1)",
        [NOW],
    )
    .unwrap();
}

// ---------------------------------------------------------------------
// batch1
// ---------------------------------------------------------------------

#[test]
fn batch1_の件数と理由コード() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    let summary = ingest_into(&path, &fixture("batch1.jsonl"));

    assert_eq!(summary.lines_total, 12);
    assert_eq!(summary.applied, 6);
    assert_eq!(summary.rejected, 2);
    assert_eq!(summary.pending_ref, 1);
    assert_eq!(summary.stale, 0);
    assert_eq!(summary.errors, 3);

    // 理由コードだけ。行の中身（`not json`・`SIDEWAYS` など）はどの列にも無い。
    let errors = query(
        &path,
        &format!(
            "SELECT run_id, line_no, error_code FROM ops_ingest_errors
              WHERE run_id = {} ORDER BY line_no",
            summary.run_id
        ),
    );
    let run = summary.run_id.to_string();
    assert_eq!(
        errors,
        to_strings(&[
            vec![run.as_str(), "4", "invalid_json"],
            vec![run.as_str(), "5", "missing_field"],
            vec![run.as_str(), "7", "invalid_time"],
            vec![run.as_str(), "11", "invalid_value"],
            vec![run.as_str(), "12", "unsupported_type"],
        ])
    );
    assert_eq!(
        count(
            &path,
            "SELECT COUNT(*) FROM ops_ingest_errors
              WHERE error_code LIKE '%SIDEWAYS%' OR error_code LIKE '%not json%'"
        ),
        0
    );

    let runs = query(
        &path,
        "SELECT run_id, file_name, started_at, finished_at, lines_total, applied, rejected,
                pending_ref, stale, errors
           FROM ops_ingest_runs",
    );
    assert_eq!(
        runs,
        to_strings(&[vec![
            run.as_str(),
            "batch1.jsonl",
            NOW,
            NOW,
            "12",
            "6",
            "2",
            "1",
            "0",
            "3"
        ]])
    );
}

#[test]
fn batch1_のrawの状態() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    ingest_into(&path, &fixture("batch1.jsonl"));

    assert_eq!(
        query(
            &path,
            "SELECT status, COUNT(*) FROM ops_raw_records GROUP BY status ORDER BY status"
        ),
        to_strings(&[
            vec!["applied", "6"],
            vec!["pending_ref", "1"],
            vec!["rejected", "2"],
        ])
    );
    assert_eq!(
        query(
            &path,
            "SELECT source, object_type, external_id, status, COALESCE(error_code, ''), COALESCE(source_updated_at, '')
               FROM ops_raw_records ORDER BY raw_id"
        ),
        to_strings(&[
            vec!["hubspot", "company", "ing-c-1", "applied", "", "2027-01-10T00:00:00.000000Z"],
            vec!["hubspot", "call", "ing-call-1", "applied", "", ""],
            vec!["hubspot", "deal", "ing-d-1", "applied", "", "2027-01-10T00:00:00.000000Z"],
            vec!["zoom_phone", "call_log", "zl-2", "applied", "", ""],
            vec!["zoom_phone", "call_log", "zl-3", "rejected", "invalid_time", ""],
            vec!["zoom_phone", "call_log", "zl-4", "applied", "", ""],
            vec!["hubspot", "deal_history", "ing-d-1", "applied", "", "2027-01-11T02:00:00.000000Z"],
            vec![
                "hubspot",
                "deal_link",
                "ing-d-1:ing-d-2:accounting",
                "pending_ref",
                "missing_deal",
                ""
            ],
            vec!["hubspot", "call", "ing-call-2", "rejected", "invalid_value", ""],
        ])
    );
    // 参照待ちの版は、受理した版が無い記録には作らない。
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_raw_pending"), 0);
}

#[test]
fn batch1_の取引と項目と履歴() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    ingest_into(&path, &fixture("batch1.jsonl"));

    assert_eq!(
        query(
            &path,
            "SELECT d.hubspot_deal_id, d.name, d.pipeline, d.stage, COALESCE(d.owner_member_id, ''),
                    COALESCE(c.hubspot_company_id, ''), d.created_at
               FROM ops_deals d LEFT JOIN ops_companies c ON c.company_id = d.company_id
              WHERE d.hubspot_deal_id = 'ing-d-1'"
        ),
        to_strings(&[vec![
            "ing-d-1",
            "架空商事_本社",
            "default",
            "appointmentscheduled",
            "m-002",
            "ing-c-1",
            "2027-01-10T00:00:00Z"
        ]])
    );

    // 許可した名前だけ（`unknown_prop` は無い）。
    assert_eq!(
        query(
            &path,
            "SELECT p.name, COALESCE(p.value, '') FROM ops_deal_properties p
               JOIN ops_deals d ON d.deal_id = p.deal_id
              WHERE d.hubspot_deal_id = 'ing-d-1' ORDER BY p.name"
        ),
        to_strings(&[
            vec!["contract_type", "FS-新規契約"],
            vec!["number_of_sales", "1"]
        ])
    );

    assert_eq!(
        query(
            &path,
            "SELECT h.pipeline, h.stage, h.entered_at, h.entered_date FROM ops_deal_stage_history h
               JOIN ops_deals d ON d.deal_id = h.deal_id
              WHERE d.hubspot_deal_id = 'ing-d-1' ORDER BY h.entered_at"
        ),
        to_strings(&[
            vec![
                "default",
                "appointmentscheduled",
                "2027-01-10T00:00:00Z",
                "2027-01-10"
            ],
            vec![
                "default",
                "1435377571",
                "2027-01-11T01:05:00Z",
                "2027-01-11"
            ],
        ])
    );
    // 役割は対応するキーだけ（`unknown_role` は捨てる）。
    assert_eq!(
        query(
            &path,
            "SELECT r.role, COALESCE(r.member_id, ''), COALESCE(r.external_owner_id, ''), r.valid_from_at
               FROM ops_deal_roles r JOIN ops_deals d ON d.deal_id = r.deal_id
              WHERE d.hubspot_deal_id = 'ing-d-1'"
        ),
        to_strings(&[vec!["owner", "m-002", "hs-owner-002", "2027-01-10T00:00:00Z"]])
    );
    assert_eq!(
        query(
            &path,
            "SELECT h.name, COALESCE(h.value, ''), h.changed_at FROM ops_deal_property_history h
               JOIN ops_deals d ON d.deal_id = h.deal_id
              WHERE d.hubspot_deal_id = 'ing-d-1'"
        ),
        to_strings(&[vec!["bpo_51", "true", "2027-01-11T01:06:00Z"]])
    );
}

#[test]
fn batch1_の活動() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    ingest_into(&path, &fixture("batch1.jsonl"));

    assert_eq!(
        query(&path, ACTIVITIES_SQL),
        to_strings(&[
            vec![
                "hubspot",
                "ing-call-1",
                "call",
                "m-002",
                "ing-d-1",
                "2027-01-11T01:00:00Z",
                "2027-01-11",
                "65",
                "outbound",
                "connected",
                "000000001",
                "direct"
            ],
            vec![
                "zoom_phone",
                "zl-2",
                "call",
                "m-002",
                "",
                "2027-01-11T01:00:30Z",
                "2027-01-11",
                "65",
                "outbound",
                "connected",
                "000000001",
                ""
            ],
            vec![
                "zoom_phone",
                "zl-4",
                "call",
                "",
                "",
                "2027-01-11T02:00:00Z",
                "2027-01-11",
                "-1",
                "outbound",
                "no_answer",
                "000000002",
                ""
            ],
        ])
    );

    // 本文は `ops_activity_bodies` に分ける。
    assert_eq!(
        query(
            &path,
            "SELECT b.body_text FROM ops_activity_bodies b
               JOIN ops_activities a ON a.activity_id = b.activity_id
              WHERE a.source = 'hubspot' AND a.source_activity_id = 'ing-call-1'"
        ),
        to_strings(&[vec!["架空の通話メモ"]])
    );
}

#[test]
fn batch1_のrawからcoreをたどれる() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    ingest_into(&path, &fixture("batch1.jsonl"));

    // zl-2 の raw → ops_raw_links → ops_activities の 1 行。ops_activities.raw_id と一致する。
    assert_eq!(
        query(
            &path,
            "SELECT a.source, a.source_activity_id, a.raw_id, l.raw_id
               FROM ops_raw_links l
               JOIN ops_activities a ON a.activity_id = CAST(l.core_key AS INTEGER)
              WHERE l.core_table = 'ops_activities'
                AND l.raw_id = (SELECT raw_id FROM ops_raw_records
                                 WHERE source = 'zoom_phone' AND object_type = 'call_log' AND external_id = 'zl-2')"
        ),
        to_strings(&[vec!["zoom_phone", "zl-2", "4", "4"]])
    );

    // ing-d-1 の取引の raw → ops_deals の 1 行と ops_deal_properties の 2 行。
    assert_eq!(
        query(
            &path,
            "SELECT core_table, COUNT(*) FROM ops_raw_links
              WHERE raw_id = (SELECT raw_id FROM ops_raw_records
                               WHERE source = 'hubspot' AND object_type = 'deal' AND external_id = 'ing-d-1')
              GROUP BY core_table ORDER BY core_table"
        ),
        to_strings(&[vec!["ops_deal_properties", "2"], vec!["ops_deals", "1"]])
    );
    assert_eq!(
        query(
            &path,
            "SELECT l.core_key, d.hubspot_deal_id FROM ops_raw_links l
               JOIN ops_deals d ON d.deal_id = CAST(l.core_key AS INTEGER)
              WHERE l.core_table = 'ops_deals'
                AND l.raw_id = (SELECT raw_id FROM ops_raw_records
                                 WHERE source = 'hubspot' AND object_type = 'deal' AND external_id = 'ing-d-1')"
        ),
        to_strings(&[vec!["7", "ing-d-1"]])
    );
}

#[test]
fn batch1_の未対応の活動が増える() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    let before = count(&path, "SELECT COUNT(*) FROM ops_v_unmapped_activities");
    ingest_into(&path, &fixture("batch1.jsonl"));

    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_v_unmapped_activities"),
        before + 1
    );
    assert_eq!(
        query(
            &path,
            "SELECT day, source, activity_type, activity_count FROM ops_v_unmapped_activities
              WHERE day = '2027-01-11'"
        ),
        to_strings(&[vec!["2027-01-11", "zoom_phone", "call", "1"]])
    );
}

// ---------------------------------------------------------------------
// batch2
// ---------------------------------------------------------------------

#[test]
fn batch2_の件数と取引() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    ingest_into(&path, &fixture("batch1.jsonl"));
    let summary = ingest_into(&path, &fixture("batch2.jsonl"));

    assert_eq!(summary.lines_total, 6);
    assert_eq!(summary.applied, 4);
    assert_eq!(summary.rejected, 1);
    assert_eq!(summary.pending_ref, 0);
    assert_eq!(summary.stale, 1);
    assert_eq!(summary.errors, 0);

    // 行 1 の古い更新では変わっていない。null で空にした項目・書かなかった項目。
    assert_eq!(
        query(
            &path,
            "SELECT d.hubspot_deal_id, d.name, d.pipeline, d.stage, COALESCE(d.owner_member_id, ''),
                    COALESCE(c.hubspot_company_id, ''), d.created_at
               FROM ops_deals d LEFT JOIN ops_companies c ON c.company_id = d.company_id
              WHERE d.hubspot_deal_id = 'ing-d-1'"
        ),
        to_strings(&[vec![
            "ing-d-1",
            "架空商事_本社",
            "default",
            "1366400580",
            "",
            "ing-c-1",
            "2027-01-10T00:00:00Z"
        ]])
    );
    assert_eq!(
        query(
            &path,
            "SELECT p.name, COALESCE(p.value, '') FROM ops_deal_properties p
               JOIN ops_deals d ON d.deal_id = p.deal_id
              WHERE d.hubspot_deal_id = 'ing-d-1' ORDER BY p.name"
        ),
        to_strings(&[
            vec!["contract_type", "FS-新規契約"],
            vec!["number_of_sales", ""]
        ])
    );

    // batch1 行 10 のつながりが、この回の最後反映し直しで applied になる。
    assert_eq!(
        query(
            &path,
            "SELECT f.hubspot_deal_id, t.hubspot_deal_id, l.link_type, l.source
               FROM ops_deal_links l
               JOIN ops_deals f ON f.deal_id = l.from_deal_id
               JOIN ops_deals t ON t.deal_id = l.to_deal_id
              WHERE f.hubspot_deal_id = 'ing-d-1'"
        ),
        to_strings(&[vec!["ing-d-1", "ing-d-2", "accounting", "hubspot"]])
    );
    assert_eq!(
        query(
            &path,
            "SELECT status, COALESCE(error_code, '') FROM ops_raw_records
              WHERE source = 'hubspot' AND object_type = 'deal_link'"
        ),
        to_strings(&[vec!["applied", ""]])
    );
}

#[test]
fn batch2_の訂正と不変() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    ingest_into(&path, &fixture("batch1.jsonl"));
    let before = query(
        &path,
        "SELECT payload_json FROM ops_raw_records
          WHERE source = 'zoom_phone' AND object_type = 'call_log' AND external_id = 'zl-2'",
    );
    let summary = ingest_into(&path, &fixture("batch2.jsonl"));

    // zl-3（訂正）: rejected の raw が applied になり、活動ができる。
    assert_eq!(
        query(
            &path,
            "SELECT status, COALESCE(error_code, '') FROM ops_raw_records
              WHERE source = 'zoom_phone' AND object_type = 'call_log' AND external_id = 'zl-3'"
        ),
        to_strings(&[vec!["applied", ""]])
    );
    assert_eq!(
        query(
            &path,
            "SELECT source, source_activity_id, member_id, occurred_at, direction, call_result,
                    COALESCE(counterpart_tail, '')
               FROM ops_activities WHERE source = 'zoom_phone' AND source_activity_id = 'zl-3'"
        ),
        to_strings(&[vec![
            "zoom_phone",
            "zl-3",
            "m-003",
            "2027-01-11T01:30:00Z",
            "outbound",
            "no_answer",
            "000000003"
        ]])
    );

    // zl-2: 既存が applied なので、不正な版では raw も core も変えない。
    assert_eq!(
        query(
            &path,
            "SELECT payload_json FROM ops_raw_records
              WHERE source = 'zoom_phone' AND object_type = 'call_log' AND external_id = 'zl-2'"
        ),
        before
    );
    assert_eq!(
        query(
            &path,
            "SELECT direction, occurred_at FROM ops_activities
              WHERE source = 'zoom_phone' AND source_activity_id = 'zl-2'"
        ),
        to_strings(&[vec!["outbound", "2027-01-11T01:00:30Z"]])
    );
    assert_eq!(
        query(
            &path,
            &format!(
                "SELECT line_no, error_code FROM ops_ingest_errors WHERE run_id = {} ORDER BY line_no",
                summary.run_id
            )
        ),
        to_strings(&[vec!["5", "invalid_value"]])
    );
}

// ---------------------------------------------------------------------
// batch3
// ---------------------------------------------------------------------

#[test]
fn batch3_の件数と重ねた版() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    ingest_into(&path, &fixture("batch1.jsonl"));
    ingest_into(&path, &fixture("batch2.jsonl"));
    insert_call_match(&path);
    let summary = ingest_into(&path, &fixture("batch3.jsonl"));

    assert_eq!(summary.lines_total, 8);
    assert_eq!(summary.applied, 6);
    assert_eq!(summary.rejected, 1);
    assert_eq!(summary.pending_ref, 0);
    assert_eq!(summary.stale, 1);
    assert_eq!(summary.errors, 0);
    assert_eq!(
        query(
            &path,
            &format!(
                "SELECT line_no, error_code FROM ops_ingest_errors WHERE run_id = {} ORDER BY line_no",
                summary.run_id
            )
        ),
        to_strings(&[vec!["3", "invalid_time"]])
    );
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_raw_pending"), 0);

    // 行 1 と行 2 を重ねた版が反映される。書かなかった項目はそのまま。
    assert_eq!(
        query(
            &path,
            "SELECT d.hubspot_deal_id, d.name, d.stage, COALESCE(d.owner_member_id, ''),
                    COALESCE(c.hubspot_company_id, '')
               FROM ops_deals d LEFT JOIN ops_companies c ON c.company_id = d.company_id
              WHERE d.hubspot_deal_id = 'ing-d-1'"
        ),
        to_strings(&[vec![
            "ing-d-1",
            "架空商事_本社",
            "1435377571",
            "m-003",
            "ing-c-9"
        ]])
    );
    assert_eq!(
        query(
            &path,
            "SELECT p.name, COALESCE(p.value, '') FROM ops_deal_properties p
               JOIN ops_deals d ON d.deal_id = p.deal_id
              WHERE d.hubspot_deal_id = 'ing-d-1' ORDER BY p.name"
        ),
        to_strings(&[
            vec!["contract_type", "FS-新規契約"],
            vec!["number_of_sales", ""]
        ])
    );
    assert_eq!(
        query(
            &path,
            "SELECT source_updated_at, payload_json FROM ops_raw_records
              WHERE source = 'hubspot' AND object_type = 'deal' AND external_id = 'ing-d-1'"
        ),
        to_strings(&[vec![
            "2027-01-13T00:00:00.000002Z",
            "{\"source\":\"hubspot\",\"object_type\":\"deal\",\"external_id\":\"ing-d-1\",\"source_updated_at\":\"2027-01-13T00:00:00.000002Z\",\"data\":{\"stage\":\"1435377571\",\"company_id\":\"ing-c-9\",\"owner_id\":\"hs-owner-003\"}}"
        ]])
    );

    // 同じ時刻（6 桁にそろえると行 5 と同じ）は、後に届いた方を新しいとする。
    assert_eq!(
        query(
            &path,
            "SELECT name FROM ops_companies WHERE hubspot_company_id = 'ing-c-9'"
        ),
        to_strings(&[vec!["架空物産_改"]])
    );

    // 訂正で時刻が変わったので、照合の行は消える。
    assert_eq!(
        query(
            &path,
            "SELECT occurred_at FROM ops_activities
              WHERE source = 'zoom_phone' AND source_activity_id = 'zl-2'"
        ),
        to_strings(&[vec!["2027-01-11T01:00:40Z"]])
    );
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_call_matches"), 0);

    // コンタクト経由の取引。
    assert_eq!(
        query(
            &path,
            "SELECT a.source_activity_id, d.hubspot_deal_id, COALESCE(a.deal_via, '')
               FROM ops_activities a LEFT JOIN ops_deals d ON d.deal_id = a.deal_id
              WHERE a.source = 'hubspot' AND a.source_activity_id = 'ing-call-3'"
        ),
        to_strings(&[vec!["ing-call-3", "ing-d-2", "contact"]])
    );
}

#[test]
fn batch3_の途中で止めた状態() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    ingest_into(&path, &fixture("batch1.jsonl"));
    ingest_into(&path, &fixture("batch2.jsonl"));

    // 行 5（会社）の前で止めた状態を作る。
    let summary = ingest_into(&path, &head_of(&dir, "batch3.jsonl", 2));
    assert_eq!(summary.lines_total, 2);
    assert_eq!(summary.applied, 0);
    assert_eq!(summary.pending_ref, 2);
    assert_eq!(summary.rejected, 0);
    assert_eq!(summary.stale, 0);
    assert_eq!(summary.errors, 0);

    // core は変えない。参照待ちの版が 1 行（missing_company）。
    assert_eq!(
        query(
            &path,
            "SELECT stage, COALESCE(c.hubspot_company_id, '') FROM ops_deals d
               LEFT JOIN ops_companies c ON c.company_id = d.company_id
              WHERE d.hubspot_deal_id = 'ing-d-1'"
        ),
        to_strings(&[vec!["1366400580", "ing-c-1"]])
    );
    assert_eq!(
        query(
            &path,
            "SELECT p.error_code, p.source_updated_at, p.first_run_id, p.fetched_at
               FROM ops_raw_pending p
               JOIN ops_raw_records r ON r.raw_id = p.raw_id
              WHERE r.source = 'hubspot' AND r.object_type = 'deal' AND r.external_id = 'ing-d-1'"
        ),
        to_strings(&[vec![
            "missing_company",
            "2027-01-13T00:00:00.000002Z",
            summary.run_id.to_string().as_str(),
            NOW
        ]])
    );
    // 受理した版（raw）は変わらない。
    assert_eq!(
        query(
            &path,
            "SELECT status, source_updated_at FROM ops_raw_records
              WHERE source = 'hubspot' AND object_type = 'deal' AND external_id = 'ing-d-1'"
        ),
        to_strings(&[vec!["applied", "2027-01-12T00:00:00.000000Z"]])
    );
}

// ---------------------------------------------------------------------
// 再送・冪等
// ---------------------------------------------------------------------

#[test]
fn 再送で照合の行は残る() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    ingest_into(&path, &fixture("batch1.jsonl"));
    ingest_into(&path, &fixture("batch2.jsonl"));
    insert_call_match(&path);

    // zl-2 の時刻・相手番号・メンバーが変わらないので、照合の行は消さない。
    ingest_into(&path, &fixture("batch1.jsonl"));
    assert_eq!(
        query(
            &path,
            "SELECT z.source_activity_id, h.source_activity_id, m.method, m.matched_at
               FROM ops_call_matches m
               JOIN ops_activities z ON z.activity_id = m.zoom_activity_id
               JOIN ops_activities h ON h.activity_id = m.hubspot_activity_id"
        ),
        to_strings(&[vec!["zl-2", "ing-call-1", "tail9_3min:v1", NOW]])
    );
}

#[test]
fn batch1_の再送で行数が変わらない() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    ingest_into(&path, &fixture("batch1.jsonl"));
    ingest_into(&path, &fixture("batch2.jsonl"));

    let counts = "SELECT (SELECT COUNT(*) FROM ops_deals), (SELECT COUNT(*) FROM ops_activities),
                         (SELECT COUNT(*) FROM ops_deal_stage_history), (SELECT COUNT(*) FROM ops_deal_roles),
                         (SELECT COUNT(*) FROM ops_deal_links), (SELECT COUNT(*) FROM ops_deal_properties),
                         (SELECT COUNT(*) FROM ops_deal_property_history)";
    let before = query(&path, counts);
    ingest_into(&path, &fixture("batch1.jsonl"));

    assert_eq!(query(&path, counts), before);
    // batch1 の行 3 は古いので stale。stage は変わらない。
    assert_eq!(
        query(
            &path,
            "SELECT stage FROM ops_deals WHERE hubspot_deal_id = 'ing-d-1'"
        ),
        to_strings(&[vec!["1366400580"]])
    );
}

#[test]
fn 参照が後から来る別順でも同じ集合になる() {
    let dir_a = tempfile::tempdir().unwrap();
    let path_a = sample_db(&dir_a);
    ingest_into(&path_a, &fixture("batch1.jsonl"));
    ingest_into(&path_a, &fixture("batch2.jsonl"));

    let dir_b = tempfile::tempdir().unwrap();
    let path_b = sample_db(&dir_b);
    ingest_into(&path_b, &fixture("batch2.jsonl"));
    ingest_into(&path_b, &fixture("batch1.jsonl"));

    let links = "SELECT f.hubspot_deal_id, t.hubspot_deal_id, l.link_type, l.source
                   FROM ops_deal_links l
                   JOIN ops_deals f ON f.deal_id = l.from_deal_id
                   JOIN ops_deals t ON t.deal_id = l.to_deal_id";
    assert_eq!(sorted(query(&path_b, links)), sorted(query(&path_a, links)));

    let activities =
        "SELECT a.source, a.source_activity_id, a.activity_type, COALESCE(a.member_id, ''),
                             COALESCE(d.hubspot_deal_id, ''), a.occurred_at, a.occurred_date,
                             COALESCE(a.duration_sec, -1), COALESCE(a.direction, ''),
                             COALESCE(a.call_result, ''), COALESCE(a.counterpart_tail, ''),
                             COALESCE(a.deal_via, '')
                        FROM ops_activities a LEFT JOIN ops_deals d ON d.deal_id = a.deal_id";
    assert_eq!(
        sorted(query(&path_b, activities)),
        sorted(query(&path_a, activities))
    );

    let stages = "SELECT d.hubspot_deal_id, h.pipeline, h.stage, h.entered_at, h.entered_date
                    FROM ops_deal_stage_history h JOIN ops_deals d ON d.deal_id = h.deal_id";
    assert_eq!(
        sorted(query(&path_b, stages)),
        sorted(query(&path_a, stages))
    );
}

// ---------------------------------------------------------------------
// 単体（DB を使わない純粋な計算）
// ---------------------------------------------------------------------

#[test]
fn 時刻の形() {
    // core の時刻は小数を切り捨てる。
    let instant = ingest::parse_instant("2027-01-11T01:00:00.123Z").unwrap();
    assert_eq!(instant.core, "2027-01-11T01:00:00Z");
    assert_eq!(instant.micro, "2027-01-11T01:00:00.123000Z");

    assert_eq!(
        ingest::parse_instant("2027-01-11T01:00:00Z").unwrap().core,
        "2027-01-11T01:00:00Z"
    );
    // 小数 10 桁・時差・日付だけ・桁がそろっていないものは不正。
    assert!(ingest::parse_instant("2027-01-11T01:00:00.1234567890Z").is_none());
    assert!(ingest::parse_instant("2027-01-11T01:00:00+09:00").is_none());
    assert!(ingest::parse_instant("2027-01-11").is_none());
    assert!(ingest::parse_instant("2027/01/11 10:00").is_none());
    assert!(ingest::parse_instant("2027-1-11T01:00:00Z").is_none());
    assert!(ingest::parse_instant("2027-01-11T01:00:00.Z").is_none());
    assert!(ingest::parse_instant("2027-13-11T01:00:00Z").is_none());
    assert!(ingest::parse_instant("").is_none());
}

#[test]
fn source_updated_at_は6桁にそろえる() {
    assert_eq!(
        ingest::parse_instant("2027-01-13T00:00:00Z").unwrap().micro,
        "2027-01-13T00:00:00.000000Z"
    );
    assert_eq!(
        ingest::parse_instant("2027-01-13T00:00:00.12Z")
            .unwrap()
            .micro,
        "2027-01-13T00:00:00.120000Z"
    );
    assert_eq!(
        ingest::parse_instant("2027-01-13T00:00:00.0000019Z")
            .unwrap()
            .micro,
        "2027-01-13T00:00:00.000001Z"
    );
    assert_eq!(
        ingest::parse_instant("2027-01-13T00:00:00.123456789Z")
            .unwrap()
            .micro,
        "2027-01-13T00:00:00.123456Z"
    );
}

#[test]
fn 末尾9桁() {
    assert_eq!(ingest::tail9("00-0000-0001"), Some("000000001".to_string()));
    assert_eq!(ingest::tail9("12345678"), None);
    assert_eq!(ingest::tail9("00000000001"), Some("000000001".to_string()));
    assert_eq!(ingest::tail9(""), None);
}

#[test]
fn reprocess_は参照待ちが無ければ0() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    let mut conn = db::open(&path).unwrap();
    assert_eq!(ingest::reprocess(&mut conn, NOW).unwrap(), 0);

    ingest_into(&path, &fixture("batch1.jsonl"));
    let mut conn = db::open(&path).unwrap();
    // batch1 の行 10（つながり）は、この回では解けないまま残っている。
    assert_eq!(ingest::reprocess(&mut conn, NOW).unwrap(), 0);
}

#[test]
fn reprocess_で参照待ちが解ける() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    ingest_into(&path, &fixture("batch1.jsonl"));

    // つながりの相手の取引が後から来る（ここでは raw を介さずに core に入れる）。
    let conn = db::open(&path).unwrap();
    conn.execute(
        "INSERT INTO ops_deals (hubspot_deal_id, name, pipeline, stage, created_at)
         VALUES ('ing-d-2', '架空商事_計上', '22417753', 'sample-stage-acct-1', '2027-01-12T00:00:00Z')",
        [],
    )
    .unwrap();
    drop(conn);

    let mut conn = db::open(&path).unwrap();
    assert_eq!(ingest::reprocess(&mut conn, NOW).unwrap(), 1);

    assert_eq!(
        query(
            &path,
            "SELECT status, COALESCE(error_code, '') FROM ops_raw_records
              WHERE source = 'hubspot' AND object_type = 'deal_link'"
        ),
        to_strings(&[vec!["applied", ""]])
    );
    assert_eq!(
        query(
            &path,
            "SELECT f.hubspot_deal_id, t.hubspot_deal_id, l.link_type
               FROM ops_deal_links l
               JOIN ops_deals f ON f.deal_id = l.from_deal_id
               JOIN ops_deals t ON t.deal_id = l.to_deal_id
              WHERE f.hubspot_deal_id = 'ing-d-1'"
        ),
        to_strings(&[vec!["ing-d-1", "ing-d-2", "accounting"]])
    );
}

#[test]
fn ファイルが無ければエラーで_run_は残さない() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    let before = count(&path, "SELECT COUNT(*) FROM ops_ingest_runs");

    let mut conn = db::open(&path).unwrap();
    let missing = dir.path().join("missing.jsonl");
    assert!(ingest::ingest_file(&mut conn, &missing, NOW).is_err());
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_ingest_runs"), before);

    // `now` の形が違ってもエラーで、何も残さない。
    assert!(ingest::ingest_file(&mut conn, &fixture("batch1.jsonl"), "2027-01-12 03:00").is_err());
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_ingest_runs"), before);
}

#[test]
fn 空行は数えない() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    let file = dir.path().join("blank.jsonl");
    // 1 行目と 3 行目は空行。4 行目は JSON として読めない。
    std::fs::write(
        &file,
        "\n{\"source\":\"hubspot\",\"object_type\":\"company\",\"external_id\":\"ing-c-1\",\"data\":{\"name\":\"架空商事\"}}\n\n{not json\n",
    )
    .unwrap();

    let summary = ingest_into(&path, &file);
    assert_eq!(summary.lines_total, 2);
    assert_eq!(summary.applied, 1);
    assert_eq!(summary.errors, 1);
    // 空行は番号だけ進める（4 行目の行番号は 4）。
    assert_eq!(
        query(
            &path,
            &format!(
                "SELECT run_id, line_no, error_code FROM ops_ingest_errors WHERE run_id = {}",
                summary.run_id
            )
        ),
        to_strings(&[vec![
            summary.run_id.to_string().as_str(),
            "4",
            "invalid_json"
        ]])
    );
}

// ---------------------------------------------------------------------
// 参照待ちの版を重ねるときの取引の項目（レビュー指摘の再現テスト）
// ---------------------------------------------------------------------

#[test]
fn 参照待ちの版を重ねても項目は名前ごとに残る() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    ingest_into(&path, &fixture("batch1.jsonl"));
    ingest_into(&path, &fixture("batch2.jsonl"));
    ingest_into(&path, &fixture("batch3.jsonl"));

    // 参照先（会社 ing-c-77）がまだ無い版（contract_type の更新）のあとに、項目だけの更新が来る。
    let file = dir.path().join("batch4.jsonl");
    std::fs::write(
        &file,
        concat!(
            "{\"source\":\"hubspot\",\"object_type\":\"deal\",\"external_id\":\"ing-d-1\",\"source_updated_at\":\"2027-01-14T00:00:00Z\",\"data\":{\"company_id\":\"ing-c-77\",\"properties\":{\"contract_type\":\"架空A\"}}}\n",
            "{\"source\":\"hubspot\",\"object_type\":\"deal\",\"external_id\":\"ing-d-1\",\"source_updated_at\":\"2027-01-14T00:00:01Z\",\"data\":{\"properties\":{\"shoudanzokusei\":\"架空B\"}}}\n",
            "{\"source\":\"hubspot\",\"object_type\":\"company\",\"external_id\":\"ing-c-77\",\"data\":{\"name\":\"架空会社\"}}\n",
        ),
    )
    .unwrap();
    let summary = ingest_into(&path, &file);

    assert_eq!(summary.lines_total, 3);
    assert_eq!(summary.applied, 3);
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_raw_pending"), 0);

    // 前の版の項目の更新（contract_type）も、後の版の項目（shoudanzokusei）も両方入る。
    // 重ねた版に無い名前（number_of_sales）は core の値のまま。
    assert_eq!(
        query(
            &path,
            "SELECT p.name, COALESCE(p.value, '') FROM ops_deal_properties p
               JOIN ops_deals d ON d.deal_id = p.deal_id
              WHERE d.hubspot_deal_id = 'ing-d-1' ORDER BY p.name"
        ),
        to_strings(&[
            vec!["contract_type", "架空A"],
            vec!["number_of_sales", ""],
            vec!["shoudanzokusei", "架空B"],
        ])
    );
    // 重ねた版（raw）の payload にも両方の名前が残る。
    assert_eq!(
        query(
            &path,
            "SELECT json_extract(payload_json, '$.data.properties.contract_type'),
                    json_extract(payload_json, '$.data.properties.shoudanzokusei'),
                    json_extract(payload_json, '$.data.company_id')
               FROM ops_raw_records
              WHERE source = 'hubspot' AND object_type = 'deal' AND external_id = 'ing-d-1'"
        ),
        to_strings(&[vec!["架空A", "架空B", "ing-c-77"]])
    );
    assert_eq!(
        query(
            &path,
            "SELECT COALESCE(c.hubspot_company_id, '') FROM ops_deals d
               LEFT JOIN ops_companies c ON c.company_id = d.company_id
              WHERE d.hubspot_deal_id = 'ing-d-1'"
        ),
        to_strings(&[vec!["ing-c-77"]])
    );
}

#[test]
fn 重ねた版でnullと書かれた名前はnullになる() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    ingest_into(&path, &fixture("batch1.jsonl"));
    ingest_into(&path, &fixture("batch2.jsonl"));
    ingest_into(&path, &fixture("batch3.jsonl"));

    // 参照待ちの版に contract_type の更新を置き、次の版で同じ名前を null にする。
    let file = dir.path().join("batch5.jsonl");
    std::fs::write(
        &file,
        concat!(
            "{\"source\":\"hubspot\",\"object_type\":\"deal\",\"external_id\":\"ing-d-1\",\"source_updated_at\":\"2027-01-14T00:00:00Z\",\"data\":{\"company_id\":\"ing-c-77\",\"properties\":{\"contract_type\":\"架空A\"}}}\n",
            "{\"source\":\"hubspot\",\"object_type\":\"deal\",\"external_id\":\"ing-d-1\",\"source_updated_at\":\"2027-01-14T00:00:01Z\",\"data\":{\"properties\":{\"contract_type\":null}}}\n",
            "{\"source\":\"hubspot\",\"object_type\":\"company\",\"external_id\":\"ing-c-77\",\"data\":{\"name\":\"架空会社\"}}\n",
        ),
    )
    .unwrap();
    ingest_into(&path, &file);

    assert_eq!(
        query(
            &path,
            "SELECT p.name, COALESCE(p.value, '') FROM ops_deal_properties p
               JOIN ops_deals d ON d.deal_id = p.deal_id
              WHERE d.hubspot_deal_id = 'ing-d-1' ORDER BY p.name"
        ),
        to_strings(&[vec!["contract_type", ""], vec!["number_of_sales", ""]])
    );
}

// ---------------------------------------------------------------------
// 参照待ちの記録への部分の更新・つながりの ID・件数（仕様書 2026-12-18 追記）
// ---------------------------------------------------------------------

/// 仕様書の 4 行（(1) 完全な版・(2) 部分の更新・(3) 不正な版・(4) 参照先の会社）。
const PARTIAL_UPDATE_LINES: [&str; 4] = [
    "{\"source\":\"hubspot\",\"object_type\":\"deal\",\"external_id\":\"pt-d-1\",\"source_updated_at\":\"2027-01-14T00:00:00Z\",\"data\":{\"name\":\"架空商会_本社\",\"pipeline\":\"default\",\"stage\":\"appointmentscheduled\",\"created_at\":\"2027-01-10T00:00:00Z\",\"company_id\":\"pt-c-1\"}}",
    "{\"source\":\"hubspot\",\"object_type\":\"deal\",\"external_id\":\"pt-d-1\",\"source_updated_at\":\"2027-01-14T00:00:01Z\",\"data\":{\"owner_id\":\"hs-owner-002\"}}",
    "{\"source\":\"hubspot\",\"object_type\":\"deal\",\"external_id\":\"pt-d-1\",\"source_updated_at\":\"2027-01-14T00:00:02Z\",\"data\":{\"created_at\":\"2027/01/14\"}}",
    "{\"source\":\"hubspot\",\"object_type\":\"company\",\"external_id\":\"pt-c-1\",\"data\":{\"name\":\"架空商会\"}}",
];

const NOW_PARTIAL: &str = "2027-01-14T00:00:00Z";

fn write_lines(dir: &tempfile::TempDir, name: &str, lines: &[&str]) -> PathBuf {
    let path = dir.path().join(name);
    let mut text = String::new();
    for line in lines {
        text.push_str(line);
        text.push('\n');
    }
    std::fs::write(&path, text).unwrap();
    path
}

fn ingest_at(path: &Path, file: &Path, now: &str) -> ingest::IngestSummary {
    let mut conn = db::open(path).unwrap();
    ingest::ingest_file(&mut conn, file, now).unwrap()
}

#[test]
fn 参照待ちの記録への部分の更新() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    let file = write_lines(&dir, "partial.jsonl", &PARTIAL_UPDATE_LINES);
    let summary = ingest_at(&path, &file, NOW_PARTIAL);

    assert_eq!(summary.lines_total, 4);
    assert_eq!(summary.applied, 3);
    assert_eq!(summary.rejected, 1);
    assert_eq!(summary.pending_ref, 0);
    assert_eq!(summary.stale, 0);
    assert_eq!(summary.errors, 0);

    // `ops_ingest_errors` はこの回 1 行（3, `invalid_time`）で、`rejected + errors` と同じ。
    assert_eq!(
        query(
            &path,
            &format!(
                "SELECT line_no, error_code FROM ops_ingest_errors WHERE run_id = {}",
                summary.run_id
            )
        ),
        to_strings(&[vec!["3", "invalid_time"]])
    );
    assert_eq!(
        count(
            &path,
            &format!(
                "SELECT COUNT(*) FROM ops_ingest_errors WHERE run_id = {}",
                summary.run_id
            )
        ),
        summary.rejected + summary.errors
    );

    // 行 1 の stage と行 2 の owner の両方が入る。行 2 は `missing_required` にならない。
    assert_eq!(
        query(
            &path,
            "SELECT d.hubspot_deal_id, d.name, d.stage, COALESCE(d.owner_member_id, ''),
                    COALESCE(c.hubspot_company_id, '')
               FROM ops_deals d LEFT JOIN ops_companies c ON c.company_id = d.company_id
              WHERE d.hubspot_deal_id = 'pt-d-1'"
        ),
        to_strings(&[vec![
            "pt-d-1",
            "架空商会_本社",
            "appointmentscheduled",
            "m-002",
            "pt-c-1"
        ]])
    );
    // 行 3（不正な版）で raw は消えていない。
    assert_eq!(
        query(
            &path,
            "SELECT status, COALESCE(error_code, '') FROM ops_raw_records
              WHERE source = 'hubspot' AND object_type = 'deal' AND external_id = 'pt-d-1'"
        ),
        to_strings(&[vec!["applied", ""]])
    );
}

#[test]
fn 参照待ちの記録への部分の更新_途中で止めた状態() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    let file = write_lines(&dir, "partial_head.jsonl", &PARTIAL_UPDATE_LINES[..2]);
    let summary = ingest_at(&path, &file, NOW_PARTIAL);

    assert_eq!(summary.lines_total, 2);
    assert_eq!(summary.applied, 0);
    assert_eq!(summary.pending_ref, 2);
    assert_eq!(summary.rejected, 0);

    // raw は `pending_ref` のままで、`data` に stage と owner_id の両方がある。
    assert_eq!(
        query(
            &path,
            "SELECT status, error_code,
                    json_extract(payload_json, '$.data.stage'),
                    json_extract(payload_json, '$.data.owner_id')
               FROM ops_raw_records
              WHERE source = 'hubspot' AND object_type = 'deal' AND external_id = 'pt-d-1'"
        ),
        to_strings(&[vec![
            "pending_ref",
            "missing_company",
            "appointmentscheduled",
            "hs-owner-002"
        ]])
    );
    // core にはまだ入っていない。
    assert_eq!(
        count(
            &path,
            "SELECT COUNT(*) FROM ops_deals WHERE hubspot_deal_id = 'pt-d-1'"
        ),
        0
    );
}

#[test]
fn 参照待ちの版を次の回で反映したときのfetched_at() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    let head = write_lines(&dir, "partial_head.jsonl", &PARTIAL_UPDATE_LINES[..2]);
    ingest_at(&path, &head, NOW_PARTIAL);

    // 次の回で参照先（会社）が来る。
    let rest = write_lines(&dir, "partial_rest.jsonl", &PARTIAL_UPDATE_LINES[3..]);
    let now = "2027-01-15T00:00:00Z";
    let summary = ingest_at(&path, &rest, now);
    assert_eq!(summary.applied, 1);

    // 反映した回の `now` ではなく、その版を最後に保存した回の `now` のまま。
    assert_eq!(
        query(
            &path,
            "SELECT status, fetched_at FROM ops_raw_records
              WHERE source = 'hubspot' AND object_type = 'deal' AND external_id = 'pt-d-1'"
        ),
        to_strings(&[vec!["applied", NOW_PARTIAL]])
    );
}

#[test]
fn deal_linkのexternal_idとdataの食い違いはrejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    // `external_id` は `ing-d-1:ing-d-2:accounting` なのに、`data` は from と to が逆。
    // 参照先（取引）がまだ無くても、参照先の確かめより前に `rejected` になる。
    let file = write_lines(
        &dir,
        "mismatch.jsonl",
        &["{\"source\":\"hubspot\",\"object_type\":\"deal_link\",\"external_id\":\"ing-d-1:ing-d-2:accounting\",\"data\":{\"from_deal_id\":\"ing-d-2\",\"to_deal_id\":\"ing-d-1\",\"link_type\":\"accounting\"}}"],
    );
    let summary = ingest_at(&path, &file, NOW_PARTIAL);

    assert_eq!(summary.lines_total, 1);
    assert_eq!(summary.rejected, 1);
    assert_eq!(summary.pending_ref, 0);
    assert_eq!(summary.applied, 0);
    assert_eq!(
        query(
            &path,
            &format!(
                "SELECT line_no, error_code FROM ops_ingest_errors WHERE run_id = {}",
                summary.run_id
            )
        ),
        to_strings(&[vec!["1", "invalid_value"]])
    );
    // つながりは足されていない（`ing-%` の取引どうしのつながりは 0 行）。
    assert_eq!(
        count(
            &path,
            "SELECT COUNT(*) FROM ops_deal_links l
               JOIN ops_deals f ON f.deal_id = l.from_deal_id
               JOIN ops_deals t ON t.deal_id = l.to_deal_id
              WHERE f.hubspot_deal_id LIKE 'ing-%' OR t.hubspot_deal_id LIKE 'ing-%'"
        ),
        0
    );
}

#[test]
fn 部分のdeal_linkが重なっても識別子と中身の違うつながりはできない() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    ingest_into(&path, &fixture("batch1.jsonl"));
    ingest_into(&path, &fixture("batch2.jsonl"));
    ingest_into(&path, &fixture("batch3.jsonl"));

    // 行 1: 相手の取引 pr-d-9 がまだ無いので pending_ref で保存される。
    // 行 2: 部分の更新。重ねると link_type が renewal になり、external_id と食い違う。
    // 行 3: 相手の取引（参照先がそろう）。
    let file = write_lines(
        &dir,
        "partial_link.jsonl",
        &[
            "{\"source\":\"hubspot\",\"object_type\":\"deal_link\",\"external_id\":\"ing-d-1:pr-d-9:accounting\",\"data\":{\"from_deal_id\":\"ing-d-1\",\"to_deal_id\":\"pr-d-9\",\"link_type\":\"accounting\"}}",
            "{\"source\":\"hubspot\",\"object_type\":\"deal_link\",\"external_id\":\"ing-d-1:pr-d-9:accounting\",\"data\":{\"link_type\":\"renewal\"}}",
            "{\"source\":\"hubspot\",\"object_type\":\"deal\",\"external_id\":\"pr-d-9\",\"data\":{\"name\":\"架空物産_計上\",\"pipeline\":\"22417753\",\"stage\":\"sample-stage-acct-1\",\"created_at\":\"2027-01-14T00:00:00Z\"}}",
        ],
    );
    let summary = ingest_into(&path, &file);

    // 行 2 は重ねた版が食い違うので rejected。行 1 の版は消えず、参照先が来たので反映される。
    assert_eq!(summary.lines_total, 3);
    assert_eq!(summary.applied, 2);
    assert_eq!(summary.rejected, 1);
    assert_eq!(summary.pending_ref, 0);
    assert_eq!(summary.stale, 0);
    assert_eq!(summary.errors, 0);
    assert_eq!(
        query(
            &path,
            &format!(
                "SELECT line_no, error_code FROM ops_ingest_errors WHERE run_id = {}",
                summary.run_id
            )
        ),
        to_strings(&[vec!["2", "invalid_value"]])
    );

    // つながりは external_id どおり（accounting）。renewal はできない。
    assert_eq!(
        query(
            &path,
            "SELECT f.hubspot_deal_id, t.hubspot_deal_id, l.link_type
               FROM ops_deal_links l
               JOIN ops_deals f ON f.deal_id = l.from_deal_id
               JOIN ops_deals t ON t.deal_id = l.to_deal_id
              WHERE f.hubspot_deal_id = 'ing-d-1' AND t.hubspot_deal_id = 'pr-d-9'"
        ),
        to_strings(&[vec!["ing-d-1", "pr-d-9", "accounting"]])
    );
    assert_eq!(
        count(
            &path,
            "SELECT COUNT(*) FROM ops_deal_links WHERE link_type = 'renewal'"
        ),
        0
    );

    // 不正な版で前の raw は消えていない（行 1 の版の link_type のまま）。
    assert_eq!(
        query(
            &path,
            "SELECT status, json_extract(payload_json, '$.data.link_type')
               FROM ops_raw_records
              WHERE source = 'hubspot' AND object_type = 'deal_link'
                AND external_id = 'ing-d-1:pr-d-9:accounting'"
        ),
        to_strings(&[vec!["applied", "accounting"]])
    );
}

#[test]
fn rejectedとerrorsの合計はops_ingest_errorsの行数と同じ() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    for name in ["batch1.jsonl", "batch2.jsonl", "batch3.jsonl"] {
        let summary = ingest_into(&path, &fixture(name));
        assert_eq!(
            count(
                &path,
                &format!(
                    "SELECT COUNT(*) FROM ops_ingest_errors WHERE run_id = {}",
                    summary.run_id
                )
            ),
            summary.rejected + summary.errors,
            "{name}"
        );
    }
    // batch1: 2 + 3 = 5 行、batch2: 1 行、batch3: 1 行。
    assert_eq!(
        query(
            &path,
            "SELECT run_id, COUNT(*) FROM ops_ingest_errors GROUP BY run_id ORDER BY run_id"
        ),
        to_strings(&[vec!["1", "5"], vec!["2", "1"], vec!["3", "1"]])
    );
}

#[test]
fn 同じ回の後の行が不正でも参照待ちの版は消えない() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    // 行 1: 会社 ing-c-99 がまだ無いので pending_ref で保存される。
    // 行 2: 同じ記録の不正な版。受理した版が無くても、参照待ちの版は上書きしない。
    let file = write_lines(
        &dir,
        "overwrite.jsonl",
        &[
            "{\"source\":\"hubspot\",\"object_type\":\"deal\",\"external_id\":\"ing-d-9\",\"data\":{\"name\":\"架空商事_支社\",\"pipeline\":\"default\",\"stage\":\"appointmentscheduled\",\"created_at\":\"2027-01-10T00:00:00Z\",\"company_id\":\"ing-c-99\"}}",
            "{\"source\":\"hubspot\",\"object_type\":\"deal\",\"external_id\":\"ing-d-9\",\"data\":{\"name\":\"架空商事_支社\",\"pipeline\":\"default\",\"stage\":\"appointmentscheduled\",\"created_at\":\"2027/01/13\"}}",
        ],
    );
    let summary = ingest_into(&path, &file);

    // 行 1 は参照待ちのまま（後の行の結果で数え直さない）。行 2 は rejected。
    assert_eq!(summary.lines_total, 2);
    assert_eq!(summary.pending_ref, 1);
    assert_eq!(summary.rejected, 1);
    assert_eq!(summary.applied, 0);
    assert_eq!(summary.stale, 0);
    assert_eq!(summary.errors, 0);
    assert_eq!(
        count(
            &path,
            &format!(
                "SELECT COUNT(*) FROM ops_ingest_errors WHERE run_id = {}",
                summary.run_id
            )
        ),
        summary.rejected + summary.errors
    );

    // 理由コードは、不正な行（行 2）だけ。
    assert_eq!(
        query(
            &path,
            &format!(
                "SELECT line_no, error_code FROM ops_ingest_errors WHERE run_id = {}",
                summary.run_id
            )
        ),
        to_strings(&[vec!["2", "invalid_time"]])
    );
    // 参照待ちの完全な版は残っている。
    assert_eq!(
        query(
            &path,
            "SELECT status, error_code, json_extract(payload_json, '$.data.created_at')
               FROM ops_raw_records
              WHERE source = 'hubspot' AND object_type = 'deal' AND external_id = 'ing-d-9'"
        ),
        to_strings(&[vec![
            "pending_ref",
            "missing_company",
            "2027-01-10T00:00:00Z"
        ]])
    );
    // core には何も入っていない。
    assert_eq!(
        count(
            &path,
            "SELECT COUNT(*) FROM ops_deals WHERE hubspot_deal_id = 'ing-d-9'"
        ),
        0
    );
}
