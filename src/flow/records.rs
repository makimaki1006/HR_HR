//! HubSpot に項目を作らず HR_HR 側に持つ記録 (監査 Turso の `flow_records`)。

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// 初回 MTG の予定日 (取引に 1 つ、`YYYY-MM-DD`)
pub const FIRST_MTG_DATE: &str = "first_mtg_date";
/// 掲載前の確認をした日 (取引 + 求人ごと、`YYYY-MM-DD`)
pub const PREPUBLISH_OK: &str = "prepublish_ok";

/// 記録 1 つ。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FlowRecordValue {
    pub deal_id: String,
    pub kind: String,
    /// 求人ごとの記録なら求人の ID。取引に 1 つの記録は空
    pub sub_id: String,
    pub value: String,
    pub by: String,
    pub at: String,
}
