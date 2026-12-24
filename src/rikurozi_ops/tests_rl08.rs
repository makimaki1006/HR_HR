//! RL08 のテスト。
//!
//! テストごとに一時ディレクトリの DB を作る（`migrate` → `load_sample` → `ingest_file(rl08.jsonl)`）。
//! `now` は `2027-03-20T03:00:00Z` に固定する。

use super::{batches, cli, db, ingest};
use rusqlite::types::Value;
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};

const NOW: &str = "2027-03-20T03:00:00Z";

/// 取り込んだ取引からできる新しいリスト（分割の印を外した取り込み名）。
const IMPORT_LIST_KEY: &str = "hubspot_import:架空取り込み_2027-02";
/// RL01 のサンプルのリスト 2。
const SAMPLE_PIPELINE_LIST_KEY: &str = "hubspot_pipeline:753186575";
/// RL01 のサンプルの取引 4・5（pipeline `default`）から、min_deals を下げたときに新しくできるリスト。
const SAMPLE_DEFAULT_LIST_KEY: &str = "hubspot_pipeline:default";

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

/// その上に `rl08.jsonl` を取り込んだ DB を作る。
fn ingested_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = sample_db(dir);
    let mut conn = db::open(&path).unwrap();
    ingest::ingest_file(&mut conn, &fixture("rl08.jsonl"), NOW).unwrap();
    path
}

fn detect(path: &Path) -> Result<batches::DetectSummary, String> {
    let mut conn = db::open(path).unwrap();
    batches::detect_batches(&mut conn).map_err(|e| format!("{e:#}"))
}

fn detect_ok(path: &Path) -> batches::DetectSummary {
    detect(path).unwrap()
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

fn set_setting(path: &Path, key: &str, value: &str) {
    let conn = db::open(path).unwrap();
    conn.execute(
        "UPDATE ops_settings SET value = ?1 WHERE key = ?2",
        params![value, key],
    )
    .unwrap();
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

/// 回の一覧（リスト・batch_key・配った日・締め日・取引の数）。
const BATCHES_SQL: &str =
    "SELECT l.list_key, b.batch_key, b.distributed_on, COALESCE(b.closes_on, ''),
       COUNT(d.deal_id)
  FROM ops_list_batches b
  JOIN ops_lists l ON l.list_id = b.list_id
  LEFT JOIN ops_list_batch_deals d ON d.batch_id = b.batch_id
 GROUP BY b.batch_id";

/// 回の取引（取引の外部 ID・配った相手）。
const BATCH_DEALS_SQL: &str = "SELECT d.hubspot_deal_id, bd.member_id
  FROM ops_list_batch_deals bd
  JOIN ops_list_batches b ON b.batch_id = bd.batch_id
  JOIN ops_lists l ON l.list_id = b.list_id
  JOIN ops_deals d ON d.deal_id = bd.deal_id
 WHERE l.list_key = ?1 AND b.batch_key = ?2
 ORDER BY d.hubspot_deal_id";

fn batch_deals(path: &Path, list_key: &str, batch_key: &str) -> Vec<Vec<String>> {
    let conn = db::open(path).unwrap();
    let mut stmt = conn.prepare(BATCH_DEALS_SQL).unwrap();
    let mut query = stmt.query(params![list_key, batch_key]).unwrap();
    let mut out = Vec::new();
    while let Some(row) = query.next().unwrap() {
        out.push(vec![
            row.get::<_, String>(0).unwrap(),
            row.get::<_, Option<String>>(1).unwrap().unwrap_or_default(),
        ]);
    }
    out
}

/// `migrate` だけした DB に、メンバー（m-001〜m-003）を入れる。
fn migrated_db_with_members(dir: &tempfile::TempDir, min_deals: &str) -> (PathBuf, Connection) {
    let path = dir.path().join("ops.db");
    let mut conn = db::open(&path).unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    conn.execute(
        "UPDATE ops_settings SET value = ?1 WHERE key = 'list_batch.min_deals'",
        [min_deals],
    )
    .unwrap();
    for (member_id, display_name) in [
        ("m-001", "サンプルA"),
        ("m-002", "サンプルB"),
        ("m-003", "サンプルC"),
    ] {
        conn.execute(
            "INSERT INTO ops_members (member_id, display_name, role, department)
             VALUES (?1, ?2, 'player', 'fs')",
            params![member_id, display_name],
        )
        .unwrap();
    }
    (path, conn)
}

/// 取引 1 件と、その取引への付け替え（`member_id`・`valid_from_at`）を直接入れる。
fn insert_deal_with_owner(
    conn: &Connection,
    deal_id: i64,
    hubspot_deal_id: &str,
    import_name: Option<&str>,
    member_id: &str,
    valid_from_at: &str,
) {
    conn.execute(
        "INSERT INTO ops_deals (deal_id, hubspot_deal_id, name, pipeline, stage, created_at)
         VALUES (?1, ?2, ?3, 'default', 'appointmentscheduled', '2027-01-25T00:00:00Z')",
        params![deal_id, hubspot_deal_id, format!("架空取引_{deal_id:02}")],
    )
    .unwrap();
    if let Some(import_name) = import_name {
        conn.execute(
            "INSERT INTO ops_deal_properties (deal_id, name, value)
             VALUES (?1, 'hs_object_source', 'IMPORT'), (?1, 'hs_object_source_detail_1', ?2)",
            params![deal_id, import_name],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO ops_deal_roles (deal_id, role, member_id, external_owner_id, valid_from_at)
         VALUES (?1, 'owner', ?2, ?3, ?4)",
        params![
            deal_id,
            member_id,
            format!("hs-owner-{}", &member_id[2..]),
            valid_from_at
        ],
    )
    .unwrap();
}

/// `migrate` だけした DB に、メンバーと取引 1 件と担当の履歴を直接入れる（`list_batch.min_deals` は 1）。
///
/// `roles` は (`member_id`, `external_owner_id`, `valid_from_at`)。
fn direct_db(dir: &tempfile::TempDir, roles: &[(Option<&str>, Option<&str>, &str)]) -> PathBuf {
    let (path, conn) = migrated_db_with_members(dir, "1");
    conn.execute(
        "INSERT INTO ops_deals (deal_id, hubspot_deal_id, name, pipeline, stage, created_at)
         VALUES (1, 'direct-d-1', '架空取引_直接', 'default', 'appointmentscheduled', '2027-01-25T00:00:00Z')",
        [],
    )
    .unwrap();
    for (member_id, external_owner_id, valid_from_at) in roles {
        conn.execute(
            "INSERT INTO ops_deal_roles (deal_id, role, member_id, external_owner_id, valid_from_at)
             VALUES (1, 'owner', ?1, ?2, ?3)",
            params![member_id, external_owner_id, valid_from_at],
        )
        .unwrap();
    }
    path
}

/// 直接入れた DB の回の `batch_key`（取引の数つき）。
fn direct_batches(path: &Path) -> Vec<Vec<String>> {
    query(
        path,
        "SELECT b.batch_key, COUNT(d.deal_id)
           FROM ops_list_batches b
           LEFT JOIN ops_list_batch_deals d ON d.batch_id = b.batch_id
          GROUP BY b.batch_id
          ORDER BY b.batch_key",
    )
}

// ---------------------------------------------------------------------
// 回
// ---------------------------------------------------------------------

#[test]
fn 付け替えのまとまりから回ができる() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);

    let summary = detect_ok(&path);
    // 足りないまとまりは 2 つ: r8-d-11・12（m-001・2027-02-01）と、
    // RL01 のサンプルの取引 4・5（最初の担当 m-003・2027-01-04・hubspot_pipeline:default）。
    assert_eq!(
        summary,
        batches::DetectSummary {
            created: 4,
            skipped_groups: 2
        }
    );

    // 新しいリストは 1 つ（分割の印を外したので (1-10) と (11-20) は同じリスト）。
    assert_eq!(
        query(
            &path,
            &format!("SELECT list_key, name, segment FROM ops_lists WHERE list_key = '{IMPORT_LIST_KEY}'")
        ),
        to_strings(&[vec![IMPORT_LIST_KEY, "架空取り込み_2027-02", ""]])
    );
    let import_list_id = count(
        &path,
        &format!("SELECT list_id FROM ops_lists WHERE list_key = '{IMPORT_LIST_KEY}'"),
    );
    assert_eq!(
        query(
            &path,
            &format!(
                "SELECT source, source_key FROM ops_list_sources WHERE list_id = {import_list_id}"
            )
        ),
        to_strings(&[vec!["hubspot_import", "架空取り込み_2027-02"]])
    );
    // 件数が足りないまとまりのためには、リストも出どころも作らない。
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_lists"),
        3,
        "RL01 の 2 リスト + 取り込みのリスト"
    );

    // 回（RL01 のサンプルの 2 回に加えて 4 つ）。
    assert_eq!(
        sorted(query(&path, BATCHES_SQL)),
        sorted(to_strings(&[
            vec![
                IMPORT_LIST_KEY,
                "owner:2027-02-01:m-003",
                "2027-02-01",
                "2027-03-15",
                "10"
            ],
            vec![
                IMPORT_LIST_KEY,
                "owner:2027-03-01:m-002",
                "2027-03-01",
                "",
                "10"
            ],
            vec![
                IMPORT_LIST_KEY,
                "owner:2027-03-15:m-003",
                "2027-03-15",
                "",
                "10"
            ],
            vec![
                SAMPLE_PIPELINE_LIST_KEY,
                "owner:2027-02-02:m-004",
                "2027-02-02",
                "",
                "10"
            ],
            // RL01 の回 2 つは変わらない。
            vec![
                "hubspot_import:サンプル取り込み_2027-01",
                "2027-01",
                "2027-01-04",
                "2027-02-01",
                "4"
            ],
            vec![
                SAMPLE_PIPELINE_LIST_KEY,
                "2027-01",
                "2027-01-04",
                "2027-02-01",
                "1"
            ],
        ]))
    );

    // 1 つ目の回の取引は r8-d-01〜10、配った相手は m-003。
    let expected: Vec<Vec<String>> = (1..=10)
        .map(|n| vec![format!("r8-d-{n:02}"), "m-003".to_string()])
        .collect();
    assert_eq!(
        batch_deals(&path, IMPORT_LIST_KEY, "owner:2027-02-01:m-003"),
        expected
    );
    // 3 つ目の回（同じ人・同じリスト）も同じ取引。
    assert_eq!(
        batch_deals(&path, IMPORT_LIST_KEY, "owner:2027-03-15:m-003"),
        expected
    );
    // BPO パイプラインの回は r8-d-13〜22、相手は m-004。
    let expected_bpo: Vec<Vec<String>> = (13..=22)
        .map(|n| vec![format!("r8-d-{n:02}"), "m-004".to_string()])
        .collect();
    assert_eq!(
        batch_deals(&path, SAMPLE_PIPELINE_LIST_KEY, "owner:2027-02-02:m-004"),
        expected_bpo
    );
}

// ---------------------------------------------------------------------
// 冪等・設定
// ---------------------------------------------------------------------

#[test]
fn 二度目は同じで何も増えない() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);

    detect_ok(&path);
    let batches_before = count(&path, "SELECT COUNT(*) FROM ops_list_batches");
    let deals_before = count(&path, "SELECT COUNT(*) FROM ops_list_batch_deals");
    let lists_before = count(&path, "SELECT COUNT(*) FROM ops_lists");
    let sources_before = count(&path, "SELECT COUNT(*) FROM ops_list_sources");

    let summary = detect_ok(&path);
    assert_eq!(
        summary,
        batches::DetectSummary {
            created: 0,
            skipped_groups: 2
        }
    );
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_list_batches"),
        batches_before
    );
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_list_batch_deals"),
        deals_before
    );
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_lists"), lists_before);
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_list_sources"),
        sources_before
    );
}

#[test]
fn min_deals_が_2_なら足りなかったまとまりも回になる() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);
    detect_ok(&path);

    set_setting(&path, "list_batch.min_deals", "2");
    let summary = detect_ok(&path);
    assert_eq!(
        summary,
        batches::DetectSummary {
            created: 2,
            skipped_groups: 0
        }
    );
    assert_eq!(
        query(
            &path,
            &format!(
                "SELECT b.batch_key, b.distributed_on, COALESCE(b.closes_on, ''), COUNT(d.deal_id)
                   FROM ops_list_batches b
                   JOIN ops_lists l ON l.list_id = b.list_id
                   LEFT JOIN ops_list_batch_deals d ON d.batch_id = b.batch_id
                  WHERE l.list_key = '{IMPORT_LIST_KEY}' AND b.batch_key = 'owner:2027-02-01:m-001'
                  GROUP BY b.batch_id"
            )
        ),
        to_strings(&[vec!["owner:2027-02-01:m-001", "2027-02-01", "", "2"]])
    );
    assert_eq!(
        batch_deals(&path, IMPORT_LIST_KEY, "owner:2027-02-01:m-001"),
        to_strings(&[vec!["r8-d-11", "m-001"], vec!["r8-d-12", "m-001"]])
    );

    // 2 つ目は RL01 のサンプルの取引 4・5 のまとまり。リストと出どころを新しく作る。
    assert_eq!(
        query(
            &path,
            &format!(
                "SELECT l.list_key, l.name, l.segment, s.source, s.source_key
                   FROM ops_lists l
                   JOIN ops_list_sources s ON s.list_id = l.list_id
                  WHERE l.list_key = '{SAMPLE_DEFAULT_LIST_KEY}'"
            )
        ),
        to_strings(&[vec![
            SAMPLE_DEFAULT_LIST_KEY,
            "default",
            "",
            "hubspot_pipeline",
            "default"
        ]])
    );
    assert_eq!(
        query(
            &path,
            &format!(
                "SELECT b.batch_key, b.distributed_on, COALESCE(b.closes_on, ''), COUNT(d.deal_id)
                   FROM ops_list_batches b
                   JOIN ops_lists l ON l.list_id = b.list_id
                   LEFT JOIN ops_list_batch_deals d ON d.batch_id = b.batch_id
                  WHERE l.list_key = '{SAMPLE_DEFAULT_LIST_KEY}'
                  GROUP BY b.batch_id"
            )
        ),
        to_strings(&[vec!["owner:2027-01-04:m-003", "2027-01-04", "", "2"]])
    );
    assert_eq!(
        batch_deals(&path, SAMPLE_DEFAULT_LIST_KEY, "owner:2027-01-04:m-003"),
        to_strings(&[vec!["sample-d-4", "m-003"], vec!["sample-d-5", "m-003"]])
    );

    // RL01 の手で入れた回（リスト 1・2027-01）は変わらない。
    assert_eq!(
        query(
            &path,
            "SELECT b.batch_key, b.distributed_on, COALESCE(b.closes_on, ''), COUNT(d.deal_id)
               FROM ops_list_batches b
               JOIN ops_lists l ON l.list_id = b.list_id
               LEFT JOIN ops_list_batch_deals d ON d.batch_id = b.batch_id
              WHERE l.list_key = 'hubspot_import:サンプル取り込み_2027-01'
              GROUP BY b.batch_id"
        ),
        to_strings(&[vec!["2027-01", "2027-01-04", "2027-02-01", "4"]])
    );
}

#[test]
fn 対象のパイプラインが_default_だけなら_753186575_の回を作らない() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    set_setting(&path, "list_batch.pipelines", "default");
    {
        let mut conn = db::open(&path).unwrap();
        ingest::ingest_file(&mut conn, &fixture("rl08.jsonl"), NOW).unwrap();
    }

    let summary = detect_ok(&path);
    // 足りないまとまりは 2 つ（r8-d-11・12 と、RL01 のサンプルの取引 4・5）。
    assert_eq!(
        summary,
        batches::DetectSummary {
            created: 3,
            skipped_groups: 2
        }
    );
    assert_eq!(
        count(
            &path,
            "SELECT COUNT(*) FROM ops_list_batches b
               JOIN ops_lists l ON l.list_id = b.list_id
              WHERE l.list_key = 'hubspot_pipeline:753186575' AND b.batch_key LIKE 'owner:%'"
        ),
        0
    );
}

#[test]
fn min_deals_が_1_以上の整数でなければエラーで何も変えない() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);
    detect_ok(&path);
    let batches_before = count(&path, "SELECT COUNT(*) FROM ops_list_batches");
    let deals_before = count(&path, "SELECT COUNT(*) FROM ops_list_batch_deals");

    for bad in ["0", "abc"] {
        set_setting(&path, "list_batch.min_deals", bad);
        let error = detect(&path).unwrap_err();
        assert!(
            error.contains("list_batch.min_deals"),
            "エラーの理由が分かること: {error}"
        );
        assert_eq!(
            count(&path, "SELECT COUNT(*) FROM ops_list_batches"),
            batches_before
        );
        assert_eq!(
            count(&path, "SELECT COUNT(*) FROM ops_list_batch_deals"),
            deals_before
        );
    }
}

#[test]
fn 設定の行が無ければエラーで何も変えない() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);
    let batches_before = count(&path, "SELECT COUNT(*) FROM ops_list_batches");
    {
        let conn = db::open(&path).unwrap();
        conn.execute(
            "DELETE FROM ops_settings WHERE key = 'list_batch.pipelines'",
            [],
        )
        .unwrap();
    }

    let error = detect(&path).unwrap_err();
    assert!(
        error.contains("list_batch.pipelines"),
        "エラーの理由が分かること: {error}"
    );
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM ops_list_batches"),
        batches_before
    );
}

#[test]
fn pipelines_が空ならエラーで何も変えない() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);
    let batches_before = count(&path, "SELECT COUNT(*) FROM ops_list_batches");
    let deals_before = count(&path, "SELECT COUNT(*) FROM ops_list_batch_deals");

    for empty in ["", " , "] {
        set_setting(&path, "list_batch.pipelines", empty);
        let error = detect(&path).unwrap_err();
        assert!(
            error.contains("list_batch.pipelines"),
            "エラーの理由が分かること: {error}"
        );
        assert_eq!(
            count(&path, "SELECT COUNT(*) FROM ops_list_batches"),
            batches_before
        );
        assert_eq!(
            count(&path, "SELECT COUNT(*) FROM ops_list_batch_deals"),
            deals_before
        );
    }
}

// ---------------------------------------------------------------------
// 付け替えの拾い方（単体。必要な行をテストで直接入れる）
// ---------------------------------------------------------------------

#[test]
fn 同じ日に_2_回替わったらその日の最後の人への付け替えとして_1_回だけ数える() {
    let dir = tempfile::tempdir().unwrap();
    let path = direct_db(
        &dir,
        &[
            (Some("m-003"), Some("hs-owner-003"), "2027-02-01T01:00:00Z"),
            (Some("m-002"), Some("hs-owner-002"), "2027-02-01T05:00:00Z"),
        ],
    );

    let summary = detect_ok(&path);
    assert_eq!(
        summary,
        batches::DetectSummary {
            created: 1,
            skipped_groups: 0
        }
    );
    assert_eq!(
        direct_batches(&path),
        to_strings(&[vec!["owner:2027-02-01:m-002", "1"]])
    );
}

#[test]
fn 前の日と同じ人への行は数えない() {
    let dir = tempfile::tempdir().unwrap();
    let path = direct_db(
        &dir,
        &[
            (Some("m-003"), Some("hs-owner-003"), "2027-02-01T01:00:00Z"),
            (Some("m-003"), Some("hs-owner-003"), "2027-02-02T01:00:00Z"),
        ],
    );

    let summary = detect_ok(&path);
    assert_eq!(
        summary,
        batches::DetectSummary {
            created: 1,
            skipped_groups: 0
        }
    );
    assert_eq!(
        direct_batches(&path),
        to_strings(&[vec!["owner:2027-02-01:m-003", "1"]])
    );
}

#[test]
fn 対応表に無い人への付け替えは数えない() {
    let dir = tempfile::tempdir().unwrap();
    let path = direct_db(
        &dir,
        &[
            (Some("m-003"), Some("hs-owner-003"), "2027-02-01T01:00:00Z"),
            (None, Some("hs-owner-999"), "2027-02-02T01:00:00Z"),
        ],
    );

    let summary = detect_ok(&path);
    assert_eq!(
        summary,
        batches::DetectSummary {
            created: 1,
            skipped_groups: 0
        }
    );
    assert_eq!(
        direct_batches(&path),
        to_strings(&[vec!["owner:2027-02-01:m-003", "1"]])
    );
}

#[test]
fn 担当を空にした行は数えないが_その後の付け替えは数える() {
    let dir = tempfile::tempdir().unwrap();
    let path = direct_db(
        &dir,
        &[
            (Some("m-003"), Some("hs-owner-003"), "2027-02-01T01:00:00Z"),
            (None, None, "2027-02-02T01:00:00Z"),
            (Some("m-002"), Some("hs-owner-002"), "2027-02-03T01:00:00Z"),
        ],
    );

    let summary = detect_ok(&path);
    assert_eq!(
        summary,
        batches::DetectSummary {
            created: 2,
            skipped_groups: 0
        }
    );
    assert_eq!(
        direct_batches(&path),
        to_strings(&[
            vec!["owner:2027-02-01:m-003", "1"],
            vec!["owner:2027-02-03:m-002", "1"],
        ])
    );
}

// ---------------------------------------------------------------------
// リストの引き方（単体。必要な行をテストで直接入れる）
// ---------------------------------------------------------------------

#[test]
fn 出どころが_2_つあるリストは_1_つの回になる() {
    let dir = tempfile::tempdir().unwrap();
    let (path, conn) = migrated_db_with_members(&dir, "10");
    // 1 つのリストに出どころが 2 つ（取り込みを分けた名前を 1 つのリストにまとめる運用）。
    conn.execute(
        "INSERT INTO ops_lists (list_id, list_key, name, segment)
         VALUES (1, 'L-two', '架空のリスト_出どころ2つ', NULL)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO ops_list_sources (source, source_key, list_id) VALUES
           ('hubspot_import', '架空_A', 1),
           ('hubspot_import', '架空_B', 1)",
        [],
    )
    .unwrap();
    // 同じ業務日に m-003 へ付け替えた取引 10 件（取り込み名 架空_A が 5 件、架空_B が 5 件）。
    for i in 1..=10 {
        let import_name = if i <= 5 {
            "架空_A (1-5)"
        } else {
            "架空_B (1-5)"
        };
        insert_deal_with_owner(
            &conn,
            i,
            &format!("two-d-{i:02}"),
            Some(import_name),
            "m-003",
            "2027-02-01T01:00:00Z",
        );
    }
    drop(conn);

    // 出どころで分けると 5 件ずつに割れて、どちらも 10 件に足りない。
    let summary = detect_ok(&path);
    assert_eq!(
        summary,
        batches::DetectSummary {
            created: 1,
            skipped_groups: 0
        }
    );
    assert_eq!(
        query(&path, BATCHES_SQL),
        to_strings(&[vec![
            "L-two",
            "owner:2027-02-01:m-003",
            "2027-02-01",
            "",
            "10"
        ]])
    );
    let expected: Vec<Vec<String>> = (1..=10)
        .map(|n| vec![format!("two-d-{n:02}"), "m-003".to_string()])
        .collect();
    assert_eq!(
        batch_deals(&path, "L-two", "owner:2027-02-01:m-003"),
        expected
    );
    // 新しいリストは作らない（出どころの行も増えない）。
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_lists"), 1);
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_list_sources"), 2);
}

#[test]
fn 出どころが無く_list_key_が同じリストがあれば_そのリストに回を作る() {
    let dir = tempfile::tempdir().unwrap();
    let (path, conn) = migrated_db_with_members(&dir, "1");
    // 出どころの行が無いリスト（`list_key` だけ出どころと同じ）。
    conn.execute(
        "INSERT INTO ops_lists (list_id, list_key, name, segment)
         VALUES (1, 'hubspot_pipeline:default', '架空のリスト_出どころ無し', NULL)",
        [],
    )
    .unwrap();
    insert_deal_with_owner(&conn, 1, "key-d-01", None, "m-003", "2027-02-01T01:00:00Z");
    drop(conn);

    let summary = detect_ok(&path);
    assert_eq!(
        summary,
        batches::DetectSummary {
            created: 1,
            skipped_groups: 0
        }
    );
    assert_eq!(
        query(&path, BATCHES_SQL),
        to_strings(&[vec![
            "hubspot_pipeline:default",
            "owner:2027-02-01:m-003",
            "2027-02-01",
            "",
            "1"
        ]])
    );
    // 新しいリストは作らず、出どころの行だけ足す。
    assert_eq!(count(&path, "SELECT COUNT(*) FROM ops_lists"), 1);
    assert_eq!(
        query(
            &path,
            "SELECT source, source_key, list_id FROM ops_list_sources"
        ),
        to_strings(&[vec!["hubspot_pipeline", "default", "1"]])
    );
    assert_eq!(
        batch_deals(&path, "hubspot_pipeline:default", "owner:2027-02-01:m-003"),
        to_strings(&[vec!["key-d-01", "m-003"]])
    );
}

// ---------------------------------------------------------------------
// 純粋な計算
// ---------------------------------------------------------------------

#[test]
fn 分割の印を外す() {
    assert_eq!(batches::strip_split_marker("架空 (1-10)"), "架空");
    assert_eq!(batches::strip_split_marker("架空(1-10)"), "架空");
    // 空白は 2 個以上でも外す。
    assert_eq!(batches::strip_split_marker("架空  (1-10)"), "架空");
    assert_eq!(batches::strip_split_marker("架空 (a-b)"), "架空 (a-b)");
    assert_eq!(batches::strip_split_marker("架空 (10)"), "架空 (10)");
}

#[test]
fn min_deals_は_1_以上の整数だけ() {
    assert_eq!(batches::parse_min_deals("10").unwrap(), 10);
    assert_eq!(batches::parse_min_deals("1").unwrap(), 1);
    for bad in ["0", "abc", "", "-1", "1.5", " 10", "10 "] {
        assert!(
            batches::parse_min_deals(bad).is_err(),
            "{bad:?} はエラーになること"
        );
    }
}

#[test]
fn パイプラインはカンマ区切りで読む() {
    assert_eq!(
        batches::parse_pipelines("default,753186575").unwrap(),
        vec!["default".to_string(), "753186575".to_string()]
    );
    assert_eq!(
        batches::parse_pipelines(" default , 753186575 ").unwrap(),
        vec!["default".to_string(), "753186575".to_string()]
    );
    // 空（空白とカンマだけ）は、行が無いときと同じくエラー。
    for empty in ["", " ", ",", " , "] {
        assert!(
            batches::parse_pipelines(empty).is_err(),
            "{empty:?} はエラーになること"
        );
    }
}

// ---------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------

#[test]
fn cli_detect_batches_は作った数と捨てた数を出力する() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);
    let db = path.to_str().unwrap();

    let (code, out, err) = run_cli(&["detect-batches", "--db", db], NOW);
    assert_eq!(code, 0, "err: {err}");
    assert_eq!(out, "created=4 skipped_groups=2\n");

    let (code, out, err) = run_cli(&["detect-batches", "--db", db], NOW);
    assert_eq!(code, 0, "err: {err}");
    assert_eq!(out, "created=0 skipped_groups=2\n");
}

#[test]
fn cli_detect_batches_は位置引数を受け付けない() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);
    let (code, _out, err) = run_cli(
        &["detect-batches", "--db", path.to_str().unwrap(), "x"],
        NOW,
    );
    assert_eq!(code, 2);
    assert!(err.contains("detect-batches"), "使い方が出ること: {err}");
}

#[test]
fn cli_detect_batches_はマイグレーションを当ててから流す() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.db");
    {
        // RL08 より前に作った DB の代わり（`0008` が当たっていない）。
        let mut conn = db::open(&path).unwrap();
        db::migrate_with(&mut conn, &db::MIGRATIONS[..2], NOW).unwrap();
    }
    assert_eq!(
        count(
            &path,
            "SELECT COUNT(*) FROM ops_settings WHERE key = 'list_batch.min_deals'"
        ),
        0,
        "最初は設定の行が無い"
    );

    let (code, out, err) = run_cli(&["detect-batches", "--db", path.to_str().unwrap()], NOW);
    assert_eq!(code, 0, "err: {err}");
    assert_eq!(out, "created=0 skipped_groups=0\n");
    assert_eq!(
        query(
            &path,
            "SELECT value FROM ops_settings WHERE key = 'list_batch.min_deals'"
        ),
        to_strings(&[vec!["10"]])
    );
}
