//! HubSpot に項目を作らず HR_HR 側に持つ記録 (監査 Turso の `flow_records`)。
//!
//! 決まりの表では、項目名のかわりに `record:first_mtg_date` のように書く。日付の元
//! (`"date": {"from": "property", "property": "record:first_mtg_date"}`) にも、条件 (`empty` / `not_empty` など) にも使える。
//! 周回が記録を取引の値に混ぜる ([`attach`]) ので、判定の側は HubSpot の項目と同じに扱う。

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ts_rs::TS;

use super::detect::FlowRecord;
use crate::audit::AuditDb;
use crate::crm::talk_review::store::blocking;

/// 決まりの表で記録を指すときの頭
pub const PREFIX: &str = "record:";
/// 初回 MTG の予定日 (取引に 1 つ、`YYYY-MM-DD`)
pub const FIRST_MTG_DATE: &str = "first_mtg_date";
/// 掲載前の確認をした日 (取引 + 求人ごと、`YYYY-MM-DD`)
pub const PREPUBLISH_OK: &str = "prepublish_ok";

/// 記録の種類。増やすときはここに 1 行足す
pub struct RecordKind {
    pub kind: &'static str,
    /// 求人ごとに 1 つ (`sub_id` に求人の ID)。false なら取引に 1 つ
    pub per_listing: bool,
    check: fn(&str) -> bool,
}

const KINDS: &[RecordKind] = &[
    RecordKind {
        kind: FIRST_MTG_DATE,
        per_listing: false,
        check: is_date,
    },
    RecordKind {
        kind: PREPUBLISH_OK,
        per_listing: true,
        check: is_date,
    },
];

fn is_date(s: &str) -> bool {
    s.len() == 10 && chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

fn is_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit())
}

pub fn kind(name: &str) -> Option<&'static RecordKind> {
    KINDS.iter().find(|k| k.kind == name)
}

/// 決まりの表の項目名が記録を指すか
pub fn is_record_property(property: &str) -> bool {
    property.starts_with(PREFIX)
}

/// 記録 1 つ。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FlowRecordValue {
    pub deal_id: String,
    pub kind: String,
    /// 求人ごとの記録なら求人の ID。取引に 1 つの記録は空
    pub sub_id: String,
    pub value: String,
    pub by: String,
    pub at: String,
}

fn row(r: HashMap<String, Value>) -> FlowRecordValue {
    let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    FlowRecordValue {
        deal_id: s("deal_id"),
        kind: s("kind"),
        sub_id: s("sub_id"),
        value: s("value"),
        by: s("by_email"),
        at: s("at"),
    }
}

/// 取引 1 件の記録
pub async fn of_deal(audit: &AuditDb, deal_id: &str) -> Result<Vec<FlowRecordValue>, String> {
    let deal_id = deal_id.to_string();
    blocking(audit, move |t| {
        t.query(
            "SELECT deal_id, kind, sub_id, value, by_email, at FROM flow_records WHERE deal_id = ?1 ORDER BY kind, sub_id",
            &[&deal_id],
        )
        .map(|rows| rows.into_iter().map(row).collect())
    })
    .await
}

/// 周回が使う全部の記録
pub async fn all(audit: &AuditDb) -> Result<Vec<FlowRecordValue>, String> {
    blocking(audit, |t| {
        t.query(
            "SELECT deal_id, kind, sub_id, value, by_email, at FROM flow_records",
            &[],
        )
        .map(|rows| rows.into_iter().map(row).collect())
    })
    .await
}

/// 記録を入れる (空の値なら消す)。
/// 書き換えるたびに、前と後の値を `activity_logs` に 1 行残す
pub async fn save(
    audit: &AuditDb,
    deal_id: &str,
    kind_name: &str,
    sub_id: &str,
    value: &str,
    who: &Who,
) -> Result<(), SaveError> {
    let value = value.trim();
    let bad = |m: &str| Err(SaveError::Invalid(m.into()));
    let Some(k) = kind(kind_name) else {
        return bad("この種類の記録はありません");
    };
    if !is_id(deal_id) {
        return bad("取引の番号が正しくありません");
    }
    if k.per_listing != is_id(sub_id) || (!k.per_listing && !sub_id.is_empty()) {
        return bad("求人の番号が正しくありません");
    }
    if !value.is_empty() && !(k.check)(value) {
        return bad("日付は YYYY-MM-DD で入れてください");
    }
    let (deal, sub, value, who, a) = (
        deal_id.to_string(),
        sub_id.to_string(),
        value.to_string(),
        who.clone(),
        audit.clone(),
    );
    let kind = k.kind;
    blocking(audit, move |t| {
        let before = t
            .query(
                "SELECT value FROM flow_records WHERE deal_id = ?1 AND kind = ?2 AND sub_id = ?3",
                &[&deal, &kind, &sub],
            )?
            .first()
            .and_then(|r| r.get("value").and_then(Value::as_str).map(String::from));
        if before.as_deref().unwrap_or("") == value {
            return Ok(());
        }
        if value.is_empty() {
            t.execute(
                "DELETE FROM flow_records WHERE deal_id = ?1 AND kind = ?2 AND sub_id = ?3",
                &[&deal, &kind, &sub],
            )?;
        } else {
            t.execute(
                "INSERT INTO flow_records (deal_id, kind, sub_id, value, by_email, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                 ON CONFLICT(deal_id, kind, sub_id) DO UPDATE SET value = excluded.value, by_email = excluded.by_email, at = excluded.at",
                &[&deal, &kind, &sub, &value, &who.email, &crate::audit::now_iso8601()],
            )?;
        }
        let meta = json!({ "kind": kind, "sub_id": sub, "before": before, "after": value }).to_string();
        crate::audit::dao::insert_activity(
            &a,
            &who.account_id,
            &who.session_id,
            "flow_record",
            "deal",
            &deal,
            &meta,
        );
        Ok(())
    })
    .await
    .map_err(SaveError::Unavailable)
}

/// 入れた人
#[derive(Debug, Clone, Default)]
pub struct Who {
    pub email: String,
    pub account_id: String,
    pub session_id: String,
}

impl Who {
    /// ログインの情報から。アカウントの番号が無ければメールで代わりにする
    pub async fn of(session: &tower_sessions::Session, email: &str) -> Self {
        let get = |k: &'static str| async move {
            session
                .get::<String>(k)
                .await
                .ok()
                .flatten()
                .unwrap_or_default()
        };
        let account = get(crate::SESSION_ACCOUNT_ID_KEY).await;
        Who {
            email: email.to_string(),
            account_id: if account.is_empty() {
                email.to_string()
            } else {
                account
            },
            session_id: get(crate::SESSION_LOGIN_SESSION_ID_KEY).await,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveError {
    /// 入力の誤り (人に見せる文)
    Invalid(String),
    Unavailable(String),
}

/// 記録を取引の値に混ぜる (`record:<種類>`)。求人ごとの記録は、一番新しい日を使う。前に混ぜた値は消してから入れる
pub fn attach(records: &mut [FlowRecord], values: &[FlowRecordValue]) {
    let mut by_deal: HashMap<&str, Vec<&FlowRecordValue>> = HashMap::new();
    for v in values {
        by_deal.entry(v.deal_id.as_str()).or_default().push(v);
    }
    for r in records {
        r.props.retain(|k, _| !is_record_property(k));
        for v in by_deal.get(r.id.as_str()).into_iter().flatten() {
            let slot = r.props.entry(format!("{PREFIX}{}", v.kind)).or_default();
            if v.value > *slot {
                *slot = v.value.clone();
            }
        }
    }
}
