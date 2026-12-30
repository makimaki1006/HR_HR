//! 3-5 掲載前の確認の日の記録（取引 + 求人ごと）。
//!
//! CS が原稿を最後に確かめた日を、HubSpot に項目を作らず HR_HR 側の記録（`flow_records` の
//! `prepublish_ok`、D02）に残す。表と口（`PUT /api/flow/records/{取引}/{種類}`）は 2-0 の 2 段目で入る。
//! ここは **記録の中身の型**（押した人と時刻・取り消し・取り消しも残す）と、今の状態を出す下書き。
//!
//! ## 記録の中身の型
//! `flow_records` は 1 つの鍵（取引 + 種類 + 求人）に 1 行なので、押すたびに前の値を上書きすると
//! 「押した人・時刻」も「取り消した人・時刻」も残らない。そこで `value` の中に、押した順に 1 件ずつ
//! 足して残す（消さない・書き換えない）。
//!
//! ```json
//! {"entries":[
//!   {"state":"ok","by":"…","at":"2026-12-20T10:00:00+09:00"},
//!   {"state":"cancelled","by":"…","at":"2026-12-21T09:00:00+09:00"}
//! ]}
//! ```
//!
//! - いまの状態は最後の 1 件（`ok` = 確認済み、`cancelled` = 取り消し済み）
//! - 確認した日は「最後の 1 件が `ok` のとき、その時刻の日」。1-1 の J20 を「入稿」の「やること」に
//!   分けるときの日の元はこれ（`confirmed_day`）。2-0 の 2 段目でつなぐ
//! - 口の契約: 画面が送るのは `value` = `"ok"` か `"cancel"` の印だけ。保存する値はサーバーが作る
//!   （押した人はログインの人、時刻はそのとき）。読めない値には足さない（消さない）
//!
//! ## やらないこと
//! HubSpot に項目を作らない。公開しない。確認済みでも自動では入稿しない（媒体に入れるのは人）。

use chrono::{DateTime, NaiveDate};
use serde::{Deserialize, Serialize};

use super::super::detect::jst;
use super::super::records::PREPUBLISH_OK;
use super::listing_status::{read_listings, ListingRow, MAX_LISTINGS};
use super::*;
use crate::hubspot::deep_link;
use crate::hubspot::RecordType;

/// 画面が送る印: 掲載前の確認をした。
pub const PRESS: &str = "ok";
/// 画面が送る印: 取り消した。
pub const CANCEL: &str = "cancel";
/// 1 つの記録に溜める件数の上限。超えたら古い分から捨てる（値が伸び続けないように）。
pub const MAX_ENTRIES: usize = 500;
/// 求人ごとの状態を sources に出す上限。
const MAX_LISTING_SOURCES: usize = 10;
/// 掲載前の確認の対象から外す求人の状態（`kyuujin_status`）。仮: 公開を終えた求人は確かめる原稿が無いので数えない。
/// D56 の「対象の求人」は決まっていない。
pub const NOT_TARGET_STATUS: &str = "公開終了";

/// 掲載前の確認の対象か（仮: 公開終了でない求人）。
pub fn is_target(listing: &ListingRow) -> bool {
    listing.status != NOT_TARGET_STATUS
}

/// 押した動き。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrepublishState {
    /// 掲載前の確認をした
    Ok,
    /// 取り消した
    Cancelled,
}

/// 押した 1 件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrepublishEntry {
    pub state: PrepublishState,
    /// 押した人（社内の人のメール）
    pub by: String,
    /// 押した時刻（RFC 3339）
    pub at: String,
}

impl PrepublishEntry {
    fn check(&self) -> Result<(), String> {
        let by = self.by.trim();
        if by.is_empty() || by.chars().count() > 320 || by.chars().any(char::is_control) {
            return Err("押した人が読めません".into());
        }
        if DateTime::parse_from_rfc3339(self.at.trim()).is_err() {
            return Err("押した時刻が RFC 3339 の形ではありません".into());
        }
        Ok(())
    }

    /// 押した日（日本時間）
    pub fn day(&self) -> Option<NaiveDate> {
        DateTime::parse_from_rfc3339(self.at.trim())
            .ok()
            .map(|d| d.with_timezone(&jst()).date_naive())
    }
}

/// 掲載前の確認の記録の中身（`flow_records` の `prepublish_ok` の `value`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrepublishLog {
    /// 押した順（消さない・書き換えない）
    pub entries: Vec<PrepublishEntry>,
}

impl PrepublishLog {
    /// 保存された値を読む。形が合わない・1 件でも読めないときは None（確認済みとは扱わない）。
    pub fn decode(value: &str) -> Option<Self> {
        let log: PrepublishLog = serde_json::from_str(value.trim()).ok()?;
        log.entries.iter().all(|e| e.check().is_ok()).then_some(log)
    }

    pub fn encode(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{\"entries\":[]}".to_string())
    }

    /// いまの状態（最後に押した 1 件）。
    pub fn current(&self) -> Option<&PrepublishEntry> {
        self.entries.last()
    }

    /// 確認済みか（最後に押したのが `ok`）。
    pub fn is_ok(&self) -> bool {
        matches!(self.current().map(|e| e.state), Some(PrepublishState::Ok))
    }

    /// 確認した日（最後に押したのが `ok` のとき、その日）。J20 の「入稿」の日の元。
    pub fn confirmed_day(&self) -> Option<NaiveDate> {
        if !self.is_ok() {
            return None;
        }
        self.current().and_then(PrepublishEntry::day)
    }

    /// 掲載前の確認をしたことを足す。
    pub fn press(&mut self, by: &str, at: &str) -> Result<(), String> {
        self.push(PrepublishEntry {
            state: PrepublishState::Ok,
            by: by.into(),
            at: at.into(),
        })
    }

    /// 取り消したことを足す（前の記録は残す）。
    pub fn cancel(&mut self, by: &str, at: &str) -> Result<(), String> {
        self.push(PrepublishEntry {
            state: PrepublishState::Cancelled,
            by: by.into(),
            at: at.into(),
        })
    }

    fn push(&mut self, entry: PrepublishEntry) -> Result<(), String> {
        entry.check()?;
        self.entries.push(entry);
        if self.entries.len() > MAX_ENTRIES {
            let over = self.entries.len() - MAX_ENTRIES;
            self.entries.drain(..over);
        }
        Ok(())
    }
}

/// いまの記録の値に 1 件足した値を返す（口の側が使う）。
/// いまの値が読めないときは足さない（消すことになるため）。
pub fn appended(
    current: Option<&str>,
    state: PrepublishState,
    by: &str,
    at: &str,
) -> Result<String, String> {
    let mut log = match current.map(str::trim) {
        None | Some("") => PrepublishLog::default(),
        Some(v) => PrepublishLog::decode(v).ok_or("いまの記録が読めないので足せません")?,
    };
    match state {
        PrepublishState::Ok => log.press(by, at)?,
        PrepublishState::Cancelled => log.cancel(by, at)?,
    }
    Ok(log.encode())
}

/// 画面が送った印（`value`）から、押した動きを決める。
pub fn state_of_request(request: &str) -> Result<PrepublishState, String> {
    match request.trim() {
        PRESS => Ok(PrepublishState::Ok),
        CANCEL => Ok(PrepublishState::Cancelled),
        other => Err(format!(
            "「{other}」は掲載前の確認の印ではありません（{PRESS} か {CANCEL}）"
        )),
    }
}

pub static DRAFTER: Prepublish = Prepublish;

pub struct Prepublish;

impl Drafter for Prepublish {
    fn id(&self) -> &'static str {
        "prepublish"
    }
    fn label(&self) -> &'static str {
        "掲載前の確認の記録"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J20"]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            if task.object_type != super::super::FlowObjectType::Deal || task.object_id.is_empty() {
                return Err(DraftError(
                    "この下書きは取引の「やること」にだけ出せます".into(),
                ));
            }
            let (listings, truncated) = read_listings(ctx, &task.object_id).await?;
            let rows: Vec<Row> = listings
                .into_iter()
                .map(|listing| Row {
                    record: ctx
                        .records
                        .iter()
                        .find(|r| r.kind == PREPUBLISH_OK && r.sub_id == listing.id)
                        .map(|r| r.value.clone()),
                    listing,
                })
                .collect();
            Ok(assemble(task, &rows, truncated))
        })
    }
}

// ---------------------------------------------------------------------------
// 組み立て（純粋。読むのは rows だけ）
// ---------------------------------------------------------------------------

/// 求人 1 件と、その求人に対する掲載前の確認の記録（保存された値）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub listing: ListingRow,
    pub record: Option<String>,
}

/// 同じ求人名が 2 つあることもあるので、欄の名前に求人の番号を添える。
fn row_label(l: &ListingRow) -> String {
    if l.title.is_empty() {
        format!("求人 {}", l.id)
    } else {
        format!("{}（求人 {}）", l.title, l.id)
    }
}

/// 下書きを組み立てる。確認した記録は「掲載前の確認をした」を押した人・時刻・取り消しまで含めて出す。
pub fn assemble(task: &FlowTask, rows: &[Row], truncated: bool) -> Vec<FlowDraft> {
    let portal = deep_link::hubspot_portal_id();
    let mut warnings: Vec<String> = Vec::new();
    if truncated {
        warnings.push(format!(
            "求人が {MAX_LISTINGS} 件を超えています。最初の {MAX_LISTINGS} 件だけ見ています"
        ));
    }
    if rows.is_empty() {
        warnings.push("この案件に求人がありません。".into());
    }
    let mut unreadable = 0;
    let mut confirmed = 0;
    let targets = rows.iter().filter(|r| is_target(&r.listing)).count();
    let mut fields = Vec::with_capacity(rows.len() + 1);
    for row in rows {
        if !is_target(&row.listing) {
            fields.push(FlowDraftField {
                label: row_label(&row.listing),
                current: Some(format!("対象外（{NOT_TARGET_STATUS}）")),
                proposed: None,
                source: "HubSpot の求人票の kyuujin_status".into(),
            });
            continue;
        }
        let (state, next) = match row.record.as_deref() {
            None => (
                "記録なし".to_string(),
                "CS が案件管理で「掲載前の確認をした」を押します".to_string(),
            ),
            Some(v) => match PrepublishLog::decode(v) {
                None => {
                    unreadable += 1;
                    (
                        "記録が読めません".to_string(),
                        "案件管理で記録を確かめてください".to_string(),
                    )
                }
                Some(log) => match log.current() {
                    Some(e) if e.state == PrepublishState::Ok => {
                        confirmed += 1;
                        (
                            format!("確認済み（{}・{}）", e.by, e.at),
                            "媒体に入稿します（公開は人が押します）".to_string(),
                        )
                    }
                    Some(e) => (
                        format!("取り消し済み（{}・{}）", e.by, e.at),
                        "原稿を直して、もう一度「掲載前の確認をした」を押します".to_string(),
                    ),
                    None => (
                        "記録なし".to_string(),
                        "CS が案件管理で「掲載前の確認をした」を押します".to_string(),
                    ),
                },
            },
        };
        fields.push(FlowDraftField {
            label: row_label(&row.listing),
            current: Some(state),
            proposed: Some(next),
            source: "HR_HR の記録（flow_records の prepublish_ok）".into(),
        });
    }
    if unreadable > 0 {
        warnings.push(format!(
            "記録が読めない求人が {unreadable} 件あります。確認済みとは扱いません。"
        ));
    }
    let mut all = vec![FlowDraftField {
        label: "確認済みの求人".into(),
        current: Some(if targets == rows.len() {
            format!("{confirmed} / {targets} 件")
        } else {
            format!(
                "{confirmed} / {targets} 件（{NOT_TARGET_STATUS}の {} 件は数えない）",
                rows.len() - targets
            )
        }),
        proposed: None,
        source: "HR_HR の記録（flow_records の prepublish_ok）".into(),
    }];
    all.extend(fields);

    let mut sources = vec![
        FlowDraftSource {
            label: "案件管理（掲載前の確認を押す画面）".into(),
            url: Some(format!("/app/job-copy?deal={}", task.object_id)),
            quote: None,
            at: None,
        },
        FlowDraftSource {
            label: "取引（HubSpot）".into(),
            url: Some(deep_link::record_url(
                &portal,
                RecordType::Deal,
                &task.object_id,
            )),
            quote: None,
            at: None,
        },
    ];
    for row in rows.iter().take(MAX_LISTING_SOURCES) {
        sources.push(FlowDraftSource {
            label: row_label(&row.listing),
            url: Some(format!(
                "https://app.hubspot.com/contacts/{portal}/record/0-420/{}/",
                row.listing.id
            )),
            quote: None,
            at: None,
        });
    }
    if rows.len() > MAX_LISTING_SOURCES {
        warnings.push(format!(
            "求人が {} 件あります。求人ごとのリンクは最初の {MAX_LISTING_SOURCES} 件だけ出しています",
            rows.len()
        ));
    }

    vec![FlowDraft {
        id: "records".into(),
        kind: FlowDraftKind::Checklist,
        title: "掲載前の確認の記録（取引 + 求人ごと）".into(),
        body_text: Some(
            "「掲載前の確認をした」を押すと、押した人と時刻が HR_HR の記録に残ります。\
             取り消しもでき、取り消した人と時刻も残ります。HubSpot には書きません。"
                .into(),
        ),
        fields: all,
        warnings,
        sources,
        ..Default::default()
    }]
}

#[cfg(test)]
#[path = "prepublish_tests.rs"]
mod tests;
