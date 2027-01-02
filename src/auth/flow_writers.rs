//! 「やること」のボタン (HubSpot への書き込み・Zoom の会議) と、週 1 の見直しの保存を押せる人の一覧。
//!
//! - 誰か: 環境変数 `FLOW_WRITE_ALLOWED_EMAILS` (カンマ区切り、完全一致、大文字小文字は区別しない)。
//! - **今ある権限 (担当・管理者・テスター) に加えて絞る**。管理者も、一覧に無ければ押せない。
//! - 空・未設定なら誰も押せない。**1 つでも書き方が誤っていれば、一覧ごと使わず、誰も押せない**
//!   (`CONSULTING_TESTER_EMAILS` は誤った項目だけを捨てるが、こちらは書き込みなので閉じる側に倒す)。
//! - CRM の画面・案件管理の保存には効かない。
use std::collections::BTreeSet;

pub const ENV: &str = "FLOW_WRITE_ALLOWED_EMAILS";

#[derive(Clone, Default)]
pub struct FlowWriters(BTreeSet<String>);

/// アドレスをログに出さない。
impl std::fmt::Debug for FlowWriters {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FlowWriters({}人)", self.0.len())
    }
}

/// `名前@ドメイン` の形か。カンマのほかの区切り・引用符・かっこ・空白・全角の文字が残ったものは誤りとする。
pub(crate) fn is_address(s: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || "._%+-".contains(c);
    s.split_once('@').is_some_and(|(name, domain)| {
        !name.is_empty()
            && name.chars().all(plain)
            && domain.contains('.')
            && domain
                .split('.')
                .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
    })
}

impl FlowWriters {
    pub fn from_list(list: &str) -> Self {
        let (people, wrong) = Self::parse(list);
        if wrong > 0 {
            tracing::warn!(
                wrong,
                "{ENV} に書き方の誤った項目があるため、一覧を使いません (誰も押せません)"
            );
            return Self::default();
        }
        people
    }

    /// 一覧と、書き方の誤った項目の数。余分なカンマ (空の項目) は誤りに数えない
    fn parse(list: &str) -> (Self, usize) {
        let (ok, wrong): (Vec<&str>, Vec<&str>) = list
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .partition(|s| is_address(s));
        (
            Self(ok.into_iter().map(str::to_ascii_lowercase).collect()),
            wrong.len(),
        )
    }

    pub fn from_env() -> Self {
        // 文字として読めない値も、空と同じく誰も押せない
        Self::from_list(&std::env::var(ENV).unwrap_or_default())
    }

    pub(crate) fn contains(&self, email: &str) -> bool {
        self.0.contains(&email.trim().to_ascii_lowercase())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 空の一覧は誰も通さない() {
        for list in ["", " ", ",", " , \n"] {
            for who in ["one@example.com", ""] {
                assert!(!FlowWriters::from_list(list).contains(who), "{list:?}");
            }
        }
    }

    #[test]
    fn 一覧の人だけを大文字小文字を区別せずに通す() {
        for list in [
            "one@example.com",
            " One@Example.com , two@example.com, ",
            "two@example.com,\none@example.com\n",
        ] {
            let w = FlowWriters::from_list(list);
            assert!(w.contains("one@example.com") && w.contains("ONE@example.com"));
            for other in [
                "three@example.com",
                "xone@example.com",
                "one@example.com.test",
                "one",
                "",
            ] {
                assert!(!w.contains(other), "{list:?} {other}");
            }
        }
    }

    #[test]
    fn 一つでも書き方が誤っていれば全員を断り_件数だけを数える() {
        for wrong in [
            "*",
            "all",
            "one",
            "one@",
            "@example.com",
            "*@example.com",
            "one@@example.com",
            "one@example",
            "one@example..com",
            "one@example.com two@example.com",
            "one@example.com;two",
            "one@example.com;two@example.com",
            "one@example.com、two@example.com",
            "one@example.com，two@example.com",
            "\"one@example.com\"",
            "One <one@example.com>",
            "ｏne@example.com",
        ] {
            let list = format!("ok@example.com,{wrong}");
            assert_eq!(FlowWriters::parse(&list).1, 1, "{wrong:?}");
            let w = FlowWriters::from_list(&list);
            assert!(!w.contains("ok@example.com"), "{wrong:?}");
            assert!(!w.contains("one@example.com"), "{wrong:?}");
        }
    }

    #[test]
    fn 表示にアドレスを出さない() {
        let w = FlowWriters::from_list("one@example.com");
        assert_eq!(format!("{w:?}"), "FlowWriters(1人)");
    }
}
