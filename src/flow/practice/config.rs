//! 練習の枠の環境変数。未設定・空・不正はすべて「通さない」。値はリポジトリに書かない。

use std::collections::BTreeSet;

use crate::auth::flow_writers::is_address;

pub const ON: &str = "FLOW_PRACTICE";
pub const ADDRESSES: &str = "FLOW_PRACTICE_ADDRESSES";
pub const HOSTS: &str = "FLOW_PRACTICE_HOSTS";
pub const OWNERS: &str = "FLOW_PRACTICE_OWNERS";
/// HRハッカーの練習の店舗の番号 (CSV の「店舗id」)。空なら CSV を作らない
pub const HRHACKER_STORE: &str = "FLOW_PRACTICE_HRHACKER_STORE";
/// 練習の画面を開ける人 (朝の知らせのオーナーと同じ)
pub const BOSS: &str = "NOTICE_DM_OWNER_EMAIL";

#[derive(Clone, Default)]
pub struct PracticeEnv {
    /// 全体のスイッチ
    pub on: bool,
    /// 届いてよいアドレス (顧客役・応募者役)。空か、1 つでも書き方が誤っていれば None。
    /// 本人のアドレスと取り違えないよう、`+` の付いた別名だけ
    pub addresses: Option<BTreeSet<String>>,
    /// 会議の持ち主・メールの送り主になってよいアドレス。空か、1 つでも書き方が誤っていれば None
    pub hosts: Option<BTreeSet<String>>,
    /// 替えてよい担当 (HubSpot の担当者の番号)。空か、1 つでも数字でなければ None
    pub owners: Option<BTreeSet<String>>,
    pub boss: Option<String>,
    /// HRハッカーの練習の店舗の番号。空か形が違えば None (CSV を作らない)
    pub hrhacker_store: Option<String>,
}

/// アドレスを表示・ログに出さない
impl std::fmt::Debug for PracticeEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PracticeEnv(on: {})", self.on)
    }
}

/// カンマ区切りの一覧。空か、1 つでも `ok` でなければ None
fn list(value: Option<&str>, ok: fn(&str) -> bool) -> Option<BTreeSet<String>> {
    let items: Vec<&str> = value?
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    (!items.is_empty() && items.iter().all(|s| ok(s)))
        .then(|| items.into_iter().map(String::from).collect())
}

/// `+` の付いた別名
fn is_alias(s: &str) -> bool {
    is_address(s) && s.split('@').next().is_some_and(|name| name.contains('+'))
}

impl PracticeEnv {
    pub fn from_env() -> Self {
        let get = |k: &str| std::env::var(k).ok();
        Self::from_values(
            get(ON).as_deref(),
            get(ADDRESSES).as_deref(),
            get(HOSTS).as_deref(),
            get(OWNERS).as_deref(),
            get(BOSS).as_deref(),
        )
        .with_hrhacker_store(get(HRHACKER_STORE).as_deref())
    }

    /// HRハッカーの練習の店舗。空・形が違えば None
    pub fn with_hrhacker_store(mut self, store: Option<&str>) -> Self {
        self.hrhacker_store = store
            .map(str::trim)
            .filter(|s| super::hrhacker::valid_store(s))
            .map(Into::into);
        self
    }

    pub fn from_values(
        on: Option<&str>,
        addresses: Option<&str>,
        hosts: Option<&str>,
        owners: Option<&str>,
        boss: Option<&str>,
    ) -> Self {
        Self {
            on: on.is_some_and(|v| v.trim() == "1"),
            addresses: list(addresses, is_alias),
            hosts: list(hosts, is_address),
            owners: list(owners, |s| s.bytes().all(|b| b.is_ascii_digit())),
            boss: boss
                .map(str::trim)
                .filter(|s| is_address(s))
                .map(Into::into),
            hrhacker_store: None,
        }
    }

    pub fn is_boss(&self, email: &str) -> bool {
        (self.boss.as_deref()).is_some_and(|b| b.eq_ignore_ascii_case(email.trim()))
    }

    /// 画面に出す、足りない設定
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.on {
            out.push(format!(
                "全体のスイッチ（{ON}）が切れています。何も動きません"
            ));
        }
        if self.addresses.is_none() {
            out.push(format!(
                "送ってよいアドレス（{ADDRESSES}。+ の付いた別名だけ）が空か、書き方が違います。何も動きません"
            ));
        }
        if self.hosts.is_none() {
            out.push(format!(
                "会議の持ち主と送り主（{HOSTS}）が空か、書き方が違います。何も動きません"
            ));
        }
        if self.owners.is_none() {
            out.push(format!(
                "替えてよい担当（{OWNERS}。HubSpot の担当者の番号）が空か、書き方が違います。何も動きません"
            ));
        }
        out
    }
}
