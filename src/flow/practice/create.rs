//! 取引を新しく作る前の用意。ワークフローの代わりに、練習の取引の隣に納品管理・計上・次の契約の取引を作る。
//!
//! ここは読むだけで、作る中身 ([`NewDeal`]) を決める。確かめて作るのは門 ([`super::gate`]) と [`super::out`]。
//! 元の取引・会社・担当者は、どれも練習のために作った物だけを使う。

use std::collections::BTreeMap;

use chrono::{Days, NaiveDate};
use serde_json::Value;

use super::store::{self, PracticeDeal, PracticeState};
use super::{gate::Stopped, MARK};
use crate::audit::AuditDb;
use crate::flow::detect::parse_hubspot_time;
use crate::flow::drafts::order_form::expiry;
use crate::flow::rules::{CONTRACT_END, CONTRACT_START, CONTRACT_TYPE};
use crate::hubspot::{HubSpotClient, RecordType};

/// 納品管理のパイプライン
const DELIVERY: &str = "21596025";
const COMPANY: &str = "company_name";

/// 作る取引の種類。ステージはここで決まり、ほかから受け取らない
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewKind {
    /// 納品管理の取引 (成約のとき)
    Delivery,
    /// 計上の取引 (成約のとき)
    Billing,
    /// 次の契約の取引 (継続のとき)
    NextContract,
}

impl NewKind {
    pub const ALL: [NewKind; 3] = [Self::Delivery, Self::Billing, Self::NextContract];

    /// 記録・API に使う名前
    pub fn id(self) -> &'static str {
        match self {
            Self::Delivery => "delivery",
            Self::Billing => "billing",
            Self::NextContract => "next_contract",
        }
    }

    pub fn of(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Delivery => "納品管理の取引",
            Self::Billing => "計上の取引",
            Self::NextContract => "次の契約の取引",
        }
    }

    fn name_head(self) -> &'static str {
        match self {
            Self::Delivery => "納品",
            Self::Billing => "計上",
            Self::NextContract => "次の契約",
        }
    }

    /// 作れる元の取引のステージ (パイプライン, ステージ, 名前)
    fn from(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Delivery | Self::Billing => ("21724969", "52017683", "成約"),
            Self::NextContract => (DELIVERY, "66848546", "継続済"),
        }
    }

    /// HubSpot で作るステージ (パイプライン, ステージ, 名前)。作っただけでは社内へ知らせもシートの行も出ないと、
    /// HubSpot のワークフローの写しで確かめた所だけ
    pub fn stage(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Delivery | Self::NextContract => (DELIVERY, "52016153", "運用MTG実施前"),
            Self::Billing => ("22417753", "53282376", "計上待ち"),
        }
    }

    /// 作った後、枠の中でいるとみなすステージ。計上は 1 次チェックから見せる
    /// (HubSpot で 1 次チェックに置くと、シートに行が出る)
    pub(super) fn frame_stage(self) -> Option<super::gate::StageTo> {
        (self == Self::Billing).then(|| super::gate::StageTo {
            pipeline_id: "22417753".into(),
            stage_id: "53282375".into(),
            label: "1次チェック待ち".into(),
        })
    }
}

/// 元の取引から写してよい項目。送り先のアドレス・住所・電話と、HubSpot のワークフローが社内へ知らせを出す項目
/// (締結日・請求日・申請の印など) は入れない
const COPIED: &[&str] = &[
    "hubspot_owner_id",
    "consultant",
    COMPANY,
    "office_name",
    "contract_plan",
    "contract_period",
    CONTRACT_START,
    CONTRACT_END,
    "unit_price",
    "quantity",
    "discount_amount",
    "sales_amount",
    "number_of_sales",
    "number_of_payments",
    "payment_method",
    "payment",
    "invoice_sending_method",
];

/// 新しく作る取引の中身
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewDeal {
    pub kind: NewKind,
    pub name: String,
    /// 取引名・ステージのほかの項目
    pub values: BTreeMap<String, String>,
    pub companies: Vec<String>,
    pub contacts: Vec<String>,
    /// 結び付ける練習の取引 (元の取引と、もう作った片方)
    pub deals: Vec<String>,
}

impl NewDeal {
    /// 中身だけで分かる誤り
    pub(super) fn check(&self) -> Result<(), &'static str> {
        if !self.name.starts_with(MARK) {
            return Err("作る取引の名前が【練習】で始まっていません");
        }
        if !(self.values.get(COMPANY)).is_some_and(|v| v.contains(MARK)) {
            return Err("会社名に【練習】が入っていません");
        }
        if (self.values.keys()).any(|k| !COPIED.contains(&k.as_str()) && k != CONTRACT_TYPE) {
            return Err("練習で書いてよい項目ではありません");
        }
        if self.companies.is_empty() || self.contacts.is_empty() || self.deals.is_empty() {
            return Err("結び付ける会社・担当者・取引がそろっていません");
        }
        Ok(())
    }

    pub(super) fn owners(&self) -> impl Iterator<Item = &String> {
        ["hubspot_owner_id", "consultant"]
            .into_iter()
            .filter_map(|k| self.values.get(k))
    }

    pub(super) fn summary(&self) -> String {
        let each = self.values.iter().map(|(k, v)| format!("{k}: {v}"));
        let all: Vec<String> = [
            self.name.clone(),
            format!("ステージ: {}", self.kind.stage().2),
        ]
        .into_iter()
        .chain(each)
        .collect();
        all.join("、")
    }

    /// HubSpot へ送る項目の全部
    pub(super) fn properties(&self) -> BTreeMap<String, String> {
        let (pipeline, stage, _) = self.kind.stage();
        let mut p = self.values.clone();
        for (k, v) in [
            ("dealname", self.name.as_str()),
            ("pipeline", pipeline),
            ("dealstage", stage),
        ] {
            p.insert(k.into(), v.into());
        }
        p
    }
}

/// この取引から、いま作れるもの。`stage_id` は枠の中のステージ (無ければ HubSpot のステージ)
pub(super) fn can_make(s: &PracticeState, d: &PracticeDeal, stage_id: &str) -> Vec<NewKind> {
    NewKind::ALL
        .into_iter()
        .filter(|k| k.from().1 == stage_id && made(s, &d.id, *k).is_none())
        .collect()
}

fn made<'a>(s: &'a PracticeState, from: &str, kind: NewKind) -> Option<&'a PracticeDeal> {
    (s.deals.iter()).find(|d| d.made_from == from && d.made_kind == kind.id())
}

/// 初回 MTG の担当と日時を決める取引。HR_HR が作った納品管理の取引なら、元の商談の取引
/// (同じ契約に 2 組の会議と案内が出ないよう、決める所を 1 つにする)
pub(super) fn home_of<'a>(s: &'a PracticeState, deal_id: &'a str) -> &'a str {
    (s.deals.iter())
        .find(|d| d.id == deal_id && d.made_kind == NewKind::Delivery.id())
        .map_or(deal_id, |d| d.made_from.as_str())
}

/// この商談の取引から作った納品管理の取引
pub(super) fn delivery_of<'a>(s: &'a PracticeState, deal_id: &str) -> Option<&'a PracticeDeal> {
    made(s, deal_id, NewKind::Delivery)
}

/// HubSpot に書ける項目の名前 (計算の項目・読み取り専用を除く)
fn writable(defs: &Value) -> Vec<&str> {
    let yes = |p: &Value, at: &str| p.pointer(at).and_then(Value::as_bool).unwrap_or(false);
    (defs["results"].as_array().into_iter().flatten())
        .filter(|p| !yes(p, "/calculated") && !yes(p, "/modificationMetadata/readOnlyValue"))
        .filter_map(|p| p["name"].as_str())
        .collect()
}

/// 次の契約の期間。前の満了の翌日から、前と同じ長さ
fn next_term(start: NaiveDate, end: NaiveDate) -> Option<(NaiveDate, NaiveDate)> {
    let from = end.checked_add_days(Days::new(1))?;
    let to = match (1..=60).find(|m| expiry(start, *m) == Some(end)) {
        Some(m) => expiry(from, m)?,
        None => from.checked_add_days(Days::new(u64::try_from((end - start).num_days()).ok()?))?,
    };
    Some((from, to))
}

/// 元の取引を読んで、作る取引の中身を決める。そろっていなければ、足りないものを返す
pub async fn plan(
    hs: &HubSpotClient,
    audit: &AuditDb,
    from: &str,
    kind: NewKind,
) -> Result<NewDeal, Stopped> {
    let s = (store::load(audit).await).map_err(|_| "練習の一覧を読めませんでした")?;
    let d = (s.deals.iter().find(|d| d.id == from)).ok_or("練習の一覧に無い取引です")?;
    let mut props = vec!["dealname", "pipeline", "dealstage"];
    props.extend(COPIED);
    let (r, links) = (hs
        .get_object_with_associations("deals", from, &props, &["companies", "contacts"])
        .await)
        .map_err(|_| "HubSpot から取引を読めませんでした")?;
    let mut p = r.properties;
    for k in &props {
        p.entry((*k).to_string()).or_insert(None);
    }
    d.overlay(&mut p);
    let get = |k: &str| {
        let v = p.get(k).cloned().flatten().unwrap_or_default();
        Some(v.trim().to_string()).filter(|v| !v.is_empty())
    };
    let (pipeline, stage, name) = kind.from();
    if get("pipeline").as_deref() != Some(pipeline) || get("dealstage").as_deref() != Some(stage) {
        return Err(Stopped(format!("「{name}」にいる取引からだけ作れます")));
    }
    let day = |k: &str| {
        get(k)
            .and_then(|v| parse_hubspot_time(&v))
            .map(|t| t.date_naive())
    };
    let (company, start, end) = (get(COMPANY), day(CONTRACT_START), day(CONTRACT_END));
    let missing: Vec<&str> = [
        ("会社名", company.is_none()),
        (
            "コンサル担当",
            // 納品管理の取引は、担当を決める前でも作れる (初回 MTG の担当を選ぶと入る)
            kind != NewKind::Delivery && get("consultant").is_none(),
        ),
        ("契約開始日", start.is_none()),
        ("契約満了日", end.is_none()),
    ]
    .into_iter()
    .filter_map(|(l, no)| no.then_some(l))
    .collect();
    let (Some(company), Some(mut start), Some(mut end), true) =
        (company, start, end, missing.is_empty())
    else {
        return Err(Stopped(format!(
            "元の取引に足りない項目があります: {}",
            missing.join("・")
        )));
    };
    if kind == NewKind::NextContract {
        (start, end) = next_term(start, end).ok_or("次の契約の期間を決められません")?;
    }
    let defs = (hs.property_definitions(RecordType::Deal).await)
        .map_err(|_| "HubSpot の項目の定義を読めませんでした")?;
    let can = writable(&defs);
    let mut values: BTreeMap<String, String> = (COPIED.iter())
        .filter(|k| can.contains(k))
        .filter_map(|k| Some((k.to_string(), get(k)?)))
        .collect();
    let type_of = match kind {
        NewKind::NextContract => "継続契約",
        _ => "新規契約",
    };
    for (k, v) in [
        (CONTRACT_START, start.to_string()),
        (CONTRACT_END, end.to_string()),
        (CONTRACT_TYPE, type_of.to_string()),
    ] {
        values.insert(k.into(), v);
    }
    let ids = |t: &str| -> Result<Vec<String>, Stopped> {
        let (refs, more) = links.get(t).cloned().unwrap_or_default();
        if more {
            return Err("結び付いた会社か担当者が多すぎます".into());
        }
        Ok(refs.into_iter().map(|r| r.id).collect())
    };
    let pair = match kind {
        NewKind::Delivery => made(&s, from, NewKind::Billing),
        NewKind::Billing => made(&s, from, NewKind::Delivery),
        NewKind::NextContract => None,
    };
    Ok(NewDeal {
        kind,
        name: format!(
            "{MARK}{}_{}",
            kind.name_head(),
            company.replace(MARK, "").trim()
        ),
        values,
        companies: ids("companies")?,
        contacts: ids("contacts")?,
        deals: std::iter::once(from.to_string())
            .chain(pair.map(|d| d.id.clone()))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 次の契約は_満了の翌日から同じ長さ() {
        let d = |s: &str| s.parse::<NaiveDate>().unwrap();
        for (a, b, c, e) in [
            ("2027-01-12", "2027-07-11", "2027-07-12", "2028-01-11"),
            ("2027-03-01", "2027-08-31", "2027-09-01", "2028-02-29"),
            // 月で割り切れない期間は、日数を同じにする
            ("2027-01-01", "2027-01-10", "2027-01-11", "2027-01-20"),
        ] {
            assert_eq!(next_term(d(a), d(b)), Some((d(c), d(e))), "{a}");
        }
    }
}
