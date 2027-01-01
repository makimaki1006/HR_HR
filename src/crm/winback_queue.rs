//! `GET /api/crm/call-queue/winback` (架電一覧の中の「再契約の先」の一覧。D98)。
//!
//! - 対象: 解約済に入ってから 90 日たった取引。ステージと日数は決まりの表 (J25) から取る (`crate::flow::rules`)。
//! - 出すだけ: 取引のステージも担当も変えない。新しい取引も作らない。この口は読むだけ。
//! - 外すもの (`crate::flow::drafts::winback` と同じ決まり): その取引か同じ会社のほかの取引が架電禁止・ブロック。
//!   同じ会社の契約が続いている (納品管理の続いているステージ)。解約のあとに同じ会社の取引ができている。
//!   電話番号がどこにも無い。
//!   同じ会社の取引を確かめられなかった取引も、架電禁止が無いと言えないので出さない (件数は返す)。
//! - 並び: 契約の満了日の新しい順。解約のあとに会社へ電話した記録 (`hs_last_logged_call_date`) がある取引は、
//!   一覧の下に回す (D173): 電話していない分を最後まで出したあと、もう一度先頭から読んで電話した分だけを出す。
//! - 見られる人: CRM の利用者のうち、管理者とテスターだけ (D10)。
//! - HubSpot (読み取りだけ): 1 ページ 25 件につき Search 1 回・関連 4 回・取引と担当者と会社の batch read 3 回から。
//!   60 秒覚える。保存はしない (ADR-006)。

use std::collections::BTreeSet;

use super::*;
use crate::flow::detect::parse_hubspot_time;
use crate::flow::drafts::winback::{
    blocked_reason, is_contracted, is_suspect, soft_block_reason, MANY_COMPANY_DEALS,
    MANY_COMPANY_DEALS_NOTE, MAX_MANY_COMPANY_DEALS, MAX_OTHER_DEALS, OTHER_PROPS,
};
use crate::flow::rules::{self, FlowConfig, NoCallStage, PipelineDef, Pipelines};
use crate::flow::worker::FlowState;

/// 決まりの表の行
const RULE_ID: &str = "J25";
const PAGE: u32 = 25;
pub(super) const WINBACK_TTL: Duration = Duration::from_secs(60);
pub(super) const WINBACK_MAX: usize = 200;
/// HubSpot Search の決まり (グループ 5 個・合計 18 条件)
const MAX_GROUPS: usize = 5;
const MAX_FILTERS: usize = 18;
/// 行に添える項目 (解約の理由)
const REASON_PROP: &str = "kaiyaku";

/// 行に添える、再契約の先としての情報
#[derive(Debug, Clone, Serialize, TS)]
pub struct CallQueueWinback {
    /// 解約済に入った日 (JST、`YYYY-MM-DD`)
    pub churned_on: Option<String>,
    /// 解約のあとに会社へ最後に電話した日 (JST、`YYYY-MM-DD`)。電話していなければ None
    pub called_on: Option<String>,
    /// かける前に確かめること
    pub notices: Vec<String>,
}

/// 何日たった取引を出しているかと、このページで一覧から外した件数
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
pub struct WinbackSummary {
    /// 解約済に入ってから何日たった取引を出しているか
    pub days: u32,
    /// その取引か同じ会社の取引が、架電禁止・ブロック
    pub blocked: u32,
    /// 同じ会社の契約が続いている
    pub contracted: u32,
    /// 解約のあとに、同じ会社の取引ができている
    pub newer_deal: u32,
    /// 同じ会社の取引を確かめられなかった
    pub unread: u32,
    pub no_phone: u32,
    /// 解約のあとに電話したので、一覧の下に回した
    pub called: u32,
}

#[derive(Debug, Clone, Serialize, TS)]
pub struct WinbackListResponse {
    pub items: Vec<CallQueueItem>,
    /// 続きがあるときの、次の `after`
    pub next_after: Option<u32>,
    /// 次の `mark`
    pub next_mark: Option<WinbackMark>,
    pub partial: CallQueuePartial,
    pub generated_at: String,
}

/// 一覧のどこまで来たか (続きを読むときに `mark` で渡す)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum WinbackMark {
    /// 電話していない分。ここまでに、下に回した取引は無い
    Fresh,
    /// 電話していない分。ここまでに、下に回した取引がある
    Held,
    /// 下に回した分
    Called,
}

/// 決まりの表から取った、対象のステージと日数
struct Target {
    stages: Vec<String>,
    days: i64,
}

/// 決まりの表の行が無い・止めてあるときは、既定の表の行を使う (一覧はやることとは別に見られる)
fn target_of(cfg: &FlowConfig, defs: &[CrmPipeline]) -> Option<Target> {
    let find = |c: &FlowConfig| {
        c.rules
            .iter()
            .find(|r| r.id == RULE_ID && r.enabled && r.offset.is_some())
            .cloned()
    };
    let rule = find(cfg).or_else(|| find(&FlowConfig::default_rules()))?;
    let days = i64::from(rule.offset.as_ref()?.days).max(0);
    let one = FlowConfig {
        rules: vec![rule],
        ..cfg.clone()
    };
    let pipelines = Pipelines {
        deals: defs
            .iter()
            .map(|p| PipelineDef {
                id: p.id.clone(),
                label: p.label.clone(),
                stages: p
                    .stages
                    .iter()
                    .map(|s| (s.id.clone(), s.label.clone()))
                    .collect(),
            })
            .collect(),
        applicants: Vec::new(),
    };
    let (resolved, _) = rules::resolve(&one, &pipelines);
    let stages: Vec<String> = resolved
        .first()?
        .stages
        .iter()
        .map(|(_, s)| s.clone())
        .collect();
    (!stages.is_empty() && stages.len() <= MAX_GROUPS).then_some(Target { stages, days })
}

fn entered_prop(stage: &str) -> String {
    format!("hs_v2_date_entered_{stage}")
}

/// `today_ms` = 今日 (JST) の日付 (UTC 0 時の値)。`days` 日前の終わりまでに入った取引を探す
fn body(target: &Target, today_ms: i64, after: u32) -> Value {
    const JST_MS: i64 = 9 * 60 * 60 * 1000;
    let until = today_ms - JST_MS - (target.days - 1) * DAY_MS - 1;
    let stop = ["bpo_3", "bpo_4", "forbidden_destination_of_call"];
    // 条件の数に収まるときだけ、架電禁止の項目も検索で外す (どちらでも、読んだ後に必ず確かめる)
    let with_stop = target.stages.len() * (2 + stop.len()) <= MAX_FILTERS;
    let groups: Vec<Value> = target
        .stages
        .iter()
        .map(|s| {
            let mut fs = vec![
                f_eq("dealstage", s),
                f_op(&entered_prop(s), "LTE", &until.to_string()),
            ];
            if with_stop {
                fs.extend(stop.iter().map(|p| f_has(p, false)));
            }
            json!({ "filters": fs })
        })
        .collect();
    let mut props: Vec<String> = DEAL_PROPERTIES.iter().map(|p| p.to_string()).collect();
    props.extend(["forbidden_destination_of_call", REASON_PROP].map(String::from));
    props.extend(target.stages.iter().map(|s| entered_prop(s)));
    let mut v = json!({
        "filterGroups": groups,
        "properties": props,
        "sorts": [{"propertyName": "contract_expiration_date", "direction": "DESCENDING"}],
        "limit": PAGE,
    });
    if after > 0 {
        v["after"] = json!(after.to_string());
    }
    v
}

/// 見張り役の「再契約の先」の仕事 (J25) が、この一覧と同じ決まりで外すかの答え (D150)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WinbackVerdict {
    /// 出してよい。中身は一覧と同じ、かける前に確かめること (担当者ブロックの疑い・会社が付いていない など)
    Show(Vec<String>),
    /// その取引か同じ会社の取引が、架電禁止・担当者ブロック・着信拒否
    Blocked,
    /// 同じ会社のほかの取引にあるブロックの理由が、本部一括・リスト被りだけ (架電禁止だけを見るとき。D204)。
    /// 中身は、理由の名前を書いた文と、ほかの確かめること
    CompanySoft(Vec<String>),
    /// 同じ会社の契約が続いている
    Contracted,
    /// 解約のあとに同じ会社の取引ができている
    NewerDeal,
    /// 同じ会社の取引を確かめられなかった
    Unread,
}

/// 取引ごとに、この一覧と同じ決まり ([`judge`]) で外すかを答える (D150)。`entered` は解約済に入った時刻 (ミリ秒)。
/// 同じ会社の取引の読み方も一覧と同じ ([`read_company_deals`])。読み取りに失敗したら全部を答えずにエラーを返す。
/// `contracts` が偽なら、契約が続いている・新しい取引があることでは外さず、架電禁止だけを見る (D202)。
/// `soft` が真なら、`contracts` が真でも、同じ会社の別の取引の本部一括・リスト被りだけでは外さない (D272)
pub async fn check_winback(
    client: &HubSpotClient,
    deals: &[(HubSpotRecord, Option<i64>)],
    no_call: &[NoCallStage],
    contracts: bool,
    soft: bool,
) -> Result<HashMap<String, WinbackVerdict>, HubSpotError> {
    if deals.is_empty() {
        return Ok(HashMap::new());
    }
    let ids: Vec<String> = deals.iter().map(|(d, _)| d.id.clone()).collect();
    let company_deals = read_company_deals(client, &ids).await?;
    Ok(deals
        .iter()
        .map(|(d, entered)| {
            let others = company_deals.others(&d.id);
            let v = match if contracts {
                judge(d, *entered, &others, no_call, soft)
            } else {
                judge_no_call(d, &others, no_call, false)
            } {
                Verdict::Show(n) => WinbackVerdict::Show(n),
                Verdict::Blocked => WinbackVerdict::Blocked,
                Verdict::CompanySoft(n) => WinbackVerdict::CompanySoft(n),
                Verdict::Contracted => WinbackVerdict::Contracted,
                Verdict::NewerDeal => WinbackVerdict::NewerDeal,
                Verdict::Unread => WinbackVerdict::Unread,
            };
            (d.id.clone(), v)
        })
        .collect())
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Blocked,
    CompanySoft(Vec<String>),
    Contracted,
    NewerDeal,
    Unread,
    Show(Vec<String>),
}

/// 同じ会社のほかの取引。`None` は確かめられなかった
struct Others<'a> {
    deals: Option<Vec<&'a HubSpotRecord>>,
    no_company: bool,
    cut: bool,
    /// 取引の多い会社 (契約中・新しい取引だけを理由に外さない。D147)
    many: bool,
}

/// 架電禁止だけを見る。その取引か同じ会社のほかの取引に付いていれば `Blocked` (同じ会社のほかの取引の
/// 本部一括・リスト被りだけなら `CompanySoft`)。`hq` が真なら、本社一括のステージにいる取引も、本部一括と同じに
/// 名前を書いて添える (架電一覧。D278)
fn judge_no_call(
    deal: &HubSpotRecord,
    others: &Others<'_>,
    no_call: &[NoCallStage],
    hq: bool,
) -> Verdict {
    if blocked_reason(&deal.properties, no_call).is_some() {
        return Verdict::Blocked;
    }
    let Some(rows) = &others.deals else {
        return Verdict::Unread;
    };
    let mut soft: BTreeSet<&str> = BTreeSet::new();
    for r in rows {
        if hq && nz(r, "dealstage").is_some_and(|s| HQ_STAGES.contains(&s.as_str())) {
            soft.insert("本社一括");
        }
        if blocked_reason(&r.properties, no_call).is_none() {
            continue;
        }
        match soft_block_reason(&r.properties, no_call) {
            Some(reason) => soft.insert(reason),
            None => return Verdict::Blocked,
        };
    }
    let mut notices = Vec::new();
    if rows.iter().any(|r| is_suspect(r)) {
        notices.push(
            "同じ会社に、担当者ブロックの疑いの取引があります。かける前に確かめてください".into(),
        );
    }
    if others.no_company {
        notices.push(
            if hq {
                "会社では確かめられていない（取引に会社が付いていません）"
            } else {
                "取引に会社が付いていないので、同じ会社の取引が架電禁止でないかは確かめていません"
            }
            .into(),
        );
    }
    if others.cut {
        notices.push(format!(
            "同じ会社の取引が多すぎて {MAX_OTHER_DEALS} 件までしか確かめていません"
        ));
    }
    if !soft.is_empty() {
        let names: String = soft.iter().map(|x| format!("「{x}」")).collect();
        notices.insert(
            0,
            format!("同じ会社の別の取引が{names}です。かける前に確かめる"),
        );
        return Verdict::CompanySoft(notices);
    }
    Verdict::Show(notices)
}

/// 本社でまとめて話しているステージ (アポ前の本社一括管理・リクロジエージェントの本社一括 2 つ・BPO の管理の本社一括)
const HQ_STAGES: &[&str] = &["973220404", "4766373578", "1025346953", "1095544634"];

/// 架電一覧のうち、会社でも確かめるステージの答え (D278)
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CompanyCheck {
    /// 出してよい。中身は行に添える文
    Show(Vec<String>),
    /// 同じ会社の別の取引に、架電禁止・ブロックの印がある
    Blocked,
    /// 同じ会社の取引を確かめられなかった (架電禁止が無いと言えないので出さない)
    Unread,
}

/// 取引ごとに、同じ会社の別の取引の架電禁止・ブロックの印を確かめる。読めなければ全部 `Unread`
pub(super) async fn check_company_no_call(
    client: &HubSpotClient,
    deals: &[&HubSpotRecord],
    no_call: &[NoCallStage],
) -> HashMap<String, CompanyCheck> {
    if deals.is_empty() {
        return HashMap::new();
    }
    let ids: Vec<String> = deals.iter().map(|d| d.id.clone()).collect();
    let company_deals = match read_company_deals(client, &ids).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(
                error_kind = e.error_kind(),
                "call queue: company check unavailable"
            );
            return ids
                .into_iter()
                .map(|id| (id, CompanyCheck::Unread))
                .collect();
        }
    };
    deals
        .iter()
        .map(|d| {
            let others = company_deals.others(&d.id);
            let check = match judge_no_call(d, &others, no_call, true) {
                Verdict::Show(n) | Verdict::CompanySoft(n) => CompanyCheck::Show(n),
                Verdict::Unread => CompanyCheck::Unread,
                _ => CompanyCheck::Blocked,
            };
            (d.id.clone(), check)
        })
        .collect()
}

/// 1 件を出すか。`entered` は解約済に入った時刻 (ミリ秒)
fn judge(
    deal: &HubSpotRecord,
    entered: Option<i64>,
    others: &Others<'_>,
    no_call: &[NoCallStage],
    soft: bool,
) -> Verdict {
    let (cautions, is_soft) = match judge_no_call(deal, others, no_call, false) {
        Verdict::Show(n) => (n, false),
        Verdict::CompanySoft(n) if soft => (n, true),
        // 再契約の先では、本部一括・リスト被りの会社も外す
        Verdict::CompanySoft(_) => return Verdict::Blocked,
        v => return v,
    };
    let rows = others.deals.as_deref().unwrap_or(&[]);
    let mut notices = Vec::new();
    if others.many {
        // 取引の多い会社では、契約中・新しい取引の見分けを使わず、注意を添えて出す (D147)
        notices.push(MANY_COMPANY_DEALS_NOTE.to_string());
    } else {
        if rows.iter().any(|r| is_contracted(r)) {
            return Verdict::Contracted;
        }
        let created = |r: &HubSpotRecord| {
            nz(r, "createdate")
                .and_then(|v| parse_hubspot_time(&v))
                .map(|t| t.timestamp_millis())
        };
        if let Some(at) = entered {
            if rows.iter().any(|r| created(r).is_some_and(|t| t > at)) {
                return Verdict::NewerDeal;
            }
        }
    }
    notices.extend(cautions);
    if is_soft {
        return Verdict::CompanySoft(notices);
    }
    Verdict::Show(notices)
}

/// 取引ごとの、同じ会社のほかの取引の ID (会社ごとに [`MAX_OTHER_DEALS`] 件まで。取引の多い会社は全部)
#[derive(Default)]
struct CompanyDeals {
    ids: HashMap<String, Vec<String>>,
    no_company: HashSet<String>,
    cut: HashSet<String>,
    many: HashSet<String>,
    /// 取引の多い会社で、[`MAX_MANY_COMPANY_DEALS`] を超えて全部は確かめられない取引
    over: HashSet<String>,
    records: HashMap<String, HubSpotRecord>,
}

async fn read_company_deals(
    client: &HubSpotClient,
    deals: &[String],
) -> Result<CompanyDeals, HubSpotError> {
    let companies = client
        .batch_association_ids_complete("deals", "companies", deals)
        .await?;
    let mut all: Vec<String> = companies.values().flatten().cloned().collect();
    all.sort();
    all.dedup();
    let of_company = if all.is_empty() {
        HashMap::new()
    } else {
        client
            .batch_association_ids_complete("companies", "deals", &all)
            .await?
    };
    let mut out = CompanyDeals::default();
    for id in deals {
        let cs = companies.get(id).map(Vec::as_slice).unwrap_or(&[]);
        if cs.is_empty() {
            out.no_company.insert(id.clone());
        }
        let mut ids: Vec<String> = Vec::new();
        for c in cs {
            let mut ds = of_company.get(c).cloned().unwrap_or_default();
            let many = ds.len() >= MANY_COMPANY_DEALS;
            if many {
                out.many.insert(id.clone());
            }
            ds.retain(|d| d != id);
            if many {
                // 取引の多い会社は「契約中」で外さないので、架電禁止・ブロックを全部確かめる (D147)。
                // 上限を超える会社は全部は確かめられないので出さない (「確かめられなかった」に数える)
                if ds.len() > MAX_MANY_COMPANY_DEALS {
                    out.over.insert(id.clone());
                    ds.clear();
                }
            } else if ds.len() > MAX_OTHER_DEALS {
                out.cut.insert(id.clone());
                ds.truncate(MAX_OTHER_DEALS);
            }
            ids.extend(ds);
        }
        out.ids.insert(id.clone(), ids);
    }
    let mut want: Vec<String> = out.ids.values().flatten().cloned().collect();
    want.sort();
    want.dedup();
    if !want.is_empty() {
        let mut props = OTHER_PROPS.to_vec();
        props.push("createdate");
        for r in client.batch_read("deals", &want, &props).await? {
            out.records.insert(r.id.clone(), r);
        }
    }
    Ok(out)
}

impl CompanyDeals {
    fn others(&self, deal: &str) -> Others<'_> {
        Others {
            // 返らなかった取引に架電禁止のものがあるかもしれないので、1 件でも欠けたら「確かめられない」
            deals: if self.over.contains(deal) {
                None
            } else {
                self.ids
                    .get(deal)
                    .and_then(|ids| ids.iter().map(|id| self.records.get(id)).collect())
            },
            no_company: self.no_company.contains(deal),
            cut: self.cut.contains(deal),
            many: self.many.contains(deal),
        }
    }
}

/// 取引の会社 (一覧に出す 1 社)
fn pick_company<'a>(rel: &'a Related, deal: &str) -> Option<&'a HubSpotRecord> {
    let r = pick(rel.company_refs.get(deal)?, &["主", "Primary"])?;
    rel.companies.get(&r.id)
}

async fn read_page(
    client: &HubSpotClient,
    queue: &CallQueueState,
    cfg: &FlowConfig,
    after: u32,
    mark: WinbackMark,
    now: DateTime<Utc>,
) -> Result<WinbackListResponse, Response> {
    let fail = |e: HubSpotError| -> Response {
        tracing::warn!(error_kind = e.error_kind(), "winback list read failed");
        hubspot_error_response(&e)
    };
    let defs = queue.pipeline_defs(client).await.map_err(fail)?;
    let Some(target) = target_of(cfg, &defs) else {
        return Err(error_json(
            StatusCode::SERVICE_UNAVAILABLE,
            "pipeline_unavailable",
        ));
    };
    let v = client
        .search("deals", body(&target, jst_today_ms(now), after))
        .await
        .map_err(fail)?;
    let page = parse_search(&v).map_err(fail)?;
    let deals: Vec<HubSpotRecord> = page
        .deals
        .into_iter()
        .filter(|d| !d.archived && nz(d, "dealstage").is_some_and(|s| target.stages.contains(&s)))
        .collect();

    let mut excluded = WinbackSummary {
        days: target.days as u32,
        ..WinbackSummary::default()
    };
    let mut partial = CallQueuePartial::default();
    let mut items = Vec::new();
    if !deals.is_empty() {
        let ids: Vec<String> = deals.iter().map(|d| d.id.clone()).collect();
        let (rel, company_deals) = tokio::join!(
            load_related(client, &ids, &mut partial.failed),
            read_company_deals(client, &ids)
        );
        let company_deals = company_deals.map_err(fail)?;
        let labels = stage_label_map(&defs);
        let portal = hubspot_portal_id();
        for d in &deals {
            let entered = nz(d, "dealstage")
                .and_then(|s| nz(d, &entered_prop(&s)))
                .and_then(|v| parse_hubspot_time(&v));
            // 会社を読めなかった取引は、電話していない分として出す
            let called = pick_company(&rel, &d.id)
                .and_then(|c| nz(c, LAST_CALL_PROP))
                .and_then(|v| parse_hubspot_time(&v))
                .filter(|t| entered.is_some_and(|e| *t > e));
            if mark == WinbackMark::Called && called.is_none() {
                continue;
            }
            let notices = match judge(
                d,
                entered.map(|t| t.timestamp_millis()),
                &company_deals.others(&d.id),
                &cfg.no_call_stages,
                false,
            ) {
                Verdict::Show(n) => n,
                Verdict::Blocked | Verdict::CompanySoft(_) => {
                    excluded.blocked += 1;
                    continue;
                }
                Verdict::Contracted => {
                    excluded.contracted += 1;
                    continue;
                }
                Verdict::NewerDeal => {
                    excluded.newer_deal += 1;
                    continue;
                }
                Verdict::Unread => {
                    excluded.unread += 1;
                    continue;
                }
            };
            let Some(mut item) = build_item_for_scope(
                d,
                &rel,
                &labels,
                &portal,
                &mut excluded.no_phone,
                false,
                &[REASON_PROP.to_string()],
            ) else {
                continue;
            };
            if mark != WinbackMark::Called && called.is_some() {
                excluded.called += 1;
                continue;
            }
            item.winback = Some(CallQueueWinback {
                called_on: called.map(|t| t.format("%Y-%m-%d").to_string()),
                churned_on: entered.map(|t| t.format("%Y-%m-%d").to_string()),
                notices,
            });
            items.push(item);
        }
        partial.missing_contacts = items.iter().filter(|i| i.contact.is_none()).count() as u32;
        partial.missing_companies = items.iter().filter(|i| i.company.is_none()).count() as u32;
    }
    let more = page
        .next_after
        .filter(|n| n + u64::from(PAGE) <= SEARCH_WINDOW)
        .and_then(|n| u32::try_from(n).ok());
    let mark = match mark {
        WinbackMark::Fresh if excluded.called > 0 => WinbackMark::Held,
        m => m,
    };
    let next = match (more, mark) {
        (Some(n), m) => Some((n, m)),
        // 電話していない分を出し終えたら、先頭に戻って下に回した分を出す
        (None, WinbackMark::Held) => Some((0, WinbackMark::Called)),
        (None, _) => None,
    };
    if mark == WinbackMark::Called {
        // 外した件数は 1 回目に数えてある
        excluded = WinbackSummary {
            days: excluded.days,
            ..WinbackSummary::default()
        };
    }
    Ok(WinbackListResponse {
        items,
        next_after: next.map(|(n, _)| n),
        next_mark: next.map(|(_, m)| m),
        partial: CallQueuePartial {
            winback: Some(excluded),
            ..partial
        },
        generated_at: now.to_rfc3339_opts(SecondsFormat::Secs, true),
    })
}

/// `after` (0 から)・`mark`・`fresh=1` だけを受ける
fn parse_query(raw: &str) -> Result<(u32, WinbackMark, bool), &'static str> {
    let url = reqwest::Url::parse(&format!("http://x/?{raw}")).map_err(|_| "query")?;
    let (mut after, mut mark, mut fresh) = (0, WinbackMark::Fresh, false);
    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "after" => {
                after = v
                    .parse()
                    .ok()
                    .filter(|n: &u32| u64::from(*n) + u64::from(PAGE) <= SEARCH_WINDOW)
                    .ok_or("after")?;
            }
            "mark" => {
                mark = match v.as_ref() {
                    "fresh" => WinbackMark::Fresh,
                    "held" => WinbackMark::Held,
                    "called" => WinbackMark::Called,
                    _ => return Err("mark"),
                }
            }
            "fresh" if v == "1" => fresh = true,
            _ => return Err("query"),
        }
    }
    Ok((after, mark, fresh))
}

pub(in crate::crm) async fn get_winback_list(
    session: Session,
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<CrmCtx>>,
    RawQuery(raw): RawQuery,
) -> Response {
    let principal =
        match rbac::authorize(&session, &state, &ctx.access, Some(RecordType::Deal)).await {
            Ok(p) => p,
            Err(denied) => return denied.into_response(),
        };
    if !rbac::resolve_role(&principal).is_admin()
        && crate::auth::consulting_testers::require(&session, &state)
            .await
            .is_err()
    {
        return error_json(StatusCode::FORBIDDEN, "winback_not_allowed");
    }
    let (after, mark, fresh) = match parse_query(raw.as_deref().unwrap_or("")) {
        Ok(v) => v,
        Err(name) => return bad_param(name),
    };
    let Some(client) = state.crm_hubspot() else {
        return error_json(StatusCode::SERVICE_UNAVAILABLE, "not_configured");
    };
    let now = ctx.queue.now();
    let key = (jst_today_ms(now), after, mark);
    if !fresh {
        if let Some(page) = ctx.queue.winback.get(&key) {
            cache_hit("call_queue_winback");
            return Json(page.as_ref().clone()).into_response();
        }
    }
    cache_miss("call_queue_winback");
    let _slot = match super::super::routes::acquire_queue_slot(&ctx, &client).await {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let run = async {
        let settings = FlowState::global().settings(state.audit.as_ref()).await;
        let cfg = FlowState::effective(&settings);
        read_page(&client, &ctx.queue, &cfg, after, mark, now).await
    };
    match tokio::time::timeout(CRM_REQUEST_DEADLINE, run).await {
        Err(_) => timeout_response(),
        Ok(Err(resp)) => resp,
        Ok(Ok(page)) => {
            // 欠けのあるページは覚えない (次の要求で読み直す)
            let unread = page.partial.winback.as_ref().map_or(0, |w| w.unread);
            if page.partial.failed.is_empty() && unread == 0 {
                ctx.queue.winback.insert(key, Arc::new(page.clone()));
            }
            Json(page).into_response()
        }
    }
}
