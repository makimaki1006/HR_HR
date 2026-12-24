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
//! `CONSULTING_WRITE_SPREADSHEET_ID`・`SALES_KPI_SYNC_SPREADSHEET_ID` のどれかと同じとき、`SPREADSHEET_ID` が
//! 未設定 (比べられない) のときは書かずに止める。メモリは Linux でだけ測れる (Mac では出ない)。
//!
//! `--minutes-trial 録画の一覧.txt --minutes-out フォルダ`: MTG の内容の読み取り (C6) を、一覧の録画だけで試す。
//! 録画の台帳と読み終えた録画は、書き先のシートの `CS_日次状態` から読む (読むだけ)。MiniMax の呼び出しは
//! 20 回まで (失敗した試行も数える)。渡した文・文字起こし・受け取った JSON・読んだ結果を、フォルダに 1 件ずつ出す
//! (実データなので、リポジトリの外に置き、確かめたら消す)。シート・HubSpot には書かない。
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
        run_nightly(&hubspot, value("--nightly-dump"), trial).await;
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
        // 手元の道具では AI を呼ばない (MTG の内容は前の夜のまま)
        ai: false,
        mtg_limit: 0,
        mtg_workers: 1,
    };
    let api = writer::GoogleSheets::new(sa, id);
    let started = std::time::Instant::now();
    match nightly::build(&cfg, &api, hubspot, &zoom, chrono::Utc::now(), None).await {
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
                let (r, secs, peak) = nightly::measure_write(writer::commit(
                    &api,
                    &b.plan,
                    chrono::Utc::now(),
                    Some(deadline),
                ))
                .await;
                let peak = peak.map_or("測れません (Linux 以外)".to_string(), |p| {
                    format!("{} MB", p >> 20)
                });
                match r {
                    Ok(r) => println!(
                        "[trial write] status=ok tables={} peak_cells={} write_secs={secs} peak_mem={peak}",
                        r.written.len(),
                        r.peak_cells
                    ),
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
    let targets = mtg::minutes::select_targets(&ledger, &act, &done, "");
    let already = want.iter().filter(|u| done.contains(*u)).count();
    println!(
        "[minutes trial] 一覧 {} 件 / 台帳にある未読 {} 件 / 読み終えていたので外した {} 件",
        want.len(),
        targets.len(),
        already
    );
    let before = mm.weekly_remaining_percent().await;
    // 試しは、1 週間の枠の残りが読めて、下限以上のときだけ始める
    if !before.is_some_and(|p| p >= mm.min_weekly_pct()) {
        println!(
            "[minutes trial] 始めません: 1 週間の枠の残り {before:?} % (下限 {} %)",
            mm.min_weekly_pct()
        );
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
    if get("SPREADSHEET_ID").is_none() {
        return Err("SPREADSHEET_ID が未設定で、本番のシートと比べられません".into());
    }
    for k in [
        "SPREADSHEET_ID",
        "CONSULTING_SPREADSHEET_ID",
        "CONSULTING_WRITE_SPREADSHEET_ID",
        "SALES_KPI_SYNC_SPREADSHEET_ID",
    ] {
        if get(k).as_deref() == Some(id.as_str()) {
            return Err(format!(
                "写しの ID が {k} と同じ (本番のシートには書きません)"
            ));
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
        assert_eq!(
            super::trial_sheet(env(&[
                ("CONSULTING_SYNC_TRIAL_SPREADSHEET_ID", "t"),
                ("SPREADSHEET_ID", "a")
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
