//! 質問に答えるための、読むだけの道具。画面 (`ask`) からも、ほかの機能（MTG 前の知らせ・求人の直し方など）
//! からも、同じ関数を呼ぶ。数はすべてここのコードが数え、AI には数えさせない。
//!
//! - [`applied`]: 応募が来ている求人
//! - [`similar`]: この取引に近い顧客・職種の、弊社の応募獲得実績
//! - [`proactive`]: 応募が急に減った案件の知らせ（テスターだけ）
//! - [`mtg_reminder`]: これからの MTG と、前回までに決まったこと
//!
//! 材料は求人の索引（メモリにある控え。求人を読み直さない）で、HubSpot を新しく読むのは期間の応募だけ。
//! 応募者の氏名・電話・メールは読まない。
use super::*;
use crate::handlers::cs_dashboard as cs;
use chrono::{Days, NaiveDate};
use ts_rs::TS;
pub(crate) mod applied;
pub(crate) mod flow_feed;
pub(crate) mod mtg_reminder;
pub(crate) mod occupation;
pub(crate) mod proactive;
pub(crate) mod proactive_read;
pub(crate) mod similar;

/// 直近 52 週の実績の合計。求人の索引に、求人ごとに 1 つ持つ。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct YearPerf {
    /// 数えた 52 週の最後の日（日曜）。
    pub(super) to: NaiveDate,
    /// 表示が 1 回以上あった週の数。
    pub(super) weeks: u32,
    pub(super) impressions: u64,
    pub(super) clicks: u64,
    pub(super) applications: u64,
    pub(super) cost_yen: u64,
}
const YEAR_DAYS: u64 = 52 * 7;

/// 今日までに終わった最後の週の日曜。
fn last_sunday(today: NaiveDate) -> NaiveDate {
    use chrono::Datelike;
    today - Days::new(u64::from(today.weekday().num_days_from_sunday()))
}
/// 週ごとの実績の JSON から、直近 52 週（表示のあった週だけ）の合計。1 週も無ければ None。
pub(super) fn year_perf(perf: &Value, today: NaiveDate) -> Option<YearPerf> {
    let to = last_sunday(today);
    let from = to - Days::new(YEAR_DAYS - 1);
    let mut out = YearPerf {
        to,
        weeks: 0,
        impressions: 0,
        clicks: 0,
        applications: 0,
        cost_yen: 0,
    };
    let day = |v: &Value| NaiveDate::parse_from_str(v.as_str()?, "%Y-%m-%d").ok();
    let n = |v: &Value| {
        v.as_f64()
            .filter(|v| v.is_finite() && *v > 0.0)
            .map_or(0, |v| v.round() as u64)
    };
    for row in perf["rows"].as_array()? {
        let (Some(start), Some(end)) = (day(&row["period_start"]), day(&row["period_end"])) else {
            continue;
        };
        if start < from || end > to || n(&row["impressions"]) == 0 {
            continue;
        }
        out.weeks += 1;
        out.impressions += n(&row["impressions"]);
        out.clicks += n(&row["clicks"]);
        out.applications += n(&row["applications"]);
        out.cost_yen += n(&row["cost_yen"]);
    }
    (out.weeks > 0).then_some(out)
}
/// 道具が使う値を持っている索引か。値を足す前の控えなら false（起動時に作り直す）。
/// 作り直しの間に差し替わった数件だけが値を持つことがあるので、実績のある求人の 1 割以上が持つかで見る。
pub(super) fn has_tool_columns(index: &Index) -> bool {
    let (mut all, mut with) = (0usize, 0usize);
    for perf in index.records.iter().filter_map(|r| r.perf.as_ref()) {
        all += 1;
        with += usize::from(perf.year.is_some());
    }
    // 開始日・終了日の代わりの日付も、足す前の控えには無い。
    let dated = index.records.iter().filter(|r| r.spare_dates.is_some());
    (all == 0 || with * 10 >= all) && dated.count() * 10 >= index.records.len()
}

/// 掲載中になった日時（公開を知らせる行 J20e 用）を持っている索引か。足す前の控えなら false（起動時に作り直す）。
/// 見方は [`has_tool_columns`] と同じ。
pub(super) fn has_live_since(index: &Index) -> bool {
    let live = |r: &&Listing| r.publication_status.as_deref() == Some("掲載中");
    let since = |r: &&Listing| (r.spare_dates.as_ref()).is_some_and(|s| s.live_since.is_some());
    let all = index.records.iter().filter(live).count();
    index.records.iter().filter(live).filter(since).count() * 10 >= all
}

/// 道具が答えを出せない理由。画面にそのまま出せる文を持つ。
#[derive(Debug)]
pub(crate) enum ToolError {
    /// 求人の一覧・会社の一覧を準備している。少し待てば答えられる。
    Preparing,
    /// 条件が合わない・見つからない。
    Cannot(String),
    Read(ReadError),
}
impl From<ReadError> for ToolError {
    fn from(e: ReadError) -> Self {
        Self::Read(e)
    }
}

const PORTAL: &str = "https://app.hubspot.com/contacts";
fn listing_url(id: &str) -> String {
    format!(
        "{PORTAL}/{}/record/0-420/{id}",
        crate::hubspot::deep_link::hubspot_portal_id()
    )
}
fn deal_url(id: &str) -> String {
    format!(
        "{PORTAL}/{}/record/0-3/{id}",
        crate::hubspot::deep_link::hubspot_portal_id()
    )
}

/// 求人・取引・会社をまとめて引くための土台。求人は索引をそのまま指し、写しを作らない。
struct Base {
    index: Arc<Index>,
    deals: HashMap<String, usize>,
    companies: Arc<home::CompanyMap>,
}
use std::collections::{HashMap, HashSet};

/// 求人の今の契約。
#[derive(Clone, Copy)]
struct Contract<'a> {
    deal: &'a Deal,
    active: bool,
}

/// オプションの契約のステージ（「オプション（求人追加・一次対応）」「満了済オプション（一次対応・追加）」）。
/// 追加の契約が終わったもので、満了日が過ぎていても直す日付ではない。
const OPTION_STAGES: [&str; 2] = ["1049738304", "1281526627"];
pub(super) fn is_option(deal: &Deal) -> bool {
    deal.stage
        .as_deref()
        .is_some_and(|s| OPTION_STAGES.contains(&s))
}

impl Base {
    async fn load(service: &JobReadService) -> Result<Self, ToolError> {
        let index = service
            .listing_index
            .state
            .read()
            .await
            .snapshot
            .clone()
            .filter(|index| has_tool_columns(index))
            .ok_or(ToolError::Preparing)?;
        let companies = home::load_companies(service, &index)
            .await
            .map_err(|_| ToolError::Preparing)?;
        let deals = index
            .deals
            .iter()
            .enumerate()
            .map(|(i, d)| (d.id.clone(), i))
            .collect();
        Ok(Self {
            index,
            deals,
            companies,
        })
    }
    fn deal(&self, id: &str) -> Option<&Deal> {
        self.deals.get(id).map(|i| &self.index.deals[*i])
    }
    fn active(deal: &Deal) -> bool {
        !owner_todo::ENDED_STAGES.contains(&deal.stage.as_deref().unwrap_or(""))
    }
    /// 求人に付いている取引（求人票の「今の契約」を先に）。
    fn linked<'a>(&'a self, row: &'a Listing) -> Vec<&'a Deal> {
        row.current_deal
            .as_deref()
            .into_iter()
            .chain(row.deal_ids.iter().map(String::as_str))
            .filter_map(|id| self.deal(id))
            .collect()
    }
    /// 今の契約: 契約中の取引のうち、求人票の「今の契約」に書いてあるもの、無ければ一番新しいもの。
    /// 契約中のものが無ければ、終わった契約から同じ順で選ぶ。
    /// 満了日の過ぎたオプションの取引は、その求人にオプションでない取引も付いているときは候補から外す
    /// （今の契約が終わっていれば、応募は終わった契約の方に付く。オプションしか付いていない求人は今までどおり）。
    fn contract<'a>(&'a self, row: &'a Listing) -> Option<Contract<'a>> {
        let current = row.current_deal.as_deref();
        let day = today();
        let linked: Vec<&Deal> = self.linked(row);
        let non_option = linked.iter().any(|d| !is_option(d));
        let linked: Vec<&Deal> = linked
            .into_iter()
            .filter(|d| {
                !(non_option
                    && is_option(d)
                    && d.assignment
                        .contract_expiration_date
                        .as_deref()
                        .and_then(owner_todo::date)
                        .is_some_and(|x| x < day))
            })
            .collect();
        let active = linked.iter().any(|d| Self::active(d));
        linked
            .into_iter()
            .filter(|d| Self::active(d) == active)
            .max_by_key(|d| {
                (
                    Some(d.id.as_str()) == current,
                    d.created_at.as_deref(),
                    d.id.as_str(),
                )
            })
            .map(|deal| Contract { deal, active })
    }
    fn company_id(&self, deal: &Deal) -> Option<&str> {
        self.companies
            .deal_company
            .get(&deal.id)
            .map(String::as_str)
    }
    /// 会社のいまの名前。会社が決まらない取引は取引名。
    fn company(&self, deal: &Deal) -> String {
        self.company_id(deal)
            .and_then(|id| self.companies.names.get(id))
            .and_then(|n| n.as_deref())
            .or(deal.name.as_deref())
            .unwrap_or("（会社名なし）")
            .to_owned()
    }
    /// 会社名か取引名に、その文字が入っているか（空白・記号・大小は見ない）。
    fn company_matches(&self, deal: &Deal, word: &str) -> bool {
        let needle = normalize(word);
        !needle.is_empty()
            && (normalize(&self.company(deal)).contains(&needle)
                || normalize(deal.name.as_deref().unwrap_or("")).contains(&needle))
    }
}

/// 会社名（表記の揺れをそろえたもの、`company_key`）→ 納品管理に契約中の取引があるか。
pub(in crate::handlers::job_copy_live) async fn contracts(
    service: &JobReadService,
) -> Result<HashMap<String, bool>, ToolError> {
    let base = Base::load(service).await?;
    let mut out = HashMap::new();
    for deal in &base.index.deals {
        if !super::is_delivery(deal.pipeline.as_deref()) {
            continue;
        }
        let key = super::company_key(&base.company(deal));
        *out.entry(key).or_insert(false) |= Base::active(deal);
    }
    Ok(out)
}

/// 稼働中の納品管理の取引が 2 件以上ある会社の鍵（`company_key`）。
/// 同じ会社の別の契約が並ぶときに、短い名前を足すかどうかを決めるのに使う。
pub(in crate::handlers::job_copy_live) async fn shared_companies(
    service: &JobReadService,
) -> Result<HashSet<String>, ToolError> {
    let base = Base::load(service).await?;
    let mut counts: HashMap<String, usize> = HashMap::new();
    for deal in &base.index.deals {
        if !super::is_delivery(deal.pipeline.as_deref()) || !Base::active(deal) {
            continue;
        }
        *counts
            .entry(super::company_key(&base.company(deal)))
            .or_default() += 1;
    }
    Ok(counts
        .into_iter()
        .filter(|(_, n)| *n >= 2)
        .map(|(key, _)| key)
        .collect())
}

/// 日本時間の今日。
pub(crate) fn today() -> NaiveDate {
    owner_todo::today(chrono::Utc::now())
}
fn median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    Some(if values.len() % 2 == 1 {
        values[mid]
    } else {
        (values[mid - 1] + values[mid]) / 2.0
    })
}
fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// 人に選んでもらう候補（会社名・担当者名が複数当たったとき）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
pub(crate) struct AskChoice {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) note: String,
}

#[cfg(test)]
mod proactive_tests;
#[cfg(test)]
mod tests;
