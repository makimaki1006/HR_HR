//! 採用管理表から取引の応募数・面接数・内定数・採用数を数え、HubSpot の取引の今の値と並べる (書かない)。
//!
//! 使い方: `HUBSPOT_ACCESS_TOKEN=... cargo run --bin sheet_sync_counts -- <dir>`
//! `<dir>` には採用管理表のタブごとに、Sheets の `values.get` (`valueRenderOption=UNFORMATTED_VALUE`、
//! `dateTimeRenderOption=SERIAL_NUMBER`) の応答を `<スプレッドシートID>.<gid>.raw.json` の名前で置く。
//! 取引は応募者管理シートURL (`customer_sheet_url`) にそのスプレッドシート ID を含むものを HubSpot から読む (読むだけ)。
//! URL にタブ (gid) があればそのタブだけ、無ければタブが 1 つのときだけ数える。応募者の氏名などは出さない。

use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_dashboard::hubspot::{ClientOptions, HubSpotClient};
use rust_dashboard::sheet_sync::{self, counts, normalize};
use serde_json::{json, Value};

fn date(v: &Value) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(v.as_str()?.get(..10)?, "%Y-%m-%d").ok()
}

fn show(c: &counts::Counts) -> String {
    format!(
        "応募 {} / 面接設定 {} / 面接 {} / 内定 {} / 採用 {}",
        c.applications, c.interviews_set, c.interviews, c.offers, c.hires
    )
}

#[tokio::main]
async fn main() {
    let dir = std::env::args().nth(1).expect("引数にフォルダを指定してください");
    let token = std::env::var("HUBSPOT_ACCESS_TOKEN").expect("HUBSPOT_ACCESS_TOKEN が必要です");
    let client =
        HubSpotClient::for_production(token, ClientOptions::default()).expect("HubSpot client");
    let today = (chrono::Utc::now() + chrono::Duration::hours(9)).date_naive();

    // スプレッドシート ID → [(gid, タブ名, 行)]
    let mut sheets: BTreeMap<String, Vec<(i64, String, Vec<normalize::SheetRow>)>> = BTreeMap::new();
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .expect("フォルダを読めません")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.to_string_lossy().ends_with(".raw.json"))
        .collect();
    files.sort();
    for path in files {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let mut parts = name.trim_end_matches(".raw.json").rsplitn(2, '.');
        let gid: i64 = parts.next().unwrap().parse().expect("gid");
        let sid = parts.next().unwrap().to_string();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let tab = v
            .get("range")
            .and_then(Value::as_str)
            .and_then(|r| r.rsplit_once('!'))
            .map(|(t, _)| t.trim_matches('\'').to_string())
            .unwrap_or_default();
        let grid = normalize::grid_from_json(v.get("values").unwrap_or(&Value::Null));
        let prepared = sheet_sync::prepare(&[(tab.clone(), grid)], today);
        for (t, e) in &prepared.skipped {
            println!("{sid}: タブ「{t}」は読めません ({e})");
        }
        sheets.entry(sid).or_default().push((gid, tab, prepared.rows));
    }

    for (sid, tabs) in &sheets {
        let body = json!({
            "filterGroups": [{ "filters": [{
                "propertyName": "customer_sheet_url", "operator": "CONTAINS_TOKEN", "value": format!("*{sid}*")
            }]}],
            "properties": ["dealname", "customer_sheet_url", "contract_start_date", "contract_expiration_date",
                           "oubo", "mensetu", "naite", "syoudaku"],
            "sorts": [{ "propertyName": "contract_start_date", "direction": "DESCENDING" }],
            "limit": 100,
        });
        let deals = match client.search("deals", body).await {
            Ok(v) => v,
            Err(e) => {
                println!("{sid}: HubSpot を読めません ({e})");
                continue;
            }
        };
        let results = deals.get("results").and_then(Value::as_array).cloned().unwrap_or_default();
        println!("\n== {sid} (タブ {} / 取引 {}) ==", tabs.len(), results.len());
        for (gid, tab, rows) in tabs {
            println!("  タブ「{tab}」 gid {gid} / 行 {}", rows.len());
        }
        for d in results {
            let p = &d["properties"];
            let url = p["customer_sheet_url"].as_str().unwrap_or("");
            let gid = counts::parse_sheet_url(url).and_then(|(_, g)| g);
            let chosen: Vec<&(i64, String, Vec<normalize::SheetRow>)> = match gid {
                Some(g) => tabs.iter().filter(|t| t.0 == g).collect(),
                None if tabs.len() == 1 => tabs.iter().collect(),
                None => Vec::new(),
            };
            let name = p["dealname"].as_str().unwrap_or("");
            let period = date(&p["contract_start_date"]).zip(date(&p["contract_expiration_date"]));
            println!(
                "  取引 {} {} 契約 {}",
                d["id"].as_str().unwrap_or(""),
                name,
                period.map(|(a, b)| format!("{a}〜{b}")).unwrap_or_else(|| "なし".into())
            );
            let hs = |k: &str| p[k].as_str().unwrap_or("空").to_string();
            println!(
                "    HubSpot の今の値: 応募 {} / 面接 {} / 内定 {} / 採用 {}",
                hs("oubo"),
                hs("mensetu"),
                hs("naite"),
                hs("syoudaku")
            );
            let [only] = chosen.as_slice() else {
                println!(
                    "    数えない: {}",
                    if gid.is_some() { "URL のタブが採用管理表にありません" } else { "URL にタブの指定が無く、採用管理表のタブが 2 つ以上あります" }
                );
                continue;
            };
            let c = counts::count(&only.2, period, today);
            if let Some(pc) = &c.period {
                println!("    契約期間の分: {}", show(pc));
            }
            println!("    シートの全行: {}", show(&c.all));
            if c.no_received > 0 {
                println!("    応募受付日が読めず契約期間で数えられない行: {}", c.no_received);
            }
        }
    }
}
