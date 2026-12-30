//! 3-1（毎朝の数を夜の機械へ移せる形）のテスト。
//!
//! - 値はすべて架空。シートの ID は `fictional-…` の形だけを使う（本物の ID は書かない）。
//! - DB の置き場所は一時ディレクトリ（絶対パス）を使う。`night-check` は DB を開かない。
//! - 設定は環境変数で読む。テストでは読む口を差し替える（`night::check`・`cli::night_check_with`）。

use super::{cli, night};
use night::{
    ENV_ALLOW_REAL_SHEET, ENV_DB_PATH, ENV_SHEET_COPY, ENV_SHEET_ID_MIN_LEN, ENV_SHEET_REAL,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use tempfile::TempDir;

/// 写しのシート（貼ってよい）。架空。
const COPY_A: &str = "fictional-copy-sheet-a";
const COPY_B: &str = "fictional-copy-sheet-b";
/// 本物のシート（貼ってはいけない）。架空。
const REAL_A: &str = "fictional-real-sheet-a";
const REAL_B: &str = "fictional-real-sheet-b";
/// 写しでも本物でもないシート。架空。
const UNKNOWN: &str = "fictional-unknown-sheet";
/// 本物の ID を 1 字だけ間違えたもの（架空）。
const REAL_A_TYPO: &str = "fictional-real-sheet-x";
/// 本物の ID を大文字小文字だけ変えたもの（架空）。
const REAL_A_UPPER: &str = "FICTIONAL-REAL-SHEET-A";
/// 本物の ID を URL で書いたもの（架空）。
const REAL_A_URL: &str = "https://docs.google.com/spreadsheets/d/fictional-real-sheet-a/edit";

/// テストに出てくる ID 全部（出力に ID が出ないことの確かめに使う）。
const ALL_IDS: [&str; 7] = [
    COPY_A,
    COPY_B,
    REAL_A,
    REAL_B,
    UNKNOWN,
    REAL_A_TYPO,
    REAL_A_UPPER,
];

/// 設定を読む口（環境変数の代わり）。
fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
        .collect();
    move |name| map.get(name).cloned()
}

/// 一時ディレクトリの中の DB の置き場所（絶対パス。ファイルは作らない）。
fn db_path(dir: &TempDir) -> String {
    dir.path().join("ops.db").to_str().unwrap().to_string()
}

/// 貼り先の設定ファイルを書く。`ids` の順に 1 枚ずつ。
fn write_config(dir: &TempDir, ids: &[&str]) -> PathBuf {
    let sheets: Vec<Value> = ids
        .iter()
        .map(|id| json!({"label": "貼り先", "view": "all", "spreadsheet_id": id}))
        .collect();
    write_config_value(dir, json!({"sheets": sheets}))
}

/// 設定ファイルの中身を指定して書く。
fn write_config_value(dir: &TempDir, value: Value) -> PathBuf {
    let path = dir.path().join("night-config.json");
    std::fs::write(&path, value.to_string()).unwrap();
    path
}

/// 写し 2 枚・本物 2 枚を環境変数に入れた読む口。
fn good_env(db: &str) -> impl Fn(&str) -> Option<String> {
    let copy = format!("{COPY_A},{COPY_B}");
    let real = format!("{REAL_A},{REAL_B}");
    env(&[
        (ENV_DB_PATH, db),
        (ENV_SHEET_COPY, copy.as_str()),
        (ENV_SHEET_REAL, real.as_str()),
    ])
}

/// 写し 2 枚・本物 2 枚に、本物のシートに貼る許可の設定を足した読む口。
fn env_with_allow(db: &str, allow: Option<&str>) -> impl Fn(&str) -> Option<String> {
    let copy = format!("{COPY_A},{COPY_B}");
    let real = format!("{REAL_A},{REAL_B}");
    let mut pairs: Vec<(&str, &str)> = vec![
        (ENV_DB_PATH, db),
        (ENV_SHEET_COPY, copy.as_str()),
        (ENV_SHEET_REAL, real.as_str()),
    ];
    if let Some(allow) = allow {
        pairs.push((ENV_ALLOW_REAL_SHEET, allow));
    }
    env(&pairs)
}

/// 写しの設定（COPY）と貼り先に本物の ID が入っていて、本物の設定（REAL）だけ間違っている形。
///
/// 設定ファイルを Mac から写して ID を差し替え忘れると、この形になる。
fn real_mistake_report(dir: &TempDir, real: &str) -> night::CheckReport {
    let db = db_path(dir);
    let config = write_config(dir, &[REAL_A]);
    night::check(
        env(&[
            (ENV_DB_PATH, db.as_str()),
            (ENV_SHEET_COPY, REAL_A),
            (ENV_SHEET_REAL, real),
        ]),
        &config,
    )
}

/// 止める理由の文に、ID が 1 つも入っていないこと。
fn assert_no_ids(texts: &[String]) {
    for text in texts {
        for id in ALL_IDS {
            assert!(!text.contains(id), "出力に ID が出ています（{id}）: {text}");
        }
    }
}

// ---------------------------------------------------------------------
// 設定の読み方（環境変数）
// ---------------------------------------------------------------------

#[test]
fn 写しのIDが無ければ止まる() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config(&dir, &[COPY_A]);

    let report = night::check(
        env(&[(ENV_DB_PATH, db.as_str()), (ENV_SHEET_REAL, REAL_A)]),
        &config,
    );

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains(ENV_SHEET_COPY));
    assert_no_ids(&report.problems);
}

#[test]
fn 写しのIDが空白だけなら止まる() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config(&dir, &[COPY_A]);

    let report = night::check(
        env(&[
            (ENV_DB_PATH, db.as_str()),
            (ENV_SHEET_COPY, " , ,"),
            (ENV_SHEET_REAL, REAL_A),
        ]),
        &config,
    );

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains(ENV_SHEET_COPY));
}

#[test]
fn 写しのIDが本物と同じなら止まる() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config(&dir, &[COPY_A]);
    let real = format!("{REAL_A},{REAL_B}");

    let report = night::check(
        env(&[
            (ENV_DB_PATH, db.as_str()),
            (ENV_SHEET_COPY, REAL_A),
            (ENV_SHEET_REAL, real.as_str()),
        ]),
        &config,
    );

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains("本物"));
    assert_no_ids(&report.problems);
}

#[test]
fn 本物のIDが無ければ止まる() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config(&dir, &[COPY_A]);

    let report = night::check(
        env(&[(ENV_DB_PATH, db.as_str()), (ENV_SHEET_COPY, COPY_A)]),
        &config,
    );

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains(ENV_SHEET_REAL));
    assert_no_ids(&report.problems);
}

#[test]
fn DBの置き場所が無ければ止まる() {
    let dir = TempDir::new().unwrap();
    let config = write_config(&dir, &[COPY_A]);

    let report = night::check(
        env(&[(ENV_SHEET_COPY, COPY_A), (ENV_SHEET_REAL, REAL_A)]),
        &config,
    );

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains(ENV_DB_PATH));
}

#[test]
fn DBの置き場所が相対パスなら止まる() {
    let dir = TempDir::new().unwrap();
    let config = write_config(&dir, &[COPY_A]);

    let report = night::check(
        env(&[
            (ENV_DB_PATH, "data/rikurozi_ops/mock.db"),
            (ENV_SHEET_COPY, COPY_A),
            (ENV_SHEET_REAL, REAL_A),
        ]),
        &config,
    );

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains("絶対パス"));
}

#[test]
fn DBの置き場所の親ディレクトリが無ければ止まる() {
    let dir = TempDir::new().unwrap();
    let config = write_config(&dir, &[COPY_A]);
    // 親ディレクトリが無いパス（ディスクが載っていない状態）。
    let db = dir
        .path()
        .join("no-such-dir")
        .join("ops.db")
        .to_str()
        .unwrap()
        .to_string();

    let report = night::check(
        env(&[
            (ENV_DB_PATH, db.as_str()),
            (ENV_SHEET_COPY, COPY_A),
            (ENV_SHEET_REAL, REAL_A),
        ]),
        &config,
    );

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains("親ディレクトリ"));
}

// ---------------------------------------------------------------------
// 貼り先（設定ファイル）
// ---------------------------------------------------------------------

#[test]
fn 全部写しなら通る() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config(&dir, &[COPY_A, COPY_B]);

    let report = night::check(good_env(&db), &config);

    assert!(report.is_ok(), "{:?}", report.problems);
    assert_eq!(
        report.ok_line(),
        "night-check ok db_path=absolute copy_ids=2 real_ids=2 targets=2 allow_real=off"
    );
    assert_no_ids(&[report.ok_line()]);
}

#[test]
fn 貼り先が1枚も無ければ止まる() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config(&dir, &[]);

    let report = night::check(good_env(&db), &config);

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains("貼り先が 1 枚もありません"));
}

#[test]
fn 設定ファイルにsheetsが無ければ止まる() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config_value(&dir, json!({}));

    let report = night::check(good_env(&db), &config);

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains("sheets"));
}

#[test]
fn 設定ファイルが読めなければ止まる() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let missing = dir.path().join("no-such-config.json");

    let report = night::check(good_env(&db), &missing);

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains("読めません"));
}

#[test]
fn 設定ファイルがJSONでなければ止まる() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = dir.path().join("broken.json");
    std::fs::write(&config, "{").unwrap();

    let report = night::check(good_env(&db), &config);

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains("JSON"));
}

#[test]
fn 貼り先のIDが無ければ止まる() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    // ID を書かない（貼り付けの道具は新しいシートを作る）。
    let config = write_config_value(
        &dir,
        json!({"sheets": [{"label": "貼り先", "view": "all", "title": "試しのシート"}]}),
    );

    let report = night::check(good_env(&db), &config);

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains("1 枚目"));
    assert!(report.problems[0].contains("ID がありません"));
}

#[test]
fn 貼り先が写しでなければ止まる() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config(&dir, &[UNKNOWN]);

    let report = night::check(good_env(&db), &config);

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains("写しのシートではありません"));
    assert_no_ids(&report.problems);
}

#[test]
fn 貼り先が本物なら止まる() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config(&dir, &[REAL_B]);

    let report = night::check(good_env(&db), &config);

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains("本物のシートです"));
    assert_no_ids(&report.problems);
}

#[test]
fn 複数の貼り先のうち1枚だけ本物でも止まる() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config(&dir, &[COPY_A, REAL_A, COPY_B]);

    let report = night::check(good_env(&db), &config);

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains("2 枚目"));
    assert!(report.problems[0].contains("本物のシートです"));
    assert_no_ids(&report.problems);
}

#[test]
fn 止めるときは複数の理由をまとめて出す() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config_value(
        &dir,
        json!({"sheets": [
            {"label": "貼り先", "view": "all"},
            {"label": "貼り先", "view": "all", "spreadsheet_id": REAL_A},
            {"label": "貼り先", "view": "all", "spreadsheet_id": UNKNOWN},
        ]}),
    );

    let report = night::check(good_env(&db), &config);

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 3);
    assert!(report.problems[0].contains("1 枚目"));
    assert!(report.problems[1].contains("2 枚目"));
    assert!(report.problems[2].contains("3 枚目"));
    assert_no_ids(&report.problems);
}

// ---------------------------------------------------------------------
// 本物の ID の書き間違いと、ID の形（2026-12-30 のレビュー）
// ---------------------------------------------------------------------

#[test]
fn 本物のIDがURLなら比べずに止める() {
    let dir = TempDir::new().unwrap();
    let report = real_mistake_report(&dir, REAL_A_URL);

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains(ENV_SHEET_REAL));
    assert!(report.problems[0].contains("比べずに止めます"));
    assert_no_ids(&report.problems);
}

#[test]
fn 本物のIDが大文字小文字違いなら止める() {
    let dir = TempDir::new().unwrap();
    let report = real_mistake_report(&dir, REAL_A_UPPER);

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains(ENV_SHEET_COPY));
    assert!(report.problems[0].contains("本物"));
    assert_no_ids(&report.problems);
}

#[test]
fn 本物のIDが1字違うと止められない_残る穴() {
    // 形も数も正しいので、形と完全一致の比べでは見つからない（手順書 9 章の穴）。
    // 貼る直前にシートの名前を読む確かめを入れるまでの間、この穴は残る。
    let dir = TempDir::new().unwrap();
    let report = real_mistake_report(&dir, REAL_A_TYPO);

    assert!(report.is_ok(), "{:?}", report.problems);
    assert_no_ids(&[report.ok_line()]);
}

#[test]
fn 本物のIDが1枚だけだと止められない_残る穴() {
    // 本物 2 枚のうち 1 枚だけ REAL に入れ、もう 1 枚の本物が COPY と貼り先にある形。
    // REAL にもう 1 枚を足せば、写しと本物の重なりとして止まる（REAL は 2 枚とも入れる）。
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config(&dir, &[COPY_A, REAL_B]);
    let copy = format!("{COPY_A},{REAL_B}");

    let report = night::check(
        env(&[
            (ENV_DB_PATH, db.as_str()),
            (ENV_SHEET_COPY, copy.as_str()),
            (ENV_SHEET_REAL, REAL_A),
        ]),
        &config,
    );

    assert!(report.is_ok(), "{:?}", report.problems);
}

#[test]
fn 本物のIDを2枚とも入れると止まる() {
    // 上の穴は、REAL に 2 枚とも入れれば写しと本物の重なりとして止まる。
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config(&dir, &[COPY_A, REAL_B]);
    let copy = format!("{COPY_A},{REAL_B}");
    let real = format!("{REAL_A},{REAL_B}");

    let report = night::check(
        env(&[
            (ENV_DB_PATH, db.as_str()),
            (ENV_SHEET_COPY, copy.as_str()),
            (ENV_SHEET_REAL, real.as_str()),
        ]),
        &config,
    );

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains(ENV_SHEET_COPY));
    assert_no_ids(&report.problems);
}

#[test]
fn COPYとREALを入れ替えると止められない_残る穴() {
    // 入れ替え（COPY に本物、REAL に写し）も、形では見つからない（手順書 9 章の穴）。
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config(&dir, &[REAL_A, REAL_B]);
    let copy = format!("{REAL_A},{REAL_B}");
    let real = format!("{COPY_A},{COPY_B}");

    let report = night::check(
        env(&[
            (ENV_DB_PATH, db.as_str()),
            (ENV_SHEET_COPY, copy.as_str()),
            (ENV_SHEET_REAL, real.as_str()),
        ]),
        &config,
    );

    assert!(report.is_ok(), "{:?}", report.problems);
}

#[test]
fn 写しのIDがURLなら止める() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config(&dir, &[COPY_A]);

    let report = night::check(
        env(&[
            (ENV_DB_PATH, db.as_str()),
            (
                ENV_SHEET_COPY,
                "https://docs.google.com/spreadsheets/d/fictional-copy-sheet-a/edit",
            ),
            (ENV_SHEET_REAL, REAL_A),
        ]),
        &config,
    );

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains(ENV_SHEET_COPY));
    assert_no_ids(&report.problems);
}

#[test]
fn 写しのIDが短すぎたら止める() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config(&dir, &[COPY_A]);

    let report = night::check(
        env(&[
            (ENV_DB_PATH, db.as_str()),
            (ENV_SHEET_COPY, "copy-a"),
            (ENV_SHEET_REAL, REAL_A),
        ]),
        &config,
    );

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains(ENV_SHEET_COPY));
    assert!(report.problems[0].contains("短すぎます"));
}

#[test]
fn 貼り先のIDに空白が混じったら止める() {
    // 貼り付けの道具は空白つきの ID をそのまま使うので、night-check 側で止める。
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config_value(
        &dir,
        json!({"sheets": [{"label": "貼り先", "view": "all", "spreadsheet_id": " fictional-copy-sheet-a"}]}),
    );

    let report = night::check(good_env(&db), &config);

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains("1 枚目"));
    assert!(report.problems[0].contains("形が違います"));
    assert_no_ids(&report.problems);
}

#[test]
fn IDの最小の長さは設定で変えられる() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config(&dir, &[COPY_A]);

    // 22 字の ID は、既定（20 字）では通るが、30 字を指定すると短すぎるとして止まる。
    let report = night::check(
        env(&[
            (ENV_DB_PATH, db.as_str()),
            (ENV_SHEET_COPY, COPY_A),
            (ENV_SHEET_REAL, REAL_A),
            (ENV_SHEET_ID_MIN_LEN, "30"),
        ]),
        &config,
    );
    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains(ENV_SHEET_COPY));
    assert!(report.problems[0].contains("短すぎます"));

    // 10 字を指定すれば通る。
    let report = night::check(
        env(&[
            (ENV_DB_PATH, db.as_str()),
            (ENV_SHEET_COPY, COPY_A),
            (ENV_SHEET_REAL, REAL_A),
            (ENV_SHEET_ID_MIN_LEN, "10"),
        ]),
        &config,
    );
    assert!(report.is_ok(), "{:?}", report.problems);
}

#[test]
fn IDの最小の長さが無効な値なら止める() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config(&dir, &[COPY_A]);

    for value in ["0", "-1", "abc", "1.5", "20字"] {
        let report = night::check(
            env(&[
                (ENV_DB_PATH, db.as_str()),
                (ENV_SHEET_COPY, COPY_A),
                (ENV_SHEET_REAL, REAL_A),
                (ENV_SHEET_ID_MIN_LEN, value),
            ]),
            &config,
        );
        assert!(!report.is_ok(), "{value}");
        assert_eq!(report.problems.len(), 1, "{value}");
        assert!(report.problems[0].contains(ENV_SHEET_ID_MIN_LEN), "{value}");
    }
}

// ---------------------------------------------------------------------
// 本物のシートに貼る許可（切り替えのときにだけ入れる設定）
// ---------------------------------------------------------------------

#[test]
fn 本物のシートは許可の設定が無いと必ず止まる() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config(&dir, &[REAL_A]);

    // `1` 以外（未設定・0・true・on・空・空白つき・11）では、本物のシートは必ず止まる。
    for allow in [
        None,
        Some("0"),
        Some("true"),
        Some("on"),
        Some(""),
        Some(" 1"),
        Some("1 "),
        Some("11"),
    ] {
        let report = night::check(env_with_allow(&db, allow), &config);
        assert!(!report.is_ok(), "{allow:?}");
        assert_eq!(report.problems.len(), 1, "{allow:?}");
        assert!(report.problems[0].contains("本物のシートです"), "{allow:?}");
        assert!(!report.allow_real_sheet, "{allow:?}");
        assert_no_ids(&report.problems);
    }
}

#[test]
fn 許可の設定が1のときだけ本物のシートに貼れる() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config(&dir, &[REAL_A]);

    let report = night::check(env_with_allow(&db, Some("1")), &config);

    assert!(report.is_ok(), "{:?}", report.problems);
    assert!(report.allow_real_sheet);
    assert_eq!(
        report.ok_line(),
        "night-check ok db_path=absolute copy_ids=2 real_ids=2 targets=1 allow_real=on"
    );
    assert_no_ids(&[report.ok_line()]);
}

#[test]
fn 許可の設定があっても写しでも本物でもないシートは止まる() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config(&dir, &[UNKNOWN]);

    let report = night::check(env_with_allow(&db, Some("1")), &config);

    assert!(!report.is_ok());
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].contains("写しのシートではありません"));
}

// ---------------------------------------------------------------------
// CLI（`night-check`）
// ---------------------------------------------------------------------

#[test]
fn night_checkは引数が足りなければ使い方() {
    let mut out: Vec<u8> = Vec::new();
    let mut err: Vec<u8> = Vec::new();

    let code = cli::night_check_with(&[], env(&[]), &mut out, &mut err);

    assert_eq!(code, 2);
    assert!(out.is_empty());
    assert!(String::from_utf8(err)
        .unwrap()
        .contains("night-check --paste-config PATH"));
}

#[test]
fn night_checkは_dbやほかの引数を受けない() {
    for args in [
        vec!["--db".to_string(), "/tmp/ops.db".to_string()],
        vec![
            "--paste-config".to_string(),
            "a.json".to_string(),
            "--db".to_string(),
            "/tmp/ops.db".to_string(),
        ],
        vec!["--paste-config".to_string()],
        vec![
            "--paste-config".to_string(),
            "a.json".to_string(),
            "--paste-config".to_string(),
            "b.json".to_string(),
        ],
        vec!["a.json".to_string()],
    ] {
        let mut out: Vec<u8> = Vec::new();
        let mut err: Vec<u8> = Vec::new();
        let code = cli::night_check_with(&args, env(&[]), &mut out, &mut err);
        assert_eq!(code, 2, "{args:?}");
        assert!(out.is_empty(), "{args:?}");
    }
}

#[test]
fn night_checkは通れば0で枚数だけ出す() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    let config = write_config(&dir, &[COPY_A, COPY_B]);
    let mut out: Vec<u8> = Vec::new();
    let mut err: Vec<u8> = Vec::new();

    let code = cli::night_check_with(
        &[
            "--paste-config".to_string(),
            config.to_str().unwrap().to_string(),
        ],
        good_env(&db),
        &mut out,
        &mut err,
    );

    assert_eq!(code, 0);
    let stdout = String::from_utf8(out).unwrap();
    assert_eq!(
        stdout,
        "night-check ok db_path=absolute copy_ids=2 real_ids=2 targets=2 allow_real=off\n"
    );
    assert!(err.is_empty());
    assert_no_ids(&[stdout]);
}

#[test]
fn night_checkは止めれば1で理由を出す() {
    let dir = TempDir::new().unwrap();
    let db = db_path(&dir);
    // 写しの ID を入れ忘れた設定（貼り先は本物）。
    let config = write_config(&dir, &[REAL_A]);
    let mut out: Vec<u8> = Vec::new();
    let mut err: Vec<u8> = Vec::new();

    let code = cli::night_check_with(
        &[
            "--paste-config".to_string(),
            config.to_str().unwrap().to_string(),
        ],
        env(&[(ENV_DB_PATH, db.as_str()), (ENV_SHEET_REAL, REAL_A)]),
        &mut out,
        &mut err,
    );

    assert_eq!(code, 1);
    assert!(out.is_empty());
    let stderr = String::from_utf8(err).unwrap();
    assert!(stderr.contains(ENV_SHEET_COPY));
    assert!(stderr.lines().all(|line| line.starts_with("night-check: ")));
    assert_no_ids(&[stderr]);
}
