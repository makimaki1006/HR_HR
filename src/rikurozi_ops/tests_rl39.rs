//! RL39 のテスト: 商談・成約の数え方（再商談・直接作った取引・継続と再契約）。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL39-meeting-won-counting.md`
//!
//! テストごとに一時ディレクトリの DB を作る（`migrate` → `load_sample` → 下の取引を足す → `derive_funnel_events(1)`）。
//! 値はすべて架空（取引は `rl39-…`、人はサンプルの `m-002`）。日付は 2027 年の 2 月・3 月（サンプルの 1 月と重ならない）。
//! 時刻はどれも UTC の 01:00 前後なので、日本時間の業務日は同じ日。
//!
//! ステージ（決まりの表の版 1）:
//! - `21724969`/`52035886` アポ日確定（アポ）
//! - `21724969`/`52035887` 商談実施、`52035890` Bヨミ、`52035891` Aヨミ（商談・ヨミ）
//! - `21724969`/`52017683` 受注（商談・成約）
//! - `62583420` 商談済リード（どのステージでも商談。商談パイプラインから移ると失注）

use super::{db, derive, summary_export};
use rusqlite::{params, Connection};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const NOW: &str = "2027-03-31T00:00:00Z";
const MEMBER: &str = "m-002";

const APO: (&str, &str) = ("21724969", "52035886");
const MEETING: (&str, &str) = ("21724969", "52035887");
const YOMI_B: (&str, &str) = ("21724969", "52035890");
const YOMI_A: (&str, &str) = ("21724969", "52035891");
const WON: (&str, &str) = ("21724969", "52017683");
const LEAD: (&str, &str) = ("62583420", "rl39-lead");
const NEW_LEAD: (&str, &str) = ("913508269", "rl39-new-lead");

/// 取引（主キー, 作成時刻, 契約種別, ステージの記録 (pipeline, stage), 入った時刻）。
type Deal = (
    i64,
    &'static str,
    Option<&'static str>,
    &'static [((&'static str, &'static str), &'static str)],
);

const DEALS: [Deal; 10] = [
    // 101: 2 月に商談 → 商談済リード → 3 月にアポへ戻って再商談 → また商談済リード → 3 月にもう一度。
    (
        101,
        "2027-02-01T01:00:00Z",
        None,
        &[
            (APO, "2027-02-01T01:00:00Z"),
            (MEETING, "2027-02-03T01:00:00Z"),
            (LEAD, "2027-02-10T01:00:00Z"),
            (APO, "2027-03-01T01:00:00Z"),
            (MEETING, "2027-03-05T01:00:00Z"),
            (LEAD, "2027-03-06T01:00:00Z"),
            (APO, "2027-03-20T01:00:00Z"),
            (MEETING, "2027-03-25T01:00:00Z"),
        ],
    ),
    // 102: Aヨミで作った取引（継続のような取引）→ 受注。
    (
        102,
        "2027-02-15T01:00:00Z",
        None,
        &[
            (YOMI_A, "2027-02-15T01:00:00Z"),
            (WON, "2027-02-20T01:00:00Z"),
        ],
    ),
    // 103: 受注で作った取引。
    (
        103,
        "2027-02-16T01:00:00Z",
        None,
        &[(WON, "2027-02-16T01:00:00Z")],
    ),
    // 104: 記録の始まりが作成より後（作成時の記録ではない）。
    (
        104,
        "2027-01-05T00:00:00Z",
        None,
        &[(MEETING, "2027-02-17T01:00:00Z")],
    ),
    // 105: 商談の段の中の進み（商談実施 → Bヨミ → 受注）。
    (
        105,
        "2027-02-01T00:00:00Z",
        None,
        &[
            (APO, "2027-02-02T01:00:00Z"),
            (MEETING, "2027-02-05T01:00:00Z"),
            (YOMI_B, "2027-03-02T01:00:00Z"),
            (WON, "2027-03-10T01:00:00Z"),
        ],
    ),
    // 106: 作成時刻の 45 秒後に商談実施で始まる（作成時の記録とみなす）。
    (
        106,
        "2027-02-18T01:00:00Z",
        None,
        &[(MEETING, "2027-02-18T01:00:45Z")],
    ),
    // 107〜110: 契約種別ごとの成約（成約の日を取引ごとに分ける）。
    (
        107,
        "2027-02-25T00:00:00Z",
        Some("新規契約"),
        &[
            (MEETING, "2027-03-11T01:00:00Z"),
            (WON, "2027-03-12T01:00:00Z"),
        ],
    ),
    (
        108,
        "2027-02-25T00:00:00Z",
        Some("継続契約"),
        &[
            (MEETING, "2027-03-11T01:00:00Z"),
            (WON, "2027-03-13T01:00:00Z"),
        ],
    ),
    (
        109,
        "2027-02-25T00:00:00Z",
        Some("再 契約"),
        &[
            (MEETING, "2027-03-11T01:00:00Z"),
            (WON, "2027-03-14T01:00:00Z"),
        ],
    ),
    (
        110,
        "2027-02-25T00:00:00Z",
        Some("既存の継続契約"),
        &[
            (MEETING, "2027-03-11T01:00:00Z"),
            (WON, "2027-03-15T01:00:00Z"),
        ],
    ),
];

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

fn new_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("ops.db");
    let mut conn = db::open(&path).unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    db::load_sample(&mut conn).unwrap();
    add_calendar(&conn);
    add_deals(&conn, &DEALS);
    path
}

/// 2027-02・2027-03 の暦（土日は休み）。サンプルの暦は 1 月だけ。
fn add_calendar(conn: &Connection) {
    let mut day = chrono::NaiveDate::from_ymd_opt(2027, 2, 1).unwrap();
    let end = chrono::NaiveDate::from_ymd_opt(2027, 3, 31).unwrap();
    while day <= end {
        use chrono::Datelike;
        let business = !matches!(day.weekday(), chrono::Weekday::Sat | chrono::Weekday::Sun);
        conn.execute(
            "INSERT OR IGNORE INTO ops_calendar_days (day, month, is_business_day, note)
             VALUES (?1, ?2, ?3, NULL)",
            params![
                day.format("%Y-%m-%d").to_string(),
                day.format("%Y-%m").to_string(),
                i64::from(business)
            ],
        )
        .unwrap();
        day = day.succ_opt().unwrap();
    }
}

fn add_deals(conn: &Connection, deals: &[Deal]) {
    for &(deal_id, created_at, contract_type, records) in deals {
        let (last_pipeline, last_stage) = records.last().unwrap().0;
        conn.execute(
            "INSERT INTO ops_deals
               (deal_id, hubspot_deal_id, company_id, name, pipeline, stage, owner_member_id, created_at)
             VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?6, ?7)",
            params![
                deal_id,
                format!("rl39-{deal_id}"),
                format!("サンプル取引{deal_id}"),
                last_pipeline,
                last_stage,
                MEMBER,
                created_at
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ops_deal_roles (deal_id, role, member_id, external_owner_id, valid_from_at)
             VALUES (?1, 'owner', ?2, NULL, '2027-01-01T00:00:00Z')",
            params![deal_id, MEMBER],
        )
        .unwrap();
        if let Some(value) = contract_type {
            conn.execute(
                "INSERT INTO ops_deal_properties (deal_id, name, value)
                 VALUES (?1, 'contract_type', ?2)",
                params![deal_id, value],
            )
            .unwrap();
        }
        for ((pipeline, stage), entered_at) in records {
            conn.execute(
                "INSERT INTO ops_deal_stage_history (deal_id, pipeline, stage, entered_at, entered_date)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![deal_id, pipeline, stage, entered_at, &entered_at[..10]],
            )
            .unwrap();
        }
    }
}

fn set_setting(conn: &Connection, key: &str, value: &str) {
    let changed = conn
        .execute(
            "UPDATE ops_settings SET value = ?2 WHERE key = ?1",
            params![key, value],
        )
        .unwrap();
    assert_eq!(changed, 1, "{key} の行が無い");
}

fn derive_v1(path: &Path) {
    let mut conn = db::open(path).unwrap();
    derive::derive_funnel_events(&mut conn, 1).unwrap();
}

/// この取引の、作った出来事（種類 → 業務日の並び）。
fn events_of(conn: &Connection, deal_id: i64) -> BTreeMap<String, Vec<String>> {
    let mut stmt = conn
        .prepare(
            "SELECT event_type, occurred_date FROM ops_funnel_events
              WHERE deal_id = ?1 AND substr(source_event_key, 1, 9) = 'derive:v1'
              ORDER BY event_type, occurred_at",
        )
        .unwrap();
    let rows = stmt
        .query_map(params![deal_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .unwrap();
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in rows {
        let (event_type, day) = row.unwrap();
        out.entry(event_type).or_default().push(day);
    }
    out
}

/// 取引の出来事のうち、`event_type` の業務日の並び（無ければ空）。
fn days_of(conn: &Connection, deal_id: i64, event_type: &str) -> Vec<String> {
    events_of(conn, deal_id)
        .remove(event_type)
        .unwrap_or_default()
}

fn strings(days: &[&str]) -> Vec<String> {
    days.iter().map(|day| day.to_string()).collect()
}

/// ビュー `view` の列 `column` を、`MEMBER` の 2027-02〜03 の日ごとに 1 以上のものだけ読む。
fn view_days(conn: &Connection, view: &str, column: &str) -> BTreeMap<String, i64> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT day, {column} FROM {view}
              WHERE member_id = ?1 AND day >= '2027-02-01' AND day <= '2027-03-31' AND {column} > 0
              ORDER BY day"
        ))
        .unwrap();
    let rows = stmt
        .query_map(params![MEMBER], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .unwrap();
    rows.map(|row| row.unwrap()).collect()
}

fn read_csv(path: &Path) -> Vec<String> {
    let bytes = fs::read(path).unwrap();
    assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF], "BOM が無い");
    String::from_utf8(bytes[3..].to_vec())
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

// ---------------------------------------------------------------------
// 1. 再商談（同じ月は 1 件、別の月は別に数える）
// ---------------------------------------------------------------------

#[test]
fn 再商談は別の月なら2件_同じ月なら1件() {
    let dir = tempfile::tempdir().unwrap();
    let path = new_db(&dir);
    derive_v1(&path);
    let conn = db::open(&path).unwrap();

    // 2 月に 1 件、3 月は 2 回入ったが 1 件（いちばん早い 3/5）。
    assert_eq!(
        days_of(&conn, 101, "meeting_held"),
        strings(&["2027-02-03", "2027-03-05"])
    );
    // 商談の source_event_key の区切りは月。
    let keys: Vec<String> = conn
        .prepare(
            "SELECT source_event_key FROM ops_funnel_events
              WHERE deal_id = 101 AND event_type = 'meeting_held' ORDER BY occurred_at",
        )
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(
        keys,
        strings(&[
            "derive:v1:meeting_held:rl39-101:2027-02",
            "derive:v1:meeting_held:rl39-101:2027-03"
        ])
    );
    // アポは入った日ごと（変えていない）。
    assert_eq!(
        days_of(&conn, 101, "appointment"),
        strings(&["2027-02-01", "2027-03-01", "2027-03-20"])
    );
}

// ---------------------------------------------------------------------
// 2. 作成時の記録（ヨミ・受注の段で直接作った取引）
// ---------------------------------------------------------------------

#[test]
fn 直接作った取引は商談に数えず_受注で作った取引は成約にも数えない() {
    let dir = tempfile::tempdir().unwrap();
    let path = new_db(&dir);
    derive_v1(&path);
    let conn = db::open(&path).unwrap();

    // 102: Aヨミで作って受注。商談 0 件・ヨミ 0 件、成約は受注に入った日の 1 件。
    assert_eq!(days_of(&conn, 102, "meeting_held"), Vec::<String>::new());
    assert_eq!(days_of(&conn, 102, "won"), strings(&["2027-02-20"]));
    assert_eq!(days_of(&conn, 102, "yomi"), Vec::<String>::new());
    // 103: 受注で作った取引は商談も成約も 0 件。
    assert!(
        events_of(&conn, 103).is_empty(),
        "{:?}",
        events_of(&conn, 103)
    );
    // 104: 記録の始まりが作成より後なら、最初の記録でも商談に数える。
    assert_eq!(
        days_of(&conn, 104, "meeting_held"),
        strings(&["2027-02-17"])
    );
    // 106: 作成時刻から 60 秒以内の最初の記録は作成時の記録。
    assert_eq!(days_of(&conn, 106, "meeting_held"), Vec::<String>::new());
}

// ---------------------------------------------------------------------
// 3. 商談の段の中の進みは再商談に数えない
// ---------------------------------------------------------------------

#[test]
fn 商談の段の中の進みは1件() {
    let dir = tempfile::tempdir().unwrap();
    let path = new_db(&dir);
    derive_v1(&path);
    let conn = db::open(&path).unwrap();

    // 2 月の商談実施だけ。3 月の Bヨミ・受注は商談の段の中の進みなので数えない。
    assert_eq!(
        days_of(&conn, 105, "meeting_held"),
        strings(&["2027-02-05"])
    );
    assert_eq!(days_of(&conn, 105, "won"), strings(&["2027-03-10"]));

    // 予実のビュー: 2 月の商談は 101・104・105 の 3 件（102・103・106 は直接作った取引）。
    let meetings = view_days(&conn, "ops_v_member_daily_metrics", "meetings_held");
    let february: i64 = meetings
        .iter()
        .filter(|(day, _)| day.starts_with("2027-02"))
        .map(|(_, n)| n)
        .sum();
    assert_eq!(february, 3, "{meetings:?}");
    // 3 月の商談は 101（3/5）と 107〜110（3/11 に 4 件）。
    assert_eq!(meetings.get("2027-03-05"), Some(&1));
    assert_eq!(meetings.get("2027-03-11"), Some(&4));
    assert_eq!(meetings.get("2027-03-25"), None);
}

// ---------------------------------------------------------------------
// 4. 継続契約・再契約は FS の成約から外し、別に出す
// ---------------------------------------------------------------------

#[test]
fn 継続と再契約の成約は別に出す() {
    let dir = tempfile::tempdir().unwrap();
    let path = new_db(&dir);
    derive_v1(&path);
    let conn = db::open(&path).unwrap();

    // won: 102（2/20）・105（3/10）・107 新規契約（3/12）・110 完全に同じでない値（3/15）。
    let won = view_days(&conn, "ops_v_member_daily_metrics", "won");
    assert_eq!(
        won,
        BTreeMap::from([
            ("2027-02-20".to_string(), 1),
            ("2027-03-10".to_string(), 1),
            ("2027-03-12".to_string(), 1),
            ("2027-03-15".to_string(), 1),
        ])
    );
    // 別に数える: 108 継続契約（3/13）・109 空白の入った再契約（3/14）。
    let renewals = view_days(&conn, "ops_v_member_daily_won_renewals", "won_renewal");
    assert_eq!(
        renewals,
        BTreeMap::from([("2027-03-13".to_string(), 1), ("2027-03-14".to_string(), 1),])
    );

    // 書き出し: won_renewal.csv（人・ユニット・部署）と progress.csv の成約。
    let out = dir.path().join("out");
    summary_export::export_summary(&conn, "2027-03", "2027-03-31", &out).unwrap();
    assert_eq!(
        read_csv(&out.join("won_renewal.csv")),
        strings(&[
            "scope_type,scope_id,won_renewal",
            "member,m-002,2",
            "unit,u-fs-1,2",
            "department,fs,2",
        ])
    );
    let progress = read_csv(&out.join("progress.csv"));
    let won_line = progress
        .iter()
        .find(|line| line.starts_with("member,m-002,won,"))
        .unwrap();
    // 3 月の成約は 105・107・110 の 3 件。
    assert_eq!(won_line.split(',').nth(4), Some("3"), "{won_line}");

    // 2 月は継続・再契約が無いので見出しだけ。
    let out_feb = dir.path().join("out-feb");
    summary_export::export_summary(&conn, "2027-02", "2027-02-26", &out_feb).unwrap();
    assert_eq!(
        read_csv(&out_feb.join("won_renewal.csv")),
        strings(&["scope_type,scope_id,won_renewal"])
    );

    // metrics.csv は 21 行のまま、商談と成約の説明に 1 文ずつ足してある。
    let metrics = read_csv(&out.join("metrics.csv"));
    assert_eq!(metrics.len(), 21);
    let note_of = |metric: &str| {
        metrics
            .iter()
            .find(|line| line.starts_with(&format!("{metric},")))
            .unwrap()
            .clone()
    };
    assert!(note_of("meetings_held").contains("再商談"));
    assert!(note_of("won").contains("won_renewal.csv"));
}

// ---------------------------------------------------------------------
// 5. 設定を戻すと今までの数え方
// ---------------------------------------------------------------------

#[test]
fn 設定を戻すと今までの数え方に戻る() {
    let dir = tempfile::tempdir().unwrap();
    let path = new_db(&dir);
    {
        let conn = db::open(&path).unwrap();
        set_setting(&conn, "funnel.meeting_held_count", "rule");
        set_setting(&conn, "funnel.skip_created_stage", "");
        set_setting(&conn, "funnel.fs_renewal_contract_types", "");
    }
    derive_v1(&path);
    let conn = db::open(&path).unwrap();

    // 1 取引 1 件（いちばん早い商談）。
    assert_eq!(
        days_of(&conn, 101, "meeting_held"),
        strings(&["2027-02-03"])
    );
    // 作成時の記録も数える。
    assert_eq!(
        days_of(&conn, 102, "meeting_held"),
        strings(&["2027-02-15"])
    );
    assert_eq!(days_of(&conn, 103, "won"), strings(&["2027-02-16"]));
    assert_eq!(
        days_of(&conn, 103, "meeting_held"),
        strings(&["2027-02-16"])
    );
    assert_eq!(
        days_of(&conn, 106, "meeting_held"),
        strings(&["2027-02-18"])
    );
    // 継続・再契約も成約に入り、別の数は 0。
    let won = view_days(&conn, "ops_v_member_daily_metrics", "won");
    assert_eq!(won.get("2027-03-13"), Some(&1));
    assert_eq!(won.get("2027-03-14"), Some(&1));
    assert!(view_days(&conn, "ops_v_member_daily_won_renewals", "won_renewal").is_empty());
}

#[test]
fn 段の外からに限り作成時の記録を外さないと直接作った取引も商談に入る() {
    // entry_month のまま作成時の記録だけ外さない: 102 は最初の記録（前の記録なし）なので段の外から入ったとみなす。
    let dir = tempfile::tempdir().unwrap();
    let path = new_db(&dir);
    {
        let conn = db::open(&path).unwrap();
        set_setting(&conn, "funnel.skip_created_stage", "won");
    }
    derive_v1(&path);
    let conn = db::open(&path).unwrap();
    assert_eq!(
        days_of(&conn, 102, "meeting_held"),
        strings(&["2027-02-15"])
    );
    // 受注で作った取引の成約は外したまま。
    assert_eq!(days_of(&conn, 103, "won"), Vec::<String>::new());
}

// ---------------------------------------------------------------------
// 6. 設定の誤り
// ---------------------------------------------------------------------

#[test]
fn 設定の行が無いか形が違うと出来事を変えない() {
    let dir = tempfile::tempdir().unwrap();
    let path = new_db(&dir);
    derive_v1(&path);
    let count = |conn: &Connection| -> i64 {
        conn.query_row("SELECT COUNT(*) FROM ops_funnel_events", [], |row| {
            row.get(0)
        })
        .unwrap()
    };
    let before = count(&db::open(&path).unwrap());

    for (key, value) in [
        ("funnel.meeting_held_count", Some("month")),
        ("funnel.meeting_held_count", None),
        ("funnel.skip_created_stage", Some("meeting_held,deal")),
        ("funnel.skip_created_stage", Some("meeting_held,,won")),
        ("funnel.skip_created_stage", None),
    ] {
        // 正しい DB の写しで 1 つだけ壊す。
        let case_dir = tempfile::tempdir().unwrap();
        let case_path = case_dir.path().join("ops.db");
        fs::copy(&path, &case_path).unwrap();
        let mut conn = db::open(&case_path).unwrap();
        match value {
            Some(value) => set_setting(&conn, key, value),
            None => {
                conn.execute("DELETE FROM ops_settings WHERE key = ?1", params![key])
                    .unwrap();
            }
        }
        let error = derive::derive_funnel_events(&mut conn, 1).unwrap_err();
        assert!(error.to_string().contains(key), "{key}: {error}");
        assert_eq!(
            count(&conn),
            before,
            "{key} が壊れているのに出来事が変わった"
        );
    }
}

// ---------------------------------------------------------------------
// 7. マイグレーションの既定
// ---------------------------------------------------------------------

#[test]
fn 手で変えた設定は0032で値も説明も書き換えない() {
    // 0031 まで当てた DB で継続・再契約の設定だけを手で変え、0032 を当てる。
    let mut conn = db::open_in_memory().unwrap();
    let before_0032: Vec<(&str, &str)> = db::MIGRATIONS
        .iter()
        .copied()
        .filter(|(name, _)| *name < "0032")
        .collect();
    db::migrate_with(&mut conn, &before_0032, NOW).unwrap();
    let hand_value = "継続契約,再契約,手で足した種別";
    conn.execute(
        "UPDATE ops_settings SET value = ?1, note = '手で書いた説明'
          WHERE key = 'funnel.fs_renewal_contract_types'",
        params![hand_value],
    )
    .unwrap();
    let note_of = |conn: &Connection, metric: &str| -> String {
        conn.query_row(
            "SELECT COALESCE(note, '') FROM ops_metric_definitions
              WHERE metric = ?1 AND valid_to_month IS NULL",
            params![metric],
            |row| row.get(0),
        )
        .unwrap()
    };
    let won_note = note_of(&conn, "won");
    db::migrate(&mut conn, NOW).unwrap();

    let setting = |key: &str| -> (String, String) {
        conn.query_row(
            "SELECT value, note FROM ops_settings WHERE key = ?1",
            params![key],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
    };
    // 手で変えた行は値も説明も残る。成約の指標の説明も足さない。
    assert_eq!(
        setting("funnel.fs_renewal_contract_types"),
        (hand_value.to_string(), "手で書いた説明".to_string())
    );
    assert_eq!(note_of(&conn, "won"), won_note);
    // 既定のままの行は値と説明を新しい既定にする。
    let (value, note) = setting("funnel.skip_created_stage");
    assert_eq!(value, "meeting_held,yomi,won");
    assert!(note.contains("2026-12-21 オーナー決定"), "{note}");
    assert!(
        note_of(&conn, "yomi").contains("作ったときの段のヨミは数えない"),
        "yomi"
    );
}

#[test]
fn マイグレーションが設定の行を既定で入れる() {
    let conn = {
        let mut conn = db::open_in_memory().unwrap();
        db::migrate(&mut conn, NOW).unwrap();
        conn
    };
    for (key, value) in [
        ("funnel.meeting_held_count", "entry_month"),
        ("funnel.skip_created_stage", "meeting_held,yomi,won"),
        (
            "funnel.fs_renewal_contract_types",
            "継続契約,再契約,FS - 再契約",
        ),
    ] {
        let found: String = conn
            .query_row(
                "SELECT value FROM ops_settings WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(found, value, "{key}");
    }
    // 決まりの表の行と版は変えない（版 1 の商談は 1 取引 1 件のまま）。
    let once_per: Vec<String> = conn
        .prepare(
            "SELECT DISTINCT once_per FROM ops_stage_event_map
              WHERE rule_version = 1 AND event_type = 'meeting_held'",
        )
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(once_per, strings(&["deal"]));
    // 継続・再契約の設定の行が無いと、予実のビューは読んだ時点でエラー。
    conn.execute(
        "DELETE FROM ops_settings WHERE key = 'funnel.fs_renewal_contract_types'",
        [],
    )
    .unwrap();
    for view in [
        "ops_v_member_daily_metrics",
        "ops_v_member_daily_won_renewals",
    ] {
        let result: rusqlite::Result<i64> =
            conn.query_row(&format!("SELECT COUNT(*) FROM {view}"), [], |row| {
                row.get(0)
            });
        assert!(result.is_err(), "{view} が設定の行なしで読めた");
    }
}

// ---------------------------------------------------------------------
// 8. 境目（RL39b）: 日本時間の月・作成時の記録の 60 秒・商談済リードからの戻り
// ---------------------------------------------------------------------

/// 境目を確かめる取引。`new_db` の取引とは別に、このテストの DB にだけ足す。
const EDGE_DEALS: [Deal; 9] = [
    // 111: 2/28 16:00 UTC（日本時間 3/1 01:00）に商談実施 → 商談済リード → 3/10 にアポから入り直す。
    // 日本時間の月なら 2 回とも 3 月なので 1 件。UTC の月で区切ると 2 月と 3 月の 2 件になる。
    (
        111,
        "2027-02-01T01:00:00Z",
        None,
        &[
            (APO, "2027-02-20T01:00:00Z"),
            (MEETING, "2027-02-28T16:00:00Z"),
            (LEAD, "2027-03-05T01:00:00Z"),
            (APO, "2027-03-08T01:00:00Z"),
            (MEETING, "2027-03-10T01:00:00Z"),
        ],
    ),
    // 112〜114: 作成時刻の 59・60・61 秒後に商談実施で始まる。
    (
        112,
        "2027-02-22T01:00:00Z",
        None,
        &[(MEETING, "2027-02-22T01:00:59Z")],
    ),
    (
        113,
        "2027-02-23T01:00:00Z",
        None,
        &[(MEETING, "2027-02-23T01:01:00Z")],
    ),
    (
        114,
        "2027-02-24T01:00:00Z",
        None,
        &[(MEETING, "2027-02-24T01:01:01Z")],
    ),
    // 115・116: 商談 → 商談済リード（失注）→ アポを通らずに商談の段へ戻る（2026-12-21 オーナー決定: 数える）。
    (
        115,
        "2027-02-01T00:00:00Z",
        None,
        &[
            (APO, "2027-02-01T01:00:00Z"),
            (MEETING, "2027-02-03T01:00:00Z"),
            (LEAD, "2027-02-10T01:00:00Z"),
            (MEETING, "2027-03-05T01:00:00Z"),
        ],
    ),
    (
        116,
        "2027-02-01T00:00:00Z",
        None,
        &[
            (APO, "2027-02-01T01:00:00Z"),
            (MEETING, "2027-02-03T01:00:00Z"),
            (NEW_LEAD, "2027-02-10T01:00:00Z"),
            // 商談済リードどうしの移りは戻りでない（数えると 3 月の 1 件が 3/2 になる）。
            (LEAD, "2027-03-02T01:00:00Z"),
            (YOMI_A, "2027-03-20T01:00:00Z"),
        ],
    ),
    // 119: 商談 → 新 商談実施済リード（失注）→ アポを通らずに商談実施へ直接戻る。
    (
        119,
        "2027-02-01T00:00:00Z",
        None,
        &[
            (APO, "2027-02-01T01:00:00Z"),
            (MEETING, "2027-02-03T01:00:00Z"),
            (NEW_LEAD, "2027-02-10T01:00:00Z"),
            (MEETING, "2027-03-05T01:00:00Z"),
        ],
    ),
    // 117: Bヨミで作り、のちに Aヨミ。作成時の段の Bヨミは数えず、Aヨミは数える。
    (
        117,
        "2027-02-26T01:00:00Z",
        None,
        &[
            (YOMI_B, "2027-02-26T01:00:00Z"),
            (YOMI_A, "2027-03-03T01:00:00Z"),
        ],
    ),
    // 118: 契約種別の頭に「FS - 」の付いた再契約。
    (
        118,
        "2027-02-25T00:00:00Z",
        Some("FS - 再契約"),
        &[
            (MEETING, "2027-03-11T01:00:00Z"),
            (WON, "2027-03-16T01:00:00Z"),
        ],
    ),
];

fn new_edge_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = new_db(dir);
    add_deals(&db::open(&path).unwrap(), &EDGE_DEALS);
    derive_v1(&path);
    path
}

fn meeting_keys(conn: &Connection, deal_id: i64) -> Vec<String> {
    conn.prepare(
        "SELECT source_event_key FROM ops_funnel_events
          WHERE deal_id = ?1 AND event_type = 'meeting_held' ORDER BY occurred_at",
    )
    .unwrap()
    .query_map(params![deal_id], |row| row.get(0))
    .unwrap()
    .map(|row| row.unwrap())
    .collect()
}

#[test]
fn 再商談の月は日本時間で区切る() {
    let dir = tempfile::tempdir().unwrap();
    let path = new_edge_db(&dir);
    let conn = db::open(&path).unwrap();

    // 2/28 16:00 UTC は日本時間 3/1。3/10 の入り直しと同じ月なので 1 件（いちばん早い 3/1）。
    assert_eq!(
        days_of(&conn, 111, "meeting_held"),
        strings(&["2027-03-01"])
    );
    assert_eq!(
        meeting_keys(&conn, 111),
        strings(&["derive:v1:meeting_held:rl39-111:2027-03"])
    );
}

#[test]
fn 作成時の記録は60秒までで61秒からは数える() {
    let dir = tempfile::tempdir().unwrap();
    let path = new_edge_db(&dir);
    let conn = db::open(&path).unwrap();

    // 59 秒・60 秒は作成時の記録なので商談に数えない。
    assert_eq!(days_of(&conn, 112, "meeting_held"), Vec::<String>::new());
    assert_eq!(days_of(&conn, 113, "meeting_held"), Vec::<String>::new());
    // 61 秒は作成時の記録でないので数える。
    assert_eq!(
        days_of(&conn, 114, "meeting_held"),
        strings(&["2027-02-24"])
    );
}

#[test]
fn 商談済リードからアポを通らずに戻った取引は再商談に数える() {
    // 2026-12-21 オーナー決定。失注の行き先から失注の元のパイプラインへ戻った記録は段の外から入ったとみなす。
    let dir = tempfile::tempdir().unwrap();
    let path = new_edge_db(&dir);
    let conn = db::open(&path).unwrap();

    // 失注（商談パイプラインから商談済リード・新 商談実施済リードへ）は数える。
    for deal_id in [115, 116, 119] {
        assert_eq!(
            days_of(&conn, deal_id, "lost"),
            strings(&["2027-02-10"]),
            "{deal_id}"
        );
    }
    // 115: 商談済リード → 商談実施（3/5）は再商談。
    assert_eq!(
        days_of(&conn, 115, "meeting_held"),
        strings(&["2027-02-03", "2027-03-05"])
    );
    // 119: 新 商談実施済リード → 商談実施（3/5）も再商談。
    assert_eq!(
        days_of(&conn, 119, "meeting_held"),
        strings(&["2027-02-03", "2027-03-05"])
    );
    // 116: 新 商談実施済リード → 商談済リード（3/2）は戻りでなく、Aヨミ（3/20）が再商談。
    assert_eq!(
        days_of(&conn, 116, "meeting_held"),
        strings(&["2027-02-03", "2027-03-20"])
    );
}

#[test]
fn 作成時の段のヨミは数えず_頭にエフエスの付いた再契約は成約から外す() {
    let dir = tempfile::tempdir().unwrap();
    let path = new_edge_db(&dir);
    let conn = db::open(&path).unwrap();

    // 117: Bヨミで作った取引。作成時の Bヨミは数えず、のちの Aヨミは数える。
    assert_eq!(days_of(&conn, 117, "yomi"), strings(&["2027-03-03"]));
    // 118: 「FS - 再契約」の成約（3/16）は won に入らず、別に出す。
    assert_eq!(days_of(&conn, 118, "won"), strings(&["2027-03-16"]));
    let won = view_days(&conn, "ops_v_member_daily_metrics", "won");
    assert_eq!(won.get("2027-03-16"), None, "{won:?}");
    let renewals = view_days(&conn, "ops_v_member_daily_won_renewals", "won_renewal");
    assert_eq!(renewals.get("2027-03-16"), Some(&1), "{renewals:?}");
}
