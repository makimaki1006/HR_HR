//! 6-2 初回 MTG の会議と案内 (J17b・J19e・J19d・J19・J19b、D100)。
//!
//! 1. CS が、顧客の返信を見て決まった日時を入れる (HR_HR の記録 `first_mtg_at`)
//! 2. その日時で、Zoom の会議を作る案と、顧客への案内の文を出す
//! 3. 予定日の記録 (`first_mtg_date`) を入れると、案内の「やること」が消える
//!
//! - 会議を作るのは人が押したときだけ。スイッチ `FLOW_ZOOM_CREATE_FIRST_MTG` は既定 off
//! - 案内の文は表示とコピーだけ。カレンダーに予定を入れない。HubSpot に書かない
//! - 顧客が日時を選ぶ画面は作らない

use std::sync::Arc;

use chrono::{DateTime, FixedOffset, NaiveDateTime, TimeZone};
use serde_json::{json, Value};

use super::cs_assigned::{contact_emails, first_company, owner_name_of, resolve};
use super::settings::{check_text, fill, SettingSpec};
use super::switch::{FlowSwitch, FlowSwitchMode, Switch};
use super::*;
use crate::flow::actions::FlowActionState;
use crate::flow::detect::jst;
use crate::flow::records::{date_time, FIRST_MTG_AT, FIRST_MTG_DATE};
use crate::flow::zoom_meeting::{self, MeetingCreator, MeetingError, MeetingRequest};
use crate::hubspot::{deep_link, RecordType};

/// 初回 MTG の会議を作るスイッチ (商談の会議とは別に開けられる)
pub static CREATE_ZOOM: Switch = Switch::button("FLOW_ZOOM_CREATE_FIRST_MTG");
const URL_BLANK: &str = "（会議の URL を入れてください）";

static SUBJECT: SettingSpec = SettingSpec {
    key: "mail_templates.first_meeting_subject",
    label: "初回 MTG の案内の件名",
    default: || json!("初回お打ち合わせのご案内（{日時}）"),
    check: check_text,
};
static BODY: SettingSpec = SettingSpec {
    key: "mail_templates.first_meeting",
    label: "初回 MTG の案内の文面",
    default: || {
        json!(
            "{会社名}\nご担当者様\n\n\
             お世話になっております。{担当} です。\n\
             初回のお打ち合わせの日時が決まりましたので、ご案内いたします。\n\n\
             日時：{日時}（{長さ} 分）\n\
             会議の URL：{会議URL}\n\n\
             当日までに、次のものをご用意いただけますと幸いです。\n\
             ・募集したい職種と人数、入社してほしい時期\n\
             ・今お使いの求人票（あれば）\n\
             ・職場の写真（あれば）\n\n\
             日時のご変更がございましたら、このメールへのご返信にてお知らせください。\n\
             どうぞよろしくお願いいたします。"
        )
    },
    check: check_text,
};

pub static DRAFTER: FirstMeeting = FirstMeeting {
    creator: None,
    mode: None,
};

pub struct FirstMeeting {
    /// 会議を作る口 (試験で差し替える)。無ければ Zoom
    creator: Option<Arc<dyn MeetingCreator>>,
    /// スイッチの値 (試験で固定する)。無ければ環境変数
    mode: Option<FlowSwitchMode>,
}

impl FirstMeeting {
    fn mode(&self) -> FlowSwitchMode {
        self.mode.unwrap_or_else(|| CREATE_ZOOM.mode())
    }
}

/// 下書きの材料
#[derive(Debug, Clone, Default, PartialEq)]
struct Inputs {
    at: Option<NaiveDateTime>,
    recorded_day: Option<String>,
    unread: bool,
    host_id: Option<String>,
    host_name: Option<String>,
    host_has_email: bool,
    company: Option<String>,
    to: Vec<String>,
    to_truncated: bool,
    minutes: u32,
    subject: String,
    body: String,
}

impl Drafter for FirstMeeting {
    fn id(&self) -> &'static str {
        "first_meeting"
    }
    fn label(&self) -> &'static str {
        "初回 MTG の日時・会議・案内"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J17b", "J19e", "J19d", "J19", "J19b"]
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
            if task.object_type != super::super::FlowObjectType::Deal || task.object_id.is_empty() {
                return Err(DraftError(
                    "この下書きは取引の「やること」にだけ出せます".into(),
                ));
            }
            let record = |kind: &str| {
                ctx.records
                    .iter()
                    .find(|r| r.kind == kind && r.sub_id.is_empty())
                    .map(|r| r.value.clone())
            };
            let text = |s: &SettingSpec| ctx.setting(s).as_str().unwrap_or_default().to_string();
            let mut input = Inputs {
                at: record(FIRST_MTG_AT).as_deref().and_then(date_time),
                recorded_day: record(FIRST_MTG_DATE),
                unread: ctx.unread,
                minutes: resolve(ctx).slots.minutes,
                subject: text(&SUBJECT),
                body: text(&BODY),
                ..Default::default()
            };
            // 日時がまだなら、見せる文も会議も無いので HubSpot を読まない
            if input.at.is_some() {
                let hs = ctx.hubspot()?;
                let (deal, assoc) = hs
                    .get_object_with_associations(
                        "deals",
                        &task.object_id,
                        &["consultant"],
                        &["contacts", "companies"],
                    )
                    .await?;
                input.company = first_company(hs, &assoc).await?;
                (input.to, input.to_truncated) = contact_emails(hs, &assoc).await?;
                input.host_id = deal
                    .properties
                    .get("consultant")
                    .cloned()
                    .flatten()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                if let Some(id) = &input.host_id {
                    match hs.owner_by_id(id, false).await {
                        Ok(o) => {
                            input.host_name = owner_name_of(&o);
                            input.host_has_email = email_of(&o).is_some();
                        }
                        Err(HubSpotError::NotFound) => {}
                        Err(e) => return Err(e.into()),
                    }
                }
            }
            let made = input
                .at
                .and_then(|at| ctx.action(self.id(), &meeting_id("zoom", start_of(at)?)))
                .filter(|a| a.state == FlowActionState::Done)
                .map(|a| a.result.clone());
            Ok(assemble(
                task,
                &input,
                made.as_deref(),
                FlowSwitch {
                    name: CREATE_ZOOM.name.to_string(),
                    mode: self.mode(),
                },
                ctx.now,
            ))
        })
    }

    fn send<'a>(
        &'a self,
        _task: &'a FlowTask,
        draft: &'a FlowDraft,
        item: &'a WouldSend,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, SendOutcome> {
        Box::pin(async move {
            let failed = |m: &str| SendOutcome::Failed(m.to_string());
            if self.mode() == FlowSwitchMode::Off {
                return failed("会議を作るスイッチが off です（作りません）");
            }
            match ctx.action(self.id(), &draft.id) {
                Some(a) if a.state == FlowActionState::Done => {
                    return SendOutcome::Done(a.result.clone())
                }
                Some(a) if a.state == FlowActionState::Unknown => {
                    return SendOutcome::Unknown(
                        "前に作ったかどうか分かりません。Zoom の予定で確かめてください".into(),
                    )
                }
                _ => {}
            }
            let s = |k: &str| item.data[k].as_str();
            let (Some(host), Some(topic), Some(start), Some(minutes)) = (
                s("owner_id"),
                s("topic"),
                s("start").and_then(|v| DateTime::parse_from_rfc3339(v).ok()),
                item.data["minutes"]
                    .as_u64()
                    .and_then(|m| u32::try_from(m).ok()),
            ) else {
                return failed("会議の案の値が読めません");
            };
            if start <= ctx.now {
                return failed("日時が過ぎているので作っていません");
            }
            let Ok(hs) = ctx.hubspot() else {
                return failed("HubSpot の鍵がありません");
            };
            // ホストのメールは画面に出さないので、担当者の番号から引き直す
            let Some(host_email) = hs
                .owner_by_id(host, false)
                .await
                .ok()
                .as_ref()
                .and_then(email_of)
            else {
                return failed("ホストにする人のメールが HubSpot で読めませんでした");
            };
            let Some(creator) = self.creator.clone().or_else(zoom_meeting::from_env) else {
                return failed("Zoom の鍵がありません");
            };
            let req = MeetingRequest {
                host_email,
                topic: topic.to_string(),
                start,
                minutes,
            };
            match creator.create_or_find(&req).await {
                Ok(m) => SendOutcome::Done(m.join_url),
                Err(MeetingError::NotConfigured) => failed("Zoom の鍵がありません"),
                Err(MeetingError::Rejected(m)) => SendOutcome::Failed(m),
                Err(MeetingError::Unknown(m)) => SendOutcome::Unknown(m),
            }
        })
    }
}

fn email_of(owner: &Value) -> Option<String> {
    owner["email"]
        .as_str()
        .map(|s| s.trim().to_string())
        .filter(|s| s.contains('@'))
}

/// 日本時間の開始時刻
fn start_of(at: NaiveDateTime) -> Option<DateTime<FixedOffset>> {
    jst().from_local_datetime(&at).single()
}

fn when(at: NaiveDateTime) -> String {
    use chrono::Datelike;
    let w =
        ["月", "火", "水", "木", "金", "土", "日"][at.weekday().num_days_from_monday() as usize];
    format!("{}（{w}）{}", at.format("%-m月%-d日"), at.format("%H:%M"))
}

/// `made` は、この日時で前に作った会議の結果 (URL のほか、管理者が入れた文のことがある)
fn assemble(
    task: &FlowTask,
    input: &Inputs,
    made: Option<&str>,
    switch: FlowSwitch,
    now: DateTime<FixedOffset>,
) -> Vec<FlowDraft> {
    // 管理者が結果だけを入れると「管理者が確かめました」のような文になる。URL だけを URL として使う
    let made = made.filter(|u| u.starts_with("https://"));
    let mut status = FlowDraft {
        id: "status".into(),
        kind: FlowDraftKind::Fields,
        title: "初回 MTG の日時と予定日の記録".into(),
        fields: vec![
            FlowDraftField {
                label: "決まった日時".into(),
                current: Some(match input.at {
                    _ if input.unread => "読めませんでした".into(),
                    Some(at) => when(at),
                    None => "未入力".into(),
                }),
                proposed: None,
                source: "HR_HR の記録（HubSpot には書きません）".into(),
            },
            FlowDraftField {
                label: "予定日の記録".into(),
                current: Some(match &input.recorded_day {
                    _ if input.unread => "読めませんでした".into(),
                    Some(d) => d.clone(),
                    None => "未入力".into(),
                }),
                proposed: None,
                source: "HR_HR の記録（入ると、案内の「やること」が消えます）".into(),
            },
        ],
        sources: vec![FlowDraftSource {
            label: "取引（HubSpot）".into(),
            url: Some(deep_link::record_url(
                &deep_link::hubspot_portal_id(),
                RecordType::Deal,
                &task.object_id,
            )),
            ..Default::default()
        }],
        ..Default::default()
    };
    if input.unread {
        status
            .warnings
            .push("HR_HR 側の記録を読めませんでした。日時が入っていないとは限りません。".into());
    }
    let (Some(at), false) = (input.at, input.unread) else {
        status.body_text = Some(
            "顧客の返信で決まった日時を入れると、Zoom の会議の案と案内の文がここに出ます。".into(),
        );
        return vec![status];
    };
    let day = at.format("%Y-%m-%d").to_string();
    if input.recorded_day.as_ref().is_some_and(|d| *d != day) {
        status.warnings.push(
            "決まった日時と、予定日の記録の日が違います。予定日の記録を入れ直してください。".into(),
        );
    }
    let Some(start) = start_of(at) else {
        return vec![status];
    };

    let company = input
        .company
        .as_deref()
        .unwrap_or("（会社名を確認してください）");
    let owner = input
        .host_name
        .as_deref()
        .unwrap_or("（担当名を確認してください）");
    let mut zoom = FlowDraft {
        id: meeting_id("zoom", start),
        kind: FlowDraftKind::Zoom,
        title: "Zoom の会議を作る案".into(),
        body_text: made.map(|u| format!("会議の URL: {u}")),
        switch: Some(switch),
        ..Default::default()
    };
    match (&input.host_id, input.host_has_email) {
        _ if start <= now => zoom
            .warnings
            .push("日時が過ぎているので、会議の案は作りません。".into()),
        (Some(id), true) => {
            // 会社名が無いときは、確かめる印の文を会議の名前に入れない
            let topic: String = input
                .company
                .as_deref()
                .map_or("初回お打ち合わせ".into(), |c| {
                    format!("{c} 初回お打ち合わせ")
                })
                .chars()
                .take(200)
                .collect();
            zoom.would_send.push(WouldSend {
                channel: FlowChannel::Zoom,
                to: format!("{owner} の Zoom"),
                summary: format!("{} から {} 分「{topic}」", when(at), input.minutes),
                // ホストのメールは入れない (send が担当者の番号から引き直す)
                data: json!({
                    "owner_id": id,
                    "topic": topic,
                    "start": start.to_rfc3339(),
                    "minutes": input.minutes,
                }),
            });
            zoom.warnings.push(
                "担当の Zoom に同じ日時・同じ件名の会議があれば、新しく作らずその URL を使います。"
                    .into(),
            );
            zoom.warnings.push(
                "別の「やること」で作った会議や、日時・担当・件名を変える前の会議は、ここに出ません。前に作った会議が残っていないか、Zoom の予定で確かめてください。"
                    .into(),
            );
        }
        _ => zoom
            .warnings
            .push("取引のコンサル担当か、そのメールが読めないので、会議の案は作りません。".into()),
    }

    let mut warnings = vec![];
    let url = made.unwrap_or(URL_BLANK);
    if url == URL_BLANK {
        warnings.push(
            "会議の URL がまだ入っていません。会議を作ってから作り直すか、手で入れてください。"
                .into(),
        );
    }
    if input.company.is_none() {
        warnings.push("会社名が分かりません（取引に会社が付いていないか、2 社以上あって主の会社が決まっていません）。".into());
    }
    if input.host_name.is_none() {
        warnings.push("担当の氏名が読めませんでした。".into());
    }
    match input.to.len() {
        0 => warnings.push("宛先になるコンタクトのメールがありません。".into()),
        1 => {}
        n => warnings.push(format!(
            "コンタクトが {n} 件あります。宛先を確かめてください。"
        )),
    }
    if input.to_truncated {
        warnings.push("コンタクトが多いため、一部だけ読んでいます。".into());
    }
    let (at, minutes) = (when(at), input.minutes.to_string());
    let values = [
        ("会社名", company),
        ("担当", owner),
        ("日時", at.as_str()),
        ("長さ", minutes.as_str()),
        ("会議URL", url),
    ];
    let mail = FlowDraft {
        id: "guide".into(),
        kind: FlowDraftKind::Mail,
        title: "初回 MTG の案内（顧客あての下書き。表示とコピーだけ）".into(),
        body_text: Some(fill(&input.body, &values)),
        mail: Some(FlowMail {
            to: input.to.clone(),
            cc: vec![],
            subject: fill(&input.subject, &values),
        }),
        warnings,
        ..Default::default()
    };
    vec![status, zoom, mail]
}

#[cfg(test)]
#[path = "first_meeting_tests.rs"]
mod tests;
