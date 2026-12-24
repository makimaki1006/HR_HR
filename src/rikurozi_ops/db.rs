//! 接続・マイグレーション・サンプルの読み込み。

use anyhow::{anyhow, bail, Result};
use rusqlite::{params, Connection};
use std::fs;
use std::path::Path;

use super::time;

/// マイグレーションの一覧。後のタスクが 1 行ずつ足す（番号の順に並べる）。
pub const MIGRATIONS: &[(&str, &str)] = &[
    ("0001_init", include_str!("migrations/0001_init.sql")),
    (
        "0002_fs_progress",
        include_str!("migrations/0002_fs_progress.sql"),
    ),
    ("0003_ingest", include_str!("migrations/0003_ingest.sql")),
    (
        "0004_funnel_rules",
        include_str!("migrations/0004_funnel_rules.sql"),
    ),
    (
        "0005_cs_engagement",
        include_str!("migrations/0005_cs_engagement.sql"),
    ),
    (
        "0006_cs_meetings",
        include_str!("migrations/0006_cs_meetings.sql"),
    ),
    (
        "0008_list_batch_detection",
        include_str!("migrations/0008_list_batch_detection.sql"),
    ),
    (
        "0009_cs_steps",
        include_str!("migrations/0009_cs_steps.sql"),
    ),
    (
        "0010_cs_meeting_held_marks",
        include_str!("migrations/0010_cs_meeting_held_marks.sql"),
    ),
    (
        "0011_org_exclusions",
        include_str!("migrations/0011_org_exclusions.sql"),
    ),
    (
        "0012_ingest_gap_fixes",
        include_str!("migrations/0012_ingest_gap_fixes.sql"),
    ),
    (
        "0013_batch_outcomes_view",
        include_str!("migrations/0013_batch_outcomes_view.sql"),
    ),
    (
        "0014_provisional_decisions",
        include_str!("migrations/0014_provisional_decisions.sql"),
    ),
    (
        "0015_batches_export",
        include_str!("migrations/0015_batches_export.sql"),
    ),
    (
        "0016_calls_check_export",
        include_str!("migrations/0016_calls_check_export.sql"),
    ),
    (
        "0017_stale_deals_export",
        include_str!("migrations/0017_stale_deals_export.sql"),
    ),
    (
        "0018_handoff_imports",
        include_str!("migrations/0018_handoff_imports.sql"),
    ),
    (
        "0019_meeting_levels",
        include_str!("migrations/0019_meeting_levels.sql"),
    ),
    (
        "0020_old_batches",
        include_str!("migrations/0020_old_batches.sql"),
    ),
    (
        "0021_stale_recent_days",
        include_str!("migrations/0021_stale_recent_days.sql"),
    ),
    (
        "0022_views_manage_only",
        include_str!("migrations/0022_views_manage_only.sql"),
    ),
    (
        "0023_quality_breakdown",
        include_str!("migrations/0023_quality_breakdown.sql"),
    ),
    (
        "0024_cs_export",
        include_str!("migrations/0024_cs_export.sql"),
    ),
    (
        "0025_pace_alerts_benchmarks",
        include_str!("migrations/0025_pace_alerts_benchmarks.sql"),
    ),
    (
        "0026_fs_exclude_ignore_spaces",
        include_str!("migrations/0026_fs_exclude_ignore_spaces.sql"),
    ),
    (
        "0027_jan_scope_narrowing",
        include_str!("migrations/0027_jan_scope_narrowing.sql"),
    ),
    (
        "0028_recordings",
        include_str!("migrations/0028_recordings.sql"),
    ),
    (
        "0029_meeting_won_counting",
        include_str!("migrations/0029_meeting_won_counting.sql"),
    ),
    (
        "0030_meeting_handoff",
        include_str!("migrations/0030_meeting_handoff.sql"),
    ),
    (
        "0031_cs_regular_meetings",
        include_str!("migrations/0031_cs_regular_meetings.sql"),
    ),
    (
        "0032_meeting_won_counting_owner",
        include_str!("migrations/0032_meeting_won_counting_owner.sql"),
    ),
    (
        "0033_cs_renewal_rounds",
        include_str!("migrations/0033_cs_renewal_rounds.sql"),
    ),
    (
        "0034_watch_rules",
        include_str!("migrations/0034_watch_rules.sql"),
    ),
    (
        "0035_renewal_deal_links",
        include_str!("migrations/0035_renewal_deal_links.sql"),
    ),
    (
        "0036_invitation_time_known",
        include_str!("migrations/0036_invitation_time_known.sql"),
    ),
];

/// 架空のサンプル（`src/rikurozi_ops/fixtures/sample.sql`）。
const SAMPLE_SQL: &str = include_str!("fixtures/sample.sql");

/// ファイルを開いて `PRAGMA foreign_keys = ON`。親ディレクトリが無ければ作る。
///
/// エラーにパス（入力）は出さない。SQLite が `file:...` を URI と解釈して別のファイルを開かないよう、
/// 絶対パスにしてから開く。rusqlite のエラー文にはパスが含まれるので、鎖につないで出力しない。
pub fn open(path: &Path) -> Result<Connection> {
    let path = std::path::absolute(path).map_err(|_| anyhow!("DB の場所を絶対パスにできません"))?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|_| anyhow!("DB の親ディレクトリを作成できません"))?;
        }
    }
    let conn =
        Connection::open(&path).map_err(|e| anyhow!("DB を開けません（{}）", sqlite_reason(&e)))?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .map_err(|e| anyhow!("DB の初期設定に失敗しました（{}）", sqlite_reason(&e)))?;
    Ok(conn)
}

/// メモリ上で開く（テスト用）。同じく `PRAGMA foreign_keys = ON`。
pub fn open_in_memory() -> Result<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    Ok(conn)
}

/// 未適用のマイグレーションを当てて、今回当てた `version` の一覧を返す。
pub fn migrate(conn: &mut Connection, now: &str) -> Result<Vec<String>> {
    migrate_with(conn, MIGRATIONS, now)
}

/// `migrations` のうち未適用のものだけを、名前の順に 1 つ 1 つトランザクションで当てる。
///
/// - `now` は `time::parse_utc` で検査する（形が違えばエラーで、何もしない）。
/// - 番号の大きいものが先に当たっていても、未適用の小さい番号は当てる。
/// - 途中で失敗したら、そのファイルの変更は残さない。
pub fn migrate_with(
    conn: &mut Connection,
    migrations: &[(&str, &str)],
    now: &str,
) -> Result<Vec<String>> {
    // 形が違えば、ops_schema_migrations を作る前に止める。
    time::parse_utc(now)?;

    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS ops_schema_migrations (
           version TEXT PRIMARY KEY NOT NULL,
           applied_at TEXT NOT NULL
         ) STRICT;",
    )?;

    let mut names: Vec<&str> = migrations.iter().map(|(name, _)| *name).collect();
    names.sort_unstable();

    let mut applied = Vec::new();
    for name in names {
        let already: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM ops_schema_migrations WHERE version = ?1)",
            params![name],
            |row| row.get(0),
        )?;
        if already {
            continue;
        }
        let sql = migrations
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, sql)| *sql)
            .unwrap_or_default();

        let tx = conn.transaction()?;
        tx.execute_batch(sql).map_err(|e| {
            anyhow!(
                "マイグレーション {name} を当てられません（{}）",
                sqlite_reason(&e)
            )
        })?;
        tx.execute(
            "INSERT INTO ops_schema_migrations (version, applied_at) VALUES (?1, ?2)",
            params![name, now],
        )?;
        tx.commit()?;
        applied.push(name.to_string());
    }
    Ok(applied)
}

/// 架空のサンプルを 1 トランザクションで入れる。
///
/// `ops_members` に 1 行でもあれば何もせず、エラーにする。
pub fn load_sample(conn: &mut Connection) -> Result<()> {
    let members: i64 = conn.query_row("SELECT COUNT(*) FROM ops_members", [], |row| row.get(0))?;
    if members > 0 {
        bail!("既にデータがあります（ops_members に {members} 行）");
    }

    let tx = conn.transaction()?;
    tx.execute_batch(SAMPLE_SQL)
        .map_err(|e| anyhow!("サンプルを読み込めません（{}）", sqlite_reason(&e)))?;
    tx.commit()?;
    Ok(())
}

/// rusqlite のエラーを定型の理由にする（SQL の本文・パス・SQLite のメッセージは出さない）。
///
/// SQLITE_ERROR（rusqlite の `Unknown`）は、入力の本文を出さずに「SQL の誤り」として種類だけを示す。
pub(super) fn sqlite_reason(e: &rusqlite::Error) -> String {
    use rusqlite::ErrorCode as Code;
    match e.sqlite_error_code() {
        Some(Code::Unknown) => "SQL の誤り（表・列の名前、構文）".to_string(),
        Some(Code::NotFound) => "対象が見つかりません".to_string(),
        Some(Code::CannotOpen) => "ファイルを開けません".to_string(),
        Some(Code::NotADatabase) => "DB ファイルではありません".to_string(),
        Some(Code::ReadOnly) => "読み取り専用です".to_string(),
        Some(Code::PermissionDenied) => "権限がありません".to_string(),
        Some(Code::ConstraintViolation) => "制約違反です".to_string(),
        Some(Code::DatabaseBusy) | Some(Code::DatabaseLocked) => "DB が使用中です".to_string(),
        Some(Code::DiskFull) => "ディスクの空きがありません".to_string(),
        Some(Code::SystemIoFailure) => "入出力の失敗です".to_string(),
        Some(_) => "SQLite のエラーです".to_string(),
        None => "SQLite 以外の失敗です".to_string(),
    }
}
