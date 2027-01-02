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
        // 作った CSV を残すだけ。HRハッカーに入れる操作は、人が先に 1 件試した後に作る
        Act::HrhackerCsv { listing_id, csv } => {
            let Some(audit) = audit else {
                return Out::Failed("記録を残せません".into());
            };
            match store::save_hrhacker_csv(&audit, pass.deal_id(), listing_id, csv, pass.by()).await
            {
                Ok(()) => Out::Done {
                    text: "HRハッカーに入れる CSV（練習の店舗・1 行・非公開）を作りました。HRハッカーにはまだ入れていません".into(),
                    made: String::new(),
                },
                Err(_) => Out::Unknown("CSV を残せたかどうか確かめられません".into()),
            }
        }
        // 会議・招待・メール・HubSpot への書き込みは、この枠の上に順に作る
        _ => Out::Failed("この動作は、まだ作っていません".into()),
    }
}
