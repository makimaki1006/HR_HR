//! D214 初回 MTG の準備 (J19d・J19e・J19・J19b)。用意するものの一覧を並べる。**読むだけ**で、何も書かない・送らない。
//!
//! 応募の見込みは [`super::listing_forecast`] が別の欄に出す。

use super::cs_facts;
use super::*;

pub static DRAFTER: FirstPrep = FirstPrep;

pub struct FirstPrep;

impl Drafter for FirstPrep {
    fn id(&self) -> &'static str {
        "first_prep"
    }
    fn label(&self) -> &'static str {
        "初回 MTG の準備"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J19d", "J19e", "J19", "J19b"]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        _ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            cs_facts::check_deal(task)?;
            Ok(vec![checklist(task)])
        })
    }
}

fn checklist(task: &FlowTask) -> FlowDraft {
    let id = &task.object_id;
    FlowDraft {
        id: "checklist".into(),
        kind: FlowDraftKind::Doc,
        title: "初回 MTG までに用意するもの".into(),
        body_text: Some(
            "□ 求人の初稿（MTG で見せて直す形にしておく）\n\
             □ MTG の資料（契約の内容・進め方・日程）\n\
             □ 応募の見込み（下の「応募数の見込み」の欄を確かめる）\n\
             □ 引き継ぎで足りない所（目標・採用の人数・求める人・使っている媒体・契約の条件など）を FS に聞く\n\
             □ リーダーとの壁打ち（初稿・資料・見込みを見てもらう）"
                .into(),
        ),
        sources: vec![
            FlowDraftSource {
                label: "求人の初稿を作る（引き継ぎを材料に入れられます）".into(),
                url: Some(format!(
                    "/app/jobgen?deal={id}&from={}",
                    urlencoding::encode(&task.key)
                )),
                ..Default::default()
            },
            FlowDraftSource {
                label: "案件管理".into(),
                url: Some(format!("/app/job-copy?deal={id}")),
                ..Default::default()
            },
            cs_facts::deal_source(task),
        ],
        ..Default::default()
    }
}
