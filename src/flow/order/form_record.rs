//! 人が画面で選んだ申込書の PDF から読んだ値 (`flow_records` の `order_form`)。
//!
//! PDF はしまわない。読んだ値を画面に出し、人が直して確かめたものだけを HR_HR の記録に残す。
//! クラウドサインで読めたときは、そちらを使う (この値は使わない)。

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::read_form::{FormLine, OrderForm};

/// 選べる PDF の大きさ
pub const MAX_PDF_BYTES: usize = 10 * 1024 * 1024;
const MAX_LINES: usize = 5;

/// 申込書の明細 1 行
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct FlowOrderFormLine {
    pub plan: Option<String>,
    #[ts(type = "number | null")]
    pub unit_price: Option<i64>,
    pub months: Option<u32>,
    /// 利用の開始日・終了日 (`YYYY-MM-DD`)
    #[ts(type = "string | null")]
    pub start: Option<NaiveDate>,
    #[ts(type = "string | null")]
    pub end: Option<NaiveDate>,
}

/// 申込書の値。読めない欄は空
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct FlowOrderFormValues {
    /// 宛名
    pub company: Option<String>,
    /// 申し込んだ側が書いた法人名
    pub corporate_name: Option<String>,
    pub lines: Vec<FlowOrderFormLine>,
    /// 小計 (税別)・税額・総計 (税込)
    #[ts(type = "number | null")]
    pub subtotal: Option<i64>,
    #[ts(type = "number | null")]
    pub tax: Option<i64>,
    #[ts(type = "number | null")]
    pub total: Option<i64>,
    /// PDF から読んだ値が元か。false なら、人が PDF を読ませずに手で入れた
    #[serde(default)]
    pub from_pdf: bool,
    /// 読めていない所の数 (読んだときの行と欄)
    pub left: u32,
    /// 人が PDF を見て、読めていない所に金額・期間・プランを変える文が無いと確かめた
    pub left_checked: bool,
    /// 人が、同じ会社のほかの締結済みの書類 (覚書など) で中身が変わっていないと確かめた
    pub others_checked: bool,
    /// 人が直した欄の名前
    pub edited: Vec<String>,
}

/// PDF を読んだ結果 (まだどこにも残していない)
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct FlowOrderFormRead {
    pub values: FlowOrderFormValues,
    /// 読めなかった欄の理由
    pub problems: Vec<String>,
    /// どの欄にも使っていない文字がある行
    pub unread: Vec<String>,
}

/// 見出しが無いだけの欄 (宛名が無い形など)。読み残しには数えない
fn is_absent(problem: &str) -> bool {
    problem.ends_with("見出しが見つかりません")
}

impl FlowOrderFormRead {
    pub fn of(form: OrderForm) -> Self {
        let left = form.unread.len() + form.unreadable.iter().filter(|u| !is_absent(u)).count();
        let lines = (form.lines.into_iter())
            .map(|l| FlowOrderFormLine {
                plan: l.plan,
                unit_price: l.unit_price,
                months: l.months,
                start: l.start.or(l.period.map(|p| p.0)),
                end: l.period.map(|p| p.1),
            })
            .collect();
        Self {
            values: FlowOrderFormValues {
                company: form.addressee,
                corporate_name: form.corporate_name,
                lines,
                subtotal: form.subtotal,
                tax: form.tax,
                total: form.total,
                from_pdf: true,
                left: u32::try_from(left).unwrap_or(u32::MAX),
                ..Default::default()
            },
            problems: form.unreadable,
            unread: form.unread,
        }
    }
}

impl FlowOrderFormValues {
    /// 記録の値として読む。長すぎる・数がおかしい・全部が空なら None
    pub fn parse(s: &str) -> Option<Self> {
        let v: Self = serde_json::from_str(s).ok()?;
        let text = |t: &Option<String>| {
            (t.as_ref()).is_none_or(|t| (1..=100).contains(&t.trim().chars().count()))
        };
        let yen = |n: Option<i64>| n.is_none_or(|n| n.abs() < 1_000_000_000_000);
        let lines = v.lines.len() <= MAX_LINES
            && (v.lines.iter()).all(|l| {
                let order = l.start.zip(l.end).is_none_or(|(a, b)| a <= b);
                let months = l.months.is_none_or(|m| (1..=120).contains(&m));
                text(&l.plan) && yen(l.unit_price) && months && order
            });
        let empty = v.company.is_none()
            && v.corporate_name.is_none()
            && v.subtotal.is_none()
            && v.total.is_none()
            && v.lines.iter().all(|l| *l == FlowOrderFormLine::default());
        let edited = v.edited.len() <= 40 && v.edited.iter().all(|e| e.chars().count() <= 30);
        (lines
            && text(&v.company)
            && text(&v.corporate_name)
            && yen(v.subtotal)
            && yen(v.tax)
            && yen(v.total)
            && edited
            && !empty)
            .then_some(v)
    }

    /// 1 次チェックで照らす形にする
    pub fn to_form(&self) -> OrderForm {
        let unread = if self.left > 0 && !self.left_checked {
            vec![format!(
                "PDF の {} か所。PDF を見て確かめたら、印を付けて入れ直してください",
                self.left
            )]
        } else {
            vec![]
        };
        OrderForm {
            addressee: self.company.clone(),
            corporate_name: self.corporate_name.clone(),
            subtotal: self.subtotal,
            tax: self.tax,
            total: self.total,
            lines: (self.lines.iter())
                .map(|l| FormLine {
                    plan: l.plan.clone(),
                    unit_price: l.unit_price,
                    months: l.months,
                    start: l.start,
                    period: l.start.zip(l.end),
                    quote: None,
                })
                .collect(),
            unread,
            ..Default::default()
        }
    }

    /// 社名の候補 (宛名と法人名)
    pub fn names(&self) -> impl Iterator<Item = &str> {
        [&self.company, &self.corporate_name]
            .into_iter()
            .filter_map(|n| n.as_deref())
    }
}

pub(crate) fn export_ts(cfg: &ts_rs::Config) {
    FlowOrderFormRead::export_all(cfg).expect("export FlowOrderFormRead");
}
