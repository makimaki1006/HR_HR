//! コンサルKPI の日ごとの台帳に手で 1 回積む (確かめる・比べる)。
//!
//! ```sh
//! cargo run --release --bin consulting_snapshot -- [--live] [--scope writable|all] [--max-rows N] [--dump 出力.json]
//! cargo run --release --bin consulting_snapshot -- --backup-day YYYY-MM-DD --out 控え.sql
//! ```
//!
//! 既定は書かない (`--live` のときだけ書く)。書けるのは今日 (日本時間) の日付だけ。`--max-rows` は 1 回に書く行の上限
//! (既定 500。台帳が空のときと `--scope all` は 20,000)。`--dump` は記録するはずだった行を JSON に出す。
//! `--backup-day` は台帳のその日の行を、入れ直せる SQL にして `--out` に書く (読むだけ。書く前の控え)。
//! 出力には実データが入るので、リポジトリの外に置く。環境変数は `HUBSPOT_ACCESS_TOKEN`・`TURSO_RECLOG_URL`・`TURSO_RECLOG_TOKEN`。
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
    if let Some(day) = value("--backup-day") {
        let Some(path) = value("--out") else {
            eprintln!("--backup-day には --out 控え.sql が要ります");
            std::process::exit(2)
        };
        if std::path::Path::new(&path).exists() {
            eprintln!(
                "{path} は既にあります。前の控えを残すため書きません。別の名前を指定してください"
            );
            std::process::exit(2)
        }
        match run::backup_sql(&cfg.turso_url, &cfg.turso_token, &day).await {
            Ok((n, sql)) => {
                // 前の控えを黙って上書きしない
                use std::io::Write;
                let written = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
                    .and_then(|mut f| f.write_all(sql.as_bytes()));
                if let Err(e) = written {
                    if e.kind() == std::io::ErrorKind::AlreadyExists {
                        eprintln!("{path} は既にあります。前の控えを残すため書きません。別の名前を指定してください");
                    } else {
                        eprintln!("{path} に書けません: {e}");
                    }
                    println!("[result] status=failed error=控えを書けません");
                    std::process::exit(1)
                }
                println!("[result] status=ok backup_day={day} rows={n} out={path}");
            }
            Err(e) => {
                println!("[result] status=failed error={e}");
                std::process::exit(1)
            }
        }
        return;
    }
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
    eprintln!(
        "{}",
        rust_dashboard::flow::practice::exclude::load_once().await
    );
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
        max_rows: value("--max-rows")
            .and_then(|v| v.parse().ok())
            .unwrap_or(rust_dashboard::consulting_snapshot::DAILY_MAX_ROWS),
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
