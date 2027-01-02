//! D217 掲載を顧客に知らせるメールの文 (J20e)。行の始まりの日より後に掲載中になり、いまも掲載中の求人を並べる。
//!
//! - 送らない (表示とコピーだけ)。AI は呼ばない
//! - 開いたときに HubSpot を読み直し、掲載中の求人が残っていなければ文を作らない

use chrono::NaiveDate;
use serde_json::json;

use super::cs_assigned::parse_day;
use super::cs_facts::{self, entered_day, jp_day, Customer, Listing, LIVE};
use super::settings::{check_text, fill, SettingSpec};
use super::*;

/// 文に並べる求人名の数
const TITLES: usize = 20;

static SUBJECT: SettingSpec = SettingSpec {
    key: "mail_templates.live_notice_subject",
    label: "掲載を知らせるメールの件名",
    default: || json!("求人の掲載を開始しました（{会社名}様）"),
    check: check_text,
};
static BODY: SettingSpec = SettingSpec {
    key: "mail_templates.live_notice",
    label: "掲載を知らせるメールの文面",
    default: || {
        json!(
            "{会社名}\nご担当者様\n\n\
             お世話になっております。{担当} です。\n\n\
             下記の求人 {件数} 件の掲載を開始しましたので、ご報告いたします。\n\n\
             {求人}\n\n\
             内容に直したい所がございましたら、お知らせください。\n\
             ご応募がありましたら、あらためてご連絡いたします。\n\n\
             引き続きよろしくお願いいたします。"
        )
    },
    check: check_text,
};

pub static DRAFTER: LiveNotice = LiveNotice;

pub struct LiveNotice;

impl Drafter for LiveNotice {
    fn id(&self) -> &'static str {
        "live_notice"
    }
    fn label(&self) -> &'static str {
        "掲載を知らせるメール"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J20e"]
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
            let from = parse_day(&task.started_at)
                .ok_or_else(|| DraftError("行の始まりの日を読めませんでした".into()))?;
            let listings = cs_facts::listings(ctx, &task.object_id).await?;
            let new = new_since(&listings, from);
            let customer = if new.is_empty() {
                Customer::default()
            } else {
                cs_facts::customer(ctx, &task.object_id).await?
            };
            let text = |s: &SettingSpec| ctx.setting(s).as_str().unwrap_or_default().to_string();
            Ok(vec![assemble(
                task,
                from,
                &new,
                &customer,
                &text(&SUBJECT),
                &text(&BODY),
            )])
        })
    }
}

/// `from` の日から後に掲載中になった、いまも掲載中の求人 (古い順)
fn new_since(listings: &[Listing], from: NaiveDate) -> Vec<&Listing> {
    let mut out: Vec<&Listing> = (listings.iter())
        .filter(|l| l.status == LIVE && entered_day(l).is_some_and(|d| d >= from))
        .collect();
    out.sort_by(|a, b| (&a.entered_at, &a.id).cmp(&(&b.entered_at, &b.id)));
    out
}

fn media(l: &Listing) -> &'static str {
    match l.media {
        "hrh" => "HRハッカー",
        "airwork" => "AirWork",
        "reclogi" => "リクロジ",
        _ => "媒体を確認してください",
    }
}

fn assemble(
    task: &FlowTask,
    from: NaiveDate,
    new: &[&Listing],
    customer: &Customer,
    subject: &str,
    body: &str,
) -> FlowDraft {
    let mut draft = FlowDraft {
        id: "mail".into(),
        kind: FlowDraftKind::Mail,
        title: "掲載を知らせるメール（顧客あての下書き。表示とコピーだけ）".into(),
        sources: vec![
            FlowDraftSource {
                label: "案件管理（求人）".into(),
                url: Some(format!("/app/job-copy?deal={}", task.object_id)),
                ..Default::default()
            },
            cs_facts::deal_source(task),
        ],
        ..Default::default()
    };
    if new.is_empty() {
        draft.kind = FlowDraftKind::Doc;
        draft.title = "掲載を知らせるメール（文は作っていません）".into();
        draft.warnings.push(format!(
            "{} から後に掲載中になり、いまも掲載中の求人が、この案件に見つかりません。別の契約に付いた求人か、もう掲載が終わった求人かを確かめてください。",
            jp_day(from)
        ));
        return draft;
    }
    let mut lines: Vec<String> = (new.iter().take(TITLES))
        .map(|l| {
            let title = match l.title.trim() {
                "" => "（求人名を確認してください）",
                t => t,
            };
            let day = entered_day(l).map(jp_day).unwrap_or_default();
            format!("・{title}（{}、{day}）", media(l))
        })
        .collect();
    if new.len() > TITLES {
        lines.push(format!("・ほか {} 件", new.len() - TITLES));
    }
    draft.warnings.push(
        "掲載中になった日は HubSpot の記録の日です。媒体で実際に見えているかを確かめてから送ってください。"
            .into(),
    );
    draft.warnings.push(
        "掲載し直した求人・載せ替えた求人も入っています。もう知らせたものは消してください。".into(),
    );
    draft.warnings.extend(customer.warnings());
    let count = new.len().to_string();
    let list = lines.join("\n");
    let values = [
        ("会社名", customer.company_text()),
        ("担当", customer.owner_text()),
        ("件数", count.as_str()),
        ("求人", list.as_str()),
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
mod tests {
    //! 値はすべて架空。
    use super::super::listing_status::ListingRow;
    use super::*;

    fn listing(id: &str, status: &str, at: &str) -> Listing {
        Listing {
            row: ListingRow {
                id: id.into(),
                title: format!("架空の求人{id}"),
                status: status.into(),
                entered_at: at.into(),
                ..Default::default()
            },
            seen: None,
            media: "hrh",
        }
    }

    #[test]
    fn 始まりの日から後に掲載中になった求人だけを文に並べる() {
        let all = [
            listing("1", LIVE, "2027-01-05T14:59:00Z"), // 日本時間 1/5
            listing("2", LIVE, "2027-01-05T15:00:00Z"), // 日本時間 1/6
            listing("3", "公開終了", "2027-01-07T00:00:00Z"),
            listing("4", LIVE, "2027-01-04T00:00:00Z"),
        ];
        let from = NaiveDate::from_ymd_opt(2027, 1, 5).unwrap();
        let new = new_since(&all, from);
        let ids: Vec<&str> = new.iter().map(|l| l.id.as_str()).collect();
        assert_eq!(ids, ["1", "2"]);
        let task = FlowTask {
            object_id: "7001".into(),
            ..crate::flow::drafts_tests::task("7001")
        };
        let text = |s: &SettingSpec| (s.default)().as_str().unwrap().to_string();
        let d = assemble(
            &task,
            from,
            &new,
            &Customer::default(),
            &text(&SUBJECT),
            &text(&BODY),
        );
        let body = d.body_text.unwrap();
        assert!(body.contains("求人 2 件"), "{body}");
        assert!(
            body.contains("・架空の求人1（HRハッカー、1月5日）"),
            "{body}"
        );
        assert!(!body.contains('{'), "{body}");
        // 掲載中の求人が残っていなければ、文を作らない
        let d = assemble(&task, from, &[], &Customer::default(), "", "");
        assert!(d.body_text.is_none() && d.mail.is_none());
        assert!(d.would_send.is_empty() && d.would_write.is_empty());
    }
}
