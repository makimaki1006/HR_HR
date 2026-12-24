//! RL29 のテスト（商談の役職の内訳に、商談属性の入力が始まった月を注記する）。
//!
//! テストごとに一時ディレクトリの DB を作る。値はすべて架空（取引はサンプルの取引、人は `m-001` のような
//! サンプルの ID）。日付は 2027 年。
//!
//! - DB は RL25 のテストの `engaged_db` と同じ並び（private なので写した）。
//! - `month` = `2027-01`、`as_of` = `2027-01-14`。
//! - 注記の文はコードの定数なので、どの月の書き出しにも同じ文が出る（ここでは 1 か月分だけを確かめる）。

use super::{cs, db, derive, ingest, summary_export};
use rusqlite::Connection;
use std::fs;
use std::path::{Path, PathBuf};

const NOW: &str = "2027-01-14T03:00:00Z";
const MONTH: &str = "2027-01";
const AS_OF: &str = "2027-01-14";

/// `metrics.csv` の見出し。
const METRICS_HEADER: &str = "metric,label,source,fallback_source,note";

/// RL29 で足した文（3 行とも同じ文）。
const INPUT_NOTE: &str = "商談属性の入力は 2026-10 から。それより前は不明が多い。";

/// 仕様書の表の `note`（`meetings_held.decision_maker`）。
const DECISION_MAKER_NOTE: &str = "商談属性が「決定者商談」か「決裁者商談」の商談。接触の「決定者以上」と同じ分け方。商談属性の入力は 2026-10 から。それより前は不明が多い。meetings_level.csv";

/// 仕様書の表の `note`（`meetings_held.non_decision_maker`）。
const NON_DECISION_MAKER_NOTE: &str = "商談属性が「担当者商談」の商談。商談属性の入力は 2026-10 から。それより前は不明が多い。meetings_level.csv";

/// 仕様書の表の `note`（`meetings_held.unknown_level`）。
const UNKNOWN_LEVEL_NOTE: &str = "商談属性が空か、上の 3 つのどれでもない商談。別に数える（2026-12-19 仮決定）。商談属性の入力は 2026-10 から。それより前は不明が多い。meetings_level.csv";

/// 変えない行の `note`（RL25 の表）。
const DEALS_TOTAL_NOTE: &str = "batches.csv の行は list_batch.export_from（既定 2026-09-01）から見る日までに配った回のうち、今月に数が動きうる回（配った日が今月 1 日の list_batch.outcome_days 日前以後か、締め日が無いか今月 1 日より後の回）。締め日を過ぎた回も入る（今月配った回だけではない）。この列は回で配った時点の取引の数で、後から増えた取引は入れない。batches.csv";

/// 変えない行の `note`（RL26 の表）。
const BATCHES_OLD_DEALS_CALLED_NOTE: &str = "list_batch.export_from より前に配った回（消化の割合からは外す）の、配った取引のうち Zoom Phone の外向きの架電があった取引の数。架電はデータのある期間の分だけ。batches_old.csv";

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

/// RL14 のテスト A の DB（予実と CS）。RL25 のテストの `engaged_db` と同じ並び。
fn engaged_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = sample_db(dir);
    {
        let mut conn = db::open(&path).unwrap();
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

/// 書き出した CSV を読む（先頭の BOM は取り除く）。
fn read_export(path: &Path) -> String {
    let text = fs::read_to_string(path).unwrap();
    text.strip_prefix('\u{feff}').unwrap_or(&text).to_string()
}

/// `export_summary` を流す。
fn export(path: &Path, out: &Path) {
    let conn = open(path);
    summary_export::export_summary(&conn, MONTH, AS_OF, out).unwrap();
}

/// `metrics.csv` の行のうち、`metric` が一致する行の `note`。
///
/// 同じ `metric` の行は 1 つだけ。行は 5 つの欄（`note` に `,` が無いので引用符で囲まれない）。
fn note_of(lines: &[&str], metric: &str) -> String {
    let matched: Vec<&&str> = lines[1..]
        .iter()
        .filter(|line| line.split(',').next() == Some(metric))
        .collect();
    assert_eq!(matched.len(), 1, "{metric} の行は 1 つだけ");
    let fields: Vec<&str> = matched[0].split(',').collect();
    assert_eq!(fields.len(), 5, "{}", matched[0]);
    fields[4].to_string()
}

// ---------------------------------------------------------------------
// 1. 商談の 3 行の note
// ---------------------------------------------------------------------

/// 1. `metrics.csv` の `meetings_held.decision_maker`・`meetings_held.non_decision_maker`・
///    `meetings_held.unknown_level` の 3 行の `note` が、仕様書の表の文（RL29 で足した文を含む）。
#[test]
fn metrics_csvの商談の3行に注記が足る() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let out = dir.path().join("out");
    export(&path, &out);

    let metrics = read_export(&out.join("metrics.csv"));
    let lines: Vec<&str> = metrics.lines().collect();
    assert_eq!(lines[0], METRICS_HEADER);

    assert_eq!(
        note_of(&lines, "meetings_held.decision_maker"),
        DECISION_MAKER_NOTE
    );
    assert_eq!(
        note_of(&lines, "meetings_held.non_decision_maker"),
        NON_DECISION_MAKER_NOTE
    );
    assert_eq!(
        note_of(&lines, "meetings_held.unknown_level"),
        UNKNOWN_LEVEL_NOTE
    );

    // 3 行とも、注記は `meetings_level.csv` の前に足してある。
    for (metric, note) in [
        ("meetings_held.decision_maker", DECISION_MAKER_NOTE),
        ("meetings_held.non_decision_maker", NON_DECISION_MAKER_NOTE),
        ("meetings_held.unknown_level", UNKNOWN_LEVEL_NOTE),
    ] {
        assert_eq!(note_of(&lines, metric), note);
        assert!(note.ends_with(&format!("{INPUT_NOTE}meetings_level.csv")));
    }
}

// ---------------------------------------------------------------------
// 2. 行の数と、ほかの行の note
// ---------------------------------------------------------------------

/// 2. `metrics.csv` が 21 行（見出し + 20）のまま。ほかの行の `note` は RL25・RL26 の表の文のまま。
///    足した文は商談の 3 行だけに 1 回ずつ（計 3 回）出る。
#[test]
fn metrics_csvの行数とほかの行のnoteは変わらない() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let out = dir.path().join("out");
    export(&path, &out);

    let metrics = read_export(&out.join("metrics.csv"));
    let lines: Vec<&str> = metrics.lines().collect();
    assert_eq!(lines[0], METRICS_HEADER);
    assert_eq!(
        lines.len(),
        21,
        "見出し + 9 指標 + 9 行（RL25）+ 2 行（RL26）"
    );

    // ほかの行の文は変わらない（RL25・RL26 の表）。
    assert_eq!(note_of(&lines, "batches.deals_total"), DEALS_TOTAL_NOTE);
    assert_eq!(
        note_of(&lines, "batches_old.deals_called"),
        BATCHES_OLD_DEALS_CALLED_NOTE
    );

    // 足した文は商談の 3 行だけ。
    assert_eq!(metrics.matches(INPUT_NOTE).count(), 3, "{metrics}");
    for line in &lines[1..] {
        let metric = line.split(',').next().unwrap();
        if !metric.starts_with("meetings_held.") {
            assert!(!line.contains(INPUT_NOTE), "{line}");
        }
    }
}
