//! RL02 のテスト。
//!
//! テストごとにメモリ上の DB を作る（CLI は一時ディレクトリの DB）。
//! `now` は `2027-01-31T00:00:00Z` に固定する。

use super::consumption::{self, CallLink, DealTarget};
use super::{cli, db, report};
use rusqlite::types::Value;
use rusqlite::Connection;
use std::path::PathBuf;

const NOW: &str = "2027-01-31T00:00:00Z";

/// RL02 のビュー 7 本。
const VIEWS: [&str; 7] = [
    "ops_v_business_day_progress",
    "ops_v_member_monthly_progress",
    "ops_v_unit_monthly_progress",
    "ops_v_department_monthly_progress",
    "ops_v_month_gaps",
    "ops_v_unit_unresolved_metrics",
    "ops_v_batch_outcomes",
];

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

fn migrated() -> Connection {
    let mut conn = db::open_in_memory().unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    conn
}

/// migrate → RL01 の load_sample → sample_rl02.sql。
fn with_sample() -> Connection {
    let mut conn = migrated();
    db::load_sample(&mut conn).unwrap();
    cli::load_sample_rl02(&mut conn).unwrap();
    conn
}

/// 一時ディレクトリに、migrate → load_sample → load_sample_rl02 した DB を作る。
fn sample_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("ops.db");
    {
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW).unwrap();
        db::load_sample(&mut conn).unwrap();
        cli::load_sample_rl02(&mut conn).unwrap();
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

fn to_strings(rows: &[Vec<&str>]) -> Vec<Vec<String>> {
    rows.iter()
        .map(|row| row.iter().map(|s| s.to_string()).collect())
        .collect()
}

/// 1 行の期待値（`["11", "400"]` → `vec!["11", "400"]`）。
fn strs(values: &[&str]) -> Vec<String> {
    values.iter().map(|s| s.to_string()).collect()
}

/// 順不同で比べる（ビューは ORDER BY を持たない）。
fn sorted(mut rows: Vec<Vec<String>>) -> Vec<Vec<String>> {
    rows.sort();
    rows
}

fn object_exists(conn: &Connection, kind: &str, name: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = ?1 AND name = ?2)",
        [kind, name],
        |row| row.get(0),
    )
    .unwrap()
}

/// 月次の進捗の 1 行（`actual`, `target`）。NULL は空文字。
fn progress(
    conn: &Connection,
    view: &str,
    scope_column: &str,
    day: &str,
    scope_id: &str,
    metric: &str,
) -> Vec<String> {
    let found = rows(
        conn,
        &format!(
            "SELECT actual, target FROM {view} \
             WHERE day = '{day}' AND {scope_column} = '{scope_id}' AND metric = '{metric}'"
        ),
    );
    assert_eq!(
        found.len(),
        1,
        "{view} {day} {scope_id} {metric}: {found:?}"
    );
    found.into_iter().next().unwrap()
}

/// 配布の回の結果の 1 行（first_call, appointment, meeting_held, won）。NULL は空文字。
fn outcome(conn: &Connection, batch_id: i64, deal_id: i64) -> Vec<String> {
    let found = rows(
        conn,
        &format!(
            "SELECT first_call_date, appointment_date, meeting_held_date, won_date \
             FROM ops_v_batch_outcomes WHERE batch_id = {batch_id} AND deal_id = {deal_id}"
        ),
    );
    assert_eq!(found.len(), 1, "回 {batch_id} 取引 {deal_id}: {found:?}");
    found.into_iter().next().unwrap()
}

/// 消化の行を `(scope, scope_id, deals_total, deals_called, deals_contact_only)` で返す。
fn consumption_rows(
    conn: &Connection,
    batch_id: i64,
    as_of: &str,
) -> Vec<(String, String, i64, i64, i64)> {
    consumption::list_consumption(conn, batch_id, as_of)
        .unwrap()
        .into_iter()
        .map(|row| {
            (
                row.scope,
                row.scope_id,
                row.deals_total,
                row.deals_called,
                row.deals_contact_only,
            )
        })
        .collect()
}

fn tuple(
    scope: &str,
    scope_id: &str,
    total: i64,
    called: i64,
    contact_only: i64,
) -> (String, String, i64, i64, i64) {
    (
        scope.to_string(),
        scope_id.to_string(),
        total,
        called,
        contact_only,
    )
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

// ---------------------------------------------------------------------
// マイグレーション
// ---------------------------------------------------------------------

#[test]
fn migration_0002_adds_views_and_setting() {
    let conn = migrated();
    for name in VIEWS {
        assert!(object_exists(&conn, "view", name), "ビュー {name} が無い");
        assert!(
            !object_exists(&conn, "table", name),
            "{name} がテーブルになっている"
        );
    }
    assert_eq!(
        rows(
            &conn,
            "SELECT value, note FROM ops_settings WHERE key = 'list_batch.outcome_days'"
        ),
        to_strings(&[vec!["120", "[仮] 回の結果を見る日数"]])
    );
}

// ---------------------------------------------------------------------
// 営業日
// ---------------------------------------------------------------------

#[test]
fn business_day_progress_counts_business_days() {
    let conn = with_sample();
    for (day, seq) in [
        ("2027-01-01", "0"),
        ("2027-01-04", "1"),
        ("2027-01-05", "2"),
        ("2027-01-08", "5"),
        ("2027-01-11", "5"),
        ("2027-01-12", "6"),
        ("2027-01-31", "19"),
    ] {
        assert_eq!(
            rows(
                &conn,
                &format!(
                    "SELECT business_day_seq, business_days_in_month, calendar_complete \
                     FROM ops_v_business_day_progress WHERE day = '{day}'"
                )
            ),
            to_strings(&[vec![seq, "19", "1"]]),
            "{day}"
        );
    }
}

#[test]
fn business_day_progress_marks_incomplete_month() {
    let conn = with_sample();
    conn.execute("DELETE FROM ops_calendar_days WHERE day = '2027-01-15'", [])
        .unwrap();
    assert_eq!(
        rows(
            &conn,
            "SELECT DISTINCT calendar_complete FROM ops_v_business_day_progress WHERE month = '2027-01'"
        ),
        to_strings(&[vec!["0"]]),
        "1 月のどの行も暦の欠けになるはず"
    );
}

// ---------------------------------------------------------------------
// 予実
// ---------------------------------------------------------------------

#[test]
fn member_monthly_progress() {
    let conn = with_sample();
    let view = "ops_v_member_monthly_progress";
    assert_eq!(
        progress(&conn, view, "member_id", "2027-01-08", "m-002", "calls"),
        strs(&["11", "400"])
    );
    assert_eq!(
        progress(
            &conn,
            view,
            "member_id",
            "2027-01-31",
            "m-002",
            "appointments"
        ),
        strs(&["1", "10"])
    );
    assert_eq!(
        progress(&conn, view, "member_id", "2027-01-31", "m-002", "won"),
        strs(&["1", ""])
    );
    assert_eq!(
        progress(&conn, view, "member_id", "2027-01-04", "m-002", "calls"),
        strs(&["0", "400"])
    );
}

#[test]
fn unit_monthly_progress() {
    let conn = with_sample();
    let view = "ops_v_unit_monthly_progress";
    assert_eq!(
        progress(&conn, view, "unit_id", "2027-01-12", "u-fs-1", "calls"),
        strs(&["17", "1200"])
    );
    assert_eq!(
        progress(&conn, view, "unit_id", "2027-01-12", "u-fs-2", "calls"),
        strs(&["5", ""])
    );
}

#[test]
fn department_monthly_progress() {
    let conn = with_sample();
    let view = "ops_v_department_monthly_progress";
    assert_eq!(
        progress(
            &conn,
            view,
            "department",
            "2027-01-31",
            "fs",
            "appointments"
        ),
        strs(&["1", "60"])
    );
    assert_eq!(
        progress(
            &conn,
            view,
            "department",
            "2027-01-31",
            "bpo",
            "appointments"
        ),
        strs(&["1", ""])
    );
}

// ---------------------------------------------------------------------
// リストの消化
// ---------------------------------------------------------------------

#[test]
fn consumption_batch1_as_of_month_end() {
    let conn = with_sample();
    assert_eq!(
        consumption_rows(&conn, 1, "2027-01-31"),
        vec![
            tuple("member", "m-002", 2, 2, 0),
            tuple("member", "m-003", 2, 2, 0),
            tuple("unit", "u-fs-1", 4, 4, 0),
            tuple("total", "total", 4, 4, 0),
        ]
    );
}

#[test]
fn consumption_batch1_as_of_first_days() {
    let conn = with_sample();
    // 2027-01-05T15:30:00Z の架電は業務日 01-06 なので入らない
    assert_eq!(
        consumption_rows(&conn, 1, "2027-01-05"),
        vec![
            tuple("member", "m-002", 2, 2, 0),
            tuple("member", "m-003", 2, 0, 0),
            tuple("unit", "u-fs-1", 4, 2, 0),
            tuple("total", "total", 4, 2, 0),
        ]
    );
}

#[test]
fn consumption_batch1_does_not_change_after_closing() {
    let conn = with_sample();
    // 回 1 は 2027-02-01 に締めているので、2 月の架電（取引 1）は入らない（配り直しても過去の回は変わらない）
    assert_eq!(
        consumption_rows(&conn, 1, "2027-02-15"),
        consumption_rows(&conn, 1, "2027-01-31")
    );
}

#[test]
fn consumption_batch2() {
    let conn = with_sample();
    assert_eq!(
        consumption_rows(&conn, 2, "2027-01-31"),
        vec![
            tuple("member", "m-004", 1, 1, 0),
            tuple("unit", "u-bpo-1", 1, 1, 0),
            tuple("total", "total", 1, 1, 0),
        ]
    );
}

#[test]
fn consumption_batch3_on_distribution_day() {
    let conn = with_sample();
    assert_eq!(
        consumption_rows(&conn, 3, "2027-02-01"),
        vec![
            tuple("member", "m-002", 2, 1, 0),
            tuple("unit", "u-fs-1", 2, 1, 0),
            tuple("total", "total", 2, 1, 0),
        ]
    );
}

#[test]
fn consumption_batch3_before_distribution() {
    let conn = with_sample();
    assert_eq!(
        consumption_rows(&conn, 3, "2027-01-31"),
        vec![
            tuple("member", "m-002", 2, 0, 0),
            tuple("unit", "u-fs-1", 2, 0, 0),
            tuple("total", "total", 2, 0, 0),
        ]
    );
}

#[test]
fn consumption_batch3_counts_contact_calls() {
    let conn = with_sample();
    // 取引 4 は、照合した HubSpot の通話がコンタクト経由なので消化に入り、内訳のコンタクト経由にも入る
    assert_eq!(
        consumption_rows(&conn, 3, "2027-02-28"),
        vec![
            tuple("member", "m-002", 2, 2, 1),
            tuple("unit", "u-fs-1", 2, 2, 1),
            tuple("total", "total", 2, 2, 1),
        ]
    );
}

#[test]
fn call_links_prefers_direct_match_over_own_contact() {
    let conn = with_sample();
    // 架電そのものはコンタクト経由（取引 1）だが、照合した HubSpot の通話は直接（取引 4）
    let max_id: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(activity_id), 0) FROM ops_activities",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let zoom_id = max_id + 1;
    let hubspot_id = max_id + 2;
    conn.execute(
        "INSERT INTO ops_activities
           (activity_id, source, source_activity_id, activity_type, member_id, deal_id,
            occurred_at, occurred_date, direction, call_result, deal_via)
         VALUES (?1, 'zoom_phone', 'rl02a-zp-1', 'call', 'm-002', 1,
                 '2027-02-03T02:00:00Z', '2027-02-03', 'outbound', 'no_answer', 'contact')",
        rusqlite::params![zoom_id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO ops_activities
           (activity_id, source, source_activity_id, activity_type, member_id, deal_id,
            occurred_at, occurred_date, direction, call_result, deal_via)
         VALUES (?1, 'hubspot', 'rl02a-hs-1', 'call', 'm-002', 4,
                 '2027-02-03T02:00:00Z', '2027-02-03', 'outbound', 'no_answer', 'direct')",
        rusqlite::params![hubspot_id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO ops_call_matches (zoom_activity_id, hubspot_activity_id, method, matched_at)
         VALUES (?1, ?2, 'tail9_3min:v1', '2027-02-04T00:00:00Z')",
        rusqlite::params![zoom_id, hubspot_id],
    )
    .unwrap();

    // 足した架電は、対応した通話の直接の取引 4 に付く。取引 4 に直接の架電ができたので、内訳のコンタクト経由は 0
    // （架電そのもののコンタクト経由の取引 1 を先に使うと、取引 4 はコンタクト経由だけのままで 1 になる）
    assert_eq!(
        consumption_rows(&conn, 3, "2027-02-28"),
        vec![
            tuple("member", "m-002", 2, 2, 0),
            tuple("unit", "u-fs-1", 2, 2, 0),
            tuple("total", "total", 2, 2, 0),
        ]
    );
    // 最初の架電は 2027-02-02 のまま（rl02-hs-3 の方が早い）
    assert_eq!(outcome(&conn, 3, 4), strs(&["2027-02-02", "", "", ""]));
}

/// 架電 1 本は取引 1 つにだけ付く（直接に当たるなら、コンタクト経由の取引は数えない）。
#[test]
fn call_links_keeps_one_deal_per_call() {
    let conn = with_sample();
    // 架電そのものはコンタクト経由（取引 4）、照合した HubSpot の通話は直接（取引 2）。
    // 直接が先に来るので、この架電は取引 2 にだけ付く。
    let max_id: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(activity_id), 0) FROM ops_activities",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let zoom_id = max_id + 1;
    let hubspot_id = max_id + 2;
    conn.execute(
        "INSERT INTO ops_activities
           (activity_id, source, source_activity_id, activity_type, member_id, deal_id,
            occurred_at, occurred_date, direction, call_result, deal_via)
         VALUES (?1, 'zoom_phone', 'rl02a-zp-2', 'call', 'm-002', 4,
                 '2027-01-05T02:00:00Z', '2027-01-05', 'outbound', 'no_answer', 'contact')",
        rusqlite::params![zoom_id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO ops_activities
           (activity_id, source, source_activity_id, activity_type, member_id, deal_id,
            occurred_at, occurred_date, direction, call_result, deal_via)
         VALUES (?1, 'hubspot', 'rl02a-hs-2', 'call', 'm-002', 2,
                 '2027-01-05T02:00:00Z', '2027-01-05', 'outbound', 'no_answer', 'direct')",
        rusqlite::params![hubspot_id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO ops_call_matches (zoom_activity_id, hubspot_activity_id, method, matched_at)
         VALUES (?1, ?2, 'tail9_3min:v1', '2027-01-06T00:00:00Z')",
        rusqlite::params![zoom_id, hubspot_id],
    )
    .unwrap();

    // 取引 4（m-003 に配った取引）はコンタクト経由で数えない。
    // `call_links` の「直接に当たるなら contact は NULL」の 2 行が無いと、unit・total が 4,3,1 になって落ちる。
    assert_eq!(
        consumption_rows(&conn, 1, "2027-01-05"),
        vec![
            tuple("member", "m-002", 2, 2, 0),
            tuple("member", "m-003", 2, 0, 0),
            tuple("unit", "u-fs-1", 4, 2, 0),
            tuple("total", "total", 4, 2, 0),
        ]
    );
}

#[test]
fn consumption_rejects_unknown_batch_and_bad_as_of() {
    let conn = with_sample();
    let error = consumption::list_consumption(&conn, 99, "2027-01-31").unwrap_err();
    assert!(format!("{error:#}").contains("配布の回がありません"));
    assert!(consumption::list_consumption(&conn, 1, "2027/01/31").is_err());
    for bad in ["2027-1-31", "2027-01-31T00:00:00Z", "", "2027-02-30"] {
        assert!(
            consumption::list_consumption(&conn, 1, bad).is_err(),
            "{bad:?} はエラーになるはず"
        );
    }
}

/// 消化の行のまとめ（DB を使わない純粋な計算）。
#[test]
fn build_rows_counts_deals_not_calls() {
    let targets = vec![
        DealTarget {
            deal_id: 1,
            member_id: Some("m-002".to_string()),
            unit_id: Some("u-fs-1".to_string()),
        },
        DealTarget {
            deal_id: 2,
            member_id: Some("m-002".to_string()),
            unit_id: Some("u-fs-1".to_string()),
        },
        // 全体に配った（相手が分からない）取引
        DealTarget {
            deal_id: 3,
            member_id: None,
            unit_id: None,
        },
    ];
    let calls = vec![
        // 同じ取引に 2 人が架電（ユニット・全体では 1 件）
        CallLink {
            member_id: Some("m-002".to_string()),
            direct_deal_id: Some(1),
            contact_deal_id: None,
        },
        CallLink {
            member_id: Some("m-001".to_string()),
            direct_deal_id: Some(1),
            contact_deal_id: None,
        },
        // コンタクト経由だけ
        CallLink {
            member_id: Some("m-002".to_string()),
            direct_deal_id: None,
            contact_deal_id: Some(2),
        },
        // 担当者が分からない架電（全体では消化に入る）
        CallLink {
            member_id: None,
            direct_deal_id: Some(3),
            contact_deal_id: None,
        },
        // 回の対象外の取引は数えない
        CallLink {
            member_id: Some("m-002".to_string()),
            direct_deal_id: Some(9),
            contact_deal_id: None,
        },
    ];

    assert_eq!(
        consumption::build_rows(&targets, &calls)
            .into_iter()
            .map(|row| {
                (
                    row.scope,
                    row.scope_id,
                    row.deals_total,
                    row.deals_called,
                    row.deals_contact_only,
                )
            })
            .collect::<Vec<_>>(),
        vec![
            tuple("member", "m-002", 2, 2, 1),
            tuple("unit", "u-fs-1", 2, 2, 1),
            tuple("total", "total", 3, 3, 1),
        ]
    );
}

/// 直接の関連がコンタクト経由より先に来る（DB を使わない純粋な計算）。
#[test]
fn build_rows_direct_wins_over_contact() {
    let targets = vec![DealTarget {
        deal_id: 1,
        member_id: Some("m-002".to_string()),
        unit_id: Some("u-fs-1".to_string()),
    }];
    let calls = vec![
        // m-002 はコンタクト経由だけ
        CallLink {
            member_id: Some("m-002".to_string()),
            direct_deal_id: None,
            contact_deal_id: Some(1),
        },
        // m-001 は直接
        CallLink {
            member_id: Some("m-001".to_string()),
            direct_deal_id: Some(1),
            contact_deal_id: None,
        },
    ];

    assert_eq!(
        consumption::build_rows(&targets, &calls)
            .into_iter()
            .map(|row| {
                (
                    row.scope,
                    row.scope_id,
                    row.deals_total,
                    row.deals_called,
                    row.deals_contact_only,
                )
            })
            .collect::<Vec<_>>(),
        vec![
            tuple("member", "m-002", 1, 1, 1),
            tuple("unit", "u-fs-1", 1, 1, 0),
            tuple("total", "total", 1, 1, 0),
        ]
    );
}

// ---------------------------------------------------------------------
// 配布の後の結果
// ---------------------------------------------------------------------

#[test]
fn batch_outcomes_first_call_and_events() {
    let conn = with_sample();
    assert_eq!(
        outcome(&conn, 1, 2),
        strs(&["2027-01-05", "2027-01-05", "2027-01-08", ""])
    );
    assert_eq!(
        outcome(&conn, 2, 3),
        strs(&["2027-01-05", "2027-01-05", "2027-01-08", "2027-01-20"])
    );
    // 取引 5 は架電そのものに取引が無く、HubSpot の通話との対応で付く
    assert_eq!(outcome(&conn, 1, 5), strs(&["2027-01-12", "", "", ""]));
}

#[test]
fn batch_outcomes_through_redistribution_role_change_and_accounting() {
    let conn = with_sample();
    // 回 1・取引 1: 2 月の架電は回 1 に入らない。キャンセルしかないのでアポは無し。
    // 成約は配り直した回 3 に付く。
    assert_eq!(outcome(&conn, 1, 1), strs(&["2027-01-05", "", "", ""]));
    // 回 3・取引 1: 担当が 02-15 に替わっても、回への付け方は変わらない
    assert_eq!(
        outcome(&conn, 3, 1),
        strs(&["2027-02-01", "", "", "2027-03-10"])
    );
    // 回 3・取引 4: コンタクト経由の架電も最初の架電に入る
    assert_eq!(outcome(&conn, 3, 4), strs(&["2027-02-02", "", "", ""]));

    // 計上の取引（取引 7）はどの回にも出ない
    assert_eq!(
        rows(
            &conn,
            "SELECT COUNT(*) FROM ops_v_batch_outcomes WHERE deal_id = 7"
        ),
        to_strings(&[vec!["0"]])
    );
    // 同じ受注（取引 1 と計上の取引 7）を 2 回数えない（取引 1 の成約は回 3 にだけ付く）
    assert_eq!(
        rows(
            &conn,
            "SELECT batch_id, won_date FROM ops_v_batch_outcomes \
             WHERE deal_id IN (1, 7) AND won_date IS NOT NULL"
        ),
        to_strings(&[vec!["3", "2027-03-10"]])
    );
}

#[test]
fn batch_outcomes_uses_the_same_events_as_the_metrics() {
    let conn = with_sample();
    // 定義に無い source の won を、回 3 の結果の期間の中で一番早い日に足す。
    // 月次の予実の won には入らないので、回の won_date にも付かない（RL01 のビューと同じ集合）。
    conn.execute(
        "INSERT INTO ops_funnel_events
           (deal_id, member_id, event_type, occurred_at, occurred_date, source, source_event_key)
         VALUES (1, 'm-002', 'won', '2027-02-20T02:00:00Z', '2027-02-20', 'manual', 'rl02-test-won-manual')",
        [],
    )
    .unwrap();
    assert_eq!(
        outcome(&conn, 3, 1),
        strs(&["2027-02-01", "", "", "2027-03-10"])
    );
    assert_eq!(outcome(&conn, 1, 1), strs(&["2027-01-05", "", "", ""]));
    // 予実側にも入っていない
    assert!(rows(
        &conn,
        "SELECT * FROM ops_v_member_daily_metrics WHERE day = '2027-02-20'"
    )
    .is_empty());

    // 定義の source（hubspot）の won を同じ日に足すと、予実にも入り、回の won_date はその日になる
    conn.execute(
        "INSERT INTO ops_funnel_events
           (deal_id, member_id, event_type, occurred_at, occurred_date, source, source_event_key)
         VALUES (1, 'm-002', 'won', '2027-02-20T02:00:00Z', '2027-02-20', 'hubspot', 'rl02-test-won-hubspot')",
        [],
    )
    .unwrap();
    assert_eq!(
        outcome(&conn, 3, 1),
        strs(&["2027-02-01", "", "", "2027-02-20"])
    );
    assert_eq!(
        rows(
            &conn,
            "SELECT won FROM ops_v_member_daily_metrics WHERE day = '2027-02-20' AND member_id = 'm-002'"
        ),
        to_strings(&[vec!["1"]])
    );
}

#[test]
fn batch_outcomes_respects_outcome_days() {
    let conn = with_sample();
    conn.execute(
        "UPDATE ops_settings SET value = '30' WHERE key = 'list_batch.outcome_days'",
        [],
    )
    .unwrap();
    // 02-01 から 37 日後なので期間の外。回 1 にも付かない
    assert_eq!(outcome(&conn, 3, 1), strs(&["2027-02-01", "", "", ""]));
    assert_eq!(outcome(&conn, 1, 1), strs(&["2027-01-05", "", "", ""]));
    // 期間の中の出来事は変わらない
    assert_eq!(
        outcome(&conn, 2, 3),
        strs(&["2027-01-05", "2027-01-05", "2027-01-08", "2027-01-20"])
    );
}

#[test]
fn batch_outcomes_fails_when_setting_is_broken() {
    let conn = with_sample();
    for bad in ["abc", "-1", "", "12a"] {
        conn.execute(
            "UPDATE ops_settings SET value = ?1 WHERE key = 'list_batch.outcome_days'",
            [bad],
        )
        .unwrap();
        let mut stmt = conn.prepare("SELECT * FROM ops_v_batch_outcomes").unwrap();
        let mut query = stmt.query(rusqlite::params![]).unwrap();
        let failed = loop {
            match query.next() {
                Ok(Some(_)) => continue,
                Ok(None) => break false,
                Err(_) => break true,
            }
        };
        assert!(failed, "{bad:?} のときはエラーになるはず");
    }
}

// ---------------------------------------------------------------------
// 暦・所属の欠け
// ---------------------------------------------------------------------

#[test]
fn month_gaps_lists_months_without_calendar() {
    let conn = with_sample();
    assert_eq!(
        sorted(rows(
            &conn,
            "SELECT month, calendar_days, days_in_month FROM ops_v_month_gaps"
        )),
        to_strings(&[vec!["2027-02", "0", "28"], vec!["2027-03", "0", "31"]])
    );
}

#[test]
fn unresolved_metrics_fall_back_to_member_department() {
    let conn = with_sample();
    // m-001 の 2026-11-30（所属の前）に外向きの zoom_phone の架電を 1 件足す
    conn.execute(
        "INSERT INTO ops_activities
           (source, source_activity_id, activity_type, member_id, occurred_at, occurred_date, direction, call_result)
         VALUES ('zoom_phone', 'rl02-test-20261130', 'call', 'm-001', '2026-11-30T02:00:00Z', '2026-11-30', 'outbound', 'no_answer')",
        [],
    )
    .unwrap();

    assert_eq!(
        rows(
            &conn,
            "SELECT day, member_id, metric, value FROM ops_v_unit_unresolved_metrics WHERE day = '2026-11-30'"
        ),
        to_strings(&[vec!["2026-11-30", "m-001", "calls", "1"]])
    );
    // その月の暦は無いので、進捗の行は出ず、月次の欠けに出る
    assert!(rows(
        &conn,
        "SELECT * FROM ops_v_department_monthly_progress WHERE month = '2026-11'"
    )
    .is_empty());
    assert_eq!(
        rows(
            &conn,
            "SELECT month, calendar_days, days_in_month FROM ops_v_month_gaps WHERE month = '2026-11'"
        ),
        to_strings(&[vec!["2026-11", "0", "30"]])
    );

    // 暦を足すと、部門は所属ユニットではなくメンバーの部門（fs）で入る
    conn.execute(
        "INSERT INTO ops_calendar_days (day, month, is_business_day) VALUES ('2026-11-30', '2026-11', 1)",
        [],
    )
    .unwrap();
    assert_eq!(
        rows(
            &conn,
            "SELECT department, actual FROM ops_v_department_monthly_progress \
             WHERE day = '2026-11-30' AND metric = 'calls'"
        ),
        to_strings(&[vec!["fs", "1"]])
    );
}

// ---------------------------------------------------------------------
// report
// ---------------------------------------------------------------------

#[test]
fn period_totals_member_and_unit() {
    let conn = with_sample();
    assert_eq!(
        report::period_totals(
            &conn,
            "2027-01-01",
            "2027-01-31",
            report::ReportScope::Member("m-002".to_string())
        )
        .unwrap(),
        vec![
            ("calls".to_string(), 11),
            ("connected_calls".to_string(), 3),
            ("contacts".to_string(), 2),
            ("decision_maker_contacts".to_string(), 1),
            ("appointments".to_string(), 1),
            ("meetings_held".to_string(), 2),
            ("yomi".to_string(), 1),
            ("won".to_string(), 1),
            ("lost".to_string(), 0),
        ]
    );
    assert_eq!(
        report::period_totals(
            &conn,
            "2027-01-01",
            "2027-01-31",
            report::ReportScope::Unit("u-fs-2".to_string())
        )
        .unwrap(),
        vec![
            ("calls".to_string(), 5),
            ("connected_calls".to_string(), 0),
            ("contacts".to_string(), 0),
            ("decision_maker_contacts".to_string(), 0),
            ("appointments".to_string(), 0),
            ("meetings_held".to_string(), 0),
            ("yomi".to_string(), 0),
            ("won".to_string(), 0),
            ("lost".to_string(), 0),
        ]
    );
}

#[test]
fn period_totals_all_and_bad_days() {
    let conn = with_sample();
    // メンバー全員分の合計（m-001 1 + m-002 11 + m-003 10 + m-004 8）
    let all =
        report::period_totals(&conn, "2027-01-01", "2027-01-31", report::ReportScope::All).unwrap();
    assert_eq!(all.first().cloned(), Some(("calls".to_string(), 30)));
    // 範囲の外（3 月の成約）は入らない
    assert_eq!(
        report::period_totals(
            &conn,
            "2027-03-01",
            "2027-03-31",
            report::ReportScope::Member("m-002".to_string())
        )
        .unwrap()
        .iter()
        .find(|(metric, _)| metric == "won")
        .cloned(),
        Some(("won".to_string(), 1))
    );
    for (from, to) in [
        ("2027/01/01", "2027-01-31"),
        ("2027-01-01", "2027-1-31"),
        ("", "2027-01-31"),
        // 範囲が逆（全部 0 を返さず、入力の誤りとして止める）
        ("2027-01-31", "2027-01-01"),
    ] {
        assert!(
            report::period_totals(&conn, from, to, report::ReportScope::All).is_err(),
            "{from:?} 〜 {to:?} はエラーになるはず"
        );
    }
}

// ---------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------

#[test]
fn cli_load_sample_rl02_needs_sample_and_runs_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ops.db");
    let path_str = path.to_str().unwrap();

    // load-sample の前（ops_members が空）はエラー
    let (code, out, err) = run_cli(&["load-sample-rl02", "--db", path_str], NOW);
    assert_eq!(code, 1);
    assert!(out.is_empty(), "{out}");
    assert!(err.contains("先に load-sample を流してください"), "{err}");

    let (code, _, _) = run_cli(&["load-sample", "--db", path_str], NOW);
    assert_eq!(code, 0);
    let (code, _, _) = run_cli(&["load-sample-rl02", "--db", path_str], NOW);
    assert_eq!(code, 0);

    // 2 回目はエラー（活动中身のロールバックも確かめる）
    let (code, out, err) = run_cli(&["load-sample-rl02", "--db", path_str], NOW);
    assert_eq!(code, 1);
    assert!(out.is_empty(), "{out}");
    assert!(!err.trim().is_empty());
    let conn = db::open(&path).unwrap();
    assert_eq!(
        rows(
            &conn,
            "SELECT COUNT(*) FROM ops_activities WHERE source_activity_id LIKE 'rl02-%'"
        ),
        to_strings(&[vec!["5"]])
    );
}

#[test]
fn cli_report_prints_metric_values() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    let path_str = path.to_str().unwrap();

    let (code, out, err) = run_cli(
        &[
            "report",
            "--db",
            path_str,
            "--from",
            "2027-01-01",
            "--to",
            "2027-01-31",
            "--member",
            "m-002",
        ],
        NOW,
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        out,
        "calls=11\nconnected_calls=3\ncontacts=2\ndecision_maker_contacts=1\nappointments=1\n\
         meetings_held=2\nyomi=1\nwon=1\nlost=0\n"
    );

    // --member と --unit は同時に指定できない／--from・--to は要る／同じオプションは 2 回指定できない
    for args in [
        vec![
            "report",
            "--db",
            path_str,
            "--from",
            "2027-01-01",
            "--to",
            "2027-01-31",
            "--member",
            "m-002",
            "--unit",
            "u-fs-1",
        ],
        vec!["report", "--db", path_str, "--to", "2027-01-31"],
        vec![
            "report",
            "--db",
            path_str,
            "--from",
            "2027-01-01",
            "--to",
            "2027-01-31",
            "--unknown",
            "x",
        ],
        vec![
            "report",
            "--db",
            path_str,
            "--db",
            path_str,
            "--from",
            "2027-01-01",
            "--to",
            "2027-01-31",
        ],
        vec![
            "report",
            "--db",
            path_str,
            "--from",
            "2027-01-01",
            "--from",
            "2027-01-02",
            "--to",
            "2027-01-31",
        ],
    ] {
        let (code, out, _) = run_cli(&args, NOW);
        assert_eq!(code, 2, "{args:?}");
        assert!(out.is_empty(), "{args:?}: {out}");
    }

    // 範囲が逆のときは終了コード 1（全部 0 を出さない）
    let (code, out, err) = run_cli(
        &[
            "report",
            "--db",
            path_str,
            "--from",
            "2027-01-31",
            "--to",
            "2027-01-01",
        ],
        NOW,
    );
    assert_eq!(code, 1);
    assert!(out.is_empty(), "{out}");
    assert!(!err.trim().is_empty());
}

/// 引数なし・知らないサブコマンドのどちらでも、RL02 の 3 つが一覧に出る。
#[test]
fn cli_usage_lists_rl02_subcommands() {
    let marker = "しらないサブコマンド-サンプルA-0123";
    let none: Vec<&str> = Vec::new();
    for args in [none, vec![marker]] {
        let (code, out, err) = run_cli(&args, NOW);
        assert_eq!(code, 2, "{args:?}");
        assert!(out.is_empty(), "{args:?}: {out}");
        for name in ["load-sample-rl02", "report", "consumption"] {
            assert!(err.contains(name), "{args:?}: {name} が一覧に無い: {err}");
        }
        assert!(!err.contains(marker), "入力の本文が出ている: {err}");
    }
}

#[test]
fn cli_consumption_prints_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    let path_str = path.to_str().unwrap();

    let (code, out, err) = run_cli(
        &[
            "consumption",
            "--db",
            path_str,
            "--batch",
            "1",
            "--as-of",
            "2027-01-31",
        ],
        NOW,
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        out,
        "member|m-002|2|2|0\nmember|m-003|2|2|0\nunit|u-fs-1|4|4|0\ntotal|total|4|4|0\n"
    );

    // 存在しない回・形が違う日は終了コード 1
    let (code, out, err) = run_cli(
        &[
            "consumption",
            "--db",
            path_str,
            "--batch",
            "99",
            "--as-of",
            "2027-01-31",
        ],
        NOW,
    );
    assert_eq!(code, 1);
    assert!(out.is_empty(), "{out}");
    assert!(!err.trim().is_empty());

    let (code, out, _) = run_cli(
        &[
            "consumption",
            "--db",
            path_str,
            "--batch",
            "1",
            "--as-of",
            "2027/01/31",
        ],
        NOW,
    );
    assert_eq!(code, 1);
    assert!(out.is_empty(), "{out}");

    // 入力の本文は出さない
    let marker = "2027/01/31-マーカー";
    let (code, _, err) = run_cli(
        &[
            "consumption",
            "--db",
            path_str,
            "--batch",
            "1",
            "--as-of",
            marker,
        ],
        NOW,
    );
    assert_eq!(code, 1);
    assert!(!err.contains("マーカー"), "入力の本文が出ている: {err}");
}

#[test]
fn cli_report_and_consumption_do_not_create_missing_db() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nope.db");
    let path_str = path.to_str().unwrap();

    for args in [
        vec![
            "report",
            "--db",
            path_str,
            "--from",
            "2027-01-01",
            "--to",
            "2027-01-31",
        ],
        vec![
            "consumption",
            "--db",
            path_str,
            "--batch",
            "1",
            "--as-of",
            "2027-01-31",
        ],
    ] {
        let (code, out, err) = run_cli(&args, NOW);
        assert_eq!(code, 1, "{args:?}");
        assert!(out.is_empty(), "{args:?}: {out}");
        assert!(!err.contains("nope.db"), "入力のパスが出ている: {err}");
        assert!(!path.exists(), "{args:?}: DB ファイルが作られてしまった");
    }
}
