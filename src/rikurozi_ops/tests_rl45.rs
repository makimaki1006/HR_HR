//! RL45 のテスト（満了のあとに別の取引として作った継続を、元の契約の継続として数える）。値はすべて架空。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL45-renewal-carry-over.md`

use super::{cs_meetings, db, ingest, link, watch_export};
use rusqlite::{params, Connection};

const T_YOMI: &str = "1216616080";
const B_YOMI: &str = "1216616083";
const KEIZOKU_ZUMI: &str = "66848546";
const KAIYAKU_ZUMI: &str = "90598807";
const NOW: &str = "2027-01-01T00:00:00Z";

fn base(dir: &tempfile::TempDir) -> Connection {
    let mut conn = db::open(&dir.path().join("ops.db")).unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    conn.execute_batch(
        "INSERT INTO ops_companies (company_id, hubspot_company_id, name) VALUES
           (1, 't-c-1', 'サンプル会社1'), (2, 't-c-2', 'サンプル会社2');
         INSERT INTO ops_members (member_id, display_name, role, department) VALUES
           ('m-1', 'サンプルA', 'player', 'cs');",
    )
    .unwrap();
    conn
}

/// 取引と CS の案件（案件の ID は取引の ID + 100）。
fn deal(conn: &Connection, id: i64, company: i64, kind: &str, created: &str, term: (&str, &str)) {
    conn.execute(
        "INSERT INTO ops_deals (deal_id, hubspot_deal_id, company_id, name, pipeline, stage, created_at)
         VALUES (?1, 't-d-' || ?1, ?2, 'サンプル取引', '21596025', '52016156', ?3 || 'T02:00:00Z')",
        params![id, company, created],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO ops_cs_engagements (engagement_id, deal_id, received_at, received_date, status)
         VALUES (?1 + 100, ?1, ?2 || 'T02:00:00Z', ?2, 'active')",
        params![id, created],
    )
    .unwrap();
    for (name, value) in [
        ("contract_type", kind),
        ("contract_start_date", term.0),
        ("contract_expiration_date", term.1),
    ] {
        conn.execute(
            "INSERT INTO ops_deal_properties (deal_id, name, value) VALUES (?1, ?2, ?3)",
            params![id, name, value],
        )
        .unwrap();
    }
}

fn stage(conn: &Connection, id: i64, stage: &str, day: &str) {
    conn.execute(
        "INSERT INTO ops_deal_stage_history (deal_id, pipeline, stage, entered_at, entered_date)
         VALUES (?1, '21596025', ?2, ?3 || 'T02:00:00Z', ?3)",
        params![id, stage, day],
    )
    .unwrap();
}

fn sync(conn: &mut Connection) -> cs_meetings::SyncMeetingsSummary {
    cs_meetings::sync_meetings(conn).unwrap()
}

/// （元の取引, 継続の取引）。
fn links(conn: &Connection) -> Vec<(i64, i64)> {
    let mut stmt = conn
        .prepare(
            "SELECT from_deal_id, to_deal_id FROM ops_deal_links
              WHERE link_type = 'renewal' ORDER BY 2, 1",
        )
        .unwrap();
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    rows.map(|r| r.unwrap()).collect()
}

/// 継続 MTG の（案件, 実施日）。
fn renewals(conn: &Connection) -> Vec<(i64, String)> {
    let mut stmt = conn
        .prepare(
            "SELECT engagement_id, held_date FROM ops_cs_meetings
              WHERE kind = 'renewal' AND held_date IS NOT NULL ORDER BY held_date, engagement_id",
        )
        .unwrap();
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    rows.map(|r| r.unwrap()).collect()
}

/// 見る日の見張りの印が付いた取引。
fn flagged(dir: &tempfile::TempDir, conn: &Connection, rule: &str, day: &str) -> Vec<String> {
    let out = dir.path().join(format!("watch-{rule}-{day}"));
    watch_export::export_watch(conn, day, None, &out).unwrap();
    std::fs::read_to_string(out.join("watch_alerts.csv"))
        .unwrap()
        .lines()
        .filter(|l| l.starts_with(&format!("{rule},")))
        .flat_map(|l| {
            l.split(',')
                .filter(|c| c.starts_with("t-d-"))
                .map(str::to_string)
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn set_expiration(conn: &Connection, id: i64, day: &str) {
    conn.execute(
        "UPDATE ops_deal_properties SET value = ?2
          WHERE deal_id = ?1 AND name = 'contract_expiration_date'",
        params![id, day],
    )
    .unwrap();
}

fn on(engagement: i64, day: &str) -> (i64, String) {
    (engagement, day.to_string())
}

/// 1. 結び付け: 同じ会社・継続契約・開始日が満了日の 30 日前〜31 日後（両端を含む）だけ。
#[test]
fn 結び付けの条件と境目() {
    let origin = ("2026-10-01", "2026-12-31");
    for (company, kind, start, linked) in [
        (1, "継続契約", "2027-01-01", true),
        (1, "継続契約", "2027-01-31", true),
        (1, "継続契約", "2027-02-01", false),
        (1, "継続契約", "2026-12-01", true),
        (1, "継続契約", "2026-11-30", false),
        (1, "再契約", "2027-01-01", false),
        (1, "新規契約", "2027-01-01", false),
        (2, "継続契約", "2027-01-01", false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = base(&dir);
        deal(&conn, 1, 1, "新規契約", "2026-09-20", origin);
        deal(&conn, 2, company, kind, "2027-01-10", (start, "2027-06-30"));
        sync(&mut conn);
        let want = if linked { vec![(1, 2)] } else { vec![] };
        assert_eq!(links(&conn), want, "{company} {kind} {start}");
        sync(&mut conn);
        assert_eq!(links(&conn), want);
    }
}

/// 2. 契約が並ぶとき: 1 対 1 で付け、その他の契約は後に回す。余った継続は近い元に重ねる。
#[test]
fn 並んだ契約は1対1で結び付ける() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = base(&dir);
    let origin = ("2026-10-01", "2026-12-31");
    let next = ("2027-01-01", "2027-03-31");
    deal(&conn, 1, 1, "CS - その他", "2026-09-20", origin);
    deal(&conn, 2, 1, "新規契約", "2026-09-20", origin);
    deal(&conn, 3, 1, "新規契約", "2026-09-20", origin);
    deal(&conn, 4, 1, "継続契約", "2026-12-20", next);
    sync(&mut conn);
    assert_eq!(links(&conn), vec![(2, 4)]);
    deal(&conn, 5, 1, "継続契約", "2026-12-20", next);
    sync(&mut conn);
    assert_eq!(links(&conn), vec![(2, 4), (3, 5)]);
    deal(&conn, 6, 1, "継続契約", "2026-12-20", next);
    deal(&conn, 7, 1, "継続契約", "2026-12-20", next);
    sync(&mut conn);
    assert_eq!(links(&conn), vec![(2, 4), (3, 5), (1, 6), (2, 7)]);
}

/// 3. 満了後に作った取引のヨミは、作成日までなら元の契約の継続 MTG。後のヨミは継続の取引のもの。
#[test]
fn 作成日までのヨミは元の契約に数える() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = base(&dir);
    deal(
        &conn,
        1,
        1,
        "新規契約",
        "2026-09-20",
        ("2026-10-01", "2026-12-31"),
    );
    deal(
        &conn,
        2,
        1,
        "継続契約",
        "2027-01-12",
        ("2027-01-01", "2027-03-31"),
    );
    stage(&conn, 2, T_YOMI, "2027-01-12");
    stage(&conn, 2, KEIZOKU_ZUMI, "2027-01-13");
    stage(&conn, 2, B_YOMI, "2027-02-20");
    sync(&mut conn);
    let want = vec![on(101, "2027-01-12"), on(102, "2027-02-20")];
    assert_eq!(renewals(&conn), want);
    assert_eq!(sync(&mut conn), Default::default());
    assert_eq!(renewals(&conn), want);
}

/// 4. 元の契約と継続の取引の両方に記録があっても 1 件（元が継続済で閉じたあとの記録でも同じ回）。
///    満了の 60 日前より前に閉じた回とは分ける。
#[test]
fn 両方に記録があっても二重に数えない() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = base(&dir);
    deal(
        &conn,
        1,
        1,
        "新規契約",
        "2026-01-01",
        ("2026-01-10", "2026-12-31"),
    );
    deal(
        &conn,
        2,
        1,
        "継続契約",
        "2027-01-12",
        ("2027-01-01", "2027-03-31"),
    );
    stage(&conn, 1, T_YOMI, "2026-03-01");
    stage(&conn, 1, KEIZOKU_ZUMI, "2026-03-05");
    stage(&conn, 1, T_YOMI, "2026-12-01");
    stage(&conn, 1, KEIZOKU_ZUMI, "2026-12-25");
    stage(&conn, 2, B_YOMI, "2027-01-12");
    sync(&mut conn);
    assert_eq!(
        renewals(&conn),
        vec![on(101, "2026-03-01"), on(101, "2026-12-01")]
    );
    assert_eq!(cs_meetings::renewal_duplicates(&conn).unwrap(), 0);
}

/// 5. 前の数え方で継続の取引に付いた行は、準備・宿題ごと移す（ID は同じ）。結び付けが無くなれば戻す。
#[test]
fn 既にある行は準備と宿題ごと移して戻せる() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = base(&dir);
    deal(
        &conn,
        2,
        1,
        "継続契約",
        "2027-01-12",
        ("2027-01-01", "2027-03-31"),
    );
    stage(&conn, 2, T_YOMI, "2027-01-12");
    sync(&mut conn);
    let id: i64 = conn
        .query_row("SELECT cs_meeting_id FROM ops_cs_meetings", [], |r| {
            r.get(0)
        })
        .unwrap();
    cs_meetings::create_followup(&mut conn, id, "us", "宿題", "", None, "t-f-1", NOW).unwrap();
    let prep: String = conn
        .query_row("SELECT kind FROM ops_cs_prep_kinds LIMIT 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    cs_meetings::upsert_prep(
        &mut conn,
        102,
        Some(id),
        &prep,
        "ready",
        "none",
        None,
        "m-1",
        NOW,
    )
    .unwrap();
    let owners = |conn: &Connection| -> (i64, i64, i64) {
        conn.query_row(
            "SELECT m.engagement_id, f.engagement_id, p.engagement_id FROM ops_cs_meetings m
               JOIN ops_cs_followup_tasks f USING (cs_meeting_id)
               JOIN ops_cs_prep_items p USING (cs_meeting_id) WHERE cs_meeting_id = ?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
    };
    assert_eq!(owners(&conn), (102, 102, 102));
    deal(
        &conn,
        1,
        1,
        "新規契約",
        "2026-09-20",
        ("2026-10-01", "2026-12-31"),
    );
    sync(&mut conn);
    assert_eq!(owners(&conn), (101, 101, 101));
    conn.execute(
        "UPDATE ops_deal_properties SET value = '2026-06-30'
          WHERE deal_id = 1 AND name = 'contract_expiration_date'",
        [],
    )
    .unwrap();
    sync(&mut conn);
    assert_eq!(owners(&conn), (102, 102, 102));
    assert_eq!(renewals(&conn).len(), 1);
}

/// 6. 継続の取引に人が入れた予定は、元の契約に移して実施にする（別の行を作らない）。
#[test]
fn 継続の取引の予定も元の契約の実施になる() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = base(&dir);
    deal(
        &conn,
        1,
        1,
        "新規契約",
        "2026-09-20",
        ("2026-10-01", "2026-12-31"),
    );
    deal(
        &conn,
        2,
        1,
        "継続契約",
        "2027-01-12",
        ("2027-01-01", "2027-03-31"),
    );
    cs_meetings::add_meeting(
        &mut conn,
        102,
        "renewal",
        None,
        "2027-01-12T01:00:00Z",
        "t-p-1",
    )
    .unwrap();
    stage(&conn, 2, T_YOMI, "2027-01-12");
    let summary = sync(&mut conn);
    assert_eq!((summary.created, summary.filled), (0, 1));
    assert_eq!(renewals(&conn), vec![on(101, "2027-01-12")]);
}

/// 7. R12: 継続の取引が作られた日から、元の契約の印が外れる。種別が違えば外れない。
#[test]
fn r12_別の取引で継続した契約は印から外れる() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = base(&dir);
    let origin = ("2026-12-01", "2027-03-01");
    deal(&conn, 1, 1, "新規契約", "2026-11-20", origin);
    deal(
        &conn,
        2,
        1,
        "継続契約",
        "2027-02-10",
        ("2027-03-02", "2027-08-31"),
    );
    deal(&conn, 3, 2, "新規契約", "2026-11-20", origin);
    deal(
        &conn,
        4,
        2,
        "新規契約",
        "2027-02-10",
        ("2027-03-02", "2027-08-31"),
    );
    sync(&mut conn);
    assert_eq!(
        flagged(&dir, &conn, "R12", "2027-02-09"),
        vec!["t-d-1", "t-d-3"]
    );
    assert_eq!(flagged(&dir, &conn, "R12", "2027-02-10"), vec!["t-d-3"]);
}

/// 8. 継続が 2 回続いても、同じ満了の継続 MTG は 1 件（3 か月契約で、前の回が満了の 180 日前より後に閉じている）。
#[test]
fn 継続が2回続いても同じ満了は1件() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = base(&dir);
    deal(
        &conn,
        1,
        1,
        "新規契約",
        "2026-09-20",
        ("2026-10-01", "2026-12-31"),
    );
    deal(
        &conn,
        2,
        1,
        "継続契約",
        "2027-01-12",
        ("2027-01-01", "2027-03-31"),
    );
    deal(
        &conn,
        3,
        1,
        "継続契約",
        "2027-04-05",
        ("2027-04-01", "2027-06-30"),
    );
    stage(&conn, 2, T_YOMI, "2027-01-12");
    stage(&conn, 2, KEIZOKU_ZUMI, "2027-01-13");
    stage(&conn, 2, T_YOMI, "2027-02-20");
    stage(&conn, 2, KEIZOKU_ZUMI, "2027-03-25");
    stage(&conn, 3, T_YOMI, "2027-04-05");
    sync(&mut conn);
    let want = vec![on(101, "2027-01-12"), on(102, "2027-02-20")];
    assert_eq!(renewals(&conn), want);
    assert_eq!(sync(&mut conn), Default::default());
    assert_eq!(renewals(&conn), want);
}

/// 9. 同じ取引の中で一度継続したあと、次を別の取引で継続したときの記録は消えない。
///    満了の 60 日前（2026-11-01）ちょうどに閉じた回は、この満了で閉じた回とみなす。
#[test]
fn 同じ取引で継続したあとの別の取引の記録は次の回になる() {
    for (closed, separate) in [
        ("2026-09-25", true),
        ("2026-10-31", true),
        ("2026-11-01", false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = base(&dir);
        deal(
            &conn,
            1,
            1,
            "新規契約",
            "2026-06-20",
            ("2026-07-01", "2026-12-31"),
        );
        deal(
            &conn,
            2,
            1,
            "継続契約",
            "2027-01-12",
            ("2027-01-01", "2027-03-31"),
        );
        stage(&conn, 1, T_YOMI, "2026-08-20");
        stage(&conn, 1, KEIZOKU_ZUMI, closed);
        stage(&conn, 2, T_YOMI, "2027-01-12");
        sync(&mut conn);
        let mut want = vec![on(101, "2026-08-20")];
        if separate {
            want.push(on(101, "2027-01-12"));
        }
        assert_eq!(renewals(&conn), want, "{closed}");
    }
}

/// 10. 解約済で閉じた元の契約も、継続済と同じく同じ回にまとめる。
#[test]
fn 解約済で閉じた契約も同じ回にまとめる() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = base(&dir);
    deal(
        &conn,
        1,
        1,
        "新規契約",
        "2026-09-20",
        ("2026-10-01", "2026-12-31"),
    );
    deal(
        &conn,
        2,
        1,
        "継続契約",
        "2027-01-12",
        ("2027-01-01", "2027-03-31"),
    );
    stage(&conn, 1, T_YOMI, "2026-11-10");
    stage(&conn, 1, KAIYAKU_ZUMI, "2026-11-20");
    stage(&conn, 2, T_YOMI, "2027-01-12");
    sync(&mut conn);
    assert_eq!(renewals(&conn), vec![on(101, "2026-11-10")]);
}

/// 11. R8: 元の契約に移した記録・まとめて残らなかった記録があれば、継続の取引に印を付けない。
#[test]
fn r8_元の契約に移した記録も見る() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = base(&dir);
    deal(
        &conn,
        1,
        1,
        "新規契約",
        "2026-09-20",
        ("2026-10-01", "2026-12-31"),
    );
    deal(
        &conn,
        2,
        1,
        "継続契約",
        "2026-12-20",
        ("2027-01-01", "2027-03-31"),
    );
    assert_eq!(flagged(&dir, &conn, "R8", "2027-01-19"), vec!["t-d-2"]);
    stage(&conn, 2, T_YOMI, "2026-12-21");
    sync(&mut conn);
    assert_eq!(renewals(&conn), vec![on(101, "2026-12-21")]);
    assert!(flagged(&dir, &conn, "R8", "2027-01-20").is_empty());
    stage(&conn, 1, T_YOMI, "2026-12-01");
    sync(&mut conn);
    assert_eq!(renewals(&conn), vec![on(101, "2026-12-01")]);
    assert!(flagged(&dir, &conn, "R8", "2027-01-21").is_empty());
}

/// 12. 継続の取引に付いた録画は、元の契約に移した MTG に結ぶ。元の契約の別の MTG には結ばない。
#[test]
fn 継続の取引の録画を移したmtgに結ぶ() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = base(&dir);
    deal(
        &conn,
        1,
        1,
        "新規契約",
        "2026-09-20",
        ("2026-10-01", "2026-12-31"),
    );
    deal(
        &conn,
        2,
        1,
        "継続契約",
        "2027-01-12",
        ("2027-01-01", "2027-03-31"),
    );
    stage(&conn, 2, T_YOMI, "2027-01-12");
    stage(&conn, 1, "52016155", "2027-01-12");
    conn.execute_batch(
        "INSERT INTO ops_cs_meetings (cs_meeting_id, engagement_id, kind, held_at, held_date, source, source_key)
           VALUES (900, 101, 'other', '2027-01-12T01:55:00Z', '2027-01-12', 'manual', 't-p-9');
         INSERT INTO ops_meeting_recordings (recording_id, zoom_meeting_uuid, zoom_meeting_id, start_at,
             start_date, participants_status)
           VALUES (1, 't-u-1', 't-z-1', '2027-01-12T01:50:00Z', '2027-01-12', 'not_fetched');
         INSERT INTO ops_meeting_segments (segment_id, recording_id, seq) VALUES (1, 1, 1);
         INSERT INTO ops_segment_links (segment_id, deal_id, status, reason_code, method, rule, decided_by, decided_at)
           VALUES (1, 2, 'linked', 'manual', 'manual', 'manual', 'm-1', '2027-01-13T00:00:00Z');",
    )
    .unwrap();
    sync(&mut conn);
    link::link_segments(&mut conn, "2027-01-13T00:00:00Z").unwrap();
    let engaged: Vec<(i64, String)> = conn
        .prepare(
            "SELECT m.engagement_id, m.kind FROM ops_cs_meeting_segments s
               JOIN ops_cs_meetings m USING (cs_meeting_id)",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(engaged, vec![(101, "renewal".to_string())]);
}

/// 13. 次の満了に向けた予定・実施は、元の契約に持っていかない（結び付けが後からできても同じ）。
#[test]
fn 作成日より後の予定は移さない() {
    for link_later in [false, true] {
        for held in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut conn = base(&dir);
            deal(
                &conn,
                1,
                1,
                "新規契約",
                "2026-09-20",
                ("2026-10-01", "2026-12-31"),
            );
            deal(
                &conn,
                2,
                1,
                "継続契約",
                "2027-01-12",
                ("2027-01-01", "2027-03-31"),
            );
            let id = cs_meetings::add_meeting(
                &mut conn,
                102,
                "renewal",
                None,
                "2027-03-01T01:00:00Z",
                "t-p-1",
            )
            .unwrap();
            if held {
                cs_meetings::mark_meeting_held(
                    &mut conn,
                    id,
                    "2027-03-01T01:00:00Z",
                    "m-1",
                    "2027-03-02T00:00:00Z",
                )
                .unwrap();
            }
            stage(&conn, 2, T_YOMI, "2027-01-12");
            if link_later {
                set_expiration(&conn, 1, "2026-06-30");
                sync(&mut conn);
                set_expiration(&conn, 1, "2026-12-31");
            }
            sync(&mut conn);
            let mut want = vec![on(101, "2027-01-12")];
            if held {
                want.push(on(102, "2027-03-01"));
            }
            assert_eq!(renewals(&conn), want, "{link_later} {held}");
            assert_eq!(sync(&mut conn), Default::default());
            // 次の満了に向けた記録が来たら、その予定・実施に結び付く。
            stage(&conn, 2, KEIZOKU_ZUMI, "2027-01-13");
            stage(&conn, 2, T_YOMI, "2027-03-01");
            sync(&mut conn);
            assert_eq!(
                renewals(&conn),
                vec![on(101, "2027-01-12"), on(102, "2027-03-01")]
            );
            let owner: i64 = conn
                .query_row(
                    "SELECT engagement_id FROM ops_cs_meetings WHERE cs_meeting_id = ?1",
                    params![id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(owner, 102);
        }
    }
}

/// 14. 受け渡しから来た結び付けは、先に作った結び付けを置き換え、元の契約を 1 対 1 の使用済みにする。
#[test]
fn 受け渡しの結び付けを優先する() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = base(&dir);
    let origin = ("2026-10-01", "2026-12-31");
    let next = ("2027-01-01", "2027-03-31");
    deal(&conn, 1, 1, "新規契約", "2026-09-20", origin);
    deal(&conn, 2, 1, "新規契約", "2026-09-20", origin);
    deal(&conn, 3, 1, "継続契約", "2026-12-20", next);
    deal(&conn, 4, 1, "継続契約", "2026-12-20", next);
    sync(&mut conn);
    assert_eq!(links(&conn), vec![(1, 3), (2, 4)]);
    let file = dir.path().join("links.jsonl");
    // 1 → 3 は先に作った組と同じ。元 1 は使用済みになるので、4 は元 2 に付く。
    std::fs::write(
        &file,
        r#"{"source":"hubspot","object_type":"deal_link","external_id":"t-d-1:t-d-3:renewal","data":{"from_deal_id":"t-d-1","to_deal_id":"t-d-3","link_type":"renewal"}}"#,
    )
    .unwrap();
    ingest::ingest_file(&mut conn, &file, NOW).unwrap();
    let source: String = conn
        .query_row(
            "SELECT source FROM ops_deal_links WHERE from_deal_id = 1 AND to_deal_id = 3",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(source, "hubspot");
    sync(&mut conn);
    assert_eq!(links(&conn), vec![(1, 3), (2, 4)]);
    // 満了日が変わっても、受け渡しの結び付けは残る。
    set_expiration(&conn, 1, "2026-06-30");
    sync(&mut conn);
    assert_eq!(links(&conn), vec![(1, 3), (2, 4)]);
}

/// 15. 近い順に取ると余る継続の取引も、付け替えれば 1 対 1 になるなら重ねない。
#[test]
fn 付け替えて1対1にできるなら重ねない() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = base(&dir);
    deal(
        &conn,
        1,
        1,
        "新規契約",
        "2026-09-01",
        ("2026-10-01", "2026-12-31"),
    );
    deal(
        &conn,
        2,
        1,
        "新規契約",
        "2026-09-01",
        ("2026-09-10", "2026-12-10"),
    );
    deal(
        &conn,
        3,
        1,
        "継続契約",
        "2026-12-20",
        ("2027-01-01", "2027-03-31"),
    );
    deal(
        &conn,
        4,
        1,
        "継続契約",
        "2027-01-10",
        ("2027-01-20", "2027-04-19"),
    );
    sync(&mut conn);
    assert_eq!(links(&conn), vec![(2, 3), (1, 4)]);
}

/// 継続 MTG の行（ID・案件・実施日）。
fn rows(conn: &Connection) -> Vec<(i64, i64, Option<String>)> {
    let mut stmt = conn
        .prepare(
            "SELECT cs_meeting_id, engagement_id, held_date FROM ops_cs_meetings
              WHERE kind = 'renewal' ORDER BY cs_meeting_id",
        )
        .unwrap();
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap();
    rows.map(|r| r.unwrap()).collect()
}

/// 流して、もう一度流しても行が変わらないことを確かめる。
fn sync_twice(conn: &mut Connection) -> Vec<(i64, i64, Option<String>)> {
    sync(conn);
    let first = rows(conn);
    assert_eq!(sync(conn), Default::default());
    assert_eq!(rows(conn), first);
    first
}

fn minutes(conn: &mut Connection, id: i64) {
    cs_meetings::save_minutes_draft(conn, id, "要約", "", "", "m-1", NOW).unwrap();
    cs_meetings::confirm_minutes(conn, id, "m-1", NOW).unwrap();
}

fn plan(conn: &mut Connection, engagement: i64, at: &str) -> i64 {
    let key = format!("t-p-{engagement}-{at}");
    cs_meetings::add_meeting(conn, engagement, "renewal", None, at, &key).unwrap()
}

/// 元の契約（1）と継続の取引（2）。継続の取引に作成日（1/12）のヨミがある。
fn pair(dir: &tempfile::TempDir) -> Connection {
    let conn = base(dir);
    deal(
        &conn,
        1,
        1,
        "新規契約",
        "2026-09-20",
        ("2026-10-01", "2026-12-31"),
    );
    deal(
        &conn,
        2,
        1,
        "継続契約",
        "2027-01-12",
        ("2027-01-01", "2027-03-31"),
    );
    stage(&conn, 2, T_YOMI, "2027-01-12");
    conn
}

const UNLINKED: &str = "2026-06-30";
const LINKED: &str = "2026-12-31";

/// 16. 短い契約（前の回を閉じた日が満了の 60 日前以降）でも、同じ満了の継続 MTG は 1 件。
#[test]
fn 短い契約の継続が続いても二重に数えない() {
    for (expiration, next) in [
        ("2027-01-31", "2027-02-01"),
        ("2027-02-28", "2027-03-01"),
        ("2027-03-13", "2027-03-14"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = pair(&dir);
        set_expiration(&conn, 2, expiration);
        deal(&conn, 3, 1, "継続契約", "2027-03-15", (next, "2027-06-30"));
        stage(&conn, 2, KEIZOKU_ZUMI, "2027-01-13");
        stage(&conn, 2, T_YOMI, "2027-01-20");
        stage(&conn, 2, KEIZOKU_ZUMI, "2027-01-29");
        stage(&conn, 3, T_YOMI, "2027-03-15");
        sync_twice(&mut conn);
        assert_eq!(links(&conn), vec![(1, 2), (2, 3)]);
        assert_eq!(
            renewals(&conn),
            vec![on(101, "2027-01-12"), on(102, "2027-01-20")],
            "{expiration}"
        );
    }
}

/// 17. 結び付けが消えても、元の契約に人が入れた実施・予定は動かず、継続の取引の記録だけが戻る。
#[test]
fn 結び付けが消えても元の契約の人の行は動かない() {
    for held in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = pair(&dir);
        let id = plan(&mut conn, 101, "2026-12-10T01:00:00Z");
        if held {
            cs_meetings::mark_meeting_held(&mut conn, id, "2026-12-10T01:00:00Z", "m-1", NOW)
                .unwrap();
        }
        let day = |text: &str| Some(text.to_string());
        let linked = vec![(id, 101, day(if held { "2026-12-10" } else { "2027-01-12" }))];
        assert_eq!(sync_twice(&mut conn), linked);

        set_expiration(&conn, 1, UNLINKED);
        let apart = sync_twice(&mut conn);
        assert_eq!(apart.len(), 2, "{held}");
        assert_eq!(apart[0], (id, 101, held.then(|| "2026-12-10".to_string())));
        assert_eq!((apart[1].1, &apart[1].2), (102, &day("2027-01-12")));
        // もう一度結び付いても 1 件に戻る。
        set_expiration(&conn, 1, LINKED);
        assert_eq!(sync_twice(&mut conn), linked);
    }
}

/// 18. 継続の取引に人が入れた行は、結び付けで元の契約へ移り、消えれば継続の取引へ戻る。
#[test]
fn 継続の取引の人の行は移して戻せる() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = pair(&dir);
    let id = plan(&mut conn, 102, "2027-01-12T01:00:00Z");
    let day = Some("2027-01-12".to_string());
    assert_eq!(sync_twice(&mut conn), vec![(id, 101, day.clone())]);
    // 元の契約の早い記録が後から届いても、人の行は付け替えず 1 件のまま。
    stage(&conn, 1, T_YOMI, "2026-12-05");
    assert_eq!(sync_twice(&mut conn), vec![(id, 101, day.clone())]);
    set_expiration(&conn, 1, UNLINKED);
    sync_twice(&mut conn);
    assert_eq!(
        renewals(&conn),
        vec![on(101, "2026-12-05"), on(102, "2027-01-12")]
    );
    assert_eq!(rows(&conn)[0], (id, 102, day));
}

/// 19. 議事のある MTG は、予定日が期限より後でも実施前に戻さない（実施日で決める）。結び付けが消えても同じ。
#[test]
fn 議事のあるmtgは実施前に戻さない() {
    let day = Some("2027-01-12".to_string());
    // 継続の取引の予定（1/14）。
    let dir = tempfile::tempdir().unwrap();
    let mut conn = pair(&dir);
    set_expiration(&conn, 1, UNLINKED);
    let id = plan(&mut conn, 102, "2027-01-14T01:00:00Z");
    sync(&mut conn);
    minutes(&mut conn, id);
    set_expiration(&conn, 1, LINKED);
    assert_eq!(sync_twice(&mut conn), vec![(id, 101, day.clone())]);
    set_expiration(&conn, 1, UNLINKED);
    assert_eq!(sync_twice(&mut conn), vec![(id, 102, day.clone())]);

    // 元の契約の予定に継続の取引の記録が結び付いたもの。結び付けが消えても元の契約に実施のまま残る。
    let dir = tempfile::tempdir().unwrap();
    let mut conn = pair(&dir);
    let id = plan(&mut conn, 101, "2026-12-10T01:00:00Z");
    sync(&mut conn);
    minutes(&mut conn, id);
    set_expiration(&conn, 1, UNLINKED);
    assert_eq!(sync_twice(&mut conn), vec![(id, 101, day.clone())]);
    set_expiration(&conn, 1, LINKED);
    assert_eq!(sync_twice(&mut conn), vec![(id, 101, day)]);
}

/// 20. 議事のある行は、別の取引の早い記録が後から届いても付け替えない（結び付けが消えても議事は元の案件に残る）。
#[test]
fn 議事のある行は別の取引の記録に付け替えない() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = base(&dir);
    deal(
        &conn,
        1,
        1,
        "新規契約",
        "2026-09-20",
        ("2026-10-01", "2026-12-31"),
    );
    deal(
        &conn,
        2,
        1,
        "継続契約",
        "2026-12-20",
        ("2027-01-01", "2027-03-31"),
    );
    stage(&conn, 1, T_YOMI, "2026-12-28");
    sync(&mut conn);
    let id = rows(&conn)[0].0;
    minutes(&mut conn, id);
    stage(&conn, 2, T_YOMI, "2026-12-21");
    let day = Some("2026-12-28".to_string());
    assert_eq!(sync_twice(&mut conn), vec![(id, 101, day.clone())]);
    set_expiration(&conn, 1, UNLINKED);
    let apart = sync_twice(&mut conn);
    assert_eq!(apart[0], (id, 101, day));
    assert_eq!(apart[1].1, 102);
}
