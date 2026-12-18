//! RL12 のテスト。
//!
//! テストはネットワークに出ない。写しは一時ディレクトリに `fixtures/zoom_export/` を写してから直す。
//! `now` は `2027-01-08T00:00:00Z` に固定する。

use super::{cli, db, ingest, zoom_export};
use rusqlite::types::Value;
use rusqlite::Connection;
use serde_json::{json, Value as Json};
use std::path::{Path, PathBuf};

const NOW: &str = "2027-01-08T00:00:00Z";

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/rikurozi_ops/fixtures/zoom_export")
}

/// `fixtures/zoom_export/` を一時ディレクトリに写して、そのディレクトリを返す。
fn copy_fixtures(dir: &tempfile::TempDir) -> PathBuf {
    let target = dir.path().join("zoom");
    std::fs::create_dir_all(&target).unwrap();
    for entry in std::fs::read_dir(fixture_dir()).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), target.join(entry.file_name())).unwrap();
    }
    target
}

fn read_json(path: &Path) -> Json {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn write_json(path: &Path, value: &Json) {
    std::fs::write(path, serde_json::to_string(value).unwrap()).unwrap();
}

/// 変換して、出力行（JSON の値）と戻り値を返す。エラーなら文を返す。
fn export(dir: &Path) -> Result<(Vec<Json>, zoom_export::ZoomExportSummary), String> {
    let mut out: Vec<u8> = Vec::new();
    let summary = zoom_export::export_dir(dir, &mut out).map_err(|e| format!("{e:#}"))?;
    let lines = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Json>(line).unwrap())
        .collect();
    Ok((lines, summary))
}

fn export_ok(dir: &Path) -> (Vec<Json>, zoom_export::ZoomExportSummary) {
    export(dir).unwrap()
}

/// 変換がエラーになることを確認し、文を返す（エラーのときは何も書かないことも確かめる）。
fn export_err(dir: &Path) -> String {
    let mut out: Vec<u8> = Vec::new();
    let error = zoom_export::export_dir(dir, &mut out)
        .map(|_| ())
        .expect_err("エラーになるはず");
    assert!(out.is_empty(), "エラーのときは何も書かない");
    format!("{error:#}")
}

/// 仕様書の期待値（4 行。順も同じ）。
fn expected_lines() -> Vec<Json> {
    vec![
        json!({"source":"zoom_phone","object_type":"call_log","external_id":"zl-1","data":{"start_time":"2027-01-05T00:30:00Z","direction":"outbound","user_id":"zu-901","duration":65,"result":"Auto Recorded","callee_number":"312345678"}}),
        json!({"source":"zoom_phone","object_type":"call_log","external_id":"zl-2","data":{"start_time":"2027-01-05T01:00:00Z","direction":"outbound","user_id":"zu-901","duration":0,"result":"Call Cancel","callee_number":"312345679"}}),
        json!({"source":"zoom_phone","object_type":"call_log","external_id":"zl-3","data":{"start_time":"2027-01-05T02:00:00Z","direction":"outbound","user_id":"zu-903","result":"No Answer","callee_number":null}}),
        json!({"source":"zoom_phone","object_type":"call_log","external_id":"zl-4","data":{"start_time":"2027-01-05T16:00:00Z","direction":"outbound","user_id":"zu-903","duration":30,"result":"Call connected","callee_number":"498765432"}}),
    ]
}

/// 出力行の `external_id` を順に取り出す。
fn external_ids(lines: &[Json]) -> Vec<String> {
    lines
        .iter()
        .map(|line| line["external_id"].as_str().unwrap().to_string())
        .collect()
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

fn to_strings(rows: &[Vec<&str>]) -> Vec<Vec<String>> {
    rows.iter()
        .map(|row| row.iter().map(|s| s.to_string()).collect())
        .collect()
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

/// 写しの `manifest.json` の `counts.calls` を書き換える。
fn set_manifest_calls(dir: &Path, calls: u64) {
    let path = dir.join("manifest.json");
    let mut manifest = read_json(&path);
    manifest["counts"]["calls"] = json!(calls);
    write_json(&path, &manifest);
}

/// 写しの `call-logs-*.json` の、`id` が `id` の行を書き換える。
fn update_row(
    dir: &Path,
    file: &str,
    id: &str,
    update: impl FnOnce(&mut serde_json::Map<String, Json>),
) {
    let path = dir.join(file);
    let mut value = read_json(&path);
    let rows = value["call_logs"].as_array_mut().unwrap();
    let row = rows.iter_mut().find(|row| row["id"] == json!(id)).unwrap();
    update(row.as_object_mut().unwrap());
    write_json(&path, &value);
}

// ---------------------------------------------------------------------
// 変換
// ---------------------------------------------------------------------

#[test]
fn 外向きの通話だけを重なりを除いて出す() {
    let (lines, summary) = export_ok(&fixture_dir());
    assert_eq!(lines, expected_lines());
    assert_eq!(summary.to_string(), "calls=4 duplicates=1 skipped_calls=0");
}

#[test]
fn 出した行を_migrate_だけ当てた_db_に取り込める() {
    let dir = tempfile::tempdir().unwrap();
    let jsonl = dir.path().join("zoom.jsonl");
    let mut out: Vec<u8> = Vec::new();
    zoom_export::export_dir(&fixture_dir(), &mut out).unwrap();
    std::fs::write(&jsonl, out).unwrap();

    let mut conn = db::open(&dir.path().join("ops.db")).unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    let summary = ingest::ingest_file(&mut conn, &jsonl, NOW).unwrap();
    assert_eq!(summary.lines_total, 4);
    assert_eq!(summary.applied, 4);
    assert_eq!(summary.rejected, 0);
    assert_eq!(summary.pending_ref, 0);
    assert_eq!(summary.errors, 0);

    // call_result は RL03 の決まり（`Auto Recorded` だけが `connected`）。
    // occurred_date は日本時間。member_id は対応表が空なので NULL。
    let actual = rows(
        &conn,
        "SELECT source_activity_id, call_result, occurred_date, member_id, direction,
                duration_sec, counterpart_tail
           FROM ops_activities ORDER BY source_activity_id",
    );
    let expected = to_strings(&[
        vec![
            "zl-1",
            "connected",
            "2027-01-05",
            "",
            "outbound",
            "65",
            "312345678",
        ],
        vec![
            "zl-2",
            "other",
            "2027-01-05",
            "",
            "outbound",
            "0",
            "312345679",
        ],
        vec!["zl-3", "no_answer", "2027-01-05", "", "outbound", "", ""],
        vec![
            "zl-4",
            "other",
            "2027-01-06",
            "",
            "outbound",
            "30",
            "498765432",
        ],
    ]);
    assert_eq!(actual, expected);
}

#[test]
fn manifest_が無ければエラー() {
    let dir = tempfile::tempdir().unwrap();
    let target = copy_fixtures(&dir);
    std::fs::remove_file(target.join("manifest.json")).unwrap();
    let error = export_err(&target);
    assert!(error.contains("manifest.json"), "{error}");
}

#[test]
fn format_が_1_でなければエラー() {
    let dir = tempfile::tempdir().unwrap();
    let target = copy_fixtures(&dir);
    let path = target.join("manifest.json");
    let mut manifest = read_json(&path);
    manifest["format"] = json!(2);
    write_json(&path, &manifest);
    let error = export_err(&target);
    assert!(error.contains("format"), "{error}");
}

#[test]
fn 壊れたファイルはファイル名を出してエラー() {
    let dir = tempfile::tempdir().unwrap();
    let target = copy_fixtures(&dir);
    let name = "call-logs-2027-01-06-0001.json";
    std::fs::write(target.join(name), "{").unwrap();
    let error = export_err(&target);
    assert!(error.contains(name), "{error}");
}

#[test]
fn manifest_の件数と合わなければエラー() {
    let dir = tempfile::tempdir().unwrap();
    let target = copy_fixtures(&dir);
    set_manifest_calls(&target, 4);
    let error = export_err(&target);
    assert!(error.contains("calls"), "{error}");
}

#[test]
fn 受け渡しの出し忘れは取り込みに入らない() {
    let dir = tempfile::tempdir().unwrap();
    let target = copy_fixtures(&dir);
    update_row(&target, "call-logs-2027-01-05-0001.json", "zl-1", |row| {
        row.insert("caller_number".to_string(), json!("+81 3-0000-0000"));
        row.insert("caller_name".to_string(), json!("サンプルK"));
        row.insert("callee_number".to_string(), json!("+81 3-1234-5678"));
    });
    let (lines, summary) = export_ok(&target);
    // 1 と同じ 4 行（`caller_` のキーが無く、`callee_number` は末尾 9 桁）。
    assert_eq!(lines, expected_lines());
    assert_eq!(summary.to_string(), "calls=4 duplicates=1 skipped_calls=0");
    for line in &lines {
        let data = line["data"].as_object().unwrap();
        assert!(!data.contains_key("caller_number"));
        assert!(!data.contains_key("caller_name"));
    }
}

#[test]
fn 内向きは出さない() {
    let dir = tempfile::tempdir().unwrap();
    let target = copy_fixtures(&dir);
    let path = target.join("call-logs-2027-01-06-0001.json");
    let mut value = read_json(&path);
    value["call_logs"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"zl-5","user_id":"zu-903","direction":"inbound","start_time":"2027-01-05T17:00:00Z","duration":10,"result":"Call connected","callee_number":"312345670"}));
    write_json(&path, &value);
    set_manifest_calls(&target, 6);

    let (lines, summary) = export_ok(&target);
    assert_eq!(lines, expected_lines());
    assert_eq!(summary.to_string(), "calls=4 duplicates=1 skipped_calls=1");
}

#[test]
fn direction_が無ければ出さない() {
    let dir = tempfile::tempdir().unwrap();
    let target = copy_fixtures(&dir);
    let path = target.join("call-logs-2027-01-06-0001.json");
    let mut value = read_json(&path);
    value["call_logs"].as_array_mut().unwrap().push(json!({"id":"zl-6","user_id":"zu-903","start_time":"2027-01-05T18:00:00Z","duration":10,"result":"Call connected","callee_number":"312345671"}));
    write_json(&path, &value);
    set_manifest_calls(&target, 6);

    let (lines, summary) = export_ok(&target);
    assert_eq!(lines, expected_lines());
    assert_eq!(summary.to_string(), "calls=4 duplicates=1 skipped_calls=1");
}

#[test]
fn tail9() {
    assert_eq!(
        zoom_export::tail9("+81 3-1234-5678"),
        Some("312345678".to_string())
    );
    assert_eq!(zoom_export::tail9("12345"), None);
    assert_eq!(zoom_export::tail9(""), None);
}

#[test]
fn 同じ開始時刻なら_id_の昇順() {
    let dir = tempfile::tempdir().unwrap();
    let target = copy_fixtures(&dir);
    update_row(&target, "call-logs-2027-01-05-0002.json", "zl-3", |row| {
        row.insert("start_time".to_string(), json!("2027-01-05T00:30:00Z"));
    });
    let (lines, summary) = export_ok(&target);
    assert_eq!(external_ids(&lines), vec!["zl-1", "zl-3", "zl-2", "zl-4"]);
    assert_eq!(summary.to_string(), "calls=4 duplicates=1 skipped_calls=0");
}

#[test]
fn 内向きが先でも外向きが後にあれば出す() {
    // 内向きは重なりの判定より前に捨てる（同じ `id` の外向きが後ろにあれば、それが出る）。
    let dir = tempfile::tempdir().unwrap();
    let target = copy_fixtures(&dir);
    update_row(&target, "call-logs-2027-01-05-0001.json", "zl-2", |row| {
        row.insert("direction".to_string(), json!("inbound"));
    });
    let (lines, summary) = export_ok(&target);
    assert_eq!(lines, expected_lines());
    assert_eq!(summary.to_string(), "calls=4 duplicates=0 skipped_calls=1");
}

#[test]
fn 外向きの行の形が違えばエラーで値を出さない() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("zoom");
    std::fs::create_dir_all(&target).unwrap();
    let name = "call-logs-2027-01-05-0001.json";
    write_json(
        &target.join("manifest.json"),
        &json!({"format":1,"counts":{"calls":1}}),
    );
    let bad_rows = [
        // id が無い
        json!({"user_id":"サンプル秘密","direction":"outbound","start_time":"2027-01-05T00:30:00Z"}),
        // start_time の形が違う
        json!({"id":"zl-1","direction":"outbound","start_time":"2027-01-05 00:30:00","user_id":"サンプル秘密"}),
        // duration が整数でない
        json!({"id":"zl-1","direction":"outbound","start_time":"2027-01-05T00:30:00Z","duration":"65"}),
        // user_id が文字列でない
        json!({"id":"zl-1","direction":"outbound","start_time":"2027-01-05T00:30:00Z","user_id":901}),
        // callee_number が文字列でない
        json!({"id":"zl-1","direction":"outbound","start_time":"2027-01-05T00:30:00Z","callee_number":312345678}),
        // 行がオブジェクトでない
        json!("サンプル秘密"),
    ];
    for row in bad_rows {
        write_json(&target.join(name), &json!({"call_logs":[row]}));
        let error = export_err(&target);
        assert!(error.contains(name), "{error}");
        assert!(!error.contains("サンプル秘密"), "{error}");
        assert!(!error.contains("312345678"), "{error}");
    }
}

// ---------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------

#[test]
fn cli_zoom_export_は変換して書き出す() {
    let dir = tempfile::tempdir().unwrap();
    let out_file = dir.path().join("zoom.jsonl");
    let (code, out, err) = run_cli(&[
        "zoom-export",
        "--in",
        fixture_dir().to_str().unwrap(),
        "--out",
        out_file.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "calls=4 duplicates=1 skipped_calls=0\n");

    let written = std::fs::read_to_string(&out_file).unwrap();
    let lines: Vec<Json> = written
        .lines()
        .map(|line| serde_json::from_str::<Json>(line).unwrap())
        .collect();
    assert_eq!(lines, expected_lines());
}

#[test]
fn cli_zoom_export_は既にあるファイルを上書きしない() {
    let dir = tempfile::tempdir().unwrap();
    let out_file = dir.path().join("zoom.jsonl");
    std::fs::write(&out_file, "残す\n").unwrap();
    let (code, out, err) = run_cli(&[
        "zoom-export",
        "--in",
        fixture_dir().to_str().unwrap(),
        "--out",
        out_file.to_str().unwrap(),
    ]);
    assert_eq!(code, 1);
    assert!(out.is_empty());
    assert!(!err.is_empty());
    assert_eq!(std::fs::read_to_string(&out_file).unwrap(), "残す\n");
}

#[test]
fn cli_zoom_export_は_manifest_の無いディレクトリで_1() {
    let dir = tempfile::tempdir().unwrap();
    let empty = dir.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let out_file = dir.path().join("zoom.jsonl");
    let (code, out, err) = run_cli(&[
        "zoom-export",
        "--in",
        empty.to_str().unwrap(),
        "--out",
        out_file.to_str().unwrap(),
    ]);
    assert_eq!(code, 1);
    assert!(out.is_empty());
    assert!(err.contains("manifest.json"), "{err}");
    assert!(!out_file.exists(), "失敗したら出力先のファイルを作らない");
}

#[test]
fn cli_zoom_export_は_db_を取らない() {
    let dir = tempfile::tempdir().unwrap();
    let out_file = dir.path().join("zoom.jsonl");
    let (code, out, _err) = run_cli(&[
        "zoom-export",
        "--in",
        fixture_dir().to_str().unwrap(),
        "--out",
        out_file.to_str().unwrap(),
        "--db",
        dir.path().join("ops.db").to_str().unwrap(),
    ]);
    assert_eq!(code, 2);
    assert!(out.is_empty());
    assert!(!out_file.exists());
}
