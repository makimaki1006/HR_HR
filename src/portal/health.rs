//! 顧客の利用状況の点数 (ヘルススコア)。社内の管理画面だけに出し、顧客には見せない。
//!
//! 2026-12-10 ユーザー決定: 顧客がいつログインし何を操作したかを、カスタマーサクセスの考え方で社内が管理する。
//! 点数の付け方は仮 (合意前)。決まりは [`RULES`] と [`score`] の 1 か所にまとめ、変えるときはここだけを直す。
//!
//! 材料:
//! - ログイン: 社内用シートの「ログイン」の表 (セッションの開始時刻)。保存先に全件ある
//! - 応募者の一覧を開いた回数: 社内用シートの「利用の記録」の表 (アカウント・日ごと。同じ人・同じシートは 30 分に 1 回まで数える)。
//!   再起動しても残る
use std::collections::{BTreeSet, HashMap};

use chrono::{DateTime, Duration, FixedOffset, NaiveDate, Utc};
use serde::Serialize;
use ts_rs::TS;

use super::store::{Account, AccountStatus, Customer, CustomerStage, Session, UsageDay};

/// 点数の決まり (仮)。
pub struct Rules {
    /// 数える期間 (日)
    pub window_days: i64,
    /// ログインした日数の満点の日数 (この日数で満点。週 2 回ほど)
    pub full_login_days: u32,
    pub weight_frequency: u32,
    pub weight_recency: u32,
    pub weight_spread: u32,
    pub weight_usage: u32,
    /// 最後のログインからの日数と点の割合 (上から順に当てはめる)
    pub recency_steps: [(i64, u32); 3],
    pub good_min: u32,
    pub watch_min: u32,
}

pub const RULES: Rules = Rules {
    window_days: 30,
    full_login_days: 8,
    weight_frequency: 40,
    weight_recency: 30,
    weight_spread: 20,
    weight_usage: 10,
    recency_steps: [(3, 100), (7, 66), (14, 33)],
    good_min: 70,
    watch_min: 40,
};

#[derive(Serialize, TS, Debug, Clone, PartialEq)]
pub struct PortalCustomerHealth {
    pub customer_id: String,
    pub name: String,
    /// `sheet_only` / `both` / `portal_only`
    pub stage: String,
    pub disabled: bool,
    /// `good` (良い) / `watch` (注意) / `risk` (危ない) / `not_started` (まだ使っていない) / `sheet_only` (画面に移っていない)
    pub band: String,
    /// 0〜100。`not_started`・`sheet_only` は null
    pub score: Option<u32>,
    /// 使える (パスワードを決めた・止めていない) アカウントの数
    pub active_accounts: u32,
    /// 招待したがパスワードをまだ決めていないアカウントの数
    pub invited_accounts: u32,
    pub last_login_at: Option<String>,
    pub days_since_login: Option<i64>,
    /// 期間内にログインした日数 (日本時間の日付で、顧客の誰か 1 人でも)
    pub login_days: u32,
    pub logins: u32,
    /// 期間内にログインした人数
    pub active_users: u32,
    /// 期間内に応募者の一覧を開いた回数 (同じ人・同じシートは 30 分に 1 回まで)
    pub views: u32,
    /// 点が下がった理由 (平易な文)
    pub reasons: Vec<String>,
}

#[derive(Serialize, TS)]
pub struct PortalHealthList {
    pub window_days: u32,
    pub as_of: String,
    pub customers: Vec<PortalCustomerHealth>,
}

fn jst_day(t: DateTime<Utc>) -> NaiveDate {
    let jst = FixedOffset::east_opt(9 * 3600).expect("JST");
    t.with_timezone(&jst).date_naive()
}

/// 顧客ごとの点数。並びは点数の低い順 (危ない顧客が上)、まだ使っていない顧客・シートだけの顧客は後ろ。
pub fn compute(
    customers: &[Customer],
    accounts: &[Account],
    sessions: &[Session],
    usage: &[UsageDay],
    now: DateTime<Utc>,
) -> Vec<PortalCustomerHealth> {
    let since = now - Duration::days(RULES.window_days);
    let owner: HashMap<&str, &Account> = accounts.iter().map(|a| (a.id.as_str(), a)).collect();
    let mut out: Vec<_> = customers
        .iter()
        .map(|c| {
            let mine: Vec<&Account> = accounts.iter().filter(|a| a.customer_id == c.id).collect();
            let active = mine
                .iter()
                .filter(|a| a.status == AccountStatus::Active && a.password_hash.is_some())
                .count() as u32;
            let invited = mine
                .iter()
                .filter(|a| a.status == AccountStatus::Invited)
                .count() as u32;
            let mut days = BTreeSet::new();
            let mut users = BTreeSet::new();
            let mut logins = 0u32;
            for s in sessions {
                let Some(a) = owner.get(s.account_id.as_str()) else {
                    continue;
                };
                if a.customer_id != c.id || s.created_at < since || s.created_at > now {
                    continue;
                }
                logins += 1;
                days.insert(jst_day(s.created_at));
                users.insert(a.id.as_str());
            }
            let since_day = jst_day(since).format("%Y-%m-%d").to_string();
            let views = usage
                .iter()
                .filter(|u| {
                    u.day >= since_day
                        && owner
                            .get(u.account_id.as_str())
                            .is_some_and(|a| a.customer_id == c.id)
                })
                .map(|u| u.views)
                .sum::<u32>();
            let last = mine
                .iter()
                .filter_map(|a| a.last_login_at)
                .chain(
                    sessions
                        .iter()
                        .filter(|s| {
                            owner
                                .get(s.account_id.as_str())
                                .is_some_and(|a| a.customer_id == c.id)
                        })
                        .map(|s| s.created_at),
                )
                .max();
            let input = Input {
                stage: c.stage,
                disabled: c.disabled,
                active_accounts: active,
                invited_accounts: invited,
                days_since_login: last.map(|t| (jst_day(now) - jst_day(t)).num_days()),
                login_days: days.len() as u32,
                active_users: users.len() as u32,
                views,
            };
            let (band, score, reasons) = score(&input);
            PortalCustomerHealth {
                customer_id: c.id.clone(),
                name: c.name.clone(),
                stage: c.stage.as_str().into(),
                disabled: c.disabled,
                band: band.into(),
                score,
                active_accounts: active,
                invited_accounts: invited,
                last_login_at: last.map(|t| t.to_rfc3339()),
                days_since_login: input.days_since_login,
                login_days: input.login_days,
                logins,
                active_users: input.active_users,
                views,
                reasons,
            }
        })
        .collect();
    out.sort_by_key(|h| (band_order(&h.band), h.score.unwrap_or(0), h.name.clone()));
    out
}

fn band_order(b: &str) -> u8 {
    match b {
        "risk" => 0,
        "watch" => 1,
        "good" => 2,
        "not_started" => 3,
        _ => 4,
    }
}

/// 点数に使う値 (集計済み)。
#[derive(Debug, Clone)]
pub struct Input {
    pub stage: CustomerStage,
    pub disabled: bool,
    pub active_accounts: u32,
    pub invited_accounts: u32,
    pub days_since_login: Option<i64>,
    pub login_days: u32,
    pub active_users: u32,
    pub views: u32,
}

/// 区分・点数・理由。
pub fn score(i: &Input) -> (&'static str, Option<u32>, Vec<String>) {
    let r = &RULES;
    if i.disabled || i.stage == CustomerStage::SheetOnly {
        return (
            "sheet_only",
            None,
            vec!["まだ画面に移っていません（シートだけ）".into()],
        );
    }
    if i.active_accounts == 0 || i.days_since_login.is_none() {
        let mut why = Vec::new();
        if i.active_accounts == 0 {
            why.push(if i.invited_accounts > 0 {
                format!(
                    "招待した {} 人がまだパスワードを決めていません",
                    i.invited_accounts
                )
            } else {
                "使えるアカウントがありません".into()
            });
        } else {
            why.push("まだ一度もログインしていません".into());
        }
        return ("not_started", None, why);
    }
    let mut reasons = Vec::new();
    let freq = i.login_days.min(r.full_login_days) * r.weight_frequency / r.full_login_days;
    if i.login_days < r.full_login_days {
        reasons.push(format!(
            "{} 日のうちログインした日は {} 日",
            r.window_days, i.login_days
        ));
    }
    let since = i.days_since_login.unwrap_or(i64::MAX);
    let pct = r
        .recency_steps
        .iter()
        .find(|(d, _)| since <= *d)
        .map(|(_, p)| *p)
        .unwrap_or(0);
    let recency = r.weight_recency * pct / 100;
    if pct < 100 {
        reasons.push(format!("最後のログインは {since} 日前"));
    }
    let spread = (r.weight_spread * i.active_users.min(i.active_accounts))
        .checked_div(i.active_accounts)
        .unwrap_or(0);
    if i.active_users < i.active_accounts {
        reasons.push(format!(
            "アカウント {} 人のうち、期間内にログインしたのは {} 人",
            i.active_accounts, i.active_users
        ));
    }
    let usage = if i.views > 0 { r.weight_usage } else { 0 };
    if i.views == 0 {
        reasons.push("期間内に応募者の一覧を開いた記録がありません".into());
    }
    if i.invited_accounts > 0 {
        reasons.push(format!(
            "招待した {} 人がまだパスワードを決めていません",
            i.invited_accounts
        ));
    }
    let total = freq + recency + spread + usage;
    let band = if total >= r.good_min {
        "good"
    } else if total >= r.watch_min {
        "watch"
    } else {
        "risk"
    };
    (band, Some(total), reasons)
}
