//! リクロジ FS・CS データ基盤の CLI（モック版）。
//!
//! 中身は `rikurozi_ops::cli::run`。ここは `--now` を決めるだけ（現在時刻を取るのはここだけ）。
//!
//! ```sh
//! cargo run --bin rikurozi_ops -- [--now YYYY-MM-DDTHH:MM:SSZ] <サブコマンド> ...
//! ```

use rust_dashboard::rikurozi_ops::cli;
use std::io::Write;

fn main() {
    let mut now: Option<String> = None;
    let mut rest: Vec<String> = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--now" {
            match args.next() {
                Some(value) => now = Some(value),
                None => {
                    eprintln!("--now の値がありません（YYYY-MM-DDTHH:MM:SSZ で指定してください）");
                    std::process::exit(2);
                }
            }
        } else {
            rest.push(arg);
        }
    }
    let now = now.unwrap_or_else(|| chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string());

    let stdout = std::io::stdout();
    let stderr = std::io::stderr();
    let mut out = stdout.lock();
    let mut err = stderr.lock();
    let code = cli::run(&rest, &now, &mut out, &mut err);
    let _ = out.flush();
    let _ = err.flush();
    std::process::exit(code);
}
