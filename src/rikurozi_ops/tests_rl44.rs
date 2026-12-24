//! RL44 のテスト（業務の決まりの見張り 19 個・FB の記録・受け渡しの口）。
//!
//! テストごとに一時ディレクトリの DB を作る。値はすべて架空（人は「サンプル」、取引の ID は `t-d-N`、日付は 2027 年）。
//! 仕様: `docs/rikurozi_ops/tasks/RL44-watch-rules.md`

use super::watch_export::{
    self, evaluate_all, month_end_target, parse_feedback, parse_run_status, read_settings, render,
    BusinessCalendar, Coverage, Outcome, RunStatusRow, RULES,
};
use super::{cli, db, hubspot_export, ingest};
use chrono::{Datelike, Duration, NaiveDate, Weekday};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

const NOW: &str = "2027-01-04T00:00:00Z";

const BPO: &str = "753186575";
const APO_FIXED: &str = "1095457875";
const ACCT: &str = "22417753";
const FIRST_CHECK: &str = "53282375";
const KEIJO_WAIT: &str = "53282376";
const CANCEL_OCCURRED: &str = "53292313";
const CANCEL_WAITING: &str = "53282379";
const CANCEL_DONE: &str = "53282380";

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

fn d(text: &str) -> NaiveDate {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
}

/// 祝日（架空のテスト用の暦。元日と 1 月 11 日）。
const HOLIDAYS: [&str; 2] = ["2027-01-01", "2027-01-11"];

/// migrate → 暦（2026-10-01〜2027-03-31）・ユニット 4 つ・メンバー 4 人。
fn base_db(dir: &tempfile::TempDir) -> Connection {
    let mut conn = db::open(&dir.path().join("ops.db")).unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    let mut day = d("2026-10-01");
    while day <= d("2027-03-31") {
        let text = day.format("%Y-%m-%d").to_string();
        let business = !matches!(day.weekday(), Weekday::Sat | Weekday::Sun)
            && !HOLIDAYS.contains(&text.as_str());
        conn.execute(
            "INSERT INTO ops_calendar_days (day, month, is_business_day) VALUES (?1, substr(?1, 1, 7), ?2)",
            params![text, i64::from(business)],
        )
        .unwrap();
        day += Duration::days(1);
    }
    conn.execute_batch(
        "INSERT INTO ops_units (unit_id, name, department, active_from) VALUES
           ('u-1', 'サンプル第1', 'fs', '2026-01-01'),
           ('u-2', 'サンプル第2', 'fs', '2026-01-01'),
           ('u-b', 'サンプルBPO', 'bpo', '2026-01-01'),
           ('u-c', 'サンプルCS', 'cs', '2026-01-01');
         INSERT INTO ops_members (member_id, display_name, role, department) VALUES
           ('m-1', 'サンプルA', 'player', 'fs'),
           ('m-2', 'サンプルB', 'player', 'fs'),
           ('m-b', 'サンプルC', 'player', 'bpo'),
           ('m-c', 'サンプルD', 'player', 'cs');
         INSERT INTO ops_unit_memberships (member_id, unit_id, valid_from) VALUES
           ('m-1', 'u-1', '2026-01-01'),
           ('m-2', 'u-2', '2026-01-01'),
           ('m-b', 'u-b', '2026-01-01'),
           ('m-c', 'u-c', '2026-01-01');",
    )
    .unwrap();
    conn
}

fn add_deal(conn: &Connection, id: i64, pipeline: &str, stage: &str, owner: Option<&str>) {
    conn.execute(
        "INSERT INTO ops_deals (deal_id, hubspot_deal_id, company_id, name, pipeline, stage, owner_member_id, created_at)
         VALUES (?1, 't-d-' || ?1, NULL, 'サンプル取引', ?2, ?3, ?4, '2026-10-01T00:00:00Z')",
        params![id, pipeline, stage, owner],
    )
    .unwrap();
}

/// ステージに入った記録（`entered_date` はその日、時刻は日本時間の 11 時）。
fn add_stage(conn: &Connection, id: i64, pipeline: &str, stage: &str, day: &str) {
    conn.execute(
        "INSERT INTO ops_deal_stage_history (deal_id, pipeline, stage, entered_at, entered_date)
         VALUES (?1, ?2, ?3, ?4 || 'T02:00:00Z', ?4)",
        params![id, pipeline, stage, day],
    )
    .unwrap();
}

fn set_prop(conn: &Connection, id: i64, name: &str, value: Option<&str>) {
    conn.execute(
        "INSERT OR REPLACE INTO ops_deal_properties (deal_id, name, value) VALUES (?1, ?2, ?3)",
        params![id, name, value],
    )
    .unwrap();
}

fn add_role(
    conn: &Connection,
    id: i64,
    role: &str,
    member: Option<&str>,
    external: &str,
    at: &str,
) {
    conn.execute(
        "INSERT INTO ops_deal_roles (deal_id, role, member_id, external_owner_id, valid_from_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id, role, member, external, at],
    )
    .unwrap();
}

/// CS の案件（受付の日）。
fn add_engagement(conn: &Connection, engagement_id: i64, deal_id: i64, received: &str) {
    conn.execute(
        "INSERT INTO ops_cs_engagements (engagement_id, deal_id, received_at, received_date, status)
         VALUES (?1, ?2, ?3 || 'T02:00:00Z', ?3, 'active')",
        params![engagement_id, deal_id, received],
    )
    .unwrap();
}

fn add_meeting(conn: &Connection, engagement_id: i64, kind: &str, held: &str) {
    conn.execute(
        "INSERT INTO ops_cs_meetings (engagement_id, kind, held_at, held_date, source, source_key)
         VALUES (?1, ?2, ?3 || 'T02:00:00Z', ?3, 'manual', 'k-' || ?1 || '-' || ?2 || '-' || ?3)",
        params![engagement_id, kind, held],
    )
    .unwrap();
}

fn set_setting(conn: &Connection, key: &str, value: &str) {
    let n = conn
        .execute(
            "UPDATE ops_settings SET value = ?2 WHERE key = ?1",
            params![key, value],
        )
        .unwrap();
    assert_eq!(n, 1, "設定 {key} が無い");
}

/// 見張り 1 つの結果。
fn outcome(conn: &Connection, as_of: &str, rule: &str) -> Outcome {
    outcome_with(conn, as_of, rule, None)
}

fn outcome_with(
    conn: &Connection,
    as_of: &str,
    rule: &str,
    run: Option<&[RunStatusRow]>,
) -> Outcome {
    let settings = read_settings(conn).unwrap();
    evaluate_all(conn, d(as_of), &settings, run)
        .unwrap()
        .into_iter()
        .find(|(def, _)| def.id == rule)
        .map(|(_, o)| o)
        .unwrap()
}

/// 印の（HubSpot の取引 ID, 超えた日数）。
fn alerts_of(o: &Outcome) -> Vec<(String, String)> {
    match o {
        Outcome::Judged { alerts, .. } => alerts
            .iter()
            .map(|a| (a.hubspot_deal_id.clone(), a.days_over.clone()))
            .collect(),
        Outcome::DataPending(note) => panic!("データ待ちになった: {note}"),
    }
}

fn is_pending(o: &Outcome) -> bool {
    matches!(o, Outcome::DataPending(_))
}

fn lines(path: &Path) -> Vec<String> {
    let bytes = fs::read(path).unwrap();
    assert!(bytes.starts_with(&[0xEF, 0xBB, 0xBF]), "先頭が BOM でない");
    String::from_utf8(bytes[3..].to_vec())
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

// ---------------------------------------------------------------------
// 1. 営業日
// ---------------------------------------------------------------------

#[test]
fn 営業日は土日と暦の祝日を除いて数える() {
    let mut cal = BusinessCalendar::default();
    cal.days.insert(d("2027-01-11"), false); // 祝日（架空の暦）
                                             // 金曜 2027-01-08 の翌日から火曜 01-12 まで: 土日・祝日の月曜を除き 12 日だけ。
    assert_eq!(cal.business_days_after(d("2027-01-08"), d("2027-01-12")), 1);
    assert_eq!(cal.business_days_after(d("2027-01-08"), d("2027-01-08")), 0);
    assert_eq!(cal.business_days_after(d("2027-01-12"), d("2027-01-08")), 0);
    // 開始の日が営業日なら 1 営業日目。
    assert_eq!(cal.business_days_from(d("2027-01-04"), d("2027-01-06")), 3);
    assert_eq!(cal.business_days_from(d("2027-01-09"), d("2027-01-12")), 1);
}

#[test]
fn 月末の見張りは最後の営業日から当月を見る() {
    let cal = BusinessCalendar::default();
    // 2027-01 の最後の営業日は 01-29（金）。
    assert_eq!(month_end_target(&cal, d("2027-01-28")), d("2026-12-01"));
    assert_eq!(month_end_target(&cal, d("2027-01-29")), d("2027-01-01"));
    assert_eq!(month_end_target(&cal, d("2027-01-31")), d("2027-01-01"));
}

// ---------------------------------------------------------------------
// 2. 取引のステージの見張り
// ---------------------------------------------------------------------

/// R2: 1次チェック待ちに入ってから 2 営業日を超えたら印。計上待ちに進んだ取引は出ない。
#[test]
fn r2_1次チェック待ちが2営業日を超えたら印() {
    let dir = tempfile::tempdir().unwrap();
    let conn = base_db(&dir);
    add_deal(&conn, 1, ACCT, FIRST_CHECK, Some("m-1"));
    add_stage(&conn, 1, ACCT, FIRST_CHECK, "2027-01-04");
    add_deal(&conn, 2, ACCT, KEIJO_WAIT, Some("m-1"));
    add_stage(&conn, 2, ACCT, FIRST_CHECK, "2027-01-04");
    add_stage(&conn, 2, ACCT, KEIJO_WAIT, "2027-01-05");
    assert!(alerts_of(&outcome(&conn, "2027-01-06", "R2")).is_empty());
    assert_eq!(
        alerts_of(&outcome(&conn, "2027-01-07", "R2")),
        vec![("t-d-1".to_string(), "1".to_string())]
    );
}

/// R13: キャンセル発生から 5 営業日たっても計上済に進んでいなければ印（祝日は数えない）。
#[test]
fn r13_キャンセル発生から5営業日で印() {
    let dir = tempfile::tempdir().unwrap();
    let conn = base_db(&dir);
    add_deal(&conn, 1, ACCT, CANCEL_WAITING, Some("m-1"));
    add_stage(&conn, 1, ACCT, CANCEL_OCCURRED, "2027-01-04");
    add_stage(&conn, 1, ACCT, CANCEL_WAITING, "2027-01-06");
    add_deal(&conn, 2, ACCT, CANCEL_DONE, Some("m-1"));
    add_stage(&conn, 2, ACCT, CANCEL_OCCURRED, "2027-01-04");
    // 01-05〜01-12 の営業日は 5・6・7・8・12 の 5 日（11 日は祝日）。
    assert!(alerts_of(&outcome(&conn, "2027-01-12", "R13")).is_empty());
    assert_eq!(
        alerts_of(&outcome(&conn, "2027-01-13", "R13")),
        vec![("t-d-1".to_string(), "1".to_string())]
    );
}

/// 計上の取引が 1 件も無ければ R2・R13 はデータ待ち（件数 0 ではない）。
#[test]
fn 計上の取引が無ければデータ待ち() {
    let dir = tempfile::tempdir().unwrap();
    let conn = base_db(&dir);
    assert!(is_pending(&outcome(&conn, "2027-01-13", "R2")));
    assert!(is_pending(&outcome(&conn, "2027-01-13", "R13")));
}

/// R1: 商談日を過ぎてもアポ日確定のままの BPO の取引。印はアポ獲得者の行に付く。
#[test]
fn r1_商談日を過ぎてもアポ日確定なら印() {
    let dir = tempfile::tempdir().unwrap();
    let conn = base_db(&dir);
    add_deal(&conn, 1, BPO, APO_FIXED, Some("m-2"));
    set_prop(
        &conn,
        1,
        "scheduled_business_meeting_date",
        Some("2027-01-05"),
    );
    add_role(
        &conn,
        1,
        "bpo_appointment_setter",
        Some("m-b"),
        "hs-o-b",
        "2027-01-04T02:00:00Z",
    );
    add_deal(&conn, 2, BPO, APO_FIXED, Some("m-2"));
    set_prop(
        &conn,
        2,
        "scheduled_business_meeting_date",
        Some("2027-01-08"),
    );
    add_deal(&conn, 3, BPO, "1325086466", Some("m-2")); // 商談実施処理
    set_prop(
        &conn,
        3,
        "scheduled_business_meeting_date",
        Some("2027-01-05"),
    );

    // 商談日の当日は出ない。
    assert!(alerts_of(&outcome(&conn, "2027-01-05", "R1")).is_empty());
    let o = outcome(&conn, "2027-01-06", "R1");
    assert_eq!(alerts_of(&o), vec![("t-d-1".to_string(), "1".to_string())]);
    let Outcome::Judged { alerts, .. } = o else {
        unreachable!()
    };
    assert_eq!(
        (alerts[0].scope_type.as_str(), alerts[0].scope_id.as_str()),
        ("member", "m-b")
    );
}

/// R1: 金曜の商談は翌営業日の月曜から印（土日は数えない）。商談日がどの取引にも無ければデータ待ち。
#[test]
fn r1_週末をまたぐ商談と商談日の無い取引() {
    let dir = tempfile::tempdir().unwrap();
    let conn = base_db(&dir);
    add_deal(&conn, 1, BPO, APO_FIXED, Some("m-b"));
    // アポ日確定の取引があっても、商談日がどれにも無ければ見ていないので 0 件と書かない。
    assert!(is_pending(&outcome(&conn, "2027-01-18", "R1")));
    set_prop(
        &conn,
        1,
        "scheduled_business_meeting_date",
        Some("2027-01-15"), // 金曜
    );
    // 土日（01-16・01-17）は営業日でないので、まだ出ない。
    assert!(alerts_of(&outcome(&conn, "2027-01-17", "R1")).is_empty());
    assert_eq!(
        alerts_of(&outcome(&conn, "2027-01-18", "R1")),
        vec![("t-d-1".to_string(), "1".to_string())]
    );
}

/// R6: アポ日確定に入ってから 1 営業日を超えても、担当がアポ獲得者（BPO）のままなら印。
#[test]
fn r6_担当がbpoのままなら印() {
    let dir = tempfile::tempdir().unwrap();
    let conn = base_db(&dir);
    // 取引 1: 担当 = アポ獲得者（同じ外部の担当者 ID）。
    add_deal(&conn, 1, BPO, APO_FIXED, Some("m-b"));
    add_stage(&conn, 1, BPO, APO_FIXED, "2027-01-04");
    add_role(
        &conn,
        1,
        "owner",
        Some("m-b"),
        "hs-o-b",
        "2027-01-04T01:00:00Z",
    );
    add_role(
        &conn,
        1,
        "bpo_appointment_setter",
        Some("m-b"),
        "hs-o-b",
        "2027-01-04T01:00:00Z",
    );
    // 取引 2: FS に担当を替えた。
    add_deal(&conn, 2, BPO, APO_FIXED, Some("m-2"));
    add_stage(&conn, 2, BPO, APO_FIXED, "2027-01-04");
    add_role(
        &conn,
        2,
        "owner",
        Some("m-b"),
        "hs-o-b",
        "2027-01-04T01:00:00Z",
    );
    add_role(
        &conn,
        2,
        "bpo_appointment_setter",
        Some("m-b"),
        "hs-o-b",
        "2027-01-04T01:00:00Z",
    );
    add_role(
        &conn,
        2,
        "owner",
        Some("m-2"),
        "hs-o-2",
        "2027-01-05T01:00:00Z",
    );

    assert!(alerts_of(&outcome(&conn, "2027-01-05", "R6")).is_empty());
    assert_eq!(
        alerts_of(&outcome(&conn, "2027-01-06", "R6")),
        vec![("t-d-1".to_string(), "1".to_string())]
    );
}

// ---------------------------------------------------------------------
// 3. CS の見張り
// ---------------------------------------------------------------------

/// R3: 受付から 1 営業日を超えても CS の担当が空なら印。担当がいれば出ない。
#[test]
fn r3_成約から1営業日でcsの担当が空なら印() {
    let dir = tempfile::tempdir().unwrap();
    let conn = base_db(&dir);
    add_deal(&conn, 1, "21596025", "52016153", None);
    add_engagement(&conn, 1, 1, "2027-01-04");
    add_deal(&conn, 2, "21596025", "52016153", None);
    add_engagement(&conn, 2, 2, "2027-01-04");
    add_role(
        &conn,
        2,
        "consultant",
        Some("m-c"),
        "hs-o-c",
        "2027-01-04T03:00:00Z",
    );
    assert!(alerts_of(&outcome(&conn, "2027-01-05", "R3")).is_empty());
    assert_eq!(
        alerts_of(&outcome(&conn, "2027-01-06", "R3")),
        vec![("t-d-1".to_string(), "1".to_string())]
    );
}

/// R8: 契約開始日から 3 営業日目を過ぎて MTG が無ければ印。予定日の項目が無い間は一部だけ判定。
///
/// MTG は種類を問わず、契約開始日より前に開いたものも数える。予定日の項目を設定すると、
/// 「MTG が無く、予定日も無い（または予定日を過ぎた）」取引だけに印（MTG が済んだ取引は出ない）。
#[test]
fn r8_初回mtgが無ければ印_予定日の項目は設定で足す() {
    let dir = tempfile::tempdir().unwrap();
    let conn = base_db(&dir);
    for id in [1, 2, 3, 4, 5, 6] {
        add_deal(&conn, id, "21596025", "52016153", None);
        add_engagement(&conn, id, id, "2027-01-04");
        add_role(
            &conn,
            id,
            "consultant",
            Some("m-c"),
            "hs-o-c",
            "2027-01-04T03:00:00Z",
        );
        set_prop(&conn, id, "contract_start_date", Some("2027-01-04"));
    }
    add_meeting(&conn, 2, "kickoff", "2027-01-06");
    // 初回 MTG のステージを通らず定期 MTG から記録した案件も、MTG があれば初回は済み。
    add_meeting(&conn, 3, "regular", "2027-01-05");
    // 契約開始日より前に開いた初回 MTG も数える。
    add_meeting(&conn, 4, "kickoff", "2026-12-28");

    // 01-04 を 1 営業日目として 3 営業日目は 01-06。01-06 まではまだ出ない。
    assert!(alerts_of(&outcome(&conn, "2027-01-06", "R8")).is_empty());
    let o = outcome(&conn, "2027-01-07", "R8");
    assert_eq!(
        alerts_of(&o),
        vec![
            ("t-d-1".to_string(), "1".to_string()),
            ("t-d-5".to_string(), "1".to_string()),
            ("t-d-6".to_string(), "1".to_string()),
        ]
    );
    let Outcome::Judged {
        coverage, alerts, ..
    } = &o
    else {
        unreachable!()
    };
    assert_eq!(*coverage, Coverage::Partial);
    assert_eq!(alerts[0].note, "MTG の記録が無い");
    assert_eq!(
        (alerts[0].scope_type.as_str(), alerts[0].scope_id.as_str()),
        ("member", "m-c")
    );

    // 予定日の項目を設定する。MTG の無い 1・5・6 のうち、予定日が先の 1 は待ち、
    // 5（予定日が無い）と 6（予定日を過ぎた）に印。MTG が済んだ 2（予定日が空）は出ない。
    set_setting(&conn, "watch.r8_schedule_property", "sample_kickoff_date");
    set_prop(&conn, 1, "extra.sample_kickoff_date", Some("2027-01-15"));
    set_prop(&conn, 3, "extra.sample_kickoff_date", Some("2027-01-05"));
    set_prop(&conn, 6, "extra.sample_kickoff_date", Some("2027-01-06"));
    let o = outcome(&conn, "2027-01-07", "R8");
    let Outcome::Judged {
        coverage, alerts, ..
    } = &o
    else {
        unreachable!()
    };
    assert_eq!(*coverage, Coverage::Full);
    let notes: Vec<(&str, &str)> = alerts
        .iter()
        .map(|a| (a.hubspot_deal_id.as_str(), a.note.as_str()))
        .collect();
    assert_eq!(
        notes,
        vec![
            ("t-d-5", "MTG の記録も予定日も無い"),
            ("t-d-6", "予定日を過ぎても MTG の記録が無い")
        ]
    );
    // 予定日の当日は待つ（過ぎていない）。
    set_prop(&conn, 6, "extra.sample_kickoff_date", Some("2027-01-07"));
    let got: Vec<String> = alerts_of(&outcome(&conn, "2027-01-07", "R8"))
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(got, vec!["t-d-5".to_string()]);
}

/// R8: 契約開始日が土曜なら、次の営業日を 1 営業日目として数える（祝日の月曜も飛ばす）。
#[test]
fn r8_契約開始日が土曜() {
    let dir = tempfile::tempdir().unwrap();
    let conn = base_db(&dir);
    add_deal(&conn, 1, "21596025", "52016153", None);
    add_engagement(&conn, 1, 1, "2027-01-08");
    set_prop(&conn, 1, "contract_start_date", Some("2027-01-09")); // 土曜
                                                                   // 01-11 は祝日。1 営業日目は 01-12、3 営業日目は 01-14。
    assert!(alerts_of(&outcome(&conn, "2027-01-14", "R8")).is_empty());
    assert_eq!(
        alerts_of(&outcome(&conn, "2027-01-15", "R8")),
        vec![("t-d-1".to_string(), "1".to_string())]
    );
}

/// R12: 満了 60 日前を過ぎて、満了 180 日前以降に継続 MTG が無ければ印（RL42 の案）。
#[test]
fn r12_満了前の継続mtgの抜け() {
    let dir = tempfile::tempdir().unwrap();
    let conn = base_db(&dir);
    for id in [1, 2, 3] {
        add_deal(&conn, id, "21596025", "52016156", None);
        add_engagement(&conn, id, id, "2026-10-01");
    }
    set_prop(&conn, 1, "contract_expiration_date", Some("2027-03-01"));
    set_prop(&conn, 2, "contract_expiration_date", Some("2027-03-01"));
    add_meeting(&conn, 2, "renewal", "2026-11-02"); // 満了 180 日前より後
    set_prop(&conn, 3, "contract_expiration_date", Some("2027-04-30")); // まだ 60 日前に来ていない
                                                                        // 2027-03-01 の 60 日前は 2026-12-31。
    let o = outcome(&conn, "2027-01-12", "R12");
    assert_eq!(alerts_of(&o), vec![("t-d-1".to_string(), "12".to_string())]);
    let Outcome::Judged { alerts, .. } = &o else {
        unreachable!()
    };
    assert_eq!(alerts[0].value, "48");
    assert_eq!(alerts[0].since_date, "2027-03-01");
    // 60 日前の当日（12-31）はまだ出さない。
    assert!(alerts_of(&outcome(&conn, "2026-12-31", "R12")).is_empty());
    // 満了の 180 日前ちょうど（2026-09-02）の継続 MTG は数える。
    add_meeting(&conn, 1, "renewal", "2026-09-02");
    assert!(alerts_of(&outcome(&conn, "2027-01-12", "R12")).is_empty());
    conn.execute("DELETE FROM ops_cs_meetings WHERE engagement_id = 1", [])
        .unwrap();
    // 181 日前（2026-09-01）は数えない。
    add_meeting(&conn, 1, "renewal", "2026-09-01");
    assert_eq!(
        alerts_of(&outcome(&conn, "2027-01-12", "R12")),
        vec![("t-d-1".to_string(), "12".to_string())]
    );
    // 満了日の当日までは出し、満了日を過ぎたら出さない。
    assert_eq!(
        alerts_of(&outcome(&conn, "2027-03-01", "R12")),
        vec![("t-d-1".to_string(), "60".to_string())]
    );
    // 03-02 は t-d-1 が満了を過ぎて消え、t-d-3（満了 04-30 の 60 日前が 03-01）が出る。
    assert_eq!(
        alerts_of(&outcome(&conn, "2027-03-02", "R12")),
        vec![("t-d-3".to_string(), "1".to_string())]
    );
}

/// R16: 満了 90 日前を過ぎて CS 提案内容メモが空なら印。項目が受け渡しに無ければデータ待ち。
#[test]
fn r16_提案内容メモが空なら印() {
    let dir = tempfile::tempdir().unwrap();
    let conn = base_db(&dir);
    for id in [1, 2] {
        add_deal(&conn, id, "21596025", "52016156", None);
        add_engagement(&conn, id, id, "2026-10-01");
        set_prop(&conn, id, "contract_expiration_date", Some("2027-03-01"));
    }
    assert!(is_pending(&outcome(&conn, "2027-01-12", "R16")));
    set_prop(&conn, 1, "teian", None);
    set_prop(&conn, 2, "teian", Some("1"));
    assert_eq!(
        alerts_of(&outcome(&conn, "2027-01-12", "R16")),
        vec![("t-d-1".to_string(), "42".to_string())]
    );
    // 満了 90 日前の当日（2026-12-01）は出さず、翌日から出す。
    assert!(alerts_of(&outcome(&conn, "2026-12-01", "R16")).is_empty());
    assert_eq!(
        alerts_of(&outcome(&conn, "2026-12-02", "R16")),
        vec![("t-d-1".to_string(), "1".to_string())]
    );
}

// ---------------------------------------------------------------------
// 4. 数の見張り
// ---------------------------------------------------------------------

fn add_call(conn: &Connection, id: i64, source: &str, member: &str, day: &str) {
    conn.execute(
        "INSERT INTO ops_activities (activity_id, source, source_activity_id, activity_type, member_id,
           occurred_at, occurred_date, direction)
         VALUES (?1, ?2, 'a-' || ?1, 'call', ?3, ?4 || 'T01:00:00Z', ?4, 'outbound')",
        params![id, source, member, day],
    )
    .unwrap();
}

/// R14: 見る日の Zoom と HubSpot の差が 20 件以上の人に印。印はその人の行（ユニットのフォルダにも入る）。
#[test]
fn r14_発信数の差が20件以上の人() {
    let dir = tempfile::tempdir().unwrap();
    let conn = base_db(&dir);
    assert!(is_pending(&outcome(&conn, "2027-01-05", "R14")));
    let mut id = 0;
    for _ in 0..25 {
        id += 1;
        add_call(&conn, id, "zoom_phone", "m-1", "2027-01-05");
    }
    for _ in 0..5 {
        id += 1;
        add_call(&conn, id, "hubspot", "m-1", "2027-01-05");
    }
    for _ in 0..19 {
        id += 1;
        add_call(&conn, id, "zoom_phone", "m-2", "2027-01-05");
    }
    let Outcome::Judged { alerts, .. } = outcome(&conn, "2027-01-05", "R14") else {
        panic!()
    };
    let got: Vec<(&str, &str)> = alerts
        .iter()
        .map(|a| (a.scope_id.as_str(), a.value.as_str()))
        .collect();
    assert_eq!(got, vec![("m-1", "20")]);

    // 見る日の Zoom の通話がまだ無ければ（過去の通話はあっても）データ待ち。休みの日は印なし。
    id += 1;
    add_call(&conn, id, "hubspot", "m-1", "2027-01-06");
    assert!(is_pending(&outcome(&conn, "2027-01-06", "R14")));
    let Outcome::Judged { alerts, note, .. } = outcome(&conn, "2027-01-09", "R14") else {
        panic!()
    };
    assert!(alerts.is_empty());
    assert_eq!(note, "休みの日で Zoom Phone の通話が無い");
}

/// 録画の区切り 1 つ（ホスト・開いた日・結び付けの状態）。結び付いたものは取引 1 に付ける。
fn add_segment(conn: &Connection, id: i64, host: &str, day: &str, status: &str) {
    conn.execute(
        "INSERT INTO ops_meeting_recordings (recording_id, zoom_meeting_uuid, zoom_meeting_id, host_member_id,
           start_at, start_date, participants_status)
         VALUES (?1, 'uuid-' || ?1, 'room-' || ?1, ?2, ?3 || 'T02:00:00Z', ?3, 'not_fetched')",
        params![id, host, day],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO ops_meeting_segments (segment_id, recording_id, seq) VALUES (?1, ?1, 1)",
        params![id],
    )
    .unwrap();
    let deal: Option<i64> = (status == "linked").then_some(1);
    conn.execute(
        "INSERT INTO ops_segment_links (segment_id, deal_id, status, reason_code, method, rule, decided_by, decided_at)
         VALUES (?1, ?2, ?3, 'sample', 'auto', 'sample', 'test', '2027-01-04T00:00:00Z')",
        params![id, deal, status],
    )
    .unwrap();
}

/// R15: 直近 7 日の録画を、ホストのユニットごとに数える。保留の割合が 20% を超え、母数 5 以上のユニットに印。
#[test]
fn r15_録画の結び付けの保留の割合() {
    let dir = tempfile::tempdir().unwrap();
    let conn = base_db(&dir);
    assert!(is_pending(&outcome(&conn, "2027-01-12", "R15")));
    add_deal(&conn, 1, "default", "appointmentscheduled", Some("m-1"));
    let mut id = 0;
    let mut add = |host: &str, day: &str, linked: usize, pending: usize| {
        for (n, status) in [(linked, "linked"), (pending, "pending")] {
            for _ in 0..n {
                id += 1;
                add_segment(&conn, id, host, day, status);
            }
        }
    };
    // u-1: 母数 5・保留 1（20% ちょうど） → 印なし。
    add("m-1", "2027-01-11", 4, 1);
    // u-2: 母数 4・保留 2（50%） → 母数が足りないので見ない。
    add("m-2", "2027-01-11", 2, 2);
    // u-b: 保留 21 / 母数 104（20.19%） → 境目を少し超えたので印。
    add("m-b", "2027-01-12", 83, 21);
    // u-c: 7 日より前（01-05）の録画は数えない。
    add("m-c", "2027-01-05", 0, 5);
    let Outcome::Judged { alerts, period, .. } = outcome(&conn, "2027-01-12", "R15") else {
        panic!()
    };
    assert_eq!(period, "2027-01-06〜2027-01-12");
    let got: Vec<(&str, &str, &str)> = alerts
        .iter()
        .map(|a| (a.scope_type.as_str(), a.scope_id.as_str(), a.value.as_str()))
        .collect();
    assert_eq!(got, vec![("unit", "u-b", "20.1")]);
    // u-2 に 1 本足して母数 5 にすると見る（保留 2 / 5 = 40%）。
    add("m-2", "2027-01-12", 1, 0);
    let Outcome::Judged { alerts, .. } = outcome(&conn, "2027-01-12", "R15") else {
        panic!()
    };
    let got: Vec<(&str, &str)> = alerts
        .iter()
        .map(|a| (a.scope_id.as_str(), a.value.as_str()))
        .collect();
    assert_eq!(got, vec![("u-2", "40.0"), ("u-b", "20.1")]);
}

/// R21・R23: 月の目標が無い間はデータ待ち。目標を入れると遅れの印（BPO の人は R23 にも）。
#[test]
fn r21_r23_予実の遅れ() {
    let dir = tempfile::tempdir().unwrap();
    let conn = base_db(&dir);
    assert!(is_pending(&outcome(&conn, "2027-01-15", "R21")));
    assert!(is_pending(&outcome(&conn, "2027-01-15", "R23")));
    conn.execute_batch(
        "INSERT INTO ops_monthly_targets (month, scope_type, scope_id, metric, target_value) VALUES
           ('2027-01', 'member', 'm-1', 'calls', 190),
           ('2027-01', 'member', 'm-b', 'calls', 190),
           ('2027-01', 'unit', 'u-1', 'calls', 190),
           ('2027-01', 'department', 'fs', 'calls', 190);",
    )
    .unwrap();
    let Outcome::Judged { alerts, .. } = outcome(&conn, "2027-01-15", "R21") else {
        panic!()
    };
    let got: Vec<(&str, &str, &str)> = alerts
        .iter()
        .map(|a| (a.scope_type.as_str(), a.scope_id.as_str(), a.value.as_str()))
        .collect();
    // 個人・ユニット・事業部の遅れ（事業部の行は export-views で all/ にだけ入る）。
    assert_eq!(
        got,
        vec![
            ("member", "m-1", "0"),
            ("member", "m-b", "0"),
            ("unit", "u-1", "0"),
            ("department", "fs", "0")
        ]
    );
    let Outcome::Judged { alerts, .. } = outcome(&conn, "2027-01-15", "R23") else {
        panic!()
    };
    let got: Vec<&str> = alerts.iter().map(|a| a.scope_id.as_str()).collect();
    assert_eq!(got, vec!["m-b"]);
}

/// R4: 配ってから 5 営業日を超えて消化が 50% より少ない回と、FS と BPO の両方に配った先。
#[test]
fn r4_消化の少ない回と両方に入った先() {
    let dir = tempfile::tempdir().unwrap();
    let conn = base_db(&dir);
    assert!(is_pending(&outcome(&conn, "2027-01-13", "R4")));
    conn.execute_batch(
        "INSERT INTO ops_companies (company_id, hubspot_company_id, name) VALUES (1, 't-c-1', '株式会社サンプル物流');
         INSERT INTO ops_lists (list_id, list_key, name) VALUES (1, 'sample-list-fs', 'サンプル'), (2, 'sample-list-bpo', 'サンプル');
         INSERT INTO ops_list_batches (batch_id, list_id, batch_key, distributed_on) VALUES
           (1, 1, 'b1', '2027-01-04'), (2, 2, 'b2', '2027-01-04');",
    )
    .unwrap();
    add_deal(&conn, 1, "default", "appointmentscheduled", Some("m-1"));
    add_deal(&conn, 2, "default", "appointmentscheduled", Some("m-1"));
    add_deal(&conn, 3, BPO, "1095387442", Some("m-b"));
    conn.execute_batch(
        "UPDATE ops_deals SET company_id = 1 WHERE deal_id IN (1, 3);
         INSERT INTO ops_list_batch_deals (batch_id, deal_id, member_id) VALUES
           (1, 1, 'm-1'), (1, 2, 'm-1'), (2, 3, 'm-b');",
    )
    .unwrap();
    // 取引 3 には架電あり（BPO の回は 100%）。
    conn.execute(
        "INSERT INTO ops_activities (activity_id, source, source_activity_id, activity_type, member_id, deal_id,
           occurred_at, occurred_date, direction, deal_via)
         VALUES (1, 'zoom_phone', 'a-1', 'call', 'm-b', 3, '2027-01-05T01:00:00Z', '2027-01-05', 'outbound', 'direct')",
        [],
    )
    .unwrap();
    // 01-04 から 01-12 までの営業日は 5 日（まだ見ない）、01-13 で 6 日。
    let Outcome::Judged { alerts, .. } = outcome(&conn, "2027-01-12", "R4") else {
        panic!()
    };
    assert_eq!(alerts.len(), 1, "両方に入った先だけ");
    let Outcome::Judged { alerts, .. } = outcome(&conn, "2027-01-13", "R4") else {
        panic!()
    };
    let got: Vec<(&str, &str, &str)> = alerts
        .iter()
        .map(|a| {
            (
                a.scope_id.as_str(),
                a.value.as_str(),
                a.hubspot_deal_id.as_str(),
            )
        })
        .collect();
    assert_eq!(got, vec![("m-1", "0", ""), ("", "", "t-d-1")]);

    // FS の回の 2 件のうち 1 件に架電すると 50% ちょうど → 消化の印は出ない（50% より少ないときだけ）。
    conn.execute(
        "INSERT INTO ops_activities (activity_id, source, source_activity_id, activity_type, member_id, deal_id,
           occurred_at, occurred_date, direction, deal_via)
         VALUES (2, 'zoom_phone', 'a-2', 'call', 'm-1', 1, '2027-01-05T01:00:00Z', '2027-01-05', 'outbound', 'direct')",
        [],
    )
    .unwrap();
    let Outcome::Judged { alerts, .. } = outcome(&conn, "2027-01-13", "R4") else {
        panic!()
    };
    let got: Vec<&str> = alerts.iter().map(|a| a.hubspot_deal_id.as_str()).collect();
    assert_eq!(got, vec!["t-d-1"], "両方に入った先だけ");
}

/// R24: 同席推奨で 7 日以内の商談。同席の項目が無い間は全部を出し、一部だけ判定。
#[test]
fn r24_同席推奨の商談() {
    let dir = tempfile::tempdir().unwrap();
    let conn = base_db(&dir);
    assert!(is_pending(&outcome(&conn, "2027-01-12", "R24")));
    for (id, grade, day) in [
        (1, "attend", "2027-01-14"),
        (2, "normal", "2027-01-14"),
        (3, "attend", "2027-01-25"),
        (4, "attend", "2027-01-19"), // 7 日目（出す）
        (5, "attend", "2027-01-20"), // 8 日目（出さない）
    ] {
        add_deal(&conn, id, "21724969", "52035886", Some("m-1"));
        set_prop(&conn, id, "apo_ai_grade", Some(grade));
        set_prop(&conn, id, "scheduled_business_meeting_date", Some(day));
    }
    let o = outcome(&conn, "2027-01-12", "R24");
    let Outcome::Judged {
        alerts, coverage, ..
    } = &o
    else {
        panic!()
    };
    assert_eq!(*coverage, Coverage::Partial);
    let got: Vec<(&str, &str)> = alerts
        .iter()
        .map(|a| (a.hubspot_deal_id.as_str(), a.value.as_str()))
        .collect();
    assert_eq!(got, vec![("t-d-1", "2"), ("t-d-4", "7")]);
}

// ---------------------------------------------------------------------
// 5. 受け取り口・データ待ち・FB の記録
// ---------------------------------------------------------------------

/// R5: 自動実行の成否を受け取らなければデータ待ち。失敗した実行だけ印。
#[test]
fn r5_自動実行の成否() {
    let dir = tempfile::tempdir().unwrap();
    let conn = base_db(&dir);
    assert!(is_pending(&outcome(&conn, "2027-01-12", "R5")));
    let rows = parse_run_status(
        "\u{feff}job,status,finished_at,note\nexport,ok,2027-01-12T22:00:00Z,\nsheet,failed,2027-01-12T22:05:00Z,貼れなかった\n",
    )
    .unwrap();
    let Outcome::Judged { alerts, .. } = outcome_with(&conn, "2027-01-12", "R5", Some(&rows))
    else {
        panic!()
    };
    let got: Vec<(&str, &str)> = alerts
        .iter()
        .map(|a| (a.since_date.as_str(), a.note.as_str()))
        .collect();
    assert_eq!(got, vec![("2027-01-12", "sheet が失敗（貼れなかった）")]);
    assert!(parse_run_status("job,result\nx,ok\n").is_err());
}

/// データが無い見張り（R10・R11・R26 と、記録の無い R15・R18）はデータ待ちで、件数 0 と書かない。
#[test]
fn データが無い見張りはデータ待ちと書く() {
    let dir = tempfile::tempdir().unwrap();
    let conn = base_db(&dir);
    let settings = read_settings(&conn).unwrap();
    let outcomes = evaluate_all(&conn, d("2027-01-12"), &settings, None).unwrap();
    assert_eq!(outcomes.len(), RULES.len());
    let pending: Vec<&str> = outcomes
        .iter()
        .filter(|(_, o)| is_pending(o))
        .map(|(def, _)| def.id)
        .collect();
    // 空の DB では、CS の案件・取引・通話も無いので全部データ待ち。
    for id in ["R5", "R10", "R11", "R15", "R18", "R26"] {
        assert!(pending.contains(&id), "{id} がデータ待ちでない");
    }
    let (alert_lines, summary_lines, (alerts, _, rules_pending)) = render(&outcomes);
    assert_eq!(alerts, 0);
    assert_eq!(rules_pending, pending.len());
    // R11 は向け先が 2 つなので、データ待ちの行も 2 行（向け先ごとに絞れる）。
    let r11: Vec<&String> = alert_lines
        .iter()
        .filter(|l| l.starts_with("R11,"))
        .collect();
    assert_eq!(r11.len(), 2);
    assert!(r11[0].contains(",SV,data_pending,"));
    assert!(r11[1].contains(",CS,data_pending,"));
    let r26 = summary_lines
        .iter()
        .find(|l| l.starts_with("R26,"))
        .unwrap();
    assert!(r26.contains(",月末,data_pending,,,,"), "件数は空: {r26}");
}

/// R18: FB の記録が 1 件も無ければデータ待ち。あれば、月末に記録 0 件のユニットに印。
#[test]
fn r18_fbの記録が0件のユニット() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = base_db(&dir);
    let csv = dir.path().join("fb.csv");
    fs::write(
        &csv,
        "\u{feff}day,target_member_id,issue,next_action\n2027-01-20,m-1,\"架電の入り, 早口\",ゆっくり名乗る\n\n",
    )
    .unwrap();
    assert_eq!(
        watch_export::import_feedback(&mut conn, &csv, false)
            .unwrap()
            .rows,
        1
    );
    // 月末前（01-28）は前の月（12 月）を見る: 記録 0 件なので全ユニットに印。
    let Outcome::Judged { alerts, period, .. } = outcome(&conn, "2027-01-28", "R18") else {
        panic!()
    };
    assert_eq!(period, "2026-12-01〜2026-12-31");
    assert_eq!(alerts.len(), 4);
    // 最後の営業日（01-29）からは 1 月を見る: u-1 は記録あり。
    let Outcome::Judged { alerts, .. } = outcome(&conn, "2027-01-29", "R18") else {
        panic!()
    };
    let got: Vec<&str> = alerts.iter().map(|a| a.scope_id.as_str()).collect();
    assert_eq!(got, vec!["u-2", "u-b", "u-c"]);
}

#[test]
fn fbの記録の取り込みの誤り() {
    assert!(parse_feedback("day,target_member_id,issue\n").is_err());
    let err =
        parse_feedback("day,target_member_id,issue,next_action\n2027-1-2,m-1,a,b\n").unwrap_err();
    assert!(err.to_string().contains("2 行目"));
    assert!(parse_feedback("day,target_member_id,issue,next_action\n2027-01-02,m-1,,b\n").is_err());
    let dir = tempfile::tempdir().unwrap();
    let mut conn = base_db(&dir);
    let csv = dir.path().join("fb.csv");
    fs::write(
        &csv,
        "day,target_member_id,issue,next_action\n2027-01-02,m-9,a,b\n",
    )
    .unwrap();
    assert!(watch_export::import_feedback(&mut conn, &csv, false).is_err());
}

/// 見出しだけ（行が 0 件）の CSV では既存の記録を消さない。`--allow-empty` のときだけ消す。
/// 相手がその日にどのユニットにも所属していない記録は `no_unit` に数える。
#[test]
fn fbの記録の0件のファイルでは消さない() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("ops.db");
    {
        let conn = base_db(&dir);
        conn.execute(
            "UPDATE ops_unit_memberships SET valid_to = '2027-01-10' WHERE member_id = 'm-2'",
            [],
        )
        .unwrap();
    }
    let run = |args: &[&str]| {
        let mut full: Vec<String> = vec!["feedback-import".to_string()];
        full.extend(args.iter().map(|s| s.to_string()));
        full.extend(["--db".to_string(), db_path.to_str().unwrap().to_string()]);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = cli::run(&full, NOW, &mut out, &mut err);
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    };
    let count = || -> i64 {
        Connection::open(&db_path)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM ops_unit_feedback_records", [], |r| {
                r.get(0)
            })
            .unwrap()
    };
    let full = dir.path().join("fb.csv");
    fs::write(
        &full,
        "day,target_member_id,issue,next_action
2027-01-20,m-1,a,b
2027-01-20,m-2,c,d
",
    )
    .unwrap();
    let (code, out, _) = run(&["--file", full.to_str().unwrap()]);
    assert_eq!(code, 0);
    assert_eq!(out, "rows=2 no_unit=1\n");
    assert_eq!(count(), 2);

    let empty = dir.path().join("empty.csv");
    fs::write(&empty, "\u{feff}day,target_member_id,issue,next_action\n").unwrap();
    let (code, out, err) = run(&["--file", empty.to_str().unwrap()]);
    assert_eq!(code, 1);
    assert!(out.is_empty());
    assert!(err.contains("既存の記録は変えていません"), "{err}");
    assert_eq!(count(), 2);

    let (code, out, _) = run(&["--file", empty.to_str().unwrap(), "--allow-empty"]);
    assert_eq!(code, 0);
    assert_eq!(out, "rows=0\n");
    assert_eq!(count(), 0);
}

// ---------------------------------------------------------------------
// 6. 書き出し（CLI）
// ---------------------------------------------------------------------

/// `export-watch` が 3 つのファイルを書く。印は向け先ごとの行、FB の記録はそのまま戻る。
#[test]
fn export_watchが3つのファイルを書く() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("ops.db");
    {
        let conn = base_db(&dir);
        add_deal(&conn, 1, ACCT, FIRST_CHECK, Some("m-1"));
        add_stage(&conn, 1, ACCT, FIRST_CHECK, "2027-01-04");
        conn.execute(
            "INSERT INTO ops_unit_feedback_records (day, target_member_id, issue, next_action)
             VALUES ('2027-01-20', 'm-1', '架電の入り, 早口', 'ゆっくり名乗る')",
            [],
        )
        .unwrap();
    }
    let out_dir = dir.path().join("watch");
    let args: Vec<String> = [
        "export-watch",
        "--as-of",
        "2027-01-07",
        "--out-dir",
        out_dir.to_str().unwrap(),
        "--db",
        db_path.to_str().unwrap(),
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = cli::run(&args, NOW, &mut out, &mut err);
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    let out = String::from_utf8(out).unwrap();
    // R2 の 1 件と、12 月に FB の記録が無い 4 ユニット（R18）。
    assert!(out.starts_with("alerts=5 rules_alert=2 "), "{out}");

    let alerts = lines(&out_dir.join("watch_alerts.csv"));
    assert_eq!(alerts[0], watch_export::ALERTS_HEADER);
    let r2: Vec<&String> = alerts.iter().filter(|l| l.starts_with("R2,")).collect();
    assert_eq!(
        r2,
        vec![&"R2,1次チェック待ちが 2 営業日を超えた取引,業務管理部,alert,member,m-1,t-d-1,2027-01-04,3,2,1,営業日,1次チェック待ちのまま".to_string()]
    );
    let summary = lines(&out_dir.join("watch_summary.csv"));
    assert_eq!(summary.len(), 1 + RULES.len());
    assert!(summary.contains(
        &"R2,1次チェック待ちが 2 営業日を超えた取引,業務管理部,毎朝,alert,full,1,,".to_string()
    ));
    let feedback = lines(&out_dir.join("watch_feedback.csv"));
    assert_eq!(
        feedback,
        vec![
            watch_export::FEEDBACK_HEADER.to_string(),
            "2027-01-20,m-1,\"架電の入り, 早口\",ゆっくり名乗る".to_string()
        ]
    );

    // 出力先が空でなければ何も書かない。
    let (mut out, mut err) = (Vec::new(), Vec::new());
    assert_eq!(cli::run(&args, NOW, &mut out, &mut err), 1);
}

/// 設定が無い・形が違うときは書き出しを止める。
#[test]
fn 設定の形が違えば止まる() {
    let dir = tempfile::tempdir().unwrap();
    let conn = base_db(&dir);
    set_setting(&conn, "watch.r2_limit_business_days", "二");
    assert!(read_settings(&conn).is_err());
    set_setting(&conn, "watch.r2_limit_business_days", "2");
    set_setting(&conn, "watch.r8_schedule_property", "Bad Name");
    assert!(read_settings(&conn).is_err());
}

// ---------------------------------------------------------------------
// 7. 受け渡しの口（teian・extra_deal_properties）
// ---------------------------------------------------------------------

/// CS 提案内容メモは本文を持たず「1」（記入あり）だけ。manifest の extra_deal_properties の項目は
/// `extra.<名前>` で取り込まれる。
#[test]
fn 受け渡しの口_提案内容メモと足した項目() {
    let dir = tempfile::tempdir().unwrap();
    let handoff = dir.path().join("hubspot");
    fs::create_dir_all(&handoff).unwrap();
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/rikurozi_ops/fixtures/hubspot_export");
    for entry in fs::read_dir(&source).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), handoff.join(entry.file_name())).unwrap();
    }
    let manifest_path = handoff.join("manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    manifest["extra_deal_properties"] = json!(["sample_kickoff_date"]);
    fs::write(&manifest_path, manifest.to_string()).unwrap();
    let batch_path = handoff.join("deals-batch-0001.json");
    let mut batch: Value = serde_json::from_slice(&fs::read(&batch_path).unwrap()).unwrap();
    let results = batch["results"].as_array_mut().unwrap();
    let first_id = results[0]["id"].as_str().unwrap().to_string();
    let second_id = results[1]["id"].as_str().unwrap().to_string();
    let props = results[0]["properties"].as_object_mut().unwrap();
    props.insert("teian".to_string(), json!("サンプルの提案メモ"));
    props.insert("sample_kickoff_date".to_string(), json!("2027-01-15"));
    props.insert("not_requested".to_string(), json!("読まない"));
    let props = results[1]["properties"].as_object_mut().unwrap();
    props.insert("teian".to_string(), json!("   "));
    fs::write(&batch_path, batch.to_string()).unwrap();

    let mut buffer = Vec::new();
    hubspot_export::export_dir(&handoff, &mut buffer).unwrap();
    let text = String::from_utf8(buffer.clone()).unwrap();
    assert!(!text.contains("サンプルの提案メモ"), "メモの本文が出ている");
    assert!(!text.contains("not_requested"));
    let file = dir.path().join("h.jsonl");
    fs::write(&file, &buffer).unwrap();
    let mut conn = db::open(&dir.path().join("ops.db")).unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    ingest::ingest_file(&mut conn, &file, NOW).unwrap();
    let value_of = |hubspot_id: &str, name: &str| -> Option<Option<String>> {
        conn.query_row(
            "SELECT p.value FROM ops_deal_properties p JOIN ops_deals d ON d.deal_id = p.deal_id
              WHERE d.hubspot_deal_id = ?1 AND p.name = ?2",
            params![hubspot_id, name],
            |row| row.get(0),
        )
        .ok()
    };
    assert_eq!(value_of(&first_id, "teian"), Some(Some("1".to_string())));
    assert_eq!(value_of(&second_id, "teian"), Some(None));
    assert_eq!(
        value_of(&first_id, "extra.sample_kickoff_date"),
        Some(Some("2027-01-15".to_string()))
    );

    // 名前の形が違う・もともと読む項目の名前は止める。
    for bad in [json!(["Bad-Name"]), json!(["teian"]), json!("x")] {
        manifest["extra_deal_properties"] = bad;
        fs::write(&manifest_path, manifest.to_string()).unwrap();
        assert!(hubspot_export::export_dir(&handoff, &mut Vec::new()).is_err());
    }
}
