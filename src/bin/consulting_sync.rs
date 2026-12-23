//! コンサルKPI の夜の更新の段を、書かずに作る (Python と比べるため)。
//!
//! ```sh
//! cargo run --release --bin consulting_sync -- --dump 出力.json [--today YYYY-MM-DD] [--previous 前回.json]
//! ```
//!
//! `--previous` は今のシートの CS_担当履歴・CS_プロパティ履歴 (`{"表の名前": {"cols": [...], "rows": [[...] または {...}]}}`)。
//! 納品管理から外れた取引の履歴の行を、ここから引き継ぐ (Python と同じ)。
//!
//! いまは C1 (CS_取引・CS_顧客・CS_担当履歴・CS_プロパティ履歴)。シートには書かない。
//! `--dump` は作った表を JSON に出す (実データが入るので、リポジトリの外に置く)。環境変数は `HUBSPOT_ACCESS_TOKEN`。

use chrono::NaiveDate;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |n: &str| {
        args.iter()
            .position(|a| a == n)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let Some(token) = std::env::var("HUBSPOT_ACCESS_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    else {
        eprintln!("HUBSPOT_ACCESS_TOKEN が未設定");
        std::process::exit(2)
    };
    let hubspot =
        rust_dashboard::sales_kpi_sync::fetch::hubspot_client(token).unwrap_or_else(|e| {
            eprintln!("HubSpot のクライアントを作れません: {e}");
            std::process::exit(2)
        });
    let today = value("--today")
        .and_then(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok())
        .unwrap_or_else(|| {
            chrono::Utc::now()
                .with_timezone(&chrono::FixedOffset::east_opt(9 * 3600).expect("日本時間"))
                .date_naive()
        });
    let previous = value("--previous").map(|p| {
        let v: serde_json::Value = std::fs::read(&p)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_else(|| {
                eprintln!("{p} を読めません");
                std::process::exit(2)
            });
        read_previous(&v)
    });
    match rust_dashboard::consulting_sync::build_c1(&hubspot, today, previous.as_ref()).await {
        Ok(o) => {
            for w in &o.warnings {
                println!("[warn] {w}");
            }
            for (name, n) in &o.carried {
                println!("[carried] {name}: 前回の表から {n} 行");
            }
            for (name, t) in &o.tables {
                println!("[table] {name}: {} 行 × {} 列", t.rows.len(), t.cols.len());
            }
            println!(
                "[result] status=ok hubspot_requests={} took={}s houjin_mismatch={} despiked={}",
                o.hubspot_requests, o.took_secs, o.houjin_mismatch, o.despiked
            );
            if let Some(path) = value("--dump") {
                std::fs::write(&path, serde_json::to_vec(&o).unwrap_or_default())
                    .unwrap_or_else(|e| eprintln!("{path} に書けません: {e}"));
            }
        }
        Err(e) => {
            println!("[result] status=failed error={e}");
            std::process::exit(1)
        }
    }
}

/// `{"表": {"cols": [...], "rows": [[...] または {列: 値}]}}` を読む
fn read_previous(
    v: &serde_json::Value,
) -> std::collections::HashMap<String, rust_dashboard::consulting_sync::Table> {
    use rust_dashboard::consulting_sync::{Table, CARRIED_TABLES};
    let mut out = std::collections::HashMap::new();
    for name in CARRIED_TABLES {
        let Some(t) = v.get(name) else { continue };
        let cols: Vec<String> = t
            .get("cols")
            .and_then(|c| c.as_array())
            .map(|a| {
                a.iter()
                    .map(|x| x.as_str().unwrap_or("").to_string())
                    .collect()
            })
            .unwrap_or_default();
        let cell = |x: Option<&serde_json::Value>| match x {
            Some(serde_json::Value::String(s)) => s.clone(),
            Some(serde_json::Value::Null) | None => String::new(),
            Some(o) => o.to_string(),
        };
        let rows = t
            .get("rows")
            .and_then(|r| r.as_array())
            .map(|rows| {
                rows.iter()
                    .map(|r| match r {
                        serde_json::Value::Array(a) => {
                            (0..cols.len()).map(|i| cell(a.get(i))).collect()
                        }
                        _ => cols.iter().map(|c| cell(r.get(c))).collect(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.insert(name.to_string(), Table { cols, rows });
    }
    out
}
