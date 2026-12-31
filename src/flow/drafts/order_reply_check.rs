//! 6-5 申込書を送って 2 営業日、返事が無い (J10c)。
//!
//! 申込書を送った日は HR_HR 側の記録 (`flow_records` の `order_sent`) にある。入れるのは申込書の準備 (J10) の画面。
//! ここに出すのは、顧客に確かめる文 (表示とコピーだけ) と、クラウドサインで見る所の手順。
//!
//! ## やらないこと
//! - 送らない (メールもクラウドサインのリマインドも、押すのは人)
//! - HubSpot に書かない。クラウドサインを読まない (締結を読むのは 4-1 の部品)
//! - AI を呼ばない

use serde_json::{json, Value};

use super::meeting_followup::contact_emails;
use super::meeting_followup::meeting_note::prop;
use super::order_prep::{company_names, sent_record, SentRecord};
use super::settings::SettingSpec;
use super::*;
use crate::flow::FlowObjectType;

pub static DRAFTER: OrderReplyCheck = OrderReplyCheck;

/// 文の中で差し替える印
const COMPANY: &str = "{会社名}";
const SENT_DAY: &str = "{送った日}";

static SUBJECT: SettingSpec = SettingSpec {
    key: "order_reply_check.subject",
    label: "申込書の確かめのメールの件名",
    default: || json!("お申込書のご確認のお願い"),
    check: |v| check_text(v, 100),
};

static BODY: SettingSpec = SettingSpec {
    key: "order_reply_check.body",
    label: "申込書の確かめのメールの本文（{会社名}・{送った日} を差し替えます）",
    default: || {
        json!("{会社名}\nご担当者様\n\nお世話になっております。\n{送った日}にお送りしたお申込書（電子契約）について、ご確認の状況はいかがでしょうか。\nメールが届いていない、内容にご不明な点がある、などございましたらお知らせください。\n\nどうぞよろしくお願いいたします。")
    },
    check: |v| check_text(v, 2000),
};

static CLOUDSIGN_URL: SettingSpec = SettingSpec {
    key: "order_reply_check.cloudsign_url",
    label: "クラウドサインの送った書類の一覧の URL",
    default: || json!(""),
    check: check_url,
};

fn check_text(v: &Value, max: usize) -> Result<(), String> {
    match v.as_str().map(str::trim) {
        Some(s) if !s.is_empty() && s.chars().count() <= max => Ok(()),
        _ => Err(format!("1〜{max} 文字の文にしてください")),
    }
}

fn check_url(v: &Value) -> Result<(), String> {
    match v.as_str().map(str::trim) {
        Some("") => Ok(()),
        Some(s)
            if s.starts_with("https://") && !s.contains(char::is_whitespace) && s.len() <= 500 =>
        {
            Ok(())
        }
        _ => Err("空か、https:// で始まる URL にしてください".into()),
    }
}

pub struct OrderReplyCheck;

impl Drafter for OrderReplyCheck {
    fn id(&self) -> &'static str {
        "order_reply_check"
    }
    fn label(&self) -> &'static str {
        "申込書の返事の確かめ"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J10c"]
    }
    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![&SUBJECT, &BODY, &CLOUDSIGN_URL]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            if task.object_type != FlowObjectType::Deal || task.object_id.is_empty() {
                return Ok(vec![]);
            }
            let hs = ctx.hubspot()?;
            let deal = hs
                .get_object("deals", &task.object_id, &["dealname", "company_name"])
                .await?;
            let mut problems = Vec::new();
            // 会社名は取引の社名、無ければ紐づく会社が 1 社のときだけその名前
            let company = match prop(&deal, "company_name") {
                Some(n) => Some(n.to_string()),
                None => match company_names(ctx, &task.object_id).await {
                    Ok(v) if v.len() == 1 => Some(v[0].clone()),
                    Ok(v) if v.is_empty() => None,
                    Ok(_) => {
                        problems.push("取引の社名が空で、紐づく会社が 2 社以上あります。文の会社名を入れてください".to_string());
                        None
                    }
                    Err(e) => {
                        problems.push(format!("会社の名前を読めませんでした（{}）", e.0));
                        None
                    }
                },
            };
            let recipients = contact_emails(ctx, &task.object_id).await;
            let input = Input {
                company,
                sent: sent_record(ctx),
                recipients,
                subject: str_setting(ctx, &SUBJECT),
                body: str_setting(ctx, &BODY),
                cloudsign_url: str_setting(ctx, &CLOUDSIGN_URL),
                hubspot_url: task.hubspot_url.clone(),
            };
            let mut drafts = assemble(&input);
            if let Some(d) = drafts.first_mut() {
                d.warnings.extend(problems);
            }
            Ok(drafts)
        })
    }
}

fn str_setting(ctx: &DraftCtx, spec: &SettingSpec) -> String {
    ctx.setting(spec).as_str().unwrap_or("").trim().to_string()
}

/// 組み立てに使うもの (読むのは build、組み立ては純粋)
#[derive(Debug, Clone)]
struct Input {
    company: Option<String>,
    sent: SentRecord,
    recipients: Result<Vec<String>, DraftError>,
    subject: String,
    body: String,
    cloudsign_url: String,
    hubspot_url: String,
}

fn assemble(input: &Input) -> Vec<FlowDraft> {
    let mut warnings = Vec::new();
    let company = match &input.company {
        Some(c) => c.clone(),
        None => {
            warnings
                .push("会社名が分からないため、文の会社名は「（会社名）」のままです".to_string());
            "（会社名）".to_string()
        }
    };
    let sent_day = match &input.sent {
        SentRecord::Sent { day, .. } => format!("{}月{}日", day.format("%-m"), day.format("%-d")),
        other => {
            warnings.push(match other {
                SentRecord::Unread => "申込書を送った記録を読めませんでした。送った日は文に入れていません".to_string(),
                SentRecord::Unreadable => "申込書を送った記録が日付として読めません。送った日は文に入れていません".to_string(),
                _ => "申込書を送った記録がありません（取り消されたのかもしれません）。送った日は文に入れていません".to_string(),
            });
            "（送った日）".to_string()
        }
    };
    let to = match &input.recipients {
        Ok(list) if list.len() == 1 => list.clone(),
        Ok(list) if list.is_empty() => {
            warnings.push("取引に紐づくコンタクトにメールアドレスがありません。宛先は申込書を送った相手を入れてください".to_string());
            Vec::new()
        }
        Ok(list) => {
            warnings.push(format!(
                "取引に紐づくコンタクトのメールが {} 件あります。宛先は申込書を送った相手を選んで入れてください",
                list.len()
            ));
            Vec::new()
        }
        Err(e) => {
            warnings.push(format!("コンタクトのメールを読めませんでした（{}）。宛先は申込書を送った相手を入れてください", e.0));
            Vec::new()
        }
    };
    let body = input
        .body
        .replace(COMPANY, &company)
        .replace(SENT_DAY, &sent_day);

    let mut sources = Vec::new();
    if input.hubspot_url.starts_with("https://") {
        sources.push(FlowDraftSource {
            label: "取引（HubSpot）".into(),
            url: Some(input.hubspot_url.clone()),
            ..Default::default()
        });
    }
    let sent_source = FlowDraftSource {
        label: "申込書を送った記録（HR_HR）".into(),
        quote: Some(input.sent.text()),
        ..Default::default()
    };
    sources.push(sent_source.clone());

    let mail = FlowDraft {
        id: "mail".into(),
        kind: FlowDraftKind::Mail,
        title: "顧客に申込書の確かめをする文".into(),
        body_text: Some(body),
        mail: Some(FlowMail {
            to,
            cc: vec![],
            subject: input.subject.clone(),
        }),
        sources,
        warnings,
        ..Default::default()
    };

    // クラウドサインで見る所
    let mut steps = Vec::new();
    let mut cs_warnings = Vec::new();
    let mut cs_sources = vec![sent_source];
    if input.cloudsign_url.is_empty() {
        steps.push("1. クラウドサインを開き、送った書類の一覧を出します".to_string());
        cs_warnings.push(
            "クラウドサインの送った書類の一覧の URL が設定されていません（設定 order_reply_check.cloudsign_url）"
                .to_string(),
        );
    } else {
        steps.push(format!(
            "1. クラウドサインの送った書類の一覧を開きます: {}",
            input.cloudsign_url
        ));
        cs_sources.insert(
            0,
            FlowDraftSource {
                label: "クラウドサインの送った書類の一覧".into(),
                url: Some(input.cloudsign_url.clone()),
                ..Default::default()
            },
        );
    }
    steps.push(format!(
        "2. 送った日（{sent_day}）のころの書類から、相手先が「{company}」のものを探します"
    ));
    steps.push("3. 書類の状態を見ます。".to_string());
    steps.push("・相手がまだ確認していない: 上の文で顧客に確かめます（送るのは人）".to_string());
    steps.push("・締結している: 下の「申込書が返った日」を入れます。業務管理部に、返った申込書の確かめの行が出ます".to_string());
    steps.push("・取り消し・差し戻し・見つからない: 申込書を送り直し、申込書の準備の画面で送った日を入れ直します".to_string());
    let check = FlowDraft {
        id: "cloudsign".into(),
        kind: FlowDraftKind::Checklist,
        title: "クラウドサインで見る所".into(),
        body_text: Some(steps.join("\n")),
        sources: cs_sources,
        warnings: cs_warnings,
        ..Default::default()
    };
    vec![mail, check]
}

#[cfg(test)]
#[path = "order_reply_check_tests.rs"]
mod tests;
