//! 夜の機械で毎朝の数を動かすときの設定の読み方（3-1）。
//!
//! 決まり:
//!
//! - 設定は環境変数で読む。鍵の値やシートの ID は、コードにも docs にも書かない。
//! - 本物のシートに貼る道は、設定の間違いで開かない。貼る前に `night-check` を通す。
//! - 本物のシートに貼ってよいのは、オーナーの了承の後に `RIKUROZI_OPS_ALLOW_REAL_SHEET=1` を
//!   足したときだけ。その設定が無い間は、`RIKUROZI_OPS_SHEET_REAL` に正しく入っている本物の
//!   シートなら必ず止める（REAL の書き間違いで開く穴は `docs/rikurozi_ops/night-machine.md` 9.1）。
//! - シートの ID は形を確かめてから比べる。形が違うもの（URL など）は比べずに止める。
//! - 出力（標準出力・標準エラー）にもシートの ID は出さない。出すのは枚数と理由だけ。
//!
//! 手順と設定の一覧は `docs/rikurozi_ops/night-machine.md`。
//! ここで作るのは「設定の読み方」と「貼る前の確かめ」だけで、DB は開かない。

use anyhow::{anyhow, bail, Result};
use std::path::{Path, PathBuf};

/// DB の置き場所（ディスクのパス 1 つ。絶対パス）。
pub const ENV_DB_PATH: &str = "RIKUROZI_OPS_DB_PATH";
/// 試しの貼り先として使ってよい写しのシートの ID（カンマ区切り）。
pub const ENV_SHEET_COPY: &str = "RIKUROZI_OPS_SHEET_COPY";
/// 本物のシートの ID（カンマ区切り）。貼り先に現れたら止める。
pub const ENV_SHEET_REAL: &str = "RIKUROZI_OPS_SHEET_REAL";
/// シートの ID の最小の長さ（仮の既定値は `DEFAULT_ID_MIN_LEN`）。
pub const ENV_SHEET_ID_MIN_LEN: &str = "RIKUROZI_OPS_SHEET_ID_MIN_LEN";
/// 本物のシートに貼ることを許す設定。`1` のときだけ許す（切り替えのときにだけ入れる）。
pub const ENV_ALLOW_REAL_SHEET: &str = "RIKUROZI_OPS_ALLOW_REAL_SHEET";
/// シートの ID の最小の長さの既定値（仮。2026-12-30 のレビューで「短すぎるものは止める」と
/// なったため。Google のシートの ID は 44 字なので、既定のままでも 1 字違い・書き忘れは見つからない）。
pub const DEFAULT_ID_MIN_LEN: usize = 20;

/// 夜の機械の設定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NightSettings {
    /// DB の置き場所（ディスクのパス 1 つ）。
    pub db_path: PathBuf,
    /// 貼ってよい写しのシートの ID。
    pub sheet_copy: Vec<String>,
    /// 本物のシートの ID（許可の設定が無い間は、貼り先に現れたら止める）。
    pub sheet_real: Vec<String>,
    /// シートの ID の最小の長さ。
    pub id_min_len: usize,
    /// 本物のシートに貼ることを許すか（`RIKUROZI_OPS_ALLOW_REAL_SHEET=1` のときだけ `true`）。
    pub allow_real_sheet: bool,
}

/// 貼り先 1 枚（設定ファイルの `sheets` の 1 行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteTarget {
    /// 貼り先のシートの ID。設定ファイルに無ければ空（貼り付けの道具が新しいシートを作る）。
    /// 前後の空白は取った形にしない（空白つきの ID は形が違うとして止める）。
    pub spreadsheet_id: String,
}

/// 確かめた結果。ID は持たない（出力に ID を出さないため）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckReport {
    /// 写しのシートの ID の数。
    pub copy_ids: usize,
    /// 本物のシートの ID の数。
    pub real_ids: usize,
    /// 設定ファイルの貼り先の枚数。
    pub targets: usize,
    /// 本物のシートに貼ることを許す設定があるか。
    pub allow_real_sheet: bool,
    /// 止める理由（1 行 1 つ）。空なら通ってよい。
    pub problems: Vec<String>,
}

impl CheckReport {
    /// 止める理由が無ければ `true`。
    pub fn is_ok(&self) -> bool {
        self.problems.is_empty()
    }

    /// 通ったときの 1 行（枚数と許可の設定だけ。ID も DB のパスも出さない）。
    pub fn ok_line(&self) -> String {
        format!(
            "night-check ok db_path=absolute copy_ids={} real_ids={} targets={} allow_real={}",
            self.copy_ids,
            self.real_ids,
            self.targets,
            if self.allow_real_sheet { "on" } else { "off" }
        )
    }
}

impl NightSettings {
    /// 環境変数から読む。
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// 読む口を差し替えて読む（テストから呼ぶ）。
    ///
    /// 止める条件:
    ///
    /// - DB の置き場所が無い・相対パス（作業ディレクトリごとに DB ができてしまう）
    /// - シートの ID の最小の長さが 1 以上の整数でない
    /// - 写しのシートの ID が無い（貼る先が無い）
    /// - 本物のシートの ID が無い（写しが本物でないことを確かめられない）
    /// - 写しの ID・本物の ID に、形が違うもの（URL・短すぎるもの）がある
    ///   （本物の ID の形が違うときは、比べずに止める）
    /// - 写しのシートの ID が本物のシートの ID と同じ（大文字小文字は区別しない）
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let db_raw = lookup(ENV_DB_PATH).unwrap_or_default();
        let db_raw = db_raw.trim();
        if db_raw.is_empty() {
            bail!("{ENV_DB_PATH} がありません（DB の置き場所（ディスクのパス 1 つ）を設定してください）");
        }
        let db_path = PathBuf::from(db_raw);
        if !db_path.is_absolute() {
            bail!("{ENV_DB_PATH} は絶対パスで指定してください（相対パスだと作業ディレクトリごとに DB ができてしまいます）");
        }

        let id_min_len = read_id_min_len(lookup(ENV_SHEET_ID_MIN_LEN))?;

        let sheet_copy = split_ids(lookup(ENV_SHEET_COPY));
        if sheet_copy.is_empty() {
            bail!("{ENV_SHEET_COPY} がありません（試しの貼り先である写しのシートの ID を設定してください）");
        }
        for id in &sheet_copy {
            if let Some(reason) = id_shape_problem(id, id_min_len) {
                bail!("{ENV_SHEET_COPY} に ID の形が違うものが含まれています（{reason}）");
            }
        }

        let sheet_real = split_ids(lookup(ENV_SHEET_REAL));
        if sheet_real.is_empty() {
            bail!(
                "{ENV_SHEET_REAL} がありません（本物のシートの ID を設定してください。無いと、写しが本物でないことを確かめられません）"
            );
        }
        // 本物の ID の形が違うときは、比べずに止める（URL などで書かれた場合は比べる相手がいない）。
        for id in &sheet_real {
            if let Some(reason) = id_shape_problem(id, id_min_len) {
                bail!("{ENV_SHEET_REAL} に ID の形が違うものが含まれています（{reason}）。比べずに止めます");
            }
        }

        if sheet_copy
            .iter()
            .any(|id| contains_ignoring_case(&sheet_real, id))
        {
            bail!("{ENV_SHEET_COPY} が本物のシートの ID と同じです（写しのシートの ID を設定してください）");
        }

        let allow_raw = lookup(ENV_ALLOW_REAL_SHEET).unwrap_or_default();
        // `1` だけを受け付ける（`true`・`on`・前後の空白つきでは効かない。効かないときは止める側）。
        let allow_real_sheet = allow_raw == "1";

        Ok(Self {
            db_path,
            sheet_copy,
            sheet_real,
            id_min_len,
            allow_real_sheet,
        })
    }

    /// 貼り先が許されたシートだけであることを確かめ、止める理由を返す（空なら通ってよい）。
    ///
    /// 止める条件（1 枚でも当てはまれば止める）:
    ///
    /// - 貼り先が 1 枚も無い
    /// - 貼り先の ID が無い（貼り付けの道具が新しいシートを作る）
    /// - 貼り先の ID の形が違う（URL・空白つき・短すぎる）
    /// - 貼り先が本物のシート（`RIKUROZI_OPS_ALLOW_REAL_SHEET=1` のときだけ許す。
    ///   本物かどうかの比べは大文字小文字を区別しない）
    /// - 貼り先が写しのシートではない
    pub fn check_targets(&self, targets: &[PasteTarget]) -> Vec<String> {
        if targets.is_empty() {
            return vec!["貼り先が 1 枚もありません（設定ファイルの sheets が空です）".to_string()];
        }
        let mut problems = Vec::new();
        for (index, target) in targets.iter().enumerate() {
            let n = index + 1;
            if target.spreadsheet_id.is_empty() {
                problems.push(format!(
                    "{n} 枚目の貼り先に ID がありません（ID が無いと、貼り付けの道具が新しいシートを作ります）"
                ));
                continue;
            }
            if let Some(reason) = id_shape_problem(&target.spreadsheet_id, self.id_min_len) {
                problems.push(format!("{n} 枚目の貼り先の ID の形が違います（{reason}）"));
                continue;
            }
            if contains_ignoring_case(&self.sheet_real, &target.spreadsheet_id) {
                if !self.allow_real_sheet {
                    problems.push(format!(
                        "{n} 枚目の貼り先が本物のシートです（{ENV_ALLOW_REAL_SHEET}=1 を入れたときだけ貼れます）"
                    ));
                }
                continue;
            }
            if !self.sheet_copy.contains(&target.spreadsheet_id) {
                problems.push(format!("{n} 枚目の貼り先が写しのシートではありません"));
            }
        }
        problems
    }
}

/// 設定ファイル（貼り付けの道具に渡す JSON）から貼り先を読む。
///
/// 返すのは ID だけ。設定ファイルの中身（ID・名前）はエラー文に出さない。
/// ID の前後の空白は取らない（空白つきのまま貼り付けの道具に渡るので、形が違うとして止める）。
pub fn read_paste_targets(path: &Path) -> Result<Vec<PasteTarget>> {
    let text =
        std::fs::read_to_string(path).map_err(|_| anyhow!("貼り先の設定ファイルが読めません"))?;
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|_| anyhow!("貼り先の設定ファイルが JSON として読めません"))?;
    let Some(sheets) = value.get("sheets").and_then(|sheets| sheets.as_array()) else {
        bail!("貼り先の設定ファイルに sheets がありません");
    };
    Ok(sheets
        .iter()
        .map(|sheet| PasteTarget {
            spreadsheet_id: sheet
                .get("spreadsheet_id")
                .and_then(|id| id.as_str())
                .unwrap_or("")
                .to_string(),
        })
        .collect())
}

/// 夜の機械で毎朝の回を始めてよいか確かめる（DB は開かない）。
///
/// 読む口（`lookup`）と設定ファイルのパス（`paste_config`）だけを見る。
/// 止める理由が 1 つでもあれば `is_ok()` が `false` になる。
pub fn check(lookup: impl Fn(&str) -> Option<String>, paste_config: &Path) -> CheckReport {
    let mut report = CheckReport {
        copy_ids: 0,
        real_ids: 0,
        targets: 0,
        allow_real_sheet: false,
        problems: Vec::new(),
    };

    let settings = match NightSettings::from_lookup(&lookup) {
        Ok(settings) => settings,
        Err(e) => {
            report.problems.push(format!("{e:#}"));
            return report;
        }
    };
    report.copy_ids = settings.sheet_copy.len();
    report.real_ids = settings.sheet_real.len();
    report.allow_real_sheet = settings.allow_real_sheet;

    // DB の置き場所の親ディレクトリ（ディスクの載り先）が無ければ止める。
    // ディスクが載っていないまま走ると、容器の中の消える領域に DB ができてしまう。
    match settings.db_path.parent() {
        Some(parent) if parent.is_dir() => {}
        _ => report.problems.push(format!(
            "{ENV_DB_PATH} の親ディレクトリがありません（ディスクが載っていない可能性があります）"
        )),
    }

    let targets = match read_paste_targets(paste_config) {
        Ok(targets) => targets,
        Err(e) => {
            report.problems.push(format!("{e:#}"));
            return report;
        }
    };
    report.targets = targets.len();
    report.problems.extend(settings.check_targets(&targets));
    report
}

/// シートの ID の最小の長さを読む（無ければ既定値）。
///
/// 1 以上の整数でないときは止める（設定の書き間違い）。
fn read_id_min_len(raw: Option<String>) -> Result<usize> {
    let Some(raw) = raw else {
        return Ok(DEFAULT_ID_MIN_LEN);
    };
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(DEFAULT_ID_MIN_LEN);
    }
    match raw.parse::<usize>() {
        Ok(value) if value > 0 => Ok(value),
        _ => bail!("{ENV_SHEET_ID_MIN_LEN} の値が違います（1 以上の整数で指定してください）"),
    }
}

/// シートの ID の形を確かめる。問題があれば、その理由（ID は出さない）を返す。
///
/// - 英数字と `-` と `_` 以外の文字がある（URL や空白つきの ID はここで止まる）
/// - 最小の長さより短い
fn id_shape_problem(id: &str, min_len: usize) -> Option<&'static str> {
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Some("英数字と - と _ 以外の文字があります（URL や空白つきの ID は使えません）");
    }
    if id.chars().count() < min_len {
        return Some("短すぎます");
    }
    None
}

/// `ids` に `id` が（大文字小文字を区別せずに）含まれるか。
///
/// 本物のシートかどうかの比べだけに使う（写しのシートとの比べは区別する）。
fn contains_ignoring_case(ids: &[String], id: &str) -> bool {
    ids.iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(id))
}

/// カンマ区切り（改行でもよい）の ID を、空白を落として重複を外して読む。
fn split_ids(raw: Option<String>) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for part in raw
        .unwrap_or_default()
        .split(|c: char| c == ',' || c == '\n' || c == '\r')
    {
        let id = part.trim();
        if !id.is_empty() && !ids.iter().any(|seen| seen == id) {
            ids.push(id.to_string());
        }
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn IDの並びは空白を落として重複を外す() {
        assert_eq!(
            split_ids(Some(" a , b ,, a \n c ".to_string())),
            vec!["a".to_string(), "b".to_string(), "c".to_string()]
        );
        assert!(split_ids(Some(" , ,, ".to_string())).is_empty());
        assert!(split_ids(None).is_empty());
    }

    #[test]
    fn IDの形は英数字とハイフンとアンダースコアだけ() {
        assert_eq!(id_shape_problem("fictional-copy-sheet-a", 20), None);
        assert_eq!(id_shape_problem("fictional_copy_sheet_a", 20), None);
        // URL・空白つき・短すぎるものは止める。
        assert!(id_shape_problem(
            "https://docs.google.com/spreadsheets/d/fictional-copy-sheet-a/edit",
            20
        )
        .is_some());
        assert!(id_shape_problem(" fictional-copy-sheet-a", 20).is_some());
        assert!(id_shape_problem("fictional-copy-sheet-a ", 20).is_some());
        assert!(id_shape_problem("short-id", 20).is_some());
        // 最小の長さは設定で変えられる。
        assert_eq!(id_shape_problem("short-id", 5), None);
    }

    #[test]
    fn 本物との比べは大文字小文字を区別しない() {
        assert!(contains_ignoring_case(
            &["fictional-real-sheet-a".to_string()],
            "FICTIONAL-REAL-SHEET-A"
        ));
        assert!(!contains_ignoring_case(
            &["fictional-real-sheet-a".to_string()],
            "fictional-real-sheet-b"
        ));
    }

    #[test]
    fn IDの最小の長さは1以上の整数だけ() {
        assert_eq!(read_id_min_len(None).unwrap(), DEFAULT_ID_MIN_LEN);
        assert_eq!(
            read_id_min_len(Some("  ".to_string())).unwrap(),
            DEFAULT_ID_MIN_LEN
        );
        assert_eq!(read_id_min_len(Some("30".to_string())).unwrap(), 30);
        assert!(read_id_min_len(Some("0".to_string())).is_err());
        assert!(read_id_min_len(Some("-1".to_string())).is_err());
        assert!(read_id_min_len(Some("abc".to_string())).is_err());
    }

    #[test]
    fn 設定の読み方は_IDを出さない() {
        let settings = NightSettings::from_lookup(|name| match name {
            ENV_DB_PATH => Some("/var/data/ops.db".to_string()),
            ENV_SHEET_COPY => Some("fictional-copy-sheet-a".to_string()),
            ENV_SHEET_REAL => Some("fictional-real-sheet-a".to_string()),
            _ => None,
        })
        .unwrap();
        assert_eq!(
            settings.sheet_copy,
            vec!["fictional-copy-sheet-a".to_string()]
        );
        assert_eq!(
            settings.sheet_real,
            vec!["fictional-real-sheet-a".to_string()]
        );
        assert_eq!(settings.id_min_len, DEFAULT_ID_MIN_LEN);
        assert!(!settings.allow_real_sheet);
        // 止める理由の文に ID は出ない。
        let problems = settings.check_targets(&[PasteTarget {
            spreadsheet_id: "fictional-real-sheet-a".to_string(),
        }]);
        assert_eq!(problems.len(), 1);
        assert!(!problems[0].contains("fictional-real-sheet-a"));
    }
}
