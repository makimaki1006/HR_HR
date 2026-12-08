//! 取引の応募者管理シート URL から、採用管理表の行を読み出せるかを全取引で調べる (読むだけ)。
//!
//! 使い方: `cargo run --bin sheet_sync_survey -- <dir>`
//! `<dir>/deals.json`: 取引 (id・customer_sheet_url・契約開始日・契約満了日・応募数など) の配列
//! `<dir>/d/<スプレッドシートID>.json`: `{"meta": spreadsheets.get の応答, "values": values.batchGet の応答}`
//! (読めなかったときは `_err` に理由)
//!
//! 取引ごとに、どの段階で止まるかを 1 つ決めて数える。氏名・電話番号などの値は出さない
//! (出すのはステータスの書き方と見出しの名前だけ)。

use std::collections::{BTreeMap, HashMap};

use rust_dashboard::sheet_sync::{counts, normalize};
use serde_json::Value;

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

fn bump(m: &mut BTreeMap<String, usize>, k: impl Into<String>) {
    *m.entry(k.into()).or_default() += 1;
}

fn top(m: &BTreeMap<String, usize>, n: usize) -> Vec<(String, usize)> {
    let mut v: Vec<_> = m.iter().map(|(k, c)| (k.clone(), *c)).collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v.truncate(n);
    v
}

struct TabData {
    title: String,
    grid: Vec<Vec<normalize::Cell>>,
}

fn main() {
    let dir = std::env::args().nth(1).expect("引数にフォルダを指定してください");
    let today = (chrono::Utc::now() + chrono::Duration::hours(9)).date_naive();
    let deals: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(format!("{dir}/deals.json")).unwrap())
            .unwrap();

    let mut cache: HashMap<String, Value> = HashMap::new();
    let mut stage: BTreeMap<String, usize> = BTreeMap::new();
    let mut read_err: BTreeMap<String, usize> = BTreeMap::new();
    let mut statuses_unknown: BTreeMap<String, usize> = BTreeMap::new();
    let mut header_cells: BTreeMap<String, usize> = BTreeMap::new();
    let mut ok_detail: BTreeMap<String, usize> = BTreeMap::new();
    let mut per_deal = String::new();
    let mut counts_tsv = String::from(
        "取引ID\tタブ\t契約開始\t契約満了\t期間_応募\t期間_面接設定\t期間_面接\t期間_内定\t期間_採用\t受付日なし\t全_応募\t全_面接設定\t全_面接\t全_内定\t全_採用\tHS_応募\tHS_面接\tHS_内定\tHS_採用\n",
    );
    let (mut rows_total, mut rows_status_none, mut rows_received_none) = (0usize, 0usize, 0usize);
    let mut match_all = 0usize;

    for d in &deals {
        let id = s(d, "id");
        let url = s(d, "customer_sheet_url");
        let verdict: String = 'v: {
            let Some((sid, gid)) = counts::parse_sheet_url(&url) else {
                break 'v "1. URL がスプレッドシートではない".into();
            };
            let res = cache.entry(sid.clone()).or_insert_with(|| {
                std::fs::read_to_string(format!("{dir}/d/{sid}.json"))
                    .ok()
                    .and_then(|t| serde_json::from_str(&t).ok())
                    .unwrap_or(Value::Null)
            });
            if res.is_null() {
                break 'v "0. 未取得".into();
            }
            if let Some(e) = res["meta"].get("_err").and_then(Value::as_str) {
                let kind = if e.contains("403") || e.contains("PERMISSION") {
                    "権限が無い (403)"
                } else if e.contains("404") || e.contains("NOT_FOUND") {
                    "見つからない (404)"
                } else if e.contains("400") || e.contains("not supported") || e.contains("FAILED_PRECONDITION") {
                    "スプレッドシートではない (Excel など)"
                } else {
                    "その他"
                };
                bump(&mut read_err, kind);
                break 'v format!("2. シートを読めない: {kind}");
            }
            // タブ (sheetId → タイトル)、読み出した値 (タイトル → 表)
            let tabs: Vec<(i64, String)> = res["meta"]["sheets"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|t| {
                    (
                        t["properties"]["sheetId"].as_i64().unwrap_or(-1),
                        s(&t["properties"], "title"),
                    )
                })
                .collect();
            let mut data: Vec<TabData> = Vec::new();
            for vr in res["values"]["valueRanges"].as_array().into_iter().flatten() {
                let title = s(vr, "range")
                    .rsplit_once('!')
                    .map(|(t, _)| t.trim_matches('\'').replace("''", "'"))
                    .unwrap_or_default();
                data.push(TabData {
                    title,
                    grid: normalize::grid_from_json(vr.get("values").unwrap_or(&Value::Null)),
                });
            }
            // URL のタブ (gid) が採用管理表でない・シートに無いときは、シートの採用管理表のタブで数える
            let targets: Vec<&TabData> = data
                .iter()
                .filter(|t| normalize::is_target_tab(&t.title))
                .collect();
            let gid_tab = gid.and_then(|g| tabs.iter().find(|(id, _)| *id == g).map(|(_, t)| t.clone()));
            let mut fallback = false;
            let chosen: &TabData = match gid_tab.as_ref().and_then(|t| data.iter().find(|d| &d.title == t)) {
                Some(t) => t,
                None => {
                    fallback = gid.is_some();
                    match targets.as_slice() {
                        [] => break 'v "3. 採用管理表のタブが無い".into(),
                        [one] => one,
                        _ => {
                            break 'v if gid.is_some() {
                                "3. URL のタブが採用管理表でなく、採用管理表のタブが 2 つ以上".into()
                            } else {
                                "3. URL にタブの指定が無く、採用管理表のタブが 2 つ以上".into()
                            }
                        }
                    }
                }
            };
            let layout = match normalize::detect_layout(&chosen.grid) {
                Ok(l) => l,
                Err(normalize::LayoutError::NoHeader) => {
                    // 見出しらしい行 (氏名・名前・電話を含むマス) の見出し名だけ数える
                    for row in chosen.grid.iter().take(10) {
                        let cells: Vec<String> = row.iter().map(|c| c.text()).collect();
                        if cells.iter().any(|c| c.contains("名") || c.contains("電話")) {
                            for c in cells.iter().filter(|c| !c.trim().is_empty() && c.chars().count() <= 12) {
                                bump(&mut header_cells, c.trim());
                            }
                            break;
                        }
                    }
                    break 'v format!(
                        "4. 見出しの行 (氏名・電話番号) が見つからない{}",
                        if normalize::is_target_tab(&chosen.title) { "" } else { " (タブ名も採用管理表ではない)" }
                    );
                }
                Err(e) => break 'v format!("4. {e}"),
            };
            let rows = normalize::read_rows(&chosen.title, &chosen.grid, &layout, today);
            if !layout.cols.contains_key(&normalize::Field::Status) {
                bump(&mut ok_detail, "ステータスの列が無い");
            }
            if !layout.cols.contains_key(&normalize::Field::Received) {
                bump(&mut ok_detail, "応募受付日の列が無い");
            }
            if let Some(&sc) = layout.cols.get(&normalize::Field::Status) {
                for (r, grid_row) in rows.iter().map(|r| (r, chosen.grid.get(r.row_number - 1))) {
                    if r.status.is_none() {
                        let t = grid_row
                            .and_then(|g| g.get(sc))
                            .map(|c| c.text().trim().to_string())
                            .unwrap_or_default();
                        if !t.is_empty() {
                            bump(&mut statuses_unknown, t);
                        }
                    }
                }
            }
            rows_total += rows.len();
            rows_status_none += rows.iter().filter(|r| r.status.is_none()).count();
            rows_received_none += rows.iter().filter(|r| r.received.is_none()).count();
            let date = |k: &str| chrono::NaiveDate::parse_from_str(s(d, k).get(..10).unwrap_or(""), "%Y-%m-%d").ok();
            let period = date("contract_start_date").zip(date("contract_expiration_date"));
            if period.is_none() {
                bump(&mut ok_detail, "契約開始日・満了日が無い");
            }
            if rows.is_empty() {
                break 'v "5. 読めたが応募者の行が 0".into();
            }
            let dc = counts::count(&rows, period, today);
            let f = |c: &counts::Counts| {
                format!("{}\t{}\t{}\t{}\t{}", c.applications, c.interviews_set, c.interviews, c.offers, c.hires)
            };
            counts_tsv.push_str(&format!(
                "{id}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                if fallback { "採用管理表で代用" } else { "" },
                s(d, "contract_start_date").get(..10).unwrap_or(""),
                s(d, "contract_expiration_date").get(..10).unwrap_or(""),
                dc.period.as_ref().map(f).unwrap_or_else(|| "\t\t\t\t".into()),
                dc.no_received,
                f(&dc.all),
                s(d, "oubo"), s(d, "mensetu"),
                format!("{}\t{}", s(d, "naite"), s(d, "syoudaku")),
            ));
            if let Some(c) = dc.period {
                let hs = |k: &str| s(d, k).parse::<usize>().ok();
                if hs("oubo") == Some(c.applications)
                    && hs("mensetu") == Some(c.interviews)
                    && hs("naite") == Some(c.offers)
                    && hs("syoudaku") == Some(c.hires)
                {
                    match_all += 1;
                }
            }
            "6. 読めて数えられる".into()
        };
        bump(&mut stage, verdict.clone());
        per_deal.push_str(&format!("{id}\t{verdict}\n"));
    }

    std::fs::write(format!("{dir}/per_deal.tsv"), per_deal).unwrap();
    std::fs::write(format!("{dir}/counts.tsv"), counts_tsv).unwrap();
    println!("取引 {} 件", deals.len());
    println!("\n== 止まる段階 ==");
    for (k, c) in &stage {
        println!("{c:>5}  {k}");
    }
    println!("\n== シートを読めない理由 ==");
    for (k, c) in &read_err {
        println!("{c:>5}  {k}");
    }
    println!("\n== 読めた取引の注意 (取引の数) ==");
    for (k, c) in &ok_detail {
        println!("{c:>5}  {k}");
    }
    println!(
        "\n== 読めた行 ==\n行 {rows_total} / ステータスを読めない {rows_status_none} / 応募受付日を読めない {rows_received_none}"
    );
    println!("契約期間の 4 つの数が HubSpot と全部同じ取引: {match_all}");
    println!("\n== 言い換えの表に無いステータス (上位 40) ==");
    for (k, c) in top(&statuses_unknown, 40) {
        println!("{c:>5}  {k}");
    }
    println!("\n== 見出しが見つからないタブの見出しらしいマス (上位 40) ==");
    for (k, c) in top(&header_cells, 40) {
        println!("{c:>5}  {k}");
    }
}
