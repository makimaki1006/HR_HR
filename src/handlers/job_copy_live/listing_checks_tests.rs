//! 「チェックの記録」が一杯になったときの動き。偽の Sheets は、本物と同じく行番号を指定した範囲がタブの外なら 400 で断る。
use super::listing_checks::*;
use super::listing_fix_list as fix;
use crate::handlers::portal_test::google::GoogleSa;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

struct Tab {
    id: i64,
    title: String,
    rows: usize,
    cols: usize,
    cells: Vec<Vec<Value>>,
}
type Book = Arc<Mutex<Vec<Tab>>>;

fn tab(id: i64, title: &str, rows: usize, cols: usize, cells: Vec<Vec<Value>>) -> Tab {
    let title = title.to_string();
    Tab {
        id,
        title,
        rows,
        cols,
        cells,
    }
}

/// `'名前'!D51:F51` → (名前, 0 始まりの行, 列)。
fn start(range: &str) -> (String, usize, usize) {
    let (name, cells) = range.rsplit_once('!').unwrap();
    let first = cells.split(':').next().unwrap();
    let col = first.chars().next().unwrap() as usize - 'A' as usize;
    let row: usize = first[1..].parse().unwrap();
    (name.trim_matches('\'').to_string(), row - 1, col)
}

async fn sheets(State(book): State<Book>, req: Request) -> Response {
    let (path, query) = (
        req.uri().path().to_string(),
        req.uri().query().unwrap_or("").to_string(),
    );
    let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    let mut book = book.lock().unwrap();
    if path.ends_with("/values:batchGet") {
        let range = query
            .split('&')
            .find_map(|p| p.strip_prefix("ranges="))
            .unwrap();
        let range = urlencoding::decode(range).unwrap().replace('+', " ");
        let (name, row, _) = start(&range);
        let t = book.iter().find(|t| t.title == name).unwrap();
        let values: Vec<_> = t.cells.iter().skip(row).collect();
        return Json(json!({"valueRanges": [{"values": values}]})).into_response();
    }
    if path.ends_with("/values:batchUpdate") {
        let data = body["data"].as_array().unwrap();
        let at = |d: &Value| start(d["range"].as_str().unwrap());
        for d in data {
            let (name, row, _) = at(d);
            if row >= book.iter().find(|t| t.title == name).unwrap().rows {
                return StatusCode::BAD_REQUEST.into_response();
            }
        }
        for d in data {
            let (name, row, col) = at(d);
            let t = book.iter_mut().find(|t| t.title == name).unwrap();
            for (i, line) in d["values"].as_array().unwrap().iter().enumerate() {
                for (j, v) in line.as_array().unwrap().iter().enumerate() {
                    if t.cells.len() <= row + i {
                        t.cells.resize(row + i + 1, Vec::new());
                    }
                    let r = &mut t.cells[row + i];
                    if r.len() <= col + j {
                        r.resize(col + j + 1, json!(""));
                    }
                    r[col + j] = match v {
                        Value::Bool(b) => json!(if *b { "TRUE" } else { "FALSE" }),
                        v => v.clone(),
                    };
                }
            }
        }
    } else if path.ends_with("/values:batchClear") {
        let (name, ..) = start(body["ranges"][0].as_str().unwrap());
        let t = book.iter_mut().find(|t| t.title == name).unwrap();
        t.cells.clear();
    } else if path.ends_with(":batchUpdate") {
        for r in body["requests"].as_array().unwrap() {
            let add = &r["appendDimension"];
            let set = &r["updateSheetProperties"]["properties"];
            if let Some(t) = book.iter_mut().find(|t| add["sheetId"] == t.id) {
                t.rows += add["length"].as_u64().unwrap() as usize;
            }
            if let (Some(t), Some(n)) = (
                book.iter_mut().find(|t| set["sheetId"] == t.id),
                set["gridProperties"]["rowCount"].as_u64(),
            ) {
                t.rows = n as usize;
            }
        }
    } else {
        let tabs: Vec<Value> = book
            .iter()
            .map(|t| {
                json!({"properties": {"sheetId": t.id, "title": t.title,
                    "gridProperties": {"rowCount": t.rows, "columnCount": t.cols}}})
            })
            .collect();
        return Json(json!({ "sheets": tabs })).into_response();
    }
    Json(json!({})).into_response()
}

/// 記録は 50 行で一杯（見出し + 49 件）、一覧ではシートで 2 件にチェックが付いている。`other` はほかのタブの行数。
async fn full_book(other: usize) -> (GoogleSa, Book) {
    let line = |v: &[&str]| v.iter().map(|x| json!(x)).collect::<Vec<_>>();
    let mut record = vec![line(&RECORD_HEADER)];
    for i in 0..49 {
        let id = format!("{i}");
        record.push(line(&[
            "AirWork",
            &id,
            "給与",
            DONE,
            "2026-01-05 08:00",
            "a",
        ]));
    }
    let list = vec![
        line(&["媒体", "区分", "直した", "問題ない", "求人の鍵"]),
        line(&["AirWork", "給与", "TRUE", "FALSE", "0"]),
        line(&["AirWork", "給与", "TRUE", "FALSE", "100"]),
        line(&["ブルル", "勤務地", "FALSE", "TRUE", "200"]),
    ];
    let bruru = vec![line(&["取得日時"]), line(&["2026-01-10 08:05"])];
    let made = vec![line(&["修正箇所の集計　2026-01-06 08:08 作成"])];
    let book: Book = Arc::new(Mutex::new(vec![
        tab(1, RECORD_TAB, 50, 8, record),
        tab(2, fix::LIST_TAB, 50, 17, list),
        tab(3, fix::SUM_TAB, 50, 16, made),
        tab(4, fix::BRURU_TAB, 50, 12, bruru),
        tab(5, "ほか", other, 10, Vec::new()),
    ]));
    let app = axum::Router::new()
        .fallback(sheets)
        .with_state(book.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (GoogleSa::for_test(base), book)
}

#[tokio::test]
async fn 記録が一杯でも行を足して写し一覧を作り直す() {
    let (sa, book) = full_book(10).await;
    assert!(fix::behind(&sa, "s").await.unwrap());
    fix::rebuild(&sa, "s").await.unwrap();
    assert!(!fix::behind(&sa, "s").await.unwrap());
    let rec = read(&sa, "s").await.unwrap();
    assert_eq!(rec.marks.len(), 51);
    let state = |m: &str, id: &str, c: &str| {
        let m = &rec.marks[&(m.to_string(), id.to_string(), c.to_string())];
        (m.state.clone(), m.by.clone())
    };
    assert_eq!(
        state("AirWork", "100", "給与"),
        (DONE.into(), BY_SHEET.into())
    );
    assert_eq!(
        state("ブルル", "200", "勤務地"),
        (FINE.into(), BY_SHEET.into())
    );
    assert_eq!(state("AirWork", "48", "給与"), (DONE.into(), "a".into()));
    assert_eq!(book.lock().unwrap()[0].rows, 252);
}

#[tokio::test]
async fn セルの上限で行を足せなければ失敗し一覧のチェックは残る() {
    let (sa, book) = full_book(1_000_000).await;
    assert!(fix::rebuild(&sa, "s").await.is_err());
    let book = book.lock().unwrap();
    assert_eq!(book[0].rows, 50);
    assert_eq!(book[1].cells[2][2], "TRUE");
    assert!(book[2].cells[0][0].as_str().unwrap().contains("2026-01-06"));
}

#[test]
fn 一覧が三十時間より古ければ文を出す() {
    let made = "2026-01-06 08:08 作成";
    assert!(old_list(made, "2026-01-07 09:00").is_none());
    assert!(old_list(made, "2026-01-08 09:00")
        .unwrap()
        .contains("2026-01-06 08:08"));
}
