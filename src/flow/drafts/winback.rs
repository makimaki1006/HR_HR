//! 2-13 解約の 90 日後に、再契約の先として FS に回す案 (J25)。
//!
//! 解約済に入って 90 日たった取引に、前の成果と解約の理由を添えた 1 枚と、付け替え先の FS の案を作る。
//!
//! ## 付け替え先は「取引の担当」
//! 架電一覧 (`crm::call_queue`) は **取引の** `hubspot_owner_id` を見ている (会社の担当は見ない)。
//! だから会社の担当ではなく取引の担当を替える案にする。
//! ただし納品管理のパイプラインは架電一覧の対象外 (`crm::queue_pipelines` の表に無い) なので、
//! **担当を替えただけでは架電一覧には出ない**。そのことは下書きに必ず書く。
//!
//! ## 担当の書き込みはしない (スイッチは常に off)
//! 2-2 と同じ ([`super::apo_handover::OWNER_WRITE_REASON`])。案と理由と HubSpot の取引を開くリンクまで。

use std::collections::HashSet;
use std::sync::Arc;

use chrono::NaiveDate;
use serde_json::Value;

use super::apo_handover::{candidates_text, plan_fs, OWNER_WRITE_REASON};
use super::settings::{SettingSpec, FS_ASSIGN};
use super::switch::Switch;
use super::*;
use crate::crm::queue_pipelines::{find_pipeline, StageRule};
use crate::flow::detect::parse_hubspot_time;
use crate::hubspot::deep_link::{hubspot_portal_id, record_url};
use crate::hubspot::types::RecordType;

pub static DRAFTER: Winback = Winback;

/// 担当の書き込みのスイッチの名前 (値は読まない。常に off)
pub const REASSIGN_SWITCH_NAME: &str = "FLOW_REASSIGN_FS";
/// 取引の担当の書き込みのスイッチ。**開けられない** (案を見せるだけ。人が HubSpot で直す)
pub static REASSIGN_FS: Switch = Switch::off_only(REASSIGN_SWITCH_NAME);

/// 取引から読む項目
const DEAL_PROPS: &[&str] = &[
    "dealname",
    "pipeline",
    "dealstage",
    "hubspot_owner_id",
    "consultant",
    "kaiyaku",
    "contract_start_date",
    "contract_expiration_date",
    "amount",
    "bpo_3",
    "bpo_4",
    "bpo_13",
];
/// 同じ会社のほかの取引から読む項目
const OTHER_PROPS: &[&str] = &[
    "dealname",
    "pipeline",
    "dealstage",
    "contract_start_date",
    "contract_expiration_date",
];
/// 読む求人・ほかの取引の件数の上限
const MAX_LISTINGS: usize = 50;
const MAX_OTHER_DEALS: usize = 20;

pub struct Winback;

impl Drafter for Winback {
    fn id(&self) -> &'static str {
        "winback"
    }

    fn label(&self) -> &'static str {
        "再契約の先と、付け替え先の FS"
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
            let pipeline = prop("pipeline");
            let stage = prop("dealstage");
            let owner_id = prop("hubspot_owner_id");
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
            };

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
            let mut applicants: Option<usize> = None;
            match hs
                .list_associations("deals", &task.object_id, "0-420")
                .await
            {
                Ok((refs, more)) => {
                    let ids: Vec<String> = refs
                        .iter()
                        .take(MAX_LISTINGS)
                        .map(|r| r.id.clone())
                        .collect();
                    match hs.batch_association_ids("0-420", "0-421", &ids).await {
                        Ok(map) => {
                            let set: HashSet<String> =
                                map.values().flatten().cloned().collect::<HashSet<_>>();
                            applicants = Some(set.len());
                            if more || refs.len() > MAX_LISTINGS {
                                warnings.push(format!(
                                    "求人が多すぎて {MAX_LISTINGS} 件までしか見ていません。応募の数は一部です"
                                ));
                            }
                        }
                        Err(_) => warnings.push("応募の数が読めませんでした".into()),
                    }
                }
                Err(_) => warnings.push("取引に紐づく求人が読めませんでした".into()),
            }
            // 採用と費用は別の台帳・シートにあり、この下書きからは読まない
            warnings.push("採用の数は読めませんでした（コンサルKPI の台帳にあり、この下書きからは読みません）".into());
            warnings.push("費用の合計は読めませんでした（媒体の週ごとの実績にあり、この下書きからは読みません）".into());
            warnings.push("最後の接触は読めませんでした（過去の連絡は別の台帳で、この下書きからは読めません）".into());
            warnings.push(
                "応募の数は契約の期間では絞っていません（この取引の求人に来た応募を全部数えています）".into(),
            );
            if reason_raw.is_none() {
                warnings.push("取引に解約の理由（kaiyaku）がありません".into());
            }

            // ── 同じ会社のほかの取引 ──
            let mut others: Vec<String> = Vec::new();
            let company_ids: Vec<String> = assoc
                .get("companies")
                .map(|(refs, _)| refs.iter().take(1).map(|r| r.id.clone()).collect())
                .unwrap_or_default();
            match company_ids.first() {
                Some(cid) => match hs.list_associations("companies", cid, "deals").await {
                    Ok((refs, more)) => {
                        let ids: Vec<String> = refs
                            .iter()
                            .map(|r| r.id.clone())
                            .filter(|id| id != &task.object_id)
                            .take(MAX_OTHER_DEALS)
                            .collect();
                        if !ids.is_empty() {
                            match hs.batch_read("deals", &ids, OTHER_PROPS).await {
                                Ok(rows) => {
                                    for r in rows {
                                        let name = r
                                            .properties
                                            .get("dealname")
                                            .cloned()
                                            .flatten()
                                            .unwrap_or_else(|| r.id.clone());
                                        let from = r
                                            .properties
                                            .get("contract_start_date")
                                            .cloned()
                                            .flatten()
                                            .unwrap_or_default();
                                        let to = r
                                            .properties
                                            .get("contract_expiration_date")
                                            .cloned()
                                            .flatten()
                                            .unwrap_or_default();
                                        others.push(format!("{name}（{from}〜{to}）"));
                                    }
                                }
                                Err(_) => {
                                    warnings.push("同じ会社のほかの取引を読めませんでした".into())
                                }
                            }
                        }
                        if more || refs.len() > MAX_OTHER_DEALS {
                            warnings.push(format!(
                                "同じ会社の取引が多すぎて {MAX_OTHER_DEALS} 件までしか見ていません"
                            ));
                        }
                    }
                    Err(_) => warnings.push("同じ会社のほかの取引を読めませんでした".into()),
                },
                None => warnings.push(
                    "取引に会社が紐づいていないので、同じ会社のほかの取引は分かりません".into(),
                ),
            }

            // ── 付け替え先の FS ──
            let team = ctx
                .setting(&super::apo_handover::FS_TEAM)
                .as_str()
                .unwrap_or("新規営業")
                .to_string();
            let plan = plan_fs(ctx, &team, None).await?;
            let today = ctx.now.date_naive();
            let queue = queue_note(
                pipeline.as_deref(),
                stage.as_deref(),
                prop("bpo_3").as_deref(),
                prop("bpo_4").as_deref(),
                prop("bpo_13").as_deref(),
                today,
            );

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
            let applicants_text = applicants
                .map(|n| format!("{n} 件"))
                .unwrap_or_else(|| "読めませんでした".to_string());
            let amount_text = amount
                .clone()
                .unwrap_or_else(|| "取引にありません".to_string());
            let fs_text = match &plan.chosen {
                Some(c) => format!("{}（{}）", c.name, plan.reason),
                None => "1 人には決めていません（候補は下の付け替えの案）".to_string(),
            };
            let mut body = String::new();
            body.push_str(&format!("再契約の先：{deal_name}\n\n"));
            body.push_str("前の成果\n");
            body.push_str(&format!("・応募：{applicants_text}\n"));
            body.push_str("・採用：読めませんでした\n");
            body.push_str("・費用：読めませんでした\n\n");
            body.push_str(&format!(
                "解約の理由：{}\n",
                reason_raw
                    .clone()
                    .unwrap_or_else(|| "取引にありません".to_string())
            ));
            body.push_str(&format!("解約済に入った日：{entered_text}\n"));
            body.push_str("最後の接触：読めませんでした\n\n");
            body.push_str(&format!("契約の期間：{period}\n"));
            body.push_str(&format!("金額：{amount_text}\n"));
            body.push_str(&format!(
                "同じ会社のほかの取引：{}\n",
                if others.is_empty() {
                    "（ほかに読み取れた取引はありません）".to_string()
                } else {
                    others.join("、")
                }
            ));
            body.push_str(&format!("付け替え先の FS：{fs_text}\n"));

            let fields = vec![
                FlowDraftField {
                    label: "解約の理由".into(),
                    current: reason_raw.clone(),
                    proposed: None,
                    source: "取引の kaiyaku（選択肢の値は HubSpot の定義のまま）".into(),
                },
                FlowDraftField {
                    label: "応募の数".into(),
                    current: applicants.map(|n| format!("{n} 件")),
                    proposed: None,
                    source: "取引 → 求人（0-420）→ 応募（0-421）の関連".into(),
                },
                FlowDraftField {
                    label: "契約の期間".into(),
                    current: Some(period.clone()),
                    proposed: None,
                    source: "取引の contract_start_date / contract_expiration_date".into(),
                },
                FlowDraftField {
                    label: "コンサル担当".into(),
                    current: plan.owner_name(consultant.as_deref()),
                    proposed: None,
                    source: "取引の consultant".into(),
                },
            ];

            let sheet = FlowDraft {
                id: "sheet".into(),
                kind: FlowDraftKind::Doc,
                title: "再契約の先の 1 枚".into(),
                body_text: Some(body),
                fields,
                warnings: warnings.clone(),
                sources: vec![source_deal.clone()],
                ..Default::default()
            };

            // ── 取引の担当の付け替えの案 (押すボタンは出さない) ──
            let mut owner_warnings = plan.warnings.clone();
            owner_warnings.push(OWNER_WRITE_REASON.to_string());
            owner_warnings.push(
                "付け替えるのは取引の担当です（会社の担当は替えません）。架電一覧は取引の担当を見ています".into(),
            );
            if let Some(q) = &queue {
                owner_warnings.push(q.clone());
            }
            let owner_write = match &plan.chosen {
                Some(c) => vec![WouldWrite {
                    label: "取引の担当".into(),
                    object: "deals".into(),
                    id: task.object_id.clone(),
                    property: "hubspot_owner_id".into(),
                    from: owner_id.clone(),
                    to: c.id.clone(),
                    from_text: plan.owner_name(owner_id.as_deref()),
                    to_text: Some(c.name.clone()),
                    pipeline_id: None,
                }],
                None => Vec::new(),
            };
            let owner_fields = vec![
                FlowDraftField {
                    label: "取引の担当（いま）".into(),
                    current: plan.owner_name(owner_id.as_deref()),
                    proposed: Some(
                        plan.chosen
                            .as_ref()
                            .map(|c| c.name.clone())
                            .unwrap_or_else(|| "候補から人が選ぶ".to_string()),
                    ),
                    source: "取引の hubspot_owner_id".into(),
                },
                FlowDraftField {
                    label: "選んだ理由".into(),
                    current: None,
                    proposed: Some(plan.reason.clone()),
                    source: "設定 fs_assign".into(),
                },
            ];
            let owner_draft = FlowDraft {
                id: "owner".into(),
                kind: FlowDraftKind::Reassign,
                title: "取引の担当を FS に替える案".into(),
                body_text: Some(candidates_text(&plan)),
                fields: owner_fields,
                warnings: owner_warnings,
                would_write: owner_write,
                sources: vec![source_deal],
                switch: Some(REASSIGN_FS.read()),
                ..Default::default()
            };

            Ok(vec![sheet, owner_draft])
        })
    }
}

/// 担当を替えたあとも架電一覧に出ない理由 (出ないときだけ文を返す)。
/// `crm::call_queue::deal_in_queue` と同じ条件 (パイプライン・ステージ・架電禁止理由・次回架電日) を、
/// 担当を替えた前提で確かめる。
pub(crate) fn queue_note(
    pipeline: Option<&str>,
    stage: Option<&str>,
    bpo_3: Option<&str>,
    bpo_4: Option<&str>,
    bpo_13: Option<&str>,
    today: NaiveDate,
) -> Option<String> {
    let Some(pipeline) = pipeline.map(str::trim).filter(|p| !p.is_empty()) else {
        return Some("取引のパイプラインが読めないので、架電一覧に出るかは確かめられません".into());
    };
    let Some(q) = find_pipeline(pipeline) else {
        return Some(
            "この取引のパイプラインは架電一覧の対象外です。担当を替えても、ステージを移すまで架電一覧には出ません"
                .into(),
        );
    };
    if bpo_3.is_some_and(|v| !v.trim().is_empty()) || bpo_4.is_some_and(|v| !v.trim().is_empty()) {
        return Some(
            "架電禁止の理由かブロックの理由が埋まっているので、架電一覧には出ません".into(),
        );
    }
    let Some(stage) = stage.map(str::trim).filter(|s| !s.is_empty()) else {
        return Some("取引のステージが読めないので、架電一覧に出るかは確かめられません".into());
    };
    match q.rule(stage) {
        Some(StageRule::All) => None,
        Some(StageRule::Exclude) | None => Some(
            "このステージは架電一覧に出ない設定です。担当を替えても、ステージを移すまで架電一覧には出ません"
                .into(),
        ),
        Some(StageRule::Due) => {
            let due = bpo_13
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .and_then(parse_hubspot_time)
                .map(|t| t.date_naive());
            match due {
                None => Some("次回架電日が空なので、担当を替えても架電一覧には出ません".into()),
                Some(d) if d > today => Some(format!(
                    "次回架電日が {} のため、担当を替えても今日は架電一覧に出ません",
                    d.format("%Y/%m/%d")
                )),
                Some(_) => None,
            }
        }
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
        other_deals: Vec<Value>,
        owners: Vec<Value>,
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
            return Json(json!({
                "id": id,
                "properties": s.deal.clone(),
                "associations": {
                    "companies": {"results": s.companies.iter().map(|c| json!({"id": c, "type": "deal_to_company"})).collect::<Vec<_>>()}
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
            ("companies", "deals") => s.company_deals.clone(),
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

    async fn hs_deals_batch(State(st): State<Shared>) -> Response {
        let mut s = st.lock().unwrap();
        s.calls.push("POST deals/batch/read".into());
        Json(json!({"results": s.other_deals.clone()})).into_response()
    }

    async fn hs_owners(State(st): State<Shared>) -> Response {
        let mut s = st.lock().unwrap();
        s.calls.push("GET owners".into());
        Json(json!({"results": s.owners.clone()})).into_response()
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
            .route("/crm/v3/owners", get(hs_owners))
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
            calls: Vec::new(),
        }
    }

    fn task() -> FlowTask {
        FlowTask {
            key: "J25:2001:2026-09-30T10:00:00+09:00".into(),
            junction: "J25".into(),
            junction_label: "解約から 3 か月で FS に戻す".into(),
            step_from: "解約した".into(),
            action: "FS の架電リストに戻す（担当を決める）".into(),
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
            can_mark_done: true,
            hubspot_url: "https://app.hubspot.com/contacts/1/record/0-3/2001/".into(),
            app_url: Some("/app/job-copy?deal=2001".into()),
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

    #[test]
    fn 架電一覧に出ない条件を確かめる() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        // 納品管理は架電一覧の対象外
        let note = queue_note(Some("21596025"), Some("52016159"), None, None, None, today);
        assert!(
            note.as_deref().is_some_and(|n| n.contains("対象外")),
            "{note:?}"
        );
        // BPO の未済は出る (担当を替えれば)
        assert!(queue_note(
            Some("753186575"),
            Some("1095387442"),
            None,
            None,
            None,
            today
        )
        .is_none());
        // 架電禁止の理由が埋まっていると出ない
        assert!(queue_note(
            Some("753186575"),
            Some("1095387442"),
            Some("理由"),
            None,
            None,
            today
        )
        .is_some());
        // 次回架電日が未来なら出ない / 今日以前なら出る
        assert!(queue_note(
            Some("753186575"),
            Some("1095387443"),
            None,
            None,
            Some("2026-12-20"),
            today
        )
        .is_some_and(|n| n.contains("次回架電日")));
        assert!(queue_note(
            Some("753186575"),
            Some("1095387443"),
            None,
            None,
            Some("2026-12-01"),
            today
        )
        .is_none());
        // 架電禁止のステージは出ない
        assert!(queue_note(
            Some("753186575"),
            Some("1095457878"),
            None,
            None,
            None,
            today
        )
        .is_some());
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
        assert!(body.contains("読めませんでした"), "{body}");
        // 読めなかったものは警告に分けて出す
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
    async fn 決まりが空なら1人に決めず押すボタンも出さない() {
        let (hs, _st) = start(base_fake()).await;
        let ctx = ctx_with(hs, &[]);
        let drafts = DRAFTER.build(&task(), &ctx).await.unwrap();
        let owner = find(&drafts, "owner");
        assert!(owner.would_write.is_empty());
        assert_eq!(
            owner.switch.as_ref().map(|s| s.mode),
            Some(crate::flow::drafts::switch::FlowSwitchMode::Off)
        );
        assert_eq!(
            owner.switch.as_ref().map(|s| s.name.clone()),
            Some(REASSIGN_SWITCH_NAME.to_string())
        );
        let body = owner.body_text.clone().unwrap();
        assert!(body.contains("1 人には決めていません"), "{body}");
        assert!(body.contains("fs1") && body.contains("fs2"), "{body}");
        // 担当を替えても架電一覧には出ないことを必ず書く
        assert!(
            owner.warnings.iter().any(|w| w.contains("架電一覧")),
            "{:?}",
            owner.warnings
        );
        assert!(owner.warnings.iter().any(|w| w.contains("書きません")));
        assert!(
            owner.sources[0].url.is_some(),
            "HubSpot の取引を開くリンクを付ける"
        );
    }

    #[tokio::test]
    async fn 決まりで決まれば取引の担当の案を出す() {
        let (hs, _st) = start(base_fake()).await;
        let ctx = ctx_with(hs, &[("fs_assign", json!({"owner_id": "101"}))]);
        let drafts = DRAFTER.build(&task(), &ctx).await.unwrap();
        let owner = find(&drafts, "owner");
        assert_eq!(owner.would_write.len(), 1);
        let w = &owner.would_write[0];
        assert_eq!(w.object, "deals");
        assert_eq!(w.property, "hubspot_owner_id");
        assert_eq!(w.from.as_deref(), Some("201"));
        assert_eq!(w.to, "101");
        assert_eq!(
            owner.switch.as_ref().map(|s| s.mode),
            Some(crate::flow::drafts::switch::FlowSwitchMode::Off),
            "押すボタンは出さない"
        );
        let reason = owner
            .fields
            .iter()
            .find(|f| f.label == "選んだ理由")
            .and_then(|f| f.proposed.clone())
            .unwrap();
        assert!(reason.contains("決まり"), "{reason}");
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
}
