//! 契約のキャンセルの流れ (D286)。CS が案件の画面に入れた「キャンセルの相談」から、次の人の行を順に作る。
//!
//! | 決まり | 出る | 消える |
//! |---|---|---|
//! | J26・J26b 承認 (CS マネージャー、返金があれば事業部長も) | 相談が入った | 承認か見送りが入った |
//! | J26c 解除合意書を送る | 要る承認が全部そろった | 送った日が入った |
//! | J26d 合意書の返事を確かめる | 送って 5 営業日 (先に満了するなら満了日) | 返った日が入った |
//! | J26e 計上にキャンセルの取引を作る | 返った日が入った | 計上にキャンセルの取引ができた |
//! | J26f 返金する | 返金ありで、キャンセル計上済になった | 債権が「返金済」になったか、返金・相殺を入れた |
//! | J26g 納品管理を閉じる | キャンセル計上済なのに納品管理が続いている | 解約済などへ移したか、「閉じない」と理由を入れた。続きの契約が計上にあり、この取引で続いていれば出さない |
//!
//! - HubSpot には書かない。始まりと承認は [`records`]、計上・債権・納品管理は HubSpot を読む (Search は使わない)
//! - 「どの契約のキャンセルか」が 1 つに決まるときだけ、承認を写し、計上ができた・返金済とみなし、閉じる行を出す。
//!   決まらないときは J26e も J15b も残し、業務管理部がこの契約の分の番号を入れれば決まる
//! - 契約し直した・閉じないと決めた・閉じた相談は、そこで終わり。後のキャンセルには結び付けない
//! - 合意書を出さないときは、業務管理部が理由を入れれば J26c・J26d を飛ばして J26e へ進む (D290)
//! - 相談が入っている間は、`hold_on_cancel` の決まりの行を止める。見送り・取り消し・契約し直しで戻る。
//!   次の期間の分だけのキャンセルと決まれば、今の契約が満了するまで止めない
//! - 止めている間に契約の満了が来ても黙って過ぎないよう、満了の 10 営業日前から、出ている行に満了の日を添える (D291)
//! - 相談の無いまま計上にキャンセルが出たものは、今までどおり J15b で気づける

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, FixedOffset, NaiveDate};

use super::detect::{
    current_stage_entered, jst, midnight, parse_hubspot_time, BusinessCalendar, CompanyDeal,
    FlowRecord,
};
use super::read::{DealCompanies, ReadStats};
use super::records::{
    self, CancelApproval, CancelDecision, CancelRefunded, CancelRequest, FlowRecordValue,
};
use super::rules::{
    Pipelines, RecordSource, ResolvedRule, CONTRACT_END, CONTRACT_START, CONTRACT_TYPE,
    CURRENT_STAGE_ENTERED,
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
/// どの契約のキャンセルかが 1 つに決まらないときに添える文
const WHICH: &str = "同じ会社に別の契約があります。どの契約の分かを確かめる";
/// 入れた番号を照らせなかったときの注意
pub(super) const UNCHECKED: &str =
    "入れた計上がこの契約の分かは、いま確かめられませんでした。番号を見直してください";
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
    /// 人が「この契約の分」と入れた計上の取引
    booking: Vec<String>,
    /// 続きの契約があるので閉じない、と入れた日時
    kept: Option<DateTime<FixedOffset>>,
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
            // 出さないと入れた後で送ったら、返事を待つ
            skipped: after(records::CANCEL_DOC_SKIPPED)
                .filter(|(_, at)| after(records::CANCEL_DOC_SENT).is_none_or(|(_, s)| s <= *at))
                .map(|(_, at)| at.date_naive()),
            booking: after(records::CANCEL_BOOKING)
                .map_or(vec![], |(v, _)| v.split(',').map(String::from).collect()),
            kept: after(records::CANCEL_KEPT).map(|(_, at)| at),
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
        records::CANCEL_BOOKING => !used(|l| !l.booking.is_empty()),
        records::CANCEL_KEPT => !used(|l| l.kept.is_some()),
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

/// 計上のステージの見方 (周回が、決まりの表とパイプラインの定義から作る)
#[derive(Debug, Default)]
pub(super) struct Stages {
    /// 債権管理の「返金済」
    pub refunded: Option<String>,
    /// 計上の行 (J15・J15b〜J15d) が出るステージ
    pub shown: HashSet<String>,
    /// ステージの ID → 名前
    pub names: HashMap<String, String>,
}

/// 相談のある契約と、計上・債権のつながり。「どの契約のキャンセルか」が 1 つに決まるものだけを `ids` に入れる
#[derive(Debug, Clone, Default, PartialEq)]
struct Link {
    /// この契約のキャンセルと決まった計上の取引
    ids: Vec<String>,
    /// この契約の期間に入るが、同じ会社の別の契約の分かもしれない計上の取引
    unsure: Vec<String>,
    /// `ids` の全部が「キャンセル計上済」になった日時
    booked: Option<DateTime<FixedOffset>>,
    /// `ids` のうち、計上の行が出ないステージにある取引のステージ
    stuck: Option<String>,
    /// 決まったものも迷うものも無く、申し出の日より前に作ったキャンセルがある
    before: bool,
    /// キャンセルしたのは次の期間の分だけ (今の契約は満了まで続くので、満了日。閉じるのはその日から)
    runs_until: Option<NaiveDate>,
    /// キャンセルの後に、続きの契約が計上されていて、この納品管理の取引で続いている
    continued: bool,
    /// 続きの契約は計上されているが、この納品管理の取引では続いていない・続いていると言い切れない
    /// (閉じる行に添える文)
    moved: Option<&'static str>,
    /// 続きとは言い切れないが、申し出の後に同じ会社の計上がある
    other_new: bool,
    /// この契約の債権が「返金済」になった
    refunded: bool,
    /// 人が入れた番号の計上が、この契約の分でないかもしれないときの、理由付きの注意
    doubt: Option<String>,
    /// 人が入れた番号のうち、使えないものを名指しする文。あれば、見つかった分だけで先へ進めない
    missing: Option<String>,
    /// `missing` のときの、見つかった方の計上の取引
    found: Vec<String>,
}

fn day_of(r: &FlowRecord, p: &str) -> Option<NaiveDate> {
    Some(parse_hubspot_time(r.prop(p)?)?.date_naive())
}

/// 契約と日の近さ。0 = 契約の期間の中、1 = 満了から [`GAP_DAYS`] 日まで (次の期間の分)。離れていれば None
fn near_to(start: Option<NaiveDate>, end: Option<NaiveDate>, d: NaiveDate) -> Option<u8> {
    let s = start?;
    let e = end.unwrap_or(s).max(s);
    match d {
        d if d < s => None,
        d if d <= e => Some(0),
        d if d <= e + Duration::days(GAP_DAYS) => Some(1),
        _ => None,
    }
}

/// 計上のキャンセルの取引か。作ったばかりで 1 次チェックにいる間は、名前で見分ける
fn is_cancel(d: &CompanyDeal) -> bool {
    d.pipeline == BOOKING
        && (CANCEL_STAGES.contains(&d.stage.as_str()) || d.title.contains("キャンセル"))
}

fn is_closed(stage: &str) -> bool {
    ENDED_STAGES.contains(&stage) || stage == ENDED_OPTION
}

/// 続きの契約が別の納品管理の取引にあるときに、閉じる行に添える文
const MOVED: &str =
    "。続きの契約は別の納品管理の取引にあるので、「閉じない」は入れずに、この取引を閉じる";
/// 続きの契約がどの納品管理の取引にあるかを言い切れないときに添える文
const MOVED_MAYBE: &str = "。閉じる前に、続きの契約の納品管理があるかを確かめる";

/// 続きの契約の計上 `next` が、申し出の後にできた別の納品管理の取引 `fresh` にあるか。
/// None = 当てはまる取引が無い (この取引で続いている)。`start` はこの取引の契約開始日
fn moved_to(
    next: &CompanyDeal,
    start: Option<NaiveDate>,
    fresh: &[&CompanyDeal],
    deals: &[CompanyDeal],
) -> Option<&'static str> {
    let on = next.contract_start?;
    let begins = |d: &&CompanyDeal, day| d.contract_start == Some(day);
    let bookings = |day| {
        (deals.iter())
            .filter(|d| d.pipeline == BOOKING && !is_cancel(d) && begins(d, day))
            .count()
    };
    let same = fresh.iter().filter(|d| begins(d, on)).count();
    // 同じ日に始まる計上がほかにもある・この取引も同じ日に始まるなら、どれの分かを言い切らない
    if same > 0 && same >= bookings(on) && start != Some(on) {
        return Some(MOVED);
    }
    // ほかの計上の分と分かる、期間も当てはまらない取引だけなら、続きの分ではない
    (fresh.iter())
        .any(|d| {
            (d.contract_start)
                .is_none_or(|s| bookings(s) == 0 || near_to(Some(s), d.contract_end, on).is_some())
        })
        .then_some(MOVED_MAYBE)
}

/// 契約と、同じ会社の取引 (`deals`) を照らす。`many` は取引が多く、別の契約があるかを見ていない会社。
/// `picked` は、人が「この契約の分」と入れた計上の取引 → 入れた相談の取引。`asking` は相談のある取引
///
/// キャンセルの計上は、契約を月ごとに分けて 2 件作ることも、途中の月から始まることも、まだ納品管理に無い
/// 次の契約の分のこともある。契約開始日が同じものだけでなく、この契約の期間 (と直後) に始まるものを見る。
/// 同じ会社の別の契約にも当てはまるなら、どちらのものかを決めない
fn link(
    deal: &FlowRecord,
    log: &Log,
    deals: &[CompanyDeal],
    many: bool,
    picked: &HashMap<&str, &str>,
    asking: &HashSet<String>,
    stages: &Stages,
) -> Link {
    let (start, end) = (day_of(deal, CONTRACT_START), day_of(deal, CONTRACT_END));
    let near = |d: &CompanyDeal| near_to(start, end, d.contract_start?);
    let ms = |t: DateTime<FixedOffset>| t.timestamp_millis();
    let asked: Option<NaiveDate> = log.request.asked_on.parse().ok();
    let asked = asked.map_or(0, |d| ms(midnight(d)));
    // 同じ会社の別の契約。同じ期間の、もう片方の納品管理 (リクロジと請負) は、同じ契約の分とみなす
    let others: Vec<&CompanyDeal> = (deals.iter())
        .filter(|o| is_delivery(&o.pipeline) && o.id != deal.id)
        .filter(|o| {
            o.pipeline == deal.pipeline
                || (o.contract_start, o.contract_end) != (start, end)
                || asking.contains(&o.id)
        })
        .collect();
    // 別の契約のうち、`at` までにあり、`d` に当てはまるものの近さ
    let rivals = |d: &CompanyDeal, at: i64| {
        (others.iter())
            .filter(|o| o.created_ms <= at)
            .filter_map(|o| near_to(o.contract_start, o.contract_end, d.contract_start?))
            .min()
    };
    // キャンセルになった時刻: 取引を作った日。元の計上をそのままキャンセルへ移したものは、移した日
    let since = |d: &CompanyDeal| match d.stage_entered {
        Some(t) if d.created_ms < asked && CANCEL_STAGES.contains(&d.stage.as_str()) => ms(t),
        _ => d.created_ms,
    };
    // ほかの相談の分と入れてあるもの・別の契約の方が近いものは、この契約のものでない
    let about: Vec<&CompanyDeal> = (deals.iter())
        .filter(|d| is_cancel(d) && picked.get(d.id.as_str()).is_none_or(|by| *by == deal.id))
        .filter(|d| near(d).is_some_and(|n| rivals(d, since(d)).is_none_or(|r| r >= n)))
        .collect();
    let mut cancels: Vec<&CompanyDeal> = about
        .iter()
        .filter(|d| since(d) >= asked)
        .copied()
        .collect();
    let before = cancels.is_empty() && !about.is_empty();
    let first = cancels.iter().map(|d| since(d)).min();
    let newer: Vec<&CompanyDeal> = (deals.iter())
        .filter(|d| d.pipeline == BOOKING && !is_cancel(d) && near(d).is_some())
        .filter(|d| d.created_ms >= asked)
        .collect();
    // この相談の終わり: 契約し直した・閉じないと決めた・閉じた。その後のキャンセルは、別の用件 (金額の直しなど)
    let closed = is_closed(&deal.stage)
        .then(|| current_stage_entered(deal))
        .flatten();
    let over = (newer.iter().map(|d| d.created_ms))
        .filter(|t| first.is_some_and(|f| *t > f))
        .chain(log.kept.map(ms))
        .chain(closed.map(ms))
        .min();
    let day = |t: i64| {
        Some(
            DateTime::from_timestamp_millis(t)?
                .with_timezone(&jst())
                .date_naive(),
        )
    };
    cancels.retain(|d| {
        over.is_none_or(|o| since(d) <= o) || first.is_some_and(|f| day(f) == day(since(d)))
    });
    let chosen = |d: &CompanyDeal| picked.contains_key(d.id.as_str());
    let mut mine: Vec<&CompanyDeal> = if log.booking.is_empty() {
        (cancels.iter().copied())
            .filter(|d| !many && rivals(d, since(d)).is_none_or(|r| Some(r) > near(d)))
            .collect()
    } else {
        (deals.iter())
            .filter(|d| is_cancel(d) && log.booking.contains(&d.id))
            .filter(|d| picked.get(d.id.as_str()) == Some(&deal.id.as_str()))
            .collect()
    };
    let (twice, none): (Vec<&String>, Vec<&String>) = (log.booking.iter())
        .filter(|b| !mine.iter().any(|d| d.id == **b))
        .partition(|b| picked.get(b.as_str()) == Some(&""));
    let names = |v: &[&String]| v.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("・");
    let mut lacks = vec![];
    if !none.is_empty() {
        lacks.push(format!(
            "入れた番号 {} の取引が、同じ会社の計上のキャンセルに見つかりません",
            names(&none)
        ));
    }
    if !twice.is_empty() {
        lacks.push(format!(
            "入れた番号 {} は、ほかの相談にも入れてあります",
            names(&twice)
        ));
    }
    let missing = (!lacks.is_empty()).then(|| lacks.join("。"));
    let mut found = vec![];
    if missing.is_some() {
        found = mine.drain(..).map(|d| d.id.clone()).collect();
    }
    let ids: Vec<String> = mine.iter().map(|d| d.id.clone()).collect();
    let last = mine.iter().map(|d| since(d)).max();
    // 続きの契約と言い切れるのは、種別が続きの契約で、別の契約の続きでなく、キャンセルした分そのものでもないとき
    let fresh: Vec<&CompanyDeal> = (deals.iter())
        .filter(|o| is_delivery(&o.pipeline) && o.id != deal.id && o.created_ms >= asked)
        .collect();
    let places: Vec<Option<&'static str>> = (newer.iter())
        .filter(|n| {
            let same = mine.iter().any(|c| c.contract_start == n.contract_start);
            RENEWED.contains(&n.contract_type.as_str())
                && rivals(n, asked).is_none()
                && last.is_some_and(|l| n.created_ms > l || !same)
        })
        .map(|n| moved_to(n, start, &fresh, deals))
        .collect();
    // この取引で続いている分が 1 つでもあれば、この契約は続いている
    let continued = places.contains(&None);
    let moved = (places.iter().flatten().copied())
        .filter(|_| !continued)
        .max_by_key(|m| *m == MOVED_MAYBE);
    let all_booked = !mine.is_empty() && mine.iter().all(|d| d.stage == BOOKED);
    // 別の契約と同じ近さ (同じ期間の契約が 2 つ) は、人が番号で決める所なので注意しない
    let doubts: Vec<String> = (mine.iter().filter(|_| !log.booking.is_empty()))
        .filter_map(|d| {
            let (n, r) = (near(d), rivals(d, since(d)));
            let mut why = vec![];
            if r.is_some_and(|r| n.is_none_or(|n| r < n)) {
                why.push("同じ会社の別の契約の期間に始まっています");
            } else if n.is_none() && start.is_some() && d.contract_start.is_some() {
                why.push("この契約の期間に始まっていません");
            }
            if since(d) < asked {
                why.push("お客様の申し出の日より前に作られています");
            }
            (!why.is_empty()).then(|| format!("入れた計上 {} は、{}", d.id, why.join("。")))
        })
        .collect();
    Link {
        doubt: (!doubts.is_empty())
            .then(|| format!("{}。この契約の分か確かめてください", doubts.join("。"))),
        missing,
        found,
        booked: (mine.iter().filter_map(|d| d.stage_entered).max()).filter(|_| all_booked),
        stuck: (mine.iter().map(|d| &d.stage))
            .find(|s| !stages.shown.contains(*s))
            .cloned(),
        before: before && ids.is_empty(),
        runs_until: end.filter(|e| mine.iter().all(|d| d.contract_start > Some(*e))),
        unsure: (cancels.iter())
            .filter(|d| !ids.contains(&d.id) && !chosen(d))
            .map(|d| d.id.clone())
            .collect(),
        ids,
        continued,
        moved,
        other_new: !continued && !newer.is_empty(),
        refunded: deals.iter().any(|d| {
            let at = d.stage_entered.map(ms);
            Some(&d.stage) == stages.refunded.as_ref()
                && at.is_some_and(|t| t >= asked)
                && near(d).is_some_and(|n| rivals(d, d.created_ms).is_none_or(|r| r > n))
        }),
    }
}

/// 周回に渡す結果
#[derive(Debug, Default)]
pub(super) struct Cancel {
    pub rows: HashMap<RecordSource, Vec<FlowRecord>>,
    /// 行を止める取引
    pub hold: HashSet<String>,
    /// 「閉じない」と入れたか、続きの契約が計上にあり、この取引で続いている取引。計上がキャンセルでも、ふだんの行を出す
    pub kept: HashSet<String>,
    /// 計上のキャンセルの取引 → 相談で入った承認
    pub approved: HashMap<String, FlowRecordValue>,
    /// 計上のキャンセルの取引 → J15b の題に添える文
    pub notes: HashMap<String, String>,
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
        "createdate",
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

impl Stages {
    pub(super) fn of(p: Option<&Pipelines>, rules: &[ResolvedRule]) -> Self {
        let stages = |id: &str| {
            let d = p.and_then(|p| p.deals.iter().find(|d| d.id == id));
            d.map(|d| d.stages.clone()).unwrap_or_default()
        };
        let receivables = stages(super::receivables::PIPELINE);
        Self {
            refunded: super::order::source::stage_id(&receivables, "返金済"),
            shown: (rules.iter())
                .filter(|r| ["J15", "J15b", "J15c", "J15d"].contains(&r.rule.id.as_str()))
                .flat_map(|r| r.stages.iter().map(|(_, s)| s.clone()))
                // 計上済なら、次は返金と閉じる行が出る
                .chain([BOOKED.to_string()])
                .collect(),
            names: stages(BOOKING).into_iter().collect(),
        }
    }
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
    stages: &Stages,
    cal: &BusinessCalendar,
    today: NaiveDate,
) -> Cancel {
    let mut out = Cancel::default();
    let (mut unread, mut unverified) = (0usize, 0usize);
    let mut waiting: HashSet<String> = HashSet::new();
    let asking: HashSet<String> = deal_ids(own).into_iter().collect();
    let mut open: Vec<(String, Log, &FlowRecord)> = vec![];
    for id in deal_ids(own) {
        let mine: Vec<FlowRecordValue> = own.iter().filter(|r| r.deal_id == id).cloned().collect();
        match (Log::of(&mine), deals.get(&id)) {
            (Some(log), _) if log.declined => {}
            (Some(log), Some(deal)) => open.push((id, log, deal)),
            // 読めない相談を黙って落とさない。行も止めたままにする
            _ => {
                out.hold.insert(id);
                unread += 1;
            }
        }
    }
    // 人が入れた計上の取引。2 つの相談に入れてあれば、どちらのものとも決めない
    let mut picked: HashMap<&str, &str> = HashMap::new();
    for (id, log, _) in &open {
        for b in &log.booking {
            picked.entry(b).and_modify(|by| *by = "").or_insert(id);
        }
    }
    let mut links: Vec<Option<Link>> = (open.iter())
        .map(|(id, log, deal)| {
            let near = companies(id)?;
            let shared = || -> Vec<CompanyDeal> {
                let same = |b: &&FlowRecord| {
                    companies(&b.id)
                        .is_some_and(|o| o.companies.iter().any(|x| near.companies.contains(x)))
                };
                booked.iter().filter(same).map(as_company_deal).collect()
            };
            let of = |d: &[CompanyDeal], many| link(deal, log, d, many, &picked, &asking, stages);
            match (&near.deals, near.many) {
                (Some(d), _) => Some(of(d, false)),
                (None, true) => Some(of(&shared(), true)),
                (None, false) => None,
            }
        })
        .collect();
    // 1 つの計上を 2 つの相談に使わない
    let mut used: HashMap<String, usize> = HashMap::new();
    for id in links.iter().flatten().flat_map(|l| &l.ids) {
        *used.entry(id.clone()).or_default() += 1;
    }
    for l in links.iter_mut().flatten() {
        if l.ids.iter().any(|i| used[i] > 1) {
            l.unsure.append(&mut l.ids);
            (l.booked, l.stuck, l.continued, l.doubt) = (None, None, false, None);
            l.moved = None;
        }
    }
    let mut unsure: HashSet<String> = HashSet::new();
    let mut doubts: HashMap<String, String> = HashMap::new();
    for ((id, log, deal), found) in open.iter().zip(links) {
        let near = companies(id);
        // 会社の付いていない取引は、確かめ直しても分からない
        let no_company = near.is_some_and(|c| c.companies.is_empty());
        let l = found.clone().unwrap_or_default();
        unsure.extend(l.unsure.iter().cloned());
        let goes_on = l.continued || log.kept.is_some();
        // キャンセルしたのが次の期間の分だけなら、今の契約は満了まで続くので、行を止めない
        let runs = !l.ids.is_empty() && l.runs_until.is_some_and(|e| today <= e);
        if goes_on {
            out.kept.insert(id.clone());
        } else if !runs {
            out.hold.insert(id.clone());
        }
        if let Some(m) = &l.missing {
            let note = format!("相談に{m}。番号がそろうと、相談の承認が入ります");
            doubts.extend(l.found.iter().map(|f| (f.clone(), note.clone())));
        }
        let doubt = l.doubt.as_ref().map_or(String::new(), |d| format!("。{d}"));
        let closed = is_closed(&deal.stage);
        let end = day_of(deal, CONTRACT_END).filter(|_| !closed && !goes_on);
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
            let mut r = (*deal).clone();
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
            (Some(_), _) if found.is_none() && !no_company => unverified += 1,
            (Some(on), _) if l.ids.is_empty() || l.stuck.is_some() => {
                let stage = l.stuck.as_ref().map(|s| stages.names.get(s).unwrap_or(s));
                let note = if let Some(s) = stage {
                    format!("。計上の取引が「{s}」にあり、次の行が出ません。「キャンセル発生」か「キャンセル計上済」へ移す")
                } else if no_company || day_of(deal, CONTRACT_START).is_none() {
                    "。この案件に会社か契約開始日が無いので、作っても見分けられません。先に直す"
                        .into()
                } else if let Some(m) = &l.missing {
                    format!("。{m}。番号を確かめる（作ったばかりなら、最大 1 時間ほど待つ）")
                } else if !l.unsure.is_empty() && near.is_some_and(|c| c.many) {
                    "。同じ会社の取引が多く、どの契約の分かを見分けられません。この契約の分があれば、その番号を入れる".into()
                } else if !l.unsure.is_empty() {
                    format!("。{WHICH}。この契約の分があれば、その番号を入れる")
                } else if l.before {
                    "。申し出の日より前に作ったキャンセルの計上があります。その分なら、もう 1 件作らず、番号を入れるか申し出の日を直す".into()
                } else {
                    String::new()
                };
                add(RecordSource::CancelBook, midnight(on), &note);
            }
            _ => {}
        }
        // 計上が承認より先にあっても、行は承認から始まる
        if let Some(at) = l.booked.map(|t| t.max(approved_at)) {
            if log.request.refund && !log.refunded && !l.refunded {
                add(RecordSource::CancelRefund, at, &doubt);
            }
            if !closed && !goes_on {
                let note = if near.is_some_and(|c| c.many) {
                    "。同じ会社の取引が多いので、閉じる前に、続きの契約が無いかを確かめる"
                } else if let Some(m) = l.moved {
                    m
                } else if l.other_new {
                    "。申し出の後に、同じ会社の新しい計上があります。閉じる前に、続きの契約が無いかを確かめる"
                } else {
                    ""
                };
                let on = l.runs_until.map_or(at, |e| at.max(midnight(e)));
                add(RecordSource::CancelClose, on, &format!("{note}{doubt}"));
            }
        }
        for cancel in l.ids {
            if let Some(d) = &l.doubt {
                doubts.insert(cancel.clone(), d.clone());
            }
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
        let note = if let Some(d) = doubts.get(&b.id) {
            format!("（{d}）")
        } else if out.approved.contains_key(&b.id) {
            "（相談の承認は入っています。入れ直しは要りません）".to_string()
        } else if unsure.contains(&b.id) {
            format!("（{WHICH}）")
        } else if waiting.contains(&b.id) {
            "（キャンセルの相談の承認を待っています。承認は「キャンセルを承認するか決める」の行で入れます）".into()
        } else {
            match companies(&b.id) {
                Some(c) if !has_contract(b, c) => {
                    "（元の契約が見つかりません。会社の結び付きか契約開始日を確かめる）".into()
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

/// 人が「この契約の分」と番号を入れた直後に知らせる注意。断らず、記録はそのまま残す。
/// `own` は入れた後の、この取引の記録
pub(super) async fn booking_notice(
    client: &HubSpotClient,
    deal_id: &str,
    own: &[FlowRecordValue],
) -> Result<Option<String>, HubSpotError> {
    let Some(log) = Log::of(own).filter(|l| !l.booking.is_empty()) else {
        return Ok(None);
    };
    let ids = [deal_id.to_string()];
    let mut stats = ReadStats::default();
    let mut read = read_deals(client, &ids, &mut stats).await?;
    let near = super::read::company_deals(client, &ids, &mut stats).await?;
    let Some(deal) = read.remove(deal_id) else {
        return Ok(None);
    };
    let near = near.get(deal_id).cloned().unwrap_or_default();
    let partly = near.unverified;
    let deals = match near.deals.or(near.partial) {
        Some(d) => d.to_vec(),
        // 取引の多い会社は全部を読まないので、入れた番号の計上だけを見る
        None => (read_deals(client, &log.booking, &mut stats).await?)
            .values()
            .map(as_company_deal)
            .collect(),
    };
    let picked = (log.booking.iter())
        .map(|b| (b.as_str(), deal_id))
        .collect();
    let (asking, stages) = (ids.into(), Stages::default());
    let l = link(&deal, &log, &deals, near.many, &picked, &asking, &stages);
    // 同じ会社の取引の一部が返らなかった回は、見つからないと言い切らない
    Ok(match l.missing {
        Some(_) if partly => Some(UNCHECKED.into()),
        Some(m) => Some(format!("{m}。番号を直すまで先へ進みません")),
        None => l.doubt,
    })
}

/// キャンセルの計上の取引に、元の契約 (納品管理) が見つかるか。取引の多い会社は見分けないので、あるとみなす
fn has_contract(b: &FlowRecord, c: &DealCompanies) -> bool {
    if c.many || c.unverified {
        return true;
    }
    let start = day_of(b, CONTRACT_START);
    (c.deals.iter().flat_map(|d| d.iter())).any(|d| {
        is_delivery(&d.pipeline)
            && start.is_some_and(|s| near_to(d.contract_start, d.contract_end, s).is_some())
    })
}

#[cfg(test)]
#[path = "cancel_tests.rs"]
mod tests;
