//! CLI の中身（テストから呼べる形）。
//!
//! 現在時刻はここでは取らない（`src/bin/rikurozi_ops.rs` の入口が `--now` か `Utc::now()` を決める）。

use anyhow::Result;
use std::io::Write;
use std::path::PathBuf;

use super::{db, readonly, time};

/// `--db` を省略したときの DB の場所。
const DEFAULT_DB_PATH: &str = "data/rikurozi_ops/mock.db";
/// `--db` を省略したときに見る環境変数。
const ENV_DB_PATH: &str = "RIKUROZI_OPS_DB_PATH";

const USAGE: &str = "\
使い方: rikurozi_ops <サブコマンド> [--db PATH]
  init-db [--db PATH]      未適用のマイグレーションを当てる
  load-sample [--db PATH]  架空のサンプルを入れる（マイグレーションも当てる）
  query [--db PATH] SQL    読み取り専用の SQL を 1 文だけ流す
--db を省略したときは環境変数 RIKUROZI_OPS_DB_PATH、無ければ data/rikurozi_ops/mock.db";

/// サブコマンド以降（プログラム名を含まない）を受け取り、終了コードを返す。
pub fn run(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(subcommand) = args.first() else {
        return usage(err);
    };
    match subcommand.as_str() {
        "init-db" => init_db(&args[1..], now, out, err),
        "load-sample" => load_sample(&args[1..], now, err),
        "query" => query(&args[1..], out, err),
        _ => {
            // 入力されたサブコマンド名（入力の本文）は出さない。
            let _ = writeln!(err, "知らないサブコマンドです");
            usage(err)
        }
    }
}

fn init_db(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some((db_arg, positional)) = parse_args(args) else {
        return usage(err);
    };
    if !positional.is_empty() {
        return usage(err);
    }
    let path = db_path(db_arg);

    let result = (|| -> Result<Vec<String>> {
        // ファイルを開く前に時刻の形を検査する（形が違えば、空の DB ファイルも親ディレクトリも残さない）。
        time::parse_utc(now)?;
        let mut conn = db::open(&path)?;
        db::migrate(&mut conn, now)
    })();

    match result {
        Ok(versions) => {
            if versions.is_empty() {
                let _ = writeln!(out, "適用するマイグレーションはありません");
            } else {
                for version in versions {
                    let _ = writeln!(out, "{version}");
                }
            }
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

fn load_sample(args: &[String], now: &str, err: &mut dyn Write) -> i32 {
    let Some((db_arg, positional)) = parse_args(args) else {
        return usage(err);
    };
    if !positional.is_empty() {
        return usage(err);
    }
    let path = db_path(db_arg);

    let result = (|| -> Result<()> {
        // ファイルを開く前に時刻の形を検査する（形が違えば、空の DB ファイルも親ディレクトリも残さない）。
        time::parse_utc(now)?;
        let mut conn = db::open(&path)?;
        db::migrate(&mut conn, now)?;
        db::load_sample(&mut conn)
    })();

    match result {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

fn query(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some((db_arg, positional)) = parse_args(args) else {
        return usage(err);
    };
    if positional.len() != 1 {
        return usage(err);
    }
    let path = db_path(db_arg);

    let result = run_query(&path, &positional[0]);

    match result {
        Ok(rows) => {
            for row in rows {
                let _ = writeln!(out, "{}", row.join("|"));
            }
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// 読み取り専用の SQL を流す。失敗したら、設定の不備を調べる。
///
/// ビューは設定 `funnel.rule_version` が壊れていると読んだ時点でエラーになるので、
/// そのときは `check_settings` の理由に置き換える（設定を見る SQL はそのまま通せる）。
fn run_query(path: &std::path::Path, sql: &str) -> Result<Vec<Vec<String>>> {
    match readonly::query_readonly(path, sql) {
        Ok(rows) => Ok(rows),
        Err(e) => match readonly::check_settings(path) {
            Err(settings_error) => Err(settings_error),
            Ok(()) => Err(e),
        },
    }
}

/// `--db PATH` と位置引数を読む。`--db` の値が足りないときは `None`。
fn parse_args(args: &[String]) -> Option<(Option<String>, Vec<String>)> {
    let mut db = None;
    let mut positional = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--db" {
            db = Some(args.get(i + 1)?.clone());
            i += 2;
        } else {
            positional.push(args[i].clone());
            i += 1;
        }
    }
    Some((db, positional))
}

/// DB の場所を決める（`--db` → 環境変数 → 既定）。
fn db_path(explicit: Option<String>) -> PathBuf {
    match explicit {
        Some(path) => PathBuf::from(path),
        None => match std::env::var(ENV_DB_PATH) {
            Ok(path) if !path.is_empty() => PathBuf::from(path),
            _ => PathBuf::from(DEFAULT_DB_PATH),
        },
    }
}

/// 使い方を `err` に出して、終了コード 2 を返す。
fn usage(err: &mut dyn Write) -> i32 {
    let _ = writeln!(err, "{USAGE}");
    2
}
