//! 2-13 解約の 90 日後に、再契約の先として FS に見せる 1 枚 (J25)。
//!
//! 解約済に入って 90 日たった取引に、前の成果と解約の理由を添えた 1 枚と、かける FS の候補を作る。
//!
//! ## 取引のステージも担当も変えない (D98)
//! 再契約の先は、架電一覧の中の「再契約の先」という別の一覧 (`crm::call_queue` の `winback_queue`) に出る。
//! 担当を付け替えなくても出るので、付け替えの案は作らない。候補は、人がだれに頼むかを決めるためのもの。
//!
//! ## 架電禁止・ブロックなら、案を出さない
//! この取引か同じ会社のほかの取引が、次のどれか 1 つにでも当たれば、1 枚も付け替えの案も出さず、理由を 1 行だけ出す。
//! - 架電禁止理由 (`bpo_3`)・ブロック理由 (`bpo_4`)・架電禁止先 (`forbidden_destination_of_call`) に値がある
//! - 架電禁止のステージにいる (決まりの表の `no_call_stages`。項目が空のままのものが多いので、項目だけでは拾えない)
//!
//! 同じ会社のほかの取引の契約が続いている (納品管理の続いているステージにいる) ときも、案を出さない。
//!
//! 同じ会社のほかの取引が「担当者ブロックの疑い」のステージ ([`SUSPECT_STAGES`]) にいるときは、案は出し、
//! かける前に確かめるよう書く。

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use serde_json::Value;

use super::apo_handover::{candidates_text, plan_fs};
use super::settings::{SettingSpec, FS_ASSIGN};
use super::*;
use crate::flow::detect::parse_hubspot_time;
use crate::flow::rules::NoCallStage;
use crate::flow::worker::FlowState;
use crate::hubspot::deep_link::{hubspot_portal_id, record_url};
use crate::hubspot::types::RecordType;
use crate::hubspot::HubSpotRecord;

pub static DRAFTER: Winback = Winback;

/// 架電一覧の中の「再契約の先」の一覧
const LIST_URL: &str = crate::flow::links::WINBACK_LIST;

/// 取引から読む項目
const DEAL_PROPS: &[&str] = &[
    "dealname",
    "pipeline",
    "dealstage",
    "consultant",
    "kaiyaku",
    "contract_start_date",
    "contract_expiration_date",
    "amount",
    "bpo_3",
    "bpo_4",
    "forbidden_destination_of_call",
];
/// 同じ会社のほかの取引から読む項目
pub(crate) const OTHER_PROPS: &[&str] = &[
    "dealname",
    "pipeline",
    "dealstage",
    "contract_start_date",
    "contract_expiration_date",
    "bpo_3",
    "bpo_4",
    "forbidden_destination_of_call",
];
/// 担当者ブロックの疑いのステージ (パイプライン, ステージ)。案は外さず、確かめるよう書く。
/// `closedwon` はほかのパイプラインにもあるので、パイプラインも合わせて見る (None はステージだけで決まる)
const SUSPECT_STAGES: &[(Option<&str>, &str)] = &[
    // 要精査（担当者ブロック）
    (None, "1095544632"),
    // 受注管理_アポ前の「担当者接触/担当者ブロック」
    (Some("default"), "closedwon"),
];
/// 読む求人・ほかの取引の件数の上限
const MAX_LISTINGS: usize = 50;
pub(crate) const MAX_OTHER_DEALS: usize = 100;
/// 取引がこの件数以上 (その取引も含む) 付いた会社では、「契約中・新しい取引がある」だけを理由に外さず、注意を添えて出す
/// (D147。見張り役の D134 と同じ数と文)。架電禁止・ブロックで外すのは残す
pub(crate) const MANY_COMPANY_DEALS: usize = crate::flow::detect::COMPANY_DEALS_LIMIT;
/// [`MANY_COMPANY_DEALS`] の会社に添える注意
pub(crate) const MANY_COMPANY_DEALS_NOTE: &str = crate::flow::detect::MANY_COMPANY_DEALS_NOTE;
/// 取引の多い会社で、架電禁止・ブロックを確かめるために読むほかの取引の上限 (仮)。これより多い会社は
/// 全部は確かめられないとして出さない。100 件ずつ読むので、上限まで読むと 1 社 20 回
pub(crate) const MAX_MANY_COMPANY_DEALS: usize = 2000;
/// 取引の多い会社で、ほかの取引を全部は読めなかったときの案の代わりの文 (D147)
pub(crate) const MANY_UNVERIFIED: &str = "同じ会社に取引が多く付いていて、架電禁止・担当者ブロック・着信拒否の取引が無いかを全部は確かめられなかったため、再契約の案を出しません";

pub struct Winback;

/// 架電禁止・ブロックに当たるときの文 (「架電禁止理由（…）が入っている」など)。どれにも当たらなければ None
pub(crate) fn blocked_reason(
    props: &BTreeMap<String, Option<String>>,
    no_call: &[NoCallStage],
) -> Option<String> {
    let value = |key: &str| {
        let v = props.get(key)?.as_deref()?.trim();
        (!v.is_empty()).then_some(v)
    };
    [("bpo_3", "架電禁止理由"), ("bpo_4", "ブロック理由")]
        .iter()
        .find_map(|(key, label)| Some(format!("{label}（{}）が入っている", value(key)?)))
        .or_else(|| {
            let id = value("dealstage")?;
            let s = no_call.iter().find(|s| s.stage_id == id)?;
            Some(format!("架電禁止のステージ（{}）にある", s.stage))
        })
        .or_else(|| {
            value("forbidden_destination_of_call").map(|_| "架電禁止先の印が付いている".into())
        })
}

/// 「かけるな」ではないブロックの理由なら、その名前
pub(crate) fn soft_block_name(reason: &str) -> Option<&'static str> {
    ["本部一括", "リスト被り"]
        .into_iter()
        .find(|x| *x == reason.trim())
}

/// 付いている印が、「かけるな」ではないブロックの理由だけなら、その理由
/// (別の拠点でまとめて話す・リストの重なり。D204)
pub(crate) fn soft_block_reason(
    props: &BTreeMap<String, Option<String>>,
    no_call: &[NoCallStage],
) -> Option<&'static str> {
    let soft = soft_block_name(props.get("bpo_4")?.as_deref()?)?;
    let mut rest = props.clone();
    rest.remove("bpo_4");
    blocked_reason(&rest, no_call).is_none().then_some(soft)
}

/// 担当者ブロックの疑いのステージにいるか
pub(crate) fn is_suspect(r: &HubSpotRecord) -> bool {
    let (pipeline, stage) = (text_prop(r, "pipeline"), text_prop(r, "dealstage"));
    SUSPECT_STAGES
        .iter()
        .any(|(p, s)| *s == stage && p.is_none_or(|p| p == pipeline))
}

/// 納品管理のパイプラインと、契約が終わった・契約そのものではないステージ
const DELIVERY: &[(&str, &[&str])] = &[
    // リクロジ_納品管理: 解約済 4 つ・継続済・満了済オプション・マーケ関連
    (
        "21596025",
        &[
            "1016664339",
            "90598807",
            "52016159",
            "52016158",
            "66848546",
            "1281526627",
            "1278456227",
        ],
    ),
    // 請負契約_納品管理: 納品完了（全記事）
    ("743961896", &["1082007429"]),
];

/// いまも契約が続いている取引か (納品管理の続いているステージにいる)
pub(crate) fn is_contracted(r: &HubSpotRecord) -> bool {
    let (pipeline, stage) = (text_prop(r, "pipeline"), text_prop(r, "dealstage"));
    !stage.is_empty()
        && DELIVERY
            .iter()
            .any(|(p, ended)| *p == pipeline && !ended.contains(&stage.as_str()))
}

/// 案を出さないときの下書き (理由を 1 行だけ)
fn no_proposal(why: String, source: FlowDraftSource) -> Vec<FlowDraft> {
    vec![FlowDraft {
        id: "sheet".into(),
        kind: FlowDraftKind::Checklist,
        title: "再契約の案は出しません".into(),
        warnings: vec![why],
        sources: vec![source],
        ..Default::default()
    }]
}

fn text_prop(r: &HubSpotRecord, key: &str) -> String {
    let v = r.properties.get(key).cloned().flatten();
    v.map(|s| s.trim().to_string()).unwrap_or_default()
}

fn name_of(r: &HubSpotRecord) -> String {
    let name = text_prop(r, "dealname");
    if name.is_empty() {
        "（名前なし）".into()
    } else {
        name
    }
}

/// 同じ会社のほかの取引
struct Others {
    rows: Vec<HubSpotRecord>,
    /// 多すぎて一部しか見ていない
    cut: bool,
    /// 取引の多い会社 ([`MANY_COMPANY_DEALS`])
    many: bool,
    /// 取引の多い会社で、ほかの取引を全部は読めなかった (案を出さない)
    unverified: bool,
}

async fn read_others(
    hs: &HubSpotClient,
    company_ids: &[String],
    deal_id: &str,
) -> Result<Others, DraftError> {
    let of_company = hs
        .batch_association_ids_complete("companies", "deals", company_ids)
        .await?;
    let many = of_company.values().any(|d| d.len() >= MANY_COMPANY_DEALS);
    let mut ids: Vec<String> = of_company
        .into_values()
        .flatten()
        .filter(|id| id != deal_id)
        .collect();
    ids.sort();
    ids.dedup();
    // 取引の多い会社は「契約中」で外さないので、架電禁止・ブロックを全部確かめる (D147)。読み切れなければ案を出さない
    let unverified = Others {
        rows: vec![],
        cut: false,
        many,
        unverified: true,
    };
    if many && ids.len() > MAX_MANY_COMPANY_DEALS {
        return Ok(unverified);
    }
    let cut = !many && ids.len() > MAX_OTHER_DEALS;
    if cut {
        ids.truncate(MAX_OTHER_DEALS);
    }
    if ids.is_empty() {
        return Ok(Others {
            rows: vec![],
            cut: false,
            many,
            unverified: false,
        });
    }
    let rows = match hs.batch_read("deals", &ids, OTHER_PROPS).await {
        Ok(rows) => rows,
        Err(_) if many => return Ok(unverified),
        Err(e) => return Err(e.into()),
    };
    // 返らなかった取引に架電禁止のものがあるかもしれないので、一部でも欠けたら「読めない」にする
    if rows.len() < ids.len() {
        if many {
            return Ok(unverified);
        }
        return Err(DraftError("同じ会社の取引の一部を読めませんでした".into()));
    }
    Ok(Others {
        rows,
        cut,
        many,
        unverified: false,
    })
}

/// 応募の数の読めた結果
enum Applicants {
    Count(usize),
    /// 取引に求人が付いていない (0 件とは違う)
    NoListing,
    Unread,
}

impl Drafter for Winback {
    fn id(&self) -> &'static str {
        "winback"
    }

    fn label(&self) -> &'static str {
        "再契約の先と、かける FS の候補"
    }

    fn junctions(&self) -> &'static [&'static str] {
        &["J25"]
    }

    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![&FS_ASSIGN, &super::apo_handover::FS_TEAM]
    }

    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            let hs = ctx.hubspot()?;
            let settings = FlowState::global().settings(ctx.audit.as_ref()).await;
            let no_call = FlowState::effective(&settings).no_call_stages;
            let (deal, assoc) = hs
                .get_object_with_associations("deals", &task.object_id, DEAL_PROPS, &["companies"])
                .await?;
            let prop = |k: &str| {
                deal.properties
                    .get(k)
                    .cloned()
                    .flatten()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            };
            let deal_name = prop("dealname").unwrap_or_else(|| task.title.clone());
            let stage = prop("dealstage");
            let consultant = prop("consultant");
            let reason_raw = prop("kaiyaku");
            let start_day = prop("contract_start_date")
                .and_then(|s| parse_hubspot_time(&s))
                .map(|t| t.date_naive());
            let end_day = prop("contract_expiration_date")
                .and_then(|s| parse_hubspot_time(&s))
                .map(|t| t.date_naive());
            let amount = prop("amount");

            let mut warnings: Vec<String> = Vec::new();
            let deal_url = record_url(&hubspot_portal_id(), RecordType::Deal, &task.object_id);
            let source_deal = FlowDraftSource {
                label: "HubSpot の取引".into(),
                url: Some(deal_url),
                quote: None,
                at: None,
                ..Default::default()
            };
            let source_list = FlowDraftSource {
                label: "CRM の「再契約の先」の一覧".into(),
                url: Some(LIST_URL.into()),
                ..Default::default()
            };
            if let Some(why) = blocked_reason(&deal.properties, &no_call) {
                return Ok(no_proposal(
                    format!("この取引は{why}ため、再契約の案を出しません"),
                    source_deal,
                ));
            }

            // ── 同じ会社のほかの取引 (架電禁止のものが無いかも見る) ──
            let (companies, _) = assoc.get("companies").cloned().unwrap_or_default();
            // 主の会社が決まらなければ、付いている会社を全部調べる (架電禁止・契約中を見落とさない)
            let company_ids: Vec<String> = match super::cs_assigned::main_company(&companies) {
                Some(c) => vec![c.id.clone()],
                None => companies.iter().map(|c| c.id.clone()).collect(),
            };
            let others: Result<Others, DraftError> = if company_ids.is_empty() {
                Ok(Others {
                    rows: vec![],
                    cut: false,
                    many: false,
                    unverified: false,
                })
            } else {
                read_others(hs, &company_ids, &task.object_id).await
            };
            if let Ok(Others {
                unverified: true, ..
            }) = &others
            {
                return Ok(no_proposal(MANY_UNVERIFIED.to_string(), source_deal));
            }
            if let Ok(Others { rows, .. }) = &others {
                let hit = rows
                    .iter()
                    .find_map(|r| Some((r, blocked_reason(&r.properties, &no_call)?)));
                if let Some((r, why)) = hit {
                    return Ok(no_proposal(
                        format!(
                            "同じ会社の取引「{}」は{why}ため、再契約の案を出しません",
                            name_of(r)
                        ),
                        source_deal,
                    ));
                }
            }

            // 取引の多い会社では、契約中の取引があることだけを理由に外さず、注意を添える (D147)
            if let Ok(Others { many: true, .. }) = &others {
                warnings.push(MANY_COMPANY_DEALS_NOTE.to_string());
            }
            if let Ok(Others {
                rows, many: false, ..
            }) = &others
            {
                if let Some(r) = rows.iter().find(|r| is_contracted(r)) {
                    return Ok(no_proposal(
                        format!(
                            "同じ会社の取引「{}」の契約が続いているため、再契約の案を出しません",
                            name_of(r)
                        ),
                        source_deal,
                    ));
                }
            }

            let suspect = others.as_ref().ok().and_then(|Others { rows, .. }| {
                let names: Vec<String> = rows
                    .iter()
                    .filter(|r| is_suspect(r))
                    .map(|r| format!("「{}」", name_of(r)))
                    .collect();
                (!names.is_empty()).then(|| {
                    format!(
                        "同じ会社に、担当者ブロックの疑いの取引があります。かける前に確かめてください（{}）",
                        names.join("、")
                    )
                })
            });
            warnings.extend(suspect.clone());

            // ── 解約済に入った日 (ステージに入った時刻。1-1 と同じ項目) ──
            let entered = match stage.as_deref() {
                Some(st) if st.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') => {
                    let name = format!("hs_v2_date_entered_{st}");
                    match hs
                        .get_object("deals", &task.object_id, &[name.as_str()])
                        .await
                    {
                        Ok(r) => r
                            .properties
                            .get(&name)
                            .cloned()
                            .flatten()
                            .and_then(|s| parse_hubspot_time(&s)),
                        Err(_) => None,
                    }
                }
                _ => None,
            };
            if entered.is_none() {
                warnings.push("解約済に入った日は読めませんでした".into());
            }

            // ── 前の成果: この取引の求人に来た応募の数 ──
            let applicants = match hs
                .list_associations("deals", &task.object_id, "0-420")
                .await
            {
                Ok((refs, _)) if refs.is_empty() => Applicants::NoListing,
                Ok((refs, more)) => {
                    let ids: Vec<String> = refs
                        .iter()
                        .take(MAX_LISTINGS)
                        .map(|r| r.id.clone())
                        .collect();
                    match hs
                        .batch_association_ids_complete("0-420", "0-421", &ids)
                        .await
                    {
                        Ok(map) => {
                            if more || refs.len() > MAX_LISTINGS {
                                warnings.push(format!(
                                    "求人が多すぎて {MAX_LISTINGS} 件までしか見ていません。応募の数は一部です"
                                ));
                            }
                            warnings.push(
                                "応募の数は契約の期間では絞っていません（この取引の求人に来た応募を全部数えています）"
                                    .into(),
                            );
                            let all: HashSet<&String> = map.values().flatten().collect();
                            Applicants::Count(all.len())
                        }
                        Err(_) => Applicants::Unread,
                    }
                }
                Err(_) => Applicants::Unread,
            };
            warnings.push(
                "採用の数・費用・最後の接触は、この下書きには入れていません。採用と費用はコンサルKPI、最後の接触は案件管理の「過去の連絡」で見てください"
                    .into(),
            );
            if reason_raw.is_none() {
                warnings.push("取引に解約の理由が入っていません".into());
            }

            // ── 同じ会社のほかの取引の文 ──
            let others_text = match &others {
                _ if company_ids.is_empty() => {
                    warnings.push(
                        "取引に会社が付いていないので、同じ会社の取引が架電禁止でないかは確かめていません"
                            .into(),
                    );
                    "取引に会社が付いていないので分かりません".to_string()
                }
                Err(_) => {
                    warnings.push(
                        "同じ会社の取引を読めませんでした。架電禁止の取引が無いか、HubSpot で確かめてください"
                            .into(),
                    );
                    "読めませんでした".to_string()
                }
                Ok(Others { rows, cut, .. }) => {
                    if *cut {
                        warnings.push(format!(
                            "同じ会社の取引が多すぎて {MAX_OTHER_DEALS} 件までしか見ていません。残りに架電禁止の取引が無いか確かめてください"
                        ));
                    }
                    if rows.is_empty() {
                        "ありません".to_string()
                    } else {
                        rows.iter()
                            .map(|r| {
                                format!(
                                    "{}（{}〜{}）",
                                    name_of(r),
                                    text_prop(r, "contract_start_date"),
                                    text_prop(r, "contract_expiration_date")
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("、")
                    }
                }
            };

            // ── かける FS の候補 ──
            let team = ctx
                .setting(&super::apo_handover::FS_TEAM)
                .as_str()
                .unwrap_or("新規営業")
                .to_string();
            let plan = plan_fs(ctx, &team, None).await?;

            // ── 1 枚 ──
            let period = match (start_day, end_day) {
                (Some(a), Some(b)) => {
                    format!("{} 〜 {}", a.format("%Y/%m/%d"), b.format("%Y/%m/%d"))
                }
                (Some(a), None) => {
                    format!("{} 〜 （満了日が取引にありません）", a.format("%Y/%m/%d"))
                }
                _ => "（契約の期間が取引にありません）".to_string(),
            };
            let entered_text = entered
                .map(|t| t.format("%Y/%m/%d").to_string())
                .unwrap_or_else(|| "読めませんでした".to_string());
            let applicants_text = match applicants {
                Applicants::Count(n) => format!("{n} 件"),
                Applicants::NoListing => "求人が付いていないので分かりません".to_string(),
                Applicants::Unread => "読めませんでした".to_string(),
            };
            let amount_text = amount
                .clone()
                .unwrap_or_else(|| "取引にありません".to_string());
            let fs_text = match &plan.chosen {
                Some(c) => format!("{}（{}）", c.name, plan.reason),
                None => "1 人には決めていません（候補は下）".to_string(),
            };
            let mut body = String::new();
            body.push_str(&format!("再契約の先：{deal_name}\n\n"));
            body.push_str("前の成果\n");
            body.push_str(&format!("・応募：{applicants_text}\n"));
            body.push_str("・採用・費用：この下書きには入れていません\n\n");
            body.push_str(&format!(
                "解約の理由：{}\n",
                reason_raw
                    .clone()
                    .unwrap_or_else(|| "取引にありません".to_string())
            ));
            body.push_str(&format!("解約済に入った日：{entered_text}\n"));
            body.push_str("最後の接触：この下書きには入れていません\n\n");
            body.push_str(&format!("契約の期間：{period}\n"));
            body.push_str(&format!("金額：{amount_text}\n"));
            body.push_str(&format!("同じ会社のほかの取引：{others_text}\n"));
            body.push_str(&format!("かける FS：{fs_text}\n"));

            let fields = vec![
                FlowDraftField {
                    label: "解約の理由".into(),
                    current: reason_raw.clone(),
                    proposed: None,
                    source: "取引の解約の理由".into(),
                },
                FlowDraftField {
                    label: "応募の数".into(),
                    current: Some(applicants_text.clone()),
                    proposed: None,
                    source: "この取引の求人に付いた応募".into(),
                },
                FlowDraftField {
                    label: "契約の期間".into(),
                    current: Some(period.clone()),
                    proposed: None,
                    source: "取引の契約開始日と満了日".into(),
                },
                FlowDraftField {
                    label: "コンサル担当".into(),
                    current: plan.owner_name(hs, consultant.as_deref()).await,
                    proposed: None,
                    source: "取引のコンサル担当".into(),
                },
            ];

            let sheet = FlowDraft {
                id: "sheet".into(),
                kind: FlowDraftKind::Doc,
                title: "再契約の先の 1 枚".into(),
                body_text: Some(body),
                fields,
                warnings: warnings.clone(),
                sources: vec![source_deal.clone(), source_list.clone()],
                ..Default::default()
            };

            // ── かける FS の候補 (書き込みは無い) ──
            let mut fs_warnings: Vec<String> = suspect.into_iter().collect();
            fs_warnings.extend(plan.warnings.iter().cloned());
            fs_warnings.push(
                "取引のステージも担当も変えません。担当を替えなくても、CRM の「再契約の先」の一覧に出ます"
                    .into(),
            );
            let fs_draft = FlowDraft {
                id: "fs".into(),
                kind: FlowDraftKind::Checklist,
                title: "かける FS の候補".into(),
                body_text: Some(candidates_text(&plan)),
                fields: vec![FlowDraftField {
                    label: "かける FS".into(),
                    current: None,
                    proposed: Some(
                        plan.chosen
                            .as_ref()
                            .map(|c| c.name.clone())
                            .unwrap_or_else(|| "候補から人が選ぶ".to_string()),
                    ),
                    source: "設定「新規営業の割り当て」".into(),
                }],
                warnings: fs_warnings,
                sources: vec![source_list, source_deal],
                ..Default::default()
            };

            Ok(vec![sheet, fs_draft])
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::{AssigneeSource, FlowObjectType};
    use axum::{
        extract::{Path, State},
        response::{IntoResponse, Response},
        routing::{get, post},
        Json, Router,
    };
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Fake {
        deal: Value,
        companies: Vec<String>,
        listings: Vec<String>,
        /// 求人 → 応募
        applicants: Vec<(String, Vec<String>)>,
        company_deals: Vec<String>,
        /// 会社の取引の関連を読めない
        company_deals_down: bool,
        other_deals: Vec<Value>,
        /// ほかの取引の読み取りで、頼まれた最後の 1 件を返さない
        drop_last_other: bool,
        owners: Vec<Value>,
        /// 退職者 (archived=true でだけ返る)
        retired: Vec<Value>,
        calls: Vec<String>,
    }

    type Shared = Arc<Mutex<Fake>>;

    async fn hs_get(
        State(st): State<Shared>,
        Path((object, id)): Path<(String, String)>,
    ) -> Response {
        let mut s = st.lock().unwrap();
        s.calls.push(format!("GET {object}/{id}"));
        if object == "deals" {
            // 2 社以上のときは、主の印が無い
            let kind = match s.companies.len() {
                1 => "deal_to_company",
                _ => "deal_to_company_unlabeled",
            };
            return Json(json!({
                "id": id,
                "properties": s.deal.clone(),
                "associations": {
                    "companies": {"results": s.companies.iter().map(|c| json!({"id": c, "type": kind})).collect::<Vec<_>>()}
                },
                "archived": false
            }))
            .into_response();
        }
        (axum::http::StatusCode::NOT_FOUND, "no").into_response()
    }

    async fn hs_assoc(
        State(st): State<Shared>,
        Path((from, id, to)): Path<(String, String, String)>,
    ) -> Response {
        let mut s = st.lock().unwrap();
        s.calls.push(format!("GET {from}/{id} -> {to}"));
        let ids: Vec<String> = match (from.as_str(), to.as_str()) {
            ("deals", "0-420") => s.listings.clone(),
            _ => Vec::new(),
        };
        Json(json!({"results": ids.iter().map(|i| json!({"toObjectId": i, "associationTypes": []})).collect::<Vec<_>>()}))
            .into_response()
    }

    async fn hs_assoc_batch(State(st): State<Shared>) -> Response {
        let mut s = st.lock().unwrap();
        s.calls.push("POST 0-420/0-421 batch/read".into());
        let rows: Vec<Value> = s
            .applicants
            .iter()
            .map(|(listing, apps)| {
                json!({"from": {"id": listing}, "to": apps.iter().map(|a| json!({"toObjectId": a})).collect::<Vec<_>>()})
            })
            .collect();
        Json(json!({"results": rows})).into_response()
    }

    async fn hs_company_deals(State(st): State<Shared>) -> Response {
        let mut s = st.lock().unwrap();
        s.calls.push("POST companies/deals batch/read".into());
        if s.company_deals_down {
            return Json(json!({"results": []})).into_response();
        }
        // ほかの取引は最後の会社にだけ付いている
        let last = s.companies.len() - 1;
        let rows: Vec<Value> = s
            .companies
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let own = [String::from("2001")];
                let deals: &[String] = if i == last { &s.company_deals } else { &own };
                let to: Vec<Value> = deals.iter().map(|d| json!({"toObjectId": d})).collect();
                json!({"from": {"id": c}, "to": to})
            })
            .collect();
        Json(json!({ "results": rows })).into_response()
    }

    async fn hs_deals_batch(State(st): State<Shared>, Json(body): Json<Value>) -> Response {
        let mut s = st.lock().unwrap();
        s.calls.push("POST deals/batch/read".into());
        // 頼まれた取引だけを返す (100 件ずつの読み取りで重ねない)
        let mut want: Vec<&str> = body["inputs"]
            .as_array()
            .map(|a| a.iter().filter_map(|i| i["id"].as_str()).collect())
            .unwrap_or_default();
        if s.drop_last_other {
            want.pop();
        }
        let rows: Vec<Value> = s
            .other_deals
            .iter()
            .filter(|d| d["id"].as_str().is_some_and(|id| want.contains(&id)))
            .cloned()
            .collect();
        Json(json!({ "results": rows })).into_response()
    }

    async fn hs_owners(State(st): State<Shared>) -> Response {
        let mut s = st.lock().unwrap();
        s.calls.push("GET owners".into());
        Json(json!({"results": s.owners.clone()})).into_response()
    }

    async fn hs_owner(
        State(st): State<Shared>,
        Path(id): Path<String>,
        axum::extract::Query(q): axum::extract::Query<BTreeMap<String, String>>,
    ) -> Response {
        let s = st.lock().unwrap();
        let list = match q.get("archived").map(String::as_str) {
            Some("true") => &s.retired,
            _ => &s.owners,
        };
        match list.iter().find(|o| o["id"] == id.as_str()) {
            Some(o) => Json(o.clone()).into_response(),
            None => (axum::http::StatusCode::NOT_FOUND, "no").into_response(),
        }
    }

    async fn start(fake: Fake) -> (Arc<HubSpotClient>, Shared) {
        let st: Shared = Arc::new(Mutex::new(fake));
        let router = Router::new()
            .route("/crm/v3/objects/{o}/{id}", get(hs_get))
            .route("/crm/v3/objects/deals/batch/read", post(hs_deals_batch))
            .route(
                "/crm/v4/objects/{from}/{id}/associations/{to}",
                get(hs_assoc),
            )
            .route(
                "/crm/v4/associations/0-420/0-421/batch/read",
                post(hs_assoc_batch),
            )
            .route(
                "/crm/v4/associations/companies/deals/batch/read",
                post(hs_company_deals),
            )
            .route("/crm/v3/owners", get(hs_owners))
            .route("/crm/v3/owners/{id}", get(hs_owner))
            .with_state(st.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let opts = crate::hubspot::ClientOptions {
            timeout: std::time::Duration::from_secs(3),
            max_retries: 0,
            retry_base_delay: std::time::Duration::from_millis(1),
            search_min_interval: std::time::Duration::from_millis(1),
            rate_limited_min_wait: std::time::Duration::from_millis(1),
        };
        let client =
            HubSpotClient::new("test-token".into(), &format!("http://{addr}"), opts).unwrap();
        (Arc::new(client), st)
    }

    fn owner(id: &str, name: &str, team: &str) -> Value {
        json!({
            "id": id, "email": format!("{name}@example.com"),
            "lastName": name, "firstName": "担当",
            "teams": [{"name": team}], "archived": false
        })
    }

    fn base_fake() -> Fake {
        Fake {
            deal: json!({
                "dealname": "架空取引2001",
                "pipeline": "21596025",
                "dealstage": "52016159",
                "hubspot_owner_id": "201",
                "consultant": "201",
                "kaiyaku": "seikafusoku",
                "contract_start_date": "2025-10-01",
                "contract_expiration_date": "2026-09-30",
                "amount": "1200000",
                "hs_v2_date_entered_52016159": "2026-09-30T10:00:00Z"
            }),
            companies: vec!["601".into()],
            listings: vec!["801".into(), "802".into()],
            applicants: vec![
                ("801".into(), vec!["9001".into(), "9002".into()]),
                ("802".into(), vec!["9002".into(), "9003".into()]),
            ],
            company_deals_down: false,
            drop_last_other: false,
            company_deals: vec!["2001".into(), "2002".into()],
            other_deals: vec![json!({
                "id": "2002",
                "properties": {
                    "dealname": "架空取引2002",
                    "contract_start_date": "2024-04-01",
                    "contract_expiration_date": "2025-03-31"
                },
                "archived": false
            })],
            owners: vec![
                owner("201", "cs1", "CS"),
                owner("101", "fs1", "新規営業"),
                owner("102", "fs2", "新規営業"),
            ],
            retired: vec![],
            calls: Vec::new(),
        }
    }

    fn task() -> FlowTask {
        FlowTask {
            key: "J25:2001:2026-09-30T10:00:00+09:00".into(),
            junction: "J25".into(),
            junction_label: "解約から 3 か月、再契約の先".into(),
            step_from: "解約した".into(),
            action: "再契約の先の一覧を見て、かける人を決める".into(),
            assignee_email: Some("head@example.com".into()),
            assignee_name: Some("事業部長".into()),
            assignee_missing: false,
            assignee_source: AssigneeSource::Confirmed,
            has_draft: true,
            object_type: FlowObjectType::Deal,
            object_id: "2001".into(),
            title: "架空取引2001".into(),
            started_at: "2026-09-30T10:00:00+09:00".into(),
            due_on: "2026-12-07".into(),
            overdue_days: 0,
            count: None,
            carried_count: None,
            meeting_on: None,
            ends_on: None,
            can_mark_done: true,
            hubspot_url: "https://app.hubspot.com/contacts/1/record/0-3/2001/".into(),
            app_url: Some(LIST_URL.into()),
        }
    }

    fn ctx_with(hs: Arc<HubSpotClient>, settings: &[(&str, Value)]) -> DraftCtx {
        let mut ctx = DraftCtx::for_test(Some(hs), None);
        if !settings.is_empty() {
            let mut m = BTreeMap::new();
            for (k, v) in settings {
                m.insert((*k).to_string(), v.clone());
            }
            ctx.stored_settings = Arc::new(m);
        }
        ctx
    }

    fn find<'a>(drafts: &'a [FlowDraft], id: &str) -> &'a FlowDraft {
        drafts
            .iter()
            .find(|d| d.id == id)
            .unwrap_or_else(|| panic!("下書き {id} が無い"))
    }

    #[tokio::test]
    async fn 解約の理由と成果の1枚を作る() {
        let (hs, _st) = start(base_fake()).await;
        let ctx = ctx_with(hs, &[]);
        let drafts = DRAFTER.build(&task(), &ctx).await.unwrap();
        let sheet = find(&drafts, "sheet");
        let body = sheet.body_text.clone().unwrap();
        assert!(body.contains("再契約の先：架空取引2001"), "{body}");
        assert!(body.contains("応募：3 件"), "{body}"); // 9001・9002・9003（重複は 1 件）
        assert!(body.contains("解約の理由：seikafusoku"), "{body}");
        assert!(body.contains("2025/10/01 〜 2026/09/30"), "{body}");
        assert!(body.contains("架空取引2002"), "{body}");
        // 読もうとしていないものを「読めませんでした」と書かない
        assert!(!body.contains("読めませんでした"), "{body}");
        assert!(body.contains("この下書きには入れていません"), "{body}");
        assert!(
            sheet.warnings.iter().any(|w| w.contains("採用")),
            "{:?}",
            sheet.warnings
        );
        assert!(sheet.warnings.iter().any(|w| w.contains("費用")));
        assert!(sheet.warnings.iter().any(|w| w.contains("最後の接触")));
        assert!(sheet
            .warnings
            .iter()
            .any(|w| w.contains("期間では絞っていません")));
        assert!(sheet.sources[0]
            .url
            .as_deref()
            .is_some_and(|u| u.contains("/record/0-3/2001/")));
    }

    #[tokio::test]
    async fn 退職したコンサル担当は番号でなく名前と退職を出す() {
        for (retired, want) in [
            (vec![owner("299", "old1", "CS")], "old1 担当（退職）"),
            // どこにもいなければ番号のまま
            (vec![], "299"),
        ] {
            let mut fake = base_fake();
            fake.deal["consultant"] = json!("299");
            fake.retired = retired;
            let (hs, _st) = start(fake).await;
            let drafts = DRAFTER.build(&task(), &ctx_with(hs, &[])).await.unwrap();
            let sheet = find(&drafts, "sheet");
            let f = sheet.fields.iter().find(|f| f.label == "コンサル担当");
            assert_eq!(f.unwrap().current.as_deref(), Some(want));
        }
    }

    /// D98: ステージも担当も変えない。候補を見せて、別の一覧へのリンクを付ける
    #[tokio::test]
    async fn 担当の付け替えは出さず_かけるfsの候補と一覧へのリンクを出す() {
        for (settings, chosen) in [
            (vec![], None),
            (vec![("fs_assign", json!({"owner_id": "101"}))], Some("fs1")),
        ] {
            let (hs, _st) = start(base_fake()).await;
            let ctx = ctx_with(hs, &settings);
            let drafts = DRAFTER.build(&task(), &ctx).await.unwrap();
            assert!(drafts
                .iter()
                .all(|d| d.would_write.is_empty() && d.switch.is_none()));
            let fs = find(&drafts, "fs");
            let body = fs.body_text.clone().unwrap();
            assert!(body.contains("fs1") && body.contains("fs2"), "{body}");
            let who = fs.fields[0].proposed.clone().unwrap();
            assert!(who.contains(chosen.unwrap_or("候補から人が選ぶ")), "{who}");
            assert!(fs.warnings.iter().any(|w| w.contains("担当も変えません")));
            assert_eq!(fs.sources[0].url.as_deref(), Some(LIST_URL));
        }
    }

    /// 使うのは取引と関連だけ (検索は使わない)
    #[tokio::test]
    async fn 読むのは取引と関連だけ() {
        let (hs, st) = start(base_fake()).await;
        let ctx = ctx_with(hs, &[]);
        DRAFTER.build(&task(), &ctx).await.unwrap();
        let calls = st.lock().unwrap().calls.clone();
        assert!(calls.iter().any(|c| c == "GET deals/2001"), "{calls:?}");
        assert!(calls.iter().any(|c| c == "GET owners"), "{calls:?}");
        assert!(
            !calls.iter().any(|c| c.contains("search")),
            "検索は使わない: {calls:?}"
        );
    }

    /// 架電禁止・ブロックの理由があれば、案を出さず理由を 1 行だけ出す
    #[tokio::test]
    async fn 架電禁止の理由があれば再契約の案を出さない() {
        for key in ["bpo_3", "bpo_4"] {
            let mut own = base_fake();
            own.deal[key] = json!("架空の理由");
            let mut other = base_fake();
            other.other_deals[0]["properties"][key] = json!("架空の理由");
            for (fake, whose) in [(own, "この取引"), (other, "架空取引2002")] {
                let (hs, st) = start(fake).await;
                let ctx = ctx_with(hs, &[("fs_assign", json!({"owner_id": "101"}))]);
                let drafts = DRAFTER.build(&task(), &ctx).await.unwrap();
                assert_eq!(drafts.len(), 1, "{key} {whose}");
                let d = &drafts[0];
                assert_eq!(d.title, "再契約の案は出しません");
                assert!(d.body_text.is_none() && d.would_write.is_empty());
                assert_eq!(d.warnings.len(), 1);
                assert!(d.warnings[0].contains(whose), "{:?}", d.warnings);
                assert!(d.warnings[0].contains("架空の理由"));
                assert!(!st.lock().unwrap().calls.contains(&"GET owners".to_string()));
            }
        }
    }

    /// 理由の項目が空でも、架電禁止のステージにいるか、架電禁止先の印があれば案を出さない
    #[tokio::test]
    async fn 項目が空でも架電禁止のステージなら再契約の案を出さない() {
        let stages = crate::flow::rules::FlowConfig::default_rules().no_call_stages;
        assert_eq!(stages.len(), 12);
        let marks = stages
            .iter()
            .map(|s| ("dealstage", s.stage_id.as_str(), s.stage.as_str()))
            .chain([("forbidden_destination_of_call", "x", "架電禁止先の印")]);
        for (key, value, text) in marks {
            let mut own = base_fake();
            own.deal[key] = json!(value);
            let mut other = base_fake();
            other.other_deals[0]["properties"][key] = json!(value);
            for (fake, whose) in [(own, "この取引"), (other, "架空取引2002")] {
                let (hs, _st) = start(fake).await;
                let drafts = DRAFTER.build(&task(), &ctx_with(hs, &[])).await.unwrap();
                assert_eq!(drafts.len(), 1, "{value} {whose}");
                assert_eq!(drafts[0].title, "再契約の案は出しません");
                let w = &drafts[0].warnings;
                assert!(w[0].contains(whose) && w[0].contains(text), "{w:?}");
            }
        }
    }

    #[tokio::test]
    async fn 主の会社が決まらなければ付いている会社を全部調べる() {
        let mut fake = base_fake();
        fake.companies = vec!["601".into(), "602".into()];
        fake.other_deals[0]["properties"]["bpo_3"] = json!("架空の理由");
        let (hs, _st) = start(fake).await;
        let drafts = DRAFTER.build(&task(), &ctx_with(hs, &[])).await.unwrap();
        assert_eq!(drafts[0].title, "再契約の案は出しません");
        let w = &drafts[0].warnings;
        assert!(w[0].contains("架空取引2002"), "{w:?}");
    }

    /// 契約が続いている会社には案を出さない。終わった契約だけなら出す
    #[tokio::test]
    async fn 同じ会社の契約が続いていれば再契約の案を出さない() {
        for (pipeline, stage, going) in [
            ("21596025", "52016156", true),   // 定期1
            ("21596025", "1049738304", true), // オプション
            ("743961896", "1082007420", true),
            ("21596025", "52016158", false),
            ("21596025", "66848546", false),
            ("743961896", "1082007429", false),
            ("753186575", "1095387442", false),
        ] {
            let mut fake = base_fake();
            fake.other_deals[0]["properties"]["pipeline"] = json!(pipeline);
            fake.other_deals[0]["properties"]["dealstage"] = json!(stage);
            let (hs, _st) = start(fake).await;
            let drafts = DRAFTER.build(&task(), &ctx_with(hs, &[])).await.unwrap();
            assert_eq!(drafts.len() == 1, going, "{pipeline} {stage}");
            if going {
                assert!(drafts[0].warnings[0].contains("契約が続いている"));
            }
        }
    }

    /// D147: 取引が 100 件以上付いた会社では、契約が続いているだけでは外さず、注意を添えて案を出す。
    /// 架電禁止で外すのは残す
    #[tokio::test]
    async fn 取引の多い会社は契約が続いていても注意を添えて案を出す() {
        let many = |blocked: bool| {
            let mut fake = base_fake();
            fake.other_deals[0]["properties"]["pipeline"] = json!("21596025");
            fake.other_deals[0]["properties"]["dealstage"] = json!("52016156"); // 定期1 (続いている)
            for i in 3..=100 {
                let id = format!("{}", 2000 + i);
                fake.company_deals.push(id.clone());
                let mut props = json!({"pipeline": "21596025", "dealstage": "52016158"});
                if blocked && i == 50 {
                    props["bpo_3"] = json!("架空の理由");
                }
                fake.other_deals
                    .push(json!({"id": id, "properties": props}));
            }
            assert_eq!(fake.company_deals.len(), MANY_COMPANY_DEALS);
            fake
        };
        let (hs, _st) = start(many(false)).await;
        let drafts = DRAFTER.build(&task(), &ctx_with(hs, &[])).await.unwrap();
        assert!(drafts.len() > 1, "{drafts:?}");
        assert!(
            drafts
                .iter()
                .any(|d| d.warnings.iter().any(|w| w == MANY_COMPANY_DEALS_NOTE)),
            "{drafts:?}"
        );
        let (hs, _st) = start(many(true)).await;
        let drafts = DRAFTER.build(&task(), &ctx_with(hs, &[])).await.unwrap();
        assert_eq!(drafts.len(), 1);
        assert!(drafts[0].warnings[0].contains("架電禁止理由"), "{drafts:?}");
    }

    /// D147 の確認の直し: 取引の多い会社はほかの取引を全部読み、101 件目より後ろの架電禁止でも案を出さない。
    /// 全部は読めなかった (一部が返らない・上限を超える) 会社にも案を出さない
    #[tokio::test]
    async fn 取引の多い会社は全部読み_後ろの架電禁止と読み切れないときは案を出さない() {
        let many = |size: usize, blocked_at: Option<usize>| {
            let mut fake = base_fake();
            for i in 3..=size {
                let id = format!("{}", 2000 + i);
                fake.company_deals.push(id.clone());
                let mut props = json!({"pipeline": "21596025", "dealstage": "52016158"});
                if blocked_at == Some(i) {
                    props["bpo_3"] = json!("架空の理由");
                }
                fake.other_deals
                    .push(json!({"id": id, "properties": props}));
            }
            fake
        };
        // 150 件の会社の 140 件目に架電禁止
        let (hs, _st) = start(many(150, Some(140))).await;
        let drafts = DRAFTER.build(&task(), &ctx_with(hs, &[])).await.unwrap();
        assert_eq!(drafts.len(), 1, "{drafts:?}");
        assert!(drafts[0].warnings[0].contains("架電禁止理由"), "{drafts:?}");
        // 架電禁止が無ければ、注意を添えて案を出し、「100 件までしか見ていません」は出さない
        let (hs, _st) = start(many(150, None)).await;
        let drafts = DRAFTER.build(&task(), &ctx_with(hs, &[])).await.unwrap();
        assert!(drafts.len() > 1, "{drafts:?}");
        assert!(drafts.iter().all(|d| d
            .warnings
            .iter()
            .all(|w| !w.contains("件までしか見ていません"))));
        // 一部が返らない
        let mut fake = many(150, None);
        fake.drop_last_other = true;
        let (hs, _st) = start(fake).await;
        let drafts = DRAFTER.build(&task(), &ctx_with(hs, &[])).await.unwrap();
        assert_eq!(drafts.len(), 1, "{drafts:?}");
        assert_eq!(drafts[0].warnings[0], MANY_UNVERIFIED);
        // 上限を超える
        let (hs, _st) = start(many(MAX_MANY_COMPANY_DEALS + 2, None)).await;
        let drafts = DRAFTER.build(&task(), &ctx_with(hs, &[])).await.unwrap();
        assert_eq!(drafts.len(), 1, "{drafts:?}");
        assert_eq!(drafts[0].warnings[0], MANY_UNVERIFIED);
    }

    /// 担当者ブロックの疑いなら案は出し、確かめるよう書く。closedwon はパイプラインも見る
    #[tokio::test]
    async fn 担当者ブロックの疑いは案に書いて外さない() {
        for (pipeline, stage, hit) in [
            ("753186575", "1095544632", true),
            ("default", "closedwon", true),
            ("999", "closedwon", false),
            ("default", "appointmentscheduled", false),
        ] {
            let mut fake = base_fake();
            fake.other_deals[0]["properties"]["pipeline"] = json!(pipeline);
            fake.other_deals[0]["properties"]["dealstage"] = json!(stage);
            let (hs, _st) = start(fake).await;
            let drafts = DRAFTER.build(&task(), &ctx_with(hs, &[])).await.unwrap();
            for id in ["sheet", "fs"] {
                let w = &find(&drafts, id).warnings;
                let found = w.iter().any(|w| {
                    w.contains("担当者ブロックの疑いの取引があります。かける前に確かめてください")
                        && w.contains("架空取引2002")
                });
                assert_eq!(found, hit, "{pipeline} {stage} {id}: {w:?}");
            }
        }
    }

    #[tokio::test]
    async fn 求人が無いのと応募0件を分ける() {
        for (listings, text) in [
            (vec![], "応募：求人が付いていないので分かりません"),
            (vec!["801".to_string()], "応募：0 件"),
        ] {
            let mut fake = base_fake();
            fake.applicants = listings.iter().map(|l| (l.clone(), vec![])).collect();
            fake.listings = listings;
            let (hs, _st) = start(fake).await;
            let drafts = DRAFTER.build(&task(), &ctx_with(hs, &[])).await.unwrap();
            let body = find(&drafts, "sheet").body_text.clone().unwrap();
            assert!(body.contains(text), "{body}");
        }
    }

    /// 一部の求人の応募が返らないときに、少ない数を出さない
    #[tokio::test]
    async fn 応募の関連が欠けたら読めなかったと出す() {
        let mut fake = base_fake();
        fake.applicants.pop();
        let (hs, _st) = start(fake).await;
        let drafts = DRAFTER.build(&task(), &ctx_with(hs, &[])).await.unwrap();
        let body = find(&drafts, "sheet").body_text.clone().unwrap();
        assert!(body.contains("応募：読めませんでした"), "{body}");
    }

    #[tokio::test]
    async fn 同じ会社の取引が読めないときは_無いと書かない() {
        let mut fake = base_fake();
        fake.company_deals_down = true;
        let (hs, _st) = start(fake).await;
        let drafts = DRAFTER.build(&task(), &ctx_with(hs, &[])).await.unwrap();
        let sheet = find(&drafts, "sheet");
        let body = sheet.body_text.clone().unwrap();
        assert!(
            body.contains("同じ会社のほかの取引：読めませんでした"),
            "{body}"
        );
        assert!(sheet
            .warnings
            .iter()
            .any(|w| w.contains("架電禁止の取引が無いか")));
    }
}
