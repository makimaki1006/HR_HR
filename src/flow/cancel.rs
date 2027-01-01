//! 契約のキャンセルの流れ (D286)。CS が案件の画面に入れた「キャンセルの相談」から、次の人の行を順に作る。
//!
//! | 決まり | 出る | 消える |
//! |---|---|---|
//! | J26・J26b 承認 (CS マネージャー、返金があれば事業部長も) | 相談が入った | 承認か見送りが入った |
//! | J26c 解除合意書を送る | 要る承認が全部そろった | 送った日が入った |
//! | J26d 合意書の返事を確かめる | 送って 5 営業日 (先に満了するなら満了日) | 返った日が入った |
//! | J26e 計上にキャンセルの取引を作る | 返った日が入った | 計上にキャンセルの取引ができた |
//! | J26f 返金する | 返金ありで、キャンセル計上済になった | 債権が「返金済」になったか、返金・相殺を入れた |
//! | J26g 納品管理を閉じる | キャンセル計上済なのに納品管理が続いている | 解約済などへ移した。続きの契約が計上にあれば出さない |
//!
//! - HubSpot には書かない。始まりと承認は [`records`]、計上・債権・納品管理は HubSpot を読む (Search は使わない)
//! - 合意書を出さないときは、業務管理部が理由を入れれば J26c・J26d を飛ばして J26e へ進む (D290)
//! - 相談が入っている間は、`hold_on_cancel` の決まりの行を止める。見送り・取り消し・契約し直しで戻る
//! - 止めている間に契約の満了が来ても黙って過ぎないよう、満了の 10 営業日前から、出ている行に満了の日を添える (D291)
//! - 相談の無いまま計上にキャンセルが出たものは、今までどおり J15b で気づける

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, FixedOffset, NaiveDate};

use super::detect::{
    current_stage_entered, midnight, parse_hubspot_time, BusinessCalendar, CompanyDeal, FlowRecord,
};
use super::read::{DealCompanies, ReadStats};
use super::records::{
    self, CancelApproval, CancelDecision, CancelRefunded, CancelRequest, FlowRecordValue,
};
use super::rules::{
    Pipelines, RecordSource, CONTRACT_END, CONTRACT_START, CONTRACT_TYPE, CURRENT_STAGE_ENTERED,
};
use crate::handlers::job_copy_live::ENDED_STAGES;
use crate::hubspot::{HubSpotClient, HubSpotError};

/// 納品管理 (リクロジ・請負契約)
const DELIVERY: [&str; 2] = ["21596025", "743961896"];
/// 「満了済オプション（一次対応・追加）」。オプションの契約の終わり
const ENDED_OPTION: &str = "1281526627";
/// 計上のパイプライン
const BOOKING: &str = super::order::source::PIPELINE;
/// 「キャンセル計上済」と、その前の「キャンセル発生」
const BOOKED: &str = "53282380";
const CANCEL_STAGES: [&str; 2] = [BOOKED, "53292313"];
/// 計上のキャンセルの取引を読む決まり
pub(super) const BOOKED_RULE: &str = "J15b";
/// 続きの契約の種別
const RENEWED: [&str; 2] = ["継続契約", "再契約"];
/// 前の契約の満了からこの日数までに始まる契約は続きとみなす (D228)
const GAP_DAYS: i64 = 30;
/// 合意書を送ってから返事を確かめるまでの営業日 (仮)
const REPLY_AFTER: u32 = 5;
/// 満了の何営業日前から、行に満了の日を添えるか (止めている J24b が出る日と同じ)
const END_NEAR: u32 = 10;
/// 合意書に返金日が無いときの返金の期限 (計上からの日数。仮)
const REFUND_DAYS: i64 = 30;
/// 返金の期限を記録に入れる所 (決まりの表の `due.property`)
const REFUND_DUE_ON: &str = "cancel_refund_due_on";
/// 下書きで、相談の承認を計上の取引に写した印 (`sub_id`)
pub(super) const FROM_REQUEST: &str = "from_request";

/// キャンセルの相談を入れてよい取引か
pub(super) fn is_delivery(pipeline: &str) -> bool {
    DELIVERY.contains(&pipeline)
}

/// 相談 1 件の進み具合。前の相談・直す前の相談に付いた承認と日付は、無いものとして読む
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Log {
    pub request: CancelRequest,
    requested_at: DateTime<FixedOffset>,
    manager: bool,
    head: bool,
    pub declined: bool,
    /// 要る承認が全部そろった日時 (承認の記録の遅い方)
    pub approved_at: Option<DateTime<FixedOffset>>,
    sent: Option<NaiveDate>,
    returned: Option<NaiveDate>,
    /// 業務管理部が「合意書は出さない」と入れた日 (D290)
    skipped: Option<NaiveDate>,
    refund_due: Option<NaiveDate>,
    refunded: bool,
}

impl Log {
    /// 1 つの取引の記録から読む。相談が無い・読めなければ None
    pub(super) fn of(own: &[FlowRecordValue]) -> Option<Self> {
        let find = |kind: &str| {
            let r = own.iter().find(|r| r.kind == kind && !r.value.is_empty())?;
            Some((r.value.as_str(), parse_hubspot_time(&r.at)?))
        };
        let (value, requested_at) = find(records::CANCEL_REQUEST)?;
        let request = CancelRequest::parse(value)?;
        // 返金の有無と額・申し出の日が同じ相談への答えだけ。見送りは、後で相談を直したら出し直しとみなす
        let decision = |kind: &str| {
            let (v, at) = find(kind)?;
            let d = CancelDecision::parse(v)?;
            (d.answers(&request) && (d.approved() || at >= requested_at)).then_some((d, at))
        };
        let manager = decision(records::CANCEL_OK_MANAGER);
        let head = decision(records::CANCEL_OK_HEAD).filter(|_| request.refund);
        let answers = [&manager, &head];
        let declined = answers
            .iter()
            .any(|a| matches!(a, Some((d, _)) if !d.approved()));
        let all = manager.is_some() && (head.is_some() || !request.refund) && !declined;
        let approved_at = (answers
            .iter()
            .filter_map(|a| a.as_ref().map(|(_, at)| *at))
            .max())
        .filter(|_| all);
        // 承認より前の日付の記録は、承認をやり直す前のもの
        let after = |kind: &str| find(kind).filter(|(_, at)| approved_at.is_some_and(|a| *at >= a));
        let day = |kind: &str| after(kind)?.0.parse::<NaiveDate>().ok();
        let sent = day(records::CANCEL_DOC_SENT);
        Some(Self {
            sent,
            returned: day(records::CANCEL_DOC_RETURNED).filter(|d| sent.is_none_or(|s| *d >= s)),
            skipped: after(records::CANCEL_DOC_SKIPPED).map(|(_, at)| at.date_naive()),
            refund_due: day(records::CANCEL_REFUND_DUE),
            refunded: after(records::CANCEL_REFUNDED)
                .is_some_and(|(v, _)| CancelRefunded::parse(v).is_some()),
            manager: manager.is_some(),
            head: head.is_some(),
            declined,
            approved_at,
            requested_at,
            request,
        })
    }
}

/// 今の相談にはもう効かない記録か。画面では「記録なし」と同じに扱い、同じ値でも入れ直せるようにする
pub(super) fn is_stale(own: &[FlowRecordValue], r: &FlowRecordValue) -> bool {
    let log = Log::of(own);
    let used = |f: fn(&Log) -> bool| log.as_ref().is_some_and(f);
    match r.kind.as_str() {
        records::CANCEL_OK_MANAGER => !used(|l| l.manager),
        records::CANCEL_OK_HEAD => !used(|l| l.head),
        records::CANCEL_DOC_SENT => !used(|l| l.sent.is_some()),
        records::CANCEL_DOC_RETURNED => !used(|l| l.returned.is_some()),
        records::CANCEL_DOC_SKIPPED => !used(|l| l.skipped.is_some()),
        records::CANCEL_REFUND_DUE => !used(|l| l.refund_due.is_some()),
        records::CANCEL_REFUNDED => !used(|l| l.refunded),
        _ => false,
    }
}

/// 記録を入れる前の確かめ (人に見せる文を返す)。取り消し (空の値) は見ない
pub(super) fn refuse(own: &[FlowRecordValue], kind: &str, value: &str) -> Option<&'static str> {
    if value.is_empty() || !records::is_cancel_kind(kind) || kind == records::CANCEL_REQUEST {
        return None;
    }
    let Some(log) = Log::of(own) else {
        return Some("この案件にキャンセルの相談がありません。何も変わっていません");
    };
    if [records::CANCEL_OK_MANAGER, records::CANCEL_OK_HEAD].contains(&kind) {
        return (!CancelDecision::parse(value).is_some_and(|d| d.answers(&log.request))).then_some(
            "見ていた後で、相談の内容が直されています。開き直して、今の内容を確かめてから決めてください。何も変わっていません",
        );
    }
    (log.approved_at.is_none())
        .then_some("キャンセルの承認がそろっていません。何も変わっていません")
}

/// 相談のある契約と、計上・債権のつながり
#[derive(Debug, Clone, Default, PartialEq)]
struct Link {
    /// この契約のキャンセルの計上の取引
    ids: Vec<String>,
    /// その全部が「キャンセル計上済」になった日時
    booked: Option<DateTime<FixedOffset>>,
    /// キャンセルしたのは次の期間の分だけ (今の契約は満了まで続くので、満了日。閉じるのはその日から)
    runs_until: Option<NaiveDate>,
    /// キャンセルの後に、続きの契約が計上されている
    continued: bool,
    /// 続きとは言い切れないが、キャンセルの後に同じ会社の計上がある
    other_new: bool,
    /// 債権が「返金済」になった
    refunded: bool,
}

fn day_of(r: &FlowRecord, p: &str) -> Option<NaiveDate> {
    Some(parse_hubspot_time(r.prop(p)?)?.date_naive())
}

/// 契約の期間 (続きの契約が始まりうる日まで)。満了日が無ければ開始日だけ
fn covers(start: Option<NaiveDate>, end: Option<NaiveDate>, d: NaiveDate) -> bool {
    start.is_some_and(|s| {
        let last = end.map_or(s, |e| e + Duration::days(GAP_DAYS));
        (s..=last.max(s)).contains(&d)
    })
}

/// 計上のキャンセルの取引か。作ったばかりで 1 次チェックにいる間は、名前で見分ける
fn is_cancel(d: &CompanyDeal) -> bool {
    d.pipeline == BOOKING
        && (CANCEL_STAGES.contains(&d.stage.as_str()) || d.title.contains("キャンセル"))
}

/// 契約と、同じ会社の取引 (`deals`) を照らす。
///
/// キャンセルの計上は、契約を月ごとに分けて 2 件作ることも、途中の月から始まることも、まだ納品管理に無い
/// 次の契約の分のこともある。契約開始日が同じものだけでなく、この契約の期間 (と直後) に始まるものを見る
fn link(deal: &FlowRecord, log: &Log, deals: &[CompanyDeal], refunded: Option<&str>) -> Link {
    let (start, end) = (day_of(deal, CONTRACT_START), day_of(deal, CONTRACT_END));
    let here = |d: &CompanyDeal| d.contract_start.is_some_and(|s| covers(start, end, s));
    let asked: Option<NaiveDate> = log.request.asked_on.parse().ok();
    let asked = asked.map_or(0, |d| midnight(d).timestamp_millis());
    // 同じ日に始まる別の契約が先にあれば、そちらのキャンセル
    let others = |d: &CompanyDeal| {
        d.contract_start != start
            && deals.iter().any(|o| {
                is_delivery(&o.pipeline)
                    && o.contract_start == d.contract_start
                    && o.created_ms < d.created_ms
            })
    };
    // キャンセルになった時刻: 取引を作った日。元の計上をそのままキャンセルへ移したものは、移した日
    let since = |d: &CompanyDeal| match d.stage_entered {
        Some(t) if d.created_ms < asked && CANCEL_STAGES.contains(&d.stage.as_str()) => {
            t.timestamp_millis()
        }
        _ => d.created_ms,
    };
    let mine: Vec<&CompanyDeal> = (deals.iter())
        .filter(|d| is_cancel(d) && here(d) && since(d) >= asked && !others(d))
        .collect();
    let last = mine.iter().map(|d| since(d)).max();
    let newer: Vec<&CompanyDeal> = (deals.iter())
        .filter(|d| d.pipeline == BOOKING && !is_cancel(d) && here(d))
        .filter(|d| last.is_some_and(|l| d.created_ms > l))
        .collect();
    // 同じ会社の別の契約 (ほかの拠点など) の続きを、この契約の続きと取り違えない
    let rival = |n: &CompanyDeal| {
        deals.iter().any(|o| {
            let next = match (o.contract_end, n.contract_start) {
                (Some(e), Some(s)) => e < s && s <= e + Duration::days(GAP_DAYS),
                _ => false,
            };
            let same =
                o.contract_start == n.contract_start && last.is_some_and(|l| o.created_ms < l);
            is_delivery(&o.pipeline) && o.contract_start != start && (next || same)
        })
    };
    let continued = newer.iter().any(|d| {
        mine.iter().any(|c| c.contract_start == d.contract_start)
            || RENEWED.contains(&d.contract_type.as_str()) && !rival(d)
    });
    let all_booked = !mine.is_empty() && mine.iter().all(|d| d.stage == BOOKED);
    Link {
        booked: (mine.iter().filter_map(|d| d.stage_entered).max()).filter(|_| all_booked),
        runs_until: end.filter(|e| mine.iter().all(|d| d.contract_start > Some(*e))),
        ids: mine.iter().map(|d| d.id.clone()).collect(),
        continued,
        other_new: !continued && !newer.is_empty(),
        refunded: deals.iter().any(|d| {
            Some(d.stage.as_str()) == refunded
                && d.contract_start.is_none_or(|s| covers(start, end, s))
                && (d.stage_entered).is_some_and(|t| t.timestamp_millis() >= asked)
        }),
    }
}

/// 周回に渡す結果
#[derive(Debug, Default)]
pub(super) struct Cancel {
    pub rows: HashMap<RecordSource, Vec<FlowRecord>>,
    /// 行を止める取引
    pub hold: HashSet<String>,
    /// 計上のキャンセルの取引 → 相談で入った承認
    pub approved: HashMap<String, FlowRecordValue>,
    /// 計上のキャンセルの取引 → J15b の題に添える文
    pub notes: HashMap<String, &'static str>,
    /// 計上のキャンセルの取引 → 元の契約の満了が近い・過ぎたこと (計上の行の題に添える)
    pub ends: HashMap<String, String>,
    pub problems: Vec<String>,
}

/// 相談の記録がある取引
pub(super) fn deal_ids(own: &[FlowRecordValue]) -> Vec<String> {
    let mut ids: Vec<String> = (own.iter())
        .filter(|r| r.kind == records::CANCEL_REQUEST && !r.value.is_empty())
        .map(|r| r.deal_id.clone())
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// 相談のある取引の今の値 (Search は使わない)
pub(super) async fn read_deals(
    client: &HubSpotClient,
    ids: &[String],
    stats: &mut ReadStats,
) -> Result<HashMap<String, FlowRecord>, HubSpotError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    stats.other_calls += ids.len().div_ceil(100) as u32;
    let props = [
        "dealname",
        "pipeline",
        "dealstage",
        "hubspot_owner_id",
        "consultant",
        CONTRACT_START,
        CONTRACT_END,
        CURRENT_STAGE_ENTERED,
    ];
    let found = client.batch_read("deals", ids, &props).await?;
    Ok((found.into_iter())
        .map(|d| {
            let get = |k: &str| d.properties.get(k).cloned().flatten().unwrap_or_default();
            let r = FlowRecord {
                id: d.id.clone(),
                title: get("dealname"),
                pipeline: get("pipeline"),
                stage: get("dealstage"),
                props: (props.iter())
                    .map(|p| (p.to_string(), get(p)))
                    .filter(|(_, v)| !v.is_empty())
                    .collect(),
                ..Default::default()
            };
            (d.id, r)
        })
        .collect())
}

/// 債権管理の「返金済」のステージ
pub(super) fn refunded_stage(p: &Pipelines) -> Option<String> {
    let d = (p.deals.iter()).find(|d| d.id == super::receivables::PIPELINE)?;
    super::order::source::stage_id(&d.stages, "返金済")
}

/// J15b が読んだ取引のうち、会社を確かめるもの。動かし始める日より前に計上が済んだ分は行にならない
pub(super) fn still_open(r: &FlowRecord, go_live: Option<NaiveDate>) -> bool {
    r.stage != BOOKED
        || current_stage_entered(r).is_some_and(|t| go_live.is_none_or(|g| t.date_naive() >= g))
}

/// 計上の行 (J15・J15c・J15b) に、元の契約の満了の日を添える (D291)
pub(super) fn add_ends(rows: &mut [FlowRecord], c: &Cancel) {
    for r in rows {
        if let Some(n) = c.ends.get(&r.id) {
            r.title = format!("{}{n}", r.title.trim());
        }
    }
}

/// J15b の行に、相談で入った承認と、添える文を入れる
pub(super) fn annotate(rows: &mut [FlowRecord], c: &Cancel) {
    for r in rows {
        if let Some(v) = c.approved.get(&r.id) {
            let key = format!("{}{}", records::PREFIX, v.kind);
            r.props.entry(key).or_insert_with(|| v.value.clone());
        }
        if let Some(n) = c.notes.get(&r.id) {
            r.title = format!("{}{n}", r.title.trim());
        }
    }
}

/// 計上のキャンセルの取引 (J15b が読んだ記録) を、同じ会社の取引と同じ形にする。
/// 取引の多い会社は全部を読まないので、キャンセルの分だけを会社の番号で照らす
fn as_company_deal(r: &FlowRecord) -> CompanyDeal {
    let created = r.prop("createdate").and_then(parse_hubspot_time);
    CompanyDeal {
        id: r.id.clone(),
        pipeline: r.pipeline.clone(),
        stage: r.stage.clone(),
        title: r.title.clone(),
        created_ms: created.map_or(0, |t| t.timestamp_millis()),
        contract_start: day_of(r, CONTRACT_START),
        contract_end: day_of(r, CONTRACT_END),
        contract_type: r.prop(CONTRACT_TYPE).unwrap_or_default().to_string(),
        stage_entered: current_stage_entered(r),
    }
}

/// 相談ごとに、今出す行を決める。`companies` は同じ会社の取引 (確かめられていなければ None)、
/// `booked` は J15b が読んだ計上のキャンセルの取引
pub(super) fn judge<'a>(
    own: &[FlowRecordValue],
    deals: &HashMap<String, FlowRecord>,
    companies: impl Fn(&str) -> Option<&'a DealCompanies>,
    booked: &[FlowRecord],
    refunded: Option<&str>,
    cal: &BusinessCalendar,
    today: NaiveDate,
) -> Cancel {
    let mut out = Cancel::default();
    let (mut unread, mut unverified) = (0usize, 0usize);
    let mut waiting: HashSet<String> = HashSet::new();
    for id in deal_ids(own) {
        let mine: Vec<FlowRecordValue> = own.iter().filter(|r| r.deal_id == id).cloned().collect();
        let (Some(log), Some(deal)) = (Log::of(&mine), deals.get(&id)) else {
            // 読めない相談を黙って落とさない。行も止めたままにする
            out.hold.insert(id);
            unread += 1;
            continue;
        };
        if log.declined {
            continue;
        }
        let near = companies(&id);
        let found = near.and_then(|c| match (&c.deals, c.many) {
            (Some(d), _) => Some(link(deal, &log, d, refunded)),
            (None, true) => {
                let shared: Vec<CompanyDeal> = (booked.iter())
                    .filter(|b| {
                        companies(&b.id)
                            .is_some_and(|o| o.companies.iter().any(|x| c.companies.contains(x)))
                    })
                    .map(as_company_deal)
                    .collect();
                Some(link(deal, &log, &shared, refunded))
            }
            (None, false) => None,
        });
        // 会社の付いていない取引は、確かめ直しても分からない
        let no_company = near.is_some_and(|c| c.companies.is_empty());
        let l = found.clone().unwrap_or_default();
        if !l.continued {
            out.hold.insert(id.clone());
        }
        let closed = ENDED_STAGES.contains(&deal.stage.as_str()) || deal.stage == ENDED_OPTION;
        let end = day_of(deal, CONTRACT_END).filter(|_| !closed && !l.continued);
        let ends = match end {
            Some(e) if today > e => format!("・契約の満了日 {} を過ぎています", e.format("%m/%d")),
            Some(e) if today >= cal.sub(e, END_NEAR) => {
                format!("・契約の満了日 {}", e.format("%m/%d"))
            }
            _ => String::new(),
        };
        if !ends.is_empty() {
            let note = format!("（{}）", ends.trim_start_matches('・'));
            (out.ends).extend(l.ids.iter().map(|c| (c.clone(), note.clone())));
        }
        let mut add = |source: RecordSource, start: DateTime<FixedOffset>, note: &str| {
            let mut r = deal.clone();
            let money = if log.request.refund {
                "返金あり"
            } else {
                "返金なし"
            };
            r.title = format!("{}（{money}{ends}{note}）", r.title.trim());
            (r.props).insert(source.start_property().into(), start.to_rfc3339());
            let due = log
                .refund_due
                .unwrap_or(start.date_naive() + Duration::days(REFUND_DAYS));
            r.props.insert(REFUND_DUE_ON.into(), due.to_string());
            out.rows.entry(source).or_default().push(r);
        };
        let Some(approved_at) = log.approved_at else {
            if !log.manager {
                add(RecordSource::CancelManager, log.requested_at, "");
            }
            if log.request.refund && !log.head {
                add(RecordSource::CancelHead, log.requested_at, "");
            }
            waiting.extend(l.ids);
            continue;
        };
        match (log.returned.or(log.skipped), log.sent) {
            (None, None) => add(RecordSource::CancelDoc, approved_at, ""),
            (None, Some(sent)) => {
                let on = cal.add(sent, REPLY_AFTER);
                let on = midnight(end.filter(|e| *e >= sent).map_or(on, |e| e.min(on)));
                let note = format!("・合意書を送った日 {}", sent.format("%m/%d"));
                add(RecordSource::CancelReply, on, &note);
            }
            (Some(on), _) if l.ids.is_empty() => {
                if no_company || day_of(deal, CONTRACT_START).is_none() {
                    let note = "。この案件に会社か契約開始日が無いので、作っても見分けられません。先に直す";
                    add(RecordSource::CancelBook, midnight(on), note);
                } else if found.is_some() {
                    add(RecordSource::CancelBook, midnight(on), "");
                } else {
                    unverified += 1;
                }
            }
            _ => {}
        }
        // 計上が承認より先にあっても、行は承認から始まる
        if let Some(at) = l.booked.map(|t| t.max(approved_at)) {
            if log.request.refund && !log.refunded && !l.refunded {
                add(RecordSource::CancelRefund, at, "");
            }
            if !closed && !l.continued {
                let note = if near.is_some_and(|c| c.many) {
                    "。同じ会社の取引が多いので、続きの契約が計上に無いかを先に確かめる"
                } else if l.other_new {
                    "。キャンセルの後に、同じ会社の新しい計上があります。この契約の続きでないかを先に確かめる"
                } else {
                    ""
                };
                let on = l.runs_until.map_or(at, |e| at.max(midnight(e)));
                add(RecordSource::CancelClose, on, note);
            }
        }
        for cancel in l.ids {
            let approval = CancelApproval {
                approver: if log.request.refund {
                    "CS マネージャー・事業部長"
                } else {
                    "CS マネージャー"
                }
                .into(),
                approved_on: approved_at.date_naive().to_string(),
                reason: log.request.reason.clone(),
            };
            let v = FlowRecordValue {
                deal_id: cancel.clone(),
                kind: records::CANCEL_APPROVAL.into(),
                sub_id: FROM_REQUEST.into(),
                value: serde_json::to_string(&approval).unwrap_or_default(),
                by: String::new(),
                at: approved_at.to_rfc3339(),
            };
            out.approved.insert(cancel, v);
        }
    }
    for b in booked {
        let note = if out.approved.contains_key(&b.id) {
            "（相談の承認は入っています。入れ直しは要りません）"
        } else if waiting.contains(&b.id) {
            "（キャンセルの相談の承認を待っています。承認は「キャンセルを承認するか決める」の行で入れます）"
        } else {
            match companies(&b.id) {
                Some(c) if !has_contract(b, c) => {
                    "（元の契約が見つかりません。会社の結び付きを確かめる）"
                }
                _ => continue,
            }
        };
        out.notes.insert(b.id.clone(), note);
    }
    if unread > 0 {
        out.problems.push(format!(
            "キャンセルの相談のうち {unread} 件は、相談の記録か HubSpot の取引を読めません（次の行を出していません。案件の記録を確かめてください）"
        ));
    }
    if unverified > 0 {
        out.problems.push(format!(
            "キャンセルの相談のうち {unverified} 件は、同じ会社の計上をまだ確かめられていません（次の周回で確かめます）"
        ));
    }
    out
}

/// キャンセルの計上の取引に、元の契約 (納品管理) が見つかるか。取引の多い会社は見分けないので、あるとみなす
fn has_contract(b: &FlowRecord, c: &DealCompanies) -> bool {
    if c.many || c.unverified {
        return true;
    }
    let start = day_of(b, CONTRACT_START);
    (c.deals.iter().flat_map(|d| d.iter())).any(|d| {
        is_delivery(&d.pipeline)
            && start.is_some_and(|s| covers(d.contract_start, d.contract_end, s))
    })
}

#[cfg(test)]
#[path = "cancel_tests.rs"]
mod tests;
