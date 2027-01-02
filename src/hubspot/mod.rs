//! HubSpot CRM API の読み取りアダプタ (Headless CRM PR2)。
//!
//! - `client`: async reqwest クライアント (Bearer、タイムアウト、429/5xx の限定 retry、
//!   `X-HubSpot-RateLimit-*` の記録、Search 用の流量制限)
//! - `consultant_poll`: 取引の担当コンサルの変更を 1 分おきに読み、求人・アポへ写す周回 (ADR-039 追記)
//! - `consultant_webhook`: 取引の担当コンサルの変更を求人・アポへ写す webhook の受け口 (ADR-039)
//! - `deep_link`: HubSpot 画面へのリンク (`record/0-1|0-2|0-3/{id}/`) と portal ID
//! - `gateway`: プロセス共有の関所 (流量制限・優先度・待ちの上限・429 の全員停止・観測)
//! - `lens`: 決まった取引だけを、値を重ねて見せる見え方 (練習の枠だけが使う)
//! - `types`: レコード・エラーの型 (`crm` モジュールとの契約)
//!
//! 書き込みは `HubSpotClient::patch_object` (プロパティの PATCH 1 回。retry なし) だけ。何を書いてよいか・
//! 失敗時にキューへ積むかは `crm::write` が決める。

pub mod client;
pub mod consultant_poll;
pub mod consultant_webhook;
pub mod deep_link;
pub mod gateway;
pub(crate) mod lens;
pub mod types;

pub use client::{
    base_url_from_env, ClientOptions, HubSpotClient, OwnerRef, RawReply, DEFAULT_BASE_URL,
};
pub use gateway::{Gateway, GatewayConfig, Priority};
pub use types::{
    AssociationLabelDef, AssociationRef, EngagementType, HubSpotError, HubSpotRecord,
    RateLimitSnapshot, RecordType, TokenInfo,
};
