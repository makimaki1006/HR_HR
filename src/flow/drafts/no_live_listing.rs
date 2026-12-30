//! 6-2 運用中なのに掲載中の求人が 0 件になった案件 (J22b)。何がいつ終わったかと、顧客に確かめる文の下書き。
//!
//! - 送らない・掲載しない (媒体の操作は人)
//! - 求人の状態が 1 件でも読めなければ「0 件」と言わず、文も作らない
//! - 終わって 48 時間たっていない求人・同じ会社の別の契約に掲載中の求人があるときも、文を作らない
//! - 開いた時点で数え直す。もう掲載中の求人があれば、文は出さない

use chrono::{DateTime, Duration, FixedOffset, NaiveDate};
use serde_json::json;

use super::cs_facts::{self, entered_day, jp_day, Customer, Listing, ENDED, LIVE};
use super::listing_status::listing_label;
use super::settings::{check_text, fill, SettingSpec};
use super::*;
use crate::flow::detect::parse_hubspot_time;

/// 一覧に並べる求人の数 (新しく終わったものから)
const SHOWN: usize = 10;
/// 媒体の一覧から消えただけの終了は後で取り消されることがあるので、これだけ待つ (案件管理の「掲載の動き」と同じ)
const CONFIRM_HOURS: i64 = 48;
const MEDIA_NOTE: &str =
    "HubSpot に求人票のある媒体だけで見ています。アイデム・ブルルなど、求人票の無い媒体の掲載は分かりません。";

static SUBJECT: SettingSpec = SettingSpec {
    key: "mail_templates.no_live_listing_subject",
    label: "掲載中の求人が 0 件のときの確認メールの件名",
    default: || json!("求人の掲載についてのご確認（{会社名}様）"),
    check: check_text,
};
static BODY: SettingSpec = SettingSpec {
    key: "mail_templates.no_live_listing",
    label: "掲載中の求人が 0 件のときの確認メールの文面",
    default: || {
        json!(
            "{会社名}\nご担当者様\n\n\
             お世話になっております。{担当} です。\n\n\
             貴社の求人は {最後の日} で掲載が終わっており、現在掲載中の求人がございません。\n\
             掲載を再開するか、内容を見直して新しい求人を出すか、ご意向をお聞かせいただけますでしょうか。\n\n\
             どうぞよろしくお願いいたします。"
        )
    },
    check: check_text,
};

pub static DRAFTER: NoLiveListing = NoLiveListing;

pub struct NoLiveListing;

impl Drafter for NoLiveListing {
    fn id(&self) -> &'static str {
        "no_live_listing"
    }
    fn label(&self) -> &'static str {
        "掲載中の求人が 0 件"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J22b"]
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
            let listings = cs_facts::listings(ctx, &task.object_id).await?;
            let mut end = last_end(&listings, ctx.now);
            if end.is_ok() {
                let others = cs_facts::sibling_listings(ctx, &task.object_id, &listings).await;
                if let Some(why) = blocked_by_others(others) {
                    end = Err(why);
                }
            }
            let customer = match end {
                Ok(_) => Some(cs_facts::customer(ctx, &task.object_id).await?),
                Err(_) => None,
            };
            let text = |s: &SettingSpec| ctx.setting(s).as_str().unwrap_or_default().to_string();
            Ok(assemble(
                task,
                &listings,
                end,
                customer.as_ref(),
                &text(&SUBJECT),
                &text(&BODY),
            ))
        })
    }
}

/// 最後に掲載が終わった日。顧客に確かめる文を作れないときは、その理由
fn last_end(listings: &[Listing], now: DateTime<FixedOffset>) -> Result<NaiveDate, String> {
    let live = listings.iter().filter(|l| l.status == LIVE).count();
    let unknown = listings.iter().filter(|l| l.status.is_empty()).count();
    if live > 0 {
        return Err(format!(
            "いまは掲載中の求人が {live} 件あります。確認のメールは要りません。"
        ));
    }
    if unknown > 0 {
        return Err(format!(
            "状態が読めない求人が {unknown} 件あり、掲載中が 0 件とは言えません。メールの文は作っていません。"
        ));
    }
    let ended = || listings.iter().filter(|l| l.status == ENDED);
    let fresh = ended()
        .filter(|l| {
            parse_hubspot_time(&l.entered_at)
                .is_none_or(|t| now - t < Duration::hours(CONFIRM_HOURS))
        })
        .count();
    if fresh > 0 {
        return Err(format!(
            "終わってから 48 時間たっていないか、終わった時刻が分からない求人が {fresh} 件あります。後で掲載中に戻ることがあるので、メールの文は作っていません。"
        ));
    }
    ended()
        .filter_map(|l| entered_day(l))
        .max()
        .ok_or_else(|| {
            "掲載が終わった日の記録がありません（求人票が無いか、まだ一度も公開していません）。メールの文は作っていません。"
                .into()
        })
}

/// 同じ会社の別の契約の求人のせいで、メールを出せない理由
fn blocked_by_others(others: Result<Vec<Listing>, DraftError>) -> Option<String> {
    let others = match others {
        Ok(o) => o,
        Err(e) => {
            return Some(format!(
                "同じ会社の別の契約に掲載中の求人があるか分かりません（{}）。",
                e.0
            ))
        }
    };
    let live = others.iter().filter(|l| l.status == LIVE).count();
    let unknown = others.iter().filter(|l| l.status.is_empty()).count();
    if live > 0 {
        return Some(format!(
            "同じ会社の別の契約に、掲載中の求人が {live} 件あります。メールの文は作っていません。"
        ));
    }
    (unknown > 0).then(|| {
        format!("同じ会社の別の契約に、状態が読めない求人が {unknown} 件あります。メールの文は作っていません。")
    })
}

fn assemble(
    task: &FlowTask,
    listings: &[Listing],
    end: Result<NaiveDate, String>,
    customer: Option<&Customer>,
    subject: &str,
    body: &str,
) -> Vec<FlowDraft> {
    let mut rows: Vec<&Listing> = listings.iter().collect();
    rows.sort_by_key(|l| std::cmp::Reverse(entered_day(l)));
    let mut warnings = vec![MEDIA_NOTE.to_string()];
    if let Err(why) = &end {
        warnings.push(why.clone());
    }
    if rows.len() > SHOWN {
        warnings.push(format!(
            "求人が {} 件あります。状態が変わった日の新しい {SHOWN} 件だけ出しています。",
            rows.len()
        ));
    }
    let list = FlowDraft {
        id: "listings".into(),
        kind: FlowDraftKind::Checklist,
        title: "求人の状態".into(),
        body_text: Some(
            "・終わったのは顧客の希望か、掲載の期限切れか、媒体の都合かを確かめる\n\
             ・続けるなら、同じ求人を再び掲載するか、内容を見直した求人を出す\n\
             ・掲載は人が媒体で行う（ここからは掲載しません）"
                .into(),
        ),
        fields: rows
            .iter()
            .take(SHOWN)
            .map(|l| FlowDraftField {
                label: format!("{}（求人 {}）", listing_label(l), l.id),
                current: Some(format!(
                    "{}{}",
                    if l.status.is_empty() {
                        "状態が読めません"
                    } else {
                        &l.status
                    },
                    entered_day(l).map_or_else(String::new, |d| format!("（{d} から）"))
                )),
                proposed: None,
                source: "HubSpot の求人票の状態".into(),
            })
            .collect(),
        sources: vec![
            cs_facts::deal_source(task),
            FlowDraftSource {
                label: "案件管理（求人の一覧）".into(),
                url: Some(format!("/app/job-copy?deal={}", task.object_id)),
                ..Default::default()
            },
        ],
        warnings,
        ..Default::default()
    };
    let (Ok(end), Some(customer)) = (end, customer) else {
        return vec![list];
    };
    let end = jp_day(end);
    let values = [
        ("会社名", customer.company_text()),
        ("担当", customer.owner_text()),
        ("最後の日", end.as_str()),
    ];
    let mut warnings = vec![
        "顧客の希望で止めている・採用が決まって終えた場合は送らないでください。".to_string(),
        MEDIA_NOTE.to_string(),
    ];
    warnings.extend(customer.warnings());
    let mail = FlowDraft {
        id: "mail".into(),
        kind: FlowDraftKind::Mail,
        title: "掲載の再開を確かめるメール（顧客あての下書き。表示とコピーだけ）".into(),
        body_text: Some(fill(body, &values)),
        mail: Some(FlowMail {
            to: customer.to.clone(),
            cc: vec![],
            subject: fill(subject, &values),
        }),
        warnings,
        ..Default::default()
    };
    vec![list, mail]
}

#[cfg(test)]
pub(super) fn assemble_for_test(
    task: &FlowTask,
    listings: &[Listing],
    others: Result<Vec<Listing>, DraftError>,
    now: DateTime<FixedOffset>,
    customer: Option<&Customer>,
) -> Vec<FlowDraft> {
    let end = last_end(listings, now).and_then(|d| blocked_by_others(others).map_or(Ok(d), Err));
    assemble(
        task,
        listings,
        end,
        customer,
        (SUBJECT.default)().as_str().unwrap(),
        (BODY.default)().as_str().unwrap(),
    )
}
