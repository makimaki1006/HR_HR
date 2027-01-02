//! 練習の枠から外へ出す所。**外へ出す処理は、このファイルにだけ書く**。
//! 門を通った印 ([`Pass`]) の中身をそのまま使い、送り先・書く値をほかから受け取らない。

use std::sync::Arc;

use super::gate::{Act, Out, Pass};
use super::store;
use crate::audit::AuditDb;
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
        Act::Note { html, at } => {
            let Some(hs) = hubspot else {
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
        // 会議・招待・メール・HubSpot への書き込みは、この枠の上に順に作る
        _ => Out::Failed("この動作は、まだ作っていません".into()),
    }
}
