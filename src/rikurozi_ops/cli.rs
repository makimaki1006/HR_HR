//! CLI の中身（テストから呼べる形）。
//!
//! 現在時刻はここでは取らない（`src/bin/rikurozi_ops.rs` の入口が `--now` か `Utc::now()` を決める）。

use anyhow::Result;
use std::io::Write;
use std::path::PathBuf;

use super::{batches, call_match, cs, db, derive, ingest, readonly, time};

/// `--db` を省略したときの DB の場所。
const DEFAULT_DB_PATH: &str = "data/rikurozi_ops/mock.db";
/// `--db` を省略したときに見る環境変数。
const ENV_DB_PATH: &str = "RIKUROZI_OPS_DB_PATH";

const USAGE: &str = "\
使い方: rikurozi_ops <サブコマンド> [--db PATH]
  init-db [--db PATH]      未適用のマイグレーションを当てる
  load-sample [--db PATH]  架空のサンプルを入れる（マイグレーションも当てる）
  query [--db PATH] SQL    読み取り専用の SQL を 1 文だけ流す
  ingest [--db PATH] --file PATH  JSONL ファイルを raw → core に取り込む
  reprocess [--db PATH]    参照待ちの版を反映し直す
  derive-events [--db PATH] [--rule-version N]  ステージの記録から出来事を作る
  match-calls [--db PATH]  Zoom Phone の架電と HubSpot の通話を照合する
  detect-batches [--db PATH]  取引担当の付け替えの履歴から配布の回を作る
  cs-sync [--db PATH]      成約の出来事から CS の案件を作る
  cs-classify [--db PATH]  CS の案件を自動で分類する
  cs-classify [--db PATH] --engagement N --axis A --value V --member M  人が分類する
  cs-status [--db PATH] --as-of D  割り振りの状態を見る日の時点で出す
  cs-suggest [--db PATH] --as-of D  未割り振りの案件に担当の候補を出す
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
        "ingest" => ingest(&args[1..], now, out, err),
        "reprocess" => reprocess(&args[1..], now, out, err),
        "derive-events" => derive_events(&args[1..], now, out, err),
        "match-calls" => match_calls(&args[1..], now, out, err),
        "detect-batches" => detect_batches(&args[1..], now, out, err),
        "cs-sync" => cs_sync(&args[1..], now, out, err),
        "cs-classify" => cs_classify(&args[1..], now, out, err),
        "cs-status" => cs_status(&args[1..], now, out, err),
        "cs-suggest" => cs_suggest(&args[1..], now, out, err),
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

/// `ingest [--db PATH] --file PATH`: マイグレーションを当ててから、JSONL ファイルを取り込む。
///
/// errors や rejected があっても終了コード 0（取り込み自体は終わっている）。ファイルが開けないときは 1。
fn ingest(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some((db_arg, file)) = parse_file_args(args) else {
        return usage(err);
    };
    let path = db_path(db_arg);

    let result = (|| -> Result<ingest::IngestSummary> {
        // ファイルを開く前に時刻の形を検査する（形が違えば、空の DB ファイルも親ディレクトリも残さない）。
        time::parse_utc(now)?;
        let mut conn = db::open(&path)?;
        db::migrate(&mut conn, now)?;
        ingest::ingest_file(&mut conn, std::path::Path::new(&file), now)
    })();

    match result {
        Ok(summary) => {
            let _ = writeln!(
                out,
                "run={} lines={} applied={} rejected={} pending_ref={} stale={} errors={}",
                summary.run_id,
                summary.lines_total,
                summary.applied,
                summary.rejected,
                summary.pending_ref,
                summary.stale,
                summary.errors
            );
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `reprocess [--db PATH]`: 参照待ちの版を反映し直す。
fn reprocess(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some((db_arg, positional)) = parse_args(args) else {
        return usage(err);
    };
    if !positional.is_empty() {
        return usage(err);
    }
    let path = db_path(db_arg);

    let result = (|| -> Result<usize> {
        // ファイルを開く前に時刻の形を検査する（形が違えば、空の DB ファイルも親ディレクトリも残さない）。
        time::parse_utc(now)?;
        let mut conn = db::open(&path)?;
        db::migrate(&mut conn, now)?;
        ingest::reprocess(&mut conn, now)
    })();

    match result {
        Ok(applied) => {
            let _ = writeln!(out, "applied={applied}");
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `derive-events [--db PATH] [--rule-version N]`: ステージの記録から出来事を作る。
///
/// `--rule-version` を省略したときは `ops_settings` の `funnel.rule_version` の版で作る。
/// 出力は `event_type=件数` を event_type の名前の順に 1 行ずつ。
fn derive_events(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some((db_arg, rule_version)) = parse_version_args(args) else {
        return usage(err);
    };
    let path = db_path(db_arg);

    let result = (|| -> Result<derive::DeriveSummary> {
        // ファイルを開く前に時刻の形を検査する（形が違えば、空の DB ファイルも親ディレクトリも残さない）。
        time::parse_utc(now)?;
        let mut conn = db::open(&path)?;
        db::migrate(&mut conn, now)?;
        let version = match rule_version {
            Some(version) => version,
            None => derive::rule_version_setting(&conn)?,
        };
        derive::derive_funnel_events(&mut conn, version)
    })();

    match result {
        Ok(summary) => {
            for (event_type, count) in &summary.by_event_type {
                let _ = writeln!(out, "{event_type}={count}");
            }
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `match-calls [--db PATH]`: Zoom Phone の架電と HubSpot の通話を照合する。
fn match_calls(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some((db_arg, positional)) = parse_args(args) else {
        return usage(err);
    };
    if !positional.is_empty() {
        return usage(err);
    }
    let path = db_path(db_arg);

    let result = (|| -> Result<call_match::MatchSummary> {
        // ファイルを開く前に時刻の形を検査する（形が違えば、空の DB ファイルも親ディレクトリも残さない）。
        time::parse_utc(now)?;
        let mut conn = db::open(&path)?;
        db::migrate(&mut conn, now)?;
        call_match::match_calls(&mut conn, now)
    })();

    match result {
        Ok(summary) => {
            let _ = writeln!(
                out,
                "matched={} ambiguous={}",
                summary.matched, summary.ambiguous
            );
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `detect-batches [--db PATH]`: 取引担当の付け替えの履歴から配布の回を作る。
///
/// ほかの書き込むサブコマンドと同じく、開いたあと `migrate` を当ててから流す。
fn detect_batches(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some((db_arg, positional)) = parse_args(args) else {
        return usage(err);
    };
    if !positional.is_empty() {
        return usage(err);
    }
    let path = db_path(db_arg);

    let result = (|| -> Result<batches::DetectSummary> {
        // ファイルを開く前に時刻の形を検査する（形が違えば、空の DB ファイルも親ディレクトリも残さない）。
        time::parse_utc(now)?;
        let mut conn = db::open(&path)?;
        db::migrate(&mut conn, now)?;
        batches::detect_batches(&mut conn)
    })();

    match result {
        Ok(summary) => {
            let _ = writeln!(
                out,
                "created={} skipped_groups={}",
                summary.created, summary.skipped_groups
            );
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `cs-sync [--db PATH]`: 成約の出来事から CS の案件を作る。出力は `created=件数`。
fn cs_sync(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some((db_arg, positional)) = parse_args(args) else {
        return usage(err);
    };
    if !positional.is_empty() {
        return usage(err);
    }
    let path = db_path(db_arg);

    let result = (|| -> Result<usize> {
        // ファイルを開く前に時刻の形を検査する（形が違えば、空の DB ファイルも親ディレクトリも残さない）。
        time::parse_utc(now)?;
        let mut conn = db::open(&path)?;
        db::migrate(&mut conn, now)?;
        cs::sync_engagements(&mut conn)
    })();

    match result {
        Ok(created) => {
            let _ = writeln!(out, "created={created}");
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `cs-classify [--db PATH]`: 自動の分類。出力は `written=件数`。
///
/// `--engagement N --axis A --value V --member M` があれば人の分類（`written=1`）。
/// 人の分類のエラーは終了コード 1。
fn cs_classify(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some((db_arg, manual)) = parse_classify_args(args) else {
        return usage(err);
    };
    let path = db_path(db_arg);

    let result = (|| -> Result<usize> {
        // ファイルを開く前に時刻の形を検査する（形が違えば、空の DB ファイルも親ディレクトリも残さない）。
        time::parse_utc(now)?;
        let mut conn = db::open(&path)?;
        db::migrate(&mut conn, now)?;
        match manual {
            Some(manual) => {
                cs::classify_manual(
                    &mut conn,
                    manual.engagement_id,
                    &manual.axis,
                    &manual.value,
                    &manual.member_id,
                    now,
                )?;
                Ok(1)
            }
            None => cs::classify_auto(&mut conn, now),
        }
    })();

    match result {
        Ok(written) => {
            let _ = writeln!(out, "written={written}");
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `cs-status [--db PATH] --as-of D`: 割り振りの状態を見る日の時点で出す。
///
/// 出力は `engagement_id|state|consultant_member_id|first_assigned_date|days_to_first_assign` を
/// `engagement_id` の順に 1 行ずつ（NULL は空）。
fn cs_status(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some((db_arg, as_of)) = parse_as_of_args(args) else {
        return usage(err);
    };
    let path = db_path(db_arg);

    let result = (|| -> Result<Vec<cs::AssignmentStatusRow>> {
        // ファイルを開く前に時刻と見る日の形を検査する（形が違えば、空の DB ファイルも親ディレクトリも残さない）。
        time::parse_utc(now)?;
        cs::check_as_of(&as_of)?;
        let mut conn = db::open(&path)?;
        db::migrate(&mut conn, now)?;
        cs::assignment_status(&conn, &as_of)
    })();

    match result {
        Ok(rows) => {
            for row in rows {
                let _ = writeln!(
                    out,
                    "{}|{}|{}|{}|{}",
                    row.engagement_id,
                    row.state.as_str(),
                    row.consultant_member_id.as_deref().unwrap_or(""),
                    row.first_assigned_date.as_deref().unwrap_or(""),
                    row.days_to_first_assign
                        .map(|days| days.to_string())
                        .unwrap_or_default()
                );
            }
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `cs-suggest [--db PATH] --as-of D`: 未割り振りの案件に担当の候補を出す。
///
/// 出力は `engagements=件数`、続けて `engagement_id|rank|member_id|score|open_load|reason_code` を
/// 案件・順位の順に 1 行ずつ（今回の `now` の分だけ）。
fn cs_suggest(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some((db_arg, as_of)) = parse_as_of_args(args) else {
        return usage(err);
    };
    let path = db_path(db_arg);

    let result = (|| -> Result<(usize, Vec<cs::SuggestionRow>)> {
        // ファイルを開く前に時刻と見る日の形を検査する（形が違えば、空の DB ファイルも親ディレクトリも残さない）。
        time::parse_utc(now)?;
        cs::check_as_of(&as_of)?;
        let mut conn = db::open(&path)?;
        db::migrate(&mut conn, now)?;
        let engagements = cs::suggest_assignments(&mut conn, &as_of, now)?;
        let rows = cs::suggestions_at(&conn, now)?;
        Ok((engagements, rows))
    })();

    match result {
        Ok((engagements, rows)) => {
            let _ = writeln!(out, "engagements={engagements}");
            for row in rows {
                let _ = writeln!(
                    out,
                    "{}|{}|{}|{}|{}|{}",
                    row.engagement_id,
                    row.rank,
                    row.member_id,
                    row.score,
                    row.open_load,
                    row.reason_code
                );
            }
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// 人の分類の 4 項目。
struct ManualClassification {
    engagement_id: i64,
    axis: String,
    value: String,
    member_id: String,
}

/// `--db PATH` と、人の分類の 4 項目（`--engagement N --axis A --value V --member M`）を読む。
///
/// 4 項目が 1 つも無ければ自動の分類（`None`）。4 項目の一部だけ・値が無い・`--engagement` が整数でない・
/// 位置引数があるときは `None`。
fn parse_classify_args(args: &[String]) -> Option<(Option<String>, Option<ManualClassification>)> {
    let mut db = None;
    let mut engagement = None;
    let mut axis = None;
    let mut value = None;
    let mut member = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--db" => {
                db = Some(args.get(i + 1)?.clone());
                i += 2;
            }
            "--engagement" => {
                engagement = Some(args.get(i + 1)?.parse::<i64>().ok()?);
                i += 2;
            }
            "--axis" => {
                axis = Some(args.get(i + 1)?.clone());
                i += 2;
            }
            "--value" => {
                value = Some(args.get(i + 1)?.clone());
                i += 2;
            }
            "--member" => {
                member = Some(args.get(i + 1)?.clone());
                i += 2;
            }
            _ => return None,
        }
    }
    let manual = match (engagement, axis, value, member) {
        (None, None, None, None) => None,
        (Some(engagement_id), Some(axis), Some(value), Some(member_id)) => {
            Some(ManualClassification {
                engagement_id,
                axis,
                value,
                member_id,
            })
        }
        _ => return None,
    };
    Some((db, manual))
}

/// `--db PATH` と `--as-of D` を読む。`--as-of` が無い・値が無い・位置引数があるときは `None`。
fn parse_as_of_args(args: &[String]) -> Option<(Option<String>, String)> {
    let mut db = None;
    let mut as_of = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--db" => {
                db = Some(args.get(i + 1)?.clone());
                i += 2;
            }
            "--as-of" => {
                as_of = Some(args.get(i + 1)?.clone());
                i += 2;
            }
            _ => return None,
        }
    }
    Some((db, as_of?))
}

/// `--db PATH` と `--rule-version N` を読む。
/// `--rule-version` の値が整数でない・値が無い・位置引数があるときは `None`。
fn parse_version_args(args: &[String]) -> Option<(Option<String>, Option<i64>)> {
    let mut db = None;
    let mut version = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--db" => {
                db = Some(args.get(i + 1)?.clone());
                i += 2;
            }
            "--rule-version" => {
                version = Some(args.get(i + 1)?.parse::<i64>().ok()?);
                i += 2;
            }
            _ => return None,
        }
    }
    Some((db, version))
}

/// `--db PATH` と `--file PATH` を読む。`--file` が無い・値が無い・位置引数があるときは `None`。
fn parse_file_args(args: &[String]) -> Option<(Option<String>, String)> {
    let mut db = None;
    let mut file = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--db" => {
                db = Some(args.get(i + 1)?.clone());
                i += 2;
            }
            "--file" => {
                file = Some(args.get(i + 1)?.clone());
                i += 2;
            }
            _ => return None,
        }
    }
    Some((db, file?))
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
