//! 同期で使う Google の呼び出し。鍵は顧客のシート用のサービスアカウント (`PORTAL_GOOGLE_SA_KEY_B64`)。
//!
//! - 変わったシートを見つける: Drive の変更一覧 (`changes.list`)。シートが何枚あっても 1 回 (1 ページ 1,000 件) で済む
//! - 読む: 採用管理表のタブを `UNFORMATTED_VALUE` + `SERIAL_NUMBER` で読む (日付を表示の書式に左右されずに読む)
//! - 書く: 応募 ID の列 (右端に 1 列足して隠す) と、その列のマスだけ。ほかの列には書かない
//!
//! サービスアカウントが編集者として共有されたシートだけが変更一覧に出る・読める。

use serde_json::Value;

use super::normalize::{grid_from_json, Cell};
use crate::handlers::portal_test::google::{GoogleError, GoogleSa, SHEETS_API};
use crate::portal::sheets::a1;

const CHANGES_API: &str = "https://www.googleapis.com/drive/v3/changes";
/// 読む列の上限 (A〜BZ)
const READ_COLS: &str = "BZ";

pub struct SyncGoogle {
    sa: GoogleSa,
}

/// 採用管理表のタブ
#[derive(Debug, Clone, PartialEq)]
pub struct Tab {
    pub sheet_id: i64,
    pub title: String,
    pub column_count: usize,
    pub grid: Vec<Vec<Cell>>,
}

impl SyncGoogle {
    pub fn from_env_var(name: &str) -> Option<Self> {
        GoogleSa::from_env_var(name).map(|sa| Self { sa })
    }

    pub fn client_email(&self) -> &str {
        self.sa.client_email()
    }

    /// 変更一覧の読み始めの印
    pub async fn start_page_token(&self) -> Result<String, GoogleError> {
        let v = self
            .sa
            .get(
                &format!("{CHANGES_API}/startPageToken"),
                &[("supportsAllDrives", "true")],
            )
            .await?;
        v.get("startPageToken")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or(GoogleError::Network)
    }

    /// `token` 以降に変わったファイルの ID と、次に使う印。ページを最後まで読む
    pub async fn changed_files(&self, token: &str) -> Result<(Vec<String>, String), GoogleError> {
        let mut ids = Vec::new();
        let mut page = token.to_string();
        // 安全装置: 1 回の確認で 50 ページ (5 万件) まで
        for _ in 0..50 {
            let v = self
                .sa
                .get(
                    CHANGES_API,
                    &[
                        ("pageToken", page.as_str()),
                        ("pageSize", "1000"),
                        ("spaces", "drive"),
                        ("supportsAllDrives", "true"),
                        ("includeItemsFromAllDrives", "true"),
                        ("includeRemoved", "false"),
                        (
                            "fields",
                            "nextPageToken,newStartPageToken,changes(fileId,changeType)",
                        ),
                    ],
                )
                .await?;
            for c in v
                .get("changes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if c.get("changeType").and_then(Value::as_str) == Some("file") {
                    if let Some(id) = c.get("fileId").and_then(Value::as_str) {
                        ids.push(id.to_string());
                    }
                }
            }
            if let Some(next) = v.get("newStartPageToken").and_then(Value::as_str) {
                ids.sort();
                ids.dedup();
                return Ok((ids, next.to_string()));
            }
            match v.get("nextPageToken").and_then(Value::as_str) {
                Some(n) => page = n.to_string(),
                None => return Err(GoogleError::Network),
            }
        }
        Err(GoogleError::Network)
    }

    /// 名前が `is_target` に当たるタブをすべて読む。Sheets の読み取りは 2 回 (タブの一覧 + 値をまとめて)
    pub async fn read_tabs(
        &self,
        spreadsheet: &str,
        is_target: impl Fn(&str) -> bool,
    ) -> Result<Vec<Tab>, GoogleError> {
        let meta = self
            .sa
            .get(
                &format!("{SHEETS_API}/{spreadsheet}"),
                &[(
                    "fields",
                    "sheets(properties(sheetId,title,gridProperties(columnCount)))",
                )],
            )
            .await?;
        let mut tabs: Vec<Tab> = meta
            .get("sheets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|s| {
                let p = s.get("properties")?;
                let title = p.get("title")?.as_str()?.to_string();
                is_target(&title).then(|| Tab {
                    sheet_id: p.get("sheetId").and_then(Value::as_i64).unwrap_or(0),
                    column_count: p
                        .pointer("/gridProperties/columnCount")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as usize,
                    title,
                    grid: Vec::new(),
                })
            })
            .collect();
        if tabs.is_empty() {
            return Ok(tabs);
        }
        let ranges: Vec<String> = tabs
            .iter()
            .map(|t| a1(&t.title, &format!("A1:{READ_COLS}")))
            .collect();
        let mut query: Vec<(&str, &str)> = vec![
            ("majorDimension", "ROWS"),
            ("valueRenderOption", "UNFORMATTED_VALUE"),
            ("dateTimeRenderOption", "SERIAL_NUMBER"),
        ];
        for r in &ranges {
            query.push(("ranges", r.as_str()));
        }
        let v = self
            .sa
            .get(
                &format!("{SHEETS_API}/{spreadsheet}/values:batchGet"),
                &query,
            )
            .await?;
        let vrs = v
            .get("valueRanges")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for (t, vr) in tabs.iter_mut().zip(vrs.iter()) {
            t.grid = grid_from_json(vr.get("values").unwrap_or(&Value::Null));
        }
        Ok(tabs)
    }
}
