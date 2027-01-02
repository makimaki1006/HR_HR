//! 受注・経理 (組 4。D05) の部品。ここから書く・送ることは無い。下書きの画面への登録は `flow::drafts` の側。
//!
//! - [`read_form`]: 書類の文字から決まった欄だけ読む (純粋関数)。読めない欄は空
//! - [`first_check`]: 読んだ値と取引の値を項目ごとに照合する (純粋関数)
//! - [`cloudsign`]: CloudSign の口 (読むだけ)。鍵が無ければ何もしない
//! - [`accounting_file`]: 計上待ち・計上済の取引 → 会計ソフト取り込み用の CSV
//! - [`billing`]: 請求書の下書き・未入金の一覧・顧客あての文面
//! - [`payments`]: 入金の明細と請求の照らし
//!
//! お金の計算は全部このファイルの [`MoneySettings`] を通す（整数の円。端数の決まりは 1 か所）。

pub mod accounting_file;
pub mod billing;
pub mod cloudsign;
pub mod deposits_csv;
pub mod first_check;
pub mod form_record;
pub mod payments;
pub mod read_form;
pub mod settings;
pub mod source;

#[cfg(test)]
mod read_check_tests;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// 金額（整数の円）。小数も銭も使わない。
pub type Yen = i64;

/// 端数の決まり（**仮**）。税額のように割り切れない計算は全部ここを通す。
///
/// 仕様（作る順番.md 4-3・4-4）に決まりが無かったので、切り捨てを既定にした。
/// 経理に見せた後に変えるときは、この 1 か所だけ直す。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rounding {
    /// 切り捨て（仮の既定）
    #[default]
    Floor,
    /// 四捨五入
    HalfUp,
    /// 切り上げ
    Ceil,
}

/// 取引の金額の意味。請求書の下書きと会計ソフトのファイルで**同じ設定を使う**
/// （片方だけ変えると、請求書と会計の金額が食い違う）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AmountBasis {
    /// 税込（取引の金額が税込の意味）
    Inclusive,
    /// 税抜（取引の金額が税抜の意味）。既定。計上の取引の売上額と、HubSpot の債権管理の請求金額（税込）を
    /// 突き合わせて決めた（2027-01-02。請求の合計は、売上額に消費税を足した額とほぼ全部で一致した）
    #[default]
    Exclusive,
}

/// 税区分 1 つ。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaxClass {
    /// 会計ソフトに渡す税区分の名前（正式名称か省略名。**仮**。経理に見せてから直す）
    pub name: String,
    /// 税率（万分率。10% = 1000、8% = 800）。0 は税額なし
    #[serde(default)]
    pub rate_bp: u32,
}

impl TaxClass {
    pub fn new(name: &str, rate_bp: u32) -> Self {
        Self {
            name: name.to_string(),
            rate_bp,
        }
    }
}

/// お金の設定（1 か所）。税額・端数はここだけを通す。
///
/// HubSpot の税区分の項目名は確かめていないので、読み取り側が取引の税区分をこの表のキーに写して渡す
/// （キーが空・未登録のときは `default_tax_class`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MoneySettings {
    /// 端数の決まり（仮）
    pub rounding: Rounding,
    /// 取引の金額の意味（税抜）。請求書と会計ファイルで同じ設定を使う
    pub amount_basis: AmountBasis,
    /// 税区分（キー → 名前と税率）
    pub tax_classes: BTreeMap<String, TaxClass>,
    /// 取引の税区分が空のときに使うキー
    pub default_tax_class: String,
}

impl Default for MoneySettings {
    /// 仮の既定（10% の課税売上 1 つだけ）。税区分の名前は MF の画面の「正式名称」か「省略名」に
    /// 合わせる必要があるが、経理の設定を見ていないので仮。
    fn default() -> Self {
        let mut tax_classes = BTreeMap::new();
        tax_classes.insert("taxable_10".to_string(), TaxClass::new("課税売上10%", 1000));
        Self {
            rounding: Rounding::Floor,
            amount_basis: AmountBasis::Exclusive,
            tax_classes,
            default_tax_class: "taxable_10".to_string(),
        }
    }
}

impl MoneySettings {
    /// 取引の税区分から設定を引く。空なら既定のキー。未登録なら None（呼び出し側で止める）
    pub fn class(&self, key: &str) -> Option<&TaxClass> {
        let k = key.trim();
        let k = if k.is_empty() {
            self.default_tax_class.as_str()
        } else {
            k
        };
        self.tax_classes.get(k)
    }

    /// 税込金額に含まれる消費税額（`inclusive * rate / (10000 + rate)`）
    pub fn tax_in_inclusive(&self, inclusive: Yen, rate_bp: u32) -> Yen {
        if rate_bp == 0 {
            return 0;
        }
        self.div(
            inclusive as i128 * rate_bp as i128,
            10_000 + rate_bp as i128,
        )
    }

    /// 税抜金額に掛かる消費税額（`exclusive * rate / 10000`）
    pub fn tax_on_exclusive(&self, exclusive: Yen, rate_bp: u32) -> Yen {
        if rate_bp == 0 {
            return 0;
        }
        self.div(exclusive as i128 * rate_bp as i128, 10_000)
    }

    /// 税込金額から税抜金額を出す
    pub fn exclusive_of(&self, inclusive: Yen, rate_bp: u32) -> Yen {
        inclusive - self.tax_in_inclusive(inclusive, rate_bp)
    }

    /// 取引の金額から（税抜, 消費税額, 税込）を出す。`amount_basis` で税込・税抜をそろえる
    pub fn split_amount(&self, amount: Yen, rate_bp: u32) -> (Yen, Yen, Yen) {
        match self.amount_basis {
            AmountBasis::Inclusive => {
                let tax = self.tax_in_inclusive(amount, rate_bp);
                (amount - tax, tax, amount)
            }
            AmountBasis::Exclusive => {
                let tax = self.tax_on_exclusive(amount, rate_bp);
                (amount, tax, amount + tax)
            }
        }
    }

    /// 取引の金額を税込とみなすか税抜とみなすか（人に見せる文）
    pub fn amount_basis_note(&self) -> String {
        match self.amount_basis {
            AmountBasis::Inclusive => {
                "売上額を税込とみなす設定です。HubSpot の債権管理の請求金額とは、税抜とみなすと合います"
            }
            AmountBasis::Exclusive => {
                "売上額は税抜とみなしています（仮。HubSpot の債権管理の請求金額（税込）と突き合わせて決めました）"
            }
        }
        .to_string()
    }

    /// 割り算の結果を端数の決まりで丸める（負の値は符号を保ったまま）
    fn div(&self, num: i128, den: i128) -> Yen {
        if den == 0 {
            return 0;
        }
        let neg = (num < 0) != (den < 0);
        let (n, d) = (num.abs(), den.abs());
        let (q, r) = (n / d, n % d);
        let up = match self.rounding {
            Rounding::Floor => false,
            Rounding::HalfUp => r * 2 >= d,
            Rounding::Ceil => r > 0,
        };
        let v = if up { q + 1 } else { q };
        (if neg { -v } else { v }) as Yen
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 税額は整数の円で_端数は切り捨てが既定() {
        let m = MoneySettings::default();
        // 108,000 円（税込）= 98,181 円 + 9,819 円。端数は切り捨て
        assert_eq!(m.tax_in_inclusive(108_000, 1000), 9_818);
        assert_eq!(m.exclusive_of(108_000, 1000), 98_182);
        // 税抜 100,000 円 → 10,000 円
        assert_eq!(m.tax_on_exclusive(100_000, 1000), 10_000);
        // 8%
        assert_eq!(m.tax_on_exclusive(100_000, 800), 8_000);
        // 税率 0（非課税・対象外）
        assert_eq!(m.tax_in_inclusive(108_000, 0), 0);
        assert_eq!(m.tax_on_exclusive(108_000, 0), 0);
    }

    #[test]
    fn 端数の決まりは設定だけで変わる() {
        let base = MoneySettings::default();
        let half_up = MoneySettings {
            rounding: Rounding::HalfUp,
            ..base.clone()
        };
        let ceil = MoneySettings {
            rounding: Rounding::Ceil,
            ..base.clone()
        };
        // 108,000 * 1000 / 11000 = 9818.18...
        assert_eq!(base.tax_in_inclusive(108_000, 1000), 9_818);
        assert_eq!(half_up.tax_in_inclusive(108_000, 1000), 9_818);
        assert_eq!(ceil.tax_in_inclusive(108_000, 1000), 9_819);
        // 端数が出ない値は、どの決まりでも同じ
        assert_eq!(half_up.tax_on_exclusive(100_000, 1000), 10_000);
        assert_eq!(ceil.tax_on_exclusive(100_000, 1000), 10_000);
    }

    #[test]
    fn 負の金額でも符号を保つ() {
        let m = MoneySettings::default();
        assert_eq!(m.tax_in_inclusive(-108_000, 1000), -9_818);
    }

    #[test]
    fn 税区分は空なら既定_未登録ならなし() {
        let m = MoneySettings::default();
        assert_eq!(m.class("").map(|c| c.name.as_str()), Some("課税売上10%"));
        assert_eq!(m.class("taxable_10").map(|c| c.rate_bp), Some(1000));
        assert!(m.class("taxable_8").is_none());
    }

    #[test]
    fn 設定は_json_で往復できる() {
        let m = MoneySettings::default();
        let json = serde_json::to_string(&m).unwrap();
        let back: MoneySettings = serde_json::from_str(&json).unwrap();
        assert_eq!(m, back);
        // 何も書かないときは既定
        let empty: MoneySettings = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, MoneySettings::default());
    }

    #[test]
    fn 税込と税抜は同じ設定から出す() {
        let mut m = MoneySettings {
            amount_basis: AmountBasis::Inclusive,
            ..Default::default()
        };
        // 税込 110,000 → 税抜 100,000 + 税 10,000
        assert_eq!(m.split_amount(110_000, 1000), (100_000, 10_000, 110_000));
        // 税抜 100,000 → 税 10,000、税込 110,000
        m.amount_basis = AmountBasis::Exclusive;
        assert_eq!(m.split_amount(100_000, 1000), (100_000, 10_000, 110_000));
        // 決まるまでは注意を出す
        assert!(m.amount_basis_note().contains("税抜"));
        m.amount_basis = AmountBasis::Inclusive;
        assert!(m.amount_basis_note().contains("税込"));
    }
}
