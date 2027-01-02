//! 作った下調べを、商談が終わるまで残す (監査 Turso の `flow_meeting_preps`。取引 1 件に 1 行)。
//!
//! アポを取った日に作ったものを商談の前日に開くので、プロセスの中だけでは足りない (再起動のたびに作り直しになる)。
//! 残すのは、確かめを通った文・根拠の引用・読んだページと、**どの商談日・どの会社で作ったか**だけ。
//! 電話の文字起こしの全文とサイトの文は残さない。商談日か主の会社が変わるまで同じものを出し、変わったら使わない。
//! 90 日で消す (`audit::dao::purge_old_activity`)。見せるのは下書きと同じで、担当と管理者だけ

use std::collections::HashMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{FlowDraftSource, Materials};
use crate::audit::AuditDb;
use crate::crm::talk_review::store::blocking;

/// 確かめを通った 1 件 (会社の事業か、質問の案)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Item {
    pub question: bool,
    pub text: String,
    pub quote: String,
    /// 出どころと、だれの発言か
    pub who: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Sheet {
    /// 作ったときの商談日と、主の会社の番号 (無ければ空)
    pub meeting: String,
    pub company: String,
    /// 使った電話と、その文字起こしがあったか
    pub call: Option<String>,
    pub transcript: bool,
    /// AI に聞いた時刻
    pub asked: chrono::DateTime<chrono::FixedOffset>,
    /// 人が開く前に作った
    pub ahead: bool,
    pub items: Vec<Item>,
    pub sources: Vec<FlowDraftSource>,
    pub warnings: Vec<String>,
    /// 「会社のサイト」の欄
    pub site: String,
    /// 会社の採用ページの欄 (前の版で残したものには無い)
    #[serde(default)]
    pub recruit: Vec<(String, String)>,
}

impl Sheet {
    /// 今の商談日と会社で作ったものか (今回読めなかった方は、変わっていないとみなす)
    pub fn is_for(&self, m: &Materials) -> bool {
        (!m.deal_read || self.meeting == m.meeting_at.as_deref().unwrap_or(""))
            && (!m.company_checked || self.company == m.primary_company.as_deref().unwrap_or(""))
    }
}

/// 取引 → (商談日, 会社)
pub(super) type Index = HashMap<String, (String, String)>;

/// 残してあるものの一覧。起動の後に 1 回だけ読み、残すたびに足す
static INDEX: Mutex<Option<Index>> = Mutex::new(None);

fn with_index<T>(f: impl FnOnce(&mut Option<Index>) -> T) -> T {
    f(&mut INDEX.lock().unwrap_or_else(|e| e.into_inner()))
}

fn text(r: &HashMap<String, Value>, k: &str) -> String {
    r.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

pub(super) async fn index(audit: &AuditDb) -> Result<Index, String> {
    if let Some(i) = with_index(|i| i.clone()) {
        return Ok(i);
    }
    let read = read_index(audit).await?;
    Ok(with_index(|i| {
        // 読んでいる間に残した分を消さない
        let mut all = read;
        all.extend(i.take().unwrap_or_default());
        i.insert(all).clone()
    }))
}

async fn read_index(audit: &AuditDb) -> Result<Index, String> {
    let rows = blocking(audit, |t| {
        t.query(
            "SELECT deal_id, meeting_on, company_id FROM flow_meeting_preps",
            &[],
        )
    })
    .await?;
    Ok(rows
        .iter()
        .map(|r| {
            (
                text(r, "deal_id"),
                (text(r, "meeting_on"), text(r, "company_id")),
            )
        })
        .collect())
}

pub(super) async fn get(audit: Option<&AuditDb>, deal: &str) -> Result<Option<Sheet>, String> {
    let Some(audit) = audit else {
        return Ok(None);
    };
    let deal = deal.to_string();
    let rows = blocking(audit, move |t| {
        t.query(
            "SELECT body FROM flow_meeting_preps WHERE deal_id = ?1",
            &[&deal],
        )
    })
    .await?;
    // 読めない形 (前の版で残したものなど) は、無いのと同じ
    Ok(rows
        .first()
        .and_then(|r| serde_json::from_str(&text(r, "body")).ok()))
}

pub(super) async fn save(audit: &AuditDb, deal: &str, s: &Sheet) -> Result<(), String> {
    let body = serde_json::to_string(s).map_err(|e| e.to_string())?;
    let (id, meeting, company) = (deal.to_string(), s.meeting.clone(), s.company.clone());
    let at = s.asked.with_timezone(&chrono::Utc).to_rfc3339();
    blocking(audit, move |t| {
        t.execute(
            "INSERT INTO flow_meeting_preps (deal_id, meeting_on, company_id, body, made_at) \
             VALUES (?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT (deal_id) DO UPDATE SET meeting_on = excluded.meeting_on, \
             company_id = excluded.company_id, body = excluded.body, made_at = excluded.made_at",
            &[&id, &meeting, &company, &body, &at],
        )
    })
    .await?;
    with_index(|i| {
        if let Some(i) = i {
            i.insert(deal.to_string(), (s.meeting.clone(), s.company.clone()));
        }
    });
    Ok(())
}
