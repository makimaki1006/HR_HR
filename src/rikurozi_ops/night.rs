//! 夜の機械で毎朝の数を動かすときの設定の読み方（3-1）。
//!
//! 決まり:
//!
//! - 設定は環境変数で読む。鍵の値やシートの ID は、コードにも docs にも書かない。
//! - 本物のシートに貼る道は、設定の間違いで開かない。貼る前に `night-check` を通す。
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

/// 夜の機械の設定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NightSettings {
    /// DB の置き場所（ディスクのパス 1 つ）。
    pub db_path: PathBuf,
    /// 貼ってよい写しのシートの ID。
    pub sheet_copy: Vec<String>,
    /// 貼ってはいけない本物のシートの ID。
    pub sheet_real: Vec<String>,
}

/// 貼り先 1 枚（設定ファイルの `sheets` の 1 行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteTarget {
    /// 貼り先のシートの ID。設定ファイルに無ければ空（貼り付けの道具が新しいシートを作る）。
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
    /// 止める理由（1 行 1 つ）。空なら通ってよい。
    pub problems: Vec<String>,
}

impl CheckReport {
    /// 止める理由が無ければ `true`。
    pub fn is_ok(&self) -> bool {
        self.problems.is_empty()
    }

    /// 通ったときの 1 行（枚数だけ。ID も DB のパスも出さない）。
    pub fn ok_line(&self) -> String {
        format!(
            "night-check ok db_path=absolute copy_ids={} real_ids={} targets={}",
            self.copy_ids, self.real_ids, self.targets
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
    /// - 写しのシートの ID が無い（貼る先が無い）
    /// - 本物のシートの ID が無い（写しが本物でないことを確かめられない）
    /// - 写しのシートの ID が本物のシートの ID と同じ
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

        let sheet_copy = split_ids(lookup(ENV_SHEET_COPY));
        if sheet_copy.is_empty() {
            bail!("{ENV_SHEET_COPY} がありません（試しの貼り先である写しのシートの ID を設定してください）");
        }
        let sheet_real = split_ids(lookup(ENV_SHEET_REAL));
        if sheet_real.is_empty() {
            bail!(
                "{ENV_SHEET_REAL} がありません（本物のシートの ID を設定してください。無いと、写しが本物でないことを確かめられません）"
            );
        }
        if sheet_copy.iter().any(|id| sheet_real.contains(id)) {
            bail!("{ENV_SHEET_COPY} が本物のシートの ID と同じです（写しのシートの ID を設定してください）");
        }

        Ok(Self {
            db_path,
            sheet_copy,
            sheet_real,
        })
    }

    /// 貼り先が写しのシートだけであることを確かめ、止める理由を返す（空なら通ってよい）。
    ///
    /// 止める条件（1 枚でも当てはまれば止める）:
    ///
    /// - 貼り先が 1 枚も無い
    /// - 貼り先の ID が無い（貼り付けの道具が新しいシートを作る）
    /// - 貼り先が本物のシート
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
            } else if self.sheet_real.contains(&target.spreadsheet_id) {
                problems.push(format!("{n} 枚目の貼り先が本物のシートです"));
            } else if !self.sheet_copy.contains(&target.spreadsheet_id) {
                problems.push(format!("{n} 枚目の貼り先が写しのシートではありません"));
            }
        }
        problems
    }
}

/// 設定ファイル（貼り付けの道具に渡す JSON）から貼り先を読む。
///
/// 返すのは ID だけ。設定ファイルの中身（ID・名前）はエラー文に出さない。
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
                .trim()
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

/// カンマ区切り（改行也行）の ID を、空白を落として重複を外して読む。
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
    fn 設定の読み方は_IDを出さない() {
        let settings = NightSettings::from_lookup(|name| match name {
            ENV_DB_PATH => Some("/var/data/ops.db".to_string()),
            ENV_SHEET_COPY => Some("fictional-copy".to_string()),
            ENV_SHEET_REAL => Some("fictional-real".to_string()),
            _ => None,
        })
        .unwrap();
        assert_eq!(settings.sheet_copy, vec!["fictional-copy".to_string()]);
        assert_eq!(settings.sheet_real, vec!["fictional-real".to_string()]);
        // 止める理由の文に ID は出ない。
        let problems = settings.check_targets(&[PasteTarget {
            spreadsheet_id: "fictional-real".to_string(),
        }]);
        assert_eq!(problems.len(), 1);
        assert!(!problems[0].contains("fictional-real"));
    }
}
