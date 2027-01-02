//! 請求書の下書きと未入金（4-4 の前半）。
//!
//! 入力は値の一覧（4-3 の計上・取引の請求先）。出力は請求書の下書き（PDF にする前の表）と、
//! 期日を過ぎた未入金の一覧と、顧客あての連絡の文面。**ここでは何も送らない**（人が押す）。
//!
//! ## 仮で決めた所（設定で変えられる）
//!
//! - 取引の金額は税抜（`money.amount_basis`）。債権管理の請求金額は税込（`tax_included`）
//! - 期日 = 請求月の翌月末（`due_rule`）。取引に期日があればそれを使う
//! - 発行日 = 請求月の末日（取引に発行日があればそれ）
//! - 請求書番号は**渡されたものだけを使う**（こちらでは振らない。番号は会計ソフトか経理が決める）
//! - 期日が休みなら次の営業日を期日として数える（`due_on_holiday` で前の営業日にもできる）
//! - 催促は期日の翌営業日から（`grace_business_days` = 0）
//! - 催促の文面（`reminder_template`）。社名は `{company}` の印で差し込む
//!
//! ## 催促の文面を作るとき（入金が無いと言い切れるときだけ）
//!
//! 次のどれかに当たる間は文面を作らず、「入金を確かめる」（[`OverdueAction::CheckDeposits`]）に回す。
//!
//! - この請求が、要確認の入金の候補に入っている
//! - どの請求にも当たらない入金が残っている
//! - 入金の明細を、期日より後まで読めていない（`DepositState::read_until`）
//! - 発行元が未設定・請求書番号が無い

use std::collections::BTreeSet;

use chrono::{Datelike, Duration, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::flow::detect::BusinessCalendar;

use super::payments::DepositState;
use super::{MoneySettings, Yen};

/// 期日の決まり（**仮**）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DueRule {
    /// 発行日の `months` か月後の月末（仮の既定: 1 = 翌月末）
    MonthEndAfter { months: u32 },
    /// 発行日の `days` 日後
    DaysAfter { days: u32 },
}

impl Default for DueRule {
    fn default() -> Self {
        DueRule::MonthEndAfter { months: 1 }
    }
}

/// 期日が休みの日の扱い（**仮**）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DueOnHoliday {
    /// 次の営業日を期日として数える（仮の既定。翌営業日に払う会社へ、その日の朝に催促しない）
    #[default]
    NextBusinessDay,
    /// 前の営業日を期日として数える（契約による）
    PreviousBusinessDay,
}

/// 数える期日。期日が休みなら設定に合わせて次の営業日か前の営業日
pub fn effective_due_on(
    due_on: NaiveDate,
    cal: &BusinessCalendar,
    policy: DueOnHoliday,
) -> NaiveDate {
    if cal.is_business_day(due_on) {
        return due_on;
    }
    match policy {
        DueOnHoliday::NextBusinessDay => cal.on_or_after(due_on),
        DueOnHoliday::PreviousBusinessDay => cal.sub(due_on, 1),
    }
}

/// 請求書と未入金の設定（**仮**の値はすべて設定で変えられる）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BillingSettings {
    pub money: MoneySettings,
    /// 発行元（請求書の宛先欄と文面）。空なら下書きに「未設定」と出す
    pub issuer: String,
    /// 発行元の登録番号（T と 13 桁）。空なら下書きに「未記入」と出す
    pub registration_no: String,
    /// 期日の決まり（仮: 翌月末）
    pub due_rule: DueRule,
    /// 期日が休みの日の扱い（仮: 次の営業日）
    pub due_on_holiday: DueOnHoliday,
    /// 取引に品目が無いときの品目
    pub default_item: String,
    /// 請求書のメモの文面（`{company}` `{item}` `{month}` `{deal}`）
    pub memo_template: String,
    /// 顧客あての催促の文面（人が押す。`{company}` `{contact}` `{month}` `{invoice_no}` `{due_on}`
    /// `{remaining}` `{amount}` `{business_days}` `{issuer}`）
    pub reminder_template: String,
    /// 期日を過ぎてから催促を出すまでの営業日（仮: 0 = 期日の翌営業日）
    pub grace_business_days: u32,
}

impl Default for BillingSettings {
    fn default() -> Self {
        Self {
            money: MoneySettings::default(),
            issuer: String::new(),
            registration_no: String::new(),
            due_rule: DueRule::default(),
            due_on_holiday: DueOnHoliday::default(),
            default_item: "求人掲載料".to_string(),
            memo_template: "{month}分 {item}".to_string(),
            reminder_template: "{company} 御中\n\n平素よりお世話になっております。{issuer} です。\n{month}分のご請求（請求書番号 {invoice_no}）につきまして、期日 {due_on} を {business_days} 営業日過ぎております。\n未入金の額は {remaining} 円です。\nお振り込み済みの場合は行き違いですので、ご容赦ください。\n\n{issuer}".to_string(),
            grace_business_days: 0,
        }
    }
}

/// 請求書の下書きの材料（取引の請求先）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InvoiceSource {
    pub deal_id: String,
    /// 請求先の会社
    pub company: String,
    /// 請求先の担当者名（宛先欄と文面にだけ使う）
    pub contact_name: Option<String>,
    /// 金額（円）。税込か税抜かは `amount_basis`
    pub amount: Yen,
    /// 金額が税込と分かっているか（債権管理の請求金額）。false なら `amount_basis` に従う
    pub tax_included: bool,
    /// 税区分（`MoneySettings::tax_classes` のキー。空なら既定）
    pub tax_class: String,
    /// 請求月（`YYYY-MM`）
    pub billing_month: String,
    /// 発行日（任意。無ければ請求月の末日）
    pub issue_on: Option<NaiveDate>,
    /// 期日（任意。無ければ `due_rule`）
    pub due_on: Option<NaiveDate>,
    /// 請求書番号（**渡されたものだけを使う**。無ければ下書きに番号なしと出す）
    pub invoice_no: Option<String>,
    /// 品目（任意。無ければ `default_item`）
    pub item: Option<String>,
    /// メモ（任意）
    pub memo: Option<String>,
}

/// 請求書の下書き 1 件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceDraft {
    pub deal_id: String,
    pub company: String,
    pub billing_month: String,
    pub invoice_no: Option<String>,
    pub issue_on: NaiveDate,
    pub due_on: NaiveDate,
    /// 品目
    pub item: String,
    /// 税抜の金額
    pub subtotal: Yen,
    /// 消費税額
    pub tax: Yen,
    /// 税込の合計
    pub total: Yen,
    /// 税区分の名前（会計ソフトに渡す名前）
    pub tax_class_name: String,
    /// 税率（万分率）
    pub tax_rate_bp: u32,
    /// 人が読む下書き（PDF にする前の表）
    pub text: String,
    /// 確かめてほしいこと
    pub warnings: Vec<String>,
}

/// 下書きの結果。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceDrafts {
    pub drafts: Vec<InvoiceDraft>,
    /// 下書きを出せなかった理由（取引 ID つき）
    pub skipped: Vec<String>,
}

/// 入金待ちの請求 1 件。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Receivable {
    pub deal_id: String,
    pub company: String,
    /// 請求先の担当者名（文面にだけ使う）
    pub contact_name: Option<String>,
    pub invoice_no: Option<String>,
    /// 請求金額（円）
    pub amount: Yen,
    /// 入金済みの額（円）。`payments` の照らしの結果から入れる（ここでは照らさない）
    pub paid: Yen,
    pub due_on: NaiveDate,
    /// 請求月（`YYYY-MM`）
    pub billing_month: String,
}

/// 未入金に対して次にすること。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverdueAction {
    /// 催促の文面を作る（入金が無いと言い切れる）
    Reminder,
    /// 入金を確かめてもらう（入金があるかもしれない・まだ確かめられない）
    CheckDeposits,
}

/// 期日を過ぎた未入金 1 件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverdueNotice {
    pub deal_id: String,
    pub company: String,
    pub invoice_no: Option<String>,
    pub billing_month: String,
    /// 請求金額
    pub amount: Yen,
    /// 入金済み
    pub paid: Yen,
    /// 未入金
    pub remaining: Yen,
    /// 取引の期日
    pub due_on: NaiveDate,
    /// 数える期日（期日が休みなら次の営業日。設定で前の営業日にもできる）
    pub effective_due_on: NaiveDate,
    /// 期日を過ぎた営業日数
    pub overdue_business_days: u32,
    /// 次にすること
    pub action: OverdueAction,
    /// 顧客あての連絡の文面（`Reminder` のときだけ。人が押す。送らない）
    pub reminder_text: Option<String>,
    /// 催促の文面を作らなかった理由（`CheckDeposits` のとき）
    #[serde(default)]
    pub hold_reasons: Vec<String>,
    /// 確かめてほしいこと
    pub warnings: Vec<String>,
}

/// 請求書の下書きを作る。税区分が未登録・請求月が読めない・金額が 0 以下の取引は出さない。
pub fn draft_invoices(sources: &[InvoiceSource], settings: &BillingSettings) -> InvoiceDrafts {
    let mut out = InvoiceDrafts::default();
    for s in sources {
        let label = source_label(&s.deal_id);
        let Some(month) = parse_month(&s.billing_month) else {
            out.skipped.push(format!(
                "{label}: 請求月「{}」が YYYY-MM ではありません",
                s.billing_month
            ));
            continue;
        };
        if s.amount <= 0 {
            out.skipped
                .push(format!("{label}: 金額が {} 円（0 以下）です", s.amount));
            continue;
        }
        let Some(class) = settings.money.class(&s.tax_class) else {
            out.skipped.push(format!(
                "{label}: 税区分「{}」が設定にありません",
                s.tax_class
            ));
            continue;
        };
        let mut warnings = Vec::new();
        if !s.tax_included {
            warnings.push(settings.money.amount_basis_note());
        }
        if settings.issuer.trim().is_empty() {
            warnings.push("発行元が未設定です（設定の issuer）".to_string());
        }
        if settings.registration_no.trim().is_empty() {
            warnings.push("発行元の登録番号が未記入です（設定の registration_no）。無いと適格請求書になりません".to_string());
        }
        if s.company.trim().is_empty() {
            warnings.push("会社名が空です。宛先を確かめてください".to_string());
        }
        let month_label = format!("{:04}-{:02}", month.year(), month.month());
        let issue_on = s.issue_on.unwrap_or_else(|| last_day(month));
        let due_on = match s.due_on {
            Some(d) => d,
            None => {
                warnings.push(format!(
                    "期日は設定（{}）で計算しました。取引の期日と合うか確かめてください",
                    due_rule_label(settings.due_rule)
                ));
                due_of(issue_on, settings.due_rule)
            }
        };
        if due_on < issue_on {
            warnings.push("期日が発行日より前です".to_string());
        }
        let (subtotal, tax, total) = if s.tax_included {
            let tax = settings.money.tax_in_inclusive(s.amount, class.rate_bp);
            (s.amount - tax, tax, s.amount)
        } else {
            settings.money.split_amount(s.amount, class.rate_bp)
        };
        let item = s
            .item
            .as_deref()
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .unwrap_or(settings.default_item.as_str())
            .to_string();
        // 請求書番号は渡されたものだけを使う（こちらでは振らない。番号は入金の照らしにも使う）
        let invoice_no = s
            .invoice_no
            .as_deref()
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .map(str::to_string);
        if invoice_no.is_none() {
            warnings.push(
                "請求書番号がありません。番号は会計ソフトか経理が決めたものだけを使います（こちらでは振りません）"
                    .to_string(),
            );
        }
        let memo = render(
            &settings.memo_template,
            &[
                ("company", s.company.trim()),
                ("item", item.as_str()),
                ("month", month_label.as_str()),
                ("deal", s.deal_id.trim()),
                ("memo", s.memo.as_deref().unwrap_or("").trim()),
            ],
            &mut warnings,
        );
        let text = draft_text(
            s,
            &item,
            invoice_no.as_deref(),
            issue_on,
            due_on,
            subtotal,
            tax,
            total,
            &class.name,
            class.rate_bp,
            &memo,
            settings,
        );
        out.drafts.push(InvoiceDraft {
            deal_id: s.deal_id.clone(),
            company: s.company.clone(),
            billing_month: month_label,
            invoice_no,
            issue_on,
            due_on,
            item,
            subtotal,
            tax,
            total,
            tax_class_name: class.name.clone(),
            tax_rate_bp: class.rate_bp,
            text,
            warnings,
        });
    }
    out
}

/// 期日を過ぎた未入金の一覧と、顧客あての文面を作る。
///
/// 期日の翌営業日から出る（`grace_business_days` で遅らせられる）。入金済みは出さない。
/// 期日が休みなら `due_on_holiday` に沿って数える期日を決める。
/// **催促の文面は、入金が無いと言い切れるときだけ作る**（[`DepositState`] を見る）。
pub fn overdue_notices(
    receivables: &[Receivable],
    today: NaiveDate,
    cal: &BusinessCalendar,
    settings: &BillingSettings,
    deposits: &DepositState,
) -> Vec<OverdueNotice> {
    let mut out = Vec::new();
    for r in receivables {
        let remaining = r.amount - r.paid;
        if remaining <= 0 {
            continue;
        }
        let effective_due = effective_due_on(r.due_on, cal, settings.due_on_holiday);
        if today <= effective_due {
            continue;
        }
        let overdue = cal.between(effective_due, today);
        if overdue <= settings.grace_business_days {
            continue;
        }
        let mut warnings = Vec::new();
        if effective_due != r.due_on {
            warnings.push(format!(
                "期日 {} が休みなので、{} を期日として数えました",
                r.due_on.format("%Y-%m-%d"),
                effective_due.format("%Y-%m-%d")
            ));
        }
        if r.contact_name
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
        {
            warnings.push("請求先の担当者名が未設定です（宛名は会社名だけ）".to_string());
        }

        // 催促の文面は、入金が無いと言い切れるときだけ作る
        let mut hold_reasons = Vec::new();
        if let Some(ids) = deposits.pending.get(&r.deal_id) {
            if !ids.is_empty() {
                hold_reasons.push(format!(
                    "入金の候補があります（入金 {}）。入金を確かめてください",
                    ids.join("、")
                ));
            }
        }
        if !deposits.unmatched_deposit_ids.is_empty() {
            hold_reasons.push(format!(
                "どの請求にも当たらない入金が {} 件あります（入金 {}）。どの請求の入金か確かめてください",
                deposits.unmatched_deposit_ids.len(),
                deposits.unmatched_deposit_ids.join("、")
            ));
        }
        match deposits.read_until {
            None => hold_reasons.push(
                "入金の明細をいつまで読んだか分かりません。読み取りの範囲を確かめてください"
                    .to_string(),
            ),
            Some(d) if d <= effective_due => hold_reasons.push(format!(
                "入金の明細は {} までしか読めていません（期日 {} より後まで読めていません）",
                d.format("%Y-%m-%d"),
                effective_due.format("%Y-%m-%d")
            )),
            Some(_) => {}
        }
        if settings.issuer.trim().is_empty() {
            hold_reasons.push("発行元が未設定です（設定の issuer）".to_string());
        }
        let invoice_no = r
            .invoice_no
            .as_deref()
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .map(str::to_string);
        if invoice_no.is_none() {
            hold_reasons.push("請求書番号がありません".to_string());
        }
        if r.company.trim().is_empty() {
            hold_reasons.push("会社名が空です。宛先を確かめてください".to_string());
        }

        let (action, reminder_text) = if hold_reasons.is_empty() {
            let due_on_text = effective_due.format("%Y-%m-%d").to_string();
            let remaining_text = yen_text(remaining);
            let amount_text = yen_text(r.amount);
            let overdue_text = overdue.to_string();
            let text = render(
                &settings.reminder_template,
                &[
                    ("company", r.company.trim()),
                    ("contact", r.contact_name.as_deref().unwrap_or("").trim()),
                    ("month", r.billing_month.trim()),
                    ("invoice_no", invoice_no.as_deref().unwrap_or("")),
                    ("due_on", due_on_text.as_str()),
                    ("remaining", remaining_text.as_str()),
                    ("amount", amount_text.as_str()),
                    ("business_days", overdue_text.as_str()),
                    ("issuer", settings.issuer.trim()),
                ],
                &mut warnings,
            );
            (OverdueAction::Reminder, Some(text))
        } else {
            (OverdueAction::CheckDeposits, None)
        };

        out.push(OverdueNotice {
            deal_id: r.deal_id.clone(),
            company: r.company.clone(),
            invoice_no,
            billing_month: r.billing_month.clone(),
            amount: r.amount,
            paid: r.paid,
            remaining,
            due_on: r.due_on,
            effective_due_on: effective_due,
            overdue_business_days: overdue,
            action,
            reminder_text,
            hold_reasons,
            warnings,
        });
    }
    // 期日を過ぎた日数の多い順 → 期日の古い順 → 取引 ID
    out.sort_by(|a, b| {
        b.overdue_business_days
            .cmp(&a.overdue_business_days)
            .then_with(|| a.due_on.cmp(&b.due_on))
            .then_with(|| a.deal_id.cmp(&b.deal_id))
    });
    out
}

/// 期日（設定の決まり）
pub fn due_of(issue_on: NaiveDate, rule: DueRule) -> NaiveDate {
    match rule {
        DueRule::MonthEndAfter { months } => {
            let (mut y, mut m) = (issue_on.year(), issue_on.month());
            for _ in 0..months {
                if m == 12 {
                    y += 1;
                    m = 1;
                } else {
                    m += 1;
                }
            }
            last_day(NaiveDate::from_ymd_opt(y, m, 1).unwrap_or(issue_on))
        }
        DueRule::DaysAfter { days } => issue_on + Duration::days(days as i64),
    }
}

fn due_rule_label(rule: DueRule) -> String {
    match rule {
        DueRule::MonthEndAfter { months } => format!("発行日の {months} か月後の月末"),
        DueRule::DaysAfter { days } => format!("発行日の {days} 日後"),
    }
}

#[allow(clippy::too_many_arguments)]
fn draft_text(
    s: &InvoiceSource,
    item: &str,
    invoice_no: Option<&str>,
    issue_on: NaiveDate,
    due_on: NaiveDate,
    subtotal: Yen,
    tax: Yen,
    total: Yen,
    tax_class_name: &str,
    tax_rate_bp: u32,
    memo: &str,
    settings: &BillingSettings,
) -> String {
    let contact = s
        .contact_name
        .as_deref()
        .map(str::trim)
        .filter(|x| !x.is_empty());
    let issuer = settings.issuer.trim();
    let mut t = String::new();
    t.push_str("請求書の下書き（PDF にする前の表）\n");
    t.push_str(&format!(
        "宛先: {} 御中{}\n",
        s.company.trim(),
        contact.map(|c| format!("（{c} 様）")).unwrap_or_default()
    ));
    t.push_str(&format!(
        "発行元: {}\n",
        if issuer.is_empty() {
            "（未設定）"
        } else {
            issuer
        }
    ));
    let registration = settings.registration_no.trim();
    t.push_str(&format!(
        "登録番号: {}\n",
        if registration.is_empty() {
            "（未記入）"
        } else {
            registration
        }
    ));
    t.push_str(&format!("発行日: {}\n", issue_on.format("%Y-%m-%d")));
    t.push_str(&format!("期日: {}\n", due_on.format("%Y-%m-%d")));
    t.push_str(&format!(
        "請求書番号: {}\n",
        invoice_no.unwrap_or("（未記入）")
    ));
    t.push_str("---\n");
    t.push_str(&format!("品目: {item}\n"));
    t.push_str("---\n");
    t.push_str(&format!("小計（税抜）: {} 円\n", yen_text(subtotal)));
    t.push_str(&format!(
        "消費税（{}・{}）: {} 円\n",
        tax_class_name,
        rate_label(tax_rate_bp),
        yen_text(tax)
    ));
    t.push_str(&format!("合計（税込）: {} 円\n", yen_text(total)));
    if !memo.trim().is_empty() {
        t.push_str(&format!("メモ: {}\n", memo.trim()));
    }
    t
}

/// 税率（万分率）を見せる文。1000 → 「10%」、800 → 「8%」
fn rate_label(rate_bp: u32) -> String {
    if rate_bp % 100 == 0 {
        format!("{}%", rate_bp / 100)
    } else {
        format!("{}.{:02}%", rate_bp / 100, rate_bp % 100)
    }
}

/// 金額を 3 桁ごとにカンマを入れて見せる（画面と文面用。CSV には使わない）
pub fn yen_text(v: Yen) -> String {
    let neg = v < 0;
    let digits = v.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if neg {
        format!("-{out}")
    } else {
        out
    }
}

/// 文面の `{印}` を置き換える。知らない印はそのまま残し、警告に出す
fn render(template: &str, pairs: &[(&str, &str)], warnings: &mut Vec<String>) -> String {
    let known: BTreeSet<&str> = pairs.iter().map(|(k, _)| *k).collect();
    for token in placeholders(template) {
        if !known.contains(token.as_str()) {
            warnings.push(format!("文面に未知の印 {{{token}}} があります"));
        }
    }
    let mut out = template.to_string();
    for (k, v) in pairs {
        out = out.replace(&format!("{{{k}}}"), v);
    }
    clean_text(&out)
}

/// 文面の中の `{印}` を集める
fn placeholders(template: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut rest = template;
    while let Some(i) = rest.find('{') {
        let after = &rest[i + 1..];
        match after.find('}') {
            Some(j) => {
                let token = &after[..j];
                if !token.is_empty() && !token.contains(['{', '}', '\n']) {
                    out.insert(token.to_string());
                }
                rest = &after[j + 1..];
            }
            None => break,
        }
    }
    out
}

/// 空の括弧と連続する空白を片付ける（値が無かった印の跡を消す）
fn clean_text(s: &str) -> String {
    let mut out = drop_empty_brackets(s);
    for _ in 0..3 {
        out = out.replace("  ", " ");
    }
    out.lines()
        .map(|l| l.trim_end())
        .collect::<Vec<_>>()
        .join("\n")
}

/// 中身が空（空白だけ）の括弧を消す。`（請求書番号 ）` のような跡を消すため
fn drop_empty_brackets(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '(' || c == '（' {
            let close = if c == '(' { ')' } else { '）' };
            if let Some(j) = chars[i + 1..].iter().position(|&x| x == close) {
                let inner: String = chars[i + 1..i + 1 + j].iter().collect();
                if inner.trim().is_empty() {
                    i += j + 2;
                    continue;
                }
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

fn source_label(deal_id: &str) -> String {
    let id = deal_id.trim();
    if id.is_empty() {
        "取引 ID の無い取引".to_string()
    } else {
        format!("取引 {id}")
    }
}

/// `YYYY-MM` を読む（その月の 1 日）
fn parse_month(s: &str) -> Option<NaiveDate> {
    let s = s.trim();
    let (y, m) = s.split_once('-')?;
    let y: i32 = y.trim().parse().ok()?;
    let m: u32 = m.trim().parse().ok()?;
    NaiveDate::from_ymd_opt(y, m, 1)
}

/// その月の末日
fn last_day(month: NaiveDate) -> NaiveDate {
    let (y, m) = if month.month() == 12 {
        (month.year() + 1, 1)
    } else {
        (month.year(), month.month() + 1)
    };
    NaiveDate::from_ymd_opt(y, m, 1)
        .and_then(|d| d.pred_opt())
        .unwrap_or(month)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::super::payments::DepositState;
    use super::super::{AmountBasis, MoneySettings};
    use super::*;

    // 社名はすべて架空（テスト用）
    const MIDORI: &str = "株式会社テストミドリ";
    const SORA: &str = "有限会社テストソラ";

    fn cal() -> BusinessCalendar {
        // 土日だけの暦（12/31 と 1/1 だけ休みを足す）
        let mut days = BTreeSet::new();
        days.insert(NaiveDate::from_ymd_opt(2026, 12, 31).unwrap());
        let mut yearly = BTreeSet::new();
        yearly.insert((1, 1));
        BusinessCalendar::new(days, yearly)
    }

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).expect("日付")
    }

    fn src(id: &str, company: &str, amount: Yen, month: &str) -> InvoiceSource {
        InvoiceSource {
            deal_id: id.to_string(),
            company: company.to_string(),
            amount,
            tax_included: true,
            billing_month: month.to_string(),
            ..InvoiceSource::default()
        }
    }

    fn settings() -> BillingSettings {
        BillingSettings {
            issuer: "株式会社テスト請求元".to_string(),
            ..BillingSettings::default()
        }
    }

    /// 入金の明細を期日より後まで読めている状態
    fn read_all() -> DepositState {
        DepositState {
            read_until: Some(day(2027, 1, 31)),
            ..DepositState::default()
        }
    }

    fn receivable(id: &str, company: &str, amount: Yen, due: (i32, u32, u32)) -> Receivable {
        Receivable {
            deal_id: id.to_string(),
            company: company.to_string(),
            contact_name: Some("テスト太郎".to_string()),
            invoice_no: Some("T-90001".to_string()),
            amount,
            paid: 0,
            due_on: day(due.0, due.1, due.2),
            billing_month: "2026-11".to_string(),
        }
    }

    #[test]
    fn 請求書の下書きは会社_金額_期日を出す() {
        let s = InvoiceSource {
            invoice_no: Some("T-90001".to_string()),
            ..src("1001", MIDORI, 110_000, "2026-11")
        };
        let out = draft_invoices(&[s], &settings());
        assert_eq!(out.drafts.len(), 1);
        assert!(out.skipped.is_empty(), "{:?}", out.skipped);
        let d = &out.drafts[0];
        assert_eq!(d.company, MIDORI);
        // 発行日 = 請求月の末日、期日 = 翌月末
        assert_eq!(d.issue_on, day(2026, 11, 30));
        assert_eq!(d.due_on, day(2026, 12, 31));
        // 税込 110,000 = 税抜 100,000 + 税 10,000
        assert_eq!(d.subtotal, 100_000);
        assert_eq!(d.tax, 10_000);
        assert_eq!(d.total, 110_000);
        assert_eq!(d.tax_class_name, "課税売上10%");
        assert_eq!(d.invoice_no.as_deref(), Some("T-90001"));
        assert!(d.text.contains("株式会社テストミドリ 御中"));
        assert!(d.text.contains("合計（税込）: 110,000 円"));
        assert!(d.text.contains("期日: 2026-12-31"));
        // 期日は設定で計算したので、確かめてもらう
        assert!(d.warnings.iter().any(|w| w.contains("期日は設定")));
        // 請求金額（税込）をそのまま使うので、税込か税抜かの注意は出さない
        assert!(!d.warnings.iter().any(|w| w.contains("みなす")));
    }

    #[test]
    fn 請求書番号は渡されたものだけを使う() {
        // 番号を渡さなければ振らない（作り直すたびに番号が変わるのを避ける）
        let sources = vec![
            src("1001", MIDORI, 110_000, "2026-11"),
            src("1002", SORA, 220_000, "2026-11"),
        ];
        let out = draft_invoices(&sources, &settings());
        assert_eq!(out.drafts.len(), 2);
        assert!(out.drafts.iter().all(|d| d.invoice_no.is_none()));
        assert!(out
            .drafts
            .iter()
            .all(|d| d.warnings.iter().any(|w| w.contains("請求書番号"))));

        // 渡した番号はそのまま使う
        let s = InvoiceSource {
            invoice_no: Some("T-90002".to_string()),
            ..src("1002", SORA, 220_000, "2026-11")
        };
        let out = draft_invoices(&[s], &settings());
        assert_eq!(out.drafts[0].invoice_no.as_deref(), Some("T-90002"));
        assert!(!out.drafts[0]
            .warnings
            .iter()
            .any(|w| w.contains("請求書番号")));
    }

    #[test]
    fn 会社名が空なら注意する() {
        let s = InvoiceSource {
            invoice_no: Some("T-90001".to_string()),
            ..src("1001", "", 110_000, "2026-11")
        };
        let d = &draft_invoices(&[s], &settings()).drafts[0];
        assert!(d.warnings.iter().any(|w| w.contains("会社名が空")));
    }

    #[test]
    fn 取引に期日と番号と品目があればそれを使う() {
        let s = InvoiceSource {
            due_on: Some(day(2026, 12, 20)),
            invoice_no: Some("T-90001".to_string()),
            item: Some("オプション".to_string()),
            contact_name: Some("テスト太郎".to_string()),
            ..src("1001", MIDORI, 110_000, "2026-11")
        };
        let d = &draft_invoices(&[s], &settings()).drafts[0];
        assert_eq!(d.due_on, day(2026, 12, 20));
        assert_eq!(d.invoice_no.as_deref(), Some("T-90001"));
        assert_eq!(d.item, "オプション");
        assert!(d.text.contains("テスト太郎 様"));
        assert!(!d.warnings.iter().any(|w| w.contains("期日は設定")));
    }

    #[test]
    fn 税抜の金額として扱う設定では税込の合計を出す() {
        let settings = BillingSettings {
            money: MoneySettings {
                amount_basis: AmountBasis::Exclusive,
                ..MoneySettings::default()
            },
            ..settings()
        };
        let s = InvoiceSource {
            invoice_no: Some("T-90001".to_string()),
            tax_included: false,
            ..src("1001", MIDORI, 100_000, "2026-11")
        };
        let d = &draft_invoices(&[s], &settings).drafts[0];
        assert_eq!(d.subtotal, 100_000);
        assert_eq!(d.tax, 10_000);
        assert_eq!(d.total, 110_000);
        assert!(d.warnings.iter().any(|w| w.contains("税抜")));
    }

    #[test]
    fn 税区分が未登録_請求月が読めない_金額が0なら出さない() {
        let sources = vec![
            src("1001", MIDORI, 110_000, "2026-11"),
            InvoiceSource {
                tax_class: "taxable_8".to_string(),
                ..src("1002", SORA, 110_000, "2026-11")
            },
            src("1003", "合同会社テストツキ", 110_000, "2026/11"),
            src("1004", "株式会社テストカゼ", 0, "2026-11"),
        ];
        let out = draft_invoices(&sources, &settings());
        assert_eq!(out.drafts.len(), 1);
        assert_eq!(out.skipped.len(), 3);
        assert!(out
            .skipped
            .iter()
            .any(|s| s.contains("取引 1002") && s.contains("税区分")));
        assert!(out
            .skipped
            .iter()
            .any(|s| s.contains("取引 1003") && s.contains("YYYY-MM")));
        assert!(out
            .skipped
            .iter()
            .any(|s| s.contains("取引 1004") && s.contains("0 以下")));
    }

    #[test]
    fn 発行元が未設定なら警告する() {
        let s = InvoiceSource {
            invoice_no: Some("T-90001".to_string()),
            ..src("1001", MIDORI, 110_000, "2026-11")
        };
        let d = &draft_invoices(&[s], &BillingSettings::default()).drafts[0];
        assert!(d.warnings.iter().any(|w| w.contains("発行元が未設定")));
        assert!(d.text.contains("発行元: （未設定）"));
    }

    #[test]
    fn 期日は営業日の暦を使わず月末で計算する() {
        // 12 月 31 日発行 → 1 か月後の月末 = 1 月 31 日
        assert_eq!(
            due_of(day(2026, 12, 31), DueRule::MonthEndAfter { months: 1 }),
            day(2027, 1, 31)
        );
        // 2 か月後
        assert_eq!(
            due_of(day(2026, 11, 30), DueRule::MonthEndAfter { months: 2 }),
            day(2027, 1, 31)
        );
        // 日数で決める
        assert_eq!(
            due_of(day(2026, 11, 30), DueRule::DaysAfter { days: 14 }),
            day(2026, 12, 14)
        );
    }

    #[test]
    fn 期日の翌営業日から未入金が出る() {
        let cal = cal();
        // 期日 2026-12-16 (水)。12/17 (木) から出る
        let rs = vec![receivable("1001", MIDORI, 110_000, (2026, 12, 16))];
        let out = overdue_notices(&rs, day(2026, 12, 17), &cal, &settings(), &read_all());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].remaining, 110_000);
        assert_eq!(out[0].overdue_business_days, 1);
        assert_eq!(out[0].action, OverdueAction::Reminder);
        let text = out[0].reminder_text.as_deref().expect("文面");
        assert!(text.contains("株式会社テストミドリ 御中"));
        assert!(text.contains("110,000 円"));
        assert!(text.contains("2026-12-16"));
        assert!(text.contains("請求書番号 T-90001"));

        // 期日の日は出ない
        let out = overdue_notices(&rs, day(2026, 12, 16), &cal, &settings(), &read_all());
        assert!(out.is_empty());
        // 期日より前も出ない
        let out = overdue_notices(&rs, day(2026, 12, 15), &cal, &settings(), &read_all());
        assert!(out.is_empty());
    }

    #[test]
    fn 入金の候補があるときは催促の文面を作らない() {
        let cal = cal();
        let rs = vec![receivable("1001", MIDORI, 110_000, (2026, 12, 16))];
        let today = day(2026, 12, 17);

        // 手数料を引かれた形の入金があって、要確認で候補になっている
        let mut pending = BTreeMap::new();
        pending.insert("1001".to_string(), vec!["d1".to_string()]);
        let deposits = DepositState {
            read_until: Some(day(2026, 12, 31)),
            pending,
            unmatched_deposit_ids: Vec::new(),
        };
        let out = overdue_notices(&rs, today, &cal, &settings(), &deposits);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].action, OverdueAction::CheckDeposits);
        assert!(out[0].reminder_text.is_none());
        assert!(out[0]
            .hold_reasons
            .iter()
            .any(|r| r.contains("入金の候補") && r.contains("d1")));

        // どの請求にも当たらない入金が残っている間も作らない
        let deposits = DepositState {
            read_until: Some(day(2026, 12, 31)),
            pending: BTreeMap::new(),
            unmatched_deposit_ids: vec!["d9".to_string()],
        };
        let out = overdue_notices(&rs, today, &cal, &settings(), &deposits);
        assert_eq!(out[0].action, OverdueAction::CheckDeposits);
        assert!(out[0].reminder_text.is_none());
        assert!(out[0]
            .hold_reasons
            .iter()
            .any(|r| r.contains("当たらない入金") && r.contains("d9")));
    }

    #[test]
    fn 明細を期日より後まで読めていなければ催促の文面を作らない() {
        let cal = cal();
        let rs = vec![receivable("1001", MIDORI, 110_000, (2026, 12, 16))];
        let today = day(2026, 12, 17);

        // 期日の前までしか読めていない
        let deposits = DepositState {
            read_until: Some(day(2026, 12, 15)),
            ..DepositState::default()
        };
        let out = overdue_notices(&rs, today, &cal, &settings(), &deposits);
        assert_eq!(out[0].action, OverdueAction::CheckDeposits);
        assert!(out[0].reminder_text.is_none());
        assert!(out[0]
            .hold_reasons
            .iter()
            .any(|r| r.contains("までしか読めていません")));

        // 期日ちょうども「後」ではない
        let deposits = DepositState {
            read_until: Some(day(2026, 12, 16)),
            ..DepositState::default()
        };
        let out = overdue_notices(&rs, today, &cal, &settings(), &deposits);
        assert_eq!(out[0].action, OverdueAction::CheckDeposits);

        // いつまで読んだか分からない
        let out = overdue_notices(&rs, today, &cal, &settings(), &DepositState::default());
        assert_eq!(out[0].action, OverdueAction::CheckDeposits);
        assert!(out[0]
            .hold_reasons
            .iter()
            .any(|r| r.contains("いつまで読んだか分かりません")));

        // 期日より後まで読めていれば作る
        let deposits = DepositState {
            read_until: Some(day(2026, 12, 17)),
            ..DepositState::default()
        };
        let out = overdue_notices(&rs, today, &cal, &settings(), &deposits);
        assert_eq!(out[0].action, OverdueAction::Reminder);
        assert!(out[0].reminder_text.is_some());
    }

    #[test]
    fn 期日が休みなら次の営業日を期日として数える() {
        let cal = cal();
        // 期日 2026-12-13 (日)。次の営業日 12/14 (月) を期日として数える
        let rs = vec![receivable("1001", MIDORI, 110_000, (2026, 12, 13))];

        // 月曜の朝は、まだ期日を過ぎていない
        let out = overdue_notices(&rs, day(2026, 12, 14), &cal, &settings(), &read_all());
        assert!(out.is_empty());

        // 火曜の朝なら 1 営業日過ぎる
        let out = overdue_notices(&rs, day(2026, 12, 15), &cal, &settings(), &read_all());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].due_on, day(2026, 12, 13));
        assert_eq!(out[0].effective_due_on, day(2026, 12, 14));
        assert_eq!(out[0].overdue_business_days, 1);
        assert!(out[0].warnings.iter().any(|w| w.contains("休み")));
    }

    #[test]
    fn 期日が休みでも前の営業日を期日とする設定にできる() {
        let cal = cal();
        let rs = vec![receivable("1001", MIDORI, 110_000, (2026, 12, 13))];
        let settings = BillingSettings {
            due_on_holiday: DueOnHoliday::PreviousBusinessDay,
            ..settings()
        };
        // 前の営業日 12/11 (金) を期日とするので、月曜の朝でも 1 営業日過ぎる
        let out = overdue_notices(&rs, day(2026, 12, 14), &cal, &settings, &read_all());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].effective_due_on, day(2026, 12, 11));
        assert_eq!(out[0].overdue_business_days, 1);
    }

    #[test]
    fn 入金済みと一部入金は残額だけ出す() {
        let cal = cal();
        let today = day(2026, 12, 25);
        let mut paid = receivable("1001", MIDORI, 110_000, (2026, 12, 16));
        paid.paid = 110_000;
        let mut part = receivable("1002", SORA, 220_000, (2026, 12, 16));
        part.paid = 100_000;
        let out = overdue_notices(&[paid, part], today, &cal, &settings(), &read_all());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].deal_id, "1002");
        assert_eq!(out[0].remaining, 120_000);
        assert!(out[0]
            .reminder_text
            .as_deref()
            .unwrap()
            .contains("120,000 円"));
    }

    #[test]
    fn 猶予を設定すると催促を遅らせる() {
        let cal = cal();
        let rs = vec![receivable("1001", MIDORI, 110_000, (2026, 12, 16))];
        let settings = BillingSettings {
            grace_business_days: 3,
            ..settings()
        };
        // 12/17 は 1 営業日 → 猶予 3 なので出ない
        let out = overdue_notices(&rs, day(2026, 12, 17), &cal, &settings, &read_all());
        assert!(out.is_empty());
        // 12/22 (月) は 4 営業日 → 出る
        let out = overdue_notices(&rs, day(2026, 12, 22), &cal, &settings, &read_all());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].overdue_business_days, 4);
    }

    #[test]
    fn 休みをまたぐ営業日数で数える() {
        let cal = cal();
        // 期日 2026-12-30 (水)。12/31 と 1/1 は休み、1/2 (土)・1/3 (日) も休み。
        // 1/5 (火) までで 1/4 (月)・1/5 (火) の 2 営業日
        let rs = vec![receivable("1001", MIDORI, 110_000, (2026, 12, 30))];
        let out = overdue_notices(&rs, day(2027, 1, 5), &cal, &settings(), &read_all());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].overdue_business_days, 2);
    }

    #[test]
    fn 請求書番号と発行元が無ければ文面を作らない() {
        let cal = cal();
        let today = day(2026, 12, 17);
        // 請求書番号が無い
        let r = Receivable {
            invoice_no: None,
            ..receivable("1001", MIDORI, 110_000, (2026, 12, 16))
        };
        let out = overdue_notices(&[r], today, &cal, &settings(), &read_all());
        assert_eq!(out[0].action, OverdueAction::CheckDeposits);
        assert!(out[0].reminder_text.is_none());
        assert!(out[0].hold_reasons.iter().any(|r| r.contains("請求書番号")));

        // 発行元が未設定
        let rs = vec![receivable("1001", MIDORI, 110_000, (2026, 12, 16))];
        let out = overdue_notices(&rs, today, &cal, &BillingSettings::default(), &read_all());
        assert_eq!(out[0].action, OverdueAction::CheckDeposits);
        assert!(out[0]
            .hold_reasons
            .iter()
            .any(|r| r.contains("発行元が未設定")));
    }

    #[test]
    fn 担当者名が無ければ注意する() {
        let cal = cal();
        let r = Receivable {
            contact_name: None,
            ..receivable("1001", MIDORI, 110_000, (2026, 12, 16))
        };
        let out = overdue_notices(&[r], day(2026, 12, 17), &cal, &settings(), &read_all());
        assert_eq!(out.len(), 1);
        assert!(out[0].warnings.iter().any(|w| w.contains("担当者名")));
    }

    #[test]
    fn 未入金は過ぎた日数の多い順に並ぶ() {
        let cal = cal();
        let rs = vec![
            receivable("1001", MIDORI, 110_000, (2026, 12, 16)),
            receivable("1002", SORA, 220_000, (2026, 12, 1)),
        ];
        let out = overdue_notices(&rs, day(2026, 12, 17), &cal, &settings(), &read_all());
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].deal_id, "1002");
        assert_eq!(out[1].deal_id, "1001");
    }

    #[test]
    fn 文面に未知の印があれば警告する() {
        let settings = BillingSettings {
            memo_template: "{month}分 {unknown}".to_string(),
            ..settings()
        };
        let s = InvoiceSource {
            invoice_no: Some("T-90001".to_string()),
            ..src("1001", MIDORI, 110_000, "2026-11")
        };
        let d = &draft_invoices(&[s], &settings).drafts[0];
        assert!(d.warnings.iter().any(|w| w.contains("{unknown}")));
    }

    #[test]
    fn 金額の表示は3桁ごとにカンマ() {
        assert_eq!(yen_text(0), "0");
        assert_eq!(yen_text(999), "999");
        assert_eq!(yen_text(1_000), "1,000");
        assert_eq!(yen_text(110_000), "110,000");
        assert_eq!(yen_text(1_234_567), "1,234,567");
        assert_eq!(yen_text(-12_345), "-12,345");
        assert_eq!(rate_label(1000), "10%");
        assert_eq!(rate_label(800), "8%");
        assert_eq!(rate_label(1050), "10.50%");
    }

    #[test]
    fn 設定は_json_で往復できる() {
        let s = BillingSettings::default();
        let json = serde_json::to_string(&s).unwrap();
        let back: BillingSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(s, back);
        let empty: BillingSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, BillingSettings::default());
    }
}
