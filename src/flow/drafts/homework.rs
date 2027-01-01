//! D218 顧客の宿題を催促するメールの文 (J20f)。議事の「顧客の約束」のうち、期限を過ぎたものを並べる。
//!
//! - 送らない (表示とコピーだけ)。AI は呼ばない
//! - 約束の文は、MTG の前の知らせ (ADR-048) と同じ記録・同じ伏せ方のもの。届いたかは記録から分からないので、人が確かめる

use chrono::NaiveDate;
use serde_json::json;

use super::cs_facts::{self, jp_day, Customer};
use super::settings::{check_text, fill, SettingSpec};
use super::*;
use crate::flow::detect::BusinessCalendar;
use crate::flow::external::ExternalPromise;
use crate::flow::worker::FlowState;
use crate::handlers::job_copy_live::{
    applicant_reasons::mask_personal_details, deal_access, mtg_promises,
};

static SUBJECT: SettingSpec = SettingSpec {
    key: "mail_templates.homework_subject",
    label: "宿題を催促するメールの件名",
    default: || json!("お願いしている件のご確認（{会社名}様）"),
    check: check_text,
};
static BODY: SettingSpec = SettingSpec {
    key: "mail_templates.homework",
    label: "宿題を催促するメールの文面",
    default: || {
        json!(
            "{会社名}\nご担当者様\n\n\
             お世話になっております。{担当} です。\n\n\
             先日のお打ち合わせでお願いしておりました下記の件につきまして、\n\
             その後のご状況はいかがでしょうか。\n\n\
             {宿題}\n\n\
             行き違いでお送りいただいておりましたら、ご容赦ください。\n\
             ご不明な点がございましたら、お気軽にお知らせください。\n\n\
             どうぞよろしくお願いいたします。"
        )
    },
    check: check_text,
};

pub static DRAFTER: Homework = Homework;

pub struct Homework;

impl Drafter for Homework {
    fn id(&self) -> &'static str {
        "homework"
    }
    fn label(&self) -> &'static str {
        "宿題を催促するメール"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J20f"]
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
            let from = super::cs_assigned::parse_day(&task.started_at)
                .ok_or_else(|| DraftError("行の始まりの日を読めませんでした".into()))?;
            let service = deal_access::registered()
                .ok_or_else(|| DraftError("案件管理の読み取りがまだ始まっていません".into()))?;
            let (promises, _) = mtg_promises(&service, Some(&task.object_id), None)
                .await
                .ok()
                .flatten()
                .ok_or_else(|| {
                    DraftError(
                        "議事の約束を読めませんでした。少し待ってから作り直してください".into(),
                    )
                })?;
            let cal = FlowState::global().calendar(ctx.audit.as_ref()).await;
            let late = late(&promises, from, ctx.now.date_naive(), &cal);
            let customer = if late.is_empty() {
                Customer::default()
            } else {
                cs_facts::customer(ctx, &task.object_id).await?
            };
            let text = |s: &SettingSpec| ctx.setting(s).as_str().unwrap_or_default().to_string();
            Ok(vec![assemble(
                task,
                &late,
                &customer,
                &text(&SUBJECT),
                &text(&BODY),
            )])
        })
    }
}

/// 催促する日が行の始まりから今日までの約束 (古い順。同じ約束は 1 つ)
fn late<'a>(
    promises: &'a [ExternalPromise],
    from: NaiveDate,
    today: NaiveDate,
    cal: &BusinessCalendar,
) -> Vec<&'a ExternalPromise> {
    let mut out: Vec<(NaiveDate, &ExternalPromise)> = (promises.iter())
        .filter_map(|p| Some((p.remind_on(cal)?, p)))
        .filter(|(on, _)| (from..=today).contains(on))
        .collect();
    out.sort_by(|a, b| (a.0, &a.1.mark).cmp(&(b.0, &b.1.mark)));
    out.dedup_by(|a, b| a.1.mark == b.1.mark);
    out.into_iter().map(|(_, p)| p).collect()
}

fn assemble(
    task: &FlowTask,
    late: &[&ExternalPromise],
    customer: &Customer,
    subject: &str,
    body: &str,
) -> FlowDraft {
    let mut draft = FlowDraft {
        id: "mail".into(),
        kind: FlowDraftKind::Mail,
        title: "宿題を催促するメール（顧客あての下書き。表示とコピーだけ）".into(),
        sources: vec![
            FlowDraftSource {
                label: "MTG の前に".into(),
                url: Some("/app/mtg-reminder".into()),
                ..Default::default()
            },
            cs_facts::deal_source(task),
        ],
        ..Default::default()
    };
    if late.is_empty() {
        draft.kind = FlowDraftKind::Doc;
        draft.title = "宿題を催促するメール（文は作っていません）".into();
        draft.warnings.push(
            "期限を過ぎた「顧客の約束」が、いまの記録に見つかりません（新しい議事が入ったか、文が直された可能性があります）。"
                .into(),
        );
        return draft;
    }
    let day =
        |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").map_or_else(|_| s.to_string(), jp_day);
    let lines: Vec<String> = (late.iter())
        .map(|p| {
            let due = match &p.due {
                Some(d) => format!("{}まで", day(d)),
                None => format!("{}のお打ち合わせ", day(&p.said_on)),
            };
            format!("・{}（{due}）", mask_personal_details(&p.text))
        })
        .collect();
    draft.warnings.push(
        "もう届いていないかを、メール・電話・資料で確かめてから送ってください。記録からは分かりません。".into(),
    );
    draft.warnings.push(
        "お願いした内容は、議事（AI が書いた記録）の文のままです。言い方を直し、社内の話・応募者の名前が入っていないか確かめてください。"
            .into(),
    );
    draft.fields = (late.iter())
        .filter_map(|p| {
            Some(FlowDraftField {
                label: format!("発言の引用（{}）", p.origin()),
                current: Some(p.quote.clone()?),
                proposed: None,
                source: p.origin(),
            })
        })
        .collect();
    draft.warnings.extend(customer.warnings());
    let list = lines.join("\n");
    let values = [
        ("会社名", customer.company_text()),
        ("担当", customer.owner_text()),
        ("宿題", list.as_str()),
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
pub(super) fn draft_for_test(
    task: &FlowTask,
    promises: &[ExternalPromise],
    from: NaiveDate,
    today: NaiveDate,
) -> FlowDraft {
    let text = |s: &SettingSpec| (s.default)().as_str().unwrap().to_string();
    assemble(
        task,
        &late(promises, from, today, &BusinessCalendar::default()),
        &Customer::default(),
        &text(&SUBJECT),
        &text(&BODY),
    )
}

#[cfg(test)]
mod tests {
    //! 値はすべて架空。
    use super::*;
    use crate::flow::external::ExternalWho;

    #[test]
    fn 期限を過ぎた宿題だけを文に並べる() {
        let p = |due: &str, mark: &str| ExternalPromise {
            deal_id: "7001".into(),
            deal_name: "架空取引".into(),
            text: format!("写真{mark}を送る"),
            who: ExternalWho::Customer,
            due: Some(due.into()),
            said_on: "2027-01-04".into(),
            from_minutes: true,
            evidence: None,
            event: false,
            old: false,
            due_next_mtg: false,
            mark: mark.into(),
            quote: None,
            link: None,
            link_label: String::new(),
            stale: None,
            assignee: None,
            as_of: None,
        };
        let task = crate::flow::drafts_tests::task("7001");
        let day = |d| NaiveDate::from_ymd_opt(2027, 1, d).unwrap();
        let list = [p("2027-01-05", "A"), p("2027-01-20", "B")];
        let d = draft_for_test(&task, &list, day(6), day(7));
        let body = d.body_text.unwrap();
        assert!(body.contains("・写真Aを送る（1月5日まで）"), "{body}");
        assert!(!body.contains("写真B") && !body.contains('{'), "{body}");
        assert!(d.would_send.is_empty() && d.would_write.is_empty());
        // 残っていなければ文を作らない
        let d = draft_for_test(&task, &list[1..], day(6), day(7));
        assert!(d.body_text.is_none() && d.mail.is_none());
    }
}
