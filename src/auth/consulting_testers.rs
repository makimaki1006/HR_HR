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

fn is_quote(c: char) -> bool {
    "\"'`“”‘’".contains(c)
}

/// `名前@ドメイン` の形か。引用符が途中に残ったものも受け付けない。`*` や `@example.com` (ドメインだけ) は人を指さないので受け付けない。
fn is_address(s: &str) -> bool {
    match s.split_once('@') {
        Some((name, domain)) => {
            !name.is_empty()
                && !domain.contains('@')
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
                && !s.contains('*')
                && !s.contains(is_quote)
        }
        None => false,
    }
}

impl ConsultingTesters {
    /// 一覧の文字列を読む。区切りはカンマ (読点・セミコロンでもよい)。
    /// 形のおかしい項目は、直して使わずに項目ごと捨て、件数だけをログに出す (中身は出さない)。
    pub fn from_list(list: &str) -> Self {
        let (testers, ignored) = Self::parse(list);
        if ignored > 0 {
            tracing::warn!(
                ignored,
                "{ENV} にメールアドレスの形でない項目があり、使いませんでした"
            );
        }
        testers
    }

    /// 一覧と、捨てた項目の数。
    ///
    /// 項目の前後の空白と引用符だけは外す。途中に空白・改行がある項目は、分けた全部がアドレスのときだけ
    /// (改行で並べた一覧など) 使う。1 つでも違えば項目ごと捨てる: 名前の途中に空白が入った書き間違いを
    /// 分けて使うと、後ろ半分が別の人のアドレスになることがあるため。
    fn parse(list: &str) -> (Self, usize) {
        let mut people = BTreeSet::new();
        let mut ignored = 0;
        for item in list.split([',', ';', '、', '，', '；']) {
            let item = item.trim_matches(|c: char| c.is_whitespace() || is_quote(c));
            if item.is_empty() {
                continue;
            }
            if item.split_whitespace().all(is_address) {
                people.extend(item.split_whitespace().map(str::to_lowercase));
            } else {
                ignored += 1;
            }
        }
        (Self(people), ignored)
    }

    pub fn from_env() -> Self {
        Self::from_list(&std::env::var(ENV).unwrap_or_default())
    }

    /// 一覧にいる人か (ログインの方法は見ない。画面の認可には [`require`] を使う)
    pub(crate) fn contains(&self, email: &str) -> bool {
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
    async fn a_typo_inside_a_name_never_turns_into_someone_else() {
        for typo in [
            "some one@example.com",
            "some\u{3000}one@example.com",
            "some\none@example.com",
            "some'one@example.com",
            "some\"one@example.com",
            "some’one@example.com",
            "some 'one@example.com'",
            "one@example.com x",
            "two@example.com some one@example.com",
        ] {
            assert!(!passes(typo, ONE, GOOGLE).await, "{typo:?}");
            // 捨てるのはその項目だけで、件数に数える。ほかの項目は使う。
            let (testers, ignored) =
                ConsultingTesters::parse(&format!("{typo}, three@example.com"));
            assert_eq!(ignored, 1, "{typo:?}");
            assert_eq!(
                testers.0.into_iter().collect::<Vec<_>>(),
                ["three@example.com"]
            );
        }
        assert_eq!(ConsultingTesters::parse(" , 'one@example.com' ,").1, 0);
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
