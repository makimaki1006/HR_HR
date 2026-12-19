//! RL23 のテスト。
//!
//! テストごとに一時ディレクトリの DB を作る。サンプルの値はすべて架空
//! （仕様書 `docs/rikurozi_ops/tasks/RL23-export-stale-deals.md` の期待値）。
//!
//! - DB は `db::open` → `db::migrate` → `db::load_sample`。取引・ステージの記録・項目・担当・出来事は
//!   テストの中で直接入れる。
//! - アポのステージは、決まりの表の版 1 の `event_type = 'appointment'` の行
//!   （パイプライン `21724969`・ステージ `52035886`）。
//! - `as_of` = `2027-01-31`、設定は既定（`stale.meeting_grace_days` = 2・`stale.no_date_days` = 14）。

use super::{cli, db, stale_export};
use rusqlite::{params, Connection};
use std::fs;
use std::path::{Path, PathBuf};

/// `migrate` に渡す `now`。
const NOW: &str = "2027-01-31T00:00:00Z";
/// 書き出しの `as_of`。
const AS_OF: &str = "2027-01-31";
/// 決まりの表の版 1 でアポになるパイプラインとステージ。
const APPOINTMENT_PIPELINE: &str = "21724969";
const APPOINTMENT_STAGE: &str = "52035886";
/// 決まりの表の版 1 でアポでないステージ（商談実施）。
const MEETING_STAGE: &str = "52035887";

/// `stale_deals.csv` の見出し。
const DEALS_HEADER: &str = "kind,deal_id,hubspot_deal_id,pipeline,stage,stage_entered_date,meeting_date,days_overdue,member_id,appointment_member_id";
/// `stale_summary.csv` の見出し。
const SUMMARY_HEADER: &str = "scope_type,scope_id,meeting_overdue,meeting_date_missing";

/// 設定のキー。
const KEY_MEETING_GRACE_DAYS: &str = "stale.meeting_grace_days";
const KEY_NO_DATE_DAYS: &str = "stale.no_date_days";

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

/// テストで入れる取引 1 件。
struct DealSpec {
    deal_id: i64,
    hubspot_deal_id: &'static str,
    /// 今のステージ。
    stage: &'static str,
    /// 今のステージに入った日（`ops_deal_stage_history` に入れる）。`None` なら記録なし。
    entered_date: Option<&'static str>,
    /// 商談予定日の項目の値。`None` なら行なし。
    meeting_date: Option<&'static str>,
    /// 契約種別の項目の値。`None` なら行なし。
    contract_type: Option<&'static str>,
    /// 取引の担当。`None` なら担当なし。
    owner: Option<&'static str>,
}

/// 仕様書の表の取引 A〜J（`deal_id` は A〜J の順）。
fn spec_deals() -> Vec<DealSpec> {
    vec![
        // A: 商談予定日 2027-01-20（11 日前）→ meeting_overdue。
        DealSpec {
            deal_id: 101,
            hubspot_deal_id: "rl23-d-a",
            stage: APPOINTMENT_STAGE,
            entered_date: Some("2027-01-10"),
            meeting_date: Some("2027-01-20"),
            contract_type: None,
            owner: Some("m-002"),
        },
        // B: 商談予定日は日本時間 2027-01-29。+2 日 = 01-31 は as_of より前ではない → 候補でない。
        DealSpec {
            deal_id: 102,
            hubspot_deal_id: "rl23-d-b",
            stage: APPOINTMENT_STAGE,
            entered_date: Some("2027-01-10"),
            meeting_date: Some("2027-01-29T01:00:00Z"),
            contract_type: None,
            owner: Some("m-002"),
        },
        // C: UTC では 01-28 だが日本時間では 01-29 の 1 時 → 候補でない。
        DealSpec {
            deal_id: 103,
            hubspot_deal_id: "rl23-d-c",
            stage: APPOINTMENT_STAGE,
            entered_date: Some("2027-01-10"),
            meeting_date: Some("2027-01-28T16:00:00Z"),
            contract_type: None,
            owner: Some("m-003"),
        },
        // D: 商談予定日なし・入った日 2027-01-10（21 日前）→ meeting_date_missing。
        DealSpec {
            deal_id: 104,
            hubspot_deal_id: "rl23-d-d",
            stage: APPOINTMENT_STAGE,
            entered_date: Some("2027-01-10"),
            meeting_date: None,
            contract_type: None,
            owner: Some("m-005"),
        },
        // E: 商談予定日なし・入った日 2027-01-20（11 日前）→ 候補でない。
        DealSpec {
            deal_id: 105,
            hubspot_deal_id: "rl23-d-e",
            stage: APPOINTMENT_STAGE,
            entered_date: Some("2027-01-20"),
            meeting_date: None,
            contract_type: None,
            owner: Some("m-005"),
        },
        // F: アポのステージにいない → 候補でない。
        DealSpec {
            deal_id: 106,
            hubspot_deal_id: "rl23-d-f",
            stage: MEETING_STAGE,
            entered_date: Some("2027-01-10"),
            meeting_date: Some("2027-01-12"),
            contract_type: None,
            owner: Some("m-002"),
        },
        // G: 契約種別が `CS-` で始まる → 候補でない。
        DealSpec {
            deal_id: 107,
            hubspot_deal_id: "rl23-d-g",
            stage: APPOINTMENT_STAGE,
            entered_date: Some("2027-01-10"),
            meeting_date: Some("2027-01-12"),
            contract_type: Some("CS-継続"),
            owner: Some("m-002"),
        },
        // H: 商談予定日が形でない・担当なし → meeting_date_missing、`member_id` は空。
        DealSpec {
            deal_id: 108,
            hubspot_deal_id: "rl23-d-h",
            stage: APPOINTMENT_STAGE,
            entered_date: Some("2027-01-10"),
            meeting_date: Some("不明"),
            contract_type: None,
            owner: None,
        },
        // I: ステージの記録なし・商談予定日 2027-01-20 → meeting_overdue、`stage_entered_date` は空。
        DealSpec {
            deal_id: 109,
            hubspot_deal_id: "rl23-d-i",
            stage: APPOINTMENT_STAGE,
            entered_date: None,
            meeting_date: Some("2027-01-20"),
            contract_type: None,
            owner: Some("m-002"),
        },
        // J: ステージの記録なし・商談予定日なし → 候補でない。
        DealSpec {
            deal_id: 110,
            hubspot_deal_id: "rl23-d-j",
            stage: APPOINTMENT_STAGE,
            entered_date: None,
            meeting_date: None,
            contract_type: None,
            owner: Some("m-002"),
        },
    ]
}

/// 取引・ステージの記録・項目・担当を直接入れる。
fn add_deals(conn: &Connection, deals: &[DealSpec]) {
    for spec in deals {
        conn.execute(
            "INSERT INTO ops_deals
               (deal_id, hubspot_deal_id, company_id, name, pipeline, stage, owner_member_id, created_at)
             VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?6, '2027-01-04T00:00:00Z')",
            params![
                spec.deal_id,
                spec.hubspot_deal_id,
                format!("架空取引_{}", spec.hubspot_deal_id),
                APPOINTMENT_PIPELINE,
                spec.stage,
                spec.owner
            ],
        )
        .unwrap();

        if let Some(entered_date) = spec.entered_date {
            // 日本時間 11:00（UTC 02:00）に入った記録。
            conn.execute(
                "INSERT INTO ops_deal_stage_history (deal_id, pipeline, stage, entered_at, entered_date)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    spec.deal_id,
                    APPOINTMENT_PIPELINE,
                    spec.stage,
                    format!("{entered_date}T02:00:00Z"),
                    entered_date
                ],
            )
            .unwrap();
        }

        if let Some(meeting_date) = spec.meeting_date {
            conn.execute(
                "INSERT INTO ops_deal_properties (deal_id, name, value)
                 VALUES (?1, 'scheduled_business_meeting_date', ?2)",
                params![spec.deal_id, meeting_date],
            )
            .unwrap();
        }

        if let Some(contract_type) = spec.contract_type {
            conn.execute(
                "INSERT INTO ops_deal_properties (deal_id, name, value) VALUES (?1, 'contract_type', ?2)",
                params![spec.deal_id, contract_type],
            )
            .unwrap();
        }

        if let Some(owner) = spec.owner {
            conn.execute(
                "INSERT INTO ops_deal_roles (deal_id, role, member_id, external_owner_id, valid_from_at)
                 VALUES (?1, 'owner', ?2, NULL, '2027-01-04T00:00:00Z')",
                params![spec.deal_id, owner],
            )
            .unwrap();
        }
    }
}

/// アポの出来事（`appointment_member_id` の元）を直接入れる。
///
/// - A（101）: 2027-01-05 の m-004 と 2027-01-09 の m-001 → 最新は m-001。
/// - D（104）: 2027-01-08 の m-005。
/// - I（109）: 2027-01-06 の担当なし（NULL）。
fn add_appointment_events(conn: &Connection) {
    let events = [
        (101, Some("m-004"), "2027-01-05T02:00:00Z", "2027-01-05"),
        (101, Some("m-001"), "2027-01-09T02:00:00Z", "2027-01-09"),
        (104, Some("m-005"), "2027-01-08T02:00:00Z", "2027-01-08"),
        (109, None, "2027-01-06T02:00:00Z", "2027-01-06"),
    ];
    for (index, (deal_id, member_id, occurred_at, occurred_date)) in events.iter().enumerate() {
        conn.execute(
            "INSERT INTO ops_funnel_events
               (deal_id, member_id, event_type, occurred_at, occurred_date, source, source_event_key)
             VALUES (?1, ?2, 'appointment', ?3, ?4, 'manual', ?5)",
            params![
                deal_id,
                member_id,
                occurred_at,
                occurred_date,
                format!("rl23-ev-{index}")
            ],
        )
        .unwrap();
    }
}

/// migrate → load_sample → 取引 A〜J と出来事。
fn stale_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("ops.db");
    {
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW).unwrap();
        db::load_sample(&mut conn).unwrap();
        add_deals(&conn, &spec_deals());
        add_appointment_events(&conn);
    }
    path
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

fn export(path: &Path, out_dir: &Path) -> stale_export::StaleExport {
    let conn = db::open(path).unwrap();
    stale_export::export_stale(&conn, AS_OF, out_dir).unwrap()
}

fn set_setting(path: &Path, key: &str, value: &str) {
    let conn = db::open(path).unwrap();
    conn.execute(
        "UPDATE ops_settings SET value = ?1 WHERE key = ?2",
        params![value, key],
    )
    .unwrap();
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
// 1. stale_deals.csv の行と並び
// ---------------------------------------------------------------------

/// 1. `stale_deals.csv` が A・I・D・H の 4 行で、並びは A → I → D → H
///    （`meeting_overdue` が先、同じ種類は日数の大きい順 → `deal_id`）。I の `stage_entered_date` は空。
#[test]
fn stale_deals_csv_は候補4行_並びはkind_日数_取引id() {
    let dir = tempfile::tempdir().unwrap();
    let path = stale_db(&dir);
    let out = dir.path().join("out");
    let summary = export(&path, &out);

    assert_eq!(summary.deals, 4);
    assert_eq!(
        read_csv(&out.join("stale_deals.csv")),
        vec![
            DEALS_HEADER.to_string(),
            "meeting_overdue,101,rl23-d-a,21724969,52035886,2027-01-10,2027-01-20,11,m-002,m-001"
                .to_string(),
            "meeting_overdue,109,rl23-d-i,21724969,52035886,,2027-01-20,11,m-002,".to_string(),
            "meeting_date_missing,104,rl23-d-d,21724969,52035886,2027-01-10,,21,m-005,m-005"
                .to_string(),
            "meeting_date_missing,108,rl23-d-h,21724969,52035886,2027-01-10,,21,,".to_string(),
        ]
    );
}

// ---------------------------------------------------------------------
// 2. stale_summary.csv
// ---------------------------------------------------------------------

/// 2. `stale_summary.csv` が `member,m-002,2,0`・`member,m-005,0,1`・`unit,u-fs-1,2,0`・
///    `unit,u-fs-2,0,1`・`department,,0,1`・`department,fs,2,1` の順。
#[test]
fn stale_summary_csv_は人_ユニット_部署ごとの数() {
    let dir = tempfile::tempdir().unwrap();
    let path = stale_db(&dir);
    let out = dir.path().join("out");
    export(&path, &out);

    assert_eq!(
        read_csv(&out.join("stale_summary.csv")),
        vec![
            SUMMARY_HEADER.to_string(),
            "member,m-002,2,0".to_string(),
            "member,m-005,0,1".to_string(),
            "unit,u-fs-1,2,0".to_string(),
            "unit,u-fs-2,0,1".to_string(),
            "department,,0,1".to_string(),
            "department,fs,2,1".to_string(),
        ]
    );
}

// ---------------------------------------------------------------------
// 3. 設定の値（[仮]）
// ---------------------------------------------------------------------

/// 3. `stale.meeting_grace_days` を `0` にすると、B と C も `meeting_overdue`（どちらも日本時間 01-29 なので
///    2 日）になり、`stale_deals.csv` は 6 行。`stale.no_date_days` を消すとエラーで何も書かない。
#[test]
fn 設定の値で候補が変わる_設定が無ければ何も書かない() {
    let dir = tempfile::tempdir().unwrap();
    let path = stale_db(&dir);

    set_setting(&path, KEY_MEETING_GRACE_DAYS, "0");
    let out = dir.path().join("out-grace-0");
    let summary = export(&path, &out);

    assert_eq!(summary.deals, 6);
    assert_eq!(
        read_csv(&out.join("stale_deals.csv")),
        vec![
            DEALS_HEADER.to_string(),
            // meeting_overdue: 日数の大きい順（11 日 → 2 日）、同じ日数は deal_id の順。
            "meeting_overdue,101,rl23-d-a,21724969,52035886,2027-01-10,2027-01-20,11,m-002,m-001"
                .to_string(),
            "meeting_overdue,109,rl23-d-i,21724969,52035886,,2027-01-20,11,m-002,".to_string(),
            "meeting_overdue,102,rl23-d-b,21724969,52035886,2027-01-10,2027-01-29,2,m-002,"
                .to_string(),
            "meeting_overdue,103,rl23-d-c,21724969,52035886,2027-01-10,2027-01-29,2,m-003,"
                .to_string(),
            "meeting_date_missing,104,rl23-d-d,21724969,52035886,2027-01-10,,21,m-005,m-005"
                .to_string(),
            "meeting_date_missing,108,rl23-d-h,21724969,52035886,2027-01-10,,21,,".to_string(),
        ]
    );

    // 設定の行を消すと、設定の名前を含む文のエラーで何も書かない。
    {
        let conn = db::open(&path).unwrap();
        conn.execute(
            "DELETE FROM ops_settings WHERE key = ?1",
            params![KEY_NO_DATE_DAYS],
        )
        .unwrap();
        let out_missing = dir.path().join("out-missing");
        let error = stale_export::export_stale(&conn, AS_OF, &out_missing)
            .unwrap_err()
            .to_string();
        assert!(error.contains(KEY_NO_DATE_DAYS), "{error}");
        assert!(!out_missing.exists(), "設定が無いののに書いた");
    }

    // CLI でも同じ（終了コード 1）。
    let out_cli = dir.path().join("out-cli-missing");
    let (code, stdout, stderr) = run_cli(
        &[
            "export-stale",
            "--db",
            path.to_str().unwrap(),
            "--as-of",
            AS_OF,
            "--out-dir",
            out_cli.to_str().unwrap(),
        ],
        NOW,
    );
    assert_eq!(code, 1, "{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains(KEY_NO_DATE_DAYS), "{stderr}");
    assert!(!out_cli.exists(), "設定が無いののに書いた");
}

/// 3-2. 設定の形が違えば（0 以上の整数でなければ）エラーで何も書かない。
#[test]
fn 設定の形が違えば_何も書かない() {
    let dir = tempfile::tempdir().unwrap();
    let path = stale_db(&dir);

    // (meeting_grace_days, no_date_days, エラーになる設定のキー)。片方だけ形を変える。
    for (grace_days, no_date_days, key) in [
        ("-1", "14", KEY_MEETING_GRACE_DAYS),
        ("2.5", "14", KEY_MEETING_GRACE_DAYS),
        ("2", "十四", KEY_NO_DATE_DAYS),
        ("2", "14 ", KEY_NO_DATE_DAYS),
    ] {
        set_setting(&path, KEY_MEETING_GRACE_DAYS, grace_days);
        set_setting(&path, KEY_NO_DATE_DAYS, no_date_days);
        let conn = db::open(&path).unwrap();
        let out = dir
            .path()
            .join(format!("out-{key}-{grace_days}-{no_date_days}"));
        let error = stale_export::export_stale(&conn, AS_OF, &out)
            .unwrap_err()
            .to_string();
        assert!(error.contains(key), "{error}");
        assert!(!out.exists(), "設定の形が違うのに書いた");
    }
}

// ---------------------------------------------------------------------
// 4. 担当の付け替え（as_of より後）
// ---------------------------------------------------------------------

/// 4. A の担当を 2027-02-05 に m-003 へ付け替える行を足しても、`as_of` = `2027-01-31` の
///    `member_id` は m-002 のまま（`as_of` の終わりより前の最新の行を使う）。
#[test]
fn as_of_より後の付け替えは反映しない() {
    let dir = tempfile::tempdir().unwrap();
    let path = stale_db(&dir);
    {
        let conn = db::open(&path).unwrap();
        conn.execute(
            "INSERT INTO ops_deal_roles (deal_id, role, member_id, external_owner_id, valid_from_at)
             VALUES (101, 'owner', 'm-003', NULL, '2027-02-05T00:00:00Z')",
            [],
        )
        .unwrap();
    }

    let out = dir.path().join("out");
    export(&path, &out);
    let lines = read_csv(&out.join("stale_deals.csv"));
    assert_eq!(
        lines[1],
        "meeting_overdue,101,rl23-d-a,21724969,52035886,2027-01-10,2027-01-20,11,m-002,m-001"
    );
}

// ---------------------------------------------------------------------
// 5. CLI の終了コード
// ---------------------------------------------------------------------

/// 5. CLI: 引数が足りなければ終了コード 2、`--as-of 2027/01/31` は 1。普通は 0 で `deals=N`。
#[test]
fn cli_の終了コード() {
    let dir = tempfile::tempdir().unwrap();
    let path = stale_db(&dir);
    let db_path = path.to_str().unwrap();

    // 引数が足りない → 2。
    let (code, stdout, stderr) = run_cli(&["export-stale", "--db", db_path], NOW);
    assert_eq!(code, 2, "{stderr}");
    assert!(stdout.is_empty(), "{stdout}");

    // `--out-dir` の値が無い → 2（引数を読む段階で止まる）。
    let (code, _, stderr) = run_cli(
        &[
            "export-stale",
            "--db",
            db_path,
            "--as-of",
            AS_OF,
            "--out-dir",
        ],
        NOW,
    );
    assert_eq!(code, 2, "{stderr}");

    // 知らない引数（`--foo x`）→ 2。
    let out_unknown = dir.path().join("out-unknown");
    let (code, stdout, stderr) = run_cli(
        &[
            "export-stale",
            "--db",
            db_path,
            "--as-of",
            AS_OF,
            "--out-dir",
            out_unknown.to_str().unwrap(),
            "--foo",
            "x",
        ],
        NOW,
    );
    assert_eq!(code, 2, "{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(!out_unknown.exists(), "知らない引数なのに書いた");

    // as_of の形が違う → 1（読んだあとの値の検査）。
    let out_bad = dir.path().join("out-bad");
    let (code, stdout, stderr) = run_cli(
        &[
            "export-stale",
            "--db",
            db_path,
            "--as-of",
            "2027/01/31",
            "--out-dir",
            out_bad.to_str().unwrap(),
        ],
        NOW,
    );
    assert_eq!(code, 1, "{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(!out_bad.exists(), "as_of の形が違うのに書いた");

    // 普通 → 0 で deals=4。
    let out = dir.path().join("out");
    let (code, stdout, stderr) = run_cli(
        &[
            "export-stale",
            "--db",
            db_path,
            "--as-of",
            AS_OF,
            "--out-dir",
            out.to_str().unwrap(),
        ],
        NOW,
    );
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, "deals=4\n");
}

// ---------------------------------------------------------------------
// 6. 仕様書の表に無い形の確かめ（書き出しの決まり）
// ---------------------------------------------------------------------

/// 6-1. 商談予定日の値の形: `YYYY-MM-DD`・`Z` 付き（秒の端数あり）・時差付きは日本時間の日付、
///      空・NULL・時差の無い日時は「無い」。
#[test]
fn 商談予定日の値の形() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ops.db");
    {
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW).unwrap();
        db::load_sample(&mut conn).unwrap();
        let deals = vec![
            // 秒の端数ありの Z 付き → 日本時間 2027-01-20（11 日前）→ meeting_overdue。
            DealSpec {
                deal_id: 201,
                hubspot_deal_id: "rl23-d-201",
                stage: APPOINTMENT_STAGE,
                entered_date: Some("2027-01-10"),
                meeting_date: Some("2027-01-20T05:00:00.000Z"),
                contract_type: None,
                owner: Some("m-002"),
            },
            // 時差付き（+09:00）→ 日本時間 2027-01-29 → 候補でない。
            DealSpec {
                deal_id: 202,
                hubspot_deal_id: "rl23-d-202",
                stage: APPOINTMENT_STAGE,
                entered_date: Some("2027-01-10"),
                meeting_date: Some("2027-01-29T01:00:00+09:00"),
                contract_type: None,
                owner: Some("m-002"),
            },
            // 空文字 → 「無い」→ meeting_date_missing（21 日）。
            DealSpec {
                deal_id: 203,
                hubspot_deal_id: "rl23-d-203",
                stage: APPOINTMENT_STAGE,
                entered_date: Some("2027-01-10"),
                meeting_date: Some(""),
                contract_type: None,
                owner: Some("m-002"),
            },
            // 時差の無い日時 → 「無い」→ meeting_date_missing（21 日）。
            DealSpec {
                deal_id: 204,
                hubspot_deal_id: "rl23-d-204",
                stage: APPOINTMENT_STAGE,
                entered_date: Some("2027-01-10"),
                meeting_date: Some("2027-01-20T05:00:00"),
                contract_type: None,
                owner: Some("m-002"),
            },
            // 入った日が as_of より後 → 対象にしない。
            DealSpec {
                deal_id: 205,
                hubspot_deal_id: "rl23-d-205",
                stage: APPOINTMENT_STAGE,
                entered_date: Some("2027-02-01"),
                meeting_date: Some("2027-01-20"),
                contract_type: None,
                owner: Some("m-002"),
            },
        ];
        add_deals(&conn, &deals);
        // 値が NULL の項目（取り込みは `null` の項目をそのまま行にする）。
        conn.execute(
            "INSERT INTO ops_deals
               (deal_id, hubspot_deal_id, company_id, name, pipeline, stage, owner_member_id, created_at)
             VALUES (206, 'rl23-d-206', NULL, '架空取引_rl23-d-206', ?1, ?2, 'm-002', '2027-01-04T00:00:00Z')",
            params![APPOINTMENT_PIPELINE, APPOINTMENT_STAGE],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ops_deal_stage_history (deal_id, pipeline, stage, entered_at, entered_date)
             VALUES (206, ?1, ?2, '2027-01-10T02:00:00Z', '2027-01-10')",
            params![APPOINTMENT_PIPELINE, APPOINTMENT_STAGE],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ops_deal_properties (deal_id, name, value)
             VALUES (206, 'scheduled_business_meeting_date', NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ops_deal_roles (deal_id, role, member_id, external_owner_id, valid_from_at)
             VALUES (206, 'owner', 'm-002', NULL, '2027-01-04T00:00:00Z')",
            [],
        )
        .unwrap();
    }

    let out = dir.path().join("out");
    let summary = export(&path, &out);
    assert_eq!(summary.deals, 4);
    assert_eq!(
        read_csv(&out.join("stale_deals.csv")),
        vec![
            DEALS_HEADER.to_string(),
            "meeting_overdue,201,rl23-d-201,21724969,52035886,2027-01-10,2027-01-20,11,m-002,"
                .to_string(),
            "meeting_date_missing,203,rl23-d-203,21724969,52035886,2027-01-10,,21,m-002,"
                .to_string(),
            "meeting_date_missing,204,rl23-d-204,21724969,52035886,2027-01-10,,21,m-002,"
                .to_string(),
            "meeting_date_missing,206,rl23-d-206,21724969,52035886,2027-01-10,,21,m-002,"
                .to_string(),
        ]
    );
}

/// 6-2. `as_of` の形が違えばエラー。`out_dir` に何かあればエラーで何も書かない。
#[test]
fn as_of_の形と出力先の決まり() {
    let dir = tempfile::tempdir().unwrap();
    let path = stale_db(&dir);
    let conn = db::open(&path).unwrap();

    let out = dir.path().join("out");
    let error = stale_export::export_stale(&conn, "2027/01/31", &out)
        .unwrap_err()
        .to_string();
    assert!(error.contains("YYYY-MM-DD"), "{error}");
    assert!(!out.exists(), "as_of の形が違うのに書いた");

    // 出力先が空でない → エラーで、中のファイルはそのまま。
    let not_empty = dir.path().join("not-empty");
    fs::create_dir_all(&not_empty).unwrap();
    fs::write(not_empty.join("keep.txt"), "そのまま").unwrap();
    let error = stale_export::export_stale(&conn, AS_OF, &not_empty)
        .unwrap_err()
        .to_string();
    assert!(error.contains("出力先"), "{error}");
    assert_eq!(
        fs::read_to_string(not_empty.join("keep.txt")).unwrap(),
        "そのまま"
    );
    assert_eq!(fs::read_dir(&not_empty).unwrap().count(), 1);
}

/// 7. 日数の境目（`as_of` = 2027-01-31、設定は既定の 2・14）。
///
/// 仕様書の表には境目ちょうどの取引が無いため、1 日ずれた比較や日本時間への直し忘れでは
/// 既存のテストは落ちない。ここで境目の両側を確かめる（既存の期待値は変えない）。
///
/// - 301: 商談予定日 2027-01-28（3 日）→ `meeting_overdue`（2 日では候補にならない側）。
/// - 302: 商談予定日なし・入った日 2027-01-17（ちょうど 14 日）→ 候補でない。
/// - 303: 商談予定日なし・入った日 2027-01-16（15 日）→ `meeting_date_missing`。
/// - 304: 商談予定日なし・`entered_at` = 2027-01-16T15:30:00Z（日本時間 01-17、14 日）→ 候補でない。
///   9 時間を足さないと 01-16（15 日）になり、候補になってしまう。
#[test]
fn 日数の境目と日本時間への直し() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ops.db");
    {
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW).unwrap();
        db::load_sample(&mut conn).unwrap();
        add_deals(
            &conn,
            &[
                DealSpec {
                    deal_id: 301,
                    hubspot_deal_id: "rl23-d-301",
                    stage: APPOINTMENT_STAGE,
                    entered_date: Some("2027-01-10"),
                    meeting_date: Some("2027-01-28"),
                    contract_type: None,
                    owner: Some("m-002"),
                },
                DealSpec {
                    deal_id: 302,
                    hubspot_deal_id: "rl23-d-302",
                    stage: APPOINTMENT_STAGE,
                    entered_date: Some("2027-01-17"),
                    meeting_date: None,
                    contract_type: None,
                    owner: Some("m-002"),
                },
                DealSpec {
                    deal_id: 303,
                    hubspot_deal_id: "rl23-d-303",
                    stage: APPOINTMENT_STAGE,
                    entered_date: Some("2027-01-16"),
                    meeting_date: None,
                    contract_type: None,
                    owner: Some("m-002"),
                },
            ],
        );

        // 304: 入った時刻が UTC では 01-16 のまま、日本時間では 01-17 の 0 時 30 分。
        conn.execute(
            "INSERT INTO ops_deals
               (deal_id, hubspot_deal_id, company_id, name, pipeline, stage, owner_member_id, created_at)
             VALUES (304, 'rl23-d-304', NULL, '架空取引_rl23-d-304', ?1, ?2, 'm-002', '2027-01-04T00:00:00Z')",
            params![APPOINTMENT_PIPELINE, APPOINTMENT_STAGE],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ops_deal_stage_history (deal_id, pipeline, stage, entered_at, entered_date)
             VALUES (304, ?1, ?2, '2027-01-16T15:30:00Z', '2027-01-17')",
            params![APPOINTMENT_PIPELINE, APPOINTMENT_STAGE],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ops_deal_roles (deal_id, role, member_id, external_owner_id, valid_from_at)
             VALUES (304, 'owner', 'm-002', NULL, '2027-01-04T00:00:00Z')",
            [],
        )
        .unwrap();
    }

    let out = dir.path().join("out");
    let summary = export(&path, &out);
    assert_eq!(summary.deals, 2);
    assert_eq!(
        read_csv(&out.join("stale_deals.csv")),
        vec![
            DEALS_HEADER.to_string(),
            "meeting_overdue,301,rl23-d-301,21724969,52035886,2027-01-10,2027-01-28,3,m-002,"
                .to_string(),
            "meeting_date_missing,303,rl23-d-303,21724969,52035886,2027-01-16,,15,m-002,"
                .to_string(),
        ]
    );
}
