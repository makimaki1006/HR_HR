//! アポの質の「試しの判定」(A10)。アポの自動判定 (`crm::apo_judge`) が出した区分・点数と、当たった条件の名前を見せる。
//!
//! 見せるだけ。判定はここではせず、HubSpot にも書かない。根拠は条件の名前とどの電話かだけで、先方の発言の引用は
//! 控えにも画面にも無い (元の会話は取引の通話を開いて見る)。見せるのは担当と管理者だけ。

use super::*;
use crate::crm::apo_judge::trial::{self, ApoTrial};
use crate::crm::apo_judge::ApoJudgeConfig;
use crate::flow::detect::{jst, parse_hubspot_time};
use crate::flow::rules::CURRENT_STAGE_ENTERED;
use crate::flow::FlowObjectType;

pub static DRAFTER: ApoQuality = ApoQuality;

pub struct ApoQuality;

impl Drafter for ApoQuality {
    fn id(&self) -> &'static str {
        "apo_quality"
    }
    fn label(&self) -> &'static str {
        "アポの質（試しの判定）"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &crate::flow::unit_rows::APO_ROWS
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            let cfg = ApoJudgeConfig::from_env();
            if !cfg.enabled || task.object_type != FlowObjectType::Deal || task.object_id.is_empty()
            {
                return Ok(vec![]);
            }
            let deal = ctx
                .hubspot()?
                .get_object("deals", &task.object_id, &[CURRENT_STAGE_ENTERED])
                .await?;
            let entered = (deal.properties.get(CURRENT_STAGE_ENTERED))
                .cloned()
                .flatten()
                .as_deref()
                .and_then(parse_hubspot_time);
            trial::load(ctx.audit.as_ref()).await;
            let (found, loaded) = trial::with(|t| {
                let found = entered.and_then(|e| t.of(&task.object_id, e).cloned());
                (found, t.is_loaded())
            });
            Ok(vec![assemble(
                found.as_ref(),
                loaded,
                cfg.dry_run,
                &task.hubspot_url,
            )])
        })
    }
}

fn assemble(found: Option<&ApoTrial>, loaded: bool, dry_run: bool, deal_url: &str) -> FlowDraft {
    let mut d = FlowDraft {
        id: "trial".into(),
        title: "アポの質（試しの判定）".into(),
        ..Default::default()
    };
    let Some(t) = found else {
        d.kind = FlowDraftKind::Notice;
        d.warnings.push(
            if loaded {
                "このアポの判定はまだありません。アポ日確定に入って 30 分たつと電話の文字起こしを読み始めます。判定を始める前に取ったアポには付きません。"
            } else {
                "判定の控えを読めませんでした。少し待ってから作り直してください。"
            }
            .into(),
        );
        return d;
    };
    let Some(title) = t.short() else {
        d.kind = FlowDraftKind::Notice;
        d.warnings.push(
            "アポを取った電話の文字起こしを読めなかったか、判定に失敗しました。点数はありません。取引の通話を開いて確かめてください。"
                .into(),
        );
        return d;
    };
    d.title = title;
    d.body_text = t.basis();
    d.warnings.push(
        "AI が電話の文字起こしを読んだ試しの結果です。間違うことがあるので、同席を決める前に、取引の通話を開いて中身を確かめてください。"
            .into(),
    );
    if t.attend() {
        d.warnings
            .push("同席を勧めるアポです。ユニット長に相談してください。".into());
    }
    d.sources.push(FlowDraftSource {
        label: if dry_run {
            "アポの自動判定（HubSpot には書いていません）"
        } else {
            "アポの自動判定"
        }
        .into(),
        at: chrono::DateTime::parse_from_rfc3339(&t.judged_at)
            .ok()
            .map(|x| x.with_timezone(&jst()).format("%Y-%m-%d %H:%M").to_string()),
        ..Default::default()
    });
    d.sources.push(FlowDraftSource {
        label: "取引の通話（HubSpot で開く）".into(),
        url: deal_url
            .starts_with("https://")
            .then(|| deal_url.to_string()),
        ..Default::default()
    });
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 判定があれば根拠を_無ければ無いと書く() {
        let t = ApoTrial {
            deal_id: "1".into(),
            entered_ms: 0,
            grade: "attend".into(),
            met: ["budget", "timing", "competing"].map(String::from).to_vec(),
            call_ms: None,
            judged_at: "2027-01-02T03:00:00Z".into(),
        };
        let d = assemble(Some(&t), true, true, "https://example.com/deal");
        assert_eq!(d.title, "試しの判定 同席推奨 3/5 点");
        assert_eq!(d.audience, FlowAudience::Owner);
        assert_eq!(d.sources[0].at.as_deref(), Some("2027-01-02 12:00"));
        assert_eq!(
            d.sources[1].url.as_deref(),
            Some("https://example.com/deal")
        );
        let failed = ApoTrial {
            grade: "no_transcript".into(),
            met: vec![],
            ..t
        };
        let f = assemble(Some(&failed), true, true, "");
        assert!(f.body_text.is_none() && !f.warnings[0].contains("試しの結果"));
        assert!(d.would_write.is_empty() && d.switch.is_none());
        assert!(assemble(None, true, true, "https://example.com/deal")
            .body_text
            .is_none());
        assert_ne!(
            assemble(None, true, true, "https://example.com/deal").warnings,
            assemble(None, false, true, "https://example.com/deal").warnings
        );
    }
}
