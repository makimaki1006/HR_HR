//! 取引の「コンサル担当」(`consultant`) の変更を 1 分おきに HubSpot から読み、求人・アポへ写す (ADR-039 追記、2026-12-11)。
//!
//! webhook (`consultant_webhook`) の代わりに使う (HubSpot のアプリの設定・秘密の管理が要らない)。
//! 1 取引の処理 (現在値の読み直し・氏名の形・`genkeiyaku_deal_id` の求人・アポの「全部一致」・同じ値は書かない) は
//! webhook と同じ [`DealRunner`] に渡す。
//!
//! 1 回の周回:
//! 1. 取引を `hs_lastmodifieddate >= 前回の位置 - 2 分` で Search (古い順、100 件ずつ、1 回 2,000 件まで)
//! 2. 見つかった取引を `propertiesWithHistory: consultant` で 50 件ずつ読み、`consultant` の最新の変更時刻が
//!    「前回の位置 - 2 分」より後のものだけ選ぶ (担当以外の変更は捨てる)
//! 3. 2 分の重なりで同じ変更を 2 回処理しないよう、(取引 ID, 変更時刻) を覚えておく
//!
//! - 位置の初期値は起動時刻 - 10 分。止まっていた間の取りこぼしは別の PC の夜間の `sync_consultant.py` が直す
//! - 失敗したら位置を進めず、次の周回でやり直す。2,000 件で打ち切ったときは、処理した最後の更新時刻まで進める (飛ばさない)
//! - HubSpot の呼び出しは全部背景の優先度 (関所の画面の操作より後ろ)
//! - 位置・覚えた変更はプロセス内だけ (単一インスタンス前提)
//! - `HUBSPOT_CONSULTANT_POLL=0` (`false` / `off` も) で止まる。間隔は `HUBSPOT_CONSULTANT_POLL_SECS` (既定 60、最小 30)

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use super::consultant_webhook::{upstream_status, DealRunner};
use super::{HubSpotClient, HubSpotError};

const DEAL_PROPERTY: &str = "consultant";
const MODIFIED_PROPERTY: &str = "hs_lastmodifieddate";
/// 前回の位置から戻って読む幅 (HubSpot の Search の反映の遅れ・時計のずれの分)
pub(crate) const OVERLAP_MS: i64 = 2 * 60 * 1000;
/// 起動したときの位置 (起動時刻からこれだけ前)
pub(crate) const INITIAL_LOOKBACK_MS: i64 = 10 * 60 * 1000;
/// Search の 1 ページ
const SEARCH_PAGE: usize = 100;
/// 1 回の周回で読む取引の上限 (超えたら残りは次の周回)
pub(crate) const MAX_PER_TICK: usize = 2_000;
const DEFAULT_INTERVAL_SECS: u64 = 60;
const MIN_INTERVAL_SECS: u64 = 30;

// ---------------------------------------------------------------------------
// 設定
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PollConfig {
    pub enabled: bool,
    pub interval: Duration,
}

impl PollConfig {
    /// `poll` が `0` / `false` / `off` / `no` (大文字小文字を問わない) なら止める。それ以外 (未設定を含む) は動かす。
    /// 間隔は秒。数でなければ既定 60、30 未満は 30
    pub fn from_values(poll: Option<&str>, secs: Option<&str>) -> Self {
        let enabled = !poll
            .map(|v| v.trim().to_ascii_lowercase())
            .is_some_and(|v| matches!(v.as_str(), "0" | "false" | "off" | "no"));
        let secs = secs
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(DEFAULT_INTERVAL_SECS)
            .max(MIN_INTERVAL_SECS);
        Self {
            enabled,
            interval: Duration::from_secs(secs),
        }
    }

    pub fn from_env() -> Self {
        Self::from_values(
            std::env::var("HUBSPOT_CONSULTANT_POLL").ok().as_deref(),
            std::env::var("HUBSPOT_CONSULTANT_POLL_SECS")
                .ok()
                .as_deref(),
        )
    }
}

// ---------------------------------------------------------------------------
// 位置と覚えた変更
// ---------------------------------------------------------------------------

/// 周回の状態 (プロセス内だけ)
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PollState {
    /// ここから (重なりを引いて) 読む。UNIX ミリ秒
    pub cursor_ms: i64,
    /// 前回 2,000 件で打ち切った。次は重なりを付けずに位置から読む (同じ 2,000 件を読み続けないため)
    pub resume_exact: bool,
    /// 処理に渡した (取引 ID, consultant の変更時刻)
    pub handled: HashSet<(String, i64)>,
}

impl PollState {
    pub(crate) fn new(now_ms: i64) -> Self {
        Self {
            cursor_ms: now_ms - INITIAL_LOOKBACK_MS,
            resume_exact: false,
            handled: HashSet::new(),
        }
    }

    /// この周回で読み始める時刻
    pub(crate) fn since_ms(&self) -> i64 {
        if self.resume_exact {
            self.cursor_ms
        } else {
            self.cursor_ms - OVERLAP_MS
        }
    }
}

/// 次の位置。打ち切っていなければ周回を始めた時刻、打ち切ったなら処理した最後の更新時刻 (飛ばさない)
pub(crate) fn next_cursor(
    cursor_ms: i64,
    tick_started_ms: i64,
    truncated: bool,
    last_modified_ms: Option<i64>,
) -> i64 {
    if truncated {
        last_modified_ms.unwrap_or(cursor_ms).max(cursor_ms)
    } else {
        tick_started_ms.max(cursor_ms)
    }
}

/// HubSpot の日時 (ISO 8601、または UNIX ミリ秒の文字列) をミリ秒に
pub(crate) fn parse_time_ms(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => {
            let s = s.trim();
            s.parse::<i64>().ok().or_else(|| {
                chrono::DateTime::parse_from_rfc3339(s)
                    .ok()
                    .map(|d| d.timestamp_millis())
            })
        }
        _ => None,
    }
}

/// 履歴つきの batch read の結果から、`consultant` の最新の変更が `since_ms` より後で、まだ処理していない
/// (取引 ID, 変更時刻) を選ぶ (重複なし、ID 順)
pub(crate) fn pick_changed(
    results: &[Value],
    since_ms: i64,
    handled: &HashSet<(String, i64)>,
) -> Vec<(String, i64)> {
    let mut out = BTreeSet::new();
    for r in results {
        let Some(id) = r.get("id").and_then(|v| match v {
            Value::String(s) => Some(s.trim().to_string()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        }) else {
            continue;
        };
        let latest = r
            .pointer(&format!("/propertiesWithHistory/{DEAL_PROPERTY}"))
            .and_then(Value::as_array)
            .and_then(|h| {
                h.iter()
                    .filter_map(|e| e.get("timestamp").and_then(parse_time_ms))
                    .max()
            });
        let Some(ts) = latest else { continue };
        if ts > since_ms && !handled.contains(&(id.clone(), ts)) {
            out.insert((id, ts));
        }
    }
    out.into_iter().collect()
}

// ---------------------------------------------------------------------------
// 1 回の周回
// ---------------------------------------------------------------------------

/// 1 回の周回の結果 (ログ用の件数と、処理に渡す取引)
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct TickResult {
    /// Search で見つかった取引 (担当以外の変更も含む)
    pub modified: usize,
    /// 2,000 件で打ち切った
    pub truncated: bool,
    /// 担当が変わっていて処理に渡す取引 ID
    pub changed: Vec<String>,
}

/// 1 回の周回。成功したら `state` を進めて処理する取引を返す。失敗したら `state` は変えない
pub(crate) async fn tick(
    client: &HubSpotClient,
    state: &mut PollState,
    now_ms: i64,
) -> Result<TickResult, HubSpotError> {
    let since = state.since_ms();
    let mut ids: Vec<String> = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut last_modified: Option<i64> = None;
    let mut after: Option<String> = None;
    let mut truncated = false;
    loop {
        let mut body = json!({
            "filterGroups": [{ "filters": [{
                "propertyName": MODIFIED_PROPERTY,
                "operator": "GTE",
                "value": since.to_string(),
            }]}],
            "properties": [DEAL_PROPERTY, MODIFIED_PROPERTY],
            "sorts": [{ "propertyName": MODIFIED_PROPERTY, "direction": "ASCENDING" }],
            "limit": SEARCH_PAGE,
        });
        if let Some(a) = &after {
            body["after"] = json!(a);
        }
        let v = client.search("deals", body).await?;
        let results = v
            .get("results")
            .and_then(Value::as_array)
            .ok_or_else(|| HubSpotError::Decode("search without results".into()))?;
        let mut count = 0usize;
        for r in results {
            let Some(id) = r.get("id").and_then(|v| match v {
                Value::String(s) => Some(s.trim().to_string()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            }) else {
                continue;
            };
            count += 1;
            if let Some(m) = r
                .pointer(&format!("/properties/{MODIFIED_PROPERTY}"))
                .and_then(parse_time_ms)
            {
                last_modified = Some(last_modified.map_or(m, |l: i64| l.max(m)));
            }
            if seen_ids.insert(id.clone()) {
                ids.push(id);
            }
        }
        after = v.pointer("/paging/next/after").and_then(|a| match a {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        });
        if after.is_none() || count == 0 {
            break;
        }
        if ids.len() >= MAX_PER_TICK {
            truncated = true;
            break;
        }
    }

    let changed = if ids.is_empty() {
        Vec::new()
    } else {
        let read = client
            .batch_read_with_history("deals", &ids, &[DEAL_PROPERTY], &[DEAL_PROPERTY])
            .await?;
        pick_changed(&read, since, &state.handled)
    };

    // ここまで失敗が無かったので状態を進める
    state.cursor_ms = next_cursor(state.cursor_ms, now_ms, truncated, last_modified);
    state.resume_exact = truncated;
    let new_since = state.since_ms();
    // 重なりの外に出た変更は二度と選ばれないので忘れる
    state.handled.retain(|(_, ts)| *ts > new_since);
    for c in &changed {
        state.handled.insert(c.clone());
    }
    Ok(TickResult {
        modified: ids.len(),
        truncated,
        changed: changed.into_iter().map(|(id, _)| id).collect(),
    })
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// 起動時に周回を始める (`HUBSPOT_ACCESS_TOKEN` の共通クライアントがあり、止められていなければ)
pub fn spawn_poller(client: Option<Arc<HubSpotClient>>) {
    let cfg = PollConfig::from_env();
    if !cfg.enabled {
        tracing::info!("HubSpot 担当コンサルの定期読み取り: 無効 (HUBSPOT_CONSULTANT_POLL)");
        return;
    }
    let Some(client) = client else {
        tracing::info!("HubSpot 担当コンサルの定期読み取り: 無効 (HUBSPOT_ACCESS_TOKEN 未設定)");
        return;
    };
    tracing::info!(
        interval_secs = cfg.interval.as_secs(),
        "HubSpot 担当コンサルの定期読み取り: 有効"
    );
    let bg = client.background();
    let runner = DealRunner::global();
    tokio::spawn(async move {
        let mut state = PollState::new(now_ms());
        loop {
            tokio::time::sleep(cfg.interval).await;
            match tick(&bg, &mut state, now_ms()).await {
                Ok(r) => {
                    if !r.changed.is_empty() || r.truncated {
                        tracing::info!(
                            modified = r.modified,
                            changed = r.changed.len(),
                            truncated = r.truncated,
                            "HubSpot 担当コンサルの定期読み取り: 担当の変わった取引を処理に回しました"
                        );
                    }
                    for id in r.changed {
                        runner.spawn(bg.clone(), id, "poll");
                    }
                }
                Err(e) => tracing::warn!(
                    error_kind = e.error_kind(),
                    status = upstream_status(&e),
                    "HubSpot 担当コンサルの定期読み取り: 失敗 (次の周回でやり直します)"
                ),
            }
        }
    });
}

#[cfg(test)]
#[path = "consultant_poll_tests.rs"]
mod tests;
