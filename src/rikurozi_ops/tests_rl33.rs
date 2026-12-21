//! RL33 のテスト（CS の流れの書き出し `export-cs`）。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL33-cs-flow-export.md`
//! 準備は RL09 のテストと同じ（`migrate` → `load_sample` → `ingest(rl04/rl05)` → `derive_funnel_events(1)`
//! → `sync_engagements` → `ingest(rl06)` → `sync_meetings`）に、`classify_auto` と `r5-d-1` の事実を足す。
//! 値はすべて架空（`fixtures/` のサンプル）。

use super::cs_export::{self, StepInfo};
use super::cs_steps::StepRow;
use super::{cli, cs, cs_meetings, cs_steps, db, derive, ingest, views_export};
use rusqlite::params;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

const NOW_RL04: &str = "2027-01-14T03:00:00Z";
const NOW_RL05: &str = "2027-01-14T03:10:00Z";
const NOW_RL06: &str = "2027-02-18T01:00:00Z";
/// 見る日。
const AS_OF: &str = "2027-01-20";

const ENGAGEMENTS_HEADER: &str = "engagement_id,hubspot_deal_id,received_date,contract_start_date,contract_type,contract_round,support_pattern,member_id,assignment_state,first_assigned_date,days_to_first_assign,current_phase,next_step,next_due_date,steps_total,steps_done,steps_todo,steps_overdue,prep_ready,prep_total,kickoff_held_date,meetings_held,minutes_confirmed,minutes_unconfirmed,followups_open,followups_overdue,applications,interviews,offers,hires,contract_expiration_date";
const STEPS_HEADER: &str = "engagement_id,hubspot_deal_id,member_id,step_key,step_label,phase,actor,scope_ref,due_date,overdue,days_overdue,source";

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/rikurozi_ops/fixtures/ingest")
        .join(name)
}

fn engagement_id_of(conn: &rusqlite::Connection, hubspot_deal_id: &str) -> i64 {
    conn.query_row(
        "SELECT e.engagement_id FROM ops_cs_engagements e
           JOIN ops_deals d ON d.deal_id = e.deal_id
          WHERE d.hubspot_deal_id = ?1",
        params![hubspot_deal_id],
        |row| row.get(0),
    )
    .unwrap()
}

fn kickoff_of(conn: &rusqlite::Connection, engagement_id: i64) -> i64 {
    conn.query_row(
        "SELECT cs_meeting_id FROM ops_cs_meetings WHERE engagement_id = ?1 AND kind = 'kickoff'",
        params![engagement_id],
        |row| row.get(0),
    )
    .unwrap()
}

/// 準備を済ませた DB。`r5-d-1` に、契約開始日・人の済み・準備 2 件（1 件だけできた）・議事の下書き・
/// 期限切れの宿題（発行済み）を入れる。
fn prepared(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("ops.db");
    let mut conn = db::open(&path).unwrap();
    db::migrate(&mut conn, NOW_RL04).unwrap();
    db::load_sample(&mut conn).unwrap();
    ingest::ingest_file(&mut conn, &fixture("rl04.jsonl"), NOW_RL04).unwrap();
    ingest::ingest_file(&mut conn, &fixture("rl05.jsonl"), NOW_RL05).unwrap();
    derive::derive_funnel_events(&mut conn, 1).unwrap();
    assert_eq!(cs::sync_engagements(&mut conn).unwrap(), 6);
    ingest::ingest_file(&mut conn, &fixture("rl06.jsonl"), NOW_RL06).unwrap();
    cs_meetings::sync_meetings(&mut conn).unwrap();
    cs::classify_auto(&mut conn, "2027-01-14T04:00:00Z").unwrap();

    let e = engagement_id_of(&conn, "r5-d-1");
    let kickoff = kickoff_of(&conn, e);
    conn.execute(
        "INSERT INTO ops_deal_properties (deal_id, name, value)
         SELECT deal_id, 'contract_start_date', '2027-01-18T00:00:00Z'
           FROM ops_cs_engagements WHERE engagement_id = ?1",
        params![e],
    )
    .unwrap();
    cs_steps::set_step(
        &mut conn,
        e,
        "handoff_job",
        "",
        "done",
        "m-007",
        "none",
        None,
        "2027-01-14T05:00:00Z",
    )
    .unwrap();
    cs_meetings::upsert_prep(
        &mut conn,
        e,
        None,
        "handoff_sheet",
        "ready",
        "none",
        None,
        "m-007",
        "2027-01-15T00:00:00Z",
    )
    .unwrap();
    cs_meetings::upsert_prep(
        &mut conn,
        e,
        Some(kickoff),
        "job_draft",
        "drafting",
        "none",
        None,
        "m-006",
        "2027-01-15T00:00:00Z",
    )
    .unwrap();
    cs_meetings::save_minutes_draft(
        &mut conn,
        kickoff,
        "架空の要約",
        "架空の決定",
        "架空のリスク",
        "auto:v1",
        "2027-01-20T07:00:00Z",
    )
    .unwrap();
    let task_id = cs_meetings::create_followup(
        &mut conn,
        kickoff,
        "customer",
        "架空の宿題",
        "",
        Some("2027-01-19"),
        "t-rl33-1",
        "2027-01-20T07:30:00Z",
    )
    .unwrap();
    cs_meetings::issue_followup(&mut conn, task_id, "2027-01-20T08:00:00Z").unwrap();
    // RL38 で既定が「CS の段の期限を出さない・メンバーのフォルダを作らない」になった。
    // このテストは今までの作り（RL33 の 26 列と cs_steps.csv、メンバーのフォルダ）で確かめる。
    conn.execute(
        "UPDATE ops_settings SET value = '1'
          WHERE key IN ('cs_export.step_deadlines', 'views.member_folders')",
        [],
    )
    .unwrap();
    path
}

fn export(path: &Path, as_of: &str, out: &Path) -> cs_export::CsExport {
    let conn = db::open(path).unwrap();
    cs_export::export_cs(&conn, as_of, out).unwrap()
}

/// BOM を外して行に分ける（1 行目は見出し）。
fn lines(path: &Path) -> Vec<String> {
    let bytes = fs::read(path).unwrap();
    assert!(bytes.starts_with(&[0xEF, 0xBB, 0xBF]), "先頭が BOM でない");
    String::from_utf8(bytes[3..].to_vec())
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

fn set_setting(path: &Path, value: &str) {
    let conn = db::open(path).unwrap();
    conn.execute(
        "UPDATE ops_settings SET value = ?1 WHERE key = 'cs_export.recent_days'",
        params![value],
    )
    .unwrap();
}

fn run_cli(args: &[&str]) -> (i32, String, String) {
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = cli::run(&args, NOW_RL06, &mut out, &mut err);
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

// ---------------------------------------------------------------------
// 1. 案件の一覧
// ---------------------------------------------------------------------

#[test]
fn 一覧は案件1件1行で受注日の順() {
    let dir = tempfile::tempdir().unwrap();
    let path = prepared(&dir);
    let out = dir.path().join("out");
    let summary = export(&path, AS_OF, &out);

    let rows = lines(&out.join("cs_engagements.csv"));
    assert_eq!(rows[0], ENGAGEMENTS_HEADER);
    assert_eq!(summary.engagements, 6);
    assert_eq!(rows.len(), 1 + 6);
    // 受注日 → engagement_id の順（r5-d-2 と r5-d-4 は同じ 01-14）。
    let deals: Vec<&str> = rows[1..]
        .iter()
        .map(|row| row.split(',').nth(1).unwrap())
        .collect();
    assert_eq!(
        deals,
        [
            "r4-d-1",
            "r5-d-1",
            "r5-d-2",
            "r5-d-4",
            "r5-d-3",
            "sample-d-3"
        ]
    );

    // r5-d-1: 割り振り済み（m-006）・契約開始日・自動の分類・人の済み・準備・議事の下書き・期限切れの宿題。
    // 段階 28 行のうち済み 5（担当・求人の材料（人）・初回シート（準備）・初回 MTG の実施・宿題の発行）。
    // 次の段階はプラン（期限 01-16）。期限切れ 10（契約開始日の電話・メールを含む）。
    assert_eq!(
        rows[2],
        "3,r5-d-1,2027-01-13,2027-01-18,CS-継続契約,repeat,,m-006,assigned,2027-01-13,0,handoff,引き継ぎの材料: プラン,2027-01-16,28,5,23,10,1,2,2027-01-20,1,0,1,1,1,,,,,"
    );
    // r4-d-1: 担当なし → member_id は空、次は「担当を決める」。初回 MTG は 01-19 に実施。
    assert_eq!(
        rows[1],
        "2,r4-d-1,2027-01-12,,FS-新規契約,first,,,unassigned,,,handoff,担当を決める,2027-01-14,28,1,27,11,0,0,2027-01-19,1,0,0,0,0,,,,,"
    );
    // r5-d-4: HubSpot に担当はいるが対応表に無い（unmapped）→ member_id は空。
    assert_eq!(
        rows[4],
        "6,r5-d-4,2027-01-14,,,,,,unmapped,2027-01-14,0,handoff,引き継ぎの材料: 求人,2027-01-17,14,1,13,4,0,0,,0,0,0,0,0,,,,,"
    );
}

#[test]
fn 分類は見る日によらず今の値() {
    let dir = tempfile::tempdir().unwrap();
    let path = prepared(&dir);
    {
        let mut conn = db::open(&path).unwrap();
        let e = engagement_id_of(&conn, "r5-d-1");
        // 見る日の後に付けた分類も出す（自動の分類は流した時刻で記録されるため）。
        cs::classify_manual(
            &mut conn,
            e,
            "support_pattern",
            "intensive",
            "m-006",
            "2027-01-25T00:00:00Z",
        )
        .unwrap();
        // 同じ軸のあとの記録が今の値。
        cs::classify_manual(
            &mut conn,
            e,
            "support_pattern",
            "light",
            "m-006",
            "2027-01-26T00:00:00Z",
        )
        .unwrap();
    }
    let out = dir.path().join("out");
    export(&path, AS_OF, &out);
    let row = &lines(&out.join("cs_engagements.csv"))[2];
    assert!(row.starts_with("3,r5-d-1,"));
    assert_eq!(row.split(',').nth(6).unwrap(), "light");
}

// ---------------------------------------------------------------------
// 2. 段階の一覧（まだ済んでいない行）
// ---------------------------------------------------------------------

#[test]
fn 段階の一覧は済んでいない行だけで数が一覧と合う() {
    let dir = tempfile::tempdir().unwrap();
    let path = prepared(&dir);
    let out = dir.path().join("out");
    let summary = export(&path, AS_OF, &out);

    let rows = lines(&out.join("cs_steps.csv"));
    assert_eq!(rows[0], STEPS_HEADER);
    assert_eq!(summary.open_steps, Some(rows.len() - 1));

    // 一覧の steps_todo の合計と同じ数。
    let engagements = lines(&out.join("cs_engagements.csv"));
    let todo: usize = engagements[1..]
        .iter()
        .map(|row| row.split(',').nth(16).unwrap().parse::<usize>().unwrap())
        .sum();
    assert_eq!(todo, rows.len() - 1);

    let r5: Vec<&String> = rows.iter().filter(|row| row.starts_with("3,")).collect();
    assert_eq!(r5.len(), 23);
    // 済んだ段階（担当・求人の材料・初回シート・MTG の実施・宿題の発行）は出ない。
    for key in [
        "assigned",
        "handoff_job",
        "handoff_sheet",
        "meeting_held",
        "followups",
    ] {
        assert!(
            !r5.iter().any(|row| row.split(',').nth(3) == Some(key)),
            "{key} が出ている"
        );
    }
    // 契約開始日の電話: 期限 01-18、2 日過ぎ。担当の m-006 の行。
    assert!(r5.contains(
        &&"3,r5-d-1,m-006,start_call,契約開始日の電話,contract_start,cs,,2027-01-18,1,2,none"
            .to_string()
    ));
    // MTG ごとの段階は scope_ref に MTG の ID。期限前は overdue 0・日数は空。
    let kickoff = {
        let conn = db::open(&path).unwrap();
        kickoff_of(&conn, engagement_id_of(&conn, "r5-d-1"))
    };
    assert!(r5.contains(&&format!(
        "3,r5-d-1,m-006,minutes,議事の記録（社内）,after_meeting,cs,{kickoff},2027-01-21,0,,none"
    )));
    // 担当の無い案件の行は member_id が空。
    assert!(rows.contains(
        &"2,r4-d-1,,assigned,担当を決める,handoff,lead,,2027-01-14,1,6,none".to_string()
    ));
}

#[test]
fn 今いる段階は週ごとの段階を見ない() {
    let infos: HashMap<String, StepInfo> =
        [("a", "段階A", "engagement"), ("w", "週の段階", "week")]
            .into_iter()
            .map(|(key, label, scope)| {
                (
                    key.to_string(),
                    StepInfo {
                        label: label.to_string(),
                        scope: scope.to_string(),
                    },
                )
            })
            .collect();
    let row = |key: &str, phase: &str, state: &str, overdue: bool| StepRow {
        engagement_id: 1,
        step_key: key.to_string(),
        scope_ref: String::new(),
        phase: phase.to_string(),
        actor: "cs".to_string(),
        state: state.to_string(),
        source: "none".to_string(),
        due_date: Some("2027-01-10".to_string()),
        overdue,
    };

    // 週の段階だけが残っていれば operation。
    let steps = [
        row("a", "handoff", "done", false),
        row("w", "operation", "todo", true),
    ];
    let progress = cs_export::step_progress(&steps, &infos);
    assert_eq!(progress.current_phase, "operation");
    assert_eq!(progress.next_step, "");
    assert_eq!(
        (
            progress.total,
            progress.done,
            progress.todo,
            progress.overdue
        ),
        (2, 1, 1, 1)
    );

    // 対象外（skipped）は済みに数える。
    let steps = [
        row("w", "operation", "todo", false),
        row("a", "handoff", "skipped", false),
    ];
    let progress = cs_export::step_progress(&steps, &infos);
    assert_eq!(progress.done, 1);
    assert_eq!(progress.current_phase, "operation");

    // 週より前の段階が残っていればそれ（並びが後でも）。
    let steps = [
        row("w", "operation", "todo", false),
        row("a", "handoff", "todo", false),
    ];
    let progress = cs_export::step_progress(&steps, &infos);
    assert_eq!(progress.current_phase, "handoff");
    assert_eq!(progress.next_step, "段階A");
    assert_eq!(progress.next_due_date, "2027-01-10");

    // 行が無ければ空。
    let progress = cs_export::step_progress(&[], &infos);
    assert_eq!(progress.current_phase, "");
}

// ---------------------------------------------------------------------
// 3. 直近の日数（cs_export.recent_days）
// ---------------------------------------------------------------------

#[test]
fn 直近の日数で古い案件を外す() {
    let dir = tempfile::tempdir().unwrap();
    let path = prepared(&dir);
    {
        let conn = db::open(&path).unwrap();
        let value: String = conn
            .query_row(
                "SELECT value FROM ops_settings WHERE key = 'cs_export.recent_days'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(value, "180");
    }

    // 5 日: 受注日が 01-15 以降（r5-d-3 の 01-16 と sample-d-3 の 01-20）。
    set_setting(&path, "5");
    let out = dir.path().join("out-5");
    let summary = export(&path, AS_OF, &out);
    assert_eq!(summary.engagements, 2);
    let rows = lines(&out.join("cs_engagements.csv"));
    assert!(rows[1].starts_with("5,r5-d-3,"));
    assert!(rows[2].starts_with("1,sample-d-3,"));
    // 段階の一覧も外した案件の行を出さない。
    let steps = lines(&out.join("cs_steps.csv"));
    assert!(steps[1..]
        .iter()
        .all(|row| row.starts_with("5,") || row.starts_with("1,")));

    // 4 日: 受注日が 01-16 以降（境目の日は入る）。
    set_setting(&path, "4");
    let out = dir.path().join("out-4");
    assert_eq!(export(&path, AS_OF, &out).engagements, 2);

    // 0 日: 見る日に受けた案件だけ。
    set_setting(&path, "0");
    let out = dir.path().join("out-0");
    assert_eq!(export(&path, AS_OF, &out).engagements, 1);
}

#[test]
fn 設定が無いか形が違えばエラーで何も書かない() {
    let dir = tempfile::tempdir().unwrap();
    let path = prepared(&dir);
    for value in ["-1", "1.5", ""] {
        set_setting(&path, value);
        let out = dir.path().join("out");
        let conn = db::open(&path).unwrap();
        assert!(cs_export::export_cs(&conn, AS_OF, &out).is_err());
        assert!(!out.exists());
    }
    {
        let conn = db::open(&path).unwrap();
        conn.execute(
            "DELETE FROM ops_settings WHERE key = 'cs_export.recent_days'",
            [],
        )
        .unwrap();
    }
    let out = dir.path().join("out");
    let conn = db::open(&path).unwrap();
    let error = cs_export::export_cs(&conn, AS_OF, &out).unwrap_err();
    assert!(format!("{error:#}").contains("cs_export.recent_days"));
    assert!(!out.exists());
}

// ---------------------------------------------------------------------
// 4. 出力先・CLI
// ---------------------------------------------------------------------

#[test]
fn 出力先が空でなければエラー() {
    let dir = tempfile::tempdir().unwrap();
    let path = prepared(&dir);
    let out = dir.path().join("out");
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("keep.txt"), "x").unwrap();
    let conn = db::open(&path).unwrap();
    assert!(cs_export::export_cs(&conn, AS_OF, &out).is_err());
    assert!(!out.join("cs_engagements.csv").exists());
    assert!(cs_export::export_cs(&conn, "2027/01/20", &dir.path().join("o2")).is_err());
}

#[test]
fn cli_の終了コード() {
    let dir = tempfile::tempdir().unwrap();
    let path = prepared(&dir);
    let db = path.to_str().unwrap();
    let out = dir.path().join("out");
    let out = out.to_str().unwrap();

    let (code, _, _) = run_cli(&["export-cs", "--db", db, "--as-of", AS_OF]);
    assert_eq!(code, 2);
    let (code, _, _) = run_cli(&[
        "export-cs",
        "--db",
        db,
        "--as-of",
        AS_OF,
        "--out-dir",
        out,
        "x",
    ]);
    assert_eq!(code, 2);
    let (code, _, _) = run_cli(&[
        "export-cs",
        "--db",
        db,
        "--as-of",
        "2027/01/20",
        "--out-dir",
        out,
    ]);
    assert_eq!(code, 1);
    assert!(!Path::new(out).exists());

    let (code, stdout, _) = run_cli(&["export-cs", "--db", db, "--as-of", AS_OF, "--out-dir", out]);
    assert_eq!(code, 0);
    let steps = lines(&Path::new(out).join("cs_steps.csv")).len() - 1;
    assert_eq!(stdout, format!("engagements=6 open_steps={steps}\n"));
}

// ---------------------------------------------------------------------
// 5. 見せ分け（export-views）に乗る
// ---------------------------------------------------------------------

#[test]
fn 見せ分けで担当本人とそのユニットと全体に分かれる() {
    let dir = tempfile::tempdir().unwrap();
    let path = prepared(&dir);
    let export_dir = dir.path().join("export");
    export(&path, AS_OF, &export_dir.join("cs"));

    let views = dir.path().join("views");
    let conn = db::open(&path).unwrap();
    let result = views_export::export_views(&conn, &export_dir, AS_OF, &views).unwrap();
    // 行のあるメンバーは m-006 だけ（r5-d-1・r5-d-3・sample-d-3 の担当）。
    assert_eq!(result.members, 1);

    let all = lines(&views.join("all/cs_engagements.csv"));
    assert_eq!(all.len(), 1 + 6);
    assert_eq!(all, lines(&export_dir.join("cs/cs_engagements.csv")));

    let member = lines(&views.join("members/m-006/cs_engagements.csv"));
    let deals: Vec<&str> = member[1..]
        .iter()
        .map(|row| row.split(',').nth(1).unwrap())
        .collect();
    assert_eq!(deals, ["r5-d-1", "r5-d-3", "sample-d-3"]);
    // ユニット u-cs-1（m-006 の所属）にも同じ行。担当の無い案件は all/ だけ。
    assert_eq!(
        lines(&views.join("units/u-cs-1/cs_engagements.csv")),
        member
    );
    let unit_steps = lines(&views.join("units/u-cs-1/cs_steps.csv"));
    assert!(unit_steps[1..]
        .iter()
        .all(|row| row.split(',').nth(2) == Some("m-006")));
    assert_eq!(
        lines(&views.join("units/u-fs-1/cs_engagements.csv")).len(),
        1
    );
}
