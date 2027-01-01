//! 2-10 報告の記録が見つからない応募 (J21b)。
//!
//! 案件管理の「応募の報告」と同じ計算 (`job_copy_live::applicant_report`) を使う。手がかりは HubSpot に残った
//! 送信メールで、電話・チャットなど残らない連絡もあるので、**「送っていない」とは言わない**。
//! 応募は番号と HubSpot へのリンクだけを出し、名前・メールの件名は出さない。顧客には何も送らない。

use std::time::Duration;

use chrono::NaiveDate;

use super::*;
use crate::flow::detect::{jst, midnight, BusinessCalendar, FlowRecord, KEY_DAY};
use crate::flow::rules::{NEWEST_REPORT_ON, UNREPORTED_SINCE};
use crate::flow::worker::{Fed, FlowState};
use crate::handlers::job_copy_live::applicant_report::{
    unreported, MissingApp, ReportsUnread, Unreported, UnreportedDeal,
};

pub static DRAFTER: ApplicantReport = ApplicantReport;

/// 下書きを作るときに、メールの読み直しを待つ上限 (仮。共通の口の上限 40 秒より短く)
const WAIT: Duration = Duration::from_secs(25);
/// 1 つの下書きに並べる応募の数 (仮)
const MAX_ROWS: usize = 50;

pub struct ApplicantReport;

/// 読めなかった理由 (人に見せる文)
fn why(e: ReportsUnread) -> &'static str {
    match e {
        ReportsUnread::NoService => "報告の記録が読めません。HubSpot の鍵がありません",
        ReportsUnread::Applications => "報告の記録が読めません。応募の集計がまだ終わっていません",
        ReportsUnread::Mails => {
            "報告の記録が読めません。HubSpot のメールをいまの時刻まで読めていません"
        }
    }
}

/// 応募の日からこの営業日数を過ぎたら出さない (連休をはさんでも、一度は必ず出る)
const KEEP_BUSINESS_DAYS: u32 = 5;

/// 応募の日からこの営業日数がたったら出す (決まりの表の `show_after_business_days` と同じ)
const SHOW_AFTER: u32 = 1;
/// 「済み」の印をさかのぼって探す日数。今日出す応募の範囲 (長くて 14 日) より長くする
const DONE_DAYS: i64 = 30;

/// 決まりの番号
const RULE: &str = "J21b";

/// この取引の、番号の日が `day` の行を「済み」にしたか
fn is_done(flow: &FlowState, deal: &str, day: NaiveDate) -> bool {
    flow.is_done(&format!("{RULE}:{deal}:{}", midnight(day).timestamp()))
}

/// まだ済みにしていない応募と、行の番号の日 (D210)。
///
/// 番号は、もう出してよい応募のうち一番新しく入った日で決める。「済み」にすると、その日までに入った応募は片付いた分とし、
/// 後から入った応募が出す日になったら、その応募だけで別の行になる。古い応募が外れても番号は変わらない。
/// 新しい応募が無い間は、済みにした番号のまま返す (行は出ず、済みを戻せば元の行が出る)。
///
/// `until` (応募の集計を作った日) に入った応募は、同じ日にまだ続きが入るので番号に使わない。取り込みの遅れた応募も
/// 翌日に回し、済みにした日より後の応募が必ずまた出るようにする
fn pending(
    missing: &[MissingApp],
    until: NaiveDate,
    today: NaiveDate,
    cal: &BusinessCalendar,
    done: impl Fn(NaiveDate) -> bool,
) -> Option<(Vec<MissingApp>, NaiveDate)> {
    let done_to = (0..=DONE_DAYS)
        .map(|n| today - chrono::Duration::days(n))
        .find(|d| done(*d));
    let after: Vec<MissingApp> = (missing.iter())
        .filter(|a| done_to.is_none_or(|d| a.entered > d))
        .cloned()
        .collect();
    let ready = (after.iter())
        .filter(|a| a.entered < until && cal.add(a.day, SHOW_AFTER) <= today)
        .map(|a| a.entered)
        .max();
    match (ready, done_to) {
        (Some(day), _) => Some((after, day)),
        (None, Some(day)) if !missing.is_empty() => Some((missing.to_vec(), day)),
        // まだ 1 件も出す日になっていない
        _ => None,
    }
}

/// 今日出す応募の、一番古い日
fn oldest(today: NaiveDate, cal: &BusinessCalendar) -> NaiveDate {
    (0..60)
        .map(|n| today - chrono::Duration::days(n))
        .take_while(|d| cal.add(*d, KEEP_BUSINESS_DAYS) >= today)
        .last()
        .unwrap_or(today)
}

/// 応募の集計を作った日 (新しければ今日)
fn facts_day(r: &Unreported, today: NaiveDate) -> NaiveDate {
    r.old_facts.map_or(today, |at| at.date_naive())
}

/// 応募の集計が古いときの注意
fn old_note(r: &Unreported) -> Option<String> {
    r.old_facts.map(|at| {
        format!(
            "応募の集計は {} の分です（新しい集計がまだできていないため、そのあとの応募は出ていません）",
            at.format("%m/%d %H:%M")
        )
    })
}

/// 周回に渡す記録 (取引 1 件に 1 つ)
pub async fn read(internal: Vec<String>, wait: Duration, cal: &BusinessCalendar) -> Fed {
    let got = unreported(internal, wait, |today| oldest(today, cal)).await;
    let today = today();
    match got {
        Ok(r) => Ok((
            (r.deals.iter())
                .filter_map(|d| {
                    record(d, facts_day(&r, today), today, cal, |day| {
                        is_done(&FlowState::global(), &d.deal_id, day)
                    })
                })
                .collect(),
            old_note(&r).into_iter().collect(),
        )),
        Err(e) => Err(why(e).to_string()),
    }
}

fn today() -> NaiveDate {
    chrono::Utc::now().with_timezone(&jst()).date_naive()
}

fn record(
    d: &UnreportedDeal,
    until: NaiveDate,
    today: NaiveDate,
    cal: &BusinessCalendar,
    done: impl Fn(NaiveDate) -> bool,
) -> Option<FlowRecord> {
    let (missing, key_day) = pending(&d.missing, until, today, cal, done)?;
    let since = missing.iter().map(|a| a.day).min()?;
    let newest = missing.iter().map(|a| a.day).max()?;
    let name = match d.deal_name.trim() {
        "" => format!("取引 {}", d.deal_id),
        n => n.to_string(),
    };
    Some(FlowRecord {
        id: d.deal_id.clone(),
        title: format!(
            "{name}（報告の記録が見つからない応募 {} 件）",
            missing.len()
        ),
        pipeline: d.pipeline.clone(),
        stage: d.stage.clone(),
        props: [
            (UNREPORTED_SINCE, since.to_string()),
            (NEWEST_REPORT_ON, cal.add(newest, SHOW_AFTER).to_string()),
            (KEY_DAY, key_day.to_string()),
            ("consultant", d.consultant.clone()),
            ("hubspot_owner_id", d.owner.clone()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect(),
        ..Default::default()
    })
}

fn draft(deal: Option<&UnreportedDeal>, portal: &str) -> FlowDraft {
    let mut out = FlowDraft {
        id: "applicants".into(),
        kind: FlowDraftKind::Checklist,
        title: "報告の記録が見つからない応募".into(),
        ..Default::default()
    };
    let Some(d) = deal.filter(|d| !d.missing.is_empty()) else {
        out.body_text = Some(
            "いま確かめたところ、報告の記録が見つからない応募はありません（知らせのメールが見つかったか、応募から 5 営業日を過ぎました）。"
                .into(),
        );
        return out;
    };
    out.body_text = Some(format!(
        "最近の応募のうち {} 件は、顧客に知らせたメールが HubSpot に見つかりません。\n電話やチャットなど、HubSpot に残らない方法で知らせていることもあります。知らせたか確かめて、まだなら知らせてください。",
        d.missing.len()
    ));
    if let Some(url) = &d.sheet_url {
        out.sources.push(FlowDraftSource {
            label: "顧客シートを開く".into(),
            url: Some(url.clone()),
            ..Default::default()
        });
        if d.sheet_from_other_deal {
            out.warnings.push(
                "この取引には顧客シートの URL が無いので、同じ会社の別の取引のシートを出しています"
                    .into(),
            );
        }
    } else {
        out.warnings
            .push("顧客シートの URL が取引に入っていません".into());
    }
    for MissingApp { id, day, .. } in d.missing.iter().take(MAX_ROWS) {
        out.sources.push(FlowDraftSource {
            label: format!("応募 {id}（応募日 {}）", day.format("%m/%d")),
            url: Some(format!(
                "https://app.hubspot.com/contacts/{portal}/record/0-421/{id}/"
            )),
            ..Default::default()
        });
    }
    if d.missing.len() > MAX_ROWS {
        out.warnings.push(format!(
            "応募日の古い {MAX_ROWS} 件だけを並べています（ほかに {} 件）",
            d.missing.len() - MAX_ROWS
        ));
    }
    if d.uncertain > 0 {
        out.warnings.push(format!(
            "ほかに {} 件は、知らせのメールはあるものの、この応募のことか決めきれません（案件管理の「応募の報告」で確かめてください）",
            d.uncertain
        ));
    }
    if d.screened > 0 {
        out.warnings.push(format!(
            "ほかに {} 件は、ペルソナ外・対象外・連絡不能の応募です（報告が要るかは担当が決めてください）",
            d.screened
        ));
    }
    out
}

impl Drafter for ApplicantReport {
    fn id(&self) -> &'static str {
        "applicant_report"
    }
    fn label(&self) -> &'static str {
        "応募の報告"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &[RULE]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            let domains = ctx.state.config.allowed_domains.clone();
            let cal = FlowState::global().calendar(ctx.audit.as_ref()).await;
            let r = unreported(domains, WAIT, |today| oldest(today, &cal))
                .await
                .map_err(|e| DraftError(format!("{}。少し待ってから作り直してください", why(e))))?;
            let deal = (r.deals.iter().find(|d| d.deal_id == task.object_id)).and_then(|d| {
                let done = |day| is_done(&FlowState::global(), &d.deal_id, day);
                let today = today();
                let (missing, _) = pending(&d.missing, facts_day(&r, today), today, &cal, done)?;
                Some(UnreportedDeal {
                    missing,
                    ..d.clone()
                })
            });
            let mut out = draft(
                deal.as_ref(),
                &crate::hubspot::deep_link::hubspot_portal_id(),
            );
            out.warnings.extend(old_note(&r));
            Ok(vec![out])
        })
    }
}

#[cfg(test)]
#[path = "applicant_report_tests.rs"]
mod tests;
