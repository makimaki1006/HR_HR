//! 1 次チェックの照合 (4-2 の純粋な部分)。
//!
//! 計上の「1 次チェック待ち」に入った取引を、申込書から読んだ値 ([`OrderForm`]) と項目ごとに比べる。
//! 出し方は 4 つだけ: 合っている・違う・書類に無い・取引に無い ([`CheckOutcome`])。
//!
//! - 表記の違い (全角半角・和暦・空白) は「合っている」。`(株)` と「株式会社」も同じ
//! - 前株と後株の違い、片方だけの支店名は「断定しない」(登記の上では別の会社のことがある)
//! - 税込と税抜の取り違えは「違う」と断定しない (`asserted = false` の「違う」にして、備考にそう書く)
//! - 書類の明細が複数行のとき (1 枚に複数の取引) は、この取引の行が特定できないので断定しない
//! - プランは対応表 ([`FirstCheckConfig::plan_aliases`]) に入るまで、表記の違いか実際の違いか断定しない
//! - 全項目一致は、小計・税額・総計・期間・社名・プランが全部読めて、書類の中どうしも合ったときだけ
//!   (読めなかった欄・書類の中の食い違いは `problems` に出て、「人が確かめる」になる)
//!
//! ここは HubSpot も CloudSign も読まない。取引の値は呼び出し側が [`DealValues`] に詰めて渡す
//! (項目の内部名は確かめていない。4-1 の「入れるときの手順」で実物を見てから詰める)。
//! ステージを動かす・FS に知らせるといった下書きの組み立ては、Drafter (2-0) の仕事。

use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use super::read_form::OrderForm;

/// 計上の取引の値。読めなかった項目は `None`。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DealValues {
    /// 社名
    pub company: Option<String>,
    /// プラン
    pub plan: Option<String>,
    /// 金額 (税別か税込かは未確認。書類のどちらかと一致すれば「合っている」)
    pub amount: Option<i64>,
    /// 契約開始日
    pub start: Option<NaiveDate>,
    /// 契約期間 (月数)
    pub months: Option<u32>,
    /// 契約満了日
    pub end: Option<NaiveDate>,
}

/// 照合の設定 (値はすべて仮)。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FirstCheckConfig {
    /// 消費税率。税込と税抜の取り違えを疑う計算に使う
    #[serde(default = "d_tax_rate")]
    pub tax_rate: f64,
    /// 税込の端数でずれる分を許す幅 (円)
    #[serde(default = "d_tax_tolerance_yen")]
    pub tax_tolerance_yen: i64,
    /// プランの表記の対応 (取引のプラン → 書類の表記の並び)。
    /// 取引のプランが鍵として入っているときだけ、列挙した表記を「合っている」とする。
    #[serde(default)]
    pub plan_aliases: BTreeMap<String, Vec<String>>,
}

fn d_tax_rate() -> f64 {
    0.10
}
fn d_tax_tolerance_yen() -> i64 {
    10
}

impl Default for FirstCheckConfig {
    fn default() -> Self {
        Self {
            tax_rate: d_tax_rate(),
            tax_tolerance_yen: d_tax_tolerance_yen(),
            plan_aliases: BTreeMap::new(),
        }
    }
}

/// 照合する項目 (決まった 5 つ)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckField {
    Company,
    Plan,
    Amount,
    StartDate,
    Period,
}

impl CheckField {
    pub fn label(self) -> &'static str {
        match self {
            CheckField::Company => "社名",
            CheckField::Plan => "プラン",
            CheckField::Amount => "金額",
            CheckField::StartDate => "開始日",
            CheckField::Period => "期間",
        }
    }
}

/// 照合の出し方 (4 つだけ)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckOutcome {
    /// 合っている
    Match,
    /// 違う
    Mismatch,
    /// 書類に無い
    MissingInDocument,
    /// 取引に無い
    MissingInDeal,
}

impl CheckOutcome {
    pub fn label(self) -> &'static str {
        match self {
            CheckOutcome::Match => "合っている",
            CheckOutcome::Mismatch => "違う",
            CheckOutcome::MissingInDocument => "書類に無い",
            CheckOutcome::MissingInDeal => "取引に無い",
        }
    }
}

/// 項目 1 つの照合結果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckRow {
    pub field: CheckField,
    pub outcome: CheckOutcome,
    /// 書類の値 (表示用)
    pub document: Option<String>,
    /// 取引の値 (表示用)
    pub deal: Option<String>,
    /// この判定を断定しているか。`false` は「合う」とも「違う」とも決めずに、人が確かめるもの
    /// (税込と税抜の取り違えの疑い・明細が複数行・プランの対応表が未設定)。
    pub asserted: bool,
    /// 人に見せる文 (疑い・読めなかった所)
    pub note: Option<String>,
}

/// 全体の見立て。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// 全項目が合っている (人が確かめる所は無い)
    AllMatch,
    /// 断定できる「違う」がある
    Mismatch,
    /// 人が確かめる所がある (書類に無い・取引に無い・断定しない「違う」・書類の中の食い違い)
    NeedsReview,
}

impl Verdict {
    pub fn label(self) -> &'static str {
        match self {
            Verdict::AllMatch => "全項目一致",
            Verdict::Mismatch => "食い違いあり",
            Verdict::NeedsReview => "人が確かめる",
        }
    }
}

/// 照合の結果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FirstCheckResult {
    pub rows: Vec<CheckRow>,
    pub verdict: Verdict,
    /// 人が確かめる文 (書類の中の食い違い・明細が複数行など)
    pub problems: Vec<String>,
}

// ---------------------------------------------------------------------------
// 表記をそろえる
// ---------------------------------------------------------------------------

/// 法人格 (NFKC で `㈱` は `(株)`、`㍿` は `株式会社` になる)。
const LEGAL_FORMS: &[(&str, &[&str])] = &[
    ("特定非営利活動法人", &["特定非営利活動法人", "NPO法人"]),
    ("一般社団法人", &["一般社団法人", "(一社)"]),
    ("一般財団法人", &["一般財団法人", "(一財)"]),
    ("公益社団法人", &["公益社団法人", "(公社)"]),
    ("公益財団法人", &["公益財団法人", "(公財)"]),
    ("国立大学法人", &["国立大学法人"]),
    ("公立大学法人", &["公立大学法人"]),
    ("独立行政法人", &["独立行政法人"]),
    ("社会福祉法人", &["社会福祉法人", "(社福)"]),
    ("学校法人", &["学校法人", "(学)"]),
    ("宗教法人", &["宗教法人"]),
    ("医療法人", &["医療法人", "(医)"]),
    ("農事組合法人", &["農事組合法人"]),
    ("協同組合", &["協同組合"]),
    ("合同会社", &["合同会社"]),
    ("合資会社", &["合資会社"]),
    ("合名会社", &["合名会社"]),
    ("有限会社", &["有限会社", "(有)"]),
    ("株式会社", &["株式会社", "(株)"]),
    ("監査法人", &["監査法人"]),
    ("税理士法人", &["税理士法人"]),
    ("弁護士法人", &["弁護士法人"]),
    ("特許業務法人", &["特許業務法人"]),
];

/// 法人格の位置 (前株・後株)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegalPosition {
    /// 前株 (株式会社○○)
    Prefix,
    /// 後株 (○○株式会社)
    Suffix,
}

/// 社名を「法人格」と「中身」に分ける。全角半角・空白・「御中」はそろえる。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompanyParts {
    /// 法人格の種類 (株式会社・有限会社など)。無ければ `None`
    pub legal: Option<&'static str>,
    /// 法人格の位置 (前株・後株)
    pub position: Option<LegalPosition>,
    /// 法人格を抜いた中身
    pub core: String,
}

pub fn split_company(name: &str) -> CompanyParts {
    let mut s: String = name.nfkc().filter(|c| !c.is_whitespace()).collect();
    for honorific in ["御中", "様", "殿"] {
        if let Some(rest) = s.strip_suffix(honorific) {
            if !rest.is_empty() {
                s = rest.to_string();
            }
        }
    }
    s = s.to_lowercase();
    for (kind, notations) in LEGAL_FORMS {
        for n in *notations {
            if let Some(core) = s.strip_prefix(n) {
                if !core.is_empty() {
                    return CompanyParts {
                        legal: Some(kind),
                        position: Some(LegalPosition::Prefix),
                        core: core.to_string(),
                    };
                }
            }
            if let Some(core) = s.strip_suffix(n) {
                if !core.is_empty() {
                    return CompanyParts {
                        legal: Some(kind),
                        position: Some(LegalPosition::Suffix),
                        core: core.to_string(),
                    };
                }
            }
        }
    }
    CompanyParts {
        legal: None,
        position: None,
        core: s,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompanyCmp {
    Same,
    /// 前株と後株が違う (登記の上では別の会社のことがある)
    PositionDiffers,
    /// 片方だけに支店名がある
    BranchDiffers,
    /// 法人格の種類が違う (株式会社と有限会社など)
    LegalDiffers,
    /// 法人格が片方にしかない
    OneMissingLegal,
    CoreDiffers,
}

const BRANCH_WORDS: [&str; 10] = [
    "支店",
    "支社",
    "営業所",
    "出張所",
    "本店",
    "本社",
    "工場",
    "研究所",
    "センター",
    "オフィス",
];

/// 長いほうの中身が、短いほうの中身に支店名を足したものか
fn branch_differs(a: &str, b: &str) -> bool {
    let (short, long) = if a.chars().count() <= b.chars().count() {
        (a, b)
    } else {
        (b, a)
    };
    long.strip_prefix(short)
        .is_some_and(|rest| !rest.is_empty() && BRANCH_WORDS.iter().any(|w| rest.ends_with(w)))
}

fn compare_company(doc: &str, deal: &str) -> CompanyCmp {
    let a = split_company(doc);
    let b = split_company(deal);
    if a.core != b.core {
        return if branch_differs(&a.core, &b.core) {
            CompanyCmp::BranchDiffers
        } else {
            CompanyCmp::CoreDiffers
        };
    }
    match (a.legal, b.legal) {
        (Some(x), Some(y)) if x == y => {
            if a.position == b.position {
                CompanyCmp::Same
            } else {
                CompanyCmp::PositionDiffers
            }
        }
        (Some(_), Some(_)) => CompanyCmp::LegalDiffers,
        (None, None) => CompanyCmp::Same,
        _ => CompanyCmp::OneMissingLegal,
    }
}

/// 開始日に月数を足した満了日 (シートの式と同じ: 同じ日が無ければ月末。同じ日ならその前日)
fn expected_end(start: NaiveDate, months: u32) -> Option<NaiveDate> {
    let total = start.year() as i64 * 12 + start.month0() as i64 + months as i64;
    let (y, m0) = (total.div_euclid(12) as i32, total.rem_euclid(12) as u32);
    let (ny, nm) = if m0 == 11 { (y + 1, 1) } else { (y, m0 + 2) };
    let last = NaiveDate::from_ymd_opt(ny, nm, 1)?.pred_opt()?.day();
    let e = NaiveDate::from_ymd_opt(y, m0 + 1, start.day().min(last))?;
    if e.day() == start.day() {
        e.pred_opt()
    } else {
        Some(e)
    }
}

/// 利用期間の月数。月の数でちょうど割り切れなければ None
fn months_of_period(from: NaiveDate, to: NaiveDate) -> Option<u32> {
    let near = (to.year() - from.year()) * 12 + to.month() as i32 - from.month() as i32;
    (near.max(1)..=near + 1)
        .map(|m| m as u32)
        .find(|m| expected_end(from, *m) == Some(to))
}

fn norm_plan(s: &str) -> String {
    s.nfkc()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase()
}

/// プランが合っているか。戻り値は (合っているか, 取引のプランが対応表に入っているか)。
fn plan_matches(doc: &str, deal: &str, aliases: &BTreeMap<String, Vec<String>>) -> (bool, bool) {
    let d = norm_plan(doc);
    let t = norm_plan(deal);
    if d == t {
        return (true, true);
    }
    match aliases.iter().find(|(k, _)| norm_plan(k) == t) {
        Some((_, forms)) => (forms.iter().any(|f| norm_plan(f) == d), true),
        None => (false, false),
    }
}

fn yen(v: i64) -> String {
    let neg = v < 0;
    let s = v.abs().to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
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

fn day(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

fn join(parts: Vec<String>, sep: &str) -> Option<String> {
    (!parts.is_empty()).then(|| parts.join(sep))
}

// ---------------------------------------------------------------------------
// 照合
// ---------------------------------------------------------------------------

fn row(
    field: CheckField,
    outcome: CheckOutcome,
    document: Option<String>,
    deal: Option<String>,
    asserted: bool,
    note: Option<String>,
) -> CheckRow {
    CheckRow {
        field,
        outcome,
        document,
        deal,
        asserted,
        note,
    }
}

/// 書類の金額 (税別・税込) の表示。
fn doc_amount_text(subtotal: Option<i64>, total: Option<i64>) -> Option<String> {
    match (subtotal, total) {
        (Some(s), Some(t)) => Some(format!("税別 {}円 / 税込 {}円", yen(s), yen(t))),
        (Some(s), None) => Some(format!("税別 {}円", yen(s))),
        (None, Some(t)) => Some(format!("税込 {}円", yen(t))),
        (None, None) => None,
    }
}

fn check_company(form: &OrderForm, deal: &DealValues, problems: &mut Vec<String>) -> CheckRow {
    if let (Some(a), Some(c)) = (&form.addressee, &form.corporate_name) {
        if compare_company(a, c) != CompanyCmp::Same {
            problems.push(format!(
                "書類の宛名「{}」と法人名「{}」が違います",
                a.trim(),
                c.trim()
            ));
        }
    }
    let doc = form
        .addressee
        .clone()
        .or_else(|| form.corporate_name.clone());
    let deal_text = deal.company.clone();
    match (doc, deal_text) {
        (None, _) => row(
            CheckField::Company,
            CheckOutcome::MissingInDocument,
            None,
            deal.company.clone(),
            true,
            None,
        ),
        (Some(d), None) => row(
            CheckField::Company,
            CheckOutcome::MissingInDeal,
            Some(d.trim().to_string()),
            None,
            true,
            None,
        ),
        (Some(d), Some(t)) => {
            let (outcome, asserted, note) = match compare_company(&d, &t) {
                CompanyCmp::Same => (CheckOutcome::Match, true, None),
                CompanyCmp::PositionDiffers => (
                    CheckOutcome::Mismatch,
                    false,
                    Some(
                        "前株と後株が違います。登記の上では別の会社のことがあるため、断定しません"
                            .to_string(),
                    ),
                ),
                CompanyCmp::BranchDiffers => (
                    CheckOutcome::Mismatch,
                    false,
                    Some(
                        "片方だけに支店名があります。表記の違いのことが多いので、断定しません"
                            .to_string(),
                    ),
                ),
                CompanyCmp::CoreDiffers => (CheckOutcome::Mismatch, true, None),
                CompanyCmp::LegalDiffers => (
                    CheckOutcome::Mismatch,
                    true,
                    Some("法人格の種類が違います".to_string()),
                ),
                CompanyCmp::OneMissingLegal => (
                    CheckOutcome::Mismatch,
                    false,
                    Some(
                        "法人格が一方にありません。表記の違いか、実際の違いか断定できません"
                            .to_string(),
                    ),
                ),
            };
            row(
                CheckField::Company,
                outcome,
                Some(d.trim().to_string()),
                Some(t.trim().to_string()),
                asserted,
                note,
            )
        }
    }
}

fn check_plan(doc: Option<String>, deal: Option<&String>, cfg: &FirstCheckConfig) -> CheckRow {
    match (doc, deal) {
        (None, _) => row(
            CheckField::Plan,
            CheckOutcome::MissingInDocument,
            None,
            deal.cloned(),
            true,
            None,
        ),
        (Some(d), None) => row(
            CheckField::Plan,
            CheckOutcome::MissingInDeal,
            Some(d),
            None,
            true,
            None,
        ),
        (Some(d), Some(t)) => {
            let (matched, listed) = plan_matches(&d, t, &cfg.plan_aliases);
            if matched {
                row(
                    CheckField::Plan,
                    CheckOutcome::Match,
                    Some(d),
                    Some(t.clone()),
                    true,
                    None,
                )
            } else if listed {
                row(
                    CheckField::Plan,
                    CheckOutcome::Mismatch,
                    Some(d),
                    Some(t.clone()),
                    true,
                    None,
                )
            } else {
                row(
                    CheckField::Plan,
                    CheckOutcome::Mismatch,
                    Some(d),
                    Some(t.clone()),
                    false,
                    Some(
                        "プランの対応表 (plan_aliases) に入っていないため、表記の違いか実際の違いか断定できません"
                            .to_string(),
                    ),
                )
            }
        }
    }
}

fn check_amount(form: &OrderForm, deal: &DealValues, cfg: &FirstCheckConfig) -> CheckRow {
    let s = form.subtotal;
    let t = form.total;
    let doc_text = doc_amount_text(s, t);
    let deal_text = deal.amount.map(|v| format!("{}円", yen(v)));
    let Some(d) = deal.amount else {
        return row(
            CheckField::Amount,
            CheckOutcome::MissingInDeal,
            doc_text,
            None,
            true,
            None,
        );
    };
    if doc_text.is_none() {
        return row(
            CheckField::Amount,
            CheckOutcome::MissingInDocument,
            None,
            deal_text,
            true,
            None,
        );
    }
    let tol = cfg.tax_tolerance_yen.abs() as f64;
    let rate = 1.0 + cfg.tax_rate;

    // 税別と一致
    if s == Some(d) {
        return match t {
            Some(t) if t == d => row(
                CheckField::Amount,
                CheckOutcome::Match,
                doc_text,
                deal_text,
                true,
                None,
            ),
            Some(t) => row(
                CheckField::Amount,
                CheckOutcome::Match,
                doc_text,
                deal_text,
                true,
                Some(format!(
                    "取引の金額は税別と一致します。書類の税込 {}円 とは一致しません",
                    yen(t)
                )),
            ),
            // 税込が読めないと、税別で合っていても税込でも合っているかは分からない
            None => row(
                CheckField::Amount,
                CheckOutcome::Mismatch,
                doc_text,
                deal_text,
                false,
                Some(
                    "取引の金額は書類の税別と一致しますが、税込が読めないため断定しません"
                        .to_string(),
                ),
            ),
        };
    }
    // 税込と一致 (税別とは一致しない) → 税込と税抜の取り違えの疑い。断定しない
    if t == Some(d) {
        let note = match s {
            Some(s) => format!(
                "取引の金額は書類の税込と一致しますが、税別 {}円とは一致しません。税込と税抜の取り違えの可能性があります（違うとは断定しません）",
                yen(s)
            ),
            None => "取引の金額は書類の税込と一致しますが、税別が読めないため断定しません"
                .to_string(),
        };
        return row(
            CheckField::Amount,
            CheckOutcome::Mismatch,
            doc_text,
            deal_text,
            false,
            Some(note),
        );
    }
    // どれとも一致しない。税率で説明できるなら断定しない
    let explained = s.is_some_and(|s| (d as f64 - s as f64 * rate).abs() <= tol)
        || t.is_some_and(|t| (d as f64 * rate - t as f64).abs() <= tol);
    if explained {
        return row(
            CheckField::Amount,
            CheckOutcome::Mismatch,
            doc_text,
            deal_text,
            false,
            Some(format!(
                "税率 {:.0}% で計算すると税込と税抜が逆の関係になります。税込と税抜の取り違えの可能性があります（違うとは断定しません）",
                cfg.tax_rate * 100.0
            )),
        );
    }
    row(
        CheckField::Amount,
        CheckOutcome::Mismatch,
        doc_text,
        deal_text,
        true,
        None,
    )
}

fn check_start(doc: Option<NaiveDate>, deal: Option<NaiveDate>) -> CheckRow {
    match (doc, deal) {
        (None, _) => row(
            CheckField::StartDate,
            CheckOutcome::MissingInDocument,
            None,
            deal.map(day),
            true,
            None,
        ),
        (Some(_), None) => row(
            CheckField::StartDate,
            CheckOutcome::MissingInDeal,
            doc.map(day),
            None,
            true,
            None,
        ),
        (Some(a), Some(b)) => row(
            CheckField::StartDate,
            if a == b {
                CheckOutcome::Match
            } else {
                CheckOutcome::Mismatch
            },
            Some(day(a)),
            Some(day(b)),
            true,
            None,
        ),
    }
}

/// 期間の片方の値 (開始日・月数・満了日)
#[derive(Clone, Copy)]
struct Period {
    start: Option<NaiveDate>,
    months: Option<u32>,
    end: Option<NaiveDate>,
}

/// 月数だけがある側の「開始日 + 月数」と、満了日だけがある側の満了日を比べる。
/// 合えば Ok、違えば Err(Some)、比べられなければ Err(None)
fn months_against_end(a: Period, b: Period) -> Result<String, Option<String>> {
    let derived = a
        .start
        .zip(a.months)
        .and_then(|(s, m)| expected_end(s, m))
        .ok_or(None::<String>)?;
    let end = b.end.ok_or(None::<String>)?;
    if derived == end {
        Ok(format!(
            "開始日と月数から出した満了日 {} で比べました",
            day(end)
        ))
    } else {
        Err(Some(format!(
            "開始日と月数から出した満了日 {} と、もう片方の満了日 {} が違います",
            day(derived),
            day(end)
        )))
    }
}

fn check_period(doc: Period, deal: Period) -> CheckRow {
    let (doc_months, doc_end) = (doc.months, doc.end);
    let (deal_months, deal_end) = (deal.months, deal.end);
    let doc_text = match (doc_months, doc_end) {
        (Some(m), Some(e)) => Some(format!("{}か月（{} まで）", m, day(e))),
        (Some(m), None) => Some(format!("{}か月", m)),
        (None, Some(e)) => Some(format!("{} まで", day(e))),
        (None, None) => None,
    };
    let deal_text = match (deal_months, deal_end) {
        (Some(m), Some(e)) => Some(format!("{}か月（{} まで）", m, day(e))),
        (Some(m), None) => Some(format!("{}か月", m)),
        (None, Some(e)) => Some(format!("{} まで", day(e))),
        (None, None) => None,
    };
    if doc_text.is_none() {
        return row(
            CheckField::Period,
            CheckOutcome::MissingInDocument,
            None,
            deal_text,
            true,
            None,
        );
    }
    if deal_text.is_none() {
        return row(
            CheckField::Period,
            CheckOutcome::MissingInDeal,
            doc_text,
            None,
            true,
            None,
        );
    }
    let mut diffs = Vec::new();
    let mut notes = Vec::new();
    // 1 つも比べられないなら「合っている」とは言わない (書類が月数だけ、取引が満了日だけ、など)
    let compared = (doc_months.is_some() && deal_months.is_some())
        || (doc_end.is_some() && deal_end.is_some());
    if !compared {
        let outcome = if (deal_months.is_some() && doc_months.is_none())
            || (deal_end.is_some() && doc_end.is_none())
        {
            CheckOutcome::MissingInDocument
        } else {
            CheckOutcome::MissingInDeal
        };
        return row(
            CheckField::Period,
            outcome,
            doc_text,
            deal_text,
            false,
            Some(
                "月数も満了日も、書類と取引のどちらかに偏っていて比べられませんでした。人が確かめてください"
                    .to_string(),
            ),
        );
    }
    // 片方にしか無い値は、開始日 + 月数で出した満了日と突き合わせる
    let mut one_sided: Vec<Result<String, Option<String>>> = Vec::new();
    match (doc_months, deal_months) {
        (Some(a), Some(b)) if a != b => {
            diffs.push(format!("月数が違います（書類 {}か月 / 取引 {}か月）", a, b))
        }
        (Some(_), Some(_)) => {}
        (None, None) => notes.push("月数は読めませんでした".to_string()),
        (Some(_), None) => one_sided.push(months_against_end(doc, deal)),
        (None, Some(_)) => one_sided.push(months_against_end(deal, doc)),
    }
    match (doc_end, deal_end) {
        (Some(a), Some(b)) if a != b => diffs.push(format!(
            "満了日が違います（書類 {} / 取引 {}）",
            day(a),
            day(b)
        )),
        (Some(_), Some(_)) => {}
        (None, None) => notes.push("満了日は読めませんでした".to_string()),
        (Some(_), None) => one_sided.push(months_against_end(deal, doc)),
        (None, Some(_)) => one_sided.push(months_against_end(doc, deal)),
    }
    if !diffs.is_empty() {
        return row(
            CheckField::Period,
            CheckOutcome::Mismatch,
            doc_text,
            deal_text,
            true,
            Some(diffs.join("。")),
        );
    }
    let mut unsure = Vec::new();
    for r in one_sided {
        match r {
            Ok(note) => notes.push(note),
            Err(Some(why)) => unsure.push(why),
            Err(None) => unsure
                .push("月数か満了日が片方にしか無く、開始日と月数からも比べられません".to_string()),
        }
    }
    if !unsure.is_empty() {
        return row(
            CheckField::Period,
            CheckOutcome::Mismatch,
            doc_text,
            deal_text,
            false,
            Some(format!("{}。人が確かめてください", unsure.join("。"))),
        );
    }
    row(
        CheckField::Period,
        CheckOutcome::Match,
        doc_text,
        deal_text,
        true,
        join(notes, "。"),
    )
}

/// 申込書から読んだ値と取引の値を項目ごとに照合する。
pub fn first_check(
    form: &OrderForm,
    deal: &DealValues,
    cfg: &FirstCheckConfig,
) -> FirstCheckResult {
    let mut problems = Vec::new();

    // 書類の中の食い違い (小計 + 税額 と 総計)
    if let (Some(s), Some(tax), Some(t)) = (form.subtotal, form.tax, form.total) {
        if (s + tax - t).abs() > cfg.tax_tolerance_yen.abs() {
            problems.push(format!(
                "書類の小計(税別) {}円 + 税額 {}円 と 総計(税込) {}円 が合いません",
                yen(s),
                yen(tax),
                yen(t)
            ));
        }
    }

    // 税額が読めないときは、小計と総計が税率で合うかを見る
    if let (Some(s), None, Some(t)) = (form.subtotal, form.tax, form.total) {
        if (s as f64 * (1.0 + cfg.tax_rate) - t as f64).abs() > cfg.tax_tolerance_yen.abs() as f64 {
            problems.push(format!(
                "書類の小計(税別) {}円 と 総計(税込) {}円 が税率 {:.0}% で合いません（税額が読めていません）",
                yen(s),
                yen(t),
                cfg.tax_rate * 100.0
            ));
        }
    }
    // 税額 と 税率 (税額 0 円・別の税率の書類を「合っている」にしない)
    if let (Some(s), Some(tax)) = (form.subtotal, form.tax) {
        if (s as f64 * cfg.tax_rate - tax as f64).abs() > cfg.tax_tolerance_yen.abs() as f64 {
            problems.push(format!(
                "書類の税額 {}円 が、小計(税別) {}円 の {:.0}% ではありません",
                yen(tax),
                yen(s),
                cfg.tax_rate * 100.0
            ));
        }
    }
    // 明細の月数。書かれていなければ利用期間から数える
    let months: Vec<Option<u32>> = form
        .lines
        .iter()
        .map(|l| {
            l.months
                .or_else(|| l.period.and_then(|(from, to)| months_of_period(from, to)))
        })
        .collect();
    for (i, l) in form.lines.iter().enumerate() {
        if let (None, Some((from, to))) = (months[i], l.period) {
            problems.push(format!(
                "明細{}行目: 月数が書かれておらず、利用期間（{} ～ {}）からも決まらないため、単価と小計を比べられません",
                i + 1,
                day(from),
                day(to)
            ));
        }
    }
    // 明細の単価 × 月数 と 小計
    if let Some(s) = form.subtotal {
        let rows: Option<Vec<i64>> = form
            .lines
            .iter()
            .zip(&months)
            .map(|(l, m)| Some(l.unit_price? * i64::from((*m)?)))
            .collect();
        if let Some(rows) = rows.filter(|r| !r.is_empty()) {
            let sum: i64 = rows.iter().sum();
            if (sum - s).abs() > cfg.tax_tolerance_yen.abs() {
                problems.push(format!(
                    "明細の単価 × 月数の合計 {}円 と 小計(税別) {}円 が合いません",
                    yen(sum),
                    yen(s)
                ));
            }
        }
    }
    // 月数 と 利用期間
    for (i, l) in form.lines.iter().enumerate() {
        if let (Some(m), Some((from, to))) = (l.months, l.period) {
            if expected_end(from, m) != Some(to) {
                problems.push(format!(
                    "明細{}行目: 月数 {}か月 と 利用期間（{} ～ {}）が合いません",
                    i + 1,
                    m,
                    day(from),
                    day(to)
                ));
            }
        }
    }
    // 開始日 と 利用期間の始まり
    for (i, l) in form.lines.iter().enumerate() {
        if let (Some(start), Some((from, _))) = (l.start, l.period) {
            if start != from {
                problems.push(format!(
                    "明細{}行目: 開始日 {} と 利用期間の始まり {} が違います",
                    i + 1,
                    day(start),
                    day(from)
                ));
            }
        }
    }
    // 読めなかった欄 (見出しが無かっただけの欄は除く) は、人が確かめる
    for u in &form.unreadable {
        if !u.ends_with("見出しが見つかりません") {
            problems.push(format!("書類: {u}"));
        }
    }
    // どの欄にも読んでいない文字は、条件かもしれないので、そのまま出して人が確かめる
    for u in &form.unread {
        problems.push(format!("書類に、読んでいない文字があります（{u}）"));
    }

    let company = check_company(form, deal, &mut problems);

    // 明細が 1 行のときだけ、その行をこの取引のものとして比べる
    let single = (form.lines.len() == 1).then(|| &form.lines[0]);
    let (plan, amount, start, period) = if form.lines.len() > 1 {
        let n = form.lines.len();
        let note = format!(
            "明細が {} 行あります（1 枚に複数の取引）。この取引の行が特定できないため、断定しません",
            n
        );
        problems.push(note.clone());
        let doc_plan = join(
            form.lines.iter().filter_map(|l| l.plan.clone()).collect(),
            " / ",
        );
        let doc_start = join(
            form.lines.iter().filter_map(|l| l.start).map(day).collect(),
            " / ",
        );
        let doc_months = join(
            form.lines
                .iter()
                .filter_map(|l| l.months)
                .map(|m| format!("{}か月", m))
                .collect(),
            " / ",
        );
        let doc_end = join(
            form.lines
                .iter()
                .filter_map(|l| l.period.map(|(_, e)| e))
                .map(day)
                .collect(),
            " / ",
        );
        (
            row(
                CheckField::Plan,
                CheckOutcome::MissingInDocument,
                doc_plan,
                deal.plan.clone(),
                false,
                Some(note.clone()),
            ),
            row(
                CheckField::Amount,
                CheckOutcome::MissingInDocument,
                doc_amount_text(form.subtotal, form.total),
                deal.amount.map(|v| format!("{}円", yen(v))),
                false,
                Some(note.clone()),
            ),
            row(
                CheckField::StartDate,
                CheckOutcome::MissingInDocument,
                doc_start,
                deal.start.map(day),
                false,
                Some(note.clone()),
            ),
            row(
                CheckField::Period,
                CheckOutcome::MissingInDocument,
                join([doc_months, doc_end].into_iter().flatten().collect(), " / "),
                match (deal.months, deal.end) {
                    (Some(m), Some(e)) => Some(format!("{}か月（{} まで）", m, day(e))),
                    (Some(m), None) => Some(format!("{}か月", m)),
                    (None, Some(e)) => Some(format!("{} まで", day(e))),
                    (None, None) => None,
                },
                false,
                Some(note),
            ),
        )
    } else {
        (
            check_plan(single.and_then(|l| l.plan.clone()), deal.plan.as_ref(), cfg),
            check_amount(form, deal, cfg),
            check_start(single.and_then(|l| l.start), deal.start),
            check_period(
                Period {
                    start: single.and_then(|l| l.start),
                    months: single.and_then(|l| l.months),
                    end: single.and_then(|l| l.period.map(|(_, e)| e)),
                },
                Period {
                    start: deal.start,
                    months: deal.months,
                    end: deal.end,
                },
            ),
        )
    };

    // 全項目一致には、小計・税額・総計・期間・社名・プランが全部読めていることが要る
    let mut missing: Vec<&str> = Vec::new();
    if form.subtotal.is_none() {
        missing.push("小計(税別)");
    }
    if form.tax.is_none() {
        missing.push("税額");
    }
    if form.total.is_none() {
        missing.push("総計(税込)");
    }
    if form.addressee.is_none() && form.corporate_name.is_none() {
        missing.push("社名");
    }
    match single {
        Some(l) => {
            if l.plan.is_none() {
                missing.push("プラン");
            }
            if l.months.is_none() && l.period.is_none() {
                missing.push("期間");
            }
        }
        None => {
            if form.lines.is_empty() {
                missing.push("明細");
            }
        }
    }
    if !missing.is_empty() {
        problems.push(format!("{}が読めていません", missing.join("・")));
    }

    let rows = vec![company, plan, amount, start, period];
    let verdict = if rows
        .iter()
        .any(|r| r.outcome == CheckOutcome::Mismatch && r.asserted)
    {
        Verdict::Mismatch
    } else if rows.iter().any(|r| r.outcome != CheckOutcome::Match) || !problems.is_empty() {
        Verdict::NeedsReview
    } else {
        Verdict::AllMatch
    };
    FirstCheckResult {
        rows,
        verdict,
        problems,
    }
}
