//! 人が入れた印から作る行。CloudSign を読む鍵・経理の入金のシートが無くても、次の人へ渡るようにする (D184・D185)。
//!
//! | 決まり | 印 ([`records`]) | 鍵・シートで読めたとき |
//! |---|---|---|
//! | J13・J13c 申込書が返ってきた | [`records::ORDER_RETURNED`] (商談の取引) | 読めた方の行にする。1 つの取引に 1 行 |
//! | J16e 入金の期日を過ぎた | [`records::PAYMENT_CHECK`] (計上の取引) | シートの照らしの行にする。印と違えば両方を題に書く |
//!
//! - 周回ごとに作る (朝の計算は待たない)。HubSpot・シートには書かない
//! - 印の無い請求を未入金と決めつけない。「まだ入っていない」で、期日を過ぎた分だけを出す
//! - 支払期日は**仮** (計上した月の翌月末)。題に必ずそう書く

use std::collections::{BTreeSet, HashMap, HashSet};

use chrono::{DateTime, FixedOffset, NaiveDate};

use super::detect::{jst, BusinessCalendar, FlowRecord, UNSURE};
use super::order::billing::{effective_due_on, BillingSettings};
use super::order::source;
use super::read::ReadStats;
use super::records::{
    self, FlowRecordValue, NOT_PAID, ORDER_RETURNED, PAID, PAYMENT_CHECK, PREFIX,
};
use super::rules::{Pipelines, RecordSource};
use super::worker::Owners;
use crate::handlers::job_copy_live::ENDED_STAGES;
use crate::hubspot::{HubSpotClient, HubSpotError};

/// 商談のパイプライン
const SHODAN: &str = "21724969";
/// 納品管理のパイプライン
const DELIVERY: &str = "21596025";
/// 行の向き先 (key の末尾)
pub(super) const TO_OPS: &str = ":to:ops";
pub(super) const TO_CS: &str = ":to:cs";
/// J16e の CS の担当を入れる項目 (業務管理部の行では空にし、役割に出す)
pub(super) const CS_OWNER: &str = "cs_owner";
/// 業務管理部が連絡する日 (確かめた日)。動かし始める日より前の期日でも、業務管理部の行は畳まない (D126)。
/// CS の行には入れない (畳む)
pub(super) const CHASE_ON: &str = "chase_on";

/// 人の印でも出す計算か
pub(super) fn takes_marks(source: Option<RecordSource>) -> bool {
    matches!(
        source,
        Some(RecordSource::OrderReturned | RecordSource::OverduePayments)
    )
}

// ---------------------------------------------------------------------------
// J13: 申込書が返ってきた
// ---------------------------------------------------------------------------

/// 「申込書が返った日」が入った、今 A ヨミにいる取引。`read` は A ヨミの取引を読む決まり (J10・J10c) の記録。
/// 前の契約で入れた印かは、ほかの記録と同じ決まりで見る ([`records::attach`])
pub(super) fn returned<'a>(
    own: &[FlowRecordValue],
    read: impl Iterator<Item = &'a FlowRecord>,
) -> Vec<FlowRecord> {
    let marked: HashSet<&str> = (own.iter())
        .filter(|v| v.kind == ORDER_RETURNED)
        .map(|v| v.deal_id.as_str())
        .collect();
    let mut seen = HashSet::new();
    let mut out: Vec<FlowRecord> = read
        .filter(|r| r.pipeline == SHODAN && r.stage == records::A_YOMI)
        .filter(|r| marked.contains(r.id.as_str()) && seen.insert(r.id.as_str()))
        .cloned()
        .collect();
    records::attach(&mut out, own, &HashSet::new());
    out.retain(|r| returned_on(r).is_some());
    out
}

fn returned_on(r: &FlowRecord) -> Option<NaiveDate> {
    r.prop(&format!("{PREFIX}{ORDER_RETURNED}"))?.parse().ok()
}

/// CloudSign で読めた記録 (`fed`) と、人が「返った」と入れた取引 (`hand`) を、1 つの取引に 1 つにする。
///
/// - どちらもあれば、読めた方を正にする。人が「返った」と言っているので、「この商談のものか分からない」の印は外す
/// - 返った日より後 (同じ日も) の申込書をもう確かめてあれば (「済み」)、その行のままにする
///   (鍵が入って読めるようになった・読む範囲の 14 日を過ぎた、だけで確かめ直しにしない)。
///   返った日より後に締結された申込書は、別の書類なので確かめ直してもらう
pub(super) fn merge_returned(
    rule_id: &str,
    fed: &[FlowRecord],
    hand: Vec<FlowRecord>,
    done: &HashSet<String>,
) -> Vec<FlowRecord> {
    let start = RecordSource::OrderReturned.start_property();
    let marked: HashSet<String> = hand.iter().map(|r| r.id.clone()).collect();
    let mut out: Vec<FlowRecord> = (fed.iter())
        .filter(|r| !marked.contains(&r.id))
        .cloned()
        .collect();
    for mut r in hand {
        let Some(day) = returned_on(&r) else {
            continue;
        };
        let signed = |f: &FlowRecord| f.prop(start).and_then(super::detect::parse_hubspot_time);
        let read = (fed.iter().filter(|f| f.id == r.id)).max_by_key(|f| signed(f));
        let newer = read.is_some_and(|f| signed(f).is_some_and(|s| s.date_naive() > day));
        let checked = (!newer).then(|| checked_since(rule_id, &r.id, day, done));
        r.title = match read {
            Some(f) => f.title.clone(),
            None => format!(
                "{}（申込書が返った日 {}、人が入れた記録）",
                r.title,
                day.format("%m/%d")
            ),
        };
        let (at, suffix) = match (checked.flatten(), read) {
            (Some((at, suffix)), _) => (at.to_rfc3339(), suffix),
            (None, Some(f)) => (
                f.prop(start).unwrap_or_default().to_string(),
                f.key_suffix.clone(),
            ),
            (None, None) => (day.to_string(), String::new()),
        };
        r.props.insert(start.into(), at);
        r.props.remove(UNSURE);
        r.key_suffix = suffix;
        out.push(r);
    }
    out
}

/// `day` から後の始まりで「済み」になっている行の (始まり, key の末尾)。一番新しいもの
fn checked_since(
    rule_id: &str,
    deal: &str,
    day: NaiveDate,
    done: &HashSet<String>,
) -> Option<(DateTime<FixedOffset>, String)> {
    let head = format!("{rule_id}:{deal}:");
    done.iter()
        .filter_map(|k| {
            let rest = k.strip_prefix(&head)?;
            let end = rest.find(':').unwrap_or(rest.len());
            let at = DateTime::from_timestamp(rest[..end].parse().ok()?, 0)?;
            Some((at.with_timezone(&jst()), rest[end..].to_string()))
        })
        .filter(|(at, _)| at.date_naive() >= day)
        .max()
}

// ---------------------------------------------------------------------------
// J16e: 入金の期日を過ぎた
// ---------------------------------------------------------------------------

/// 行の題の頭。額は入れない (CS の行にも出るため)
pub(super) fn overdue_head(company: &str, due_on: NaiveDate) -> String {
    format!(
        "{company}（入金の期日 {}、期日は仮です）",
        due_on.format("%m/%d")
    )
}

/// 1 つの請求の行 2 つ (業務管理部と、担当が分かれば CS)
pub(super) fn overdue_rows(
    deal_id: &str,
    company: &str,
    due_on: NaiveDate,
    today: NaiveDate,
    cs: Option<&str>,
) -> Vec<FlowRecord> {
    let head = overdue_head(company, due_on);
    let row = |suffix: &str, what: &str, more: (&str, String)| FlowRecord {
        id: deal_id.into(),
        title: format!("{head} {what}"),
        key_suffix: suffix.into(),
        props: [
            (
                RecordSource::OverduePayments.start_property().to_string(),
                due_on.to_string(),
            ),
            (more.0.to_string(), more.1),
        ]
        .into(),
        ..Default::default()
    };
    let mut out = vec![row(
        TO_OPS,
        "入金の確かめと連絡",
        (CHASE_ON, today.to_string()),
    )];
    out.extend(cs.map(|cs| row(TO_CS, "CS への知らせ", (CS_OWNER, cs.into()))));
    out
}

/// 期日を過ぎたか。休みの日の扱いと、催促までに空ける営業日は請求の設定のとおり
pub(super) fn is_overdue(
    due_on: NaiveDate,
    today: NaiveDate,
    cal: &BusinessCalendar,
    settings: &BillingSettings,
) -> bool {
    let due = effective_due_on(due_on, cal, settings.due_on_holiday);
    today > due && cal.between(due, today) > settings.grace_business_days
}

/// 計上のパイプラインの「計上済み」「MF計上済み」の ID (どちらかが 1 つに決まらなければ None)
pub(super) fn booked_stages(p: &Pipelines) -> Option<(String, String)> {
    let kei = p.deals.iter().find(|d| d.id == source::PIPELINE)?;
    let id = |name| source::stage_id(&kei.stages, name);
    Some((id("計上済み")?, id("MF計上済み")?))
}

/// 「まだ入っていない」と入れた計上の取引
pub(super) fn not_paid(own: &[FlowRecordValue]) -> Vec<String> {
    let ids: BTreeSet<&str> = (own.iter())
        .filter(|v| v.kind == PAYMENT_CHECK && v.value == NOT_PAID)
        .map(|v| v.deal_id.as_str())
        .collect();
    ids.into_iter().map(String::from).collect()
}

/// 「まだ入っていない」と入れた請求 (`ids`) のうち、期日を過ぎたもの。`stages` は「計上済み」「MF計上済み」の ID
#[allow(clippy::too_many_arguments)]
pub(super) async fn unpaid(
    client: &HubSpotClient,
    ids: &[String],
    stages: (&str, &str),
    settings: &BillingSettings,
    cal: &BusinessCalendar,
    today: NaiveDate,
    owners: &Owners,
    stats: &mut ReadStats,
) -> Result<(Vec<FlowRecord>, Vec<String>), HubSpotError> {
    stats.other_calls += ids.len().div_ceil(100) as u32;
    let deals = source::booked_by_ids(client, stages.0, stages.1, ids).await?;
    let undated = deals.iter().filter(|(d, _)| d.entered.is_none()).count();
    let late: Vec<_> = (deals.into_iter())
        .filter_map(|(d, cs)| {
            let due = source::due_on(d.entered?, settings);
            is_overdue(due, today, cal, settings).then_some((d, cs, due))
        })
        .collect();
    let rest: Vec<String> = (late.iter())
        .filter(|(_, cs, _)| cs.is_empty())
        .map(|(d, ..)| d.deal_id.clone())
        .collect();
    let by_company = consultants_by_company(client, &rest, stats).await?;
    let mut rows = Vec::new();
    let mut no_cs = 0;
    for (d, cs, due) in &late {
        let cs = Some(cs)
            .filter(|c| !c.is_empty())
            .or(by_company.get(&d.deal_id))
            // 退職者などで使えない担当なら、CS の行を業務管理部に出さず、件数だけにする
            .filter(|c| (owners.get(*c)).is_some_and(|o| o.active && !o.email.trim().is_empty()));
        no_cs += usize::from(cs.is_none());
        let company = match d.company.trim() {
            "" => format!("取引 {}", d.deal_id),
            c => c.to_string(),
        };
        rows.extend(overdue_rows(
            &d.deal_id,
            &company,
            *due,
            today,
            cs.map(String::as_str),
        ));
    }
    let mut notes = vec![];
    if undated > 0 {
        notes.push(format!(
            "「まだ入っていない」の請求のうち {undated} 件は、計上した日が読めず期日を数えられません（やることには出していません）"
        ));
    }
    if no_cs > 0 {
        notes.push(format!(
            "CS の担当が決まらない請求が {no_cs} 件あり、業務管理部の行だけを出しています"
        ));
    }
    Ok((rows, notes))
}

/// 計上の取引 → 同じ会社の続いている契約のコンサル担当 (1 人に決まるときだけ)
async fn consultants_by_company(
    client: &HubSpotClient,
    ids: &[String],
    stats: &mut ReadStats,
) -> Result<HashMap<String, String>, HubSpotError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let list = |m: &HashMap<String, Vec<String>>| -> Vec<String> {
        let all: BTreeSet<String> = m.values().flatten().cloned().collect();
        all.into_iter().collect()
    };
    stats.other_calls += 2;
    let companies = client
        .batch_association_ids_complete("deals", "companies", ids)
        .await?;
    let deals = client
        .batch_association_ids_complete("companies", "deals", &list(&companies))
        .await?;
    let others = list(&deals);
    stats.other_calls += others.len().div_ceil(100) as u32;
    let who: HashMap<String, String> = client
        .batch_read("deals", &others, &["pipeline", "dealstage", "consultant"])
        .await?
        .into_iter()
        .filter_map(|r| {
            let v = |k: &str| r.properties.get(k).cloned().flatten().unwrap_or_default();
            let cs = v("consultant").trim().to_string();
            let on = v("pipeline") == DELIVERY && !ENDED_STAGES.contains(&v("dealstage").as_str());
            (on && !cs.is_empty()).then_some((r.id, cs))
        })
        .collect();
    Ok(companies
        .into_iter()
        .filter_map(|(id, of)| {
            let found: BTreeSet<&String> = (of.iter())
                .flat_map(|c| deals.get(c).into_iter().flatten())
                .filter_map(|d| who.get(d))
                .collect();
            (found.len() == 1).then(|| found.first().map(|w| (id, (*w).clone())))?
        })
        .collect())
}

/// シートの照らしの行 (`fed`。シートが無ければ None) と、人の印の行 (`hand`) を合わせる。
/// シートがあればシートを正にし、印と食い違う請求は、題に両方を書く
pub(super) fn merge_unpaid(
    fed: Option<&[FlowRecord]>,
    own: &[FlowRecordValue],
    hand: &[FlowRecord],
) -> Vec<FlowRecord> {
    let Some(fed) = fed else {
        return hand.to_vec();
    };
    let paid: HashSet<&str> = (own.iter())
        .filter(|v| v.kind == PAYMENT_CHECK && v.value == PAID)
        .map(|v| v.deal_id.as_str())
        .collect();
    let in_sheet: HashSet<&str> = fed.iter().map(|r| r.id.as_str()).collect();
    let noted = |r: &FlowRecord, note: &str| FlowRecord {
        title: format!("{}{note}", r.title),
        ..r.clone()
    };
    let sheet = fed.iter().map(|r| match paid.contains(r.id.as_str()) {
        true => noted(r, "（食い違い: シートは未入金、経理の印は「確かめた」）"),
        false => r.clone(),
    });
    let only_hand = (hand.iter())
        .filter(|r| !in_sheet.contains(r.id.as_str()))
        .map(|r| noted(r, "（食い違い: 経理の印は「まだ入っていない」、シートでは未入金と確かめられていない）"));
    sheet.chain(only_hand).collect()
}

#[cfg(test)]
#[path = "hand_tests.rs"]
mod tests;
