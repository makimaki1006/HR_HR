//! RL07 のテスト（録画と取引の結び付け）。
//!
//! `migrate` → `load_sample` → `sample_rl07.sql` → `link_segments`（`now = 2027-01-16T00:00:00Z`）。
//! サンプルの部屋の番号はすべて同じ `sample-room-1`（同じミーティング ID を 3 つの取引に案内している）。
//! 期待値は仕様書の表（#577 の `link_one` の決まりで計算した値）。値はすべて架空。

use super::link::{self, LinkStatus, LinkSummary};
use super::{cli, db, link_export};
use crate::deal_note::link::Cand;
use rusqlite::{params, Connection};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const NOW: &str = "2027-01-16T00:00:00Z";

/// `(区切り, status, deal_id, reason_code, 候補)`。
type Row = (i64, String, Option<i64>, String, String);

fn sample_conn() -> Connection {
    let mut conn = db::open_in_memory().unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    db::load_sample(&mut conn).unwrap();
    link::load_sample_rl07(&mut conn).unwrap();
    conn
}

fn linked_conn() -> Connection {
    let mut conn = sample_conn();
    link::link_segments(&mut conn, NOW).unwrap();
    conn
}

/// 区切りごとの結び付け（候補は小さい順に `,` でつなぐ）。
fn rows(conn: &Connection) -> Vec<Row> {
    let mut stmt = conn
        .prepare(
            "SELECT l.segment_id, l.status, l.deal_id, l.reason_code,
                    COALESCE((SELECT group_concat(deal_id, ',') FROM
                       (SELECT deal_id FROM ops_segment_link_candidates c
                         WHERE c.segment_id = l.segment_id ORDER BY deal_id)), '')
               FROM ops_segment_links l ORDER BY l.segment_id",
        )
        .unwrap();
    stmt.query_map([], |row| {
        Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
        ))
    })
    .unwrap()
    .collect::<rusqlite::Result<Vec<_>>>()
    .unwrap()
}

fn row(segment: i64, status: &str, deal: Option<i64>, reason: &str, cands: &str) -> Row {
    (
        segment,
        status.to_string(),
        deal,
        reason.to_string(),
        cands.to_string(),
    )
}

fn expected() -> Vec<Row> {
    vec![
        row(1, "linked", Some(1), "company", ""),
        row(2, "linked", Some(2), "schedule", ""),
        row(
            3,
            "pending",
            None,
            "company_without_same_day_invitation",
            "3",
        ),
        row(4, "pending", None, "participants_not_fetched", "1,2,3"),
        row(5, "internal_only", None, "internal_only", ""),
        row(6, "pending", None, "company_schedule_conflict", "1,2"),
        row(7, "pending", None, "same_day_duplicate", "1"),
        row(8, "pending", None, "no_decisive_clue", "1,2,3"),
        row(9, "linked", Some(1), "schedule", ""),
    ]
}

/// 結び付け・候補・CS の MTG の対応の中身（冪等の確かめに使う）。
/// (結び付けの行, 候補, CS の MTG の対応)。
type Snapshot = (Vec<Vec<String>>, Vec<(i64, i64)>, Vec<(i64, i64)>);

fn snapshot(conn: &Connection) -> Snapshot {
    let links = conn
        .prepare("SELECT * FROM ops_segment_links ORDER BY segment_id")
        .unwrap()
        .query_map([], |row| {
            (0..8)
                .map(|i| {
                    row.get::<_, rusqlite::types::Value>(i)
                        .map(|v| format!("{v:?}"))
                })
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    let pairs = |sql: &str| {
        conn.prepare(sql)
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<Vec<(i64, i64)>>>()
            .unwrap()
    };
    (
        links,
        pairs("SELECT segment_id, deal_id FROM ops_segment_link_candidates ORDER BY 1, 2"),
        pairs("SELECT segment_id, cs_meeting_id FROM ops_cs_meeting_segments ORDER BY 1"),
    )
}

// ---------------------------------------------------------------------
// 判定
// ---------------------------------------------------------------------

#[test]
fn link_segments_matches_the_table() {
    let mut conn = sample_conn();
    let summary = link::link_segments(&mut conn, NOW).unwrap();
    assert_eq!(
        summary,
        LinkSummary {
            linked: 3,
            pending: 5,
            internal_only: 1,
            cs_meeting_ambiguous: 0,
        }
    );
    assert_eq!(rows(&conn), expected());

    // 自動の行の書き方。
    let (method, rule, by, at): (String, String, String, String) = conn
        .query_row(
            "SELECT method, rule, decided_by, decided_at FROM ops_segment_links WHERE segment_id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        (method.as_str(), rule.as_str(), by.as_str(), at.as_str()),
        ("auto", "link:v1", "auto:link:v1", NOW)
    );
    // CS の MTG は、区切り 3 が保留なので対応しない。
    assert_eq!(snapshot(&conn).2, vec![]);
}

#[test]
fn queue_and_rate_views() {
    let conn = linked_conn();
    let cands: Option<String> = conn
        .query_row(
            "SELECT candidate_deal_ids FROM ops_v_segment_link_queue WHERE segment_id = 4",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(cands.as_deref(), Some("1,2,3"));
    let queued: i64 = conn
        .query_row("SELECT COUNT(*) FROM ops_v_segment_link_queue", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(queued, 5);

    let rate: (i64, i64, i64, i64) = conn
        .query_row(
            "SELECT segments, linked, pending, internal_only FROM ops_v_recording_link_rate
              WHERE day = '2027-01-12' AND host_member_id = 'm-002'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(rate, (3, 1, 2, 0));
}

#[test]
fn check_table_maps_all_fourteen() {
    let table = [
        ("社名で特定", LinkStatus::Linked, "company"),
        ("社名と予定で特定", LinkStatus::Linked, "company_schedule"),
        ("予定と宛名で特定", LinkStatus::Linked, "schedule_recipient"),
        ("予定で特定", LinkStatus::Linked, "schedule"),
        ("同日と宛名で特定", LinkStatus::Linked, "same_day_recipient"),
        ("会議IDが表に無い", LinkStatus::Pending, "no_invitation"),
        (
            "社名と予定が別の取引",
            LinkStatus::Pending,
            "company_schedule_conflict",
        ),
        ("社名が複数", LinkStatus::Pending, "company_multiple"),
        (
            "同じ社名の取引が複数",
            LinkStatus::Pending,
            "same_company_multiple",
        ),
        (
            "社名が候補に無い",
            LinkStatus::Pending,
            "company_not_in_candidates",
        ),
        (
            "予定と宛名が別の取引",
            LinkStatus::Pending,
            "schedule_recipient_conflict",
        ),
        (
            "同じ時刻の候補が複数",
            LinkStatus::Pending,
            "schedule_multiple",
        ),
        ("決め手が無い", LinkStatus::Pending, "no_decisive_clue"),
        (
            "同じ取引に別の録画",
            LinkStatus::Pending,
            "same_day_duplicate",
        ),
    ];
    for (text, status, reason) in table {
        assert_eq!(link::map_check(text).unwrap(), (status, reason), "{text}");
    }
    assert!(link::map_check("新しい理由").is_err());
}

#[test]
fn link_one_inputs_for_segment_1_and_9() {
    use super::link::{
        build_cand, choose_occurrence, input_parts, latest_per_occurrence, DealInfo, InputParts,
        Invitation, Participant,
    };
    let conn = sample_conn();
    let invitations: Vec<Invitation> = conn
        .prepare(
            "SELECT invitation_id, deal_id, occurrence_key, scheduled_at, scheduled_date,
                    recipient_names, sent_at, source_updated_at
               FROM ops_meeting_invitations ORDER BY invitation_id",
        )
        .unwrap()
        .query_map([], |r| {
            Ok(Invitation {
                invitation_id: r.get(0)?,
                deal_id: r.get(1)?,
                occurrence_key: r.get(2)?,
                scheduled_at: r.get(3)?,
                scheduled_date: r.get(4)?,
                recipient_names: r.get(5)?,
                sent_at: r.get(6)?,
                source_updated_at: r.get(7)?,
                time_known: true,
            })
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    let latest = latest_per_occurrence(&invitations);
    // 取引 3 の回は案内 4 だけ（同じ回の古い案内 3 は使わない）。
    let ids: BTreeSet<i64> = latest.iter().map(|i| i.invitation_id).collect();
    assert_eq!(ids, BTreeSet::from([1, 2, 4, 5, 6]));

    let deal1: Vec<&Invitation> = latest.iter().copied().filter(|i| i.deal_id == 1).collect();
    let info = DealInfo {
        name: "株式会社サンプル物流_本社".into(),
        pipeline: "21724969".into(),
        stage: "52035887".into(),
    };
    // 区切り 1（録画 1、2027-01-12T01:00:00Z）。
    let occ = choose_occurrence(&deal1, "2027-01-12T01:00:00Z", "2027-01-12")
        .unwrap()
        .unwrap();
    let cand: Cand = build_cand(1, &info, occ).unwrap();
    assert_eq!(
        (
            cand.deal_id.as_str(),
            cand.meeting_date.as_str(),
            cand.jikan.as_str()
        ),
        ("1", "2027-01-12", "10:05")
    );
    assert!(cand.mail_persons.is_empty());
    // 区切り 9（録画 9、2027-01-08T01:05:00Z）には前の回。
    let occ = choose_occurrence(&deal1, "2027-01-08T01:05:00Z", "2027-01-08")
        .unwrap()
        .unwrap();
    let cand = build_cand(1, &info, occ).unwrap();
    assert_eq!(
        (cand.meeting_date.as_str(), cand.jikan.as_str()),
        ("2027-01-08", "10:10")
    );

    // 区切り 1 の LinkInput（録画 1 の行と参加者から作る）。
    let (room, topic, start_at, status): (String, Option<String>, String, String) = conn
        .query_row(
            "SELECT zoom_meeting_id, topic, start_at, participants_status
               FROM ops_meeting_recordings WHERE recording_id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    let people: Vec<Participant> = conn
        .prepare("SELECT display_name, is_internal FROM ops_meeting_participants WHERE recording_id = 1 ORDER BY seq")
        .unwrap()
        .query_map([], |r| {
            Ok(Participant {
                display_name: r.get(0)?,
                is_internal: r.get::<_, i64>(1)? == 1,
            })
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    let parts = input_parts(
        &room,
        topic.as_deref(),
        &start_at,
        status == "fetched",
        &people,
    )
    .unwrap();
    assert_eq!(
        parts,
        InputParts {
            meeting_id: "sample-room-1".into(),
            start_jst: "2027-01-12T10:00".into(),
            topic: "サンプル物流様 打ち合わせ".into(),
            guest_names: vec!["ゲスト".into()],
        }
    );
    // 参加者を取れていないときは社外の名前を渡さない。
    let parts = input_parts(&room, None, &start_at, false, &people).unwrap();
    assert!(parts.guest_names.is_empty());
    assert_eq!(parts.topic, "");
}

#[test]
fn recipient_names_are_split_for_cand() {
    use super::link::{build_cand, DealInfo, Invitation};
    let inv = Invitation {
        invitation_id: 1,
        deal_id: 1,
        occurrence_key: "k".into(),
        scheduled_at: "2027-01-12T01:05:00Z".into(),
        scheduled_date: "2027-01-12".into(),
        recipient_names: Some("サンプル太郎様、 サンプル花子様".into()),
        sent_at: None,
        source_updated_at: None,
        time_known: true,
    };
    let info = DealInfo {
        name: "x".into(),
        pipeline: "p".into(),
        stage: "s".into(),
    };
    let cand = build_cand(1, &info, &inv).unwrap();
    assert_eq!(cand.mail_persons, vec!["サンプル太郎様", "サンプル花子様"]);
}

#[test]
fn parse_candidates_reads_ids_and_rejects_unknown() {
    let cand = |id: &str, name: &str| Cand {
        deal_id: id.into(),
        dealname: name.into(),
        ..Cand::default()
    };
    let pool = [
        cand("1", "取引A"),
        cand("2", "取引:B"),
        cand("3", "サンプル / 追加募集"),
        cand("4", "とても長い取引名とても長い取引名とても長い取引名"),
    ];
    assert_eq!(
        link::parse_candidates("1:取引A / 2:取引:B", &pool).unwrap(),
        BTreeSet::from([1, 2])
    );
    // 取引名に " / " が入っていても読み違えない。
    assert_eq!(
        link::parse_candidates("3:サンプル / 追加募集 / 1:取引A", &pool).unwrap(),
        BTreeSet::from([1, 3])
    );
    // 取引名は先頭 20 文字（#577 の short_list と同じ）。
    let long: String = "とても長い取引名とても長い取引名とても長い取引名"
        .chars()
        .take(20)
        .collect();
    assert_eq!(
        link::parse_candidates(&format!("4:{long}"), &pool).unwrap(),
        BTreeSet::from([4])
    );
    assert!(link::parse_candidates("", &pool).unwrap().is_empty());
    assert!(link::parse_candidates("9:知らない", &pool).is_err());
    assert!(link::parse_candidates("1:取引A / ", &pool).is_err());
}

// ---------------------------------------------------------------------
// 同じミーティング ID・回の選び方（サンプルの外の小さな形）
// ---------------------------------------------------------------------

/// 同じ部屋で同じ日に 2 つの取引の予定があり、どちらも 30 分以内なら決めない（保留）。
#[test]
fn same_room_two_deals_same_time_is_pending() {
    let mut conn = sample_conn();
    conn.execute_batch(
        "INSERT INTO ops_meeting_invitations
           (invitation_id, deal_id, zoom_meeting_id, occurrence_key, scheduled_at, scheduled_date,
            source, source_key) VALUES
           (20, 4, 'sample-room-2', 'occ-a', '2027-01-20T01:00:00Z', '2027-01-20', 'hubspot', 'x-20'),
           (21, 5, 'sample-room-2', 'occ-b', '2027-01-20T01:10:00Z', '2027-01-20', 'hubspot', 'x-21');
         INSERT INTO ops_meeting_recordings
           (recording_id, zoom_meeting_uuid, zoom_meeting_id, host_member_id, topic, start_at, start_date,
            participants_status) VALUES
           (20, 'u-20', 'sample-room-2', 'm-003', '定例', '2027-01-20T01:05:00Z', '2027-01-20', 'fetched');
         INSERT INTO ops_meeting_participants VALUES (20, 1, 'ゲスト', 0);
         INSERT INTO ops_meeting_segments (segment_id, recording_id, seq) VALUES (20, 20, 1);",
    )
    .unwrap();
    link::link_segments(&mut conn, NOW).unwrap();
    let got = rows(&conn).into_iter().find(|r| r.0 == 20).unwrap();
    assert_eq!(got, row(20, "pending", None, "schedule_multiple", "4,5"));
}

/// 案内の無い部屋は no_invitation（候補なし）。参加者を取れていなければ participants_not_fetched（設計 §5 の 4）。
#[test]
fn room_without_invitation_is_no_invitation_unless_not_fetched() {
    let mut conn = sample_conn();
    conn.execute_batch(
        "INSERT INTO ops_meeting_recordings
           (recording_id, zoom_meeting_uuid, zoom_meeting_id, host_member_id, topic, start_at, start_date,
            participants_status) VALUES
           (21, 'u-21', 'sample-room-9', 'm-002', NULL, '2027-01-20T01:05:00Z', '2027-01-20', 'fetched'),
           (22, 'u-22', 'sample-room-9', 'm-002', NULL, '2027-01-20T03:05:00Z', '2027-01-20', 'not_fetched');
         INSERT INTO ops_meeting_participants VALUES (21, 1, 'ゲスト', 0);
         INSERT INTO ops_meeting_segments (segment_id, recording_id, seq) VALUES (21, 21, 1), (22, 22, 1);",
    )
    .unwrap();
    link::link_segments(&mut conn, NOW).unwrap();
    let got: Vec<Row> = rows(&conn).into_iter().filter(|r| r.0 >= 21).collect();
    assert_eq!(
        got,
        vec![
            row(21, "pending", None, "no_invitation", ""),
            row(22, "pending", None, "participants_not_fetched", ""),
        ]
    );
}

/// 同じ回の案内が再送・日程変更されたら最新の 1 通。source_updated_at が無ければ sent_at、無ければ番号。
#[test]
fn latest_invitation_falls_back_to_sent_at_and_id() {
    use super::link::{latest_per_occurrence, Invitation};
    let inv = |id: i64, updated: Option<&str>, sent: Option<&str>| Invitation {
        invitation_id: id,
        deal_id: 1,
        occurrence_key: "occ".into(),
        scheduled_at: "2027-01-12T01:00:00Z".into(),
        scheduled_date: "2027-01-12".into(),
        recipient_names: None,
        sent_at: sent.map(String::from),
        source_updated_at: updated.map(String::from),
        time_known: true,
    };
    let a = [
        inv(1, None, Some("2027-01-03T00:00:00Z")),
        inv(2, None, Some("2027-01-02T00:00:00Z")),
    ];
    assert_eq!(latest_per_occurrence(&a)[0].invitation_id, 1);
    let b = [inv(1, None, None), inv(2, None, None)];
    assert_eq!(latest_per_occurrence(&b)[0].invitation_id, 2);
    let c = [
        inv(1, Some("2027-01-05T00:00:00Z"), None),
        inv(2, Some("2027-01-04T00:00:00Z"), None),
    ];
    assert_eq!(latest_per_occurrence(&c)[0].invitation_id, 1);
    // 値の無い案内は値のある案内より古い（番号が大きくても、並びが逆でも）。
    let d = [
        inv(1, Some("2027-01-05T00:00:00Z"), None),
        inv(2, None, None),
    ];
    assert_eq!(latest_per_occurrence(&d)[0].invitation_id, 1);
    let e = [
        inv(2, None, None),
        inv(1, None, Some("2027-01-01T00:00:00Z")),
    ];
    assert_eq!(latest_per_occurrence(&e)[0].invitation_id, 1);
}

/// 取引名に " / " が入っていても、結び付けの全体を止めない（保留の候補を正しく読む）。
#[test]
fn deal_name_with_slash_does_not_stop_linking() {
    let mut conn = sample_conn();
    conn.execute_batch(
        "UPDATE ops_deals SET name = 'サンプル / 追加募集' WHERE deal_id = 4;
         INSERT INTO ops_meeting_invitations
           (invitation_id, deal_id, zoom_meeting_id, occurrence_key, scheduled_at, scheduled_date,
            source, source_key) VALUES
           (20, 4, 'sample-room-2', 'occ-a', '2027-01-20T01:00:00Z', '2027-01-20', 'hubspot', 'x-20'),
           (21, 5, 'sample-room-2', 'occ-b', '2027-01-20T01:10:00Z', '2027-01-20', 'hubspot', 'x-21');
         INSERT INTO ops_meeting_recordings
           (recording_id, zoom_meeting_uuid, zoom_meeting_id, host_member_id, topic, start_at, start_date,
            participants_status) VALUES
           (20, 'u-20', 'sample-room-2', 'm-003', '定例', '2027-01-20T01:05:00Z', '2027-01-20', 'fetched');
         INSERT INTO ops_meeting_participants VALUES (20, 1, 'ゲスト', 0);
         INSERT INTO ops_meeting_segments (segment_id, recording_id, seq) VALUES (20, 20, 1);",
    )
    .unwrap();
    link::link_segments(&mut conn, NOW).unwrap();
    let got = rows(&conn).into_iter().find(|r| r.0 == 20).unwrap();
    assert_eq!(got, row(20, "pending", None, "schedule_multiple", "4,5"));
}

// ---------------------------------------------------------------------
// 手で決める
// ---------------------------------------------------------------------

#[test]
fn manual_link_survives_relink_and_matches_cs_meeting() {
    let mut conn = linked_conn();
    link::set_link_manual(&mut conn, 3, Some(3), "m-006", NOW).unwrap();
    link::link_segments(&mut conn, NOW).unwrap();
    let got = rows(&conn);
    assert_eq!(got[2], row(3, "linked", Some(3), "manual", ""));
    let (method, by): (String, String) = conn
        .query_row(
            "SELECT method, decided_by FROM ops_segment_links WHERE segment_id = 3",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((method.as_str(), by.as_str()), ("manual", "m-006"));
    // 区切り 3 と取引 3 の kickoff（held_at と録画の start_at が同じ）。
    assert_eq!(snapshot(&conn).2, vec![(3, 1)]);
}

#[test]
fn manual_link_on_same_day_keeps_company_link() {
    let mut conn = linked_conn();
    link::set_link_manual(&mut conn, 7, Some(1), "m-002", NOW).unwrap();
    link::set_link_manual(&mut conn, 2, Some(2), "m-002", NOW).unwrap();
    let summary = link::link_segments(&mut conn, NOW).unwrap();
    let got = rows(&conn);
    assert_eq!(got[0], row(1, "linked", Some(1), "company", ""));
    assert_eq!(got[1], row(2, "linked", Some(2), "manual", ""));
    assert_eq!(got[6], row(7, "linked", Some(1), "manual", ""));
    assert_eq!((summary.linked, summary.pending), (4, 4));
}

#[test]
fn manual_link_makes_weaker_auto_link_pending() {
    // 区切り 9（予定で取引 1、01-08）と同じ日・同じ取引に、人が別の録画を結び付ける。
    let mut conn = sample_conn();
    conn.execute_batch(
        "INSERT INTO ops_meeting_recordings
           (recording_id, zoom_meeting_uuid, zoom_meeting_id, host_member_id, topic, start_at, start_date,
            participants_status) VALUES
           (30, 'u-30', 'sample-room-3', 'm-002', NULL, '2027-01-08T06:00:00Z', '2027-01-08', 'fetched');
         INSERT INTO ops_meeting_participants VALUES (30, 1, 'ゲスト', 0);
         INSERT INTO ops_meeting_segments (segment_id, recording_id, seq) VALUES (30, 30, 1);",
    )
    .unwrap();
    link::set_link_manual(&mut conn, 30, Some(1), "m-002", NOW).unwrap();
    link::link_segments(&mut conn, NOW).unwrap();
    let got = rows(&conn);
    assert_eq!(got[8], row(9, "pending", None, "same_day_duplicate", "1"));
}

#[test]
fn manual_internal_and_errors() {
    let mut conn = linked_conn();
    link::set_link_manual(&mut conn, 8, None, "m-002", NOW).unwrap();
    link::link_segments(&mut conn, NOW).unwrap();
    assert_eq!(
        rows(&conn)[7],
        row(8, "internal_only", None, "manual_internal", "")
    );
    assert!(link::set_link_manual(&mut conn, 99, Some(1), "m-002", NOW).is_err());
    assert!(link::set_link_manual(&mut conn, 1, Some(99), "m-002", NOW).is_err());
    assert!(link::set_link_manual(&mut conn, 1, Some(1), "m-999", NOW).is_err());
    assert!(link::set_link_manual(&mut conn, 1, Some(1), "m-002", "2027-01-16").is_err());
}

// ---------------------------------------------------------------------
// CS の MTG の対応
// ---------------------------------------------------------------------

fn add_meeting(conn: &Connection, id: i64, held_at: Option<&str>) {
    let held_date = held_at.map(|_| "2027-01-09");
    conn.execute(
        "INSERT INTO ops_cs_meetings
           (cs_meeting_id, engagement_id, kind, seq, scheduled_at, held_at, held_date, source, source_key)
         VALUES (?1, 1, 'regular', NULL, NULL, ?2, ?3, 'manual', ?4)",
        params![id, held_at, held_date, format!("sample:m-{id}")],
    )
    .unwrap();
}

#[test]
fn cs_meeting_tie_is_ambiguous() {
    let mut conn = linked_conn();
    link::set_link_manual(&mut conn, 3, Some(3), "m-006", NOW).unwrap();
    add_meeting(&conn, 2, Some("2027-01-09T00:30:00Z"));
    add_meeting(&conn, 3, Some("2027-01-09T01:30:00Z"));
    link::link_segments(&mut conn, NOW).unwrap();
    assert_eq!(snapshot(&conn).2, vec![(3, 1)]);

    conn.execute(
        "UPDATE ops_cs_meetings SET held_at = NULL, held_date = NULL WHERE cs_meeting_id = 1",
        [],
    )
    .unwrap();
    let summary = link::link_segments(&mut conn, NOW).unwrap();
    assert_eq!(summary.cs_meeting_ambiguous, 1);
    assert_eq!(snapshot(&conn).2, vec![]);
}

#[test]
fn cs_meeting_window_is_two_hours_inclusive() {
    for (held_at, matched) in [
        ("2027-01-09T03:00:00Z", true),
        ("2027-01-09T03:00:01Z", false),
    ] {
        let mut conn = linked_conn();
        link::set_link_manual(&mut conn, 3, Some(3), "m-006", NOW).unwrap();
        conn.execute(
            "UPDATE ops_cs_meetings SET held_at = ?1 WHERE cs_meeting_id = 1",
            params![held_at],
        )
        .unwrap();
        link::link_segments(&mut conn, NOW).unwrap();
        let expected = if matched { vec![(3, 1)] } else { vec![] };
        assert_eq!(snapshot(&conn).2, expected, "{held_at}");
    }
}

#[test]
fn pick_nearest_rules() {
    assert_eq!(link::pick_nearest(&[]), None);
    assert_eq!(link::pick_nearest(&[(10, 1), (5, 2)]), Some(2));
    assert_eq!(link::pick_nearest(&[(5, 1), (5, 2)]), None);
}

// ---------------------------------------------------------------------
// 冪等・サンプル
// ---------------------------------------------------------------------

#[test]
fn link_segments_is_idempotent() {
    let mut conn = linked_conn();
    link::set_link_manual(&mut conn, 3, Some(3), "m-006", NOW).unwrap();
    link::link_segments(&mut conn, NOW).unwrap();
    let first = snapshot(&conn);
    link::link_segments(&mut conn, NOW).unwrap();
    assert_eq!(snapshot(&conn), first);
}

#[test]
fn load_sample_rl07_needs_members_and_runs_once() {
    let mut empty = db::open_in_memory().unwrap();
    db::migrate(&mut empty, NOW).unwrap();
    assert!(link::load_sample_rl07(&mut empty).is_err());
    let mut conn = sample_conn();
    assert!(link::load_sample_rl07(&mut conn).is_err());
    assert!(link::link_segments(&mut conn, "bad").is_err());
}

// ---------------------------------------------------------------------
// 書き出し（管理用だけ）
// ---------------------------------------------------------------------

fn read_csv(path: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(path).unwrap();
    let text = text.strip_prefix('\u{feff}').unwrap();
    text.lines().map(String::from).collect()
}

#[test]
fn export_links_writes_counts_without_names() {
    let mut conn = linked_conn();
    link::set_link_manual(&mut conn, 7, Some(1), "m-002", NOW).unwrap();
    link::link_segments(&mut conn, NOW).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("links");
    let result = link_export::export_links(&conn, "2027-01", &out).unwrap();
    assert_eq!((result.segments, result.deals), (9, 2));

    let links = read_csv(&out.join("recording_links.csv"));
    assert_eq!(
        links,
        vec![
            "deal_id,hubspot_deal_id,segments_linked,segments_manual,days,first_date,last_date",
            "1,sample-d-1,3,1,2,2027-01-08,2027-01-12",
            "2,sample-d-2,1,0,1,2027-01-13,2027-01-13",
        ]
    );
    let reasons = read_csv(&out.join("recording_link_reasons.csv"));
    assert_eq!(
        reasons[0],
        "status,reason_code,segments,segments_shared_room,label"
    );
    let pick = |code: &str| {
        reasons
            .iter()
            .find(|line| line.split(',').nth(1) == Some(code))
            .cloned()
            .unwrap()
    };
    assert!(pick("company").starts_with("linked,company,1,1,"));
    assert!(pick("manual").starts_with("linked,manual,1,1,"));
    assert!(pick("schedule").starts_with("linked,schedule,2,2,"));
    assert!(pick("no_decisive_clue").starts_with("pending,no_decisive_clue,1,1,"));
    assert!(pick("internal_only").starts_with("internal_only,internal_only,1,1,"));
    assert!(pick("not_run").starts_with("not_run,not_run,0,0,"));
    // 20 の理由の行（0 件も出す）。合計は区切りの数。
    assert_eq!(reasons.len(), 21);
    let total: i64 = reasons[1..]
        .iter()
        .map(|line| line.split(',').nth(2).unwrap().parse::<i64>().unwrap())
        .sum();
    assert_eq!(total, 9);
    // 件名・参加者名・取引名は出さない。
    let all = [links.join("\n"), reasons.join("\n")].join("\n");
    for word in ["サンプル物流", "ゲスト", "定例", "サンプルB"] {
        assert!(!all.contains(word), "{word}");
    }
    // 違う月は 0 件。出力先が空でなければエラー。
    let out2 = dir.path().join("links-02");
    assert_eq!(
        link_export::export_links(&conn, "2027-02", &out2).unwrap(),
        link_export::LinkExport {
            segments: 0,
            deals: 0
        }
    );
    assert!(link_export::export_links(&conn, "2027-01", &out).is_err());
    assert!(link_export::export_links(&conn, "2027-1", &dir.path().join("x")).is_err());
}

#[test]
fn export_links_without_run_counts_not_run() {
    let conn = sample_conn();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("links");
    link_export::export_links(&conn, "2027-01", &out).unwrap();
    let reasons = read_csv(&out.join("recording_link_reasons.csv"));
    assert!(reasons
        .iter()
        .any(|line| line.starts_with("not_run,not_run,9,9,")));
}

// ---------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------

fn run(args: &[&str]) -> (i32, String, String) {
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = cli::run(&args, NOW, &mut out, &mut err);
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

fn db_arg(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("rl07.db")
}

#[test]
fn cli_flow() {
    let dir = tempfile::tempdir().unwrap();
    let path = db_arg(&dir);
    let p = path.to_str().unwrap();
    // load-sample の前は止まる。
    assert_eq!(run(&["load-sample-rl07", "--db", p]).0, 1);
    assert_eq!(run(&["load-sample", "--db", p]).0, 0);
    assert_eq!(run(&["load-sample-rl07", "--db", p]).0, 0);
    let (code, out, _) = run(&["link-recordings", "--db", p]);
    assert_eq!(
        (code, out.as_str()),
        (0, "linked=3 pending=5 internal_only=1\n")
    );

    let (code, out, _) = run(&[
        "link-set",
        "--db",
        p,
        "--segment",
        "3",
        "--deal",
        "3",
        "--member",
        "m-006",
    ]);
    assert_eq!((code, out.as_str()), (0, "segment_id=3 status=linked\n"));
    let (code, out, _) = run(&[
        "link-set",
        "--db",
        p,
        "--segment",
        "8",
        "--internal",
        "--member",
        "m-002",
    ]);
    assert_eq!(
        (code, out.as_str()),
        (0, "segment_id=8 status=internal_only\n")
    );
    let (code, out, _) = run(&["link-recordings", "--db", p]);
    assert_eq!(
        (code, out.as_str()),
        (0, "linked=4 pending=3 internal_only=2\n")
    );

    // 引数の誤りは 2、データの誤りは 1。
    assert_eq!(
        run(&["link-set", "--db", p, "--segment", "3", "--member", "m-006"]).0,
        2
    );
    assert_eq!(
        run(&[
            "link-set",
            "--db",
            p,
            "--segment",
            "3",
            "--deal",
            "3",
            "--internal",
            "--member",
            "m-006"
        ])
        .0,
        2
    );
    assert_eq!(
        run(&[
            "link-set",
            "--db",
            p,
            "--segment",
            "x",
            "--deal",
            "3",
            "--member",
            "m-006"
        ])
        .0,
        2
    );
    assert_eq!(
        run(&[
            "link-set",
            "--db",
            p,
            "--segment",
            "99",
            "--deal",
            "3",
            "--member",
            "m-006"
        ])
        .0,
        1
    );

    let out_dir = dir.path().join("export");
    let o = out_dir.to_str().unwrap();
    let (code, out, _) = run(&[
        "export-links",
        "--db",
        p,
        "--month",
        "2027-01",
        "--out-dir",
        o,
    ]);
    assert_eq!((code, out.as_str()), (0, "segments=9 deals=3\n"));
    assert_eq!(run(&["export-links", "--db", p, "--month", "2027-01"]).0, 2);
    assert_eq!(
        run(&[
            "export-links",
            "--db",
            p,
            "--month",
            "2027-13",
            "--out-dir",
            dir.path().join("y").to_str().unwrap()
        ])
        .0,
        1
    );
}

#[test]
fn cli_reports_cs_meeting_ambiguous() {
    let dir = tempfile::tempdir().unwrap();
    let path = db_arg(&dir);
    let p = path.to_str().unwrap();
    run(&["load-sample", "--db", p]);
    run(&["load-sample-rl07", "--db", p]);
    run(&[
        "link-set",
        "--db",
        p,
        "--segment",
        "3",
        "--deal",
        "3",
        "--member",
        "m-006",
    ]);
    {
        let conn = db::open(&path).unwrap();
        add_meeting(&conn, 2, Some("2027-01-09T00:30:00Z"));
        add_meeting(&conn, 3, Some("2027-01-09T01:30:00Z"));
        conn.execute(
            "UPDATE ops_cs_meetings SET held_at = NULL, held_date = NULL WHERE cs_meeting_id = 1",
            [],
        )
        .unwrap();
    }
    let (code, out, _) = run(&["link-recordings", "--db", p]);
    assert_eq!(
        (code, out.as_str()),
        (
            0,
            "linked=4 pending=4 internal_only=1 cs_meeting_ambiguous=1\n"
        )
    );
}
