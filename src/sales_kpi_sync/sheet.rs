//! 営業KPI の日次同期: スプレッドシートの読み書き。
//!
//! 書くのは `KPI営業_` で始まるシートだけ (それ以外は書く前に止める)。書き方は Python と同じ:
//! 消す → 枠を値の大きさに合わせる → 5,000 行ずつ RAW で書く。
//! 空実行 (`Mode::DryRun`) では Google に何も書かず、書くはずだった内容を手元に残す。

use std::collections::BTreeSet;
use std::time::Duration;

use serde_json::{json, Value};

use super::rows::Row;
use crate::handlers::portal_test::google::{GoogleError, GoogleSa, SHEETS_API};

/// 書いてよいシート名の頭。
pub const PREFIX: &str = "KPI営業_";
const CHUNK: usize = 5000;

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

    /// 見出し + 全行で置き換える (Python `write_sheet`)。空実行では書かずに残す。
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
        let range = format!("'{name}'");
        let url = self.url(
            &id,
            &format!("/values/{}:clear", urlencoding::encode(&range)),
        );
        let empty = json!({});
        self.call(&format!("{name} のクリア"), || {
            self.sa.post(&url, &[], &empty)
        })
        .await?;
        let mut values: Vec<Value> = Vec::with_capacity(n + 1);
        values.push(json!(header));
        values.extend(rows.into_iter().map(Value::Array));
        self.fit_grid(name, &values).await?;
        for (i, chunk) in values.chunks(CHUNK).enumerate() {
            let range = format!("'{name}'!A{}", i * CHUNK + 1);
            let url = self.url(&id, &format!("/values/{}", urlencoding::encode(&range)));
            let body = json!({ "values": chunk });
            self.call(&format!("{name} の書き込み"), || {
                self.sa.put(&url, &[("valueInputOption", "RAW")], &body)
            })
            .await?;
        }
        tracing::info!(sheet = name, rows = n, "sales kpi sync: wrote sheet");
        Ok(n)
    }

    /// 枠を書く値の大きさにする (行は 1 行余らせる。Python `fit_grid`)。
    async fn fit_grid(&self, name: &str, values: &[Value]) -> Result<(), SheetError> {
        let id = &self.spreadsheet_id;
        let url = self.url(id, "");
        let meta = self
            .call(&format!("{name} の番号の取得"), || {
                self.sa
                    .get(&url, &[("fields", "sheets.properties(sheetId,title)")])
            })
            .await?;
        let sheet_id = meta
            .get("sheets")
            .and_then(Value::as_array)
            .and_then(|a| {
                a.iter()
                    .find(|s| s.pointer("/properties/title").and_then(Value::as_str) == Some(name))
            })
            .and_then(|s| s.pointer("/properties/sheetId"))
            .and_then(Value::as_i64)
            .ok_or_else(|| SheetError::Google {
                label: format!("{name} の番号の取得"),
                kind: "missing".into(),
            })?;
        let rows = values.len() + 1;
        let cols = values
            .iter()
            .map(|r| r.as_array().map_or(0, Vec::len))
            .max()
            .unwrap_or(1)
            .max(1);
        let url = self.url(id, ":batchUpdate");
        let body = json!({"requests": [{"updateSheetProperties": {
            "properties": {"sheetId": sheet_id,
                "gridProperties": {"rowCount": rows, "columnCount": cols}},
            "fields": "gridProperties.rowCount,gridProperties.columnCount"}}]});
        self.call(&format!("{name} の枠の調整"), || {
            self.sa.post(&url, &[], &body)
        })
        .await?;
        Ok(())
    }
}
