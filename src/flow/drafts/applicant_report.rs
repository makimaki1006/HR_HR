//! 2-10 報告の記録が見つからない応募 (J21b)。
//!
//! 案件管理の「応募の報告」と同じ計算 (`job_copy_live::applicant_report`) を使う。手がかりは HubSpot に残った
//! 送信メールで、電話・チャットなど残らない連絡もあるので、**「送っていない」とは言わない**。
//! 応募は番号と HubSpot へのリンクだけを出し、名前・メールの件名は出さない。顧客には何も送らない。

use std::time::Duration;

use super::*;
use crate::flow::detect::{BusinessCalendar, FlowRecord};
use crate::flow::rules::UNREPORTED_SINCE;
use crate::flow::worker::{Fed, FlowState};
use crate::handlers::job_copy_live::applicant_report::{
    unreported, ReportsUnread, Unreported, UnreportedDeal,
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

/// 今日出す応募の、一番古い日
fn oldest(today: chrono::NaiveDate, cal: &BusinessCalendar) -> chrono::NaiveDate {
    (0..60)
        .map(|n| today - chrono::Duration::days(n))
        .take_while(|d| cal.add(*d, KEEP_BUSINESS_DAYS) >= today)
        .last()
        .unwrap_or(today)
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
    match unreported(internal, wait, |today| oldest(today, cal)).await {
        Ok(r) => Ok((
            r.deals.iter().filter_map(record).collect(),
            old_note(&r).into_iter().collect(),
        )),
        Err(e) => Err(why(e).to_string()),
    }
}

fn record(d: &UnreportedDeal) -> Option<FlowRecord> {
    let since = d.missing.iter().map(|(_, day)| *day).min()?;
    let name = match d.deal_name.trim() {
        "" => format!("取引 {}", d.deal_id),
        n => n.to_string(),
    };
    Some(FlowRecord {
        id: d.deal_id.clone(),
        title: format!(
            "{name}（報告の記録が見つからない応募 {} 件）",
            d.missing.len()
        ),
        pipeline: d.pipeline.clone(),
        stage: d.stage.clone(),
        props: [
            (UNREPORTED_SINCE, since.to_string()),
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
    for (id, day) in d.missing.iter().take(MAX_ROWS) {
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
        &["J21b"]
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
            let deal = r.deals.iter().find(|d| d.deal_id == task.object_id);
            let mut out = draft(deal, &crate::hubspot::deep_link::hubspot_portal_id());
            out.warnings.extend(old_note(&r));
            Ok(vec![out])
        })
    }
}

#[cfg(test)]
#[path = "applicant_report_tests.rs"]
mod tests;
