//! CS の下書き (便り・掲載 0 件・まとめのメール) が共有する読み取り。**読むだけ**。
//!
//! - 応募は、応募日 (無ければ作成日) だけを読む。**氏名・電話・メールは読まない**
//! - 一部だけ読めたときは、読めた分だけを全体として出さず、失敗にする

use chrono::NaiveDate;

use super::cs_assigned::{contact_emails, first_company, owner_name_of, parse_day};
use super::listing_status::ListingRow;
use super::*;
use crate::flow::FlowObjectType;
use crate::handlers::job_copy_live::flow_feed::{reclogi_last, unconfirmed};
use crate::hubspot::{deep_link, HubSpotRecord, RecordType};

const LISTING: &str = "0-420";
const APPLICATION: &str = "0-421";
/// 掲載中・掲載が終わった求人の状態 (HubSpot の `kyuujin_status`)
pub const LIVE: &str = "公開中";
pub const ENDED: &str = "公開終了";
/// 最後に媒体の一覧で見た日
const LAST_SEEN: &str = "saishuu_csv_kenshutsu_bi";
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

/// 求人 1 件と、媒体の一覧で最後に見た日 (リクロジは、応募が最後に入った日。[`fill_reclogi`] で入れる)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub row: ListingRow,
    pub seen: Option<NaiveDate>,
    /// 媒体 (`hrh` / `airwork` / `reclogi`。番号が 1 つに決まらなければ空)
    pub media: &'static str,
}

impl std::ops::Deref for Listing {
    type Target = ListingRow;
    fn deref(&self) -> &ListingRow {
        &self.row
    }
}

/// 媒体からの取り込みを確かめられない、掲載中の求人の数 (最後に見た日が無いか、媒体ごとの日数を超えて古い)
pub fn unseen<'a>(listings: impl Iterator<Item = &'a Listing>, today: NaiveDate) -> usize {
    listings
        .filter(|l| l.status == LIVE && unconfirmed(l.media, l.seen, today))
        .count()
}

/// 掲載中のリクロジの求人があれば、リクロジの応募が最後に HubSpot に入った日を入れる
pub async fn fill_reclogi(ctx: &DraftCtx, listings: &mut [Listing]) -> Result<(), DraftError> {
    let live = |l: &Listing| l.media == "reclogi" && l.status == LIVE;
    if !listings.iter().any(live) {
        return Ok(());
    }
    let last = reclogi_last(ctx.hubspot()?).await?;
    for l in listings {
        if l.media == "reclogi" {
            l.seen = last;
        }
    }
    Ok(())
}

/// 案件に付いた求人の全部 (ID の順)
pub async fn listings(ctx: &DraftCtx, deal_id: &str) -> Result<Vec<Listing>, DraftError> {
    listings_of(ctx, &[deal_id.to_string()]).await
}

/// 同じ会社の別の契約に付いた求人 (この案件にも付いているものは除く)。
/// 更新した契約では、求人が前の契約に付いたままのことがある。会社が無ければ確かめられないので失敗にする
pub async fn sibling_listings(
    ctx: &DraftCtx,
    deal_id: &str,
    own: &[Listing],
) -> Result<Vec<Listing>, DraftError> {
    let hs = ctx.hubspot()?;
    let companies: Vec<String> = hs
        .batch_association_ids_complete("deals", "companies", &[deal_id.to_string()])
        .await?
        .into_values()
        .flatten()
        .collect();
    if companies.is_empty() {
        return Err(DraftError(
            "会社が取引に結び付いていないため、同じ会社の別の契約の求人を確かめられません。文は作っていません".into(),
        ));
    }
    let mut deals: Vec<String> = hs
        .batch_association_ids_complete("companies", "deals", &companies)
        .await?
        .into_values()
        .flatten()
        .filter(|d| d != deal_id)
        .collect();
    deals.sort();
    deals.dedup();
    if deals.is_empty() {
        return Ok(vec![]);
    }
    let mut out = listings_of(ctx, &deals).await?;
    out.retain(|l| !own.iter().any(|o| o.id == l.id));
    Ok(out)
}

async fn listings_of(ctx: &DraftCtx, deals: &[String]) -> Result<Vec<Listing>, DraftError> {
    let hs = ctx.hubspot()?;
    let mut ids: Vec<String> = hs
        .batch_association_ids_complete("deals", LISTING, deals)
        .await?
        .into_values()
        .flatten()
        .collect();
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
    let mut rows: Vec<Listing> = hs
        .batch_read(
            LISTING,
            &ids,
            &[
                "hs_name",
                "kyuujin_status",
                "hs_v2_date_entered_current_stage",
                LAST_SEEN,
                "id_reclogi",
                "id_hrhakkaa",
                "id_airwork",
            ],
        )
        .await?
        .iter()
        .map(|r| Listing {
            row: ListingRow {
                id: r.id.clone(),
                title: prop(r, "hs_name").unwrap_or_default(),
                status: prop(r, "kyuujin_status").unwrap_or_default(),
                entered_at: prop(r, "hs_v2_date_entered_current_stage").unwrap_or_default(),
            },
            seen: prop(r, LAST_SEEN).and_then(|v| parse_day(&v)),
            media: match ["id_hrhakkaa", "id_airwork", "id_reclogi"].map(|k| prop(r, k).is_some()) {
                [true, false, false] => "hrh",
                [false, true, false] => "airwork",
                [false, false, true] => "reclogi",
                _ => "",
            },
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
    listings: &[Listing],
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
    /// 取引の応募数の項目 (人が入れる) と契約開始日
    pub item: Option<String>,
    pub contract_start: Option<NaiveDate>,
}

pub async fn customer(ctx: &DraftCtx, deal_id: &str) -> Result<Customer, DraftError> {
    let hs = ctx.hubspot()?;
    let (deal, assoc) = hs
        .get_object_with_associations(
            "deals",
            deal_id,
            &["consultant", "oubo", "contract_start_date"],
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
        item: prop(&deal, "oubo"),
        contract_start: prop(&deal, "contract_start_date").and_then(|v| parse_day(&v)),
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
            out.push("会社名が分かりません（取引に会社が付いていないか、2 社以上あって主の会社が決まっていません）。".into());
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
