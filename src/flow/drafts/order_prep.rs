//! 2-6 A ヨミの申込書の準備。
//!
//! A ヨミに入った取引 (J10) で、業務管理部が申込書を作る前に、取引の値の抜け・形の誤りを先に出す。
//! 金額・契約開始日・契約期間は **取引の値** を使う。商談メモの「提案内容」に違う数字・日付が
//! 書かれていれば両方を warnings に並べる (どちらが正しいかは決めない)。
//! 申込書そのものは作らない・送らない (GAS と人のまま)。ここに出すのはチェックリストと、申込書に入る値の案
//! (`order_form.rs`)、申込書セルフチェックの画面への入口 (URL は設定)、申込書に添えて送る文 (表示とコピーだけ) だけ。
//!
//! **AI は呼ばない**。メモの中の文は材料として読むだけ。

use serde_json::{json, Value};
use unicode_normalization::UnicodeNormalization;

use super::meeting_followup::contact_emails;
use super::meeting_followup::meeting_note::{
    self, compare_note, months, prop, yen, ymd, DealValues,
};
use super::settings::SettingSpec;
use super::*;
use crate::flow::detect::parse_hubspot_time;
use crate::flow::records::ORDER_SENT;
use crate::flow::FlowObjectType;

pub static DRAFTER: OrderPrep = OrderPrep;

/// 取引から読む項目 (内部名は `crm::stage_rule_property_defs.json` で確かめたもの)
const DEAL_PROPS: [&str; 12] = [
    "dealname",
    "company_name",
    "contract_plan",
    "amount",
    "contract_start_date",
    "contract_period",
    "invoice_sending_method",
    "invoice_mail_address_1",
    "postcode_invoice",
    "mailing_address",
    "scheduled_business_meeting_date",
    "bpo_23",
];

static SELFCHECK_URL: SettingSpec = SettingSpec {
    key: "order_prep.selfcheck_url",
    label: "申込書セルフチェックの画面の URL",
    default: || json!(""),
    check: check_url,
};

fn check_url(v: &Value) -> Result<(), String> {
    match v.as_str().map(str::trim) {
        Some("") => Ok(()),
        Some(s)
            if s.starts_with("https://") && !s.contains(char::is_whitespace) && s.len() <= 500 =>
        {
            Ok(())
        }
        _ => Err("空か、https:// で始まる URL にしてください".into()),
    }
}

/// 文の中で差し替える印
const COMPANY: &str = "{会社名}";

static MAIL_SUBJECT: SettingSpec = SettingSpec {
    key: "order_prep.mail_subject",
    label: "申込書を送るメールの件名",
    default: || json!("お申込書のご送付"),
    check: |v| check_text(v, 100),
};

/// 担当は成約の後に決まるので、いつ知らせるかを先に書いておく (D226)
static MAIL_BODY: SettingSpec = SettingSpec {
    key: "order_prep.mail_body",
    label: "申込書を送るメールの本文（{会社名} を差し替えます）",
    default: || {
        json!("{会社名}\nご担当者様\n\nお世話になっております。\nお申込書（電子契約）をお送りします。内容をご確認のうえ、お手続きをお願いいたします。\n\nご契約後の弊社の担当者は、お申込みの後、2 営業日以内にお知らせします。\n\nご不明な点がございましたらお知らせください。\nどうぞよろしくお願いいたします。")
    },
    check: |v| check_text(v, 2000),
};

fn check_text(v: &Value, max: usize) -> Result<(), String> {
    match v.as_str().map(str::trim) {
        Some(s) if !s.is_empty() && s.chars().count() <= max => Ok(()),
        _ => Err(format!("1〜{max} 文字の文にしてください")),
    }
}

/// 申込書を送る文 (表示とコピーだけ。送るのは人)
fn send_mail(
    company: Option<&str>,
    recipients: Result<Vec<String>, DraftError>,
    subject: &str,
    body: &str,
) -> FlowDraft {
    let mut warnings = Vec::new();
    if company.is_none() {
        warnings.push("会社名が分からないため、文の会社名は「（会社名）」のままです".to_string());
    }
    let to = match recipients {
        Ok(list) if list.len() == 1 => list,
        Ok(list) => {
            warnings.push(if list.is_empty() {
                "取引に紐づくコンタクトにメールアドレスがありません。宛先は申込書を送る相手を入れてください".to_string()
            } else {
                format!(
                    "取引に紐づくコンタクトのメールが {} 件あります。宛先は申込書を送る相手を選んで入れてください",
                    list.len()
                )
            });
            Vec::new()
        }
        Err(e) => {
            warnings.push(format!(
                "コンタクトのメールを読めませんでした（{}）。宛先は申込書を送る相手を入れてください",
                e.0
            ));
            Vec::new()
        }
    };
    FlowDraft {
        id: "mail".into(),
        kind: FlowDraftKind::Mail,
        title: "申込書を送る文".into(),
        body_text: Some(body.replace(COMPANY, company.unwrap_or("（会社名）"))),
        mail: Some(FlowMail {
            to,
            cc: vec![],
            subject: subject.to_string(),
        }),
        warnings,
        ..Default::default()
    }
}

pub struct OrderPrep;

impl Drafter for OrderPrep {
    fn id(&self) -> &'static str {
        "order_prep"
    }
    fn label(&self) -> &'static str {
        "申込書の準備"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &["J10"]
    }
    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![&SELFCHECK_URL, &MAIL_SUBJECT, &MAIL_BODY]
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
            let read_on = ctx.now.date_naive();
            let hs = ctx.hubspot()?;
            let props = [&DEAL_PROPS[..], &super::order_form::PROPS[..]].concat();
            let deal = hs.get_object("deals", &task.object_id, &props).await?;
            let url = safe_url(&task.hubspot_url);

            let mut warnings = Vec::new();
            let mut fields = Vec::new();
            let (mut missing, mut malformed, mut different) = (0usize, 0usize, 0usize);

            // --- 社名 (取引の項目) と会社の名前
            let company_name = prop(&deal, "company_name");
            // 照らせなかったもの。1 つでもあれば「問題なし」とは言わない
            let mut unchecked: Vec<String> = Vec::new();
            let mut compared: Vec<String> = Vec::new();
            let (companies, no_company) = match company_names(ctx, &task.object_id).await {
                Ok(v) if v.is_empty() => {
                    warnings.push(
                        "取引に紐づく会社がありません（社名と会社の名前の照合はできません）".into(),
                    );
                    (v, "取引に紐づく会社がありません")
                }
                Ok(v) => (v, ""),
                Err(e) => {
                    warnings.push(format!("会社の名前を読めませんでした（{}）", e.0));
                    (Vec::new(), "読めませんでした")
                }
            };
            if companies.is_empty() || company_name.is_none() {
                unchecked.push("会社の名前".into());
            } else {
                compared.push("会社の名前".into());
            }
            let mut company_check = no_company.to_string();
            match company_name {
                None => {
                    missing += 1;
                    if !companies.is_empty() {
                        company_check = "取引の社名が空のため照らしていません".into();
                    }
                    warnings.push("社名（取引の項目 company_name）が空です".into());
                    fields.push(field("社名", None, "抜け（空）", "取引の項目 company_name"));
                }
                Some(name) => {
                    let (check, diff) = compare_company(name, &companies);
                    if !companies.is_empty() {
                        company_check = check;
                    }
                    if !diff.is_empty() {
                        different += 1;
                        let quoted: Vec<String> = diff.iter().map(|c| format!("「{c}」")).collect();
                        warnings.push(format!(
                            "取引の社名「{name}」と会社の名前{}が違います。どちらが正しいかは決めません",
                            quoted.join("、")
                        ));
                    }
                    fields.push(field(
                        "社名",
                        Some(name.to_string()),
                        "OK",
                        "取引の項目 company_name",
                    ));
                }
            }
            fields.push(field(
                "会社の名前",
                if companies.is_empty() {
                    None
                } else {
                    Some(companies.join("／"))
                },
                &company_check,
                "会社の項目 name",
            ));

            // --- プラン
            match prop(&deal, "contract_plan") {
                None => {
                    missing += 1;
                    warnings.push("プラン（取引の項目 contract_plan）が空です".into());
                    fields.push(field(
                        "プラン",
                        None,
                        "抜け（空）",
                        "取引の項目 contract_plan",
                    ));
                }
                Some(v) => fields.push(field(
                    "プラン",
                    Some(v.to_string()),
                    "OK",
                    "取引の項目 contract_plan（選択肢の内部値）",
                )),
            }

            // --- 金額
            match prop(&deal, "amount") {
                None => {
                    missing += 1;
                    warnings.push("金額（取引の項目 amount）が空です".into());
                    fields.push(field("金額", None, "抜け（空）", "取引の項目 amount"));
                }
                Some(v) => {
                    let check = match number(v) {
                        None => {
                            warnings.push(format!("金額を数として読めません（「{v}」）"));
                            "要確認（数として読めない）"
                        }
                        Some(n) if n <= 0.0 => {
                            warnings.push(format!(
                                "金額が 0 以下です（{}）。申込書に入れる前に確かめてください",
                                yen(v)
                            ));
                            "要確認（金額が 0 以下）"
                        }
                        Some(_) => "OK",
                    };
                    malformed += usize::from(check != "OK");
                    fields.push(field("金額", Some(yen(v)), check, "取引の項目 amount"));
                }
            }

            // --- 契約開始日
            match prop(&deal, "contract_start_date") {
                None => {
                    missing += 1;
                    warnings.push("契約開始日（取引の項目 contract_start_date）が空です".into());
                    fields.push(field(
                        "契約開始日",
                        None,
                        "抜け（空）",
                        "取引の項目 contract_start_date",
                    ));
                }
                Some(v) => {
                    let check = match parse_hubspot_time(v).map(|d| d.date_naive()) {
                        None => {
                            warnings.push(format!("契約開始日を日付として読めません（「{v}」）"));
                            "要確認（日付として読めない）"
                        }
                        Some(d) if d < read_on => {
                            warnings.push(format!(
                                "契約開始日 {d} は今日（{read_on}）より前です。申込書に入れる前に確かめてください"
                            ));
                            "要確認（今日より前）"
                        }
                        Some(_) => "OK",
                    };
                    malformed += usize::from(check != "OK");
                    fields.push(field(
                        "契約開始日",
                        Some(ymd(v)),
                        check,
                        "取引の項目 contract_start_date",
                    ));
                }
            }

            // --- 契約期間
            match prop(&deal, "contract_period") {
                None => {
                    missing += 1;
                    warnings.push("契約期間（取引の項目 contract_period）が空です".into());
                    fields.push(field(
                        "契約期間",
                        None,
                        "抜け（空）",
                        "取引の項目 contract_period",
                    ));
                }
                Some(v) => {
                    let check = match number(v) {
                        None => {
                            warnings.push(format!("契約期間を数として読めません（「{v}」）"));
                            "要確認（数として読めない）"
                        }
                        Some(n) if n <= 0.0 => {
                            warnings.push(format!(
                                "契約期間が 0 か月以下です（{}）。申込書に入れる前に確かめてください",
                                months(v)
                            ));
                            "要確認（0 以下）"
                        }
                        Some(_) => "OK",
                    };
                    malformed += usize::from(check != "OK");
                    fields.push(field(
                        "契約期間",
                        Some(months(v)),
                        check,
                        "取引の項目 contract_period",
                    ));
                }
            }

            // --- 請求先 (請求書送付方法とメールアドレスは A ヨミの必須。住所・郵便番号は参考)
            match prop(&deal, "invoice_sending_method") {
                None => {
                    missing += 1;
                    warnings
                        .push("請求書送付方法（取引の項目 invoice_sending_method）が空です".into());
                    fields.push(field(
                        "請求書送付方法",
                        None,
                        "抜け（空）",
                        "取引の項目 invoice_sending_method（選択肢の内部値）",
                    ));
                }
                Some(v) => fields.push(field(
                    "請求書送付方法",
                    Some(v.to_string()),
                    "OK",
                    "取引の項目 invoice_sending_method（選択肢の内部値）",
                )),
            }
            match prop(&deal, "invoice_mail_address_1") {
                None => {
                    missing += 1;
                    warnings.push(
                        "請求書送付メールアドレス（取引の項目 invoice_mail_address_1）が空です"
                            .into(),
                    );
                    fields.push(field(
                        "請求書送付メールアドレス",
                        None,
                        "抜け（空）",
                        "取引の項目 invoice_mail_address_1",
                    ));
                }
                Some(v) => {
                    let bad = !looks_like_mail(v);
                    if bad {
                        malformed += 1;
                        warnings.push(
                            "請求書送付メールアドレスがメールアドレスの形をしていません".into(),
                        );
                    }
                    fields.push(field(
                        "請求書送付メールアドレス",
                        Some(v.to_string()),
                        if bad {
                            "要確認（メールアドレスの形）"
                        } else {
                            "OK"
                        },
                        "取引の項目 invoice_mail_address_1",
                    ));
                }
            }
            for (label, name) in [
                ("請求書送付先ー郵便番号", "postcode_invoice"),
                ("請求書送付先ー住所", "mailing_address"),
            ] {
                fields.push(field(
                    label,
                    prop(&deal, name).map(str::to_string),
                    "参考",
                    &format!("取引の項目 {name}（空でも可）"),
                ));
            }

            // --- 申込書を送った記録 (HR_HR 側の記録。送ったら下の欄で入れる。J10c の日の元)
            fields.push(sent_field(ctx));

            // --- 商談メモ (取引の値と違うところがあれば両方を出す)
            // 今の取引の商談の日 (無ければ今日) の 180 日前より古いメモとは照らさない (D145)
            let since = prop(&deal, "scheduled_business_meeting_date")
                .or_else(|| prop(&deal, "bpo_23"))
                .and_then(parse_hubspot_time)
                .map_or(read_on, |t| t.date_naive())
                - chrono::Duration::days(meeting_note::NOTE_MAX_AGE_DAYS);
            let read = meeting_note::read_since(ctx, &task.object_id, since).await;
            let mut sources = vec![FlowDraftSource {
                label: "取引（HubSpot）".into(),
                url: url.map(str::to_string),
                ..Default::default()
            }];
            // メモはあるのに、使える日のものが無い
            if read.note.is_none() && !read.failed && read.memos > 0 {
                warnings.push("照らせる新しい商談メモがありません".into());
            }
            warnings.extend(read.warnings.iter().cloned());
            if let Some(note) = read.note.as_ref() {
                let check = compare_note(
                    note,
                    &DealValues {
                        amount: prop(&deal, "amount"),
                        start: prop(&deal, "contract_start_date"),
                        period: prop(&deal, "contract_period"),
                    },
                );
                different += check.diff.len();
                warnings.extend(check.diff);
                compared.extend(check.compared.iter().map(|i| format!("商談メモの{i}")));
                unchecked.extend(check.skipped.iter().map(|(i, _)| format!("商談メモの{i}")));
                warnings.extend(
                    check.skipped.iter().map(|(item, why)| {
                        format!("商談メモの{item}は取引と比べていません（{why}）")
                    }),
                );
                sources.extend(note.sources(url, &["teian_naiyou"]));
            } else {
                unchecked.push("商談メモ".into());
            }

            // --- 申込書セルフチェックの画面への入口
            let selfcheck = ctx.setting(&SELFCHECK_URL);
            let selfcheck = selfcheck.as_str().unwrap_or("").trim().to_string();
            let mut body = if missing + malformed + different == 0 {
                if unchecked.is_empty() {
                    format!("抜け・形の誤り・食い違いはありません（読んだ日 {read_on}）")
                } else {
                    format!("読めた範囲では、抜け・形の誤りはありません（読んだ日 {read_on}）")
                }
            } else {
                let diff = if compared.is_empty() {
                    "食い違いは照らしていません".to_string()
                } else {
                    format!("食い違い {different} 件")
                };
                format!("抜け {missing} 件・形の誤り {malformed} 件・{diff}（読んだ日 {read_on}）")
            };
            if !compared.is_empty() {
                body.push_str(&format!("\n照らしたもの: {}", compared.join("・")));
            }
            if !unchecked.is_empty() {
                body.push_str(&format!(
                    "\n照らしていないもの: {}（理由は下の注意）",
                    unchecked.join("・")
                ));
            }
            if selfcheck.is_empty() {
                warnings.push(
                    "申込書セルフチェックの画面の URL が設定されていません（設定 order_prep.selfcheck_url）"
                        .into(),
                );
            } else {
                body.push_str("\n申込書セルフチェックの画面: ");
                body.push_str(&selfcheck);
                sources.insert(
                    0,
                    FlowDraftSource {
                        label: "申込書セルフチェックの画面".into(),
                        url: Some(selfcheck.clone()),
                        ..Default::default()
                    },
                );
            }

            let text = |spec: &SettingSpec| ctx.setting(spec).as_str().unwrap_or("").to_string();
            let only = (companies.len() == 1).then(|| companies[0].as_str());
            let mail = send_mail(
                company_name.or(only),
                contact_emails(ctx, &task.object_id).await,
                &text(&MAIL_SUBJECT),
                &text(&MAIL_BODY),
            );
            let form = super::order_form::draft(
                &deal,
                crate::flow::order::settings::first_check(ctx).tax_rate,
            );
            Ok(vec![
                FlowDraft {
                    id: "checklist".into(),
                    kind: FlowDraftKind::Checklist,
                    title: format!("申込書の準備（読んだ日 {read_on}）"),
                    body_text: Some(body),
                    fields,
                    sources,
                    warnings,
                    ..Default::default()
                },
                form,
                mail,
            ])
        })
    }
}

fn number(v: &str) -> Option<f64> {
    v.trim().parse::<f64>().ok().filter(|n| n.is_finite())
}

fn field(label: &str, current: Option<String>, check: &str, source: &str) -> FlowDraftField {
    FlowDraftField {
        label: label.to_string(),
        current,
        proposed: Some(check.to_string()),
        source: source.to_string(),
    }
}

/// 申込書を送った記録 (`flow_records` の `order_sent`)。無い・読めないも分けて言う
pub(super) fn sent_record(ctx: &DraftCtx) -> SentRecord {
    match ctx
        .records
        .iter()
        .find(|r| r.kind == ORDER_SENT && r.sub_id.is_empty())
    {
        Some(r) => match chrono::NaiveDate::parse_from_str(r.value.trim(), "%Y-%m-%d") {
            Ok(day) => SentRecord::Sent {
                day,
                by: r.by.trim().to_string(),
                at: r.at.trim().to_string(),
            },
            Err(_) => SentRecord::Unreadable,
        },
        None if ctx.unread => SentRecord::Unread,
        None => SentRecord::None,
    }
}

/// 申込書を送った記録の状態
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SentRecord {
    Sent {
        day: chrono::NaiveDate,
        by: String,
        at: String,
    },
    /// 記録が無い
    None,
    /// 記録を読めなかった (無いとは言えない)
    Unread,
    /// 記録の値が日付でない
    Unreadable,
}

impl SentRecord {
    /// 画面に出す今の状態
    pub(super) fn text(&self) -> String {
        match self {
            SentRecord::Sent { day, by, at } => {
                let mut extra: Vec<&str> = Vec::new();
                if !by.is_empty() {
                    extra.push(by);
                }
                if !at.is_empty() {
                    extra.push(at);
                }
                if extra.is_empty() {
                    format!("{day} に送った")
                } else {
                    format!("{day} に送った（記録: {}）", extra.join("・"))
                }
            }
            SentRecord::None => "記録なし".into(),
            SentRecord::Unread => "読めませんでした".into(),
            SentRecord::Unreadable => "記録が読めません".into(),
        }
    }
}

fn sent_field(ctx: &DraftCtx) -> FlowDraftField {
    let rec = sent_record(ctx);
    let next = match rec {
        SentRecord::Sent { .. } => {
            "送り直したら、送った日を入れ直します。2 日返事が無ければ、確かめの「やること」が出ます"
        }
        SentRecord::None => {
            "申込書を送ったら、下の欄で送った日を入れます（HR_HR の記録。HubSpot には書きません）"
        }
        SentRecord::Unread | SentRecord::Unreadable => {
            "少し待ってから作り直し、記録を確かめてください"
        }
    };
    FlowDraftField {
        label: "申込書を送った日".into(),
        current: Some(rec.text()),
        proposed: Some(next.into()),
        source: "HR_HR の記録（flow_records の order_sent）".into(),
    }
}

/// 取引に紐づく会社の名前
pub(super) async fn company_names(
    ctx: &DraftCtx,
    deal_id: &str,
) -> Result<Vec<String>, DraftError> {
    let hs = ctx.hubspot()?;
    let (refs, _) = hs.list_associations("deals", deal_id, "companies").await?;
    let mut ids: Vec<String> = refs.into_iter().map(|r| r.id).collect();
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let records = hs.batch_read("companies", &ids, &["name"]).await?;
    Ok(records
        .iter()
        .filter_map(|r| prop(r, "name").map(str::to_string))
        .collect())
}

/// 取引の社名と会社の名前を比べる。(判定の文, 違う会社の名前)
fn compare_company(deal_name: &str, companies: &[String]) -> (String, Vec<String>) {
    if companies.is_empty() {
        return ("取引に紐づく会社がありません".into(), Vec::new());
    }
    let base = norm_company(deal_name);
    let diff: Vec<String> = companies
        .iter()
        .filter(|c| norm_company(c) != base)
        .cloned()
        .collect();
    let check = if !diff.is_empty() {
        "食い違い（会社と別の名前）".to_string()
    } else if companies.iter().any(|c| c.trim() != deal_name.trim()) {
        "一致（法人格の表記だけが違う）".to_string()
    } else {
        "一致".to_string()
    };
    (check, diff)
}

/// 会社名の比較用 (空白と法人格を外す)
fn norm_company(s: &str) -> String {
    let n: String = s.nfkc().collect();
    let mut t: String = n.chars().filter(|c| !c.is_whitespace()).collect();
    for p in [
        "株式会社",
        "有限会社",
        "合同会社",
        "合資会社",
        "合名会社",
        "(株)",
        "(有)",
        "(同)",
        "公益社団法人",
        "一般社団法人",
        "一般財団法人",
        "公益財団法人",
        "学校法人",
        "医療法人",
        "社会福祉法人",
    ] {
        t = t.replace(p, "");
    }
    t
}

fn looks_like_mail(s: &str) -> bool {
    let t = s.trim();
    !t.contains(char::is_whitespace)
        && t.split_once('@')
            .is_some_and(|(local, domain)| !local.is_empty() && domain.contains('.'))
}

fn safe_url(url: &str) -> Option<&str> {
    (url.starts_with("https://") || url.starts_with("/app/")).then_some(url)
}

/// 取引の項目の表示名 (試験で「内部名だけ」の表示になっていないか見る)
#[cfg(test)]
fn label_of(name: &str) -> String {
    meeting_note::deal_prop_label(name)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use super::meeting_note::test_support::{
        companies, deal, notes_assoc, notes_batch, spawn, Fake,
    };
    use super::*;
    use crate::deal_note::note::{render_note_html, NoteRow};
    use crate::flow::AssigneeSource;

    /// 読む日は 2026-12-15 (火) (`DraftCtx::for_test` の時計)
    fn task() -> FlowTask {
        FlowTask {
            key: "J10:900:2026-12-01T10:00:00+09:00".into(),
            junction: "J10".into(),
            junction_label: "申込書を作って送る".into(),
            step_from: "A ヨミに入った".into(),
            action: "申込書を作って送る".into(),
            assignee_email: Some("ops@example.com".into()),
            assignee_name: Some("業務管理1".into()),
            assignee_missing: false,
            assignee_source: AssigneeSource::Confirmed,
            has_draft: true,
            object_type: FlowObjectType::Deal,
            object_id: "900".into(),
            title: "架空取引900".into(),
            started_at: "2026-12-01T10:00:00+09:00".into(),
            due_on: "2026-12-03".into(),
            overdue_days: 0,
            count: None,
            carried_count: None,
            meeting_on: None,
            ends_on: None,
            can_mark_done: false,
            hubspot_url: "https://app.hubspot.com/contacts/1/record/0-3/900".into(),
            app_url: None,
        }
    }

    /// 値が全部そろった取引 (架空の値)
    fn deal_props(over: &[(&str, Value)]) -> Value {
        let mut m = json!({
            "dealname": "架空取引900",
            "company_name": "株式会社サンプル物流",
            "contract_plan": "basic",
            "amount": "240000",
            "contract_start_date": "2027-01-15",
            "contract_period": "12",
            "invoice_sending_method": "mail",
            "invoice_mail_address_1": "billing@example.com",
            "postcode_invoice": "100-0001",
            "mailing_address": "東京都千代田区1-1"
        })
        .as_object()
        .unwrap()
        .clone();
        for (k, v) in over {
            m.insert((*k).to_string(), v.clone());
        }
        Value::Object(m)
    }

    fn note_html(teian: &str) -> String {
        let out = json!({
            "tantousha": "先方太郎様",
            "shokushu": "物流管理",
            "ninzuu": "2名",
            "haikei": "欠員補充",
            "itsumade": "3月末までに",
            "saiyou_shuhou": "Indeed",
            "hankyou": "月1件ほど",
            "kadai": "応募の母数が足りない",
            "d_iine": {"mark": "〇", "naiyou": "", "quote": ""},
            "d_hiyou_ng_nashi": {"mark": "〇", "naiyou": "", "quote": ""},
            "c_kessai_flow": {"mark": "〇", "naiyou": "", "quote": ""},
            "c_kessaisha": {"mark": "〇", "naiyou": "", "quote": ""},
            "c_genjou": {"mark": "不明", "naiyou": "", "quote": ""},
            "c_kyougou": {"mark": "不明", "naiyou": "", "quote": ""},
            "next_datetime": "来週木曜10時",
            "next_action": "見積書を送る",
            "teian_naiyou": teian,
            "kenen": "費用が高い",
            "ai_shokan": "決裁者まで話が進んだ",
            "customer_name": "株式会社サンプル物流"
        })
        .as_object()
        .unwrap()
        .clone();
        render_note_html(
            &NoteRow {
                uuid: "uuid-1234-5678-90ab",
                start_jst: "2026-12-09T10:00:00+09:00",
                duration_min: 60,
                host_name: "担当1",
                vtt_chars: 1,
            },
            &out,
            "高",
            "",
            "MiniMax-M3",
            &[],
        )
    }

    async fn build_with(routes: Vec<(String, Value)>) -> (Vec<FlowDraft>, Arc<Fake>) {
        let (hs, fake) = spawn(routes).await;
        let ctx = DraftCtx::for_test(Some(hs), None);
        let drafts = DRAFTER.build(&task(), &ctx).await.expect("下書き");
        (drafts, fake)
    }

    fn routes(props: Value, company: &[&str], note: Option<&str>) -> Vec<(String, Value)> {
        let mut r = vec![deal("900", props)];
        r.extend(companies("900", company));
        match note {
            Some(html) => {
                r.push(notes_assoc("900", &["1"]));
                r.push(notes_batch(&[("1", html, "2026-12-09T01:00:00Z")]));
            }
            None => r.push(notes_assoc("900", &[])),
        }
        r
    }

    fn check_of(draft: &FlowDraft, label: &str) -> String {
        draft
            .fields
            .iter()
            .find(|f| f.label == label)
            .unwrap_or_else(|| panic!("{label} が無い"))
            .proposed
            .clone()
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn そろった取引は問題なしと出す() {
        let (drafts, fake) = build_with(routes(
            deal_props(&[]),
            &["株式会社サンプル物流"],
            Some(&note_html(
                "月額24万円プラン、12か月契約。契約開始は1月15日",
            )),
        ))
        .await;
        assert_eq!(drafts.len(), 3);
        assert_eq!(drafts[1].id, "form");
        // 申込書を送る文 (D226)。書き込みも送信も無い
        let m = &drafts[2];
        assert_eq!(m.kind, FlowDraftKind::Mail);
        assert!(m.switch.is_none() && m.would_write.is_empty() && m.would_send.is_empty());
        let body = m.body_text.as_deref().unwrap();
        assert!(body.starts_with("株式会社サンプル物流\n"), "{body}");
        assert!(
            body.contains("担当者は、お申込みの後、2 営業日以内にお知らせします"),
            "{body}"
        );
        let d = &drafts[0];
        assert_eq!(d.kind, FlowDraftKind::Checklist);
        assert!(d.switch.is_none());
        assert!(d.would_write.is_empty() && d.would_send.is_empty());
        assert_eq!(d.title, "申込書の準備（読んだ日 2026-12-15）");
        assert_eq!(check_of(d, "社名"), "OK");
        assert_eq!(check_of(d, "会社の名前"), "一致");
        assert_eq!(check_of(d, "金額"), "OK");
        assert_eq!(check_of(d, "契約開始日"), "OK");
        assert_eq!(check_of(d, "契約期間"), "OK");
        assert_eq!(check_of(d, "請求書送付方法"), "OK");
        assert_eq!(check_of(d, "請求書送付メールアドレス"), "OK");
        assert_eq!(check_of(d, "請求書送付先ー住所"), "参考");
        let value = |label: &str| {
            d.fields
                .iter()
                .find(|f| f.label == label)
                .and_then(|f| f.current.clone())
                .unwrap_or_default()
        };
        assert_eq!(value("金額"), "¥240,000");
        assert_eq!(value("契約開始日"), "2027-01-15");
        assert_eq!(value("契約期間"), "12 か月");
        // メモと同じ値なら食い違いは出さない
        let w = d.warnings.join("／");
        assert!(!w.contains("違います"), "{w}");
        assert!(
            w.contains("申込書セルフチェックの画面の URL が設定されていません"),
            "{w}"
        );
        assert_eq!(
            d.body_text.as_deref(),
            Some("抜け・形の誤り・食い違いはありません（読んだ日 2026-12-15）\n照らしたもの: 会社の名前・商談メモの金額・商談メモの契約期間・商談メモの契約開始日")
        );
        // 取引・会社・メモを読むだけ
        assert_eq!(
            fake.calls(),
            vec![
                "/crm/v3/objects/deals/900".to_string(),
                "/crm/v4/objects/deals/900/associations/companies".to_string(),
                "/crm/v3/objects/companies/batch/read".to_string(),
                "/crm/v4/objects/deals/900/associations/notes".to_string(),
                "/crm/v3/objects/notes/batch/read".to_string(),
                "/crm/v4/objects/deals/900/associations/contacts"
                    .to_string()
                    .to_string(),
            ]
        );
    }

    #[tokio::test]
    async fn 抜けと形の誤りを出す() {
        let (drafts, _) = build_with(routes(
            deal_props(&[
                ("contract_plan", Value::Null),
                ("amount", json!("0")),
                ("contract_start_date", json!("2026-01-01")),
                ("contract_period", json!("0")),
                ("invoice_sending_method", Value::Null),
                ("invoice_mail_address_1", json!("billing.example.com")),
            ]),
            &["株式会社サンプル物流"],
            None,
        ))
        .await;
        let d = &drafts[0];
        assert_eq!(check_of(d, "プラン"), "抜け（空）");
        assert_eq!(check_of(d, "金額"), "要確認（金額が 0 以下）");
        assert_eq!(check_of(d, "契約開始日"), "要確認（今日より前）");
        assert_eq!(check_of(d, "契約期間"), "要確認（0 以下）");
        assert_eq!(check_of(d, "請求書送付方法"), "抜け（空）");
        assert_eq!(
            check_of(d, "請求書送付メールアドレス"),
            "要確認（メールアドレスの形）"
        );
        let w = d.warnings.join("／");
        assert!(
            w.contains("プラン（取引の項目 contract_plan）が空です"),
            "{w}"
        );
        assert!(w.contains("金額が 0 以下です（¥0）"), "{w}");
        assert!(
            w.contains("契約開始日 2026-01-01 は今日（2026-12-15）より前です"),
            "{w}"
        );
        assert!(w.contains("契約期間が 0 か月以下です（0 か月）"), "{w}");
        assert!(
            w.contains("請求書送付方法（取引の項目 invoice_sending_method）が空です"),
            "{w}"
        );
        assert!(w.contains("メールアドレスの形をしていません"), "{w}");
        // メモが無いことも分けて出す
        assert!(w.contains("取引にメモがありません"), "{w}");
        assert_eq!(
            d.body_text.as_deref(),
            Some("抜け 2 件・形の誤り 4 件・食い違い 0 件（読んだ日 2026-12-15）\n照らしたもの: 会社の名前\n照らしていないもの: 商談メモ（理由は下の注意）")
        );
    }

    #[tokio::test]
    async fn 社名と会社の名前の違いとメモとの食い違いを両方で出す() {
        let (drafts, _) = build_with(routes(
            deal_props(&[("company_name", json!("株式会社サンプル運輸"))]),
            &["株式会社サンプル物流"],
            Some(&note_html("月額30万円プラン、6か月契約。契約開始は2月1日")),
        ))
        .await;
        let d = &drafts[0];
        assert_eq!(check_of(d, "会社の名前"), "食い違い（会社と別の名前）");
        let w = d.warnings.join("／");
        assert!(
            w.contains("取引の社名「株式会社サンプル運輸」と会社の名前「株式会社サンプル物流」が違います。どちらが正しいかは決めません"),
            "{w}"
        );
        assert!(
            w.contains("金額が違います") && w.contains("¥300,000") && w.contains("¥240,000"),
            "{w}"
        );
        assert!(
            w.contains("契約期間が違います") && w.contains("6 か月") && w.contains("12 か月"),
            "{w}"
        );
        assert!(
            w.contains("契約開始日が違います") && w.contains("2月1日") && w.contains("2027-01-15"),
            "{w}"
        );
        assert_eq!(
            d.body_text.as_deref(),
            Some("抜け 0 件・形の誤り 0 件・食い違い 4 件（読んだ日 2026-12-15）\n照らしたもの: 会社の名前・商談メモの金額・商談メモの契約期間・商談メモの契約開始日")
        );
        // メモの原文も根拠に出す
        assert!(d.sources.iter().any(|s| s.label == "商談メモ「提案内容」"
            && s.quote.as_deref() == Some("月額30万円プラン、6か月契約。契約開始は2月1日")));
    }

    /// メモが読めても、比べる値が無ければ照らしたことにしない
    #[tokio::test]
    async fn 商談メモと比べた項目と比べられなかった項目を分けて書く() {
        for (teian, start, compared, skipped) in [
            ("", "2027-01-15", "", "金額・契約期間・契約開始日"),
            (
                "採用の進め方を提案",
                "2027-01-15",
                "",
                "金額・契約期間・契約開始日",
            ),
            (
                "月額24万円プラン",
                "2027-01-15",
                "金額",
                "契約期間・契約開始日",
            ),
            // 取引の側が日付として読めない
            (
                "月額24万円、12か月契約。契約開始は1月15日",
                "未定",
                "金額・契約期間",
                "契約開始日",
            ),
        ] {
            let (drafts, _) = build_with(routes(
                deal_props(&[("contract_start_date", json!(start))]),
                &["株式会社サンプル物流"],
                Some(&note_html(teian)),
            ))
            .await;
            let d = &drafts[0];
            let body = d.body_text.clone().unwrap();
            let list = |items: &str| -> String {
                let names = items.split('・').filter(|i| !i.is_empty());
                names
                    .map(|i| format!("商談メモの{i}"))
                    .collect::<Vec<_>>()
                    .join("・")
            };
            assert!(!body.contains("食い違いはありません"), "{body}");
            assert!(
                body.contains(&format!("照らしていないもの: {}（", list(skipped))),
                "{teian}: {body}"
            );
            let done = [String::from("会社の名前"), list(compared)];
            let done = done
                .iter()
                .filter(|s| !s.is_empty())
                .cloned()
                .collect::<Vec<_>>();
            assert!(
                body.contains(&format!("照らしたもの: {}\n", done.join("・"))),
                "{teian}: {body}"
            );
            let w = d.warnings.join("／");
            for item in skipped.split('・') {
                assert!(
                    w.contains(&format!("商談メモの{item}は取引と比べていません")),
                    "{w}"
                );
            }
        }
        // 会社ともメモとも照らせていなければ、件数も書かない
        let (drafts, _) = build_with(routes(
            deal_props(&[("contract_plan", Value::Null)]),
            &[],
            None,
        ))
        .await;
        let body = drafts[0].body_text.clone().unwrap();
        assert!(body.contains("食い違いは照らしていません"), "{body}");
        assert!(
            !body.contains("食い違い 0 件") && !body.contains("照らしたもの"),
            "{body}"
        );
    }

    /// D145。商談メモの商談日は 2026-12-09、読む日は 2026-12-15
    #[tokio::test]
    async fn 古い商談メモとは照らさず食い違いが無いとも書かない() {
        let same = "月額24万円プラン、12か月契約。契約開始は1月15日";
        let other = "月額30万円プラン、6か月契約。契約開始は2月1日";
        for (key, met, used) in [
            ("scheduled_business_meeting_date", "2027-06-07", true),
            ("scheduled_business_meeting_date", "2027-06-08", false),
            ("bpo_23", "2027-06-08", false),
        ] {
            for teian in [same, other] {
                let (drafts, _) = build_with(routes(
                    deal_props(&[(key, json!(met))]),
                    &["株式会社サンプル物流"],
                    Some(&note_html(teian)),
                ))
                .await;
                let d = &drafts[0];
                let (body, w) = (d.body_text.clone().unwrap(), d.warnings.join("／"));
                assert_eq!(w.contains("違います"), used && teian == other, "{met} {w}");
                assert_eq!(
                    w.contains("照らせる新しい商談メモがありません"),
                    !used,
                    "{w}"
                );
                if !used {
                    assert!(!body.contains("食い違い"), "{body}");
                    assert!(body.contains("照らしていないもの: 商談メモ"), "{body}");
                    let shown = serde_json::to_string(&d.sources).unwrap();
                    assert!(!shown.contains("万円プラン"), "{shown}");
                }
            }
        }
        // 商談の日が空なら、今日から数える
        let mut r = routes(deal_props(&[]), &["株式会社サンプル物流"], None);
        r.retain(|(path, _)| !path.ends_with("/associations/notes"));
        r.push(notes_assoc("900", &["1"]));
        let old = note_html(other).replace("2026-12-09", "2025-05-09");
        r.push(notes_batch(&[("1", &old, "2025-05-09T01:00:00Z")]));
        let (drafts, _) = build_with(r).await;
        let w = drafts[0].warnings.join("／");
        assert!(w.contains("2025 年 5 月の商談メモしかありません"), "{w}");
        assert!(!w.contains("違います"), "{w}");
    }

    #[tokio::test]
    async fn 法人格の表記だけが違うのは食い違いにしない() {
        let (drafts, _) = build_with(routes(
            deal_props(&[("company_name", json!("サンプル物流"))]),
            &["株式会社サンプル物流"],
            None,
        ))
        .await;
        let d = &drafts[0];
        assert_eq!(check_of(d, "会社の名前"), "一致（法人格の表記だけが違う）");
        assert!(!d.warnings.iter().any(|w| w.contains("違います")));
    }

    #[tokio::test]
    async fn 会社が無いときと読めないとき() {
        let (drafts, _) = build_with(routes(deal_props(&[]), &[], None)).await;
        assert_eq!(
            check_of(&drafts[0], "会社の名前"),
            "取引に紐づく会社がありません"
        );
        assert!(drafts[0]
            .warnings
            .iter()
            .any(|w| w.contains("取引に紐づく会社がありません")));

        let mut r = routes(deal_props(&[]), &[], None);
        for x in r.iter_mut() {
            if x.0.ends_with("/associations/companies") {
                x.1 = Value::Null;
            }
        }
        let (drafts, _) = build_with(r).await;
        assert!(drafts[0]
            .warnings
            .iter()
            .any(|w| w.contains("会社の名前を読めませんでした")));
        // 読めなかったのに「会社が無い」「問題なし」と言わない
        assert_eq!(check_of(&drafts[0], "会社の名前"), "読めませんでした");
        assert!(!drafts[0]
            .warnings
            .iter()
            .any(|w| w.contains("紐づく会社がありません")));
        let body = drafts[0].body_text.clone().unwrap_or_default();
        assert!(!body.contains("食い違いはありません"), "{body}");
        assert!(
            body.contains("照らしていないもの: 会社の名前・商談メモ"),
            "{body}"
        );
    }

    #[tokio::test]
    async fn 数や日付として読めない値は要確認にする() {
        let (drafts, _) = build_with(routes(
            deal_props(&[
                ("amount", json!("24万")),
                ("contract_start_date", json!("来月")),
                ("contract_period", json!("一年")),
            ]),
            &["株式会社サンプル物流"],
            Some(&note_html("月額プラン")),
        ))
        .await;
        let d = &drafts[0];
        assert_eq!(check_of(d, "金額"), "要確認（数として読めない）");
        assert_eq!(check_of(d, "契約開始日"), "要確認（日付として読めない）");
        assert_eq!(check_of(d, "契約期間"), "要確認（数として読めない）");
        assert_eq!(
            d.body_text.as_deref(),
            Some("抜け 0 件・形の誤り 3 件・食い違い 0 件（読んだ日 2026-12-15）\n照らしたもの: 会社の名前\n照らしていないもの: 商談メモの金額・商談メモの契約期間・商談メモの契約開始日（理由は下の注意）")
        );
    }

    #[tokio::test]
    async fn 申込書を送った記録の状態を出す() {
        let field_of = |d: &FlowDraft| {
            d.fields
                .iter()
                .find(|f| f.label == "申込書を送った日")
                .cloned()
                .expect("申込書を送った日が無い")
        };
        let build = |records: Vec<FlowRecordValue>, unread: bool| async move {
            let (hs, _) = spawn(routes(deal_props(&[]), &["株式会社サンプル物流"], None)).await;
            let mut ctx = DraftCtx::for_test(Some(hs), None);
            ctx.records = records;
            ctx.unread = unread;
            DRAFTER.build(&task(), &ctx).await.expect("下書き")
        };
        let rec = |value: &str| FlowRecordValue {
            deal_id: "900".into(),
            kind: ORDER_SENT.into(),
            sub_id: String::new(),
            value: value.into(),
            by: "ops@example.com".into(),
            at: "2026-12-11T15:00:00+09:00".into(),
        };
        let f = field_of(&build(vec![], false).await[0]);
        assert_eq!(f.current.as_deref(), Some("記録なし"));
        assert!(f
            .proposed
            .as_deref()
            .unwrap()
            .contains("送った日を入れます"));
        assert_eq!(f.source, "HR_HR の記録（flow_records の order_sent）");
        let f = field_of(&build(vec![rec("2026-12-11")], false).await[0]);
        assert_eq!(
            f.current.as_deref(),
            Some("2026-12-11 に送った（記録: ops@example.com・2026-12-11T15:00:00+09:00）")
        );
        let f = field_of(&build(vec![], true).await[0]);
        assert_eq!(f.current.as_deref(), Some("読めませんでした"));
        let f = field_of(&build(vec![rec("12/11")], false).await[0]);
        assert_eq!(f.current.as_deref(), Some("記録が読めません"));
        // 送った記録は抜けの数に入れない (送る前の確かめなので)
        let d = &build(vec![], false).await[0];
        assert!(
            d.body_text
                .as_deref()
                .unwrap()
                .starts_with("読めた範囲では")
                || d.body_text
                    .as_deref()
                    .unwrap()
                    .starts_with("抜け・形の誤り")
        );
    }

    #[tokio::test]
    async fn 申込書セルフチェックの入口は設定のURL() {
        let (hs, _) = spawn(routes(deal_props(&[]), &["株式会社サンプル物流"], None)).await;
        let mut ctx = DraftCtx::for_test(Some(hs), None);
        let mut stored = BTreeMap::new();
        stored.insert(
            "order_prep.selfcheck_url".to_string(),
            json!("https://example.com/selfcheck"),
        );
        ctx.stored_settings = Arc::new(stored);
        let drafts = DRAFTER.build(&task(), &ctx).await.expect("下書き");
        let d = &drafts[0];
        assert!(d.body_text.as_deref().is_some_and(
            |b| b.ends_with("\n申込書セルフチェックの画面: https://example.com/selfcheck")
        ));
        assert_eq!(
            d.sources[0].url.as_deref(),
            Some("https://example.com/selfcheck")
        );
        assert!(!d
            .warnings
            .iter()
            .any(|w| w.contains("URL が設定されていません")));

        // 形の合わない URL は保存の前にも読むときにも弾く
        assert!(check_url(&json!("http://example.com/x")).is_err());
        assert!(check_url(&json!("https://example.com/ x")).is_err());
        assert!(check_url(&json!("")).is_ok());
        assert!(check_url(&json!("https://example.com/x")).is_ok());
    }

    #[test]
    fn 会社名の比較と項目の表示名() {
        assert_eq!(norm_company("株式会社 サンプル物流"), "サンプル物流");
        assert_eq!(norm_company("サンプル物流㈱"), "サンプル物流");
        let (check, diff) = compare_company(
            "株式会社サンプル物流",
            &["株式会社サンプル物流".to_string()],
        );
        assert_eq!(check, "一致");
        assert!(diff.is_empty());
        let (check, diff) = compare_company("サンプル運輸", &["株式会社サンプル物流".to_string()]);
        assert_eq!(check, "食い違い（会社と別の名前）");
        assert_eq!(diff, vec!["株式会社サンプル物流".to_string()]);
        assert!(looks_like_mail("a@example.com"));
        assert!(!looks_like_mail("a@example"));
        assert!(!looks_like_mail("a b@example.com"));
        assert!(!looks_like_mail("example.com"));
        // 画面に出す項目名は内部名だけにしない
        for name in DEAL_PROPS {
            if name != "dealname" {
                assert_ne!(label_of(name), name, "{name}");
            }
        }
    }
}
