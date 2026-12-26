//! 状態シート (「商談後メモ自動投稿 状態管理」) の読み書き。GAS と同じ9枚のシートを同じ列で使う。
//! 書き込みは値をそのまま (RAW) 入れる (日時の文字列を日付に変換させない)。書き込みは1本ずつに並べる。

use std::collections::HashMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use crate::handlers::portal_test::google::{GoogleError, GoogleSa, SHEETS_API};

pub const MAPPING: &str = "mapping";
pub const DONE: &str = "done";
pub const NO_REC: &str = "no_recording";
pub const LOG: &str = "log";
pub const ROSTER: &str = "roster";
pub const QUEUE: &str = "queue";
pub const HEARTBEAT: &str = "heartbeat";
pub const REC_QUEUE: &str = "rec_queue";
/// 読むだけの試し (HubSpot にも GAS のシートにも書かない) の結果を出すタブ
pub const DRYRUN: &str = "hrhr_dryrun";
/// 拾えなかった録画の拾い直し (救済) の対象と回数。HR_HR だけが読み書きする (読むだけのときも使う)
pub const RESCUE: &str = "hrhr_rescue";

const NOTE_RESERVATION_KEY: &str = "hrhr_deal_note_reservation";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoteReservation {
    pub uuid: String,
    pub deal_id: String,
    pub reserved_at: i64,
    attempt_id: String,
}

impl NoteReservation {
    pub fn new(uuid: &str, deal_id: &str) -> Self {
        Self {
            uuid: uuid.to_string(),
            deal_id: deal_id.to_string(),
            reserved_at: chrono::Utc::now().timestamp(),
            attempt_id: uuid::Uuid::new_v4().to_string(),
        }
    }

    fn metadata_id(&self) -> u32 {
        let digest = Sha256::digest(format!("{NOTE_RESERVATION_KEY}:{}", self.uuid));
        u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % (i32::MAX as u32) + 1
    }
}

pub const REC_QUEUE_HEADERS: &[&str] = &[
    "uuid",
    "meeting_id",
    "start_jst",
    "host_email",
    "topic",
    "status",
    "attempts",
    "first_seen",
    "last_error",
    "stage1",
    "stage1_at",
    "relinked_at",
    "relink_count",
    "stage1_model",
];
pub const DRYRUN_HEADERS: &[&str] = &[
    "processed_at",
    "uuid",
    "start_jst",
    "host_email",
    "topic",
    "kind",
    "status",
    "deal_id",
    "dealname",
    "confidence",
    "zoom_id_check",
    "reason",
    "candidates",
    "has_note_already",
    "vtt_chars",
    "model",
    "note",
    "note_html",
];

pub const RESCUE_HEADERS: &[&str] = &[
    "uuid",
    "start_jst",
    "topic",
    "first_status",
    "registered_at",
    "tries",
    "last_try_at",
    "last_status",
    "last_reason",
    "until",
    "finished_at",
    "result",
    "ai_tries",
    "last_ai_at",
    "running_at",
    "ai_back",
    "finished_mode",
    "gas_deal_id",
    "gas_dealname",
];

pub fn defs() -> Vec<(&'static str, Vec<&'static str>)> {
    vec![
        (
            MAPPING,
            vec![
                "deal_id",
                "dealname",
                "meeting_date",
                "pipeline",
                "meeting_id",
                "mail_persons",
                "company",
                "fetched_at",
                "owner_id",
                "dealstage",
                "jikan",
            ],
        ),
        (
            DONE,
            vec![
                "uuid",
                "deal_id",
                "dealname",
                "note_id",
                "start_jst",
                "model",
                "written_at",
                "status",
                "attempts",
                "hrhr_at",
            ],
        ),
        (
            NO_REC,
            vec![
                "start_jst",
                "deal_id",
                "dealname",
                "meeting_id",
                "checked_at",
            ],
        ),
        (LOG, vec!["timestamp", "level", "message"]),
        (ROSTER, vec!["email", "role", "name", "owner_id"]),
        (
            QUEUE,
            vec![
                "deal_id",
                "dealname",
                "pipeline",
                "meeting_date",
                "status",
                "checked_at",
                "owner_id",
                "dealstage",
                "jikan",
            ],
        ),
        (HEARTBEAT, vec!["updated_at", "function", "phase", "detail"]),
        (REC_QUEUE, REC_QUEUE_HEADERS.to_vec()),
    ]
}

pub fn col_letter(n: usize) -> String {
    // 1 始まり
    let mut n = n;
    let mut s = Vec::new();
    while n > 0 {
        let r = (n - 1) % 26;
        s.push((b'A' + r as u8) as char);
        n = (n - 1) / 26;
    }
    s.iter().rev().collect()
}

pub fn a1(tab: &str, range: &str) -> String {
    format!("'{}'!{range}", tab.replace('\'', "''"))
}

fn cell(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => if *b { "TRUE" } else { "FALSE" }.into(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(f) = n.as_f64() {
                if f.fract() == 0.0 && f.abs() < 1e15 {
                    format!("{}", f as i64)
                } else {
                    f.to_string()
                }
            } else {
                n.to_string()
            }
        }
        other => other.to_string(),
    }
}

pub struct Sheet {
    sa: GoogleSa,
    id: String,
    api: String,
    write: Mutex<()>,
}

impl Sheet {
    pub fn new(sa: GoogleSa, id: String) -> Self {
        Self::with_api(sa, id, SHEETS_API)
    }

    /// 接続先を指定して作る (テストで偽のシートにつなぐ)
    pub fn with_api(sa: GoogleSa, id: String, api: &str) -> Self {
        Self {
            sa,
            id,
            api: api.to_string(),
            write: Mutex::new(()),
        }
    }

    pub fn client_email(&self) -> &str {
        self.sa.client_email()
    }

    fn url(&self, rest: &str) -> String {
        format!("{}/{}{rest}", self.api, self.id)
    }

    /// 429・5xx・通信の失敗は間を空けて3回まで
    async fn retry<F, Fut>(&self, f: F) -> Result<Value, GoogleError>
    where
        F: Fn() -> Fut,
        Fut: std::future::Future<Output = Result<Value, GoogleError>>,
    {
        let mut last = GoogleError::Network;
        for i in 0..4u64 {
            match f().await {
                Ok(v) => return Ok(v),
                Err(e @ GoogleError::Status(s)) if s == 429 || s >= 500 => last = e,
                Err(e @ GoogleError::Network) => last = e,
                Err(e) => return Err(e),
            }
            tokio::time::sleep(Duration::from_secs(5 * (i + 1))).await;
        }
        Err(last)
    }

    pub async fn tabs(&self) -> Result<Vec<String>, GoogleError> {
        let url = self.url("");
        let v = self
            .retry(|| {
                self.sa
                    .get(&url, &[("fields", "sheets(properties(title))")])
            })
            .await?;
        Ok(v.get("sheets")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|s| {
                        s.pointer("/properties/title")
                            .and_then(Value::as_str)
                            .map(String::from)
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// 2 行目以降を `cols` 列ぶん読む (足りない列は空で埋める)
    pub async fn read(&self, tab: &str, cols: usize) -> Result<Vec<Vec<String>>, GoogleError> {
        let range = a1(tab, &format!("A2:{}", col_letter(cols)));
        let url = self.url(&format!("/values/{}", urlencoding::encode(&range)));
        let v = self
            .retry(|| {
                self.sa.get(
                    &url,
                    &[
                        ("valueRenderOption", "UNFORMATTED_VALUE"),
                        ("dateTimeRenderOption", "FORMATTED_STRING"),
                    ],
                )
            })
            .await?;
        Ok(v.get("values")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .map(|r| {
                        let mut row: Vec<String> = r
                            .as_array()
                            .map(|c| c.iter().map(cell).collect())
                            .unwrap_or_default();
                        row.resize(cols.max(row.len()), String::new());
                        row
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// 1 つのセル (空なら空文字)
    pub async fn read_cell(&self, tab: &str, cell_ref: &str) -> Result<String, GoogleError> {
        let range = a1(tab, cell_ref);
        let url = self.url(&format!("/values/{}", urlencoding::encode(&range)));
        let v = self.retry(|| self.sa.get(&url, &[])).await?;
        Ok(v.pointer("/values/0/0").map(cell).unwrap_or_default())
    }

    /// 1 行目 (見出し)
    pub async fn header(&self, tab: &str) -> Result<Vec<String>, GoogleError> {
        let range = a1(tab, "1:1");
        let url = self.url(&format!("/values/{}", urlencoding::encode(&range)));
        let v = self.retry(|| self.sa.get(&url, &[])).await?;
        Ok(v.pointer("/values/0")
            .and_then(Value::as_array)
            .map(|c| c.iter().map(cell).collect())
            .unwrap_or_default())
    }

    /// 範囲ごとに書く (values.batchUpdate、RAW)
    pub async fn update(&self, data: Vec<(String, Vec<Vec<Value>>)>) -> Result<(), GoogleError> {
        if data.is_empty() {
            return Ok(());
        }
        let body = json!({
            "valueInputOption": "RAW",
            "data": data.iter().map(|(r, v)| json!({"range": r, "values": v})).collect::<Vec<_>>(),
        });
        let url = self.url("/values:batchUpdate");
        let _g = self.write.lock().await;
        self.retry(|| self.sa.post(&url, &[], &body))
            .await
            .map(drop)
    }

    /// 既存タブの status は人が見る状態。先着1件の判定は、シート全体で一意な metadataId に任せる。
    /// 応答が不明なら読み直しに回すため、ここでの再送はしない。ID が衝突した場合も作成を止める。
    pub async fn reserve_note(&self, reservation: &NoteReservation) -> Result<(), GoogleError> {
        let id = reservation.metadata_id();
        let value = serde_json::to_string(reservation).map_err(|_| GoogleError::Network)?;
        let body = json!({"requests": [{"createDeveloperMetadata": {"developerMetadata": {
            "metadataId": id,
            "metadataKey": NOTE_RESERVATION_KEY,
            "metadataValue": value,
            "location": {"spreadsheet": true},
            "visibility": "DOCUMENT"
        }}}]});
        let _guard = self.write.lock().await;
        let reply = self.sa.post(&self.url(":batchUpdate"), &[], &body).await?;
        let created = reply
            .pointer("/replies/0/createDeveloperMetadata/developerMetadata")
            .ok_or(GoogleError::Network)?;
        if created["metadataId"].as_u64() != Some(u64::from(id))
            || created["metadataValue"].as_str() != Some(value.as_str())
        {
            return Err(GoogleError::Network);
        }
        Ok(())
    }

    pub async fn note_reservations(&self) -> Result<HashMap<String, NoteReservation>, GoogleError> {
        let url = self.url("/developerMetadata:search");
        let body = json!({"dataFilters": [{"developerMetadataLookup": {
            "metadataKey": NOTE_RESERVATION_KEY
        }}]});
        let reply = self.retry(|| self.sa.post(&url, &[], &body)).await?;
        let matches = match reply.get("matchedDeveloperMetadata") {
            Some(rows) => rows.as_array().ok_or(GoogleError::Network)?.as_slice(),
            None if reply.is_object() => &[],
            None => return Err(GoogleError::Network),
        };
        let mut reservations = HashMap::new();
        for item in matches {
            let metadata = &item["developerMetadata"];
            let value = metadata["metadataValue"]
                .as_str()
                .ok_or(GoogleError::Network)?;
            let reservation: NoteReservation =
                serde_json::from_str(value).map_err(|_| GoogleError::Network)?;
            if metadata["metadataId"].as_u64() != Some(u64::from(reservation.metadata_id()))
                || reservations
                    .insert(reservation.uuid.clone(), reservation)
                    .is_some()
            {
                return Err(GoogleError::Network);
            }
        }
        Ok(reservations)
    }

    /// 試行IDも一致させる。古い処理が新しい予約を消すことを防ぐ。
    pub async fn release_note(&self, reservation: &NoteReservation) -> Result<(), GoogleError> {
        let body = json!({"requests": [{"deleteDeveloperMetadata": {"dataFilter": {
            "developerMetadataLookup": {
                "metadataId": reservation.metadata_id(),
                "metadataKey": NOTE_RESERVATION_KEY,
                "metadataValue": serde_json::to_string(reservation).map_err(|_| GoogleError::Network)?
            }
        }}}]});
        let url = self.url(":batchUpdate");
        let _guard = self.write.lock().await;
        self.retry(|| self.sa.post(&url, &[], &body))
            .await
            .map(drop)
    }

    /// 末尾に足す。足した最初の行の番号を返す
    pub async fn append(
        &self,
        tab: &str,
        rows: Vec<Vec<Value>>,
    ) -> Result<Option<usize>, GoogleError> {
        if rows.is_empty() {
            return Ok(None);
        }
        let range = a1(tab, "A1");
        let url = self.url(&format!("/values/{}:append", urlencoding::encode(&range)));
        let body = json!({"values": rows});
        let _g = self.write.lock().await;
        let v = self
            .retry(|| {
                self.sa.post(
                    &url,
                    &[
                        ("valueInputOption", "RAW"),
                        ("insertDataOption", "INSERT_ROWS"),
                    ],
                    &body,
                )
            })
            .await?;
        let updated = v
            .pointer("/updates/updatedRange")
            .and_then(Value::as_str)
            .unwrap_or("");
        // 'tab'!A123:K125 の 123
        let row = updated
            .rsplit('!')
            .next()
            .map(|r| r.trim_start_matches(|c: char| c.is_ascii_alphabetic()))
            .and_then(|r| r.split(':').next())
            .and_then(|n| n.parse::<usize>().ok());
        Ok(row)
    }

    pub async fn clear(&self, ranges: Vec<String>) -> Result<(), GoogleError> {
        if ranges.is_empty() {
            return Ok(());
        }
        let body = json!({"ranges": ranges});
        let url = self.url("/values:batchClear");
        let _g = self.write.lock().await;
        self.retry(|| self.sa.post(&url, &[], &body))
            .await
            .map(drop)
    }

    async fn add_tab(&self, title: &str) -> Result<(), GoogleError> {
        let body = json!({"requests": [{"addSheet": {"properties": {"title": title}}}]});
        let url = self.url(":batchUpdate");
        let _g = self.write.lock().await;
        self.retry(|| self.sa.post(&url, &[], &body))
            .await
            .map(drop)
    }

    /// 無いタブを作って見出しを入れる。既存の見出しが前方一致で後ろが空なら足りない列名を足す (`ensureSheets_`)
    pub async fn ensure(&self, defs: &[(&str, Vec<&str>)]) -> Result<(), GoogleError> {
        let tabs = self.tabs().await?;
        for (name, head) in defs {
            let row: Vec<Value> = head.iter().map(|h| json!(h)).collect();
            if !tabs.iter().any(|t| t == name) {
                self.add_tab(name).await?;
                self.update(vec![(a1(name, "A1"), vec![row])]).await?;
                continue;
            }
            let cur = self.header(name).await?;
            let n = cur.iter().take_while(|h| !h.trim().is_empty()).count();
            if n == 0 {
                self.update(vec![(a1(name, "A1"), vec![row])]).await?;
                continue;
            }
            if n >= head.len()
                || cur
                    .iter()
                    .take(n)
                    .zip(head.iter())
                    .any(|(a, b)| a.trim() != *b)
                || cur.iter().skip(n).any(|h| !h.trim().is_empty())
            {
                continue;
            }
            let missing: Vec<Value> = head[n..].iter().map(|h| json!(h)).collect();
            self.update(vec![(
                a1(name, &format!("{}1", col_letter(n + 1))),
                vec![missing],
            )])
            .await?;
        }
        Ok(())
    }
}
