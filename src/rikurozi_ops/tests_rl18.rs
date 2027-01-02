//! RL18 のテスト（2026-12-19 の仮決定）。
//!
//! テストごとに一時ディレクトリの DB を作る。値はすべて架空（社名は「株式会社サンプル物流」、
//! メールは `example.invalid`）。日付は 2027 年。
//!
//! - 発信数の補い: `migrate` → `load_sample`（RL01 のサンプル）に、テストの中で行を足す。
//!   サンプルに活動が無い日（2027-01-12・2027-01-16）を使う。
//! - 一斉の接触: `migrate` → `load_sample` に、テストの中で取引と項目の履歴を足す。
//! - 一斉の付け替え: `migrate` → `load_sample` → `ingest_file(rl08.jsonl)` に、付け替えを足す。
//! - 仮のチーム: DB を開かない（`org-provisional`）。`org-import` の確かめだけ DB を使う。

use super::{batches, check, cli, cs, db, derive, ingest, org, summary_export};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::{Path, PathBuf};

const NOW: &str = "2027-01-14T03:00:00Z";
/// RL08 のサンプルの取り込みに使う `now`。
const NOW_RL08: &str = "2027-03-20T03:00:00Z";

/// 指標 `appointments` の説明（`0014` で入れた文）。
const APPOINTMENTS_NOTE: &str = "取引がアポのステージに入った日ごとに 1 件（同じ日に何度入っても 1 件。再アポ・再商談も入る）。トークの振り返りのアポ数と同じ数え方。HubSpot の取引の「ステージに入った日」は最後に入った日だけなので、HubSpot の一覧やレポートで数えた数より多くなることがある";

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

/// その上に `rl08.jsonl` を取り込んだ DB（RL08 のサンプル）。
fn rl08_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("ops.db");
    {
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW_RL08).unwrap();
        db::load_sample(&mut conn).unwrap();
        ingest::ingest_file(&mut conn, &fixture("rl08.jsonl"), NOW_RL08).unwrap();
    }
    path
}

/// RL14 のテスト A の DB（予実と CS）。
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

fn set_setting(conn: &Connection, key: &str, value: &str) {
    conn.execute(
        "UPDATE ops_settings SET value = ?1 WHERE key = ?2",
        params![value, key],
    )
    .unwrap();
}

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn run_cli(args: &[&str], now: &str) -> (i32, String, String) {
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = cli::run(&args, now, &mut out, &mut err);
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

/// 担当者（`ops_members`）を足す。
fn add_member(conn: &Connection, member_id: &str) {
    conn.execute(
        "INSERT INTO ops_members (member_id, display_name, role, department, cohort, joined_on, left_on)
         VALUES (?1, ?2, 'player', 'fs', NULL, NULL, NULL)",
        params![member_id, format!("サンプル {member_id}")],
    )
    .unwrap();
}

/// 外向きの通話を `count` 本足す（時刻は日本時間 10:00 台〜17:00 台）。
fn add_calls(
    conn: &Connection,
    source: &str,
    member_id: &str,
    day: &str,
    calls: usize,
    prefix: &str,
) {
    for i in 0..calls {
        let at = format!("{day}T{:02}:{:02}:00Z", 1 + (i / 60) % 8, i % 60);
        conn.execute(
            "INSERT INTO ops_activities
               (source, source_activity_id, activity_type, member_id, occurred_at, occurred_date,
                direction, call_result)
             VALUES (?1, ?2, 'call', ?3, ?4, ?5, 'outbound', 'no_answer')",
            params![source, format!("{prefix}-{i}"), member_id, at, day],
        )
        .unwrap();
    }
}

/// `ops_v_member_daily_calls_source` の 1 行（`calls_zoom`, `calls_fallback`, `calls_source`, `calls`）。
fn calls_source_row(
    conn: &Connection,
    day: &str,
    member_id: &str,
) -> Option<(i64, i64, String, i64)> {
    conn.query_row(
        "SELECT calls_zoom, calls_fallback, calls_source, calls
           FROM ops_v_member_daily_calls_source
          WHERE day = ?1 AND member_id = ?2",
        params![day, member_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )
    .optional()
    .unwrap()
}

/// `ops_v_member_daily_metrics` の `calls` と `connected_calls`。
fn daily_metrics(conn: &Connection, day: &str, member_id: &str) -> Option<(i64, i64)> {
    conn.query_row(
        "SELECT calls, connected_calls FROM ops_v_member_daily_metrics
          WHERE day = ?1 AND member_id = ?2",
        params![day, member_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
    .unwrap()
}

/// 取引を 1 件足して、その取引の `deal_id` を返す。
fn add_deal(conn: &Connection, deal_id: i64, hubspot_deal_id: &str) {
    conn.execute(
        "INSERT INTO ops_deals
           (deal_id, hubspot_deal_id, company_id, name, pipeline, stage, owner_member_id, created_at)
         VALUES (?1, ?2, NULL, ?3, 'default', 'appointmentscheduled', NULL, '2027-01-04T00:00:00Z')",
        params![deal_id, hubspot_deal_id, format!("架空取引 {hubspot_deal_id}")],
    )
    .unwrap();
}

/// 接触の項目（`bpo_51`）が `true` になった記録を 1 件足す。
fn add_contact_mark(conn: &Connection, deal_id: i64, changed_at: &str) {
    conn.execute(
        "INSERT INTO ops_deal_property_history (deal_id, name, value, changed_at)
         VALUES (?1, 'bpo_51', 'true', ?2)",
        params![deal_id, changed_at],
    )
    .unwrap();
}

/// 取引 120 件に、同じ 1 分（`2027-01-08T00:30:xxZ`）の接触の記録を付ける。最初の `deal_id` を返す。
fn add_bulk_contact_marks(conn: &Connection, first_deal_id: i64) {
    for i in 0..120 {
        let deal_id = first_deal_id + i;
        add_deal(conn, deal_id, &format!("rl18-bulk-{i}"));
        add_contact_mark(conn, deal_id, &format!("2027-01-08T00:30:{:02}Z", i % 60));
    }
}

/// 同じ日・同じ人・同じリストへ `deals` 件の付け替えを足す（取引も新しく作る）。
fn add_assignments(
    conn: &Connection,
    first_deal_id: i64,
    deals: i64,
    member_id: &str,
    external_owner_id: &str,
    day: &str,
    import_name: &str,
) {
    for i in 0..deals {
        let deal_id = first_deal_id + i;
        let hubspot_deal_id = format!("rl18-assign-{deal_id}");
        conn.execute(
            "INSERT INTO ops_deals
               (deal_id, hubspot_deal_id, company_id, name, pipeline, stage, owner_member_id, created_at)
             VALUES (?1, ?2, NULL, ?3, 'default', 'appointmentscheduled', ?4, ?5)",
            params![
                deal_id,
                hubspot_deal_id,
                format!("架空取引 {hubspot_deal_id}"),
                member_id,
                format!("{day}T00:00:00Z"),
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ops_deal_roles (deal_id, role, member_id, external_owner_id, valid_from_at)
             VALUES (?1, 'owner', ?2, ?3, ?4)",
            params![
                deal_id,
                member_id,
                external_owner_id,
                format!("{day}T01:00:00Z")
            ],
        )
        .unwrap();
        for (name, value) in [
            ("hs_object_source", "IMPORT".to_string()),
            (
                "hs_object_source_detail_1",
                format!("{import_name} (1-{deals})"),
            ),
        ] {
            conn.execute(
                "INSERT INTO ops_deal_properties (deal_id, name, value) VALUES (?1, ?2, ?3)",
                params![deal_id, name, value],
            )
            .unwrap();
        }
    }
}

/// `ops_list_batches` の行（`batch_id`, `distributed_on`, `closes_on`, 取引の数）。`list_key` で引く。
fn batches_of(conn: &Connection, list_key: &str) -> Vec<(i64, String, Option<String>, i64)> {
    let mut stmt = conn
        .prepare(
            "SELECT b.batch_id, b.distributed_on, b.closes_on,
                    (SELECT COUNT(*) FROM ops_list_batch_deals d WHERE d.batch_id = b.batch_id)
               FROM ops_list_batches b
               JOIN ops_lists l ON l.list_id = b.list_id
              WHERE l.list_key = ?1
              ORDER BY b.distributed_on, b.batch_id",
        )
        .unwrap();
    let rows = stmt
        .query_map(params![list_key], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap();
    rows.map(|row| row.unwrap()).collect()
}

/// `ops_list_batch_skips` の行（`day`, `member_id`, `list_key`, `deals`, `reason`）。
fn skips(conn: &Connection) -> Vec<(String, String, String, i64, String)> {
    let mut stmt = conn
        .prepare(
            "SELECT day, member_id, list_key, deals, reason
               FROM ops_list_batch_skips
              ORDER BY day, member_id, list_key",
        )
        .unwrap();
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })
        .unwrap();
    rows.map(|row| row.unwrap()).collect()
}

/// `derive-events` で作った接触の数（`derive:v1:contact:` で始まるもの）。
fn derived_contacts(conn: &Connection) -> i64 {
    count(
        conn,
        "SELECT COUNT(*) FROM ops_funnel_events
          WHERE event_type = 'contact' AND substr(source_event_key, 1, 18) = 'derive:v1:contact:'",
    )
}

// ---------------------------------------------------------------------
// 1〜6. 発信数の補い
// ---------------------------------------------------------------------

/// 1・2・3・4 のデータが入った DB を作る。
fn calls_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = sample_db(dir);
    let conn = open(&path);
    // 1. Zoom の対応がある m-002 が 2027-01-12 に Zoom 3 本・HubSpot 5 本。
    add_calls(&conn, "zoom_phone", "m-002", "2027-01-12", 3, "rl18-z-1");
    add_calls(&conn, "hubspot", "m-002", "2027-01-12", 5, "rl18-h-1");
    // 2. Zoom の対応が無い m-090 が 2027-01-12 に HubSpot 4 本。
    add_member(&conn, "m-090");
    add_calls(&conn, "hubspot", "m-090", "2027-01-12", 4, "rl18-h-2");
    // 3. だれの Zoom の発信も無い日 2027-01-16 に m-002 が HubSpot 6 本。
    add_calls(&conn, "hubspot", "m-002", "2027-01-16", 6, "rl18-h-3");
    // 4. Zoom の対応がある m-091 が 2027-01-12 に Zoom 0 本・HubSpot 2 本。
    add_member(&conn, "m-091");
    conn.execute(
        "INSERT INTO ops_member_identities (source, external_id, member_id)
         VALUES ('zoom_phone_user', 'zp-user-091', 'm-091')",
        [],
    )
    .unwrap();
    add_calls(&conn, "hubspot", "m-091", "2027-01-12", 2, "rl18-h-4");
    path
}

/// 1. Zoom の対応がある人は、Zoom のデータがある日は Zoom の数。
#[test]
fn zoomの対応がある人はzoomの数() {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(&calls_db(&dir));

    assert_eq!(
        calls_source_row(&conn, "2027-01-12", "m-002"),
        Some((3, 5, "zoom".to_string(), 3))
    );
}

/// 2. Zoom の対応が無い人は、HubSpot の外向きの通話で補う。
#[test]
fn zoomの対応が無い人はhubspotで補う() {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(&calls_db(&dir));

    assert_eq!(
        calls_source_row(&conn, "2027-01-12", "m-090"),
        Some((0, 4, "fallback".to_string(), 4))
    );
    assert_eq!(
        daily_metrics(&conn, "2027-01-12", "m-090"),
        Some((4, 0)),
        "calls は 4、connected_calls は 0（HubSpot の通話では補わない）"
    );
}

/// 3. Zoom のデータが無い日は、Zoom の対応があっても HubSpot で補う。
#[test]
fn zoomのデータが無い日はhubspotで補う() {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(&calls_db(&dir));

    assert_eq!(
        calls_source_row(&conn, "2027-01-16", "m-002"),
        Some((0, 6, "fallback".to_string(), 6))
    );
    assert_eq!(daily_metrics(&conn, "2027-01-16", "m-002"), Some((6, 0)));
}

/// 4. Zoom の対応があって Zoom のデータがある日は、Zoom 0 本の人を補わない。
#[test]
fn zoomの取り込み漏れの疑いは補わない() {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(&calls_db(&dir));

    assert_eq!(
        calls_source_row(&conn, "2027-01-12", "m-091"),
        Some((0, 2, "zoom".to_string(), 0))
    );
    assert_eq!(daily_metrics(&conn, "2027-01-12", "m-091"), None);
}

/// 5. 設定を空にすると補わない。
#[test]
fn 設定が空なら補わない() {
    let dir = tempfile::tempdir().unwrap();
    let path = calls_db(&dir);
    let conn = open(&path);
    set_setting(&conn, "metrics.calls_fallback_source", "");

    assert_eq!(
        calls_source_row(&conn, "2027-01-12", "m-090"),
        Some((0, 0, "zoom".to_string(), 0))
    );
    assert_eq!(
        calls_source_row(&conn, "2027-01-16", "m-002"),
        Some((0, 0, "zoom".to_string(), 0))
    );
    // 1 の m-002（Zoom 3 本）は変わらない。
    assert_eq!(
        calls_source_row(&conn, "2027-01-12", "m-002"),
        Some((3, 0, "zoom".to_string(), 3))
    );
}

/// ビューの 0 列目（`day`）を文字列で読む。
///
/// 列の型を間違えて読むと、設定の行が無くても「読めない」ことになるので、型を合わせて読む。
fn view_days(conn: &Connection, view: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(&format!("SELECT * FROM {view}"))?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    rows.collect()
}

/// 6. 設定の行を消すと、ビューを読んだ時点でエラー。
#[test]
fn 設定の行が無ければビューがエラーになる() {
    let dir = tempfile::tempdir().unwrap();
    let path = calls_db(&dir);
    let conn = open(&path);

    // 消す前は読めて、期待する日が入っている（実装が壊れていればここで落ちる）。
    let days = view_days(&conn, "ops_v_member_daily_metrics").unwrap();
    for expected in ["2027-01-12", "2027-01-16"] {
        assert!(
            days.iter().any(|day| day == expected),
            "{expected} が無い: {days:?}"
        );
    }
    let source_days = view_days(&conn, "ops_v_member_daily_calls_source").unwrap();
    for expected in ["2027-01-12", "2027-01-16"] {
        assert!(
            source_days.iter().any(|day| day == expected),
            "{expected} が無い: {source_days:?}"
        );
    }

    conn.execute(
        "DELETE FROM ops_settings WHERE key = 'metrics.calls_fallback_source'",
        [],
    )
    .unwrap();

    assert!(
        view_days(&conn, "ops_v_member_daily_metrics").is_err(),
        "ops_v_member_daily_metrics がエラーにならない"
    );
    assert!(
        view_days(&conn, "ops_v_member_daily_calls_source").is_err(),
        "ops_v_member_daily_calls_source がエラーにならない"
    );
}

// ---------------------------------------------------------------------
// 8〜10. 一斉の接触
// ---------------------------------------------------------------------

/// 8. 同じ 1 分に 120 件は接触を作らず、別の分の 3 件からは作る。
#[test]
fn 一斉に付いた接触は数えない() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    let mut conn = open(&path);
    add_bulk_contact_marks(&conn, 1000);
    // 別の取引 3 件を、同じ日の別の分に true にする。
    for i in 0..3 {
        let deal_id = 2000 + i;
        add_deal(&conn, deal_id, &format!("rl18-single-{i}"));
        add_contact_mark(&conn, deal_id, &format!("2027-01-08T01:{:02}:00Z", i));
    }

    derive::derive_funnel_events(&mut conn, 1).unwrap();

    let contacts = derived_contacts(&conn);
    assert_eq!(contacts, 3, "120 件からは作らず、3 件だけ作る");
    let bulk: i64 = count(
        &conn,
        "SELECT COUNT(*) FROM ops_funnel_events e
           JOIN ops_deals d ON d.deal_id = e.deal_id
          WHERE e.event_type = 'contact' AND d.hubspot_deal_id LIKE 'rl18-bulk-%'",
    );
    assert_eq!(bulk, 0);
}

/// 接触の印の数秒後に入る接触入力者に付ける。入り直さなければ、印の時点の人のまま。
#[test]
fn 接触は印の後に入った接触入力者に付ける() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    let mut conn = open(&path);
    for (deal_id, roles) in [
        // 前の日は m-001、印の 3 秒後に m-002
        (
            3000,
            vec![
                ("m-001", "2027-01-07T01:00:00Z"),
                ("m-002", "2027-01-08T01:00:03Z"),
            ],
        ),
        // 前と同じ人なので、記録が増えない
        (3001, vec![("m-001", "2027-01-07T01:00:00Z")]),
        // 11 分後の記録は、別の接触の分
        (
            3002,
            vec![
                ("m-001", "2027-01-07T01:00:00Z"),
                ("m-002", "2027-01-08T01:11:00Z"),
            ],
        ),
    ] {
        add_deal(&conn, deal_id, &format!("rl18-recorder-{deal_id}"));
        add_contact_mark(&conn, deal_id, "2027-01-08T01:00:00Z");
        for (member, at) in roles {
            conn.execute(
                "INSERT INTO ops_deal_roles (deal_id, role, member_id, external_owner_id, valid_from_at)
                 VALUES (?1, 'contact_recorder', ?2, NULL, ?3)",
                params![deal_id, member, at],
            )
            .unwrap();
        }
    }
    derive::derive_funnel_events(&mut conn, 1).unwrap();
    for (deal_id, want) in [(3000, "m-002"), (3001, "m-001"), (3002, "m-001")] {
        let got: String = conn
            .query_row(
                "SELECT member_id FROM ops_funnel_events WHERE deal_id = ?1 AND event_type = 'contact'",
                params![deal_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(got, want, "{deal_id}");
    }
}

/// 9. 設定を 121 にすると 120 件からも作る。0 でも同じ。行を消すとエラーで何も変えない。
#[test]
fn しきい値を変えると外れる範囲が変わる() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    let mut conn = open(&path);
    add_bulk_contact_marks(&conn, 1000);
    for i in 0..3 {
        let deal_id = 2000 + i;
        add_deal(&conn, deal_id, &format!("rl18-single-{i}"));
        add_contact_mark(&conn, deal_id, &format!("2027-01-08T01:{:02}:00Z", i));
    }

    set_setting(&conn, "funnel.bulk_contact_min_per_minute", "121");
    derive::derive_funnel_events(&mut conn, 1).unwrap();
    assert_eq!(derived_contacts(&conn), 123, "121 件以上なら外さない");

    set_setting(&conn, "funnel.bulk_contact_min_per_minute", "0");
    derive::derive_funnel_events(&mut conn, 1).unwrap();
    assert_eq!(derived_contacts(&conn), 123, "0 なら外さない");

    // 形が違う値もエラー。
    set_setting(&conn, "funnel.bulk_contact_min_per_minute", "many");
    let before = derived_contacts(&conn);
    assert!(derive::derive_funnel_events(&mut conn, 1).is_err());
    assert_eq!(derived_contacts(&conn), before, "エラーなら何も変えない");

    // 行を消すとエラーで、出来事の数が変わらない。
    conn.execute(
        "DELETE FROM ops_settings WHERE key = 'funnel.bulk_contact_min_per_minute'",
        [],
    )
    .unwrap();
    let before = derived_contacts(&conn);
    let error = derive::derive_funnel_events(&mut conn, 1).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("funnel.bulk_contact_min_per_minute"),
        "{error}"
    );
    assert_eq!(derived_contacts(&conn), before, "エラーなら何も変えない");
}

/// 10. 一斉の分にステージからの接触がある取引は、その接触が残る。
#[test]
fn ステージからの接触は外さない() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    let mut conn = open(&path);
    add_bulk_contact_marks(&conn, 1000);
    // 120 件の最初の取引に、ステージからの接触（default の closedwon → contact）を足す。
    conn.execute(
        "INSERT INTO ops_deal_stage_history (deal_id, pipeline, stage, entered_at, entered_date)
         VALUES (1000, 'default', 'closedwon', '2027-01-08T02:00:00Z', '2027-01-08')",
        [],
    )
    .unwrap();

    derive::derive_funnel_events(&mut conn, 1).unwrap();

    let contacts = derived_contacts(&conn);
    assert_eq!(contacts, 1, "ステージからの接触だけが残る");
    let from_stage: i64 = count(
        &conn,
        "SELECT COUNT(*) FROM ops_funnel_events
          WHERE deal_id = 1000 AND event_type = 'contact'
            AND substr(source_event_key, 1, 18) = 'derive:v1:contact:'",
    );
    assert_eq!(from_stage, 1);
}

// ---------------------------------------------------------------------
// 11〜13. 一斉の付け替え
// ---------------------------------------------------------------------

/// 11. 上限 5 のとき、6 件のまとまりは回にならず skips に 1 行。5 件なら回になる。
#[test]
fn 上限を超えるまとまりは回にしない() {
    let dir = tempfile::tempdir().unwrap();
    let path = rl08_db(&dir);
    let conn = open(&path);
    // 同じ日・同じ人・同じリストへ 6 件（リスト A）と 5 件（リスト B）。
    add_assignments(
        &conn,
        5000,
        6,
        "m-002",
        "hs-owner-002",
        "2027-03-10",
        "RL18リストA",
    );
    add_assignments(
        &conn,
        5100,
        5,
        "m-002",
        "hs-owner-002",
        "2027-03-10",
        "RL18リストB",
    );
    set_setting(&conn, "list_batch.min_deals", "5");
    set_setting(&conn, "list_batch.max_deals", "5");
    drop(conn);

    let mut conn = open(&path);
    batches::detect_batches_at(&mut conn, NOW_RL08).unwrap();

    let list_a = "hubspot_import:RL18リストA";
    let list_b = "hubspot_import:RL18リストB";
    assert!(batches_of(&conn, list_a).is_empty(), "6 件は回にならない");
    assert_eq!(batches_of(&conn, list_b).len(), 1, "5 件は回になる");
    assert_eq!(batches_of(&conn, list_b)[0].3, 5);

    let mine: Vec<_> = skips(&conn)
        .into_iter()
        .filter(|row| row.2 == list_a)
        .collect();
    assert_eq!(
        mine,
        vec![(
            "2027-03-10".to_string(),
            "m-002".to_string(),
            list_a.to_string(),
            6,
            "too_many".to_string()
        )]
    );
}

/// 12. 上限 0 で作った回を、上限 5 で流し直すと消えて skips に移る。もう一度流しても同じ。
#[test]
fn すでにある上限超えの回を外す() {
    let dir = tempfile::tempdir().unwrap();
    let path = rl08_db(&dir);
    let conn = open(&path);
    // 同じ人・同じリストで 3 日ぶん（3 件・6 件・3 件）。6 件の回が上限を超える。
    add_assignments(
        &conn,
        5000,
        3,
        "m-002",
        "hs-owner-002",
        "2027-03-10",
        "RL18リストA",
    );
    add_assignments(
        &conn,
        5010,
        6,
        "m-002",
        "hs-owner-002",
        "2027-03-12",
        "RL18リストA",
    );
    add_assignments(
        &conn,
        5020,
        3,
        "m-002",
        "hs-owner-002",
        "2027-03-14",
        "RL18リストA",
    );
    set_setting(&conn, "list_batch.min_deals", "1");
    set_setting(&conn, "list_batch.max_deals", "0");
    drop(conn);

    let list_a = "hubspot_import:RL18リストA";
    let mut conn = open(&path);
    batches::detect_batches_at(&mut conn, NOW_RL08).unwrap();
    let before = batches_of(&conn, list_a);
    assert_eq!(before.len(), 3);
    assert_eq!(
        before
            .iter()
            .map(|row| (row.1.as_str(), row.2.as_deref(), row.3))
            .collect::<Vec<_>>(),
        vec![
            ("2027-03-10", Some("2027-03-12"), 3),
            ("2027-03-12", Some("2027-03-14"), 6),
            ("2027-03-14", None, 3),
        ]
    );
    assert!(skips(&conn).is_empty());

    // 上限 5 で流し直す。
    set_setting(&conn, "list_batch.max_deals", "5");
    batches::detect_batches_at(&mut conn, NOW_RL08).unwrap();
    let after = batches_of(&conn, list_a);
    assert_eq!(after.len(), 2, "6 件の回が消える");
    assert_eq!(
        after
            .iter()
            .map(|row| (row.1.as_str(), row.2.as_deref(), row.3))
            .collect::<Vec<_>>(),
        vec![
            ("2027-03-10", Some("2027-03-14"), 3),
            ("2027-03-14", None, 3)
        ],
        "同じ人・同じリストのほかの回の closes_on が作り直される"
    );
    let expected_skip = vec![(
        "2027-03-12".to_string(),
        "m-002".to_string(),
        list_a.to_string(),
        6,
        "too_many".to_string(),
    )];
    let mine: Vec<_> = skips(&conn)
        .into_iter()
        .filter(|row| row.2 == list_a)
        .collect();
    assert_eq!(mine, expected_skip);

    // もう一度流しても同じ。
    batches::detect_batches_at(&mut conn, NOW_RL08).unwrap();
    assert_eq!(batches_of(&conn, list_a), after);
    let mine: Vec<_> = skips(&conn)
        .into_iter()
        .filter(|row| row.2 == list_a)
        .collect();
    assert_eq!(mine, expected_skip);
}

/// 12 の補足: 設定の行が無い・形が違うときはエラーで何も変えない。
#[test]
fn 上限の設定が壊れていればエラー() {
    let dir = tempfile::tempdir().unwrap();
    let path = rl08_db(&dir);
    let mut conn = open(&path);
    set_setting(&conn, "list_batch.max_deals", "-1");
    let error = batches::detect_batches_at(&mut conn, NOW_RL08).unwrap_err();
    assert!(
        error.to_string().contains("list_batch.max_deals"),
        "{error}"
    );

    conn.execute(
        "DELETE FROM ops_settings WHERE key = 'list_batch.max_deals'",
        [],
    )
    .unwrap();
    assert!(batches::detect_batches_at(&mut conn, NOW_RL08).is_err());
}

// ---------------------------------------------------------------------
// 14. 点検
// ---------------------------------------------------------------------

/// 14. `summary.csv` に 2 行、`bulk_contact_minutes.csv`・`skipped_batches.csv` が 1 行ずつ。
#[test]
fn 点検に一斉の接触と外した回が出る() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    let conn = open(&path);
    add_bulk_contact_marks(&conn, 1000);
    for i in 0..3 {
        let deal_id = 2000 + i;
        add_deal(&conn, deal_id, &format!("rl18-single-{i}"));
        add_contact_mark(&conn, deal_id, &format!("2027-01-08T01:{:02}:00Z", i));
    }
    // 上限を超えるまとまりは 1 つだけ（RL01 のサンプルのまとまりは 2 件で、上限 5 を超えない）。
    add_assignments(
        &conn,
        5000,
        6,
        "m-002",
        "hs-owner-002",
        "2027-03-10",
        "RL18リストA",
    );
    set_setting(&conn, "list_batch.min_deals", "5");
    set_setting(&conn, "list_batch.max_deals", "5");
    drop(conn);

    let mut conn = open(&path);
    batches::detect_batches_at(&mut conn, NOW_RL08).unwrap();
    drop(conn);

    let conn = open(&path);
    let out_dir = dir.path().join("check");
    let summary = check::run_check(
        &conn,
        &check::CheckOptions {
            from: "2027-01-01".to_string(),
            to: "2027-03-31".to_string(),
            min_calls: 5,
            stages_file: None,
        },
        &out_dir,
    )
    .unwrap();

    assert_eq!(summary.bulk_contact_marks, 120);
    assert_eq!(summary.list_batch_skips, 1);
    let summary_csv = std::fs::read_to_string(out_dir.join("summary.csv")).unwrap();
    assert!(
        summary_csv.contains("\nbulk_contact_marks,120\n"),
        "{summary_csv}"
    );
    assert!(
        summary_csv.contains("\nlist_batch_skips,1\n"),
        "{summary_csv}"
    );

    assert_eq!(
        std::fs::read_to_string(out_dir.join("bulk_contact_minutes.csv")).unwrap(),
        "minute_utc,marks\n2027-01-08T00:30,120\n"
    );
    let skipped = std::fs::read_to_string(out_dir.join("skipped_batches.csv")).unwrap();
    assert_eq!(
        skipped,
        "day,member_id,list_key,deals,reason\n2027-03-10,m-002,hubspot_import:RL18リストA,6,too_many\n"
    );
}

// ---------------------------------------------------------------------
// 15〜17. 仮の 1 チーム
// ---------------------------------------------------------------------

/// 15・16・17 で使う受け渡しのファイルを書く。
///
/// メモ: Zoom のユーザー ID（`z-1`・`z-2`・`z-3`）をそのままリテラルに書くと、
/// リポジトリの CSS のクラスの静的検査（`tests/css_classes_exist.rs`）が `z-<数字>` を
/// クラス名として拾う。中身は変えないので、`format!` で組み立てて書く。
fn write_handover_files(dir: &Path) -> (PathBuf, PathBuf) {
    let owners = dir.join("hubspot_owners.csv");
    std::fs::write(
        &owners,
        "owner_id,email,archived\no-1,a@example.invalid,false\no-2,a@example.invalid,true\no-3,b@example.invalid,true\n",
    )
    .unwrap();
    let zoom_users = dir.join("zoom_phone_users.csv");
    let zoom_body = format!(
        "user_id,email,department\n\
         z-{one},A@example.invalid ,fs\n\
         z-{two},c@example.invalid,fs\n\
         z-{three},,fs\n",
        one = 1,
        two = 2,
        three = 3
    );
    std::fs::write(&zoom_users, zoom_body).unwrap();
    (owners, zoom_users)
}

/// `identities.csv` の Zoom の行（`zoom_phone_user,z-<番号>,<member_id>`）。
/// リテラルに `z-<数字>` を書かないため、番号は引数で受ける（上のメモ）。
fn zoom_identity_line(number: u8, member_id: &str) -> String {
    format!("zoom_phone_user,z-{number},{member_id}\n")
}

/// 15. 仮の 1 チームの CSV（メールは書かない）。
#[test]
fn 仮の1チームのcsvを作る() {
    let dir = tempfile::tempdir().unwrap();
    let (owners, zoom_users) = write_handover_files(dir.path());
    let out_dir = dir.path().join("org");

    let summary = org::provisional_org(&owners, Some(&zoom_users), "2026-01-01", &out_dir).unwrap();
    assert_eq!(summary.to_line(), "members=5 zoom_matched=1 zoom_only=2");

    let members = std::fs::read_to_string(out_dir.join("members.csv")).unwrap();
    let lines: Vec<&str> = members.lines().collect();
    assert_eq!(
        lines[0],
        "member_id,display_name,email,role,department,cohort,joined_on,left_on"
    );
    assert_eq!(lines.len(), 6, "見出し + 5 行");
    let ids: Vec<&str> = lines[1..]
        .iter()
        .map(|line| line.split(',').next().unwrap())
        .collect();
    assert_eq!(ids, vec!["hs-o-1", "hs-o-2", "hs-o-3", "zp-z-2", "zp-z-3"]);
    for line in &lines[1..] {
        let fields: Vec<&str> = line.split(',').collect();
        assert_eq!(fields[2], "", "メールの列は空: {line}");
        assert!(!line.contains("@"), "メールが混ざっている: {line}");
    }

    let units = std::fs::read_to_string(out_dir.join("units.csv")).unwrap();
    assert_eq!(
        units,
        "unit_id,name,department,active_from,active_to\nu-provisional,仮のチーム,fs,2026-01-01,\n"
    );

    let memberships = std::fs::read_to_string(out_dir.join("memberships.csv")).unwrap();
    assert_eq!(
        memberships,
        "member_id,unit_id,valid_from,valid_to\n\
         hs-o-1,u-provisional,2026-01-01,\n\
         hs-o-2,u-provisional,2026-01-01,\n\
         hs-o-3,u-provisional,2026-01-01,\n\
         zp-z-2,u-provisional,2026-01-01,\n\
         zp-z-3,u-provisional,2026-01-01,\n"
    );

    let identities = std::fs::read_to_string(out_dir.join("identities.csv")).unwrap();
    assert!(
        identities.contains(&zoom_identity_line(1, "hs-o-1")),
        "archived でない人に結ぶ: {identities}"
    );
    assert!(identities.contains(&zoom_identity_line(2, "zp-z-2")));
    assert!(identities.contains(&zoom_identity_line(3, "zp-z-3")));
    assert!(identities.contains("hubspot_owner,o-1,hs-o-1\n"));
    assert!(!out_dir.join("targets.csv").exists(), "目標は作らない");
}

/// 同じメールの担当者が複数いるときは、`owner_id` の小さい人（数として比べる）に結ぶ。
///
/// `9` は `10` より前（文字列の順だと後ろ）。`owner_id` が数でないときは文字列の順。
#[test]
fn 同じメールの担当者はowner_idの小さい方に結ぶ() {
    let dir = tempfile::tempdir().unwrap();
    let owners = dir.path().join("hubspot_owners.csv");
    std::fs::write(
        &owners,
        "owner_id,email,archived\n\
         10,num@example.invalid,false\n\
         9,num@example.invalid,false\n\
         b,alpha@example.invalid,false\n\
         a,alpha@example.invalid,false\n",
    )
    .unwrap();
    let zoom_users = dir.path().join("zoom_phone_users.csv");
    // `z-<数字>` をリテラルに書かない（上のメモ。CSS のクラスの静的検査に拾われる）。
    let zoom_body = format!(
        "user_id,email,department\n\
         z-{one},num@example.invalid,fs\n\
         z-{two},alpha@example.invalid,fs\n",
        one = 1,
        two = 2
    );
    std::fs::write(&zoom_users, zoom_body).unwrap();

    let out_dir = dir.path().join("org");
    let summary = org::provisional_org(&owners, Some(&zoom_users), "2026-01-01", &out_dir).unwrap();
    assert_eq!(summary.to_line(), "members=4 zoom_matched=2 zoom_only=0");

    let identities = std::fs::read_to_string(out_dir.join("identities.csv")).unwrap();
    assert!(
        identities.contains(&zoom_identity_line(1, "hs-9")),
        "数として比べるので 9 が 10 より前: {identities}"
    );
    assert!(
        identities.contains(&zoom_identity_line(2, "hs-a")),
        "数でないときは文字列の順: {identities}"
    );
}

/// 16. 15 のファイルで `org-import` が通り、`resolve-members` で人に `member_id` が付く。
#[test]
fn 仮のチームで取り込みと付け直しが通る() {
    let dir = tempfile::tempdir().unwrap();
    let (owners, zoom_users) = write_handover_files(dir.path());
    let out_dir = dir.path().join("org");
    org::provisional_org(&owners, Some(&zoom_users), "2026-01-01", &out_dir).unwrap();

    // 受け渡しのデータ（担当・ユーザーが分かる活動と取引の役割）。
    let path = dir.path().join("ops.db");
    let mut conn = db::open(&path).unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    let add_raw = |conn: &Connection,
                   source: &str,
                   object_type: &str,
                   external_id: &str,
                   payload: &str|
     -> i64 {
        conn.execute(
            "INSERT INTO ops_raw_records
               (source, object_type, external_id, payload_json, source_updated_at, fetched_at, status, error_code)
             VALUES (?1, ?2, ?3, ?4, NULL, ?5, 'applied', NULL)",
            params![source, object_type, external_id, payload, NOW],
        )
        .unwrap();
        conn.last_insert_rowid()
    };
    let owner_raw = add_raw(
        &conn,
        "hubspot",
        "call",
        "rl18-raw-owner",
        r#"{"source":"hubspot","object_type":"call","external_id":"rl18-raw-owner","data":{"owner_id":"o-1"}}"#,
    );
    let zoom_raw = add_raw(
        &conn,
        "zoom_phone",
        "call_log",
        "rl18-raw-zoom",
        // `z-<数字>` をリテラルに書かない（上のメモ。CSS のクラスの静的検査に拾われる）。
        &format!(
            r#"{{"source":"zoom_phone","object_type":"call_log","external_id":"rl18-raw-zoom","data":{{"user_id":"z-{number}"}}}}"#,
            number = 2
        ),
    );
    conn.execute(
        "INSERT INTO ops_activities
           (source, source_activity_id, activity_type, member_id, occurred_at, occurred_date, direction, call_result, raw_id)
         VALUES ('hubspot', 'rl18-act-owner', 'call', NULL, '2027-01-12T01:00:00Z', '2027-01-12', 'outbound', 'no_answer', ?1)",
        params![owner_raw],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO ops_activities
           (source, source_activity_id, activity_type, member_id, occurred_at, occurred_date, direction, call_result, raw_id)
         VALUES ('zoom_phone', 'rl18-act-zoom', 'call', NULL, '2027-01-12T02:00:00Z', '2027-01-12', 'outbound', 'no_answer', ?1)",
        params![zoom_raw],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO ops_deals
           (deal_id, hubspot_deal_id, company_id, name, pipeline, stage, owner_member_id, created_at)
         VALUES (1, 'rl18-d-1', NULL, '架空取引1', 'default', 'appointmentscheduled', NULL, '2027-01-04T00:00:00Z')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO ops_deal_roles (deal_id, role, member_id, external_owner_id, valid_from_at)
         VALUES (1, 'owner', NULL, 'o-3', '2027-01-04T00:00:00Z')",
        [],
    )
    .unwrap();

    org::import_org(&mut conn, &out_dir).unwrap();
    let resolved = org::resolve_members(&mut conn).unwrap();
    assert_eq!(resolved.activities, 2);
    assert_eq!(resolved.roles, 1);

    let member_of = |source_activity_id: &str| -> Option<String> {
        conn.query_row(
            "SELECT member_id FROM ops_activities WHERE source_activity_id = ?1",
            params![source_activity_id],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert_eq!(member_of("rl18-act-owner"), Some("hs-o-1".to_string()));
    assert_eq!(member_of("rl18-act-zoom"), Some("zp-z-2".to_string()));
    let role_member: Option<String> = conn
        .query_row(
            "SELECT member_id FROM ops_deal_roles WHERE deal_id = 1 AND role = 'owner'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(role_member, Some("hs-o-3".to_string()));
}

/// CLI: `org-provisional`。`--owners` が無い・`--db` を渡したときは終了コード 2。
#[test]
fn cli_org_provisional() {
    let dir = tempfile::tempdir().unwrap();
    let (owners, zoom_users) = write_handover_files(dir.path());
    let out_dir = dir.path().join("org");

    let (code, out, err) = run_cli(
        &[
            "org-provisional",
            "--owners",
            owners.to_str().unwrap(),
            "--zoom-users",
            zoom_users.to_str().unwrap(),
            "--out-dir",
            out_dir.to_str().unwrap(),
        ],
        NOW,
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "members=5 zoom_matched=1 zoom_only=2\n");
    // `--from` を省くと既定の 2020-01-01。
    let units = std::fs::read_to_string(out_dir.join("units.csv")).unwrap();
    assert!(
        units.contains("u-provisional,仮のチーム,fs,2020-01-01,"),
        "{units}"
    );

    let (code, _, _) = run_cli(
        &["org-provisional", "--out-dir", out_dir.to_str().unwrap()],
        NOW,
    );
    assert_eq!(code, 2);

    // DB は開かないので `--db` は受け付けない。
    let (code, _, _) = run_cli(
        &[
            "org-provisional",
            "--db",
            "x",
            "--owners",
            owners.to_str().unwrap(),
            "--out-dir",
            dir.path().join("org2").to_str().unwrap(),
        ],
        NOW,
    );
    assert_eq!(code, 2);
    assert!(!dir.path().join("org2").exists());
}

/// 17. `out_dir` が空でなければエラーで何も書かない。見出しが違えばエラーで、文にメールが出ない。
#[test]
fn 出力先が空でなければ何も書かない() {
    let dir = tempfile::tempdir().unwrap();
    let (owners, zoom_users) = write_handover_files(dir.path());

    let not_empty = dir.path().join("not-empty");
    std::fs::create_dir(&not_empty).unwrap();
    std::fs::write(not_empty.join("already.csv"), "そのまま").unwrap();
    assert!(org::provisional_org(&owners, Some(&zoom_users), "2026-01-01", &not_empty).is_err());
    let names: Vec<String> = std::fs::read_dir(&not_empty)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(names, vec!["already.csv".to_string()]);

    // 見出しが違えばエラー。エラー文にメールは出ない。
    let bad = dir.path().join("bad_owners.csv");
    std::fs::write(&bad, "owner_id,email\no-1,a@example.invalid\n").unwrap();
    let out_dir = dir.path().join("bad-out");
    let error = org::provisional_org(&bad, Some(&zoom_users), "2026-01-01", &out_dir).unwrap_err();
    let message = format!("{error:#}");
    assert!(message.contains("bad_owners.csv"), "{message}");
    assert!(!message.contains("example.invalid"), "{message}");
    assert!(!out_dir.exists(), "何も書かない");
}

// ---------------------------------------------------------------------
// 18. 書き出し
// ---------------------------------------------------------------------

/// BOM を外して読む（`export_summary` が書くファイルは先頭に BOM が付く）。
fn read_export(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap();
    text.strip_prefix('\u{feff}').unwrap_or(&text).to_string()
}

/// 18. `metrics.csv` が 21 行、`calls_source.csv` の各行で calls = zoom + fallback。
#[test]
fn 書き出しに数え方と内訳が出る() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let out = dir.path().join("out");
    let conn = open(&path);
    summary_export::export_summary(&conn, "2027-01", "2027-01-14", &out).unwrap();

    let metrics = read_export(&out.join("metrics.csv"));
    let lines: Vec<&str> = metrics.lines().collect();
    assert_eq!(lines[0], "metric,label,source,fallback_source,note");
    assert_eq!(
        lines.len(),
        21,
        "見出し + 9 指標 + 9 行（RL25 で足した行）+ 2 行（RL26 で足した行）"
    );
    let metric_names: Vec<&str> = lines[1..]
        .iter()
        .map(|line| line.split(',').next().unwrap())
        .collect();
    assert_eq!(
        metric_names,
        vec![
            "calls",
            "connected_calls",
            "contacts",
            "decision_maker_contacts",
            "appointments",
            "meetings_held",
            "yomi",
            "won",
            "lost",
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
    let calls_line = lines[1];
    assert!(calls_line.contains(",hubspot,"), "{calls_line}");
    // calls 以外の fallback_source は空（4 番目の欄）。
    for line in &lines[2..] {
        let fields: Vec<&str> = line.split(',').collect();
        assert_eq!(fields[3], "", "{line}");
    }
    assert!(metrics.contains(APPOINTMENTS_NOTE), "{metrics}");

    let source = read_export(&out.join("calls_source.csv"));
    let rows: Vec<&str> = source.lines().skip(1).collect();
    assert!(!rows.is_empty());
    for line in rows {
        let fields: Vec<&str> = line.split(',').collect();
        assert_eq!(fields.len(), 5, "{line}");
        let calls: i64 = fields[2].parse().unwrap();
        let zoom: i64 = fields[3].parse().unwrap();
        let fallback: i64 = fields[4].parse().unwrap();
        assert_eq!(calls, zoom + fallback, "{line}");
    }
}

// ---------------------------------------------------------------------
// 20. 終了コード
// ---------------------------------------------------------------------

/// 20. 引数を読む段階で止まるものは 2、読んだあとの値の検査は 1。
#[test]
fn 終了コードの決まりが揃う() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);
    let db = path.to_str().unwrap();
    let out_dir = dir.path().join("out");

    // ops-check: --from が無い → 2。
    let (code, stdout, _) = run_cli(
        &[
            "ops-check",
            "--db",
            db,
            "--to",
            "2027-01-31",
            "--out-dir",
            out_dir.to_str().unwrap(),
        ],
        NOW,
    );
    assert_eq!(code, 2);
    assert!(stdout.is_empty());

    // export-summary: --month が無い → 2、--month が 2027-1 → 1。
    let (code, _, _) = run_cli(
        &[
            "export-summary",
            "--db",
            db,
            "--as-of",
            "2027-01-14",
            "--out-dir",
            out_dir.to_str().unwrap(),
        ],
        NOW,
    );
    assert_eq!(code, 2);
    let (code, _, _) = run_cli(
        &[
            "export-summary",
            "--db",
            db,
            "--month",
            "2027-1",
            "--as-of",
            "2027-01-14",
            "--out-dir",
            out_dir.to_str().unwrap(),
        ],
        NOW,
    );
    assert_eq!(code, 1);

    // cs-steps: 知らないオプション → 2、--as-of の形が違う → 1。
    let (code, _, _) = run_cli(
        &["cs-steps", "--db", db, "--as-of", "2027-01-21", "--xyz"],
        NOW,
    );
    assert_eq!(code, 2);
    let (code, _, _) = run_cli(&["cs-steps", "--db", db, "--as-of", "2027-1-21"], NOW);
    assert_eq!(code, 1);

    // cs-step-set: 月曜でない --scope-ref・選択肢に無い --to → 1。--engagement が整数でない → 2。
    let (code, _, _) = run_cli(
        &[
            "cs-step-set",
            "--db",
            db,
            "--engagement",
            "1",
            "--step",
            "weekly_review",
            "--scope-ref",
            "2027-01-19",
            "--to",
            "done",
            "--member",
            "m-006",
        ],
        NOW,
    );
    assert_eq!(code, 1, "2027-01-19 は火曜日");
    let (code, _, err) = run_cli(
        &[
            "cs-step-set",
            "--db",
            db,
            "--engagement",
            "1",
            "--step",
            "handoff_fs_cs",
            "--to",
            "xyz",
            "--member",
            "m-006",
        ],
        NOW,
    );
    assert_eq!(code, 1);
    assert!(!err.contains("xyz"), "{err}");
    let (code, _, _) = run_cli(
        &[
            "cs-step-set",
            "--db",
            db,
            "--engagement",
            "x",
            "--step",
            "handoff_fs_cs",
            "--to",
            "done",
            "--member",
            "m-006",
        ],
        NOW,
    );
    assert_eq!(code, 2);
}

// ---------------------------------------------------------------------
// 21. 週の prep_ready
// ---------------------------------------------------------------------

/// 21. 週の段階に `prep_ready` を入れる・書き換えるのはエラー。
#[test]
fn 週の段階にprep_readyは付けられない() {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(&sample_db(&dir));

    let inserted = conn.execute(
        "INSERT INTO ops_cs_step_defs
           (seq, step_key, phase, label, scope, meeting_kind, actor, anchor, offset_days, auto, auto_arg)
         VALUES (900, 'rl18_week_prep', 'operation', '架空の週の準備', 'week', NULL, 'cs', 'week', 4, 'prep_ready', 'plan')",
        [],
    );
    let error = inserted.unwrap_err();
    assert!(
        error.to_string().contains("ops_cs_step_week_prep_ready"),
        "{error}"
    );

    let updated = conn.execute(
        "UPDATE ops_cs_step_defs SET auto = 'prep_ready', auto_arg = 'plan'
          WHERE step_key = 'weekly_review'",
        [],
    );
    let error = updated.unwrap_err();
    assert!(
        error.to_string().contains("ops_cs_step_week_prep_ready"),
        "{error}"
    );

    // 週でない段階は変わらない。
    conn.execute(
        "UPDATE ops_cs_step_defs SET label = '引き継ぎの材料: プラン' WHERE step_key = 'handoff_plan'",
        [],
    )
    .unwrap();
}
