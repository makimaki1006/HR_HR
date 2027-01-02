//! 練習の一覧・止めるボタン (`flow_settings`) と、実行の記録 (`flow_practice_log`)。どちらも監査 Turso。

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::gate::{Act, StageTo};
use crate::audit::{now_iso8601, AuditDb};
use crate::crm::talk_review::store::blocking;
use crate::flow::actions::{self, FlowActionState, FlowActionStatus};

const KEY_DEALS: &str = "practice_deals";
/// 一覧の保存とぶつからず、いつでも押せるように鍵を分ける
const KEY_STOP: &str = "practice_stop";
const RUNNING: &str = "running";
const STOPPED: &str = "stopped";
pub const MAX_DEALS: usize = 20;
/// 画面に出す記録の数
const MAX_LOG: usize = 200;

/// 練習の取引 1 件
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PracticeDeal {
    pub id: String,
    pub added_by: String,
    pub added_at: String,
    /// 枠の中でいるステージの名前。空なら HubSpot のステージのまま
    #[serde(default)]
    pub stage_label: String,
    /// 枠の中だけで変えた値 (ステージ・ステージに入った時刻も)。HubSpot から読んだ値の上に重ねる
    #[serde(default)]
    pub values: BTreeMap<String, Option<String>>,
    /// この取引に結び付いた応募 (0-421) の、枠の中だけで変えた値
    #[serde(default)]
    pub applicants: BTreeMap<String, BTreeMap<String, Option<String>>>,
}

/// HubSpot から読んだ項目に、枠の中の値を重ねる (読んでいない項目は足さない)
fn lay(over: &BTreeMap<String, Option<String>>, properties: &mut BTreeMap<String, Option<String>>) {
    for (k, v) in over {
        if let Some(p) = properties.get_mut(k) {
            *p = v.clone();
        }
    }
}

impl PracticeDeal {
    pub fn overlay(&self, properties: &mut BTreeMap<String, Option<String>>) {
        lay(&self.values, properties);
    }

    pub fn overlay_applicant(&self, id: &str, properties: &mut BTreeMap<String, Option<String>>) {
        if let Some(over) = self.applicants.get(id) {
            lay(over, properties);
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct PracticeState {
    pub stopped: bool,
    pub stop_by: String,
    pub stop_at: String,
    pub deals: Vec<PracticeDeal>,
    /// 読んだときの一覧の中身 (保存するとき、変わっていないことを確かめる)
    raw: String,
}

fn text(r: &std::collections::HashMap<String, Value>, k: &str) -> String {
    r.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

/// 今の状態。**形が違えば Err** (空の一覧・動いているとはみなさない)
pub async fn load(audit: &AuditDb) -> Result<PracticeState, String> {
    blocking(audit, |t| {
        let rows = t.query(
            "SELECT key, value, updated_by, updated_at FROM flow_settings WHERE key IN (?1, ?2)",
            &[&KEY_DEALS, &KEY_STOP],
        )?;
        let mut s = PracticeState::default();
        for r in &rows {
            let value = text(r, "value");
            if text(r, "key") == KEY_DEALS {
                s.deals = serde_json::from_str(&value).map_err(|_| "練習の一覧の形が違います")?;
                s.raw = value;
            } else {
                // 知らない値は止まっているとみなす
                s.stopped = value != RUNNING;
                (s.stop_by, s.stop_at) = (text(r, "updated_by"), text(r, "updated_at"));
            }
        }
        Ok(s)
    })
    .await
}

/// 止める・再開する
pub async fn set_stopped(audit: &AuditDb, stopped: bool, by: &str) -> Result<(), String> {
    let by = by.to_string();
    blocking(audit, move |t| {
        t.execute(
            "INSERT INTO flow_settings (key, value, updated_by, updated_at) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_by = excluded.updated_by, updated_at = excluded.updated_at",
            &[&KEY_STOP, &(if stopped { STOPPED } else { RUNNING }), &by, &now_iso8601()],
        )
    })
    .await
}

/// 一覧を入れ替える。読んだ後にほかの保存が入っていれば何もせず `false`
async fn save(audit: &AuditDb, s: &PracticeState, by: &str) -> Result<bool, String> {
    let value = serde_json::to_string(&s.deals).map_err(|e| e.to_string())?;
    let (raw, by) = (s.raw.clone(), by.to_string());
    blocking(audit, move |t| {
        t.query(
            "INSERT INTO flow_settings (key, value, updated_by, updated_at) SELECT ?1, ?2, ?3, ?4 \
             WHERE IFNULL((SELECT value FROM flow_settings WHERE key = ?1), '') = ?5 \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_by = excluded.updated_by, updated_at = excluded.updated_at \
             RETURNING key",
            &[&KEY_DEALS, &value, &by, &now_iso8601(), &raw],
        )
        .map(|r| !r.is_empty())
    })
    .await
}

/// 一覧に足す。もう入っていれば `Ok(true)`
pub async fn add(audit: &AuditDb, deal_id: &str, by: &str) -> Result<bool, String> {
    let mut s = load(audit).await?;
    if s.deals.iter().any(|d| d.id == deal_id) {
        return Ok(true);
    }
    s.deals.push(PracticeDeal {
        id: deal_id.into(),
        added_by: by.into(),
        added_at: now_iso8601(),
        stage_label: String::new(),
        values: BTreeMap::new(),
        applicants: BTreeMap::new(),
    });
    save(audit, &s, by).await
}

pub async fn remove(audit: &AuditDb, deal_id: &str, by: &str) -> Result<bool, String> {
    let mut s = load(audit).await?;
    s.deals.retain(|d| d.id != deal_id);
    save(audit, &s, by).await
}

/// 枠の中だけで、取引か、取引に結び付いた応募のステージと値を進める
pub(super) async fn advance(
    audit: &AuditDb,
    deal_id: &str,
    applicant: Option<&str>,
    stage: Option<&StageTo>,
    values: &BTreeMap<String, Option<String>>,
) -> Result<bool, String> {
    let mut s = load(audit).await?;
    let d = (s.deals.iter_mut())
        .find(|d| d.id == deal_id)
        .ok_or("練習の一覧にありません")?;
    if let (None, Some(to)) = (applicant, stage) {
        d.stage_label = to.label.clone();
    }
    let (into, pipeline, now_in) = match applicant {
        Some(id) => (
            d.applicants.entry(id.to_string()).or_default(),
            "hs_pipeline",
            "hs_pipeline_stage",
        ),
        None => (&mut d.values, "pipeline", "dealstage"),
    };
    into.extend(values.clone());
    if let Some(to) = stage {
        // HubSpot で移したときに付く値と同じ形にする
        let at = now_iso8601();
        for (k, v) in [
            (pipeline.to_string(), to.pipeline_id.clone()),
            (now_in.to_string(), to.stage_id.clone()),
            (format!("hs_v2_date_entered_{}", to.stage_id), at.clone()),
            ("hs_v2_date_entered_current_stage".to_string(), at),
        ] {
            into.insert(k, Some(v));
        }
    }
    save(audit, &s, actions::BY_AUTO).await
}

// ---------------------------------------------------------------------------
// 実行の記録
// ---------------------------------------------------------------------------

/// 実行の前に 1 行残す (残せなければ実行しない)
pub(super) async fn log_start(
    audit: &AuditDb,
    op: &str,
    id: &actions::ActionId,
    deal_id: &str,
    act: &Act,
    by: &str,
) -> Result<(), String> {
    let (op, id, deal, by) = (
        op.to_string(),
        id.clone(),
        deal_id.to_string(),
        by.to_string(),
    );
    let (to, summary) = (act.to_text(), act.summary());
    blocking(audit, move |t| {
        t.execute(
            "INSERT INTO flow_practice_log (op_id, deal_id, task_key, drafter, draft_id, to_text, summary, by_email, started_at, result, made) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, '', '')",
            &[&op, &deal, &id.task_key, &id.drafter, &id.draft_id, &to, &summary, &by, &now_iso8601()],
        )
    })
    .await
}

/// [`log_only`] の行の印 (`task_key` の所に入れる。`flow_actions` に対になる行は無い)
pub const REFUSED: &str = "";
pub const SENT: &str = "sent";

/// 動かさなかった・門のほかの道で動いた分を、結果まで入れて 1 行残す
pub(super) async fn log_only(
    audit: &AuditDb,
    mark: &'static str,
    deal_id: &str,
    name: &str,
    act: &Act,
    by: &str,
    result: &str,
) {
    let op = uuid::Uuid::new_v4().to_string();
    let (deal, name, by, result) = (
        deal_id.to_string(),
        name.to_string(),
        by.to_string(),
        result.to_string(),
    );
    let (kind, to, summary) = (act.kind(), act.to_text(), act.summary());
    let saved = blocking(audit, move |t| {
        t.execute(
            "INSERT INTO flow_practice_log (op_id, deal_id, task_key, drafter, draft_id, to_text, summary, by_email, started_at, result, made) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, '')",
            &[&op, &deal, &mark, &kind, &name, &to, &summary, &by, &now_iso8601(), &result],
        )
    })
    .await;
    if saved.is_err() {
        tracing::warn!("flow: 練習の記録を残せませんでした");
    }
}

/// 結果と、できた物の番号を残す。残せなくても、結果の文は `flow_actions` にある
pub(super) async fn log_end(audit: &AuditDb, op: &str, result: &str, made: &str) {
    let (op, result, made) = (op.to_string(), result.to_string(), made.to_string());
    let saved = blocking(audit, move |t| {
        t.execute(
            "UPDATE flow_practice_log SET result = ?1, made = ?2 WHERE op_id = ?3",
            &[&result, &made, &op],
        )
    })
    .await;
    if saved.is_err() {
        tracing::warn!("flow: 練習の記録に結果を残せませんでした");
    }
}

/// 管理者が入れた、できた物の番号を一番新しい行に残す
pub(super) async fn log_made(
    audit: &AuditDb,
    id: &actions::ActionId,
    made: &str,
) -> Result<(), String> {
    let (id, made) = (id.clone(), made.to_string());
    blocking(audit, move |t| {
        t.execute(
            "UPDATE flow_practice_log SET made = ?1 WHERE op_id = (SELECT op_id FROM flow_practice_log \
             WHERE task_key = ?2 AND drafter = ?3 AND draft_id = ?4 ORDER BY started_at DESC, rowid DESC LIMIT 1)",
            &[&made, &id.task_key, &id.drafter, &id.draft_id],
        )
    })
    .await
}

/// 実行の記録 1 行
#[derive(Debug, Clone)]
pub struct LogRow {
    pub deal_id: String,
    pub drafter: String,
    pub draft_id: String,
    pub to: String,
    pub summary: String,
    pub by: String,
    pub started_at: String,
    pub made: String,
    pub state: FlowActionState,
    pub result: String,
    pub can_settle: bool,
}

/// 新しい順の記録。今の結果は `flow_actions` から読む (途中で止まった・後から決まった分も正しく出す)
pub async fn log(audit: &AuditDb, now: DateTime<Utc>) -> Result<Vec<LogRow>, String> {
    let rows = blocking(audit, |t| {
        t.query(
            &format!(
                "SELECT deal_id, task_key, drafter, draft_id, to_text, summary, by_email, started_at, result, made \
                 FROM flow_practice_log ORDER BY started_at DESC, rowid DESC LIMIT {MAX_LOG}"
            ),
            &[],
        )
    })
    .await?;
    let mut now_of: BTreeMap<(String, String, String), FlowActionStatus> = BTreeMap::new();
    for key in rows
        .iter()
        .map(|r| text(r, "task_key"))
        .filter(|k| k != REFUSED && k != SENT)
        .collect::<BTreeSet<_>>()
    {
        for a in actions::load(audit, &key, now).await? {
            now_of.insert((key.clone(), a.drafter.clone(), a.draft_id.clone()), a);
        }
    }
    Ok(rows
        .iter()
        .map(|r| {
            // 同じ動作の一番新しい行だけが今の結果。やり直せるのは「できなかった」だけなので、前の行は全部それ
            let key = (text(r, "task_key"), text(r, "drafter"), text(r, "draft_id"));
            let (state, result, can_settle) = match now_of.remove(&key) {
                Some(a) => (a.state, a.result, a.can_settle),
                None if key.0 == REFUSED => (
                    FlowActionState::Failed,
                    format!("動かしていません: {}", text(r, "result")),
                    false,
                ),
                None if key.0 == SENT => (FlowActionState::Done, text(r, "result"), false),
                None => (FlowActionState::Failed, text(r, "result"), false),
            };
            LogRow {
                deal_id: text(r, "deal_id"),
                drafter: key.1,
                draft_id: key.2,
                to: text(r, "to_text"),
                summary: text(r, "summary"),
                by: text(r, "by_email"),
                started_at: text(r, "started_at"),
                made: text(r, "made"),
                state,
                result,
                can_settle,
            }
        })
        .collect())
}

// ---------------------------------------------------------------------------
// HRハッカーに入れる CSV (練習の店舗・1 行)
// ---------------------------------------------------------------------------

const KEY_CSV: &str = "practice_hrhacker_csv:";

fn csv_key(deal_id: &str, listing_id: &str) -> String {
    format!("{KEY_CSV}{deal_id}:{listing_id}")
}

/// 作った CSV を残す (同じ求人は入れ替える)。中身は Shift_JIS のまま base64 で持つ
pub(super) async fn save_hrhacker_csv(
    audit: &AuditDb,
    deal_id: &str,
    listing_id: &str,
    csv: &[u8],
    by: &str,
) -> Result<(), String> {
    use base64::Engine as _;
    let (key, value, by) = (
        csv_key(deal_id, listing_id),
        base64::engine::general_purpose::STANDARD.encode(csv),
        by.to_string(),
    );
    blocking(audit, move |t| {
        t.execute(
            "INSERT INTO flow_settings (key, value, updated_by, updated_at) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_by = excluded.updated_by, updated_at = excluded.updated_at",
            &[&key, &value, &by, &now_iso8601()],
        )
    })
    .await
}

/// 作った CSV (無ければ None)
pub(super) async fn hrhacker_csv(
    audit: &AuditDb,
    deal_id: &str,
    listing_id: &str,
) -> Result<Option<Vec<u8>>, String> {
    Ok(hrhacker_csv_at(audit, deal_id, listing_id)
        .await?
        .map(|(csv, _)| csv))
}

/// 作った CSV と、残した時刻 (無ければ None)
pub(super) async fn hrhacker_csv_at(
    audit: &AuditDb,
    deal_id: &str,
    listing_id: &str,
) -> Result<Option<(Vec<u8>, String)>, String> {
    use base64::Engine as _;
    let key = csv_key(deal_id, listing_id);
    let rows = blocking(audit, move |t| {
        t.query(
            "SELECT value, updated_at FROM flow_settings WHERE key = ?1",
            &[&key],
        )
    })
    .await?;
    rows.first()
        .map(|r| {
            base64::engine::general_purpose::STANDARD
                .decode(text(r, "value"))
                .map(|csv| (csv, text(r, "updated_at")))
                .map_err(|_| "CSV の形が違います".to_string())
        })
        .transpose()
}

/// 作った CSV の一覧 (取引, 求人, 作った人, 時刻)。新しい順
pub async fn hrhacker_csvs(audit: &AuditDb) -> Result<Vec<CsvRow>, String> {
    let rows = blocking(audit, |t| {
        t.query(
            "SELECT key, updated_by, updated_at FROM flow_settings WHERE key LIKE 'practice_hrhacker_csv:%' \
             ORDER BY updated_at DESC LIMIT 50",
            &[],
        )
    })
    .await?;
    Ok(rows
        .iter()
        .filter_map(|r| {
            let key = text(r, "key");
            let (deal, listing) = key.strip_prefix(KEY_CSV)?.split_once(':')?;
            Some(CsvRow {
                deal_id: deal.into(),
                listing_id: listing.into(),
                by: text(r, "updated_by"),
                at: text(r, "updated_at"),
            })
        })
        .collect())
}

/// 作った CSV 1 つ
#[derive(Debug, Clone)]
pub struct CsvRow {
    pub deal_id: String,
    pub listing_id: String,
    pub by: String,
    pub at: String,
}
