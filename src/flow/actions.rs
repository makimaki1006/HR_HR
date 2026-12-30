//! 一度だけの記録 (監査 Turso の `flow_actions`)。予約 → 実行 → 済み の順で、同じ動きを二度しない。
//!
//! - 鍵は「やること」の key (決まりID + オブジェクトID + 始まりの時刻) + 部品 + 下書きの名前
//! - 予約は 1 文の INSERT で取る。取れた 1 回だけが実行する (二重押し・2 人同時・複数の画面でも 1 回)
//! - 実行の途中で落ちた予約は、[`STALE_MINUTES`] を過ぎたら「分からない」と読む。**やり直さない**
//! - やり直せるのは、**確かに何も起きていない** `failed` だけ
//! - HubSpot への書き込みだけは、CRM の書き込みの台帳 (`crm_pending_operations`) に同じ動きの番号で結果が残るので、
//!   「分からない」を台帳の結果 (保存できた・できなかった) に直す ([`load`])

use std::future::Future;

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use ts_rs::TS;

use super::drafts::SendOutcome;
use crate::audit::AuditDb;
use crate::crm::talk_review::store::blocking;

/// 予約のままこの分数を過ぎたら、途中で落ちたとみなして「分からない」にする
pub const STALE_MINUTES: i64 = 10;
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
        format!("{}|{}|{}", self.task_key, self.drafter, self.draft_id)
    }

    /// CRM の書き込みの台帳に渡す番号 (予約 1 回につき 1 つ)。
    /// 「できなかった」後に押し直すと番号も変わる (同じ番号だと、台帳は前の失敗をそのまま返す)
    fn operation_id(&self, claim: &str) -> String {
        let h = Sha256::digest(format!("{}|{claim}", self.key()).as_bytes());
        let hex: String = h.iter().take(20).map(|b| format!("{b:02x}")).collect();
        format!("flow-{hex}")
    }
}

fn ts(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

const COLS: &str = "drafter, draft_id, state, by_email, reserved_at, updated_at, result, claim";

type Row = std::collections::HashMap<String, Value>;

fn text(r: &Row, k: &str) -> String {
    r.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

fn status_of(r: &Row, now: DateTime<Utc>) -> FlowActionStatus {
    let mut state = FlowActionState::parse(&text(r, "state"));
    let mut result = text(r, "result");
    if state == FlowActionState::Reserved {
        let fresh = DateTime::parse_from_rfc3339(&text(r, "reserved_at"))
            .is_ok_and(|t| now - t.with_timezone(&Utc) < Duration::minutes(STALE_MINUTES));
        if !fresh {
            state = FlowActionState::Unknown;
            result = "実行の途中で止まりました".into();
        }
    }
    FlowActionStatus {
        drafter: text(r, "drafter"),
        draft_id: text(r, "draft_id"),
        state,
        by: text(r, "by_email"),
        at: text(r, "updated_at"),
        result,
        choice: None,
        choice_label: String::new(),
        settled_by: None,
        settled_at: None,
        can_settle: false,
    }
}

/// 「やること」1 件の動きの結果を全部読む。「分からない」もののうち HubSpot への書き込みは、CRM の台帳の結果に直す
pub async fn load(
    audit: &AuditDb,
    task_key: &str,
    now: DateTime<Utc>,
) -> Result<Vec<FlowActionStatus>, String> {
    let task_key = task_key.to_string();
    blocking(audit, move |t| {
        let rows = t.query(
            &format!("SELECT {COLS} FROM flow_actions WHERE task_key = ?1 ORDER BY action_key"),
            &[&task_key],
        )?;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            let mut s = status_of(r, now);
            if s.state == FlowActionState::Unknown {
                let id = ActionId::new(&task_key, &s.drafter, &s.draft_id);
                let ledger = crate::crm::pending::get_op(t, &id.operation_id(&text(r, "claim")))?;
                let settled = match ledger.as_ref().map(|o| o.status.as_str()) {
                    Some("saved") => Some((FlowActionState::Done, "HubSpot に書きました")),
                    Some("failed") => Some((FlowActionState::Failed, "HubSpot に書けませんでした")),
                    _ => None,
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
                }
            }
            out.push(s);
        }
        Ok(out)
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
    now: DateTime<Utc>,
) -> Result<Reserve, String> {
    let (id, by) = (id.clone(), by.to_string());
    blocking(audit, move |t| {
        let claim = crate::audit::new_uuid();
        let (key, at) = (id.key(), ts(now));
        let written = t.query(
            "INSERT INTO flow_actions (action_key, task_key, drafter, draft_id, state, claim, by_email, reserved_at, updated_at, result) \
             VALUES (?1, ?2, ?3, ?4, 'reserved', ?5, ?6, ?7, ?7, '') \
             ON CONFLICT(action_key) DO UPDATE SET state = 'reserved', claim = excluded.claim, by_email = excluded.by_email, \
             reserved_at = excluded.reserved_at, updated_at = excluded.updated_at, result = '' \
             WHERE flow_actions.state = 'failed' RETURNING claim",
            &[&key, &id.task_key, &id.drafter, &id.draft_id, &claim, &by, &at],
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

/// 一度だけ実行する。前に実行していれば `run` を呼ばずに前の結果を返す。`Err` は何も実行していないとき。
///
/// 呼び出し元の要求が切れても、最後まで走って結果を残す。**スイッチは呼ぶ前に確かめること**。
/// 周回から社内のチャンネルへ送るとき (`auto`) もこれを使う (`by` は [`BY_AUTO`])。
pub async fn once<F, Fut>(
    audit: &AuditDb,
    id: &ActionId,
    by: &str,
    run: F,
) -> Result<FlowActResponse, String>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = SendOutcome> + Send + 'static,
{
    once_with_op(audit, id, by, move |_| run()).await
}

/// [`once`] と同じ。`run` に、CRM の書き込みの台帳に渡す番号を渡す
pub(super) async fn once_with_op<F, Fut>(
    audit: &AuditDb,
    id: &ActionId,
    by: &str,
    run: F,
) -> Result<FlowActResponse, String>
where
    F: FnOnce(String) -> Fut + Send + 'static,
    Fut: Future<Output = SendOutcome> + Send + 'static,
{
    let (audit, id, by) = (audit.clone(), id.clone(), by.to_string());
    tokio::spawn(async move {
        let claim = match reserve(&audit, &id, &by, Utc::now()).await? {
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
                choice: None,
                choice_label: String::new(),
                settled_by: None,
                settled_at: None,
                can_settle: false,
            },
            already: false,
        })
    })
    .await
    .map_err(|e| format!("join: {e}"))?
}
