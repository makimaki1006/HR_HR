//! コンサルKPI の夜の更新の段を、書かずに作る (Python と比べるため)。
//!
//! ```sh
//! cargo run --release --bin consulting_sync -- --dump 出力.json [--today YYYY-MM-DD]
//!     [--previous 前回.json | --previous-from-sheet]
//! ```
//!
//! 前回の表は、今の取引に無い取引 (まとめられた・別のパイプラインへ移った・消された) の履歴の行を引き継ぐのに使う (Python と同じ)。
//! - `--previous`: `{"表の名前": {"cols": [...], "rows": [[...] または {...}]}}` (CS_担当履歴・CS_プロパティ履歴・CS_メタ)
//! - `--previous-from-sheet`: 書き先のシート (`CONSULTING_WRITE_SPREADSHEET_ID` → `CONSULTING_SPREADSHEET_ID` →
//!   `SPREADSHEET_ID`) から同じ 3 枚を読む (読むだけ)。鍵は `GOOGLE_SA_KEY_B64`
//!
//! 前回の表を渡したときだけ、前回の表と取引の数を確かめ、通れば `ready_to_write=true` を出す。
//!
//! `--c2 [--c2-dump 出力.json] [--since YYYY-MM-DD]`: C1 のあとに C2 (CS_通話明細) も作る (書かない)。
//! `--previous-from-sheet` と一緒に使い、CS_通話明細 と CS_日次状態 (前回の続きの日) も読む。
//! Zoom の鍵は `ZOOM_ACCOUNT_ID` / `ZOOM_CLIENT_ID` / `ZOOM_CLIENT_SECRET`。`--c2-dump` は足した行だけを出す。
//!
//! `--c3 [--c3-dump 出力.json] [--since YYYY-MM-DD]`: C1 のあとに C3 (CS_MTG実施日_メール由来・CS_メール履歴・
//! CS_MTG実施日_Zoom由来) も作る (書かない)。`--previous-from-sheet` と一緒に使い、3 枚の前回の中身と CS_MTG・
//! CS_日次状態 も読む。社内のドメインは `CONSULTING_INTERNAL_DOMAINS` (カンマ区切り)。Zoom の鍵は C2 と同じ。
//! `--c3-dump` は作った 3 枚と、読み直したメールの読みを出す (件名が入るので、リポジトリの外に置く)。
//!
//! `--nightly [--nightly-dump 出力.json] [--trial-write]`: 夜の更新と同じ流れで作る。`--trial-write` のときだけ、
//! 画面とつながない写しのシート (`CONSULTING_SYNC_TRIAL_SPREADSHEET_ID`) から読み、そのシートに書く
//! (書く段の時間とメモリを出す)。写しの ID が `SPREADSHEET_ID`・`CONSULTING_SPREADSHEET_ID`・
//! `CONSULTING_WRITE_SPREADSHEET_ID`・`SALES_KPI_SYNC_SPREADSHEET_ID` のどれかと同じとき、この 4 つのどれかが
//! 未設定 (比べられない) のときは書かずに止める。メモリは Linux でだけ測れる (Mac では出ない)。
//! 書き終えたら、書いた表を 1 枚ずつ読み直して行数と中身を照合する (`[trial check]`)。
//! `--trial-stop-at N` を足すと、N 枚目の表を書き始めた直後にプロセスを終える (途中で落ちたことにする。ロックと控えが残る)。
//! `--trial-with-ai` を足すと、AI の夜と同じく MiniMax を呼んで (`MINIMAX_API_KEY` が要る。件数の上限と並列は
//! `CONSULTING_MTG_LIMIT` などアプリと同じ変数)、AI の夜だけ書く 3 枚 (`writer::AI_NIGHT_TABLES`) も写しに書く。
//! `--trial-write` と一緒にだけ使う。AI の枠を使うので、オーナーの許可が出てから流す。
//!
//! `--cron-night`: 夜だけ別の機械 (Render の cron job) で夜の更新を回す (手順書 `docs/consulting_nightly_in_app.md` §12)。
//! 環境変数はアプリの中で回すときと同じで、ほかに `CONSULTING_SYNC_APP_URL` (アプリの URL。`/health` と比べる) が要る。
//! `CONSULTING_SYNC_TRIAL_SPREADSHEET_ID` があれば写しのシートから読んで写しに書く (ID の確かめは `--trial-write` と同じ)。
//!
//! 写しのシートだけに使う道具 (HubSpot の鍵は要らない。写しの ID の確かめは `--trial-write` と同じ):
//! - `--trial-digests`: 写しのタブの一覧と、`CS_` の表ごとの行数・中身の要約値 (SHA-256) を出す (中身は出さない)。
//!   止める前と戻したあとに出して比べる。
//! - `--trial-recover`: 組み立てをせず、残ったロックを見て途中で止まった回を戻すだけ (`writer::recover`)。
//!
//! `--minutes-trial 録画の一覧.txt --minutes-out フォルダ`: MTG の内容の読み取り (C6) を、一覧の録画だけで試す。
//! 録画の台帳と読み終えた録画は、書き先のシートの `CS_日次状態` から読む (読むだけ)。MiniMax の呼び出しは
//! 20 回まで (失敗した試行も数える)。渡した文・文字起こし・受け取った JSON・読んだ結果を、フォルダに 1 件ずつ出す
//! (実データなので、リポジトリの外に置き、確かめたら消す)。シート・HubSpot には書かない。
//!
//! `--ai-trial 入力.jsonl --trial-out フォルダ [--caps 段=回数,...]`: C6 の AI の段を、入力の件だけで MiniMax に渡して試す。
//! 1 行 1 件 (`stage` が minutes・calls・mail・classify・identify・choose)。段ごとに呼び出しの回数の上限を持ち
//! (既定は各 4 回)、始める前と段ごとに枠の残りを確かめ、下限を切っていれば始めない。答えは `out.jsonl` に出す
//! (実データなので、リポジトリの外に置き、確かめたら消す)。シート・HubSpot には書かない。
//! `--state-files フォルダ 中身1,中身2,...`: 書き先のシートの `CS_日次状態` を読み (読むだけ)、指定した中身のファイル
//! (`meeting_digest/meetings.jsonl` など) をフォルダに出す。AI の段の試しの入力を選ぶため (実データなので、確かめたら消す)。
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
    // 夜だけ別の機械 (Render の cron job) で動かす入口。済むか 3:15 を過ぎたら終わる
    if args.iter().any(|a| a == "--cron-night") {
        tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
            )
            .init();
        // 写しの ID があれば写しへの試し書き (本番の 4 つのシートと同じ・比べられないときは動かさない)
        let trial = match std::env::var("CONSULTING_SYNC_TRIAL_SPREADSHEET_ID") {
            Ok(v) if !v.trim().is_empty() => match trial_sheet(|k| std::env::var(k).ok()) {
                Ok(id) => Some(id),
                Err(e) => {
                    tracing::error!("consulting sync (cron): 写しへの試し書きを断りました: {e}");
                    std::process::exit(2);
                }
            },
            _ => None,
        };
        tracing::info!(
            "consulting sync (cron): {}",
            rust_dashboard::flow::practice::exclude::load_once().await
        );
        std::process::exit(rust_dashboard::consulting_sync::nightly::run_cron(trial).await);
    }
    // 写しのシートだけに使う道具 (HubSpot の鍵は要らない)
    if args.iter().any(|a| a == "--trial-recover") {
        trial_recover().await;
        return;
    }
    if args.iter().any(|a| a == "--trial-digests") {
        trial_digests().await;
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
    let today = value("--today")
        .and_then(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok())
        .unwrap_or_else(|| {
            chrono::Utc::now()
                .with_timezone(&chrono::FixedOffset::east_opt(9 * 3600).expect("日本時間"))
                .date_naive()
        });
    if let Some(dump) = value("--minutes-targets") {
        minutes_targets(
            &dump,
            &value("--since").unwrap_or_default(),
            value("--relink").as_deref(),
        );
        return;
    }
    if let Some(file) = value("--first-goals-check") {
        first_goals_check(&file);
        return;
    }
    if let Some(root) = value("--link-ai-check") {
        let Some(out) = value("--replay-out") else {
            eprintln!("--replay-out (出力のフォルダ) が要ります");
            std::process::exit(2)
        };
        link_ai_check(&root, &out);
        return;
    }
    if let Some(dir) = value("--state-files") {
        let names = args
            .iter()
            .position(|a| a == "--state-files")
            .and_then(|i| args.get(i + 2))
            .cloned()
            .unwrap_or_default();
        state_files(&dir, &names).await;
        return;
    }
    if let Some(file) = value("--ai-trial") {
        let Some(out) = value("--trial-out") else {
            eprintln!("--trial-out (出力のフォルダ) が要ります");
            std::process::exit(2)
        };
        ai_trial(&file, &out, value("--caps").as_deref().unwrap_or("")).await;
        return;
    }
    if let Some(file) = value("--mail-llm-replay") {
        mail_llm_replay(&file);
        return;
    }
    if let Some(ledger) = value("--call-summary-replay") {
        let Some(out) = value("--replay-out") else {
            eprintln!("--replay-out (出力のフォルダ) が要ります");
            std::process::exit(2)
        };
        let n = value("--n").and_then(|v| v.parse().ok()).unwrap_or(30);
        call_summary_replay(&ledger, &out, n).await;
        return;
    }
    if let Some(dump) = value("--call-summary-targets") {
        call_summary_targets(&dump, value("--have").as_deref());
        return;
    }
    if let Some(saved) = value("--minutes-replay") {
        let need = |k: &str| {
            value(k).unwrap_or_else(|| {
                eprintln!("{k} が要ります");
                std::process::exit(2)
            })
        };
        minutes_replay(
            &saved,
            &need("--ledger"),
            &value("--root-from").unwrap_or_default(),
            &value("--root-to").unwrap_or_default(),
            &need("--replay-out"),
        );
        return;
    }
    if let Some(list) = value("--minutes-trial") {
        let Some(out) = value("--minutes-out") else {
            eprintln!("--minutes-out (出力のフォルダ) が要ります");
            std::process::exit(2)
        };
        run_minutes_trial(&list, &out).await;
        return;
    }
    if args.iter().any(|a| a == "--nightly") {
        let trial = args.iter().any(|a| a == "--trial-write");
        let with_ai = args.iter().any(|a| a == "--trial-with-ai");
        if with_ai && !trial {
            eprintln!("--trial-with-ai は --trial-write と一緒に使います");
            std::process::exit(2)
        }
        let stop_at = match value("--trial-stop-at").map(|v| v.parse::<usize>()) {
            None => None,
            Some(Ok(n)) if n >= 1 && trial => Some(n),
            Some(_) => {
                eprintln!("--trial-stop-at は 1 以上の数で、--trial-write と一緒に使います");
                std::process::exit(2)
            }
        };
        run_nightly(&hubspot, value("--nightly-dump"), trial, stop_at, with_ai).await;
        return;
    }
    let c2 = args.iter().any(|a| a == "--c2");
    let c3 = args.iter().any(|a| a == "--c3");
    let c4 = args.iter().any(|a| a == "--c4");
    let previous = if args.iter().any(|a| a == "--previous-from-sheet") {
        Some(previous_from_sheet(c2, c3, c4).await)
    } else {
        value("--previous").map(|p| {
            let v: serde_json::Value = std::fs::read(&p)
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_else(|| {
                    eprintln!("{p} を読めません");
                    std::process::exit(2)
                });
            read_previous(&v)
        })
    };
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
                "[result] status=ok ready_to_write={} hubspot_requests={} took={}s houjin_mismatch={} despiked={}",
                o.ready_to_write, o.hubspot_requests, o.took_secs, o.houjin_mismatch, o.despiked
            );
            if let Some(path) = value("--dump") {
                std::fs::write(&path, serde_json::to_vec(&o).unwrap_or_default())
                    .unwrap_or_else(|e| eprintln!("{path} に書けません: {e}"));
            }
            if c2 {
                run_c2(
                    &hubspot,
                    &o,
                    previous.as_ref(),
                    value("--since"),
                    value("--c2-dump"),
                )
                .await;
            }
            if c3 {
                run_c3(
                    &hubspot,
                    &o,
                    previous.as_ref(),
                    value("--since"),
                    value("--c3-dump"),
                )
                .await;
            }
            if c4 {
                run_c4(
                    &hubspot,
                    &o,
                    previous.as_ref(),
                    value("--since"),
                    value("--c4-dump"),
                )
                .await;
            }
        }
        Err(e) => {
            println!("[result] status=failed error={e}");
            std::process::exit(1)
        }
    }
}

const META: &str = "CS_メタ";

/// 夜の更新と同じ流れで作る (読むだけ。シートには書かない)。読む先は書き先と同じ決め方
/// (`CONSULTING_WRITE_SPREADSHEET_ID` → `CONSULTING_SPREADSHEET_ID` → `SPREADSHEET_ID`)
async fn run_nightly(
    hubspot: &rust_dashboard::hubspot::HubSpotClient,
    dump: Option<String>,
    trial: bool,
    stop_at: Option<usize>,
    with_ai: bool,
) {
    use rust_dashboard::consulting_sync::{nightly, writer};
    // 段の始まりを時刻つきで出す (メモリを外から測るときの目印)
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter("rust_dashboard::consulting_sync=info,consulting_sync::mark=debug")
        .try_init();
    let id = if trial {
        match trial_sheet(|k| std::env::var(k).ok()) {
            Ok(id) => id,
            Err(e) => {
                eprintln!("試し書きをしません: {e}");
                std::process::exit(2)
            }
        }
    } else {
        let Some(id) = rust_dashboard::db::sheets_client::consulting_write_spreadsheet_id() else {
            eprintln!("シートの設定がありません");
            std::process::exit(2)
        };
        id
    };
    let Some(sa) = rust_dashboard::handlers::portal_test::google::GoogleSa::from_env() else {
        eprintln!("GOOGLE_SA_KEY_B64 が読めません");
        std::process::exit(2)
    };
    let Some(zoom) = rust_dashboard::crm::talk_review::zoom::ZoomClient::from_env() else {
        eprintln!("Zoom の鍵が未設定");
        std::process::exit(2)
    };
    let list = |k: &str| -> Vec<String> {
        std::env::var(k)
            .unwrap_or_default()
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    };
    let cfg = nightly::Config {
        live: trial,
        spreadsheet_id: id.clone(),
        internal_domains: list("CONSULTING_INTERNAL_DOMAINS")
            .into_iter()
            .map(|d| d.to_lowercase())
            .collect(),
        depts: list("CONSULTING_ZOOM_DEPTS"),
        signals_stamp: std::env::var("CONSULTING_LINK_SIGNALS_STAMP").unwrap_or_default(),
        choices_stamp: std::env::var("CONSULTING_DEAL_CHOICE_STAMP").unwrap_or_default(),
        // 手元の道具では AI を呼ばない (MTG の内容は前の夜のまま)。`--trial-with-ai` のときだけ AI の夜と同じに動かす
        ai: false,
        mtg_limit: 0,
        mtg_workers: 1,
        call_limit: 0,
        call_workers: 1,
        classify_limit: 0,
    };
    let cfg = if with_ai {
        if std::env::var("MINIMAX_API_KEY").map_or(true, |k| k.trim().is_empty()) {
            eprintln!("--trial-with-ai には MINIMAX_API_KEY が要ります");
            std::process::exit(2)
        }
        // 件数の上限と並列はアプリと同じ変数から読む (`Config::from_lookup` と同じ既定)
        let num = |k: &str, d: usize, min: usize| {
            std::env::var(k)
                .ok()
                .and_then(|v| v.trim().parse::<usize>().ok())
                .filter(|&n| n >= min)
                .unwrap_or(d)
        };
        nightly::Config {
            ai: true,
            mtg_limit: num("CONSULTING_MTG_LIMIT", 1000, 0),
            mtg_workers: num("CONSULTING_MTG_WORKERS", 8, 1),
            call_limit: num("CONSULTING_CALL_LIMIT", 395, 0),
            call_workers: num("CONSULTING_CALL_WORKERS", 8, 1),
            classify_limit: num("CONSULTING_CLASSIFY_LIMIT", 1000, 0),
            ..cfg
        }
    } else {
        cfg
    };
    let api = writer::GoogleSheets::new(sa, id);
    // 突き合わせ用 (書かない回だけ): 台帳のタブ 4 つを別のシートから読む。
    // 専用のシートに夜の表を移す前は、台帳のタブが専用のシートに、前回の表が共通のシートにあるため
    let extras_api = match std::env::var("CONSULTING_SYNC_EXTRAS_SHEET_ID") {
        Ok(x) if !x.trim().is_empty() && !trial => {
            let Some(sa) = rust_dashboard::handlers::portal_test::google::GoogleSa::from_env()
            else {
                eprintln!("GOOGLE_SA_KEY_B64 が読めません");
                std::process::exit(2)
            };
            Some(writer::GoogleSheets::new(sa, x.trim().to_string()))
        }
        _ => None,
    };
    // 突き合わせ用 (書かない回だけ): 前の夜の表を、前に流した回の `--nightly-dump` から読む (2 夜続けて流す確かめ)
    let previous_dump = match std::env::var("CONSULTING_SYNC_PREVIOUS_DUMP") {
        Ok(path) if !path.trim().is_empty() && !trial => match load_dump(path.trim()) {
            Ok(t) => Some(t),
            Err(e) => {
                eprintln!("前の夜の出力を読めません: {e}");
                std::process::exit(2)
            }
        },
        _ => None,
    };
    let reader = ExtrasFrom {
        main: &api,
        extras: extras_api.as_ref(),
        previous: previous_dump.as_ref(),
    };
    let started = std::time::Instant::now();
    match nightly::build(&cfg, &reader, hubspot, &zoom, chrono::Utc::now(), None).await {
        Ok(b) => {
            for w in &b.warnings {
                println!("[nightly warn] {w}");
            }
            for x in &b.blockers {
                println!("[nightly blocker] {x}");
            }
            for p in &b.plan {
                println!(
                    "[nightly table] {}: {} 行 × {} 列 baseline={}",
                    p.name,
                    p.table.rows.len(),
                    p.table.cols.len(),
                    p.baseline.is_some()
                );
            }
            println!(
                "[nightly result] status=ok blockers={} hubspot_requests={} zoom_requests={} took={}s",
                b.blockers.len(),
                b.hubspot_requests,
                b.zoom_requests,
                started.elapsed().as_secs()
            );
            if trial {
                if !b.blockers.is_empty() {
                    println!("[trial write] 書いてはいけない理由があるので書きません");
                    std::process::exit(1)
                }
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60 * 60);
                let stop = StopAt {
                    inner: &api,
                    table: stop_at.unwrap_or(usize::MAX),
                    armed: std::cell::Cell::new(false),
                };
                let (r, secs, peak) = nightly::measure_write(writer::commit(
                    &stop,
                    &b.plan,
                    chrono::Utc::now(),
                    Some(deadline),
                ))
                .await;
                let peak = peak.map_or("測れません (Linux 以外)".to_string(), |p| {
                    format!("{} MB", p >> 20)
                });
                match r {
                    Ok(r) => {
                        println!(
                            "[trial write] status=ok tables={} peak_cells={} write_secs={secs} peak_mem={peak}",
                            r.written.len(),
                            r.peak_cells
                        );
                        // 書いた表を 1 枚ずつ読み直して照合する (行数と中身の要約値。中身は出さない)
                        if !check_written(&api, &b.plan).await {
                            std::process::exit(1)
                        }
                    }
                    Err(e) => {
                        println!("[trial write] status=failed write_secs={secs} peak_mem={peak} error={e}");
                        std::process::exit(1)
                    }
                }
            }
            if let Some(path) = dump {
                // 表を複製せずに 1 枚ずつ書く (書き出しでメモリを増やさない)
                use std::io::Write;
                let write = || -> std::io::Result<()> {
                    let mut f = std::io::BufWriter::new(std::fs::File::create(&path)?);
                    f.write_all(b"{\"tables\":{")?;
                    let all = b
                        .plan
                        .iter()
                        .map(|p| (&p.name, &p.table))
                        .chain(b.held.iter().map(|(n, t)| (n, t)));
                    for (i, (n, t)) in all.enumerate() {
                        if i > 0 {
                            f.write_all(b",")?;
                        }
                        serde_json::to_writer(&mut f, n)?;
                        f.write_all(b":{\"cols\":")?;
                        serde_json::to_writer(&mut f, &t.cols)?;
                        f.write_all(b",\"rows\":")?;
                        serde_json::to_writer(&mut f, &t.rows)?;
                        f.write_all(b"}")?;
                    }
                    f.write_all(b"},\"blockers\":")?;
                    serde_json::to_writer(&mut f, &b.blockers)?;
                    f.write_all(b",\"warnings\":")?;
                    serde_json::to_writer(&mut f, &b.warnings)?;
                    f.write_all(b"}")?;
                    f.flush()
                };
                write().unwrap_or_else(|e| eprintln!("{path} に書けません: {e}"));
            }
        }
        Err(e) => {
            println!("[nightly result] status=failed error={e}");
            std::process::exit(1)
        }
    }
}

/// 書いた表を読み直して、組み立てた表と行数・中身が同じかを確かめる (1 枚ずつ読んで捨てる)
async fn check_written(
    api: &rust_dashboard::consulting_sync::writer::GoogleSheets,
    plan: &[rust_dashboard::consulting_sync::writer::Planned],
) -> bool {
    use rust_dashboard::consulting_sync::writer::{cells, digest, to_table, SheetApi};
    let mut all = true;
    for p in plan {
        let want = digest(&to_table(&cells(&p.table, &p.numeric)).0);
        match api.read(&p.name).await {
            Ok(v) => {
                let (t, _) = to_table(&v);
                let same = digest(&t) == want;
                all &= same && t.rows.len() == p.table.rows.len();
                println!(
                    "[trial check] {}: rows={} want_rows={} same={same}",
                    p.name,
                    t.rows.len(),
                    p.table.rows.len()
                );
            }
            Err(e) => {
                all = false;
                println!("[trial check] {}: 読めません ({e})", p.name);
            }
        }
    }
    println!("[trial check] result={}", if all { "ok" } else { "ng" });
    all
}

/// 写しのシートに読み書きするクライアント (写しの ID と鍵の確かめを通ったときだけ)
fn trial_api() -> rust_dashboard::consulting_sync::writer::GoogleSheets {
    let id = trial_sheet(|k| std::env::var(k).ok()).unwrap_or_else(|e| {
        eprintln!("写しのシートに使いません: {e}");
        std::process::exit(2)
    });
    let Some(sa) = rust_dashboard::handlers::portal_test::google::GoogleSa::from_env() else {
        eprintln!("GOOGLE_SA_KEY_B64 が読めません");
        std::process::exit(2)
    };
    rust_dashboard::consulting_sync::writer::GoogleSheets::new(sa, id)
}

/// 組み立てをせず、写しに残ったロックを見て、途中で止まった回を戻すだけ
async fn trial_recover() {
    use rust_dashboard::consulting_sync::writer;
    let api = trial_api();
    match writer::recover(&api, chrono::Utc::now()).await {
        Ok(r) => println!("[trial recover] result={r:?}"),
        Err(e) => {
            println!("[trial recover] status=failed error={e}");
            std::process::exit(1)
        }
    }
}

/// 写しのタブの一覧と、CS_ の表ごとの行数・中身の要約値を出す (中身は出さない)
async fn trial_digests() {
    use rust_dashboard::consulting_sync::writer::{digest, to_table, SheetApi};
    let api = trial_api();
    let mut tabs = api.sheets().await.unwrap_or_else(|e| {
        eprintln!("タブの一覧を読めません: {e}");
        std::process::exit(1)
    });
    tabs.sort_by(|a, b| a.title.cmp(&b.title));
    for m in &tabs {
        if !m.title.starts_with("CS_") {
            println!("[trial tab] {} id={}", m.title, m.id);
            continue;
        }
        match api.read(&m.title).await {
            Ok(v) => {
                let (t, _) = to_table(&v);
                println!(
                    "[trial tab] {} id={} rows={} digest={}",
                    m.title,
                    m.id,
                    t.rows.len(),
                    digest(&t)
                );
            }
            Err(e) => println!("[trial tab] {} id={} 読めません ({e})", m.title, m.id),
        }
    }
}

/// `--nightly-dump` の表 (名前 → 表)
type Dump = std::collections::HashMap<String, rust_dashboard::consulting_sync::Table>;

fn load_dump(path: &str) -> Result<Dump, String> {
    let v: serde_json::Value = serde_json::from_reader(std::io::BufReader::new(
        std::fs::File::open(path).map_err(|e| e.to_string())?,
    ))
    .map_err(|e| e.to_string())?;
    let mut out = Dump::new();
    for (n, t) in v
        .get("tables")
        .and_then(serde_json::Value::as_object)
        .ok_or("tables がありません")?
    {
        let strs = |x: Option<&serde_json::Value>| -> Vec<String> {
            x.and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .map(|c| c.as_str().unwrap_or_default().to_string())
                .collect()
        };
        let rows = t
            .get("rows")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .map(|r| strs(Some(r)))
            .collect();
        out.insert(
            n.clone(),
            rust_dashboard::consulting_sync::Table {
                cols: strs(t.get("cols")),
                rows,
            },
        );
    }
    Ok(out)
}

/// 読むだけの回で、台帳のタブ (`extras::TABS`) だけを別のシートから読む。
/// `previous` があれば、そこにある表は前に流した回の出力から読む (数の列はシートと同じにそろえる)。書く呼び出しは断る
struct ExtrasFrom<'a> {
    main: &'a rust_dashboard::consulting_sync::writer::GoogleSheets,
    extras: Option<&'a rust_dashboard::consulting_sync::writer::GoogleSheets>,
    previous: Option<&'a Dump>,
}

impl ExtrasFrom<'_> {
    fn read_only(&self) -> bool {
        self.extras.is_some() || self.previous.is_some()
    }
}

impl rust_dashboard::consulting_sync::writer::SheetApi for ExtrasFrom<'_> {
    async fn sheets(
        &self,
    ) -> Result<
        Vec<rust_dashboard::consulting_sync::writer::SheetMeta>,
        rust_dashboard::consulting_sync::writer::WriteError,
    > {
        use rust_dashboard::consulting_sync::extras::TABS;
        let mut v = self.main.sheets().await?;
        if let Some(x) = self.extras {
            v.retain(|m| !TABS.contains(&m.title.as_str()));
            v.extend(
                x.sheets()
                    .await?
                    .into_iter()
                    .filter(|m| TABS.contains(&m.title.as_str())),
            );
        }
        Ok(v)
    }
    async fn read(
        &self,
        title: &str,
    ) -> Result<Vec<Vec<serde_json::Value>>, rust_dashboard::consulting_sync::writer::WriteError>
    {
        use rust_dashboard::consulting_sync::writer::{cells, to_table};
        match self.extras {
            Some(x) if rust_dashboard::consulting_sync::extras::TABS.contains(&title) => {
                x.read(title).await
            }
            _ => match self.previous.and_then(|p| p.get(title)) {
                Some(t) => {
                    // 書いたときと同じ値にする (数の列は数で書く。どの列が数かは今のシートから)
                    let numeric = to_table(&self.main.read(title).await?).1;
                    Ok(cells(t, &numeric))
                }
                None => self.main.read(title).await,
            },
        }
    }
    async fn put(
        &self,
        title: &str,
        first_row: usize,
        rows: &[Vec<serde_json::Value>],
    ) -> Result<(), rust_dashboard::consulting_sync::writer::WriteError> {
        if self.read_only() {
            return Err(
                rust_dashboard::consulting_sync::writer::WriteError::Stopped(
                    "台帳のタブか前の夜の表を別の所から読む回は書きません".into(),
                ),
            );
        }
        self.main.put(title, first_row, rows).await
    }
    async fn batch(
        &self,
        requests: &[serde_json::Value],
    ) -> Result<serde_json::Value, rust_dashboard::consulting_sync::writer::WriteError> {
        if self.read_only() {
            return Err(
                rust_dashboard::consulting_sync::writer::WriteError::Stopped(
                    "台帳のタブか前の夜の表を別の所から読む回は書きません".into(),
                ),
            );
        }
        self.main.batch(requests).await
    }
}

/// 試し書きで、N 枚目の表を書き始めた直後にプロセスを終える (途中で落ちたことにする)。
/// ロックの記録に N 枚目が載ったあとの最初の更新 (入れ替え) が通ったら終える
struct StopAt<'a> {
    inner: &'a rust_dashboard::consulting_sync::writer::GoogleSheets,
    table: usize,
    armed: std::cell::Cell<bool>,
}

impl rust_dashboard::consulting_sync::writer::SheetApi for StopAt<'_> {
    async fn sheets(
        &self,
    ) -> Result<
        Vec<rust_dashboard::consulting_sync::writer::SheetMeta>,
        rust_dashboard::consulting_sync::writer::WriteError,
    > {
        self.inner.sheets().await
    }
    async fn read(
        &self,
        title: &str,
    ) -> Result<Vec<Vec<serde_json::Value>>, rust_dashboard::consulting_sync::writer::WriteError>
    {
        self.inner.read(title).await
    }
    async fn put(
        &self,
        title: &str,
        first_row: usize,
        rows: &[Vec<serde_json::Value>],
    ) -> Result<(), rust_dashboard::consulting_sync::writer::WriteError> {
        let r = self.inner.put(title, first_row, rows).await;
        if r.is_ok() && title == rust_dashboard::consulting_sync::writer::LOCK_TAB {
            let steps = rows
                .first()
                .and_then(|r| r.first())
                .and_then(|v| v.as_str())
                .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
                .and_then(|v| v["steps"].as_array().map(Vec::len))
                .unwrap_or(0);
            if steps >= self.table {
                self.armed.set(true);
            }
        }
        r
    }
    async fn batch(
        &self,
        requests: &[serde_json::Value],
    ) -> Result<serde_json::Value, rust_dashboard::consulting_sync::writer::WriteError> {
        let r = self.inner.batch(requests).await;
        if r.is_ok() && self.armed.get() {
            println!(
                "[trial stop] {} 枚目の表を書き始めた所で止めます (ロックと控えが残ります)",
                self.table
            );
            std::process::exit(3)
        }
        r
    }
}

/// 試し書きで比べる本番のシート (どれも設定が要る)
const TRIAL_COMPARE: [&str; 4] = [
    "SPREADSHEET_ID",
    "CONSULTING_SPREADSHEET_ID",
    "CONSULTING_WRITE_SPREADSHEET_ID",
    "SALES_KPI_SYNC_SPREADSHEET_ID",
];

/// MTG の内容の読み取りを、一覧の録画だけで試す (書かない)
async fn run_minutes_trial(list: &str, out: &str) {
    use rust_dashboard::consulting_sync::{ai::MiniMax, calls, mtg, state, writer};
    use serde_json::Value;
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter("rust_dashboard::consulting_sync=info")
        .try_init();
    let want: Vec<String> = std::fs::read_to_string(list)
        .unwrap_or_else(|e| {
            eprintln!("{list} が読めません: {e}");
            std::process::exit(2)
        })
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    let Some(id) = rust_dashboard::db::sheets_client::consulting_write_spreadsheet_id() else {
        eprintln!("シートの設定がありません");
        std::process::exit(2)
    };
    let Some(sa) = rust_dashboard::handlers::portal_test::google::GoogleSa::from_env() else {
        eprintln!("GOOGLE_SA_KEY_B64 が読めません");
        std::process::exit(2)
    };
    let Some(zoom) = rust_dashboard::crm::talk_review::zoom::ZoomClient::from_env() else {
        eprintln!("Zoom の鍵が未設定");
        std::process::exit(2)
    };
    let Some(mm) = MiniMax::from_env(20) else {
        eprintln!("MINIMAX_API_KEY が未設定");
        std::process::exit(2)
    };
    let api = writer::GoogleSheets::new(sa, id);
    use writer::SheetApi;
    let v = api.read(calls::STATE_TABLE).await.unwrap_or_else(|e| {
        eprintln!("CS_日次状態 を読めません: {e}");
        std::process::exit(1)
    });
    let (t, _) = writer::to_table(&v);
    let st = state::decode_to_files(&t).unwrap_or_else(|e| {
        eprintln!("CS_日次状態 を読み解けません: {e}");
        std::process::exit(1)
    });
    let rows = |k: &str| -> Vec<Value> {
        st.arts
            .get(k)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    };
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let done: std::collections::HashSet<String> =
        rows("consulting_mtg/consulting_extracted_main.jsonl")
            .iter()
            .map(|r| s(r, "uuid"))
            .collect();
    let ledger = rows("meeting_digest/meetings.jsonl");
    // 夜の更新と同じ選び方: 読み終えた録画は読まない
    let act: Vec<(String, String)> = want.iter().map(|u| (u.clone(), String::new())).collect();
    let targets = mtg::minutes::select_targets(&ledger, &act, &done, "", false);
    let already = want.iter().filter(|u| done.contains(*u)).count();
    println!(
        "[minutes trial] 一覧 {} 件 / 台帳にある未読 {} 件 / 読み終えていたので外した {} 件",
        want.len(),
        targets.len(),
        already
    );
    let before = mm.weekly_remaining_percent().await;
    // 試しは、枠の残りが読めて、どちらの下限も上回るときだけ始める (夜の更新と同じ歯止め)
    if let Some(why) = mm.reason_to_stop().await {
        println!("[minutes trial] 始めません: {why}");
        return;
    }
    let z = mtg::ledger::Z {
        zoom: &zoom,
        requests: std::sync::atomic::AtomicU32::new(0),
    };
    let cfg = mtg::minutes::MinutesConfig {
        limit: 20,
        workers: 4,
        stop_at: None,
        hard_stop: None,
        capture: true,
    };
    let started = std::time::Instant::now();
    let mo = mtg::minutes::run(&z, &mm, targets, &cfg).await;
    let after = mm.weekly_remaining_percent().await;
    std::fs::create_dir_all(out).unwrap_or_else(|e| {
        eprintln!("{out} を作れません: {e}");
        std::process::exit(1)
    });
    let write = |name: &str, body: &str| {
        let p = std::path::Path::new(out).join(name);
        if let Err(e) = std::fs::write(&p, body) {
            eprintln!("{} に書けません: {e}", p.display());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
        }
    };
    let results: std::collections::HashMap<String, &Value> =
        mo.results.iter().map(|r| (s(r, "uuid"), r)).collect();
    for (i, c) in mo.capture.iter().enumerate() {
        let body = serde_json::json!({
            "uuid": c.uuid,
            "transcript": c.transcript,
            "prompt": c.prompt,
            "raw": c.raw,
            "result": results.get(&c.uuid),
        });
        write(&format!("capture_{i:02}.json"), &body.to_string());
    }
    let summary = serde_json::json!({
        "read": mo.results.len(),
        "failed": mo.failures,
        "skipped": mo.skipped,
        "stopped": mo.stopped,
        "minimax_calls": mm.calls.load(std::sync::atomic::Ordering::Relaxed),
        "tokens_in": mm.tokens_in.load(std::sync::atomic::Ordering::Relaxed),
        "tokens_out": mm.tokens_out.load(std::sync::atomic::Ordering::Relaxed),
        "stats": *mm.stats.lock().unwrap(),
        "weekly_remaining_before": before,
        "weekly_remaining_after": after,
        "secs": started.elapsed().as_secs(),
    });
    write("summary.json", &summary.to_string());
    println!("[minutes trial] {summary}");
}

/// 試し書きの写しのシート。画面・ほかの同期が読むシートと同じなら断る
fn trial_sheet(get: impl Fn(&str) -> Option<String>) -> Result<String, String> {
    let get = |k: &str| {
        get(k)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let Some(id) = get("CONSULTING_SYNC_TRIAL_SPREADSHEET_ID") else {
        return Err("CONSULTING_SYNC_TRIAL_SPREADSHEET_ID が未設定".into());
    };
    // 比べる相手 (本番のシート) が 1 つでも未設定なら、取り違えを見分けられないので止める
    for k in TRIAL_COMPARE {
        match get(k) {
            None => return Err(format!("{k} が未設定で、本番のシートと比べられません")),
            Some(v) if v == id => {
                return Err(format!(
                    "写しの ID が {k} と同じ (本番のシートには書きません)"
                ))
            }
            Some(_) => {}
        }
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    #[test]
    fn 試し書きは本番のシートを断る() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        assert!(super::trial_sheet(env(&[("SPREADSHEET_ID", "a")])).is_err());
        assert!(super::trial_sheet(env(&[("CONSULTING_SYNC_TRIAL_SPREADSHEET_ID", "t")])).is_err());
        assert!(super::trial_sheet(env(&[
            ("CONSULTING_SYNC_TRIAL_SPREADSHEET_ID", "a"),
            ("SPREADSHEET_ID", "a")
        ]))
        .is_err());
        assert!(super::trial_sheet(env(&[
            ("CONSULTING_SYNC_TRIAL_SPREADSHEET_ID", "c"),
            ("SPREADSHEET_ID", "a"),
            ("CONSULTING_SPREADSHEET_ID", "c")
        ]))
        .is_err());
        // 比べる相手が 1 つでも未設定なら止める
        assert!(super::trial_sheet(env(&[
            ("CONSULTING_SYNC_TRIAL_SPREADSHEET_ID", "t"),
            ("SPREADSHEET_ID", "a")
        ]))
        .is_err());
        assert_eq!(
            super::trial_sheet(env(&[
                ("CONSULTING_SYNC_TRIAL_SPREADSHEET_ID", "t"),
                ("SPREADSHEET_ID", "a"),
                ("CONSULTING_SPREADSHEET_ID", "c"),
                ("CONSULTING_WRITE_SPREADSHEET_ID", "c"),
                ("SALES_KPI_SYNC_SPREADSHEET_ID", "s")
            ]))
            .as_deref(),
            Ok("t")
        );
    }
}

/// C2 を作って結果を出す (書かない)
async fn run_c2(
    hubspot: &rust_dashboard::hubspot::HubSpotClient,
    c1: &rust_dashboard::consulting_sync::C1Outcome,
    previous: Option<&rust_dashboard::consulting_sync::Previous>,
    since: Option<String>,
    dump: Option<String>,
) {
    use rust_dashboard::consulting_sync::calls;
    let Some(zoom) = rust_dashboard::crm::talk_review::zoom::ZoomClient::from_env() else {
        eprintln!("Zoom の鍵が未設定");
        std::process::exit(2)
    };
    let Some(deals) = c1
        .tables
        .iter()
        .find(|(n, _)| n == "CS_取引")
        .map(|(_, t)| t)
    else {
        eprintln!("C1 の CS_取引 がありません");
        std::process::exit(1)
    };
    let since = match since.and_then(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok()) {
        Some(d) => d,
        None => calls::window_since(previous.and_then(|p| p.tables.get(calls::STATE_TABLE)))
            .unwrap_or_else(|e| {
                eprintln!("前回の続きの日を決められません: {e}");
                std::process::exit(1)
            }),
    };
    match calls::build_c2(hubspot, &zoom, deals, previous, since, chrono::Utc::now()).await {
        Ok(o) => {
            for w in &o.warnings {
                println!("[c2 warn] {w}");
            }
            for (k, v) in &o.stats {
                println!("[c2] {k}: {v}");
            }
            println!(
                "[c2 result] status=ok since={} ready_to_write={} rows={} added={} hubspot_requests={} zoom_requests={} took={}s",
                o.since,
                o.ready_to_write,
                o.table.rows.len(),
                o.added.len(),
                o.hubspot_requests,
                o.zoom_requests,
                o.took_secs
            );
            if let Some(path) = dump {
                std::fs::write(&path, serde_json::to_vec(&o).unwrap_or_default())
                    .unwrap_or_else(|e| eprintln!("{path} に書けません: {e}"));
            }
        }
        Err(e) => {
            println!("[c2 result] status=failed error={e}");
            std::process::exit(1)
        }
    }
}

/// C3 を作って結果を出す (書かない)
async fn run_c3(
    hubspot: &rust_dashboard::hubspot::HubSpotClient,
    c1: &rust_dashboard::consulting_sync::C1Outcome,
    previous: Option<&rust_dashboard::consulting_sync::Previous>,
    since: Option<String>,
    dump: Option<String>,
) {
    use rust_dashboard::consulting_sync::{calls, mail};
    let Some(previous) = previous else {
        eprintln!("--c3 は --previous-from-sheet と一緒に使います");
        std::process::exit(2)
    };
    let Some(zoom) = rust_dashboard::crm::talk_review::zoom::ZoomClient::from_env() else {
        eprintln!("Zoom の鍵が未設定");
        std::process::exit(2)
    };
    let Some(deals) = c1
        .tables
        .iter()
        .find(|(n, _)| n == "CS_取引")
        .map(|(_, t)| t)
    else {
        eprintln!("C1 の CS_取引 がありません");
        std::process::exit(1)
    };
    let since = match since.and_then(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok()) {
        Some(d) => d,
        None => calls::window_since(previous.tables.get(calls::STATE_TABLE)).unwrap_or_else(|e| {
            eprintln!("前回の続きの日を決められません: {e}");
            std::process::exit(1)
        }),
    };
    let internal: Vec<String> = std::env::var("CONSULTING_INTERNAL_DOMAINS")
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    match mail::build_c3(
        hubspot,
        &zoom,
        deals,
        previous,
        since,
        chrono::Utc::now(),
        internal,
        &[],
        None,
        mail::llm::Stops::default(),
    )
    .await
    {
        Ok(o) => {
            for w in &o.warnings {
                println!("[c3 warn] {w}");
            }
            for (k, v) in &o.stats {
                println!("[c3] {k}: {v}");
            }
            for (name, t) in &o.tables {
                println!(
                    "[c3 table] {name}: {} 行 × {} 列",
                    t.rows.len(),
                    t.cols.len()
                );
            }
            for b in &o.write_blockers {
                println!("[c3 blocker] {b}");
            }
            println!(
                "[c3 result] status=ok since={} ready_to_write={} artifacts={} hubspot_requests={} zoom_requests={} took={}s",
                o.since,
                o.ready_to_write,
                o.artifacts.len(),
                o.hubspot_requests,
                o.zoom_requests,
                o.took_secs
            );
            if let Some(path) = dump {
                let v = serde_json::json!({"outcome": o, "tables": o.tables, "changed_signals": o.changed_signals});
                std::fs::write(&path, serde_json::to_vec(&v).unwrap_or_default())
                    .unwrap_or_else(|e| eprintln!("{path} に書けません: {e}"));
            }
        }
        Err(e) => {
            println!("[c3 result] status=failed error={e}");
            std::process::exit(1)
        }
    }
}

/// C4 を作って結果を出す (書かない)
async fn run_c4(
    hubspot: &rust_dashboard::hubspot::HubSpotClient,
    c1: &rust_dashboard::consulting_sync::C1Outcome,
    previous: Option<&rust_dashboard::consulting_sync::Previous>,
    since: Option<String>,
    dump: Option<String>,
) {
    use rust_dashboard::consulting_sync::{calls, mtg};
    let Some(previous) = previous else {
        eprintln!("--c4 は --previous-from-sheet と一緒に使います");
        std::process::exit(2)
    };
    let Some(zoom) = rust_dashboard::crm::talk_review::zoom::ZoomClient::from_env() else {
        eprintln!("Zoom の鍵が未設定");
        std::process::exit(2)
    };
    let Some(deals) = c1
        .tables
        .iter()
        .find(|(n, _)| n == "CS_取引")
        .map(|(_, t)| t)
    else {
        eprintln!("C1 の CS_取引 がありません");
        std::process::exit(1)
    };
    let since = match since.and_then(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok()) {
        Some(d) => d,
        None => calls::window_since(previous.tables.get(calls::STATE_TABLE)).unwrap_or_else(|e| {
            eprintln!("前回の続きの日を決められません: {e}");
            std::process::exit(1)
        }),
    };
    let list = |k: &str| -> Vec<String> {
        std::env::var(k)
            .unwrap_or_default()
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    };
    let depts = list("CONSULTING_ZOOM_DEPTS");
    if depts.is_empty() {
        eprintln!("CONSULTING_ZOOM_DEPTS (録画を読む Zoom の部署) が未設定");
        std::process::exit(2)
    }
    let input = mtg::C4Input {
        deals_table: deals,
        owner_history: &c1.owner_history,
        previous,
        since,
        now: chrono::Utc::now(),
        internal_domains: list("CONSULTING_INTERNAL_DOMAINS")
            .into_iter()
            .map(|d| d.to_lowercase())
            .collect(),
        depts,
        signals_stamp: std::env::var("CONSULTING_LINK_SIGNALS_STAMP").unwrap_or_default(),
        choices_stamp: std::env::var("CONSULTING_DEAL_CHOICE_STAMP").unwrap_or_default(),
        minutes: None,
        link_ai: None,
        mail_stops: rust_dashboard::consulting_sync::mail::llm::Stops::default(),
        mtg_tries: serde_json::Value::Null,
    };
    match mtg::build_c4(hubspot, &zoom, input).await {
        Ok(o) => {
            for w in o.warnings.iter().chain(&o.c3.warnings) {
                println!("[c4 warn] {w}");
            }
            for (k, v) in o.stats.iter().chain(&o.c3.stats) {
                println!("[c4] {k}: {v}");
            }
            for (name, t) in o.tables.iter().chain(&o.c3.tables) {
                println!(
                    "[c4 table] {name}: {} 行 × {} 列",
                    t.rows.len(),
                    t.cols.len()
                );
            }
            for b in &o.write_blockers {
                println!("[c4 blocker] {b}");
            }
            println!(
                "[c4 result] status=ok since={} mtg_since={} ready_to_write={} artifacts={} linked={} waiting={} hubspot_requests={} zoom_requests={} took={}s",
                o.since,
                o.mtg_since,
                o.ready_to_write,
                o.artifacts.len(),
                o.linked.len(),
                o.waiting.len(),
                o.hubspot_requests,
                o.zoom_requests,
                o.took_secs
            );
            if let Some(path) = dump {
                let v = serde_json::json!({
                    "outcome": o,
                    "tables": o.tables,
                    "c3_tables": o.c3.tables,
                    "linked": o.linked,
                    "waiting": o.waiting,
                    "handovers": o.handovers,
                    "recording_links": o.c3.recording_links,
                    "ledger": o.ledger,
                    "artifacts": o.artifacts.to_map(),
                });
                std::fs::write(&path, serde_json::to_vec(&v).unwrap_or_default())
                    .unwrap_or_else(|e| eprintln!("{path} に書けません: {e}"));
            }
        }
        Err(e) => {
            println!("[c4 result] status=failed error={e}");
            std::process::exit(1)
        }
    }
}

/// 書き先のシートから前回の表を読む (読むだけ)。読めなければ止める
async fn previous_from_sheet(
    c2: bool,
    c3: bool,
    c4: bool,
) -> rust_dashboard::consulting_sync::Previous {
    use rust_dashboard::consulting_sync::{Previous, Table, CARRIED_TABLES};
    use rust_dashboard::db::sheets_client::{consulting_write_spreadsheet_id, SheetsClient};
    let Some(id) = consulting_write_spreadsheet_id() else {
        eprintln!("書き先のシートの設定がありません");
        std::process::exit(2)
    };
    let sheets = SheetsClient::from_env_for(id).unwrap_or_else(|e| {
        eprintln!("シートのクライアントを作れません: {e}");
        std::process::exit(2)
    });
    let mut previous = Previous::default();
    use rust_dashboard::consulting_sync::{calls, mail};
    let mut extra: Vec<&str> = Vec::new();
    if c2 {
        extra.extend([calls::TABLE, calls::STATE_TABLE]);
    }
    if c3 || c4 {
        extra.extend([
            calls::STATE_TABLE,
            "CS_MTG",
            mail::TAB_HISTORY,
            mail::TAB_MAIL_DATES,
            mail::TAB_ZOOM,
        ]);
    }
    if c4 {
        use rust_dashboard::consulting_sync::mtg;
        extra.extend([mtg::TAB_WAIT, mtg::TAB_HANDOVER]);
    }
    let extra: Vec<&str> = extra.into_iter().fold(Vec::new(), |mut v, n| {
        if !v.contains(&n) {
            v.push(n);
        }
        v
    });
    for name in CARRIED_TABLES
        .iter()
        .copied()
        .chain([META])
        .chain(extra.iter().copied())
    {
        let (cols, mut rows) = sheets.get_sheet_as_table(name).await.unwrap_or_else(|e| {
            eprintln!("{name} を読めません: {e}");
            std::process::exit(2)
        });
        // 末尾の空のセルは返ってこないので、列の数にそろえる
        for r in rows.iter_mut() {
            r.resize(cols.len().max(r.len()), String::new());
        }
        let t = Table { cols, rows };
        if name == META {
            previous.read_meta(&t);
        } else {
            previous.tables.insert(name.to_string(), t);
        }
    }
    previous
}

/// `{"表": {"cols": [...], "rows": [[...] または {列: 値}]}}` を読む
fn read_previous(v: &serde_json::Value) -> rust_dashboard::consulting_sync::Previous {
    use rust_dashboard::consulting_sync::{Previous, Table, CARRIED_TABLES};
    let mut out = Previous::default();
    for name in CARRIED_TABLES.iter().copied().chain([META]) {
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
        let t = Table { cols, rows };
        if name == META {
            out.read_meta(&t);
        } else {
            out.tables.insert(name.to_string(), t);
        }
    }
    out
}

/// 書かない回の出力 (`--nightly-dump`) から、MTG の内容を読む録画を夜の更新と同じ選び方で並べる (呼ばない・読まない)。
/// Python の選び方と突き合わせるため。録画の番号だけを 1 行ずつ出す
/// `relink` を渡すと、その夜の結び付け (Python の `nouhin_relink.jsonl`) から対象を決める (夜の更新と同じ)。
/// 渡さなければ出力の CS_MTG から決める (前の夜からシートに残る結び付けも入るので、少し多くなる)
fn minutes_targets(dump: &str, since: &str, relink: Option<&str>) {
    use rust_dashboard::consulting_sync::{calls, mtg, state};
    use serde_json::{Map, Value};
    let d = load_dump(dump).unwrap_or_else(|e| {
        eprintln!("{dump} が読めません: {e}");
        std::process::exit(2)
    });
    let table = |n: &str| {
        d.get(n).unwrap_or_else(|| {
            eprintln!("{n} がありません");
            std::process::exit(2)
        })
    };
    let st = state::decode_to_files(table(calls::STATE_TABLE)).unwrap_or_else(|e| {
        eprintln!("CS_日次状態 を読み解けません: {e}");
        std::process::exit(1)
    });
    let rows = |k: &str| -> Vec<Value> {
        st.arts
            .get(k)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    };
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let done: std::collections::HashSet<String> =
        rows("consulting_mtg/consulting_extracted_main.jsonl")
            .iter()
            .map(|r| s(r, "uuid"))
            .collect();
    let ledger = rows("meeting_digest/meetings.jsonl");
    let pdeals = calls::pdeals(table("CS_取引"));
    let linked: Vec<Map<String, Value>> = match relink {
        Some(p) => std::fs::read_to_string(p)
            .unwrap_or_else(|e| {
                eprintln!("{p} が読めません: {e}");
                std::process::exit(2)
            })
            .lines()
            .filter_map(|l| serde_json::from_str::<Map<String, Value>>(l).ok())
            .collect(),
        None => {
            let m = table(mtg::TAB_MTG);
            m.rows
                .iter()
                .map(|r| {
                    m.cols
                        .iter()
                        .zip(r)
                        .map(|(c, v)| (c.clone(), Value::String(v.clone())))
                        .collect()
                })
                .collect()
        }
    };
    let act = mtg::minutes::active_contract_uuids(&pdeals, linked.iter());
    let targets =
        mtg::minutes::select_targets(&ledger, &act, &done, since, mtg::minutes::newest_first());
    eprintln!(
        "[minutes targets] 対象の録画 {} / 読み終えた録画 {} / 読む録画 {}",
        act.len(),
        done.len(),
        targets.len()
    );
    for r in &targets {
        println!("{}", s(r, "uuid"));
    }
}

/// Python が保存した議事 (`consulting_extracted_main.jsonl`) を、手元の文字起こしで Rust に作り直させて比べる
/// (呼ばない・書かない)。見るのは 3 つ: 文字起こし (Zoom の VTT → 本文)・指示の文の長さ・答えを受けた後の処理
fn minutes_replay(saved: &str, ledger: &str, root_from: &str, root_to: &str, out: &str) {
    use rust_dashboard::consulting_sync::mtg::minutes;
    use serde_json::{json, Map, Value};
    let read = |p: &str| {
        std::fs::read_to_string(p).unwrap_or_else(|e| {
            eprintln!("{p} が読めません: {e}");
            std::process::exit(2)
        })
    };
    let rows: Vec<Map<String, Value>> = read(saved)
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let mut by_uuid: std::collections::HashMap<String, Value> = Default::default();
    for l in read(ledger).lines() {
        if let Ok(v) = serde_json::from_str::<Value>(l) {
            if let Some(u) = v.get("uuid").and_then(Value::as_str) {
                by_uuid.insert(u.to_string(), v);
            }
        }
    }
    let here = |p: &str| {
        if root_from.is_empty() {
            p.to_string()
        } else {
            p.replacen(root_from, root_to, 1)
        }
    };
    const META: [&str; 13] = [
        "uuid",
        "start_jst",
        "topic",
        "host_name",
        "model",
        "vtt_chars",
        "prompt_chars",
        "elapsed_sec",
        "extracted_at",
        "_usage",
        "_chunks",
        "provider",
        "_retry",
    ];
    let strip_meta = |m: &mut Map<String, Value>| {
        for k in META {
            m.remove(k);
        }
    };
    let mut n = Map::new();
    let mut add = |k: &str| {
        let v = n.get(k).and_then(Value::as_u64).unwrap_or(0) + 1;
        n.insert(k.into(), json!(v));
    };
    let mut bad: Vec<Value> = Vec::new();
    for r in &rows {
        add("保存された議事");
        let uuid = r
            .get("uuid")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let Some(row) = by_uuid.get(&uuid) else {
            add("台帳に無い");
            continue;
        };
        let path = |k: &str| {
            row.get(k)
                .and_then(Value::as_str)
                .map(here)
                .unwrap_or_default()
        };
        let (tp, rp) = (path("vtt_path"), path("vtt_raw_path"));
        let (Ok(text), Ok(raw)) = (std::fs::read_to_string(&tp), std::fs::read_to_string(&rp))
        else {
            add("文字起こしの控えが手元に無い");
            continue;
        };
        add("比べた");
        // 1. 文字起こし: Rust の vtt_to_text が Python の本文と同じか
        let mine = rust_dashboard::deal_note::zoom::vtt_to_text(&raw);
        if mine == text {
            add("文字起こし_同じ");
        } else if mine.trim() == text.trim() {
            add("文字起こし_前後の空白だけ違う");
        } else {
            add("文字起こし_違う");
            bad.push(json!({"uuid": uuid, "what": "文字起こし"}));
        }
        let utt = minutes::utterances(&text);
        // 2. 指示の文の長さ (その夜の出席者で作ったもの。台帳の出席者が後で変わると違いうる)
        let prompt = minutes::build_prompt(row, &minutes::number_transcript(&utt));
        let pc = prompt.chars().count() as u64;
        match r.get("prompt_chars").and_then(Value::as_u64) {
            Some(x) if x == pc => {
                add("指示の文の長さ_同じ");
                bad.push(
                    json!({"uuid": uuid, "what": "指示の文の長さ_同じ", "saved": x, "rust": pc,
                                "rust_sha256": sha256_hex(prompt.as_bytes())}),
                );
            }
            Some(x) => {
                add("指示の文の長さ_違う");
                bad.push(
                    json!({"uuid": uuid, "what": "指示の文の長さ", "saved": x, "rust": pc,
                                "rust_sha256": sha256_hex(prompt.as_bytes())}),
                );
            }
            None => add("指示の文の長さ_記録なし"),
        }
        // 3. 答えを受けた後の処理: 保存の値から答えを作り直し、resolve を通して保存の値と比べる
        if r.contains_key("_next_mtg_time_dropped") {
            add("後の処理_次回の時刻を外した回は作り直せないので比べない");
            continue;
        }
        let mut answer = r.clone();
        strip_meta(&mut answer);
        answer.remove("_quote_stats");
        answer.remove("_utterances");
        for key in ["kenen", "zenmuki", "shisaku"] {
            if let Some(Value::Array(items)) = answer.get_mut(key) {
                for it in items.iter_mut() {
                    if let Value::Object(m) = it {
                        for k in ["quote", "話者", "話者の側", "番号"] {
                            m.remove(k);
                        }
                        if let Some(w) = m.remove("書き写し") {
                            m.insert("quote".into(), w);
                        }
                    }
                }
            }
        }
        if let Some(Value::Object(k)) = answer.get_mut("keiyaku") {
            if k.contains_key("番号") {
                for x in ["quote", "話者", "話者の側", "番号"] {
                    k.remove(x);
                }
            }
        }
        if let Some(Value::Object(k)) = answer.get_mut("kaiyaku_risk") {
            k.remove("quotes");
        }
        minutes::resolve(&mut answer, &utt, row);
        let mut want = r.clone();
        strip_meta(&mut want);
        if answer == want {
            add("後の処理_同じ");
        } else {
            // 話者の側だけの違いは、台帳の出席者が後で変わったため (その夜の値は残っていない)
            let side_only = {
                fn blank(v: &mut Value) {
                    match v {
                        Value::Object(m) => {
                            m.remove("_quote_stats");
                            if let Some(s) = m.get_mut("話者の側") {
                                *s = Value::Null;
                            }
                            m.values_mut().for_each(blank);
                        }
                        Value::Array(a) => a.iter_mut().for_each(blank),
                        _ => {}
                    }
                }
                let (mut a, mut w) = (Value::Object(answer.clone()), Value::Object(want.clone()));
                blank(&mut a);
                blank(&mut w);
                a == w
            };
            if side_only {
                add("後の処理_話者の側だけ違う");
            } else {
                add("後の処理_違う");
            }
            bad.push(
                json!({"uuid": uuid, "what": if side_only { "話者の側" } else { "後の処理" }}),
            );
        }
    }
    std::fs::write(out, serde_json::to_string(&bad).unwrap_or_default()).ok();
    println!(
        "{}",
        serde_json::to_string_pretty(&Value::Object(n)).unwrap_or_default()
    );
}

/// 録画の種別・会社名・取引の選択の突き合わせ (呼ばない・書かない)。Python の作業フォルダ (`data/` の上) を読み、
/// 3 段の対象と取引の候補を `<out>/rs_targets.tsv` に、`<out>/sample.json` の録画の指示の文の要約値と、
/// 保存の値から作り直した答えの検査の結果を `<out>/rs.jsonl` に出す
fn link_ai_check(root: &str, out: &str) {
    use rust_dashboard::consulting_sync::mtg::link::{s, LDeal};
    use rust_dashboard::consulting_sync::mtg::link_ai as A;
    use serde_json::{json, Map, Value};
    use std::collections::{HashMap, HashSet};
    let d = std::path::Path::new(root).join("data");
    let read = |rel: &str| -> Value {
        std::fs::read_to_string(d.join(rel))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(Value::Null)
    };
    let lz = |f: &str| -> Map<String, Value> {
        read(&format!("consulting_mtg/link_zero/{f}"))
            .as_object()
            .cloned()
            .unwrap_or_default()
    };
    let ledger: Vec<Value> = std::fs::read_to_string(d.join("meeting_digest/meetings.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let baseline: Vec<Value> = read("consulting_dashboard/fill_from_sheet/baseline.json")
        .pointer("/CS_MTG/rows")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let oh = read("consulting_owner/owner_history.json");
    let empty = Map::new();
    let owners = oh
        .get("owners")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let oh_deals = oh.get("deals").and_then(Value::as_object).unwrap_or(&empty);
    let ids: HashSet<String> = oh_deals.values().map(|v| s(v, "consultant_now")).collect();
    let hosts: HashSet<String> = owners
        .iter()
        .filter(|(i, o)| ids.contains(*i) && !s(o, "email").is_empty())
        .map(|(_, o)| s(o, "email").to_lowercase())
        .collect();
    let deals: Vec<LDeal> = read("consulting_dataset/payload.json")
        .get("deals")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|x| {
            let id = s(x, "deal_id");
            let owner = match s(x, "consultant") {
                c if !c.is_empty() => c,
                _ => oh_deals
                    .get(&id)
                    .map(|v| s(v, "consultant_now"))
                    .unwrap_or_default(),
            };
            LDeal::new(
                id,
                s(x, "dealname"),
                s(x, "contract_start_date"),
                s(x, "contract_expiration_date"),
                owner,
            )
        })
        .collect();
    let dids: HashSet<&str> = deals
        .iter()
        .filter(|x| !x.owner.is_empty())
        .map(|x| x.owner.as_str())
        .collect();
    let dhosts: HashMap<String, String> = owners
        .iter()
        .filter(|(i, o)| dids.contains(i.as_str()) && !s(o, "email").is_empty())
        .map(|(i, o)| (s(o, "email").to_lowercase(), i.clone()))
        .collect();
    let failures = read("consulting_dashboard/failures.json");
    let failing = |k: &str| -> HashSet<String> {
        failures
            .get(k)
            .and_then(Value::as_object)
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default()
    };
    let reviews = lz("reviews.json");
    let scope: Vec<String> = read("consulting_mtg/link_zero/nightly_scope.json")
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    let base_all: HashSet<String> = baseline.iter().map(|r| s(r, "録画UUID")).collect();
    let base_linked: HashSet<String> = baseline
        .iter()
        .filter(|r| !s(r, "deal_id").is_empty())
        .map(|r| s(r, "録画UUID"))
        .collect();
    let mut lines_out = Vec::new();
    match A::classify_targets(
        &ledger,
        &reviews,
        &base_all,
        &hosts,
        &scope,
        &failing("classify"),
    ) {
        Ok((_, t)) => lines_out.extend(t.iter().map(|r| format!("classify\t{}", s(r, "uuid")))),
        Err(e) => eprintln!("classify: {e}"),
    }
    let un = A::unlinked_consulting(&ledger, &reviews, &base_linked);
    for r in A::pending_targets(
        &un,
        &lz("link_signals.json"),
        &A::signals_stamp(),
        &failing("identify"),
    ) {
        lines_out.push(format!("identify\t{}", s(r, "uuid")));
    }
    let host_of = |r: &Value| {
        dhosts
            .get(&s(r, "host_email").to_lowercase())
            .cloned()
            .unwrap_or_default()
    };
    let cands = |r: &Value| -> Vec<usize> {
        A::candidates(
            &deals,
            &host_of(r),
            &s(r, "start_jst").chars().take(10).collect::<String>(),
        )
    };
    let ids_of = |v: &[usize]| {
        v.iter()
            .map(|&i| deals[i].id.clone())
            .collect::<Vec<_>>()
            .join(",")
    };
    for r in A::pending_targets(
        &un,
        &lz("deal_choices.json"),
        &A::choose_stamp(),
        &failing("choose"),
    ) {
        lines_out.push(format!(
            "choose\t{}\t{}\t{}",
            s(r, "uuid"),
            host_of(r),
            ids_of(&cands(r))
        ));
    }
    let mut all: Vec<&Value> = un.clone();
    all.sort_by_key(|r| s(r, "uuid"));
    for r in all {
        lines_out.push(format!(
            "cand\t{}\t{}\t{}",
            s(r, "uuid"),
            host_of(r),
            ids_of(&cands(r))
        ));
    }
    let o = std::path::Path::new(out);
    std::fs::write(o.join("rs_targets.tsv"), lines_out.join("\n") + "\n").expect("write");

    // 指示の文と答えの検査
    let Ok(sample) = std::fs::read_to_string(o.join("sample.json")) else {
        eprintln!("sample.json が無いので、対象だけを出しました");
        return;
    };
    let sample: Value = serde_json::from_str(&sample).expect("sample");
    let by: HashMap<String, &Value> = ledger.iter().map(|r| (s(r, "uuid"), r)).collect();
    let text = |u: &str| {
        std::fs::read_to_string(
            o.join("texts")
                .join(format!("{}.txt", sha256_hex(u.as_bytes()))),
        )
        .ok()
    };
    let list = |k: &str| -> Vec<String> {
        sample
            .pointer(&format!("/sample/{k}"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(String::from))
            .collect()
    };
    let dump = |v: &Value| {
        // Python の json.dumps(sort_keys=True, ensure_ascii=False) と同じ形
        rust_dashboard::consulting_sync::pyfmt::py_dumps(&sorted(v))
    };
    fn sorted(v: &Value) -> Value {
        match v {
            Value::Object(m) => {
                let mut k: Vec<&String> = m.keys().collect();
                k.sort();
                Value::Object(k.into_iter().map(|k| (k.clone(), sorted(&m[k]))).collect())
            }
            Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
            v => v.clone(),
        }
    }
    let ai = lz("ai_reviews.json");
    let ch = lz("deal_choices.json");
    let mut rows = Vec::new();
    for u in list("classify") {
        let Some(t) = text(&u) else { continue };
        let v = &ai[&u];
        let (lines, body) = A::numbered(&t);
        let topic = by.get(&u).map(|r| s(r, "topic")).unwrap_or_default();
        let prompt = format!(
            "{}{}",
            A::classify_prompt(&topic, &body),
            A::CLASSIFY_INSTRUCTION
        );
        let raw: Map<String, Value> = [
            "category",
            "reason",
            "evidence_lines",
            "company_hint",
            "office_hint",
        ]
        .iter()
        .map(|k| (k.to_string(), v.get(*k).cloned().unwrap_or(Value::Null)))
        .collect();
        let d = match A::decode_classify(&raw, &lines) {
            Ok(m) => {
                let keep: Map<String, Value> = [
                    "consulting",
                    "category",
                    "reason",
                    "quote",
                    "evidence_lines",
                    "company_hint",
                    "office_hint",
                ]
                .iter()
                .map(|k| (k.to_string(), m[*k].clone()))
                .collect();
                dump(&Value::Object(keep))
            }
            Err(e) => format!("{e:?}"),
        };
        rows.push(json!({"stage": "classify", "uuid": u, "prompt": sha256_hex(prompt.as_bytes()), "decode": d}));
    }
    let py: HashMap<String, Value> = std::fs::read_to_string(o.join("py.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| s(v, "stage") == "identify")
        .map(|v| (s(&v, "uuid"), v))
        .collect();
    for u in list("identify") {
        let Some(t) = text(&u) else { continue };
        let (lines, body) = A::numbered(&t);
        let prompt = format!("{}{}", A::identify_prompt(&body), A::IDENTIFY_INSTRUCTION);
        let raw = py
            .get(&u)
            .and_then(|v| v.get("raw"))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let d = match A::decode_signal(&raw, &lines) {
            Ok(m) => dump(&Value::Object(m)),
            Err(e) => format!("{e:?}"),
        };
        rows.push(json!({"stage": "identify", "uuid": u, "prompt": sha256_hex(prompt.as_bytes()), "decode": d}));
    }
    for u in list("choose") {
        let Some(t) = text(&u) else { continue };
        let v = &ch[&u];
        let Some(r) = by.get(&u) else { continue };
        let ids = cands(r);
        let (lines, body) = A::numbered(&t);
        let mut votes: Vec<String> = v
            .get("votes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|x| x.as_str().unwrap_or("").to_string())
            .collect();
        if let Some(sec) = v.get("second").and_then(Value::as_str) {
            votes.push(sec.to_string());
        }
        let seeds: Vec<String> = (0..A::RUNS)
            .map(|i| format!("{u}:{i}"))
            .chain(std::iter::once(format!("{u}:second")))
            .collect();
        let (mut prompts, mut picks) = (Vec::new(), Vec::new());
        for (seed, vote) in seeds.iter().zip(&votes) {
            let (p, order) = A::choose_prompt(&deals, &ids, &body, seed);
            prompts.push(sha256_hex(
                format!("{p}{}", A::CHOOSE_INSTRUCTION).as_bytes(),
            ));
            let choice = order
                .iter()
                .position(|&i| deals[i].id == *vote)
                .map(|i| i + 1)
                .unwrap_or(0);
            let cited: Vec<usize> = if choice > 0 && seed.ends_with(":0") {
                v.get("quotes")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|q| {
                        lines
                            .iter()
                            .position(|l| Some(l.as_str()) == q.as_str())
                            .map(|i| i + 1)
                    })
                    .collect()
            } else if choice > 0 {
                vec![1]
            } else {
                vec![]
            };
            let raw: Map<String, Value> = [
                ("choice".to_string(), json!(choice)),
                ("lines".to_string(), json!(cited)),
                ("reason".to_string(), json!(s(v, "reason"))),
            ]
            .into_iter()
            .collect();
            picks.push(match A::decode_choice(&raw, &lines, order.len()) {
                Ok((c, q, why)) => json!([
                    if c > 0 {
                        deals[order[c - 1]].id.clone()
                    } else {
                        String::new()
                    },
                    q,
                    why
                ]),
                Err(e) => json!(format!("{e:?}")),
            });
        }
        rows.push(json!({"stage": "choose", "uuid": u, "host": host_of(r),
            "ids": ids.iter().map(|&i| deals[i].id.clone()).collect::<Vec<_>>(),
            "prompts": prompts, "picks": dump(&Value::Array(picks))}));
    }
    let body: String = rows.iter().map(|r| format!("{r}\n")).collect();
    std::fs::write(o.join("rs.jsonl"), body).expect("write");
    eprintln!("[link ai check] {} 件", rows.len());
}

/// 初回MTGの目標の決まりを Python と比べる (呼ばない・書かない)。1 行 1 つの問いを読み、答えを 1 行ずつ出す
fn first_goals_check(file: &str) {
    use rust_dashboard::consulting_sync::mtg::first_goals as G;
    use serde_json::{json, Value};
    let text = std::fs::read_to_string(file).unwrap_or_else(|e| {
        eprintln!("{file} が読めません: {e}");
        std::process::exit(2)
    });
    let mut ledgers: std::collections::HashMap<String, Vec<Value>> = Default::default();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let q: Value = serde_json::from_str(line).expect("json");
        let st = |k: &str| q.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let a = match st("op").as_str() {
            "groups" => {
                let path = st("ledger");
                let rows = ledgers.entry(path.clone()).or_insert_with(|| {
                    std::fs::read_to_string(&path)
                        .unwrap_or_default()
                        .lines()
                        .filter_map(|l| serde_json::from_str(l).ok())
                        .collect()
                });
                let g = G::first_meetings(rows, &st("from"), &st("to"));
                json!(g
                    .iter()
                    .map(|g| g.iter().map(|r| r["uuid"].clone()).collect::<Vec<_>>())
                    .collect::<Vec<_>>())
            }
            "normalize" => {
                let n = G::normalize(q["out"].as_object().expect("out"));
                let mut r = n.clone();
                for k in ["start_jst", "topic", "sources", "extracted_at"] {
                    r.insert(k.into(), q[k].clone());
                }
                json!({"n": n, "status": G::status(&n), "payload": G::draft_payload(&r)})
            }
            "may" => {
                let (ok, note) = G::may_write(&q["props"]);
                json!([
                    ok,
                    note,
                    G::nightly_skip_reason(
                        &q["props"],
                        &st("start"),
                        q["has_now"].as_bool().unwrap_or(false)
                    )
                ])
            }
            "terms" => json!(G::search_terms(&st("company"))),
            "same" => json!(G::same_company(&st("company"), &st("dealname"))),
            "choose" => {
                let deals = q["deals"].as_array().cloned().unwrap_or_default();
                let (d, why) = G::choose_deal(&deals, &st("date"));
                json!([d.map(|d| d["id"].clone()), why])
            }
            "prompt" => json!(sha256_hex(
                G::extract_prompt(&st("talk"), &st("kind"), &st("date")).as_bytes()
            )),
            other => json!(format!("unknown {other}")),
        };
        println!("{}", rust_dashboard::consulting_sync::pyfmt::py_dumps(&a));
    }
}

fn sha256_hex(b: &[u8]) -> String {
    use sha2::Digest;
    format!("{:x}", sha2::Sha256::digest(b))
}

/// 夜の更新の出力から、通話の要約に選ぶ電話を新しい順に出す (呼ばない・書かない)。
/// `have` はシートの `CS_通話要約` にある電話 (1 行 1 つ)。1 行目に数、続けて 電話 ID・取引 (カンマ区切り)
fn call_summary_targets(dump: &str, have: Option<&str>) {
    use rust_dashboard::consulting_sync::{call_summary as cs, calls, state, Table};
    let d = load_dump(dump).unwrap_or_else(|e| {
        eprintln!("{dump} が読めません: {e}");
        std::process::exit(2)
    });
    let table = |n: &str| {
        d.get(n).unwrap_or_else(|| {
            eprintln!("{n} がありません");
            std::process::exit(2)
        })
    };
    let st = state::decode_to_files(table(calls::STATE_TABLE)).unwrap_or_else(|e| {
        eprintln!("CS_日次状態 を読み解けません: {e}");
        std::process::exit(1)
    });
    let ledger = st.arts.get(cs::LEDGER).unwrap_or_default();
    let done = cs::load_done(&ledger);
    let active: std::collections::HashSet<String> = calls::pdeals(table("CS_取引"))
        .into_iter()
        .filter(|p| p.active && !p.is_option())
        .map(|p| p.id)
        .collect();
    let detail = table(calls::TABLE);
    let empty = Table::default();
    let dc = cs::deal_calls(detail, &empty, detail);
    let rows = cs::targets(&dc, &active);
    let todo: Vec<cs::Call> = rows
        .iter()
        .filter(|c| cs::needs_work(c, done.get(&c.call_id)))
        .cloned()
        .collect();
    let have: std::collections::HashSet<String> = have
        .map(|p| std::fs::read_to_string(p).unwrap_or_default())
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    let n_todo = todo.len();
    let sel = cs::select(todo, &have, usize::MAX);
    eprintln!(
        "[call summary targets] 対象 {} / 未済 {} / シートにある電話 {} / 選ぶ {}",
        rows.len(),
        n_todo,
        have.len(),
        sel.len()
    );
    for c in &sel {
        println!("{}\t{}\t{}", c.call_id, c.deal_ids.join(","), c.ts);
    }
}

/// 保存済みの通話の要約の台帳から、要約できた電話と、検査で捨てた電話を `n` 件ずつ選び、文字起こしを Zoom から
/// 読み直して (読むだけ) Rust で作り直す。番号付きの本文・指示の文の長さ・検査で捨てた理由を比べる (AI は呼ばない)。
/// `out` に文字起こし (`<call_id>.json`) と、Rust の結果 (`rust.json`) を置く (実データ。比べたら消す)
async fn call_summary_replay(ledger: &str, out: &str, n: usize) {
    use rust_dashboard::consulting_sync::call_summary as cs;
    use serde_json::{json, Value};
    let Some(zoom) = rust_dashboard::crm::talk_review::zoom::ZoomClient::from_env() else {
        eprintln!("Zoom の鍵が未設定");
        std::process::exit(2)
    };
    let text = std::fs::read_to_string(ledger).unwrap_or_else(|e| {
        eprintln!("{ledger} が読めません: {e}");
        std::process::exit(2)
    });
    let done = cs::load_done(&text);
    let mut ids: Vec<&String> = done.keys().collect();
    ids.sort();
    // 決まった並べ方で混ぜる (呼ぶたびに同じ件)
    ids.sort_by_key(|k| {
        use sha2::Digest;
        format!(
            "{:x}",
            sha2::Sha256::digest(format!("20261225:{k}").as_bytes())
        )
    });
    let pick = |st: &str| -> Vec<&String> {
        ids.iter()
            .copied()
            .filter(|k| {
                let r = &done[*k];
                r.get("status").and_then(Value::as_str) == Some(st)
                    && r.get("recording_id")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty())
                    && (st != "ok" || r.get("attempts").and_then(Value::as_i64) == Some(1))
            })
            .take(n)
            .collect()
    };
    let chosen: Vec<&String> = pick("ok")
        .into_iter()
        .chain(pick("invalid_output"))
        .collect();
    std::fs::create_dir_all(out).ok();
    let mut res = Vec::new();
    let mut tally: std::collections::BTreeMap<String, u64> = Default::default();
    let mut add = |k: &str| *tally.entry(k.to_string()).or_default() += 1;
    for cid in chosen {
        let r = &done[cid];
        let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let call = cs::Call {
            call_id: cid.clone(),
            ts: s("ts"),
            duration: r.get("duration_sec").cloned().unwrap_or(json!(0)),
            recording_id: s("recording_id"),
            direction: s("direction"),
            deal_ids: vec![],
        };
        let tl = match cs::fetch_timeline(&zoom, &call.recording_id).await {
            cs::Fetched::Timeline(t) => t,
            _ => {
                add("文字起こしを読めなかった");
                continue;
            }
        };
        std::fs::write(
            format!("{out}/{cid}.json"),
            serde_json::to_string(&tl).unwrap_or_default(),
        )
        .ok();
        let (utt, numbered, chars) = cs::speakers_and_lines(&tl);
        let prompt = cs::build_prompt(&call, &numbered);
        let mut item = json!({"call_id": cid, "status": s("status"),
            "n_utterances": utt.len(), "chars": chars, "prompt_chars": prompt.chars().count(),
            "numbered_sha256": sha256_hex(numbered.as_bytes()), "prompt_sha256": sha256_hex(prompt.as_bytes())});
        let same = |k: &str, v: u64| r.get(k).and_then(Value::as_u64) == Some(v);
        add(
            if same("n_utterances", utt.len() as u64) && same("chars", chars as u64) {
                "発話数と文字数_保存と同じ"
            } else {
                "発話数と文字数_保存と違う"
            },
        );
        if s("status") == "ok" {
            add(if same("prompt_chars", prompt.chars().count() as u64) {
                "指示の文の長さ_保存と同じ"
            } else {
                "指示の文の長さ_保存と違う"
            });
        }
        if s("status") == "invalid_output" {
            match serde_json::from_str::<Value>(&s("raw")) {
                Ok(Value::Object(raw)) => {
                    let why = cs::validate(&raw, Some(&numbered.to_lowercase()))
                        .err()
                        .unwrap_or_default();
                    item["rust_reason"] = json!(why);
                    add(if why == s("reason") {
                        "捨てた理由_保存と同じ"
                    } else {
                        "捨てた理由_保存と違う"
                    });
                }
                _ => add("捨てた答えが切れていて読めない"),
            }
        }
        res.push(item);
    }
    std::fs::write(
        format!("{out}/rust.json"),
        serde_json::to_string(&res).unwrap_or_default(),
    )
    .ok();
    println!(
        "{}",
        serde_json::to_string_pretty(&tally).unwrap_or_default()
    );
}

/// メールの種類の読みの突き合わせ (呼ばない)。1 行 1 つの JSON:
/// `{"mail": {id, subject, text, ts, direction}}` なら指示の文の SHA-256 を、
/// `{"raw": 答え, "ts": 送信時刻}` なら答えの検査の結果を出す
fn mail_llm_replay(file: &str) {
    use rust_dashboard::consulting_sync::mail::llm;
    use serde_json::{json, Value};
    let text = std::fs::read_to_string(file).unwrap_or_else(|e| {
        eprintln!("{file} が読めません: {e}");
        std::process::exit(2)
    });
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(m) = v.get("mail") {
            let (id, subject, body, ts, dir) = (
                s(m, "id"),
                s(m, "subject"),
                s(m, "text"),
                s(m, "ts"),
                s(m, "direction"),
            );
            let mail = llm::Mail {
                id: &id,
                subject: &subject,
                text: &body,
                ts: &ts,
                direction: &dir,
            };
            let prompt = format!("{}{}", llm::PROMPT, llm::mail_text(&mail));
            println!(
                "{}",
                json!({"id": id, "prompt_sha256": sha256_hex(prompt.as_bytes()),
                                   "hash": llm::body_hash(&subject, &body)})
            );
        } else if let Some(Value::Object(raw)) = v.get("raw") {
            let sent = rust_dashboard::consulting_sync::mail::text::parse_ts(&s(&v, "ts"))
                .map(|t| t.date_naive());
            match llm::check(raw, sent) {
                Ok(o) => println!("{}", json!({"ok": o})),
                Err(e) => println!("{}", json!({"err": e})),
            }
        }
    }
}

/// `--ai-trial`: 入力の件だけを、段ごとに上限つきで MiniMax に渡す (書き込みはしない)
async fn ai_trial(file: &str, out: &str, caps: &str) {
    use rust_dashboard::consulting_sync::ai::{AskFail, MiniMax};
    use rust_dashboard::consulting_sync::call_summary as cs;
    use rust_dashboard::consulting_sync::mail::llm;
    use rust_dashboard::consulting_sync::mtg::link::{s, LDeal};
    use rust_dashboard::consulting_sync::mtg::{ledger, link_ai as A, minutes};
    use serde_json::{json, Value};
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter("rust_dashboard::consulting_sync=info")
        .try_init();
    let items: Vec<Value> = std::fs::read_to_string(file)
        .unwrap_or_else(|e| {
            eprintln!("{file} が読めません: {e}");
            std::process::exit(2)
        })
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let cap_of = |stage: &str| -> u64 {
        caps.split(',')
            .filter_map(|kv| kv.split_once('='))
            .find(|(k, _)| k.trim() == stage)
            .and_then(|(_, v)| v.trim().parse().ok())
            .unwrap_or(4)
    };
    let Some(zoom) = rust_dashboard::crm::talk_review::zoom::ZoomClient::from_env() else {
        eprintln!("Zoom の鍵が未設定");
        std::process::exit(2)
    };
    let z = ledger::Z {
        zoom: &zoom,
        requests: std::sync::atomic::AtomicU32::new(0),
    };
    let texts = A::Texts::new(&z);
    std::fs::create_dir_all(out).unwrap_or_else(|e| {
        eprintln!("{out} を作れません: {e}");
        std::process::exit(1)
    });
    let p = std::path::Path::new(out).join("out.jsonl");
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&p)
        .unwrap_or_else(|e| {
            eprintln!("{} を開けません: {e}", p.display());
            std::process::exit(1)
        });
    // 段の名前を指定すれば、その段だけ回す (時間を分けて回すため)
    let only: Vec<String> = std::env::var("AI_TRIAL_STAGES")
        .unwrap_or_default()
        .split(',')
        .map(|x| x.trim().to_string())
        .filter(|x| !x.is_empty())
        .collect();
    let mut used: Vec<(String, u64)> = Vec::new();
    let fail = |e: AskFail| json!({"ask_fail": format!("{e:?}")});
    for stage in ["minutes", "calls", "mail", "classify", "identify", "choose"] {
        let todo: Vec<&Value> = items
            .iter()
            .filter(|v| v.get("stage").and_then(Value::as_str) == Some(stage))
            .collect();
        if todo.is_empty() || (!only.is_empty() && !only.iter().any(|o| o == stage)) {
            continue;
        }
        let Some(mm) = MiniMax::from_env(cap_of(stage)) else {
            eprintln!("MINIMAX_API_KEY が未設定");
            std::process::exit(2)
        };
        if let Some(why) = mm.reason_to_stop().await {
            println!("[ai trial] {stage} を始めません: {why}");
            break;
        }
        let before = mm.weekly_remaining_percent().await;
        for it in todo {
            if mm.exhausted() {
                break;
            }
            let id = it
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let work = async {
                match stage {
                    "minutes" => {
                        let row = it.get("row").cloned().unwrap_or(Value::Null);
                        let cfg = minutes::MinutesConfig {
                            limit: 1,
                            workers: 1,
                            stop_at: None,
                            hard_stop: None,
                            capture: true,
                        };
                        let mo = minutes::run(&z, &mm, vec![row], &cfg).await;
                        // 文字起こしと検査の前の答えは、照らし合わせ用に別のファイルへ (実データ。--trial-out の外に出さない)
                        let cp = std::path::Path::new(out).join("capture.jsonl");
                        if let Ok(mut f) = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(&cp)
                        {
                            use std::io::Write;
                            for c in &mo.capture {
                                let _ = writeln!(
                                    f,
                                    "{}",
                                    json!({"uuid": c.uuid, "transcript": c.transcript, "raw": c.raw})
                                );
                            }
                        }
                        json!({
                            "results": mo.results,
                            "failures": mo.failures,
                            "skipped": mo.skipped,
                            "stopped": mo.stopped,
                        })
                    }
                    "calls" => {
                        let c = it.get("call").cloned().unwrap_or(Value::Null);
                        let call = cs::Call {
                            call_id: s(&c, "call_id"),
                            ts: s(&c, "ts"),
                            duration: c.get("duration_sec").cloned().unwrap_or(json!(0)),
                            recording_id: s(&c, "recording_id"),
                            direction: s(&c, "direction"),
                            deal_ids: vec![],
                        };
                        let (rec, _) = cs::summarize_one(&call, None, &zoom, &mm).await;
                        Value::Object(rec)
                    }
                    "mail" => {
                        let m = it.get("mail").cloned().unwrap_or(Value::Null);
                        let (mid, sub, text, ts, dir) = (
                            s(&m, "id"),
                            s(&m, "subject"),
                            s(&m, "text"),
                            s(&m, "ts"),
                            s(&m, "direction"),
                        );
                        let mail = llm::Mail {
                            id: &mid,
                            subject: &sub,
                            text: &text,
                            ts: &ts,
                            direction: &dir,
                        };
                        llm::read_mail(&mm, &mail)
                            .await
                            .map(Value::Object)
                            .unwrap_or(Value::Null)
                    }
                    "classify" | "identify" => {
                        let row = it.get("row").cloned().unwrap_or(Value::Null);
                        let r = if stage == "classify" {
                            A::classify_one(&mm, &texts, &row).await
                        } else {
                            A::identify_one(&mm, &texts, &row).await
                        };
                        r.map(Value::Object).unwrap_or_else(fail)
                    }
                    _ => {
                        let row = it.get("row").cloned().unwrap_or(Value::Null);
                        let deals: Vec<LDeal> = it
                            .get("deals")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .map(|d| {
                                LDeal::new(
                                    s(d, "id"),
                                    s(d, "name"),
                                    s(d, "start"),
                                    s(d, "end"),
                                    s(d, "owner"),
                                )
                            })
                            .collect();
                        A::choose_one(&mm, &texts, &row, &s(it, "host"), &deals)
                            .await
                            .map(Value::Object)
                            .unwrap_or_else(fail)
                    }
                }
            };
            tokio::pin!(work);
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(30));
            tick.tick().await;
            let got: Value = loop {
                tokio::select! {
                    v = &mut work => break v,
                    _ = tick.tick() => eprintln!(
                        "[ai trial] {stage} 呼び出し {} 回目まで {:?}",
                        mm.calls.load(std::sync::atomic::Ordering::Relaxed),
                        mm.stats.lock().map(|v| v.clone()).unwrap_or_default()
                    ),
                }
            };
            use std::io::Write;
            let line = json!({"stage": stage, "id": id, "model": mm.model, "got": got}).to_string();
            if let Err(e) = writeln!(file, "{line}") {
                eprintln!("{} に書けません: {e}", p.display());
                std::process::exit(1)
            }
        }
        let after = mm.weekly_remaining_percent().await;
        let n = mm.calls.load(std::sync::atomic::Ordering::Relaxed);
        let stats = mm.stats.lock().map(|v| v.clone()).unwrap_or_default();
        println!("[ai trial] {stage}: 呼び出し {n} 回 {stats:?} / 週の残り {before:?} → {after:?}");
        used.push((stage.to_string(), n));
    }
    let total: u64 = used.iter().map(|(_, n)| n).sum();
    println!("[ai trial] 合計の呼び出し {total} 回 → {}", p.display());
}

/// `--state-files`: `CS_日次状態` の中身のうち、指定したファイルだけを出す (シートは読むだけ)
async fn state_files(dir: &str, names: &str) {
    use rust_dashboard::consulting_sync::{calls, state, writer};
    use writer::SheetApi;
    let Some(id) = rust_dashboard::db::sheets_client::consulting_write_spreadsheet_id() else {
        eprintln!("シートの設定がありません");
        std::process::exit(2)
    };
    let Some(sa) = rust_dashboard::handlers::portal_test::google::GoogleSa::from_env() else {
        eprintln!("GOOGLE_SA_KEY_B64 が読めません");
        std::process::exit(2)
    };
    let api = writer::GoogleSheets::new(sa, id);
    let v = api.read(calls::STATE_TABLE).await.unwrap_or_else(|e| {
        eprintln!("CS_日次状態 を読めません: {e}");
        std::process::exit(1)
    });
    let (t, _) = writer::to_table(&v);
    let st = state::decode_to_files(&t).unwrap_or_else(|e| {
        eprintln!("CS_日次状態 を読み解けません: {e}");
        std::process::exit(1)
    });
    for name in names.split(',').map(str::trim).filter(|n| !n.is_empty()) {
        let Some(body) = st.arts.get(name) else {
            println!("[state files] {name}: ありません");
            continue;
        };
        let p = std::path::Path::new(dir).join(name);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        if let Err(e) = std::fs::write(&p, body.as_bytes()) {
            eprintln!("{} を書けません: {e}", p.display());
            std::process::exit(1)
        }
        println!("[state files] {name}: {} バイト", body.len());
    }
}
