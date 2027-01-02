//! CRM の画面・「やること」の下書き・反映待ちの再送が、練習の取引を HubSpot に書かないようにする所。
//! 受け付けた値は枠の記録に回し、取引の画面では HubSpot から読んだ値の上に重ねて見せる。

use std::collections::BTreeMap;

use super::config::PracticeEnv;
use super::gate::{stage_label, Act, Gate, StageTo, Stopped};
use super::{any_listed, store};
use crate::audit::AuditDb;
use crate::crm::pending::Step;
use crate::flow::actions::FlowActionState;
use crate::hubspot::HubSpotRecord;

type Values = BTreeMap<String, Option<String>>;

/// 練習の取引なら、HubSpot へ送る代わりに枠の記録へ回し、変わった値を返す。練習の取引でなければ `None`。
/// 動かせるのはオーナーだけ
pub async fn divert(
    state: &crate::AppState,
    env: &PracticeEnv,
    audit: &AuditDb,
    deal_id: &str,
    operation_id: &str,
    steps: &[Step],
    by: &str,
) -> Option<Result<Values, Stopped>> {
    match any_listed(env, audit, &[deal_id]).await {
        Ok(false) => None,
        Ok(true) => Some(frame(state, env, deal_id, operation_id, steps, by).await),
        // 練習の取引かどうか分からないまま書かない
        Err(_) => Some(Err("練習の一覧を読めませんでした".into())),
    }
}

async fn frame(
    state: &crate::AppState,
    env: &PracticeEnv,
    deal_id: &str,
    operation_id: &str,
    steps: &[Step],
    by: &str,
) -> Result<Values, Stopped> {
    if !env.is_boss(by) {
        return Err("練習の取引を動かせるのは、オーナーだけです".into());
    }
    let (mut stage, mut values) = (None, Values::new());
    for s in steps {
        if s.object != "deals" || s.id != deal_id {
            return Err("練習の取引では、担当者・会社の項目は変えられません".into());
        }
        values.extend(s.set.clone());
        if let Some(m) = &s.stage {
            stage = Some(StageTo {
                pipeline_id: m.pipeline_id.clone(),
                stage_id: m.stage_id.clone(),
                label: stage_label(&m.stage_id),
            });
        }
    }
    let mut out = values.clone();
    if let Some(s) = &stage {
        out.insert("pipeline".into(), Some(s.pipeline_id.clone()));
        out.insert("dealstage".into(), Some(s.stage_id.clone()));
    }
    let r = Gate::with_env(state, env.clone())
        .run(deal_id, operation_id, Act::Frame { stage, values }, by)
        .await?;
    match r.action.state {
        FlowActionState::Done => {
            super::handover::after_frame(state, env, deal_id);
            Ok(out)
        }
        _ => Err(Stopped(r.action.result)),
    }
}

/// 取引の画面で、枠の中の値を重ねる。読めなければ `Err` (HubSpot の値を今の値として見せない)
pub async fn overlay(
    env: &PracticeEnv,
    audit: Option<&AuditDb>,
    deal: &mut HubSpotRecord,
) -> Result<(), String> {
    if !env.on {
        return Ok(());
    }
    let s = store::load(audit.ok_or("監査 DB がありません")?).await?;
    if let Some(d) = s.deals.iter().find(|d| d.id == deal.id) {
        d.overlay(&mut deal.properties);
    }
    Ok(())
}
