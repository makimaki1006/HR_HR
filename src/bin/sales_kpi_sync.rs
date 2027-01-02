//! 営業KPI の日次同期を手で 1 回流す (確かめる・止まった日を埋める)。
//!
//! ```sh
//! cargo run --release --bin sales_kpi_sync -- [--live] [--skip-shodan] [--skip-kaden] [--skip-weekly]
//!     [--kaden-from YYYY-MM-DD] [--kaden-to YYYY-MM-DD] [--kaden-owner-full-scan]
//!     [--redo-days N] [--allow-other-writer] [--dump 出力.json]
//! ```
//!
//! 既定は書かない (`--live` のときだけ書く)。架電の日は `--kaden-from` (省くと昨日) から
//! `--kaden-to` (省くと今日) まで。`--redo-days 14` で定時の便と同じく、直近 14 日の
//! 取れていない日・途中の日も取り直す (既定は 0 = 指定した日だけ)。`--allow-other-writer` は
//! 別の書き手 (Actions) が書いた後でも止めない (止まっていることを確かめたときだけ)。`--dump` は書くはずだった表を JSON に出す
//! (実データが入るので、リポジトリの外に置く)。設定は `sales_kpi_sync::Config::read` と同じ環境変数。

use chrono::{Duration, NaiveDate};
use rust_dashboard::crm::talk_review::zoom::ZoomClient;
use rust_dashboard::sales_kpi_sync::{self as sync, fetch, run, sheet::SheetIo, Config, RunGuard};

fn day(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap_or_else(|_| {
        eprintln!("日付は YYYY-MM-DD: {s}");
        std::process::exit(2)
    })
}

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
    let val = |k: &str| {
        std::env::var(k)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let cfg = Config::read(&val).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(2)
    });
    let live = flag("--live");
    let now = sync::now_jst();
    let today = now.date_naive();
    let kaden_days: Vec<NaiveDate> = if flag("--skip-kaden") {
        Vec::new()
    } else {
        let from = value("--kaden-from")
            .map(|s| day(&s))
            .unwrap_or(today - Duration::days(1));
        // 終わりの日を省いたら今日まで (--kaden-from だけでも)
        let to = value("--kaden-to").map(|s| day(&s)).unwrap_or(today);
        let mut v = Vec::new();
        let mut d = from;
        while d <= to {
            v.push(d);
            d += Duration::days(1);
        }
        v
    };
    let plan = run::Plan {
        shodan: !flag("--skip-shodan"),
        kaden_days,
        weekly: !flag("--skip-weekly"),
        owner_full_scan: flag("--kaden-owner-full-scan"),
        redo_days: value("--redo-days")
            .map(|s| {
                s.parse::<i64>().unwrap_or_else(|_| {
                    eprintln!("--redo-days は日数: {s}");
                    std::process::exit(2)
                })
            })
            .unwrap_or(0),
        allow_other_writer: flag("--allow-other-writer"),
    };
    let Some(token) = val("HUBSPOT_ACCESS_TOKEN") else {
        eprintln!("HUBSPOT_ACCESS_TOKEN が未設定");
        std::process::exit(2)
    };
    let hubspot = fetch::hubspot_client(token).unwrap_or_else(|e| {
        eprintln!("HubSpot: {e}");
        std::process::exit(2)
    });
    let Some(zoom) = ZoomClient::from_env() else {
        eprintln!("ZOOM_ACCOUNT_ID / ZOOM_CLIENT_ID / ZOOM_CLIENT_SECRET が未設定");
        std::process::exit(2)
    };
    let Some(sa) = sync::service_account() else {
        eprintln!("SALES_KPI_SYNC_SA_KEY_B64 (または GOOGLE_SA_KEY_B64) が読めません");
        std::process::exit(2)
    };
    eprintln!(
        "{}",
        rust_dashboard::flow::practice::exclude::load_once().await
    );
    let _guard = RunGuard::take();
    let mut io = SheetIo::new(sa, cfg.spreadsheet_id.clone(), !live);
    // 鍵の値ではなく、使うサービスアカウントのメールと編集できるかだけを出す
    match io.can_edit().await {
        Ok(can) => eprintln!(
            "サービスアカウント: {} / 書き先を編集できる: {}",
            io.client_email(),
            if can { "はい" } else { "いいえ" }
        ),
        Err(e) => eprintln!(
            "サービスアカウント: {} / 編集できるかを確かめられません: {e}",
            io.client_email()
        ),
    }
    let started = std::time::Instant::now();
    match run::run(&mut io, &hubspot, &zoom, &cfg.roster, &plan, now).await {
        Ok(sum) => {
            println!("{}", serde_json::to_string_pretty(&sum).unwrap_or_default());
            if let Some(path) = value("--dump") {
                let out: Vec<serde_json::Value> = io
                    .planned
                    .iter()
                    .map(|p| serde_json::json!({"sheet": p.sheet, "header": p.header, "rows": p.rows}))
                    .collect();
                if let Err(e) = std::fs::write(&path, serde_json::to_vec(&out).unwrap_or_default())
                {
                    eprintln!("{path} に書けません: {e}");
                }
            }
            println!(
                "{}（{} 秒）",
                if live {
                    "完了"
                } else {
                    "完了（書き込んでいません）"
                },
                started.elapsed().as_secs()
            );
        }
        Err(e) => {
            eprintln!("失敗: {e} ({})", e.kind());
            if live {
                run::record_failure(&mut io, now, &format!("手で流した更新: {}", e.label())).await;
            }
            std::process::exit(1);
        }
    }
}
