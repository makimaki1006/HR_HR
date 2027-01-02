//! 偽の部品 (試験だけ)。新しい部品を書くときの見本も兼ねる。値はすべて架空。

use serde_json::json;

use super::settings::{check_text, fill, SettingSpec};
use super::switch::Switch;
use super::*;

pub static DRAFTER: Sample = Sample;
pub static WRITE_OWNER: Switch = Switch::button("FLOW_TEST_WRITE_OWNER");
static CREATE_ZOOM: Switch = Switch::button("FLOW_TEST_ZOOM_CREATE");
pub static TEXT: SettingSpec = SettingSpec {
    key: "test.sample_text",
    label: "見本の文面",
    default: || json!("{担当} です。"),
    check: check_text,
};

/// この題名の「やること」では、わざと落ちる
pub const PANIC_TITLE: &str = "落ちる";

pub struct Sample;

impl Drafter for Sample {
    fn id(&self) -> &'static str {
        "sample"
    }
    fn label(&self) -> &'static str {
        "見本"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["TEST1"]
    }
    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![&TEXT]
    }
    fn prebuild(&self) -> bool {
        true
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            assert!(task.title != PANIC_TITLE, "見本の部品を落とす");
            let deal = ctx
                .hubspot()?
                .get_object_fresh(
                    "deals",
                    &task.object_id,
                    &["bpo_16", "scheduled_business_meeting_date"],
                )
                .await?;
            let now = deal.properties.get("bpo_16").cloned().flatten();
            let text = ctx.setting(&TEXT);
            // 会議の下書きの名前に商談の日時を入れる (日時が変わったら作り直せる)
            let at = deal
                .properties
                .get("scheduled_business_meeting_date")
                .cloned()
                .flatten()
                .unwrap_or_else(|| "2026-12-20T14:00:00+09:00".into());
            let at = chrono::DateTime::parse_from_rfc3339(&at)
                .map_err(|_| DraftError("商談の日時を読めません".into()))?;
            let zoom = meeting_id("zoom", at);
            // 前に会議を作っていれば、その URL を本文に入れる
            let url = ctx
                .action(self.id(), &zoom)
                .filter(|a| a.state == super::super::actions::FlowActionState::Done)
                .map(|a| a.result.clone());
            Ok(vec![
                FlowDraft {
                    id: "memo".into(),
                    kind: FlowDraftKind::Fields,
                    // だれが見てもよい下書きにだけ付ける。会議・メールは付けない (担当と管理者だけ)
                    audience: FlowAudience::All,
                    title: "メモの案".into(),
                    sources: vec![
                        FlowDraftSource {
                            label: "取引".into(),
                            audience: FlowAudience::All,
                            ..Default::default()
                        },
                        FlowDraftSource {
                            label: "過去の連絡".into(),
                            quote: Some("架空の本文".into()),
                            ..Default::default()
                        },
                        FlowDraftSource {
                            label: "お客様の発言".into(),
                            quote: Some("架空の発言".into()),
                            deal_owner_only: true,
                            ..Default::default()
                        },
                    ],
                    would_write: vec![WouldWrite {
                        label: "タスクメモ".into(),
                        object: "deals".into(),
                        id: task.object_id.clone(),
                        property: "bpo_16".into(),
                        from: now,
                        to: "新しいメモ".into(),
                        ..Default::default()
                    }],
                    switch: Some(WRITE_OWNER.read()),
                    ..Default::default()
                },
                FlowDraft {
                    id: zoom,
                    kind: FlowDraftKind::Zoom,
                    title: "会議の案".into(),
                    would_send: vec![WouldSend {
                        channel: FlowChannel::Zoom,
                        to: "担当1".into(),
                        summary: "商談の会議".into(),
                        data: json!({ "minutes": 60 }),
                    }],
                    switch: Some(CREATE_ZOOM.read()),
                    ..Default::default()
                },
                FlowDraft {
                    id: "mail".into(),
                    kind: FlowDraftKind::Mail,
                    title: "案内メール".into(),
                    files: vec![FlowDraftFile::new(
                        "架空.csv",
                        FlowFileKind::Csv,
                        "項目,値\n".into(),
                    )?],
                    body_text: Some(format!(
                        "{}{}",
                        fill(text.as_str().unwrap_or(""), &[("担当", "担当1")]),
                        url.unwrap_or_else(|| "会議の URL はここに入ります".into())
                    )),
                    mail: Some(FlowMail {
                        to: vec!["customer@example.com".into()],
                        cc: vec![],
                        subject: "商談のご案内".into(),
                    }),
                    ..Default::default()
                },
            ])
        })
    }
    fn send<'a>(
        &'a self,
        _task: &'a FlowTask,
        _draft: &'a FlowDraft,
        _item: &'a WouldSend,
        _ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, SendOutcome> {
        Box::pin(async { SendOutcome::Done("https://example.com/meeting".into()) })
    }
}
