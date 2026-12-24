//! RL09 のテスト。
//!
//! テストごとに一時ディレクトリの DB を作る（RL06 のテストと同じ準備:
//! `migrate` → `load_sample` → `ingest_file(rl04.jsonl)` → `ingest_file(rl05.jsonl)`
//! → `derive_funnel_events(1)` → `sync_engagements` → `ingest_file(rl06.jsonl)` → `sync_meetings`）。
//! そのあと、仕様書の「準備する事実」を時刻の順に入れる。
//! サンプルの値はすべて架空（仕様書の `fixtures/ingest/*.jsonl`）。

use super::{cli, cs, cs_meetings, cs_steps, db, derive, ingest};
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};

/// `ingest`（rl04.jsonl）に渡す `now`。
const NOW_RL04: &str = "2027-01-14T03:00:00Z";
/// `ingest`（rl05.jsonl）に渡す `now`。
const NOW_RL05: &str = "2027-01-14T03:10:00Z";
/// `ingest`（rl06.jsonl）に渡す `now`。
const NOW_RL06: &str = "2027-02-18T01:00:00Z";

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
        db::migrate(&mut conn, NOW_RL04).unwrap();
        db::load_sample(&mut conn).unwrap();
    }
    path
}

/// さらに ingest（rl04.jsonl → rl05.jsonl）→ derive_funnel_events(1) → sync_engagements まで。
fn engaged_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = sample_db(dir);
    {
        let mut conn = db::open(&path).unwrap();
        ingest::ingest_file(&mut conn, &fixture("rl04.jsonl"), NOW_RL04).unwrap();
        ingest::ingest_file(&mut conn, &fixture("rl05.jsonl"), NOW_RL05).unwrap();
        derive::derive_funnel_events(&mut conn, 1).unwrap();
        assert_eq!(cs::sync_engagements(&mut conn).unwrap(), 6);
    }
    path
}

/// さらに ingest（rl06.jsonl）と `sync_meetings` まで。
fn meetings_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = engaged_db(dir);
    {
        let mut conn = db::open(&path).unwrap();
        ingest::ingest_file(&mut conn, &fixture("rl06.jsonl"), NOW_RL06).unwrap();
        assert_eq!(
            cs_meetings::sync_meetings(&mut conn).unwrap(),
            cs_meetings::SyncMeetingsSummary {
                created: 3,
                filled: 0
            }
        );
    }
    path
}

/// 対象の案件（`r5-d-1`）と、その初回 MTG・定期 1 回目。
struct Target {
    path: PathBuf,
    /// `r5-d-1` の engagement_id（仕様書の `E`）。
    engagement_id: i64,
    /// 初回 MTG の cs_meeting_id（仕様書の `K`）。
    kickoff: i64,
    /// 定期 1 回目の cs_meeting_id（仕様書の `R`）。
    regular: i64,
}

/// `meetings_db` のあと、仕様書の「準備する事実」を時刻の順に入れた DB。
fn prepared_db(dir: &tempfile::TempDir) -> Target {
    let path = meetings_db(dir);
    let engagement_id = engagement_id_of(&path, "r5-d-1");
    let kickoff = meeting_id_of(&path, "r5-d-1", "kickoff", None);
    let regular = meeting_id_of(&path, "r5-d-1", "regular", None); // 定期 MTG は回の番号なし（RL41）
    {
        let mut conn = db::open(&path).unwrap();
        // 契約開始日（RL16 より前の DB なので、RL16 の取り込みの代わりに直接入れる）。
        conn.execute(
            "INSERT INTO ops_deal_properties (deal_id, name, value)
             SELECT deal_id, 'contract_start_date', '2027-01-18'
               FROM ops_cs_engagements WHERE engagement_id = ?1",
            params![engagement_id],
        )
        .unwrap();
        cs_steps::set_step(
            &mut conn,
            engagement_id,
            "handoff_job",
            "",
            "done",
            "m-007",
            "none",
            None,
            "2027-01-14T00:00:00Z",
        )
        .unwrap();
        cs_meetings::upsert_prep(
            &mut conn,
            engagement_id,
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
            engagement_id,
            None,
            "job_draft",
            "drafting",
            "none",
            None,
            "m-007",
            "2027-01-15T00:00:00Z",
        )
        .unwrap();
        cs_steps::set_step(
            &mut conn,
            engagement_id,
            "start_call",
            "",
            "done",
            "m-006",
            "url",
            Some("https://example.invalid/call"),
            "2027-01-18T01:00:00Z",
        )
        .unwrap();
        cs_meetings::upsert_prep(
            &mut conn,
            engagement_id,
            Some(kickoff),
            "mtg_deck",
            "ready",
            "url",
            Some("https://example.invalid/deck"),
            "m-006",
            "2027-01-19T00:00:00Z",
        )
        .unwrap();
        cs_steps::set_step(
            &mut conn,
            engagement_id,
            "prep_roleplay",
            &kickoff.to_string(),
            "skipped",
            "m-006",
            "none",
            None,
            "2027-01-19T01:00:00Z",
        )
        .unwrap();
        // 議事は下書きのまま（確定しない）。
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
            Some("2027-01-27"),
            "t-rl09-1",
            "2027-01-20T07:30:00Z",
        )
        .unwrap();
        cs_meetings::issue_followup(&mut conn, task_id, "2027-01-20T08:00:00Z").unwrap();
    }
    Target {
        path,
        engagement_id,
        kickoff,
        regular,
    }
}

/// 取引（HubSpot の ID）から案件の ID を引く。
fn engagement_id_of(path: &Path, hubspot_deal_id: &str) -> i64 {
    let conn = db::open(path).unwrap();
    conn.query_row(
        "SELECT e.engagement_id
           FROM ops_cs_engagements e
           JOIN ops_deals d ON d.deal_id = e.deal_id
          WHERE d.hubspot_deal_id = ?1",
        params![hubspot_deal_id],
        |row| row.get(0),
    )
    .unwrap()
}

/// 取引（HubSpot の ID）・種類・回から MTG の ID を引く。
fn meeting_id_of(path: &Path, hubspot_deal_id: &str, kind: &str, seq: Option<i64>) -> i64 {
    let conn = db::open(path).unwrap();
    conn.query_row(
        "SELECT m.cs_meeting_id
           FROM ops_cs_meetings m
           JOIN ops_cs_engagements e ON e.engagement_id = m.engagement_id
           JOIN ops_deals d ON d.deal_id = e.deal_id
          WHERE d.hubspot_deal_id = ?1 AND m.kind = ?2 AND m.seq IS ?3",
        params![hubspot_deal_id, kind, seq],
        |row| row.get(0),
    )
    .unwrap()
}

fn count(path: &Path, sql: &str) -> i64 {
    let conn = db::open(path).unwrap();
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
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

/// `set_step` を m-006 で呼び、成否を返す（引数を並べるだけの薄い包み）。
#[allow(clippy::too_many_arguments)]
fn set(
    conn: &mut Connection,
    engagement_id: i64,
    step_key: &str,
    scope_ref: &str,
    state: &str,
    evidence_kind: &str,
    evidence_ref: Option<&str>,
    now: &str,
) -> bool {
    cs_steps::set_step(
        conn,
        engagement_id,
        step_key,
        scope_ref,
        state,
        "m-006",
        evidence_kind,
        evidence_ref,
        now,
    )
    .is_ok()
}

/// チェック表の 1 行を `step_key|scope_ref|state|source|due_date|overdue` にする。
fn line(row: &cs_steps::StepRow) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}",
        row.step_key,
        row.scope_ref,
        row.state,
        row.source,
        row.due_date.as_deref().unwrap_or(""),
        row.overdue
    )
}

/// チェック表（`step_key|scope_ref|state|source|due_date|overdue` の並び）。
fn board(conn: &Connection, as_of: &str, engagement_id: Option<i64>) -> Vec<String> {
    cs_steps::step_board(conn, as_of, engagement_id)
        .unwrap()
        .iter()
        .map(line)
        .collect()
}

/// 期待値の 1 行。
fn row(
    step_key: &str,
    scope_ref: &str,
    state: &str,
    source: &str,
    due_date: &str,
    overdue: bool,
) -> String {
    format!("{step_key}|{scope_ref}|{state}|{source}|{due_date}|{overdue}")
}

/// `step_board("2027-01-21", Some(E))` の期待値（仕様書の表の 14 行を含む全 28 行。並びの順）。
fn expected_0121(kickoff: i64) -> Vec<String> {
    let k = kickoff.to_string();
    vec![
        row("assigned", "", "done", "auto", "2027-01-15", false),
        row("handoff_job", "", "done", "manual", "2027-01-16", false),
        row("handoff_plan", "", "todo", "none", "2027-01-16", true),
        row("handoff_sheet", "", "done", "auto", "2027-01-16", false),
        row("handoff_fs_cs", "", "todo", "none", "2027-01-16", true),
        row("start_call", "", "done", "manual", "2027-01-18", false),
        row("start_mail", "", "todo", "none", "2027-01-18", true),
        row("prep_deck", &k, "done", "auto", "2027-01-19", false),
        row("prep_job_draft", &k, "todo", "none", "2027-01-19", true),
        row("prep_lead_review", &k, "todo", "none", "2027-01-19", true),
        row(
            "prep_roleplay",
            &k,
            "skipped",
            "manual",
            "2027-01-19",
            false,
        ),
        row("prep_checklist", &k, "todo", "none", "2027-01-19", true),
        row("handoff_cs_lead", &k, "todo", "none", "2027-01-19", true),
        row("meeting_held", &k, "done", "auto", "2027-01-20", false),
        row("minutes", &k, "todo", "none", "2027-01-21", false),
        row("report_lead", &k, "todo", "none", "2027-01-21", false),
        row("followups", &k, "done", "auto", "2027-01-21", false),
        row("mail_after", &k, "todo", "none", "2027-01-21", false),
        row("hubspot_note", &k, "todo", "none", "2027-01-21", false),
        row("job_advice", "", "todo", "none", "2027-01-23", false),
        row("job_revise", "", "todo", "none", "2027-01-23", false),
        row("job_proofread", "", "todo", "none", "2027-01-24", false),
        row("job_approve", "", "todo", "none", "2027-01-25", false),
        row("job_publish", "", "todo", "none", "2027-01-27", false),
        row(
            "job_publish_notice",
            "",
            "todo",
            "none",
            "2027-01-27",
            false,
        ),
        row(
            "first_response_request",
            "",
            "todo",
            "none",
            "2027-01-27",
            false,
        ),
        row(
            "weekly_review",
            "2027-01-18",
            "todo",
            "none",
            "2027-01-22",
            false,
        ),
        row(
            "application_follow",
            "2027-01-18",
            "todo",
            "none",
            "2027-01-22",
            false,
        ),
    ]
}

/// 並びから 1 行を探す（`step_key|scope_ref|state|source|due_date|overdue`）。
fn find<'a>(rows: &'a [String], step_key: &str, scope_ref: &str) -> &'a str {
    let prefix = format!("{step_key}|{scope_ref}|");
    rows.iter()
        .find(|line| line.starts_with(&prefix))
        .map(String::as_str)
        .unwrap_or_else(|| panic!("{step_key}（scope_ref {scope_ref}）の行がありません"))
}

/// `scope_ref` が `expected` の行の数。
fn count_scope_ref(rows: &[String], expected: &str) -> usize {
    rows.iter()
        .filter(|line| line.split('|').nth(1) == Some(expected))
        .count()
}

// ---------------------------------------------------------------------
// チェック表
// ---------------------------------------------------------------------

#[test]
fn チェック表は案件14_初回mtg12_週2の28行() {
    let dir = tempfile::tempdir().unwrap();
    let target = prepared_db(&dir);
    let conn = db::open(&target.path).unwrap();

    let rows = board(&conn, "2027-01-21", Some(target.engagement_id));
    assert_eq!(rows.len(), 28);
    assert_eq!(rows, expected_0121(target.kickoff));

    // 内訳: 案件の段階 14・初回 MTG の段階 12・週 2。定期 1 回目（02-17 実施、予定なし）は出ない。
    let k = target.kickoff.to_string();
    assert_eq!(count_scope_ref(&rows, ""), 14);
    assert_eq!(count_scope_ref(&rows, &k), 12);
    assert_eq!(count_scope_ref(&rows, "2027-01-18"), 2);
    assert_eq!(count_scope_ref(&rows, &target.regular.to_string()), 0);

    // 仕様書の表の行（state・source・due_date・overdue）。
    assert_eq!(
        find(&rows, "assigned", ""),
        "assigned||done|auto|2027-01-15|false"
    );
    assert_eq!(
        find(&rows, "handoff_job", ""),
        "handoff_job||done|manual|2027-01-16|false"
    );
    assert_eq!(
        find(&rows, "handoff_plan", ""),
        "handoff_plan||todo|none|2027-01-16|true"
    );
    assert_eq!(
        find(&rows, "handoff_sheet", ""),
        "handoff_sheet||done|auto|2027-01-16|false"
    );
    assert_eq!(
        find(&rows, "start_call", ""),
        "start_call||done|manual|2027-01-18|false"
    );
    assert_eq!(
        find(&rows, "start_mail", ""),
        "start_mail||todo|none|2027-01-18|true"
    );
    assert_eq!(
        find(&rows, "prep_deck", &k),
        format!("prep_deck|{k}|done|auto|2027-01-19|false")
    );
    assert_eq!(
        find(&rows, "prep_job_draft", &k),
        format!("prep_job_draft|{k}|todo|none|2027-01-19|true")
    );
    assert_eq!(
        find(&rows, "prep_roleplay", &k),
        format!("prep_roleplay|{k}|skipped|manual|2027-01-19|false")
    );
    assert_eq!(
        find(&rows, "meeting_held", &k),
        format!("meeting_held|{k}|done|auto|2027-01-20|false")
    );
    assert_eq!(
        find(&rows, "minutes", &k),
        format!("minutes|{k}|todo|none|2027-01-21|false")
    );
    assert_eq!(
        find(&rows, "followups", &k),
        format!("followups|{k}|done|auto|2027-01-21|false")
    );
    assert_eq!(
        find(&rows, "job_publish", ""),
        "job_publish||todo|none|2027-01-27|false"
    );
    assert_eq!(
        find(&rows, "weekly_review", "2027-01-18"),
        "weekly_review|2027-01-18|todo|none|2027-01-22|false"
    );

    // まとまり（phase）と担い手（actor）は定義の行のまま。
    let definitions: Vec<String> =
        cs_steps::step_board(&conn, "2027-01-21", Some(target.engagement_id))
            .unwrap()
            .iter()
            .map(|row| format!("{}|{}|{}", row.step_key, row.phase, row.actor))
            .collect();
    assert_eq!(
        definitions,
        [
            "assigned|handoff|lead",
            "handoff_job|handoff|fs",
            "handoff_plan|handoff|fs",
            "handoff_sheet|handoff|fs",
            "handoff_fs_cs|handoff|fs",
            "start_call|contract_start|cs",
            "start_mail|contract_start|cs",
            "prep_deck|meeting_prep|cs",
            "prep_job_draft|meeting_prep|cs",
            "prep_lead_review|meeting_prep|lead",
            "prep_roleplay|meeting_prep|cs",
            "prep_checklist|meeting_prep|cs",
            "handoff_cs_lead|meeting_prep|cs",
            "meeting_held|meeting|cs",
            "minutes|after_meeting|cs",
            "report_lead|after_meeting|cs",
            "followups|after_meeting|cs",
            "mail_after|after_meeting|cs",
            "hubspot_note|after_meeting|cs",
            "job_advice|job_posting|cs",
            "job_revise|job_posting|cs",
            "job_proofread|job_posting|lead",
            "job_approve|job_posting|lead",
            "job_publish|job_posting|cs",
            "job_publish_notice|job_posting|cs",
            "first_response_request|job_posting|cs",
            "weekly_review|operation|cs",
            "application_follow|operation|cs",
        ]
    );

    // 案件を絞らないときは、ほかの案件の行も混ざる（並びは engagement_id の順）。
    let all = board(&conn, "2027-01-21", None);
    assert!(all.len() > 28);
    let expected = expected_0121(target.kickoff);
    assert!(all
        .windows(expected.len())
        .any(|block| block == expected.as_slice()));
}

#[test]
fn 時点をそろえる_過去に戻しても同じ() {
    let dir = tempfile::tempdir().unwrap();
    let target = prepared_db(&dir);
    let conn = db::open(&target.path).unwrap();
    let e = Some(target.engagement_id);
    let k = target.kickoff.to_string();
    let r = target.regular.to_string();

    // 01-17: 案件の段階だけ（初回 MTG は 01-20 実施で予定なし、週も無い）。
    let rows_0117 = board(&conn, "2027-01-17", e);
    assert_eq!(
        rows_0117,
        vec![
            row("assigned", "", "done", "auto", "2027-01-15", false),
            row("handoff_job", "", "done", "manual", "2027-01-16", false),
            row("handoff_plan", "", "todo", "none", "2027-01-16", true),
            row("handoff_sheet", "", "done", "auto", "2027-01-16", false),
            row("handoff_fs_cs", "", "todo", "none", "2027-01-16", true),
            // 01-18 に付けた記録は見ない。
            row("start_call", "", "todo", "none", "2027-01-18", false),
            row("start_mail", "", "todo", "none", "2027-01-18", false),
            // 初回 MTG がまだなので起点なし。
            row("job_advice", "", "todo", "none", "", false),
            row("job_revise", "", "todo", "none", "", false),
            row("job_proofread", "", "todo", "none", "", false),
            row("job_approve", "", "todo", "none", "", false),
            row("job_publish", "", "todo", "none", "", false),
            row("job_publish_notice", "", "todo", "none", "", false),
            row("first_response_request", "", "todo", "none", "", false),
        ]
    );

    // 02-17: 案件 14・初回 12・定期 1 回目 7・週 5 × 2。
    let rows_0217 = board(&conn, "2027-02-17", e);
    assert_eq!(rows_0217.len(), 43);
    assert_eq!(count_scope_ref(&rows_0217, ""), 14);
    assert_eq!(count_scope_ref(&rows_0217, &k), 12);
    assert_eq!(count_scope_ref(&rows_0217, &r), 7);
    // 初回 MTG に付けた資料は定期には数えない。
    assert_eq!(
        find(&rows_0217, "prep_deck", &r),
        format!("prep_deck|{r}|todo|none|2027-02-16|true")
    );
    // 週は 2027-01-18〜2027-02-15 の 5 つ（1 週 2 行）。
    let weeks: Vec<&str> = rows_0217
        .iter()
        .filter(|line| line.starts_with("weekly_review|"))
        .map(|line| line.split('|').nth(1).unwrap())
        .collect();
    assert_eq!(
        weeks,
        vec![
            "2027-01-18",
            "2027-01-25",
            "2027-02-01",
            "2027-02-08",
            "2027-02-15"
        ]
    );
    assert_eq!(
        find(&rows_0217, "weekly_review", "2027-02-15"),
        "weekly_review|2027-02-15|todo|none|2027-02-19|false"
    );
    assert_eq!(
        find(&rows_0217, "weekly_review", "2027-01-18"),
        "weekly_review|2027-01-18|todo|none|2027-01-22|true"
    );

    // 01-21 → 02-17 → 01-21 と変えても、01-21 の結果は最初と同じ。
    let first = board(&conn, "2027-01-21", e);
    assert_eq!(first, expected_0121(target.kickoff));
    let _ = board(&conn, "2027-02-17", e);
    assert_eq!(board(&conn, "2027-01-21", e), first);

    // 見る日の形が違うとエラー。
    assert!(cs_steps::step_board(&conn, "2027-1-21", e).is_err());
    assert!(cs_steps::step_board(&conn, "2027-01-21T00:00:00Z", e).is_err());
}

// ---------------------------------------------------------------------
// 人が付ける
// ---------------------------------------------------------------------

#[test]
fn 人が付けた記録は最新の行が今の状態() {
    let dir = tempfile::tempdir().unwrap();
    let target = prepared_db(&dir);
    let mut conn = db::open(&target.path).unwrap();
    let e = target.engagement_id;
    let k = target.kickoff.to_string();
    let r = target.regular.to_string();
    let other = meeting_id_of(&target.path, "r4-d-1", "kickoff", None).to_string();
    let as_of = "2027-01-21";
    // now は 2027-01-21T01:00:00Z から 1 分ずつ進める。
    let now = |minute: u32| format!("2027-01-21T01:{minute:02}:00Z");
    // 1 行の `state|source`。
    let state_of = |conn: &Connection, step_key: &str, scope_ref: &str| -> String {
        let rows = board(conn, as_of, Some(e));
        find(&rows, step_key, scope_ref)
            .split('|')
            .skip(2)
            .take(2)
            .collect::<Vec<_>>()
            .join("|")
    };

    // 自動の段階に done は付けられない。skipped は付けられる。
    assert!(!set(
        &mut conn,
        e,
        "minutes",
        &k,
        "done",
        "none",
        None,
        &now(0)
    ));
    assert!(set(
        &mut conn,
        e,
        "minutes",
        &k,
        "skipped",
        "none",
        None,
        &now(1)
    ));
    assert_eq!(state_of(&conn, "minutes", &k), "skipped|manual");
    // そのあと todo を付けると todo・manual（最新の記録が todo）。
    assert!(set(
        &mut conn,
        e,
        "minutes",
        &k,
        "todo",
        "none",
        None,
        &now(2)
    ));
    assert_eq!(state_of(&conn, "minutes", &k), "todo|manual");
    // 宿題を発行済みの followups に skipped を付けても、事実があるので done・auto のまま。
    assert!(set(
        &mut conn,
        e,
        "followups",
        &k,
        "skipped",
        "none",
        None,
        &now(3)
    ));
    assert_eq!(state_of(&conn, "followups", &k), "done|auto");

    // ここからはどれもエラーで、ops_cs_step_marks の行数が変わらない。
    let before = count(&target.path, "SELECT COUNT(*) FROM ops_cs_step_marks");
    // scope_ref が月曜でない。
    assert!(!set(
        &mut conn,
        e,
        "weekly_review",
        "2027-01-19",
        "done",
        "none",
        None,
        &now(4)
    ));
    // 別の案件（r4-d-1）の初回 MTG の id。
    assert!(!set(
        &mut conn,
        e,
        "prep_roleplay",
        &other,
        "done",
        "none",
        None,
        &now(5)
    ));
    // 定期 1 回目は kickoff だけの段階の対象外。
    assert!(!set(
        &mut conn,
        e,
        "prep_roleplay",
        &r,
        "done",
        "none",
        None,
        &now(6)
    ));
    // 案件に 1 つの段階に scope_ref を付ける。
    assert!(!set(
        &mut conn,
        e,
        "handoff_job",
        "x",
        "done",
        "none",
        None,
        &now(7)
    ));
    // 知らない段階。
    assert!(!set(
        &mut conn,
        e,
        "nope",
        "",
        "done",
        "none",
        None,
        &now(8)
    ));
    // url に http:// はエラー。hubspot_id に数字以外もエラー。
    assert!(!set(
        &mut conn,
        e,
        "handoff_fs_cs",
        "",
        "done",
        "url",
        Some("http://example.invalid/"),
        &now(9)
    ));
    assert!(!set(
        &mut conn,
        e,
        "handoff_fs_cs",
        "",
        "done",
        "hubspot_id",
        Some("12a"),
        &now(10)
    ));
    // 同じ now で同じ段階をもう一度。
    assert!(!set(
        &mut conn,
        e,
        "minutes",
        &k,
        "todo",
        "none",
        None,
        &now(2)
    ));

    // 仕様書のリスト以外の誤り（どれもエラーで、何も書かない）。
    // 知らない案件・知らないメンバー。
    assert!(!set(
        &mut conn,
        999,
        "handoff_job",
        "",
        "done",
        "none",
        None,
        &now(11)
    ));
    assert!(cs_steps::set_step(
        &mut conn,
        e,
        "handoff_job",
        "",
        "done",
        "m-999",
        "none",
        None,
        &now(12)
    )
    .is_err());
    // none に evidence_ref。知らない状態。時刻の形が違う。
    assert!(!set(
        &mut conn,
        e,
        "handoff_job",
        "",
        "done",
        "none",
        Some("https://example.invalid/"),
        &now(13)
    ));
    assert!(!set(
        &mut conn,
        e,
        "handoff_job",
        "",
        "xyz",
        "none",
        None,
        &now(14)
    ));
    assert!(!set(
        &mut conn,
        e,
        "handoff_job",
        "",
        "done",
        "none",
        None,
        "2027-01-21 01:15:00"
    ));
    // MTG の scope_ref は cs_meeting_id の文字列だけ（余分な 0 は受け付けない）。
    assert!(!set(
        &mut conn,
        e,
        "prep_roleplay",
        &format!("0{k}"),
        "done",
        "none",
        None,
        &now(15)
    ));

    assert_eq!(
        count(&target.path, "SELECT COUNT(*) FROM ops_cs_step_marks"),
        before
    );
    assert_eq!(state_of(&conn, "minutes", &k), "todo|manual");
    assert_eq!(state_of(&conn, "handoff_job", ""), "done|manual");

    // 付けた記録は履歴として残る（書き換えない）。
    assert_eq!(
        count(
            &target.path,
            "SELECT COUNT(*) FROM ops_cs_step_marks WHERE step_key = 'minutes'"
        ),
        2
    );
}

// ---------------------------------------------------------------------
// 表の行で直せる（コードに埋め込んでいない確かめ）
// ---------------------------------------------------------------------

#[test]
fn 期限の日数は表の行で直す() {
    let dir = tempfile::tempdir().unwrap();
    let target = prepared_db(&dir);
    let conn = db::open(&target.path).unwrap();
    let e = Some(target.engagement_id);

    conn.execute(
        "UPDATE ops_cs_step_defs SET offset_days = 3 WHERE step_key = 'start_mail'",
        [],
    )
    .unwrap();
    let rows = board(&conn, "2027-01-21", e);
    assert_eq!(
        find(&rows, "start_mail", ""),
        "start_mail||todo|none|2027-01-21|false"
    );
}

#[test]
fn 使わない段階はactive_0で一覧から外れる() {
    let dir = tempfile::tempdir().unwrap();
    let target = prepared_db(&dir);
    let mut conn = db::open(&target.path).unwrap();
    let e = target.engagement_id;

    conn.execute(
        "UPDATE ops_cs_step_defs SET active = 0 WHERE step_key = 'application_follow'",
        [],
    )
    .unwrap();
    let rows = board(&conn, "2027-01-21", Some(e));
    assert_eq!(rows.len(), 27);
    assert!(rows
        .iter()
        .all(|line| !line.starts_with("application_follow|")));

    // active = 0 の段階には付けられない（scope_ref の形は合っているもの）。
    let before = count(&target.path, "SELECT COUNT(*) FROM ops_cs_step_marks");
    assert!(!set(
        &mut conn,
        e,
        "application_follow",
        "2027-01-18",
        "done",
        "none",
        None,
        "2027-01-21T01:00:00Z"
    ));
    assert_eq!(
        count(&target.path, "SELECT COUNT(*) FROM ops_cs_step_marks"),
        before
    );
}

#[test]
fn 契約開始日の項目名は設定の行で直す() {
    let dir = tempfile::tempdir().unwrap();
    let target = prepared_db(&dir);
    let conn = db::open(&target.path).unwrap();
    let e = Some(target.engagement_id);

    conn.execute(
        "UPDATE ops_settings SET value = 'no_such_prop' WHERE key = 'cs_step.contract_start_property'",
        [],
    )
    .unwrap();
    let rows = board(&conn, "2027-01-21", e);
    assert_eq!(
        find(&rows, "start_call", ""),
        "start_call||done|manual||false"
    );
    assert_eq!(
        find(&rows, "start_mail", ""),
        "start_mail||todo|none||false"
    );

    // 設定の行を消すとエラー（黙って既定に戻さない）。
    conn.execute(
        "DELETE FROM ops_settings WHERE key = 'cs_step.contract_start_property'",
        [],
    )
    .unwrap();
    assert!(cs_steps::step_board(&conn, "2027-01-21", e).is_err());
}

#[test]
fn 契約開始日の値が日付でなければ起点なし() {
    let dir = tempfile::tempdir().unwrap();
    let target = prepared_db(&dir);
    let conn = db::open(&target.path).unwrap();
    let e = Some(target.engagement_id);

    conn.execute(
        "UPDATE ops_deal_properties SET value = '2027/01/18' WHERE name = 'contract_start_date'",
        [],
    )
    .unwrap();
    // エラーにしない。契約開始日が起点の 2 行だけ期限なし（期限なしは期限切れにもならない）。
    let rows = board(&conn, "2027-01-21", e);
    assert_eq!(
        find(&rows, "start_call", ""),
        "start_call||done|manual||false"
    );
    assert_eq!(
        find(&rows, "start_mail", ""),
        "start_mail||todo|none||false"
    );
    let mut expected = expected_0121(target.kickoff);
    for line in &mut expected {
        if line.starts_with("start_call|") || line.starts_with("start_mail|") {
            *line = line
                .replace("|2027-01-18|", "||")
                .replace("|true", "|false");
        }
    }
    assert_eq!(rows, expected);
}

// ---------------------------------------------------------------------
// 初回 MTG が無い案件の起点
// ---------------------------------------------------------------------

#[test]
fn 初回mtgが無い案件の起点は設定で代える() {
    let dir = tempfile::tempdir().unwrap();
    let target = prepared_db(&dir);
    let conn = db::open(&target.path).unwrap();
    let e = Some(target.engagement_id);

    // 既定（none）。r5-d-1 の初回 MTG は 01-20 実施なので、01-19 の時点では無い。
    let rows = board(&conn, "2027-01-19", e);
    assert_eq!(rows.len(), 14);
    assert_eq!(count_scope_ref(&rows, ""), 14);
    assert_eq!(
        find(&rows, "job_publish", ""),
        "job_publish||todo|none||false"
    );

    // contract_start にすると、契約開始日（01-18）が起点になり、週の行も出る。
    conn.execute(
        "UPDATE ops_settings SET value = 'contract_start' WHERE key = 'cs_step.kickoff_fallback'",
        [],
    )
    .unwrap();
    let rows = board(&conn, "2027-01-19", e);
    assert_eq!(rows.len(), 16);
    assert_eq!(count_scope_ref(&rows, ""), 14);
    assert_eq!(
        find(&rows, "weekly_review", "2027-01-18"),
        "weekly_review|2027-01-18|todo|none|2027-01-22|false"
    );
    assert_eq!(
        find(&rows, "application_follow", "2027-01-18"),
        "application_follow|2027-01-18|todo|none|2027-01-22|false"
    );
    assert_eq!(
        find(&rows, "job_publish", ""),
        "job_publish||todo|none|2027-01-25|false"
    );
    assert_eq!(
        find(&rows, "job_advice", ""),
        "job_advice||todo|none|2027-01-21|false"
    );

    // 初回 MTG があるので、01-21 では代わりの起点を使わない（01-21 の表と同じ）。
    assert_eq!(board(&conn, "2027-01-21", e), expected_0121(target.kickoff));

    // 値が壊れていればエラー。行を消してもエラー。
    conn.execute(
        "UPDATE ops_settings SET value = 'xyz' WHERE key = 'cs_step.kickoff_fallback'",
        [],
    )
    .unwrap();
    assert!(cs_steps::step_board(&conn, "2027-01-19", e).is_err());
    conn.execute(
        "DELETE FROM ops_settings WHERE key = 'cs_step.kickoff_fallback'",
        [],
    )
    .unwrap();
    assert!(cs_steps::step_board(&conn, "2027-01-19", e).is_err());
}

// ---------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------

#[test]
fn cli_cs_stepsとcs_step_set() {
    let dir = tempfile::tempdir().unwrap();
    let target = prepared_db(&dir);
    let db = target.path.to_str().unwrap();
    let e = target.engagement_id.to_string();
    let k = target.kickoff.to_string();
    let now = "2027-01-21T02:00:00Z";

    let (code, out, err) = run_cli(
        &[
            "cs-steps",
            "--db",
            db,
            "--as-of",
            "2027-01-21",
            "--engagement",
            &e,
        ],
        now,
    );
    assert_eq!(code, 0, "{err}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 28);
    // engagement_id|step_key|scope_ref|state|due_date|overdue
    assert_eq!(lines[0], format!("{e}|assigned||done|2027-01-15|0"));
    assert_eq!(lines[7], format!("{e}|prep_deck|{k}|done|2027-01-19|0"));
    assert_eq!(lines[6], format!("{e}|start_mail||todo|2027-01-18|1"));

    // --open は state = 'todo' の行だけ。
    let (code, open_out, err) = run_cli(
        &[
            "cs-steps",
            "--db",
            db,
            "--as-of",
            "2027-01-21",
            "--engagement",
            &e,
            "--open",
        ],
        now,
    );
    assert_eq!(code, 0, "{err}");
    let open_lines: Vec<&str> = open_out.lines().collect();
    assert_eq!(open_lines.len(), 20);
    assert!(open_lines
        .iter()
        .all(|line| line.split('|').nth(3) == Some("todo")));

    // 人が付ける。出力は state=...。
    let (code, out, err) = run_cli(
        &[
            "cs-step-set",
            "--db",
            db,
            "--engagement",
            &e,
            "--step",
            "handoff_fs_cs",
            "--to",
            "done",
            "--member",
            "m-006",
            "--evidence-kind",
            "url",
            "--evidence-ref",
            "https://example.invalid/handoff",
        ],
        now,
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "state=done\n");
    let (code, out, err) = run_cli(
        &[
            "cs-steps",
            "--db",
            db,
            "--as-of",
            "2027-01-21",
            "--engagement",
            &e,
        ],
        now,
    );
    assert_eq!(code, 0, "{err}");
    assert!(out
        .lines()
        .any(|line| line == format!("{e}|handoff_fs_cs||done|2027-01-16|0")));

    // 自動で済みになる段階への done はエラー（終了コード 1）。
    let (code, _, err) = run_cli(
        &[
            "cs-step-set",
            "--db",
            db,
            "--engagement",
            &e,
            "--step",
            "minutes",
            "--scope-ref",
            &k,
            "--to",
            "done",
            "--member",
            "m-006",
        ],
        "2027-01-21T02:01:00Z",
    );
    assert_eq!(code, 1);
    assert!(!err.is_empty());

    // --to が違うときはエラー（終了コード 1）。入力の本文は出さない。
    let (code, _, err) = run_cli(
        &[
            "cs-step-set",
            "--db",
            db,
            "--engagement",
            &e,
            "--step",
            "handoff_fs_cs",
            "--to",
            "xyz",
            "--member",
            "m-006",
        ],
        "2027-01-21T02:02:00Z",
    );
    assert_eq!(code, 1);
    assert!(!err.contains("xyz"), "{err}");

    // 見る日の形が違うときはエラー（終了コード 1）。
    let (code, _, _) = run_cli(&["cs-steps", "--db", db, "--as-of", "2027-1-21"], now);
    assert_eq!(code, 1);

    // 必須の項目が足りない・知らないオプションがあるときは終了コード 2
    // （引数を読む段階で止まる。2026-12-19 RL18 で揃えた）。
    let (code, _, _) = run_cli(&["cs-steps", "--db", db], now);
    assert_eq!(code, 2);
    let (code, _, _) = run_cli(
        &["cs-steps", "--db", db, "--as-of", "2027-01-21", "--xyz"],
        now,
    );
    assert_eq!(code, 2);
    let (code, _, _) = run_cli(
        &[
            "cs-step-set",
            "--db",
            db,
            "--engagement",
            &e,
            "--step",
            "handoff_fs_cs",
        ],
        now,
    );
    assert_eq!(code, 2);
}

#[test]
fn cli_受け入れ条件の流れ() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ops.db");
    let db = path.to_str().unwrap();

    let (code, _, err) = run_cli(&["load-sample", "--db", db], NOW_RL04);
    assert_eq!(code, 0, "{err}");
    for (name, now) in [
        ("rl04.jsonl", NOW_RL04),
        ("rl05.jsonl", NOW_RL05),
        ("rl06.jsonl", NOW_RL06),
    ] {
        let (code, _, err) = run_cli(
            &[
                "ingest",
                "--db",
                db,
                "--file",
                fixture(name).to_str().unwrap(),
            ],
            now,
        );
        assert_eq!(code, 0, "{err}");
    }
    let (code, _, err) = run_cli(&["derive-events", "--db", db], NOW_RL05);
    assert_eq!(code, 0, "{err}");
    let (code, out, err) = run_cli(&["cs-sync", "--db", db], NOW_RL05);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "created=6\n");
    let (code, _, err) = run_cli(&["cs-classify", "--db", db], "2027-01-15T00:00:00Z");
    assert_eq!(code, 0, "{err}");
    let (code, _, err) = run_cli(
        &["cs-suggest", "--db", db, "--as-of", "2027-01-15"],
        "2027-01-15T02:00:00Z",
    );
    assert_eq!(code, 0, "{err}");
    let (code, out, err) = run_cli(&["cs-meetings-sync", "--db", db], NOW_RL06);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "created=3 filled=0\n");

    // 01-17 までに受注した案件は 5 件 × 案件の段階 14。MTG・週の行はまだ無い。
    let (code, out, err) = run_cli(&["cs-steps", "--db", db, "--as-of", "2027-01-17"], NOW_RL06);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.lines().count(), 70);
    let (code, open_out, err) = run_cli(
        &["cs-steps", "--db", db, "--as-of", "2027-01-17", "--open"],
        NOW_RL06,
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(open_out.lines().count(), 67);

    // 自動で済みは r5-d-1・r5-d-3（assigned）と r5-d-4（unmapped）の assigned の 3 行。
    // （行は engagement_id|step_key|scope_ref|state|due_date|overdue）
    let mut done: Vec<String> = out
        .lines()
        .filter(|line| {
            let columns: Vec<&str> = line.split('|').collect();
            columns[1] == "assigned" && columns[3] == "done"
        })
        .map(|line| line.split('|').next().unwrap().to_string())
        .collect();
    let mut expected: Vec<String> = ["r5-d-1", "r5-d-3", "r5-d-4"]
        .iter()
        .map(|hubspot_deal_id| engagement_id_of(&path, hubspot_deal_id).to_string())
        .collect();
    done.sort();
    expected.sort();
    assert_eq!(done, expected);
}
