//! 6-5 申込書が返ってきた。中身を確かめる (J13)。
//!
//! クラウドサインで締結した申込書を、計上の後 (J15) でなく、返ってきた時点で読んで取引と照らす。
//! 読み取り (4-1) と照合 (4-2) は 1 次チェックの部品 (`first_check`) と同じものを使う。
//! 合わない所と人がすることを出す。読めないときは「読めない」と出し、取引の値だけを並べる。
//!
//! - 「やること」の取引は商談の取引 (A ヨミから成約にする方)。始まりは締結の時刻
//! - 書類の ID は行の key の末尾 `:doc:<ID>` から読む。無ければ、始まりの 14 日前から後に締結した、
//!   会社名が同じ書類を探す (仮)
//! - 商談の取引は売上額 (`sales_amount`) が空のことが多いので、空なら金額 (`amount`) と比べる
//!
//! ## やらないこと
//! CloudSign・HubSpot に書かない。ステージを移さない (人が HubSpot でする)。AI を呼ばない。

use super::first_check::{
    check_draft, cloudsign, deal_only, find_form, notice_text, read_document, warn_other, Found,
};
use super::settings::SettingSpec;
use super::*;
use crate::flow::order::first_check::{first_check, FirstCheckResult, Verdict};
use crate::flow::order::read_form::{FormLabels, OrderForm};
use crate::flow::order::{settings as order_settings, source};
use crate::flow::FlowObjectType;

pub static DRAFTER: OrderReturned = OrderReturned;
/// 書類の ID が key に無いとき、締結の何日前から後の書類を探すか (仮)
const LOOK_BACK_DAYS: i64 = 14;

pub struct OrderReturned;

/// key の末尾の書類の ID (`…:doc:<ID>`)。形の合わない値は使わない
fn doc_id(key: &str) -> Option<&str> {
    let (_, id) = key.rsplit_once(":doc:")?;
    let ok = !id.is_empty()
        && id.len() <= 100
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    ok.then_some(id)
}

/// 整数の円 (小数の端数がある値は読まない)
fn whole_yen(v: Option<&str>) -> Option<i64> {
    let v: f64 = v?.trim().parse().ok()?;
    (v.is_finite() && v.fract() == 0.0 && v.abs() < 1e13).then_some(v as i64)
}

/// 照らした結果から、人がすることの下書き
fn todo(verdict: Verdict) -> FlowDraft {
    let steps: &[&str] = match verdict {
        Verdict::AllMatch => &[
            "申込書と取引は、全部の項目が合っていて、読み残した文字もありません。",
            "1. 商談の担当に、申込書が返ってきて中身が合っていたことを伝えます",
            "2. 成約へ移すのは商談の担当が HubSpot でします（HR_HR からは移しません）。成約の後、計上の 1 次チェックで同じ書類をもう一度照らします",
        ],
        Verdict::Mismatch => &[
            "申込書と取引に、違う所があります（上の表の「違う」）。",
            "1. 違う所を商談の担当に確かめます。下の文を社内の Slack に貼れます",
            "2. 取引の値が違うなら HubSpot で直します。申込書が違うなら、申込書を作り直して送り直します（HR_HR からは直しません）",
            "3. 直すまで、成約へは移さないでください。違うまま成約すると、計上の取引にも違う値が写ります",
        ],
        Verdict::NeedsReview => &[
            "申込書と取引を、全部は照らせていません（上の表の「書類に無い」「取引に無い」と、注意の読み残し）。",
            "1. CloudSign で書類を開き、上の表と見比べます",
            "2. 違う所があれば、商談の担当に確かめてから直します（HR_HR からは直しません）",
        ],
    };
    FlowDraft {
        id: "todo".into(),
        kind: FlowDraftKind::Checklist,
        title: "人がすること".into(),
        body_text: Some(steps.join("\n")),
        ..Default::default()
    }
}

/// 照合の結果を下書きにする (純粋)
fn drafts(company: &str, title: &str, form: &OrderForm, r: &FirstCheckResult) -> Vec<FlowDraft> {
    let mut out = vec![check_draft(title, form, r), todo(r.verdict)];
    if r.verdict == Verdict::Mismatch {
        out.push(FlowDraft {
            id: "notice".into(),
            kind: FlowDraftKind::Notice,
            title: "商談の担当への知らせ（社内の Slack に貼る文）".into(),
            body_text: Some(notice_text(company, "取引", r)),
            ..Default::default()
        });
    }
    out
}

impl Drafter for OrderReturned {
    fn id(&self) -> &'static str {
        "order_returned"
    }
    fn label(&self) -> &'static str {
        "返ってきた申込書の確かめ"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J13"]
    }
    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![&order_settings::FORM, &order_settings::FIRST_CHECK]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            if task.object_type != FlowObjectType::Deal || task.object_id.is_empty() {
                return Ok(vec![]);
            }
            let hs = ctx.hubspot()?;
            let mut props: Vec<&str> = source::DEAL_PROPERTIES.to_vec();
            props.push("amount");
            let rec = hs
                .get_object_fresh("deals", &task.object_id, &props)
                .await?;
            let mut deal = source::deal_values(&rec.properties);
            let mut notes = Vec::new();
            if deal.amount.is_none() {
                let amount = rec.properties.get("amount").cloned().flatten();
                deal.amount = whole_yen(amount.as_deref());
                if deal.amount.is_some() {
                    notes.push(
                        "取引の売上額（sales_amount）が空なので、金額（amount）と比べています"
                            .to_string(),
                    );
                }
            }
            let labels: FormLabels = order_settings::read(ctx, &order_settings::FORM);
            let found = match (cloudsign(), doc_id(&task.key), deal.company.as_deref()) {
                (None, _, _) => Found::None(
                    "CloudSign を読む鍵がまだ入っていないため、返った申込書を読めません".into(),
                ),
                (Some(c), Some(id), _) => read_document(c, id, &labels, vec![]).await,
                (_, None, None) => {
                    Found::None("取引の会社名が空なので、どの申込書か探せません".into())
                }
                (Some(c), None, Some(company)) => {
                    find_form(c, company, &task.started_at, LOOK_BACK_DAYS, &labels).await
                }
            };
            let (title, form, other) = match found {
                Found::Form { title, form, other } => (title, form, other),
                Found::None(why) => {
                    let mut d = deal_only(&deal, format!("申込書を読めません。{why}"));
                    d.warnings.extend(notes);
                    return Ok(vec![d, todo_unread()]);
                }
            };
            let r = first_check(&form, &deal, &order_settings::first_check(ctx));
            let company = deal.company.as_deref().unwrap_or("（会社名が空の取引）");
            let mut out = drafts(company, &title, &form, &r);
            out[0].warnings.extend(notes);
            warn_other(&mut out, &other);
            Ok(out)
        })
    }
}

/// 申込書を読めなかったときの、人がすること
fn todo_unread() -> FlowDraft {
    FlowDraft {
        id: "todo".into(),
        kind: FlowDraftKind::Checklist,
        title: "人がすること".into(),
        body_text: Some(
            [
                "申込書を読めていないため、合っているかは分かりません。",
                "1. CloudSign で締結した申込書を開き、上の取引の値と見比べます",
                "2. 違う所があれば、商談の担当に確かめてから直します（HR_HR からは直しません）",
            ]
            .join("\n"),
        ),
        ..Default::default()
    }
}

#[cfg(test)]
#[path = "order_returned_tests.rs"]
mod tests;
