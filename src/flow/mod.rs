//! 流れの見張り役 (リスト → 架電 → アポ → 商談 → 受注 → コンサル → 継続 → 再契約)。
//!
//! HubSpot の取引・応募が「前の工程の終わり」の状態に入ったら、次の工程の担当に「やること」を期限つきで出し、
//! 状態が進んだら消す。つなぎ目ごとの条件は 1 つの決まりの表 (`default_rules.json`、設定で上書き) に書く。
//! 見張り役は**読むだけ** (HubSpot にも人にも何も書かない・送らない)。書く・送るのは、下書きのスイッチを開けて人が押したときだけ。
//!
//! - [`rules`]: 決まりの表の型・形の検査・ステージ名を ID に直す処理
//! - [`detect`]: 3 種類の判定 (`in_stage` / `date_offset` / `calendar`)。純粋関数
//! - 応答の型 ([`FlowTasksResponse`] / [`FlowTask`]) はこのファイル。画面 (`/app/flow`) はこれだけを頼りに作る
//!
//! - [`read`]: HubSpot の Search (読むだけ)、[`worker`]: 背景の周回と今の一覧、[`routes`]: API
//! - [`members`]: 件数だけの行に入っている取引 (開いたときだけ読む)
//! - [`watch`]・[`heartbeat`]: 土台の止まりの見張り (2-14) と、GAS の心拍の口
//!
//! - [`drafts`]: 「やること」に添える下書きの共通の口、[`actions`]: 一度だけの記録、[`records`]: HR_HR 側の記録、
//!   [`deal_records`]: 案件 1 件の記録を開いて直す所
//!
//! - [`practice`]: 【練習】の取引だけで、送信・担当替えなどの自動の実行を見せる枠 (既定は切)
//!
//! `FLOW_ENABLED=1` のときだけ動く (無ければ HubSpot を 1 回も読まない)。

pub mod actions;
pub(crate) mod cancel;
pub mod cycle_log;
pub mod deal_records;
pub mod detect;
pub mod drafts;
pub mod external;
pub mod feeds;
pub(crate) mod hand;
pub mod heartbeat;
pub mod indeed;
pub mod links;
pub mod list_intake;
pub mod maekaku;
pub mod members;
pub mod numbers;
pub mod order;
pub mod phone_candidates;
pub mod practice;
pub mod read;
pub(crate) mod recall;
pub(crate) mod receivables;
pub mod records;
pub mod roles;
pub mod roles_guess;
pub mod routes;
pub mod rules;
pub(crate) mod unit_rows;
pub mod units;
pub(crate) mod volume;
pub mod watch;
mod watch_cron;
pub mod watch_deploy;
pub mod worker;
pub mod zoom_meeting;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// `GET /api/flow/tasks` の応答。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct FlowTasksResponse {
    /// 最後に回り終えた時刻 (ISO、JST)。まだ一度も回っていなければ空
    pub as_of: String,
    /// 2 周回分より古い (読み取りに失敗して前の結果を出しているときも)
    pub stale: bool,
    /// `FLOW_ENABLED` が入っているか
    pub enabled: bool,
    /// 読めなかった決まり・名前の合わないステージ・範囲の外の件数など (人に見せる文)
    pub problems: Vec<String>,
    pub tasks: Vec<FlowTask>,
    /// 動かし始める日 (`go_live_date`) より前に始まり、期限もその日より前で、今も残っている「やること」。
    /// 画面は担当ごと・決まりごとに「前から残っているもの ○ 件」の 1 行に畳む (開けば見られる)。
    /// 期限切れの数え・朝の知らせ・週 1 の見直しは `tasks` だけを見る (ここは入れない。`overdue_days` は 0)
    #[serde(default)]
    pub carried: Vec<FlowTask>,
    /// HubSpot を読めず、まだ一度も判定できていない決まりの数。
    /// 0 でなければ、`tasks` が空でも「やることは 0 件」とは言い切れない
    #[serde(default)]
    pub unread_rules: u32,
}

/// 「やること」の対象の種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum FlowObjectType {
    /// 取引 (0-3)。集計の決まり・暦の決まりで対象が 1 件に決まらないときもこれにし、`object_id` を空にする
    Deal,
    /// 応募 (0-421)
    Applicant,
}

/// 担当をどこから決めたか。送る仕事 (朝の知らせなど) は `confirmed` の人にだけ送る
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AssigneeSource {
    /// 役割の対応をオーナーが確かめた
    Confirmed,
    /// 組織の対応表から作った候補 (まだ確かめていない)
    Candidate,
    /// 取引の担当の項目 (`hubspot_owner_id`・`consultant`・`bpo_26`)
    DealField,
    /// 決まらず fallback に出した
    Fallback,
    /// 担当の項目の人が退職した・空のため、確かめた役割の人 (事業部長・マネージャー) に代わりに出した (D193)。
    /// 担当を付け直してもらうための行で、下書き・根拠の本文・記録・「済み」の担当にはしない (D194)
    Instead,
}

/// 1 件の「やること」。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct FlowTask {
    /// 決まりID + 取引/応募ID + 始まりの時刻 (同じ「やること」は同じ key)
    pub key: String,
    /// つなぎ目の番号 ("J06")
    pub junction: String,
    /// 決まりの表の見出し (設定で変えられる)
    pub junction_label: String,
    /// 前の工程の名前 (例「BPO がアポを取った」)
    pub step_from: String,
    /// やること (文面は設定)
    pub action: String,
    pub assignee_email: Option<String>,
    pub assignee_name: Option<String>,
    /// 担当の項目・役割の対応が空で、fallback に出した (fallback も空なら `assignee_email` は null)
    pub assignee_missing: bool,
    pub assignee_source: AssigneeSource,
    /// 組 2 の下書きがある (下書きの口ができるまでは常に false)
    pub has_draft: bool,
    pub object_type: FlowObjectType,
    /// 取引・応募の ID。集計・暦の決まりは空
    pub object_id: String,
    /// 取引名 (応募は「応募」と番号だけ。応募者の名前は出さない)。集計は取り込み名・担当者名など
    pub title: String,
    /// 始まりの日時 (ISO、JST)
    pub started_at: String,
    /// 期限の日 (YYYY-MM-DD)
    pub due_on: String,
    /// 期限を過ぎた営業日 (過ぎていなければ 0)
    pub overdue_days: u32,
    /// 集計の決まり (J03・J04・J11) の件数。`tasks` の行は動かし始める日 (`go_live_date`) 以降に
    /// 新しく始まった分、`carried` の行は前から残っている分
    pub count: Option<u32>,
    /// 集計の決まりで、同じ担当 (取り込み) の前から残っている分の件数 (無ければ 0)。1 件ずつの行は null
    #[serde(default)]
    pub carried_count: Option<u32>,
    /// 商談の日 (YYYY-MM-DD、JST)。決まりが商談の日を読んでいる 1 件ずつの行だけ。無ければ欄ごと省く
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub meeting_on: Option<String>,
    /// 契約の満了日 (YYYY-MM-DD、JST)。運用中の契約を CS の担当に出す 1 件ずつの行だけ。無ければ欄ごと省く
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ends_on: Option<String>,
    pub can_mark_done: bool,
    /// HubSpot で開く (portal ID とオブジェクト ID から作る。対象が 1 件に決まらないときは一覧)
    pub hubspot_url: String,
    /// 行の仕事をする画面 (案件管理・CRM の取引か一覧)。無ければ「やること」でその行を開いた形 (`links::app_url`)
    pub app_url: Option<String>,
}

/// `GET /api/flow/done`: 自分が最近「済み」にしたものと、自分が担当の行をほかの人が「済み」にしたもの
/// (間違えたときに戻すため)
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
pub struct FlowDoneList {
    /// 何日前までの分か
    pub days: u32,
    /// 新しい順
    pub items: Vec<FlowDoneItem>,
    /// ほかにもある (上限で切った)
    pub more: bool,
    /// 起動の直後で今の一覧がまだ無く、ほかの人が済みにした分は分からない
    pub others_unread: bool,
}

/// 「済み」にしたもの 1 件
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
pub struct FlowDoneItem {
    pub key: String,
    /// 済みにした日時 (ISO)
    pub marked_at: String,
    /// ほかの人が済みにしたとき、その人の名前 (名前が分からなければメール)。自分なら空
    pub marked_by: String,
    /// 自分の担当でない行のとき、担当の名前。自分の担当か、今の一覧の対象に無ければ空
    pub assignee: String,
    pub junction_label: String,
    /// やること。今の一覧の対象に無ければ空
    pub action: String,
    /// 取引名。今の一覧の対象に無ければ「取引」と番号
    pub title: String,
    /// 期限の日 (YYYY-MM-DD)。今の一覧の対象に無ければ空
    pub due_on: String,
    /// HubSpot の取引。取引でなければ空
    pub hubspot_url: String,
    /// 戻すと、すぐ一覧に行が出る
    pub listed: bool,
}

/// TS の型を書き出す (`handlers::app_api` のテストから呼ぶ)。
#[cfg(test)]
pub(crate) fn export_ts(cfg: &ts_rs::Config) {
    FlowTasksResponse::export_all(cfg).expect("FlowTasksResponse");
    FlowDoneList::export_all(cfg).expect("FlowDoneList");
    members::FlowMembersResponse::export_all(cfg).expect("FlowMembersResponse");
    drafts::export_ts(cfg);
    watch::WatchResponse::export_all(cfg).expect("WatchResponse");
    deal_records::FlowDealRecords::export_all(cfg).expect("FlowDealRecords");
    indeed::export_ts(cfg);
    practice::routes::export_ts(cfg);
}

#[cfg(test)]
mod chain_tests;
#[cfg(test)]
pub(crate) mod drafts_tests;
#[cfg(test)]
mod registry_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
#[path = "worker_tests.rs"]
mod worker_tests;
