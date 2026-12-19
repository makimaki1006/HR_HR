//! RL26 のテスト（古い回の外し方と内訳 `batches_old.csv`）。
//!
//! テストごとに一時ディレクトリの DB を作る。サンプルの値はすべて架空
//! （仕様書 `docs/rikurozi_ops/tasks/RL26-old-batches-breakdown.md` の期待値）。
//!
//! - DB は RL17 のテストの `filter_db` と同じ並び（private なので写した）に、次を足したもの。
//!   - 回 5（2026-06-01・締め日 2027-02-02）の取引 5 に、2027-02-01 の Zoom の架電を 1 本。
//!   - 回 8（2026-05-01・締め日 NULL・取引 8・リスト 1）と、2027-01-15 の Zoom の架電を 1 本
//!     （2 月には架電しない）。
//!   - 回 9（2026-05-01・締め日 NULL・取引 9・リスト 1）と、2027-02-15 の HubSpot の通話だけを 1 本
//!     （Zoom の架電は無い。照合も無い）。
//!   - 1 月の暦（2027-01-01〜31）。
//! - `month` = `2027-02`、`as_of` = `2027-02-28`（テスト 4 だけ `2027-01` / `2027-01-31`）。

use super::{consumption, db, summary_export};
use rusqlite::{params, Connection};
use std::fs;
use std::path::{Path, PathBuf};

/// `migrate` に渡す `now`（RL17 と同じ）。
const NOW: &str = "2027-03-20T03:00:00Z";

/// 設定 `list_batch.export_from` のキー。
const KEY_EXPORT_FROM: &str = "list_batch.export_from";

/// `batches.csv` の見出し（RL20 の 11 列）。
const BATCHES_HEADER: &str = "batch_id,distributed_on,closes_on,deals_total,deals_called,deals_contact_only,appointments,meetings_held,won,member_id,list_key";

/// `batches_old.csv` の見出し（RL26）。
const BATCHES_OLD_HEADER: &str =
    "batch_id,distributed_on,closes_on,deals_total,deals_called,deals_called_in_month,member_id,list_key";

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

/// 2027-02 の暦（28 日。2027-02-01 は月曜日。土日は休み）。RL17 と同じ。
fn add_february_calendar(conn: &Connection) {
    for day in 1..=28 {
        // 0 = 月曜 … 5 = 土曜、6 = 日曜。
        let weekday = (day - 1) % 7;
        let is_business_day = i64::from(weekday < 5);
        conn.execute(
            "INSERT INTO ops_calendar_days (day, month, is_business_day, note)
             VALUES (?1, '2027-02', ?2, NULL)",
            params![format!("2027-02-{day:02}"), is_business_day],
        )
        .unwrap();
    }
}

/// 2027-01 の暦（31 日。2027-01-01 は金曜日。土日は休み）。
fn add_january_calendar(conn: &Connection) {
    for day in 1..=31 {
        // 0 = 月曜 … 5 = 土曜、6 = 日曜。2027-01-01 は金曜（4）。
        let weekday = (4 + (day - 1)) % 7;
        let is_business_day = i64::from(weekday < 5);
        conn.execute(
            "INSERT INTO ops_calendar_days (day, month, is_business_day, note)
             VALUES (?1, '2027-01', ?2, NULL)",
            params![format!("2027-01-{day:02}"), is_business_day],
        )
        .unwrap();
    }
}

/// 外向きの架電を 1 件入れて、`activity_id` を返す（RL17 と同じ）。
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

/// CSV を読んで行にする（先頭の BOM は取り除く。BOM が無ければ失敗）。
fn read_csv(path: &Path) -> Vec<String> {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert!(
        bytes.len() >= 3 && bytes[..3] == [0xEF, 0xBB, 0xBF],
        "{}: 先頭に BOM が無い",
        path.display()
    );
    let text = String::from_utf8(bytes[3..].to_vec()).unwrap();
    text.lines().map(str::to_string).collect()
}

/// 1 行をカンマで分けた欄（テストの値は引用符を含まない）。
fn fields(line: &str) -> Vec<&str> {
    line.split(',').collect()
}

fn export(path: &Path, month: &str, as_of: &str, out_dir: &Path) -> summary_export::SummaryExport {
    let conn = db::open(path).unwrap();
    summary_export::export_summary(&conn, month, as_of, out_dir).unwrap()
}

fn set_export_from(path: &Path, value: &str) {
    let conn = db::open(path).unwrap();
    conn.execute(
        "UPDATE ops_settings SET value = ?1 WHERE key = ?2",
        params![value, KEY_EXPORT_FROM],
    )
    .unwrap();
}

fn setting_value(conn: &Connection, key: &str) -> String {
    conn.query_row(
        "SELECT value FROM ops_settings WHERE key = ?1",
        params![key],
        |row| row.get(0),
    )
    .unwrap()
}

fn setting_note(conn: &Connection, key: &str) -> String {
    conn.query_row(
        "SELECT COALESCE(note, '') FROM ops_settings WHERE key = ?1",
        params![key],
        |row| row.get(0),
    )
    .unwrap()
}

/// `list_consumption` / `list_consumption_from` の `total` の行の `deals_called`。
fn total_deals_called(rows: Vec<consumption::ConsumptionRow>) -> i64 {
    rows.into_iter()
        .find(|row| row.scope == "total")
        .expect("total の行が無い")
        .deals_called
}

// ---------------------------------------------------------------------
// DB
// ---------------------------------------------------------------------

/// RL17 のテストの `filter_db` と同じ並び（回は `ops_list_batches` に直接入れ、`closes_on` も直接決める）。
///
/// - 回 1: `2026-10-03`（2027-02-01 の 121 日前）・`closes_on` = `2026-11-01`
/// - 回 2: `2026-10-04`（120 日前）・`closes_on` = `2026-11-01`
/// - 回 3: `2026-06-01`・`closes_on` = NULL（取引 3 に 2027-02-10 の架電）
/// - 回 4: `2026-06-01`・`closes_on` = `2027-02-01`（月初と同じ日）
/// - 回 5: `2026-06-01`・`closes_on` = `2027-02-02`（取引 5 に 2027-02-01 の架電）
/// - 回 6: `2027-01-01`・`closes_on` = `2027-01-20`
/// - 回 7: `2027-01-02`・`closes_on` = `2027-01-20`
/// - 回 8: `2026-05-01`・`closes_on` = NULL（取引 8 に 2027-01-15 の架電。2 月には架電しない）
/// - 回 9: `2026-05-01`・`closes_on` = NULL（取引 9 に 2027-02-15 の HubSpot の通話だけ）
fn filter_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("ops.db");
    {
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW).unwrap();
        conn.execute(
            "INSERT INTO ops_lists (list_id, list_key, name, segment)
             VALUES (1, 'rl17-filter', '架空のリスト_絞り込み', NULL)",
            [],
        )
        .unwrap();
        for (batch_id, distributed_on, closes_on) in [
            (1, "2026-10-03", Some("2026-11-01")),
            (2, "2026-10-04", Some("2026-11-01")),
            (3, "2026-06-01", None),
            (4, "2026-06-01", Some("2027-02-01")),
            (5, "2026-06-01", Some("2027-02-02")),
            (6, "2027-01-01", Some("2027-01-20")),
            (7, "2027-01-02", Some("2027-01-20")),
            (8, "2026-05-01", None),
            (9, "2026-05-01", None),
        ] {
            conn.execute(
                "INSERT INTO ops_deals (deal_id, hubspot_deal_id, name, pipeline, stage, created_at)
                 VALUES (?1, ?2, ?3, 'default', 'appointmentscheduled', '2026-06-01T00:00:00Z')",
                params![
                    batch_id,
                    format!("rl17-filter-d-{batch_id}"),
                    format!("架空取引_{batch_id}")
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO ops_list_batches (batch_id, list_id, batch_key, distributed_on, closes_on)
                 VALUES (?1, 1, ?2, ?3, ?4)",
                params![
                    batch_id,
                    format!("rl17-filter-b-{batch_id}"),
                    distributed_on,
                    closes_on
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO ops_list_batch_deals (batch_id, deal_id, member_id)
                 VALUES (?1, ?2, NULL)",
                params![batch_id, batch_id],
            )
            .unwrap();
        }
        // 回 3（closes_on が NULL）の取引 3 への、2027-02-10 の架電（RL17 と同じ）。
        insert_call(
            &conn,
            "zoom_phone",
            "rl17-filter-call-1",
            None,
            Some(3),
            "2027-02-10",
            Some("direct"),
        );
        // 回 5（締め日 2027-02-02）の取引 5 への、2027-02-01 の Zoom の架電。
        insert_call(
            &conn,
            "zoom_phone",
            "rl26-old-call-5",
            None,
            Some(5),
            "2027-02-01",
            Some("direct"),
        );
        // 回 8 の取引 8 への、2027-01-15 の Zoom の架電（2 月には架電しない）。
        insert_call(
            &conn,
            "zoom_phone",
            "rl26-old-call-8",
            None,
            Some(8),
            "2027-01-15",
            Some("direct"),
        );
        // 回 9 の取引 9 への、2027-02-15 の HubSpot の通話だけ（Zoom の架電は無い。照合も無い）。
        insert_call(
            &conn,
            "hubspot",
            "rl26-old-call-9",
            None,
            Some(9),
            "2027-02-15",
            Some("direct"),
        );
        add_february_calendar(&conn);
        add_january_calendar(&conn);
    }
    path
}

// ---------------------------------------------------------------------
// 1. 設定の既定（0020）
// ---------------------------------------------------------------------

/// 1. 新しい DB の `list_batch.export_from` が `2026-09-01`。値を `2026-07-01` にした DB に
///    `migrate` を流し直しても `2026-07-01` のまま（説明だけ変わる）。
#[test]
fn 既定は_2026_09_01_で_値を入れたdbは変わらない() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ops.db");
    {
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW).unwrap();
        assert_eq!(setting_value(&conn, KEY_EXPORT_FROM), "2026-09-01");
        let note = setting_note(&conn, KEY_EXPORT_FROM);
        assert!(note.contains("batches_old.csv"), "{note}");
    }

    // 人が値を入れた DB に 0020 を当て直しても、値は変わらない（説明だけ書き換わる）。
    {
        let mut conn = db::open(&path).unwrap();
        conn.execute(
            "UPDATE ops_settings SET value = '2026-07-01' WHERE key = ?1",
            params![KEY_EXPORT_FROM],
        )
        .unwrap();
        conn.execute(
            "UPDATE ops_settings SET note = '古い説明' WHERE key = ?1",
            params![KEY_EXPORT_FROM],
        )
        .unwrap();
        conn.execute(
            "DELETE FROM ops_schema_migrations WHERE version = '0020_old_batches'",
            [],
        )
        .unwrap();
        let applied = db::migrate(&mut conn, NOW).unwrap();
        assert_eq!(applied, vec!["0020_old_batches".to_string()]);
        assert_eq!(setting_value(&conn, KEY_EXPORT_FROM), "2026-07-01");
        let note = setting_note(&conn, KEY_EXPORT_FROM);
        assert!(note.contains("batches_old.csv"), "{note}");
    }
}

// ---------------------------------------------------------------------
// 2. batches.csv（既定のまま）
// ---------------------------------------------------------------------

/// 2. 既定のまま書き出すと、`batches.csv` は回 2・6・7 の 3 行（RL17 のテスト 3 の行のうち、
///    2026-06-01 に配った回 3・5 が外れたもの。値は RL17 のテスト 3 と同じ）。回 8・9 も出ない。
#[test]
fn 既定のままでは古い回が主の表から外れる() {
    let dir = tempfile::tempdir().unwrap();
    let path = filter_db(&dir);
    let out = dir.path().join("out");
    let summary = export(&path, "2027-02", "2027-02-28", &out);

    assert_eq!(summary.batches, 3, "CLI の batches=N は主の表の行の数");
    assert_eq!(
        read_csv(&out.join("batches.csv")),
        vec![
            BATCHES_HEADER.to_string(),
            "2,2026-10-04,2026-11-01,1,0,0,0,0,0,,rl17-filter".to_string(),
            "6,2027-01-01,2027-01-20,1,0,0,0,0,0,,rl17-filter".to_string(),
            "7,2027-01-02,2027-01-20,1,0,0,0,0,0,,rl17-filter".to_string(),
        ]
    );

    // 外した回は DB から消さない（9 つの回のまま）。
    let conn = db::open(&path).unwrap();
    let batches: i64 = conn
        .query_row("SELECT COUNT(*) FROM ops_list_batches", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(batches, 9);
}

// ---------------------------------------------------------------------
// 3. batches_old.csv（既定のまま）
// ---------------------------------------------------------------------

/// 3. `batches_old.csv` は 2 行: 回 3 と回 5（回 5 は締め日のある古い回。オーナー確認済みの決まりで入る）。
///    回 4（締め日が月初と同じ）・回 8（2 月に架電なし）・回 9（HubSpot の通話だけ。補わない）は出ない。
#[test]
fn batches_old_csvにはその月に架電した古い回だけが出る() {
    let dir = tempfile::tempdir().unwrap();
    let path = filter_db(&dir);
    let out = dir.path().join("out");
    export(&path, "2027-02", "2027-02-28", &out);

    assert_eq!(
        read_csv(&out.join("batches_old.csv")),
        vec![
            BATCHES_OLD_HEADER.to_string(),
            "3,2026-06-01,,1,1,1,,rl17-filter".to_string(),
            "5,2026-06-01,2027-02-02,1,1,1,,rl17-filter".to_string(),
        ]
    );

    // 出ていない回（batch_id の列）。
    let old_lines = read_csv(&out.join("batches_old.csv"));
    let ids: Vec<&str> = old_lines
        .iter()
        .skip(1)
        .map(|line| fields(line)[0])
        .collect();
    for batch_id in ["4", "8", "9"] {
        assert!(!ids.contains(&batch_id), "回 {batch_id} が出た: {ids:?}");
    }
}

// ---------------------------------------------------------------------
// 4. 1 月の書き出し
// ---------------------------------------------------------------------

/// 4. 1 月（`month` = `2027-01`、`as_of` = `2027-01-31`）で書き出すと、回 8 が
///    `deals_called_in_month = 1` で出る（回 3・5 は 1 月に架電が無いので出ない）。
#[test]
fn 一月の書き出しでは一月に架電した回だけが出る() {
    let dir = tempfile::tempdir().unwrap();
    let path = filter_db(&dir);
    let out = dir.path().join("out");
    export(&path, "2027-01", "2027-01-31", &out);

    assert_eq!(
        read_csv(&out.join("batches_old.csv")),
        vec![
            BATCHES_OLD_HEADER.to_string(),
            "8,2026-05-01,,1,1,1,,rl17-filter".to_string(),
        ]
    );
}

// ---------------------------------------------------------------------
// 5. 設定を空にしたとき
// ---------------------------------------------------------------------

/// 5. 設定を `''` にすると `batches_old.csv` は見出しだけ。`batches.csv` は RL17 のテスト 3 の 5 行
///    （回 5 は `deals_called` が 1 に変わる）に、回 8・9 を足した 7 行（`batch_id` の順）。
#[test]
fn 設定を空にすれば外さない() {
    let dir = tempfile::tempdir().unwrap();
    let path = filter_db(&dir);
    set_export_from(&path, "");
    let out = dir.path().join("out");
    let summary = export(&path, "2027-02", "2027-02-28", &out);

    assert_eq!(summary.batches, 7);
    assert_eq!(
        read_csv(&out.join("batches.csv")),
        vec![
            BATCHES_HEADER.to_string(),
            "2,2026-10-04,2026-11-01,1,0,0,0,0,0,,rl17-filter".to_string(),
            "3,2026-06-01,,1,1,0,0,0,0,,rl17-filter".to_string(),
            "5,2026-06-01,2027-02-02,1,1,0,0,0,0,,rl17-filter".to_string(),
            "6,2027-01-01,2027-01-20,1,0,0,0,0,0,,rl17-filter".to_string(),
            "7,2027-01-02,2027-01-20,1,0,0,0,0,0,,rl17-filter".to_string(),
            "8,2026-05-01,,1,1,0,0,0,0,,rl17-filter".to_string(),
            "9,2026-05-01,,1,0,0,0,0,0,,rl17-filter".to_string(),
        ]
    );
    assert_eq!(
        read_csv(&out.join("batches_old.csv")),
        vec![BATCHES_OLD_HEADER.to_string()]
    );
}

// ---------------------------------------------------------------------
// 6. list_consumption_from
// ---------------------------------------------------------------------

/// 6. 回 3 で `from` = `2027-02-11` なら `deals_called` は 0、`2027-02-10` なら 1。
///    `from` が `distributed_on` より前なら `list_consumption` と同じ。`from` = `2027/02/01` はエラー。
#[test]
fn 数え始めの日を渡せる() {
    let dir = tempfile::tempdir().unwrap();
    let path = filter_db(&dir);
    let conn = db::open(&path).unwrap();

    // 回 3 の取引 3 への架電は 2027-02-10。
    assert_eq!(
        total_deals_called(
            consumption::list_consumption_from(&conn, 3, "2027-02-11", "2027-02-28").unwrap()
        ),
        0
    );
    assert_eq!(
        total_deals_called(
            consumption::list_consumption_from(&conn, 3, "2027-02-10", "2027-02-28").unwrap()
        ),
        1
    );

    // from が distributed_on（2026-06-01）以降なら list_consumption と同じ。
    let whole = consumption::list_consumption(&conn, 3, "2027-02-28").unwrap();
    assert_eq!(
        consumption::list_consumption_from(&conn, 3, "2026-06-01", "2027-02-28").unwrap(),
        whole
    );
    // from が distributed_on より前でも同じ。
    assert_eq!(
        consumption::list_consumption_from(&conn, 3, "2026-05-01", "2027-02-28").unwrap(),
        whole
    );
    // 母数（deals_total）は期間が変わっても同じ。
    assert_eq!(
        consumption::list_consumption_from(&conn, 3, "2027-02-11", "2027-02-28")
            .unwrap()
            .into_iter()
            .find(|row| row.scope == "total")
            .unwrap()
            .deals_total,
        1
    );

    // 形が違えばエラー。
    let error = consumption::list_consumption_from(&conn, 3, "2027/02/01", "2027-02-28")
        .unwrap_err()
        .to_string();
    assert!(error.contains("YYYY-MM-DD"), "{error}");
}

// ---------------------------------------------------------------------
// 7. metrics.csv と BOM
// ---------------------------------------------------------------------

/// 7. `metrics.csv` の後ろの 2 行が仕様書の表のとおり。`batches_old.csv` の先頭が BOM。
#[test]
fn metrics_csvに古い回の説明が足り_batches_old_csvはbom付き() {
    let dir = tempfile::tempdir().unwrap();
    let path = filter_db(&dir);
    let out = dir.path().join("out");
    export(&path, "2027-02", "2027-02-28", &out);

    let metrics = read_csv(&out.join("metrics.csv"));
    assert_eq!(
        metrics.len(),
        21,
        "見出し + 9 指標 + 9 行（RL25）+ 2 行（RL26）"
    );
    assert_eq!(
        metrics[19],
        "batches_old.deals_called,古い回の架電した取引,zoom_phone,,list_batch.export_from より前に配った回（消化の割合からは外す）の、配った取引のうち Zoom Phone の外向きの架電があった取引の数。架電はデータのある期間の分だけ。batches_old.csv"
    );
    assert_eq!(
        metrics[20],
        "batches_old.deals_called_in_month,古い回のその月に架電した取引,zoom_phone,,同じ回の、その月の 1 日から見る日までに架電があった取引の数。その月にこのリストを使ったことを示す。batches_old.csv"
    );

    // `batches_old.csv` の先頭が BOM（`read_csv` も確かめている）。
    let bytes = fs::read(out.join("batches_old.csv")).unwrap();
    assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF]);
}
