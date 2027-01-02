//! 4-1・4-2 返った申込書と計上の取引の照合 (J15)。
//!
//! CloudSign の締結済みの書類を読むだけで、CloudSign・HubSpot には何も書かない。
//! 全部合うと「計上待ち」へ進めてよい案 (D99)、はっきり違うと FS への知らせの文を出す。キャンセルにはしない。
//! 計上のパイプラインは今の書き込みの経路 (`crm::queue_pipelines`) の対象でないので、押すボタンは出さない。
//! 案と根拠と、HubSpot で取引を開く入口だけを見せ、移すのは人が HubSpot でする (2026-12-30 調整役)。
//!
//! CloudSign で読めないときは、人が画面で選んだ PDF の値 (`order::form_record`) で照らす。この取引に無ければ、
//! 商談の取引で入れた、会社名が同じ 1 件を使う。
//!
//! 申込書を探して読む所と照合の表は、返ってきた時点の確かめ (J13、`order_returned`) と共用する。

use std::sync::OnceLock;

use super::settings::SettingSpec;
use super::*;
use crate::flow::order::cloudsign::{link_keys, CloudSignClient, Document, ListQuery};
use crate::flow::order::first_check::{
    first_check, split_company, CheckField, DealValues, FirstCheckResult, Verdict,
};
use crate::flow::order::form_record::FlowOrderFormValues;
use crate::flow::order::read_form::{read_form_pdf, FormLabels, OrderForm};
use crate::flow::order::{settings as order_settings, source};
use crate::flow::records::{self, FlowRecordValue};

pub static DRAFTER: FirstCheck = FirstCheck;
const NEXT_STAGE: &str = "計上待ち";
/// 計上に入る何日前に締結した書類まで探すか (仮)
const LOOK_BACK_DAYS: i64 = 180;
/// 書類の一覧を読むページ数の上限 (1 ページ 100 件。仮)
const MAX_PAGES: u32 = 5;

pub struct FirstCheck;

/// 申込書を読んだ結果
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Found {
    Form {
        /// 何を読んだか (根拠に出す文)
        title: String,
        form: Box<OrderForm>,
        /// 会社名が同じで、読んでいない締結済みの書類の題名 (探せなかったときは理由)
        other: Result<Vec<String>, String>,
        /// 人が画面で入れた値で照らすとき。CloudSign で読んだなら None
        hand: Option<Hand>,
    },
    /// 読めなかった・1 つに決まらなかった理由
    None(String),
}

/// 人が画面で入れた値の出どころ
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Hand {
    /// PDF から読んだ値が元か (false なら全部を手で入れた)
    from_pdf: bool,
    /// 人が直した欄の名前
    edited: Vec<String>,
    /// CloudSign の書類で照らせなかった理由
    why: String,
    /// CloudSign を見たうえで決められなかったか (鍵が無いだけなら false)
    looked: bool,
}

pub(crate) fn cloudsign() -> Option<&'static CloudSignClient> {
    static C: OnceLock<Option<CloudSignClient>> = OnceLock::new();
    C.get_or_init(CloudSignClient::from_env).as_ref()
}

/// 会社名が同じ締結済みの書類 (使う書類, 外した書類)。申込書という名前の書類があれば、それだけを使う
pub(crate) fn same_company<'a>(
    docs: &'a [Document],
    company: &str,
) -> (Vec<&'a Document>, Vec<&'a Document>) {
    let want = split_company(company).core;
    if want.is_empty() {
        return Default::default();
    }
    let hit: Vec<&Document> = docs
        .iter()
        .filter(|d| d.is_signed())
        .filter(|d| {
            let k = link_keys(d);
            k.title_company
                .iter()
                .chain(&k.organizations)
                .any(|n| split_company(n).core == want)
        })
        .collect();
    if hit.iter().any(|d| d.title.contains("申込書")) {
        hit.into_iter().partition(|d| d.title.contains("申込書"))
    } else {
        (hit, vec![])
    }
}

fn unread(e: impl std::fmt::Display) -> Found {
    Found::None(unread_text(e))
}

fn unread_text(e: impl std::fmt::Display) -> String {
    tracing::warn!(error = %e, "flow: CloudSign を読めませんでした");
    "CloudSign を読めませんでした。少し待ってから作り直してください".into()
}

/// `from` から後に締結した書類の全部。読めない・多すぎるときは理由 (一部だけで「無い」と言わない)
pub(crate) async fn signed_since(
    client: &CloudSignClient,
    from: Option<String>,
) -> Result<Vec<Document>, String> {
    let mut docs = Vec::new();
    for page in 1..=MAX_PAGES {
        let list = client
            .list_documents(&ListQuery::signed(from.clone(), None, page))
            .await
            .map_err(unread_text)?;
        let n = list.documents.len();
        docs.extend(list.documents);
        if !more_pages(n, list.total, docs.len())? {
            return Ok(docs);
        }
    }
    Err("締結済みの書類が多く、全部は見られませんでした。CloudSign で探してください".into())
}

/// `entered` の `back_days` 日前から後に締結した書類を全部読む。読めない・全部は見られないときは理由
async fn signed_docs(
    client: &CloudSignClient,
    entered: &str,
    back_days: i64,
) -> Result<Vec<Document>, String> {
    let from = chrono::DateTime::parse_from_rfc3339(entered)
        .ok()
        .map(|t| (t - chrono::Duration::days(back_days)).to_rfc3339());
    signed_since(client, from).await
}

/// 次のページを読むか。件数 (`total`) に届かないまま空のページが返ったら、全部は見られていない
fn more_pages(n: usize, total: Option<i64>, read: usize) -> Result<bool, String> {
    let short = total.is_some_and(|t| t > read as i64);
    if n == 0 && short {
        return Err(
            "締結済みの書類の一覧が途中で切れ、全部は見られませんでした。CloudSign で探してください"
                .into(),
        );
    }
    Ok(n > 0 && (short || (total.is_none() && n >= 100)))
}

/// この取引の申込書を探して読む。`entered` の `back_days` 日前から後に締結した書類を見る
pub(super) async fn find_form(
    client: &CloudSignClient,
    company: &str,
    entered: &str,
    back_days: i64,
    labels: &FormLabels,
) -> Found {
    let docs = match signed_docs(client, entered, back_days).await {
        Ok(d) => d,
        Err(why) => return Found::None(why),
    };
    let (hit, other) = same_company(&docs, company);
    let other = Ok(other.iter().map(|d| d.title.trim().to_string()).collect());
    let id = match hit.as_slice() {
        [] => {
            return Found::None("会社名が同じ締結済みの申込書が、CloudSign に見つかりません".into())
        }
        [one] => one.id.clone(),
        many => {
            return Found::None(format!(
                "会社名が同じ締結済みの書類が {} 件あり、どれか決められません（{}）",
                many.len(),
                many.iter()
                    .map(|d| d.title.trim())
                    .collect::<Vec<_>>()
                    .join("・")
            ))
        }
    };
    read_document(client, &id, labels, other).await
}

/// ID の分かっている書類を読み、同じ会社のほかの締結済みの書類も探す (`entered` の `back_days` 日前から)。
/// 会社名が空・一覧を読めないときは、ほかの書類があるかは「確かめていない」にする
pub(super) async fn find_by_id(
    client: &CloudSignClient,
    id: &str,
    company: Option<&str>,
    entered: &str,
    back_days: i64,
    labels: &FormLabels,
) -> Found {
    let other = match company {
        None => Err("取引の会社名が空です".to_string()),
        Some(company) => signed_docs(client, entered, back_days).await.map(|docs| {
            let (hit, rest) = same_company(&docs, company);
            hit.into_iter()
                .chain(rest)
                .filter(|d| d.id != id)
                .map(|d| d.title.trim().to_string())
                .collect()
        }),
    };
    read_document(client, id, labels, other).await
}

/// 書類 1 つを読む (ID が分かっているとき)。`other` は同じ会社の、読んでいない締結済みの書類の題名
/// (探せなかったときは理由)
pub(super) async fn read_document(
    client: &CloudSignClient,
    id: &str,
    labels: &FormLabels,
    other: Result<Vec<String>, String>,
) -> Found {
    let doc = match client.document(id).await {
        Ok(d) => d,
        Err(e) => return unread(e),
    };
    if !doc.is_signed() {
        return Found::None("この書類はまだ締結されていません".into());
    }
    let mut files = doc.files.clone();
    files.sort_by_key(|f| f.order.unwrap_or(i64::MAX));
    let Some(first) = files.first() else {
        return Found::None("申込書の書類に、ファイルが付いていません".into());
    };
    let pdf = match client.file_pdf(&doc.id, &first.id).await {
        Ok(b) => b,
        Err(e) => return unread(e),
    };
    let labels = labels.clone();
    let read = tokio::task::spawn_blocking(move || read_form_pdf(&pdf, &labels)).await;
    let Ok(Ok(mut form)) = read else {
        return Found::None(
            "申込書の PDF から文字を読めませんでした。書類を開いて見比べてください".into(),
        );
    };
    // 読んでいないファイルがあれば「全部合う」と言わない
    if files.len() > 1 {
        form.unread.push(format!(
            "ほかに {} 個のファイルがあります。読んだのは 1 個目だけです",
            files.len() - 1
        ));
    }
    Found::Form {
        title: format!("CloudSign の書類「{}」", doc.title.trim()),
        form: Box::new(form),
        other,
        hand: None,
    }
}

/// 人が画面で入れた申込書の値 (CloudSign で読めないとき)。`why` は CloudSign で照らせなかった理由
pub(super) fn picked(r: &FlowRecordValue, why: &str) -> Option<Found> {
    let v = FlowOrderFormValues::parse(&r.value)?;
    let day = crate::flow::detect::parse_hubspot_time(&r.at)
        .map_or(String::new(), |t| t.format("%Y-%m-%d").to_string());
    let title = if v.from_pdf {
        let edited = match v.edited.len() {
            0 => String::new(),
            _ => format!("。人が直した欄: {}", v.edited.join("・")),
        };
        format!(
            "画面で選んだ申込書の PDF（{} が {day} に値を確かめた{edited}）",
            r.by
        )
    } else {
        format!(
            "人が手で入れた値（{} が {day} に入れた。PDF は読んでいません）",
            r.by
        )
    };
    Some(Found::Form {
        title,
        form: Box::new(v.to_form()),
        other: if v.others_checked {
            Ok(vec![])
        } else {
            Err(
                "申込書の値を入れるときに「ほかの書類で中身が変わっていない」の印が付いていません"
                    .into(),
            )
        },
        hand: Some(Hand {
            from_pdf: v.from_pdf,
            edited: v.edited,
            why: why.into(),
            looked: cloudsign().is_some(),
        }),
    })
}

/// 画面の欄の名前 (「明細2 開始日」など) が、照合のどの項目に当たるか
fn field_of(label: &str) -> Option<CheckField> {
    Some(match label.rsplit(' ').next()? {
        "宛名" | "法人名" => CheckField::Company,
        "プラン" => CheckField::Plan,
        "単価（税別）" | "小計（税別）" | "税額" | "総計（税込）" => {
            CheckField::Amount
        }
        "開始日" => CheckField::StartDate,
        "月数" | "終了日" => CheckField::Period,
        _ => return None,
    })
}

/// 人が入れた値だと分かる印を項目に付け、言い切れないときは「人が確かめる」に下げる
pub(super) fn apply_hand(r: &mut FirstCheckResult, hand: &Hand) {
    let edited: Vec<CheckField> = hand.edited.iter().filter_map(|l| field_of(l)).collect();
    for row in &mut r.rows {
        let mark = if !hand.from_pdf {
            "申込書の側は、人が手で入れた値です"
        } else if edited.contains(&row.field) {
            "申込書の側は、人が直した値です"
        } else {
            continue;
        };
        if row.document.is_some() {
            row.note = Some(match row.note.take() {
                Some(n) => format!("{n}。{mark}"),
                None => mark.into(),
            });
        }
    }
    if !hand.from_pdf {
        downgrade(
            r,
            "PDF を読まずに、人が入れた値で照らしました。締結した申込書を開いて、値を見比べてください"
                .into(),
        );
    }
    if hand.looked {
        downgrade(
            r,
            format!(
                "CloudSign の書類では照らせませんでした（{}）。代わりに、人が画面で入れた値で照らしています",
                hand.why
            ),
        );
    } else {
        r.problems
            .push("CloudSign を読む鍵が無いので、締結済みかどうかは確かめていません".into());
    }
}

/// 照合の題に、人の値で照らしたことを出す
pub(super) fn hand_title(title: &str, hand: Option<&Hand>) -> String {
    match hand {
        Some(h) if !h.from_pdf => format!("{title}（人が入れた値で照らしました）"),
        Some(h) if !h.edited.is_empty() => format!("{title}（人が直した欄があります）"),
        _ => title.into(),
    }
}

/// 取引に付いた申込書の値
pub(super) fn picked_of(own: &[FlowRecordValue], why: &str) -> Option<Found> {
    own.iter()
        .find(|r| r.kind == records::ORDER_FORM)
        .and_then(|r| picked(r, why))
}

/// 商談の取引で入れた申込書の値のうち、この計上の取引と同じ会社のもの。
/// `entered` の [`LOOK_BACK_DAYS`] 日前から後に入れた 1 件だけのときに使う。使えなければ [`Found::None`]
/// (2 件以上あれば、どれか決めずに件数を足す)
fn picked_by_company(all: &[FlowRecordValue], company: &str, entered: &str, why: &str) -> Found {
    let time = crate::flow::detect::parse_hubspot_time;
    let none = || Found::None(why.into());
    let Some(entered) = time(entered) else {
        return none();
    };
    let from = entered - chrono::Duration::days(LOOK_BACK_DAYS);
    let want = split_company(company).core;
    let hit: Vec<&FlowRecordValue> = (all.iter())
        .filter(|r| time(&r.at).is_some_and(|t| t >= from))
        .filter(|r| {
            FlowOrderFormValues::parse(&r.value)
                .is_some_and(|v| v.names().any(|n| split_company(n).core == want))
        })
        .collect();
    match hit.as_slice() {
        _ if want.is_empty() => none(),
        [one] => picked(one, why).unwrap_or_else(none),
        [] => none(),
        many => Found::None(format!(
            "{why}。商談の取引で入れた同じ会社の申込書の値が {} 件あり、どれか決められません。この取引の分を下の欄で入れてください",
            many.len()
        )),
    }
}

/// 「全部合う」を「人が確かめる」に下げ、理由を足す (違う所がある見立てはそのまま)
fn downgrade(r: &mut FirstCheckResult, why: String) {
    if r.verdict == Verdict::AllMatch {
        r.verdict = Verdict::NeedsReview;
    }
    r.problems.push(why);
}

/// 同じ会社の、読んでいない締結済みの書類 (覚書など) があれば、全部合っても「人が確かめる」にする (D69)
pub(super) fn apply_others(r: &mut FirstCheckResult, other: &Result<Vec<String>, String>) {
    match other {
        Ok(o) if o.is_empty() => {}
        Ok(o) => downgrade(
            r,
            format!(
                "同じ会社の締結済みの書類がほかに {} 件あり、読んでいません。金額や期間を変える書類でないか確かめてください（{}）",
                o.len(),
                o.join("・")
            ),
        ),
        Err(why) => downgrade(
            r,
            format!("同じ会社のほかの締結済みの書類があるかは、確かめていません（{why}）"),
        ),
    }
}

/// 同じ中身の取引を探すパイプライン。J13 は商談と納品管理、J15 は計上 (混ぜると、同じ契約のもう 1 つの取引が当たる)
pub(super) const ORDER_PIPELINES: [&str; 2] = ["21724969", "21596025"];
/// 同じ中身の取引を読むページ数の上限 (1 ページ 100 件。仮)
const TWIN_PAGES: usize = 3;

/// 整数の円 (小数の端数がある値は読まない)
pub(super) fn whole_yen(v: Option<&str>) -> Option<i64> {
    let v: f64 = v?.trim().parse().ok()?;
    (v.is_finite() && v.fract() == 0.0 && v.abs() < 1e13).then_some(v as i64)
}

/// 会社名の中身・プラン・金額・開始日・満了日が同じか
fn same_contents(a: &DealValues, b: &DealValues) -> bool {
    let core = |v: &DealValues| v.company.as_deref().map(|c| split_company(c).core);
    let plan = |v: &DealValues| v.plan.as_deref().map(str::trim).map(str::to_string);
    core(a).is_some()
        && core(a) == core(b)
        && plan(a) == plan(b)
        && a.amount == b.amount
        && a.start == b.start
        && a.end == b.end
}

/// 同じ中身の、ほかの取引の数を HubSpot で数える (開始日の前後 1 日・`pipelines` の中を読み、手元で比べる)。
/// `amount_fallback` なら、売上額が空の取引は金額 (`amount`) で比べる (J13)
pub(super) async fn twins(
    hs: &crate::hubspot::HubSpotClient,
    deal_id: &str,
    deal: &DealValues,
    pipelines: &[&str],
    amount_fallback: bool,
) -> Result<usize, String> {
    let Some(start) = deal.start else {
        return Err("取引の契約開始日が空です".into());
    };
    let ms = |d: chrono::NaiveDate| {
        d.and_hms_opt(0, 0, 0)
            .and_then(|t| t.and_local_timezone(crate::flow::detect::jst()).single())
            .map_or(0, |t| t.timestamp_millis())
    };
    let from = ms(start - chrono::Duration::days(1));
    let to = ms(start + chrono::Duration::days(2)) - 1;
    let mut props: Vec<&str> = source::DEAL_PROPERTIES.to_vec();
    props.push("amount");
    let mut after: Option<String> = None;
    let mut rows: Vec<(String, DealValues)> = Vec::new();
    for page in 0.. {
        if page == TWIN_PAGES {
            return Err("開始日が同じ取引が多く、全部は見られませんでした".into());
        }
        let mut body = serde_json::json!({
            "filterGroups": [{"filters": [
                {"propertyName": "pipeline", "operator": "IN", "values": pipelines},
                {"propertyName": "contract_start_date", "operator": "GTE", "value": from.to_string()},
                {"propertyName": "contract_start_date", "operator": "LTE", "value": to.to_string()},
            ]}],
            "properties": props,
            "sorts": [{"propertyName": "hs_object_id", "direction": "ASCENDING"}],
            "limit": 100,
        });
        if let Some(a) = &after {
            body["after"] = serde_json::json!(a);
        }
        let v = hs.search("deals", body).await.map_err(|e| {
            tracing::warn!(error = %e, "flow: 同じ中身の取引を探せませんでした");
            "HubSpot を読めませんでした".to_string()
        })?;
        for r in v["results"].as_array().into_iter().flatten() {
            let Some(id) = r["id"].as_str() else {
                continue;
            };
            let p: std::collections::BTreeMap<String, Option<String>> = r["properties"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, v)| (k.clone(), v.as_str().map(str::to_string)))
                .collect();
            let mut values = source::deal_values(&p);
            if amount_fallback && values.amount.is_none() {
                values.amount = whole_yen(p.get("amount").cloned().flatten().as_deref());
            }
            rows.push((id.to_string(), values));
        }
        after = v["paging"]["next"]["after"].as_str().map(str::to_string);
        if after.is_none() {
            break;
        }
    }
    Ok(count_twins(deal_id, deal, &rows))
}

/// 読んだ取引のうち、自分でなく中身が同じものの数 (純粋)
fn count_twins(deal_id: &str, deal: &DealValues, rows: &[(String, DealValues)]) -> usize {
    rows.iter()
        .filter(|(id, v)| id != deal_id && same_contents(deal, v))
        .map(|(id, _)| id)
        .collect::<std::collections::BTreeSet<_>>()
        .len()
}

/// 全部合ったときだけ、同じ中身の取引がほかにあるかを確かめる。ほかにある・探せなかったら一致にしない
pub(super) async fn apply_twins(
    hs: &crate::hubspot::HubSpotClient,
    deal_id: &str,
    deal: &DealValues,
    pipelines: &[&str],
    amount_fallback: bool,
    r: &mut FirstCheckResult,
) {
    if r.verdict != Verdict::AllMatch {
        return;
    }
    match twins(hs, deal_id, deal, pipelines, amount_fallback).await {
        Ok(0) => {}
        Ok(n) => downgrade(
            r,
            format!("同じ中身（会社名・プラン・金額・開始日・満了日）の取引がほかに {n} 件あり、どちらの申込書か決められません"),
        ),
        Err(why) => downgrade(
            r,
            format!("同じ中身の取引がほかにあるかを、確かめられませんでした（{why}）"),
        ),
    }
}

/// 取引の値だけの表 (申込書を読めないとき、人が書類と見比べる)
pub(super) fn deal_only(deal: &DealValues, why: String) -> FlowDraft {
    let yen = |v: i64| format!("{} 円", crate::flow::order::billing::yen_text(v));
    let day = |d: chrono::NaiveDate| d.format("%Y-%m-%d").to_string();
    let f = |label: &str, v: Option<String>| FlowDraftField {
        label: label.into(),
        current: v,
        proposed: None,
        source: "申込書を開いて見比べてください".into(),
    };
    FlowDraft {
        id: "check".into(),
        kind: FlowDraftKind::Fields,
        title: "申込書を読めていません".into(),
        fields: vec![
            f("社名", deal.company.clone()),
            f("プラン", deal.plan.clone()),
            f("売上額", deal.amount.map(yen)),
            f("契約開始日", deal.start.map(day)),
            f("契約期間", deal.months.map(|m| format!("{m} か月"))),
            f("契約満了日", deal.end.map(day)),
        ],
        warnings: vec![why],
        ..Default::default()
    }
}

/// 違う所を知らせる文 (社内の Slack に人が貼る)。`what` は「計上の取引」「取引」など
pub(super) fn notice_text(company: &str, what: &str, r: &FirstCheckResult) -> String {
    let mut t = format!(
        "{company} の{what}が、返ってきた申込書と違います。どちらが正しいか教えてください。\n"
    );
    for row in r
        .rows
        .iter()
        .filter(|r| r.outcome == crate::flow::order::first_check::CheckOutcome::Mismatch)
    {
        t.push_str(&format!(
            "・{}: 申込書「{}」／取引「{}」{}\n",
            row.field.label(),
            row.document.as_deref().unwrap_or("なし"),
            row.deal.as_deref().unwrap_or("なし"),
            if row.asserted {
                ""
            } else {
                "（表記の違いかもしれません）"
            }
        ));
    }
    t.trim_end().to_string()
}

/// 照合の表 (左が取引・右が申込書)
pub(super) fn check_draft(title: &str, form: &OrderForm, r: &FirstCheckResult) -> FlowDraft {
    let head = match r.verdict {
        Verdict::AllMatch => "申込書と取引は、全部の項目が合っています",
        Verdict::Mismatch => "申込書と取引に、違う所があります",
        Verdict::NeedsReview => "申込書と取引を、人が確かめてください",
    };
    FlowDraft {
        id: "check".into(),
        kind: FlowDraftKind::Fields,
        title: head.into(),
        fields: r
            .rows
            .iter()
            .map(|row| FlowDraftField {
                label: format!("{}（左が取引・右が申込書）", row.field.label()),
                current: row.deal.clone(),
                proposed: row.document.clone(),
                source: match &row.note {
                    Some(n) => format!("{}。{n}", row.outcome.label()),
                    None => row.outcome.label().to_string(),
                },
            })
            .collect(),
        sources: std::iter::once(FlowDraftSource {
            label: title.into(),
            ..Default::default()
        })
        .chain(form.quotes.values().map(|q| FlowDraftSource {
            label: "申込書で読んだ行".into(),
            quote: Some(q.clone()),
            ..Default::default()
        }))
        .collect(),
        warnings: r.problems.clone(),
        ..Default::default()
    }
}

/// 照合の結果を下書きにする。`hubspot_url` は取引を HubSpot で開く入口
fn drafts(
    hubspot_url: &str,
    deal: &DealValues,
    title: &str,
    form: &OrderForm,
    r: &FirstCheckResult,
) -> Vec<FlowDraft> {
    let mut out = vec![check_draft(title, form, r)];
    match r.verdict {
        // D99: 押すボタンは出さない。進めてよい案と根拠と、HubSpot で開く入口だけ
        Verdict::AllMatch => out.push(FlowDraft {
            id: "stage".into(),
            kind: FlowDraftKind::StageMove,
            title: format!("「{NEXT_STAGE}」へ進めてよい案"),
            body_text: Some(format!(
                "返ってきた申込書と計上の取引は、全部の項目が合っていて、読み残した文字もありません。\n\
                 HubSpot で取引を開き、ステージを「{NEXT_STAGE}」へ移してください（HR_HR からは移しません）。\n\
                 移すと、この「やること」は消えます。"
            )),
            fields: vec![FlowDraftField {
                label: "ステージ".into(),
                current: None,
                proposed: Some(NEXT_STAGE.into()),
                source: "申込書との照合で、全部の項目が合ったため".into(),
            }],
            sources: hubspot_url
                .starts_with("https://")
                .then(|| FlowDraftSource {
                    label: "取引を HubSpot で開く".into(),
                    url: Some(hubspot_url.to_string()),
                    ..Default::default()
                })
                .into_iter()
                .collect(),
            ..Default::default()
        }),
        Verdict::Mismatch => out.push(FlowDraft {
            id: "notice".into(),
            kind: FlowDraftKind::Notice,
            title: "FS への知らせ（社内の Slack に貼る文）".into(),
            body_text: Some(notice_text(
                deal.company.as_deref().unwrap_or("（会社名が空の取引）"),
                "計上の取引",
                r,
            )),
            ..Default::default()
        }),
        Verdict::NeedsReview => {}
    }
    out
}

impl Drafter for FirstCheck {
    fn id(&self) -> &'static str {
        "first_check"
    }
    fn label(&self) -> &'static str {
        "申込書との照合"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J15", "J15d"]
    }
    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![
            &order_settings::FORM,
            &order_settings::FIRST_CHECK,
            &order_settings::MONEY,
        ]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            let hs = ctx.hubspot()?;
            let rec = hs
                .get_object_fresh("deals", &task.object_id, &source::DEAL_PROPERTIES)
                .await?;
            let deal = source::deal_values(&rec.properties);
            let found = match (cloudsign(), deal.company.as_deref()) {
                (None, _) => Found::None(
                    "CloudSign を読む鍵がまだ入っていません。返ってきた申込書の PDF を、下の欄で選んでください".into(),
                ),
                (_, None) => Found::None("取引の会社名が空なので、どの申込書か探せません".into()),
                (Some(c), Some(company)) => {
                    let labels: FormLabels = order_settings::read(ctx, &order_settings::FORM);
                    find_form(c, company, &task.started_at, LOOK_BACK_DAYS, &labels).await
                }
            };
            let found = match (found, &ctx.audit, deal.company.as_deref()) {
                (Found::None(why), Some(audit), company) => {
                    match (picked_of(&ctx.records, &why), company) {
                        (Some(own), _) => own,
                        (None, None) => Found::None(why),
                        (None, Some(c)) => match records::of_kind(audit, records::ORDER_FORM).await
                        {
                            Ok(all) => picked_by_company(&all, c, &task.started_at, &why),
                            Err(_) => Found::None(format!(
                                "{why}。商談の取引で入れた申込書の値は、いま読めませんでした"
                            )),
                        },
                    }
                }
                (found, _, _) => found,
            };
            let (title, form, other, hand) = match found {
                Found::Form {
                    title,
                    form,
                    other,
                    hand,
                } => (title, form, other, hand),
                Found::None(why) => return Ok(vec![deal_only(&deal, why)]),
            };
            let mut r = first_check(&form, &deal, &order_settings::first_check(ctx));
            apply_others(&mut r, &other);
            if let Some(h) = &hand {
                apply_hand(&mut r, h);
            }
            apply_twins(
                hs,
                &task.object_id,
                &deal,
                &[source::PIPELINE],
                false,
                &mut r,
            )
            .await;
            let mut out = drafts(&task.hubspot_url, &deal, &title, &form, &r);
            out[0].title = hand_title(&out[0].title, hand.as_ref());
            Ok(out)
        })
    }
}

#[cfg(test)]
#[path = "first_check_tests.rs"]
mod tests;
