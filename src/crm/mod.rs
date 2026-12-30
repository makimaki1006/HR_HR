//! Headless CRM の `/api/crm/*` (HubSpot からの読み取りと、`write` の書き込み)。
//!
//! - `rbac`: 認可 (誰が使えるか。会社の Google ログインなら全員が全件を読める。管理者 = `ADMIN_EMAILS` または `accounts.role = admin` はキューの既定が全員分、それ以外は自分)。許可条件は `rbac.rs` 1 箇所
//! - `record_gate`: レコード単位の制限。CRM の利用者には掛けない (役割が決まっていない最小権限の人だけの備え)
//! - `call_queue`: `GET /api/crm/call-queue` (架電キュー。HubSpot の Deal 検索 + 関連の一括読み取り)
//! - `queue_pipelines`: 架電キューで選べるパイプラインとステージごとの決まり (表 1 箇所。React 側へ JSON で書き出す)
//! - `caller_metrics`: `GET /api/crm/metrics/today` (本人の今日の架電成績と比較) と `.../all` (管理者だけ。全員の表)。ADR-027
//! - `metric_prefs`: `GET/PUT /api/crm/metrics/prefs` (成績の帯に出す項目の個人設定。監査 Turso の `crm_metric_prefs`。ADR-028)
//! - `custom_metrics`: `GET /api/crm/metrics/custom` (帯の自分の項目の数字。条件に合う取引の件数・合計・平均と比較。ADR-028)
//! - `owners`: `GET /api/crm/owners` (CRM の利用者全員。所有者を名前で選ぶための一覧。HubSpot Owners API、10 分キャッシュ)
//! - `property_catalog`: `GET /api/crm/property-catalog` (「プロパティ」パネルで選べる案件・担当者・会社の項目をグループごとに。定義だけ、6 時間キャッシュ)
//! - `workspace`: `GET /api/crm/workspace/deals/{id}` (架電ワークスペースの詳細。案件・担当者・会社・活動履歴)
//! - `workspace_cache`: 架電ワークスペースの応答の短いキャッシュ (60 秒。認可は毎回)
//! - `assoc_labels`: 案件 → 担当者・会社の関連ラベルの定義 (6 時間キャッシュ)
//! - `write`: `PATCH /api/crm/deals/{id}`・`GET /api/crm/edit-schema`・`GET /api/crm/operations/{id}`・管理者の一覧/再試行/破棄・再送 worker (既定は書き込み OFF。ADR-018)
//! - `op_status`: 操作の状態のプロセス内表 (台帳の写し。照会をメモリから返して Turso の SELECT を減らす)
//! - `pending`: 書き込みの操作台帳 (監査 Turso の `crm_pending_operations`)
//! - `stage_rules`: ステージの必須項目の設定 (`stage_rules.json`) と HubSpot の定義とのずれの検査
//! - `routes`: `GET /api/crm/metadata` と `GET /api/crm/{contacts|companies|deals}/{id}`
//!
//! ルートは `lib.rs` の `protected_routes` **の外**に merge する (未ログインを /login への 303 でなく
//! JSON の 401 で返すため。認可は各ハンドラの先頭)。`/api/v1/*` (2026-12-24 に止めた口) には置かない。
//! HubSpot への通信は `crate::hubspot::HubSpotClient` (`AppState.hubspot`) に一本化している。

pub mod apo_judge;
pub mod applicant_calendar;
pub mod applicants;
pub mod assoc_labels;
pub mod call_queue;
pub mod call_rank;
pub mod caller_metrics;
pub mod caller_metrics_month;
pub mod clock;
pub mod custom_metrics;
pub mod email;
pub mod label_ja;
pub mod metric_prefs;
pub mod op_status;
pub mod owners;
pub mod pending;
pub mod property_catalog;
pub mod queue_cache;
pub mod queue_pipelines;
pub mod queue_property_filter;
pub mod rbac;
pub mod record_gate;
pub mod record_lock;
pub mod routes;
pub mod stage_rules;
pub mod talk_review;
pub mod workspace;
pub mod workspace_cache;
pub mod write;

pub use routes::router;

#[cfg(test)]
mod call_queue_tests;
#[cfg(test)]
mod caller_metrics_tests;
#[cfg(test)]
mod custom_metrics_tests;
#[cfg(test)]
mod real_hubspot_smoke;
#[cfg(test)]
mod roles_tests;
#[cfg(test)]
mod routes_tests;
#[cfg(test)]
mod workspace_tests;
#[cfg(test)]
mod write_tests;

pub mod property_layouts;

pub mod saved_views;
