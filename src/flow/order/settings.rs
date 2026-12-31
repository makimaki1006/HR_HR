//! 組 4 の設定 (管理者が画面で変える)。形はそれぞれの部品の設定の JSON と同じで、書いていない項目は既定になる。

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use super::accounting_file::AccountingSettings;
use super::billing::BillingSettings;
use super::first_check::FirstCheckConfig;
use super::payments::MatchSettings;
use super::read_form::FormLabels;
use super::MoneySettings;
use crate::flow::drafts::settings::SettingSpec;
use crate::flow::drafts::DraftCtx;

fn value<T: Default + Serialize>() -> Value {
    serde_json::to_value(T::default()).unwrap_or_default()
}
fn check<T: DeserializeOwned>(v: &Value) -> Result<(), String> {
    serde_json::from_value::<T>(v.clone())
        .map(|_| ())
        .map_err(|e| format!("設定の形が違います: {e}"))
}

/// 税・端数・金額の意味。**請求書と会計ソフトのファイルの両方がこれを使う**
pub static MONEY: SettingSpec = SettingSpec {
    key: "order.money",
    label: "請求書と会計ソフトの金額（税込か税抜か・税率・端数）",
    default: value::<MoneySettings>,
    check: check::<MoneySettings>,
};
pub static ACCOUNTING: SettingSpec = SettingSpec {
    key: "order.accounting",
    label:
        "会計ソフトのファイル（列の形・勘定科目・文字コード。金額の決まりは order.money を使う）",
    default: value::<AccountingSettings>,
    check: check::<AccountingSettings>,
};
pub static BILLING: SettingSpec = SettingSpec {
    key: "order.billing",
    label: "請求書と催促の文面（発行元・期日。金額の決まりは order.money を使う）",
    default: value::<BillingSettings>,
    check: check::<BillingSettings>,
};
pub static MATCH: SettingSpec = SettingSpec {
    key: "order.match",
    label: "入金の照らし方",
    default: value::<MatchSettings>,
    check: check::<MatchSettings>,
};
pub static FORM: SettingSpec = SettingSpec {
    key: "order.form",
    label: "申込書の見出し",
    default: value::<FormLabels>,
    check: check::<FormLabels>,
};
pub static FIRST_CHECK: SettingSpec = SettingSpec {
    key: "order.first_check",
    label: "1 次チェックの照合（プランの表記の対応。税率は order.money を使う）",
    default: value::<FirstCheckConfig>,
    check: check::<FirstCheckConfig>,
};

/// 設定の今の値 (形が合わなければ既定)
pub fn read<T: DeserializeOwned + Default>(ctx: &DraftCtx, spec: &SettingSpec) -> T {
    serde_json::from_value(ctx.setting(spec)).unwrap_or_default()
}

/// 会計ソフトのファイルの設定。金額の決まりは [`MONEY`] で上書きする (請求書と食い違わないように)
pub fn accounting(ctx: &DraftCtx) -> AccountingSettings {
    AccountingSettings {
        money: read(ctx, &MONEY),
        ..read(ctx, &ACCOUNTING)
    }
}

/// 請求書と催促の設定。金額の決まりは [`MONEY`] で上書きする
pub fn billing(ctx: &DraftCtx) -> BillingSettings {
    BillingSettings {
        money: read(ctx, &MONEY),
        ..read(ctx, &BILLING)
    }
}

/// 今の請求の設定 (下書きの外から使う)。読めなければ既定
pub async fn billing_now(audit: Option<&crate::audit::AuditDb>) -> BillingSettings {
    let stored = match audit {
        Some(a) => (crate::flow::drafts::settings::load(a).await).unwrap_or_default(),
        None => Default::default(),
    };
    let now =
        |spec: &SettingSpec| crate::flow::drafts::settings::effective(spec, stored.get(spec.key));
    BillingSettings {
        money: serde_json::from_value(now(&MONEY)).unwrap_or_default(),
        ..serde_json::from_value(now(&BILLING)).unwrap_or_default()
    }
}

/// 1 次チェックの設定。税率は [`MONEY`] の既定の税区分に合わせる (請求書・会計ソフトと食い違わないように)
pub fn first_check(ctx: &DraftCtx) -> FirstCheckConfig {
    with_rate(read(ctx, &FIRST_CHECK), &read(ctx, &MONEY))
}

fn with_rate(mut cfg: FirstCheckConfig, money: &MoneySettings) -> FirstCheckConfig {
    if let Some(c) = money.class("") {
        cfg.tax_rate = f64::from(c.rate_bp) / 10_000.0;
    }
    cfg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 既定は形の検査を通り_税率は1か所で決まる() {
        for s in [&MONEY, &ACCOUNTING, &BILLING, &MATCH, &FORM, &FIRST_CHECK] {
            assert_eq!((s.check)(&(s.default)()), Ok(()), "{}", s.key);
        }
        assert!((MONEY.check)(&serde_json::json!({"rounding": "とても"})).is_err());
        let mut money = MoneySettings::default();
        money.tax_classes.get_mut("taxable_10").unwrap().rate_bp = 800;
        let cfg = with_rate(FirstCheckConfig::default(), &money);
        assert!((cfg.tax_rate - 0.08).abs() < 1e-9);
    }
}
