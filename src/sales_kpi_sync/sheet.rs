//! 営業KPI の日次同期: スプレッドシートの読み書き。
//!
//! 書くのは `KPI営業_` で始まるシートだけ (それ以外は書く前に止める)。
//!
//! 書き方 (Python の「消す → 枠を合わせる → 5,000 行ずつ書く」から変えた。2026-12-23 のレビュー):
//! 枠を広げる → **1 回の書き込み**で上から全部書く (前より短くなる分は空の値で上書きする) → 枠を縮める。
//! 先に消さないので、途中で落ちても前の表か新しい表のどちらかが残り、空や半分のシートにならない。
//! 空実行 (`Mode::DryRun`) では Google に何も書かず、書くはずだった内容を手元に残す。

use std::collections::BTreeSet;
use std::time::Duration;

use serde_json::{json, Value};

use super::rows::Row;
use crate::handlers::portal_test::google::{GoogleError, GoogleSa, DRIVE_API, SHEETS_API};

/// 書いてよいシート名の頭。
pub const PREFIX: &str = "KPI営業_";
/// 1 回の書き込みにまとめる上限 (セル数)。これを超える表は分けて書く (途中で落ちると混ざる)。
/// 架電日次 (約 1 万行 × 7 列) も 1 回に収まる。
const MAX_CELLS_PER_PUT: usize = 400_000;

/// 書くはずだった内容 (空実行で残す)。
#[derive(Debug, Clone)]
pub struct PlannedWrite {
    pub sheet: String,
    pub header: Vec<String>,
    pub rows: Vec<Row>,
}

#[derive(Debug)]
pub enum SheetError {
    Google { label: String, kind: String },
    NotOurs(String),
}

impl std::fmt::Display for SheetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SheetError::Google { label, kind } => write!(f, "{label} が失敗しました ({kind})"),
            SheetError::NotOurs(n) => write!(f, "KPI営業_ 以外のシートは書き換えない: {n}"),
        }
    }
}

impl std::error::Error for SheetError {}

fn kind(e: GoogleError) -> String {
    match e {
        GoogleError::Status(s) => format!("http_{s}"),
        GoogleError::Network => "network".into(),
        GoogleError::Token => "token".into(),
    }
}

pub struct SheetIo {
    sa: GoogleSa,
    spreadsheet_id: String,
    dry_run: bool,
    pub planned: Vec<PlannedWrite>,
    titles: Option<BTreeSet<String>>,
}

impl SheetIo {
    pub fn new(sa: GoogleSa, spreadsheet_id: String, dry_run: bool) -> Self {
        Self {
            sa,
            spreadsheet_id,
            dry_run,
            planned: Vec::new(),
            titles: None,
        }
    }

    pub fn dry_run(&self) -> bool {
        self.dry_run
    }

    fn url(&self, id: &str, rest: &str) -> String {
        format!("{SHEETS_API}/{id}{rest}")
    }

    /// 429・5xx・通信の失敗は 3 秒・6 秒… と待って 6 回まで (Python `gcall`)
    async fn call<F, Fut>(&self, label: &str, f: F) -> Result<Value, SheetError>
    where
        F: Fn() -> Fut,
        Fut: std::future::Future<Output = Result<Value, GoogleError>>,
    {
        let mut last = GoogleError::Network;
        for attempt in 0..6u64 {
            match f().await {
                Ok(v) => return Ok(v),
                Err(e @ GoogleError::Status(s)) if (s == 429 || s >= 500) && attempt < 5 => {
                    last = e
                }
                Err(e @ GoogleError::Network) if attempt < 5 => last = e,
                Err(e) => {
                    last = e;
                    break;
                }
            }
            tokio::time::sleep(Duration::from_secs(3 * (attempt + 1))).await;
        }
        Err(SheetError::Google {
            label: label.to_string(),
            kind: kind(last),
        })
    }

    /// シート名の一覧 (fields を絞る。絞らないと巨大で 503 になる)
    pub async fn titles(&mut self) -> Result<BTreeSet<String>, SheetError> {
        if let Some(t) = &self.titles {
            return Ok(t.clone());
        }
        let url = self.url(&self.spreadsheet_id, "");
        let v = self
            .call("シート一覧の取得", || {
                self.sa.get(&url, &[("fields", "sheets.properties.title")])
            })
            .await?;
        let t: BTreeSet<String> = v
            .get("sheets")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|s| s.pointer("/properties/title").and_then(Value::as_str))
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        self.titles = Some(t.clone());
        Ok(t)
    }

    /// 別のスプレッドシートも含めて、範囲の値を表示の形 (FORMATTED_VALUE) で読む。
    pub async fn values(
        &self,
        spreadsheet_id: &str,
        range: &str,
    ) -> Result<Vec<Vec<String>>, SheetError> {
        let url = self.url(
            spreadsheet_id,
            &format!("/values/{}", urlencoding::encode(range)),
        );
        let label = format!("{range} の読み取り");
        let v = self.call(&label, || self.sa.get(&url, &[])).await?;
        Ok(v.get("values")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .map(|r| {
                        r.as_array()
                            .map(|c| c.iter().map(super::rows::cell_text).collect())
                            .unwrap_or_default()
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// このスプレッドシートのシートを (見出し, 行) で読む。まだ無ければ空 (Python `read_table`)。
    pub async fn read_table(
        &mut self,
        name: &str,
    ) -> Result<(Vec<String>, Vec<Vec<String>>), SheetError> {
        if !self.titles().await?.contains(name) {
            return Ok((Vec::new(), Vec::new()));
        }
        let id = self.spreadsheet_id.clone();
        let mut vals = self.values(&id, &format!("'{name}'")).await?;
        if vals.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        let head: Vec<String> = vals
            .remove(0)
            .into_iter()
            .map(|h| h.trim().to_string())
            .collect();
        Ok((head, vals))
    }

    /// 書き先を編集できるか (Drive の `capabilities.canEdit`。何も書かずに分かる)。
    pub async fn can_edit(&self) -> Result<bool, SheetError> {
        let url = format!("{DRIVE_API}/{}", self.spreadsheet_id);
        let v = self
            .call("編集できるかの確認", || {
                self.sa.get(
                    &url,
                    &[
                        ("fields", "capabilities/canEdit"),
                        ("supportsAllDrives", "true"),
                    ],
                )
            })
            .await?;
        Ok(v.pointer("/capabilities/canEdit").and_then(Value::as_bool) == Some(true))
    }

    /// 使っているサービスアカウントのメールアドレス (鍵の値ではない)
    pub fn client_email(&self) -> &str {
        self.sa.client_email()
    }

    /// 見出し + 全行で置き換える。空実行では書かずに残す。
    pub async fn write_sheet(
        &mut self,
        name: &str,
        header: &[String],
        rows: Vec<Row>,
    ) -> Result<usize, SheetError> {
        if !name.starts_with(PREFIX) {
            return Err(SheetError::NotOurs(name.to_string()));
        }
        let n = rows.len();
        if self.dry_run {
            self.planned.push(PlannedWrite {
                sheet: name.to_string(),
                header: header.to_vec(),
                rows,
            });
            return Ok(n);
        }
        let id = self.spreadsheet_id.clone();
        if !self.titles().await?.contains(name) {
            let url = self.url(&id, ":batchUpdate");
            let body = json!({"requests": [{"addSheet": {"properties": {"title": name}}}]});
            self.call(&format!("{name} の作成"), || {
                self.sa.post(&url, &[], &body)
            })
            .await?;
            if let Some(t) = self.titles.as_mut() {
                t.insert(name.to_string());
            }
        }
        let mut values: Vec<Value> = Vec::with_capacity(n + 1);
        values.push(json!(header));
        values.extend(rows.into_iter().map(Value::Array));
        let cols = values
            .iter()
            .map(|r| r.as_array().map_or(0, Vec::len))
            .max()
            .unwrap_or(1)
            .max(1);
        let (sheet_id, old_rows, old_cols) = self.grid(name).await?;
        // 前の表の方が大きければ、その分を空の値で上書きする (先に消さない)
        let width = cols.max(old_cols);
        let height = values.len().max(old_rows);
        let values = pad(values, width, height);
        if height > old_rows || width > old_cols {
            self.resize(name, sheet_id, height.max(old_rows), width.max(old_cols))
                .await?;
        }
        let per_put = (MAX_CELLS_PER_PUT / width).max(1);
        for (i, chunk) in values.chunks(per_put).enumerate() {
            let range = format!("'{name}'!A{}", i * per_put + 1);
            let url = self.url(&id, &format!("/values/{}", urlencoding::encode(&range)));
            let body = json!({ "values": chunk });
            self.call(&format!("{name} の書き込み"), || {
                self.sa.put(&url, &[("valueInputOption", "RAW")], &body)
            })
            .await?;
        }
        // 枠を値の大きさに縮める (行は 1 行余らせる。Python `fit_grid`)。書けた後なので落ちても値は残る
        self.resize(name, sheet_id, n + 2, cols).await?;
        tracing::info!(sheet = name, rows = n, "sales kpi sync: wrote sheet");
        Ok(n)
    }

    /// シートの番号と、いまの枠の大きさ (行, 列)
    async fn grid(&self, name: &str) -> Result<(i64, usize, usize), SheetError> {
        let url = self.url(&self.spreadsheet_id, "");
        let label = format!("{name} の枠の取得");
        let meta = self
            .call(&label, || {
                self.sa.get(
                    &url,
                    &[("fields", "sheets.properties(sheetId,title,gridProperties)")],
                )
            })
            .await?;
        let props = meta
            .get("sheets")
            .and_then(Value::as_array)
            .and_then(|a| {
                a.iter()
                    .find(|s| s.pointer("/properties/title").and_then(Value::as_str) == Some(name))
            })
            .and_then(|s| s.get("properties"))
            .ok_or_else(|| SheetError::Google {
                label: label.clone(),
                kind: "missing".into(),
            })?;
        let sheet_id = props
            .get("sheetId")
            .and_then(Value::as_i64)
            .ok_or_else(|| SheetError::Google {
                label: label.clone(),
                kind: "missing".into(),
            })?;
        let size = |k: &str| {
            props
                .pointer(&format!("/gridProperties/{k}"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize
        };
        Ok((sheet_id, size("rowCount"), size("columnCount")))
    }

    async fn resize(
        &self,
        name: &str,
        sheet_id: i64,
        rows: usize,
        cols: usize,
    ) -> Result<(), SheetError> {
        let url = self.url(&self.spreadsheet_id, ":batchUpdate");
        let body = json!({"requests": [{"updateSheetProperties": {
            "properties": {"sheetId": sheet_id,
                "gridProperties": {"rowCount": rows.max(1), "columnCount": cols.max(1)}},
            "fields": "gridProperties.rowCount,gridProperties.columnCount"}}]});
        self.call(&format!("{name} の枠の調整"), || {
            self.sa.post(&url, &[], &body)
        })
        .await?;
        Ok(())
    }
}

/// 値を width 列 × height 行にそろえる (足りない所は空の文字)。前の表の残りを上書きで消すため。
fn pad(values: Vec<Value>, width: usize, height: usize) -> Vec<Value> {
    let blank = || Value::String(String::new());
    let mut out: Vec<Value> = values
        .into_iter()
        .map(|r| {
            let mut cells = match r {
                Value::Array(a) => a,
                _ => Vec::new(),
            };
            cells.resize_with(width, blank);
            Value::Array(cells)
        })
        .collect();
    out.resize_with(height, || Value::Array(vec![blank(); width]));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 前の表が大きければ空の値で上書きする形にそろえる() {
        let v = vec![json!(["a", "b"]), json!(["1"])];
        let out = pad(v, 3, 4);
        assert_eq!(
            out,
            vec![
                json!(["a", "b", ""]),
                json!(["1", "", ""]),
                json!(["", "", ""]),
                json!(["", "", ""]),
            ]
        );
    }
}
