//! RL11 のテスト。
//!
//! テストはネットワークに出ない。写しは一時ディレクトリに `fixtures/hubspot_export/` を写してから直す。
//! `now` は `2027-01-12T03:00:00Z` に固定する。

use super::{cli, db, hubspot_export, ingest};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const NOW: &str = "2027-01-12T03:00:00Z";

const SUMMARY: &str =
    "companies=2 deals=3 deal_histories=3 deal_links=1 calls=2 dropped_deal_refs=1 excluded_deals=1 skipped_calls=0";

/// 仕様書の「変換」1 の 11 行（順も同じ）。
const EXPECTED: [&str; 11] = [
    r#"{"source":"hubspot","object_type":"company","external_id":"501","data":{"name":"company-501"}}"#,
    r#"{"source":"hubspot","object_type":"company","external_id":"502","data":{"name":"company-502"}}"#,
    r#"{"source":"hubspot","object_type":"deal","external_id":"101","source_updated_at":"2027-01-07T09:00:00.123Z","data":{"name":"deal-101","pipeline":"21724969","stage":"52035886","created_at":"2027-01-04T01:00:00.000Z","owner_id":"hs-901","company_id":"502","properties":{"aposyutokubi":"2027-01-06","shoudanzokusei":null}}}"#,
    r#"{"source":"hubspot","object_type":"deal","external_id":"102","source_updated_at":"2027-01-07T02:00:00.000Z","data":{"name":"deal-102","pipeline":"22417753","stage":"sample-acct-1","created_at":"2027-01-07T02:00:00.000Z","owner_id":"hs-901","company_id":"501","properties":{}}}"#,
    r#"{"source":"hubspot","object_type":"deal","external_id":"104","source_updated_at":"2027-01-05T06:00:00.000Z","data":{"name":"deal-104","pipeline":"default","stage":"122445644","created_at":"2027-01-05T00:00:00.000Z","owner_id":null,"company_id":null,"properties":{"hs_object_source":"IMPORT","hs_object_source_detail_1":"サンプルリスト (1-50)"}}}"#,
    r#"{"source":"hubspot","object_type":"deal_history","external_id":"101","source_updated_at":"2027-01-07T09:00:00.123Z","data":{"stages":[{"pipeline":"default","stage":"122445644","entered_at":"2027-01-04T01:00:00.000Z"},{"pipeline":"default","stage":"old-stage-1","entered_at":"2027-01-05T02:00:00.000Z"},{"pipeline":"21724969","stage":"52035886","entered_at":"2027-01-06T03:00:00.000Z"}],"roles":{"hubspot_owner_id":[{"owner_id":"hs-901","at":"2027-01-04T01:00:00.000Z"}],"consultant":[{"owner_id":"hs-903","at":"2027-01-06T05:00:00.000Z"},{"owner_id":null,"at":"2027-01-07T00:00:00.000Z"}],"aposyutokusya":[{"owner_id":"hs-902","at":"2027-01-06T03:00:01.000Z"}]},"properties":{"bpo_51":[{"value":"true","at":"2027-01-05T02:00:00.000Z"}],"aposyutokubi":[{"value":"2027-01-06","at":"2027-01-06T03:00:00.000Z"}]}}}"#,
    r#"{"source":"hubspot","object_type":"deal_history","external_id":"102","source_updated_at":"2027-01-07T02:00:00.000Z","data":{"stages":[{"pipeline":"22417753","stage":"sample-acct-1","entered_at":"2027-01-07T02:00:00.000Z"}],"roles":{},"properties":{}}}"#,
    r#"{"source":"hubspot","object_type":"deal_history","external_id":"104","source_updated_at":"2027-01-05T06:00:00.000Z","data":{"stages":[{"pipeline":"unknown","stage":"gone-stage","entered_at":"2027-01-05T00:00:00.000Z"},{"pipeline":"default","stage":"122445644","entered_at":"2027-01-05T06:00:00.000Z"}],"roles":{},"properties":{}}}"#,
    r#"{"source":"hubspot","object_type":"deal_link","external_id":"101:102:accounting","data":{"from_deal_id":"101","to_deal_id":"102","link_type":"accounting"}}"#,
    r#"{"source":"hubspot","object_type":"call","external_id":"9001","source_updated_at":"2027-01-06T03:10:00.000Z","data":{"occurred_at":"2027-01-06T02:59:00.000Z","direction":"OUTBOUND","owner_id":"hs-902","duration_ms":125000,"to_number":"312345678","deal_ids":["101"],"contact_deal_ids":["101","104"]}}"#,
    r#"{"source":"hubspot","object_type":"call","external_id":"9002","source_updated_at":"2027-01-07T01:05:00.000Z","data":{"occurred_at":"2027-01-07T01:00:00.000Z","direction":"OUTBOUND","owner_id":null,"to_number":null,"deal_ids":[],"contact_deal_ids":["104"]}}"#,
];

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/rikurozi_ops/fixtures/hubspot_export")
}

/// `fixtures/hubspot_export/` を一時ディレクトリに写す。
fn copy_fixtures(dir: &tempfile::TempDir) -> PathBuf {
    let target = dir.path().join("hubspot");
    std::fs::create_dir_all(&target).unwrap();
    for entry in std::fs::read_dir(fixture_dir()).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), target.join(entry.file_name())).unwrap();
    }
    target
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn write_json(path: &Path, value: &Value) {
    std::fs::write(path, value.to_string()).unwrap();
}

/// 変換して、行を JSON として読んだものを返す。
fn export(in_dir: &Path) -> (Vec<Value>, hubspot_export::ExportSummary) {
    let mut buffer = Vec::new();
    let summary = hubspot_export::export_dir(in_dir, &mut buffer).unwrap();
    let text = String::from_utf8(buffer).unwrap();
    let rows: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("行が JSON として読めます"))
        .collect();
    (rows, summary)
}

fn export_error(in_dir: &Path) -> String {
    let error = hubspot_export::export_dir(in_dir, &mut Vec::new()).unwrap_err();
    format!("{error:#}")
}

fn expected_rows() -> Vec<Value> {
    EXPECTED
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn rows_of_type(rows: &[Value], object_type: &str) -> Vec<Value> {
    rows.iter()
        .filter(|row| row["object_type"] == Value::String(object_type.to_string()))
        .cloned()
        .collect()
}

fn row_of(rows: &[Value], object_type: &str, external_id: &str) -> Value {
    rows.iter()
        .find(|row| {
            row["object_type"] == Value::String(object_type.to_string())
                && row["external_id"] == Value::String(external_id.to_string())
        })
        .cloned()
        .unwrap_or_else(|| panic!("{object_type} {external_id} の行がありません"))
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
// 変換
// ---------------------------------------------------------------------

#[test]
fn export_writes_the_expected_rows() {
    let (rows, summary) = export(&fixture_dir());
    assert_eq!(summary.to_string(), SUMMARY);
    assert_eq!(rows, expected_rows());
}

#[test]
fn exported_rows_are_ingested() {
    let dir = tempfile::tempdir().unwrap();
    let mut buffer = Vec::new();
    hubspot_export::export_dir(&fixture_dir(), &mut buffer).unwrap();
    let file = dir.path().join("rl11.jsonl");
    std::fs::write(&file, &buffer).unwrap();

    let mut conn = db::open(&dir.path().join("ops.db")).unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    let summary = ingest::ingest_file(&mut conn, &file, NOW).unwrap();
    assert_eq!(
        (
            summary.applied,
            summary.rejected,
            summary.pending_ref,
            summary.errors
        ),
        (11, 0, 0, 0)
    );

    // 取引 104 の履歴の 1 行目は、定義の消えたステージなので `unknown`。
    let pipeline: String = conn
        .query_row(
            "SELECT h.pipeline
               FROM ops_deal_stage_history h
               JOIN ops_deals d ON d.deal_id = h.deal_id
              WHERE d.hubspot_deal_id = '104'
              ORDER BY h.entered_at, h.stage
              LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pipeline, "unknown");

    // 通話 9001 は直接（101）、9002 はコンタクト経由（104）。
    for (call, deal, via) in [("9001", "101", "direct"), ("9002", "104", "contact")] {
        let (deal_id, deal_via): (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT d.hubspot_deal_id, a.deal_via
                   FROM ops_activities a
                   LEFT JOIN ops_deals d ON d.deal_id = a.deal_id
                  WHERE a.source = 'hubspot' AND a.source_activity_id = ?1",
                [call],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(deal_id.as_deref(), Some(deal), "通話 {call} の取引");
        assert_eq!(deal_via.as_deref(), Some(via), "通話 {call} の deal_via");
    }
}

#[test]
fn manifest_and_broken_files_are_errors() {
    // manifest.json を消した写し。
    let dir = tempfile::tempdir().unwrap();
    let copy = copy_fixtures(&dir);
    std::fs::remove_file(copy.join("manifest.json")).unwrap();
    assert!(hubspot_export::export_dir(&copy, &mut Vec::new()).is_err());

    // format を 2 にした写し。
    let dir = tempfile::tempdir().unwrap();
    let copy = copy_fixtures(&dir);
    let mut manifest = read_json(&copy.join("manifest.json"));
    manifest["format"] = json!(2);
    write_json(&copy.join("manifest.json"), &manifest);
    assert!(hubspot_export::export_dir(&copy, &mut Vec::new()).is_err());

    // 壊した（`{` だけにした）写し。エラーにファイル名が出る。
    let dir = tempfile::tempdir().unwrap();
    let copy = copy_fixtures(&dir);
    std::fs::write(copy.join("deals-batch-0001.json"), "{").unwrap();
    let error = export_error(&copy);
    assert!(
        error.contains("deals-batch-0001.json"),
        "エラーの文: {error}"
    );
}

#[test]
fn missing_pipelines_is_an_error() {
    // pipelines.json を消した写しはエラー（無いまま進むと、すべてのステージが「定義の消えたステージ」に
    // なり、履歴の pipeline が推定か unknown に変わったまま取り込みが通ってしまう）。
    let dir = tempfile::tempdir().unwrap();
    let copy = copy_fixtures(&dir);
    std::fs::remove_file(copy.join("pipelines.json")).unwrap();
    let error = export_error(&copy);
    assert!(error.contains("pipelines.json"), "エラーの文: {error}");
}

#[test]
fn overlapping_assoc_pairs_are_counted_once() {
    // 同じ (from, to) の組が重なっても、捨てた関連は 1 回だけ数える（出す行は変わらない）。
    let dir = tempfile::tempdir().unwrap();
    let copy = copy_fixtures(&dir);

    // 通話 → 取引: 0001 と同じ内容を 0002 にも置く（9002 → 103 が 2 回出る）。
    let call_deals = read_json(&copy.join("assoc-calls-deals-0001.json"));
    write_json(&copy.join("assoc-calls-deals-0002.json"), &call_deals);

    // コンタクト → 取引: 801 → 103 を同じファイルに 2 回書く。
    let path = copy.join("assoc-contacts-deals-0001.json");
    let mut contact_deals = read_json(&path);
    let entry = json!({
        "from": {"id": "801"},
        "to": [{
            "toObjectId": 103,
            "associationTypes": [{"category": "HUBSPOT_DEFINED", "typeId": 4, "label": null}]
        }]
    });
    let results = contact_deals["results"].as_array_mut().unwrap();
    results.push(entry.clone());
    results.push(entry);
    write_json(&path, &contact_deals);

    let (rows, summary) = export(&copy);
    // 9002 → 103（直接）と 801 → 103（コンタクト経由）で 2。重なった分は数えない。
    assert_eq!(summary.dropped_deal_refs, 2);
    assert_eq!(
        summary.to_string(),
        "companies=2 deals=3 deal_histories=3 deal_links=1 calls=2 dropped_deal_refs=2 excluded_deals=1 skipped_calls=0"
    );
    // 行は変わらない（9001 の contact_deal_ids は 101・104 のまま。103 は出していない取引）。
    assert_eq!(rows, expected_rows());
}

#[test]
fn assoc_errors_do_not_stop_the_export() {
    // v4 の batch read は、関連が無い ID を errors（category は OBJECT_NOT_FOUND）で返す。
    // errors があっても止めない。results が無いファイルは、errors があれば空として読む。
    let dir = tempfile::tempdir().unwrap();
    let copy = copy_fixtures(&dir);

    let path = copy.join("assoc-calls-contacts-0001.json");
    let mut assoc = read_json(&path);
    assoc["errors"] = json!([{
        "status": "error",
        "category": "OBJECT_NOT_FOUND",
        "message": "サンプル",
        "context": {"id": ["999"]}
    }]);
    assoc["numErrors"] = json!(1);
    write_json(&path, &assoc);

    // results が無く、errors だけのファイル（全部が関連無し）。
    write_json(
        &copy.join("assoc-deals-deals-0002.json"),
        &json!({"status":"COMPLETE","errors":[{
            "status": "error",
            "category": "OBJECT_NOT_FOUND",
            "message": "サンプル",
            "context": {"id": ["999"]}
        }],"numErrors":1}),
    );

    let (rows, summary) = export(&copy);
    assert_eq!(summary.to_string(), SUMMARY);
    assert_eq!(rows, expected_rows());

    // errors も results も無いファイルは、形の違うファイルとしてエラー（ファイル名だけ出す）。
    let dir = tempfile::tempdir().unwrap();
    let copy = copy_fixtures(&dir);
    write_json(
        &copy.join("assoc-deals-deals-0002.json"),
        &json!({"status":"COMPLETE"}),
    );
    let error = export_error(&copy);
    assert!(
        error.contains("assoc-deals-deals-0002.json"),
        "エラーの文: {error}"
    );
}

#[test]
fn no_row_has_a_dealname_key() {
    fn has_key(value: &Value, key: &str) -> bool {
        match value {
            Value::Object(map) => {
                map.contains_key(key) || map.values().any(|item| has_key(item, key))
            }
            Value::Array(items) => items.iter().any(|item| has_key(item, key)),
            _ => false,
        }
    }

    let (rows, _) = export(&fixture_dir());
    assert!(!rows.is_empty());
    for row in &rows {
        assert!(
            !has_key(row, "dealname"),
            "dealname のキーがあります: {row}"
        );
    }
}

#[test]
fn unread_properties_are_not_exported() {
    // 受け渡しの出し忘れ: 取引名・電話・取引名の履歴・全桁の相手番号。
    let dir = tempfile::tempdir().unwrap();
    let copy = copy_fixtures(&dir);

    let deals_path = copy.join("deals-batch-0001.json");
    let mut deals = read_json(&deals_path);
    let deal = &mut deals["results"][0];
    deal["properties"]["dealname"] = json!("サンプル名");
    deal["properties"]["phone"] = json!("0312345678");
    deal["propertiesWithHistory"]["dealname"] =
        json!([{"value":"サンプル名","timestamp":"2027-01-04T01:00:00.000Z"}]);
    write_json(&deals_path, &deals);

    let calls_path = copy.join("calls-search-0001.json");
    let mut calls = read_json(&calls_path);
    calls["results"][0]["properties"]["hs_call_to_number"] = json!("+81-3-1234-5678");
    write_json(&calls_path, &calls);

    let (rows, summary) = export(&copy);
    assert_eq!(summary.to_string(), SUMMARY);
    assert_eq!(rows, expected_rows());
    // 取引の名前は deal-101、相手番号は末尾 9 桁。
    assert_eq!(
        row_of(&rows, "deal", "101")["data"]["name"],
        json!("deal-101")
    );
    assert_eq!(
        row_of(&rows, "call", "9001")["data"]["to_number"],
        json!("312345678")
    );
}

#[test]
fn manifest_counts_must_match() {
    // counts.calls を 3 にする（中は 2）。
    let dir = tempfile::tempdir().unwrap();
    let copy = copy_fixtures(&dir);
    let mut manifest = read_json(&copy.join("manifest.json"));
    manifest["counts"]["calls"] = json!(3);
    write_json(&copy.join("manifest.json"), &manifest);
    let error = export_error(&copy);
    assert!(error.contains("calls"), "エラーの文: {error}");

    // counts.deals を 5 にする（中は 4）。
    let dir = tempfile::tempdir().unwrap();
    let copy = copy_fixtures(&dir);
    let mut manifest = read_json(&copy.join("manifest.json"));
    manifest["counts"]["deals"] = json!(5);
    write_json(&copy.join("manifest.json"), &manifest);
    let error = export_error(&copy);
    assert!(error.contains("deals"), "エラーの文: {error}");
}

#[test]
fn overlapping_files_use_the_first_call_and_the_last_deal() {
    // 同じ通話が 2 回出たら最初のもの。
    let dir = tempfile::tempdir().unwrap();
    let copy = copy_fixtures(&dir);
    write_json(
        &copy.join("calls-search-0002.json"),
        &json!({"total":1,"results":[
            {"id":"9001","properties":{"hs_timestamp":"2027-01-06T04:00:00.000Z","hs_call_direction":"OUTBOUND","hubspot_owner_id":"hs-902","hs_call_duration":"125000","hs_call_to_number":"312345678","hs_lastmodifieddate":"2027-01-06T04:10:00.000Z"}}
        ]}),
    );
    let mut manifest = read_json(&copy.join("manifest.json"));
    manifest["counts"]["calls"] = json!(3);
    write_json(&copy.join("manifest.json"), &manifest);

    let (rows, summary) = export(&copy);
    assert_eq!(rows_of_type(&rows, "call").len(), 2);
    assert_eq!(
        row_of(&rows, "call", "9001")["data"]["occurred_at"],
        json!("2027-01-06T02:59:00.000Z")
    );
    assert_eq!(summary.to_string(), SUMMARY);

    // 同じ取引が 2 回出たら後のファイルのもの。
    let dir = tempfile::tempdir().unwrap();
    let copy = copy_fixtures(&dir);
    write_json(
        &copy.join("deals-batch-0002.json"),
        &json!({"status":"COMPLETE","results":[
            {"id":"104","properties":{"pipeline":"default","dealstage":"sample-later","createdate":"2027-01-05T00:00:00.000Z","hs_lastmodifieddate":"2027-01-05T06:00:00.000Z","hubspot_owner_id":"","hs_object_source":"IMPORT","hs_object_source_detail_1":"サンプルリスト (1-50)"},
             "propertiesWithHistory":{"dealstage":[{"value":"122445644","timestamp":"2027-01-05T06:00:00.000Z"},{"value":"gone-stage","timestamp":"2027-01-05T00:00:00.000Z"}]}}
        ]}),
    );
    let mut manifest = read_json(&copy.join("manifest.json"));
    manifest["counts"]["deals"] = json!(5);
    write_json(&copy.join("manifest.json"), &manifest);

    let (rows, summary) = export(&copy);
    assert_eq!(rows_of_type(&rows, "deal").len(), 3);
    assert_eq!(
        row_of(&rows, "deal", "104")["data"]["stage"],
        json!("sample-later")
    );
    assert_eq!(summary.to_string(), SUMMARY);
}

#[test]
fn tail9_takes_the_last_nine_digits() {
    assert_eq!(
        hubspot_export::tail9("+81-3-1234-5678"),
        Some("312345678".to_string())
    );
    assert_eq!(
        hubspot_export::tail9("0312345678"),
        Some("312345678".to_string())
    );
    assert_eq!(hubspot_export::tail9("123"), None);
    assert_eq!(hubspot_export::tail9(""), None);
}

#[test]
fn inbound_calls_are_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let copy = copy_fixtures(&dir);
    let calls_path = copy.join("calls-search-0001.json");
    let mut calls = read_json(&calls_path);
    calls["results"][1]["properties"]["hs_call_direction"] = json!("INBOUND");
    write_json(&calls_path, &calls);

    let (rows, summary) = export(&copy);
    let calls = rows_of_type(&rows, "call");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["external_id"], json!("9001"));
    assert_eq!(summary.skipped_calls, 1);
    assert_eq!(summary.dropped_deal_refs, 0);
}

// ---------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------

#[test]
fn cli_hubspot_export() {
    let dir = tempfile::tempdir().unwrap();
    let in_dir = fixture_dir();
    let out_file = dir.path().join("rl11.jsonl");
    let args = [
        "hubspot-export",
        "--in",
        in_dir.to_str().unwrap(),
        "--out",
        out_file.to_str().unwrap(),
    ];

    let (code, out, err) = run_cli(&args);
    assert_eq!(code, 0, "err: {err}");
    assert_eq!(out.trim_end(), SUMMARY);
    assert_eq!(
        std::fs::read_to_string(&out_file).unwrap().lines().count(),
        11
    );

    // 同じ --out でもう一度流すと、上書きしないで終わる。
    let (code, _, err) = run_cli(&args);
    assert_eq!(code, 1);
    assert!(!err.is_empty());

    // --in に manifest.json の無いディレクトリを渡す。
    let empty = dir.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let (code, _, _) = run_cli(&[
        "hubspot-export",
        "--in",
        empty.to_str().unwrap(),
        "--out",
        dir.path().join("other.jsonl").to_str().unwrap(),
    ]);
    assert_eq!(code, 1);

    // --db は取らない。
    let (code, _, _) = run_cli(&[
        "hubspot-export",
        "--db",
        dir.path().join("ops.db").to_str().unwrap(),
        "--in",
        in_dir.to_str().unwrap(),
        "--out",
        dir.path().join("third.jsonl").to_str().unwrap(),
    ]);
    assert_eq!(code, 2);
}
