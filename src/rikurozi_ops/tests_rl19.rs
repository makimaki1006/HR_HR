//! RL19 のテスト。
//!
//! テストごとに一時ディレクトリの DB を作る。サンプルの値はすべて架空
//! （仕様書 `docs/rikurozi_ops/tasks/RL19-consumption-by-batch-deals.md`）。
//!
//! - 1: 直す前の読み方（期間だけで絞る SQL）と、直した後の読み方（回の取引から辿る）の行が同じ
//! - 2: 回の取引に関係の無い外向きの Zoom の架電を 5,000 本ずつ足しても、1 と同じ行
//! - 3: `CALL_LINKS_SQL` の計画が回の取引から始まり、`ops_activities`・`ops_call_matches` を全部読まない
//!
//! 4（RL02・RL02a・RL14・RL17 の既存のテストの期待値が今も同じ）は、このファイルを足しただけで
//! 既存のテストが変わらないこと（`cargo test --lib rikurozi_ops`）で確かめる。

use super::consumption::{self, CallLink, ConsumptionRow};
use super::{batches, cli, db, ingest};
use chrono::{Duration, NaiveDate};
use rusqlite::{params, Connection};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// `migrate`・`ingest` に渡す `now`（RL08・RL17 と同じ）。
const NOW: &str = "2027-03-20T03:00:00Z";
/// RL02 のサンプルを入れるときの `now`。
const NOW_RL02: &str = "2027-01-31T00:00:00Z";

/// 直す前の `call_links` の SQL（`a.occurred_date` の期間だけで絞り、回の取引で絞らない）。
///
/// 束縛する値: `?1` = 期間の始まり、`?2` = 期間の終わり（この日は含まない）。
const OLD_CALL_LINKS_SQL: &str = "SELECT
  a.member_id,
  CASE
    WHEN a.deal_id IS NOT NULL AND a.deal_via = 'direct' THEN a.deal_id
    WHEN h.deal_id IS NOT NULL AND h.deal_via = 'direct' THEN h.deal_id
    ELSE NULL
  END AS direct_deal_id,
  CASE
    WHEN a.deal_id IS NOT NULL AND a.deal_via = 'direct' THEN NULL
    WHEN h.deal_id IS NOT NULL AND h.deal_via = 'direct' THEN NULL
    WHEN a.deal_id IS NOT NULL AND a.deal_via = 'contact' THEN a.deal_id
    WHEN h.deal_id IS NOT NULL AND h.deal_via = 'contact' THEN h.deal_id
    ELSE NULL
  END AS contact_deal_id
FROM ops_activities a
JOIN ops_metric_definitions d
  ON d.metric = 'calls'
 AND d.source = a.source
 AND d.valid_from_month <= substr(a.occurred_date, 1, 7)
 AND (d.valid_to_month IS NULL OR substr(a.occurred_date, 1, 7) < d.valid_to_month)
LEFT JOIN ops_call_matches m ON m.zoom_activity_id = a.activity_id
LEFT JOIN ops_activities h ON h.activity_id = m.hubspot_activity_id
WHERE a.activity_type = 'call'
  AND a.direction = 'outbound'
  AND a.occurred_date >= ?1
  AND a.occurred_date < ?2";

// ---------------------------------------------------------------------
// 道具（RL17 の tests_rl17.rs と同じ並び）
// ---------------------------------------------------------------------

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/rikurozi_ops/fixtures/ingest")
        .join(name)
}

/// 外向きの架電を 1 件入れて、`activity_id` を返す。
fn insert_call(
    conn: &Connection,
    source: &str,
    source_activity_id: &str,
    member_id: Option<&str>,
    deal_id: Option<i64>,
    day: &str,
    deal_via: Option<&str>,
) -> i64 {
    conn.execute(
        "INSERT INTO ops_activities
           (source, source_activity_id, activity_type, member_id, deal_id,
            occurred_at, occurred_date, direction, call_result, deal_via)
         VALUES (?1, ?2, 'call', ?3, ?4, ?5, ?6, 'outbound', 'no_answer', ?7)",
        params![
            source,
            source_activity_id,
            member_id,
            deal_id,
            format!("{day}T02:00:00Z"),
            day,
            deal_via
        ],
    )
    .unwrap();
    conn.last_insert_rowid()
}

/// 出来事を 1 件入れる（手で入れた出来事。`source_event_key` は `derive:v` で始めない）。
fn insert_event(
    conn: &Connection,
    deal_id: i64,
    member_id: Option<&str>,
    event_type: &str,
    day: &str,
    source_event_key: &str,
) {
    conn.execute(
        "INSERT INTO ops_funnel_events
           (deal_id, member_id, event_type, occurred_at, occurred_date, source, source_event_key)
         VALUES (?1, ?2, ?3, ?4, ?5, 'hubspot', ?6)",
        params![
            deal_id,
            member_id,
            event_type,
            format!("{day}T02:00:00Z"),
            day,
            source_event_key
        ],
    )
    .unwrap();
}

/// 取引を 1 件入れて、`deal_id` を返す（架空の取引。会社も担当も付けない）。
fn insert_new_deal(conn: &Connection, hubspot_deal_id: &str, name: &str) -> i64 {
    conn.execute(
        "INSERT INTO ops_deals (hubspot_deal_id, company_id, name, pipeline, stage, created_at)
         VALUES (?1, NULL, ?2, 'default', 'appointmentscheduled', '2027-03-01T00:00:00Z')",
        params![hubspot_deal_id, name],
    )
    .unwrap();
    conn.last_insert_rowid()
}

/// 取引を回に入れる（配った相手は付けない）。
fn insert_batch_deal(conn: &Connection, batch_id: i64, deal_id: i64) {
    conn.execute(
        "INSERT INTO ops_list_batch_deals (batch_id, deal_id, member_id) VALUES (?1, ?2, NULL)",
        params![batch_id, deal_id],
    )
    .unwrap();
}

/// 取引を回に入れる（配った相手付き）。
fn insert_batch_deal_for(conn: &Connection, batch_id: i64, deal_id: i64, member_id: Option<&str>) {
    conn.execute(
        "INSERT INTO ops_list_batch_deals (batch_id, deal_id, member_id) VALUES (?1, ?2, ?3)",
        params![batch_id, deal_id, member_id],
    )
    .unwrap();
}

/// 外部 ID から取引の `deal_id` を引く。
fn deal_id_of(conn: &Connection, hubspot_deal_id: &str) -> i64 {
    conn.query_row(
        "SELECT deal_id FROM ops_deals WHERE hubspot_deal_id = ?1",
        params![hubspot_deal_id],
        |row| row.get(0),
    )
    .unwrap()
}

/// 配布の回を入れて、`batch_id` を返す。
fn insert_batch(
    conn: &Connection,
    list_id: i64,
    batch_key: &str,
    distributed_on: &str,
    closes_on: Option<&str>,
) -> i64 {
    conn.execute(
        "INSERT INTO ops_list_batches (list_id, batch_key, distributed_on, closes_on)
         VALUES (?1, ?2, ?3, ?4)",
        params![list_id, batch_key, distributed_on, closes_on],
    )
    .unwrap();
    conn.last_insert_rowid()
}

/// RL17 のテスト 5 の `add_outcome_cases` と同じ行（比べ用の DB の土台）。
fn add_outcome_cases(conn: &Connection) {
    // 配り直し: 取引 1（RL02 のサンプル）は回 1 と回 3 に入っている。
    // 期間の中の出来事（2027-02-10）は、後の回 3 にだけ付く。
    insert_event(
        conn,
        1,
        Some("m-002"),
        "appointment",
        "2027-02-10",
        "rl17-ev-in",
    );

    // 2027-03-01 に配った回（締め日は付けない）。
    conn.execute(
        "INSERT INTO ops_lists (list_key, name, segment)
         VALUES ('rl17-cases', '架空のリスト_場合分け', NULL)",
        [],
    )
    .unwrap();
    let list_id = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO ops_list_batches (list_id, batch_key, distributed_on, closes_on)
         VALUES (?1, 'rl17-cases', '2027-03-01', NULL)",
        params![list_id],
    )
    .unwrap();
    let open_batch_id = conn.last_insert_rowid();

    // (1) direct と contact が両方ある通話。架電そのものはコンタクト経由（取引 contact）、
    //     照合した HubSpot の通話は直接（取引 direct）。直接が先なので、direct の取引にだけ付く。
    //     どちらの取引も、この通話以外に架電が無い。
    let direct_deal = insert_new_deal(conn, "rl17-d-direct", "架空取引_直接");
    let contact_deal = insert_new_deal(conn, "rl17-d-contact", "架空取引_コンタクト経由");
    insert_batch_deal(conn, open_batch_id, direct_deal);
    insert_batch_deal(conn, open_batch_id, contact_deal);
    let zoom = insert_call(
        conn,
        "zoom_phone",
        "rl17-zp-direct-wins",
        Some("m-002"),
        Some(contact_deal),
        "2027-03-05",
        Some("contact"),
    );
    let hubspot = insert_call(
        conn,
        "hubspot",
        "rl17-hs-direct-wins",
        Some("m-002"),
        Some(direct_deal),
        "2027-03-05",
        Some("direct"),
    );
    conn.execute(
        "INSERT INTO ops_call_matches (zoom_activity_id, hubspot_activity_id, method, matched_at)
         VALUES (?1, ?2, 'tail9_3min:v1', '2027-03-06T00:00:00Z')",
        params![zoom, hubspot],
    )
    .unwrap();

    // (2) 結果を見る期間（distributed_on + 120 日 = 2027-06-29）の外の出来事だけを持つ取引。
    let outside_deal = insert_new_deal(conn, "rl17-d-outside", "架空取引_期間の外");
    insert_batch_deal(conn, open_batch_id, outside_deal);
    insert_event(
        conn,
        outside_deal,
        Some("m-002"),
        "appointment",
        "2027-07-15",
        "rl17-ev-out",
    );

    // (3) closes_on の境目。締め日の前日の架電は数え、当日の架電は数えない。
    //     2 つの取引に分けて、どちらの日付も MIN に隠れないようにする。
    conn.execute(
        "INSERT INTO ops_list_batches (list_id, batch_key, distributed_on, closes_on)
         VALUES (?1, 'rl17-boundary', '2027-03-01', '2027-03-15')",
        params![list_id],
    )
    .unwrap();
    let boundary_batch_id = conn.last_insert_rowid();
    let before_deal = insert_new_deal(conn, "rl17-d-boundary-before", "架空取引_境目の前日");
    let on_deal = insert_new_deal(conn, "rl17-d-boundary-on", "架空取引_境目の当日");
    insert_batch_deal(conn, boundary_batch_id, before_deal);
    insert_batch_deal(conn, boundary_batch_id, on_deal);
    insert_call(
        conn,
        "zoom_phone",
        "rl17-zp-boundary-before",
        None,
        Some(before_deal),
        "2027-03-14",
        Some("direct"),
    );
    insert_call(
        conn,
        "zoom_phone",
        "rl17-zp-boundary-on",
        None,
        Some(on_deal),
        "2027-03-15",
        Some("direct"),
    );
}

/// RL19 で足す場合の識別子。
struct Rl19Cases {
    /// 締め日の無い回（2027-04-01 に配った）。
    open_batch: i64,
    /// 締め日 2027-04-15 の回。
    closed_batch: i64,
    /// 指標の定義の有効な月（2026-01 以降）の外も期間に入る回。
    old_month_batch: i64,
}

/// 比べ用の DB に、仕様書の 6 つの場合の架空のデータを足す。
fn add_rl19_cases(conn: &Connection) -> Rl19Cases {
    conn.execute(
        "INSERT INTO ops_lists (list_key, name, segment)
         VALUES ('rl19-cases', '架空のリスト_RL19', NULL)",
        [],
    )
    .unwrap();
    let list_id = conn.last_insert_rowid();

    // ---- 回 A: 2027-04-01 に配った。締め日は無い ----
    let open_batch = insert_batch(conn, list_id, "rl19-open", "2027-04-01", None);

    // (1) 回の取引に付く直接の架電。
    let direct_deal = insert_new_deal(conn, "rl19-d-direct", "架空取引_直接の架電");
    insert_batch_deal_for(conn, open_batch, direct_deal, Some("m-002"));
    insert_call(
        conn,
        "zoom_phone",
        "rl19-zp-direct",
        Some("m-002"),
        Some(direct_deal),
        "2027-04-05",
        Some("direct"),
    );

    // (2) 回の取引に付くコンタクト経由の架電（内訳のコンタクト経由に入る）。
    let contact_deal = insert_new_deal(conn, "rl19-d-contact", "架空取引_コンタクト経由の架電");
    insert_batch_deal_for(conn, open_batch, contact_deal, Some("m-002"));
    insert_call(
        conn,
        "zoom_phone",
        "rl19-zp-contact",
        Some("m-002"),
        Some(contact_deal),
        "2027-04-06",
        Some("contact"),
    );

    // (3) Zoom の通話が照合で HubSpot の通話の取引（回の取引）に付く場合。
    //     期間は Zoom の通話の日で決めるので、HubSpot の通話の日は別の日（2027-04-20）にしておく。
    let matched_deal = insert_new_deal(conn, "rl19-d-matched", "架空取引_照合で付く");
    insert_batch_deal_for(conn, open_batch, matched_deal, Some("m-003"));
    let zoom_matched = insert_call(
        conn,
        "zoom_phone",
        "rl19-zp-matched",
        Some("m-003"),
        None,
        "2027-04-08",
        None,
    );
    let hubspot_matched = insert_call(
        conn,
        "hubspot",
        "rl19-hs-matched",
        Some("m-003"),
        Some(matched_deal),
        "2027-04-20",
        Some("direct"),
    );
    conn.execute(
        "INSERT INTO ops_call_matches (zoom_activity_id, hubspot_activity_id, method, matched_at)
         VALUES (?1, ?2, 'tail9_3min:v1', '2027-04-21T00:00:00Z')",
        params![zoom_matched, hubspot_matched],
    )
    .unwrap();

    // (4) Zoom の通話そのものが contact で回の取引に付き、照合した HubSpot の通話は direct で
    //     回の外の取引に付く場合。`CASE` で direct が先なので、回の取引には付かない。
    let own_contact_deal =
        insert_new_deal(conn, "rl19-d-own-contact", "架空取引_自分のコンタクト経由");
    insert_batch_deal_for(conn, open_batch, own_contact_deal, Some("m-002"));
    let outside_deal = insert_new_deal(conn, "rl19-d-outside", "架空取引_回の外");
    let zoom_own_contact = insert_call(
        conn,
        "zoom_phone",
        "rl19-zp-own-contact",
        Some("m-002"),
        Some(own_contact_deal),
        "2027-04-09",
        Some("contact"),
    );
    let hubspot_outside = insert_call(
        conn,
        "hubspot",
        "rl19-hs-outside",
        Some("m-002"),
        Some(outside_deal),
        "2027-04-09",
        Some("direct"),
    );
    conn.execute(
        "INSERT INTO ops_call_matches (zoom_activity_id, hubspot_activity_id, method, matched_at)
         VALUES (?1, ?2, 'tail9_3min:v1', '2027-04-10T00:00:00Z')",
        params![zoom_own_contact, hubspot_outside],
    )
    .unwrap();

    // (5) 架電が 1 本も無い回の取引（母数だけ）。
    let no_call_deal = insert_new_deal(conn, "rl19-d-no-call", "架空取引_架電なし");
    insert_batch_deal_for(conn, open_batch, no_call_deal, Some("m-002"));

    // 外向きでない通話・HubSpot の通話は数えない（候補には入るが、条件で外れる）。
    conn.execute(
        "INSERT INTO ops_activities
           (source, source_activity_id, activity_type, member_id, deal_id,
            occurred_at, occurred_date, direction, call_result, deal_via)
         VALUES ('zoom_phone', 'rl19-zp-inbound', 'call', 'm-002', ?1,
                 '2027-04-10T02:00:00Z', '2027-04-10', 'inbound', 'connected', 'direct')",
        params![direct_deal],
    )
    .unwrap();
    insert_call(
        conn,
        "hubspot",
        "rl19-hs-own",
        Some("m-002"),
        Some(direct_deal),
        "2027-04-11",
        Some("direct"),
    );

    // (6) 回の外の取引にだけ付く架電（期間の中・外の両方）。
    insert_call(
        conn,
        "zoom_phone",
        "rl19-zp-outside-in",
        Some("m-002"),
        Some(outside_deal),
        "2027-04-07",
        Some("direct"),
    );
    insert_call(
        conn,
        "zoom_phone",
        "rl19-zp-outside-before",
        Some("m-002"),
        Some(outside_deal),
        "2027-03-20",
        Some("direct"),
    );
    insert_call(
        conn,
        "zoom_phone",
        "rl19-zp-outside-after",
        Some("m-002"),
        Some(outside_deal),
        "2027-06-10",
        Some("direct"),
    );

    // ---- 回 B: 2027-04-01 に配った。締め日は 2027-04-15 ----
    let closed_batch = insert_batch(
        conn,
        list_id,
        "rl19-closed",
        "2027-04-01",
        Some("2027-04-15"),
    );
    let before_deal = insert_new_deal(conn, "rl19-d-before-close", "架空取引_締め日の前日");
    let on_deal = insert_new_deal(conn, "rl19-d-on-close", "架空取引_締め日の当日");
    insert_batch_deal_for(conn, closed_batch, before_deal, Some("m-002"));
    insert_batch_deal_for(conn, closed_batch, on_deal, Some("m-002"));
    // 締め日の前日の架電は数える。
    insert_call(
        conn,
        "zoom_phone",
        "rl19-zp-before-close",
        Some("m-002"),
        Some(before_deal),
        "2027-04-14",
        Some("direct"),
    );
    // 締め日の当日の架電は数えない。
    insert_call(
        conn,
        "zoom_phone",
        "rl19-zp-on-close",
        Some("m-002"),
        Some(on_deal),
        "2027-04-15",
        Some("direct"),
    );

    // ---- 回 C: 2025-12-01 に配った。締め日は 2026-01-15（指標の定義の有効な月の外も期間に入る） ----
    let old_month_batch = insert_batch(
        conn,
        list_id,
        "rl19-old-month",
        "2025-12-01",
        Some("2026-01-15"),
    );
    let invalid_month_deal = insert_new_deal(conn, "rl19-d-invalid-month", "架空取引_定義の外の月");
    let valid_month_deal = insert_new_deal(conn, "rl19-d-valid-month", "架空取引_定義の中の月");
    insert_batch_deal_for(conn, old_month_batch, invalid_month_deal, Some("m-002"));
    insert_batch_deal_for(conn, old_month_batch, valid_month_deal, Some("m-002"));
    // 2025-12 は calls の版（valid_from_month = 2026-01）の外なので数えない。
    insert_call(
        conn,
        "zoom_phone",
        "rl19-zp-invalid-month",
        Some("m-002"),
        Some(invalid_month_deal),
        "2025-12-10",
        Some("direct"),
    );
    // 2026-01 は版の中なので数える。
    insert_call(
        conn,
        "zoom_phone",
        "rl19-zp-valid-month",
        Some("m-002"),
        Some(valid_month_deal),
        "2026-01-05",
        Some("direct"),
    );

    Rl19Cases {
        open_batch,
        closed_batch,
        old_month_batch,
    }
}

/// 比べ用の DB（RL17 のテスト 5 の `outcomes_db` と同じ並び + RL19 の場合）。
fn outcomes_db(dir: &tempfile::TempDir) -> (PathBuf, Rl19Cases) {
    let path = dir.path().join("ops.db");
    let cases = {
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW_RL02).unwrap();
        db::load_sample(&mut conn).unwrap();
        cli::load_sample_rl02(&mut conn).unwrap();
        ingest::ingest_file(&mut conn, &fixture("rl08.jsonl"), NOW).unwrap();
        batches::detect_batches(&mut conn).unwrap();
        add_outcome_cases(&conn);
        add_rl19_cases(&conn)
    };
    (path, cases)
}

/// 直す前の読み方で、期間 `[from, to)` の架電と、その架電が付ける取引を読む。
fn old_call_links(conn: &Connection, from: &str, to: &str) -> Vec<CallLink> {
    let mut stmt = conn.prepare(OLD_CALL_LINKS_SQL).unwrap();
    let rows = stmt
        .query_map(params![from, to], |row| {
            Ok(CallLink {
                member_id: row.get(0)?,
                direct_deal_id: row.get(1)?,
                contact_deal_id: row.get(2)?,
            })
        })
        .unwrap();
    rows.map(|row| row.unwrap()).collect()
}

/// 直す前の読み方（`deal_targets` + 期間だけで絞る SQL + `build_rows`）で、消化の行を作る。
///
/// 期間の決まりは `list_consumption` と同じ: 始まり = `distributed_on`、
/// 終わり（含まない）= `closes_on`（NULL なら無し）と「見る日の翌日」の早い方。
/// 終わりが始まり以下なら、架電は空。
fn rows_before(conn: &Connection, batch_id: i64, as_of: &str) -> Vec<ConsumptionRow> {
    let (distributed_on, closes_on): (String, Option<String>) = conn
        .query_row(
            "SELECT distributed_on, closes_on FROM ops_list_batches WHERE batch_id = ?1",
            params![batch_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let distributed_on = NaiveDate::parse_from_str(&distributed_on, "%Y-%m-%d").unwrap();
    let closes_on = closes_on.map(|day| NaiveDate::parse_from_str(&day, "%Y-%m-%d").unwrap());
    let as_of = NaiveDate::parse_from_str(as_of, "%Y-%m-%d").unwrap();

    let next_day = as_of + Duration::days(1);
    let period_end = match closes_on {
        Some(closes_on) if closes_on < next_day => closes_on,
        _ => next_day,
    };

    let targets = consumption::deal_targets(conn, batch_id).unwrap();
    let calls = if period_end <= distributed_on {
        Vec::new()
    } else {
        old_call_links(
            conn,
            &distributed_on.format("%Y-%m-%d").to_string(),
            &period_end.format("%Y-%m-%d").to_string(),
        )
    };
    consumption::build_rows(&targets, &calls)
}

/// 直した後の読み方（`list_consumption`）で、消化の行を作る。
fn rows_after(conn: &Connection, batch_id: i64, as_of: &str) -> Vec<ConsumptionRow> {
    consumption::list_consumption(conn, batch_id, as_of).unwrap()
}

/// 比べたい「回 × 見る日」を作る（すべての回について、配った日の前日・期間の中・
/// `closes_on` の当日・期間のあとの 4 つは必ず入れる）。
fn compare_cases(conn: &Connection) -> Vec<(i64, String)> {
    let mut batches: Vec<(i64, String, Option<String>)> = Vec::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT batch_id, distributed_on, closes_on
                   FROM ops_list_batches ORDER BY batch_id",
            )
            .unwrap();
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap();
        for row in rows {
            batches.push(row.unwrap());
        }
    }

    let mut out = Vec::new();
    for (batch_id, distributed_on, closes_on) in batches {
        let distributed_on = NaiveDate::parse_from_str(&distributed_on, "%Y-%m-%d").unwrap();
        let closes_on = closes_on.map(|day| NaiveDate::parse_from_str(&day, "%Y-%m-%d").unwrap());
        let mut days: BTreeSet<NaiveDate> = BTreeSet::new();
        // 配った日の前日・配った日・期間の中。
        days.insert(distributed_on - Duration::days(1));
        days.insert(distributed_on);
        days.insert(distributed_on + Duration::days(7));
        days.insert(distributed_on + Duration::days(14));
        if let Some(closes_on) = closes_on {
            // 締め日の前日・当日・あと。
            days.insert(closes_on - Duration::days(1));
            days.insert(closes_on);
            days.insert(closes_on + Duration::days(7));
        } else {
            days.insert(distributed_on + Duration::days(60));
        }
        // どの回にも関係しない日。
        for day in [
            "2026-01-31",
            "2026-06-30",
            "2027-02-28",
            "2027-04-30",
            "2027-12-31",
        ] {
            days.insert(NaiveDate::parse_from_str(day, "%Y-%m-%d").unwrap());
        }
        for day in days {
            out.push((batch_id, day.format("%Y-%m-%d").to_string()));
        }
    }
    out
}

/// 消化の行のうち `total` の行（母数・消化・コンタクト経由）。
fn total_row(rows: &[ConsumptionRow]) -> (i64, i64, i64) {
    let row = rows
        .iter()
        .find(|row| row.scope == "total")
        .expect("total の行が無い");
    (row.deals_total, row.deals_called, row.deals_contact_only)
}

/// 回の取引に関係の無い外向きの Zoom の架電を、期間の中に 5,000 本、期間の外に 5,000 本足す。
///
/// 期間の中は 2027-04-05 と 2027-04-10（回 B の期間 2027-04-01〜2027-04-14 の中）、
/// 期間の外は 2027-03-20（配る前）と 2027-04-20（締め日のあと）。
/// どれも回の取引には付かない（取引が付かないか、回の外の取引に付く）。
fn add_unrelated_calls(conn: &mut Connection, outside_deal: i64) {
    let tx = conn.transaction().unwrap();
    {
        let mut stmt = tx
            .prepare(
                "INSERT INTO ops_activities
                   (source, source_activity_id, activity_type, member_id, deal_id,
                    occurred_at, occurred_date, direction, call_result, deal_via)
                 VALUES ('zoom_phone', ?1, 'call', ?2, ?3, ?4, ?5, 'outbound', 'no_answer', ?6)",
            )
            .unwrap();
        for (label, days) in [
            ("in", ["2027-04-05", "2027-04-10"]),
            ("out", ["2027-03-20", "2027-04-20"]),
        ] {
            for i in 0..5_000 {
                let day = days[i % days.len()];
                // 半分は回の外の取引に付き、半分は取引が付かない。
                let deal_id = if i % 2 == 0 { Some(outside_deal) } else { None };
                stmt.execute(params![
                    format!("rl19-noise-{label}-{i}"),
                    if i % 3 == 0 { None } else { Some("m-002") },
                    deal_id,
                    format!("{day}T02:00:00Z"),
                    day,
                    if deal_id.is_some() {
                        Some("direct")
                    } else {
                        None
                    },
                ])
                .unwrap();
            }
        }
    }
    tx.commit().unwrap();
}

/// 計画（`EXPLAIN QUERY PLAN`）の `detail` の行。
fn plan_details(conn: &Connection, batch_id: i64, from: &str, to: &str) -> Vec<String> {
    let sql = format!("EXPLAIN QUERY PLAN {}", consumption::CALL_LINKS_SQL);
    let mut stmt = conn.prepare(&sql).unwrap();
    let rows = stmt
        .query_map(params![batch_id, from, to], |row| row.get::<_, String>(3))
        .unwrap();
    rows.map(|row| row.unwrap()).collect()
}

/// `detail` が「全部読む（`SCAN`）」で、`ops_activities` か `ops_call_matches`
/// （別名 `a`・`h`・`m` を含む）を指す行かどうか。
fn scans_forbidden_tables(detail: &str) -> bool {
    let token = |raw: &str| {
        raw.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .to_string()
    };
    if !detail.split_whitespace().any(|raw| token(raw) == "SCAN") {
        return false;
    }
    detail.split_whitespace().any(|raw| {
        let name = token(raw);
        matches!(name.as_str(), "a" | "h" | "m")
            || name.starts_with("ops_activities")
            || name.starts_with("ops_call_matches")
    })
}

// ---------------------------------------------------------------------
// 1. 前後の比べ方
// ---------------------------------------------------------------------

/// 1. 同じ DB・同じ回・同じ見る日で、直す前の読み方と直した後の読み方の行が同じ。
#[test]
fn 直す前と後の消化の行が同じ() {
    let dir = tempfile::tempdir().unwrap();
    let (path, cases) = outcomes_db(&dir);
    let conn = db::open(&path).unwrap();

    let compared = compare_cases(&conn);
    assert!(!compared.is_empty(), "比べた DB に回が入っていない");

    // 仕様書の 4 つの見る日がそれぞれ入っていること。
    let all: BTreeSet<(i64, String)> = compared.iter().cloned().collect();
    let (distributed_on, closes_on): (String, Option<String>) = conn
        .query_row(
            "SELECT distributed_on, closes_on FROM ops_list_batches WHERE batch_id = ?1",
            params![cases.closed_batch],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let closes_on = closes_on.expect("回 B に締め日が付いていない");
    let day_before = (NaiveDate::parse_from_str(&distributed_on, "%Y-%m-%d").unwrap()
        - Duration::days(1))
    .format("%Y-%m-%d")
    .to_string();
    let middle = (NaiveDate::parse_from_str(&distributed_on, "%Y-%m-%d").unwrap()
        + Duration::days(7))
    .format("%Y-%m-%d")
    .to_string();
    let after = (NaiveDate::parse_from_str(&closes_on, "%Y-%m-%d").unwrap() + Duration::days(7))
        .format("%Y-%m-%d")
        .to_string();
    for day in [day_before, middle, closes_on, after] {
        assert!(
            all.contains(&(cases.closed_batch, day.clone())),
            "回 {} の見る日 {day} を比べていない",
            cases.closed_batch
        );
    }

    // 回ごと・見る日ごとに、並びごと比べる。
    for (batch_id, as_of) in &compared {
        let before = rows_before(&conn, *batch_id, as_of);
        let after = rows_after(&conn, *batch_id, as_of);
        assert_eq!(
            before, after,
            "回 {batch_id}・見る日 {as_of} で直す前と後の行が違う"
        );
    }

    // 比べるだけが目的ではないので、仕様書の場合がそれぞれ効いていることを確かめる。
    // 回 A（締め日なし）: 直接・コンタクト経由・照合で付く取引の 3 件が消化に入り、
    // 内訳のコンタクト経由は 1 件。contact で回の取引に付いた通話は、照合した direct が先なので付かない。
    assert_eq!(
        total_row(&rows_after(&conn, cases.open_batch, "2027-12-31")),
        (5, 3, 1)
    );
    // 見る日が進むと消化が増える（2027-04-05 の直接の架電 → 04-06 のコンタクト経由 → 04-08 の照合）。
    assert_eq!(
        total_row(&rows_after(&conn, cases.open_batch, "2027-04-04")),
        (5, 0, 0)
    );
    assert_eq!(
        total_row(&rows_after(&conn, cases.open_batch, "2027-04-05")),
        (5, 1, 0)
    );
    assert_eq!(
        total_row(&rows_after(&conn, cases.open_batch, "2027-04-06")),
        (5, 2, 1)
    );
    // 照合で付く通話は、Zoom の通話の日（2027-04-08）で決まる。HubSpot の通話の日（2027-04-20）ではない。
    assert_eq!(
        total_row(&rows_after(&conn, cases.open_batch, "2027-04-07")),
        (5, 2, 1)
    );
    assert_eq!(
        total_row(&rows_after(&conn, cases.open_batch, "2027-04-08")),
        (5, 3, 1)
    );
    assert_eq!(
        total_row(&rows_after(&conn, cases.open_batch, "2027-04-19")),
        (5, 3, 1)
    );
    // 配る前（2027-03-31）は期間が空なので架電は入らない。
    assert_eq!(
        total_row(&rows_after(&conn, cases.open_batch, "2027-03-31")),
        (5, 0, 0)
    );
    // 回 B: 締め日の前日（2027-04-14）の架電は数え、当日（2027-04-15）の架電は数えない。
    assert_eq!(
        total_row(&rows_after(&conn, cases.closed_batch, "2027-04-14")),
        (2, 1, 0)
    );
    assert_eq!(
        total_row(&rows_after(&conn, cases.closed_batch, "2027-04-15")),
        (2, 1, 0)
    );
    assert_eq!(
        total_row(&rows_after(&conn, cases.closed_batch, "2027-04-30")),
        (2, 1, 0)
    );
    // 回 C: 指標の定義の有効な月の外（2025-12）の架電は数えず、有効な月（2026-01）の架電は数える。
    assert_eq!(
        total_row(&rows_after(&conn, cases.old_month_batch, "2026-01-31")),
        (2, 1, 0)
    );
    assert_eq!(
        total_row(&rows_after(&conn, cases.old_month_batch, "2025-12-31")),
        (2, 0, 0)
    );
}

// ---------------------------------------------------------------------
// 2. 関係の無い架電を足しても同じ
// ---------------------------------------------------------------------

/// 2. 回の取引に関係の無い外向きの Zoom の架電を、回の期間の中に 5,000 本、期間の外に 5,000 本
///    足しても、1 と同じ行になる（直す前の読み方は期間の外の通話も読むので、両方に足す）。
#[test]
fn 関係の無い架電を足しても消化の行が変わらない() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _) = outcomes_db(&dir);

    let compared = {
        let conn = db::open(&path).unwrap();
        let compared = compare_cases(&conn);
        let before_rows: Vec<Vec<ConsumptionRow>> = compared
            .iter()
            .map(|(batch_id, as_of)| rows_before(&conn, *batch_id, as_of))
            .collect();
        let after_rows: Vec<Vec<ConsumptionRow>> = compared
            .iter()
            .map(|(batch_id, as_of)| rows_after(&conn, *batch_id, as_of))
            .collect();
        (compared, before_rows, after_rows)
    };
    let (compared, before_rows, after_rows) = compared;

    let outside_deal = {
        let conn = db::open(&path).unwrap();
        deal_id_of(&conn, "rl19-d-outside")
    };
    {
        let mut conn = db::open(&path).unwrap();
        add_unrelated_calls(&mut conn, outside_deal);
    }

    let conn = db::open(&path).unwrap();
    // 5,000 本ずつ入っていること。
    assert_eq!(
        conn.query_row(
            "SELECT COUNT(*) FROM ops_activities
              WHERE source_activity_id LIKE 'rl19-noise-in-%'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        5_000
    );
    assert_eq!(
        conn.query_row(
            "SELECT COUNT(*) FROM ops_activities
              WHERE source_activity_id LIKE 'rl19-noise-out-%'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        5_000
    );

    for (index, (batch_id, as_of)) in compared.iter().enumerate() {
        assert_eq!(
            rows_before(&conn, *batch_id, as_of),
            before_rows[index],
            "回 {batch_id}・見る日 {as_of} で、足す前の直す前の行と違う"
        );
        assert_eq!(
            rows_after(&conn, *batch_id, as_of),
            after_rows[index],
            "回 {batch_id}・見る日 {as_of} で、足す前の直した後の行と違う"
        );
        assert_eq!(
            rows_before(&conn, *batch_id, as_of),
            rows_after(&conn, *batch_id, as_of),
            "回 {batch_id}・見る日 {as_of} で直す前と後の行が違う"
        );
    }
}

// ---------------------------------------------------------------------
// 3. 計画
// ---------------------------------------------------------------------

/// 3. `CALL_LINKS_SQL` の計画に、`ops_activities` と `ops_call_matches` を全部読む行が無い
///    （2 の DB で、`ANALYZE` の前と後の両方）。
#[test]
fn 計画は回の取引から始まり_activities_を全部読まない() {
    let dir = tempfile::tempdir().unwrap();
    let (path, cases) = outcomes_db(&dir);
    let outside_deal = {
        let conn = db::open(&path).unwrap();
        deal_id_of(&conn, "rl19-d-outside")
    };
    {
        let mut conn = db::open(&path).unwrap();
        add_unrelated_calls(&mut conn, outside_deal);
    }

    let conn = db::open(&path).unwrap();
    for analyzed in [false, true] {
        if analyzed {
            conn.execute_batch("ANALYZE;").unwrap();
        }
        let details = plan_details(&conn, cases.open_batch, "2027-04-01", "2027-05-01");
        assert!(!details.is_empty(), "計画が空（ANALYZE = {analyzed}）");
        let forbidden: Vec<&String> = details
            .iter()
            .filter(|detail| scans_forbidden_tables(detail))
            .collect();
        assert!(
            forbidden.is_empty(),
            "全部読む行がある（ANALYZE = {analyzed}）: {forbidden:?} / 計画: {details:?}"
        );
        // 回の取引から辿っている（取引の索引で引いている）。
        assert!(
            details
                .iter()
                .any(|detail| detail.contains("ops_activities_deal")),
            "取引の索引で引いていない（ANALYZE = {analyzed}）: {details:?}"
        );
    }
}
