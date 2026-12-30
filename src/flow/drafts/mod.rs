//! 下書きの共通の口。「やること」1 件に、次の工程の材料 (下書き) を先に作って添える。
//!
//! 作るのは自動、押すのは人。書く値・送る文は、スイッチが OFF でも必ず見せる。
//!
//! ## 下書きを 1 つ足すとき
//! 1. `src/flow/drafts/<名前>.rs` に [`Drafter`] を実装した型と `pub static DRAFTER` を置く (見本は `sample.rs`)
//! 2. このファイルの「登録 1」「登録 2」の、自分の番号の行のすぐ下に 1 行ずつ足す (ほかの行・空行は動かさない)
//! 3. 専用の見せ方が要るときだけ `frontend/src/screens/flow/drafts/<名前>.tsx` を作り、`drafts/index.ts` に 1 行足す
//!    (足さなければ共通の `DraftPanel` がそのまま表示する)
//!
//! ## 決まり
//! - [`Drafter::build`] は**読むだけ**。書く・送るは [`FlowDraft::would_write`] / [`FlowDraft::would_send`] に
//!   「するはずのこと」として並べる。書き込みは共通の口 (`POST .../draft/act`) だけがする
//! - 結果は 30 分覚えて利用者のあいだで共有する。見ている人によって中身を変えない
//! - 応募者の名前・電話・メールは入れない。顧客のメールは [`FlowMail`] の宛先だけに入れ、ログに出さない
//! - スイッチは [`switch::Switch`] で読む (知らない値は OFF)
//! - HubSpot に書けるのは取引 (`deals`) だけ。取引の担当 (`hubspot_owner_id`) は書けない
//!   (案を見せ、人が HubSpot で替える。スイッチは [`switch::Switch::off_only`])

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use super::actions::FlowActionStatus;
use super::records::FlowRecordValue;
use super::FlowTask;
use crate::audit::AuditDb;
use crate::hubspot::{HubSpotClient, HubSpotError};
use crate::AppState;

pub mod routes;
pub mod settings;
pub mod switch;

use settings::SettingSpec;
use switch::FlowSwitch;

// ---------------------------------------------------------------------------
// 登録 1: ファイル (自分の番号の行のすぐ下に `pub mod 名前;` を 1 行)
// ---------------------------------------------------------------------------

#[cfg(test)]
pub mod sample;

// 2-2 BPO のアポを FS に渡す

// 2-3 前日の確認

// 2-4 BPO の取引の実施・未実施

// 2-5 商談の後のヨミ・次の期限・フォローの文
pub mod meeting_followup;

// 2-6 申込書の準備
pub mod order_prep;

// 2-7 引き継ぎ
pub mod handover;

// 2-8 担当決定の知らせ

// 2-9 掲載の状態

// 2-10 応募者の報告

// 2-11 定期の報告書

// 2-12 継続の提案

// 2-13 再契約の先

// 3-3 目標の案

// 3-5 掲載前の確認

// 4-1 返った申込書

// 4-2 1 次チェックの照合

// 4-3 会計ソフトのファイル

// 4-4 請求書・入金・未入金

// 5-2 架電の順

// 5-3 商談の下調べ

// 5-4 1on1 の材料

// 5-5 応募数の見込み

// 5-6 リストの受け取り

// 5-7 応募者への連絡

// ---------------------------------------------------------------------------
// 登録 2: 部品 (自分の番号の行のすぐ下に `&名前::DRAFTER,` を 1 行)
// ---------------------------------------------------------------------------

/// 登録された部品の全部。
static ALL: &[&dyn Drafter] = &[
    #[cfg(test)]
    &sample::DRAFTER,
    // 2-2 BPO のアポを FS に渡す

    // 2-3 前日の確認

    // 2-4 BPO の取引の実施・未実施

    // 2-5 商談の後のヨミ・次の期限・フォローの文
    &meeting_followup::DRAFTER,
    // 2-6 申込書の準備
    &order_prep::DRAFTER,
    // 2-7 引き継ぎ
    &handover::DRAFTER,
    // 2-8 担当決定の知らせ

    // 2-9 掲載の状態

    // 2-10 応募者の報告

    // 2-11 定期の報告書

    // 2-12 継続の提案

    // 2-13 再契約の先

    // 3-3 目標の案

    // 3-5 掲載前の確認

    // 4-1 返った申込書

    // 4-2 1 次チェックの照合

    // 4-3 会計ソフトのファイル

    // 4-4 請求書・入金・未入金

    // 5-2 架電の順

    // 5-3 商談の下調べ

    // 5-4 1on1 の材料

    // 5-5 応募数の見込み

    // 5-6 リストの受け取り

    // 5-7 応募者への連絡
];

pub fn all() -> &'static [&'static dyn Drafter] {
    ALL
}

/// この決まり (`FlowTask::junction`。"J15b" のような枝も別の決まり) に下書きを出す部品
pub fn for_junction(junction: &str) -> impl Iterator<Item = &'static dyn Drafter> + '_ {
    all()
        .iter()
        .copied()
        .filter(move |d| d.junctions().contains(&junction))
}

/// `FlowTask::has_draft` に入れる値
pub fn has_draft(junction: &str) -> bool {
    for_junction(junction).next().is_some()
}

// ---------------------------------------------------------------------------
// 部品の口
// ---------------------------------------------------------------------------

pub type DraftFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 下書きを作る部品。
pub trait Drafter: Send + Sync {
    /// 部品の名前 (ファイル名と同じ。記録の鍵に使うので、本番に出したら変えない)
    fn id(&self) -> &'static str;

    /// 画面に出す見出し (例「商談に出る人と案内メール」)
    fn label(&self) -> &'static str;

    /// どの決まりの「やること」に出すか (決まりID。例 `&["J06"]`)
    fn junctions(&self) -> &'static [&'static str];

    /// 管理者が画面で変えられる設定 (文面・しきい値など)。読むときは [`DraftCtx::setting`]
    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![]
    }

    /// 下書きを作る。**読むだけ** (HubSpot・人・ほかのサービスに何も書かない・送らない)。
    ///
    /// 押す所が分かれるもの (担当の付け替えと会議の作成など) は、下書きを分けて返す
    /// (スイッチと「一度だけ」は下書き 1 つごと)。出すものが無ければ空でよい。
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>>;

    /// `would_send` の 1 件を実行する (Zoom の会議の作成など)。人が押したときに共通の口から 1 回だけ呼ばれる。
    /// 呼ばれる前に、スイッチの確認と「一度だけ」の予約は済んでいる。
    fn send<'a>(
        &'a self,
        _task: &'a FlowTask,
        _draft: &'a FlowDraft,
        _item: &'a WouldSend,
        _ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, SendOutcome> {
        Box::pin(async { SendOutcome::Failed("この下書きは送れません".into()) })
    }
}

/// `Drafter::send` の結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendOutcome {
    /// できた。短い文 (会議の URL など) は `ctx.actions` の `result` で次の下書きから読める
    Done(String),
    /// **確かに**何も起きていない (相手がはっきり断った・呼ぶ前にやめた)。人がもう一度押せる
    Failed(String),
    /// 起きたかどうか分からない (時間切れ・5xx・通信断)。二度と自動でも人の手でもやり直さない
    Unknown(String),
}

/// 下書きを作れなかった理由 (そのまま画面に出す文。ID・メール・応答の本文を入れない)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftError(pub String);

impl From<HubSpotError> for DraftError {
    fn from(e: HubSpotError) -> Self {
        DraftError(match e {
            HubSpotError::Busy | HubSpotError::RateLimited => {
                "HubSpot が混み合っています。少し待ってから作り直してください".into()
            }
            HubSpotError::NotConfigured => "HubSpot の鍵がありません".into(),
            HubSpotError::Auth { .. } => "HubSpot の鍵に読む権限がありません".into(),
            HubSpotError::NotFound => "HubSpot に対象の記録が見つかりません".into(),
            _ => "HubSpot を読めませんでした。少し待ってから作り直してください".into(),
        })
    }
}

/// 部品に渡すもの。
#[derive(Clone)]
pub struct DraftCtx {
    /// アプリ全体の状態 (案件管理などの既存の計算を呼ぶ用)
    pub state: Arc<AppState>,
    /// CRM の鍵の HubSpot (画面の操作の優先度)。鍵が無ければ None ([`DraftCtx::hubspot`] で読む)
    pub hubspot: Option<Arc<HubSpotClient>>,
    pub audit: Option<AuditDb>,
    /// 今の時刻 (JST)。日付の計算はこれを使う (試験で固定できる)
    pub now: chrono::DateTime<chrono::FixedOffset>,
    /// この「やること」で前に押した動きの結果 (全部の部品の分)
    pub actions: Vec<FlowActionStatus>,
    /// この取引の HR_HR 側の記録 (初回 MTG の予定日など)
    pub records: Vec<FlowRecordValue>,
    /// 管理者が保存した設定 (キー → 値)
    pub stored_settings: Arc<BTreeMap<String, Value>>,
}

impl DraftCtx {
    pub fn hubspot(&self) -> Result<&HubSpotClient, DraftError> {
        self.hubspot
            .as_deref()
            .ok_or_else(|| HubSpotError::NotConfigured.into())
    }

    /// 設定の今の値。保存が無い・形が違うときは既定
    pub fn setting(&self, spec: &SettingSpec) -> Value {
        settings::effective(spec, self.stored_settings.get(spec.key))
    }

    /// 前に押した動きの結果 (`draft_id` は [`FlowDraft::id`])
    pub fn action(&self, drafter: &str, draft_id: &str) -> Option<&FlowActionStatus> {
        self.actions
            .iter()
            .find(|a| a.drafter == drafter && a.draft_id == draft_id)
    }

    /// 取引の記録の値 (`sub_id` が無い種類)
    pub fn record(&self, kind: &str) -> Option<&str> {
        self.records
            .iter()
            .find(|r| r.kind == kind && r.sub_id.is_empty())
            .map(|r| r.value.as_str())
    }

    /// 試験用。設定・記録は空
    #[cfg(test)]
    pub fn for_test(hubspot: Option<Arc<HubSpotClient>>, audit: Option<AuditDb>) -> Self {
        Self {
            state: crate::handlers::admin::contract_tests::test_state(audit.clone()),
            hubspot,
            audit,
            now: chrono::DateTime::parse_from_rfc3339("2026-12-15T10:00:00+09:00").unwrap(),
            actions: vec![],
            records: vec![],
            stored_settings: Arc::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// 下書きの形 (画面はこれだけを頼りに作る)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum FlowDraftKind {
    Mail,
    StageMove,
    Fields,
    #[default]
    Doc,
    Checklist,
    Zoom,
    Reassign,
    File,
    Notice,
}

/// `would_write` が 2 件以上あるときの押し方
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum FlowChoose {
    /// 全部を 1 回でまとめて書く (同じ記録 1 件の、別々の項目)
    #[default]
    All,
    /// 候補の中から人が 1 つ選ぶ (担当の候補など)
    One,
}

/// 下書き 1 つ。`..Default::default()` で要る所だけ書けばよい
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct FlowDraft {
    /// 部品の中で決まった名前 (例 "owner")。同じ下書きは作り直しても同じ値にする (一度だけの鍵に使う)
    pub id: String,
    pub kind: FlowDraftKind,
    pub title: String,
    /// 人が読む下書き (メールの本文・1 枚の文など)。コピーのボタンが付く
    pub body_text: Option<String>,
    /// 宛先と件名 (表示とコピーだけ。HR_HR からは送らない)
    pub mail: Option<FlowMail>,
    pub fields: Vec<FlowDraftField>,
    /// 根拠
    pub sources: Vec<FlowDraftSource>,
    /// 抜け・食い違い・確かめてほしいこと
    pub warnings: Vec<String>,
    /// HubSpot に書くはずのもの。スイッチが OFF でも必ず入れる
    pub would_write: Vec<WouldWrite>,
    /// 送る・作るはずのもの。スイッチが OFF でも必ず入れる
    pub would_send: Vec<WouldSend>,
    /// `would_write` / `would_send` が 2 件以上あるときの押し方
    pub choose: FlowChoose,
    /// 書く・送るのスイッチ。null なら押す所は無い (見せるだけ)
    pub switch: Option<FlowSwitch>,
    /// 作った時刻 (共通の口が入れる。部品は空のままでよい)
    pub built_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct FlowMail {
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub subject: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct FlowDraftField {
    pub label: String,
    pub current: Option<String>,
    pub proposed: Option<String>,
    /// どこから取った値か (人に見せる文)
    pub source: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct FlowDraftSource {
    pub label: String,
    /// `https://` か `/app/` で始まるもの
    pub url: Option<String>,
    pub quote: Option<String>,
    pub at: Option<String>,
}

/// HubSpot に書くはずの 1 項目。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct WouldWrite {
    /// 画面に出す項目名 (例「取引の担当」)
    pub label: String,
    /// `deals` (取引)。ほかは見せるだけで、押しても書けない
    pub object: String,
    pub id: String,
    /// 項目の内部名。ステージは `dealstage` (`pipeline_id` も入れる)
    pub property: String,
    /// 下書きを作ったときに HubSpot にあった値 (空なら null)。書く直前に読み直し、違っていたら書かない
    pub from: Option<String>,
    pub to: String,
    /// 値が ID のとき、代わりに画面に出す文 (担当者の名前・ステージの名前)
    pub from_text: Option<String>,
    pub to_text: Option<String>,
    /// `dealstage` のときだけ: 移す先のパイプライン
    pub pipeline_id: Option<String>,
}

/// 送る・作るはずの 1 件。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct WouldSend {
    pub channel: FlowChannel,
    /// 宛先 (人に見せる文。例「商談に出る人の Zoom」「#前確」)
    pub to: String,
    pub summary: String,
    /// `Drafter::send` が使う値 (宛先の ID など)。画面にも返るので、秘密の値・個人の情報は入れない
    #[ts(type = "unknown")]
    pub data: Value,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum FlowChannel {
    #[default]
    Slack,
    Zoom,
}

/// 部品 1 つの結果。1 つが失敗しても、ほかの部品の分は出す
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct FlowDraftGroup {
    /// [`Drafter::id`]
    pub drafter: String,
    pub label: String,
    /// 作れなかった理由
    pub error: Option<String>,
    pub drafts: Vec<FlowDraft>,
    /// 前に押した動きの結果
    pub actions: Vec<FlowActionStatus>,
}

/// `GET /api/flow/tasks/{key}/draft` の応答。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct FlowDraftResponse {
    pub key: String,
    /// 作った時刻 (30 分覚える。`?fresh=1` で作り直す)
    pub built_at: String,
    pub groups: Vec<FlowDraftGroup>,
    /// この取引の HR_HR 側の記録
    pub records: Vec<FlowRecordValue>,
}

/// `POST /api/flow/tasks/{key}/draft/act` の中身。書く値そのものは送らない (サーバーが覚えている下書きを使う)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct FlowActRequest {
    pub drafter: String,
    pub draft_id: String,
    /// 見ていた下書きの `built_at`。作り直されていたら書かずに断る
    pub built_at: String,
    /// `choose` が `one` のとき、選んだ番号 (0 から)。`all` なら null
    pub choice: Option<u32>,
}

pub(crate) fn export_ts(cfg: &ts_rs::Config) {
    FlowDraftResponse::export_all(cfg).expect("FlowDraftResponse");
    FlowActRequest::export_all(cfg).expect("FlowActRequest");
    super::actions::FlowActResponse::export_all(cfg).expect("FlowActResponse");
}
