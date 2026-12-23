//! コンサルKPI の日ごとの台帳に手で 1 回積む (確かめる・比べる)。
//!
//! ```sh
//! cargo run --release --bin consulting_snapshot -- [--live] [--scope writable|all] [--date YYYY-MM-DD] [--dump 出力.json]
//! ```
//!
//! 既定は書かない (`--live` のときだけ書く)。`--dump` は記録するはずだった行を JSON に出す
//! (実データが入るので、リポジトリの外に置く)。環境変数は `HUBSPOT_ACCESS_TOKEN`・`TURSO_RECLOG_URL`・`TURSO_RECLOG_TOKEN`。
//! 最後に `[result] status=… rows=…` の 1 行を出す。

use rust_dashboard::consulting_snapshot::{ledger::Scope, run, Config};

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |n: &str| args.iter().any(|a| a == n);
    let value = |n: &str| {
        args.iter()
            .position(|a| a == n)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let cfg = Config::read().unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(2)
    });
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
    let scope = match value("--scope").as_deref() {
        None | Some("writable") => Scope::Writable,
        Some("all") => Scope::All,
        Some(s) => {
            eprintln!("--scope は writable か all: {s}");
            std::process::exit(2)
        }
    };
    let opts = run::Options {
        live: flag("--live"),
        scope,
        date: value("--date"),
    };
    match run::run(&hubspot, &cfg.turso_url, &cfg.turso_token, &opts).await {
        Ok(o) => {
            for w in &o.warnings {
                println!("[warn] {w}");
            }
            println!(
                "[plan] snapshot_date={} 記録 {} 行 / 取引 {} 件 / scope={}",
                o.snapshot_date, o.rows, o.deals, o.scope
            );
            for (k, n) in &o.stat {
                println!("       {k}: {n}");
            }
            if !o.changed_fields.is_empty() {
                println!("       変化した項目: {:?}", o.changed_fields);
            }
            if let Some(path) = value("--dump") {
                let body = serde_json::json!({"outcome": &o, "rows": &o.planned});
                std::fs::write(&path, serde_json::to_vec_pretty(&body).unwrap_or_default())
                    .unwrap_or_else(|e| eprintln!("{path} に書けません: {e}"));
            }
            let gap = o
                .since_last_run_h
                .map(|h| format!("{h:.1}"))
                .unwrap_or_else(|| "-".into());
            println!(
                "[result] status={} rows={} date={} since_last_run_h={gap} hubspot_requests={} took={}s",
                if o.written { "ok" } else { "dry-run" },
                o.rows,
                o.snapshot_date,
                o.hubspot_requests,
                o.took_secs
            );
        }
        Err(e) => {
            println!("[result] status=failed error={e}");
            std::process::exit(1)
        }
    }
}
