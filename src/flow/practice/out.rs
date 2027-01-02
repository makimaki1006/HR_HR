//! 練習の枠から外へ出す所。**外へ出す処理は、このファイルにだけ書く**。
//! 門を通った印 ([`Pass`]) の中身をそのまま使い、送り先・書く値をほかから受け取らない。

use std::sync::Arc;

use super::create::NewDeal;
use super::gate::{Act, Out, Pass};
use super::store;
use crate::audit::AuditDb;
use crate::crm::email::gmail::HtmlMail;
use crate::crm::email::{EmailError, EmailService};
use crate::flow::actions::BY_AUTO;
use crate::handlers::helpers::escape_html;
use crate::hubspot::{HubSpotClient, HubSpotError};

pub(super) async fn perform(
    pass: Pass,
    audit: Option<AuditDb>,
    hubspot: Option<Arc<HubSpotClient>>,
) -> Out {
    match pass.act() {
        Act::Frame {
            applicant,
            stage,
            values,
        } => {
            let Some(audit) = audit else {
                return Out::Failed("記録を残せません".into());
            };
            match store::advance(
                &audit,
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
        Act::Mail { .. } => mail(&pass, audit, EmailService::from_env()).await,
        Act::NewDeal(d) => {
            let (Some(audit), Some(hubspot)) = (audit, hubspot) else {
                return Out::Failed("HubSpot の鍵がないか、記録を残せません".into());
            };
            new_deal(&pass, d, &audit, &hubspot).await
        }
        // 会議・招待・担当替えは、この枠の上に順に作る
        _ => Out::Failed("この動作は、まだ作っていません".into()),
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
