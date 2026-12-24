//! RL42 のテスト（継続 MTG をヨミ 4 段に初めて入った時点で数え、契約の回ごとに 1 件にする・契約満了日）。
//!
//! テストごとに一時ディレクトリの DB を作る。値はすべて架空（取引はサンプルの取引、日付は 2027 年）。
//! 仕様: `docs/rikurozi_ops/tasks/RL42-renewal-meetings-and-expiration.md`

use super::{cs, cs_export, cs_meetings, db, derive, hubspot_export, ingest};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

const NOW_RL04: &str = "2027-01-14T03:00:00Z";
const NOW_RL05: &str = "2027-01-14T03:10:00Z";
const NOW_RL06: &str = "2027-02-18T01:00:00Z";
const NOW_MARK: &str = "2027-12-31T00:00:00Z";

const T_YOMI: &str = "1216616080";
const D_YOMI: &str = "1216616081";
const C_YOMI: &str = "1216616082";
const B_YOMI: &str = "1216616083";
const RENEWAL_MTG: &str = "52016157";
const HAYAMAKI: &str = "1281184160";
const KABEUCHI: &str = "164378760";
const KEIZOKU_ZUMI: &str = "66848546";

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

fn engagement_of(conn: &Connection, deal_id: i64) -> i64 {
    conn.query_row(
        "SELECT engagement_id FROM ops_cs_engagements WHERE deal_id = ?1",
        params![deal_id],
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

/// 取引の継続 MTG（`cs_meeting_id`・source・実施の業務日）。業務日 → id の順。
fn renewals_of(conn: &Connection, deal_id: i64) -> Vec<(i64, String, Option<String>)> {
    let mut stmt = conn
        .prepare(
            "SELECT m.cs_meeting_id, m.source, m.held_date FROM ops_cs_meetings m
               JOIN ops_cs_engagements e ON e.engagement_id = m.engagement_id
              WHERE e.deal_id = ?1 AND m.kind = 'renewal'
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

fn held_dates(rows: &[(i64, String, Option<String>)]) -> Vec<&str> {
    rows.iter().filter_map(|row| row.2.as_deref()).collect()
}

fn no_change() -> cs_meetings::SyncMeetingsSummary {
    cs_meetings::SyncMeetingsSummary {
        created: 0,
        filled: 0,
    }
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
// 1. 対応表と回の終わり
// ---------------------------------------------------------------------

/// 1. ヨミ 4 段は継続 MTG（回の番号なし）。早巻き・壁打ち済は入っていない。回の終わりは継続済と解約済 4 つ。
#[test]
fn ヨミは継続mtgのステージで回の終わりは継続済と解約済() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = db::open(&dir.path().join("ops.db")).unwrap();
    db::migrate(&mut conn, NOW_RL04).unwrap();

    let mut stmt = conn
        .prepare(
            "SELECT stage, seq FROM ops_cs_meeting_stage_map WHERE kind = 'renewal' ORDER BY stage",
        )
        .unwrap();
    let renewal: Vec<(String, Option<i64>)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    let mut expected: Vec<(String, Option<i64>)> = [T_YOMI, D_YOMI, C_YOMI, B_YOMI, RENEWAL_MTG]
        .iter()
        .map(|stage| (stage.to_string(), None))
        .collect();
    expected.sort();
    assert_eq!(renewal, expected);

    for stage in [HAYAMAKI, KABEUCHI] {
        let found: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM ops_cs_meeting_stage_map WHERE stage = ?1",
                params![stage],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(found, 0, "{stage}");
    }

    let mut stmt = conn
        .prepare("SELECT stage FROM ops_cs_renewal_round_ends ORDER BY stage")
        .unwrap();
    let ends: Vec<String> = stmt
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(
        ends,
        [
            "1016664339",
            "52016158",
            "52016159",
            KEIZOKU_ZUMI,
            "90598807"
        ]
    );
}

// ---------------------------------------------------------------------
// 2. 継続 MTG の数え方
// ---------------------------------------------------------------------

/// 2. ヨミが T→D→C→B と動いても、同じ契約の回の継続 MTG は 1 件（最初の T の日）。2 度流しても増えない。
#[test]
fn ヨミが動いても同じ回は1件() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let deal = deal_id_of(&conn, "r5-d-1");
    add_stage(&conn, deal, T_YOMI, "2027-09-01T05:00:00Z");
    add_stage(&conn, deal, D_YOMI, "2027-09-15T05:00:00Z");
    add_stage(&conn, deal, C_YOMI, "2027-10-01T05:00:00Z");
    add_stage(&conn, deal, B_YOMI, "2027-10-20T05:00:00Z");

    let first = cs_meetings::sync_meetings(&mut conn).unwrap();
    // rl06 の記録（初回 2 件・定期1 1 件）と、継続 MTG 1 件。
    assert_eq!(first.created, 4);
    assert_eq!(cs_meetings::sync_meetings(&mut conn).unwrap(), no_change());
    assert_eq!(held_dates(&renewals_of(&conn, deal)), ["2027-09-01"]);
}

/// 3. 同じ回に継続MTG のステージとヨミの両方があれば、早い方の 1 件だけ（どちらが先でも）。
#[test]
fn 継続mtgとヨミが両方あれば早い方の1件() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();
    // ヨミが先。
    let deal_a = deal_id_of(&conn, "r5-d-1");
    add_stage(&conn, deal_a, C_YOMI, "2027-08-03T05:00:00Z");
    add_stage(&conn, deal_a, RENEWAL_MTG, "2027-08-20T05:00:00Z");
    add_stage(&conn, deal_a, B_YOMI, "2027-09-01T05:00:00Z");
    // 継続MTG が先。
    let deal_b = deal_id_of(&conn, "r4-d-1");
    add_stage(&conn, deal_b, RENEWAL_MTG, "2027-07-07T05:00:00Z");
    add_stage(&conn, deal_b, T_YOMI, "2027-07-21T05:00:00Z");

    cs_meetings::sync_meetings(&mut conn).unwrap();
    assert_eq!(cs_meetings::sync_meetings(&mut conn).unwrap(), no_change());
    assert_eq!(held_dates(&renewals_of(&conn, deal_a)), ["2027-08-03"]);
    assert_eq!(held_dates(&renewals_of(&conn, deal_b)), ["2027-07-07"]);
}

/// 4. 早巻き（継続_定期実施前）・壁打ち済だけの取引には継続 MTG を作らない。
#[test]
fn 早巻きだけなら継続mtgは無い() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let deal = deal_id_of(&conn, "r5-d-1");
    add_stage(&conn, deal, HAYAMAKI, "2027-09-01T05:00:00Z");
    add_stage(&conn, deal, KABEUCHI, "2027-09-10T05:00:00Z");
    add_stage(&conn, deal, KEIZOKU_ZUMI, "2027-09-30T05:00:00Z");

    let summary = cs_meetings::sync_meetings(&mut conn).unwrap();
    assert_eq!(summary.created, 3); // rl06 の初回 2 件・定期1 1 件だけ
    assert!(renewals_of(&conn, deal).is_empty());
}

/// 5. 継続済で回が閉じ、次の回のヨミ・継続MTG は 2 件目の継続 MTG になる（回ごとに 1 件）。
///    継続済と同じ時刻のヨミは、閉じる前の回に入る。
#[test]
fn 二回目の契約の回は別の継続mtg() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let deal = deal_id_of(&conn, "r5-d-1");
    // 1 回目の回。
    add_stage(&conn, deal, T_YOMI, "2027-06-01T05:00:00Z");
    add_stage(&conn, deal, B_YOMI, "2027-06-20T05:00:00Z");
    add_stage(&conn, deal, KEIZOKU_ZUMI, "2027-06-30T05:00:00Z");
    add_stage(&conn, deal, C_YOMI, "2027-06-30T05:00:00Z"); // 同じ時刻は 1 回目の回
                                                            // 2 回目の回。
    add_stage(&conn, deal, D_YOMI, "2027-11-02T05:00:00Z");
    add_stage(&conn, deal, RENEWAL_MTG, "2027-11-10T05:00:00Z");
    add_stage(&conn, deal, KEIZOKU_ZUMI, "2027-11-30T05:00:00Z");

    cs_meetings::sync_meetings(&mut conn).unwrap();
    assert_eq!(cs_meetings::sync_meetings(&mut conn).unwrap(), no_change());
    assert_eq!(
        held_dates(&renewals_of(&conn, deal)),
        ["2027-06-01", "2027-11-02"]
    );
}

/// 6. 人が入れた継続 MTG の予定は、回の最初の記録（ヨミ）で実施になる。新しい行は作らない。
#[test]
fn 継続mtgの予定はヨミの記録で実施になる() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let deal = deal_id_of(&conn, "r5-d-1");
    let engagement_id = engagement_of(&conn, deal);
    let planned = cs_meetings::add_meeting(
        &mut conn,
        engagement_id,
        "renewal",
        None,
        "2027-09-01T04:00:00Z",
        "manual:rl42-1",
    )
    .unwrap();
    add_stage(&conn, deal, D_YOMI, "2027-09-02T05:00:00Z");
    add_stage(&conn, deal, B_YOMI, "2027-09-20T05:00:00Z");

    let summary = cs_meetings::sync_meetings(&mut conn).unwrap();
    assert_eq!(summary.filled, 1);
    assert_eq!(cs_meetings::sync_meetings(&mut conn).unwrap(), no_change());
    let rows = renewals_of(&conn, deal);
    assert_eq!(
        rows,
        vec![(
            planned,
            "manual".to_string(),
            Some("2027-09-02".to_string())
        )]
    );
}

// ---------------------------------------------------------------------
// 3. 前の数え方（RL41 まで）で作った行の直し
// ---------------------------------------------------------------------

/// 7. 前の数え方で継続MTG のステージから作った行は、同じ回のもっと早いヨミの記録に付け替える
///    （同じ `cs_meeting_id`、実施の日が早まる）。
#[test]
fn 前からある継続mtgを早いヨミの記録に付け替える() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let deal = deal_id_of(&conn, "r5-d-1");
    add_stage(&conn, deal, RENEWAL_MTG, "2027-08-20T05:00:00Z");
    cs_meetings::sync_meetings(&mut conn).unwrap();
    let before = renewals_of(&conn, deal);
    assert_eq!(held_dates(&before), ["2027-08-20"]);

    add_stage(&conn, deal, T_YOMI, "2027-08-01T05:00:00Z");
    let summary = cs_meetings::sync_meetings(&mut conn).unwrap();
    assert_eq!(
        summary,
        cs_meetings::SyncMeetingsSummary {
            created: 0,
            filled: 1
        }
    );
    assert_eq!(cs_meetings::sync_meetings(&mut conn).unwrap(), no_change());
    let after = renewals_of(&conn, deal);
    assert_eq!(
        after,
        vec![(
            before[0].0,
            "hubspot".to_string(),
            Some("2027-08-01".to_string())
        )]
    );
    let source_key: String = conn
        .query_row(
            "SELECT source_key FROM ops_cs_meetings WHERE cs_meeting_id = ?1",
            params![before[0].0],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        source_key.ends_with(":1216616080:2027-08-01T05:00:00Z"),
        "{source_key}"
    );
}

/// 8. 前の数え方で同じ回に 2 件作った継続 MTG は、参照の無い方を消して 1 件にする。
///    議事などから参照されている行を残し、回のいちばん早い記録に付け替える（同じ `cs_meeting_id`）。
#[test]
fn 同じ回の余分な継続mtgを消す() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let deal_a = deal_id_of(&conn, "r5-d-1");
    let deal_b = deal_id_of(&conn, "r4-d-1");
    for deal in [deal_a, deal_b] {
        add_stage(&conn, deal, RENEWAL_MTG, "2027-08-05T05:00:00Z");
        add_stage(&conn, deal, RENEWAL_MTG, "2027-08-25T05:00:00Z");
    }
    // 前の数え方（記録ごとに 1 件）で作った形を直接入れる。
    for (deal, hubspot_id) in [(deal_a, "r5-d-1"), (deal_b, "r4-d-1")] {
        let engagement_id = engagement_of(&conn, deal);
        for (at, date) in [
            ("2027-08-05T05:00:00Z", "2027-08-05"),
            ("2027-08-25T05:00:00Z", "2027-08-25"),
        ] {
            conn.execute(
                "INSERT INTO ops_cs_meetings
                   (engagement_id, kind, seq, scheduled_at, held_at, held_date,
                    source, source_key, held_source_key)
                 VALUES (?1, 'renewal', NULL, NULL, ?2, ?3, 'hubspot', ?4, NULL)",
                params![
                    engagement_id,
                    at,
                    date,
                    format!("stage:{hubspot_id}:{RENEWAL_MTG}:{at}")
                ],
            )
            .unwrap();
        }
    }
    // deal_b の 2 件目には議事がある。
    let referenced = renewals_of(&conn, deal_b)[1].0;
    cs_meetings::save_minutes_draft(
        &mut conn,
        referenced,
        "架空の要約",
        "架空の決定",
        "架空のリスク",
        "auto:v1",
        NOW_MARK,
    )
    .unwrap();

    cs_meetings::sync_meetings(&mut conn).unwrap();
    assert_eq!(cs_meetings::sync_meetings(&mut conn).unwrap(), no_change());
    assert_eq!(held_dates(&renewals_of(&conn, deal_a)), ["2027-08-05"]);
    assert_eq!(
        renewals_of(&conn, deal_b),
        vec![(
            referenced,
            "hubspot".to_string(),
            Some("2027-08-05".to_string())
        )]
    );
    assert_eq!(cs_meetings::renewal_duplicates(&conn).unwrap(), 0);
}

/// 前の数え方の形: 同じ回の 1 件目の継続MTG から作った行と、2 件目の継続MTG で埋まった人の予定の行。
/// 人の予定の行の `cs_meeting_id` を返す。
fn old_hubspot_and_manual(conn: &mut Connection, deal: i64, hubspot_id: &str) -> (i64, i64) {
    let engagement_id = engagement_of(conn, deal);
    add_stage(conn, deal, RENEWAL_MTG, "2027-08-05T05:00:00Z");
    add_stage(conn, deal, RENEWAL_MTG, "2027-08-25T05:00:00Z");
    conn.execute(
        "INSERT INTO ops_cs_meetings
           (engagement_id, kind, seq, scheduled_at, held_at, held_date,
            source, source_key, held_source_key)
         VALUES (?1, 'renewal', NULL, NULL, '2027-08-05T05:00:00Z', '2027-08-05',
                 'hubspot', ?2, NULL)",
        params![
            engagement_id,
            format!("stage:{hubspot_id}:{RENEWAL_MTG}:2027-08-05T05:00:00Z")
        ],
    )
    .unwrap();
    let hubspot_row = conn.last_insert_rowid();
    let manual_row = cs_meetings::add_meeting(
        conn,
        engagement_id,
        "renewal",
        None,
        "2027-08-24T04:00:00Z",
        "manual:rl42-old",
    )
    .unwrap();
    conn.execute(
        "UPDATE ops_cs_meetings
            SET held_at = '2027-08-25T05:00:00Z', held_date = '2027-08-25', held_source_key = ?2
          WHERE cs_meeting_id = ?1",
        params![
            manual_row,
            format!("stage:{hubspot_id}:{RENEWAL_MTG}:2027-08-25T05:00:00Z")
        ],
    )
    .unwrap();
    (hubspot_row, manual_row)
}

/// 9. 前の数え方で同じ回に hubspot の行と人の予定の行が残っていれば、人の予定の行を残して 1 件にする
///    （参照の無い hubspot の行を消し、人の予定の行を回のいちばん早い記録に付け替える）。
#[test]
fn 同じ回の_hubspot_の行と人の予定の行は人の予定の行を残す() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let deal = deal_id_of(&conn, "r5-d-1");
    let (_, manual_row) = old_hubspot_and_manual(&mut conn, deal, "r5-d-1");

    cs_meetings::sync_meetings(&mut conn).unwrap();
    assert_eq!(cs_meetings::sync_meetings(&mut conn).unwrap(), no_change());
    assert_eq!(
        renewals_of(&conn, deal),
        vec![(
            manual_row,
            "manual".to_string(),
            Some("2027-08-05".to_string())
        )]
    );
    let held_source_key: String = conn
        .query_row(
            "SELECT held_source_key FROM ops_cs_meetings WHERE cs_meeting_id = ?1",
            params![manual_row],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        held_source_key.ends_with(":52016157:2027-08-05T05:00:00Z"),
        "{held_source_key}"
    );
    assert_eq!(cs_meetings::renewal_duplicates(&conn).unwrap(), 0);
}

/// 10. 同じ形でも hubspot の行に議事があれば消さない。2 件のまま残り、残った回の数が出る。
#[test]
fn 参照のある行は消さず残った回を数える() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let deal = deal_id_of(&conn, "r5-d-1");
    let (hubspot_row, manual_row) = old_hubspot_and_manual(&mut conn, deal, "r5-d-1");
    cs_meetings::save_minutes_draft(
        &mut conn,
        hubspot_row,
        "架空の要約",
        "架空の決定",
        "架空のリスク",
        "auto:v1",
        NOW_MARK,
    )
    .unwrap();

    cs_meetings::sync_meetings(&mut conn).unwrap();
    assert_eq!(cs_meetings::sync_meetings(&mut conn).unwrap(), no_change());
    let ids: Vec<i64> = renewals_of(&conn, deal).iter().map(|row| row.0).collect();
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&hubspot_row) && ids.contains(&manual_row));
    assert_eq!(cs_meetings::renewal_duplicates(&conn).unwrap(), 1);
    assert_eq!(cs_meetings::duplicates_suffix(1), " renewal_duplicates=1");
    assert_eq!(cs_meetings::duplicates_suffix(0), "");
}

/// 11. ヨミ → 定期 → ヨミと動いても（間に継続済が無ければ）同じ回の継続 MTG は 1 件。定期 MTG は別に作る。
#[test]
fn ヨミから定期に戻ってまたヨミでも1件() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let deal = deal_id_of(&conn, "r5-d-1");
    add_stage(&conn, deal, T_YOMI, "2027-09-01T05:00:00Z");
    add_stage(&conn, deal, "52016156", "2027-09-15T05:00:00Z"); // 定期1
    add_stage(&conn, deal, D_YOMI, "2027-10-01T05:00:00Z");

    cs_meetings::sync_meetings(&mut conn).unwrap();
    assert_eq!(cs_meetings::sync_meetings(&mut conn).unwrap(), no_change());
    assert_eq!(held_dates(&renewals_of(&conn, deal)), ["2027-09-01"]);
    let regular: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM ops_cs_meetings m
               JOIN ops_cs_engagements e ON e.engagement_id = m.engagement_id
              WHERE e.deal_id = ?1 AND m.kind = 'regular' AND m.held_date = '2027-09-15'",
            params![deal],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(regular, 1);
}

/// 12. 人が実施を付けた継続 MTG の行は、早いヨミの記録に付け替えても人の実施の日のまま
///     （`held_source_key` だけ変わる。新しい行は作らない）。
#[test]
fn 人が実施を付けた行の付け替えは実施の日を変えない() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let mut conn = db::open(&path).unwrap();
    let deal = deal_id_of(&conn, "r5-d-1");
    let engagement_id = engagement_of(&conn, deal);
    let planned = cs_meetings::add_meeting(
        &mut conn,
        engagement_id,
        "renewal",
        None,
        "2027-08-19T04:00:00Z",
        "manual:rl42-mark",
    )
    .unwrap();
    cs_meetings::mark_meeting_held(
        &mut conn,
        planned,
        "2027-08-21T04:00:00Z",
        "m-001",
        NOW_MARK,
    )
    .unwrap();
    add_stage(&conn, deal, RENEWAL_MTG, "2027-08-20T05:00:00Z");
    cs_meetings::sync_meetings(&mut conn).unwrap();

    add_stage(&conn, deal, T_YOMI, "2027-08-01T05:00:00Z");
    let summary = cs_meetings::sync_meetings(&mut conn).unwrap();
    assert_eq!(
        summary,
        cs_meetings::SyncMeetingsSummary {
            created: 0,
            filled: 1
        }
    );
    assert_eq!(cs_meetings::sync_meetings(&mut conn).unwrap(), no_change());
    assert_eq!(
        renewals_of(&conn, deal),
        vec![(
            planned,
            "manual".to_string(),
            Some("2027-08-21".to_string())
        )]
    );
    let (held_at, held_source_key): (String, String) = conn
        .query_row(
            "SELECT held_at, held_source_key FROM ops_cs_meetings WHERE cs_meeting_id = ?1",
            params![planned],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(held_at, "2027-08-21T04:00:00Z");
    assert!(
        held_source_key.ends_with(":1216616080:2027-08-01T05:00:00Z"),
        "{held_source_key}"
    );
}

// ---------------------------------------------------------------------
// 4. 契約満了日
// ---------------------------------------------------------------------

/// 13. 書き出す文字: `YYYY-MM-DD` の正しい日付（時刻付きは先頭の日付）だけ。ほかは空。
#[test]
fn 契約満了日の書き出す文字() {
    assert_eq!(cs_export::expiration_date(Some("2027-12-31")), "2027-12-31");
    assert_eq!(
        cs_export::expiration_date(Some(" 2027-03-31T00:00:00Z ")),
        "2027-03-31"
    );
    assert_eq!(cs_export::expiration_date(Some("2027-02-30")), "");
    assert_eq!(cs_export::expiration_date(Some("2027/12/31")), "");
    assert_eq!(cs_export::expiration_date(Some("")), "");
    assert_eq!(cs_export::expiration_date(Some("x")), "");
    assert_eq!(cs_export::expiration_date(None), "");
}

/// 14. 受け渡しの取引の契約満了日が、変換と取り込みを通って `ops_deal_properties` に入る（空は null）。
#[test]
fn 契約満了日が取り込まれる() {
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
    let results = batch["results"].as_array_mut().unwrap();
    assert!(results.len() >= 2);
    let first_id = results[0]["id"].as_str().unwrap().to_string();
    let second_id = results[1]["id"].as_str().unwrap().to_string();
    results[0]["properties"]
        .as_object_mut()
        .unwrap()
        .insert("contract_expiration_date".to_string(), json!("2027-12-31"));
    results[1]["properties"]
        .as_object_mut()
        .unwrap()
        .insert("contract_expiration_date".to_string(), json!(""));
    fs::write(&batch_path, batch.to_string()).unwrap();

    let mut buffer = Vec::new();
    hubspot_export::export_dir(&handoff, &mut buffer).unwrap();
    let text = String::from_utf8(buffer.clone()).unwrap();
    let deal = text
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|row| row["object_type"] == "deal" && row["external_id"] == first_id.as_str())
        .unwrap();
    assert_eq!(
        deal["data"]["properties"]["contract_expiration_date"],
        "2027-12-31"
    );

    let file = dir.path().join("rl42.jsonl");
    fs::write(&file, &buffer).unwrap();
    let mut conn = db::open(&dir.path().join("ops.db")).unwrap();
    db::migrate(&mut conn, NOW_RL04).unwrap();
    ingest::ingest_file(&mut conn, &file, NOW_RL04).unwrap();
    let value_of = |hubspot_id: &str| -> Option<Option<String>> {
        conn.query_row(
            "SELECT value FROM ops_deal_properties
              WHERE deal_id = ?1 AND name = 'contract_expiration_date'",
            params![deal_id_of(&conn, hubspot_id)],
            |row| row.get(0),
        )
        .ok()
    };
    assert_eq!(value_of(&first_id), Some(Some("2027-12-31".to_string())));
    assert_eq!(value_of(&second_id), Some(None));
}

/// 15. `cs_engagements.csv` の末尾の列に契約満了日が出る（無い取引は空）。
#[test]
fn cs_の一覧に契約満了日が出る() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    {
        let mut conn = db::open(&path).unwrap();
        cs_meetings::sync_meetings(&mut conn).unwrap();
        let deal = deal_id_of(&conn, "r5-d-1");
        conn.execute(
            "INSERT INTO ops_deal_properties (deal_id, name, value)
             VALUES (?1, 'contract_expiration_date', '2027-12-31')",
            params![deal],
        )
        .unwrap();
    }
    let out = dir.path().join("out");
    {
        let conn = db::open(&path).unwrap();
        cs_export::export_cs(&conn, "2027-01-20", &out).unwrap();
    }
    let rows = lines(&out.join("cs_engagements.csv"));
    let header = rows[0].clone();
    assert_eq!(header, cs_export::ENGAGEMENTS_BASIC_HEADER);
    assert!(header.ends_with(",hires,contract_expiration_date"));
    let target = rows
        .iter()
        .find(|line| line.split(',').nth(1) == Some("r5-d-1"))
        .unwrap();
    assert_eq!(
        column(&header, target, "contract_expiration_date"),
        "2027-12-31"
    );
    let other = rows
        .iter()
        .find(|line| line.split(',').nth(1) == Some("r4-d-1"))
        .unwrap();
    assert_eq!(column(&header, other, "contract_expiration_date"), "");
}
