//! RL27 のテスト。
//!
//! テストごとに一時ディレクトリの DB を作る。サンプルの値はすべて架空
//! （仕様書 `docs/rikurozi_ops/tasks/RL27-stale-recent-days.md` の期待値）。
//!
//! - DB は `db::open` → `db::migrate` → `db::load_sample`。取引・ステージの記録・項目・担当は
//!   テストの中で直接入れる。
//! - アポのステージは、決まりの表の版 1 の `event_type = 'appointment'` の行
//!   （パイプライン `21724969`・ステージ `52035886`）。
//! - `as_of` = `2027-04-30`、設定は既定（`stale.meeting_grace_days` = 2・`stale.no_date_days` = 14・
//!   `stale.recent_days` = 90）。

use super::{cli, db, stale_export};
use rusqlite::{params, Connection};
use std::fs;
use std::path::{Path, PathBuf};

/// `migrate` に渡す `now`。
const NOW: &str = "2027-04-30T00:00:00Z";
/// 書き出しの `as_of`。
const AS_OF: &str = "2027-04-30";
/// 決まりの表の版 1 でアポになるパイプラインとステージ。
const APPOINTMENT_PIPELINE: &str = "21724969";
const APPOINTMENT_STAGE: &str = "52035886";

/// `stale_deals.csv` の見出し。
const DEALS_HEADER: &str = "kind,deal_id,hubspot_deal_id,pipeline,stage,stage_entered_date,meeting_date,days_overdue,member_id,appointment_member_id";
/// `stale_summary.csv` の見出し。
const SUMMARY_HEADER: &str = "scope_type,scope_id,meeting_overdue,meeting_date_missing";

/// 設定のキー。
const KEY_MEETING_GRACE_DAYS: &str = "stale.meeting_grace_days";
const KEY_NO_DATE_DAYS: &str = "stale.no_date_days";
const KEY_RECENT_DAYS: &str = "stale.recent_days";

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

/// テストで入れる取引 1 件。
struct DealSpec {
    deal_id: i64,
    hubspot_deal_id: &'static str,
    /// 今のステージに入った日（`ops_deal_stage_history` に入れる）。`None` なら記録なし。
    entered_date: Option<&'static str>,
    /// 商談予定日の項目の値。`None` なら行なし。
    meeting_date: Option<&'static str>,
    /// 取引の担当（`ops_deal_roles` の `owner`）。
    owner: &'static str,
}

/// 仕様書の表の取引 A〜G（`deal_id` は A〜G の順）。
fn spec_deals() -> Vec<DealSpec> {
    vec![
        // A: 商談予定日 2027-04-20（10 日前）→ meeting_overdue。
        DealSpec {
            deal_id: 401,
            hubspot_deal_id: "rl27-d-a",
            entered_date: Some("2027-04-01"),
            meeting_date: Some("2027-04-20"),
            owner: "m-002",
        },
        // B: 商談予定日 2027-01-30（ちょうど 90 日前）→ meeting_overdue（90 日以下は入る）。
        DealSpec {
            deal_id: 402,
            hubspot_deal_id: "rl27-d-b",
            entered_date: Some("2027-01-20"),
            meeting_date: Some("2027-01-30"),
            owner: "m-003",
        },
        // C: 商談予定日 2027-01-29（91 日前）→ 候補でない。
        DealSpec {
            deal_id: 403,
            hubspot_deal_id: "rl27-d-c",
            entered_date: Some("2027-01-20"),
            meeting_date: Some("2027-01-29"),
            owner: "m-003",
        },
        // D: 入った日は 2027-04-20 と新しいが、商談予定日が 2027-01-10（110 日前）→ 候補でない。
        DealSpec {
            deal_id: 404,
            hubspot_deal_id: "rl27-d-d",
            entered_date: Some("2027-04-20"),
            meeting_date: Some("2027-01-10"),
            owner: "m-002",
        },
        // E: 商談予定日なし・入った日 2027-01-30（ちょうど 90 日前）→ meeting_date_missing。
        DealSpec {
            deal_id: 405,
            hubspot_deal_id: "rl27-d-e",
            entered_date: Some("2027-01-30"),
            meeting_date: None,
            owner: "m-005",
        },
        // F: 商談予定日なし・入った日 2027-01-29（91 日前）→ 候補でない。
        DealSpec {
            deal_id: 406,
            hubspot_deal_id: "rl27-d-f",
            entered_date: Some("2027-01-29"),
            meeting_date: None,
            owner: "m-005",
        },
        // G: ステージの記録なし・商談予定日 2027-04-10（20 日前）→ meeting_overdue、`stage_entered_date` は空。
        DealSpec {
            deal_id: 407,
            hubspot_deal_id: "rl27-d-g",
            entered_date: None,
            meeting_date: Some("2027-04-10"),
            owner: "m-001",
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
                APPOINTMENT_STAGE,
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
                    APPOINTMENT_STAGE,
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

        conn.execute(
            "INSERT INTO ops_deal_roles (deal_id, role, member_id, external_owner_id, valid_from_at)
             VALUES (?1, 'owner', ?2, NULL, '2027-01-04T00:00:00Z')",
            params![spec.deal_id, spec.owner],
        )
        .unwrap();
    }
}

/// migrate → load_sample → 取引 A〜G。
fn stale_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("ops.db");
    {
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW).unwrap();
        db::load_sample(&mut conn).unwrap();
        add_deals(&conn, &spec_deals());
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
// 1. 既定（90 日）の候補と並び
// ---------------------------------------------------------------------

/// 1. 7 件で `stale_deals.csv` が B・G・A・E の 4 行（`kind` → `days_overdue` の大きい順 → `deal_id`）。
///    C（91 日）・D（商談予定日が 110 日前）・F（91 日）は出ない。`stale_summary.csv` の数も 4 件分。
#[test]
fn 既定の90日では直近の候補だけ_並びはkind_日数_取引id() {
    let dir = tempfile::tempdir().unwrap();
    let path = stale_db(&dir);
    let out = dir.path().join("out");
    let summary = export(&path, &out);

    assert_eq!(summary.deals, 4);
    assert_eq!(
        read_csv(&out.join("stale_deals.csv")),
        vec![
            DEALS_HEADER.to_string(),
            // meeting_overdue: 90 日 → 20 日 → 10 日。
            "meeting_overdue,402,rl27-d-b,21724969,52035886,2027-01-20,2027-01-30,90,m-003,"
                .to_string(),
            "meeting_overdue,407,rl27-d-g,21724969,52035886,,2027-04-10,20,m-001,".to_string(),
            "meeting_overdue,401,rl27-d-a,21724969,52035886,2027-04-01,2027-04-20,10,m-002,"
                .to_string(),
            // meeting_date_missing: 90 日（ちょうど 90 は入る）。
            "meeting_date_missing,405,rl27-d-e,21724969,52035886,2027-01-30,,90,m-005,".to_string(),
        ]
    );

    // 外した取引は数にも入らない（meeting_overdue 3 件・meeting_date_missing 1 件）。
    assert_eq!(
        read_csv(&out.join("stale_summary.csv")),
        vec![
            SUMMARY_HEADER.to_string(),
            "member,m-001,1,0".to_string(),
            "member,m-002,1,0".to_string(),
            "member,m-003,1,0".to_string(),
            "member,m-005,0,1".to_string(),
            "unit,u-fs-1,2,0".to_string(),
            "unit,u-fs-2,1,1".to_string(),
            "department,fs,3,1".to_string(),
        ]
    );
}

// ---------------------------------------------------------------------
// 2. 設定の値（`stale.recent_days`）
// ---------------------------------------------------------------------

/// 2. `stale.recent_days` を `365` にすると C・D・F も候補になる（7 件）。
///    並びは D（110 日）→ C（91 日）→ B（90 日）→ G（20 日）→ A（10 日）→ F（91 日）→ E（90 日）。
#[test]
fn 設定を365日にすると古い候補も入る() {
    let dir = tempfile::tempdir().unwrap();
    let path = stale_db(&dir);
    set_setting(&path, KEY_RECENT_DAYS, "365");

    let out = dir.path().join("out");
    let summary = export(&path, &out);

    assert_eq!(summary.deals, 7);
    assert_eq!(
        read_csv(&out.join("stale_deals.csv")),
        vec![
            DEALS_HEADER.to_string(),
            "meeting_overdue,404,rl27-d-d,21724969,52035886,2027-04-20,2027-01-10,110,m-002,"
                .to_string(),
            "meeting_overdue,403,rl27-d-c,21724969,52035886,2027-01-20,2027-01-29,91,m-003,"
                .to_string(),
            "meeting_overdue,402,rl27-d-b,21724969,52035886,2027-01-20,2027-01-30,90,m-003,"
                .to_string(),
            "meeting_overdue,407,rl27-d-g,21724969,52035886,,2027-04-10,20,m-001,".to_string(),
            "meeting_overdue,401,rl27-d-a,21724969,52035886,2027-04-01,2027-04-20,10,m-002,"
                .to_string(),
            "meeting_date_missing,406,rl27-d-f,21724969,52035886,2027-01-29,,91,m-005,".to_string(),
            "meeting_date_missing,405,rl27-d-e,21724969,52035886,2027-01-30,,90,m-005,".to_string(),
        ]
    );
    assert_eq!(
        read_csv(&out.join("stale_summary.csv")),
        vec![
            SUMMARY_HEADER.to_string(),
            "member,m-001,1,0".to_string(),
            "member,m-002,2,0".to_string(),
            "member,m-003,2,0".to_string(),
            "member,m-005,0,2".to_string(),
            "unit,u-fs-1,3,0".to_string(),
            "unit,u-fs-2,2,2".to_string(),
            "department,fs,5,2".to_string(),
        ]
    );
}

// ---------------------------------------------------------------------
// 3. 設定の組み合わせ
// ---------------------------------------------------------------------

/// 3. `stale.recent_days` が `stale.meeting_grace_days`（2）以下、または `stale.no_date_days`（14）以下なら
///    エラーで、`out_dir` に何も残らない。CLI でも終了コード 1。
#[test]
fn 設定の組み合わせが不正なら_何も書かない() {
    let dir = tempfile::tempdir().unwrap();
    let path = stale_db(&dir);
    let expected = "設定 stale.recent_days は stale.meeting_grace_days と stale.no_date_days より大きくしてください";

    // `2`（grace と同じ）・`14`（no_date と同じ）・`1`（どちらより小さい）。
    for value in ["2", "14", "1"] {
        set_setting(&path, KEY_RECENT_DAYS, value);
        let conn = db::open(&path).unwrap();
        let out = dir.path().join(format!("out-{value}"));
        let error = stale_export::export_stale(&conn, AS_OF, &out)
            .unwrap_err()
            .to_string();
        assert_eq!(error, expected);
        assert!(
            !out.exists(),
            "設定の組み合わせが不正なのに書いた（{value}）"
        );
    }

    // CLI でも同じ（終了コード 1・標準出力は空）。
    set_setting(&path, KEY_RECENT_DAYS, "2");
    let out_cli = dir.path().join("out-cli");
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
    assert!(stderr.contains(expected), "{stderr}");
    assert!(!out_cli.exists(), "設定の組み合わせが不正なのに書いた");
}

/// 3-2. `stale.meeting_grace_days` が `stale.no_date_days` より大きい組み合わせ（`grace` 30・`no_date` 14）では、
///      `stale.recent_days` が `stale.no_date_days` より大きくても `stale.meeting_grace_days` 以下ならエラー。
///      `meeting_overdue` の候補が必ず 0 件になる組み合わせを黙って通さない（`grace` 側の条件が効くことを確かめる）。
#[test]
fn grace_days_が大きい組み合わせでも_組み合わせの検査が効く() {
    let dir = tempfile::tempdir().unwrap();
    let path = stale_db(&dir);
    let expected = "設定 stale.recent_days は stale.meeting_grace_days と stale.no_date_days より大きくしてください";

    set_setting(&path, KEY_MEETING_GRACE_DAYS, "30");
    set_setting(&path, KEY_NO_DATE_DAYS, "14");

    // `20`（no_date より大きいが grace より小さい）・`30`（grace と同じ）。どちらも `no_date` 側の条件では止まらない。
    for value in ["20", "30"] {
        set_setting(&path, KEY_RECENT_DAYS, value);
        let conn = db::open(&path).unwrap();
        let out = dir.path().join(format!("out-grace-{value}"));
        let error = stale_export::export_stale(&conn, AS_OF, &out)
            .unwrap_err()
            .to_string();
        assert_eq!(error, expected);
        assert!(
            !out.exists(),
            "設定の組み合わせが不正なのに書いた（{value}）"
        );
    }

    // `31`（grace より 1 日大きい）ならエラーにならず書き出せる。候補の条件は
    // `meeting_overdue` が 30 日より大きく 31 日以下、`meeting_date_missing` が 14 日より大きく 31 日以下で、
    // A〜G にその日数の取引は無いので、候補は 0 件（見出しだけのファイル）。
    set_setting(&path, KEY_RECENT_DAYS, "31");
    let out = dir.path().join("out-grace-31");
    let summary = export(&path, &out);
    assert_eq!(summary.deals, 0);
    assert_eq!(
        read_csv(&out.join("stale_deals.csv")),
        vec![DEALS_HEADER.to_string()]
    );
    assert_eq!(
        read_csv(&out.join("stale_summary.csv")),
        vec![SUMMARY_HEADER.to_string()]
    );
}

// ---------------------------------------------------------------------
// 4. 設定の行が無い・形が違う
// ---------------------------------------------------------------------

/// 4. 設定の行を消す・形が違う（0 以上の整数でない）と、RL23 の設定と同じ文の形のエラーで何も書かない。
#[test]
fn 設定が無いか形が違えば_何も書かない() {
    let dir = tempfile::tempdir().unwrap();
    let path = stale_db(&dir);

    // 行を消す。
    {
        let conn = db::open(&path).unwrap();
        conn.execute(
            "DELETE FROM ops_settings WHERE key = ?1",
            params![KEY_RECENT_DAYS],
        )
        .unwrap();
        let out = dir.path().join("out-missing");
        let error = stale_export::export_stale(&conn, AS_OF, &out)
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            "設定 stale.recent_days が無い、または形が違います（0 以上の整数で指定してください）"
        );
        assert!(!out.exists(), "設定が無いののに書いた");
    }

    // 形が違う（0 以上の整数でない）。行を消した DB とは別の DB で確かめる。
    let shape_dir = tempfile::tempdir().unwrap();
    let shape_path = stale_db(&shape_dir);
    for value in ["-1", "2.5", "九十", "90 "] {
        set_setting(&shape_path, KEY_RECENT_DAYS, value);
        let conn = db::open(&shape_path).unwrap();
        let out = shape_dir.path().join(format!("out-shape-{value}"));
        let error = stale_export::export_stale(&conn, AS_OF, &out)
            .unwrap_err()
            .to_string();
        assert!(error.contains(KEY_RECENT_DAYS), "{error}");
        assert!(!out.exists(), "設定の形が違うのに書いた（{value}）");
    }
}

// ---------------------------------------------------------------------
// 5. マイグレーション
// ---------------------------------------------------------------------

/// 5. マイグレーションのあとに `stale.recent_days` の行が `90` である。
#[test]
fn マイグレーションで設定の行が90になる() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ops.db");
    let mut conn = db::open(&path).unwrap();
    let applied = db::migrate(&mut conn, NOW).unwrap();
    assert!(applied.iter().any(|name| name == "0021_stale_recent_days"));

    let value: String = conn
        .query_row(
            "SELECT value FROM ops_settings WHERE key = ?1",
            params![KEY_RECENT_DAYS],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(value, "90");
}
