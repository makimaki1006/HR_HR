//! 練習の枠から外へ出す所。**外へ出す処理は、このファイルにだけ書く**。
//! 門を通った印 ([`Pass`]) の中身をそのまま使い、送り先・書く値をほかから受け取らない。

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{NaiveDateTime, TimeZone, Utc};

use super::gate::{Act, Change, Out, Pass};
use super::store;
use crate::audit::AuditDb;
use crate::crm::record_lock;
use crate::flow::detect::jst;
use crate::flow::zoom_meeting::{MeetingCreator, MeetingError, MeetingRequest, ZoomMeetings};
use crate::hubspot::{HubSpotClient, HubSpotRecord};

/// 外へ出すのに使うもの
pub(super) struct Tools {
    pub audit: Option<AuditDb>,
    pub hubspot: Option<Arc<HubSpotClient>>,
    pub zoom: Option<Arc<dyn MeetingCreator>>,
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
        // 予定・メール・ステージの移動は、この枠の上に順に作る
        Act::Event { .. } | Act::Mail { .. } | Act::HubSpotStage(_) => {
            Out::Failed("この動作は、まだ作っていません".into())
        }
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
