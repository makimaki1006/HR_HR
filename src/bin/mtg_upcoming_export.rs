//! コンサル MTG の予定（取引 ID と日付）だけをファイルに書き出す（人のログインなし。1 回ずつ実行する）。
//!
//! ```sh
//! cargo run --release --bin mtg_upcoming_export -- --out <ファイル> [--days N]
//! ```
//!
//! `--days` は 1〜14（既定 14）。中身は `handlers::job_copy_live::mtg_export` で、ここは引数と終了コードだけ。
//! 終了コード: 0 = 書けた / 1 = 実行中の失敗 / 2 = 引数か設定が足りない。
//! `[result]` の zoom / minutes / mail は、その出どころを含む upcoming の件数（ファイルの `counts.from_*` は取引の件数なので数え方が違う）。
//! 設定の名前: HUBSPOT_ACCESS_TOKEN・ZOOM_ACCOUNT_ID・ZOOM_CLIENT_ID・ZOOM_CLIENT_SECRET・
//! GOOGLE_SA_KEY_B64・SPREADSHEET_ID（値はどこにも出さない）。
use rust_dashboard::handlers::job_copy_live::mtg_export::{self, DAYS_DEFAULT, DAYS_MAX, DAYS_MIN};
use std::path::PathBuf;

#[derive(Debug)]
struct Args {
    out: PathBuf,
    days: u32,
}

/// 引数を読む。`--out <ファイル>` は要る。`--days N` は 1〜14（既定 14）。
/// 同じ印が 2 度あるときは最初の 1 つを使う。
fn parse(args: &[String]) -> Result<Args, String> {
    let mut out: Option<PathBuf> = None;
    let mut days: Option<u32> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        // 値は `--` で始まらないものだけ（次の印を値と取り違えない）。
        let value = args
            .get(i + 1)
            .map(String::as_str)
            .filter(|v| !v.is_empty() && !v.starts_with("--"));
        match arg {
            "--out" => {
                let Some(v) = value else {
                    return Err("--out には出力先のファイル名が要ります".to_string());
                };
                if out.is_none() {
                    out = Some(PathBuf::from(v));
                }
                i += 2;
            }
            "--days" => {
                let Some(v) = value else {
                    return Err(format!(
                        "--days には {DAYS_MIN}〜{DAYS_MAX} の数字が要ります"
                    ));
                };
                let n = parse_days(v)?;
                if days.is_none() {
                    days = Some(n);
                }
                i += 2;
            }
            other => return Err(format!("使わない引数です: {other}")),
        }
    }
    let Some(out) = out else {
        return Err("--out <ファイル> が要ります".to_string());
    };
    Ok(Args {
        out,
        days: days.unwrap_or(DAYS_DEFAULT),
    })
}

fn parse_days(text: &str) -> Result<u32, String> {
    let message = || format!("--days は {DAYS_MIN}〜{DAYS_MAX} の数字です（既定 {DAYS_DEFAULT}）");
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(message());
    }
    match text.parse::<u32>() {
        Ok(n) if (DAYS_MIN..=DAYS_MAX).contains(&n) => Ok(n),
        _ => Err(message()),
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Args { out, days } = match parse(&args) {
        Ok(parsed) => parsed,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    match mtg_export::run(&out, days).await {
        Ok(s) => println!(
            "[result] status=ok cards={} upcoming={} zoom={} minutes={} mail={} unlinked_zoom={} notes={}",
            s.cards, s.upcoming, s.zoom, s.minutes, s.mail, s.unlinked_zoom, s.notes
        ),
        Err(e) => {
            eprintln!("{}", e.message());
            std::process::exit(e.code());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn 既定は14日() {
        let a = parse(&args(&["--out", "x.json"])).expect("読める");
        assert_eq!(a.out, PathBuf::from("x.json"));
        assert_eq!(a.days, 14);
        // 順番が逆でも同じ。
        let a = parse(&args(&["--days", "7", "--out", "x.json"])).expect("読める");
        assert_eq!((a.out, a.days), (PathBuf::from("x.json"), 7));
    }

    #[test]
    fn 日数は1から14まで読める() {
        for n in [1, 2, 7, 13, 14] {
            let a = parse(&args(&["--out", "x", "--days", &n.to_string()])).expect("読める");
            assert_eq!(a.days, n);
        }
    }

    #[test]
    fn 範囲の外と数字でない値は止める() {
        for bad in ["0", "15", "100", "abc", "1.5", "-1", "+7", " 7", "７", ""] {
            let err = parse(&args(&["--out", "x", "--days", bad])).expect_err("止める");
            assert!(!err.is_empty());
        }
        // 値が無い。
        assert!(parse(&args(&["--out", "x", "--days"])).is_err());
        assert!(parse(&args(&["--out", "x", "--days", "--out", "y"])).is_err());
    }

    #[test]
    fn outが無ければ止める() {
        assert!(parse(&args(&[])).is_err());
        assert!(parse(&args(&["--days", "7"])).is_err());
        assert!(parse(&args(&["--out"])).is_err());
        assert!(parse(&args(&["--out", ""])).is_err());
    }

    #[test]
    fn 使わない引数は止める() {
        assert!(parse(&args(&["--out", "x", "--day", "7"])).is_err());
        assert!(parse(&args(&["--out", "x", "extra"])).is_err());
    }
}
