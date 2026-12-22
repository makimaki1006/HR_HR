//! コンサル側の自動化を、決めたテスターにだけ見せる仕組み。
//!
//! - 誰か: 環境変数 `CONSULTING_TESTER_EMAILS` のメールアドレス (完全一致、大文字小文字は区別しない)。
//!   未設定・空・正しいアドレスが 1 つも無いときは**誰にも見せない**。管理者も、一覧に無ければ見えない。
//! - サーバー: 各機能の今の認可を通したあとに [`require`] を 1 行足す。認可の代わりにはならない
//!   (会社ドメイン・無効化の確認はしない)。
//! - 画面: `/api/nav` の `consulting_tester`。React は `useConsultingTester()` で読む。
use std::collections::BTreeSet;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use tower_sessions::Session;

use super::{LOGIN_METHOD_GOOGLE_OIDC, SESSION_LOGIN_METHOD_KEY, SESSION_USER_KEY};
use crate::AppState;

pub const ENV: &str = "CONSULTING_TESTER_EMAILS";

/// テスターの一覧。既定は空 (誰もテスターでない)。
#[derive(Clone, Default)]
pub struct ConsultingTesters(BTreeSet<String>);

/// アドレスをログに出さない。
impl std::fmt::Debug for ConsultingTesters {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ConsultingTesters({}人)", self.0.len())
    }
}

/// `名前@ドメイン` の形か。`*` や `@example.com` (ドメインだけ) は人を指さないので受け付けない。
fn is_address(s: &str) -> bool {
    match s.split_once('@') {
        Some((name, domain)) => {
            !name.is_empty()
                && !domain.contains('@')
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
                && !s.contains('*')
        }
        None => false,
    }
}

impl ConsultingTesters {
    /// 一覧の文字列を読む。区切りはカンマのほか、読点・セミコロン・空白・改行・引用符でもよい。
    /// アドレスの形でないものは捨てる (捨てて狭くなることはあっても、広がることはない)。
    pub fn from_list(list: &str) -> Self {
        let separator = |c: char| c.is_whitespace() || ",;、，；\"'".contains(c);
        let (good, bad): (Vec<String>, Vec<String>) = list
            .split(separator)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase)
            .partition(|s| is_address(s));
        if !bad.is_empty() {
            tracing::warn!(
                ignored = bad.len(),
                "{ENV} にメールアドレスの形でないものがあり、使いませんでした"
            );
        }
        Self(good.into_iter().collect())
    }

    pub fn from_env() -> Self {
        Self::from_list(&std::env::var(ENV).unwrap_or_default())
    }

    fn contains(&self, email: &str) -> bool {
        self.0.contains(&email.trim().to_lowercase())
    }
}

/// テスターでない。403 で返す。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotTester;

impl NotTester {
    pub const STATUS: StatusCode = StatusCode::FORBIDDEN;
    pub const CODE: &'static str = "consulting_tester_only";
    pub const MESSAGE: &'static str = "この機能は、いまは決まったテスターだけが使えます";
}

impl IntoResponse for NotTester {
    fn into_response(self) -> Response {
        (
            Self::STATUS,
            [(axum::http::header::CACHE_CONTROL, "no-store")],
            Json(serde_json::json!({
                "status": "error", "code": Self::CODE, "message": Self::MESSAGE
            })),
        )
            .into_response()
    }
}

/// Google ログインしたテスターだけを通す。**今ある認可を通したあとに呼ぶ**。
/// ログイン情報を読めないときも断る。
pub async fn require(session: &Session, state: &AppState) -> Result<(), NotTester> {
    let read = |key: &'static str| async move {
        session
            .get::<String>(key)
            .await
            .ok()
            .flatten()
            .unwrap_or_default()
    };
    let google = read(SESSION_LOGIN_METHOD_KEY).await == LOGIN_METHOD_GOOGLE_OIDC;
    if google
        && state
            .config
            .consulting_testers
            .contains(&read(SESSION_USER_KEY).await)
    {
        Ok(())
    } else {
        Err(NotTester)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::LOGIN_METHOD_PASSWORD_INTERNAL;
    use std::sync::Arc;

    async fn passes(list: &str, email: Option<&str>, method: Option<&str>) -> bool {
        let mut state = crate::handlers::admin::contract_tests::test_state(None);
        Arc::get_mut(&mut state).unwrap().config.consulting_testers =
            ConsultingTesters::from_list(list);
        let s = Session::new(None, Arc::new(tower_sessions::MemoryStore::default()), None);
        if let Some(e) = email {
            s.insert(SESSION_USER_KEY, e).await.unwrap();
        }
        if let Some(m) = method {
            s.insert(SESSION_LOGIN_METHOD_KEY, m).await.unwrap();
        }
        let direct = require(&s, &state).await.is_ok();
        // 画面に渡す値も同じ判定になる。
        let nav = crate::handlers::nav::api_nav(axum::extract::State(state), s).await;
        assert_eq!(nav.0.consulting_tester, direct);
        direct
    }
    const GOOGLE: Option<&str> = Some(LOGIN_METHOD_GOOGLE_OIDC);
    const ONE: Option<&str> = Some("one@example.com");

    #[tokio::test]
    async fn empty_or_broken_lists_open_to_nobody() {
        for list in [
            "",
            " ",
            ",",
            " , ;\n",
            "*",
            "*@example.com",
            "@example.com",
            "example.com",
            "all",
            "true",
            "1",
            "one",
            "one@",
            "one @example.com",
            "one@@example.com",
            "\"\"",
        ] {
            assert!(!passes(list, ONE, GOOGLE).await, "{list:?}");
            assert!(!passes(list, None, GOOGLE).await, "{list:?}");
            assert!(!passes(list, Some(""), GOOGLE).await, "{list:?}");
        }
    }

    #[tokio::test]
    async fn spelling_differences_still_match_only_the_listed_people() {
        for list in [
            "one@example.com,two@example.com",
            " One@Example.com , TWO@example.com, ",
            "two@example.com;one@example.com",
            "two@example.com、one@example.com",
            "two@example.com\none@example.com\n",
            "\"one@example.com, two@example.com\"",
            "*,one@example.com,@example.com",
        ] {
            assert!(passes(list, ONE, GOOGLE).await, "{list:?}");
            assert!(passes(list, Some("ONE@example.com"), GOOGLE).await);
            for other in [
                "three@example.com",
                "xone@example.com",
                "one@example.com.test",
            ] {
                assert!(!passes(list, Some(other), GOOGLE).await, "{list:?} {other}");
            }
        }
    }

    #[tokio::test]
    async fn only_google_logins_count() {
        let password = Some(LOGIN_METHOD_PASSWORD_INTERNAL);
        assert!(!passes("one@example.com", ONE, password).await);
        assert!(!passes("one@example.com", ONE, None).await);
    }

    #[test]
    fn debug_output_has_no_address() {
        let t = ConsultingTesters::from_list("one@example.com");
        assert_eq!(format!("{t:?}"), "ConsultingTesters(1人)");
    }
}
