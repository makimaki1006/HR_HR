//! 架電の点の効き目を確かめる道具 (作る順番 5-2)。**読むだけ**。何も書かない。
//!
//! 過去の発信を「学習に使う期間」と「確かめる期間」に分け、確かめる期間の各 (日, 人) で
//! いまの並び (実際にかけた時刻の順) の上位と、点の高い順の上位の接触率を比べる。
//! 点は学習の期間の表だけから作る (確かめる期間の発信は表に入れない)。
//!
//! ```sh
//! # 偽のデータ (JSON の配列) で動かす
//! cargo run --bin call_rank_eval -- --records ./dials.json
//! # 本物のデータで動かす (環境変数はアプリと同じ。値はどこにも出さない)
//! cargo run --bin call_rank_eval -- --live
//! ```
//!
//! 1 行の形: `{"owner":"o1","at":"2026-10-05T01:00:00Z","deal":"123","industry":"物流","contacted":true}`
//! `--records` では、判定が済んでいない日 (最後の日から `CALL_RANK_SETTLE_DAYS` 日以内。既定 2 日) の
//! 発信を確かめから外す (`--live` は読み取りの側で同じ日を外している)。
//!
//! 終了コード: 0 = 比べられた / 1 = 実行中の失敗 / 2 = 引数か設定が足りない。
//! 出力は合計だけ (社内の数字や社名は出さない)。

use std::path::PathBuf;

use rust_dashboard::crm::call_rank::{self, EvalConfig, ObservedJson, RankConfig};

#[derive(Debug)]
struct Args {
    records: Option<PathBuf>,
    live: bool,
    cfg: RankConfig,
    eval: EvalConfig,
}

fn parse_u64(name: &str, text: &str) -> Result<u64, String> {
    text.parse::<u64>()
        .map_err(|_| format!("{name} には 0 以上の数字が要ります"))
}

fn parse_i64(name: &str, text: &str) -> Result<i64, String> {
    text.parse::<i64>()
        .map_err(|_| format!("{name} には数字が要ります"))
}

fn parse_f64(name: &str, text: &str) -> Result<f64, String> {
    let v = text
        .parse::<f64>()
        .map_err(|_| format!("{name} には数字が要ります"))?;
    if v.is_finite() {
        Ok(v)
    } else {
        Err(format!("{name} には有限の数字が要ります"))
    }
}

/// 引数を読む。`--records <ファイル>` か `--live` のどちらかが要る
fn parse(args: &[String]) -> Result<Args, String> {
    let mut records: Option<PathBuf> = None;
    let mut live = false;
    let mut cfg = RankConfig::from_env();
    let mut eval = EvalConfig::default();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let value = args
            .get(i + 1)
            .map(String::as_str)
            .filter(|v| !v.is_empty() && !v.starts_with("--"));
        let need = |name: &str| -> Result<String, String> {
            value
                .map(str::to_string)
                .ok_or_else(|| format!("{name} には値が要ります"))
        };
        match arg {
            "--records" => {
                records = Some(PathBuf::from(need("--records")?));
                i += 2;
            }
            "--live" => {
                live = true;
                i += 1;
            }
            "--eval-days" => {
                eval.eval_days = parse_i64("--eval-days", &need("--eval-days")?)?.max(1);
                i += 2;
            }
            "--top-k" => {
                eval.top_k = parse_u64("--top-k", &need("--top-k")?)? as usize;
                if eval.top_k == 0 {
                    return Err("--top-k は 1 以上にしてください".to_string());
                }
                i += 2;
            }
            "--min-calls" => {
                eval.min_calls = parse_u64("--min-calls", &need("--min-calls")?)? as usize;
                if eval.min_calls == 0 {
                    return Err("--min-calls は 1 以上にしてください".to_string());
                }
                i += 2;
            }
            "--min-count" => {
                cfg.min_count = parse_u64("--min-count", &need("--min-count")?)?.max(1) as u32;
                i += 2;
            }
            "--prior-weight" => {
                cfg.prior_weight = parse_f64("--prior-weight", &need("--prior-weight")?)?.max(0.0);
                i += 2;
            }
            "--slot-hours" => {
                cfg.slot_hours =
                    parse_u64("--slot-hours", &need("--slot-hours")?)?.clamp(1, 12) as u32;
                i += 2;
            }
            "--lookback-days" => {
                cfg.lookback_days =
                    parse_i64("--lookback-days", &need("--lookback-days")?)?.clamp(1, 366);
                i += 2;
            }
            other => return Err(format!("使わない引数です: {other}")),
        }
    }
    if records.is_none() && !live {
        return Err("--records <ファイル> か --live のどちらかが要ります".to_string());
    }
    Ok(Args {
        records,
        live,
        cfg,
        eval,
    })
}

fn pct(t: call_rank::Tally) -> String {
    if t.dials == 0 {
        "—".to_string()
    } else {
        format!("{:.1}%", t.rate() * 100.0)
    }
}

#[tokio::main]
async fn main() {
    let args = match parse(&std::env::args().skip(1).collect::<Vec<_>>()) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("引数: {e}");
            std::process::exit(2);
        }
    };
    let observed = if let Some(path) = args.records.as_ref() {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("読めなかった: {e}");
                std::process::exit(1);
            }
        };
        let rows: Vec<ObservedJson> = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("JSON が読めなかった: {e}");
                std::process::exit(1);
            }
        };
        let mut out = Vec::with_capacity(rows.len());
        for (i, r) in rows.into_iter().enumerate() {
            match r.into_observed() {
                Ok(o) => out.push(o),
                Err(e) => {
                    eprintln!("{} 行目: {e}", i + 1);
                    std::process::exit(1);
                }
            }
        }
        // 本番と同じ決まり: 判定が済んでいない日 (最後の日から settle_days 日以内) は確かめに入れない
        let before = out.len();
        let out = call_rank::drop_unsettled(out, args.cfg.settle_days);
        if out.len() < before {
            println!(
                "判定が済んでいない {} 日ぶんの発信 {} 本を確かめから外した",
                args.cfg.settle_days,
                before - out.len()
            );
        }
        out
    } else if args.live {
        match load_live(&args.cfg).await {
            Ok(v) => v,
            Err(e) => {
                eprintln!("読めなかった: {e}");
                std::process::exit(1);
            }
        }
    } else {
        eprintln!("--records <ファイル> か --live のどちらかが要ります");
        std::process::exit(2);
    };
    let Some(r) = call_rank::evaluate(&observed, &args.cfg, &args.eval) else {
        eprintln!("発信が 1 本も無いため比べられませんでした");
        std::process::exit(1);
    };
    println!("学習に使った期間: {} 〜 {}", r.train_from, r.train_to);
    println!("確かめた期間:     {} 〜 {}", r.eval_from, r.eval_to);
    println!(
        "学習の発信: {} 本 (接触 {} 本・{}) / 枠 {}・業種 {}",
        r.train_overall.dials,
        r.train_overall.contacts,
        pct(r.train_overall),
        r.cells,
        r.industries
    );
    println!(
        "確かめた発信: {} 本 / 比べた組 (日×人): {}",
        r.eval_dials, r.groups
    );
    println!(
        "いまの並びの上位 {} 本: 接触 {} / {} 本 ({})",
        args.eval.top_k,
        r.baseline.contacts,
        r.baseline.dials,
        pct(r.baseline)
    );
    println!(
        "点の並びの上位 {} 本:   接触 {} / {} 本 ({})",
        args.eval.top_k,
        r.scored.contacts,
        r.scored.dials,
        pct(r.scored)
    );
    println!(
        "差 (点の並び − いまの並び): {:+.1} ポイント",
        r.lift_points()
    );
    println!(
        "設定: 最低件数 {}・寄せる強さ {}・時間帯の枠 {} 時間",
        args.cfg.min_count, args.cfg.prior_weight, args.cfg.slot_hours
    );
}

/// 本物のデータを読む (環境変数はアプリと同じ。値は画面に出さない)
async fn load_live(cfg: &RankConfig) -> Result<Vec<call_rank::Observed>, String> {
    let token = std::env::var("HUBSPOT_CRM_ACCESS_TOKEN")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var("HUBSPOT_ACCESS_TOKEN")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .ok_or("HUBSPOT_ACCESS_TOKEN が未設定")?;
    let client = rust_dashboard::hubspot::HubSpotClient::for_production(
        token,
        rust_dashboard::hubspot::ClientOptions::default(),
    )
    .map_err(|e| format!("HubSpot に接続できない: {}", e.error_kind()))?;
    let url = std::env::var("AUDIT_TURSO_URL").map_err(|_| "AUDIT_TURSO_URL が未設定")?;
    let turso_token =
        std::env::var("AUDIT_TURSO_TOKEN").map_err(|_| "AUDIT_TURSO_TOKEN が未設定")?;
    let turso = tokio::task::spawn_blocking(move || {
        rust_dashboard::db::turso_http::TursoDb::new(&url, &turso_token)
    })
    .await
    .map_err(|e| format!("join: {e}"))??;
    let audit = rust_dashboard::audit::AuditDb::new(
        turso,
        std::env::var("AUDIT_IP_SALT").unwrap_or_default(),
    );
    call_rank::load_observed(&client, &audit, cfg, chrono::Utc::now()).await
}
