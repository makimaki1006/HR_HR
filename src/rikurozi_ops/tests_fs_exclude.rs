//! 決定 11 の比べ方（`0026`）のテスト: 契約種別の半角の空白を無視して、設定の頭で始まる取引を FS の数から外す。
//!
//! テストごとに一時ディレクトリの DB を作る。値はすべて架空（取引・人はサンプルの ID）。日付は 2027 年。
//! 設定 `funnel.fs_exclude_contract_prefix` は既定の `CS-`。
//!
//! 取引ごとの契約種別:
//! - 取引 1: `CS-継続契約`（空白なし）→ 外す
//! - 取引 2: `CS - 継続契約`（ハイフンの前後に半角の空白）→ 外す
//! - 取引 3: `既存 CS - 継続契約`（頭が違う。前方一致でない）→ 外さない
//! - 取引 4: `FS - 再契約`（別の頭）→ 外さない。ただし成約だけは再契約として外す
//!   （`funnel.fs_renewal_contract_types`、2026-12-21 オーナー決定。RL39b）
//!
//! 比べ方を元に戻すと（空白を除かない）、取引 2 が外れなくなり、ここのテストが落ちる。

use super::{db, stale_export};
use rusqlite::{params, Connection};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

const NOW: &str = "2027-03-31T00:00:00Z";
const MEMBER: &str = "m-001";

/// (取引 ID, 契約種別, 出来事を入れる日)。日を取引ごとに分けて、どの取引が数えられたかを日で見る。
const CASES: [(i64, &str, &str); 4] = [
    (1, "CS-継続契約", "2027-03-01"),
    (2, "CS - 継続契約", "2027-03-02"),
    (3, "既存 CS - 継続契約", "2027-03-03"),
    (4, "FS - 再契約", "2027-03-04"),
];

/// 数えられるはずの日（取引 3・4）。
const COUNTED_DAYS: [&str; 2] = ["2027-03-03", "2027-03-04"];

fn new_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("ops.db");
    let mut conn = db::open(&path).unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    db::load_sample(&mut conn).unwrap();
    path
}

fn set_contract_type(conn: &Connection, deal_id: i64, value: &str) {
    conn.execute(
        "INSERT INTO ops_deal_properties (deal_id, name, value) VALUES (?1, 'contract_type', ?2)
         ON CONFLICT (deal_id, name) DO UPDATE SET value = excluded.value",
        params![deal_id, value],
    )
    .unwrap();
}

/// 出来事を 1 件足す（決まりの表の版 1 の出来事として）。
fn add_event(conn: &Connection, deal_id: i64, day: &str, event_type: &str) {
    conn.execute(
        "INSERT INTO ops_funnel_events
           (deal_id, member_id, event_type, occurred_at, occurred_date,
            decision_level, agreed, detail, source, source_event_key)
         VALUES (?1, ?2, ?3, ?4, ?5, 'approver', NULL, 'A', 'hubspot', ?6)",
        params![
            deal_id,
            MEMBER,
            event_type,
            format!("{day}T02:00:00Z"),
            day,
            format!("derive:v1:{event_type}:fs-exclude-{deal_id}:-")
        ],
    )
    .unwrap();
}

/// 各取引に契約種別を付け、アポ・商談実施・ヨミ・成約を 1 件ずつ足す。
fn add_cases(conn: &Connection) {
    for (deal_id, contract_type, day) in CASES {
        set_contract_type(conn, deal_id, contract_type);
        for event_type in ["appointment", "meeting_held", "yomi", "won"] {
            add_event(conn, deal_id, day, event_type);
        }
    }
}

/// ビュー `view` の列 `column` を、`MEMBER` の 2027-03 の日ごとに 1 以上のものだけ読む。
fn days(conn: &Connection, view: &str, column: &str) -> BTreeMap<String, i64> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT day, {column} FROM {view}
              WHERE member_id = ?1 AND day LIKE '2027-03-%' AND {column} > 0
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

fn expected() -> BTreeMap<String, i64> {
    COUNTED_DAYS
        .iter()
        .map(|day| (day.to_string(), 1))
        .collect()
}

#[test]
fn 予実のビューは空白の有無によらず頭で外す() {
    let dir = tempfile::tempdir().unwrap();
    let conn = db::open(&new_db(&dir)).unwrap();
    add_cases(&conn);

    for column in ["appointments", "meetings_held", "yomi"] {
        assert_eq!(
            days(&conn, "ops_v_member_daily_metrics", column),
            expected(),
            "ops_v_member_daily_metrics の {column}"
        );
    }
    // 成約: 取引 4（`FS - 再契約`）は再契約として外し、取引 3 だけ。
    assert_eq!(
        days(&conn, "ops_v_member_daily_metrics", "won"),
        BTreeMap::from([("2027-03-03".to_string(), 1)]),
        "ops_v_member_daily_metrics の won"
    );
}

#[test]
fn 商談の役職とヨミとアポの質のビューも同じく外す() {
    let dir = tempfile::tempdir().unwrap();
    let conn = db::open(&new_db(&dir)).unwrap();
    add_cases(&conn);

    for (view, column) in [
        ("ops_v_member_daily_meeting_levels", "meetings_held"),
        ("ops_v_member_daily_yomi_levels", "yomi"),
        ("ops_v_member_daily_appointment_quality", "appointments"),
    ] {
        assert_eq!(days(&conn, view, column), expected(), "{view} の {column}");
    }
}

#[test]
fn 設定の値が空白だけなら外さない() {
    let dir = tempfile::tempdir().unwrap();
    let conn = db::open(&new_db(&dir)).unwrap();
    add_cases(&conn);
    conn.execute(
        "UPDATE ops_settings SET value = ' ' WHERE key = 'funnel.fs_exclude_contract_prefix'",
        [],
    )
    .unwrap();

    let all: BTreeMap<String, i64> = CASES
        .iter()
        .map(|(_, _, day)| (day.to_string(), 1))
        .collect();
    assert_eq!(
        days(&conn, "ops_v_member_daily_metrics", "appointments"),
        all
    );
}

/// 更新漏れの候補（`stale_export.rs`）も同じ比べ方で外す。
#[test]
fn 更新漏れの候補も空白の有無によらず頭で外す() {
    let dir = tempfile::tempdir().unwrap();
    let path = new_db(&dir);
    let conn = db::open(&path).unwrap();

    // どれもアポのステージ（版 1: 21724969 / 52035886）にいて、商談予定日が 10 日前を過ぎた取引。
    for (deal_id, contract_type, _) in CASES {
        let hubspot_deal_id = format!("fs-exclude-d-{deal_id}");
        conn.execute(
            "INSERT INTO ops_deals
               (deal_id, hubspot_deal_id, company_id, name, pipeline, stage, owner_member_id, created_at)
             VALUES (?1, ?2, NULL, ?3, '21724969', '52035886', ?4, '2027-03-01T00:00:00Z')",
            params![
                1000 + deal_id,
                hubspot_deal_id,
                format!("架空取引_{deal_id}"),
                MEMBER
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ops_deal_properties (deal_id, name, value)
             VALUES (?1, 'scheduled_business_meeting_date', '2027-03-10')",
            params![1000 + deal_id],
        )
        .unwrap();
        set_contract_type(&conn, 1000 + deal_id, contract_type);
    }

    let out = dir.path().join("stale");
    stale_export::export_stale(&conn, "2027-03-31", &out).unwrap();
    let text = fs::read_to_string(out.join("stale_deals.csv")).unwrap();
    let ids: Vec<&str> = text
        .lines()
        .skip(1)
        .filter_map(|line| line.split(',').nth(2))
        .collect();
    assert_eq!(ids, vec!["fs-exclude-d-3", "fs-exclude-d-4"]);
}
