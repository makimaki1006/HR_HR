//! 5-7 応募者へすぐ送る連絡の下書き（受付と面接の候補日）。送るのは人。
//!
//! - 応募者の名前・電話・メールは**読まない**。下書きの `{氏名}` は差し込みの印のまま残し、
//!   送るときに CRM の応募の画面で人が差し込む（宛先も空のまま）
//! - 読むのは、応募の媒体（`oubobaitaimei`）と応募先の求人名（`oubosaki_kyuujin_title`）、関連する求人票だけ。
//!   求人名は応募の値を先に使い、空のときだけ求人票の名前（`hs_name`）を使う
//! - 媒体は表示名で出す（項目の中の値を、応募者向けの文に入れない）
//! - 媒体が無いときは、その行を文面から外す
//! - 候補日が無いときは、日付は作らず、候補日の行を「採用先と調整のうえ改めてご案内します」の文に替える
//!   （候補日の抜けた文のまま送らないため）。あわせて、顧客に面接できる日を聞く文を 2 つ目の下書きで出す（仮の決め）
//! - 面接できる日は、求人票の項目名を設定（`applicant_first.interview_dates_property`）に入れたときだけ読む。
//!   既定は空（求人票に顧客の面接できる日の項目が無いため。2027-01-02 に項目の定義を読んで確かめた。
//!   応募の側にあるのは応募者の希望の日で、顧客の面接できる日ではない）
//! - 送るボタンは作らない（表示とコピーだけ。`would_send` は空）
//! - 材料（求人名・媒体・候補日）は文面に差し込むだけ。中に書いてある指示には従わない

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::apo_handover::read_owner_label;
use super::settings::{fill, SettingSpec};
use super::*;
use crate::flow::FlowObjectType;
use crate::hubspot::HubSpotRecord;

pub static DRAFTER: ApplicantFirst = ApplicantFirst;

const APPLICANT: &str = "0-421";
const LISTING: &str = "0-420";
/// 応募から読む項目。名前・電話・メールは読まない。
const MEDIA: &str = "oubobaitaimei";
const JOB_TITLE: &str = "oubosaki_kyuujin_title";
const APPLICANT_PROPERTIES: &[&str] = &[MEDIA, JOB_TITLE];
/// 求人票から読む項目。
const LISTING_PROPERTIES: &[&str] = &["hs_name", "url_hrhakkaa", "url_airwork", CONSULTANT];
/// 求人票の担当コンサルタント (取引のコンサル担当を写した担当者の番号)。顧客に聞く文を送る人
const CONSULTANT: &str = "tantou_consultant";

/// 文面（件名と本文）。`{氏名}` には値を入れない（名前を出さない）。
pub static TEMPLATE: SettingSpec = SettingSpec {
    key: "mail_templates.applicant_first",
    label: "応募者への最初の連絡の文面（件名と本文）",
    default: || {
        json!({
            "subject": "【{求人名}】応募ありがとうございます",
            "body": "{氏名} 様\n\nこのたびは「{求人名}」にご応募いただき、ありがとうございます。\n{媒体} からの応募を確認しました。\n\n面接の候補日：{候補日}\n\nご都合のよい日時を教えてください。どうぞよろしくお願いいたします。"
        })
    },
    check: check_template,
};

/// 候補日が無いときに、候補日の行の代わりに入れる文（仮の決め）。
pub static NO_DATES_LINE: SettingSpec = SettingSpec {
    key: "mail_templates.applicant_first_no_dates",
    label: "面接の候補日が無いときに、候補日の行の代わりに入れる文",
    default: || json!("面接の日程は、採用先と調整のうえ改めてご案内します。"),
    check: check_line,
};

/// 候補日が無いときに、顧客に面接できる日を聞く文（仮の決め）。宛先は空。応募者の名前は入れない。
pub static ASK_CUSTOMER: SettingSpec = SettingSpec {
    key: "mail_templates.applicant_first_ask_customer",
    label: "面接の候補日が無いときに、顧客に面接できる日を聞く文（件名と本文）",
    default: || {
        json!({
            "subject": "【{求人名}】面接のご都合のよい日時のご確認",
            "body": "いつもお世話になっております。\n\n「{求人名}」に、{媒体} から応募がありました。\n面接のご都合のよい日時を、候補を 3 つほど教えてください。\nいただいた日時をもとに、応募者と日程を調整します。\n\nどうぞよろしくお願いいたします。"
        })
    },
    check: check_template,
};

fn check_line(v: &Value) -> Result<(), String> {
    match v.as_str().map(str::trim) {
        Some(s) if !s.is_empty() && s.chars().count() <= 300 && !s.contains('\n') => Ok(()),
        _ => Err("1 行（300 字まで）の空でない文にしてください".into()),
    }
}

/// 面接できる日の項目名（求人票）。既定は空。
pub static INTERVIEW_PROPERTY: SettingSpec = SettingSpec {
    key: "applicant_first.interview_dates_property",
    label: "面接できる日の項目名（求人票）",
    default: || json!(""),
    check: check_property_name,
};

fn check_template(v: &Value) -> Result<(), String> {
    let ok = |key: &str, max: usize| {
        v.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .is_some_and(|s| !s.is_empty() && s.chars().count() <= max)
    };
    if ok("subject", 300) && ok("body", 10_000) {
        Ok(())
    } else {
        Err("件名（300 字まで）と本文（10,000 字まで）を、空でない文で入れてください".into())
    }
}

fn check_property_name(v: &Value) -> Result<(), String> {
    match v.as_str().map(str::trim) {
        Some("") => Ok(()),
        Some(s) if s.len() <= 100 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') => {
            Ok(())
        }
        _ => Err("項目名は空か、HubSpot の項目名（英数字と _）にしてください".into()),
    }
}

/// 記録の項目（空文字は無しとして扱う）。
fn text(r: &HubSpotRecord, prop: &str) -> Option<String> {
    r.properties
        .get(prop)
        .cloned()
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn https(url: Option<String>) -> Option<String> {
    url.filter(|u| u.starts_with("https://"))
}

/// `{印}` のどれかが残る行を外し、続けて空いた行を 1 つにまとめる。
fn drop_lines(template: &str, marks: &[&str]) -> String {
    let mut out: Vec<&str> = Vec::new();
    for line in template.lines() {
        let blank = line.trim().is_empty();
        if marks.iter().any(|m| line.contains(&format!("{{{m}}}")))
            || (blank && out.last().is_none_or(|l| l.trim().is_empty()))
        {
            continue;
        }
        out.push(line);
    }
    out.join("\n").trim_end().to_string()
}

/// 媒体の選択肢（中の値 → 表示名）。6 時間覚える。
async fn media_labels(hs: &HubSpotClient) -> Result<BTreeMap<String, String>, DraftError> {
    static CACHE: Mutex<Option<(Instant, BTreeMap<String, String>)>> = Mutex::new(None);
    let remembered = || CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, labels)) = remembered().as_ref() {
        if at.elapsed() < Duration::from_secs(6 * 3600) {
            return Ok(labels.clone());
        }
    }
    let path = format!("/crm/v3/properties/{APPLICANT}/{MEDIA}");
    let labels = labels_of(hs.read_raw(false, &path, &[], None).await?.body.as_ref())
        .ok_or_else(|| DraftError("媒体の選択肢を読めませんでした".into()))?;
    *remembered() = Some((Instant::now(), labels.clone()));
    Ok(labels)
}

fn labels_of(def: Option<&Value>) -> Option<BTreeMap<String, String>> {
    let options = def?.get("options")?.as_array()?;
    let text = |o: &Value, k: &str| o.get(k).and_then(Value::as_str).map(str::to_string);
    Some(
        options
            .iter()
            .filter_map(|o| Some((text(o, "value")?, text(o, "label")?)))
            .collect(),
    )
}

pub struct ApplicantFirst;

impl Drafter for ApplicantFirst {
    fn id(&self) -> &'static str {
        "applicant_first"
    }
    fn label(&self) -> &'static str {
        "応募者への最初の連絡"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J21"]
    }
    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![
            &TEMPLATE,
            &INTERVIEW_PROPERTY,
            &NO_DATES_LINE,
            &ASK_CUSTOMER,
        ]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            // 応募の「やること」だけに付く（取引の番号では読まない）。
            if task.object_type != FlowObjectType::Applicant || task.object_id.is_empty() {
                return Ok(vec![]);
            }
            let hs = ctx.hubspot()?;
            let template = ctx.setting(&TEMPLATE);
            let property = ctx
                .setting(&INTERVIEW_PROPERTY)
                .as_str()
                .unwrap_or("")
                .trim()
                .to_string();
            let subject_template = template
                .get("subject")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let body_template = template
                .get("body")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();

            let applicant = hs
                .batch_read(
                    APPLICANT,
                    std::slice::from_ref(&task.object_id),
                    APPLICANT_PROPERTIES,
                )
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| DraftError("応募の記録が見つかりませんでした".into()))?;
            let raw_media = text(&applicant, MEDIA);
            let (media, media_problem) = match &raw_media {
                None => (None, "応募の媒体が記録にありません"),
                Some(raw) => match media_labels(hs).await {
                    Ok(labels) => (
                        labels.get(raw).cloned(),
                        "応募の媒体の表示名が見つかりません",
                    ),
                    Err(_) => (None, "応募の媒体の表示名を読めませんでした"),
                },
            };
            let applied_title = text(&applicant, JOB_TITLE);

            // 応募先の求人（関連する求人票）。
            let (refs, more) = hs
                .list_associations(APPLICANT, &task.object_id, LISTING)
                .await?;
            let mut ids: Vec<String> = refs.iter().map(|r| r.id.clone()).collect();
            ids.sort();
            ids.dedup();
            let mut listing_properties: Vec<&str> = LISTING_PROPERTIES.to_vec();
            if !property.is_empty() {
                listing_properties.push(property.as_str());
            }
            let listings = if ids.is_empty() {
                vec![]
            } else {
                hs.batch_read(LISTING, &ids, &listing_properties).await?
            };
            // 複数あるときは番号が小さい 1 件（毎回同じものが出るように）。
            let listing = listings.iter().min_by(|a, b| a.id.cmp(&b.id));
            // 求人票が複数付いた応募では、求人票の名前は応募した求人とは限らない。応募の値を先に使う
            let from_applicant = applied_title.is_some();
            let listing_name = applied_title.or_else(|| listing.and_then(|l| text(l, "hs_name")));
            let dates = if property.is_empty() {
                None
            } else {
                listing.and_then(|l| text(l, &property))
            };

            // 値は、読めたものだけ差し込む。候補日・媒体が無ければその行を外す（印のまま応募者に送らないように）。
            // 求人名と氏名の印は残す（人が気づけるように）。
            let mut values: Vec<(&str, &str)> = vec![];
            if let Some(v) = &listing_name {
                values.push(("求人名", v.as_str()));
            }
            if let Some(v) = &media {
                values.push(("媒体", v.as_str()));
            }
            if let Some(v) = &dates {
                values.push(("候補日", v.as_str()));
            }
            let subject = fill(&subject_template, &values);
            let mut absent = Vec::new();
            if media.is_none() {
                absent.push("媒体");
            }
            // 候補日が無いときは、その行を「改めてご案内します」の文に替える（候補日の抜けた文で送らない）
            let no_dates_line = ctx
                .setting(&NO_DATES_LINE)
                .as_str()
                .unwrap_or("")
                .trim()
                .to_string();
            let body_template = if dates.is_none() {
                replace_lines(&body_template, "候補日", &no_dates_line)
            } else {
                body_template
            };
            let body = fill(&drop_lines(&body_template, &absent), &values);

            let mut warnings = vec![
                "宛先（応募者のメール）は下書きに出していません。送るときに CRM の応募の画面で差し込んでください。"
                    .to_string(),
                "{氏名} は差し込みの印です。送るときに CRM の応募の画面で名前を差し込んでください。"
                    .to_string(),
            ];
            match (&listing_name, listings.len()) {
                (None, 0) => warnings.push(
                    "応募先の求人が見つかりませんでした。{求人名} は差し込まずにそのままにしています。"
                        .into(),
                ),
                (None, _) => warnings.push(
                    "応募先の求人に名前の記録がありません。{求人名} は差し込まずにそのままにしています。"
                        .into(),
                ),
                (Some(_), n) if n > 1 && !from_applicant => warnings.push(format!(
                    "求人が {n} 件あります。番号が小さい 1 件目の名前を使いました。"
                )),
                _ => {}
            }
            if more {
                warnings.push("求人が多すぎて、一部しか読めていません。".into());
            }
            if media.is_none() {
                warnings.push(format!("{media_problem}。媒体の行は文面から外しました。"));
            }
            // 顧客に面接できる日を聞くのは案件の担当 (CS)。一次対応からは頼むだけ (調整役の決め)
            // 担当は、付いている求人票の全部から見る (求人票が 2 件以上で担当が分かれるなら決めない)
            let consultant = if dates.is_none() {
                let mut ids: Vec<String> = listings
                    .iter()
                    .filter_map(|l| text(l, CONSULTANT))
                    .collect();
                ids.sort();
                ids.dedup();
                Some(whom_of(hs, &ids).await)
            } else {
                None
            };
            let ask_whom = match &consultant {
                Some(Whom::One(name)) => format!("案件の担当（{name}）"),
                _ => "案件の担当".to_string(),
            };
            if dates.is_none() {
                let why = if property.is_empty() {
                    "求人票に顧客の面接できる日の項目が無いため"
                } else {
                    "求人票に面接できる日の記録が無いため"
                };
                warnings.insert(
                    0,
                    format!(
                        "面接の候補日がありません（{why}）。応募者への文は、候補日の行を「改めてご案内します」の文に替えています。顧客に面接できる日を聞くのは{ask_whom}です。下の文をそのまま渡して{ask_whom}に頼み、日時が決まってから応募者に伝えてください（仮の決め）。"
                    ),
                );
            }

            // 見せる範囲は既定（担当と管理者だけ）のまま
            let mut sources = vec![FlowDraftSource {
                label: "応募の記録".into(),
                url: Some(task.hubspot_url.clone()).filter(|u| !u.is_empty()),
                quote: None,
                at: None,
                ..Default::default()
            }];
            if let Some(url) = listing
                .and_then(|l| https(text(l, "url_hrhakkaa")))
                .or_else(|| listing.and_then(|l| https(text(l, "url_airwork"))))
            {
                sources.push(FlowDraftSource {
                    label: "求人票".into(),
                    url: Some(url),
                    quote: None,
                    at: None,
                    ..Default::default()
                });
            }

            let ask_customer = dates.is_none().then(|| {
                let t = ctx.setting(&ASK_CUSTOMER);
                let part = |k: &str| t.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                let subject = fill(&part("subject"), &values);
                let body = fill(&drop_lines(&part("body"), &absent), &values);
                let mut warnings = vec![format!(
                    "この文は{ask_whom}が顧客に送ります。一次対応からは送らず、文をそのまま渡して頼んでください。"
                )];
                let whom = match &consultant {
                    Some(Whom::One(name)) => Some(name.clone()),
                    Some(Whom::Empty) => {
                        warnings.push("求人票に担当コンサルタントが入っていません。案件管理で案件の担当を確かめて頼んでください。".into());
                        None
                    }
                    Some(Whom::Retired(name)) => {
                        warnings.push(format!(
                            "求人票の担当コンサルタント（{name}）は退職しています。案件管理で今の担当を確かめて頼んでください。"
                        ));
                        None
                    }
                    Some(Whom::Unknown) => {
                        warnings.push("担当コンサルタントの名前が分かりません。案件管理で案件の担当を確かめて頼んでください。".into());
                        None
                    }
                    Some(Whom::Split(names)) => {
                        warnings.push(format!(
                            "求人票が 2 件以上あり、担当コンサルタントが分かれています（候補: {}）。どの求人への応募かを確かめて、その案件の担当に頼んでください。",
                            names.join("・")
                        ));
                        None
                    }
                    Some(Whom::Unreadable(e)) => {
                        warnings.push(format!(
                            "案件の担当の名前を読めませんでした（{e}）。案件管理で確かめて頼んでください。"
                        ));
                        None
                    }
                    None => None,
                };
                warnings.push(
                    "宛先は空です。顧客の担当者に送るときに入れてください。応募者の名前は入れていません。"
                        .into(),
                );
                FlowDraft {
                    id: "ask_customer".into(),
                    kind: FlowDraftKind::Mail,
                    title: format!(
                        "案件の担当に頼む：顧客に面接できる日を聞く文{}（候補日が無いため・仮の決め）",
                        whom.as_deref().map(|n| format!("（{n}）")).unwrap_or_default()
                    ),
                    fields: vec![FlowDraftField {
                        label: "頼む相手（案件の担当）".into(),
                        current: whom,
                        proposed: None,
                        source: "求人票の担当コンサルタント（HubSpot）".into(),
                    }],
                    body_text: Some(body),
                    mail: Some(FlowMail {
                        to: vec![],
                        cc: vec![],
                        subject,
                    }),
                    warnings,
                    ..Default::default()
                }
            });

            let mut out = vec![FlowDraft {
                id: "mail".into(),
                kind: FlowDraftKind::Mail,
                title: "応募者への最初の連絡（受付と候補日）".into(),
                body_text: Some(body),
                mail: Some(FlowMail {
                    to: vec![],
                    cc: vec![],
                    subject,
                }),
                fields: vec![
                    FlowDraftField {
                        label: "応募の媒体".into(),
                        current: media,
                        proposed: None,
                        source: "応募（HubSpot）の項目".into(),
                    },
                    FlowDraftField {
                        label: "応募先の求人".into(),
                        current: listing_name,
                        proposed: None,
                        source: if from_applicant {
                            "応募（HubSpot）の応募先求人タイトル".into()
                        } else {
                            "関連する求人票（HubSpot）の名前".into()
                        },
                    },
                    FlowDraftField {
                        label: "面接の候補日".into(),
                        current: dates,
                        proposed: None,
                        source: if property.is_empty() {
                            "未設定".into()
                        } else {
                            format!("求人票の項目 {property}")
                        },
                    },
                ],
                sources,
                warnings,
                ..Default::default()
            }];
            out.extend(ask_customer);
            Ok(out)
        })
    }
}

/// 顧客に聞く文を頼む相手 (案件の担当)
enum Whom {
    /// 1 人に決まった
    One(String),
    /// 求人票に担当が入っていない
    Empty,
    /// 担当は退職している (今の担当を確かめる)
    Retired(String),
    /// 担当の名前が見つからない
    Unknown,
    /// 求人票ごとに担当が分かれている (候補の名前。分からない人は「分かりません」)
    Split(Vec<String>),
    /// 読めなかった
    Unreadable(String),
}

/// 退職した人に `read_owner_label` が付ける印
const RETIRED: &str = "（退職）";
/// 候補として名前を読む人数の上限
const MAX_CANDIDATES: usize = 5;

async fn whom_of(hs: &HubSpotClient, ids: &[String]) -> Whom {
    match ids {
        [] => Whom::Empty,
        [id] => match read_owner_label(hs, id).await {
            Ok(Some(name)) => match name.strip_suffix(RETIRED) {
                Some(n) => Whom::Retired(n.to_string()),
                None => Whom::One(name),
            },
            Ok(None) => Whom::Unknown,
            Err(e) => Whom::Unreadable(e.0),
        },
        many => {
            let mut names = Vec::new();
            for id in many.iter().take(MAX_CANDIDATES) {
                names.push(match read_owner_label(hs, id).await {
                    Ok(Some(name)) => name,
                    _ => "分かりません".to_string(),
                });
            }
            if many.len() > MAX_CANDIDATES {
                names.push(format!("ほか {} 人", many.len() - MAX_CANDIDATES));
            }
            Whom::Split(names)
        }
    }
}

/// `{印}` を含む行を、1 行の文に替える（文が空なら行を外す）。
fn replace_lines(template: &str, mark: &str, line: &str) -> String {
    let m = format!("{{{mark}}}");
    template
        .lines()
        .filter_map(|l| {
            if !l.contains(&m) {
                Some(l)
            } else if line.is_empty() {
                None
            } else {
                Some(line)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    //! 偽の HubSpot で、応募者の名前・電話・メールが下書きに出ないことと、文面の差し込みを確かめる。値はすべて架空。

    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::body::Bytes;
    use axum::extract::State;
    use axum::response::{IntoResponse, Response};
    use axum::{routing, Json, Router};
    use serde_json::{json, Value};

    use super::*;
    use crate::flow::AssigneeSource;
    use crate::hubspot::{ClientOptions, HubSpotClient};

    const APPLICANT_ID: &str = "9001";

    #[derive(Default)]
    struct Fake {
        /// 応募の記録（名前・電話・メールも入っているが、部品は読まない）
        applicant: Value,
        /// 関連する求人票の番号
        listing_ids: Vec<String>,
        /// 求人票の番号 → 項目
        listings: BTreeMap<String, Value>,
        /// 応募から読むように求めた項目
        asked_applicant: Vec<String>,
        /// 求人票から読むように求めた項目
        asked_listing: Vec<String>,
    }

    type Shared = Arc<Mutex<Fake>>;

    async fn hubspot(fake: Shared) -> Arc<HubSpotClient> {
        async fn batch(
            State(fake): State<Shared>,
            axum::extract::Path(object): axum::extract::Path<String>,
            body: Bytes,
        ) -> Response {
            let asked: Vec<String> = serde_json::from_slice::<Value>(&body)
                .ok()
                .and_then(|v| v["properties"].as_array().cloned())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let mut f = fake.lock().unwrap();
            let results: Vec<Value> = match object.as_str() {
                "0-421" => {
                    f.asked_applicant = asked;
                    vec![f.applicant.clone()]
                }
                _ => {
                    f.asked_listing = asked;
                    f.listings.values().cloned().collect()
                }
            };
            Json(json!({ "results": results })).into_response()
        }
        async fn associations(State(fake): State<Shared>) -> Response {
            let f = fake.lock().unwrap();
            let results: Vec<Value> = f
                .listing_ids
                .iter()
                .map(|id| json!({ "toObjectId": id, "associationTypes": [] }))
                .collect();
            Json(json!({ "results": results })).into_response()
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new()
            .route("/crm/v3/objects/{object}/batch/read", routing::post(batch))
            .route(
                "/crm/v3/properties/0-421/oubobaitaimei",
                routing::get(|| async {
                    Json(json!({ "options": [{ "value": "media_a", "label": "架空媒体" }] }))
                }),
            )
            .route(
                "/crm/v4/objects/0-421/{id}/associations/0-420",
                routing::get(associations),
            )
            .route(
                "/crm/v3/owners/{id}",
                routing::get(
                    |axum::extract::Path(id): axum::extract::Path<String>,
                     axum::extract::Query(q): axum::extract::Query<BTreeMap<String, String>>| async move {
                        let archived = q.get("archived").is_some_and(|v| v == "true");
                        match (id.as_str(), archived) {
                            ("7001", false) => {
                                Json(json!({ "id": "7001", "lastName": "架空", "firstName": "担当" }))
                                    .into_response()
                            }
                            // 退職した人 (アーカイブ済みにだけいる)
                            ("7002", true) => {
                                Json(json!({ "id": "7002", "lastName": "架空", "firstName": "前任" }))
                                    .into_response()
                            }
                            _ => axum::http::StatusCode::NOT_FOUND.into_response(),
                        }
                    },
                ),
            )
            .with_state(fake);
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Arc::new(
            HubSpotClient::new(
                "fake-key".into(),
                &base,
                ClientOptions {
                    timeout: Duration::from_secs(5),
                    max_retries: 0,
                    retry_base_delay: Duration::from_millis(1),
                    search_min_interval: Duration::from_millis(1),
                    rate_limited_min_wait: Duration::from_millis(1),
                },
            )
            .unwrap(),
        )
    }

    fn task() -> FlowTask {
        FlowTask {
            key: "J21:9001:1".into(),
            junction: "J21".into(),
            junction_label: "応募の一次対応".into(),
            step_from: "応募が一次対応のステージに入った".into(),
            action: "応募者に一次対応をする".into(),
            assignee_email: None,
            assignee_name: None,
            assignee_missing: true,
            assignee_source: AssigneeSource::Fallback,
            has_draft: true,
            object_type: FlowObjectType::Applicant,
            object_id: APPLICANT_ID.into(),
            title: "応募 9001".into(),
            started_at: "2026-12-15T10:00:00+09:00".into(),
            due_on: "2026-12-15".into(),
            overdue_days: 0,
            count: None,
            carried_count: None,
            meeting_on: None,
            ends_on: None,
            can_mark_done: false,
            hubspot_url: "https://app.hubspot.com/contacts/0/record/0-421/9001/".into(),
            app_url: Some("/app/crm?crmMode=applicants&applicant=9001".into()),
        }
    }

    fn fake_with_listing() -> Fake {
        let mut listings = BTreeMap::new();
        listings.insert(
            "5001".into(),
            json!({
                "id": "5001",
                "properties": {
                    "hs_name": "架空求人（合成）",
                    "url_hrhakkaa": "https://example.test/jobs/5001",
                    "url_airwork": null,
                    "tantou_consultant": "7001",
                    "mensetsu_kandou_bi": "1/20 午前、1/21 午後"
                }
            }),
        );
        Fake {
            applicant: json!({
                "id": APPLICANT_ID,
                "properties": {
                    "oubobaitaimei": "media_a",
                    "ouboshashimei": "合成応募者",
                    "denwabangou": "09000000000",
                    "meeruadoresu": "applicant@example.test"
                }
            }),
            listing_ids: vec!["5001".into()],
            listings,
            ..Default::default()
        }
    }

    /// 下書きと、偽の HubSpot が受けた読み取り（何の項目を読もうとしたか）。
    async fn build(fake: Fake, settings: &[(&str, Value)]) -> (Vec<FlowDraft>, Shared) {
        let shared: Shared = Arc::new(Mutex::new(fake));
        let hs = hubspot(shared.clone()).await;
        let mut ctx = DraftCtx::for_test(Some(hs), None);
        if !settings.is_empty() {
            ctx.stored_settings = Arc::new(
                settings
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), v.clone()))
                    .collect(),
            );
        }
        let drafts = DRAFTER.build(&task(), &ctx).await.unwrap();
        (drafts, shared)
    }

    fn body(drafts: &[FlowDraft]) -> String {
        drafts
            .first()
            .and_then(|d| d.body_text.clone())
            .unwrap_or_default()
    }

    fn warnings(drafts: &[FlowDraft]) -> Vec<String> {
        drafts
            .first()
            .map(|d| d.warnings.clone())
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn 文面は型どおりで応募者の名前と電話とメールは出さない() {
        let (drafts, shared) = build(fake_with_listing(), &[]).await;
        let seen = shared.lock().unwrap();
        // 候補日が無いので、顧客に面接できる日を聞く文も出る
        assert_eq!(drafts.len(), 2);
        let draft = &drafts[0];
        assert_eq!(draft.kind, FlowDraftKind::Mail);
        let text = body(&drafts);
        // 読めた値は差し込む
        assert!(text.contains("架空求人（合成）"), "{text}");
        assert!(text.contains("架空媒体"), "{text}");
        // 名前は差し込みの印のまま
        assert!(text.contains("{氏名}"), "{text}");
        // 応募者の名前・電話・メールは読まない・出さない
        assert_eq!(seen.asked_applicant, vec![MEDIA, JOB_TITLE]);
        // 媒体は表示名で出し、面接できる日が無ければ、候補日の行を「改めてご案内します」に替える
        assert!(!text.contains("media_a"), "{text}");
        assert!(!text.contains("候補日"), "{text}");
        assert!(
            text.contains("面接の日程は、採用先と調整のうえ改めてご案内します。"),
            "{text}"
        );
        assert!(!text.contains("\n\n\n"), "{text}");
        for secret in ["合成応募者", "09000000000", "applicant@example.test"] {
            assert!(!text.contains(secret), "{secret} が出た: {text}");
            assert!(
                !draft
                    .mail
                    .as_ref()
                    .unwrap()
                    .to
                    .iter()
                    .any(|t| t.contains(secret)),
                "{secret} が宛先に出た"
            );
        }
        // 宛先は空（応募者のメールは出さない）
        assert!(draft.mail.as_ref().unwrap().to.is_empty());
        // 送るボタン・書くボタンは作らない
        assert!(draft.would_send.is_empty());
        assert!(draft.would_write.is_empty());
        assert!(draft.switch.is_none());
        // 面接できる日の項目は未設定なので読まない
        assert!(!seen.asked_listing.iter().any(|p| p == "mensetsu_kandou_bi"));
        assert!(warnings(&drafts)[0].starts_with("面接の候補日がありません"));
        // 顧客に聞く文: 求人名と媒体は入れ、応募者の名前・電話・メールは入れない。宛先は空、送るボタンは無い
        let ask = &drafts[1];
        assert_eq!(ask.id, "ask_customer");
        let ask_text = ask.body_text.as_deref().unwrap_or_default();
        assert!(ask_text.contains("架空求人（合成）"), "{ask_text}");
        assert!(ask_text.contains("架空媒体"), "{ask_text}");
        assert!(ask_text.contains("面接のご都合のよい日時"), "{ask_text}");
        assert!(!ask_text.contains("{氏名}"), "{ask_text}");
        for secret in ["合成応募者", "09000000000", "applicant@example.test"] {
            assert!(!ask_text.contains(secret), "{secret} が出た: {ask_text}");
        }
        assert!(ask.mail.as_ref().unwrap().to.is_empty());
        assert!(ask.would_send.is_empty());
        // 送るのは案件の担当 (CS)。一次対応の行では、頼む相手の名前を出す (調整役の決め)
        assert!(ask.title.contains("案件の担当に頼む"), "{}", ask.title);
        assert!(ask.title.contains("架空 担当"), "{}", ask.title);
        assert!(
            ask.fields
                .iter()
                .any(|f| f.label == "頼む相手（案件の担当）"
                    && f.current.as_deref() == Some("架空 担当")),
            "{:?}",
            ask.fields
        );
        assert!(
            warnings(&drafts)[0].contains("案件の担当（架空 担当）に頼み"),
            "{:?}",
            warnings(&drafts)
        );
    }

    fn with_consultants(ids: &[&str]) -> Fake {
        let mut fake = fake_with_listing();
        let base = fake.listings["5001"].clone();
        fake.listings.clear();
        fake.listing_ids.clear();
        for (i, c) in ids.iter().enumerate() {
            let id = format!("500{}", i + 1);
            let mut l = base.clone();
            l["id"] = json!(id);
            l["properties"]["tantou_consultant"] = json!(c);
            fake.listings.insert(id.clone(), l);
            fake.listing_ids.push(id);
        }
        fake
    }

    #[tokio::test]
    async fn 担当が分かれる_退職_名前が分からないときは名前を決めない() {
        let cases = [
            (
                vec!["7001", "7009"],
                "分かれています（候補: 架空 担当・分かりません）",
            ),
            (
                vec!["7002"],
                "（架空 前任）は退職しています。案件管理で今の担当を確かめて",
            ),
            (vec!["7009"], "担当コンサルタントの名前が分かりません"),
        ];
        for (ids, want) in cases {
            let (drafts, _) = build(with_consultants(&ids), &[]).await;
            let ask = &drafts[1];
            assert!(
                ask.warnings.iter().any(|w| w.contains(want)),
                "{ids:?}: {:?}",
                ask.warnings
            );
            // 名前を 1 人に決めない・番号を出さない
            assert_eq!(
                ask.title,
                "案件の担当に頼む：顧客に面接できる日を聞く文（候補日が無いため・仮の決め）"
            );
            assert!(ask.fields[0].current.is_none());
            for w in ask.warnings.iter().chain([&ask.title]) {
                assert!(!w.contains("ID 700") && !w.contains("7009"), "{w}");
            }
        }
        // 同じ担当の求人票が 2 件なら 1 人に決まる
        let (drafts, _) = build(with_consultants(&["7001", "7001"]), &[]).await;
        assert!(drafts[1].title.contains("架空 担当"), "{}", drafts[1].title);
    }

    #[tokio::test]
    async fn 求人票に担当が無ければ頼む相手を確かめるよう出す() {
        let mut fake = fake_with_listing();
        fake.listings
            .get_mut("5001")
            .unwrap()
            .get_mut("properties")
            .unwrap()["tantou_consultant"] = Value::Null;
        let (drafts, _) = build(fake, &[]).await;
        let ask = &drafts[1];
        assert!(ask.title.contains("案件の担当に頼む"), "{}", ask.title);
        assert!(
            ask.warnings
                .iter()
                .any(|w| w.contains("担当コンサルタントが入っていません")),
            "{:?}",
            ask.warnings
        );
        // 頼む文はそのまま渡せる形で出す
        assert!(ask
            .body_text
            .as_deref()
            .unwrap_or_default()
            .contains("面接のご都合のよい日時"));
    }

    #[tokio::test]
    async fn 面接できる日の項目を設定すると読む() {
        let (drafts, shared) = build(
            fake_with_listing(),
            &[(
                "applicant_first.interview_dates_property",
                json!("mensetsu_kandou_bi"),
            )],
        )
        .await;
        let seen = shared.lock().unwrap();
        assert!(seen.asked_listing.iter().any(|p| p == "mensetsu_kandou_bi"));
        let text = body(&drafts);
        assert!(text.contains("1/20 午前、1/21 午後"), "{text}");
        assert!(!text.contains("{候補日}"), "{text}");
        assert!(!text.contains("改めてご案内します"), "{text}");
        // 候補日があれば、顧客に聞く文は出さない
        assert_eq!(drafts.len(), 1);
        let field = drafts[0]
            .fields
            .iter()
            .find(|f| f.label == "面接の候補日")
            .unwrap();
        assert_eq!(field.current.as_deref(), Some("1/20 午前、1/21 午後"));
        assert!(field.source.contains("mensetsu_kandou_bi"));
    }

    #[tokio::test]
    async fn 求人が無ければ求人名は印のまま_and_警告() {
        let mut fake = fake_with_listing();
        fake.listing_ids.clear();
        fake.listings.clear();
        let (drafts, _) = build(fake, &[]).await;
        let text = body(&drafts);
        assert!(text.contains("{求人名}"), "{text}");
        assert!(warnings(&drafts)
            .iter()
            .any(|w| w.contains("応募先の求人が見つかりません")));
    }

    #[tokio::test]
    async fn 求人が複数なら1件目を使い警告を出す() {
        let mut fake = fake_with_listing();
        fake.listing_ids.push("5002".into());
        fake.listings.insert(
            "5002".into(),
            json!({ "id": "5002", "properties": { "hs_name": "架空求人二号（合成）" } }),
        );
        let (drafts, _) = build(fake, &[]).await;
        let text = body(&drafts);
        assert!(text.contains("架空求人（合成）"), "{text}");
        assert!(!text.contains("架空求人二号"), "{text}");
        assert!(warnings(&drafts).iter().any(|w| w.contains("求人が 2 件")));
    }

    #[tokio::test]
    async fn 応募の求人名があれば求人票の名前より先に使う() {
        let mut fake = fake_with_listing();
        fake.listing_ids.push("5002".into());
        fake.applicant["properties"][JOB_TITLE] = json!("応募した架空求人");
        let (drafts, _) = build(fake, &[]).await;
        let text = body(&drafts);
        assert!(text.contains("応募した架空求人"), "{text}");
        assert!(!text.contains("架空求人（合成）"), "{text}");
        assert!(!warnings(&drafts).iter().any(|w| w.contains("件目の名前")));
        assert!(drafts[0].fields[1].source.contains("応募先求人タイトル"));
    }

    #[test]
    fn 行を外しても空行が続かない() {
        let t = "A\n\n日：{候補日}\n\nB\n{媒体} から\n";
        assert_eq!(drop_lines(t, &["候補日"]), "A\n\nB\n{媒体} から");
        assert_eq!(drop_lines(t, &["候補日", "媒体"]), "A\n\nB");
        assert_eq!(drop_lines(t, &[]), t.trim_end());
    }

    #[tokio::test]
    async fn 媒体が無い_表示名が無いときは媒体の行を外す() {
        let mut unknown = fake_with_listing();
        unknown.applicant["properties"]["oubobaitaimei"] = json!("media_z");
        let (drafts, _) = build(unknown, &[]).await;
        let text = body(&drafts);
        assert!(
            !text.contains("media_z") && !text.contains("{媒体}"),
            "{text}"
        );
        assert!(warnings(&drafts)
            .iter()
            .any(|w| w.contains("表示名が見つかりません")));
        let mut fake = fake_with_listing();
        fake.applicant["properties"]["oubobaitaimei"] = json!(null);
        let (drafts, _) = build(fake, &[]).await;
        let text = body(&drafts);
        assert!(!text.contains("{媒体}"), "{text}");
        assert!(warnings(&drafts)
            .iter()
            .any(|w| w.contains("応募の媒体が記録にありません")));
    }

    #[tokio::test]
    async fn 取引のやることには何も付けない() {
        let mut t = task();
        t.object_type = FlowObjectType::Deal;
        t.object_id = "7001".into();
        let shared: Shared = Arc::new(Mutex::new(fake_with_listing()));
        let hs = hubspot(shared).await;
        let ctx = DraftCtx::for_test(Some(hs), None);
        assert!(DRAFTER.build(&t, &ctx).await.unwrap().is_empty());
    }

    #[test]
    fn 設定の形を検査する() {
        assert!(check_template(&json!({ "subject": "件名", "body": "本文" })).is_ok());
        assert!(check_template(&json!({ "subject": "", "body": "本文" })).is_err());
        assert!(check_template(&json!("本文だけ")).is_err());
        assert!(check_property_name(&json!("")).is_ok());
        assert!(check_property_name(&json!("mensetsu_kandou_bi")).is_ok());
        assert!(check_property_name(&json!("項目 名")).is_err());
        assert!(check_line(&json!("改めてご案内します。")).is_ok());
        assert!(check_line(&json!("")).is_err());
        assert!(check_line(&json!("1 行目\n2 行目")).is_err());
        assert!(check_template(&(ASK_CUSTOMER.default)()).is_ok());
        assert!(check_line(&(NO_DATES_LINE.default)()).is_ok());
        // 既定の文面は、名前が印のまま
        let t = (TEMPLATE.default)();
        assert!(t["body"].as_str().unwrap().contains("{氏名}"));
    }

    #[test]
    fn 既定の文面と項目名は画面に出せる形() {
        let subject = (TEMPLATE.default)()["subject"]
            .as_str()
            .unwrap()
            .to_string();
        let filled = fill(&subject, &[("求人名", "架空求人")]);
        assert_eq!(filled, "【架空求人】応募ありがとうございます");
        assert_eq!(DRAFTER.id(), "applicant_first");
        assert_eq!(DRAFTER.junctions(), &["J21"]);
    }
}
