//! 6-5 成約したのに計上の取引が無い (J14b)。
//!
//! 成約すると HubSpot のワークフローが計上のパイプラインに別の取引を作り、元の取引と取引どうしの関連で結ぶ
//! (`docs/architecture/rikurozi-ops-data-foundation.md` §3.3)。それが見つからない取引に、
//! どの成約か・計上の取引を探した条件・見つからなかった理由の候補・人がすることを出す。
//!
//! ## 探し方 (読むだけ。HubSpot の呼び出しは最大 3 + 会社の数 (5 社まで) + 1 + 候補の数 (10 件まで) + 1 回)
//! 1. この取引に関連する取引のうち、計上のパイプラインにあるもの
//! 2. この取引の会社の取引のうち、計上のパイプラインにあり、成約の日の前日から翌日までに作られたもの (関連が抜けた候補)。
//!    候補の関連を読み、別の納品管理の取引 (= 別の契約) と結び付いているものは候補から外す。
//!    分割払いの取引などとも結び付くので、関連があるだけでは外さない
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
/// 成約した取引が移る納品管理のパイプライン。候補の計上の取引がここの別の取引と結び付いていれば、別の契約のもの
const DELIVERY: [&str; 2] = ["21596025", "743961896"];
/// 会社の取引を見る会社の数の上限
const MAX_COMPANIES: usize = 5;
/// 候補として並べる取引の数の上限
const MAX_LISTED: usize = 10;
/// 取引から読む項目
const DEAL_PROPS: [&str; 4] = ["dealname", "pipeline", "dealstage", "createdate"];

/// 計上のパイプラインか (流れの見張り役の J14b の条件 `no_booking_deal` も同じ一覧で見る)
pub(crate) fn is_accounting(pipeline: &str) -> bool {
    accounting_name(pipeline).is_some()
}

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
                            Err(e) => {
                                read.company_failed += 1;
                                read.problems.push(format!(
                                    "会社の取引を読めませんでした（{}）",
                                    DraftError::from(e).0
                                ))
                            }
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
            let company_deals: BTreeSet<String> =
                company_deals.difference(&linked).cloned().collect();
            let ids: Vec<String> = linked.union(&company_deals).cloned().collect();
            let records = read_deals(hs, &ids).await?;
            for r in &records {
                let row = DealRow::of(r);
                if linked.contains(&r.id) {
                    read.linked.push(row);
                } else if company_deals.contains(&r.id) {
                    read.company.push(row);
                }
            }
            read.linked_ids = linked.len();
            read.linked_missing = linked.len().saturating_sub(read.linked.len());
            read.company_missing = company_deals.len().saturating_sub(read.company.len());

            // 関連の抜けの候補: 会社の計上の取引のうち、成約の前日から翌日までに作られたもの
            let window: Vec<DealRow> = read
                .company
                .iter()
                .filter(|r| {
                    accounting_name(&r.pipeline).is_some() && in_window(read.won_on, r.created)
                })
                .take(MAX_LISTED)
                .cloned()
                .collect();
            read.window_more = read
                .company
                .iter()
                .filter(|r| {
                    accounting_name(&r.pipeline).is_some() && in_window(read.won_on, r.created)
                })
                .count()
                > MAX_LISTED;
            // 候補の関連を読み、別の契約 (納品管理の別の取引) と結び付いているかを見る
            let mut links: Vec<(DealRow, Result<BTreeSet<String>, ()>)> = Vec::new();
            for row in window {
                let got = hs
                    .list_associations("deals", &row.id, "deals")
                    .await
                    .map(|(refs, _)| {
                        refs.into_iter()
                            .map(|r| r.id)
                            .filter(|id| *id != row.id && *id != task.object_id)
                            .collect::<BTreeSet<String>>()
                    })
                    .map_err(drop);
                links.push((row, got));
            }
            let others: Vec<String> = links
                .iter()
                .filter_map(|(_, l)| l.as_ref().ok())
                .flatten()
                .cloned()
                .collect::<BTreeSet<String>>()
                .into_iter()
                .collect();
            let pipelines: Result<std::collections::BTreeMap<String, String>, ()> =
                match read_deals(hs, &others).await {
                    Ok(rs) => Ok(rs
                        .iter()
                        .map(|r| (r.id.clone(), prop(r, "pipeline").unwrap_or("").to_string()))
                        .collect()),
                    Err(_) => Err(()),
                };
            for (row, l) in links {
                let state = link_state(&l, &pipelines);
                read.candidates.push(Candidate { row, link: state });
            }
            Ok(assemble(task, &read))
        })
    }
}

/// 候補の関連 (`ids`) と、関連の先の取引のパイプライン (`pipelines`) から、結び付きを決める。
/// 納品管理の取引が見つからず、関連の先に読めなかった取引 (`batch_read` が返さなかったもの) が 1 つでもあれば、
/// 「結び付いていない」とは言わず「確かめられません」にする (別の契約の計上とつなげないため)
fn link_state(
    ids: &Result<BTreeSet<String>, ()>,
    pipelines: &Result<std::collections::BTreeMap<String, String>, ()>,
) -> Link {
    let (Ok(ids), Ok(p)) = (ids, pipelines) else {
        return Link::Unknown;
    };
    if let Some(id) = ids
        .iter()
        .find(|id| p.get(*id).is_some_and(|pl| DELIVERY.contains(&pl.as_str())))
    {
        return Link::OtherContract(id.clone());
    }
    if ids.iter().any(|id| !p.contains_key(id)) {
        return Link::Unknown;
    }
    Link::None
}

/// 取引を読む (空なら呼ばない)。頼んでいない ID の行は捨てる
async fn read_deals(
    hs: &crate::hubspot::HubSpotClient,
    ids: &[String],
) -> Result<Vec<HubSpotRecord>, DraftError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let want: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
    Ok(hs
        .batch_read("deals", ids, &DEAL_PROPS)
        .await?
        .into_iter()
        .filter(|r| want.contains(r.id.as_str()))
        .collect())
}

/// 成約の前日から翌日までに作られたか (成約の日か作成日が分からなければ入れる)
fn in_window(won: Option<NaiveDate>, created: Option<NaiveDate>) -> bool {
    match (won, created) {
        (Some(w), Some(c)) => {
            c >= w - chrono::Duration::days(1) && c <= w + chrono::Duration::days(1)
        }
        _ => true,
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

/// 関連の抜けの候補の、ほかの取引との結び付き
#[derive(Debug, Clone, PartialEq, Eq)]
enum Link {
    /// 納品管理の取引とは結び付いていない (関連の付け忘れの候補)
    None,
    /// 別の契約 (納品管理のこの ID の取引) と結び付いている
    OtherContract(String),
    /// 関連を読めなかった
    Unknown,
}

#[derive(Debug, Clone)]
struct Candidate {
    row: DealRow,
    link: Link,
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
    /// 関連する取引のうち読めなかった数
    linked_missing: usize,
    companies: usize,
    /// 取引の会社を読めなかった (会社が無いとは言えない)
    companies_unread: bool,
    /// 取引を読めなかった会社の数
    company_failed: usize,
    company_more: bool,
    company: Vec<DealRow>,
    /// 会社の取引のうち読めなかった数
    company_missing: usize,
    /// 成約のころの計上の取引 (候補。関連も読んだもの)
    candidates: Vec<Candidate>,
    /// 候補が上限を超えた
    window_more: bool,
    problems: Vec<String>,
}

fn names(rows: &[&DealRow]) -> String {
    rows.iter()
        .take(MAX_LISTED)
        .map(|r| r.line())
        .collect::<Vec<_>>()
        .join("／")
}

/// 数の欄。読めなかった分があれば「読めた分の中では」と、読めなかった数を添える
fn partial(base: String, notes: &[String]) -> String {
    if notes.is_empty() {
        base
    } else {
        format!("読めた分の中では、{base}（{}）", notes.join("。"))
    }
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
    let by = |want: fn(&Link) -> bool| -> Vec<&Candidate> {
        read.candidates.iter().filter(|c| want(&c.link)).collect()
    };
    let free = by(|l| *l == Link::None);
    let unknown = by(|l| *l == Link::Unknown);
    let taken = by(|l| matches!(l, Link::OtherContract(_)));

    let mut notes1 = Vec::new();
    if read.linked_more {
        notes1.push("関連が 500 件を超えるため、最初の 500 件だけ見ています".to_string());
    }
    if read.linked_missing > 0 {
        notes1.push(format!("{} 件は読めませんでした", read.linked_missing));
    }
    let field1 = partial(
        format!(
            "関連する取引 {} 件のうち、計上のパイプライン（{}）にあるもの: {} 件",
            read.linked_ids,
            ACCOUNTING[0].1,
            linked_main.len()
        ),
        &notes1,
    );
    let field2 = if read.companies_unread {
        "取引の会社を読めなかったため、探していません".to_string()
    } else if read.companies == 0 {
        "取引に会社が紐づいていないため、探していません".to_string()
    } else {
        let looked = read.companies.min(MAX_COMPANIES) - read.company_failed;
        let mut notes = Vec::new();
        if read.company_failed > 0 {
            notes.push(format!("{} 社は読めませんでした", read.company_failed));
        }
        if read.companies > MAX_COMPANIES {
            notes.push(format!(
                "{} 社のうち {MAX_COMPANIES} 社だけ見ています",
                read.companies
            ));
        }
        if read.company_more {
            notes.push("取引が 500 件を超える会社は、最初の 500 件だけ見ています".into());
        }
        if read.company_missing > 0 {
            notes.push(format!(
                "取引 {} 件は読めませんでした",
                read.company_missing
            ));
        }
        if read.window_more {
            notes.push(format!("候補は {MAX_LISTED} 件までだけ見ています"));
        }
        if read.won_on.is_none() {
            notes.push("成約の日が分からないため、日では絞っていません".into());
        }
        partial(
            format!(
                "会社 {looked} 社の取引のうち、計上のパイプライン（{}）にあり、成約の前日から翌日までに作られたもの: {} 件",
                ACCOUNTING.iter().map(|(_, n)| *n).collect::<Vec<_>>().join("・"),
                read.candidates.len()
            ),
            &notes,
        )
    };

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
            current: Some(field1),
            proposed: None,
            source: "HubSpot の取引どうしの関連".into(),
        },
        FlowDraftField {
            label: "探した所 2: 同じ会社の取引".into(),
            current: Some(field2),
            proposed: None,
            source: "HubSpot の会社と取引の関連と、候補の取引の関連".into(),
        },
    ];

    // 見つからなかった理由の候補
    let mut reasons: Vec<String> = Vec::new();
    if !linked_main.is_empty() {
        reasons.push(format!(
            "計上の取引が見つかりました（{}）。周回の後に作られたもので、次の周回でこの「やること」は消えます",
            names(&linked_main)
        ));
    } else {
        if !linked_other.is_empty() {
            reasons.push(format!(
                "関連する取引が、ほかの計上のパイプラインにあります（{}）。契約の種類に合うパイプラインか確かめてください",
                names(&linked_other)
            ));
        }
        if !free.is_empty() {
            reasons.push(format!(
                "同じ会社に、成約のころに作られた計上の取引があり、ほかの契約とも結び付いていません（{}）。取引どうしの関連が付いていないのかもしれません",
                names(&free.iter().map(|c| &c.row).collect::<Vec<_>>())
            ));
        }
        if !unknown.is_empty() {
            reasons.push(format!(
                "同じ会社に、成約のころに作られた計上の取引があります（{}）。その取引の関連を読めなかったため、別の契約のものか確かめられません",
                names(&unknown.iter().map(|c| &c.row).collect::<Vec<_>>())
            ));
        }
        if !taken.is_empty() {
            let list: Vec<String> = taken
                .iter()
                .map(|c| match &c.link {
                    Link::OtherContract(id) => format!("{}（取引 {id} の契約）", c.row.line()),
                    _ => c.row.line(),
                })
                .collect();
            reasons.push(format!(
                "同じ会社の計上の取引 {} 件は、別の契約の取引と結び付いているため、候補から外しました（{}）",
                taken.len(),
                list.join("／")
            ));
        }
        if !read.problems.is_empty() || read.linked_missing > 0 || read.company_missing > 0 {
            reasons.push("読めなかった所があるため、計上の取引を全部は探せていません。少し待ってから作り直してください".into());
        }
        if linked_other.is_empty() && free.is_empty() && unknown.is_empty() {
            reasons.push("成約で計上の取引を作る HubSpot のワークフローが動かなかった（止まっている・登録の条件に当たらなかった）".into());
            reasons.push("計上の取引を手で作ったが、この取引とも会社とも関連を付けていない".into());
        }
    }
    fields.push(FlowDraftField {
        label: "見つからなかった理由の候補".into(),
        current: Some(reasons.join("\n")),
        proposed: None,
        source: "上の 2 つの探した結果から（どれが当たっているかは決めていません）".into(),
    });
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

    let body = [
        "1. HubSpot のワークフローの履歴で、この取引が成約のときに登録されたかを見ます",
        "2. 計上の取引が別にあれば、この取引と取引どうしの関連を付けます（別の契約の計上の取引には付けません）",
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
