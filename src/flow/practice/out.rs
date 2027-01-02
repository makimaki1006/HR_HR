//! 練習の枠から外へ出す所。**外へ出す処理は、このファイルにだけ書く**。
//! 門を通った印 ([`Pass`]) の中身をそのまま使い、送り先・書く値をほかから受け取らない。

use super::gate::{Act, Out, Pass};
use super::store;
use crate::audit::AuditDb;

pub(super) async fn perform(pass: Pass, audit: Option<AuditDb>) -> Out {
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
        // 会議・招待・メール・HubSpot への書き込みは、この枠の上に順に作る
        _ => Out::Failed("この動作は、まだ作っていません".into()),
    }
}
