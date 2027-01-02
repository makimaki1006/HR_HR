//! 6-2 掲載前の検査 (J20b)。媒体に出す前の原稿に、決まりの検査を当てて「確かめる所」を並べる。
//!
//! - AI は呼ばない。求人の自動作成の仕上げ ([`finish::check`])・求人チェック・転載案と同じ決まりを使う
//! - 見る原稿は、保存してある求人の案 (見送りでないもの) が先、無ければ HubSpot の本文。どちらを見たかを出す
//! - **検査は止めない**。指摘があっても無くても、最後に確かめて記録するのは CS
//! - 原稿が無い・読めないときは「指摘なし」と言わない

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use chrono::{DateTime, FixedOffset};

use super::super::records::{PREPUBLISH_FIX, PREPUBLISH_OK};
use super::listing_status::{listing_label, ListingRow, LIVE, MAX_LISTINGS, TRANSFER_PREPARE};
use super::prepublish::{confirmed_day, read_checked};
use super::switch::FlowSwitchMode;
use super::*;
use crate::handlers::job_copy_live::transfer::{stops_of, TransferStops};
use crate::hubspot::deep_link::hubspot_portal_id;
use crate::hubspot::HubSpotRecord;
use crate::job_gen::drafts::{compose_body, hash, DraftSnapshot, DraftStatus, FACTS};
use crate::job_gen::hrhacker::GENERATION_FIELD_SPECS;
use crate::job_gen::ng_words::NgRules;
use crate::job_gen::transfer::{applicant_limits, without_allowed};
use crate::job_gen::{finish, handlers::load_ng_rules};
use crate::{listing_airwork_check, listing_salary_check, listing_text_check};

const LISTING: &str = "0-420";
const HRH_BODY: &str = "hrh_kyuujinhyou_honbun";
const AIR_BODY: &str = "aw_kyuujinhyou_honbun";
const PREFECTURE: &str = "todoufuken";
/// 1 求人に出す指摘の数
const MAX_FINDINGS: usize = 30;
/// 仕事内容の検査の種類。人の原稿は条件の節を含んでよいので「条件を書かない」の検査は外す
const BODY_KIND: &str = "body_with_conditions";

static NG: LazyLock<Option<NgRules>> = LazyLock::new(|| load_ng_rules().ok());

pub static DRAFTER: PrepublishCheck = PrepublishCheck;

pub struct PrepublishCheck;

impl Drafter for PrepublishCheck {
    fn id(&self) -> &'static str {
        "prepublish_check"
    }
    fn label(&self) -> &'static str {
        "掲載前の検査"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J20b"]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            if task.object_type != super::super::FlowObjectType::Deal || task.object_id.is_empty() {
                return Err(DraftError(
                    "この下書きは取引の「やること」にだけ出せます".into(),
                ));
            }
            let ng = NG.as_ref().ok_or_else(|| {
                DraftError("使えない言葉の一覧を読めなかったため、検査していません".into())
            })?;
            let read = read_checked(ctx, &task.object_id).await?;
            let (truncated, missing) = (read.truncated, read.missing);
            let targets: Vec<ListingRow> = (read.listings.into_iter())
                .filter_map(|(l, target)| target.then_some(l))
                .collect();
            let ids: Vec<String> = targets.iter().map(|l| l.id.clone()).collect();
            let records: HashMap<String, HubSpotRecord> = if ids.is_empty() {
                HashMap::new()
            } else {
                ctx.hubspot()?
                    .batch_read(LISTING, &ids, &[HRH_BODY, AIR_BODY, PREFECTURE, FACTS])
                    .await?
                    .into_iter()
                    .map(|r| (r.id.clone(), r))
                    .collect()
            };
            let stops = stops_of(&ctx.state, &ids).await;
            let mut out: Vec<FlowDraft> = targets
                .iter()
                .map(|l| {
                    let record = ctx
                        .records
                        .iter()
                        .find(|r| r.kind == PREPUBLISH_OK && r.sub_id == l.id);
                    let copy = manuscript(records.get(&l.id));
                    let stops = stops
                        .as_ref()
                        .map(|s| s.iter().filter(|s| s.listing_id == l.id).collect())
                        .map_err(|_| ());
                    let mut d = assemble(l, &copy, stops, record, ctx.unread, ng);
                    if l.status == LIVE {
                        d.fields.insert(0, live_field(l, TRANSFER_PREPARE.mode()));
                    }
                    let fix = (ctx.records.iter())
                        .find(|r| r.kind == PREPUBLISH_FIX && r.sub_id == l.id);
                    if let Some(f) = fix.filter(|_| record.is_none() && !ctx.unread) {
                        d.warnings.insert(0, format!(
                            "直しが要る求人です（{}・{}）。今の求人を直してから、確認の記録を入れてください。",
                            f.value, f.by.trim()
                        ));
                    }
                    d.sources.push(FlowDraftSource {
                        label: "この求人を直す（案件管理）".into(),
                        url: Some(format!(
                            "/app/job-copy?deal={}&listing={}",
                            task.object_id, l.id
                        )),
                        ..Default::default()
                    });
                    d
                })
                .collect();
            if out.is_empty() {
                out.push(FlowDraft {
                    id: "none".into(),
                    title: "掲載前の検査".into(),
                    // 読めなかった求人があるときは、下の注意だけを出す
                    warnings: if missing > 0 {
                        vec![]
                    } else {
                        vec![format!(
                            "{}（求人票が無いか、公開終了か、この契約の前から公開中の求人だけです）。",
                            crate::flow::detect::NO_CHECK_LISTING
                        )]
                    },
                    ..Default::default()
                });
            }
            out[0].warnings.extend(read.note);
            if missing > 0 {
                out[0].warnings.insert(
                    0,
                    format!("この案件の求人票を {missing} 件読めませんでした。検査していません。"),
                );
            }
            if truncated {
                out[0].warnings.insert(
                    0,
                    format!("求人が {MAX_LISTINGS} 件を超えています。最初の {MAX_LISTINGS} 件だけ検査しています。"),
                );
            }
            Ok(out)
        })
    }
}

/// もう公開中の求人に添える欄（D318）。案を自動で作るかと、作れる求人票かで、次に起きることを書き分ける
fn live_field(l: &ListingRow, prepare: FlowSwitchMode) -> FlowDraftField {
    let next = if !l.hrh {
        "内容を確かめて OK にします（ほかの媒体に載せる案は、HRハッカーの求人票からだけ作れます）"
    } else if prepare == FlowSwitchMode::Auto {
        "内容を確かめて OK にすると、ほかの媒体に載せる案を作ります"
    } else {
        "内容を確かめて OK にします。ほかの媒体に載せる案は、案件管理で作ります"
    };
    FlowDraftField {
        label: "公開の状態".into(),
        current: Some("もう公開中です".into()),
        proposed: Some(next.into()),
        source: "HubSpot の求人票の kyuujin_status".into(),
    }
}

/// 検査する原稿
#[derive(Debug, Clone, PartialEq)]
enum Copy {
    /// HRハッカーの 84 列。`source` は、数字などを照らすもとの資料 (案だけにある)
    Hrh {
        from: String,
        row: BTreeMap<String, String>,
        source: Option<String>,
        prefecture: String,
        /// 案を保存した時刻
        saved_at: Option<DateTime<FixedOffset>>,
        warnings: Vec<String>,
    },
    Air {
        body: String,
    },
    /// 原稿を見られない理由
    None(String),
}

fn prop<'a>(r: &'a HubSpotRecord, name: &str) -> &'a str {
    r.properties
        .get(name)
        .and_then(|v| v.as_deref())
        .unwrap_or("")
}

/// 保存してある求人の案 (掲載前の検査が見る原稿) が、今の HubSpot の本文 (HRハッカー) に入っていないか。
/// 案が無い・読めない・見送りなら false (検査も本文を見るので、ずれない)。
/// 比べるのは原稿の文の欄だけ (番号・制作メモ・公開の設定と日時・応募の知らせ先・画像は比べない)。
/// 空白・改行・HTML の書き方の違いは無視する
pub(crate) fn saved_draft_not_in_body(facts: &str, body: &str) -> bool {
    let facts = facts.trim();
    if facts.is_empty() {
        return false;
    }
    let Some(d) = serde_json::from_str::<DraftSnapshot>(facts)
        .ok()
        .filter(DraftSnapshot::valid)
    else {
        return false;
    };
    if d.review_status == DraftStatus::Rejected {
        return false;
    }
    let now = listing_salary_check::parse_body(body);
    crate::job_gen::hrhacker::HRHACKER_COLUMNS
        .iter()
        .filter(|c| !crate::job_gen::transfer::NOT_CONDITIONS.contains(c) && !c.starts_with("画像"))
        .any(|c| {
            plain_text(d.row.get(*c).map_or("", String::as_str))
                != plain_text(now.get(*c).map_or("", String::as_str))
        })
}

/// 保存してある求人の案の画像が、今の本文の画像と違うか (画像は比べていないことを知らせるため)。
/// 案の画像が空の列は比べない
pub(crate) fn saved_draft_images_differ(facts: &str, body: &str) -> bool {
    let Some(d) = serde_json::from_str::<DraftSnapshot>(facts.trim())
        .ok()
        .filter(DraftSnapshot::valid)
        .filter(|d| d.review_status != DraftStatus::Rejected)
    else {
        return false;
    };
    let now = listing_salary_check::parse_body(body);
    crate::job_gen::hrhacker::HRHACKER_COLUMNS
        .iter()
        .filter(|c| c.starts_with("画像"))
        .any(|c| {
            let saved = d.row.get(*c).map_or("", |v| v.trim());
            !saved.is_empty() && saved != now.get(*c).map_or("", |v| v.trim())
        })
}

/// 比べるための文: HTML のタグ (名前の分かるものだけ) と文字の参照を外し、空白と改行を全部除く。
/// 「<必須>」「<Web面接可>」のような、タグでない < > は文字として残す
fn plain_text(v: &str) -> String {
    static TAG: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)</?(?:br|p|div|span|ul|ol|li|b|strong|i|em|u|a|h[1-6]|table|thead|tbody|tfoot|tr|td|th|caption|colgroup|col|font)(?:\s[^<>]*)?/?>",
        )
        .unwrap()
    });
    let v = TAG.replace_all(v, "");
    v.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// 原稿を読むのに要る求人票の項目
pub(crate) const MANUSCRIPT_PROPERTIES: [&str; 4] = [HRH_BODY, AIR_BODY, PREFECTURE, FACTS];

/// 掲載前の確認が見たのと同じ原稿 (HRハッカーの 84 列)。HRハッカーの原稿が無ければ理由を返す
pub(crate) fn hrh_manuscript(
    record: Option<&HubSpotRecord>,
) -> Result<BTreeMap<String, String>, String> {
    match manuscript(record) {
        Copy::Hrh { row, .. } => Ok(row),
        Copy::Air { .. } => Err("AirWork の原稿なので、HRハッカーの CSV は作りません".into()),
        Copy::None(why) => Err(why),
    }
}

fn manuscript(record: Option<&HubSpotRecord>) -> Copy {
    let Some(r) = record else {
        return Copy::None("求人票を読めませんでした。検査していません。".into());
    };
    let body = prop(r, HRH_BODY);
    let prefecture = prop(r, PREFECTURE).trim().to_string();
    let saved = prop(r, FACTS).trim();
    let mut warnings = vec![];
    if !prop(r, AIR_BODY).trim().is_empty() && !(body.trim().is_empty() && saved.is_empty()) {
        warnings.push(
            "この求人には AirWork の本文もあります。HRハッカーの原稿だけを検査しています。".into(),
        );
    }
    if !saved.is_empty() {
        match serde_json::from_str::<DraftSnapshot>(saved)
            .ok()
            .filter(DraftSnapshot::valid)
        {
            Some(d) if d.review_status != DraftStatus::Rejected => {
                if d.manual_edit
                    .as_ref()
                    .is_some_and(|e| e.published_hash != hash(body))
                {
                    warnings.push(
                        "この案を直したあとに、掲載中の本文が変わっています。どちらを出すか確かめてください。"
                            .into(),
                    );
                }
                let saved_at = DateTime::parse_from_rfc3339(&d.created_at)
                    .map(|t| t.with_timezone(&crate::flow::detect::jst()))
                    .ok();
                let day = saved_at
                    .map(|t| t.format("%Y-%m-%d").to_string())
                    .unwrap_or_default();
                let from = format!(
                    "保存してある求人の案（{day}・{}・{}）",
                    if d.manual_edit.is_some() {
                        "人が直した案"
                    } else {
                        "作ったままの案。人が直した記録はありません"
                    },
                    if d.review_status == DraftStatus::Adopted {
                        "採用"
                    } else {
                        "確認待ち"
                    }
                );
                let source = format!("{}\n{body}", d.source_text.as_deref().unwrap_or(""));
                return Copy::Hrh {
                    from,
                    row: d.row,
                    source: Some(source),
                    prefecture,
                    saved_at,
                    warnings,
                };
            }
            Some(_) => {}
            None => warnings.push(
                "保存してある求人の案を読めませんでした。HubSpot の本文だけを検査しています。"
                    .into(),
            ),
        }
    }
    if !body.trim().is_empty() {
        return Copy::Hrh {
            from: "HubSpot の求人の本文（HRハッカー）".into(),
            row: listing_salary_check::parse_body(body)
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
            source: None,
            prefecture,
            saved_at: None,
            warnings,
        };
    }
    let air = prop(r, AIR_BODY);
    if !air.trim().is_empty() {
        return Copy::Air { body: air.into() };
    }
    Copy::None(if saved.is_empty() {
        "HubSpot に、この求人の案も本文もありません。検査していません。媒体か原稿のファイルで確かめてください。".into()
    } else {
        "保存してある求人の案を読めず、本文もありません。検査していません。".into()
    })
}

/// 仕上げの検査の文を、画面の言葉に直す
fn plain(issue: &str) -> String {
    issue
        .replace("原文に無い数字", "ほかの欄・元の資料に無い数字")
        .replace("NGワード", "求人に使えない言葉")
        .replace("作り方の説明", "原稿に入らない説明")
        .replace("作り方の言葉が混じった", "原稿に入らない言葉")
}

/// 使えない言葉・年齢や性別の指摘か
fn is_expression(issue: &str) -> bool {
    ["NGワード", "年齢・性別の条件"]
        .iter()
        .any(|k| issue.starts_with(k))
}

/// 仕上げの検査。使えない言葉と年齢・性別だけは、転載案と同じく、使ってよい書き方 (定年・再雇用の年齢など) を
/// 伏せてから見る。同じ欄にある本当の年齢の制限は残る
fn check(
    key: &str,
    kind: &str,
    text: &str,
    max_len: Option<usize>,
    source: &str,
    ng: &NgRules,
) -> Vec<String> {
    let run = |text: &str| finish::check(key, kind, text, max_len, source, ng, &finish::no_extra());
    let mut out = run(text);
    let masked = without_allowed(text);
    if masked != text {
        out.retain(|i| !is_expression(i));
        out.extend(run(&masked).into_iter().filter(|i| is_expression(i)));
    }
    // 「主婦（夫）限定」のように、言葉そのものは使えても応募できる人を絞る書き方。
    // 年齢の書き方は、もう指摘に出ている言葉だけのものなら重ねない
    let shown = out
        .iter()
        .find_map(|i| i.strip_prefix("年齢・性別の条件: "))
        .map(str::to_string);
    out.extend(applicant_limits(text, shown.as_deref()));
    out
}

/// 文章の欄を、求人の自動作成の仕上げと同じ決まりで見る
fn text_issues(copy: &Copy, ng: &NgRules) -> Vec<String> {
    let mut out = vec![];
    let mut push = |column: &str, issues: Vec<String>| {
        out.extend(issues.iter().map(|i| format!("{column}: {}", plain(i))));
    };
    match copy {
        Copy::Hrh { row, source, .. } => {
            for spec in GENERATION_FIELD_SPECS.iter() {
                let text = row.get(spec.column).map_or("", |v| v.as_str());
                if text.trim().is_empty() {
                    continue; // 空の欄は求人チェックが見る
                }
                // 案は、ほかの欄と元の資料に照らす。本文だけのときは照らすもとが無いので、本文そのもの
                let source = match source {
                    Some(s) => {
                        let mut others = row.clone();
                        others.remove(spec.column);
                        format!("{}\n{s}", compose_body(&others))
                    }
                    None => compose_body(row),
                };
                let kind = if spec.key == "job_description" {
                    BODY_KIND
                } else {
                    spec.key
                };
                push(
                    spec.column,
                    check(spec.key, kind, text, Some(spec.max_len), &source, ng),
                );
            }
        }
        Copy::Air { body } => {
            for (column, text) in listing_airwork_check::parse_body(body) {
                if !["キャッチコピー", "仕事内容", "職種", "求める人材"].contains(&column)
                    || text.trim().is_empty()
                {
                    continue;
                }
                push(column, check(column, BODY_KIND, &text, None, body, ng));
            }
        }
        Copy::None(_) => {}
    }
    out
}

/// 求人チェックと同じ決まり (給与・書きかけ・空の欄など)
fn listing_issues(copy: &Copy) -> Vec<String> {
    let found = match copy {
        Copy::Hrh {
            row, prefecture, ..
        } => {
            let body = compose_body(row);
            let mut f = listing_salary_check::check(
                Some(prefecture.as_str()).filter(|p| !p.is_empty()),
                &body,
            );
            f.extend(listing_text_check::check(&body));
            f
        }
        Copy::Air { body } => listing_airwork_check::check(body),
        Copy::None(_) => vec![],
    };
    found
        .iter()
        .map(|f| format!("{}: {}", f.category.label(), f.detail))
        .collect()
}

/// 求人 1 件の下書き。`id` は画面が「掲載前の確認をした」を記録するときに求人の番号を読む
fn assemble(
    l: &ListingRow,
    copy: &Copy,
    stops: Result<Vec<&TransferStops>, ()>,
    record: Option<&FlowRecordValue>,
    unread: bool,
    ng: &NgRules,
) -> FlowDraft {
    let mut warnings = vec![];
    let from = match copy {
        Copy::Hrh {
            from, warnings: w, ..
        } => {
            warnings.extend(w.iter().cloned());
            from.clone()
        }
        Copy::Air { .. } => "HubSpot の求人の本文（AirWork）".into(),
        Copy::None(why) => {
            warnings.push(why.clone());
            "見られませんでした".into()
        }
    };
    if let (
        Copy::Hrh {
            saved_at: Some(saved),
            ..
        },
        Some(r),
    ) = (copy, record)
    {
        if DateTime::parse_from_rfc3339(&r.at).is_ok_and(|at| *saved > at) {
            warnings.push(
                "掲載前の確認を記録した後に、案が変わっています。確認し直してください。".into(),
            );
        }
    }
    let mut findings = listing_issues(copy);
    findings.extend(text_issues(copy, ng));
    let transfer = match &stops {
        Err(()) => {
            warnings.push(
                "転載案の記録を読めませんでした。転載案があるかどうかも分かりません。".into(),
            );
            "読めませんでした".to_string()
        }
        Ok(s) if s.is_empty() => "転載案なし".to_string(),
        Ok(s) => {
            for t in s {
                findings.extend(
                    t.stops
                        .iter()
                        .map(|x| format!("転載案（{}）{x}", t.medium_name)),
                );
            }
            s.iter()
                .map(|t| format!("{}: 直す所 {} 件", t.medium_name, t.stops.len()))
                .collect::<Vec<_>>()
                .join("、")
        }
    };
    findings.sort();
    findings.dedup();
    let total = findings.len();
    findings.truncate(MAX_FINDINGS);
    if total > MAX_FINDINGS {
        warnings.push(format!(
            "指摘が {total} 件あります。{MAX_FINDINGS} 件だけ出しています。"
        ));
    }
    let checked = !matches!(copy, Copy::None(_));
    let body_text = if total > 0 {
        findings
            .iter()
            .map(|f| format!("・{}", f.split_whitespace().collect::<Vec<_>>().join(" ")))
            .collect::<Vec<_>>()
            .join("\n")
    } else if checked {
        "決まりの検査で見つかった所はありません。事実の誤りや言い回しは見ていないので、原稿を読んで確かめてください。"
            .into()
    } else {
        "検査していません。".into()
    };
    let confirmed = match record {
        _ if unread => "読めませんでした".to_string(),
        None => "まだ".into(),
        Some(r) => confirmed_day(r).map_or_else(
            || "記録が読めません".into(),
            |d| format!("{d}（{}）", r.by.trim()),
        ),
    };
    let row = |label: &str, current: String, source: &str| FlowDraftField {
        label: label.into(),
        current: Some(current),
        proposed: None,
        source: source.into(),
    };
    FlowDraft {
        id: format!("listing-{}", l.id),
        kind: FlowDraftKind::Checklist,
        title: if l.status == LIVE {
            format!("{}（求人 {}・公開中）", listing_label(l), l.id)
        } else {
            format!("{}（求人 {}）", listing_label(l), l.id)
        },
        body_text: Some(body_text),
        fields: vec![
            row("見た原稿", from, "HubSpot の求人票"),
            row(
                "指摘",
                if checked || total > 0 {
                    format!("{total} 件")
                } else {
                    "検査していません".into()
                },
                "決まりの検査（AI は使わない）",
            ),
            row("転載案", transfer, "HR_HR の転載案"),
            row("掲載前の確認", confirmed, "HR_HR の記録"),
        ],
        sources: vec![FlowDraftSource {
            label: "求人票（HubSpot）".into(),
            url: Some(format!(
                "https://app.hubspot.com/contacts/{}/record/{LISTING}/{}/",
                hubspot_portal_id(),
                l.id
            )),
            ..Default::default()
        }],
        warnings,
        ..Default::default()
    }
}

#[cfg(test)]
#[path = "prepublish_check_tests.rs"]
mod tests;
