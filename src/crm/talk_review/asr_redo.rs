//! 12/1 以降に「日本語でない」で取れなかった電話を、一度だけ録音から起こし直して接触の判定からやり直す
//! (2026-12-22 ユーザー決定「12/1 以降も起こし直して直す」)。
//!
//! - 対象: `call_talk_reviews` の `status = 'unavailable'`・`note = 'not_japanese'`・`call_at >= SINCE`
//! - 1 本ごとに、同じ担当者で時刻が 3 分以内の接触の印を探し、その通話ログ ID で文字起こしを取り直す
//!   (Zoom の取り口が日本語で起こし直す。`zoom::ZoomClient::japanese_turns`)。接触の判定をやり直して印を上書きする
//! - 接触だった → 行を判定待ちに戻す (普通の周回が 9 項目を判定する)。接触でなかった → 理由を `asr_not_contacted` に
//!   書き換える (接触の印が 0 になるので、集計からも外れる)
//! - 起こし直しても営業の声が無い (留守番電話・自動の案内) は接触でない扱い
//! - 1 時間に `PER_HOUR` 本まで。Zoom は 1 本につき 3 回 (録音の情報・文字起こし・録音の中身)
//! - 進み具合はプロセス内だけ。再起動したら残りを読み直して続ける (済んだ行は理由が変わっているので選ばれない)
//! - 全部済んだらこの処理は不要。ログ「talk review: asr redo done」を見たら外す

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};

use super::contact::{self, ContactResult};
use super::judge::MiniMaxJudge;
use super::store::{self, ts_text};
use super::zoom::ZoomClient;
use crate::audit::AuditDb;

/// 12/1 (JST) 0 時
pub const SINCE: &str = "2026-11-30T15:00:00Z";
/// 同時に進める本数
const BATCH: usize = 6;
/// 1 時間あたりの上限
const PER_HOUR: usize = 180;
/// 起動してから始めるまで (起動直後の取り込みと重ねない)
const START_DELAY: Duration = Duration::from_secs(10 * 60);
/// 一時的な失敗で残った行を読み直す回数
const PASSES: usize = 3;

pub fn spawn(audit: AuditDb, zoom: Arc<ZoomClient>, judge: Arc<MiniMaxJudge>) {
    tokio::spawn(async move {
        tokio::time::sleep(START_DELAY).await;
        for pass in 0..PASSES {
            let rows = match store::blocking(&audit, |t| store::not_japanese_rows(t, SINCE)).await {
                Ok(r) => r,
                Err(e) => {
                    tracing::warn!(error = %e, "talk review: asr redo load failed");
                    tokio::time::sleep(Duration::from_secs(600)).await;
                    continue;
                }
            };
            if rows.is_empty() {
                tracing::info!("talk review: asr redo done");
                return;
            }
            tracing::info!(pass, rows = rows.len(), "talk review: asr redo started");
            let (mut contacted, mut not_contacted, mut skipped, mut later) =
                (0usize, 0usize, 0usize, 0usize);
            let gap = Duration::from_secs_f64(3600.0 / PER_HOUR as f64 * BATCH as f64);
            for chunk in rows.chunks(BATCH) {
                let started = tokio::time::Instant::now();
                let results = futures::future::join_all(
                    chunk
                        .iter()
                        .map(|(id, owner, at)| redo_one(&audit, &zoom, &judge, id, owner, at)),
                )
                .await;
                for r in results {
                    match r {
                        Done::Contacted => contacted += 1,
                        Done::NotContacted => not_contacted += 1,
                        Done::Skipped => skipped += 1,
                        Done::Later => later += 1,
                    }
                }
                let n = contacted + not_contacted + skipped + later;
                if n % 60 < BATCH {
                    tracing::info!(
                        contacted,
                        not_contacted,
                        skipped,
                        later,
                        total = rows.len(),
                        "talk review: asr redo progress"
                    );
                }
                let spent = started.elapsed();
                if spent < gap {
                    tokio::time::sleep(gap - spent).await;
                }
            }
            tracing::info!(
                pass,
                contacted,
                not_contacted,
                skipped,
                later,
                "talk review: asr redo pass done"
            );
            if later == 0 {
                tracing::info!("talk review: asr redo done");
                return;
            }
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
    });
}

enum Done {
    Contacted,
    NotContacted,
    /// 録音が消えた・起こせない (今のまま残す)
    Skipped,
    /// 一時的な失敗 (後で読み直す)
    Later,
}

async fn redo_one(
    audit: &AuditDb,
    zoom: &Arc<ZoomClient>,
    judge: &Arc<MiniMaxJudge>,
    id: &str,
    owner: &str,
    at: &str,
) -> Done {
    let Ok(at_t) = DateTime::parse_from_rfc3339(at).map(|t| t.with_timezone(&Utc)) else {
        return Done::Later;
    };
    let win = (
        owner.to_string(),
        ts_text(at_t - chrono::Duration::minutes(3)),
        ts_text(at_t + chrono::Duration::minutes(3)),
    );
    let marks = match store::blocking(audit, move |t| {
        super::contact_store::marks_for(t, &[], &[win])
    })
    .await
    {
        Ok(m) => m,
        Err(_) => return Done::Later,
    };
    let at_ms = at_t.timestamp_millis();
    let Some(mark) = marks
        .into_iter()
        .filter(|m| m.contacted == Some(true))
        .min_by_key(|m| (m.at_ms - at_ms).abs())
    else {
        // 接触の印が無い (もう接触でない) 行: 集計に入らないので、理由だけ書き換えて終える
        let (id, now) = (id.to_string(), ts_text(Utc::now()));
        return match store::blocking(audit, move |t| {
            store::settle_not_japanese(t, &id, "asr_no_mark", &now)
        })
        .await
        {
            Ok(()) => Done::NotContacted,
            Err(_) => Done::Later,
        };
    };
    let mark_at = DateTime::<Utc>::from_timestamp_millis(mark.at_ms)
        .map(ts_text)
        .unwrap_or_default();
    let result = match contact::process_one(&**zoom, &**judge, &mark.id, &mark_at, Utc::now()).await
    {
        contact::Outcome::Judged(r) => r,
        // 起こし直しても営業の声が無い = 留守番電話・自動の案内・名乗る前に切れた電話
        contact::Outcome::Unavailable("speakers_not_separated") => ContactResult {
            contacted: false,
            date_proposals: 0,
        },
        // 録音が消えた・起こせない: 確かめようがないので今のまま (行も選び直さない)
        contact::Outcome::Unavailable(_) => {
            let (id, now) = (id.to_string(), ts_text(Utc::now()));
            let _ = store::blocking(audit, move |t| {
                store::settle_not_japanese(t, &id, "asr_unavailable", &now)
            })
            .await;
            return Done::Skipped;
        }
        contact::Outcome::Retry(_) => return Done::Later,
    };
    let (mid, id, now) = (mark.id.clone(), id.to_string(), ts_text(Utc::now()));
    let contacted = result.contacted;
    let saved = store::blocking(audit, move |t| {
        super::contact_store::rejudge(t, &mid, &result, &now)?;
        if contacted {
            store::requeue_not_japanese(t, &id, &now)
        } else {
            store::settle_not_japanese(t, &id, "asr_not_contacted", &now)
        }
    })
    .await;
    match (saved, contacted) {
        (Err(e), _) => {
            tracing::warn!(error = %e, "talk review: asr redo save failed");
            Done::Later
        }
        (Ok(()), true) => Done::Contacted,
        (Ok(()), false) => Done::NotContacted,
    }
}
