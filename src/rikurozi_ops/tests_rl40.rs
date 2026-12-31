//! RL40 のテスト（録画と会議の案内の受け渡しの取り込み）。
//!
//! `migrate` → `load_sample` → `fixtures/rl40/` の受け渡しを `import_meetings` → `link_segments`。
//! 値はすべて架空。期待値は仕様書 `docs/rikurozi_ops/tasks/RL40-meeting-handoff-import.md` の表。

use super::meeting_import::{self, DealIn, ImportSummary};
use super::{cli, db, link};
use rusqlite::{params, Connection};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};

const NOW: &str = "2027-01-16T00:00:00Z";

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/rikurozi_ops/fixtures/rl40")
        .join(name)
}

fn sample_conn() -> Connection {
    let mut conn = db::open_in_memory().unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    db::load_sample(&mut conn).unwrap();
    conn
}

fn import_fixture(conn: &mut Connection) -> ImportSummary {
    meeting_import::import_meetings(
        conn,
        Some(&fixture("zoom_meetings")),
        Some(&fixture("hubspot_invitations")),
        NOW,
    )
    .unwrap()
}

/// 受け渡しを一時ディレクトリに写す（中身を変えて試すため）。
fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
    }
}

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

/// 表の中身を並べた文字列（冪等の確かめ用）。
fn dump(conn: &Connection) -> String {
    let mut out = String::new();
    for sql in [
        "SELECT recording_id, zoom_meeting_uuid, zoom_meeting_id, host_member_id, topic, start_at, start_date, duration_sec, participants_status FROM ops_meeting_recordings ORDER BY recording_id",
        "SELECT recording_id, seq, display_name, is_internal FROM ops_meeting_participants ORDER BY recording_id, seq",
        "SELECT segment_id, recording_id, seq FROM ops_meeting_segments ORDER BY segment_id",
        "SELECT deal_id, zoom_meeting_id, occurrence_key, scheduled_at, scheduled_date, recipient_names, sent_at, source_updated_at, source, source_key FROM ops_meeting_invitations ORDER BY source, source_key",
    ] {
        let mut stmt = conn.prepare(sql).unwrap();
        let columns = stmt.column_count();
        let rows = stmt
            .query_map([], |row| {
                let mut line = Vec::new();
                for i in 0..columns {
                    let value: rusqlite::types::Value = row.get(i)?;
                    line.push(format!("{value:?}"));
                }
                Ok(line.join("|"))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        out.push_str(&rows.join("\n"));
        out.push_str("\n--\n");
    }
    out
}

// ---------------------------------------------------------------------------
// 取り込みの件数と表の中身
// ---------------------------------------------------------------------------

#[test]
fn import_counts() {
    let mut conn = sample_conn();
    let summary = import_fixture(&mut conn);
    assert_eq!(
        summary,
        ImportSummary {
            recordings_new: 6,
            recordings_updated: 0,
            participants: 10,
            hosts_unmapped: 1,
            invitations: 4,
            invitations_missing_deal: 1,
            occurrences_without_time: 1,
            deal_names: 2,
            skipped: vec![],
        }
    );
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM ops_meeting_segments"), 6);
    assert_eq!(
        count(&conn, "SELECT COUNT(*) FROM ops_meeting_handoff_imports"),
        2
    );
    assert_eq!(
        count(&conn, "SELECT COUNT(*) FROM ops_meeting_deal_names"),
        2
    );
}

#[test]
fn recordings_are_written_as_specified() {
    let mut conn = sample_conn();
    import_fixture(&mut conn);
    let row: (String, Option<String>, String, String, i64, String) = conn
        .query_row(
            "SELECT zoom_meeting_id, host_member_id, start_at, start_date, duration_sec, participants_status
               FROM ops_meeting_recordings WHERE zoom_meeting_uuid = 'sample-uuid-d'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .unwrap();
    // 秒未満は切り捨てて UTC の秒にそろえる。分は秒にする。主催者は HubSpot の担当者からメンバーへ。
    assert_eq!(
        row,
        (
            "95550001111".to_string(),
            Some("m-006".to_string()),
            "2027-01-13T02:10:00Z".to_string(),
            "2027-01-13".to_string(),
            3600,
            "fetched".to_string()
        )
    );
    let host_c: Option<String> = conn
        .query_row(
            "SELECT host_member_id FROM ops_meeting_recordings WHERE zoom_meeting_uuid = 'sample-uuid-c'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(host_c, None);
    let participants: Vec<(i64, String, i64)> = conn
        .prepare(
            "SELECT p.seq, p.display_name, p.is_internal FROM ops_meeting_participants p
               JOIN ops_meeting_recordings r ON r.recording_id = p.recording_id
              WHERE r.zoom_meeting_uuid = 'sample-uuid-b' ORDER BY p.seq",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        participants,
        vec![
            (1, "サンプルB".to_string(), 1),
            (2, "サンプル太郎".to_string(), 0)
        ]
    );
}

#[test]
fn invitations_are_written_as_specified() {
    let mut conn = sample_conn();
    import_fixture(&mut conn);
    let rows: Vec<(i64, String, String, String, Option<String>, Option<String>, Option<String>, String, String)> = conn
        .prepare(
            "SELECT deal_id, occurrence_key, scheduled_at, scheduled_date, recipient_names, sent_at,
                    source_updated_at, source, source_key
               FROM ops_meeting_invitations ORDER BY source, source_key",
        )
        .unwrap()
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    let s = |v: &str| Some(v.to_string());
    assert_eq!(
        rows,
        vec![
            // 取引 1: 前の回（01-08、時刻はその日付が有効だった間の最後の値 10:00）と今の回（01-12 10:30）。
            (
                1,
                "hubspot_email:sample-d-1:2027-01-08".into(),
                "2027-01-08T01:00:00Z".into(),
                "2027-01-08".into(),
                s("サンプル太郎"),
                s("2027-01-05T00:00:00Z"),
                s("2027-01-04T00:00:00Z"),
                "hubspot_email".into(),
                "sample-d-1:91234567890:2027-01-08".into()
            ),
            (
                1,
                "hubspot_email:sample-d-1:2027-01-12".into(),
                "2027-01-12T01:30:00Z".into(),
                "2027-01-12".into(),
                s("サンプル太郎"),
                s("2027-01-05T00:00:00Z"),
                s("2027-01-09T00:00:00Z"),
                "hubspot_email".into(),
                "sample-d-1:91234567890:2027-01-12".into()
            ),
            // 取引 2: 時刻の記録が無いので日本時間の 0 時。宛名は無い。
            (
                2,
                "hubspot_email:sample-d-2:2027-01-12".into(),
                "2027-01-11T15:00:00Z".into(),
                "2027-01-12".into(),
                None,
                s("2027-01-06T00:00:00Z"),
                s("2027-01-06T00:00:00Z"),
                "hubspot_email".into(),
                "sample-d-2:91234567890:2027-01-12".into()
            ),
            // HubSpot の会議（回 ＝ 会議の ID）。
            (
                3,
                "hubspot_meeting:sample-mtg-1".into(),
                "2027-01-13T02:00:00Z".into(),
                "2027-01-13".into(),
                None,
                None,
                s("2027-01-10T00:00:00Z"),
                "hubspot_meeting".into(),
                "sample-mtg-1:sample-d-3".into()
            ),
        ]
    );
}

// ---------------------------------------------------------------------------
// RL07 の結び付けまで通す
// ---------------------------------------------------------------------------

#[test]
fn link_after_import() {
    let mut conn = sample_conn();
    import_fixture(&mut conn);
    let summary = link::link_segments(&mut conn, NOW).unwrap();
    assert_eq!(
        (summary.linked, summary.pending, summary.internal_only),
        (4, 1, 1)
    );
    let rows: Vec<(String, String, Option<i64>, String)> = conn
        .prepare(
            "SELECT r.zoom_meeting_uuid, l.status, l.deal_id, l.reason_code
               FROM ops_segment_links l
               JOIN ops_meeting_segments s ON s.segment_id = l.segment_id
               JOIN ops_meeting_recordings r ON r.recording_id = s.recording_id
              ORDER BY r.zoom_meeting_uuid",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        rows,
        vec![
            // 前の回（01-08 10:00）に 5 分差。今の値だけでは付けられない（履歴から回を作る理由）。
            (
                "sample-uuid-a".into(),
                "linked".into(),
                Some(1),
                "schedule".into()
            ),
            // 予定（10:30 に 5 分差）と宛名（サンプル太郎）。
            (
                "sample-uuid-b".into(),
                "linked".into(),
                Some(1),
                "schedule_recipient".into()
            ),
            // 参加者を取れていない。
            (
                "sample-uuid-c".into(),
                "pending".into(),
                None,
                "participants_not_fetched".into()
            ),
            // HubSpot の会議の予定に 10 分差。
            (
                "sample-uuid-d".into(),
                "linked".into(),
                Some(3),
                "schedule".into()
            ),
            (
                "sample-uuid-e".into(),
                "internal_only".into(),
                None,
                "internal_only".into()
            ),
            // 件名の社名（取引 2 の取引名の社名の部分）。予定は合わない（12:00、近い回は 10:30 と 0 時）。
            (
                "sample-uuid-f".into(),
                "linked".into(),
                Some(2),
                "company".into()
            ),
        ]
    );
}

// ---------------------------------------------------------------------------
// 台帳・冪等・入れ直し
// ---------------------------------------------------------------------------

#[test]
fn same_handoff_twice_is_skipped_and_changes_nothing() {
    let mut conn = sample_conn();
    import_fixture(&mut conn);
    let before = dump(&conn);
    let summary = import_fixture(&mut conn);
    assert_eq!(summary.skipped, vec!["zoom_meeting", "hubspot_invitation"]);
    assert_eq!(summary.recordings_new + summary.recordings_updated, 0);
    assert_eq!(summary.invitations, 0);
    assert_eq!(dump(&conn), before);
}

#[test]
fn same_period_and_fetched_at_with_other_content_is_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("zoom_meetings");
    copy_dir(&fixture("zoom_meetings"), &dir);
    let mut conn = sample_conn();
    import_fixture(&mut conn);
    let before = dump(&conn);
    // 中身を変えたのに fetched_at を変えていない。
    let manifest = fs::read_to_string(dir.join("manifest.json")).unwrap();
    fs::write(
        dir.join("manifest.json"),
        manifest.replace("}}", "},\"note\":1}"),
    )
    .unwrap();
    let error = meeting_import::import_meetings(&mut conn, Some(&dir), None, NOW).unwrap_err();
    assert!(format!("{error:#}").contains("中身が前に取り込んだものと違います"));
    assert_eq!(dump(&conn), before);
}

#[test]
fn reimport_updates_in_place_and_keeps_links_and_participants() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("zoom_meetings");
    fs::create_dir_all(&dir).unwrap();
    let mut conn = sample_conn();
    import_fixture(&mut conn);
    link::link_segments(&mut conn, NOW).unwrap();
    // 人が録画 C を取引 2 に決める。
    let segment_c: i64 = conn
        .query_row(
            "SELECT s.segment_id FROM ops_meeting_segments s JOIN ops_meeting_recordings r
               ON r.recording_id = s.recording_id WHERE r.zoom_meeting_uuid = 'sample-uuid-c'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    link::set_link_manual(&mut conn, segment_c, Some(2), "m-002", NOW).unwrap();

    // 次の受け渡し: 録画 C の参加者が取れた・録画 A は参加者を取れなかった（前の参加者は消さない）。
    fs::write(
        dir.join("recordings-0001.json"),
        json!({"recordings": [
            {"uuid": "sample-uuid-a", "meeting_id": "91234567890", "host_id": "sample-zoom-user-2",
             "host_hubspot_owner_id": "hs-owner-002", "topic": "打ち合わせ（変更）",
             "start_time": "2027-01-08T01:05:00Z", "duration": 31, "participants_status": "not_fetched",
             "participants": []},
            {"uuid": "sample-uuid-c", "meeting_id": "91234567890", "host_id": "sample-zoom-user-x",
             "topic": "打ち合わせ", "start_time": "2027-01-12T05:00:00Z", "duration": 20,
             "participants_status": "fetched",
             "participants": [{"name": "サンプルB", "internal": true}, {"name": "ゲスト", "internal": false}]}
        ]})
        .to_string(),
    )
    .unwrap();
    fs::write(
        dir.join("manifest.json"),
        json!({"format": 1, "kind": "zoom_meetings", "since": "2027-01-08", "until": "2027-01-14",
               "fetched_at": "2027-01-15T00:00:00Z", "counts": {"recordings": 2, "participants": 2}})
        .to_string(),
    )
    .unwrap();
    let summary = meeting_import::import_meetings(&mut conn, Some(&dir), None, NOW).unwrap();
    assert_eq!(
        (
            summary.recordings_new,
            summary.recordings_updated,
            summary.participants
        ),
        (0, 2, 2)
    );
    assert_eq!(
        count(&conn, "SELECT COUNT(*) FROM ops_meeting_recordings"),
        6
    );
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM ops_meeting_segments"), 6);
    let a: (String, i64, String, i64) = conn
        .query_row(
            "SELECT r.topic, r.duration_sec, r.participants_status,
                    (SELECT COUNT(*) FROM ops_meeting_participants p WHERE p.recording_id = r.recording_id)
               FROM ops_meeting_recordings r WHERE zoom_meeting_uuid = 'sample-uuid-a'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        a,
        (
            "打ち合わせ（変更）".to_string(),
            1860,
            "fetched".to_string(),
            2
        )
    );
    // 人が決めた結び付けは残る（区切りを作り直さない）。
    link::link_segments(&mut conn, NOW).unwrap();
    let manual: (String, Option<i64>, String) = conn
        .query_row(
            "SELECT status, deal_id, method FROM ops_segment_links WHERE segment_id = ?1",
            params![segment_c],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        manual,
        ("linked".to_string(), Some(2), "manual".to_string())
    );
}

// ---------------------------------------------------------------------------
// 受け渡しの誤り（何も書かない）
// ---------------------------------------------------------------------------

fn assert_rejected(dir_name: &str, edit: impl Fn(&Path), expected: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join(dir_name);
    copy_dir(&fixture(dir_name), &dir);
    edit(&dir);
    let mut conn = sample_conn();
    let before = dump(&conn);
    let (recordings, invitations) = if dir_name == "zoom_meetings" {
        (Some(dir.as_path()), None)
    } else {
        (None, Some(dir.as_path()))
    };
    let error =
        meeting_import::import_meetings(&mut conn, recordings, invitations, NOW).unwrap_err();
    let text = format!("{error:#}");
    assert!(text.contains(expected), "{text}");
    assert_eq!(dump(&conn), before);
    assert_eq!(
        count(&conn, "SELECT COUNT(*) FROM ops_meeting_handoff_imports"),
        0
    );
}

#[test]
fn no_manifest_is_rejected() {
    assert_rejected(
        "zoom_meetings",
        |dir| fs::remove_file(dir.join("manifest.json")).unwrap(),
        "manifest.json がありません",
    );
}

#[test]
fn counts_mismatch_is_rejected() {
    assert_rejected(
        "zoom_meetings",
        |dir| fs::remove_file(dir.join("recordings-0002.json")).unwrap(),
        "counts.recordings",
    );
}

#[test]
fn wrong_kind_is_rejected() {
    assert_rejected(
        "hubspot_invitations",
        |dir| {
            let text = fs::read_to_string(dir.join("manifest.json")).unwrap();
            fs::write(
                dir.join("manifest.json"),
                text.replace("hubspot_invitations", "zoom_meetings"),
            )
            .unwrap();
        },
        "kind が hubspot_invitations ではありません",
    );
}

/// 受け渡しの取引名は `deal-<ID>` に置き換わっている（data-request.md 2 章）。その DB でも、
/// 案内の受け渡しの取引名（`ops_meeting_deal_names`）があれば社名で結び付けられる。
fn placeholder_conn() -> Connection {
    let conn = sample_conn();
    conn.execute("UPDATE ops_deals SET name = 'deal-' || hubspot_deal_id", [])
        .unwrap();
    conn
}

fn reason_of(conn: &Connection, uuid: &str) -> (String, Option<i64>, String) {
    conn.query_row(
        "SELECT l.status, l.deal_id, l.reason_code FROM ops_segment_links l
           JOIN ops_meeting_segments s ON s.segment_id = l.segment_id
           JOIN ops_meeting_recordings r ON r.recording_id = s.recording_id
          WHERE r.zoom_meeting_uuid = ?1",
        params![uuid],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .unwrap()
}

#[test]
fn deal_names_from_handoff_are_used_for_company_match() {
    let mut conn = placeholder_conn();
    import_fixture(&mut conn);
    link::link_segments(&mut conn, NOW).unwrap();
    assert_eq!(
        reason_of(&conn, "sample-uuid-f"),
        ("linked".to_string(), Some(2), "company".to_string())
    );
    // ops_deals.name は書き換えない。
    assert_eq!(
        count(
            &conn,
            "SELECT COUNT(*) FROM ops_deals WHERE name LIKE 'deal-%'"
        ),
        count(&conn, "SELECT COUNT(*) FROM ops_deals")
    );
    // 書き出し（RL07 の export-links）に取引名・件名・参加者名が出ない。
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("links");
    super::link_export::export_links(&conn, "2027-01", &out).unwrap();
    for entry in fs::read_dir(&out).unwrap() {
        let text = fs::read_to_string(entry.unwrap().path()).unwrap();
        for secret in [
            "サンプル運輸",
            "サンプル物流",
            "サンプル太郎",
            "ゲスト",
            "打ち合わせ",
        ] {
            assert!(!text.contains(secret));
        }
    }
}

#[test]
fn without_deal_names_the_company_clue_is_lost() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("hubspot_invitations");
    copy_dir(&fixture("hubspot_invitations"), &dir);
    let text = fs::read_to_string(dir.join("invitations-0001.json")).unwrap();
    let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
    for deal in value["deals"].as_array_mut().unwrap() {
        deal.as_object_mut().unwrap().remove("deal_name");
    }
    fs::write(dir.join("invitations-0001.json"), value.to_string()).unwrap();
    let mut conn = placeholder_conn();
    let summary = meeting_import::import_meetings(
        &mut conn,
        Some(&fixture("zoom_meetings")),
        Some(&dir),
        NOW,
    )
    .unwrap();
    assert_eq!(summary.deal_names, 0);
    link::link_segments(&mut conn, NOW).unwrap();
    assert_eq!(
        reason_of(&conn, "sample-uuid-f"),
        ("pending".to_string(), None, "no_decisive_clue".to_string())
    );
}

#[test]
fn bad_row_is_rejected_with_file_and_position_only() {
    assert_rejected(
        "zoom_meetings",
        |dir| {
            let text = fs::read_to_string(dir.join("recordings-0002.json")).unwrap();
            fs::write(
                dir.join("recordings-0002.json"),
                text.replace("2027-01-13T06:00:00Z", "13/01/2027"),
            )
            .unwrap();
        },
        "recordings-0002.json の 3 件目: start_time の形が違います",
    );
}

#[test]
fn not_fetched_with_participants_is_rejected() {
    assert_rejected(
        "zoom_meetings",
        |dir| {
            let text = fs::read_to_string(dir.join("recordings-0001.json")).unwrap();
            fs::write(
                dir.join("recordings-0001.json"),
                text.replace(
                    "\"participants_status\":\"fetched\",\"participants\":[{\"name\":\"サンプルB\",\"internal\":true},{\"name\":\"ゲスト\",\"internal\":false}]",
                    "\"participants_status\":\"not_fetched\",\"participants\":[{\"name\":\"サンプルB\",\"internal\":true},{\"name\":\"ゲスト\",\"internal\":false}]",
                ),
            )
            .unwrap();
        },
        "not_fetched なのに participants があります",
    );
}

#[test]
fn error_text_does_not_contain_input_values() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("zoom_meetings");
    copy_dir(&fixture("zoom_meetings"), &dir);
    let text = fs::read_to_string(dir.join("recordings-0001.json")).unwrap();
    fs::write(
        dir.join("recordings-0001.json"),
        text.replacen("\"duration\":30", "\"duration\":\"サンプル件名\"", 1),
    )
    .unwrap();
    let mut conn = sample_conn();
    let error = meeting_import::import_meetings(&mut conn, Some(&dir), None, NOW).unwrap_err();
    let text = format!("{error:#}");
    assert!(text.contains("duration の形が違います"), "{text}");
    for secret in [
        "サンプル件名",
        "打ち合わせ",
        "サンプルB",
        "ゲスト",
        "91234567890",
        "サンプル運輸",
    ] {
        assert!(!text.contains(secret), "{text}");
    }
}

// ---------------------------------------------------------------------------
// 純粋な計算
// ---------------------------------------------------------------------------

fn deal(schedule: &[(&str, &str)], jikan: &[(&str, &str)]) -> DealIn {
    DealIn {
        deal_id: "sample-d-1".into(),
        deal_name: None,
        rooms: vec![("91234567890".into(), None)],
        recipients: vec![],
        schedule: schedule
            .iter()
            .map(|(v, a)| (v.to_string(), a.to_string()))
            .collect(),
        jikan: jikan
            .iter()
            .map(|(v, a)| (v.to_string(), a.to_string()))
            .collect(),
    }
}

#[test]
fn occurrences_pick_time_valid_while_the_date_was_set() {
    let d = deal(
        &[
            ("2027-01-08", "2027-01-04T00:00:00Z"),
            ("", "2027-01-05T00:00:00Z"),
            ("2027-01-20", "2027-01-06T00:00:00Z"),
            ("2027-01-08", "2027-01-07T00:00:00Z"),
        ],
        &[
            ("9時", "2027-01-04T00:00:00Z"),
            ("15:00", "2027-01-06T00:00:00Z"),
            ("13：30", "2027-01-07T00:00:00Z"),
        ],
    );
    assert_eq!(
        meeting_import::occurrences(&d),
        vec![
            // 01-08 は後の記録（01-07 に戻した）を使う。時刻はそのときの最新 13:30。
            (
                "2027-01-08".to_string(),
                "2027-01-08T04:30:00Z".to_string(),
                true,
                "2027-01-07T00:00:00Z".to_string()
            ),
            // 01-20 は 01-06〜01-07 の間有効。その間に入った時刻 15:00（同じ時刻の 13:30 は次の値のもの）。
            (
                "2027-01-20".to_string(),
                "2027-01-20T06:00:00Z".to_string(),
                true,
                "2027-01-06T00:00:00Z".to_string()
            ),
        ]
    );
}

#[test]
fn occurrences_without_readable_time_use_midnight() {
    let d = deal(
        &[("2027-01-08", "2027-01-04T00:00:00Z")],
        &[("未定", "2027-01-04T00:00:00Z")],
    );
    assert_eq!(
        meeting_import::occurrences(&d),
        vec![(
            "2027-01-08".to_string(),
            "2027-01-07T15:00:00Z".to_string(),
            false,
            "2027-01-04T00:00:00Z".to_string()
        )]
    );
    let (rows, without_time) = meeting_import::email_invitations(&d);
    assert_eq!((rows.len(), without_time), (1, 1));
}

/// 時刻の読み方を直した後の取り込みでは、同じ行の時刻だけが変わる（行の鍵は日付なので、行は増えない）。
#[test]
fn minutes_in_japanese_do_not_change_row_keys() {
    let rows = |jikan: &str| {
        let d = deal(
            &[("2027-01-08", "2027-01-04T00:00:00Z")],
            &[(jikan, "2027-01-04T00:00:00Z")],
        );
        meeting_import::email_invitations(&d).0
    };
    let plain = rows("13:00");
    for jikan in ["13時30分", "13時半", "午後1時30分", "１３時３０分"] {
        let got = rows(jikan);
        assert_eq!(got[0].scheduled_at, "2027-01-08T04:30:00Z", "{jikan}");
        assert_eq!(got[0].source_key, plain[0].source_key);
        assert_eq!(got[0].occurrence_key, plain[0].occurrence_key);
    }
}

#[test]
fn deal_without_rooms_makes_no_rows_and_counts_no_occurrence() {
    let mut d = deal(&[("2027-01-08", "2027-01-04T00:00:00Z")], &[]);
    d.rooms.clear();
    let (rows, without_time) = meeting_import::email_invitations(&d);
    assert_eq!((rows.len(), without_time), (0, 0));
}

#[test]
fn same_time_history_does_not_depend_on_file_order() {
    let schedule = [
        ("2027-01-08", "2027-01-04T00:00:00Z"),
        ("2027-01-12", "2027-01-04T00:00:00Z"),
    ];
    let jikan = [
        ("10:00", "2027-01-03T00:00:00Z"),
        ("11:00", "2027-01-03T00:00:00Z"),
    ];
    let mut reversed_schedule = schedule;
    reversed_schedule.reverse();
    let mut reversed_jikan = jikan;
    reversed_jikan.reverse();
    assert_eq!(
        meeting_import::occurrences(&deal(&schedule, &jikan)),
        meeting_import::occurrences(&deal(&reversed_schedule, &reversed_jikan))
    );
}

/// 時刻が読めない回は、案内の行を入れた取引の分だけ数える（RL40b）。
/// DB に無い取引と、会議 ID の無い取引の回は数えない。
#[test]
fn occurrences_without_time_count_only_written_deals() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("hubspot_invitations");
    copy_dir(&fixture("hubspot_invitations"), &dir);
    let invitations = json!({"deals": [
        // DB にある・会議 ID あり・時刻なし → 数える（1 回）
        {"deal_id": "sample-d-2", "rooms": [{"meeting_id": "91234567890", "last_email_at": null}],
         "recipients": [], "schedule": [{"value": "2027-01-12", "at": "2027-01-06T00:00:00Z"}], "jikan": []},
        // DB に無い取引・時刻なし → 数えない
        {"deal_id": "sample-d-9", "rooms": [{"meeting_id": "91234567890", "last_email_at": null}],
         "recipients": [], "schedule": [{"value": "2027-01-12", "at": "2027-01-07T00:00:00Z"}], "jikan": []},
        // DB にある・会議 ID なし・時刻なし → 行ができないので数えない
        {"deal_id": "sample-d-3", "rooms": [],
         "recipients": [], "schedule": [{"value": "2027-01-13", "at": "2027-01-07T00:00:00Z"}], "jikan": []}
    ]});
    fs::write(dir.join("invitations-0001.json"), invitations.to_string()).unwrap();
    let manifest = fs::read_to_string(dir.join("manifest.json")).unwrap();
    let mut manifest: serde_json::Value = serde_json::from_str(&manifest).unwrap();
    manifest["counts"]["deals"] = json!(3);
    fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();

    let mut conn = sample_conn();
    let summary = meeting_import::import_meetings(&mut conn, None, Some(&dir), NOW).unwrap();
    assert_eq!(summary.occurrences_without_time, 1);
    // sample-d-2 の 1 行と HubSpot の会議の 1 行。sample-d-9 は DB に無い。
    assert_eq!(summary.invitations, 2);
    assert_eq!(summary.invitations_missing_deal, 1);
}

#[test]
fn utc_seconds_normalizes() {
    assert_eq!(
        meeting_import::utc_seconds("2027-01-13T11:10:00.123+09:00").as_deref(),
        Some("2027-01-13T02:10:00Z")
    );
    assert_eq!(meeting_import::utc_seconds("2027-01-13 02:10"), None);
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

fn run(args: &[&str]) -> (i32, String, String) {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = cli::run(&args, NOW, &mut out, &mut err);
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

#[test]
fn cli_import_then_link() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("rl40.db");
    let db_text = db_path.to_str().unwrap();
    assert_eq!(run(&["load-sample", "--db", db_text]).0, 0);
    let recordings = fixture("zoom_meetings");
    let invitations = fixture("hubspot_invitations");
    let (code, out, _) = run(&[
        "meetings-import",
        "--db",
        db_text,
        "--recordings",
        recordings.to_str().unwrap(),
        "--invitations",
        invitations.to_str().unwrap(),
    ]);
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "recordings_new=6 recordings_updated=0 participants=10 hosts_unmapped=1 invitations=4 invitations_missing_deal=1 occurrences_without_time=1 deal_names=2\n"
    );
    let (code, out, _) = run(&[
        "meetings-import",
        "--db",
        db_text,
        "--recordings",
        recordings.to_str().unwrap(),
    ]);
    assert_eq!(code, 0);
    assert!(out.ends_with(" skipped=zoom_meeting\n"), "{out}");
    let (code, out, _) = run(&["link-recordings", "--db", db_text]);
    assert_eq!(code, 0);
    assert_eq!(out, "linked=4 pending=1 internal_only=1\n");
}

#[test]
fn cli_argument_errors_exit_2() {
    assert_eq!(run(&["meetings-import"]).0, 2);
    assert_eq!(run(&["meetings-import", "--recordings"]).0, 2);
    assert_eq!(run(&["meetings-import", "--zoom", "x"]).0, 2);
    assert_eq!(run(&["meetings-import", "extra", "--recordings", "x"]).0, 2);
}

#[test]
fn cli_bad_handoff_exits_1() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("rl40.db");
    let (code, _, err) = run(&[
        "meetings-import",
        "--db",
        db_path.to_str().unwrap(),
        "--recordings",
        tmp.path().join("missing").to_str().unwrap(),
    ]);
    assert_eq!(code, 1);
    assert!(err.contains("manifest.json がありません"), "{err}");
}

// ---------------------------------------------------------------------------
// RL40c: 時刻が読めない回を、#577 と同じく予定の手がかりに使わない
// ---------------------------------------------------------------------------

/// 受け渡しの録画に 1 件足した写し（`fixtures/rl40/zoom_meetings` に足すだけ）。
fn recordings_with(tmp: &Path, extra: serde_json::Value, participants: u64) -> PathBuf {
    let dir = tmp.join("zoom_meetings");
    copy_dir(&fixture("zoom_meetings"), &dir);
    fs::write(
        dir.join("recordings-0003.json"),
        json!({ "recordings": [extra] }).to_string(),
    )
    .unwrap();
    let manifest_path = dir.join("manifest.json");
    let mut manifest: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
    let counts = manifest["counts"].as_object_mut().unwrap();
    let recordings = counts["recordings"].as_u64().unwrap() + 1;
    let total = counts["participants"].as_u64().unwrap() + participants;
    counts.insert("recordings".into(), json!(recordings));
    counts.insert("participants".into(), json!(total));
    fs::write(&manifest_path, manifest.to_string()).unwrap();
    dir
}

/// 取引 2 は時刻の履歴が無い。商談日を 01-13 に移した記録を足し、01-13 の回（時刻なし、仮に 0 時）に
/// 同じ部屋で日本時間 00:10 に始まった録画を当てる（その日の取引 2 の録画はこれだけ）。
/// `recipient` があれば取引 2 の案内の宛名にし、`guest` を録画の社外の参加者にする。
fn link_midnight_recording(recipient: Option<&str>, guest: &str) -> (String, Option<i64>, String) {
    let tmp = tempfile::tempdir().unwrap();
    let invitations = tmp.path().join("hubspot_invitations");
    copy_dir(&fixture("hubspot_invitations"), &invitations);
    let path = invitations.join("invitations-0001.json");
    let mut value: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    for deal in value["deals"].as_array_mut().unwrap() {
        if deal["deal_id"] == "sample-d-2" {
            deal["schedule"]
                .as_array_mut()
                .unwrap()
                .push(json!({"value":"2027-01-13","at":"2027-01-10T00:00:00Z"}));
            if let Some(name) = recipient {
                deal["recipients"] = json!([name]);
            }
        }
    }
    fs::write(&path, value.to_string()).unwrap();
    let recordings = recordings_with(
        tmp.path(),
        json!({"uuid":"sample-uuid-g","meeting_id":"91234567890","host_id":"sample-zoom-user-2",
               "host_hubspot_owner_id":"hs-owner-002","topic":"打ち合わせ",
               "start_time":"2027-01-12T15:10:00Z","duration":30,"participants_status":"fetched",
               "participants":[{"name":"サンプルB","internal":true},{"name":guest,"internal":false}]}),
        2,
    );
    let mut conn = sample_conn();
    meeting_import::import_meetings(&mut conn, Some(&recordings), Some(&invitations), NOW).unwrap();
    link::link_segments(&mut conn, NOW).unwrap();
    reason_of(&conn, "sample-uuid-g")
}

#[test]
fn untimed_occurrence_is_not_a_schedule_clue_at_midnight() {
    // 直す前は 0 時の予定に 10 分差で「予定で特定」になっていた。
    let (status, deal_id, reason) = link_midnight_recording(None, "ゲスト");
    assert_eq!(status, "pending");
    assert_eq!(deal_id, None);
    assert_ne!(reason, "schedule");
}

#[test]
fn untimed_occurrence_still_links_by_same_day_recipient() {
    // 時刻の無い回は予定の手がかりにしないが、同じ日の宛名の手がかりは残る（#577 と同じ）。
    // 直す前は 0 時の予定と宛名で「予定と宛名で特定」（schedule_recipient）になっていた。
    assert_eq!(
        link_midnight_recording(Some("サンプル次郎"), "サンプル次郎"),
        (
            "linked".to_string(),
            Some(2),
            "same_day_recipient".to_string()
        )
    );
}

#[test]
fn untimed_email_rows_are_marked() {
    let mut conn = sample_conn();
    import_fixture(&mut conn);
    let rows: Vec<(String, i64)> = conn
        .prepare(
            "SELECT source_key, scheduled_time_known FROM ops_meeting_invitations
              WHERE source IN ('hubspot_email', 'hubspot_meeting') ORDER BY source, source_key",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        rows,
        vec![
            ("sample-d-1:91234567890:2027-01-08".to_string(), 1),
            ("sample-d-1:91234567890:2027-01-12".to_string(), 1),
            ("sample-d-2:91234567890:2027-01-12".to_string(), 0),
            ("sample-mtg-1:sample-d-3".to_string(), 1),
        ]
    );
}

#[test]
fn migration_marks_existing_midnight_email_rows() {
    let mut conn = db::open_in_memory().unwrap();
    let before: Vec<(&str, &str)> = db::MIGRATIONS
        .iter()
        .copied()
        .filter(|(name, _)| *name < "0036")
        .collect();
    db::migrate_with(&mut conn, &before, NOW).unwrap();
    db::load_sample(&mut conn).unwrap();
    for (key, at, source) in [
        ("rl40c-a", "2027-01-11T15:00:00Z", "hubspot_email"),
        ("rl40c-b", "2027-01-12T01:30:00Z", "hubspot_email"),
        ("rl40c-c", "2027-01-11T15:00:00Z", "hubspot_meeting"),
    ] {
        conn.execute(
            "INSERT INTO ops_meeting_invitations
               (deal_id, zoom_meeting_id, occurrence_key, scheduled_at, scheduled_date, source, source_key)
             VALUES (1, '90000000001', ?1, ?2, '2027-01-12', ?3, ?1)",
            params![key, at, source],
        )
        .unwrap();
    }
    db::migrate(&mut conn, NOW).unwrap();
    let known = |key: &str| {
        conn.query_row(
            "SELECT scheduled_time_known FROM ops_meeting_invitations WHERE source_key = ?1",
            params![key],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    };
    assert_eq!(
        (known("rl40c-a"), known("rl40c-b"), known("rl40c-c")),
        (0, 1, 1)
    );
}

#[test]
fn same_day_timed_occurrence_is_chosen_over_untimed() {
    use super::link::{build_cand, choose_occurrence, DealInfo, Invitation};
    let inv = |id: i64, key: &str, at: &str, known: bool| Invitation {
        invitation_id: id,
        deal_id: 1,
        occurrence_key: key.into(),
        scheduled_at: at.into(),
        scheduled_date: "2027-01-12".into(),
        recipient_names: None,
        sent_at: None,
        source_updated_at: None,
        time_known: known,
    };
    let untimed = inv(1, "a", "2027-01-11T15:00:00Z", false);
    let timed = inv(2, "b", "2027-01-12T05:00:00Z", true);
    // 日本時間 01:00 の録画。0 時を時刻とみなすと時刻の無い回の方が近い。
    let occ = choose_occurrence(&[&untimed, &timed], "2027-01-11T16:00:00Z", "2027-01-12")
        .unwrap()
        .unwrap();
    assert_eq!(occ.invitation_id, 2);
    // 時刻の無い回しか無ければその回を使い、時刻は空（#577 と同じく予定の手がかりにならない）。
    let occ = choose_occurrence(&[&untimed], "2027-01-11T16:00:00Z", "2027-01-12")
        .unwrap()
        .unwrap();
    let info = DealInfo {
        name: "サンプル".into(),
        pipeline: "p".into(),
        stage: "s".into(),
    };
    let cand = build_cand(1, &info, occ).unwrap();
    assert_eq!(
        (cand.meeting_date.as_str(), cand.jikan.as_str()),
        ("2027-01-12", "")
    );
}
