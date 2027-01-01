//! 6-2 動きの無い週の便り (J22c、D104)。掲載中の求人があるのに 7 日応募が無い案件の、顧客あての 3 行の下書き。
//!
//! - 送らない (表示とコピーだけ)。AI は呼ばない
//! - 数えられないとき (応募日の分からない応募がある・求人の状態が読めない) は文を作らず、理由を出す。
//!   「0 件」と「分からない」を取り違えて顧客に送らないため
//! - 行が出たあとに応募が来た・掲載が終わったときも、開いた時点で数え直して文を出さない

use chrono::{Duration, NaiveDate};
use serde_json::json;

use super::cs_facts::{self, jp_day, Applications, Customer, Listing, LIVE};
use super::listing_status::listing_label;
use super::settings::{check_text, fill, SettingSpec};
use super::*;
use crate::handlers::job_copy_live::flow_feed::{short_of, stop_days, MAYBE_MISSING};

/// 応募が無いとみなす日数 (今日を含む)
const QUIET_DAYS: i64 = 7;
/// 文に並べる求人名の数
const TITLES: usize = 3;

static SUBJECT: SettingSpec = SettingSpec {
    key: "mail_templates.quiet_week_subject",
    label: "7 日応募が無いときの便りの件名",
    default: || json!("求人の状況のご報告（{会社名}様）"),
    check: check_text,
};
static BODY: SettingSpec = SettingSpec {
    key: "mail_templates.quiet_week",
    label: "7 日応募が無いときの便りの文面",
    default: || {
        json!(
            "{会社名}\nご担当者様\n\n\
             お世話になっております。{担当} です。\n\n\
             {期間} の 7 日間、掲載中の求人 {掲載中} 件に新しいご応募はありませんでした（{前回の応募}）。\n\
             対象の求人は、{求人名} です。\n\
             求人の内容の見直しをご相談したく、お打ち合わせのご都合をお聞かせいただけますでしょうか。\n\n\
             どうぞよろしくお願いいたします。"
        )
    },
    check: check_text,
};

pub static DRAFTER: QuietWeek = QuietWeek;

pub struct QuietWeek;

impl Drafter for QuietWeek {
    fn id(&self) -> &'static str {
        "quiet_week"
    }
    fn label(&self) -> &'static str {
        "7 日応募が無い案件の便り"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J22c"]
    }
    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![&SUBJECT, &BODY]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            cs_facts::check_deal(task)?;
            let mut listings = cs_facts::listings(ctx, &task.object_id).await?;
            cs_facts::fill_reclogi(ctx, &mut listings).await?;
            let apps = cs_facts::applications(ctx, &listings).await?;
            let today = ctx.now.date_naive();
            let mut state = judge(&listings, &apps, today);
            if matches!(state, State::Quiet(_)) {
                let mut others =
                    cs_facts::sibling_listings(ctx, &task.object_id, &listings).await?;
                cs_facts::fill_reclogi(ctx, &mut others).await?;
                let apps = cs_facts::applications(ctx, &others).await?;
                state = with_others(state, &others, &apps, today);
            }
            let customer = match state {
                State::Quiet(_) => cs_facts::customer(ctx, &task.object_id).await?,
                State::No(_) => Customer::default(),
            };
            let text = |s: &SettingSpec| ctx.setting(s).as_str().unwrap_or_default().to_string();
            Ok(vec![assemble(
                task,
                &listings,
                &apps,
                &state,
                &customer,
                &text(&SUBJECT),
                &text(&BODY),
            )])
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Quiet {
    from: NaiveDate,
    to: NaiveDate,
    /// 一番新しい応募の日 (同じ会社の別の契約の求人も含む。契約を更新した案件で「まだありません」と書かないため)
    last: Option<NaiveDate>,
    /// 掲載を始めて 7 日たっていない・始めた日が分からない求人の数
    young: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    Quiet(Quiet),
    /// 便りの文を作らない理由
    No(String),
}

/// 同じ会社の別の契約の求人の応募を合わせる。7 日以内にあれば「応募がない」とは書けない
fn with_others(state: State, others: &[Listing], apps: &Applications, today: NaiveDate) -> State {
    let State::Quiet(mut q) = state else {
        return state;
    };
    if let Some(why) = blocked_by_others(others, apps, today) {
        return State::No(why);
    }
    q.last = q.last.max(apps.days.iter().max().copied());
    State::Quiet(q)
}

/// 別の契約の求人のせいで便りを出せない理由
fn blocked_by_others(others: &[Listing], apps: &Applications, today: NaiveDate) -> Option<String> {
    let from = today - Duration::days(QUIET_DAYS - 1);
    let recent = apps.days.iter().filter(|d| **d >= from).count();
    if recent > 0 {
        return Some(format!(
            "同じ会社の別の契約の求人に、この 7 日の応募が {recent} 件あります。便りの文は作っていません。"
        ));
    }
    let unseen = cs_facts::unseen(others.iter(), today);
    let unreadable = others.iter().any(|l| l.status.is_empty());
    (apps.undated > 0 || unseen > 0 || unreadable).then(|| {
        "同じ会社の別の契約の求人に、応募日が分からない応募か、状態や媒体からの取り込みを確かめられない求人があります。便りの文は作っていません。"
            .into()
    })
}

fn judge(listings: &[Listing], apps: &Applications, today: NaiveDate) -> State {
    let no = |m: String| State::No(m);
    let live: Vec<&Listing> = listings.iter().filter(|l| l.status == LIVE).collect();
    if listings.is_empty() {
        return no(
            "この案件に求人票が付いていないため、応募を数えられません。便りの文は作っていません。"
                .into(),
        );
    }
    if live.is_empty() {
        return no(if listings.iter().any(|l| l.status.is_empty()) {
            "状態が読めない求人があり、掲載中の求人があるか分かりません。便りの文は作っていません。"
        } else {
            "掲載中の求人がありません。応募より先に、掲載が止まっていることを確かめてください。便りの文は作っていません。"
        }
        .into());
    }
    let unreadable = listings.iter().filter(|l| l.status.is_empty()).count();
    if unreadable > 0 {
        return no(format!(
            "状態が読めない求人が {unreadable} 件あり、掲載中の件数が分かりません。便りの文は作っていません。"
        ));
    }
    let from = today - Duration::days(QUIET_DAYS - 1);
    let recent = apps.days.iter().filter(|d| **d >= from).count();
    if recent > 0 {
        return no(format!(
            "{}〜{} に応募が {recent} 件あります。便りは要りません。",
            jp_day(from),
            jp_day(today)
        ));
    }
    if apps.undated > 0 {
        return no(format!(
            "応募日の分からない応募が {} 件あり、この 7 日に応募が無いとは言えません。便りの文は作っていません。",
            apps.undated
        ));
    }
    let unseen = cs_facts::unseen(listings.iter(), today);
    if unseen > 0 {
        return no(format!(
            "媒体からの取り込みを確かめられません（掲載中の求人のうち {unseen} 件は、媒体の一覧で最後に見た日が無いか、{} 日（HRハッカーは {} 日）より前です。リクロジは、応募が HubSpot に最後に入った日から 7 日を過ぎています）。応募が 0 件かどうか分からないので、便りの文は作っていません。",
            stop_days("airwork").unwrap_or_default(),
            stop_days("hrh").unwrap_or_default(),
        ));
    }
    let young = live
        .iter()
        .filter(|l| cs_facts::entered_day(l).is_none_or(|d| d > from))
        .count();
    if young == live.len() {
        return no("掲載を始めて 7 日たった求人がまだありません（始めた日が分からない求人も含む）。便りの文は作っていません。".into());
    }
    State::Quiet(Quiet {
        from,
        to: today,
        last: apps.days.iter().max().copied(),
        young,
    })
}

fn assemble(
    task: &FlowTask,
    listings: &[Listing],
    apps: &Applications,
    state: &State,
    customer: &Customer,
    subject: &str,
    body: &str,
) -> FlowDraft {
    let live: Vec<&Listing> = listings.iter().filter(|l| l.status == LIVE).collect();
    let mut draft = FlowDraft {
        id: "mail".into(),
        kind: FlowDraftKind::Mail,
        title: "7 日応募が無いことの便り（顧客あての下書き。表示とコピーだけ）".into(),
        fields: vec![FlowDraftField {
            label: "掲載中の求人".into(),
            current: Some(format!("{} 件（求人 {} 件）", live.len(), listings.len())),
            proposed: None,
            source: "HubSpot の求人票の状態".into(),
        }],
        sources: vec![
            cs_facts::deal_source(task),
            FlowDraftSource {
                label: "案件管理（求人と応募）".into(),
                url: Some(format!("/app/job-copy?deal={}", task.object_id)),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let q = match state {
        State::No(why) => {
            draft.kind = FlowDraftKind::Doc;
            draft.title = "7 日応募が無いことの便り（文は作っていません）".into();
            draft.warnings.push(why.clone());
            return draft;
        }
        State::Quiet(q) => q,
    };
    let last = q.last.map_or_else(
        || "記録のあるご応募はまだありません".to_string(),
        |d| format!("前回のご応募は {}", jp_day(d)),
    );
    draft.fields.push(FlowDraftField {
        label: "最後の応募".into(),
        current: Some(q.last.map_or_else(|| "記録なし".into(), |d| d.to_string())),
        proposed: None,
        source: "HubSpot の応募の応募日（無ければ作成日）".into(),
    });
    if task.title.contains(MAYBE_MISSING) {
        draft.warnings.push(format!(
            "{MAYBE_MISSING}（行の題を見てください）。本当に応募が無いかを確かめてから送ってください。"
        ));
    } else if let Some((item, hubspot)) = (customer.item.as_deref())
        .and_then(|n| short_of(n, customer.contract_start, &apps.days, apps.undated))
    {
        draft.warnings.push(format!(
            "取引の応募数の項目は {item} 件で、HubSpot の応募 {hubspot} 件より多く入っています。HubSpot に入っていない応募が無いかを確かめてから送ってください。"
        ));
    }
    draft.warnings.push(
        "HubSpot に求人票のある媒体だけで数えています。アイデム・ブルルなど、求人票の無い媒体への応募は入っていません。"
            .into(),
    );
    draft.warnings.push(
        "求人の取り込みとは別に、応募の取り込みだけが止まっていることもあります。媒体の応募の画面でも確かめてください。"
            .into(),
    );
    if q.young > 0 {
        draft.warnings.push(format!(
            "掲載中の求人のうち {} 件は、掲載を始めて 7 日たっていないか、始めた日が分かりません。",
            q.young
        ));
    }
    draft.warnings.extend(customer.warnings());
    let mut titles: Vec<String> = live.iter().map(|l| listing_label(l)).collect();
    titles.sort();
    titles.dedup();
    let more = titles.len().saturating_sub(TITLES);
    titles.truncate(TITLES);
    let mut titles = titles
        .iter()
        .map(|t| format!("「{t}」"))
        .collect::<String>();
    if more > 0 {
        titles.push_str(&format!("ほか {more} 件"));
    }
    let (period, n) = (
        format!("{}〜{}", jp_day(q.from), jp_day(q.to)),
        live.len().to_string(),
    );
    let values = [
        ("会社名", customer.company_text()),
        ("担当", customer.owner_text()),
        ("期間", period.as_str()),
        ("掲載中", n.as_str()),
        ("前回の応募", last.as_str()),
        ("求人名", titles.as_str()),
    ];
    draft.body_text = Some(fill(body, &values));
    draft.mail = Some(FlowMail {
        to: customer.to.clone(),
        cc: vec![],
        subject: fill(subject, &values),
    });
    draft
}

#[cfg(test)]
#[path = "cs_contact_tests.rs"]
mod tests;
