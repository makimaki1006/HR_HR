//! RL20 のテスト。
//!
//! テストごとに一時ディレクトリの DB を作る。サンプルの値はすべて架空
//! （仕様書 `docs/rikurozi_ops/tasks/RL20-batches-csv-member-and-data-from.md` の期待値）。
//!
//! - DB は RL14 の `batches_db` と同じ並び（`db::open` → `db::migrate` → `db::load_sample`
//!   → `cli::load_sample_rl02` → 2027-02 の暦を足す）。`tests_rl14.rs` の組み立ての関数は
//!   private なので、並びを写している。
//! - `month` = `2027-02`、`as_of` = `2027-02-28`。
//! - サンプルの回: 回 1（2027-01-04・`m-002` と `m-003`・`hubspot_import:サンプル取り込み_2027-01`）、
//!   回 2（2027-01-04・`m-004`・`hubspot_pipeline:753186575`）、
//!   回 3（2027-02-01・`m-002`・`hubspot_import:サンプル取り込み_2027-01`）。

use super::{cli, db, summary_export};
use rusqlite::{params, Connection};
use std::fs;
use std::path::{Path, PathBuf};

/// `migrate`・RL02 のサンプルを入れるときの `now`（RL14 と同じ）。
const NOW_RL02: &str = "2027-01-31T00:00:00Z";

/// `batches.csv` の見出し（RL20 で後ろに 2 列足した 11 列）。
const BATCHES_HEADER: &str = "batch_id,distributed_on,closes_on,deals_total,deals_called,deals_contact_only,appointments,meetings_held,won,member_id,list_key";

/// 設定 `list_batch.export_from` のキー。
const KEY_EXPORT_FROM: &str = "list_batch.export_from";

/// テスト 2 で足す、引用符の必要なリストの `list_key`（`,` と `"` を含む）。
const QUOTED_LIST_KEY: &str = "hubspot_import:サンプル,\"物流\"";

// ---------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------

/// 2027-02 の暦（28 日。2027-02-01 は月曜日。土日は休み）。
fn add_february_calendar(conn: &Connection) {
    for day in 1..=28 {
        // 0 = 月曜 … 5 = 土曜、6 = 日曜。
        let weekday = (day - 1) % 7;
        let is_business_day = i64::from(weekday < 5);
        conn.execute(
            "INSERT INTO ops_calendar_days (day, month, is_business_day, note)
             VALUES (?1, '2027-02', ?2, NULL)",
            params![format!("2027-02-{day:02}"), is_business_day],
        )
        .unwrap();
    }
}

/// RL14 のテスト B と同じ DB（配布の回 1・2・3）。
fn batches_db(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("ops.db");
    {
        let mut conn = db::open(&path).unwrap();
        db::migrate(&mut conn, NOW_RL02).unwrap();
        db::load_sample(&mut conn).unwrap();
        cli::load_sample_rl02(&mut conn).unwrap();
        add_february_calendar(&conn);
    }
    path
}

/// 回を 2 つ `ops_list_batches`・`ops_list_batch_deals` に直接足す
/// （配った日は 2027-02-01、`closes_on` は NULL）。
///
/// - 回 4: 取引の `member_id` が NULL と `m-002`（NULL でない値は 1 種類）。
///   リストは `list_key` に `,` と `"` を含む新しいリスト。
/// - 回 5: 取引の `member_id` がすべて NULL。リストはサンプルのリスト 1。
///
/// 足す取引はどの回にも入っていない架空の取引で、架電も出来事も無い。
fn add_extra_batches(conn: &Connection) {
    conn.execute(
        "INSERT INTO ops_lists (list_key, name, segment) VALUES (?1, '架空のリスト_引用符', NULL)",
        params![QUOTED_LIST_KEY],
    )
    .unwrap();
    let quoted_list_id = conn.last_insert_rowid();

    // 回 5 の batch_key は、リスト 1 の回 3（`2027-02`）と重ならないようにする。
    for (batch_id, list_id, batch_key) in [(4, quoted_list_id, "2027-02"), (5, 1, "rl20-2027-02")] {
        conn.execute(
            "INSERT INTO ops_list_batches (batch_id, list_id, batch_key, distributed_on, closes_on)
             VALUES (?1, ?2, ?3, '2027-02-01', NULL)",
            params![batch_id, list_id, batch_key],
        )
        .unwrap();
    }

    for deal_id in [101, 102, 103, 104] {
        conn.execute(
            "INSERT INTO ops_deals (deal_id, hubspot_deal_id, name, pipeline, stage, created_at)
             VALUES (?1, ?2, ?3, 'default', 'appointmentscheduled', '2027-02-01T00:00:00Z')",
            params![
                deal_id,
                format!("rl20-d-{deal_id}"),
                format!("架空取引_{deal_id}")
            ],
        )
        .unwrap();
    }

    // 回 4: NULL と m-002。
    for (deal_id, member_id) in [(101, None), (102, Some("m-002"))] {
        conn.execute(
            "INSERT INTO ops_list_batch_deals (batch_id, deal_id, member_id) VALUES (4, ?1, ?2)",
            params![deal_id, member_id],
        )
        .unwrap();
    }
    // 回 5: すべて NULL。
    for deal_id in [103, 104] {
        conn.execute(
            "INSERT INTO ops_list_batch_deals (batch_id, deal_id, member_id) VALUES (5, ?1, NULL)",
            params![deal_id],
        )
        .unwrap();
    }
}

/// CSV を読んで行にする（先頭の BOM は取り除く。BOM が無ければ失敗）。
fn read_csv(path: &Path) -> Vec<String> {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert!(
        bytes.len() >= 3 && bytes[..3] == [0xEF, 0xBB, 0xBF],
        "{}: 先頭に BOM が無い",
        path.display()
    );
    let text = String::from_utf8(bytes[3..].to_vec()).unwrap();
    text.lines().map(str::to_string).collect()
}

/// 1 行を CSV の欄にする（引用符で囲まれた欄の中の `,` は区切りにしない。`""` は 1 つの `"`）。
fn csv_fields(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                current.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => fields.push(std::mem::take(&mut current)),
            _ => current.push(c),
        }
    }
    fields.push(current);
    fields
}

/// `batches.csv` の `batch_id` の行（見出しを除く）。
fn batch_row(lines: &[String], batch_id: &str) -> Vec<String> {
    lines
        .iter()
        .skip(1)
        .map(|line| csv_fields(line))
        .find(|fields| fields[0] == batch_id)
        .unwrap_or_else(|| panic!("回 {batch_id} の行が無い: {lines:?}"))
}

fn export(path: &Path, out_dir: &Path) -> summary_export::SummaryExport {
    let conn = db::open(path).unwrap();
    summary_export::export_summary(&conn, "2027-02", "2027-02-28", out_dir).unwrap()
}

fn set_export_from(path: &Path, value: &str) {
    let conn = db::open(path).unwrap();
    conn.execute(
        "UPDATE ops_settings SET value = ?1 WHERE key = ?2",
        params![value, KEY_EXPORT_FROM],
    )
    .unwrap();
}

fn run_cli(args: &[&str], now: &str) -> (i32, String, String) {
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = cli::run(&args, now, &mut out, &mut err);
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

// ---------------------------------------------------------------------
// 1. 配った相手とリストの列
// ---------------------------------------------------------------------

/// 1. 見出しが 11 列。後ろの 2 列が、回 1 は空と `hubspot_import:サンプル取り込み_2027-01`、
///    回 2 は `m-004` と `hubspot_pipeline:753186575`、回 3 は `m-002` と
///    `hubspot_import:サンプル取り込み_2027-01`。前の 9 列は RL20 の前の値のまま。
#[test]
fn batches_csv_に配った相手とリストの列が出る() {
    let dir = tempfile::tempdir().unwrap();
    let path = batches_db(&dir);
    let out = dir.path().join("out");
    let summary = export(&path, &out);

    assert_eq!(summary.batches, 3);
    let lines = read_csv(&out.join("batches.csv"));
    assert_eq!(
        lines,
        vec![
            BATCHES_HEADER.to_string(),
            "1,2027-01-04,2027-02-01,4,4,0,1,1,0,,hubspot_import:サンプル取り込み_2027-01"
                .to_string(),
            "2,2027-01-04,2027-02-01,1,1,0,1,1,1,m-004,hubspot_pipeline:753186575".to_string(),
            "3,2027-02-01,,2,2,1,0,0,0,m-002,hubspot_import:サンプル取り込み_2027-01".to_string(),
        ]
    );

    // 後ろの 2 列だけを取り出しても同じ。
    assert_eq!(
        &batch_row(&lines, "1")[9..],
        &[
            "".to_string(),
            "hubspot_import:サンプル取り込み_2027-01".to_string()
        ]
    );
    assert_eq!(
        &batch_row(&lines, "2")[9..],
        &[
            "m-004".to_string(),
            "hubspot_pipeline:753186575".to_string()
        ]
    );
    assert_eq!(
        &batch_row(&lines, "3")[9..],
        &[
            "m-002".to_string(),
            "hubspot_import:サンプル取り込み_2027-01".to_string()
        ]
    );
}

/// 2. 手で足した回: `member_id` が NULL と `m-002` の回は `m-002`、すべて NULL の回は空。
///    `list_key` に `,` と `"` を含むリストは、`csv_field` で囲まれて 1 列として読める。
#[test]
fn member_id_は1種類だけなら値_2種類以上と0種類なら空() {
    let dir = tempfile::tempdir().unwrap();
    let path = batches_db(&dir);
    {
        let conn = db::open(&path).unwrap();
        add_extra_batches(&conn);
    }
    let out = dir.path().join("out");
    export(&path, &out);

    let lines = read_csv(&out.join("batches.csv"));
    assert_eq!(lines[0], BATCHES_HEADER);

    // 回 4: NULL と m-002 の 2 取引。NULL でない値は 1 種類なので m-002。
    let row4 = batch_row(&lines, "4");
    assert_eq!(row4.len(), 11, "{row4:?}");
    assert_eq!(row4[9], "m-002");
    assert_eq!(row4[10], QUOTED_LIST_KEY);
    // 生の行では引用符で囲まれ、`"` は 2 つになる。
    assert!(
        lines.iter().any(|line| line
            == "4,2027-02-01,,2,0,0,0,0,0,m-002,\"hubspot_import:サンプル,\"\"物流\"\"\""),
        "{lines:?}"
    );

    // 回 5: すべて NULL。0 種類なので空。
    let row5 = batch_row(&lines, "5");
    assert_eq!(row5.len(), 11, "{row5:?}");
    assert_eq!(row5[9], "");
    assert_eq!(row5[10], "hubspot_import:サンプル取り込み_2027-01");

    // 回 1 は 2 種類（m-002・m-003）なので空のまま。
    assert_eq!(batch_row(&lines, "1")[9], "");
}

// ---------------------------------------------------------------------
// 2. データの無い時期の回を外す（設定 `list_batch.export_from`、[仮]）
// ---------------------------------------------------------------------

/// 3. 設定が空（既定）のとき、行は回 1・2・3 とテスト 2 で足した回で、RL20 の前と同じ。
#[test]
fn 設定が空なら_行はrl20の前と同じ() {
    let dir = tempfile::tempdir().unwrap();
    let path = batches_db(&dir);
    {
        let conn = db::open(&path).unwrap();
        add_extra_batches(&conn);
        assert_eq!(
            conn.query_row(
                "SELECT value FROM ops_settings WHERE key = ?1",
                params![KEY_EXPORT_FROM],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
            ""
        );
    }
    let out = dir.path().join("out");
    let summary = export(&path, &out);

    assert_eq!(summary.batches, 5);
    assert_eq!(
        read_csv(&out.join("batches.csv")),
        vec![
            BATCHES_HEADER.to_string(),
            "1,2027-01-04,2027-02-01,4,4,0,1,1,0,,hubspot_import:サンプル取り込み_2027-01"
                .to_string(),
            "2,2027-01-04,2027-02-01,1,1,0,1,1,1,m-004,hubspot_pipeline:753186575".to_string(),
            "3,2027-02-01,,2,2,1,0,0,0,m-002,hubspot_import:サンプル取り込み_2027-01".to_string(),
            "4,2027-02-01,,2,0,0,0,0,0,m-002,\"hubspot_import:サンプル,\"\"物流\"\"\"".to_string(),
            "5,2027-02-01,,2,0,0,0,0,0,,hubspot_import:サンプル取り込み_2027-01".to_string(),
        ]
    );
}

/// 4. 設定を `2027-02-01` にすると、回 1・回 2（配った日 2027-01-04）の行が無くなり、
///    回 3（配った日がちょうど 2027-02-01）は残る。残った行の値は 3 と同じ。
///    `progress.csv`・`cs.csv`・`metrics.csv`・`calls_source.csv` は 3 と同じ中身。外した回は DB に残る。
#[test]
fn 設定の値より前に配った回が外れる() {
    let dir = tempfile::tempdir().unwrap();
    let path = batches_db(&dir);
    {
        let conn = db::open(&path).unwrap();
        add_extra_batches(&conn);
    }

    // 既定（空）で書き出したもの。
    let out_empty = dir.path().join("out-empty");
    export(&path, &out_empty);

    set_export_from(&path, "2027-02-01");
    let out_from = dir.path().join("out-from");
    let summary = export(&path, &out_from);

    assert_eq!(summary.batches, 3);
    let before = read_csv(&out_empty.join("batches.csv"));
    let after = read_csv(&out_from.join("batches.csv"));
    assert_eq!(
        after,
        vec![
            BATCHES_HEADER.to_string(),
            "3,2027-02-01,,2,2,1,0,0,0,m-002,hubspot_import:サンプル取り込み_2027-01".to_string(),
            "4,2027-02-01,,2,0,0,0,0,0,m-002,\"hubspot_import:サンプル,\"\"物流\"\"\"".to_string(),
            "5,2027-02-01,,2,0,0,0,0,0,,hubspot_import:サンプル取り込み_2027-01".to_string(),
        ]
    );
    // 残った行の値は、既定で書き出した行と同じ。
    for batch_id in ["3", "4", "5"] {
        assert_eq!(batch_row(&after, batch_id), batch_row(&before, batch_id));
    }

    // ほかの 4 つのファイルは、既定で書き出したものと同じ中身。
    for name in ["progress.csv", "cs.csv", "metrics.csv", "calls_source.csv"] {
        assert_eq!(
            fs::read(out_from.join(name)).unwrap(),
            fs::read(out_empty.join(name)).unwrap(),
            "{name}"
        );
    }

    // 外した回は DB から消さない（5 つの回のまま）。
    let conn = db::open(&path).unwrap();
    let batches: i64 = conn
        .query_row("SELECT COUNT(*) FROM ops_list_batches", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(batches, 5);
}

/// 5. 設定を `2027/02/01` にすると、設定の名前を含む文のエラーで何も書かない。
///    行を消したときも同じ。CLI の `export-summary` は終了コード 1。
#[test]
fn 設定の形が違えば_何も書かない() {
    let dir = tempfile::tempdir().unwrap();
    let path = batches_db(&dir);

    // 形が違う値。
    set_export_from(&path, "2027/02/01");
    {
        let conn = db::open(&path).unwrap();
        let out = dir.path().join("out-shape");
        let error = summary_export::export_summary(&conn, "2027-02", "2027-02-28", &out)
            .unwrap_err()
            .to_string();
        assert!(error.contains(KEY_EXPORT_FROM), "{error}");
        assert!(!out.exists(), "設定の形が違うのに書いた");
    }
    let out = dir.path().join("out-cli-shape");
    let (code, stdout, stderr) = run_cli(
        &[
            "export-summary",
            "--db",
            path.to_str().unwrap(),
            "--month",
            "2027-02",
            "--as-of",
            "2027-02-28",
            "--out-dir",
            out.to_str().unwrap(),
        ],
        NOW_RL02,
    );
    assert_eq!(code, 1, "{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains(KEY_EXPORT_FROM), "{stderr}");
    assert!(!out.exists(), "設定の形が違うのに書いた");

    // 行が無い。
    {
        let conn = db::open(&path).unwrap();
        conn.execute(
            "DELETE FROM ops_settings WHERE key = ?1",
            params![KEY_EXPORT_FROM],
        )
        .unwrap();
        let out = dir.path().join("out-missing");
        let error = summary_export::export_summary(&conn, "2027-02", "2027-02-28", &out)
            .unwrap_err()
            .to_string();
        assert!(error.contains(KEY_EXPORT_FROM), "{error}");
        assert!(!out.exists(), "設定が無いののに書いた");
    }
    let out = dir.path().join("out-cli-missing");
    let (code, stdout, stderr) = run_cli(
        &[
            "export-summary",
            "--db",
            path.to_str().unwrap(),
            "--month",
            "2027-02",
            "--as-of",
            "2027-02-28",
            "--out-dir",
            out.to_str().unwrap(),
        ],
        NOW_RL02,
    );
    assert_eq!(code, 1, "{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains(KEY_EXPORT_FROM), "{stderr}");
    assert!(!out.exists(), "設定が無いののに書いた");
}
