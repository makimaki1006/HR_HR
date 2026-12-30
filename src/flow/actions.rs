//! 一度だけの記録 (監査 Turso の `flow_actions`)。

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// 動きの状態。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum FlowActionState {
    /// 予約した (実行の途中)
    Reserved,
    Done,
    /// 確かに何も起きていない。もう一度押せる
    Failed,
    /// 起きたかどうか分からない。やり直さない
    Unknown,
}

/// 押した動き 1 つの結果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FlowActionStatus {
    pub drafter: String,
    pub draft_id: String,
    pub state: FlowActionState,
    /// 押した人のメール (周回が動かしたものは "auto")
    pub by: String,
    pub at: String,
    /// 結果の短い文 (会議の URL など)
    pub result: String,
}

/// `POST .../draft/act` の応答。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FlowActResponse {
    pub action: FlowActionStatus,
    /// 今回は実行せず、前の結果を返した (二重押しなど)
    pub already: bool,
}
