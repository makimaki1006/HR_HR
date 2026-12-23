//! RL30 のテスト（配った回の表に、範囲と今月の予実と合わない理由を注記する）。
//!
//! テストごとに一時ディレクトリの DB を作る。値はすべて架空（取引はサンプルの取引、人は `m-001` のような
//! サンプルの ID）。日付は 2027 年。
//!
//! - DB は RL29 のテストの `engaged_db` と同じ並び（private なので写した）。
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

/// `batches.csv` の見出し（RL20 のまま。変えない）。
const BATCHES_HEADER: &str = "batch_id,distributed_on,closes_on,deals_total,deals_called,deals_contact_only,appointments,meetings_held,won,member_id,list_key";

/// 仕様書の表の `note`（`batches.deals_total`）。
const DEALS_TOTAL_NOTE: &str = "batches.csv の行は list_batch.export_from（既定 2026-09-01）から見る日までに配った回のうち、今月に数が動きうる回（配った日が今月 1 日の list_batch.outcome_days 日前以後か、締め日が無いか今月 1 日より後の回）。締め日を過ぎた回も入る（今月配った回だけではない）。この列は回で配った時点の取引の数で、後から増えた取引は入れない。batches.csv";

/// 仕様書の表の `note`（`batches.appointments`）。
const APPOINTMENTS_NOTE: &str = "回の取引のうち、配った日から list_batch.outcome_days 日以内にアポのステージに入った取引の数（ステージの記録から数え、架電の記録は使わない）。同じ取引を後の回でも配ったときは、アポの日以前で最も新しい回に付く。progress.csv のアポの数（今月アポのステージに入った取引）とは合わない。理由は 3 つ: 配った日から数えるので前の月に入ったアポも入る・回で配っていない取引のアポは入らない・list_batch.export_from より前に配った回のアポは入らない。batches.csv";

/// 仕様書の表の `note`（`batches.meetings_held`）。
const MEETINGS_HELD_NOTE: &str = "同じく商談をした取引の数（付く回の決め方も同じ）。同じ理由で progress.csv の商談の数とは合わない。batches.csv";

/// 仕様書の表の `note`（`batches.won`）。
const WON_NOTE: &str = "同じく成約した取引の数（付く回の決め方も同じ）。同じ理由で progress.csv の成約の数とは合わない。batches.csv";

/// 変えない行の `note`（RL25 の表）。
const DEALS_CALLED_NOTE: &str = "配った取引のうち、配った日から、締め日の前日と見る日の早い方までに Zoom Phone の外向きの架電があった取引の数。HubSpot の通話では補わない。Zoom の通話の記録が無い日・人の架電は入らない（2026-12-19 仮決定）。batches.csv";

/// 変えない行の `note`（RL26 の表）。
const BATCHES_OLD_DEALS_CALLED_NOTE: &str = "list_batch.export_from より前に配った回（消化の割合からは外す）の、配った取引のうち Zoom Phone の外向きの架電があった取引の数。架電はデータのある期間の分だけ。batches_old.csv";

/// 変えない行の `note`（RL25 の表。RL29 で足した文を含む）。
const UNKNOWN_LEVEL_NOTE: &str = "商談属性が空か、上の 3 つのどれでもない商談。別に数える（2026-12-19 仮決定）。商談属性の入力は 2026-10 から。それより前は不明が多い。meetings_level.csv";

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

/// RL14 のテスト A の DB（予実と CS）。RL29 のテストの `engaged_db` と同じ並び。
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
// 1. 配った回の 4 行の note
// ---------------------------------------------------------------------

/// 1. `metrics.csv` の `batches.deals_total`・`batches.appointments`・`batches.meetings_held`・
///    `batches.won` の 4 行の `note` が、仕様書の表の文（範囲と、今月の予実と合わない理由）。
#[test]
fn metrics_csvの配った回の4行に範囲と理由の注記が足る() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let out = dir.path().join("out");
    export(&path, &out);

    let metrics = read_export(&out.join("metrics.csv"));
    let lines: Vec<&str> = metrics.lines().collect();
    assert_eq!(lines[0], METRICS_HEADER);

    for (metric, note) in [
        ("batches.deals_total", DEALS_TOTAL_NOTE),
        ("batches.appointments", APPOINTMENTS_NOTE),
        ("batches.meetings_held", MEETINGS_HELD_NOTE),
        ("batches.won", WON_NOTE),
    ] {
        assert_eq!(note_of(&lines, metric), note, "{metric}");
        assert!(note.ends_with("batches.csv"), "{metric}");
    }
}

// ---------------------------------------------------------------------
// 2. 行の数と、ほかの行の note
// ---------------------------------------------------------------------

/// 2. `metrics.csv` が 21 行（見出し + 20）のままで、ほかの行の `note` は変わらない
///    （`batches.deals_called`・`batches_old.deals_called`・`meetings_held.unknown_level`）。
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

    assert_eq!(note_of(&lines, "batches.deals_called"), DEALS_CALLED_NOTE);
    assert_eq!(
        note_of(&lines, "batches_old.deals_called"),
        BATCHES_OLD_DEALS_CALLED_NOTE
    );
    assert_eq!(
        note_of(&lines, "meetings_held.unknown_level"),
        UNKNOWN_LEVEL_NOTE
    );
}

// ---------------------------------------------------------------------
// 3. batches.csv の見出し
// ---------------------------------------------------------------------

/// 3. `batches.csv` の見出しが RL20 のまま（列を足していない）。
#[test]
fn batches_csvの見出しは変わらない() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let out = dir.path().join("out");
    export(&path, &out);

    let batches = read_export(&out.join("batches.csv"));
    let lines: Vec<&str> = batches.lines().collect();
    assert_eq!(lines[0], BATCHES_HEADER);
    for line in &lines[1..] {
        assert_eq!(line.split(',').count(), 11, "{line}");
    }
}

// ---------------------------------------------------------------------
// 4. metrics.csv のどの行も 5 列
// ---------------------------------------------------------------------

/// 4. `metrics.csv` のどの行も、CSV として読むと 5 列（文に `,` が入っていないので引用符で囲まれない）。
#[test]
fn metrics_csvのどの行も5列() {
    let dir = tempfile::tempdir().unwrap();
    let path = engaged_db(&dir);
    let out = dir.path().join("out");
    export(&path, &out);

    let metrics = read_export(&out.join("metrics.csv"));
    let lines: Vec<&str> = metrics.lines().collect();
    assert_eq!(lines.len(), 21);
    for line in &lines {
        assert_eq!(line.split(',').count(), 5, "{line}");
        assert!(!line.contains('"'), "{line}");
    }
}
