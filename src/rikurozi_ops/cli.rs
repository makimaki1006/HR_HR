//! CLI の中身（テストから呼べる形）。
//!
//! 現在時刻はここでは取らない（`src/bin/rikurozi_ops.rs` の入口が `--now` か `Utc::now()` を決める）。

use anyhow::{anyhow, bail, Result};
use rusqlite::Connection;
use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;

use super::{
    batches, call_match, calls_check_export, check, consumption, cs, cs_meetings, cs_steps, daily,
    db, derive, ingest, night, org, readonly, report, summary_export, time, views_export,
};

/// `--db` を省略したときの DB の場所。
const DEFAULT_DB_PATH: &str = "data/rikurozi_ops/mock.db";
/// `--db` を省略したときに見る環境変数。
pub(crate) const ENV_DB_PATH: &str = "RIKUROZI_OPS_DB_PATH";
/// `ops-check` の `--min-calls` を省略したときの値。
pub(crate) const DEFAULT_MIN_CALLS: i64 = 20;
/// `org-provisional` の `--from` を省略したときの値（過去の取引の担当も入るように）。
pub(crate) const DEFAULT_PROVISIONAL_FROM: &str = "2020-01-01";

/// RL02 の架空のサンプル（`src/rikurozi_ops/fixtures/sample_rl02.sql`）。
const SAMPLE_RL02_SQL: &str = include_str!("fixtures/sample_rl02.sql");

/// RL02 のサブコマンドの詳しい使い方（引数が違うときにこちらを出す）。
const USAGE_RL02: &str = "\
使い方: rikurozi_ops <サブコマンド> [--db PATH]
  load-sample-rl02 [--db PATH]                      RL02 の架空のサンプルを足す（先に load-sample が必要）
  report [--db PATH] --from D --to D [--member ID | --unit ID]   期間の合計（metric=値）
  consumption [--db PATH] --batch N --as-of D       配布の回の消化（scope|scope_id|deals_total|deals_called|deals_contact_only）";

const USAGE: &str = "\
使い方: rikurozi_ops <サブコマンド> [--db PATH]
  init-db [--db PATH]      未適用のマイグレーションを当てる
  load-sample [--db PATH]  架空のサンプルを入れる（マイグレーションも当てる）
  query [--db PATH] SQL    読み取り専用の SQL を 1 文だけ流す
  ingest [--db PATH] --file PATH  JSONL ファイルを raw → core に取り込む
  zoom-export --in DIR --out FILE  受け渡しの Zoom Phone の通話ログを JSONL に変換する（--db は取らない）
  hubspot-export --in DIR --out FILE  受け渡しの HubSpot のファイルを JSONL に変換する（--db は取らない）
  reprocess [--db PATH]    参照待ちの版を反映し直す
  derive-events [--db PATH] [--rule-version N]  ステージの記録から出来事を作る
  stage-map-version [--db PATH] --base N --new M --file CSV [--activate]  決まりの表の新しい版を作る
  match-calls [--db PATH]  Zoom Phone の架電と HubSpot の通話を照合する
  detect-batches [--db PATH]  取引担当の付け替えの履歴から配布の回を作る
  cs-sync [--db PATH]      成約の出来事から CS の案件を作る
  cs-classify [--db PATH]  CS の案件を自動で分類する
  cs-classify [--db PATH] --engagement N --axis A --value V --member M  人が分類する
  cs-status [--db PATH] --as-of D  割り振りの状態を見る日の時点で出す
  cs-suggest [--db PATH] --as-of D  未割り振りの案件に担当の候補を出す
  cs-meetings-sync [--db PATH]  納品管理のステージの記録から MTG を作る
  cs-meeting-add [--db PATH] --engagement N --kind K [--seq N] --scheduled-at T --key K  MTG の予定を足す
  cs-meeting-held [--db PATH] --meeting N --held-at T --member M  人が MTG を実施したと付ける
  cs-prep [--db PATH] --engagement N [--meeting N] --kind K --status S --external-kind K [--external-ref R] --member M  準備を作る・更新する
  cs-minutes-save [--db PATH] --meeting N --summary S --decisions D --risks R --by B  議事の下書きを書く
  cs-minutes-confirm [--db PATH] --meeting N --member M  議事を確定する
  cs-followup-add [--db PATH] --meeting N --party P --title T [--detail D] [--due D] --key K  宿題を作る
  cs-followup-set [--db PATH] --task N --to issued|done|cancelled  宿題の状態を変える
  cs-followups [--db PATH] --as-of D  未完了の宿題を期限の早い順に出す
  org-import [--db PATH] --dir DIR  組織の対応表・月の目標を CSV から取り込む
  org-provisional --owners FILE [--zoom-users FILE] [--from YYYY-MM-DD] --out-dir DIR  担当者の一覧から仮の 1 チームの対応表を作る（--db は取らない）
  resolve-members [--db PATH]  取り込み済みのデータの人を対応表に合わせて付け直す
  calendar-fill [--db PATH] --from YYYY-MM --to YYYY-MM [--holidays FILE]  暦（営業日）を入れる
  load-sample-rl02 [--db PATH]  RL02 の架空のサンプルを足す（先に load-sample が必要）
  report [--db PATH] --from D --to D [--member ID | --unit ID]  期間の合計（metric=値）
  consumption [--db PATH] --batch N --as-of D       配布の回の消化（scope|scope_id|deals_total|deals_called|deals_contact_only）
  cs-steps [--db PATH] --as-of D [--engagement N] [--open]  CS の業務の段階（チェック表と期限）を見る日の時点で出す
  cs-step-set [--db PATH] --engagement N --step K [--scope-ref R] --to done|skipped|todo --member M [--evidence-kind K] [--evidence-ref R]  段階に済み・対象外を付ける
  ops-check [--db PATH] --from YYYY-MM-DD --to YYYY-MM-DD --out-dir DIR [--stages FILE] [--min-calls N]  取り込んだデータを点検する（欠けと食い違いの件数と一覧）
  export-summary [--db PATH] --month YYYY-MM --as-of YYYY-MM-DD --out-dir DIR  月の予実・配布の回・CS の割り振りを CSV に書き出す
  export-views [--db PATH] --in-dir DIR --as-of YYYY-MM-DD --out-dir DIR  書き出した CSV を見る人（メンバー・ユニット・全体）ごとに分ける
  export-stale [--db PATH] --as-of YYYY-MM-DD --out-dir DIR  ステータスの更新漏れの候補を CSV に書き出す
  run-daily [--db PATH] [--hubspot DIR] [--zoom DIR] --work-dir DIR [--org-dir DIR | --org-provisional] [--holidays FILE] [--stages FILE] [--allow-gap]  毎日の受け渡しを決まった順に取り込み、期間を台帳に残す
  export-calls-check [--db PATH] --month YYYY-MM --as-of YYYY-MM-DD --out-dir DIR  架電数の照合（Zoom と HubSpot の差）を人・ユニット・部署ごとに CSV に書き出す
  export-pace [--db PATH] --month YYYY-MM --as-of YYYY-MM-DD --out-dir DIR  予実の遅れの印と、メンバーが自分の数と比べる値（名前なし）を CSV に書き出す
  export-quality [--db PATH] --month YYYY-MM --as-of YYYY-MM-DD --out-dir DIR  アポとヨミの質の内訳（ヨミの区分・アポのランク）を人・ユニット・部署ごとに CSV に書き出す
  export-cs [--db PATH] --as-of YYYY-MM-DD --out-dir DIR  CS の流れ（案件の一覧と、まだ済んでいない段階）を CSV に書き出す
  benchmark-departments [--db PATH] --file CSV  比べる値に使う部署分けの表（source,external_id,department）を丸ごと入れ替える
  load-sample-rl07 [--db PATH]  RL07 の架空の録画・案内を足す（先に load-sample が必要）
  link-recordings [--db PATH]  録画の区切りを取引に結び付ける（人が決めたものは変えない）
  link-set [--db PATH] --segment N (--deal N | --internal) --member M  人が区切りの結び付けを決める
  export-links [--db PATH] --month YYYY-MM --out-dir DIR  録画と取引の結び付けの結果を CSV に書き出す（管理用）
  meetings-import [--db PATH] [--recordings DIR] [--invitations DIR]  録画と会議の案内の受け渡しを取り込む（結び付けは link-recordings）
  export-watch [--db PATH] --as-of YYYY-MM-DD --out-dir DIR [--run-status FILE]  業務の決まりの見張り（R1〜R26 の 19 個）を CSV に書き出す
  feedback-import [--db PATH] --file CSV [--allow-empty]  ユニット長の FB の記録（day,target_member_id,issue,next_action）を丸ごと入れ替える（0 件のファイルは --allow-empty のときだけ）
  night-check --paste-config PATH  夜の機械で毎朝の回を始めてよいか確かめる（貼る先が写しのシートだけであること。DB は開かない。設定は環境変数 RIKUROZI_OPS_DB_PATH・RIKUROZI_OPS_SHEET_COPY・RIKUROZI_OPS_SHEET_REAL・RIKUROZI_OPS_SHEET_ID_MIN_LEN・RIKUROZI_OPS_ALLOW_REAL_SHEET）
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
        "zoom-export" => zoom_export(&args[1..], out, err),
        "hubspot-export" => hubspot_export(&args[1..], out, err),
        "reprocess" => reprocess(&args[1..], now, out, err),
        "derive-events" => derive_events(&args[1..], now, out, err),
        "stage-map-version" => stage_map_version(&args[1..], now, out, err),
        "match-calls" => match_calls(&args[1..], now, out, err),
        "detect-batches" => detect_batches(&args[1..], now, out, err),
        "cs-sync" => cs_sync(&args[1..], now, out, err),
        "cs-classify" => cs_classify(&args[1..], now, out, err),
        "cs-status" => cs_status(&args[1..], now, out, err),
        "cs-suggest" => cs_suggest(&args[1..], now, out, err),
        "cs-meetings-sync" => cs_meetings_sync(&args[1..], now, out, err),
        "cs-meeting-add" => cs_meeting_add(&args[1..], now, out, err),
        "cs-meeting-held" => cs_meeting_held(&args[1..], now, out, err),
        "cs-prep" => cs_prep(&args[1..], now, out, err),
        "cs-minutes-save" => cs_minutes_save(&args[1..], now, out, err),
        "cs-minutes-confirm" => cs_minutes_confirm(&args[1..], now, out, err),
        "cs-followup-add" => cs_followup_add(&args[1..], now, out, err),
        "cs-followup-set" => cs_followup_set(&args[1..], now, out, err),
        "cs-followups" => cs_followups(&args[1..], now, out, err),
        "org-import" => org_import(&args[1..], now, out, err),
        "org-provisional" => org_provisional(&args[1..], out, err),
        "resolve-members" => resolve_members(&args[1..], now, out, err),
        "calendar-fill" => calendar_fill(&args[1..], now, out, err),
        "load-sample-rl02" => load_sample_rl02_command(&args[1..], now, err),
        "report" => report_command(&args[1..], out, err),
        "consumption" => consumption_command(&args[1..], out, err),
        "cs-steps" => cs_steps(&args[1..], now, out, err),
        "cs-step-set" => cs_step_set(&args[1..], now, out, err),
        "ops-check" => ops_check(&args[1..], out, err),
        "export-summary" => export_summary_command(&args[1..], out, err),
        "export-views" => export_views_command(&args[1..], out, err),
        "export-stale" => export_stale_command(&args[1..], out, err),
        "run-daily" => run_daily_command(&args[1..], now, out, err),
        "export-calls-check" => export_calls_check_command(&args[1..], out, err),
        "export-pace" => export_pace_command(&args[1..], out, err),
        "export-quality" => export_quality_command(&args[1..], out, err),
        "export-cs" => export_cs_command(&args[1..], out, err),
        "benchmark-departments" => benchmark_departments_command(&args[1..], now, out, err),
        "load-sample-rl07" => load_sample_rl07_command(&args[1..], now, err),
        "link-recordings" => link_recordings_command(&args[1..], now, out, err),
        "link-set" => link_set_command(&args[1..], now, out, err),
        "export-links" => export_links_command(&args[1..], out, err),
        "meetings-import" => meetings_import_command(&args[1..], now, out, err),
        "export-watch" => export_watch_command(&args[1..], out, err),
        "feedback-import" => feedback_import_command(&args[1..], now, out, err),
        "night-check" => night_check(&args[1..], out, err),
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

/// `zoom-export --in DIR --out FILE`: 受け渡しの Zoom Phone の通話ログを、RL03 の `ingest` に渡せる JSONL にする。
///
/// - `--db` は取らない（DB を使わない）。
/// - `FILE` が既にあればエラー（上書きしない）。
/// - 出力は `calls=N duplicates=N skipped_calls=N` の 1 行。
/// - 途中で失敗したら `FILE` を作らない（全部変換できてから書く）。
fn zoom_export(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some((in_dir, out_file)) = parse_in_out_args(args) else {
        return usage(err);
    };

    let result = (|| -> Result<super::zoom_export::ZoomExportSummary> {
        let out_path = std::path::Path::new(&out_file);
        if out_path.exists() {
            anyhow::bail!("出力先のファイルが既にあります（上書きしません）");
        }

        // 出力先を作る前に、全部変換する（途中で失敗したら、出力先のファイルも親ディレクトリも残さない）。
        let mut buffer: Vec<u8> = Vec::new();
        let summary = super::zoom_export::export_dir(std::path::Path::new(&in_dir), &mut buffer)?;

        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|_| anyhow::anyhow!("出力先の親ディレクトリを作成できません"))?;
            }
        }
        // `create_new` で、既にあるファイルを上書きしないことを確実にする。
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(out_path)
            .map_err(|_| anyhow::anyhow!("出力先のファイルを作成できません"))?;
        file.write_all(&buffer)
            .map_err(|_| anyhow::anyhow!("出力先のファイルに書けません"))?;
        file.flush()
            .map_err(|_| anyhow::anyhow!("出力先のファイルに書けません"))?;
        Ok(summary)
    })();

    match result {
        Ok(summary) => {
            let _ = writeln!(out, "{summary}");
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `hubspot-export --in DIR --out FILE`: 受け渡しの HubSpot のファイルを、RL03 の `ingest` に渡せる JSONL にする。
///
/// - `--db` は取らない（DB を使わない）。
/// - `FILE` が既にあればエラー（上書きしない）。
/// - 出力は `ExportSummary` の 1 行。
/// - 行は 1 つずつ `FILE` に書く（数十万件の取引・通話でも、行を全部メモリに持たない）。
///   途中で失敗したら、書きかけた `FILE` を消して残さない。
fn hubspot_export(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some((in_dir, out_file)) = parse_in_out_args(args) else {
        return usage(err);
    };

    let result = (|| -> Result<super::hubspot_export::ExportSummary> {
        let out_path = std::path::Path::new(&out_file);
        if out_path.exists() {
            anyhow::bail!("出力先のファイルが既にあります（上書きしません）");
        }

        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|_| anyhow::anyhow!("出力先の親ディレクトリを作成できません"))?;
            }
        }
        // `create_new` で、既にあるファイルを上書きしないことを確実にする。
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(out_path)
            .map_err(|_| anyhow::anyhow!("出力先のファイルを作成できません"))?;

        // すべてのファイルを読んでから 1 行目を書くのは変換の側（`export_dir`）。
        // ここは、途中で失敗したときに書きかけたファイルを消すだけ。
        let summary =
            match super::hubspot_export::export_dir(std::path::Path::new(&in_dir), &mut file) {
                Ok(summary) => summary,
                Err(e) => {
                    drop(file);
                    let _ = std::fs::remove_file(out_path);
                    return Err(e);
                }
            };
        if file.flush().is_err() {
            drop(file);
            let _ = std::fs::remove_file(out_path);
            anyhow::bail!("出力先のファイルに書けません");
        }
        Ok(summary)
    })();

    match result {
        Ok(summary) => {
            let _ = writeln!(out, "{summary}");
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
        batches::detect_batches_at(&mut conn, now)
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

/// `cs-meetings-sync [--db PATH]`: 納品管理のステージの記録から MTG を作る。
///
/// 出力は `created=件数 filled=件数`。同じ契約の回に継続 MTG が 2 件以上残った回があれば、
/// 末尾に ` renewal_duplicates=回の数` を足す（RL42。0 のときは出さない）。
fn cs_meetings_sync(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some((db_arg, positional)) = parse_args(args) else {
        return usage(err);
    };
    if !positional.is_empty() {
        return usage(err);
    }
    let path = db_path(db_arg);

    let result = (|| -> Result<(cs_meetings::SyncMeetingsSummary, usize)> {
        let mut conn = open_migrated(&path, now)?;
        let summary = cs_meetings::sync_meetings(&mut conn)?;
        let duplicates = cs_meetings::renewal_duplicates(&conn)?;
        Ok((summary, duplicates))
    })();

    match result {
        Ok((summary, duplicates)) => {
            let _ = writeln!(
                out,
                "created={} filled={}{}",
                summary.created,
                summary.filled,
                cs_meetings::duplicates_suffix(duplicates)
            );
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `cs-meeting-add [--db PATH] --engagement N --kind K [--seq N] --scheduled-at T --key K`:
/// 人が MTG の予定を足す。出力は `cs_meeting_id=N`。
fn cs_meeting_add(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(options) = parse_options(
        args,
        &["--engagement", "--kind", "--seq", "--scheduled-at", "--key"],
    ) else {
        return usage(err);
    };
    let path = db_path(options.db.clone());
    let Some(engagement_id) = options.int("--engagement") else {
        return usage(err);
    };
    let Some(kind) = options.text("--kind") else {
        return usage(err);
    };
    let Some(seq) = options.optional_int("--seq") else {
        return usage(err);
    };
    let Some(scheduled_at) = options.text("--scheduled-at") else {
        return usage(err);
    };
    let Some(source_key) = options.text("--key") else {
        return usage(err);
    };

    let result = (|| -> Result<i64> {
        let mut conn = open_migrated(&path, now)?;
        cs_meetings::add_meeting(
            &mut conn,
            engagement_id,
            kind,
            seq,
            scheduled_at,
            source_key,
        )
    })();

    match result {
        Ok(cs_meeting_id) => {
            let _ = writeln!(out, "cs_meeting_id={cs_meeting_id}");
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `cs-meeting-held [--db PATH] --meeting N --held-at T --member M`:
/// 人が MTG を実施したと付ける。出力は `cs_meeting_id=N held_date=YYYY-MM-DD`。
fn cs_meeting_held(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(options) = parse_options(args, &["--meeting", "--held-at", "--member"]) else {
        return usage(err);
    };
    let path = db_path(options.db.clone());
    let Some(cs_meeting_id) = options.int("--meeting") else {
        return usage(err);
    };
    let Some(held_at) = options.text("--held-at") else {
        return usage(err);
    };
    let Some(member_id) = options.text("--member") else {
        return usage(err);
    };

    let result = (|| -> Result<String> {
        let mut conn = open_migrated(&path, now)?;
        cs_meetings::mark_meeting_held(&mut conn, cs_meeting_id, held_at, member_id, now)
    })();

    match result {
        Ok(held_date) => {
            let _ = writeln!(out, "cs_meeting_id={cs_meeting_id} held_date={held_date}");
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `cs-prep [--db PATH] --engagement N [--meeting N] --kind K --status S --external-kind K
/// [--external-ref R] --member M`: 準備を作る・更新する。出力は `prep_id=N`。
fn cs_prep(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(options) = parse_options(
        args,
        &[
            "--engagement",
            "--meeting",
            "--kind",
            "--status",
            "--external-kind",
            "--external-ref",
            "--member",
        ],
    ) else {
        return usage(err);
    };
    let path = db_path(options.db.clone());
    let Some(engagement_id) = options.int("--engagement") else {
        return usage(err);
    };
    let Some(cs_meeting_id) = options.optional_int("--meeting") else {
        return usage(err);
    };
    let Some(kind) = options.text("--kind") else {
        return usage(err);
    };
    let Some(status) = options.text("--status") else {
        return usage(err);
    };
    let Some(external_kind) = options.text("--external-kind") else {
        return usage(err);
    };
    let external_ref = options.text("--external-ref");
    let Some(member_id) = options.text("--member") else {
        return usage(err);
    };

    let result = (|| -> Result<i64> {
        let mut conn = open_migrated(&path, now)?;
        cs_meetings::upsert_prep(
            &mut conn,
            engagement_id,
            cs_meeting_id,
            kind,
            status,
            external_kind,
            external_ref,
            member_id,
            now,
        )
    })();

    match result {
        Ok(prep_id) => {
            let _ = writeln!(out, "prep_id={prep_id}");
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `cs-minutes-save [--db PATH] --meeting N --summary S --decisions D --risks R --by B`:
/// 議事の下書きを書く。出力は `status=draft`（議事の中身は出さない）。
fn cs_minutes_save(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(options) = parse_options(
        args,
        &["--meeting", "--summary", "--decisions", "--risks", "--by"],
    ) else {
        return usage(err);
    };
    let path = db_path(options.db.clone());
    let Some(cs_meeting_id) = options.int("--meeting") else {
        return usage(err);
    };
    let Some(summary) = options.text("--summary") else {
        return usage(err);
    };
    let Some(decisions) = options.text("--decisions") else {
        return usage(err);
    };
    let Some(risks) = options.text("--risks") else {
        return usage(err);
    };
    let Some(produced_by) = options.text("--by") else {
        return usage(err);
    };

    let result = (|| -> Result<()> {
        let mut conn = open_migrated(&path, now)?;
        cs_meetings::save_minutes_draft(
            &mut conn,
            cs_meeting_id,
            summary,
            decisions,
            risks,
            produced_by,
            now,
        )
    })();

    match result {
        Ok(()) => {
            let _ = writeln!(out, "status=draft");
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `cs-minutes-confirm [--db PATH] --meeting N --member M`: 議事を確定する。出力は `status=confirmed`。
fn cs_minutes_confirm(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(options) = parse_options(args, &["--meeting", "--member"]) else {
        return usage(err);
    };
    let path = db_path(options.db.clone());
    let Some(cs_meeting_id) = options.int("--meeting") else {
        return usage(err);
    };
    let Some(member_id) = options.text("--member") else {
        return usage(err);
    };

    let result = (|| -> Result<()> {
        let mut conn = open_migrated(&path, now)?;
        cs_meetings::confirm_minutes(&mut conn, cs_meeting_id, member_id, now)
    })();

    match result {
        Ok(()) => {
            let _ = writeln!(out, "status=confirmed");
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `cs-followup-add [--db PATH] --meeting N --party P --title T [--detail D] [--due D] --key K`:
/// 宿題を作る。出力は `task_id=N`（宿題の中身は出さない）。
///
/// `--detail` を省略したときは空の文字列（表の `detail` は NULL を許さない）。
fn cs_followup_add(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(options) = parse_options(
        args,
        &[
            "--meeting",
            "--party",
            "--title",
            "--detail",
            "--due",
            "--key",
        ],
    ) else {
        return usage(err);
    };
    let path = db_path(options.db.clone());
    let Some(cs_meeting_id) = options.int("--meeting") else {
        return usage(err);
    };
    let Some(party) = options.text("--party") else {
        return usage(err);
    };
    let Some(title) = options.text("--title") else {
        return usage(err);
    };
    let detail = options.text("--detail").unwrap_or("");
    let due_date = options.text("--due");
    let Some(source_key) = options.text("--key") else {
        return usage(err);
    };

    let result = (|| -> Result<i64> {
        let mut conn = open_migrated(&path, now)?;
        cs_meetings::create_followup(
            &mut conn,
            cs_meeting_id,
            party,
            title,
            detail,
            due_date,
            source_key,
            now,
        )
    })();

    match result {
        Ok(task_id) => {
            let _ = writeln!(out, "task_id={task_id}");
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `cs-followup-set [--db PATH] --task N --to issued|done|cancelled`: 宿題の状態を変える。
///
/// 出力は `status=...`（変わった後の状態）。
fn cs_followup_set(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(options) = parse_options(args, &["--task", "--to"]) else {
        return usage(err);
    };
    let path = db_path(options.db.clone());
    let Some(task_id) = options.int("--task") else {
        return usage(err);
    };
    let Some(to) = options.text("--to") else {
        return usage(err);
    };
    // 入力された値（入力の本文）は出さない。
    let to = match to {
        "issued" => "issued",
        "done" => "done",
        "cancelled" => "cancelled",
        _ => {
            let _ = writeln!(
                err,
                "--to は issued / done / cancelled のどれかで指定してください"
            );
            return 1;
        }
    };

    let result = (|| -> Result<()> {
        let mut conn = open_migrated(&path, now)?;
        match to {
            "issued" => cs_meetings::issue_followup(&mut conn, task_id, now),
            "done" => cs_meetings::complete_followup(&mut conn, task_id, now),
            _ => cs_meetings::cancel_followup(&mut conn, task_id, now),
        }
    })();

    match result {
        Ok(()) => {
            let _ = writeln!(out, "status={to}");
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `cs-followups [--db PATH] --as-of D`: 未完了の宿題を期限の早い順に出す。
///
/// 出力は `task_id|party|status|due_date|overdue` を 1 行ずつ
/// （`due_date` が NULL なら空、`overdue` は 0/1）。宿題の中身（title）は出さない。
fn cs_followups(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some((db_arg, as_of)) = parse_as_of_args(args) else {
        return usage(err);
    };
    let path = db_path(db_arg);

    let result = (|| -> Result<Vec<cs_meetings::OpenFollowup>> {
        // ファイルを開く前に時刻と見る日の形を検査する（形が違えば、空の DB ファイルも残さない）。
        time::parse_utc(now)?;
        cs_meetings::check_as_of(&as_of)?;
        let mut conn = db::open(&path)?;
        db::migrate(&mut conn, now)?;
        cs_meetings::open_followups(&conn, &as_of)
    })();

    match result {
        Ok(rows) => {
            for row in rows {
                let _ = writeln!(
                    out,
                    "{}|{}|{}|{}|{}",
                    row.task_id,
                    row.party,
                    row.status,
                    row.due_date.as_deref().unwrap_or(""),
                    i32::from(row.overdue)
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

/// `org-import [--db PATH] --dir DIR`: 組織の対応表・月の目標を CSV から取り込む。
///
/// 出力は `key=value` を空白区切りで 1 行（`org::OrgImportSummary::to_line`）。
fn org_import(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(options) = parse_options(args, &["--dir"]) else {
        return usage(err);
    };
    let path = db_path(options.db.clone());
    let Some(dir) = options.text("--dir") else {
        return usage(err);
    };

    let result = (|| -> Result<org::OrgImportSummary> {
        let mut conn = open_migrated(&path, now)?;
        org::import_org(&mut conn, std::path::Path::new(dir))
    })();

    match result {
        Ok(summary) => {
            let _ = writeln!(out, "{}", summary.to_line());
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `benchmark-departments [--db PATH] --file CSV`: 比べる値に使う部署分けの表を丸ごと入れ替える（RL38）。
///
/// - 出力は `rows=N members=N unresolved=N fs=N bpo=N cs=N` の 1 行。
/// - 引数の誤り（足りない・知らない引数）は終了コード 2、データの誤りは 1。
fn benchmark_departments_command(
    args: &[String],
    now: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let Some(options) = parse_options(args, &["--file"]) else {
        return usage(err);
    };
    let path = db_path(options.db.clone());
    let Some(file) = options.text("--file") else {
        return usage(err);
    };

    let result = (|| -> Result<super::benchmark_departments::DepartmentsImport> {
        let mut conn = open_migrated(&path, now)?;
        super::benchmark_departments::import_departments(&mut conn, std::path::Path::new(file), now)
    })();

    match result {
        Ok(summary) => {
            let _ = writeln!(out, "{}", summary.to_line());
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `org-provisional --owners FILE [--zoom-users FILE] [--from YYYY-MM-DD] --out-dir DIR`:
/// 受け渡しの担当者の一覧から、仮の 1 チームの対応表（RL10 の `org-import` に渡せる CSV）を作る。
///
/// - DB は開かない（`--db` は取らない）。
/// - 出力は `members=N zoom_matched=N zoom_only=N` の 1 行。
/// - 引数の誤り（足りない・知らない引数）は終了コード 2、`--from` の日付の形とデータの誤りは 1。
fn org_provisional(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some((owners, zoom_users, from, out_dir)) = parse_provisional_args(args) else {
        return usage(err);
    };

    let result = org::provisional_org(
        std::path::Path::new(&owners),
        zoom_users.as_deref().map(std::path::Path::new),
        &from,
        std::path::Path::new(&out_dir),
    );

    match result {
        Ok(summary) => {
            let _ = writeln!(out, "{}", summary.to_line());
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `--owners FILE [--zoom-users FILE] [--from YYYY-MM-DD] --out-dir DIR` を読む（`--db` は取らない）。
///
/// どれかが無い・値が無い・同じオプションが 2 回・ほかのオプションや位置引数があるときは `None`。
fn parse_provisional_args(args: &[String]) -> Option<(String, Option<String>, String, String)> {
    let mut owners = None;
    let mut zoom_users = None;
    let mut from = None;
    let mut out_dir = None;
    let mut i = 0;
    while i < args.len() {
        let value = args.get(i + 1)?;
        match args[i].as_str() {
            "--owners" => {
                if owners.is_some() {
                    return None;
                }
                owners = Some(value.clone());
            }
            "--zoom-users" => {
                if zoom_users.is_some() {
                    return None;
                }
                zoom_users = Some(value.clone());
            }
            "--from" => {
                if from.is_some() {
                    return None;
                }
                from = Some(value.clone());
            }
            "--out-dir" => {
                if out_dir.is_some() {
                    return None;
                }
                out_dir = Some(value.clone());
            }
            _ => return None,
        }
        i += 2;
    }
    Some((
        owners?,
        zoom_users,
        from.unwrap_or_else(|| DEFAULT_PROVISIONAL_FROM.to_string()),
        out_dir?,
    ))
}

/// `resolve-members [--db PATH]`: 取り込み済みのデータの人を、対応表に合わせて付け直す。
///
/// 出力は 1 行目が `roles=N deals=N activities=N matches_removed=N`、2 行目が次に流すサブコマンド。
fn resolve_members(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some((db_arg, positional)) = parse_args(args) else {
        return usage(err);
    };
    if !positional.is_empty() {
        return usage(err);
    }
    let path = db_path(db_arg);

    let result = (|| -> Result<org::ResolveSummary> {
        let mut conn = open_migrated(&path, now)?;
        org::resolve_members(&mut conn)
    })();

    match result {
        Ok(summary) => {
            let _ = writeln!(out, "{}", summary.to_line());
            let _ = writeln!(out, "{}", org::RESOLVE_NEXT_STEPS);
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `cs-steps [--db PATH] --as-of D [--engagement N] [--open]`:
/// CS の業務の段階（チェック表と期限）を見る日の時点で出す。
///
/// 出力は `engagement_id|step_key|scope_ref|state|due_date|overdue` を並びの順に 1 行ずつ
/// （`due_date` が NULL なら空、`overdue` は 0/1）。`--open` は `state = 'todo'` の行だけ。
/// データと値の検査の誤りは終了コード 1。引数を読む段階で止まるもの（引数の不足・知らない引数・
/// 整数として読めない値）は 2（2026-12-19 RL18 で揃えた）。
fn cs_steps(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some((db_arg, as_of, engagement_id, open_only)) = parse_steps_args(args) else {
        return usage(err);
    };
    let path = db_path(db_arg);

    let result = (|| -> Result<Vec<cs_steps::StepRow>> {
        // ファイルを開く前に時刻と見る日の形を検査する（形が違えば、空の DB ファイルも親ディレクトリも残さない）。
        time::parse_utc(now)?;
        cs_steps::check_as_of(&as_of)?;
        let conn = open_migrated(&path, now)?;
        cs_steps::step_board(&conn, &as_of, engagement_id)
    })();

    match result {
        Ok(rows) => {
            for row in rows.iter().filter(|row| !open_only || row.state == "todo") {
                let _ = writeln!(
                    out,
                    "{}|{}|{}|{}|{}|{}",
                    row.engagement_id,
                    row.step_key,
                    row.scope_ref,
                    row.state,
                    row.due_date.as_deref().unwrap_or(""),
                    i32::from(row.overdue)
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

/// `calendar-fill [--db PATH] --from YYYY-MM --to YYYY-MM [--holidays FILE]`: 暦（営業日）を入れる。
///
/// 出力は `days=N business_days=N holidays_outside=N`。
fn calendar_fill(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(options) = parse_options(args, &["--from", "--to", "--holidays"]) else {
        return usage(err);
    };
    let path = db_path(options.db.clone());
    let (Some(from), Some(to)) = (options.text("--from"), options.text("--to")) else {
        return usage(err);
    };
    let holidays = options.text("--holidays").map(std::path::Path::new);

    let result = (|| -> Result<org::CalendarSummary> {
        let mut conn = open_migrated(&path, now)?;
        org::fill_calendar(&mut conn, from, to, holidays)
    })();

    match result {
        Ok(summary) => {
            let _ = writeln!(out, "{}", summary.to_line());
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `cs-step-set [--db PATH] --engagement N --step K [--scope-ref R] --to done|skipped|todo
/// --member M [--evidence-kind K] [--evidence-ref R]`: 人が段階に「済み」「対象外」を付ける。
///
/// 出力は `state=...`（付けた状態）。`--scope-ref` の既定は空文字、`--evidence-kind` の既定は `none`。
/// データと値の検査（`--to` の選択肢・`--scope-ref` の曜日）の誤りは終了コード 1。
/// 引数を読む段階で止まるもの（引数の不足・知らない引数・整数として読めない値）は 2
/// （2026-12-19 RL18 で揃えた）。
fn cs_step_set(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(options) = parse_options(
        args,
        &[
            "--engagement",
            "--step",
            "--scope-ref",
            "--to",
            "--member",
            "--evidence-kind",
            "--evidence-ref",
        ],
    ) else {
        return usage(err);
    };
    let path = db_path(options.db.clone());
    let Some(engagement_id) = options.int("--engagement") else {
        return usage(err);
    };
    let Some(step_key) = options.text("--step") else {
        return usage(err);
    };
    let scope_ref = options.text("--scope-ref").unwrap_or("");
    let Some(to) = options.text("--to") else {
        return usage(err);
    };
    let Some(member_id) = options.text("--member") else {
        return usage(err);
    };
    let evidence_kind = options.text("--evidence-kind").unwrap_or("none");
    let evidence_ref = options.text("--evidence-ref");
    // 入力された値（入力の本文）は出さない。
    if !matches!(to, "done" | "skipped" | "todo") {
        let _ = writeln!(
            err,
            "--to は done / skipped / todo のどれかで指定してください"
        );
        return 1;
    }

    let result = (|| -> Result<()> {
        let mut conn = open_migrated(&path, now)?;
        cs_steps::set_step(
            &mut conn,
            engagement_id,
            step_key,
            scope_ref,
            to,
            member_id,
            evidence_kind,
            evidence_ref,
            now,
        )
    })();

    match result {
        Ok(()) => {
            let _ = writeln!(out, "state={to}");
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `ops-check [--db PATH] --from YYYY-MM-DD --to YYYY-MM-DD --out-dir DIR [--stages FILE] [--min-calls N]`:
/// 取り込んだデータを点検して、欠けと食い違いの件数と一覧を `DIR` に書く。
///
/// - DB は読み取り専用で開き、マイグレーションも当てない（DB には何も書かない）。
///   なので、点検より前に `init-db`・`ingest`・`org-import` などを流して DB を最新にしておく
///   （RL10 の `ops_identity_exclusions` が無い DB ではエラーになる）。
/// - 出力は `summary.csv` の中身（`item=value` を 1 行ずつ）。
/// - データと値の検査（日付の形）の誤りは終了コード 1。引数を読む段階で止まるもの
///   （引数の不足・知らない引数・整数として読めない値）は 2（2026-12-19 RL18 で揃えた）。
fn ops_check(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(options) = parse_options(
        args,
        &["--from", "--to", "--out-dir", "--stages", "--min-calls"],
    ) else {
        return usage(err);
    };
    let path = db_path(options.db.clone());
    let (Some(from), Some(to), Some(out_dir)) = (
        options.text("--from"),
        options.text("--to"),
        options.text("--out-dir"),
    ) else {
        return usage(err);
    };
    let min_calls = match options.optional_int("--min-calls") {
        Some(Some(value)) => value,
        Some(None) => DEFAULT_MIN_CALLS,
        None => return usage(err),
    };
    let stages_file = options.text("--stages").map(PathBuf::from);

    let opts = check::CheckOptions {
        from: from.to_string(),
        to: to.to_string(),
        min_calls,
        stages_file,
    };
    let result = (|| -> Result<check::CheckSummary> {
        let conn = readonly::open_readonly(&path)?;
        check::run_check(&conn, &opts, std::path::Path::new(out_dir))
    })();

    match result {
        Ok(summary) => {
            for line in summary.to_lines() {
                let _ = writeln!(out, "{line}");
            }
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// 時刻の形を検査してから DB を開き、未適用のマイグレーションを当てる。
fn open_migrated(path: &std::path::Path, now: &str) -> Result<Connection> {
    // ファイルを開く前に時刻の形を検査する（形が違えば、空の DB ファイルも親ディレクトリも残さない）。
    time::parse_utc(now)?;
    let mut conn = db::open(path)?;
    db::migrate(&mut conn, now)?;
    Ok(conn)
}

/// `--db PATH` と、名前つきのオプション（`--名前 値`）の値。
struct Options {
    db: Option<String>,
    values: HashMap<String, String>,
}

impl Options {
    fn text(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    /// 整数の値。無い・整数でないときは `None`。
    fn int(&self, name: &str) -> Option<i64> {
        self.values.get(name)?.parse::<i64>().ok()
    }

    /// 省略できる整数の値。値が無いときは `Some(None)`、整数でないときは `None`。
    fn optional_int(&self, name: &str) -> Option<Option<i64>> {
        match self.values.get(name) {
            None => Some(None),
            Some(value) => value.parse::<i64>().ok().map(Some),
        }
    }
}

/// `--db PATH` と、`names` に上げた名前のオプション（`--名前 値`）を読む。
///
/// `names` に無いオプション・値が無いオプション・同じオプションが 2 回・位置引数があるときは `None`。
fn parse_options(args: &[String], names: &[&str]) -> Option<Options> {
    let mut db = None;
    let mut values = HashMap::new();
    let mut i = 0;
    while i < args.len() {
        let name = args[i].as_str();
        let value = args.get(i + 1)?;
        if name == "--db" {
            if db.is_some() {
                return None;
            }
            db = Some(value.clone());
        } else if names.contains(&name) {
            if values.insert(name.to_string(), value.clone()).is_some() {
                return None;
            }
        } else {
            return None;
        }
        i += 2;
    }
    Some(Options { db, values })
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

/// `--db PATH` と `--as-of D [--engagement N] [--open]` を読む。
///
/// `--as-of` が無い・値が無い・`--engagement` が整数でない・位置引数や知らないオプションがあるときは `None`。
fn parse_steps_args(args: &[String]) -> Option<(Option<String>, String, Option<i64>, bool)> {
    let mut db = None;
    let mut as_of = None;
    let mut engagement = None;
    let mut open = false;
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
            "--engagement" => {
                engagement = Some(args.get(i + 1)?.parse::<i64>().ok()?);
                i += 2;
            }
            "--open" => {
                open = true;
                i += 1;
            }
            _ => return None,
        }
    }
    Some((db, as_of?, engagement, open))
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

/// `--in DIR` と `--out FILE` を読む（`--db` は取らない）。
/// どちらかが無い・値が無い・同じオプションが 2 回・ほかのオプションや位置引数があるときは `None`。
fn parse_in_out_args(args: &[String]) -> Option<(String, String)> {
    let mut in_dir = None;
    let mut out_file = None;
    let mut i = 0;
    while i < args.len() {
        let value = args.get(i + 1)?;
        match args[i].as_str() {
            "--in" => {
                if in_dir.is_some() {
                    return None;
                }
                in_dir = Some(value.clone());
            }
            "--out" => {
                if out_file.is_some() {
                    return None;
                }
                out_file = Some(value.clone());
            }
            _ => return None,
        }
        i += 2;
    }
    Some((in_dir?, out_file?))
}

/// RL02 の架空のサンプルを足す（`migrate` してから `fixtures/sample_rl02.sql` を当てる）。
fn load_sample_rl02_command(args: &[String], now: &str, err: &mut dyn Write) -> i32 {
    let Some((db_arg, positional)) = parse_args(args) else {
        return usage_rl02(err);
    };
    if !positional.is_empty() {
        return usage_rl02(err);
    }
    let path = db_path(db_arg);

    let result = (|| -> Result<()> {
        // ファイルを開く前に時刻の形を検査する（形が違えば、空の DB ファイルも親ディレクトリも残さない）。
        time::parse_utc(now)?;
        let mut conn = db::open(&path)?;
        db::migrate(&mut conn, now)?;
        load_sample_rl02(&mut conn)
    })();

    match result {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// RL02 の架空のサンプルを 1 トランザクションで足す。
///
/// - `ops_members` が空ならエラー（先に `load-sample` が必要）。
/// - `source_activity_id = 'rl02-zp-1'` の活動が既にあればエラー（2 回目の実行）。
pub fn load_sample_rl02(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction()?;

    let members: i64 = tx
        .query_row("SELECT COUNT(*) FROM ops_members", [], |row| row.get(0))
        .map_err(|e| anyhow!("ops_members を読めません（{}）", db::sqlite_reason(&e)))?;
    if members == 0 {
        bail!("先に load-sample を流してください");
    }

    let already: bool = tx
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM ops_activities WHERE source_activity_id = 'rl02-zp-1')",
            [],
            |row| row.get(0),
        )
        .map_err(|e| anyhow!("ops_activities を読めません（{}）", db::sqlite_reason(&e)))?;
    if already {
        bail!("既に RL02 のサンプルが入っています");
    }

    tx.execute_batch(SAMPLE_RL02_SQL).map_err(|e| {
        anyhow!(
            "RL02 のサンプルを読み込めません（{}）",
            db::sqlite_reason(&e)
        )
    })?;
    tx.commit()?;
    Ok(())
}

/// 期間の合計（`metric=値` を 1 行ずつ）。
fn report_command(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(parsed) = parse_named_args(args, &["--from", "--to", "--member", "--unit"]) else {
        return usage_rl02(err);
    };
    if !parsed.positional.is_empty() {
        return usage_rl02(err);
    }
    let options = &parsed.options;
    let (Some(from), Some(to)) = (
        option_value(options, "--from"),
        option_value(options, "--to"),
    ) else {
        return usage_rl02(err);
    };
    let scope = match (
        option_value(options, "--member"),
        option_value(options, "--unit"),
    ) {
        (Some(member_id), None) => report::ReportScope::Member(member_id.to_string()),
        (None, Some(unit_id)) => report::ReportScope::Unit(unit_id.to_string()),
        (None, None) => report::ReportScope::All,
        // `--member` と `--unit` は同時に指定できない。
        (Some(_), Some(_)) => return usage_rl02(err),
    };

    let path = db_path(parsed.db);
    let result = read_only(&path, |conn| report::period_totals(conn, from, to, scope));

    match result {
        Ok(totals) => {
            for (metric, total) in totals {
                let _ = writeln!(out, "{metric}={total}");
            }
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// 配布の回の消化（`scope|scope_id|deals_total|deals_called|deals_contact_only` を 1 行ずつ）。
fn consumption_command(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(parsed) = parse_named_args(args, &["--batch", "--as-of"]) else {
        return usage_rl02(err);
    };
    if !parsed.positional.is_empty() {
        return usage_rl02(err);
    }
    let options = &parsed.options;
    let (Some(batch), Some(as_of)) = (
        option_value(options, "--batch"),
        option_value(options, "--as-of"),
    ) else {
        return usage_rl02(err);
    };
    // 入力の本文は出さない（形が違うときは使い方だけ）。
    let Ok(batch_id) = batch.parse::<i64>() else {
        return usage_rl02(err);
    };

    let path = db_path(parsed.db);
    let result = read_only(&path, |conn| {
        consumption::list_consumption(conn, batch_id, as_of)
    });

    match result {
        Ok(rows) => {
            for row in rows {
                let _ = writeln!(
                    out,
                    "{}|{}|{}|{}|{}",
                    row.scope,
                    row.scope_id,
                    row.deals_total,
                    row.deals_called,
                    row.deals_contact_only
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

/// 月の予実・配布の回・CS の割り振りを CSV に書き出す。
///
/// 出力は `progress_rows=N batches=N cs_received=N`。
/// 書き出しに失敗したときは終了コード 1（入力の本文は出さない）。
/// 引数を読む段階で止まるもの（引数の不足・知らない引数）は 2（2026-12-19 RL18 で揃えた）。
fn export_summary_command(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let usage_message = "引数が違う・足りません（export-summary [--db PATH] --month YYYY-MM --as-of YYYY-MM-DD --out-dir DIR）";
    let Some(parsed) = parse_named_args(args, &["--month", "--as-of", "--out-dir"]) else {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    };
    if !parsed.positional.is_empty() {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    }
    let options = &parsed.options;
    let (Some(month), Some(as_of), Some(out_dir)) = (
        option_value(options, "--month"),
        option_value(options, "--as-of"),
        option_value(options, "--out-dir"),
    ) else {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    };

    // DB には書かないので、読み取り専用で開く。
    let path = db_path(parsed.db);
    let result = read_only(&path, |conn| {
        summary_export::export_summary(conn, month, as_of, std::path::Path::new(out_dir))
    });

    match result {
        Ok(summary) => {
            let _ = writeln!(
                out,
                "progress_rows={} batches={} cs_received={}",
                summary.progress_rows, summary.batches, summary.cs_received
            );
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `run-daily [--db PATH] [--hubspot DIR] [--zoom DIR] --work-dir DIR [--org-dir DIR | --org-provisional]
/// [--holidays FILE] [--stages FILE] [--allow-gap]`:
/// 毎日の受け渡しを、決まった順に 1 回で流し、取り込んだ期間を台帳（`ops_handoff_imports`）に残す。
///
/// - 出力は `run_daily` が `log` に書いた行をそのまま標準出力へ、最後に `done` の 1 行。
/// - 失敗は終了コード 1 で、どの段で止まったか（`step=<名前> failed: <理由>`）を標準エラーへ。
///   取り込んだファイルの中身・メール・名前はエラー文に出さない（既存の各段と同じ）。
/// - 引数を読む段階で止まるもの（引数の不足・知らない引数・`--org-dir` と `--org-provisional` の両方・
///   `--hubspot` も `--zoom` も無い・`--org-provisional` なのに `--hubspot` か `--zoom` の片方が無い）は
///   終了コード 2。どれも DB を開く前に止める（何も作らない・何も取り込まない）。
/// - DB は書き込みで開く（`init-db` と同じく、マイグレーションを当ててから流す）。
fn run_daily_command(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(parsed) = parse_run_daily_args(args) else {
        return usage(err);
    };
    if parsed.org_dir.is_some() && parsed.org_provisional {
        let _ = writeln!(
            err,
            "--org-dir と --org-provisional は同時に指定できません（どちらか一方にしてください）"
        );
        return 2;
    }
    if parsed.hubspot.is_none() && parsed.zoom.is_none() {
        let _ = writeln!(
            err,
            "--hubspot か --zoom のどちらか（または両方）を指定してください"
        );
        return 2;
    }
    if parsed.org_provisional && (parsed.hubspot.is_none() || parsed.zoom.is_none()) {
        let _ = writeln!(
            err,
            "--org-provisional のときは --hubspot と --zoom の両方が要ります（片方だけだと、Zoom との対応と Zoom だけの人の所属が落ちるため）"
        );
        return 2;
    }
    let Some(work_dir) = parsed.work_dir else {
        return usage(err);
    };
    let path = db_path(parsed.db);

    let opts = daily::DailyOptions {
        hubspot_dir: parsed.hubspot.map(PathBuf::from),
        zoom_dir: parsed.zoom.map(PathBuf::from),
        work_dir: PathBuf::from(work_dir),
        org: match (parsed.org_dir, parsed.org_provisional) {
            (Some(dir), false) => Some(daily::OrgSource::Dir(PathBuf::from(dir))),
            (None, true) => Some(daily::OrgSource::Provisional),
            _ => None,
        },
        holidays: parsed.holidays.map(PathBuf::from),
        stages: parsed.stages.map(PathBuf::from),
        allow_gap: parsed.allow_gap,
    };

    let result = (|| -> Result<daily::DailySummary> {
        let mut conn = open_migrated(&path, now)?;
        daily::run_daily(&mut conn, &opts, now, out)
    })();

    match result {
        Ok(_) => {
            let _ = writeln!(out, "done");
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// 架電数の照合（Zoom と HubSpot の差）を、人・ユニット・部署ごとに CSV に書き出す（RL22）。
///
/// 出力は `rows=N flagged_days=N`。
/// 書き出しに失敗したときは終了コード 1（入力の本文は出さない）。
/// 引数を読む段階で止まるもの（引数の不足・知らない引数）は 2（2026-12-19 RL18 で揃えた）。
fn export_calls_check_command(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let usage_message = "引数が違う・足りません（export-calls-check [--db PATH] --month YYYY-MM --as-of YYYY-MM-DD --out-dir DIR）";
    let Some(parsed) = parse_named_args(args, &["--month", "--as-of", "--out-dir"]) else {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    };
    if !parsed.positional.is_empty() {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    }
    let options = &parsed.options;
    let (Some(month), Some(as_of), Some(out_dir)) = (
        option_value(options, "--month"),
        option_value(options, "--as-of"),
        option_value(options, "--out-dir"),
    ) else {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    };

    // DB には書かないので、読み取り専用で開く。
    let path = db_path(parsed.db);
    let result = read_only(&path, |conn| {
        calls_check_export::export_calls_check(conn, month, as_of, std::path::Path::new(out_dir))
    });

    match result {
        Ok(export) => {
            let _ = writeln!(
                out,
                "rows={} flagged_days={}",
                export.rows, export.flagged_days
            );
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// アポとヨミの質の内訳を書き出す（RL34）。
///
/// 出力は `yomi_rows=N appointment_rows=N rank_column=yes|no ai_column=yes|no`
/// （`*_column` は受け渡しにアポのランク・アポの自動判定の項目があったか）。
/// 書き出しに失敗したときは終了コード 1（入力の本文は出さない）。
/// 引数を読む段階で止まるもの（引数の不足・知らない引数）は 2（2026-12-19 RL18 の決まり）。
fn export_quality_command(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let usage_message = "引数が違う・足りません（export-quality [--db PATH] --month YYYY-MM --as-of YYYY-MM-DD --out-dir DIR）";
    let Some(parsed) = parse_named_args(args, &["--month", "--as-of", "--out-dir"]) else {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    };
    if !parsed.positional.is_empty() {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    }
    let options = &parsed.options;
    let (Some(month), Some(as_of), Some(out_dir)) = (
        option_value(options, "--month"),
        option_value(options, "--as-of"),
        option_value(options, "--out-dir"),
    ) else {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    };

    // DB には書かないので、読み取り専用で開く。
    let path = db_path(parsed.db);
    let result = read_only(&path, |conn| {
        super::quality_export::export_quality(conn, month, as_of, std::path::Path::new(out_dir))
    });

    match result {
        Ok(export) => {
            let yes_no = |b: bool| if b { "yes" } else { "no" };
            let _ = writeln!(
                out,
                "yomi_rows={} appointment_rows={} rank_column={} ai_column={}",
                export.yomi_rows,
                export.appointment_rows,
                yes_no(export.rank_present),
                yes_no(export.grade_present)
            );
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// 予実の遅れの印と、メンバーが自分の数と比べる値を書き出す（RL35）。
///
/// 出力は `rows=N behind=N no_target=N benchmarks=N`。比べる値を出し、部署を部署分けの表から取るときは
/// 末尾に ` not_in_table=N table_stale=N` を足す（RL38b。件数だけ）。
/// 書き出しに失敗したときは終了コード 1（入力の本文は出さない）。
/// 引数を読む段階で止まるもの（引数の不足・知らない引数）は 2（2026-12-19 RL18 の決まり）。
fn export_pace_command(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let usage_message = "引数が違う・足りません（export-pace [--db PATH] --month YYYY-MM --as-of YYYY-MM-DD --out-dir DIR）";
    let Some(parsed) = parse_named_args(args, &["--month", "--as-of", "--out-dir"]) else {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    };
    if !parsed.positional.is_empty() {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    }
    let options = &parsed.options;
    let (Some(month), Some(as_of), Some(out_dir)) = (
        option_value(options, "--month"),
        option_value(options, "--as-of"),
        option_value(options, "--out-dir"),
    ) else {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    };

    // DB には書かないので、読み取り専用で開く。
    let path = db_path(parsed.db);
    let result = read_only(&path, |conn| {
        super::pace_export::export_pace(conn, month, as_of, std::path::Path::new(out_dir))
    });

    match result {
        Ok(export) => {
            let _ = writeln!(
                out,
                "rows={} behind={} no_target={} benchmarks={}{}",
                export.rows,
                export.behind,
                export.no_target,
                export.benchmarks,
                export
                    .departments_check
                    .map(|check| check.to_suffix())
                    .unwrap_or_default()
            );
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// ステータスの更新漏れの候補を書き出す。
///
/// 出力は `deals=N`。
/// 書き出しに失敗したときは終了コード 1（入力の本文は出さない）。
/// 引数を読む段階で止まるもの（引数の不足・知らない引数）は 2（2026-12-19 RL18 の決まり）。
fn export_stale_command(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let usage_message =
        "引数が違う・足りません（export-stale [--db PATH] --as-of YYYY-MM-DD --out-dir DIR）";
    let Some(parsed) = parse_named_args(args, &["--as-of", "--out-dir"]) else {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    };
    if !parsed.positional.is_empty() {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    }
    let options = &parsed.options;
    let (Some(as_of), Some(out_dir)) = (
        option_value(options, "--as-of"),
        option_value(options, "--out-dir"),
    ) else {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    };

    // DB には書かないので、読み取り専用で開く。
    let path = db_path(parsed.db);
    let result = read_only(&path, |conn| {
        super::stale_export::export_stale(conn, as_of, std::path::Path::new(out_dir))
    });

    match result {
        Ok(summary) => {
            let _ = writeln!(out, "deals={}", summary.deals);
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `export-cs [--db PATH] --as-of YYYY-MM-DD --out-dir DIR`: CS の流れを CSV に書き出す（RL33）。
///
/// 出力は `engagements=N open_steps=N`。段の期限を出さないとき（RL38）は数えないので `open_steps=-`。DB は読み取り専用で開く。引数を読む段階で止まるもの
/// （不足・知らない引数・位置引数）は終了コード 2、読んだあとの値の誤りとデータの誤りは 1（RL18 の決まり）。
fn export_cs_command(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let usage_message =
        "引数が違う・足りません（export-cs [--db PATH] --as-of YYYY-MM-DD --out-dir DIR）";
    let Some(parsed) = parse_named_args(args, &["--as-of", "--out-dir"]) else {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    };
    if !parsed.positional.is_empty() {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    }
    let options = &parsed.options;
    let (Some(as_of), Some(out_dir)) = (
        option_value(options, "--as-of"),
        option_value(options, "--out-dir"),
    ) else {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    };

    let path = db_path(parsed.db);
    let result = read_only(&path, |conn| {
        super::cs_export::export_cs(conn, as_of, std::path::Path::new(out_dir))
    });

    match result {
        Ok(summary) => {
            let _ = writeln!(
                out,
                "engagements={} open_steps={}",
                summary.engagements,
                summary
                    .open_steps
                    .map_or_else(|| "-".to_string(), |n| n.to_string())
            );
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `export-watch [--db PATH] --as-of YYYY-MM-DD --out-dir DIR [--run-status FILE]`:
/// 業務の決まりの見張りを CSV に書き出す（RL44）。
fn export_watch_command(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let usage_message = "引数が違う・足りません（export-watch [--db PATH] --as-of YYYY-MM-DD --out-dir DIR [--run-status FILE]）";
    let Some(parsed) = parse_named_args(args, &["--as-of", "--out-dir", "--run-status"]) else {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    };
    if !parsed.positional.is_empty() {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    }
    let options = &parsed.options;
    let (Some(as_of), Some(out_dir)) = (
        option_value(options, "--as-of"),
        option_value(options, "--out-dir"),
    ) else {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    };
    let run_status = option_value(options, "--run-status").map(std::path::Path::new);

    let path = db_path(parsed.db);
    let result = read_only(&path, |conn| {
        super::watch_export::export_watch(conn, as_of, run_status, std::path::Path::new(out_dir))
    });

    match result {
        Ok(summary) => {
            let _ = writeln!(
                out,
                "alerts={} rules_alert={} rules_data_pending={} feedback_rows={}",
                summary.alerts,
                summary.rules_alert,
                summary.rules_data_pending,
                summary.feedback_rows
            );
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `feedback-import [--db PATH] --file CSV [--allow-empty]`: ユニット長の FB の記録を丸ごと入れ替える（RL44・R18）。
///
/// 出力は `rows=N`。相手がその日にどのユニットにも所属していない記録があれば ` no_unit=N` を足す。
fn feedback_import_command(
    args: &[String],
    now: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let flags = args.iter().filter(|a| *a == "--allow-empty").count();
    if flags > 1 {
        return usage(err);
    }
    let allow_empty = flags == 1;
    let args: Vec<String> = args
        .iter()
        .filter(|a| *a != "--allow-empty")
        .cloned()
        .collect();
    let Some(options) = parse_options(&args, &["--file"]) else {
        return usage(err);
    };
    let path = db_path(options.db.clone());
    let Some(file) = options.text("--file") else {
        return usage(err);
    };
    let result = (|| -> Result<super::watch_export::FeedbackImport> {
        let mut conn = open_migrated(&path, now)?;
        super::watch_export::import_feedback(&mut conn, std::path::Path::new(file), allow_empty)
    })();
    match result {
        Ok(summary) => {
            if summary.no_unit > 0 {
                let _ = writeln!(out, "rows={} no_unit={}", summary.rows, summary.no_unit);
            } else {
                let _ = writeln!(out, "rows={}", summary.rows);
            }
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `night-check --paste-config PATH`: 夜の機械で毎朝の回を始めてよいか確かめる（3-1）。
///
/// - 設定は環境変数で読む（`RIKUROZI_OPS_DB_PATH`・`RIKUROZI_OPS_SHEET_COPY`・`RIKUROZI_OPS_SHEET_REAL`）。
/// - `--db` は取らない（DB の置き場所は環境変数 1 つ。DB は開かない）。
/// - 通れば `night-check ok …` の 1 行を標準出力へ、止めるときは理由を 1 行ずつ標準エラーへ出す。
///   どちらにもシートの ID は出さない。
/// - 終了コード: 通れば 0、止める理由があれば 1、引数が違う・足りなければ 2。
fn night_check(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    night_check_with(args, |name| std::env::var(name).ok(), out, err)
}

/// `night_check` の中身（設定を読む口を差し替えられる形。テストから呼ぶ）。
pub(crate) fn night_check_with(
    args: &[String],
    lookup: impl Fn(&str) -> Option<String>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let usage_message = "引数が違う・足りません（night-check --paste-config PATH）";
    let Some(paste_config) = parse_night_check_args(args) else {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    };

    let report = night::check(lookup, std::path::Path::new(&paste_config));
    if report.is_ok() {
        let _ = writeln!(out, "{}", report.ok_line());
        return 0;
    }
    for problem in &report.problems {
        let _ = writeln!(err, "night-check: {problem}");
    }
    1
}

/// `--paste-config PATH` を読む（`--db` は取らない）。
///
/// 値が無い・同じオプションが 2 回・ほかのオプションや位置引数があるときは `None`。
fn parse_night_check_args(args: &[String]) -> Option<String> {
    let mut paste_config = None;
    let mut i = 0;
    while i < args.len() {
        let value = args.get(i + 1)?;
        if args[i] != "--paste-config" || paste_config.is_some() {
            return None;
        }
        paste_config = Some(value.clone());
        i += 2;
    }
    paste_config
}

/// `run-daily` の引数。
struct RunDailyArgs {
    db: Option<String>,
    hubspot: Option<String>,
    zoom: Option<String>,
    work_dir: Option<String>,
    org_dir: Option<String>,
    org_provisional: bool,
    holidays: Option<String>,
    stages: Option<String>,
    allow_gap: bool,
}

/// `--db PATH [--hubspot DIR] [--zoom DIR] --work-dir DIR [--org-dir DIR] [--org-provisional]
/// [--holidays FILE] [--stages FILE] [--allow-gap]` を読む。
///
/// 値が無いオプション・同じオプションが 2 回・知らないオプション・位置引数があるときは `None`。
/// `--work-dir` の不足・`--org-dir` と `--org-provisional` の両方・`--hubspot` と `--zoom` の
/// どちらも無しは、読んだあとの検査（終了コード 2）。
fn parse_run_daily_args(args: &[String]) -> Option<RunDailyArgs> {
    let mut parsed = RunDailyArgs {
        db: None,
        hubspot: None,
        zoom: None,
        work_dir: None,
        org_dir: None,
        org_provisional: false,
        holidays: None,
        stages: None,
        allow_gap: false,
    };
    let mut i = 0;
    while i < args.len() {
        let name = args[i].as_str();
        // 値を取らないオプション。
        if name == "--org-provisional" {
            if parsed.org_provisional {
                return None;
            }
            parsed.org_provisional = true;
            i += 1;
            continue;
        }
        if name == "--allow-gap" {
            if parsed.allow_gap {
                return None;
            }
            parsed.allow_gap = true;
            i += 1;
            continue;
        }
        let value = args.get(i + 1)?.clone();
        let slot = match name {
            "--db" => &mut parsed.db,
            "--hubspot" => &mut parsed.hubspot,
            "--zoom" => &mut parsed.zoom,
            "--work-dir" => &mut parsed.work_dir,
            "--org-dir" => &mut parsed.org_dir,
            "--holidays" => &mut parsed.holidays,
            "--stages" => &mut parsed.stages,
            _ => return None,
        };
        if slot.is_some() {
            return None;
        }
        *slot = Some(value);
        i += 2;
    }
    Some(parsed)
}

/// 書き出した CSV を、見る人（メンバー・ユニット・全体）ごとのディレクトリに分ける。
///
/// 出力は `files=N members=N units=N`。
/// 書き出しに失敗したときは終了コード 1（入力の本文は出さない）。
/// 引数を読む段階で止まるもの（引数の不足・知らない引数）は 2（2026-12-19 RL18 で揃えた）。
fn export_views_command(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let usage_message = "引数が違う・足りません（export-views [--db PATH] --in-dir DIR --as-of YYYY-MM-DD --out-dir DIR）";
    let Some(parsed) = parse_named_args(args, &["--in-dir", "--as-of", "--out-dir"]) else {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    };
    if !parsed.positional.is_empty() {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    }
    let options = &parsed.options;
    let (Some(in_dir), Some(as_of), Some(out_dir)) = (
        option_value(options, "--in-dir"),
        option_value(options, "--as-of"),
        option_value(options, "--out-dir"),
    ) else {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    };

    // DB には書かないので、読み取り専用で開く。
    let path = db_path(parsed.db);
    let result = read_only(&path, |conn| {
        views_export::export_views(
            conn,
            std::path::Path::new(in_dir),
            as_of,
            std::path::Path::new(out_dir),
        )
    });

    match result {
        Ok(views) => {
            let _ = writeln!(
                out,
                "files={} members={} units={}",
                views.files, views.members, views.units
            );
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// 読み取り専用で開き、`f` を実行する。失敗したら、設定の不備を調べる（`run_query` と同じ）。
fn read_only<T>(path: &std::path::Path, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    let conn = readonly::open_readonly(path)?;
    match f(&conn) {
        Ok(value) => Ok(value),
        Err(e) => match readonly::check_settings(path) {
            Err(settings_error) => Err(settings_error),
            Ok(()) => Err(e),
        },
    }
}

/// RL02 のサブコマンド用の引数読み取りの結果。
struct NamedArgs {
    /// `--db PATH`。
    db: Option<String>,
    /// 指定されたオプション（名前と値）。
    options: Vec<(String, String)>,
    /// 位置引数。
    positional: Vec<String>,
}

/// RL02 のサブコマンド用の引数読み取り。
///
/// `--db PATH` と `names` に上げたオプション（`--from D` など）、位置引数を返す。
/// 値が足りない・同じオプションが 2 回ある・知らないオプションがあるときは `None`。
fn parse_named_args(args: &[String], names: &[&str]) -> Option<NamedArgs> {
    let mut parsed = NamedArgs {
        db: None,
        options: Vec::new(),
        positional: Vec::new(),
    };
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--db" {
            // ほかのオプションと同じく、2 回指定されたら使い方にする（後の値で黙って上書きしない）。
            if parsed.db.is_some() {
                return None;
            }
            parsed.db = Some(args.get(i + 1)?.clone());
            i += 2;
        } else if let Some(name) = names.iter().find(|name| **name == arg) {
            if parsed.options.iter().any(|(seen, _)| seen == name) {
                return None;
            }
            parsed
                .options
                .push((name.to_string(), args.get(i + 1)?.clone()));
            i += 2;
        } else if arg.starts_with("--") {
            return None;
        } else {
            parsed.positional.push(args[i].clone());
            i += 1;
        }
    }
    Some(parsed)
}

/// 読んだオプションの値（同じ名前は 1 つだけ）。
fn option_value<'a>(options: &'a [(String, String)], name: &str) -> Option<&'a str> {
    options
        .iter()
        .find(|(option, _)| option == name)
        .map(|(_, value)| value.as_str())
}

/// RL02 のサブコマンドの使い方を `err` に出して、終了コード 2 を返す。
fn usage_rl02(err: &mut dyn Write) -> i32 {
    let _ = writeln!(err, "{USAGE_RL02}");
    2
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

/// `stage-map-version [--db PATH] --base N --new M --file CSV [--activate]`:
/// 決まりの表の新しい版を作る（`base` の版を写して、CSV の行を足す）。
///
/// ほかの書き込むサブコマンドと同じく、開いたあと `migrate` を当ててから流す。
/// 出力は `copied=件数 added=件数 activated=0|1`。出来事を作り直すのは別に
/// `derive-events --rule-version N` を流す。エラーは終了コード 1。
fn stage_map_version(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some((db_arg, base, new, file, activate)) = parse_stage_map_args(args) else {
        return usage(err);
    };
    let path = db_path(db_arg);

    let result = (|| -> Result<super::stage_map::StageMapSummary> {
        // ファイルを開く前に時刻の形を検査する（形が違えば、空の DB ファイルも親ディレクトリも残さない）。
        time::parse_utc(now)?;
        let mut conn = db::open(&path)?;
        db::migrate(&mut conn, now)?;
        super::stage_map::new_rule_version(
            &mut conn,
            base,
            new,
            std::path::Path::new(&file),
            activate,
        )
    })();

    match result {
        Ok(summary) => {
            let _ = writeln!(
                out,
                "copied={} added={} activated={}",
                summary.copied,
                summary.added,
                i32::from(summary.activated)
            );
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `--db PATH` と `--base N --new M --file CSV [--activate]` を読む。
///
/// 3 つの値のどれかが無い・整数の形が違う・値が無い・位置引数があるときは `None`。
fn parse_stage_map_args(args: &[String]) -> Option<(Option<String>, i64, i64, String, bool)> {
    let mut db = None;
    let mut base = None;
    let mut new = None;
    let mut file = None;
    let mut activate = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--db" => {
                db = Some(args.get(i + 1)?.clone());
                i += 2;
            }
            "--base" => {
                base = Some(args.get(i + 1)?.parse::<i64>().ok()?);
                i += 2;
            }
            "--new" => {
                new = Some(args.get(i + 1)?.parse::<i64>().ok()?);
                i += 2;
            }
            "--file" => {
                file = Some(args.get(i + 1)?.clone());
                i += 2;
            }
            "--activate" => {
                activate = true;
                i += 1;
            }
            _ => return None,
        }
    }
    Some((db, base?, new?, file?, activate))
}

/// `load-sample-rl07 [--db PATH]`: RL07 の架空のサンプルを足す（`migrate` してから `fixtures/sample_rl07.sql`）。
fn load_sample_rl07_command(args: &[String], now: &str, err: &mut dyn Write) -> i32 {
    let Some((db_arg, positional)) = parse_args(args) else {
        return usage(err);
    };
    if !positional.is_empty() {
        return usage(err);
    }
    let path = db_path(db_arg);
    let result = (|| -> Result<()> {
        let mut conn = open_migrated(&path, now)?;
        super::link::load_sample_rl07(&mut conn)
    })();
    match result {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `link-recordings [--db PATH]`: 録画の区切りを取引に結び付ける（RL07）。
///
/// 出力は `linked=N pending=N internal_only=N`（`cs_meeting_ambiguous` が 1 以上なら同じ行の末尾に足す）。
fn link_recordings_command(
    args: &[String],
    now: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let Some((db_arg, positional)) = parse_args(args) else {
        return usage(err);
    };
    if !positional.is_empty() {
        return usage(err);
    }
    let path = db_path(db_arg);
    let result = (|| -> Result<super::link::LinkSummary> {
        let mut conn = open_migrated(&path, now)?;
        super::link::link_segments(&mut conn, now)
    })();
    match result {
        Ok(summary) => {
            let mut line = format!(
                "linked={} pending={} internal_only={}",
                summary.linked, summary.pending, summary.internal_only
            );
            if summary.cs_meeting_ambiguous > 0 {
                line.push_str(&format!(
                    " cs_meeting_ambiguous={}",
                    summary.cs_meeting_ambiguous
                ));
            }
            let _ = writeln!(out, "{line}");
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `link-set` の引数（`--internal` は値を取らない）。
struct LinkSetArgs {
    db: Option<String>,
    segment_id: i64,
    deal_id: Option<i64>,
    member_id: String,
}

/// `link-set` の引数を読む。不足・重複・知らない引数・整数として読めない値・`--deal` と `--internal` の
/// 両方（どちらも無い）は `None`。
fn parse_link_set_args(args: &[String]) -> Option<LinkSetArgs> {
    let mut db = None;
    let mut segment = None;
    let mut deal = None;
    let mut internal = false;
    let mut member = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--internal" => {
                if internal {
                    return None;
                }
                internal = true;
                i += 1;
                continue;
            }
            "--db" if db.is_none() => db = Some(args.get(i + 1)?.clone()),
            "--segment" if segment.is_none() => {
                segment = Some(args.get(i + 1)?.parse::<i64>().ok()?)
            }
            "--deal" if deal.is_none() => deal = Some(args.get(i + 1)?.parse::<i64>().ok()?),
            "--member" if member.is_none() => member = Some(args.get(i + 1)?.clone()),
            _ => return None,
        }
        i += 2;
    }
    if internal == deal.is_some() {
        return None;
    }
    Some(LinkSetArgs {
        db,
        segment_id: segment?,
        deal_id: deal,
        member_id: member?,
    })
}

/// `link-set [--db PATH] --segment N (--deal N | --internal) --member M`: 人が区切りの結び付けを決める。
///
/// 出力は `segment_id=N status=linked|internal_only`。
fn link_set_command(args: &[String], now: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(parsed) = parse_link_set_args(args) else {
        let _ = writeln!(
            err,
            "引数が違う・足りません（link-set [--db PATH] --segment N (--deal N | --internal) --member M）"
        );
        return 2;
    };
    let path = db_path(parsed.db.clone());
    let result = (|| -> Result<()> {
        let mut conn = open_migrated(&path, now)?;
        super::link::set_link_manual(
            &mut conn,
            parsed.segment_id,
            parsed.deal_id,
            &parsed.member_id,
            now,
        )
    })();
    match result {
        Ok(()) => {
            let status = if parsed.deal_id.is_some() {
                "linked"
            } else {
                "internal_only"
            };
            let _ = writeln!(out, "segment_id={} status={status}", parsed.segment_id);
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// `export-links [--db PATH] --month YYYY-MM --out-dir DIR`: 録画と取引の結び付けの結果を書き出す（RL07）。
///
/// 出力は `segments=N deals=N`。DB は読み取り専用で開く。引数を読む段階で止まるものは 2、
/// 読んだあとの値の誤りとデータの誤りは 1（RL18 の決まり）。
fn export_links_command(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let usage_message =
        "引数が違う・足りません（export-links [--db PATH] --month YYYY-MM --out-dir DIR）";
    let Some(parsed) = parse_named_args(args, &["--month", "--out-dir"]) else {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    };
    if !parsed.positional.is_empty() {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    }
    let options = &parsed.options;
    let (Some(month), Some(out_dir)) = (
        option_value(options, "--month"),
        option_value(options, "--out-dir"),
    ) else {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    };
    let path = db_path(parsed.db);
    let result = read_only(&path, |conn| {
        super::link_export::export_links(conn, month, std::path::Path::new(out_dir))
    });
    match result {
        Ok(summary) => {
            let _ = writeln!(out, "segments={} deals={}", summary.segments, summary.deals);
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}

/// 録画と会議の案内の受け渡しを取り込む（RL40）。
///
/// 出力は `recordings_new=N recordings_updated=N participants=N hosts_unmapped=N invitations=N
/// invitations_missing_deal=N occurrences_without_time=N deal_names=N`（台帳にあって飛ばした受け渡しがあれば末尾に
/// ` skipped=zoom_meeting,hubspot_invitation`）。
/// 引数の不足・知らない引数・どちらのディレクトリも無いは 2、受け渡しの誤り・DB の誤りは 1（RL18 の決まり）。
fn meetings_import_command(
    args: &[String],
    now: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let usage_message = "引数が違う・足りません（meetings-import [--db PATH] [--recordings DIR] [--invitations DIR]）";
    let Some(parsed) = parse_named_args(args, &["--recordings", "--invitations"]) else {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    };
    if !parsed.positional.is_empty() {
        let _ = writeln!(err, "{usage_message}");
        return 2;
    }
    let recordings = option_value(&parsed.options, "--recordings").map(PathBuf::from);
    let invitations = option_value(&parsed.options, "--invitations").map(PathBuf::from);
    if recordings.is_none() && invitations.is_none() {
        let _ = writeln!(
            err,
            "--recordings か --invitations のどちらか（または両方）を指定してください"
        );
        return 2;
    }
    let path = db_path(parsed.db);
    let result = (|| -> Result<super::meeting_import::ImportSummary> {
        let mut conn = open_migrated(&path, now)?;
        super::meeting_import::import_meetings(
            &mut conn,
            recordings.as_deref(),
            invitations.as_deref(),
            now,
        )
    })();
    match result {
        Ok(summary) => {
            let mut line = format!(
                "recordings_new={} recordings_updated={} participants={} hosts_unmapped={} invitations={} invitations_missing_deal={} occurrences_without_time={} deal_names={}",
                summary.recordings_new,
                summary.recordings_updated,
                summary.participants,
                summary.hosts_unmapped,
                summary.invitations,
                summary.invitations_missing_deal,
                summary.occurrences_without_time,
                summary.deal_names
            );
            if !summary.skipped.is_empty() {
                line.push_str(&format!(" skipped={}", summary.skipped.join(",")));
            }
            let _ = writeln!(out, "{line}");
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{e:#}");
            1
        }
    }
}
