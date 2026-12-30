//! 6-5 成約したのに計上の取引が無い (J14b)。
//!
//! 成約すると HubSpot のワークフローが計上のパイプラインに別の取引を作り、元の取引と取引どうしの関連で結ぶ
//! (`docs/architecture/rikurozi-ops-data-foundation.md` §3.3)。それが見つからない取引に、
//! どの成約か・計上の取引を探した条件・見つからなかった理由の候補・人がすることを出す。
//!
//! ## 探し方 (読むだけ。HubSpot の呼び出しは最大 3 + 会社の数 (5 社まで) + 1 回)
//! 1. この取引に関連する取引のうち、計上のパイプラインにあるもの
//! 2. この取引の会社の取引のうち、計上のパイプラインにあり、成約の日の前日以降に作られたもの (関連が抜けた候補)
//!
//! ## やらないこと
//! HubSpot に取引を作らない・関連を付けない (人が HubSpot でする)。AI を呼ばない。

use std::collections::BTreeSet;

use chrono::NaiveDate;

use super::meeting_followup::meeting_note::prop;
use super::*;
use crate::flow::detect::{jst, parse_hubspot_time};
use crate::flow::FlowObjectType;
use crate::hubspot::HubSpotRecord;

pub static DRAFTER: BookingMissing = BookingMissing;

/// 成約のときにワークフローが計上の取引を作るパイプライン
const MAIN_ACCOUNTING: &str = "22417753";
/// 計上のパイプライン (ID, 名前)。名前は `crm::talk_review::apo_breakdown` の一覧と同じ
const ACCOUNTING: [(&str, &str); 3] = [
    (MAIN_ACCOUNTING, "商談管理_計上"),
    ("741140824", "リクロジバイト＿計上"),
    ("743705507", "請負契約_計上"),
];
/// 会社の取引を見る会社の数の上限
const MAX_COMPANIES: usize = 5;
/// 候補として並べる取引の数の上限
const MAX_LISTED: usize = 10;
/// 取引から読む項目
const DEAL_PROPS: [&str; 4] = ["dealname", "pipeline", "dealstage", "createdate"];

fn accounting_name(pipeline: &str) -> Option<&'static str> {
    ACCOUNTING
        .iter()
        .find(|(id, _)| *id == pipeline)
        .map(|(_, n)| *n)
}

pub struct BookingMissing;

impl Drafter for BookingMissing {
    fn id(&self) -> &'static str {
        "booking_missing"
    }
    fn label(&self) -> &'static str {
        "計上の取引が無い成約"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J14b"]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            if task.object_type != FlowObjectType::Deal || task.object_id.is_empty() {
                return Ok(vec![]);
            }
            let hs = ctx.hubspot()?;
            let me = hs.get_object("deals", &task.object_id, &DEAL_PROPS).await?;
            let (linked, linked_more) = hs
                .list_associations("deals", &task.object_id, "deals")
                .await?;
            let mut read = Read {
                won_on: parse_hubspot_time(&task.started_at)
                    .map(|t| t.with_timezone(&jst()).date_naive()),
                name: prop(&me, "dealname").unwrap_or("").to_string(),
                linked_more,
                ..Default::default()
            };
            let linked: BTreeSet<String> = linked
                .into_iter()
                .map(|r| r.id)
                .filter(|id| *id != task.object_id)
                .collect();
            // 会社の取引 (読めなくても、関連の分だけで出す)
            let mut company_deals: BTreeSet<String> = BTreeSet::new();
            match hs
                .list_associations("deals", &task.object_id, "companies")
                .await
            {
                Ok((refs, _)) => {
                    let mut ids: Vec<String> = refs.into_iter().map(|r| r.id).collect();
                    ids.sort();
                    ids.dedup();
                    read.companies = ids.len();
                    for id in ids.iter().take(MAX_COMPANIES) {
                        match hs.list_associations("companies", id, "deals").await {
                            Ok((refs, more)) => {
                                read.company_more |= more;
                                company_deals.extend(refs.into_iter().map(|r| r.id));
                            }
                            Err(e) => read.problems.push(format!(
                                "会社の取引を読めませんでした（{}）",
                                DraftError::from(e).0
                            )),
                        }
                    }
                }
                Err(e) => {
                    read.companies_unread = true;
                    read.problems.push(format!(
                        "取引の会社を読めませんでした（{}）",
                        DraftError::from(e).0
                    ))
                }
            }
            company_deals.remove(&task.object_id);
            let ids: Vec<String> = linked.union(&company_deals).cloned().collect();
            let records = if ids.is_empty() {
                Vec::new()
            } else {
                hs.batch_read("deals", &ids, &DEAL_PROPS).await?
            };
            for r in &records {
                let row = DealRow::of(r);
                if linked.contains(&r.id) {
                    read.linked.push(row);
                } else if company_deals.contains(&r.id) {
                    read.company.push(row);
                }
            }
            read.linked_ids = linked.len();
            Ok(assemble(task, &read))
        })
    }
}

/// 読んだ取引 1 件
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct DealRow {
    id: String,
    name: String,
    pipeline: String,
    created: Option<NaiveDate>,
}

impl DealRow {
    fn of(r: &HubSpotRecord) -> Self {
        DealRow {
            id: r.id.clone(),
            name: prop(r, "dealname").unwrap_or("").to_string(),
            pipeline: prop(r, "pipeline").unwrap_or("").to_string(),
            created: prop(r, "createdate")
                .and_then(parse_hubspot_time)
                .map(|t| t.with_timezone(&jst()).date_naive()),
        }
    }

    fn line(&self) -> String {
        let name = if self.name.is_empty() {
            format!("取引 {}", self.id)
        } else {
            format!("{}（取引 {}）", self.name, self.id)
        };
        let pipe = accounting_name(&self.pipeline).unwrap_or("計上でないパイプライン");
        match self.created {
            Some(d) => format!("{name}・{pipe}・{d} に作成"),
            None => format!("{name}・{pipe}"),
        }
    }
}

/// 組み立てに使うもの
#[derive(Debug, Default)]
struct Read {
    /// 成約の日 (「やること」の始まり)
    won_on: Option<NaiveDate>,
    name: String,
    /// 関連する取引の数 (自分を除く)
    linked_ids: usize,
    linked_more: bool,
    linked: Vec<DealRow>,
    companies: usize,
    /// 取引の会社を読めなかった (会社が無いとは言えない)
    companies_unread: bool,
    company_more: bool,
    company: Vec<DealRow>,
    problems: Vec<String>,
}

fn assemble(task: &FlowTask, read: &Read) -> Vec<FlowDraft> {
    let mut warnings = read.problems.clone();
    let won = read
        .won_on
        .map(|d| d.to_string())
        .unwrap_or_else(|| "分かりません".into());
    let linked_main: Vec<&DealRow> = read
        .linked
        .iter()
        .filter(|r| r.pipeline == MAIN_ACCOUNTING)
        .collect();
    let linked_other: Vec<&DealRow> = read
        .linked
        .iter()
        .filter(|r| r.pipeline != MAIN_ACCOUNTING && accounting_name(&r.pipeline).is_some())
        .collect();
    // 成約の日の前日以降に作られた、会社の計上の取引 (日が分からなければ全部)
    let since = read.won_on.map(|d| d - chrono::Duration::days(1));
    let company_acc: Vec<&DealRow> = read
        .company
        .iter()
        .filter(|r| accounting_name(&r.pipeline).is_some())
        .filter(|r| match (since, r.created) {
            (Some(s), Some(c)) => c >= s,
            _ => true,
        })
        .collect();

    let mut fields = vec![
        FlowDraftField {
            label: "成約した取引".into(),
            current: Some(if read.name.is_empty() {
                format!("取引 {}", task.object_id)
            } else {
                format!("{}（取引 {}）", read.name, task.object_id)
            }),
            proposed: Some(format!("成約の日 {won}")),
            source: "HubSpot の取引と、この「やること」の始まり".into(),
        },
        FlowDraftField {
            label: "探した所 1: 関連する取引".into(),
            current: Some(format!(
                "関連する取引 {} 件のうち、計上のパイプライン（{}）にあるもの: {} 件",
                read.linked_ids,
                ACCOUNTING[0].1,
                linked_main.len()
            )),
            proposed: None,
            source: "HubSpot の取引どうしの関連".into(),
        },
        FlowDraftField {
            label: "探した所 2: 同じ会社の取引".into(),
            current: Some(if read.companies_unread {
                "取引の会社を読めなかったため、探していません".to_string()
            } else if read.companies == 0 {
                "取引に会社が紐づいていないため、探していません".to_string()
            } else {
                format!(
                    "会社 {} 社の取引のうち、計上のパイプライン（{}）にあり、成約の日の前日以降に作られたもの: {} 件",
                    read.companies.min(MAX_COMPANIES),
                    ACCOUNTING.iter().map(|(_, n)| *n).collect::<Vec<_>>().join("・"),
                    company_acc.len()
                )
            }),
            proposed: None,
            source: "HubSpot の会社と取引の関連".into(),
        },
    ];
    if read.linked_more {
        warnings.push("関連する取引が 500 件を超えています。最初の 500 件だけ見ています".into());
    }
    if read.companies > MAX_COMPANIES {
        warnings.push(format!(
            "会社が {} 社あります。最初の {MAX_COMPANIES} 社だけ見ています",
            read.companies
        ));
    }
    if read.company_more {
        warnings.push("会社の取引が 500 件を超えています。最初の 500 件だけ見ています".into());
    }

    // 見つからなかった理由の候補
    let mut reasons: Vec<String> = Vec::new();
    if !linked_main.is_empty() {
        reasons.push(format!(
            "計上の取引が見つかりました（{}）。周回の後に作られたもので、次の周回でこの「やること」は消えます",
            linked_main.iter().map(|r| r.line()).collect::<Vec<_>>().join("／")
        ));
    } else {
        if !linked_other.is_empty() {
            reasons.push(format!(
                "関連する取引が、ほかの計上のパイプラインにあります（{}）。契約の種類に合うパイプラインか確かめてください",
                linked_other.iter().take(MAX_LISTED).map(|r| r.line()).collect::<Vec<_>>().join("／")
            ));
        }
        if !company_acc.is_empty() {
            reasons.push(format!(
                "同じ会社に、成約のころに作られた計上の取引があります（{}）。取引どうしの関連が付いていないのかもしれません",
                company_acc.iter().take(MAX_LISTED).map(|r| r.line()).collect::<Vec<_>>().join("／")
            ));
        }
        if !read.problems.is_empty() {
            reasons.push("会社を読めなかった所があるため、同じ会社の計上の取引は全部を探せていません。少し待ってから作り直してください".into());
        }
        if linked_other.is_empty() && company_acc.is_empty() {
            reasons.push("成約で計上の取引を作る HubSpot のワークフローが動かなかった（止まっている・登録の条件に当たらなかった）".into());
            reasons.push(
                "成約へ移したあと、すぐほかのステージへ移した（ワークフローの条件から外れた）"
                    .into(),
            );
            reasons.push("計上の取引を手で作ったが、この取引とも会社とも関連を付けていない".into());
        }
    }
    fields.push(FlowDraftField {
        label: "見つからなかった理由の候補".into(),
        current: Some(reasons.join("\n")),
        proposed: None,
        source: "上の 2 つの探した結果から（どれが当たっているかは決めていません）".into(),
    });

    let body = [
        "1. HubSpot のワークフローの履歴で、この取引が成約のときに登録されたかを見ます",
        "2. 計上の取引が別にあれば、この取引と取引どうしの関連を付けます",
        "3. 無ければ、業務管理部が HubSpot で計上の取引を作り、この取引と関連を付けます（HR_HR からは作りません）",
        "4. 付けたら、次の周回でこの「やること」は消えます",
    ]
    .join("\n");

    let mut sources = Vec::new();
    if task.hubspot_url.starts_with("https://") {
        sources.push(FlowDraftSource {
            label: "成約した取引（HubSpot）".into(),
            url: Some(task.hubspot_url.clone()),
            ..Default::default()
        });
    }
    vec![FlowDraft {
        id: "booking".into(),
        kind: FlowDraftKind::Checklist,
        title: format!("計上の取引が見つからない成約（成約の日 {won}）"),
        body_text: Some(body),
        fields,
        sources,
        warnings,
        ..Default::default()
    }]
}

#[cfg(test)]
#[path = "booking_missing_tests.rs"]
mod tests;
