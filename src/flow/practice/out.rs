//! 練習の枠から外へ出す所。**外へ出す処理は、このファイルにだけ書く**。
//! 門を通った印 ([`Pass`]) の中身をそのまま使い、送り先・書く値をほかから受け取らない。

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{NaiveDateTime, TimeZone, Utc};
use serde_json::{json, Value};

use super::create::NewDeal;
use super::gate::{Act, Change, Out, Pass};
use super::store;
use crate::audit::AuditDb;
use crate::crm::applicant_calendar::event_id;
use crate::crm::applicant_calendar::google::{
    ApplicantCalendar, CalError, CalendarApi, Inserted, Problem,
};
use crate::crm::email::gmail::HtmlMail;
use crate::crm::email::{EmailError, EmailService};
use crate::crm::record_lock;
use crate::flow::actions::BY_AUTO;
use crate::flow::detect::jst;
use crate::flow::zoom_meeting::{MeetingCreator, MeetingError, MeetingRequest, ZoomMeetings};
use crate::handlers::helpers::escape_html;
use crate::hubspot::{HubSpotClient, HubSpotError, HubSpotRecord};

/// 外へ出すのに使うもの
pub(super) struct Tools {
    pub audit: Option<AuditDb>,
    pub hubspot: Option<Arc<HubSpotClient>>,
    pub zoom: Option<Arc<dyn MeetingCreator>>,
    pub calendar: Option<Arc<ApplicantCalendar>>,
}

pub(super) async fn perform(pass: Pass, tools: &Tools) -> Out {
    match pass.act() {
        Act::Frame {
            applicant,
            stage,
            values,
        } => {
            let Some(audit) = &tools.audit else {
                return Out::Failed("記録を残せません".into());
            };
            match store::advance(
                audit,
                pass.deal_id(),
                applicant.as_deref(),
                stage.as_ref(),
                values,
            )
            .await
            {
                Ok(true) => Out::Done {
                    text: "練習の枠の中だけで進めました（HubSpot は変えていません）".into(),
                    made: String::new(),
                },
                Ok(false) => Out::Failed("ほかの操作と重なったため、進めていません".into()),
                Err(_) => Out::Unknown("進めたかどうか確かめられません".into()),
            }
        }
        Act::Note { html, at } => {
            let Some(hs) = &tools.hubspot else {
                return Out::Failed("HubSpot の鍵がありません".into());
            };
            const UNKNOWN: &str = "メモが付いたかどうか確かめられません";
            match hs.create_note(html, at, pass.deal_id()).await {
                Ok(r) if (200..300).contains(&r.status) => {
                    let id = r.body.as_ref().and_then(|b| b["id"].as_str());
                    match id {
                        Some(id) => Out::Done {
                            text: "練習の取引に商談メモを付けました".into(),
                            made: id.into(),
                        },
                        None => Out::Unknown(UNKNOWN.into()),
                    }
                }
                Ok(r) if (400..500).contains(&r.status) && r.status != 408 => Out::Failed(format!(
                    "HubSpot に断られました（{}）。付いていません",
                    r.status
                )),
                Err(HubSpotError::Busy) => {
                    Out::Failed("HubSpot が混み合っています。付いていません".into())
                }
                _ => Out::Unknown(UNKNOWN.into()),
            }
        }
        Act::HubSpotWrite(changes) => match &tools.hubspot {
            Some(hs) => write_deal(hs, pass.deal_id(), changes).await,
            None => Out::Failed("HubSpot の鍵がありません".into()),
        },
        Act::Meeting {
            host,
            guests,
            topic,
            starts_at,
            minutes,
        } => {
            if !guests.is_empty() {
                return Out::Failed("会議に招く相手は、まだ入れられません".into());
            }
            let start = NaiveDateTime::parse_from_str(starts_at, "%Y-%m-%dT%H:%M")
                .ok()
                .and_then(|t| jst().from_local_datetime(&t).single());
            let Some(start) = start.filter(|t| *t > Utc::now()) else {
                return Out::Failed("商談の日時が過ぎているか、読めません".into());
            };
            let req = MeetingRequest {
                host_email: host.clone(),
                topic: topic.clone(),
                start,
                minutes: *minutes,
            };
            let zoom = (tools.zoom.clone()).or_else(|| {
                ZoomMeetings::from_env().map(|z| Arc::new(z) as Arc<dyn MeetingCreator>)
            });
            let Some(zoom) = zoom else {
                return Out::Failed("Zoom の鍵がありません".into());
            };
            match zoom.create_or_find(&req).await {
                Ok(m) => Out::Done {
                    text: "Zoom の会議を作りました".into(),
                    made: m.join_url,
                },
                Err(MeetingError::NotConfigured) => Out::Failed("Zoom の鍵がありません".into()),
                Err(MeetingError::Rejected(m)) => Out::Failed(m),
                Err(MeetingError::Unknown(m)) => Out::Unknown(m),
            }
        }
        Act::Event { host, .. } => {
            let Some(body) = event_body(&pass) else {
                return Out::Failed("予定の日時が読めないか、招待する相手が入っています".into());
            };
            let svc = (tools.calendar.as_ref()).filter(|c| c.account().eq_ignore_ascii_case(host));
            let Some(svc) = svc else {
                return Out::Failed(
                    "この担当のカレンダーの許可がありません。練習の画面で許可してから、続きを動かしてください"
                        .into(),
                );
            };
            match svc.access().await {
                Ok(token) => put_event(&svc.calendar(token), &body).await,
                Err(Problem::NoGrant | Problem::Expired) => Out::Failed(
                    "カレンダーの許可が無いか、切れています。練習の画面で許可してから、続きを動かしてください"
                        .into(),
                ),
                Err(_) => Out::Failed("カレンダーにつながりませんでした。入れていません".into()),
            }
        }
        Act::NewDeal(d) => {
            let (Some(audit), Some(hubspot)) = (&tools.audit, &tools.hubspot) else {
                return Out::Failed("HubSpot の鍵がないか、記録を残せません".into());
            };
            new_deal(&pass, d, audit, hubspot).await
        }
        Act::Mail { .. } => mail(&pass, tools.audit.clone(), EmailService::from_env()).await,
        // 作った CSV を残すだけ。HRハッカーに入れる操作は、人が先に 1 件試した後に作る
        Act::HrhackerCsv { listing_id, csv } => {
            let Some(audit) = &tools.audit else {
                return Out::Failed("記録を残せません".into());
            };
            match store::save_hrhacker_csv(audit, pass.deal_id(), listing_id, csv, pass.by()).await
            {
                Ok(()) => Out::Done {
                    text: "HRハッカーに入れる CSV（練習の店舗・1 行・非公開）を作りました。HRハッカーにはまだ入れていません".into(),
                    made: String::new(),
                },
                Err(_) => Out::Unknown("CSV を残せたかどうか確かめられません".into()),
            }
        }
        // ステージの移動は、使う処理と一緒に作る
        Act::HubSpotStage(_) => Out::Failed("この動作は、まだ作っていません".into()),
    }
}

/// 予定の中身。番号は取引・持ち主・日時から決めるので、同じ予定が 2 つできない
fn event_body(pass: &Pass) -> Option<Value> {
    let Act::Event {
        host,
        guests,
        title,
        starts_at,
        minutes,
        body,
    } = pass.act()
    else {
        return None;
    };
    let start = NaiveDateTime::parse_from_str(starts_at, "%Y-%m-%dT%H:%M").ok()?;
    let end = start + chrono::Duration::minutes(i64::from(*minutes));
    let at = |t: NaiveDateTime| json!({"dateTime": t.format("%Y-%m-%dT%H:%M:%S+09:00").to_string(), "timeZone": "Asia/Tokyo"});
    guests.is_empty().then(|| {
        json!({
            "id": event_id(&format!("practice:{}", pass.deal_id()), &format!("{host}@{starts_at}")),
            "status": "confirmed",
            "summary": title,
            "description": body,
            "start": at(start),
            "end": at(end),
        })
    })
}

/// 予定を入れる。もうあれば同じ中身に直す
pub(super) async fn put_event(cal: &impl CalendarApi, body: &Value) -> Out {
    let done = || Out::Done {
        text: "カレンダーに予定を入れました".into(),
        made: body["id"].as_str().unwrap_or("").into(),
    };
    let failed = |e: CalError| match e {
        CalError::Auth | CalError::Status(403) => {
            Out::Failed("Google に断られました。カレンダーの許可を取り直してください".into())
        }
        _ => Out::Failed("カレンダーに入れられませんでした".into()),
    };
    match cal.insert(body).await {
        Ok(Inserted::Created) => done(),
        // 同じ番号の予定がある (人が消した後も番号は残る)。何度直しても同じになるので、失敗はやり直せる
        Ok(Inserted::Exists) => match cal.patch(body["id"].as_str().unwrap_or(""), body).await {
            Ok(()) => done(),
            Err(e) => failed(e),
        },
        // 入ったか分からない。同じ番号で入れ直しても 2 つにならないので、「できなかった」にしてよい
        Err(e) => failed(e),
    }
}

/// 取引の担当を書く。もう同じなら書かない
async fn write_deal(hs: &HubSpotClient, deal_id: &str, changes: &[Change]) -> Out {
    let key = record_lock::key("deals", deal_id);
    let locks = record_lock::shared();
    let held = locks.acquire([key], record_lock::DEFAULT_LOCK_WAIT).await;
    let Ok(_held) = held else {
        return Out::Failed("ほかの書き込みと重なったため、変えていません".into());
    };
    let props: Vec<&str> = changes.iter().map(|c| c.property.as_str()).collect();
    let same = |r: &HubSpotRecord| {
        changes.iter().all(|c| {
            let now = r.properties.get(&c.property).and_then(Option::as_deref);
            now == Some(c.to.as_str())
        })
    };
    let done = |text: &str| Out::Done {
        text: text.into(),
        made: String::new(),
    };
    match hs.get_object_fresh("deals", deal_id, &props).await {
        Ok(r) if same(&r) => return done("もうその担当でした（書き込みはしていません）"),
        Ok(_) => {}
        Err(_) => return Out::Failed("いまの担当を読めなかったので、変えていません".into()),
    }
    let body: BTreeMap<String, Option<String>> = (changes.iter())
        .map(|c| (c.property.clone(), Some(c.to.clone())))
        .collect();
    match hs.patch_object("deals", deal_id, &body).await {
        Ok(_) => done("HubSpot の担当を替えました"),
        Err(e) if !e.is_transient() => Out::Failed("HubSpot が担当の変更を断りました".into()),
        // 書けたかどうか分からない。読み直して決める
        Err(_) => match hs.get_object_fresh("deals", deal_id, &props).await {
            Ok(r) if same(&r) => done("HubSpot の担当を替えました"),
            Ok(_) => Out::Failed("HubSpot の担当は変わっていませんでした".into()),
            Err(_) => Out::Unknown("担当を替えられたかどうか確かめられません".into()),
        },
    }
}

/// 取引を 1 件作り、できた番号を練習の一覧に足す。**1 回だけ送る**
async fn new_deal(pass: &Pass, d: &NewDeal, audit: &AuditDb, hubspot: &HubSpotClient) -> Out {
    let made = hubspot
        .create_deal(&d.properties(), &d.companies, &d.contacts, &d.deals)
        .await;
    let id = match made {
        Ok(id) => id,
        // 送る前に断られたか、HubSpot が受け付けなかった
        Err(
            HubSpotError::Busy
            | HubSpotError::RateLimited
            | HubSpotError::NotConfigured
            | HubSpotError::NotFound
            | HubSpotError::Auth { .. },
        ) => return Out::Failed("HubSpot が受け付けませんでした。取引は作っていません".into()),
        Err(HubSpotError::Upstream { status }) if (400..500).contains(&status) && status != 408 => {
            return Out::Failed(format!(
                "HubSpot が中身を受け付けませんでした（{status}）。取引は作っていません"
            ))
        }
        Err(_) => {
            return Out::Unknown(
                "取引ができたかどうか確かめられません。HubSpot で取引名を探してください".into(),
            )
        }
    };
    match store::add_made(audit, &id, pass.deal_id(), d.kind, BY_AUTO).await {
        Ok(true) => Out::Done {
            text: format!("{}を作り、練習の一覧に足しました", d.kind.label()),
            made: id,
        },
        // 一覧に無いと、枠の外の取引になる。番号を入れて一覧に足すまで終わりにしない
        _ => Out::Unknown(format!(
            "{}（番号 {id}）はできましたが、練習の一覧に足せませんでした。この番号を入れて「できていた」を押してください",
            d.kind.label()
        )),
    }
}

/// メールを 1 通だけ送る。送る人は、CRM のメールで Gmail の許可を押した本人。
/// 本文の後ろに、その人の Gmail の署名を付ける。署名が無ければ送らない (名乗りの無い文を出さない)
pub(super) async fn mail(pass: &Pass, audit: Option<AuditDb>, svc: Option<EmailService>) -> Out {
    let Act::Mail {
        from,
        to,
        cc,
        bcc,
        subject,
        body,
    } = pass.act()
    else {
        return Out::Failed("メールではありません".into());
    };
    let (Some(audit), Some(svc)) = (audit, svc) else {
        return Out::Failed("Gmail から送る設定がありません。送っていません".into());
    };
    let access = async {
        let refresh = svc.refresh_token(&audit, from).await?;
        svc.access_token(&refresh).await
    };
    let access = match access.await {
        Ok(a) => a,
        Err(EmailError::GrantRequired) => return Out::Failed(
            "送る人の Gmail の許可がありません（CRM のメールで許可してください）。送っていません"
                .into(),
        ),
        Err(_) => return Out::Failed("Gmail につながりませんでした。送っていません".into()),
    };
    let signature =
        match svc.signature(&access, from).await {
            Ok(s) if s.is_empty() => return Out::Failed(
                "送る人の Gmail に署名がありません（Gmail の設定で作ってください）。送っていません"
                    .into(),
            ),
            Ok(s) => s,
            Err(_) => return Out::Failed("Gmail の署名を読めませんでした。送っていません".into()),
        };
    let message_id = format!("<practice-{}@hr-hr.invalid>", pass.op());
    let raw = HtmlMail {
        from,
        to,
        cc,
        bcc,
        subject,
        html: &format!("<div>{}</div><br><div>{signature}</div>", to_html(body)),
        message_id: &message_id,
    }
    .raw();
    let done = |id: String| Out::Done {
        text: "メールを送りました（送る人の Gmail の署名つき）".into(),
        made: id,
    };
    match svc.send_once(&access, &raw).await {
        Ok(m) => done(m.id),
        Err(EmailError::GmailRejected) => {
            Out::Failed("Gmail に断られました。送っていません".into())
        }
        // 送られたかを、送信済みから 1 回だけ読んで確かめる。見つからなくても、送り直しはしない
        Err(_) => match svc.find_sent(&access, &message_id).await {
            Ok(Some(m)) => done(m.id),
            _ => Out::Unknown(
                "送られたか確かめられません。送る人の Gmail の送信済みを見てください".into(),
            ),
        },
    }
}

/// 文字だけの本文を HTML にする。`https://` はリンクにする
fn to_html(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    while let Some(i) = rest.find("https://") {
        let (before, from) = rest.split_at(i);
        // URL に使わない文字 (空白・日本語など) の手前まで
        let n = (from.find(|c: char| !c.is_ascii_graphic() || "<>\"".contains(c)))
            .unwrap_or(from.len());
        let (url, after) = from.split_at(n);
        let url = escape_html(url);
        out.push_str(&escape_html(before));
        out.push_str(&format!("<a href=\"{url}\">{url}</a>"));
        rest = after;
    }
    out.push_str(&escape_html(rest));
    out.replace("\r\n", "\n").replace('\n', "<br>\n")
}

/// 取引を 1 件作り、できた番号を練習の一覧に足す。**1 回だけ送る**
async fn new_deal(pass: &Pass, d: &NewDeal, audit: &AuditDb, hubspot: &HubSpotClient) -> Out {
    let made = hubspot
        .create_deal(&d.properties(), &d.companies, &d.contacts, &d.deals)
        .await;
    let id = match made {
        Ok(id) => id,
        // 送る前に断られたか、HubSpot が受け付けなかった
        Err(
            HubSpotError::Busy
            | HubSpotError::RateLimited
            | HubSpotError::NotConfigured
            | HubSpotError::NotFound
            | HubSpotError::Auth { .. },
        ) => return Out::Failed("HubSpot が受け付けませんでした。取引は作っていません".into()),
        Err(HubSpotError::Upstream { status }) if (400..500).contains(&status) && status != 408 => {
            return Out::Failed(format!(
                "HubSpot が中身を受け付けませんでした（{status}）。取引は作っていません"
            ))
        }
        Err(_) => {
            return Out::Unknown(
                "取引ができたかどうか確かめられません。HubSpot で取引名を探してください".into(),
            )
        }
    };
    match store::add_made(audit, &id, pass.deal_id(), d.kind, BY_AUTO).await {
        Ok(true) => Out::Done {
            text: format!("{}を作り、練習の一覧に足しました", d.kind.label()),
            made: id,
        },
        // 一覧に無いと、枠の外の取引になる。番号を入れて一覧に足すまで終わりにしない
        _ => Out::Unknown(format!(
            "{}（番号 {id}）はできましたが、練習の一覧に足せませんでした。この番号を入れて「できていた」を押してください",
            d.kind.label()
        )),
    }
}
