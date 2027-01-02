//! ナビ定義 (旧シェル `templates/dashboard_inline.html` と React シェルの共通の元、2026-09-30)
//!
//! - `NAV_DEFS` が唯一の定義。旧シェルは `render_menu()` の HTML を `{{NAV_MENU}}` に差し込み、
//!   React シェル (`AppShell`) は `GET /api/nav` (`NavResponse`) を読む。どちらも使わない画面には
//!   `static/js/site_menu.js` が `GET /api/nav/menu` の HTML を差し込む。
//! - 上の段は 6 つまで。画面を足すときは `NAV_GROUPS` のどれかに入れる。
//! - 非表示の画面は削除せず `hidden` で隠す (ユーザー決定 2026-09-29、計画書 §6-3)。
//!   `hidden` の項目は `/api/nav` の `items` には入る (React は hidden=false だけ描く) が、
//!   旧シェルの HTML には出ない。ルートは残っているので URL 直アクセスは従来どおり動く。
//!   **`hidden: None` に戻せば旧新両方のナビに再表示される** (`tests::hidden切替は旧新両方に効く`)。
//! - React 画面に置き換わった画面は `kind: NavKind::App` + `target: "/app/xxx"` に変えるだけで、
//!   旧シェルは `<a href="/app/xxx">`、React は `href: "/app/xxx"` になる。
//! - `KEYWORDS_TAB` / `JOBGEN_TAB` の環境変数による出し分けは `requires` で表す。
//!   条件を満たさない項目は `items` から除外する (hidden とは別物)。
//! - 応答型は ts-rs で `frontend/src/generated/` に書き出す (`app_api::tests::export_ts_bindings`)。
//!   React 側は先にこの形で実装済みなので **フィールドの変更・削除はしない** (追加のみ可)。

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::response::Html;
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use tower_sessions::Session;
use ts_rs::TS;

use super::helpers::escape_html;
use crate::auth::SESSION_USER_KEY;
use crate::AppState;

/// ナビ項目の種類。`legacy_tab` は旧シェルの HTMX タブ (`/tab/*` partial)、
/// `page` は独立ページ (`/sales-kpi` 等)、`app` は React 画面 (`/app/*`)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum NavKind {
    LegacyTab,
    Page,
    App,
}

/// `/api/nav` の 1 項目。React 側 `frontend/src/shell/types.ts` の `NavItem` と同じ形。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
pub struct NavItem {
    pub id: String,
    pub label: String,
    pub title: Option<String>,
    pub kind: NavKind,
    /// `legacy_tab` は旧シェルの `?tab=` 復元形 (`/?tab=/tab/xxx`)、`page` / `app` はそのままの URL。
    pub href: String,
    /// サブナビのグループ id (`groups[].id`)。トップ行の項目は `None`。
    pub group: Option<String>,
    /// 非表示 (ナビに出さない。URL 直アクセスは可)。
    pub hidden: bool,
    /// 隠した理由 (hidden=true のときだけ)。
    pub hidden_reason: Option<String>,
    /// 隠した日付 `YYYY-MM-DD` (hidden=true のときだけ)。
    pub hidden_since: Option<String>,
}

/// サブナビのグループ (「調べる」)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
pub struct NavGroup {
    pub id: String,
    pub label: String,
}

/// `GET /api/nav` の応答。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
pub struct NavResponse {
    pub user_email: String,
    pub is_admin: bool,
    /// コンサル側の自動化を見せてよいテスターか (`auth::consulting_testers`)。
    pub consulting_tester: bool,
    /// ヘッダー右側: 管理 (admin のみ) / 設定 / ログアウト。
    pub header_links: Vec<NavItem>,
    /// 旧ナビの表示順。hidden の項目も含む (React は hidden=false だけ描く)。
    pub items: Vec<NavItem>,
    pub groups: Vec<NavGroup>,
}

/// 環境変数で出し分ける機能。条件を満たさない項目は `items` に入らない。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feature {
    /// Google Ads 資格情報がそろっている (`media_engine::handlers::media_engine_enabled`)。
    KeywordTools,
    /// `GEMINI_API_KEY` がある (`media_engine::config::gemini_api_key`)。
    JobgenTools,
    /// CRM (`/app/crm`)。`/api/crm/*` を使える人に出す (`crm_visible`)。
    Crm,
    /// 質問に答える画面 (`/app/ask`)。決めたテスターだけ (`auth::consulting_testers`)。
    Ask,
    /// やることの画面 (`/app/flow`) と、そこから進む画面 (MTG の前に・急に減った案件)。テスターか管理者 (`flow_visible`)。
    Flow,
    /// リストの受け取りと配る案の画面 (`/app/list-intake`、5-6)。管理者だけ。
    ListIntake,
}

/// 環境変数の判定結果。ハンドラは `from_env()`、テストは任意の値を渡す。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NavFeatures {
    pub keyword_tools: bool,
    pub jobgen_tools: bool,
    /// CRM を出すか。環境変数ではなく利用者の認可で決まる (`crm_visible`)。`from_env()` では false で、`api_nav` が入れる。
    pub crm: bool,
    /// 質問に答える画面を出すか。利用者で決まるので `from_env()` では false。
    pub ask: bool,
    /// やることの画面を出すか。利用者で決まるので `from_env()` では false (`flow_visible`)。
    pub flow: bool,
    /// リストの受け取りの画面を出すか。利用者で決まるので `from_env()` では false (管理者だけ)。
    pub list_intake: bool,
}

impl NavFeatures {
    /// 旧 `dashboard_page` の `{{KEYWORDS_TAB}}` / `{{JOBGEN_TAB}}` と同じ判定。
    pub fn from_env() -> Self {
        Self {
            keyword_tools: crate::media_engine::handlers::media_engine_enabled(),
            jobgen_tools: !crate::media_engine::config::gemini_api_key().is_empty(),
            crm: false,
            ask: false,
            flow: false,
            list_intake: false,
        }
    }

    fn has(&self, f: Feature) -> bool {
        match f {
            Feature::KeywordTools => self.keyword_tools,
            Feature::JobgenTools => self.jobgen_tools,
            Feature::Crm => self.crm,
            Feature::Ask => self.ask,
            Feature::Flow => self.flow,
            Feature::ListIntake => self.list_intake,
        }
    }
}

/// やることの画面 (`/app/flow`) をナビに出す条件 (1 箇所)。テスターか管理者。
/// データ (`/api/flow/tasks`) は 1-1 が同じ条件 (テスターと管理者) で返す。
pub fn flow_visible(is_tester: bool, is_admin: bool) -> bool {
    is_tester || is_admin
}

/// リストの受け取りの画面 (`/app/list-intake`) をナビに出す条件 (1 箇所)。管理者だけ。
/// データ (`/api/admin/flow/list-intake`) は `require_admin_mw` が同じ条件で返す。
pub fn list_intake_visible(is_admin: bool) -> bool {
    is_admin
}

/// CRM をナビに出す条件 (1 箇所)。`may_open` は `/api/crm/*` の認可と同じ規則
/// (`crm::rbac::session_may_open_crm`: Google ログイン・会社ドメイン・無効化されていない・
/// `CRM_METADATA_ALLOWED_EMAILS` の絞り込み)。役割 (管理者か) は問わない。
/// さらに `/app/crm` が `KNOWN_SCREENS` に登録されるまでは出さない (未登録のうちは 404 のリンクになるため)。
pub fn crm_visible(may_open: bool) -> bool {
    may_open && crm_screen_registered()
}

/// `/app/crm` が React 画面として公開済みか (`spa_shell::KNOWN_SCREENS`)。
pub fn crm_screen_registered() -> bool {
    super::spa_shell::KNOWN_SCREENS.contains(&"crm")
}

/// 隠した理由と日付。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hidden {
    pub reason: &'static str,
    /// 隠した日付。記録が無いものは推測で埋めず `None`。
    pub since: Option<&'static str>,
}

/// ナビ定義の 1 行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NavDef {
    pub id: &'static str,
    pub label: &'static str,
    pub title: Option<&'static str>,
    pub kind: NavKind,
    /// `LegacyTab` は partial のパス (`/tab/xxx`、旧シェルの `hx-get`)。`Page` / `App` は URL そのもの。
    pub target: &'static str,
    pub group: Option<&'static str>,
    pub requires: Option<Feature>,
    pub hidden: Option<Hidden>,
}

/// 上のメニューのまとまり (2027-01-02、オーナー依頼「メニューが多すぎるからまとめる」)。
/// 社員の仕事の順に並べる。分け方を変えるときは `NAV_DEFS` の `group` と並びだけを直す。
pub const SALES_GROUP: &str = "sales";
pub const CONSULTING_GROUP: &str = "consulting-work";
pub const JOBS_GROUP: &str = "jobs";
pub const EXPLORE_GROUP: &str = "explore";
pub const NUMBERS_GROUP: &str = "numbers";

/// まとまりの一覧 (表示順)。
pub const NAV_GROUPS: &[(&str, &str)] = &[
    (SALES_GROUP, "営業"),
    (CONSULTING_GROUP, "コンサル"),
    (JOBS_GROUP, "求人"),
    (EXPLORE_GROUP, "調べる"),
    (NUMBERS_GROUP, "数字"),
];

/// 旧シェルが最初に開くタブ (`dashboard_inline.html` の JS `DEFAULT_TAB` と同じ値)。
/// 旧シェルの HTML ではこの項目に `active` / `aria-selected="true"` を付けて出す。
pub const DEFAULT_LEGACY_TAB: &str = "/tab/survey";

const HIDDEN_2026_05_15: Hidden = Hidden {
    reason: "2026-05-15 の整理で未使用タブとして UI から非表示 (handler/route は温存、URL 直アクセスは可)",
    since: Some("2026-05-15"),
};

const HIDDEN_DEAD_ROUTE: Hidden = Hidden {
    reason: "旧 templates/dashboard.html (V1 遺物) 専用のタブで、現行シェルにはリンクが無い (CLAUDE.md §3.2 dead route)",
    since: None,
};

/// ナビ定義 (表示順)。hidden の項目は表示される項目の後ろに、隠した順で並べる。
pub const NAV_DEFS: &[NavDef] = &[
    // ---- やること ----
    // やること (React 画面 /app/flow)。テスターと管理者だけに出す (1-1 の `/api/flow/tasks` と同じ条件)。
    NavDef {
        id: "flow",
        label: "やること",
        title: Some("工程の順・期限の順で、自分のやることを見る（テスターと管理者だけ）"),
        kind: NavKind::App,
        target: "/app/flow",
        group: None,
        requires: Some(Feature::Flow),
        hidden: None,
    },
    // ---- 営業 ----
    // CRM (React 画面 /app/crm)。`crm_visible` を満たすときだけ items に入る (`/api/crm/*` を使える人)。
    NavDef {
        id: "crm",
        label: "CRM",
        title: Some("架電と、応募者への連絡をする"),
        kind: NavKind::App,
        target: "/app/crm",
        group: Some(SALES_GROUP),
        requires: Some(Feature::Crm),
        hidden: None,
    },
    // トークの振り返り (React 画面 /app/talk)。`/api/crm/talk-review/*` は Google ログインした社内の人なら誰でも
    // (役割は問わない)。CRM と同じ認可規則 (Feature::Crm = `session_may_open_crm`) で出し分ける。
    NavDef {
        id: "talk-review",
        label: "トークの振り返り",
        title: Some("架電のトークを項目ごとに振り返る。人ごとの表と1本ごとの判定"),
        kind: NavKind::App,
        target: "/app/talk",
        group: Some(SALES_GROUP),
        requires: Some(Feature::Crm),
        hidden: None,
    },
    // リストの受け取りと配る案 (React 画面 /app/list-intake、5-6)。管理者だけに出す
    // (データは /api/admin/flow/list-intake が require_admin_mw の内側)。
    NavDef {
        id: "list-intake",
        label: "リストの受け取り",
        title: Some("受け取ったリストの重なりを外して、配る案と取り込み用の CSV を作る（管理者だけ）"),
        kind: NavKind::App,
        target: "/app/list-intake",
        group: Some(SALES_GROUP),
        requires: Some(Feature::ListIntake),
        hidden: None,
    },
    // ---- コンサル ----
    // Reading private data still requires a Google OIDC login on a company domain (ALLOWED_DOMAINS).
    NavDef {
        id: "job-copy",
        label: "案件管理",
        title: Some("サマリー・アラート案件・求人一覧"),
        kind: NavKind::App,
        target: "/app/job-copy",
        group: Some(CONSULTING_GROUP),
        requires: None,
        hidden: None,
    },
    // MTG の前に (React 画面 /app/mtg-reminder)。やることと同じく、テスターと管理者だけに出す (D161)。
    NavDef {
        id: "mtg-reminder",
        label: "MTG の前に",
        title: Some("これからの MTG と、前回までに決まったこと"),
        kind: NavKind::App,
        target: "/app/mtg-reminder",
        group: Some(CONSULTING_GROUP),
        requires: Some(Feature::Flow),
        hidden: None,
    },
    // 応募が急に減った案件 (React 画面 /app/proactive)。やることと同じく、テスターと管理者だけに出す (D161)。
    NavDef {
        id: "proactive",
        label: "応募が急に減った案件",
        title: Some("HubSpot の応募の記録が急に減った案件の知らせ（テスターと管理者だけ）"),
        kind: NavKind::App,
        target: "/app/proactive",
        group: Some(CONSULTING_GROUP),
        requires: Some(Feature::Flow),
        hidden: None,
    },
    // ---- 求人 ----
    NavDef {
        id: "jobgen-tools",
        label: "求人票作成",
        title: Some("求人票生成・競合比較・応募者ジャーニー診断"),
        kind: NavKind::LegacyTab,
        target: "/tab/jobgen_tools",
        group: Some(JOBS_GROUP),
        requires: Some(Feature::JobgenTools),
        hidden: None,
    },
    // MTG から求人の修正案 (React 画面 /app/fix-from-mtg)。テスターだけに出す (質問と同じ条件)。
    NavDef {
        id: "fix-from-mtg",
        label: "MTGから修正案",
        title: Some("MTG の文字起こしから、求人のどこをどう直すかを、発言の引用つきで出す"),
        kind: NavKind::App,
        target: "/app/fix-from-mtg",
        group: Some(JOBS_GROUP),
        requires: Some(Feature::Ask),
        hidden: None,
    },
    // 求人チェック (React 画面 /app/listing-check)。データ (`/api/listing-check/salary`) は案件管理と同じく
    // 会社ドメインの Google ログインの人にだけ返す。
    NavDef {
        id: "listing-check",
        label: "求人チェック",
        title: Some("HRハッカーに掲載中の求人の、給与の入力の誤り・最低賃金・記載の誤り"),
        kind: NavKind::App,
        target: "/app/listing-check",
        group: Some(JOBS_GROUP),
        requires: None,
        hidden: None,
    },
    // ---- 調べる ----
    NavDef {
        id: "survey",
        label: "媒体分析",
        title: Some("求人媒体の CSV を取り込んで、給与や条件を集計する"),
        kind: NavKind::LegacyTab,
        target: "/tab/survey",
        group: Some(EXPLORE_GROUP),
        requires: None,
        hidden: None,
    },
    NavDef {
        id: "competitor",
        label: "競合調査",
        title: Some("Excel競合調査・検索需要・Indeed採用市場・人口統計"),
        kind: NavKind::App,
        target: "/app/competitor",
        group: Some(EXPLORE_GROUP),
        requires: None,
        hidden: None,
    },
    NavDef {
        id: "indeed",
        label: "採用市場",
        title: Some("求人媒体の掲載データから見た、職種別・地域別の採用市場の動き"),
        kind: NavKind::LegacyTab,
        target: "/tab/indeed",
        group: Some(EXPLORE_GROUP),
        requires: None,
        hidden: None,
    },
    NavDef {
        id: "keyword-tools",
        label: "キーワード需要",
        title: Some("検索キーワードの需要をアプリ内で確認"),
        kind: NavKind::LegacyTab,
        target: "/tab/keyword_tools",
        group: Some(EXPLORE_GROUP),
        requires: Some(Feature::KeywordTools),
        hidden: None,
    },
    NavDef {
        id: "regional-analysis",
        label: "地域分析",
        title: Some("地域の人口・産業・賃金を見る"),
        kind: NavKind::LegacyTab,
        target: "/tab/regional_analysis",
        group: Some(EXPLORE_GROUP),
        requires: None,
        hidden: None,
    },
    NavDef {
        id: "jobmap",
        label: "地図",
        title: Some("求人・人の流れ・会社を地図で見る"),
        kind: NavKind::LegacyTab,
        target: "/tab/jobmap",
        group: Some(EXPLORE_GROUP),
        requires: None,
        hidden: None,
    },
    NavDef {
        id: "company",
        label: "企業検索",
        title: Some("会社を探して、会社の情報を見る"),
        kind: NavKind::LegacyTab,
        target: "/tab/company",
        group: Some(EXPLORE_GROUP),
        requires: None,
        hidden: None,
    },
    NavDef {
        id: "driver",
        label: "職種辞典",
        title: Some("職種の仕事内容・資格・賃金を調べる"),
        kind: NavKind::LegacyTab,
        target: "/tab/driver",
        group: Some(EXPLORE_GROUP),
        requires: None,
        hidden: None,
    },
    NavDef {
        id: "license",
        label: "資格辞書",
        title: Some("資格の内容と、活かせる仕事を調べる"),
        kind: NavKind::LegacyTab,
        target: "/tab/license",
        group: Some(EXPLORE_GROUP),
        requires: None,
        hidden: None,
    },
    // 質問に答える (React 画面 /app/ask)。テスターだけに出す。データは /api/ask/* が同じ条件で返す。
    NavDef {
        id: "ask",
        label: "質問",
        title: Some("応募が来ている求人・近い顧客の応募実績を、日本語で聞く"),
        kind: NavKind::App,
        target: "/app/ask",
        group: Some(EXPLORE_GROUP),
        requires: Some(Feature::Ask),
        hidden: None,
    },
    // ---- 数字 ----
    NavDef {
        id: "sales-kpi",
        label: "営業KPI",
        title: Some("今月の商談と架電。営業の現場が毎朝見る画面"),
        kind: NavKind::Page,
        target: "/sales-kpi",
        group: Some(NUMBERS_GROUP),
        requires: None,
        hidden: None,
    },
    // コンサルKPI の新しい画面。前の画面 (/consulting) は下に残す (2027-01-02 のメニューのまとめ)。
    NavDef {
        id: "consulting-v2",
        label: "コンサルKPI",
        title: Some("契約の継続と成果、いま手を打つべき顧客"),
        kind: NavKind::App,
        target: "/app/consulting-v2",
        group: Some(NUMBERS_GROUP),
        requires: None,
        hidden: None,
    },
    NavDef {
        id: "consulting",
        label: "コンサルKPI（前の画面）",
        title: Some("新しい画面と同じデータを、前の作りで見る"),
        kind: NavKind::Page,
        target: "/consulting",
        group: Some(NUMBERS_GROUP),
        requires: None,
        hidden: None,
    },
    // ---- 非表示 (削除しない。hidden を None にすれば旧新両方のナビに戻る) ----
    // 2026-05-15 に UI から外した 8 タブ (旧 dashboard_inline.html:122-127 のコメント)
    NavDef {
        id: "market",
        label: "市場概況",
        title: None,
        kind: NavKind::LegacyTab,
        target: "/tab/market",
        group: Some(EXPLORE_GROUP),
        requires: None,
        hidden: Some(HIDDEN_2026_05_15),
    },
    NavDef {
        id: "region-karte",
        label: "地域カルテ",
        title: None,
        kind: NavKind::LegacyTab,
        target: "/tab/region_karte",
        group: Some(EXPLORE_GROUP),
        requires: None,
        hidden: Some(HIDDEN_2026_05_15),
    },
    NavDef {
        id: "analysis",
        label: "詳細分析",
        title: None,
        kind: NavKind::LegacyTab,
        target: "/tab/analysis",
        group: Some(EXPLORE_GROUP),
        requires: None,
        hidden: Some(HIDDEN_2026_05_15),
    },
    NavDef {
        id: "insight",
        label: "総合診断",
        title: None,
        kind: NavKind::LegacyTab,
        target: "/tab/insight",
        group: Some(EXPLORE_GROUP),
        requires: None,
        hidden: Some(HIDDEN_2026_05_15),
    },
    NavDef {
        id: "trend",
        label: "トレンド",
        title: None,
        kind: NavKind::LegacyTab,
        target: "/tab/trend",
        group: Some(EXPLORE_GROUP),
        requires: None,
        hidden: Some(HIDDEN_2026_05_15),
    },
    NavDef {
        id: "comparison",
        label: "都道府県比較",
        title: None,
        kind: NavKind::LegacyTab,
        target: "/tab/comparison",
        group: Some(EXPLORE_GROUP),
        requires: None,
        hidden: Some(HIDDEN_2026_05_15),
    },
    NavDef {
        id: "diagnostic",
        label: "条件診断",
        title: None,
        kind: NavKind::LegacyTab,
        target: "/tab/diagnostic",
        group: Some(EXPLORE_GROUP),
        requires: None,
        hidden: Some(HIDDEN_2026_05_15),
    },
    NavDef {
        id: "recruitment-diag",
        label: "採用診断",
        title: None,
        kind: NavKind::App,
        target: "/app/recruitment-diag",
        group: Some(EXPLORE_GROUP),
        requires: None,
        hidden: Some(HIDDEN_2026_05_15),
    },
    // 2026-07-28 のタブ再編で UI から外した求人検索
    NavDef {
        id: "competitive",
        label: "求人検索",
        title: None,
        kind: NavKind::LegacyTab,
        target: "/tab/competitive",
        group: Some(EXPLORE_GROUP),
        requires: None,
        hidden: Some(Hidden {
            reason: "2026-07-28 のタブ再編 (ユーザー指定順) で UI 非表示 (handler/URL 直アクセスは温存)",
            since: Some("2026-07-28"),
        }),
    },
    // dead route 4 (CLAUDE.md §3.2)。ラベルは各ハンドラの見出し
    NavDef {
        id: "overview",
        label: "地域概況",
        title: None,
        kind: NavKind::LegacyTab,
        target: "/tab/overview",
        group: Some(EXPLORE_GROUP),
        requires: None,
        hidden: Some(HIDDEN_DEAD_ROUTE),
    },
    NavDef {
        id: "demographics",
        label: "採用動向",
        title: None,
        kind: NavKind::LegacyTab,
        target: "/tab/demographics",
        group: Some(EXPLORE_GROUP),
        requires: None,
        hidden: Some(HIDDEN_DEAD_ROUTE),
    },
    NavDef {
        id: "balance",
        label: "企業分析",
        title: None,
        kind: NavKind::LegacyTab,
        target: "/tab/balance",
        group: Some(EXPLORE_GROUP),
        requires: None,
        hidden: Some(HIDDEN_DEAD_ROUTE),
    },
    NavDef {
        id: "workstyle",
        label: "求人条件",
        title: None,
        kind: NavKind::LegacyTab,
        target: "/tab/workstyle",
        group: Some(EXPLORE_GROUP),
        requires: None,
        hidden: Some(HIDDEN_DEAD_ROUTE),
    },
    // 採用提案パッケージの試作モック (2026-07-25 追加、2026-08-11 のナビ集約で外れた)
    NavDef {
        id: "proposal-mock",
        label: "提案パッケージ試作",
        title: Some("採用提案パッケージの試作モック (全数値ダミー)"),
        kind: NavKind::Page,
        target: "/proposal-mock",
        group: Some(EXPLORE_GROUP),
        requires: None,
        hidden: Some(Hidden {
            reason: "2026-08-11 のナビ集約 (4 タブ化) でリンクを外した試作モック。全数値ダミー",
            since: Some("2026-08-11"),
        }),
    },
    // 架電クオリティ (「まだ見えなくてよい」ユーザー判断 2026-09-07)
    NavDef {
        id: "call-quality",
        label: "架電クオリティ",
        title: Some("架電の記録と品質。GAS 版ダッシュボードの移植先"),
        kind: NavKind::Page,
        target: "/call-quality",
        group: Some(NUMBERS_GROUP),
        requires: None,
        hidden: Some(Hidden {
            reason: "「まだ見えなくてよい」というユーザー判断 (2026-09-07)。ページは残してあり URL 直アクセスは可",
            since: Some("2026-09-07"),
        }),
    },
    // 架電の練習 (React 画面 /app/call-practice)。第 1 段は管理者だけ。型と採点を確かめてから広げる
    NavDef {
        id: "call-practice",
        label: "架電の練習",
        title: Some("お客さん役を相手にヒアリングを練習する"),
        kind: NavKind::App,
        target: "/app/call-practice",
        group: Some(SALES_GROUP),
        requires: None,
        hidden: Some(Hidden {
            reason: "第 1 段は管理者だけが URL で開く試験版 (2026-10-29)。型と採点を確かめてからナビに出す",
            since: Some("2026-10-29"),
        }),
    },
];

/// `legacy_tab` の href。旧シェルが `URLSearchParams.get('tab')` で復号する `?tab=` 復元形。
/// (`/tab/xxx` にクエリを含まない前提。含む場合は `dict_cards::tab_url` のように encode する)
pub fn legacy_tab_href(target: &str) -> String {
    format!("/?tab={target}")
}

fn def_to_item(d: &NavDef) -> NavItem {
    let href = match d.kind {
        NavKind::LegacyTab => legacy_tab_href(d.target),
        NavKind::Page | NavKind::App => d.target.to_string(),
    };
    NavItem {
        id: d.id.to_string(),
        label: d.label.to_string(),
        title: d.title.map(str::to_string),
        kind: d.kind,
        href,
        group: d.group.map(str::to_string),
        hidden: d.hidden.is_some(),
        hidden_reason: d.hidden.map(|h| h.reason.to_string()),
        hidden_since: d.hidden.and_then(|h| h.since.map(str::to_string)),
    }
}

/// 定義 → `/api/nav` の `items`。`requires` を満たさない項目は除外する。hidden は残す。
/// 見える画面が 1 つだけのまとまりは、その画面の `group` を外す。
pub fn nav_items(defs: &[NavDef], features: &NavFeatures) -> Vec<NavItem> {
    let mut items: Vec<NavItem> = defs
        .iter()
        .filter(|d| d.requires.is_none_or(|f| features.has(f)))
        .map(def_to_item)
        .collect();
    // その人に見える画面が 1 つだけのまとまりは、開かずに押せるよう上の段に直接出す
    for (group, _) in NAV_GROUPS {
        let mut shown = items
            .iter_mut()
            .filter(|i| !i.hidden && i.group.as_deref() == Some(*group));
        if let (Some(only), None) = (shown.next(), shown.next()) {
            only.group = None;
        }
    }
    items
}

/// `/api/nav` の `groups`。
pub fn nav_groups() -> Vec<NavGroup> {
    NAV_GROUPS
        .iter()
        .map(|(id, label)| NavGroup {
            id: (*id).to_string(),
            label: (*label).to_string(),
        })
        .collect()
}

/// 管理者か。`ADMIN_EMAILS` のほか、管理画面で管理者にした人 (`accounts.role`) も入る。
/// 「やること」・CRM の API と同じ役割の決め方 (`crm::rbac`。監査 DB の答えは短い間覚える)
pub async fn is_admin_user(state: &AppState, user_email: &str) -> bool {
    use crate::crm::rbac;
    let cache = rbac::global_role_cache();
    let lookup = rbac::lookup_role(state, &cache, user_email, std::time::Instant::now()).await;
    rbac::finalize_role(lookup, user_email, &state.config.admin_emails).is_admin()
}

/// ヘッダー右側のリンク。旧シェルの並び (管理 / 設定 / ログアウト) と同じ。
pub fn header_links(is_admin: bool) -> Vec<NavItem> {
    let link = |id: &str, label: &str, title: Option<&str>, kind: NavKind, href: &str| NavItem {
        id: id.to_string(),
        label: label.to_string(),
        title: title.map(str::to_string),
        kind,
        href: href.to_string(),
        group: None,
        hidden: false,
        hidden_reason: None,
        hidden_since: None,
    };
    let mut v = Vec::new();
    if is_admin {
        v.push(link(
            "admin",
            "管理",
            Some("利用状況・ユーザー管理"),
            NavKind::Page,
            "/admin/usage",
        ));
    }
    v.push(link(
        "settings",
        "設定",
        Some("プロフィール編集"),
        NavKind::Page,
        "/my/profile",
    ));
    v.push(link("logout", "ログアウト", None, NavKind::Page, "/logout"));
    v
}

/// 旧シェルの `{{ADMIN_LINK}}`。`header_links` の admin 項目から作る (定義を二重に持たない)。
pub fn render_legacy_admin_link(is_admin: bool) -> String {
    header_links(is_admin)
        .iter()
        .find(|l| l.id == "admin")
        .map(|l| {
            format!(
                r#"<a href="{}" class="text-slate-400 hover:text-white text-sm transition" title="{}">{}</a>"#,
                escape_html(&l.href),
                escape_html(l.title.as_deref().unwrap_or("")),
                escape_html(&l.label)
            )
        })
        .unwrap_or_default()
}

/// `/api/nav` の応答を組み立てる (ハンドラとテストの共通部分)。
pub fn build_nav_response(
    user_email: String,
    is_admin: bool,
    features: &NavFeatures,
) -> NavResponse {
    let features = &NavFeatures {
        crm: crm_visible(features.crm),
        ..*features
    };
    NavResponse {
        user_email,
        is_admin,
        consulting_tester: false,
        header_links: header_links(is_admin),
        items: nav_items(NAV_DEFS, features),
        groups: nav_groups(),
    }
}

/// メニューを出す先。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuHost<'a> {
    /// 旧シェル (`/`)。`/tab/*` は移動せず HTMX で差し替える。今の画面の印は JS (`syncNavGroups`) が動かす。
    Shell,
    /// 独立したページ。開いている画面の path で今の画面を決める。
    Page(&'a str),
}

/// path から今の画面の項目 id。同じ仕事の別の URL (新旧の作り) も同じ項目とみなす。
fn current_id<'a>(items: &'a [NavItem], path: &str) -> Option<&'a str> {
    let path = match path.trim_end_matches('/') {
        "/app/sales-kpi" => "/sales-kpi",
        "/jobgen" | "/app/jobgen" => "/?tab=/tab/jobgen_tools",
        "/competitor" => "/app/competitor",
        other => other,
    };
    items.iter().find(|i| i.href == path).map(|i| i.id.as_str())
}

/// 1 項目分の HTML。`top` は上の段に直接出すとき (説明を付けない)。
fn render_menu_item(item: &NavItem, host: MenuHost, current: bool, top: bool) -> String {
    let id = escape_html(&item.id);
    let class = if top { "sm-top" } else { "sm-item" };
    let (desc, describe) = match item.title.as_deref() {
        Some(t) if !top => (
            format!(
                r#"<span class="sm-desc" id="smd-{id}">{}</span>"#,
                escape_html(t)
            ),
            format!(r#" aria-describedby="smd-{id}""#),
        ),
        Some(t) => (String::new(), format!(r#" title="{}""#, escape_html(t))),
        None => (String::new(), String::new()),
    };
    let label = escape_html(&item.label);
    let cur = if current {
        r#" aria-current="page""#
    } else {
        ""
    };
    let inner = format!(r#"<span class="sm-label">{label}</span>{desc}"#);
    let common = format!(r#"data-nav-id="{id}" aria-label="{label}"{describe}{cur}"#);
    match (item.kind, host) {
        (NavKind::LegacyTab, MenuHost::Shell) => {
            let target = item
                .href
                .strip_prefix("/?tab=")
                .unwrap_or(item.href.as_str());
            format!(
                "<button type=\"button\" class=\"{class} tab-btn{}\" hx-get=\"{}\" hx-target=\"#content\" hx-swap=\"innerHTML\" onclick=\"setActiveTab(this)\" {common}>{inner}</button>\n",
                if current { " active" } else { "" },
                escape_html(target),
            )
        }
        _ => format!(
            "<a class=\"{class}\" href=\"{}\" {common}>{inner}</a>\n",
            escape_html(&item.href)
        ),
    }
}

/// `items` (hidden 込み) から上のメニューの HTML を組み立てる。React の `NavBar.tsx` と同じ形で、
/// 見た目は `static/css/site_menu.css`、開閉の補助は `static/js/site_menu.js` を共用する。
/// まとまりは `<details>` なので、JS が動かなくてもクリックとキーボードで開く。
pub fn render_menu(items: &[NavItem], host: MenuHost) -> String {
    let shown: Vec<&NavItem> = items.iter().filter(|i| !i.hidden).collect();
    let current = match host {
        MenuHost::Shell => items
            .iter()
            .find(|i| i.href == legacy_tab_href(DEFAULT_LEGACY_TAB))
            .map(|i| i.id.as_str()),
        MenuHost::Page(path) => current_id(items, path),
    };
    let is_current = |i: &NavItem| Some(i.id.as_str()) == current;
    let mut done: Vec<&str> = Vec::new();
    let mut html = String::from("<nav class=\"sm-nav\" aria-label=\"メニュー\">\n");
    for item in &shown {
        let Some(group) = item.group.as_deref() else {
            html.push_str(&render_menu_item(item, host, is_current(item), true));
            continue;
        };
        if done.contains(&group) {
            continue;
        }
        done.push(group);
        let members: Vec<&&NavItem> = shown
            .iter()
            .filter(|i| i.group.as_deref() == Some(group))
            .collect();
        let label = NAV_GROUPS
            .iter()
            .find(|(id, _)| *id == group)
            .map_or(group, |(_, l)| *l);
        html.push_str(&format!(
            "<details class=\"sm-group{}\" name=\"site-menu\" data-group-id=\"{}\"><summary class=\"sm-top\">{}<span class=\"sm-caret\" aria-hidden=\"true\">▾</span></summary>\n<div class=\"sm-panel\">\n",
            if members.iter().any(|i| is_current(i)) { " sm-current" } else { "" },
            escape_html(group),
            escape_html(label)
        ));
        for i in members {
            html.push_str(&render_menu_item(i, host, is_current(i), false));
        }
        html.push_str("</div></details>\n");
    }
    html.push_str("</nav>\n");
    html
}

/// この利用者に見せるナビの機能フラグ。`/api/nav` と旧シェル (`dashboard_page`) が共用する
/// (CRM の表示規則を 2 か所に書かない。`from_env()` だけでは crm が常に false になる)。
pub async fn features_for_session(session: &Session, state: &Arc<AppState>) -> NavFeatures {
    let user_email: String = session
        .get(SESSION_USER_KEY)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let tester = crate::auth::consulting_testers::require(session, state)
        .await
        .is_ok();
    let admin = is_admin_user(state, &user_email).await;
    NavFeatures {
        crm: crate::crm::rbac::session_may_open_crm(
            session,
            state,
            &crate::crm::rbac::CrmAccess::from_env(),
        )
        .await,
        ask: tester,
        flow: flow_visible(tester, admin),
        list_intake: list_intake_visible(admin),
        ..NavFeatures::from_env()
    }
}

/// `GET /api/nav`。要ログイン (`protected_routes` の `auth_middleware` 配下)。
pub async fn api_nav(State(state): State<Arc<AppState>>, session: Session) -> Json<NavResponse> {
    let user_email: String = session
        .get(SESSION_USER_KEY)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| "unknown".to_string());
    let admin = is_admin_user(&state, &user_email).await;
    let features = features_for_session(&session, &state).await;
    let mut nav = build_nav_response(user_email, admin, &features);
    nav.consulting_tester = features.ask;
    Json(nav)
}

#[derive(Debug, serde::Deserialize)]
pub struct MenuQuery {
    #[serde(default)]
    path: String,
}

/// `GET /api/nav/menu?path=/sales-kpi`。メニューを自分で描かない画面 (独立ページと、AppShell を使わない
/// React 画面) に `site_menu.js` が差し込む HTML。見える項目は `/api/nav` と同じ。
pub async fn api_nav_menu(
    State(state): State<Arc<AppState>>,
    session: Session,
    Query(q): Query<MenuQuery>,
) -> Html<String> {
    let features = features_for_session(&session, &state).await;
    Html(render_menu(
        &nav_items(NAV_DEFS, &features),
        MenuHost::Page(&q.path),
    ))
}

/// `/api/nav` のルータ。`protected_routes` に merge する。
pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/nav", get(api_nav))
        .route("/api/nav/menu", get(api_nav_menu))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn features(keyword_tools: bool, jobgen_tools: bool) -> NavFeatures {
        NavFeatures {
            keyword_tools,
            jobgen_tools,
            crm: false,
            ask: false,
            flow: false,
            list_intake: false,
        }
    }

    fn ids(items: &[NavItem]) -> Vec<&str> {
        items.iter().map(|i| i.id.as_str()).collect()
    }

    // ---------------------------------------------------------------- 定義の中身

    /// 上の段の並び。まとまりは `名前: 中の id` で表す。
    fn layout(items: &[NavItem]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for i in items.iter().filter(|i| !i.hidden) {
            let Some(g) = i.group.as_deref() else {
                out.push(i.id.clone());
                continue;
            };
            let head = format!(
                "{}: ",
                NAV_GROUPS.iter().find(|(id, _)| *id == g).unwrap().1
            );
            match out.iter_mut().find(|l| l.starts_with(&head)) {
                Some(l) => l.push_str(&format!(" {}", i.id)),
                None => out.push(format!("{head}{}", i.id)),
            }
        }
        out
    }

    fn all_features() -> NavFeatures {
        NavFeatures {
            keyword_tools: true,
            jobgen_tools: true,
            crm: true,
            ask: true,
            flow: true,
            list_intake: true,
        }
    }

    #[test]
    fn 上の段は六つまでで_役割ごとに見える画面だけが入る() {
        // オーナー (管理者でテスター)
        let owner = nav_items(NAV_DEFS, &all_features());
        assert_eq!(
            layout(&owner),
            [
                "flow",
                "営業: crm talk-review list-intake",
                "コンサル: job-copy mtg-reminder proactive",
                "求人: jobgen-tools fix-from-mtg listing-check",
                "調べる: survey competitor indeed keyword-tools regional-analysis jobmap company driver license ask",
                "数字: sales-kpi consulting-v2 consulting",
            ]
        );
        // 一般の社員: コンサルの中が案件管理だけなので、上の段に直接出る
        let staff = nav_items(
            NAV_DEFS,
            &NavFeatures {
                crm: true,
                ..features(true, true)
            },
        );
        assert_eq!(
            layout(&staff),
            [
                "営業: crm talk-review",
                "job-copy",
                "求人: jobgen-tools listing-check",
                "調べる: survey competitor indeed keyword-tools regional-analysis jobmap company driver license",
                "数字: sales-kpi consulting-v2 consulting",
            ]
        );
        // 非表示の画面を全部戻しても、上の段は増えない
        let mut defs: Vec<NavDef> = NAV_DEFS.to_vec();
        defs.iter_mut().for_each(|d| d.hidden = None);
        assert_eq!(layout(&nav_items(&defs, &all_features())).len(), 6);
    }

    /// まとめる前と同じ出し分け。ここに無い画面はログインした人の全員に出る。
    #[test]
    fn 出し分けの条件はまとめる前と同じ() {
        let gated: Vec<(&str, Feature)> = NAV_DEFS
            .iter()
            .filter_map(|d| d.requires.map(|f| (d.id, f)))
            .collect();
        assert_eq!(
            gated,
            [
                ("flow", Feature::Flow),
                ("crm", Feature::Crm),
                ("talk-review", Feature::Crm),
                ("list-intake", Feature::ListIntake),
                ("mtg-reminder", Feature::Flow),
                ("proactive", Feature::Flow),
                ("jobgen-tools", Feature::JobgenTools),
                ("fix-from-mtg", Feature::Ask),
                ("keyword-tools", Feature::KeywordTools),
                ("ask", Feature::Ask),
            ]
        );
    }

    /// お気に入りや Slack のリンクを切らない。
    #[test]
    fn 表示する画面のurlはまとめる前と同じ() {
        let mut urls: Vec<String> = nav_items(NAV_DEFS, &all_features())
            .into_iter()
            .filter(|i| !i.hidden)
            .map(|i| i.href)
            .collect();
        urls.sort();
        assert_eq!(
            urls,
            [
                "/?tab=/tab/company",
                "/?tab=/tab/driver",
                "/?tab=/tab/indeed",
                "/?tab=/tab/jobgen_tools",
                "/?tab=/tab/jobmap",
                "/?tab=/tab/keyword_tools",
                "/?tab=/tab/license",
                "/?tab=/tab/regional_analysis",
                "/?tab=/tab/survey",
                "/app/ask",
                "/app/competitor",
                "/app/consulting-v2",
                "/app/crm",
                "/app/fix-from-mtg",
                "/app/flow",
                "/app/job-copy",
                "/app/list-intake",
                "/app/listing-check",
                "/app/mtg-reminder",
                "/app/proactive",
                "/app/talk",
                "/consulting",
                "/sales-kpi",
            ]
        );
    }

    #[test]
    fn 隠し対象は全部hiddenで理由と日付を持つ() {
        let items = nav_items(NAV_DEFS, &features(true, true));
        let hidden: Vec<(&str, &str, Option<&str>)> = items
            .iter()
            .filter(|i| i.hidden)
            .map(|i| (i.id.as_str(), i.href.as_str(), i.hidden_since.as_deref()))
            .collect();
        assert_eq!(
            hidden,
            vec![
                ("market", "/?tab=/tab/market", Some("2026-05-15")),
                (
                    "region-karte",
                    "/?tab=/tab/region_karte",
                    Some("2026-05-15")
                ),
                ("analysis", "/?tab=/tab/analysis", Some("2026-05-15")),
                ("insight", "/?tab=/tab/insight", Some("2026-05-15")),
                ("trend", "/?tab=/tab/trend", Some("2026-05-15")),
                ("comparison", "/?tab=/tab/comparison", Some("2026-05-15")),
                ("diagnostic", "/?tab=/tab/diagnostic", Some("2026-05-15")),
                (
                    "recruitment-diag",
                    "/app/recruitment-diag",
                    Some("2026-05-15")
                ),
                ("competitive", "/?tab=/tab/competitive", Some("2026-07-28")),
                ("overview", "/?tab=/tab/overview", None),
                ("demographics", "/?tab=/tab/demographics", None),
                ("balance", "/?tab=/tab/balance", None),
                ("workstyle", "/?tab=/tab/workstyle", None),
                ("proposal-mock", "/proposal-mock", Some("2026-08-11")),
                ("call-quality", "/call-quality", Some("2026-09-07")),
                ("call-practice", "/app/call-practice", Some("2026-10-29")),
            ]
        );
        for i in items.iter().filter(|i| i.hidden) {
            let reason = i.hidden_reason.as_deref().unwrap_or("");
            assert!(!reason.is_empty(), "{}: hidden_reason が空", i.id);
            // 日付の記録が無い dead route だけ None (推測の日付は入れない)
            let Some(since) = i.hidden_since.as_deref() else {
                continue;
            };
            assert!(
                chrono::NaiveDate::parse_from_str(since, "%Y-%m-%d").is_ok(),
                "{}: hidden_since {since:?} が YYYY-MM-DD でない",
                i.id
            );
        }
        for i in items.iter().filter(|i| !i.hidden) {
            assert_eq!(i.hidden_reason, None, "{}", i.id);
            assert_eq!(i.hidden_since, None, "{}", i.id);
        }
        let call_quality = items.iter().find(|i| i.id == "call-quality").unwrap();
        assert!(
            call_quality
                .hidden_reason
                .as_deref()
                .unwrap()
                .contains("2026-09-07"),
            "{call_quality:?}"
        );
    }

    #[test]
    fn idは重複しない() {
        let mut seen = std::collections::HashSet::new();
        for d in NAV_DEFS {
            assert!(seen.insert(d.id), "id {} が重複", d.id);
        }
        for d in NAV_DEFS {
            if let Some(g) = d.group {
                assert!(
                    NAV_GROUPS.iter().any(|(id, _)| *id == g),
                    "{}: 未定義のグループ {g}",
                    d.id
                );
            }
            if d.kind == NavKind::LegacyTab {
                assert!(
                    d.target.starts_with("/tab/"),
                    "{}: legacy_tab の target は /tab/ で始まる",
                    d.id
                );
            }
        }
    }

    #[test]
    fn env出し分けはitemsから除外でhiddenとは別物() {
        let none = nav_items(NAV_DEFS, &features(false, false));
        assert!(!ids(&none).contains(&"keyword-tools"));
        assert!(!ids(&none).contains(&"jobgen-tools"));
        let kw = nav_items(NAV_DEFS, &features(true, false));
        assert!(ids(&kw).contains(&"keyword-tools"));
        assert!(!ids(&kw).contains(&"jobgen-tools"));
        let both = nav_items(NAV_DEFS, &features(true, true));
        // 除外は hidden とは別: 除外された項目は items に存在しない (hidden=true で残るのではない)
        assert_eq!(both.len(), none.len() + 2);
        assert_eq!(
            both.iter().filter(|i| i.hidden).count(),
            none.iter().filter(|i| i.hidden).count()
        );
    }

    #[test]
    fn header_linksはadminのときだけ管理が入る() {
        let admin = header_links(true);
        assert_eq!(
            admin
                .iter()
                .map(|l| (l.id.as_str(), l.label.as_str(), l.href.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("admin", "管理", "/admin/usage"),
                ("settings", "設定", "/my/profile"),
                ("logout", "ログアウト", "/logout"),
            ]
        );
        assert_eq!(admin[0].title.as_deref(), Some("利用状況・ユーザー管理"));
        let user = header_links(false);
        assert_eq!(ids(&user), ["settings", "logout"]);
        assert!(user.iter().all(|l| !l.hidden));
    }

    #[test]
    fn 旧シェルのadmin_linkは置き換え前と同じ文字列() {
        assert_eq!(
            render_legacy_admin_link(true),
            r#"<a href="/admin/usage" class="text-slate-400 hover:text-white text-sm transition" title="利用状況・ユーザー管理">管理</a>"#
        );
        assert_eq!(render_legacy_admin_link(false), "");
    }

    #[test]
    fn build_nav_responseの形() {
        let r = build_nav_response("a@f-a-c.co.jp".into(), true, &features(false, true));
        assert_eq!(r.user_email, "a@f-a-c.co.jp");
        assert!(r.is_admin);
        assert!(r.header_links.iter().any(|l| l.id == "admin"));
        assert!(ids(&r.items).contains(&"jobgen-tools"));
        assert!(!ids(&r.items).contains(&"keyword-tools"));
        let v = serde_json::to_value(&r).unwrap();
        let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            [
                "user_email",
                "is_admin",
                "consulting_tester",
                "header_links",
                "items",
                "groups"
            ]
        );
        let item_keys: Vec<&str> = v["items"][0]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            item_keys,
            [
                "id",
                "label",
                "title",
                "kind",
                "href",
                "group",
                "hidden",
                "hidden_reason",
                "hidden_since"
            ]
        );
        let market = v["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == "market")
            .unwrap();
        assert_eq!(market["hidden"], true);
        assert_eq!(market["hidden_since"], "2026-05-15");
        let consulting = v["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == "consulting")
            .unwrap();
        assert_eq!(consulting["kind"], "page");
    }

    /// 旧シェルのナビ HTML にも、CRM を使える人にだけ CRM のリンクが出る
    #[test]
    fn 旧シェルのナビhtmlにcrmが認可された人だけ出る() {
        let render = |crm: bool| {
            let items = nav_items(
                NAV_DEFS,
                &NavFeatures {
                    crm,
                    ..features(false, false)
                },
            );
            render_menu(&items, MenuHost::Shell)
        };
        let shown = render(crm_visible(true));
        assert_eq!(
            shown.contains("href=\"/app/crm\""),
            crm_screen_registered(),
            "認可された人の旧シェルは /app/crm の登録有無どおりに CRM を出す"
        );
        if crm_screen_registered() {
            assert!(shown.contains(">CRM</span>"));
        }
        // パスワードログイン等 (認可されない人) には出ない
        assert!(!render(crm_visible(false)).contains("/app/crm"));
    }

    #[test]
    fn crmは認可された人だけitemsに入る() {
        // 項目の形と位置は、CRM を出す features で直接確かめる
        let with_crm = nav_items(
            NAV_DEFS,
            &NavFeatures {
                crm: true,
                ask: false,
                ..features(false, false)
            },
        );
        let crm = with_crm
            .iter()
            .find(|i| i.id == "crm")
            .expect("crm=true の items に crm が無い");
        assert_eq!(crm.label, "CRM");
        assert_eq!(crm.kind, NavKind::App);
        assert_eq!(crm.href, "/app/crm");
        assert!(!crm.hidden);
        assert_eq!(crm.group.as_deref(), Some(SALES_GROUP));
        // 実際に出すかは「/api/crm/* を使える人 (features.crm)」かつ「/app/crm が登録済み」。管理者かどうかは見ない
        for is_admin in [true, false] {
            let allowed = build_nav_response(
                "a@f-a-c.co.jp".into(),
                is_admin,
                &NavFeatures {
                    crm: true,
                    ask: false,
                    ..features(false, false)
                },
            );
            assert_eq!(
                ids(&allowed.items).contains(&"crm"),
                crm_screen_registered(),
                "認可された人 (admin={is_admin}) の CRM 表示は /app/crm の登録有無と一致する"
            );
            let denied =
                build_nav_response("u@f-a-c.co.jp".into(), is_admin, &features(false, false));
            assert!(
                !ids(&denied.items).contains(&"crm"),
                "認可されない人には admin={is_admin} でも出ない"
            );
        }
        // from_env() では crm は false (役割は build_nav_response が決める)
        assert!(!NavFeatures::from_env().crm);
        assert_eq!(crm_visible(true), crm_screen_registered());
        assert!(!crm_visible(false));
    }

    #[test]
    fn トークの振り返りは認可された人にだけ管理者でなくても出る() {
        assert!(super::super::spa_shell::KNOWN_SCREENS.contains(&"talk"));
        for is_admin in [true, false] {
            let allowed = build_nav_response(
                "a@f-a-c.co.jp".into(),
                is_admin,
                &NavFeatures {
                    crm: true,
                    ask: false,
                    ..features(false, false)
                },
            );
            let t = allowed
                .items
                .iter()
                .find(|i| i.id == "talk-review")
                .unwrap_or_else(|| panic!("admin={is_admin} の items に talk-review が無い"));
            assert_eq!(
                (t.label.as_str(), t.href.as_str(), t.kind, t.hidden),
                ("トークの振り返り", "/app/talk", NavKind::App, false)
            );
            let denied =
                build_nav_response("u@f-a-c.co.jp".into(), is_admin, &features(false, false));
            assert!(!ids(&denied.items).contains(&"talk-review"));
        }
    }

    #[test]
    fn やることの画面はテスターと管理者だけに出る() {
        // 画面が登録されていないと 404 のリンクになるので、登録を先に確かめる。
        assert!(super::super::spa_shell::KNOWN_SCREENS.contains(&"flow"));
        for (tester, admin) in [(false, false), (true, false), (false, true), (true, true)] {
            let response = build_nav_response(
                "a@example.test".into(),
                admin,
                &NavFeatures {
                    ask: tester,
                    flow: flow_visible(tester, admin),
                    ..features(false, false)
                },
            );
            // そこから進む画面も同じ人に出す (D161)。質問は今までどおりテスターだけ
            for (id, shown) in [
                ("proactive", tester || admin),
                ("mtg-reminder", tester || admin),
                ("ask", tester),
            ] {
                assert_eq!(
                    response.items.iter().any(|i| i.id == id),
                    shown,
                    "{id} tester={tester} admin={admin}"
                );
            }
            let item = response.items.iter().find(|i| i.id == "flow");
            assert_eq!(
                item.is_some(),
                tester || admin,
                "tester={tester} admin={admin}"
            );
            if let Some(item) = item {
                assert_eq!(item.label, "やること");
                assert_eq!(item.kind, NavKind::App);
                assert_eq!(item.href, "/app/flow");
                assert!(!item.hidden);
                assert_eq!(item.group, None);
            }
        }
    }

    #[test]
    fn flow_visibleはテスターか管理者のときだけtrue() {
        assert!(!flow_visible(false, false));
        assert!(flow_visible(true, false));
        assert!(flow_visible(false, true));
        assert!(flow_visible(true, true));
    }

    #[test]
    fn リストの受け取りの画面は管理者だけに出る() {
        // 画面が登録されていないと 404 のリンクになるので、登録を先に確かめる。
        assert!(super::super::spa_shell::KNOWN_SCREENS.contains(&"list-intake"));
        for admin in [false, true] {
            let response = build_nav_response(
                "a@example.test".into(),
                admin,
                &NavFeatures {
                    list_intake: list_intake_visible(admin),
                    ..features(false, false)
                },
            );
            let item = response.items.iter().find(|i| i.id == "list-intake");
            assert_eq!(item.is_some(), admin, "admin={admin}");
            if let Some(item) = item {
                assert_eq!(item.label, "リストの受け取り");
                assert_eq!(item.kind, NavKind::App);
                assert_eq!(item.href, "/app/list-intake");
                assert!(!item.hidden);
                assert_eq!(item.group, None);
            }
        }
        // 管理者でない人には出ない (旧シェルの HTML にも出ない)
        let denied = nav_items(NAV_DEFS, &features(false, false));
        assert!(!ids(&denied).contains(&"list-intake"));
        assert!(!render_menu(&denied, MenuHost::Shell).contains("/app/list-intake"));
        assert!(list_intake_visible(true));
        assert!(!list_intake_visible(false));
    }

    #[test]
    fn ts型の宣言はreact側のtypes_tsと同じフィールド() {
        let cfg = ts_rs::Config::default();
        let kind = NavKind::decl(&cfg);
        assert_eq!(
            kind, r#"type NavKind = "legacy_tab" | "page" | "app";"#,
            "{kind}"
        );
        let item = NavItem::decl(&cfg);
        for field in [
            "id: string,",
            "label: string,",
            "title: string | null,",
            "kind: NavKind,",
            "href: string,",
            "group: string | null,",
            "hidden: boolean,",
            "hidden_reason: string | null,",
            "hidden_since: string | null,",
        ] {
            assert!(item.contains(field), "{field} が無い: {item}");
        }
        let resp = NavResponse::decl(&cfg);
        for field in [
            "user_email: string,",
            "is_admin: boolean,",
            "header_links: Array<NavItem>,",
            "items: Array<NavItem>,",
            "groups: Array<NavGroup>,",
        ] {
            assert!(resp.contains(field), "{field} が無い: {resp}");
        }
    }

    // ---------------------------------------------------------------- 旧シェルの HTML

    #[test]
    fn job_copy_navigation_contract_is_shared_without_granting_data_access() {
        for admin in [false, true] {
            let response =
                build_nav_response("viewer@example.test".into(), admin, &features(false, false));
            let matching: Vec<_> = response
                .items
                .iter()
                .filter(|item| item.id == "job-copy")
                .collect();
            assert_eq!(matching.len(), 1);
            let item = matching[0];
            assert_eq!(item.label, "案件管理");
            assert_eq!(item.kind, NavKind::App);
            assert_eq!(item.href, "/app/job-copy");
            assert!(!item.hidden);
            assert_eq!(item.group, None);
            let json = serde_json::to_value(item).unwrap();
            assert_eq!(json["kind"], "app");
            assert_eq!(json["href"], "/app/job-copy");
            let nav = render_menu(&response.items, MenuHost::Shell);
            assert_eq!(nav.matches("href=\"/app/job-copy\"").count(), 1);
        }
    }

    #[test]
    fn 旧シェルのメニューは旧jsが頼る属性を持つ() {
        let html = render_menu(&nav_items(NAV_DEFS, &all_features()), MenuHost::Shell);
        // setActiveTab / reloadActiveTab / applyActiveTab は .tab-btn の hx-get と onclick を見る
        let buttons: Vec<&str> = html.split("<button").skip(1).collect();
        assert_eq!(buttons.len(), 9);
        for b in &buttons {
            let tag = &b[..b.find('>').unwrap()];
            for need in [
                "tab-btn",
                "hx-get=\"/tab/",
                "hx-target=\"#content\"",
                "hx-swap=\"innerHTML\"",
                "onclick=\"setActiveTab(this)\"",
            ] {
                assert!(tag.contains(need), "{need}: {tag}");
            }
        }
        // 既定タブだけが active で、それが入っているまとまりに印が付く
        let active: Vec<&&str> = buttons
            .iter()
            .filter(|b| b.contains("tab-btn active"))
            .collect();
        assert_eq!(active.len(), 1);
        assert!(active[0].contains(&format!("hx-get=\"{DEFAULT_LEGACY_TAB}\"")));
        assert!(active[0].contains("aria-current=\"page\""));
        assert!(html
            .contains(r#"class="sm-group sm-current" name="site-menu" data-group-id="explore""#));
        assert_eq!(html.matches("sm-current").count(), 1);
        // JS 側の既定タブと同じ値
        let tpl = include_str!("../../templates/dashboard_inline.html");
        assert!(
            tpl.contains(&format!("var DEFAULT_TAB = '{DEFAULT_LEGACY_TAB}';")),
            "dashboard_inline.html の DEFAULT_TAB が {DEFAULT_LEGACY_TAB} でない"
        );
        assert!(tpl.contains("{{NAV_MENU}}"));
    }

    #[test]
    fn 独立ページのメニューはリンクだけで_今の画面に印が付く() {
        let items = nav_items(NAV_DEFS, &all_features());
        for (path, id, group) in [
            ("/sales-kpi", "sales-kpi", Some("numbers")),
            ("/app/sales-kpi", "sales-kpi", Some("numbers")),
            ("/consulting", "consulting", Some("numbers")),
            ("/app/crm", "crm", Some("sales")),
            ("/app/jobgen", "jobgen-tools", Some("jobs")),
            ("/app/flow", "flow", None),
        ] {
            let html = render_menu(&items, MenuHost::Page(path));
            assert!(!html.contains("<button"), "{path}");
            assert_eq!(html.matches("aria-current").count(), 1, "{path}");
            let cur = html
                .split("<a ")
                .find(|a| a.contains("aria-current"))
                .unwrap();
            assert!(
                cur.contains(&format!("data-nav-id=\"{id}\"")),
                "{path}: {cur}"
            );
            assert_eq!(
                html.matches("sm-current").count(),
                usize::from(group.is_some()),
                "{path}"
            );
            if let Some(g) = group {
                assert!(
                    html.contains(&format!(
                        "sm-current\" name=\"site-menu\" data-group-id=\"{g}\""
                    )),
                    "{path}"
                );
            }
        }
        // メニューに無い画面と、外から渡された文字は印にも HTML にも出ない
        for path in ["/admin/usage", "", "\"><script>"] {
            let html = render_menu(&items, MenuHost::Page(path));
            assert!(!html.contains("aria-current") && !html.contains("<script"));
        }
    }

    #[test]
    fn hidden切替は旧新両方に効く() {
        let f = features(false, false);
        // 現状: market は hidden → JSON には hidden=true で在り、旧シェル HTML には無い
        let items = nav_items(NAV_DEFS, &f);
        let market = items.iter().find(|i| i.id == "market").unwrap();
        assert!(market.hidden);
        let nav = render_menu(&items, MenuHost::Shell);
        assert!(!nav.contains("/tab/market"), "{nav}");
        let json = serde_json::to_value(&items).unwrap();
        let j = json
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == "market")
            .unwrap();
        assert_eq!(j["hidden"], true);

        // 定義の hidden を 1 か所外す → 旧シェル HTML と JSON の両方に出る
        let mut defs: Vec<NavDef> = NAV_DEFS.to_vec();
        let d = defs.iter_mut().find(|d| d.id == "market").unwrap();
        d.hidden = None;
        let items = nav_items(&defs, &f);
        let nav = render_menu(&items, MenuHost::Shell);
        assert!(nav.contains(r#"hx-get="/tab/market""#), "{nav}");
        assert!(nav.contains(">市場概況</span>"));
        let json = serde_json::to_value(&items).unwrap();
        let j = json
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == "market")
            .unwrap();
        assert_eq!(j["hidden"], false);
        assert_eq!(j["hidden_reason"], serde_json::Value::Null);
        assert_eq!(j["hidden_since"], serde_json::Value::Null);
        assert_eq!(j["href"], "/?tab=/tab/market");

        // 逆: 表示中の項目を hidden にすると両方から消える
        let mut defs: Vec<NavDef> = NAV_DEFS.to_vec();
        let d = defs.iter_mut().find(|d| d.id == "jobmap").unwrap();
        d.hidden = Some(Hidden {
            reason: "テスト",
            since: Some("2026-09-30"),
        });
        let items = nav_items(&defs, &f);
        let nav = render_menu(&items, MenuHost::Shell);
        assert!(!nav.contains("/tab/jobmap"), "{}", nav);
        assert!(nav.contains("/tab/regional_analysis"));
        let json = serde_json::to_value(&items).unwrap();
        let j = json
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == "jobmap")
            .unwrap();
        assert_eq!(j["hidden"], true);
        assert_eq!(j["hidden_reason"], "テスト");
        assert_eq!(j["hidden_since"], "2026-09-30");
        // hidden の page も HTML に出ない (call_quality / proposal_mock)
        let items = nav_items(NAV_DEFS, &f);
        let nav = render_menu(&items, MenuHost::Shell);
        assert!(!nav.contains("/call-quality"));
        assert!(!nav.contains("/proposal-mock"));
    }

    #[test]
    fn 採用診断はreact画面を指し非表示のまま() {
        let items = nav_items(NAV_DEFS, &features(false, false));
        let it = items.iter().find(|i| i.id == "recruitment-diag").unwrap();
        assert_eq!(it.kind, NavKind::App);
        assert_eq!(it.href, "/app/recruitment-diag");
        assert!(it.hidden);
    }

    #[test]
    fn kindとhrefを変えれば旧シェルはaタグに切り替わる() {
        // 将来 React 画面に置き換わったとき: kind と target を 1 か所変えるだけ
        let mut defs: Vec<NavDef> = NAV_DEFS.to_vec();
        let d = defs
            .iter_mut()
            .find(|d| d.id == "recruitment-diag")
            .unwrap();
        d.kind = NavKind::App;
        d.target = "/app/recruitment-diag";
        d.hidden = None;
        let items = nav_items(&defs, &features(false, false));
        let it = items.iter().find(|i| i.id == "recruitment-diag").unwrap();
        assert_eq!(it.href, "/app/recruitment-diag");
        assert_eq!(it.kind, NavKind::App);
        let nav = render_menu(&items, MenuHost::Shell);
        assert!(
            nav.contains(r#"<a class="sm-item" href="/app/recruitment-diag""#),
            "{nav}"
        );
    }

    #[test]
    fn ラベルとtitleはエスケープされる() {
        let item = NavItem {
            id: "x".into(),
            label: "<b>&".into(),
            title: Some("a\"b".into()),
            kind: NavKind::Page,
            href: "/x?a=1&b=2".into(),
            group: None,
            hidden: false,
            hidden_reason: None,
            hidden_since: None,
        };
        assert_eq!(
            render_menu_item(&item, MenuHost::Shell, false, false).trim(),
            r#"<a class="sm-item" href="/x?a=1&amp;b=2" data-nav-id="x" aria-label="&lt;b&gt;&amp;" aria-describedby="smd-x"><span class="sm-label">&lt;b&gt;&amp;</span><span class="sm-desc" id="smd-x">a&quot;b</span></a>"#
        );
    }
}
