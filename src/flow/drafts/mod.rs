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
//! - 結果は 30 分覚えて利用者のあいだで共有する。部品は見ている人によって中身を変えない (見せる範囲は共通の口が分ける)
//! - 作った直後に形を確かめる (`build::check`)。`id` の重なり・別の取引への書き込み・書くと送るの両方がある下書きは、
//!   その部品をエラーにする
//! - 応募者の名前・電話・メールは入れない。顧客のメールは [`FlowMail`] の宛先だけに入れ、ログに出さない
//! - 顧客のメール・商談メモ・過去の連絡など、担当でない人に見せないものが基本。だれが見てもよい下書き・根拠だけに
//!   `audience: FlowAudience::All` を付ける (付けなければ担当と管理者だけ)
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

pub(super) mod access;
pub mod build;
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
pub mod apo_handover;
pub mod apo_quality;

// 2-3 前日の確認
mod invite_mail;
pub mod premeeting;

// 2-4 BPO の取引の実施・未実施
pub mod bpo_outcome;

// 2-5 商談の後のヨミ・次の期限・フォローの文
pub mod meeting_followup;

// 2-6 申込書の準備
pub(crate) mod order_form;
pub mod order_prep;

// 2-7 引き継ぎ
pub mod handover;

// 2-8 担当決定の知らせ
pub mod cs_assigned;
pub mod first_meeting;

// 2-9 掲載の状態
pub mod listing_status;

// 6-2 コンサル側の抜け (顧客あての便り・掲載 0 件・MTG のまとめ)
mod cs_facts;
pub mod first_prep;
pub mod homework;
pub mod live_notice;
pub mod mtg_summary;
pub mod no_live_listing;
pub mod quiet_week;

// 2-10 応募者の報告
pub mod applicant_report;

// 2-11 定期の報告書
pub mod contract_numbers;
pub mod regular_report;

// 2-12 継続の提案
pub mod renewal_proposal;

// 2-13 再契約の先
pub mod winback;

// 3-3 目標の案
pub mod targets;

// 3-5 掲載前の確認
pub mod prepublish;
pub mod prepublish_check;

// 4-1 返った申込書

// 4-2 1 次チェックの照合
pub mod first_check;

// 6-2 キャンセルの承認の記録
pub mod cancel_approval;
pub mod cancel_flow;

// 4-3 会計ソフトのファイル
pub mod accounting_file;

// 4-4 請求書・入金・未入金
pub mod billing;
pub mod payments;
pub mod payments_csv;

// 5-2 架電の順

// 5-3 商談の下調べ
pub mod meeting_prep;

// 5-4 1on1 の材料
pub mod one_on_one;

// 3-4 議事の約束
pub mod mtg_promise;

// 5-5 応募数の見込み
pub mod listing_forecast;

// 5-6 リストの受け取り

// 5-7 応募者への連絡
pub mod applicant_first;

// 6-5 受注の抜け
pub mod booking_missing;
pub mod order_reply_check;
pub mod order_returned;
pub mod overdue_task;

// 6-6 通しの試験の切れ目
pub mod gap_notes;
pub mod meeting_confirm;

// ---------------------------------------------------------------------------
// 登録 2: 部品 (自分の番号の行のすぐ下に `&名前::DRAFTER,` を 1 行)
// ---------------------------------------------------------------------------

/// 登録された部品の全部。
static ALL: &[&dyn Drafter] = &[
    #[cfg(test)]
    &sample::DRAFTER,
    // 2-2 BPO のアポを FS に渡す
    &apo_handover::DRAFTER,
    &apo_quality::DRAFTER,
    // 2-3 前日の確認
    &premeeting::DRAFTER,
    // 2-4 BPO の取引の実施・未実施
    &bpo_outcome::DRAFTER,
    // 2-5 商談の後のヨミ・次の期限・フォローの文
    &meeting_followup::DRAFTER,
    // 2-6 申込書の準備
    &order_prep::DRAFTER,
    // 2-7 引き継ぎ
    &handover::DRAFTER,
    // 2-8 担当決定の知らせ
    &cs_assigned::DRAFTER,
    &first_meeting::DRAFTER,
    // 2-9 掲載の状態
    &listing_status::DRAFTER,
    // 6-2 コンサル側の抜け
    &quiet_week::DRAFTER,
    &no_live_listing::DRAFTER,
    &mtg_summary::DRAFTER,
    &first_prep::DRAFTER,
    &live_notice::DRAFTER,
    &homework::DRAFTER,
    // 2-10 応募者の報告
    &applicant_report::DRAFTER,
    // 2-11 定期の報告書
    &regular_report::DRAFTER,
    // 2-12 継続の提案
    &renewal_proposal::DRAFTER,
    // 2-13 再契約の先
    &winback::DRAFTER,
    // 3-3 目標の案
    &targets::DRAFTER,
    // 3-5 掲載前の確認
    &prepublish::DRAFTER,
    &prepublish_check::DRAFTER,
    // 4-1 返った申込書

    // 4-2 1 次チェックの照合
    &first_check::DRAFTER,
    // 6-2 キャンセルの承認の記録
    &cancel_approval::DRAFTER,
    &cancel_flow::DRAFTER,
    // 4-3 会計ソフトのファイル
    &accounting_file::DRAFTER,
    // 4-4 請求書・入金・未入金
    &billing::DRAFTER,
    &payments::DRAFTER,
    // 5-2 架電の順

    // 5-3 商談の下調べ
    &meeting_prep::DRAFTER,
    // 5-4 1on1 の材料
    &one_on_one::DRAFTER,
    // 3-4 議事の約束
    &mtg_promise::DRAFTER,
    // 5-5 応募数の見込み
    &listing_forecast::DRAFTER,
    // 5-6 リストの受け取り

    // 5-7 応募者への連絡
    &applicant_first::DRAFTER,
    // 6-5 受注の抜け
    &order_reply_check::DRAFTER,
    &booking_missing::DRAFTER,
    &order_returned::DRAFTER,
    &overdue_task::DRAFTER,
    // 6-6 通しの試験の切れ目
    &gap_notes::DRAFTER,
    &meeting_confirm::DRAFTER,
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

    /// 周回で先に作っておくか (朝の知らせに数が要るもの)。作ったものは `build::latest` で読める。
    /// 1 周の HubSpot の読み取りには上限があり (設定 `prebuild_calls_per_cycle`)、超えた分は次の周回に回る。
    /// true にする部品の `build` は、HubSpot を必ず [`DraftCtx::hubspot`] で読む (ほかの口では回数を数えられない)
    fn prebuild(&self) -> bool {
        false
    }

    /// `would_send` の 1 件を実行する (Zoom の会議の作成など)。人が押したときに共通の口から 1 回だけ呼ばれる。
    /// 呼ばれる前に、スイッチの確認と「一度だけ」の予約は済んでいる。
    /// 会議を作る下書きの `id` は [`meeting_id`] で作る (日時が変わったら作り直せるように)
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
    /// 記録・押した結果のどちらかを読めなかった (`records` / `actions` が空でも「無い」とは言えない)
    pub unread: bool,
    /// 管理者が保存した設定 (キー → 値)
    pub stored_settings: Arc<BTreeMap<String, Value>>,
    /// この行にまとまっている別の決まりの ID (J07 にまとまった J06b・J06c。その分の下書きも並べる)
    pub folded_from: Option<String>,
    /// まとまった行で、案内を送ったかを部品どうしで同じに見るための控え
    /// ([`premeeting::folded_meeting_urls`]。片方だけ読めずに、顧客に送る文が 2 通・0 通になるのを防ぐ)
    pub(super) sent_urls: Arc<tokio::sync::OnceCell<Result<premeeting::SentInvites, String>>>,
    /// 画面の「作り直す」で作っている (部品が覚えている答えを使い回さない判断に使う)
    pub fresh: bool,
}

impl DraftCtx {
    /// 今の決まりの表 (管理者の直しを含む) と、その休みの暦
    pub async fn flow_rules(
        &self,
    ) -> (
        crate::flow::rules::FlowConfig,
        crate::flow::detect::BusinessCalendar,
    ) {
        let flow = crate::flow::worker::FlowState::global();
        let s = flow.settings(self.audit.as_ref()).await;
        let cfg = crate::flow::worker::FlowState::effective(&s);
        let (days, yearly) = cfg.holiday_set();
        let cal = crate::flow::detect::BusinessCalendar::new(days, yearly);
        (cfg, cal)
    }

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
            unread: false,
            stored_settings: Arc::default(),
            folded_from: None,
            sent_urls: Arc::default(),
            fresh: false,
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

/// だれに見せるか。**書き忘れたら「担当と管理者だけ」**
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum FlowAudience {
    /// 担当と管理者だけ (顧客のメール・商談メモ・過去の連絡など)。担当でない人の応答からは外す
    #[default]
    Owner,
    /// この画面を使える人の全員 (取引名・日付・ステージなど、案件の一覧で見えるものだけの下書き)
    All,
}

/// 下書き 1 つ。`..Default::default()` で要る所だけ書けばよい
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct FlowDraft {
    /// 部品の中で決まった名前 (例 "owner")。同じ下書きは作り直しても同じ値にする (一度だけの鍵に使う)
    pub id: String,
    pub kind: FlowDraftKind,
    /// だれに見せるか (題名・本文・書く値・ファイルの全部)。書かなければ担当と管理者だけ
    pub audience: FlowAudience,
    pub title: String,
    /// 人が読む下書き (メールの本文・1 枚の文など)。コピーのボタンが付く
    pub body_text: Option<String>,
    /// 宛先と件名 (表示とコピーだけ。HR_HR からは送らない)
    pub mail: Option<FlowMail>,
    pub fields: Vec<FlowDraftField>,
    /// 請求ごとの入金の印 (入金の確かめの部品だけ。ほかは欄ごと省く)
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub payments: Option<Vec<FlowPaymentRow>>,
    /// 根拠
    pub sources: Vec<FlowDraftSource>,
    /// 担当でない人に見せていない根拠の数 (共通の口が入れる。部品は 0 のままでよい)
    pub hidden_sources: u32,
    /// 渡すファイル (CSV など)。画面にダウンロードのボタンが付く
    pub files: Vec<FlowDraftFile>,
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
    /// AI の答えなどを裏で作っている途中。true なら共通の口は長く覚えず、少し後に開けば作り直す
    /// (画面には出さない)
    #[serde(skip)]
    #[ts(skip)]
    pub pending: bool,
    /// 待ちきれない・読めないなど、次は変わりうる理由で一部を出せなかった。true なら覚えず、次に開いたときに作り直す
    /// (画面には出さない)
    #[serde(skip)]
    #[ts(skip)]
    pub retry: bool,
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

/// `PUT /api/flow/payment-marks` の応答。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct FlowPaymentMarksSaved {
    /// 印が入った取引
    pub saved: Vec<String>,
    /// ほかの人が先に変えていたので、変えなかった取引
    pub changed: Vec<String>,
}

/// 請求 1 つ (計上の取引 1 件) と、経理が入れた入金の印。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct FlowPaymentRow {
    pub deal_id: String,
    pub company: String,
    pub plan: String,
    /// 売上額 (表示の形。読めなければ null)
    pub amount: Option<String>,
    /// 計上した日 (YYYY-MM-DD)
    pub booked_on: Option<String>,
    /// 支払期日 (YYYY-MM-DD)。仮: 計上した月の翌月末
    pub due_on: Option<String>,
    /// 期日を過ぎている
    pub overdue: bool,
    /// 印 (`paid` 確かめた / `not_paid` まだ入っていない。無ければ空)
    pub mark: String,
    pub mark_by: String,
    pub mark_at: String,
    /// 経理のシートの照らしの結果 (人に見せる文)。シートを読めなければ null
    pub sheet: Option<String>,
    /// シートの照らしと印が食い違っている
    pub conflict: bool,
    pub hubspot_url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct FlowDraftSource {
    pub label: String,
    /// `https://` か `/app/` で始まるもの
    pub url: Option<String>,
    pub quote: Option<String>,
    pub at: Option<String>,
    /// だれに見せるか。書かなければ担当と管理者だけ
    pub audience: FlowAudience,
    /// **取引の担当と管理者だけ**に見せる (お客様の発言など)。「やること」の担当 (SV・ユニット長など) でも、
    /// 取引の担当でなければ外す。サーバの中だけの印で、応答には出さない
    #[serde(skip)]
    pub deal_owner_only: bool,
}

/// ファイルの種類 (ダウンロードの Content-Type を決める)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum FlowFileKind {
    #[default]
    Csv,
    Xlsx,
    Txt,
    Pdf,
}

impl FlowFileKind {
    /// (拡張子, Content-Type)
    pub fn spec(self) -> (&'static str, &'static str) {
        match self {
            // 文字コードは媒体・会計ソフトごとに違うので付けない (中身のバイトをそのまま渡す)
            Self::Csv => ("csv", "text/csv"),
            Self::Xlsx => (
                "xlsx",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ),
            Self::Txt => ("txt", "text/plain; charset=utf-8"),
            Self::Pdf => ("pdf", "application/pdf"),
        }
    }
}

/// ファイル 1 つの上限 (仮)
pub const FILE_MAX_BYTES: usize = 2 * 1024 * 1024;
/// 「やること」1 件の全部の部品のファイルの合計の上限 (仮)。中身はサーバーのメモリに持つため
pub const FILES_MAX_BYTES: usize = 5 * 1024 * 1024;

/// 渡すファイル。[`FlowDraftFile::new`] で作る。中身は応答に入れず、
/// `GET .../draft/file?drafter=&draft_id=&name=&built_at=` で渡す
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct FlowDraftFile {
    /// 拡張子まで入れたファイル名 (下書き 1 つの中で重ならない)
    pub name: String,
    pub kind: FlowFileKind,
    /// バイト数
    pub size: u32,
    #[serde(skip)]
    #[ts(skip)]
    content: Arc<Vec<u8>>,
}

impl FlowDraftFile {
    /// 名前の形・拡張子・大きさを確かめる
    pub fn new(
        name: impl Into<String>,
        kind: FlowFileKind,
        content: Vec<u8>,
    ) -> Result<Self, DraftError> {
        let name = name.into();
        let bad = |m: &str| Err(DraftError(m.into()));
        let ext = format!(".{}", kind.spec().0);
        if name.chars().count() > 120
            || name.len() <= ext.len()
            || !name.ends_with(&ext)
            || name
                .chars()
                .any(|c| c.is_control() || matches!(c, '/' | '\\' | '"' | ':'))
        {
            return bad("ファイルの名前が正しくないため、作れませんでした");
        }
        if content.is_empty() {
            return bad("ファイルの中身が空のため、作れませんでした");
        }
        if content.len() > FILE_MAX_BYTES {
            return bad("ファイルが大きすぎるため（上限 2MB）、作れませんでした");
        }
        Ok(Self {
            name,
            kind,
            size: content.len() as u32,
            content: Arc::new(content),
        })
    }

    pub fn content(&self) -> &[u8] {
        &self.content
    }
}

/// 会議を作る下書きの `id`。商談の日時を入れるので、日時が変われば別の下書きになり、もう一度作れる。
/// 前の日時で作った会議は消さず、共通の口が「前の会議が残っています」と `warnings` に出す
pub fn meeting_id(base: &str, at: chrono::DateTime<chrono::FixedOffset>) -> String {
    format!(
        "{base}@{}",
        at.with_timezone(&super::detect::jst())
            .format("%Y-%m-%dT%H:%M")
    )
}

/// 管理者が保存した設定の今の値 (下書きの外から読むとき)
pub(crate) async fn setting_of(audit: &AuditDb, spec: &SettingSpec) -> Value {
    let stored = build::Drafts::global().stored(Some(audit)).await;
    settings::effective(spec, stored.get(spec.key))
}

/// [`meeting_id`] で作った `id` を (名前, 日時) に分ける
pub fn split_meeting_id(id: &str) -> Option<(&str, chrono::NaiveDateTime)> {
    let (base, at) = id.split_once('@')?;
    let at = chrono::NaiveDateTime::parse_from_str(at, "%Y-%m-%dT%H:%M").ok()?;
    (!base.is_empty()).then_some((base, at))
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
    /// `dealstage` のときだけ: 移す先のパイプライン (今のステージは `from` に入れる。再送のときも比べる)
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
    /// 担当でない人に見せていない下書きの数
    pub hidden_drafts: u32,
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
    /// 読めなかったもの (人に見せる文)。空でないときは 1 分だけ覚える
    pub problems: Vec<String>,
    /// 見ている人が担当か管理者 (false なら、担当だけの下書き・根拠を外してあり、押せない)
    pub viewer_is_owner: bool,
    /// 「分からない」の結果を入れられる (管理者)
    pub viewer_can_settle: bool,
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

/// `POST /api/flow/tasks/{key}/draft/settle` の中身。「分からない」の結果を、管理者が確かめて入れる
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct FlowSettleRequest {
    pub drafter: String,
    pub draft_id: String,
    /// できていた (true) か、できていなかった (false。もう一度押せるようになる)
    pub done: bool,
    /// できていたときの結果 (会議の URL など。次の下書きの本文に入る)。無ければ空
    pub result: String,
}

/// `POST /api/flow/tasks/{key}/draft/ai` の中身。開いた 1 人分の AI のまとめを頼む
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct FlowAiRequest {
    pub draft_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum FlowAiState {
    /// 止めている・鍵や材料が無い
    Off,
    /// 作っている (少し待って聞き直す)
    Making,
    Ready,
    Failed,
}

/// 1 人分の AI のまとめ
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct FlowAiNote {
    pub state: FlowAiState,
    /// 添える文 (読み違いの断り・出せない理由)
    pub text: String,
    pub lines: Vec<String>,
}

pub(crate) fn export_ts(cfg: &ts_rs::Config) {
    FlowDraftResponse::export_all(cfg).expect("FlowDraftResponse");
    FlowActRequest::export_all(cfg).expect("FlowActRequest");
    FlowSettleRequest::export_all(cfg).expect("FlowSettleRequest");
    FlowAiRequest::export_all(cfg).expect("FlowAiRequest");
    FlowAiNote::export_all(cfg).expect("FlowAiNote");
    super::actions::FlowActResponse::export_all(cfg).expect("FlowActResponse");
}
