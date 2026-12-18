//! RL04 のテスト。
//!
//! テストごとに一時ディレクトリの DB を作る
//! （`migrate` → `load_sample` → `ingest_file(rl04.jsonl)` → `derive_funnel_events(1)` → `match_calls`）。
//! `now` は `2027-01-13T03:00:00Z` に固定する。
//! サンプルの値はすべて架空（仕様書の `fixtures/ingest/rl04.jsonl`）。

use super::{call_match, cli, db, derive, ingest, time};
use chrono::{DateTime, Utc};
use rusqlite::types::Value;
use rusqlite::{params, Connection};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

const NOW: &str = "2027-01-13T03:00:00Z";

/// `derive-events` の出力（event_type の名前の順）。
const EXPECTED_CLI_OUTPUT: &str =
    "appointment=5\nappointment_cancelled=1\ncontact=2\nlost=1\nmeeting_held=3\nwon=1\nyomi=1\n";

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

/// migrate → load_sample → ingest_file(rl04.jsonl) まで。
fn ingested_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = sample_db(dir);
    {
        let mut conn = db::open(&path).unwrap();
        ingest::ingest_file(&mut conn, &fixture("rl04.jsonl"), NOW).unwrap();
    }
    path
}

/// さらに derive_funnel_events(1) まで。
fn derived_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = ingested_db(dir);
    {
        let mut conn = db::open(&path).unwrap();
        derive::derive_funnel_events(&mut conn, 1).unwrap();
    }
    path
}

/// 結果を行ごとに文字列にして返す（NULL は空文字）。
fn rows(conn: &Connection, sql: &str) -> Vec<Vec<String>> {
    let mut stmt = conn.prepare(sql).unwrap();
    let column_count = stmt.column_count();
    let mut query = stmt.query(rusqlite::params![]).unwrap();
    let mut out = Vec::new();
    while let Some(row) = query.next().unwrap() {
        let mut values = Vec::with_capacity(column_count);
        for i in 0..column_count {
            let value: Value = row.get(i).unwrap();
            values.push(match value {
                Value::Null => String::new(),
                Value::Integer(n) => n.to_string(),
                Value::Real(f) => f.to_string(),
                Value::Text(t) => t,
                Value::Blob(_) => "<blob>".to_string(),
            });
        }
        out.push(values);
    }
    out
}

fn query(path: &Path, sql: &str) -> Vec<Vec<String>> {
    let conn = db::open(path).unwrap();
    rows(&conn, sql)
}

fn count(path: &Path, sql: &str) -> i64 {
    let conn = db::open(path).unwrap();
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn to_strings(rows: &[Vec<&str>]) -> Vec<Vec<String>> {
    rows.iter()
        .map(|row| row.iter().map(|s| s.to_string()).collect())
        .collect()
}

/// 作った出来事（`derive:v{版}:` で始まるもの）。
/// `(取引, event_type, 業務日, member_id, decision_level, agreed, detail)`。
fn derived_events(path: &Path, version: i64) -> Vec<Vec<String>> {
    query(
        path,
        &format!(
            "SELECT d.hubspot_deal_id, e.event_type, e.occurred_date, COALESCE(e.member_id, ''),
                    COALESCE(e.decision_level, ''), COALESCE(e.agreed, ''), COALESCE(e.detail, '')
               FROM ops_funnel_events e
               JOIN ops_deals d ON d.deal_id = e.deal_id
              WHERE substr(e.source_event_key, 1, length('derive:v{version}:')) = 'derive:v{version}:'
              ORDER BY d.hubspot_deal_id, e.occurred_at, e.event_type"
        ),
    )
}

/// 手で入れた出来事（RL01 のサンプル）。derive の前後で変わらないことを確かめる。
const MANUAL_EVENTS_SQL: &str =
    "SELECT e.source_event_key, e.event_type, e.occurred_at, e.occurred_date,
        COALESCE(e.member_id, ''), COALESCE(e.decision_level, ''), COALESCE(e.agreed, ''),
        COALESCE(e.detail, ''), e.source
   FROM ops_funnel_events e
  WHERE substr(e.source_event_key, 1, 8) <> 'derive:v'
  ORDER BY e.source_event_key";

/// 決まりの表の版 1 の行を、版 `version` として写す（テスト用）。
fn copy_rules_to_version(path: &Path, version: i64) {
    let conn = db::open(path).unwrap();
    conn.execute(
        "INSERT INTO ops_stage_event_map
           (rule_version, pipeline, stage, from_pipeline, event_type, decision_level, agreed, detail,
            credit_role, credit_date_property, once_per)
         SELECT ?1, pipeline, stage, from_pipeline, event_type, decision_level, agreed, detail,
                credit_role, credit_date_property, once_per
           FROM ops_stage_event_map
          WHERE rule_version = 1",
        params![version],
    )
    .unwrap();
}

fn set_rule_version(path: &Path, value: &str) {
    let conn = db::open(path).unwrap();
    conn.execute(
        "UPDATE ops_settings SET value = ?1 WHERE key = 'funnel.rule_version'",
        params![value],
    )
    .unwrap();
}

/// `ops_v_member_daily_metrics` の 1 行（9 指標）。
fn daily_metrics(path: &Path, day: &str, member_id: &str) -> Option<Vec<String>> {
    query(
        path,
        &format!(
            "SELECT day, member_id, COALESCE(unit_id, ''), calls, connected_calls, contacts,
                    decision_maker_contacts, appointments, meetings_held, yomi, won, lost
               FROM ops_v_member_daily_metrics
              WHERE day = '{day}' AND member_id = '{member_id}'"
        ),
    )
    .into_iter()
    .next()
}

fn metric(path: &Path, day: &str, member_id: &str, index: usize) -> String {
    let row = daily_metrics(path, day, member_id)
        .unwrap_or_else(|| panic!("{day} の {member_id} の行がありません"));
    row[index].clone()
}

fn run_cli(args: &[&str], now: &str) -> (i32, String, String) {
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = cli::run(&args, now, &mut out, &mut err);
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

// ---------------------------------------------------------------------
// 決まりの表
// ---------------------------------------------------------------------

#[test]
fn 決まりの表の版1は32行() {
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);

    assert_eq!(
        count(
            &path,
            "SELECT COUNT(*) FROM ops_stage_event_map WHERE rule_version = 1"
        ),
        32
    );
    assert_eq!(
        query(
            &path,
            "SELECT event_type, COUNT(*) FROM ops_stage_event_map
              WHERE rule_version = 1 GROUP BY event_type ORDER BY event_type"
        ),
        to_strings(&[
            vec!["appointment", "2"],
            vec!["appointment_cancelled", "2"],
            vec!["contact", "10"],
            vec!["lost", "2"],
            vec!["meeting_held", "11"],
            vec!["won", "1"],
            vec!["yomi", "4"],
        ])
    );
    // 取得日を見るのはアポの 2 行だけ。
    assert_eq!(
        query(
            &path,
            "SELECT event_type, pipeline, stage, credit_role, credit_date_property
               FROM ops_stage_event_map
              WHERE rule_version = 1 AND credit_date_property IS NOT NULL
              ORDER BY credit_date_property"
        ),
        to_strings(&[
            vec![
                "appointment",
                "21724969",
                "52035886",
                "appointment_setter",
                "aposyutokubi"
            ],
            vec![
                "appointment",
                "753186575",
                "1095457875",
                "bpo_appointment_setter",
                "bpo_appo_date"
            ],
        ])
    );
    // 失注は、直前が商談パイプラインのときだけ。
    assert_eq!(
        query(
            &path,
            "SELECT pipeline, COALESCE(stage, ''), from_pipeline, once_per
               FROM ops_stage_event_map
              WHERE rule_version = 1 AND event_type = 'lost' ORDER BY pipeline"
        ),
        to_strings(&[
            vec!["62583420", "", "21724969", "deal"],
            vec!["913508269", "", "21724969", "deal"],
        ])
    );
}

// ---------------------------------------------------------------------
// 作った出来事
// ---------------------------------------------------------------------

/// 仕様書の表（取引, event_type, 業務日, member, decision_level, agreed, detail）。
fn expected_events() -> Vec<Vec<String>> {
    to_strings(&[
        vec![
            "r4-d-1",
            "contact",
            "2027-01-05",
            "m-002",
            "decider",
            "",
            "",
        ],
        vec!["r4-d-1", "appointment", "2027-01-05", "m-001", "", "", ""],
        vec![
            "r4-d-1",
            "appointment_cancelled",
            "2027-01-06",
            "m-001",
            "",
            "",
            "",
        ],
        vec!["r4-d-1", "appointment", "2027-01-07", "m-001", "", "", ""],
        vec![
            "r4-d-1",
            "meeting_held",
            "2027-01-08",
            "m-002",
            "approver",
            "",
            "",
        ],
        vec!["r4-d-1", "yomi", "2027-01-09", "m-002", "decider", "1", "C"],
        vec!["r4-d-1", "won", "2027-01-12", "m-005", "", "", ""],
        vec!["r4-d-2", "contact", "2027-01-06", "m-004", "", "", ""],
        vec!["r4-d-2", "appointment", "2027-01-06", "m-004", "", "", ""],
        vec!["r4-d-2", "meeting_held", "2027-01-08", "m-002", "", "", ""],
        vec!["r4-d-3", "appointment", "2027-01-05", "m-001", "", "", ""],
        vec!["r4-d-3", "meeting_held", "2027-01-06", "m-003", "", "", ""],
        vec!["r4-d-3", "lost", "2027-01-09", "m-003", "", "", ""],
        vec!["r4-d-3", "appointment", "2027-02-02", "m-003", "", "", ""],
    ])
}

#[test]
fn 作った出来事は14件() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);
    {
        let mut conn = db::open(&path).unwrap();
        let summary = derive::derive_funnel_events(&mut conn, 1).unwrap();
        assert_eq!(summary.created, 14);
        assert_eq!(
            summary
                .by_event_type
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>(),
            vec![
                "appointment=5",
                "appointment_cancelled=1",
                "contact=2",
                "lost=1",
                "meeting_held=3",
                "won=1",
                "yomi=1",
            ]
        );
    }

    assert_eq!(derived_events(&path, 1), expected_events());
}

#[test]
fn 計上の取引からは作らない() {
    let dir = tempfile::tempdir().unwrap();
    let path = derived_db(&dir);

    // r4-d-4 は r4-d-1 から作られた計上の取引（accounting の to 側）。
    assert_eq!(
        count(
            &path,
            "SELECT COUNT(*) FROM ops_funnel_events e JOIN ops_deals d ON d.deal_id = e.deal_id
              WHERE d.hubspot_deal_id = 'r4-d-4'"
        ),
        0
    );
    // 計上パイプラインに入っても、元の取引にだけ商談が 1 件ある。
    assert_eq!(
        count(
            &path,
            "SELECT COUNT(*) FROM ops_funnel_events e JOIN ops_deals d ON d.deal_id = e.deal_id
              WHERE e.event_type = 'meeting_held' AND d.hubspot_deal_id IN ('r4-d-1', 'r4-d-4')"
        ),
        1
    );
}

#[test]
fn 手で入れた出来事は変わらない() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);
    let before = query(&path, MANUAL_EVENTS_SQL);
    assert_eq!(before.len(), 10);

    {
        let mut conn = db::open(&path).unwrap();
        derive::derive_funnel_events(&mut conn, 1).unwrap();
    }

    assert_eq!(query(&path, MANUAL_EVENTS_SQL), before);
}

#[test]
fn ステージの記録の確かめ() {
    let dir = tempfile::tempdir().unwrap();
    let path = derived_db(&dir);
    let events = derived_events(&path, 1);

    let of = |deal: &str, event_type: &str, date: &str| -> Option<Vec<String>> {
        events
            .iter()
            .find(|row| row[0] == deal && row[1] == event_type && row[2] == date)
            .cloned()
    };

    // 01-05 は接触のステージが 3 つ（決定者 ×2・区分は項目から）あっても接触 1 件。
    // 区分はいちばん早いもの（決定者）。
    assert_eq!(
        of("r4-d-1", "contact", "2027-01-05").unwrap(),
        vec![
            "r4-d-1",
            "contact",
            "2027-01-05",
            "m-002",
            "decider",
            "",
            ""
        ]
    );
    // 別の日のアポは別に数える（2 件）。キャンセルはアポを減らさない。
    assert!(of("r4-d-1", "appointment", "2027-01-05").is_some());
    assert!(of("r4-d-1", "appointment", "2027-01-07").is_some());
    assert!(of("r4-d-1", "appointment_cancelled", "2027-01-06").is_some());
    // 成約はその時点の担当（01-10 に替わった m-005）。商談はその前なので m-002。
    assert_eq!(of("r4-d-1", "won", "2027-01-12").unwrap()[3], "m-005");
    assert_eq!(
        of("r4-d-1", "meeting_held", "2027-01-08").unwrap()[3],
        "m-002"
    );
    // 納品管理に移っても商談は 2 回目を作らない。
    assert_eq!(
        events
            .iter()
            .filter(|row| row[0] == "r4-d-1" && row[1] == "meeting_held")
            .count(),
        1
    );
    // 商談済リードに移ると失注（直前が商談パイプラインのとき）。
    assert_eq!(
        of("r4-d-3", "lost", "2027-01-09").unwrap(),
        vec!["r4-d-3", "lost", "2027-01-09", "m-003", "", "", ""]
    );
    // bpo_51 は true の記録からだけ接触を作る（false の記録は数えない）。
    assert_eq!(
        events
            .iter()
            .filter(|row| row[0] == "r4-d-2" && row[1] == "contact")
            .count(),
        1
    );
    // r4-d-3 の 01-05 のアポは取得日が同じ月なので取得者、02-02 の入り直しは前の月なので取引担当。
    assert_eq!(
        of("r4-d-3", "appointment", "2027-01-05").unwrap()[3],
        "m-001"
    );
    assert_eq!(
        of("r4-d-3", "appointment", "2027-02-02").unwrap()[3],
        "m-003"
    );
}

#[test]
fn 出来事はsource_event_keyで一意になる() {
    let dir = tempfile::tempdir().unwrap();
    let path = derived_db(&dir);

    assert_eq!(
        query(
            &path,
            "SELECT source_event_key, COUNT(*) FROM ops_funnel_events
              WHERE substr(source_event_key, 1, 8) = 'derive:v'
              GROUP BY source_event_key HAVING COUNT(*) > 1"
        ),
        Vec::<Vec<String>>::new()
    );
    assert_eq!(
        query(
            &path,
            "SELECT DISTINCT source FROM ops_funnel_events
              WHERE substr(source_event_key, 1, 8) = 'derive:v'"
        ),
        to_strings(&[vec!["hubspot"]])
    );
}

// ---------------------------------------------------------------------
// 作り直し
// ---------------------------------------------------------------------

#[test]
fn もう一度流しても同じ結果になる() {
    let dir = tempfile::tempdir().unwrap();
    let path = derived_db(&dir);
    let first = derived_events(&path, 1);

    {
        let mut conn = db::open(&path).unwrap();
        let summary = derive::derive_funnel_events(&mut conn, 1).unwrap();
        assert_eq!(summary.created, 14);
    }

    assert_eq!(derived_events(&path, 1), first);
    assert_eq!(derived_events(&path, 1), expected_events());
}

#[test]
fn 取引担当の付け替えを反映する() {
    let dir = tempfile::tempdir().unwrap();
    let path = derived_db(&dir);

    {
        let conn = db::open(&path).unwrap();
        conn.execute(
            "INSERT INTO ops_deal_roles (deal_id, role, member_id, external_owner_id, valid_from_at)
             VALUES (
               (SELECT deal_id FROM ops_deals WHERE hubspot_deal_id = 'r4-d-3'),
               'owner', 'm-001', NULL, '2027-01-08T00:00:00Z')",
            [],
        )
        .unwrap();
    }
    {
        let mut conn = db::open(&path).unwrap();
        derive::derive_funnel_events(&mut conn, 1).unwrap();
    }

    let events = derived_events(&path, 1);
    let member = |event_type: &str, date: &str| -> String {
        events
            .iter()
            .find(|row| row[0] == "r4-d-3" && row[1] == event_type && row[2] == date)
            .unwrap_or_else(|| panic!("{event_type} {date} がありません"))[3]
            .clone()
    };
    // 01-08 以降の取引担当は m-001。
    assert_eq!(member("lost", "2027-01-09"), "m-001");
    assert_eq!(member("appointment", "2027-02-02"), "m-001");
    // 01-05 のアポ（取得者）と 01-06 の商談（その時点の取引担当）は変わらない。
    assert_eq!(member("appointment", "2027-01-05"), "m-001");
    assert_eq!(member("meeting_held", "2027-01-06"), "m-003");
}

#[test]
fn 日次の集計に入る() {
    let dir = tempfile::tempdir().unwrap();
    let path = derived_db(&dir);

    // appointments は 7 列目、won は 10 列目。
    assert_eq!(metric(&path, "2027-01-05", "m-001", 7), "2");
    assert_eq!(metric(&path, "2027-01-12", "m-005", 10), "1");
}

// ---------------------------------------------------------------------
// 版
// ---------------------------------------------------------------------

#[test]
fn 版が無ければエラーで何も消さない() {
    let dir = tempfile::tempdir().unwrap();
    let path = derived_db(&dir);

    {
        let mut conn = db::open(&path).unwrap();
        let error = derive::derive_funnel_events(&mut conn, 3).unwrap_err();
        assert_eq!(format!("{error:#}"), "決まりの表に版 3 の行がありません");
    }

    assert_eq!(derived_events(&path, 1).len(), 14);
    assert_eq!(derived_events(&path, 1), expected_events());
}

#[test]
fn 作った出来事が無い種類も0件で出力する() {
    // RL01 のサンプルだけ（ステージの記録も bpo_51 の履歴も無い）ので、出来事は 1 件もできない。
    let dir = tempfile::tempdir().unwrap();
    let path = sample_db(&dir);

    {
        let mut conn = db::open(&path).unwrap();
        let summary = derive::derive_funnel_events(&mut conn, 1).unwrap();
        assert_eq!(summary.created, 0);
        // 7 種類すべてが 0 件で入る（作らなかった種類も出力する）。
        assert_eq!(
            summary
                .by_event_type
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>(),
            vec![
                "appointment=0",
                "appointment_cancelled=0",
                "contact=0",
                "lost=0",
                "meeting_held=0",
                "won=0",
                "yomi=0",
            ]
        );
    }

    let db_arg = path.to_string_lossy().to_string();
    let (code, out, err) = run_cli(&["derive-events", "--db", &db_arg], NOW);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        out,
        "appointment=0\nappointment_cancelled=0\ncontact=0\nlost=0\nmeeting_held=0\nwon=0\nyomi=0\n"
    );
}

#[test]
fn 別の版で作っても二重に数えない() {
    let dir = tempfile::tempdir().unwrap();
    let path = derived_db(&dir);
    copy_rules_to_version(&path, 2);

    {
        let mut conn = db::open(&path).unwrap();
        let summary = derive::derive_funnel_events(&mut conn, 2).unwrap();
        assert_eq!(summary.created, 14);
    }

    // 版 1 の 14 件は残り、版 2 が 14 件できる。
    assert_eq!(derived_events(&path, 1), expected_events());
    assert_eq!(derived_events(&path, 2).len(), 14);

    // 集計に使う版が 1 のあいだも、2 に変えても、2 件のまま。
    assert_eq!(metric(&path, "2027-01-05", "m-001", 7), "2");
    set_rule_version(&path, "2");
    assert_eq!(metric(&path, "2027-01-05", "m-001", 7), "2");
}

#[test]
fn cliのderive_eventsは設定の版で作る() {
    let dir = tempfile::tempdir().unwrap();
    let path = derived_db(&dir);
    copy_rules_to_version(&path, 2);

    // --rule-version を付けなければ、ops_settings の funnel.rule_version の版で作る。
    // 設定は 1 なので、版 1 を作り直し、版 2 はできない。
    let db_arg = path.to_string_lossy().to_string();
    let (code, out, err) = run_cli(&["derive-events", "--db", &db_arg], NOW);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, EXPECTED_CLI_OUTPUT);
    assert_eq!(derived_events(&path, 2).len(), 0);
    assert_eq!(derived_events(&path, 1), expected_events());

    // 設定を 2 にすると、版 2 を作る（版 1 は残る）。
    set_rule_version(&path, "2");
    let (code, out, err) = run_cli(&["derive-events", "--db", &db_arg], NOW);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, EXPECTED_CLI_OUTPUT);
    assert_eq!(derived_events(&path, 2).len(), 14);
    assert_eq!(derived_events(&path, 1).len(), 14);

    // --rule-version を付けたときは、その版で作る。
    let (code, out, err) = run_cli(
        &["derive-events", "--db", &db_arg, "--rule-version", "1"],
        NOW,
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, EXPECTED_CLI_OUTPUT);

    // 決まりの行が無い版はエラー（終了コード 1）で、既存の出来事は消えない。
    let (code, _out, err) = run_cli(
        &["derive-events", "--db", &db_arg, "--rule-version", "3"],
        NOW,
    );
    assert_eq!(code, 1);
    assert_eq!(err, "決まりの表に版 3 の行がありません\n");
    assert_eq!(derived_events(&path, 1).len(), 14);
    assert_eq!(derived_events(&path, 2).len(), 14);
}

// ---------------------------------------------------------------------
// 照合
// ---------------------------------------------------------------------

/// `ops_call_matches` の (Zoom 側の source_activity_id, HubSpot 側の source_activity_id)。
fn call_matches(path: &Path) -> Vec<Vec<String>> {
    query(
        path,
        "SELECT z.source_activity_id, h.source_activity_id, m.method, m.matched_at
           FROM ops_call_matches m
           JOIN ops_activities z ON z.activity_id = m.zoom_activity_id
           JOIN ops_activities h ON h.activity_id = m.hubspot_activity_id
          ORDER BY z.source_activity_id",
    )
}

#[test]
fn 照合で1組だけ対応する() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);

    {
        let mut conn = db::open(&path).unwrap();
        let summary = call_match::match_calls(&mut conn, NOW).unwrap();
        assert_eq!(summary.matched, 1);
        assert_eq!(summary.ambiguous, 1);
    }

    // r4-zc-2 は差 150 秒だが、より近い r4-zc-1 が先に取る。
    // r4-zc-3 は 181 秒で入らない。r4-zc-4 は人が違う。
    // r4-zc-5 は r4-hc-3・r4-hc-4 とどちらも差 60 秒で、取引が違うので付けない。
    assert_eq!(
        call_matches(&path),
        to_strings(&[vec!["r4-zc-1", "r4-hc-1", "tail9_3min:v1", NOW]])
    );
    // 架電の deal_id は書き換えない。
    assert_eq!(
        count(
            &path,
            "SELECT COUNT(*) FROM ops_activities
              WHERE source = 'zoom_phone' AND source_activity_id LIKE 'r4-zc-%' AND deal_id IS NOT NULL"
        ),
        0
    );
}

#[test]
fn 照合をもう一度呼ぶと新しい対応は付かない() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);
    {
        let mut conn = db::open(&path).unwrap();
        call_match::match_calls(&mut conn, NOW).unwrap();
        let summary = call_match::match_calls(&mut conn, NOW).unwrap();
        assert_eq!(summary.matched, 0);
        // r4-zc-5 は毎回 ambiguous 1。
        assert_eq!(summary.ambiguous, 1);
    }

    assert_eq!(
        call_matches(&path),
        to_strings(&[vec!["r4-zc-1", "r4-hc-1", "tail9_3min:v1", NOW]])
    );
}

#[test]
fn 照合のビューは業務日ごと人ごとに出す() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);
    {
        let mut conn = db::open(&path).unwrap();
        call_match::match_calls(&mut conn, NOW).unwrap();
    }

    assert_eq!(
        query(
            &path,
            "SELECT member_id, zoom_calls, hubspot_calls, matched, zoom_only, hubspot_only
               FROM ops_v_call_reconciliation
              WHERE day = '2027-01-13' ORDER BY member_id"
        ),
        to_strings(&[
            vec!["m-002", "2", "2", "0", "2", "2"],
            vec!["m-003", "3", "2", "1", "2", "1"],
        ])
    );
}

#[test]
fn 訂正で消えた対応は付け直される() {
    let dir = tempfile::tempdir().unwrap();
    let path = ingested_db(&dir);
    {
        let mut conn = db::open(&path).unwrap();
        call_match::match_calls(&mut conn, NOW).unwrap();
    }

    // RL03 の取り込みが消すのと同じ状態にする（対応が消えるだけ）。
    {
        let conn = db::open(&path).unwrap();
        conn.execute("DELETE FROM ops_call_matches", []).unwrap();
    }
    {
        let mut conn = db::open(&path).unwrap();
        let summary = call_match::match_calls(&mut conn, NOW).unwrap();
        assert_eq!(summary.matched, 1);
        assert_eq!(summary.ambiguous, 1);
    }

    assert_eq!(
        call_matches(&path),
        to_strings(&[vec!["r4-zc-1", "r4-hc-1", "tail9_3min:v1", NOW]])
    );
}

// ---------------------------------------------------------------------
// 照合の単体（小さな DB を組み立てる）
// ---------------------------------------------------------------------

/// migrate → load_sample したメモリ上の DB。
fn memory_db() -> Connection {
    let mut conn = db::open_in_memory().unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    db::load_sample(&mut conn).unwrap();
    conn
}

/// 外向きの通話を 1 本入れる。
fn insert_call(
    conn: &Connection,
    source: &str,
    external_id: &str,
    member_id: &str,
    tail: &str,
    occurred_at: &str,
    deal_id: Option<i64>,
) {
    conn.execute(
        "INSERT INTO ops_activities
           (source, source_activity_id, activity_type, member_id, deal_id, occurred_at, occurred_date,
            direction, call_result, counterpart_tail)
         VALUES (?1, ?2, 'call', ?3, ?4, ?5, ?6, 'outbound', 'connected', ?7)",
        params![
            source,
            external_id,
            member_id,
            deal_id,
            occurred_at,
            time::jst_date(occurred_at).unwrap(),
            tail
        ],
    )
    .unwrap();
}

fn activity_id(conn: &Connection, source: &str, external_id: &str) -> i64 {
    conn.query_row(
        "SELECT activity_id FROM ops_activities WHERE source = ?1 AND source_activity_id = ?2",
        params![source, external_id],
        |row| row.get(0),
    )
    .unwrap()
}

fn matched_pairs(conn: &Connection) -> Vec<(String, String)> {
    let mut stmt = conn
        .prepare(
            "SELECT z.source_activity_id, h.source_activity_id
               FROM ops_call_matches m
               JOIN ops_activities z ON z.activity_id = m.zoom_activity_id
               JOIN ops_activities h ON h.activity_id = m.hubspot_activity_id
              ORDER BY z.source_activity_id, h.source_activity_id",
        )
        .unwrap();
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .unwrap();
    rows.map(|row| row.unwrap()).collect()
}

#[test]
fn 差がちょうど180秒の組は対応する() {
    let mut conn = memory_db();
    insert_call(
        &conn,
        "zoom_phone",
        "z1",
        "m-001",
        "000000001",
        "2027-01-13T01:00:00Z",
        None,
    );
    insert_call(
        &conn,
        "hubspot",
        "h1",
        "m-001",
        "000000001",
        "2027-01-13T01:03:00Z",
        None,
    );

    let summary = call_match::match_calls(&mut conn, NOW).unwrap();
    assert_eq!(summary.matched, 1);
    assert_eq!(summary.ambiguous, 0);
    assert_eq!(
        matched_pairs(&conn),
        vec![("z1".to_string(), "h1".to_string())]
    );
}

#[test]
fn 差が181秒の組は対応しない() {
    let mut conn = memory_db();
    insert_call(
        &conn,
        "zoom_phone",
        "z1",
        "m-001",
        "000000001",
        "2027-01-13T01:00:00Z",
        None,
    );
    insert_call(
        &conn,
        "hubspot",
        "h1",
        "m-001",
        "000000001",
        "2027-01-13T01:03:01Z",
        None,
    );

    let summary = call_match::match_calls(&mut conn, NOW).unwrap();
    assert_eq!(summary.matched, 0);
    assert_eq!(summary.ambiguous, 0);
    assert_eq!(matched_pairs(&conn), Vec::new());
}

#[test]
fn 差が同じで取引も同じならactivity_idの小さい方が先() {
    let mut conn = memory_db();
    // 同じ取引の HubSpot 側の通話が 2 本（どちらも差 60 秒）。
    insert_call(
        &conn,
        "zoom_phone",
        "z1",
        "m-001",
        "000000001",
        "2027-01-13T01:00:00Z",
        None,
    );
    insert_call(
        &conn,
        "hubspot",
        "h1",
        "m-001",
        "000000001",
        "2027-01-13T00:59:00Z",
        Some(1),
    );
    insert_call(
        &conn,
        "hubspot",
        "h2",
        "m-001",
        "000000001",
        "2027-01-13T01:01:00Z",
        Some(1),
    );
    assert!(activity_id(&conn, "hubspot", "h1") < activity_id(&conn, "hubspot", "h2"));

    let summary = call_match::match_calls(&mut conn, NOW).unwrap();
    assert_eq!(summary.matched, 1);
    assert_eq!(summary.ambiguous, 0);
    assert_eq!(
        matched_pairs(&conn),
        vec![("z1".to_string(), "h1".to_string())]
    );
}

#[test]
fn 差が同じで取引が違うならどちらも付けない() {
    let mut conn = memory_db();
    // 片方だけ取引が NULL でも「違う」。（どちらも差 60 秒）
    insert_call(
        &conn,
        "zoom_phone",
        "z1",
        "m-001",
        "000000001",
        "2027-01-13T01:00:00Z",
        None,
    );
    insert_call(
        &conn,
        "hubspot",
        "h1",
        "m-001",
        "000000001",
        "2027-01-13T00:59:00Z",
        Some(1),
    );
    insert_call(
        &conn,
        "hubspot",
        "h2",
        "m-001",
        "000000001",
        "2027-01-13T01:01:00Z",
        None,
    );

    let summary = call_match::match_calls(&mut conn, NOW).unwrap();
    assert_eq!(summary.matched, 0);
    assert_eq!(summary.ambiguous, 1);
    assert_eq!(matched_pairs(&conn), Vec::new());

    // 付けなかった HubSpot 側の候補は、ほかの架電に使える（z2 と h1 は差 120 秒）。
    insert_call(
        &conn,
        "zoom_phone",
        "z2",
        "m-001",
        "000000001",
        "2027-01-13T00:57:00Z",
        None,
    );
    let summary = call_match::match_calls(&mut conn, NOW).unwrap();
    assert_eq!(summary.matched, 1);
    assert_eq!(summary.ambiguous, 1);
    assert_eq!(
        matched_pairs(&conn),
        vec![("z2".to_string(), "h1".to_string())]
    );
}

#[test]
fn 架電1本は通話1本にだけ対応する() {
    let mut conn = memory_db();
    // 架電 2 本・通話 1 本（どちらも差 60 秒）。
    insert_call(
        &conn,
        "zoom_phone",
        "z1",
        "m-001",
        "000000001",
        "2027-01-13T01:00:00Z",
        None,
    );
    insert_call(
        &conn,
        "zoom_phone",
        "z2",
        "m-001",
        "000000001",
        "2027-01-13T01:00:00Z",
        None,
    );
    insert_call(
        &conn,
        "hubspot",
        "h1",
        "m-001",
        "000000001",
        "2027-01-13T00:59:00Z",
        Some(1),
    );

    let summary = call_match::match_calls(&mut conn, NOW).unwrap();
    assert_eq!(summary.matched, 1);
    assert_eq!(summary.ambiguous, 0);
    // activity_id の小さい z1 が先に取る。
    assert_eq!(
        matched_pairs(&conn),
        vec![("z1".to_string(), "h1".to_string())]
    );
}

#[test]
fn 人が違う・番号が違う・内向きは候補にならない() {
    let mut conn = memory_db();
    insert_call(
        &conn,
        "zoom_phone",
        "z1",
        "m-001",
        "000000001",
        "2027-01-13T01:00:00Z",
        None,
    );
    insert_call(
        &conn,
        "hubspot",
        "h-other",
        "m-002",
        "000000001",
        "2027-01-13T01:00:00Z",
        None,
    );
    insert_call(
        &conn,
        "hubspot",
        "h-tail",
        "m-001",
        "000000002",
        "2027-01-13T01:00:00Z",
        None,
    );
    // 内向きは照合の対象外。
    conn.execute(
        "INSERT INTO ops_activities
           (source, source_activity_id, activity_type, member_id, occurred_at, occurred_date,
            direction, call_result, counterpart_tail)
         VALUES ('hubspot', 'h-inbound', 'call', 'm-001', '2027-01-13T01:00:00Z', '2027-01-13',
                 'inbound', 'connected', '000000001')",
        [],
    )
    .unwrap();

    let summary = call_match::match_calls(&mut conn, NOW).unwrap();
    assert_eq!(summary.matched, 0);
    assert_eq!(summary.ambiguous, 0);
    assert_eq!(matched_pairs(&conn), Vec::new());
}

#[test]
fn 時刻の形が違えば照合しない() {
    let mut conn = memory_db();
    let error = call_match::match_calls(&mut conn, "2027-01-13 03:00:00").unwrap_err();
    assert!(format!("{error:#}").contains("時刻の形が違います"));
    assert_eq!(matched_pairs(&conn), Vec::new());
}

// ---------------------------------------------------------------------
// 候補の組を絞っても結果が変わらないこと
// ---------------------------------------------------------------------

/// 照合の対象の通話（答え合わせ用）。
struct RefCall {
    activity_id: i64,
    external_id: String,
    member_id: String,
    tail: String,
    at: DateTime<Utc>,
    deal_id: Option<i64>,
}

fn ref_calls(conn: &Connection, source: &str) -> Vec<RefCall> {
    let mut stmt = conn
        .prepare(
            "SELECT activity_id, source_activity_id, member_id, counterpart_tail, occurred_at, deal_id
               FROM ops_activities
              WHERE source = ?1 AND activity_type = 'call' AND direction = 'outbound'
                AND member_id IS NOT NULL AND counterpart_tail IS NOT NULL
              ORDER BY activity_id",
        )
        .unwrap();
    let rows = stmt
        .query_map(params![source], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<i64>>(5)?,
            ))
        })
        .unwrap();
    let mut calls = Vec::new();
    for row in rows {
        let (activity_id, external_id, member_id, tail, occurred_at, deal_id) = row.unwrap();
        calls.push(RefCall {
            activity_id,
            external_id,
            member_id,
            tail,
            at: time::parse_utc(&occurred_at).unwrap(),
            deal_id,
        });
    }
    calls
}

/// 候補の組を **総当たり** で作って、仕様書の決め方で対応させた結果。
/// `match_calls`（候補の組を絞る実装）の答え合わせ用。
fn reference_result(conn: &Connection) -> (Vec<(String, String)>, usize) {
    let zoom = ref_calls(conn, "zoom_phone");
    let hubspot = ref_calls(conn, "hubspot");

    // (差の秒数, Zoom 側の activity_id, HubSpot 側の activity_id, HubSpot 側の deal_id)
    let mut pairs: Vec<(i64, i64, i64, Option<i64>)> = Vec::new();
    for z in &zoom {
        for h in &hubspot {
            if z.member_id != h.member_id || z.tail != h.tail {
                continue;
            }
            let diff = (z.at - h.at).num_seconds().abs();
            if diff <= 180 {
                pairs.push((diff, z.activity_id, h.activity_id, h.deal_id));
            }
        }
    }
    pairs.sort_by_key(|pair| (pair.0, pair.1, pair.2));

    let mut used_zoom: HashSet<i64> = HashSet::new();
    let mut used_hubspot: HashSet<i64> = HashSet::new();
    let mut matched: Vec<(i64, i64)> = Vec::new();
    let mut ambiguous = 0usize;
    for (diff, z, h, deal) in &pairs {
        if used_zoom.contains(z) || used_hubspot.contains(h) {
            continue;
        }
        let conflict = pairs.iter().any(|other| {
            other.1 == *z
                && other.0 == *diff
                && other.2 != *h
                && !used_hubspot.contains(&other.2)
                && other.3 != *deal
        });
        used_zoom.insert(*z);
        if conflict {
            ambiguous += 1;
            continue;
        }
        used_hubspot.insert(*h);
        matched.push((*z, *h));
    }

    let names: HashMap<i64, String> = zoom
        .iter()
        .chain(hubspot.iter())
        .map(|call| (call.activity_id, call.external_id.clone()))
        .collect();
    let mut result: Vec<(String, String)> = matched
        .into_iter()
        .map(|(z, h)| (names[&z].clone(), names[&h].clone()))
        .collect();
    result.sort();
    (result, ambiguous)
}

#[test]
fn 候補の組を絞っても総当たりと同じ結果になる() {
    let mut conn = memory_db();

    // 5 人 × 4 番号 × 12 時刻。HubSpot に記録されない架電（照合できないまま溜まるもの）も混ぜる。
    let members = ["m-001", "m-002", "m-003", "m-004", "m-005"];
    let tails = ["000000001", "000000002", "000000003", "000000004"];
    for member in members {
        for tail in tails {
            for hour in 1..=12 {
                let deal = match hour % 3 {
                    0 => Some(1),
                    1 => Some(2),
                    _ => None,
                };
                // 対応の組（差 30 秒）と、窓の端（差 180 秒）。
                insert_call(
                    &conn,
                    "hubspot",
                    &format!("h-{member}-{tail}-{hour}"),
                    member,
                    tail,
                    &format!("2027-01-13T{hour:02}:00:00Z"),
                    deal,
                );
                insert_call(
                    &conn,
                    "zoom_phone",
                    &format!("z-{member}-{tail}-{hour}"),
                    member,
                    tail,
                    &format!("2027-01-13T{hour:02}:00:30Z"),
                    None,
                );
                insert_call(
                    &conn,
                    "zoom_phone",
                    &format!("z2-{member}-{tail}-{hour}"),
                    member,
                    tail,
                    &format!("2027-01-13T{hour:02}:03:00Z"),
                    None,
                );
                // 4 時間に 1 度は、同じ差（30 秒）で取引が違う候補を足す（決めきれない組）。
                if hour % 4 == 0 {
                    insert_call(
                        &conn,
                        "hubspot",
                        &format!("h2-{member}-{tail}-{hour}"),
                        member,
                        tail,
                        &format!("2027-01-13T{hour:02}:01:00Z"),
                        Some(3),
                    );
                }
                // 照合できない架電（相手番号が同じでも窓の外）。
                insert_call(
                    &conn,
                    "zoom_phone",
                    &format!("zu-{member}-{tail}-{hour}"),
                    member,
                    tail,
                    &format!("2027-01-13T{hour:02}:30:00Z"),
                    None,
                );
            }
        }
    }

    let (expected, expected_ambiguous) = reference_result(&conn);
    // 答え合わせになる組が実際にあること。
    assert!(
        expected.len() > 100,
        "対応した組が少なすぎます: {}",
        expected.len()
    );
    assert!(expected_ambiguous > 0, "決めきれない組がありません");

    let summary = call_match::match_calls(&mut conn, NOW).unwrap();
    assert_eq!(summary.matched as usize, expected.len());
    assert_eq!(summary.ambiguous as usize, expected_ambiguous);
    assert_eq!(matched_pairs(&conn), expected);
}
