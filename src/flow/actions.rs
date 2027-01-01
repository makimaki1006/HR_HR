//! 一度だけの記録 (監査 Turso の `flow_actions`)。予約 → 実行 → 済み の順で、同じ動きを二度しない。
//!
//! - 鍵は「やること」の key (決まりID + オブジェクトID + 始まりの時刻) + 部品 + 下書きの名前
//! - 会議の作成 (名前に日時の入った下書き) だけは、「やること」でなく取引と日時を鍵にする。同じ商談の会議を、
//!   別の行 (J06・J06b・J07 など) からもう 1 つ作らないため。記録も行をまたいで読む
//! - 予約は 1 文の INSERT で取る。取れた 1 回だけが実行する (二重押し・2 人同時・複数の画面でも 1 回)
//! - 実行の途中で落ちた予約は、[`STALE_MINUTES`] を過ぎたら「分からない」と読む。**やり直さない**
//! - やり直せるのは、**確かに何も起きていない** `failed` だけ
//! - HubSpot への書き込みだけは、CRM の書き込みの台帳 (`crm_pending_operations`) に同じ動きの番号で結果が残るので、
//!   「分からない」を台帳の結果 (保存できた・できなかった) に直す ([`load`])。台帳には送る前に必ず 1 行入るので、
//!   予約から [`STALE_MINUTES`] を過ぎて行が無ければ「書いていない」と言える (台帳の掃除の 7 日まで)
//! - 送信 (会議の作成・投稿) には台帳が無い。管理者が相手の画面で確かめて結果を入れる ([`settle`])

use std::future::Future;

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use ts_rs::TS;

use super::drafts::switch::{FlowSwitchMode, Switch};
use super::drafts::{split_meeting_id, SendOutcome};
use super::records::Who;
use crate::audit::AuditDb;
use crate::crm::talk_review::store::blocking;

/// 予約のままこの分数を過ぎたら、途中で落ちたとみなして「分からない」にする
pub const STALE_MINUTES: i64 = 10;
/// CRM の台帳の行が必ず残っている日数 (これを過ぎると掃除で消えるので、行が無くても「書いていない」とは言えない)
const LEDGER_DAYS: i64 = 7;
/// 1 回の実行を待つ最長 ([`STALE_MINUTES`] より短くする)。過ぎたら「分からない」
const RUN_LIMIT: std::time::Duration = std::time::Duration::from_secs(120);
/// 周回が動かしたときの「押した人」
pub const BY_AUTO: &str = "auto";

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

impl FlowActionState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Reserved => "reserved",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
        }
    }
    /// 知らない値は「分からない」(やり直さない側に倒す)
    fn parse(s: &str) -> Self {
        match s {
            "reserved" => Self::Reserved,
            "done" => Self::Done,
            "failed" => Self::Failed,
            _ => Self::Unknown,
        }
    }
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
    /// 候補から選んだ番号 (0 から)。候補でなければ null
    pub choice: Option<u32>,
    /// 選んだ案の文 (下書きを作り直した後でも、何を選んだかが分かるように)
    pub choice_label: String,
    /// 「分からない」の結果を入れた管理者と時刻
    pub settled_by: Option<String>,
    pub settled_at: Option<String>,
    /// いま管理者が結果を入れられる
    pub can_settle: bool,
}

/// `POST .../draft/act` の応答。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FlowActResponse {
    pub action: FlowActionStatus,
    /// 今回は実行せず、前の結果を返した (二重押しなど)
    pub already: bool,
}

/// 動き 1 つの名前。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionId {
    pub task_key: String,
    pub drafter: String,
    pub draft_id: String,
}

impl ActionId {
    pub fn new(task_key: &str, drafter: &str, draft_id: &str) -> Self {
        Self {
            task_key: task_key.into(),
            drafter: drafter.into(),
            draft_id: draft_id.into(),
        }
    }

    fn key(&self) -> String {
        let scope = split_meeting_id(&self.draft_id)
            .and_then(|_| meeting_scope(&self.task_key))
            .unwrap_or_else(|| self.task_key.clone());
        format!("{scope}|{}|{}", self.drafter, self.draft_id)
    }

    /// CRM の書き込みの台帳に渡す番号 (予約 1 回につき 1 つ)。
    /// 「できなかった」後に押し直すと番号も変わる (同じ番号だと、台帳は前の失敗をそのまま返す)
    fn operation_id(&self, claim: &str) -> String {
        let h = Sha256::digest(format!("{}|{claim}", self.key()).as_bytes());
        let hex: String = h.iter().take(20).map(|b| format!("{b:02x}")).collect();
        format!("flow-{hex}")
    }
}

/// 会議の記録の鍵の頭 (「やること」の key `決まりID:オブジェクトID:始まり` のオブジェクトから作る)。
/// 対象が 1 件に決まらない key なら None
fn meeting_scope(task_key: &str) -> Option<String> {
    let id = task_key.split(':').nth(1)?;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then(|| format!("meeting:{id}"))
}

/// 動きの種類。「分からない」になった後の直し方が違う
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    /// HubSpot への書き込み (CRM の台帳で結果が分かる)
    Write,
    /// 会議の作成・投稿など (管理者が確かめて入れる)
    Send,
}

/// 何をするか (記録に残す分)
#[derive(Debug, Clone)]
pub struct What {
    pub kind: ActionKind,
    /// 候補から選んだ番号と、その案の文
    pub choice: Option<(u32, String)>,
}

impl What {
    pub fn send() -> Self {
        Self {
            kind: ActionKind::Send,
            choice: None,
        }
    }
    fn label(&self) -> String {
        self.choice
            .as_ref()
            .map(|(_, l)| l.chars().take(200).collect())
            .unwrap_or_default()
    }
}

fn ts(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

const COLS: &str =
    "drafter, draft_id, state, by_email, reserved_at, updated_at, result, claim, kind, \
     choice, choice_label, settled_by, settled_at";

type Row = std::collections::HashMap<String, Value>;

fn text(r: &Row, k: &str) -> String {
    r.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

/// 予約からの時間 (読めなければ、とても古いとみなす)
fn age(r: &Row, now: DateTime<Utc>) -> Duration {
    DateTime::parse_from_rfc3339(&text(r, "reserved_at"))
        .map_or(Duration::days(3650), |t| now - t.with_timezone(&Utc))
}

fn status_of(r: &Row, now: DateTime<Utc>) -> FlowActionStatus {
    let mut state = FlowActionState::parse(&text(r, "state"));
    let mut result = text(r, "result");
    if state == FlowActionState::Reserved && age(r, now) >= Duration::minutes(STALE_MINUTES) {
        state = FlowActionState::Unknown;
        result = "実行の途中で止まりました".into();
    }
    let opt = |k: &str| Some(text(r, k)).filter(|s| !s.is_empty());
    FlowActionStatus {
        drafter: text(r, "drafter"),
        draft_id: text(r, "draft_id"),
        state,
        by: text(r, "by_email"),
        at: text(r, "updated_at"),
        result,
        choice: r.get("choice").and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                .and_then(|n| u32::try_from(n).ok())
        }),
        choice_label: text(r, "choice_label"),
        settled_by: opt("settled_by"),
        settled_at: opt("settled_at"),
        // HubSpot への書き込みは台帳で決まるので、台帳の行が消える日数を過ぎるまでは人に入れさせない
        can_settle: state == FlowActionState::Unknown
            && (text(r, "kind") == "send" || age(r, now) > Duration::days(LEDGER_DAYS)),
    }
}

/// 鍵が `from` 以上 `to` 未満の「やること」の記録が 1 つでもあるか
pub async fn any_between(audit: &AuditDb, from: &str, to: &str) -> Result<bool, String> {
    let (from, to) = (from.to_string(), to.to_string());
    blocking(audit, move |t| {
        t.query(
            "SELECT task_key FROM flow_actions WHERE task_key >= ?1 AND task_key < ?2 LIMIT 1",
            &[&from, &to],
        )
        .map(|r| !r.is_empty())
    })
    .await
}

/// 「やること」1 件の動きの結果を全部読む。会議は、同じ取引の別の行から作ったものも入れる。
/// 「分からない」もののうち HubSpot への書き込みは、CRM の台帳の結果に直す
pub async fn load(
    audit: &AuditDb,
    task_key: &str,
    now: DateTime<Utc>,
) -> Result<Vec<FlowActionStatus>, String> {
    let task_key = task_key.to_string();
    blocking(audit, move |t| {
        // 会議の鍵は `meeting:<取引>|...`。`}` は `|` の次の文字 (索引で範囲を引く)
        let scope = meeting_scope(&task_key).unwrap_or_else(|| task_key.clone());
        let (from, to) = (format!("{scope}|"), format!("{scope}}}"));
        let rows = t.query(
            &format!(
                "SELECT {COLS} FROM flow_actions WHERE task_key = ?1 \
                 OR (action_key >= ?2 AND action_key < ?3) ORDER BY action_key"
            ),
            &[&task_key, &from, &to],
        )?;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            let mut s = status_of(r, now);
            if s.state == FlowActionState::Unknown && text(r, "kind") != "send" {
                let id = ActionId::new(&task_key, &s.drafter, &s.draft_id);
                let ledger = crate::crm::pending::get_op(t, &id.operation_id(&text(r, "claim")))?;
                let settled = match ledger.as_ref().map(|o| o.status.as_str()) {
                    Some("saved") => Some((FlowActionState::Done, "HubSpot に書きました")),
                    Some("failed") => Some((FlowActionState::Failed, "HubSpot に書けませんでした")),
                    // 管理者が失敗の一覧で破棄した (もう再送されない)
                    Some("discarded") => Some((
                        FlowActionState::Failed,
                        "HubSpot に書けず、管理者が再送をやめました",
                    )),
                    // 台帳に入れてから送るので、行が無ければ HubSpot には何も送っていない
                    None if age(r, now) >= Duration::minutes(STALE_MINUTES)
                        && age(r, now) <= Duration::days(LEDGER_DAYS) =>
                    {
                        Some((FlowActionState::Failed, "HubSpot には書いていませんでした"))
                    }
                    // 再送待ち。結果は台帳で決まる
                    Some(_) => {
                        s.can_settle = false;
                        None
                    }
                    None => None,
                };
                if let Some((state, result)) = settled {
                    let at = ts(now);
                    t.execute(
                        "UPDATE flow_actions SET state = ?1, result = ?2, updated_at = ?3 \
                         WHERE action_key = ?4 AND reserved_at = ?5 AND state IN ('reserved','unknown')",
                        &[&state.as_str(), &result, &at, &id.key(), &text(r, "reserved_at")],
                    )?;
                    s.state = state;
                    s.result = result.into();
                    s.at = at;
                    s.can_settle = false;
                }
            }
            out.push(s);
        }
        Ok(out)
    })
    .await
}

/// 取引 1 件で作った会議の記録 (「やること」の行をまたいで全部。行が消えた後でも読める)
pub async fn meetings_of(
    audit: &AuditDb,
    deal_id: &str,
    drafter: &'static str,
    now: DateTime<Utc>,
) -> Result<Vec<FlowActionStatus>, String> {
    let deal = deal_id.to_string();
    blocking(audit, move |t| {
        // key は `決まりID:取引ID:始まり`
        let like = format!("%:{deal}:%");
        let rows = t.query(
            &format!(
                "SELECT task_key, {COLS} FROM flow_actions \
                 WHERE drafter = ?1 AND task_key LIKE ?2 ORDER BY action_key"
            ),
            &[&drafter, &like],
        )?;
        Ok(rows
            .iter()
            .filter(|r| text(r, "task_key").split(':').nth(1) == Some(deal.as_str()))
            .map(|r| status_of(r, now))
            .collect())
    })
    .await
}

enum Reserve {
    /// 取れた (この印を持つ 1 回だけが実行する)
    Mine(String),
    /// 前の動きがある
    Held(FlowActionStatus),
}

async fn reserve(
    audit: &AuditDb,
    id: &ActionId,
    by: &str,
    what: &What,
    now: DateTime<Utc>,
) -> Result<Reserve, String> {
    let (id, by, what) = (id.clone(), by.to_string(), what.clone());
    blocking(audit, move |t| {
        let claim = crate::audit::new_uuid();
        let (key, at) = (id.key(), ts(now));
        let kind = match what.kind {
            ActionKind::Write => "write",
            ActionKind::Send => "send",
        };
        // 空は「候補でない」
        let choice = what.choice.as_ref().map_or(String::new(), |(i, _)| i.to_string());
        let written = t.query(
            "INSERT INTO flow_actions (action_key, task_key, drafter, draft_id, state, claim, by_email, reserved_at, updated_at, result, \
             kind, choice, choice_label, settled_by, settled_at) \
             VALUES (?1, ?2, ?3, ?4, 'reserved', ?5, ?6, ?7, ?7, '', ?8, ?9, ?10, '', '') \
             ON CONFLICT(action_key) DO UPDATE SET state = 'reserved', claim = excluded.claim, by_email = excluded.by_email, \
             reserved_at = excluded.reserved_at, updated_at = excluded.updated_at, result = '', \
             kind = excluded.kind, choice = excluded.choice, choice_label = excluded.choice_label, settled_by = '', settled_at = '' \
             WHERE flow_actions.state = 'failed' RETURNING claim",
            &[&key, &id.task_key, &id.drafter, &id.draft_id, &claim, &by, &at, &kind, &choice, &what.label()],
        );
        if written.as_ref().is_ok_and(|r| r.iter().any(|r| text(r, "claim") == claim)) {
            return Ok(Reserve::Mine(claim));
        }
        // 取れなかった、または応答が届かなかった。今ある行で決める
        let rows = t.query(
            &format!("SELECT {COLS} FROM flow_actions WHERE action_key = ?1"),
            &[&key],
        )?;
        match rows.first() {
            Some(r) if text(r, "claim") == claim => Ok(Reserve::Mine(claim)),
            // 書き込みが失敗したまま「できなかった」行が残っているときは、前の結果として返さず失敗にする
            Some(r) if text(r, "state") != "failed" => Ok(Reserve::Held(status_of(r, now))),
            _ => Err(written.err().unwrap_or_else(|| "予約できませんでした".into())),
        }
    })
    .await
}

async fn finish(audit: &AuditDb, id: &ActionId, claim: &str, state: FlowActionState, result: &str) {
    for wait in [0u64, 1, 3] {
        tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
        let (key, claim, result, at) = (
            id.key(),
            claim.to_string(),
            result.to_string(),
            ts(Utc::now()),
        );
        let saved = blocking(audit, move |t| {
            t.execute(
                "UPDATE flow_actions SET state = ?1, result = ?2, updated_at = ?3 \
                 WHERE action_key = ?4 AND claim = ?5",
                &[&state.as_str(), &result, &at, &key, &claim],
            )
        })
        .await;
        if saved.is_ok() {
            return;
        }
    }
    // 予約のまま残り、時間がたつと「分からない」になる (二度目はしない)
    tracing::warn!(drafter = %id.drafter, "flow: 動きの結果を残せませんでした");
}

/// 周回から社内のチャンネルへ送るとき。**スイッチがいま `auto` のときだけ**、一度だけ実行する。
/// `auto` でなければ予約もせず `None` を返す (後でスイッチを開けたときに送れるように)
pub async fn once_auto<F, Fut>(
    audit: &AuditDb,
    id: &ActionId,
    switch: &Switch,
    run: F,
) -> Result<Option<FlowActResponse>, String>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = SendOutcome> + Send + 'static,
{
    if switch.mode() != FlowSwitchMode::Auto {
        return Ok(None);
    }
    once(audit, id, BY_AUTO, What::send(), run).await.map(Some)
}

/// 一度だけ実行する。前に実行していれば `run` を呼ばずに前の結果を返す。`Err` は何も実行していないとき。
///
/// 呼び出し元の要求が切れても、最後まで走って結果を残す。スイッチは共通の口 (`drafts::routes`) が確かめてから呼ぶ。
/// 周回から送るときは、これでなく [`once_auto`] を使う
pub(super) async fn once<F, Fut>(
    audit: &AuditDb,
    id: &ActionId,
    by: &str,
    what: What,
    run: F,
) -> Result<FlowActResponse, String>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = SendOutcome> + Send + 'static,
{
    once_with_op(audit, id, by, what, move |_| run()).await
}

/// [`once`] と同じ。`run` に、CRM の書き込みの台帳に渡す番号を渡す
pub(super) async fn once_with_op<F, Fut>(
    audit: &AuditDb,
    id: &ActionId,
    by: &str,
    what: What,
    run: F,
) -> Result<FlowActResponse, String>
where
    F: FnOnce(String) -> Fut + Send + 'static,
    Fut: Future<Output = SendOutcome> + Send + 'static,
{
    let (audit, id, by) = (audit.clone(), id.clone(), by.to_string());
    tokio::spawn(async move {
        let claim = match reserve(&audit, &id, &by, &what, Utc::now()).await? {
            Reserve::Held(action) => {
                return Ok(FlowActResponse {
                    action,
                    already: true,
                })
            }
            Reserve::Mine(claim) => claim,
        };
        // 実行が panic しても結果を残せるよう、別のタスクで走らせる
        let op = id.operation_id(&claim);
        let task = tokio::spawn(async move { run(op).await });
        let abort = task.abort_handle();
        let outcome = match tokio::time::timeout(RUN_LIMIT, task).await {
            Ok(Ok(o)) => o,
            Ok(Err(_)) => SendOutcome::Unknown("実行の途中で止まりました".into()),
            Err(_) => {
                abort.abort();
                SendOutcome::Unknown("時間内に終わりませんでした".into())
            }
        };
        let (state, result) = match outcome {
            SendOutcome::Done(s) => (FlowActionState::Done, s),
            SendOutcome::Failed(s) => (FlowActionState::Failed, s),
            SendOutcome::Unknown(s) => (FlowActionState::Unknown, s),
        };
        let result: String = result.chars().take(500).collect();
        finish(&audit, &id, &claim, state, &result).await;
        Ok(FlowActResponse {
            action: FlowActionStatus {
                drafter: id.drafter,
                draft_id: id.draft_id,
                state,
                by,
                at: ts(Utc::now()),
                result,
                choice: what.choice.as_ref().map(|(i, _)| *i),
                choice_label: what.label(),
                settled_by: None,
                settled_at: None,
                can_settle: state == FlowActionState::Unknown && what.kind == ActionKind::Send,
            },
            already: false,
        })
    })
    .await
    .map_err(|e| format!("join: {e}"))?
}

/// 「分からない」の結果を、管理者が確かめて入れる。入れられない状態なら `None`。
/// だれが入れたかは、行と `activity_logs` の両方に残す (押し直すと行は書き換わるため)
pub async fn settle(
    audit: &AuditDb,
    id: &ActionId,
    done: bool,
    result: &str,
    who: &Who,
    now: DateTime<Utc>,
) -> Result<Option<FlowActionStatus>, String> {
    let before = load(audit, &id.task_key, now)
        .await?
        .into_iter()
        .find(|a| a.drafter == id.drafter && a.draft_id == id.draft_id);
    if !before.is_some_and(|b| b.can_settle) {
        return Ok(None);
    }
    let state = if done {
        FlowActionState::Done
    } else {
        FlowActionState::Failed
    };
    let mut text: String = result.trim().chars().take(500).collect();
    if text.is_empty() || !done {
        text = if done {
            "管理者が確かめました".into()
        } else {
            "管理者が、できていなかったことを確かめました".into()
        };
    }
    let (id, who, a) = (id.clone(), who.clone(), audit.clone());
    let key = id.task_key.clone();
    let changed = blocking(audit, move |t| {
        let at = ts(now);
        let meta = serde_json::json!({
            "drafter": id.drafter, "draft_id": id.draft_id, "state": state.as_str(),
        })
        .to_string();
        // 跡を先に残す。残せなければ何も変えない
        if !crate::audit::dao::insert_activity(
            &a,
            &who.account_id,
            &who.session_id,
            "flow_action_settle",
            "flow_task",
            &id.task_key,
            &meta,
        ) {
            return Err("activity".into());
        }
        t.query(
            "UPDATE flow_actions SET state = ?1, result = ?2, updated_at = ?3, settled_by = ?4, settled_at = ?3 \
             WHERE action_key = ?5 AND state IN ('reserved','unknown') RETURNING action_key",
            &[&state.as_str(), &text, &at, &who.email, &id.key()],
        )
        .map(|r| !r.is_empty())
    })
    .await?;
    if !changed {
        return Ok(None);
    }
    Ok(load(audit, &key, now)
        .await?
        .into_iter()
        .find(|a| a.settled_at.as_deref() == Some(ts(now).as_str())))
}
