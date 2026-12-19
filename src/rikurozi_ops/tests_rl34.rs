//! RL34 のテスト（アポとヨミの質の内訳）。
//!
//! テストごとに一時ディレクトリの DB を作る。値はすべて架空（取引はサンプルの取引、
//! 人は `m-001` のようなサンプルの ID）。日付は 2027 年。
//!
//! - DB は RL25 のテストの `engaged_db` と同じ並び（private なので写した）。
//! - 書き出しは `month` = `2027-02`、`as_of` = `2027-02-10`。`engaged_db` の 2 月の出来事は、
//!   取引 `r4-d-3` が 2027-02-02 にアポへ入り直した 1 件（`m-003`・ユニット `u-fs-2`、項目なし）だけ。

use super::{cli, cs, db, derive, hubspot_export, ingest, quality_export};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const NOW: &str = "2027-02-10T03:00:00Z";
const MONTH: &str = "2027-02";
const AS_OF: &str = "2027-02-10";

const YOMI_HEADER: &str =
    "scope_type,scope_id,yomi,yomi_a,yomi_b,yomi_c,yomi_d,yomi_unknown,decision_maker,note";
const APPOINTMENT_HEADER: &str = "scope_type,scope_id,appointments,rank_s,rank_a,rank_b,rank_c,rank_no_call,rank_unavailable,rank_unknown,ai_attend,ai_normal,ai_warning,ai_no_transcript,ai_judge_failed,ai_unknown,note";

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/rikurozi_ops/fixtures/ingest")
        .join(name)
}

/// migrate → load_sample → RL04・RL05 の取り込み → 出来事 → CS（RL25 の `engaged_db` と同じ並び）。
fn engaged_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("ops.db");
    {
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW).unwrap();
        db::load_sample(&mut conn).unwrap();
        ingest::ingest_file(&mut conn, &fixture("rl04.jsonl"), NOW).unwrap();
        ingest::ingest_file(&mut conn, &fixture("rl05.jsonl"), NOW).unwrap();
        derive::derive_funnel_events(&mut conn, 1).unwrap();
        cs::sync_engagements(&mut conn).unwrap();
    }
    path
}

fn open(path: &Path) -> Connection {
    db::open(path).unwrap()
}

/// 出来事を 1 件足す（`source` は `hubspot`）。
#[allow(clippy::too_many_arguments)]
fn add_event(
    conn: &Connection,
    deal_id: i64,
    member_id: &str,
    day: &str,
    event_type: &str,
    decision_level: Option<&str>,
    detail: Option<&str>,
    source_event_key: &str,
) {
    conn.execute(
        "INSERT INTO ops_funnel_events
           (deal_id, member_id, event_type, occurred_at, occurred_date,
            decision_level, agreed, detail, source, source_event_key)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, 'hubspot', ?8)",
        params![
            deal_id,
            member_id,
            event_type,
            format!("{day}T02:00:00Z"),
            day,
            decision_level,
            detail,
            source_event_key
        ],
    )
    .unwrap();
}

/// 取引の項目を入れる（同じ名前があれば置き換える）。
fn set_property(conn: &Connection, deal_id: i64, name: &str, value: Option<&str>) {
    conn.execute(
        "INSERT INTO ops_deal_properties (deal_id, name, value) VALUES (?1, ?2, ?3)
         ON CONFLICT (deal_id, name) DO UPDATE SET value = excluded.value",
        params![deal_id, name, value],
    )
    .unwrap();
}

/// `m-001` の 2027-02-03 に、区分 A・B・C・D・空のヨミを 1 件ずつ足す。
fn add_five_yomi(conn: &Connection) {
    let rows: [(Option<&str>, Option<&str>); 5] = [
        (Some("approver"), Some("A")),
        (Some("approver"), Some("B")),
        (Some("decider"), Some("C")),
        (Some("person"), Some("D")),
        (None, None),
    ];
    for (i, (level, detail)) in rows.into_iter().enumerate() {
        add_event(
            conn,
            1,
            "m-001",
            "2027-02-03",
            "yomi",
            level,
            detail,
            &format!("derive:v1:yomi:rl34-{i}:-"),
        );
    }
}

/// `m-002` の 2027-02-04 に、取引 1〜5 のアポを 1 件ずつ足し、取引の項目を入れる。
///
/// | 取引 | talk_apo_rank | apo_ai_grade |
/// |---|---|---|
/// | 1 | S | attend |
/// | 2 | C | warning |
/// | 3 | no_call | unexpected（候補に無い値） |
/// | 4 | 空（NULL） | 行なし |
/// | 5 | 行なし | 行なし |
fn add_five_appointments(conn: &Connection) {
    set_property(conn, 1, "talk_apo_rank", Some("S"));
    set_property(conn, 2, "talk_apo_rank", Some("C"));
    set_property(conn, 3, "talk_apo_rank", Some("no_call"));
    set_property(conn, 4, "talk_apo_rank", None);
    set_property(conn, 1, "apo_ai_grade", Some("attend"));
    set_property(conn, 2, "apo_ai_grade", Some("warning"));
    set_property(conn, 3, "apo_ai_grade", Some("unexpected"));
    for deal_id in 1..=5 {
        add_event(
            conn,
            deal_id,
            "m-002",
            "2027-02-04",
            "appointment",
            None,
            None,
            &format!("derive:v1:appointment:rl34-{deal_id}:-"),
        );
    }
}

type YomiRow = (i64, i64, i64, i64, i64, i64, i64);

fn yomi_row(conn: &Connection, day: &str, member_id: &str) -> Option<YomiRow> {
    conn.query_row(
        "SELECT yomi, yomi_a, yomi_b, yomi_c, yomi_d, yomi_unknown, decision_maker
           FROM ops_v_member_daily_yomi_levels WHERE day = ?1 AND member_id = ?2",
        params![day, member_id],
        |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
            ))
        },
    )
    .optional()
    .unwrap()
}

fn appointment_row(conn: &Connection, day: &str, member_id: &str) -> Option<Vec<i64>> {
    conn.query_row(
        "SELECT appointments, rank_s, rank_a, rank_b, rank_c, rank_no_call, rank_unavailable,
                rank_unknown, ai_attend, ai_normal, ai_warning, ai_no_transcript, ai_judge_failed,
                ai_unknown
           FROM ops_v_member_daily_appointment_quality WHERE day = ?1 AND member_id = ?2",
        params![day, member_id],
        |row| (0..14).map(|i| row.get::<_, i64>(i)).collect(),
    )
    .optional()
    .unwrap()
}

/// ビューの全部の行（(業務日, メンバー) → 列 `column`）。
fn view_all(conn: &Connection, view: &str, column: &str) -> BTreeMap<(String, String), i64> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT day, member_id, {column} FROM {view} ORDER BY day, member_id"
        ))
        .unwrap();
    let rows = stmt
        .query_map([], |row| {
            Ok((
                (row.get::<_, String>(0)?, row.get::<_, String>(1)?),
                row.get::<_, i64>(2)?,
            ))
        })
        .unwrap();
    rows.map(|row| row.unwrap()).collect()
}

/// `ops_v_member_daily_metrics` の列 `column` が 1 以上の行だけ。
fn metrics_nonzero(conn: &Connection, column: &str) -> BTreeMap<(String, String), i64> {
    view_all(conn, "ops_v_member_daily_metrics", column)
        .into_iter()
        .filter(|(_, n)| *n > 0)
        .collect()
}

fn read_export(path: &Path) -> String {
    let text = fs::read_to_string(path).unwrap();
    text.strip_prefix('\u{feff}').unwrap_or(&text).to_string()
}

fn export(path: &Path, out: &Path) -> quality_export::QualityExport {
    let conn = open(path);
    quality_export::export_quality(&conn, MONTH, AS_OF, out).unwrap()
}

fn run_cli(args: &[&str]) -> (i32, String, String) {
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

// ---------------------------------------------------------------------
// 1. ヨミの区分
// ---------------------------------------------------------------------

/// 1. 区分 A・B・C・D・空のヨミを 1 件ずつ足すと、その行が
///    yomi 5・A 1・B 1・C 1・D 1・不明 1・決定者以上 3。
#[test]
fn ヨミが区分ごとに分かれる() {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(&engaged_db(&dir));
    assert_eq!(yomi_row(&conn, "2027-02-03", "m-001"), None);
    add_five_yomi(&conn);
    assert_eq!(
        yomi_row(&conn, "2027-02-03", "m-001"),
        Some((5, 1, 1, 1, 1, 1, 3))
    );
}

// ---------------------------------------------------------------------
// 2. 予実の数と同じ出来事を数える
// ---------------------------------------------------------------------

/// 2. ビューの yomi・appointments が、どの (業務日, メンバー) でも `ops_v_member_daily_metrics` と同じ。
///    契約種別が `CS-` の取引・別の版の出来事は、どちらにも入らない。
#[test]
fn 予実のビューと同じ出来事を数える() {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(&engaged_db(&dir));
    add_five_yomi(&conn);
    add_five_appointments(&conn);

    // 取引 6 を CS の流れにして、ヨミとアポを 1 件ずつ足す（どちらにも入らない）。
    set_property(&conn, 6, "contract_type", Some("CS-継続契約"));
    add_event(
        &conn,
        6,
        "m-001",
        "2027-02-03",
        "yomi",
        Some("approver"),
        Some("B"),
        "derive:v1:yomi:rl34-cs:-",
    );
    add_event(
        &conn,
        6,
        "m-002",
        "2027-02-04",
        "appointment",
        None,
        None,
        "derive:v1:appointment:rl34-cs:-",
    );
    // 別の版（v2）の出来事も入らない。
    add_event(
        &conn,
        2,
        "m-001",
        "2027-02-03",
        "yomi",
        Some("person"),
        Some("D"),
        "derive:v2:yomi:rl34-v2:-",
    );
    add_event(
        &conn,
        2,
        "m-002",
        "2027-02-04",
        "appointment",
        None,
        None,
        "derive:v2:appointment:rl34-v2:-",
    );

    let yomi = view_all(&conn, "ops_v_member_daily_yomi_levels", "yomi");
    assert_eq!(yomi, metrics_nonzero(&conn, "yomi"));
    let appointments = view_all(
        &conn,
        "ops_v_member_daily_appointment_quality",
        "appointments",
    );
    assert_eq!(appointments, metrics_nonzero(&conn, "appointments"));

    // 足した 5 件だけ（CS の取引・v2 は入らない）。
    assert_eq!(
        yomi.get(&("2027-02-03".to_string(), "m-001".to_string())),
        Some(&5)
    );
    assert_eq!(
        appointments.get(&("2027-02-04".to_string(), "m-002".to_string())),
        Some(&5)
    );
}

// ---------------------------------------------------------------------
// 3. アポのランク・自動判定の区分
// ---------------------------------------------------------------------

/// 3. 取引の項目の値ごとに分かれる。空・行なし・候補に無い値は不明。
#[test]
fn アポがランクと区分ごとに分かれる() {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(&engaged_db(&dir));
    add_five_appointments(&conn);
    assert_eq!(
        appointment_row(&conn, "2027-02-04", "m-002"),
        Some(vec![
            5, // appointments
            1, 0, 0, 1, 1, 0, 2, // S A B C no_call unavailable unknown
            1, 0, 1, 0, 0, 3, // attend normal warning no_transcript judge_failed unknown
        ])
    );
}

// ---------------------------------------------------------------------
// 4. 書き出し
// ---------------------------------------------------------------------

/// 4. 2 つのファイルの中身（人・ユニット・部署。期間の外の出来事は入らない）。
#[test]
fn 書き出しが人とユニットと部署に分かれる() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    {
        let conn = open(&path);
        add_five_yomi(&conn);
        add_five_appointments(&conn);
        // 期間の外（前の月・as_of の翌日）は入らない。
        add_event(
            &conn,
            2,
            "m-001",
            "2027-01-31",
            "yomi",
            Some("person"),
            Some("D"),
            "derive:v1:yomi:rl34-jan:-",
        );
        add_event(
            &conn,
            2,
            "m-002",
            "2027-02-11",
            "appointment",
            None,
            None,
            "derive:v1:appointment:rl34-after:-",
        );
    }
    let out = dir.path().join("quality");
    let summary = export(&path, &out);
    assert_eq!(
        summary,
        quality_export::QualityExport {
            yomi_rows: 3,
            appointment_rows: 5,
            rank_present: true,
            grade_present: true,
        }
    );

    let yomi_note = quality_export::YOMI_NOTE;
    assert_eq!(
        read_export(&out.join("yomi_level.csv")),
        format!(
            "{YOMI_HEADER}\n\
             member,m-001,5,1,1,1,1,1,3,{yomi_note}\n\
             unit,u-fs-1,5,1,1,1,1,1,3,{yomi_note}\n\
             department,fs,5,1,1,1,1,1,3,{yomi_note}\n"
        )
    );

    let note = format!(
        "{}。{}",
        quality_export::RANK_NOTE_PRESENT,
        quality_export::GRADE_NOTE_PRESENT
    );
    assert_eq!(
        read_export(&out.join("appointments_quality.csv")),
        format!(
            "{APPOINTMENT_HEADER}\n\
             member,m-002,5,1,0,0,1,1,0,2,1,0,1,0,0,3,{note}\n\
             member,m-003,1,0,0,0,0,0,0,1,0,0,0,0,0,1,{note}\n\
             unit,u-fs-1,5,1,0,0,1,1,0,2,1,0,1,0,0,3,{note}\n\
             unit,u-fs-2,1,0,0,0,0,0,0,1,0,0,0,0,0,1,{note}\n\
             department,fs,6,1,0,0,1,1,0,3,1,0,1,0,0,4,{note}\n"
        )
    );
}

/// 5. 受け渡しに項目が無いとき: 全部不明で数え、注記で分かる（行は落とさない）。CLI にも出る。
#[test]
fn 項目が無いときは不明で数えて注記する() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    {
        let conn = open(&path);
        for deal_id in [1, 2] {
            add_event(
                &conn,
                deal_id,
                "m-002",
                "2027-02-04",
                "appointment",
                None,
                None,
                &format!("derive:v1:appointment:rl34-missing-{deal_id}:-"),
            );
        }
    }
    let out = dir.path().join("quality");
    let db_arg = path.to_str().unwrap().to_string();
    let out_arg = out.to_str().unwrap().to_string();
    let (code, stdout, stderr) = run_cli(&[
        "export-quality",
        "--db",
        &db_arg,
        "--month",
        MONTH,
        "--as-of",
        AS_OF,
        "--out-dir",
        &out_arg,
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        stdout,
        "yomi_rows=0 appointment_rows=5 rank_column=no ai_column=no\n"
    );

    let note = format!(
        "{}。{}",
        quality_export::RANK_NOTE_MISSING,
        quality_export::GRADE_NOTE_MISSING
    );
    assert_eq!(
        read_export(&out.join("appointments_quality.csv")),
        format!(
            "{APPOINTMENT_HEADER}\n\
             member,m-002,2,0,0,0,0,0,0,2,0,0,0,0,0,2,{note}\n\
             member,m-003,1,0,0,0,0,0,0,1,0,0,0,0,0,1,{note}\n\
             unit,u-fs-1,2,0,0,0,0,0,0,2,0,0,0,0,0,2,{note}\n\
             unit,u-fs-2,1,0,0,0,0,0,0,1,0,0,0,0,0,1,{note}\n\
             department,fs,3,0,0,0,0,0,0,3,0,0,0,0,0,3,{note}\n"
        )
    );
    // ヨミが無い月は見出しだけ。
    assert_eq!(
        read_export(&out.join("yomi_level.csv")),
        format!("{YOMI_HEADER}\n")
    );
}

/// 6. BOM・出力先が空でないとき・月の外の as_of。
#[test]
fn 出力先と引数の検査() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);

    let out = dir.path().join("quality");
    export(&path, &out);
    for name in quality_export::FILE_NAMES {
        let bytes = fs::read(out.join(name)).unwrap();
        assert!(
            bytes.starts_with(&[0xEF, 0xBB, 0xBF]),
            "{name} の先頭が BOM"
        );
    }

    // 空でない出力先はエラーで、何も足さない。
    let busy = dir.path().join("busy");
    fs::create_dir_all(&busy).unwrap();
    fs::write(busy.join("other.txt"), "x").unwrap();
    let conn = open(&path);
    assert!(quality_export::export_quality(&conn, MONTH, AS_OF, &busy).is_err());
    let names: Vec<String> = fs::read_dir(&busy)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(names, vec!["other.txt".to_string()]);

    // as_of が month の外。
    let other = dir.path().join("other");
    assert!(quality_export::export_quality(&conn, MONTH, "2027-03-01", &other).is_err());
    assert!(!other.exists());

    // 引数が足りない CLI は 2。
    let (code, _, _) = run_cli(&["export-quality", "--month", MONTH]);
    assert_eq!(code, 2);
}

// ---------------------------------------------------------------------
// 7. 取り込みの許可リスト
// ---------------------------------------------------------------------

/// 7. 受け渡しの取引に `talk_apo_rank`・`apo_ai_grade` があれば、変換と取り込みを通って
///    `ops_deal_properties` に入る。
#[test]
fn 受け渡しの項目が取り込まれる() {
    let dir = tempfile::tempdir().unwrap();
    let handoff = dir.path().join("hubspot");
    fs::create_dir_all(&handoff).unwrap();
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/rikurozi_ops/fixtures/hubspot_export");
    for entry in fs::read_dir(&source).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), handoff.join(entry.file_name())).unwrap();
    }
    let batch_path = handoff.join("deals-batch-0001.json");
    let mut batch: Value = serde_json::from_slice(&fs::read(&batch_path).unwrap()).unwrap();
    assert_eq!(batch["results"][0]["id"], Value::String("101".to_string()));
    let properties = batch["results"][0]["properties"].as_object_mut().unwrap();
    properties.insert("talk_apo_rank".to_string(), Value::String("A".to_string()));
    properties.insert("apo_ai_grade".to_string(), Value::String(String::new()));
    fs::write(&batch_path, batch.to_string()).unwrap();

    let mut buffer = Vec::new();
    hubspot_export::export_dir(&handoff, &mut buffer).unwrap();
    let text = String::from_utf8(buffer.clone()).unwrap();
    let deal: Value = text
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|row| row["object_type"] == "deal" && row["external_id"] == "101")
        .unwrap();
    assert_eq!(deal["data"]["properties"]["talk_apo_rank"], "A");
    assert_eq!(deal["data"]["properties"]["apo_ai_grade"], Value::Null);

    let file = dir.path().join("rl34.jsonl");
    fs::write(&file, &buffer).unwrap();
    let mut conn = db::open(&dir.path().join("ops.db")).unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    ingest::ingest_file(&mut conn, &file, NOW).unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT p.name, p.value FROM ops_deal_properties p
               JOIN ops_deals d ON d.deal_id = p.deal_id
              WHERE d.hubspot_deal_id = '101' AND p.name IN ('talk_apo_rank', 'apo_ai_grade')
              ORDER BY p.name",
        )
        .unwrap();
    let rows: Vec<(String, Option<String>)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(
        rows,
        vec![
            ("apo_ai_grade".to_string(), None),
            ("talk_apo_rank".to_string(), Some("A".to_string())),
        ]
    );
}

/// 8. 注記の文に `,` が入っていない（CSV の列がずれない）。
#[test]
fn 注記にカンマが無い() {
    for note in [
        quality_export::YOMI_NOTE,
        &quality_export::appointment_note(true, true),
        &quality_export::appointment_note(false, false),
    ] {
        assert!(!note.contains(','), "{note}");
    }
}
