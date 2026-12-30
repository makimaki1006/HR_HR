//! CS の下書き (便り・掲載 0 件・まとめのメール) が共有する読み取り。**読むだけ**。
//!
//! - 応募は、応募日 (無ければ作成日) だけを読む。**氏名・電話・メールは読まない**
//! - 一部だけ読めたときは、読めた分だけを全体として出さず、失敗にする

use chrono::NaiveDate;

use super::cs_assigned::{contact_emails, first_company, owner_name_of, parse_day};
use super::listing_status::ListingRow;
use super::*;
use crate::flow::FlowObjectType;
use crate::hubspot::{deep_link, HubSpotRecord, RecordType};

const LISTING: &str = "0-420";
const APPLICATION: &str = "0-421";
/// 掲載中・掲載が終わった求人の状態 (HubSpot の `kyuujin_status`)
pub const LIVE: &str = "公開中";
pub const ENDED: &str = "公開終了";
/// 1 案件で読む上限。超えたら読まずに失敗にする (一部だけで「0 件」と言わない)
const MAX_LISTINGS: usize = 1000;
const MAX_APPLICATIONS: usize = 5000;

fn prop(r: &HubSpotRecord, name: &str) -> Option<String> {
    r.properties
        .get(name)
        .cloned()
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// 取引 1 件の「やること」か
pub fn check_deal(task: &FlowTask) -> Result<(), DraftError> {
    if task.object_type == FlowObjectType::Deal && !task.object_id.is_empty() {
        return Ok(());
    }
    Err(DraftError(
        "この下書きは取引の「やること」にだけ出せます".into(),
    ))
}

/// 案件に付いた求人の全部 (ID の順)
pub async fn listings(ctx: &DraftCtx, deal_id: &str) -> Result<Vec<ListingRow>, DraftError> {
    let hs = ctx.hubspot()?;
    let mut ids = hs
        .batch_association_ids_complete("deals", LISTING, &[deal_id.to_string()])
        .await?
        .remove(deal_id)
        .unwrap_or_default();
    ids.sort();
    ids.dedup();
    if ids.len() > MAX_LISTINGS {
        return Err(DraftError(format!(
            "求人票が {} 件あり、上限（{MAX_LISTINGS} 件）を超えるため読んでいません",
            ids.len()
        )));
    }
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let mut rows: Vec<ListingRow> = hs
        .batch_read(
            LISTING,
            &ids,
            &[
                "hs_name",
                "kyuujin_status",
                "hs_v2_date_entered_current_stage",
            ],
        )
        .await?
        .iter()
        .map(|r| ListingRow {
            id: r.id.clone(),
            title: prop(r, "hs_name").unwrap_or_default(),
            status: prop(r, "kyuujin_status").unwrap_or_default(),
            entered_at: prop(r, "hs_v2_date_entered_current_stage").unwrap_or_default(),
        })
        .collect();
    if rows.len() != ids.len() {
        return Err(DraftError(
            "求人票の一部を読めませんでした。少し待ってから作り直してください".into(),
        ));
    }
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(rows)
}

/// 案件の応募の日 (人の情報は持たない)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Applications {
    pub days: Vec<NaiveDate>,
    /// 応募日も作成日も読めない応募の数
    pub undated: usize,
}

/// 求人に付いた応募の全部の日。1 件でも読めなければ失敗
pub async fn applications(
    ctx: &DraftCtx,
    listings: &[ListingRow],
) -> Result<Applications, DraftError> {
    let hs = ctx.hubspot()?;
    let from: Vec<String> = listings.iter().map(|l| l.id.clone()).collect();
    if from.is_empty() {
        return Ok(Applications::default());
    }
    let mut ids: Vec<String> = hs
        .batch_association_ids_complete(LISTING, APPLICATION, &from)
        .await?
        .into_values()
        .flatten()
        .collect();
    ids.sort();
    ids.dedup();
    if ids.len() > MAX_APPLICATIONS {
        return Err(DraftError(format!(
            "応募が {} 件あり、上限（{MAX_APPLICATIONS} 件）を超えるため読んでいません",
            ids.len()
        )));
    }
    if ids.is_empty() {
        return Ok(Applications::default());
    }
    let rows = hs
        .batch_read(APPLICATION, &ids, &["yingmuri", "hs_createdate"])
        .await?;
    if rows.len() != ids.len() {
        return Err(DraftError(
            "応募の一部を読めませんでした。少し待ってから作り直してください".into(),
        ));
    }
    let mut out = Applications::default();
    for r in &rows {
        let day = ["yingmuri", "hs_createdate"]
            .iter()
            .find_map(|k| prop(r, k).and_then(|v| parse_day(&v)));
        match day {
            Some(d) => out.days.push(d),
            None => out.undated += 1,
        }
    }
    Ok(out)
}

/// メールに要る、顧客と担当
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Customer {
    pub company: Option<String>,
    pub to: Vec<String>,
    pub to_truncated: bool,
    pub owner_name: Option<String>,
}

pub async fn customer(ctx: &DraftCtx, deal_id: &str) -> Result<Customer, DraftError> {
    let hs = ctx.hubspot()?;
    let (deal, assoc) = hs
        .get_object_with_associations(
            "deals",
            deal_id,
            &["consultant"],
            &["contacts", "companies"],
        )
        .await?;
    let company = first_company(hs, &assoc).await?;
    let (to, to_truncated) = contact_emails(hs, &assoc).await?;
    let owner_name = match prop(&deal, "consultant") {
        Some(id) => match hs.owner_by_id(&id, false).await {
            Ok(v) => owner_name_of(&v),
            Err(HubSpotError::NotFound) => None,
            Err(e) => return Err(e.into()),
        },
        None => None,
    };
    Ok(Customer {
        company,
        to,
        to_truncated,
        owner_name,
    })
}

impl Customer {
    /// 文面に入れる会社名 (無ければ、人が気づく印)
    pub fn company_text(&self) -> &str {
        self.company
            .as_deref()
            .unwrap_or("（会社名を確認してください）")
    }
    pub fn owner_text(&self) -> &str {
        self.owner_name
            .as_deref()
            .unwrap_or("（担当名を確認してください）")
    }
    /// 宛先・会社名の抜け
    pub fn warnings(&self) -> Vec<String> {
        let mut out = vec![];
        if self.company.is_none() {
            out.push("会社名が取引に結び付いていません。".into());
        }
        if self.owner_name.is_none() {
            out.push("担当の氏名が読めませんでした。".into());
        }
        match self.to.len() {
            0 => out.push("宛先になるコンタクトのメールがありません。".into()),
            1 => {}
            n => out.push(format!(
                "コンタクトが {n} 件あります。宛先を確かめてください。"
            )),
        }
        if self.to_truncated {
            out.push("コンタクトが多いため、一部だけ読んでいます。".into());
        }
        out
    }
}

pub fn deal_source(task: &FlowTask) -> FlowDraftSource {
    FlowDraftSource {
        label: "取引（HubSpot）".into(),
        url: Some(deep_link::record_url(
            &deep_link::hubspot_portal_id(),
            RecordType::Deal,
            &task.object_id,
        )),
        ..Default::default()
    }
}

/// その状態に入った日 (日本時間)
pub fn entered_day(l: &ListingRow) -> Option<NaiveDate> {
    parse_day(&l.entered_at)
}

pub fn jp_day(d: NaiveDate) -> String {
    d.format("%-m月%-d日").to_string()
}
