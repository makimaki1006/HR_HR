//! 練習の枠から外へ出す所。**外へ出す処理は、このファイルにだけ書く**。
//! 門を通った印 ([`Pass`]) の中身をそのまま使い、送り先・書く値をほかから受け取らない。

use std::sync::Arc;

use super::create::NewDeal;
use super::gate::{Act, Out, Pass};
use super::store;
use crate::audit::AuditDb;
use crate::flow::actions::BY_AUTO;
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
        Act::NewDeal(d) => {
            let (Some(audit), Some(hubspot)) = (audit, hubspot) else {
                return Out::Failed("HubSpot の鍵がないか、記録を残せません".into());
            };
            new_deal(&pass, d, &audit, &hubspot).await
        }
        // 会議・招待・メール・担当替えは、この枠の上に順に作る
        _ => Out::Failed("この動作は、まだ作っていません".into()),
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
