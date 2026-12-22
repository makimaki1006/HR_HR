//! RL45 のテスト（満了のあとに別の取引として作った継続を、元の契約の継続として数える）。値はすべて架空。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL45-renewal-carry-over.md`

use super::{cs_meetings, db, watch_export};
use rusqlite::{params, Connection};

const T_YOMI: &str = "1216616080";
const B_YOMI: &str = "1216616083";
const KEIZOKU_ZUMI: &str = "66848546";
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
///    180 日より前に閉じた回とは分ける。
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
    let flagged = |day: &str| -> Vec<String> {
        let out = dir.path().join(format!("watch-{day}"));
        watch_export::export_watch(&conn, day, None, &out).unwrap();
        std::fs::read_to_string(out.join("watch_alerts.csv"))
            .unwrap()
            .lines()
            .filter(|l| l.starts_with("R12,"))
            .flat_map(|l| {
                l.split(',')
                    .filter(|c| c.starts_with("t-d-"))
                    .map(str::to_string)
            })
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    };
    assert_eq!(flagged("2027-02-09"), vec!["t-d-1", "t-d-3"]);
    assert_eq!(flagged("2027-02-10"), vec!["t-d-3"]);
}
