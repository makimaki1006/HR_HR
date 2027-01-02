//! 背景の worker (ADR-035)。`APO_JUDGE_ENABLED=1` のときだけ動く。
//!
//! 5 分おき (既定) に、アポ日確定のステージに直近 `APO_JUDGE_LOOKBACK_HOURS` 時間以内に入った取引で
//! `apo_ai_judged_at` がまだ空のものを Search で探し (ページを送って全部)、1 件ずつ
//! 取引に付いた電話と取引の担当者 (Contact) に付いた電話 → ステージに入った時刻 E の 24 時間前〜2 分後の
//! Zoom 純正連携の発信 → Zoom の文字起こし → MiniMax の判定 → 取引への書き込み、と進める。
//! ステージに入ってから `START_AFTER` (30 分) は判定を始めない (Call の作成・関連付け・録音の準備を待つ)。
//! 文字起こしがまだ無ければ次の周回に回し、ステージに入ってから `APO_JUDGE_WAIT_HOURS` 時間たっても取れなければ
//! 「文字起こしなし」を書いて終わる。HubSpot の呼び出しはすべて背景の優先度 (関所、§18)。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::{json, Value};

use super::judge::{included_turns, judge_apo, ApoJudgement, FailKind, JudgeFailure};
use super::trial::{self, ApoTrial};
use super::{ApoJudgeConfig, PROP_CALL_ID, PROP_GRADE, PROP_JUDGED_AT, PROP_REASON, PROP_SCORE};
use crate::crm::caller_metrics::flt;
use crate::crm::talk_review::judge::{Completer, MiniMaxJudge};
use crate::crm::talk_review::transcript::{extract_call_log_id, has_both_sides};
use crate::crm::talk_review::types::TalkTurn;
use crate::crm::talk_review::worker::GONE_AFTER;
use crate::crm::talk_review::zoom::{TranscriptSource, ZoomClient, ZoomError, REC_PREFIX};
use crate::hubspot::{HubSpotClient, HubSpotRecord};
use crate::AppState;

/// 録音 URL が Call に無いとき、通話履歴で探すまで待つ時間 (talk_review の `URL_GRACE` と同じ)
const URL_GRACE: chrono::Duration = chrono::Duration::hours(2);
/// ステージに入った時刻より少し後の電話まで候補にする (HubSpot の時刻のずれ)
const SLACK_MS: i64 = 120_000;
/// 候補の窓の始まり: ステージに入った時刻の 24 時間前から (トークの振り返りのアポのランクと同じ)
pub const BEFORE_MS: i64 = crate::crm::talk_review::apo_call::BEFORE_MS;
/// ステージに入ってからこの時間は判定を始めない (Call の作成・関連付け・録音の準備を待つ)
pub const START_AFTER: chrono::Duration = chrono::Duration::minutes(30);
/// 電話の候補を見る件数 (新しい順)
const MAX_CANDIDATES: usize = 3;
/// 答えの形が崩れて判定できなかったのが続いたら諦める回数
const MAX_JUDGE_FAILURES: u32 = 3;
/// 接続の失敗で判定できなかったのがこの回数になったら諦める (間隔は `retry_after`)。
/// 枠切れは取引ごとに数えない (全部の判定を休むだけ。取引は Search の範囲から外れるまで待つ)
pub const MAX_TRANSIENT_FAILURES: u32 = 12;
/// 1 周の中で接続の失敗がこの回数続いたら、その周回を打ち切る。
/// 応答が無いと 1 取引で最大約 15 分 (`complete_json` の 300 秒 × 3 回) かかる。
/// 1 回はその取引だけの失敗 (長い文字起こしで時間切れなど) のことがあるので次の取引へ進むが、
/// 別の取引で 2 回続けば MiniMax 側が止まっているとみなし、それ以上待たずに次の周回 (5 分後) に回す
pub const MAX_CONNECTION_FAILURES_PER_CYCLE: u32 = 2;
/// MiniMax の枠切れのとき、全部の判定を休む時間 (続けて枠切れなら倍々、`QUOTA_PAUSE_MAX` まで)
pub const QUOTA_PAUSE: chrono::Duration = chrono::Duration::minutes(30);
pub const QUOTA_PAUSE_MAX: chrono::Duration = chrono::Duration::hours(2);

/// 接続の失敗で判定できなかった取引を、次にやり直すまでの間 (n 回目の失敗のあと)。15・30・60 分、以降 2 時間
pub fn retry_after(n: u32) -> chrono::Duration {
    chrono::Duration::minutes(match n {
        0 | 1 => 15,
        2 => 30,
        3 => 60,
        _ => 120,
    })
}

/// 続けて n 回目の枠切れのあとに休む時間。30 分・60 分、以降 2 時間
pub fn quota_pause(streak: u32) -> chrono::Duration {
    let mut d = QUOTA_PAUSE;
    for _ in 1..streak {
        d = (d * 2).min(QUOTA_PAUSE_MAX);
    }
    d
}
/// 待ちになった取引を次に読み直すまでの間 (待ちの取引を周回のたびに読み直さない)
pub const RECHECK_AFTER: chrono::Duration = chrono::Duration::minutes(15);
/// 1 周に電話を読む取引の数の上限は、判定する数 (`APO_JUDGE_MAX_PER_CYCLE`) のこの倍
const READS_PER_JUDGE: usize = 2;
/// 取引の Search の 1 ページの件数 (HubSpot の上限) と、1 周に読むページの上限
pub const DEAL_PAGE: usize = 200;
const MAX_DEAL_PAGES: usize = 10;
/// Zoom 純正連携が作った Call の `hs_call_source`
const PLATFORM_SOURCE: &str = "INTEGRATIONS_PLATFORM";
/// 電話を読むときのプロパティ
const CALL_PROPS: [&str; 6] = [
    "hs_timestamp",
    "hs_call_duration",
    "hs_call_body",
    "hs_call_to_number",
    "hs_call_direction",
    "hs_call_source",
];

/// 文字起こしがないと書くときの区分の内部値
pub const GRADE_NO_TRANSCRIPT: &str = "no_transcript";
/// 判定が続けて失敗したときの区分の内部値
pub const GRADE_JUDGE_FAILED: &str = "judge_failed";

// ---------------------------------------------------------------------------
// HubSpot (テストで偽物に差し替える)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Deal {
    pub id: String,
    /// アポ日確定に入った時刻 (ミリ秒)。対象ステージのうち最も新しいもの
    pub entered_ms: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CallRef {
    pub id: String,
    pub ts_ms: i64,
    pub duration_ms: i64,
    pub body: String,
    pub to_number: Option<String>,
}

/// 取引に付いた電話 ∪ 取引の担当者に付いた電話 (Zoom 純正連携の発信だけ。時刻・長さで絞る前)
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DealCalls {
    /// 取引に担当者 (Contact) が付いているか
    pub has_contacts: bool,
    pub calls: Vec<CallRef>,
}

pub trait ApoHubSpot: Send + Sync {
    /// 対象の取引を全部 (ページを送って)
    fn find_deals(
        &self,
        stages: &[String],
        since_ms: i64,
    ) -> impl Future<Output = Result<Vec<Deal>, String>> + Send;

    fn deal_calls(&self, deal_id: &str) -> impl Future<Output = Result<DealCalls, String>> + Send;

    fn write(
        &self,
        deal_id: &str,
        props: BTreeMap<String, Option<String>>,
    ) -> impl Future<Output = Result<(), String>> + Send;
}

fn time_ms(v: &Value) -> Option<i64> {
    match v {
        Value::String(s) => s.parse().ok().or_else(|| {
            DateTime::parse_from_rfc3339(s)
                .ok()
                .map(|t| t.timestamp_millis())
        }),
        Value::Number(n) => n.as_i64(),
        _ => None,
    }
}

fn id_of(v: &Value) -> Option<String> {
    match v.get("id")? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

pub fn entered_prop(stage: &str) -> String {
    format!("hs_v2_date_entered_{stage}")
}

/// 対象ステージの検索。ステージごとに「入った時刻 ≧ since かつ judged_at が空」を OR でつなぐ。
/// `after` は前のページの `paging.next.after`
pub fn deal_search_body(stages: &[String], since_ms: i64, after: Option<&str>) -> Value {
    let groups: Vec<Value> = stages
        .iter()
        .map(|s| {
            json!({"filters": [
                flt(&entered_prop(s), "GTE", json!(since_ms.to_string())),
                {"propertyName": PROP_JUDGED_AT, "operator": "NOT_HAS_PROPERTY"},
            ]})
        })
        .collect();
    let mut props: Vec<String> = stages.iter().map(|s| entered_prop(s)).collect();
    props.push(PROP_JUDGED_AT.to_string());
    let mut body = json!({
        "filterGroups": groups,
        "properties": props,
        "sorts": [{"propertyName": "hs_object_id", "direction": "ASCENDING"}],
        "limit": DEAL_PAGE,
    });
    if let Some(a) = after {
        body["after"] = json!(a);
    }
    body
}

/// ページの合間に対象が増えると、同じ取引が 2 つのページに出ることがある。ID で 1 件にし、
/// ステージに入った時刻は新しい方を使う (最初に出た順は保つ)
pub fn unique_deals(deals: Vec<Deal>) -> Vec<Deal> {
    let mut at: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<Deal> = Vec::with_capacity(deals.len());
    for d in deals {
        match at.get(&d.id) {
            Some(&i) => out[i].entered_ms = out[i].entered_ms.max(d.entered_ms),
            None => {
                at.insert(d.id.clone(), out.len());
                out.push(d);
            }
        }
    }
    out
}

/// Search の応答の次のページの位置
pub fn next_after(v: &Value) -> Option<String> {
    match v.pointer("/paging/next/after")? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

pub fn parse_deals(v: &Value, stages: &[String]) -> Vec<Deal> {
    v.get("results")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|r| {
                    let id = id_of(r)?;
                    let entered_ms = stages
                        .iter()
                        .filter_map(|s| r.pointer("/properties")?.get(entered_prop(s)))
                        .filter_map(time_ms)
                        .max()?;
                    Some(Deal { id, entered_ms })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 読んだ Call のうち、Zoom 純正連携の発信だけ (トークの振り返りのアポのランクと同じ条件)
pub fn calls_from_records(recs: &[HubSpotRecord]) -> Vec<CallRef> {
    recs.iter()
        .filter_map(|r| {
            let get = |k: &str| {
                r.properties
                    .get(k)
                    .and_then(|v| v.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            };
            if get("hs_call_direction") != Some("OUTBOUND")
                || get("hs_call_source") != Some(PLATFORM_SOURCE)
            {
                return None;
            }
            Some(CallRef {
                id: r.id.clone(),
                ts_ms: time_ms(&json!(get("hs_timestamp")?))?,
                duration_ms: get("hs_call_duration")
                    .and_then(|d| time_ms(&json!(d)))
                    .unwrap_or(0),
                body: get("hs_call_body").unwrap_or("").to_string(),
                to_number: get("hs_call_to_number").map(str::to_string),
            })
        })
        .collect()
}

/// 判定に使う候補の電話: E − 24 時間〜E + 2 分 (両端を含む)・下限の長さ以上を、新しい順に `MAX_CANDIDATES` 本。
/// 同じ時刻は ID の順 (回によって並びが変わらないように)
pub fn candidates(calls: &[CallRef], entered_ms: i64, min_talk_sec: i64) -> Vec<&CallRef> {
    let window = entered_ms - BEFORE_MS..=entered_ms + SLACK_MS;
    let mut v: Vec<&CallRef> = calls
        .iter()
        .filter(|c| c.duration_ms >= min_talk_sec * 1000 && window.contains(&c.ts_ms))
        .collect();
    v.sort_by(|a, b| b.ts_ms.cmp(&a.ts_ms).then_with(|| a.id.cmp(&b.id)));
    v.truncate(MAX_CANDIDATES);
    v
}

impl ApoHubSpot for HubSpotClient {
    async fn find_deals(&self, stages: &[String], since_ms: i64) -> Result<Vec<Deal>, String> {
        let mut out = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..MAX_DEAL_PAGES {
            let v = self
                .search(
                    "deals",
                    deal_search_body(stages, since_ms, after.as_deref()),
                )
                .await
                .map_err(|e| format!("deal search: {e:?}"))?;
            out.extend(parse_deals(&v, stages));
            match next_after(&v) {
                // 位置が進まなければ打ち切る (同じページを読み続けない)
                Some(a) if after.as_deref() != Some(a.as_str()) => after = Some(a),
                _ => return Ok(unique_deals(out)),
            }
        }
        tracing::warn!(
            pages = MAX_DEAL_PAGES,
            deals = out.len(),
            "apo judge: deal search stopped at the page limit"
        );
        Ok(unique_deals(out))
    }

    async fn deal_calls(&self, deal_id: &str) -> Result<DealCalls, String> {
        let err = |e| format!("deal calls: {e:?}");
        let ids = [deal_id.to_string()];
        let direct = self
            .batch_associations("deals", "calls", &ids)
            .await
            .map_err(err)?;
        let contacts = self
            .batch_associations("deals", "contacts", &ids)
            .await
            .map_err(err)?;
        let contact_ids: Vec<String> = contacts
            .values()
            .flatten()
            .map(|r| r.id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let indirect = if contact_ids.is_empty() {
            Default::default()
        } else {
            self.batch_associations("contacts", "calls", &contact_ids)
                .await
                .map_err(err)?
        };
        let call_ids: Vec<String> = direct
            .values()
            .chain(indirect.values())
            .flatten()
            .map(|r| r.id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let recs = if call_ids.is_empty() {
            Vec::new()
        } else {
            self.batch_read("calls", &call_ids, &CALL_PROPS)
                .await
                .map_err(err)?
        };
        Ok(DealCalls {
            has_contacts: !contact_ids.is_empty(),
            calls: calls_from_records(&recs),
        })
    }

    async fn write(
        &self,
        deal_id: &str,
        props: BTreeMap<String, Option<String>>,
    ) -> Result<(), String> {
        self.patch_object("deals", deal_id, &props)
            .await
            .map(|_| ())
            .map_err(|e| format!("patch: {e:?}"))
    }
}

// ---------------------------------------------------------------------------
// 1 件の処理
// ---------------------------------------------------------------------------

/// 取引に書く結果
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Scored {
        j: ApoJudgement,
        call_id: String,
        /// 判定に使った電話の時刻 (ミリ秒)。書き込みには使わない (書き込まない運転の記録用)
        call_ms: i64,
        /// 判定に使った文字起こしの発言数・文字数 (同上)
        turns: usize,
        chars: usize,
    },
    NoTranscript(&'static str),
    JudgeFailed,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Verdict(Verdict),
    /// 次の周回でやり直す (理由の短い記号)
    Wait(&'static str),
    /// 判定できなかった (2 票そろわなかった。回数・間隔は呼び出し側が決める)
    JudgeError(JudgeFailure),
}

enum Fetched {
    Turns(Vec<TalkTurn>),
    /// まだ取れない (後で)
    NotYet,
    /// 取れない (録音が無い・消えた・文字起こしできない)
    Gone,
}

async fn fetch_turns<Z: TranscriptSource>(zoom: &Z, call: &CallRef, now: DateTime<Utc>) -> Fetched {
    let call_age = now - DateTime::<Utc>::from_timestamp_millis(call.ts_ms).unwrap_or(now);
    // Zoom の 404 は、通話から 1 日未満なら録音がまだできていないものとして待つ
    // (トークの振り返りの `GONE_AFTER` と同じ)。1 日以上なら録音が消えたとみなす
    let not_found = if call_age < GONE_AFTER {
        Fetched::NotYet
    } else {
        Fetched::Gone
    };
    let id = match extract_call_log_id(&call.body) {
        Some(id) => id,
        // Call Queue 経由の発信は URL が入らない。通話履歴から相手番号と時刻で探す
        None => {
            let Some(number) = call.to_number.as_deref() else {
                return Fetched::Gone;
            };
            match zoom.find_recording(number, call.ts_ms).await {
                Ok(Some(rec)) => format!("{REC_PREFIX}{rec}"),
                Ok(None) if call_age < URL_GRACE => return Fetched::NotYet,
                Ok(None) => return Fetched::Gone,
                Err(ZoomError::Gone) => return not_found,
                Err(ZoomError::Untranscribable) => return Fetched::Gone,
                Err(_) => return Fetched::NotYet,
            }
        }
    };
    match zoom.fetch(&id).await {
        Ok(turns) if has_both_sides(&turns) => Fetched::Turns(turns),
        // 営業しか話していない (留守電など)
        Ok(_) => Fetched::Gone,
        Err(ZoomError::Gone) => not_found,
        Err(ZoomError::Untranscribable) => Fetched::Gone,
        Err(_) => Fetched::NotYet,
    }
}

pub async fn process_deal<H: ApoHubSpot, Z: TranscriptSource, C: Completer>(
    hs: &H,
    zoom: &Z,
    judge: &C,
    cfg: &ApoJudgeConfig,
    deal: &Deal,
    now: DateTime<Utc>,
) -> Outcome {
    let entered = DateTime::<Utc>::from_timestamp_millis(deal.entered_ms).unwrap_or(now);
    let past_deadline = now - entered >= cfg.wait;
    // 取れない理由。期限前なら待ち、期限を過ぎていれば「文字起こしなし」で終わる
    let not_yet = |why: &'static str| {
        if past_deadline {
            Outcome::Verdict(Verdict::NoTranscript(why))
        } else {
            Outcome::Wait(why)
        }
    };
    let dc = match hs.deal_calls(&deal.id).await {
        Ok(c) => c,
        Err(e) => {
            tracing::info!(deal = %deal.id, error = %e, "apo judge: calls failed");
            return not_yet("hubspot_error");
        }
    };
    if !dc.has_contacts && dc.calls.is_empty() {
        return not_yet("no_contact");
    }
    let cands = candidates(&dc.calls, deal.entered_ms, cfg.min_talk_sec);
    if cands.is_empty() {
        return not_yet("no_call");
    }
    let mut found: Option<(&CallRef, Vec<TalkTurn>)> = None;
    for call in cands {
        match fetch_turns(zoom, call, now).await {
            Fetched::Turns(t) => {
                found = Some((call, t));
                break;
            }
            // 新しい電話がまだ処理中なら、古い電話に切り替えず待つ。
            // 待つ上限 (`APO_JUDGE_WAIT_HOURS`) を過ぎたら、まだの電話 (1 日未満の 404 を含む) は飛ばして古い電話も見る
            Fetched::NotYet if !past_deadline => return Outcome::Wait("transcript_not_ready"),
            Fetched::NotYet | Fetched::Gone => continue,
        }
    }
    let Some((call, turns)) = found else {
        return Outcome::Verdict(Verdict::NoTranscript("transcript_unavailable"));
    };
    // 渡す範囲 (前から `MAX_TRANSCRIPT_CHARS` 字) に先方の発言が無いときは判定しない
    // (最初の発言 1 つが長すぎるなど。営業の発言だけで判定すると、条件が全部「ない」になる)
    if !included_turns(&turns)
        .iter()
        .any(|t| t.speaker == "customer")
    {
        return Outcome::Verdict(Verdict::NoTranscript("transcript_too_long"));
    }
    match judge_apo(judge, &turns).await {
        Ok(j) => Outcome::Verdict(Verdict::Scored {
            j,
            call_id: call.id.clone(),
            call_ms: call.ts_ms,
            turns: turns.len(),
            chars: turns.iter().map(|t| t.text.chars().count()).sum(),
        }),
        Err(f) => Outcome::JudgeError(f),
    }
}

fn no_transcript_text(why: &str) -> &'static str {
    match why {
        "no_contact" => "取引に関連する担当者が見つかりませんでした",
        "no_call" => "アポ日確定より前の発信の記録が見つかりませんでした",
        "transcript_unavailable" => "発信の録音・文字起こしを取得できませんでした",
        "transcript_too_long" => {
            "文字起こしの最初の発言が長すぎて、先方の発言を判定に渡せませんでした"
        }
        _ => "文字起こしを取得できませんでした",
    }
}

/// 書き込むプロパティ。`judged_at` は書き込みの時刻 (これが判定済みの印)
pub fn props_for(v: &Verdict, now: DateTime<Utc>) -> BTreeMap<String, Option<String>> {
    let mut m: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut set = |k: &str, val: String| {
        m.insert(k.to_string(), Some(val));
    };
    match v {
        Verdict::Scored { j, call_id, .. } => {
            set(PROP_SCORE, j.score.to_string());
            set(PROP_GRADE, j.grade.value().to_string());
            set(PROP_REASON, j.reason_text());
            set(PROP_CALL_ID, call_id.clone());
        }
        Verdict::NoTranscript(why) => {
            set(PROP_GRADE, GRADE_NO_TRANSCRIPT.to_string());
            set(PROP_REASON, no_transcript_text(why).to_string());
        }
        Verdict::JudgeFailed => {
            set(PROP_GRADE, GRADE_JUDGE_FAILED.to_string());
            set(
                PROP_REASON,
                "判定を作れませんでした。電話の内容は取引のメモから確認してください".to_string(),
            );
        }
    }
    set(PROP_JUDGED_AT, now.timestamp_millis().to_string());
    m
}

/// 書き込まない運転の記録に足す項目。ID・時刻の差・真偽値・数だけで、文字起こしの中身・理由・名前・番号は持たない
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DryRunDetail {
    pub call_id: Option<String>,
    /// 電話の時刻 − ステージに入った時刻 (分、切り捨て)。負ならステージに入る前の電話
    pub call_minus_entered_min: Option<i64>,
    pub budget: Option<bool>,
    pub timing: Option<bool>,
    pub decision_maker: Option<bool>,
    pub vacancy_reason: Option<bool>,
    pub competing: Option<bool>,
    /// 該当したアポ化しない層のキー (カンマ区切り、無ければ空)
    pub layers: Option<String>,
    pub turns: Option<u64>,
    pub chars: Option<u64>,
    /// 票の割れ方 (例 `budget:2/3 timing:0/3 ...`)
    pub votes: Option<String>,
    /// 失敗した回の種類 (例 `shape:1`。無ければ空)
    pub vote_failures: Option<String>,
    /// 根拠の発言番号が合わず「ない」と数え直した数
    pub evidence_dropped: Option<u64>,
    /// MiniMax を呼んだ回数
    pub minimax_calls: Option<u64>,
}

pub fn dry_run_detail(v: &Verdict, entered_ms: i64) -> DryRunDetail {
    let Verdict::Scored {
        j,
        call_id,
        call_ms,
        turns,
        chars,
    } = v
    else {
        return DryRunDetail::default();
    };
    let cond = |k: &str| j.conditions.iter().find(|c| c.key == k).map(|c| c.present);
    DryRunDetail {
        call_id: Some(call_id.clone()),
        call_minus_entered_min: Some((call_ms - entered_ms).div_euclid(60_000)),
        budget: cond("budget"),
        timing: cond("timing"),
        decision_maker: cond("decision_maker"),
        vacancy_reason: cond("vacancy_reason"),
        competing: cond("competing"),
        layers: Some(j.excluded_keys.join(",")),
        turns: Some(*turns as u64),
        chars: Some(*chars as u64),
        votes: Some(j.tally.votes_text()),
        vote_failures: Some(j.tally.failures_text()),
        evidence_dropped: Some(u64::from(j.tally.dropped)),
        minimax_calls: Some(u64::from(j.tally.calls)),
    }
}

// ---------------------------------------------------------------------------
// 周回
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct Cycle {
    /// 書き込み済み (または dry-run で判定済み) の取引。Search の反映遅れで二度判定しない
    done: HashSet<String>,
    /// 判定は済んだが書き込みに失敗したもの。次の周回で書き込みだけやり直す (再判定しない)
    unwritten: HashMap<String, Verdict>,
    /// 答えの形が崩れて判定できなかった回数
    judge_failures: HashMap<String, u32>,
    /// 接続の失敗で判定できなかった回数 (枠切れは数えない)
    transient_failures: HashMap<String, u32>,
    /// 待ちになった取引と、次に読み直してよい時刻 (`RECHECK_AFTER` / `retry_after` の後)
    next_check: HashMap<String, DateTime<Utc>>,
    /// MiniMax の枠切れで、全部の判定を休む終わりの時刻
    quota_until: Option<DateTime<Utc>>,
    /// 続けて枠切れになった回数 (判定できたら 0 に戻す)
    quota_streak: u32,
    /// この周回で出た結果 (「試しの判定」として控える分。呼び出し側が取り出す)
    pub(super) trials: Vec<ApoTrial>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct CycleStats {
    pub found: usize,
    pub written: usize,
    pub waiting: usize,
}

impl Cycle {
    pub async fn run_once<H: ApoHubSpot, Z: TranscriptSource, C: Completer>(
        &mut self,
        hs: &H,
        zoom: &Z,
        judge: &C,
        cfg: &ApoJudgeConfig,
        now: DateTime<Utc>,
    ) -> Result<CycleStats, String> {
        // メモリ計測: アポの自動判定の周回 (5 分おき)
        let _task = crate::mem_watch::task("apo_judge.cycle");
        let since = (now - cfg.lookback).timestamp_millis();
        let deals = hs.find_deals(&cfg.stages, since).await?;
        let mut stats = CycleStats {
            found: deals.len(),
            ..Default::default()
        };
        let start_before = (now - START_AFTER).timestamp_millis();
        // 古い待ちの記録は捨てる (Search から外れた取引の分)
        self.next_check
            .retain(|_, t| *t > now - chrono::Duration::days(1));
        let max_judged = cfg.max_per_cycle.max(1);
        let max_reads = max_judged * READS_PER_JUDGE;
        // 判定まで進んだ取引 (MiniMax を呼んだ・書き込みをやり直した) の数。待ちは数えない
        let mut judged = 0;
        // 電話を読んだ取引の数 (待ちも数える。HubSpot・Zoom の呼び出しの歯止め)
        let mut reads = 0;
        // 1 周の中で同じ取引を 2 回扱わない
        let mut seen: HashSet<String> = HashSet::new();
        // やり直し待ちの取引は後ろへ回し、新しいアポを先に判定する (並びはそれぞれ保つ)
        let (fresh, retries): (Vec<Deal>, Vec<Deal>) = deals.into_iter().partition(|d| {
            !self.judge_failures.contains_key(&d.id) && !self.transient_failures.contains_key(&d.id)
        });
        let mut paused = self.quota_until.is_some_and(|t| t > now);
        // この周回で続けて接続の失敗になった数 (MiniMax が答えたら 0 に戻す)
        let mut connection_streak = 0u32;
        for deal in fresh.into_iter().chain(retries) {
            // MiniMax が続けて答えない周回は、残りの取引を次の周回に回す
            if connection_streak >= MAX_CONNECTION_FAILURES_PER_CYCLE {
                tracing::warn!(
                    failures = connection_streak,
                    "apo judge: MiniMax not answering; ending this cycle"
                );
                break;
            }
            if self.done.contains(&deal.id) || !seen.insert(deal.id.clone()) {
                continue;
            }
            // ステージに入って間もない取引は、HubSpot を読まずに次の周回へ (1 周の上限にも数えない)
            if deal.entered_ms > start_before {
                stats.waiting += 1;
                continue;
            }
            // 待ちになった取引は `RECHECK_AFTER` たつまで読み直さない
            if self.next_check.get(&deal.id).is_some_and(|t| *t > now) {
                stats.waiting += 1;
                continue;
            }
            // 枠切れで休んでいる間は MiniMax を呼ばないので、電話も読まない (書き込みのやり直しだけ進める)
            if paused && !self.unwritten.contains_key(&deal.id) {
                stats.waiting += 1;
                continue;
            }
            if judged >= max_judged {
                break;
            }
            let verdict = if let Some(v) = self.unwritten.remove(&deal.id) {
                judged += 1;
                v
            } else {
                if reads >= max_reads {
                    break;
                }
                reads += 1;
                match process_deal(hs, zoom, judge, cfg, &deal, now).await {
                    Outcome::Verdict(v) => {
                        self.next_check.remove(&deal.id);
                        self.transient_failures.remove(&deal.id);
                        if matches!(v, Verdict::Scored { .. }) {
                            self.quota_streak = 0;
                            connection_streak = 0;
                        }
                        judged += 1;
                        v
                    }
                    Outcome::Wait(why) => {
                        tracing::debug!(deal = %deal.id, why, "apo judge: waiting");
                        self.next_check.insert(deal.id.clone(), now + RECHECK_AFTER);
                        stats.waiting += 1;
                        continue;
                    }
                    Outcome::JudgeError(f) => {
                        self.next_check.remove(&deal.id);
                        judged += 1;
                        tracing::info!(
                            deal = %deal.id,
                            kind = f.kind.key(),
                            vote_failures = %f.tally.failures_text(),
                            votes = f.tally.votes,
                            minimax_calls = f.tally.calls,
                            "apo judge: could not judge"
                        );
                        let give_up = match f.kind {
                            // 答えの形が崩れた: 次の周回でやり直し、続けて MAX_JUDGE_FAILURES 回で諦める
                            FailKind::Shape => {
                                connection_streak = 0;
                                let n = self.judge_failures.entry(deal.id.clone()).or_default();
                                *n += 1;
                                *n >= MAX_JUDGE_FAILURES
                            }
                            // 枠切れ: 取引ごとには数えず、全部の判定を休む (取引は Search の範囲から外れるまで待つ)
                            FailKind::Quota => {
                                self.quota_streak += 1;
                                let until = now + quota_pause(self.quota_streak);
                                tracing::warn!(
                                    pause_min = (until - now).num_minutes(),
                                    streak = self.quota_streak,
                                    "apo judge: MiniMax quota; pausing judgements"
                                );
                                self.quota_until = Some(until);
                                paused = true;
                                false
                            }
                            // 接続: 判定の失敗には数えず、取引ごとに間をあけてやり直す
                            FailKind::Connection => {
                                connection_streak += 1;
                                let n = self.transient_failures.entry(deal.id.clone()).or_default();
                                *n += 1;
                                let n = *n;
                                self.next_check
                                    .insert(deal.id.clone(), now + retry_after(n));
                                n >= MAX_TRANSIENT_FAILURES
                            }
                        };
                        if !give_up {
                            stats.waiting += 1;
                            continue;
                        }
                        Verdict::JudgeFailed
                    }
                }
            };
            self.trials
                .push(ApoTrial::new(&deal.id, deal.entered_ms, &verdict, now));
            if cfg.dry_run {
                // 件数・区分・判定の材料の ID と真偽値だけログに出す (本文・理由は出さない)
                let (grade, score) = match &verdict {
                    Verdict::Scored { j, .. } => (j.grade.value(), Some(j.score)),
                    Verdict::NoTranscript(_) => (GRADE_NO_TRANSCRIPT, None),
                    Verdict::JudgeFailed => (GRADE_JUDGE_FAILED, None),
                };
                let d = dry_run_detail(&verdict, deal.entered_ms);
                tracing::info!(
                    deal = %deal.id,
                    grade,
                    ?score,
                    call_id = d.call_id.as_deref(),
                    call_minus_entered_min = d.call_minus_entered_min,
                    budget = d.budget,
                    timing = d.timing,
                    decision_maker = d.decision_maker,
                    vacancy_reason = d.vacancy_reason,
                    competing = d.competing,
                    layers = d.layers.as_deref(),
                    turns = d.turns,
                    chars = d.chars,
                    votes = d.votes.as_deref(),
                    vote_failures = d.vote_failures.as_deref(),
                    evidence_dropped = d.evidence_dropped,
                    minimax_calls = d.minimax_calls,
                    "apo judge (dry run): not written"
                );
                self.done.insert(deal.id);
                stats.written += 1;
                continue;
            }
            match hs.write(&deal.id, props_for(&verdict, now)).await {
                Ok(()) => {
                    if let Verdict::Scored { j, .. } = &verdict {
                        tracing::info!(
                            deal = %deal.id,
                            grade = j.grade.value(),
                            score = j.score,
                            votes = %j.tally.votes_text(),
                            vote_failures = %j.tally.failures_text(),
                            "apo judge: written"
                        );
                    }
                    self.judge_failures.remove(&deal.id);
                    self.transient_failures.remove(&deal.id);
                    self.done.insert(deal.id);
                    stats.written += 1;
                }
                Err(e) => {
                    tracing::warn!(deal = %deal.id, error = %e, "apo judge: write failed; will retry");
                    self.unwritten.insert(deal.id, verdict);
                }
            }
        }
        Ok(stats)
    }
}

/// 起動。`APO_JUDGE_ENABLED=1`・HubSpot・Zoom・MiniMax の設定がそろっていなければ何もしない
pub fn spawn_worker(state: Arc<AppState>) {
    let cfg = ApoJudgeConfig::from_env();
    if !cfg.enabled {
        return;
    }
    let Some(client) = state.crm_hubspot() else {
        tracing::warn!("apo judge: HubSpot が未接続のため起動しません");
        return;
    };
    let Some(zoom) = ZoomClient::from_env() else {
        tracing::warn!("apo judge: ZOOM_ACCOUNT_ID / ZOOM_CLIENT_ID / ZOOM_CLIENT_SECRET が未設定のため起動しません");
        return;
    };
    let Some(judge) = MiniMaxJudge::new(&cfg.minimax_base_url, &cfg.model) else {
        tracing::warn!("apo judge: MINIMAX_API_KEY が未設定のため起動しません");
        return;
    };
    tracing::info!(model = %cfg.model, stages = ?cfg.stages, dry_run = cfg.dry_run, "apo judge worker started");
    let bg = client.background();
    let audit = state.audit.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(90)).await;
        let mut cycle = Cycle::default();
        loop {
            match cycle.run_once(&bg, &*zoom, &judge, &cfg, Utc::now()).await {
                Ok(s) if s.found > 0 => {
                    tracing::info!(
                        found = s.found,
                        written = s.written,
                        waiting = s.waiting,
                        "apo judge cycle"
                    )
                }
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e, "apo judge cycle failed"),
            }
            trial::record(audit.as_ref(), std::mem::take(&mut cycle.trials)).await;
            tokio::time::sleep(cfg.interval).await;
        }
    });
}

// ---------------------------------------------------------------------------
// テスト
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crm::talk_review::judge::JudgeError;
    use crate::crm::talk_review::types::TalkTurn;
    use std::sync::Mutex;

    const NOW_MS: i64 = 1_790_000_000_000;

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp_millis(NOW_MS).unwrap()
    }

    fn cfg() -> ApoJudgeConfig {
        ApoJudgeConfig::from_lookup(|_| None)
    }

    fn good_json() -> Value {
        json!({
            "conditions": {
                "budget": {"present": true, "turn": 2, "quote": "月30万円"},
                "timing": {"present": true, "turn": 2, "quote": "来月から"},
                "decision_maker": {"present": true, "turn": 2, "quote": "社長です"},
                "vacancy_reason": {"present": true, "turn": 2, "quote": "退職"},
                "competing": {"present": false, "turn": null, "quote": null}
            },
            "excluded_layers": [],
            "reason": "予算と時期が具体的です。"
        })
    }

    type Written = (String, BTreeMap<String, Option<String>>);

    #[derive(Default)]
    struct FakeHs {
        deals: Vec<Deal>,
        has_contacts: bool,
        calls: Vec<CallRef>,
        /// 取引ごとの電話 (あればこちらを返す)
        calls_by_deal: HashMap<String, Vec<CallRef>>,
        written: Mutex<Vec<Written>>,
        fail_writes: Mutex<u32>,
        search_args: Mutex<Vec<(Vec<String>, i64)>>,
        /// 電話を読んだ取引
        call_reads: Mutex<Vec<String>>,
    }

    impl ApoHubSpot for FakeHs {
        async fn find_deals(&self, stages: &[String], since_ms: i64) -> Result<Vec<Deal>, String> {
            self.search_args
                .lock()
                .unwrap()
                .push((stages.to_vec(), since_ms));
            Ok(self.deals.clone())
        }
        async fn deal_calls(&self, id: &str) -> Result<DealCalls, String> {
            self.call_reads.lock().unwrap().push(id.to_string());
            Ok(DealCalls {
                has_contacts: self.has_contacts,
                calls: self.calls_by_deal.get(id).unwrap_or(&self.calls).clone(),
            })
        }
        async fn write(
            &self,
            id: &str,
            props: BTreeMap<String, Option<String>>,
        ) -> Result<(), String> {
            let mut f = self.fail_writes.lock().unwrap();
            if *f > 0 {
                *f -= 1;
                return Err("boom".into());
            }
            self.written.lock().unwrap().push((id.to_string(), props));
            Ok(())
        }
    }

    struct FakeZoom {
        /// 録音 URL の無い Call に対する通話履歴の答え
        recording: Result<Option<String>, ZoomError>,
        fetch: Result<Vec<TalkTurn>, ZoomError>,
        fetched: Mutex<Vec<String>>,
    }

    fn turns() -> Vec<TalkTurn> {
        vec![
            TalkTurn {
                n: 1,
                speaker: "rep".into(),
                text: "お世話になります".into(),
            },
            TalkTurn {
                n: 2,
                speaker: "customer".into(),
                text: "月30万円で来月から。社長です。退職の補充".into(),
            },
        ]
    }

    impl FakeZoom {
        fn ok() -> Self {
            Self {
                recording: Ok(Some("REC1".into())),
                fetch: Ok(turns()),
                fetched: Mutex::new(vec![]),
            }
        }
    }

    impl TranscriptSource for FakeZoom {
        async fn fetch(&self, id: &str) -> Result<Vec<TalkTurn>, ZoomError> {
            self.fetched.lock().unwrap().push(id.to_string());
            self.fetch.clone()
        }
        async fn find_recording(&self, _: &str, _: i64) -> Result<Option<String>, ZoomError> {
            self.recording.clone()
        }
    }

    /// 返す答えを順に並べた偽の MiniMax。最後の 1 つが答え (Ok) なら、それを何度でも返す (多数決の票の分)。
    /// 空なら「答えの形が崩れた」(`json`) を返す
    struct FakeJudge(Mutex<Vec<Result<Value, JudgeError>>>);
    impl Completer for FakeJudge {
        async fn complete(&self, _: &str) -> Result<Value, JudgeError> {
            let mut q = self.0.lock().unwrap();
            match q.len() {
                0 => Err(JudgeError::Transient("json".into())),
                1 if q[0].is_ok() => q[0].clone(),
                _ => q.remove(0),
            }
        }
    }

    fn quota_err() -> Result<Value, JudgeError> {
        Err(JudgeError::Transient("base_resp 2056".into()))
    }

    fn conn_err() -> Result<Value, JudgeError> {
        Err(JudgeError::Transient("http 503".into()))
    }

    fn call(id: &str, age_min: i64, secs: i64, body: &str) -> CallRef {
        CallRef {
            id: id.into(),
            ts_ms: NOW_MS - age_min * 60_000,
            duration_ms: secs * 1000,
            body: body.into(),
            to_number: Some("03-1234-5678".into()),
        }
    }

    fn url_body() -> String {
        "https://x/audio/play/1234/20261026-aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa".to_string()
    }

    fn deal(age_min: i64) -> Deal {
        Deal {
            id: "D1".into(),
            entered_ms: NOW_MS - age_min * 60_000,
        }
    }

    #[test]
    fn deal_search_asks_for_entered_in_window_and_no_judged_at() {
        let stages = vec!["111".to_string(), "222".to_string()];
        let b = deal_search_body(&stages, 1000, None);
        let groups = b["filterGroups"].as_array().unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(
            groups[0]["filters"][0],
            json!({"propertyName": "hs_v2_date_entered_111", "operator": "GTE", "value": "1000"})
        );
        assert_eq!(
            groups[1]["filters"][1],
            json!({"propertyName": "apo_ai_judged_at", "operator": "NOT_HAS_PROPERTY"})
        );
        // 1 ページは HubSpot の上限の 200 件。最初のページは位置を付けない
        assert_eq!(b["limit"], 200);
        assert!(b.get("after").is_none());
        let b = deal_search_body(&stages, 1000, Some("400"));
        assert_eq!(b["after"], "400");
    }

    #[test]
    fn next_page_position_is_read_from_paging() {
        assert_eq!(
            next_after(&json!({"paging": {"next": {"after": "200"}}})).as_deref(),
            Some("200")
        );
        assert_eq!(next_after(&json!({"results": []})), None);
        assert_eq!(
            next_after(&json!({"paging": {"next": {"after": ""}}})),
            None
        );
    }

    #[test]
    fn deals_take_the_latest_entered_time_and_skip_rows_without_one() {
        let stages = vec!["111".to_string(), "222".to_string()];
        let v = json!({"results": [
            {"id": "1", "properties": {"hs_v2_date_entered_111": "2026-10-26T01:00:00Z", "hs_v2_date_entered_222": "2026-10-26T03:00:00.000Z"}},
            {"id": "2", "properties": {"hs_v2_date_entered_111": "1790000000000"}},
            {"id": "3", "properties": {"hs_v2_date_entered_111": null}},
        ]});
        let d = parse_deals(&v, &stages);
        assert_eq!(d.len(), 2);
        assert_eq!(
            d[0].entered_ms,
            DateTime::parse_from_rfc3339("2026-10-26T03:00:00Z")
                .unwrap()
                .timestamp_millis()
        );
        assert_eq!(
            (d[1].id.as_str(), d[1].entered_ms),
            ("2", 1_790_000_000_000)
        );
    }

    fn rec(id: &str, props: &[(&str, &str)]) -> HubSpotRecord {
        HubSpotRecord {
            id: id.into(),
            properties: props
                .iter()
                .map(|(k, v)| (k.to_string(), Some(v.to_string())))
                .collect(),
            created_at: None,
            updated_at: None,
            archived: false,
        }
    }

    #[test]
    fn only_outbound_calls_from_the_zoom_integration_are_kept() {
        let base = |dir: &'static str, src: &'static str| {
            vec![
                ("hs_timestamp", "2026-10-26T01:00:00Z"),
                ("hs_call_duration", "95000"),
                ("hs_call_body", "b"),
                ("hs_call_to_number", " 03 "),
                ("hs_call_direction", dir),
                ("hs_call_source", src),
            ]
        };
        let recs = [
            rec("9", &base("OUTBOUND", "INTEGRATIONS_PLATFORM")),
            rec("8", &base("INBOUND", "INTEGRATIONS_PLATFORM")),
            rec("7", &base("OUTBOUND", "CRM_UI")),
            rec("6", &base("OUTBOUND", "")),
        ];
        let c = calls_from_records(&recs);
        assert_eq!(c.len(), 1);
        assert_eq!((c[0].id.as_str(), c[0].duration_ms), ("9", 95_000));
        assert_eq!(
            c[0].ts_ms,
            DateTime::parse_from_rfc3339("2026-10-26T01:00:00Z")
                .unwrap()
                .timestamp_millis()
        );
        assert_eq!(c[0].to_number.as_deref(), Some("03"));
        assert_eq!(c[0].body, "b");
    }

    #[test]
    fn candidates_are_from_24_hours_before_to_2_minutes_after_entering_newest_first() {
        let e = NOW_MS - 60 * 60_000;
        let at = |id: &str, offset_ms: i64, secs: i64| CallRef {
            id: id.into(),
            ts_ms: e + offset_ms,
            duration_ms: secs * 1000,
            body: String::new(),
            to_number: None,
        };
        let calls = vec![
            at("too_old", -BEFORE_MS - 1, 120),
            at("oldest_ok", -BEFORE_MS, 120),
            at("short", -60_000, 59),
            at("b", -120_000, 120),
            at("a", -120_000, 120),
            at("edge_after", 120_000, 120),
            at("too_late", 120_001, 120),
        ];
        let got: Vec<&str> = candidates(&calls, e, 60)
            .iter()
            .map(|c| c.id.as_str())
            .collect();
        // 新しい順、同じ時刻は ID の順、3 本まで
        assert_eq!(got, ["edge_after", "a", "b"]);
        let got: Vec<&str> = candidates(&calls[..2], e, 60)
            .iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(got, ["oldest_ok"]);
    }

    async fn run(
        hs: &FakeHs,
        zoom: &FakeZoom,
        replies: Vec<Result<Value, JudgeError>>,
        cfg: &ApoJudgeConfig,
        cycle: &mut Cycle,
    ) -> CycleStats {
        cycle
            .run_once(hs, zoom, &FakeJudge(Mutex::new(replies)), cfg, now())
            .await
            .unwrap()
    }

    fn hs_with(deals: Vec<Deal>, calls: Vec<CallRef>) -> FakeHs {
        FakeHs {
            deals,
            has_contacts: true,
            calls,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn judges_and_writes_the_properties_with_concrete_values() {
        let hs = hs_with(vec![deal(40)], vec![call("CALL9", 50, 120, &url_body())]);
        let zoom = FakeZoom::ok();
        let mut cycle = Cycle::default();
        let s = run(&hs, &zoom, vec![Ok(good_json())], &cfg(), &mut cycle).await;
        assert_eq!((s.found, s.written, s.waiting), (1, 1, 0));
        // Search は直近 72 時間・既定の 2 ステージ
        let (stages, since) = hs.search_args.lock().unwrap()[0].clone();
        assert_eq!(stages, vec!["52035886", "1095457875"]);
        assert_eq!(since, NOW_MS - 72 * 3_600_000);
        // URL から取った ID で文字起こしを取っている
        assert_eq!(
            zoom.fetched.lock().unwrap()[0],
            "20261026-aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa"
        );
        let w = hs.written.lock().unwrap();
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].0, "D1");
        let p = &w[0].1;
        assert_eq!(p["apo_ai_score"].as_deref(), Some("4"));
        assert_eq!(p["apo_ai_grade"].as_deref(), Some("attend"));
        assert_eq!(p["apo_ai_call_id"].as_deref(), Some("CALL9"));
        assert_eq!(
            p["apo_ai_judged_at"].as_deref(),
            Some(NOW_MS.to_string().as_str())
        );
        assert!(p["apo_ai_reason"]
            .as_deref()
            .unwrap()
            .starts_with("区分: 同席推奨 / 点数: 4/5\n○ 予算の金額の目安「月30万円」"));
        assert_eq!(p.len(), 5);
    }

    #[tokio::test]
    async fn an_already_written_deal_is_skipped_even_if_search_still_returns_it() {
        let hs = hs_with(vec![deal(40)], vec![call("C", 50, 120, &url_body())]);
        let zoom = FakeZoom::ok();
        let mut cycle = Cycle::default();
        run(&hs, &zoom, vec![Ok(good_json())], &cfg(), &mut cycle).await;
        // 二周目は判定も書き込みもしない (MiniMax の返事が空でも失敗しない)
        let s = run(&hs, &zoom, vec![], &cfg(), &mut cycle).await;
        assert_eq!((s.found, s.written), (1, 0));
        assert_eq!(hs.written.lock().unwrap().len(), 1);
        assert_eq!(zoom.fetched.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn transcript_not_ready_waits_then_gives_up_after_the_deadline() {
        let mut zoom = FakeZoom::ok();
        zoom.fetch = Err(ZoomError::NotReady);
        // ステージに入って 1 時間: 待つ
        let hs = hs_with(vec![deal(60)], vec![call("C", 70, 120, &url_body())]);
        let mut cycle = Cycle::default();
        let s = run(&hs, &zoom, vec![], &cfg(), &mut cycle).await;
        assert_eq!((s.waiting, s.written), (1, 0));
        assert!(hs.written.lock().unwrap().is_empty());
        // 7 時間: 「文字起こしなし」を書く (点数は書かない)
        let hs = hs_with(
            vec![deal(7 * 60)],
            vec![call("C", 8 * 60, 120, &url_body())],
        );
        let mut cycle = Cycle::default();
        let s = run(&hs, &zoom, vec![], &cfg(), &mut cycle).await;
        assert_eq!(s.written, 1);
        let w = hs.written.lock().unwrap();
        let p = &w[0].1;
        assert_eq!(p["apo_ai_grade"].as_deref(), Some("no_transcript"));
        assert_eq!(
            p["apo_ai_reason"].as_deref(),
            Some("発信の録音・文字起こしを取得できませんでした")
        );
        assert!(!p.contains_key("apo_ai_score"));
        assert!(p.contains_key("apo_ai_judged_at"));
    }

    #[tokio::test]
    async fn untranscribable_call_is_final_immediately() {
        let mut zoom = FakeZoom::ok();
        zoom.fetch = Err(ZoomError::Untranscribable);
        let hs = hs_with(vec![deal(40)], vec![call("C", 50, 120, &url_body())]);
        let mut cycle = Cycle::default();
        let s = run(&hs, &zoom, vec![], &cfg(), &mut cycle).await;
        assert_eq!(s.written, 1);
        assert_eq!(
            hs.written.lock().unwrap()[0].1["apo_ai_grade"].as_deref(),
            Some("no_transcript")
        );
    }

    #[tokio::test]
    async fn no_contact_or_no_call_waits_before_the_deadline() {
        let mut hs = hs_with(vec![deal(40)], vec![]);
        hs.has_contacts = false;
        let mut cycle = Cycle::default();
        let s = run(&hs, &FakeZoom::ok(), vec![], &cfg(), &mut cycle).await;
        assert_eq!((s.waiting, s.written), (1, 0));
        // 電話が無い (短すぎる電話だけ) 場合も同じ
        let hs = hs_with(vec![deal(40)], vec![call("C", 50, 30, &url_body())]);
        let mut cycle = Cycle::default();
        let s = run(&hs, &FakeZoom::ok(), vec![], &cfg(), &mut cycle).await;
        assert_eq!((s.waiting, s.written), (1, 0));
    }

    #[tokio::test]
    async fn call_without_url_uses_the_zoom_call_history_recording() {
        let hs = hs_with(vec![deal(300)], vec![call("C", 310, 120, "")]);
        let zoom = FakeZoom::ok();
        let mut cycle = Cycle::default();
        run(&hs, &zoom, vec![Ok(good_json())], &cfg(), &mut cycle).await;
        assert_eq!(zoom.fetched.lock().unwrap()[0], "rec:REC1");
        // 履歴にも無く、電話が 2 時間より新しければ待つ
        let mut zoom = FakeZoom::ok();
        zoom.recording = Ok(None);
        let hs = hs_with(vec![deal(40)], vec![call("C", 50, 120, "")]);
        let mut cycle = Cycle::default();
        let s = run(&hs, &zoom, vec![], &cfg(), &mut cycle).await;
        assert_eq!((s.waiting, s.written), (1, 0));
    }

    #[tokio::test]
    async fn only_rep_voice_is_not_judged() {
        let mut zoom = FakeZoom::ok();
        zoom.fetch = Ok(vec![turns()[0].clone()]);
        let hs = hs_with(vec![deal(40)], vec![call("C", 50, 120, &url_body())]);
        let mut cycle = Cycle::default();
        run(&hs, &zoom, vec![], &cfg(), &mut cycle).await;
        assert_eq!(
            hs.written.lock().unwrap()[0].1["apo_ai_grade"].as_deref(),
            Some("no_transcript")
        );
    }

    #[tokio::test]
    async fn judge_failures_are_retried_then_written_as_failed() {
        let hs = hs_with(vec![deal(40)], vec![call("C", 50, 120, &url_body())]);
        let zoom = FakeZoom::ok();
        let mut cycle = Cycle::default();
        for _ in 0..2 {
            let s = run(&hs, &zoom, vec![], &cfg(), &mut cycle).await;
            assert_eq!((s.waiting, s.written), (1, 0));
        }
        let s = run(&hs, &zoom, vec![], &cfg(), &mut cycle).await;
        assert_eq!(s.written, 1);
        assert_eq!(
            hs.written.lock().unwrap()[0].1["apo_ai_grade"].as_deref(),
            Some("judge_failed")
        );
    }

    #[tokio::test]
    async fn failed_write_is_retried_without_judging_again() {
        let hs = hs_with(vec![deal(40)], vec![call("C", 50, 120, &url_body())]);
        *hs.fail_writes.lock().unwrap() = 1;
        let zoom = FakeZoom::ok();
        let mut cycle = Cycle::default();
        let s = run(&hs, &zoom, vec![Ok(good_json())], &cfg(), &mut cycle).await;
        assert_eq!(s.written, 0);
        // 二周目: MiniMax の返事は空だが、保持した結果を書く
        let s = run(&hs, &zoom, vec![], &cfg(), &mut cycle).await;
        assert_eq!(s.written, 1);
        assert_eq!(
            hs.written.lock().unwrap()[0].1["apo_ai_score"].as_deref(),
            Some("4")
        );
        assert_eq!(zoom.fetched.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn dry_run_judges_but_never_writes() {
        let hs = hs_with(vec![deal(40)], vec![call("C", 50, 120, &url_body())]);
        let mut c = cfg();
        c.dry_run = true;
        let mut cycle = Cycle::default();
        let s = run(&hs, &FakeZoom::ok(), vec![Ok(good_json())], &c, &mut cycle).await;
        assert_eq!(s.written, 1);
        assert!(hs.written.lock().unwrap().is_empty());
        // 控えには、根拠の発言を別に持つ。根拠の文とログの形には発言を出さず、AI の理由の文は持たない
        let t = &cycle.trials[0];
        assert_eq!(
            t.met,
            ["budget", "timing", "decision_maker", "vacancy_reason"]
        );
        assert!(t.call_ms.is_some());
        let said: Vec<&str> = t.said().into_iter().map(|(_, q)| q).collect();
        assert_eq!(said, ["月30万円", "来月から", "社長です", "退職"]);
        let all = format!("{t:?}{}", t.basis().unwrap());
        for words in ["月30万円", "来月から", "社長です", "退職", "具体的"] {
            assert!(!all.contains(words), "{words}: {all}");
        }
    }

    #[tokio::test]
    async fn newest_call_not_ready_blocks_falling_back_to_an_older_one() {
        struct Z;
        impl TranscriptSource for Z {
            async fn fetch(&self, id: &str) -> Result<Vec<TalkTurn>, ZoomError> {
                if id.starts_with("20261026-bbbbbbbb") {
                    Err(ZoomError::NotReady)
                } else {
                    Ok(turns())
                }
            }
            async fn find_recording(&self, _: &str, _: i64) -> Result<Option<String>, ZoomError> {
                Ok(None)
            }
        }
        let newer = "https://x/audio/play/1/20261026-bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
        let hs = hs_with(
            vec![deal(40)],
            vec![
                call("NEW", 50, 120, newer),
                call("OLD", 60, 120, &url_body()),
            ],
        );
        let mut cycle = Cycle::default();
        let s = cycle
            .run_once(&hs, &Z, &FakeJudge(Mutex::new(vec![])), &cfg(), now())
            .await
            .unwrap();
        assert_eq!((s.waiting, s.written), (1, 0));
    }

    #[tokio::test]
    async fn a_deal_that_just_entered_the_stage_is_not_read_until_30_minutes_pass() {
        let hs = hs_with(vec![deal(29)], vec![call("C", 35, 120, &url_body())]);
        let zoom = FakeZoom::ok();
        let mut cycle = Cycle::default();
        let s = run(&hs, &zoom, vec![Ok(good_json())], &cfg(), &mut cycle).await;
        assert_eq!((s.found, s.written, s.waiting), (1, 0, 1));
        // HubSpot の電話も Zoom も読まない
        assert!(hs.call_reads.lock().unwrap().is_empty());
        assert!(zoom.fetched.lock().unwrap().is_empty());
        // 30 分を過ぎたら判定する
        let hs = hs_with(vec![deal(30)], vec![call("C", 35, 120, &url_body())]);
        let s = run(
            &hs,
            &zoom,
            vec![Ok(good_json())],
            &cfg(),
            &mut Cycle::default(),
        )
        .await;
        assert_eq!(s.written, 1);
    }

    #[tokio::test]
    async fn waiting_new_deals_do_not_use_up_the_per_cycle_limit() {
        let mut deals: Vec<Deal> = (0..5)
            .map(|i| Deal {
                id: format!("NEW{i}"),
                entered_ms: NOW_MS - 5 * 60_000,
            })
            .collect();
        deals.push(Deal {
            id: "OLD".into(),
            entered_ms: NOW_MS - 40 * 60_000,
        });
        let hs = hs_with(deals, vec![call("C", 50, 120, &url_body())]);
        let mut c = cfg();
        c.max_per_cycle = 1;
        let s = run(
            &hs,
            &FakeZoom::ok(),
            vec![Ok(good_json())],
            &c,
            &mut Cycle::default(),
        )
        .await;
        assert_eq!((s.written, s.waiting), (1, 5));
        assert_eq!(hs.written.lock().unwrap()[0].0, "OLD");
    }

    #[tokio::test]
    async fn zoom_404_on_a_call_younger_than_a_day_waits_instead_of_falling_back() {
        struct Z;
        impl TranscriptSource for Z {
            async fn fetch(&self, id: &str) -> Result<Vec<TalkTurn>, ZoomError> {
                if id.starts_with("20261026-bbbbbbbb") {
                    Err(ZoomError::Gone)
                } else {
                    Ok(turns())
                }
            }
            async fn find_recording(&self, _: &str, _: i64) -> Result<Option<String>, ZoomError> {
                Ok(None)
            }
        }
        let newer = "https://x/audio/play/1/20261026-bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
        // 期限 (6 時間) 前: 古い電話に移らず待つ
        let hs = hs_with(
            vec![deal(40)],
            vec![
                call("NEW", 50, 120, newer),
                call("OLD", 60, 120, &url_body()),
            ],
        );
        let s = Cycle::default()
            .run_once(
                &hs,
                &Z,
                &FakeJudge(Mutex::new(vec![Ok(good_json())])),
                &cfg(),
                now(),
            )
            .await
            .unwrap();
        assert_eq!((s.waiting, s.written), (1, 0));
        // 期限後: 1 日未満の 404 の電話は飛ばし、古い電話で判定する (待つ上限は延ばさない)
        let hs = hs_with(
            vec![deal(7 * 60)],
            vec![
                call("NEW", 7 * 60 + 10, 120, newer),
                call("OLD", 7 * 60 + 20, 120, &url_body()),
            ],
        );
        let s = Cycle::default()
            .run_once(
                &hs,
                &Z,
                &FakeJudge(Mutex::new(vec![Ok(good_json())])),
                &cfg(),
                now(),
            )
            .await
            .unwrap();
        assert_eq!(s.written, 1);
        assert_eq!(
            hs.written.lock().unwrap()[0].1["apo_ai_call_id"].as_deref(),
            Some("OLD")
        );
    }

    #[tokio::test]
    async fn zoom_404_on_a_call_older_than_a_day_is_gone() {
        let mut zoom = FakeZoom::ok();
        zoom.fetch = Err(ZoomError::Gone);
        // ステージに入って 1 時間、電話は 1 日と 10 分前 (窓の中)
        let hs = hs_with(
            vec![deal(60)],
            vec![call("C", 24 * 60 + 10, 120, &url_body())],
        );
        let s = run(&hs, &zoom, vec![], &cfg(), &mut Cycle::default()).await;
        assert_eq!(s.written, 1);
        assert_eq!(
            hs.written.lock().unwrap()[0].1["apo_ai_grade"].as_deref(),
            Some("no_transcript")
        );
    }

    #[tokio::test]
    async fn a_call_more_than_24_hours_before_entering_is_not_used() {
        // ステージに入った 24 時間と 1 分前の電話だけ: 期限前は待ち、期限後は「文字起こしなし」
        let hs = hs_with(
            vec![deal(40)],
            vec![call("C", 40 + 24 * 60 + 1, 120, &url_body())],
        );
        let zoom = FakeZoom::ok();
        let s = run(
            &hs,
            &zoom,
            vec![Ok(good_json())],
            &cfg(),
            &mut Cycle::default(),
        )
        .await;
        assert_eq!((s.waiting, s.written), (1, 0));
        let hs = hs_with(
            vec![deal(7 * 60)],
            vec![call("C", 7 * 60 + 24 * 60 + 1, 120, &url_body())],
        );
        run(
            &hs,
            &zoom,
            vec![Ok(good_json())],
            &cfg(),
            &mut Cycle::default(),
        )
        .await;
        let w = hs.written.lock().unwrap();
        assert_eq!(w[0].1["apo_ai_grade"].as_deref(), Some("no_transcript"));
        assert_eq!(
            w[0].1["apo_ai_reason"].as_deref(),
            Some("アポ日確定より前の発信の記録が見つかりませんでした")
        );
        assert!(zoom.fetched.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_call_attached_only_to_the_deal_is_judged() {
        let mut hs = hs_with(vec![deal(40)], vec![call("DIRECT", 50, 120, &url_body())]);
        hs.has_contacts = false;
        let s = run(
            &hs,
            &FakeZoom::ok(),
            vec![Ok(good_json())],
            &cfg(),
            &mut Cycle::default(),
        )
        .await;
        assert_eq!(s.written, 1);
        assert_eq!(
            hs.written.lock().unwrap()[0].1["apo_ai_call_id"].as_deref(),
            Some("DIRECT")
        );
    }

    fn deal_id(id: &str, age_min: i64) -> Deal {
        Deal {
            id: id.into(),
            entered_ms: NOW_MS - age_min * 60_000,
        }
    }

    fn reads_of(hs: &FakeHs, id: &str) -> usize {
        hs.call_reads
            .lock()
            .unwrap()
            .iter()
            .filter(|d| *d == id)
            .count()
    }

    #[tokio::test]
    async fn waiting_deals_do_not_use_up_the_per_cycle_judge_limit() {
        // 待ちの取引 (電話がまだ無い) が先に並んでも、後ろの取引を判定する
        let mut hs = hs_with(
            vec![deal_id("W1", 40), deal_id("W2", 40), deal_id("J", 40)],
            vec![],
        );
        hs.calls_by_deal
            .insert("J".into(), vec![call("C", 50, 120, &url_body())]);
        let mut c = cfg();
        // 判定は 2 件まで (直す前は待ちの 2 件で上限に届き、J を読まなかった)
        c.max_per_cycle = 2;
        let s = run(
            &hs,
            &FakeZoom::ok(),
            vec![Ok(good_json())],
            &c,
            &mut Cycle::default(),
        )
        .await;
        assert_eq!((s.written, s.waiting), (1, 2));
        assert_eq!(hs.written.lock().unwrap()[0].0, "J");
    }

    #[tokio::test]
    async fn waiting_deals_are_read_again_only_after_the_recheck_interval() {
        let hs = hs_with(vec![deal_id("W", 40)], vec![]);
        let zoom = FakeZoom::ok();
        let mut cycle = Cycle::default();
        let at = |minutes: i64| now() + chrono::Duration::minutes(minutes);
        let judge = FakeJudge(Mutex::new(vec![]));
        cycle
            .run_once(&hs, &zoom, &judge, &cfg(), at(0))
            .await
            .unwrap();
        assert_eq!(reads_of(&hs, "W"), 1);
        // 5 分後・14 分後の周回では読まない
        for m in [5, 14] {
            let s = cycle
                .run_once(&hs, &zoom, &judge, &cfg(), at(m))
                .await
                .unwrap();
            assert_eq!(s.waiting, 1);
            assert_eq!(reads_of(&hs, "W"), 1);
        }
        // 15 分たったら読み直す
        cycle
            .run_once(&hs, &zoom, &judge, &cfg(), at(15))
            .await
            .unwrap();
        assert_eq!(reads_of(&hs, "W"), 2);
    }

    #[tokio::test]
    async fn reads_per_cycle_are_capped_at_twice_the_judge_limit() {
        let deals: Vec<Deal> = (0..5).map(|i| deal_id(&format!("W{i}"), 40)).collect();
        let hs = hs_with(deals, vec![]);
        let mut c = cfg();
        c.max_per_cycle = 1;
        let mut cycle = Cycle::default();
        run(&hs, &FakeZoom::ok(), vec![], &c, &mut cycle).await;
        assert_eq!(hs.call_reads.lock().unwrap().len(), 2);
        // 次の周回は読み直しを待つ 2 件を飛ばし、残りから読む
        run(&hs, &FakeZoom::ok(), vec![], &c, &mut cycle).await;
        assert_eq!(*hs.call_reads.lock().unwrap(), vec!["W0", "W1", "W2", "W3"]);
    }

    #[tokio::test]
    async fn the_same_deal_is_handled_once_per_cycle_even_if_listed_twice() {
        // 待ちになる取引が 2 回並んでも、電話を読むのは 1 回
        let hs = hs_with(vec![deal_id("W", 40), deal_id("W", 40)], vec![]);
        let s = run(&hs, &FakeZoom::ok(), vec![], &cfg(), &mut Cycle::default()).await;
        assert_eq!(s.waiting, 1);
        assert_eq!(reads_of(&hs, "W"), 1);
    }

    #[test]
    fn duplicate_deals_across_pages_are_merged_by_id() {
        let d = |id: &str, ms: i64| Deal {
            id: id.into(),
            entered_ms: ms,
        };
        let got = unique_deals(vec![
            d("1", 10),
            d("2", 20),
            d("1", 30),
            d("3", 5),
            d("2", 1),
        ]);
        assert_eq!(got, vec![d("1", 30), d("2", 20), d("3", 5)]);
    }

    #[tokio::test]
    async fn quota_pauses_all_judging_then_resumes() {
        let mut hs = hs_with(
            vec![deal_id("A", 40), deal_id("B", 40)],
            vec![call("C", 50, 120, &url_body())],
        );
        hs.calls_by_deal.clear();
        let zoom = FakeZoom::ok();
        let mut cycle = Cycle::default();
        let at = |m: i64| now() + chrono::Duration::minutes(m);
        // A で枠切れ: 呼ぶのは 1 回でやめ、B の電話も読まない。判定の失敗にはしない
        let s = cycle
            .run_once(
                &hs,
                &zoom,
                &FakeJudge(Mutex::new(vec![quota_err()])),
                &cfg(),
                at(0),
            )
            .await
            .unwrap();
        assert_eq!((s.written, s.waiting), (0, 2));
        assert_eq!(*hs.call_reads.lock().unwrap(), vec!["A"]);
        // 休みの 30 分の間は何も読まない
        let good = || FakeJudge(Mutex::new(vec![Ok(good_json())]));
        let s = cycle
            .run_once(&hs, &zoom, &good(), &cfg(), at(29))
            .await
            .unwrap();
        assert_eq!((s.written, s.waiting), (0, 2));
        assert_eq!(hs.call_reads.lock().unwrap().len(), 1);
        // 明けたら両方判定する (枠切れは取引のやり直しに数えないので、並びはそのまま)
        let s = cycle
            .run_once(&hs, &zoom, &good(), &cfg(), at(30))
            .await
            .unwrap();
        assert_eq!(s.written, 2);
        assert_eq!(*hs.call_reads.lock().unwrap(), vec!["A", "A", "B"]);
        assert!(hs
            .written
            .lock()
            .unwrap()
            .iter()
            .all(|(_, p)| p["apo_ai_grade"].as_deref() == Some("attend")));
    }

    #[tokio::test]
    async fn quota_is_not_counted_as_a_failure_of_the_deal() {
        // 枠切れが何回続いても、その取引を「判定失敗」にしない (休みが明けるたびに試す)
        let hs = hs_with(
            vec![deal_id("A", 40)],
            vec![call("C", 50, 120, &url_body())],
        );
        let zoom = FakeZoom::ok();
        let mut cycle = Cycle::default();
        let mut t = now();
        for streak in 1..=(MAX_TRANSIENT_FAILURES + 3) {
            let s = cycle
                .run_once(
                    &hs,
                    &zoom,
                    &FakeJudge(Mutex::new(vec![quota_err()])),
                    &cfg(),
                    t,
                )
                .await
                .unwrap();
            assert_eq!(s.written, 0, "streak={streak}");
            t += quota_pause(streak);
        }
        assert!(hs.written.lock().unwrap().is_empty());
        assert_eq!(
            hs.call_reads.lock().unwrap().len() as u32,
            MAX_TRANSIENT_FAILURES + 3
        );
        // 枠が戻れば判定して書く
        let s = cycle
            .run_once(
                &hs,
                &zoom,
                &FakeJudge(Mutex::new(vec![Ok(good_json())])),
                &cfg(),
                t,
            )
            .await
            .unwrap();
        assert_eq!(s.written, 1);
        assert_eq!(
            hs.written.lock().unwrap()[0].1["apo_ai_grade"].as_deref(),
            Some("attend")
        );
    }

    #[tokio::test]
    async fn two_connection_failures_in_a_row_end_the_cycle() {
        let mut hs = hs_with(
            vec![deal_id("A", 40), deal_id("B", 40), deal_id("C", 40)],
            vec![call("X", 50, 120, &url_body())],
        );
        hs.calls_by_deal.clear();
        let zoom = FakeZoom::ok();
        let mut cycle = Cycle::default();
        let s = cycle
            .run_once(
                &hs,
                &zoom,
                &FakeJudge(Mutex::new(vec![conn_err(), conn_err(), conn_err()])),
                &cfg(),
                now(),
            )
            .await
            .unwrap();
        // A・B で続けて答えが無ければ、C は読まずに次の周回へ
        assert_eq!(*hs.call_reads.lock().unwrap(), vec!["A", "B"]);
        assert_eq!(s.written, 0);
        // 次の周回は、間をあけている A・B を飛ばして C から
        let s = cycle
            .run_once(
                &hs,
                &zoom,
                &FakeJudge(Mutex::new(vec![Ok(good_json())])),
                &cfg(),
                now() + chrono::Duration::minutes(5),
            )
            .await
            .unwrap();
        assert_eq!(*hs.call_reads.lock().unwrap(), vec!["A", "B", "C"]);
        assert_eq!(s.written, 1);
    }

    #[tokio::test]
    async fn one_connection_failure_does_not_end_the_cycle() {
        let mut hs = hs_with(
            vec![deal_id("A", 40), deal_id("B", 40)],
            vec![call("X", 50, 120, &url_body())],
        );
        hs.calls_by_deal.clear();
        let zoom = FakeZoom::ok();
        let s = run(
            &hs,
            &zoom,
            vec![conn_err(), Ok(good_json())],
            &cfg(),
            &mut Cycle::default(),
        )
        .await;
        assert_eq!(*hs.call_reads.lock().unwrap(), vec!["A", "B"]);
        assert_eq!(s.written, 1);
    }

    #[tokio::test]
    async fn a_transcript_whose_first_turn_is_too_long_is_not_judged() {
        // 営業の最初の発言 1 つで上限を超え、先方の発言を渡せない
        let hs = hs_with(vec![deal(40)], vec![call("C", 50, 120, &url_body())]);
        let mut zoom = FakeZoom::ok();
        zoom.fetch = Ok(vec![
            TalkTurn {
                n: 1,
                speaker: "rep".into(),
                text: "あ".repeat(super::super::judge::MAX_TRANSCRIPT_CHARS + 10),
            },
            TalkTurn {
                n: 2,
                speaker: "customer".into(),
                text: "月30万円で来月から".into(),
            },
        ]);
        let judge = FakeJudge(Mutex::new(vec![Ok(good_json())]));
        let out = process_deal(&hs, &zoom, &judge, &cfg(), &deal(40), now()).await;
        assert!(matches!(
            out,
            Outcome::Verdict(Verdict::NoTranscript("transcript_too_long"))
        ));
        // 先方の最初の発言が長いときは、切って判定する
        zoom.fetch = Ok(vec![
            TalkTurn {
                n: 1,
                speaker: "customer".into(),
                text: "い".repeat(super::super::judge::MAX_TRANSCRIPT_CHARS + 10),
            },
            TalkTurn {
                n: 2,
                speaker: "rep".into(),
                text: "はい".into(),
            },
        ]);
        let out = process_deal(&hs, &zoom, &judge, &cfg(), &deal(40), now()).await;
        assert!(matches!(out, Outcome::Verdict(Verdict::Scored { .. })));
    }

    #[test]
    fn quota_pauses_double_up_to_two_hours_and_retries_back_off() {
        assert_eq!(quota_pause(1).num_minutes(), 30);
        assert_eq!(quota_pause(2).num_minutes(), 60);
        assert_eq!(quota_pause(3).num_minutes(), 120);
        assert_eq!(quota_pause(9).num_minutes(), 120);
        let m: Vec<i64> = (1..=5).map(|n| retry_after(n).num_minutes()).collect();
        assert_eq!(m, [15, 30, 60, 120, 120]);
    }

    #[tokio::test]
    async fn connection_errors_back_off_and_give_up_only_after_the_limit() {
        let hs = hs_with(
            vec![deal_id("A", 40)],
            vec![call("C", 50, 120, &url_body())],
        );
        let zoom = FakeZoom::ok();
        let mut cycle = Cycle::default();
        let errs = || FakeJudge(Mutex::new(vec![conn_err(), conn_err(), conn_err()]));
        let mut t = now();
        cycle
            .run_once(&hs, &zoom, &errs(), &cfg(), t)
            .await
            .unwrap();
        assert_eq!(hs.call_reads.lock().unwrap().len(), 1);
        // 15 分たつまでは読み直さない
        let s = cycle
            .run_once(
                &hs,
                &zoom,
                &errs(),
                &cfg(),
                t + chrono::Duration::minutes(14),
            )
            .await
            .unwrap();
        assert_eq!((s.written, s.waiting), (0, 1));
        assert_eq!(hs.call_reads.lock().unwrap().len(), 1);
        // 上限の回数までは「判定失敗」にしない
        for n in 1..MAX_TRANSIENT_FAILURES {
            t += retry_after(n);
            let s = cycle
                .run_once(&hs, &zoom, &errs(), &cfg(), t)
                .await
                .unwrap();
            if n + 1 < MAX_TRANSIENT_FAILURES {
                assert_eq!(s.written, 0, "n={n}");
            } else {
                assert_eq!(s.written, 1);
            }
        }
        assert_eq!(
            hs.call_reads.lock().unwrap().len() as u32,
            MAX_TRANSIENT_FAILURES
        );
        assert_eq!(
            hs.written.lock().unwrap()[0].1["apo_ai_grade"].as_deref(),
            Some("judge_failed")
        );
    }

    #[tokio::test]
    async fn retries_wait_behind_new_appointments() {
        let mut hs = hs_with(
            vec![deal_id("R", 40)],
            vec![call("C", 50, 120, &url_body())],
        );
        let zoom = FakeZoom::ok();
        let mut c = cfg();
        c.max_per_cycle = 1;
        let mut cycle = Cycle::default();
        let errs = FakeJudge(Mutex::new(vec![conn_err(), conn_err(), conn_err()]));
        cycle.run_once(&hs, &zoom, &errs, &c, now()).await.unwrap();
        // R がやり直しの時刻になっても、後から来た F を先に判定する
        hs.deals = vec![deal_id("R", 40), deal_id("F", 40)];
        let t = now() + chrono::Duration::minutes(15);
        let s = cycle
            .run_once(
                &hs,
                &zoom,
                &FakeJudge(Mutex::new(vec![Ok(good_json())])),
                &c,
                t,
            )
            .await
            .unwrap();
        assert_eq!(s.written, 1);
        assert_eq!(hs.written.lock().unwrap()[0].0, "F");
    }

    #[tokio::test]
    async fn majority_votes_reach_the_written_reason() {
        let hs = hs_with(vec![deal(40)], vec![call("C", 50, 120, &url_body())]);
        let mut split = good_json();
        split["conditions"]["budget"] = json!({"present": false, "turn": null, "quote": null});
        let mut cycle = Cycle::default();
        run(
            &hs,
            &FakeZoom::ok(),
            vec![Ok(good_json()), Ok(split.clone()), Ok(split)],
            &cfg(),
            &mut cycle,
        )
        .await;
        let w = hs.written.lock().unwrap();
        // 予算は 1/3 なので採らない: 3 点で同席推奨
        assert_eq!(w[0].1["apo_ai_score"].as_deref(), Some("3"));
        assert_eq!(w[0].1["apo_ai_grade"].as_deref(), Some("attend"));
    }

    #[test]
    fn dry_run_detail_has_ids_flags_and_counts_but_no_text() {
        use super::super::judge::{decide, parse_vote};
        let t = turns();
        let a = json!({
            "conditions": {
                "budget": {"present": true, "turn": 2, "quote": "月30万円"},
                "timing": {"present": false, "turn": null, "quote": null},
                "decision_maker": {"present": true, "turn": 2, "quote": "社長です"},
                "vacancy_reason": {"present": false, "turn": null, "quote": null},
                // 営業の発言を根拠にしたので数えない
                "competing": {"present": true, "turn": 1, "quote": null}
            },
            "excluded_layers": [{"layer": "no_issue", "turn": 2}, {"layer": "hq_managed", "turn": 2}],
            "reason": "理由の文"
        });
        let mut b = a.clone();
        b["conditions"]["decision_maker"] = json!({"present": false, "turn": null, "quote": null});
        let votes = vec![
            parse_vote(&a, &t).unwrap(),
            parse_vote(&a, &t).unwrap(),
            parse_vote(&b, &t).unwrap(),
        ];
        let j = decide(&votes, "src", 3, vec![]);
        let e = NOW_MS - 40 * 60_000;
        let v = Verdict::Scored {
            j,
            call_id: "CALL9".into(),
            call_ms: e - 90 * 60_000 - 1,
            turns: 12,
            chars: 345,
        };
        let d = dry_run_detail(&v, e);
        assert_eq!(
            d,
            DryRunDetail {
                call_id: Some("CALL9".into()),
                // 切り捨てなので 90 分 1 ミリ秒前は −91
                call_minus_entered_min: Some(-91),
                budget: Some(true),
                timing: Some(false),
                decision_maker: Some(true),
                vacancy_reason: Some(false),
                competing: Some(false),
                // LAYERS の順
                layers: Some("hq_managed,no_issue".into()),
                turns: Some(12),
                chars: Some(345),
                votes: Some("budget:3/3 timing:0/3 decision_maker:2/3 vacancy_reason:0/3 competing:0/3 hq_managed:3/3 no_issue:3/3".into()),
                vote_failures: Some(String::new()),
                evidence_dropped: Some(3),
                minimax_calls: Some(3),
            }
        );
        // 文字起こしなし・判定失敗は何も足さない
        assert_eq!(
            dry_run_detail(&Verdict::NoTranscript("no_call"), e),
            DryRunDetail::default()
        );
        assert_eq!(
            dry_run_detail(&Verdict::JudgeFailed, e),
            DryRunDetail::default()
        );
    }

    #[tokio::test]
    async fn scored_verdict_keeps_the_call_time_and_transcript_size() {
        let hs = hs_with(vec![deal(40)], vec![call("C", 50, 120, &url_body())]);
        let out = process_deal(
            &hs,
            &FakeZoom::ok(),
            &FakeJudge(Mutex::new(vec![Ok(good_json())])),
            &cfg(),
            &deal(40),
            now(),
        )
        .await;
        let Outcome::Verdict(Verdict::Scored {
            call_ms,
            turns,
            chars,
            ..
        }) = out
        else {
            panic!("{out:?}");
        };
        assert_eq!(call_ms, NOW_MS - 50 * 60_000);
        assert_eq!(turns, 2);
        assert_eq!(
            chars,
            "お世話になります".chars().count()
                + "月30万円で来月から。社長です。退職の補充".chars().count()
        );
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use crate::hubspot::ClientOptions;
    use axum::{
        extract::{Path, State},
        routing::post,
        Json, Router,
    };
    use std::sync::Mutex;

    #[derive(Default)]
    struct Seen {
        afters: Mutex<Vec<Option<String>>>,
        hits: Mutex<usize>,
    }

    async fn serve(app: Router) -> HubSpotClient {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        HubSpotClient::new("fake-test-key".into(), &url, ClientOptions::default()).unwrap()
    }

    async fn deal_search(State(s): State<Arc<Seen>>, Json(body): Json<Value>) -> Json<Value> {
        let after = body
            .get("after")
            .and_then(Value::as_str)
            .map(str::to_string);
        s.afters.lock().unwrap().push(after.clone());
        let start: usize = after.as_deref().map_or(0, |a| a.parse().unwrap());
        // 全部で 250 件 (以前の 1 回 60 件の上限を超える)
        let end = (start + 200).min(250);
        let mut results: Vec<Value> = (start..end)
            .map(|i| json!({"id": (1000 + i).to_string(), "properties": {"hs_v2_date_entered_111": "1790000000000"}}))
            .collect();
        // ページの合間に対象が増えると、前のページの取引がもう一度出る
        if start > 0 {
            results.push(
                json!({"id": "1000", "properties": {"hs_v2_date_entered_111": "1790000000000"}}),
            );
        }
        let mut v = json!({"total": 250, "results": results});
        if end < 250 {
            v["paging"] = json!({"next": {"after": end.to_string()}});
        }
        Json(v)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn deal_search_reads_every_page() {
        let seen = Arc::new(Seen::default());
        let client = serve(
            Router::new()
                .route("/crm/v3/objects/deals/search", post(deal_search))
                .with_state(seen.clone()),
        )
        .await;
        let deals = client.find_deals(&["111".into()], 0).await.unwrap();
        assert_eq!(deals.len(), 250);
        assert_eq!(deals[249].id, "1249");
        assert_eq!(
            *seen.afters.lock().unwrap(),
            vec![None, Some("200".to_string())]
        );
    }

    async fn stuck_search(State(s): State<Arc<Seen>>, Json(_): Json<Value>) -> Json<Value> {
        *s.hits.lock().unwrap() += 1;
        Json(
            json!({"results": [{"id": "1", "properties": {"hs_v2_date_entered_111": "1"}}],
                    "paging": {"next": {"after": "same"}}}),
        )
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn deal_search_stops_when_the_position_does_not_move() {
        let seen = Arc::new(Seen::default());
        let client = serve(
            Router::new()
                .route("/crm/v3/objects/deals/search", post(stuck_search))
                .with_state(seen.clone()),
        )
        .await;
        let deals = client.find_deals(&["111".into()], 0).await.unwrap();
        assert_eq!(*seen.hits.lock().unwrap(), 2);
        // 2 ページとも同じ取引なので 1 件
        assert_eq!(deals.len(), 1);
    }

    async fn associations(
        Path((from, to)): Path<(String, String)>,
        Json(body): Json<Value>,
    ) -> Json<Value> {
        let results: Vec<_> = body["inputs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                let id = i["id"].as_str().unwrap();
                let targets: &[&str] = match (from.as_str(), to.as_str(), id) {
                    ("deals", "calls", "801") => &["901"],
                    ("deals", "contacts", "801") => &["701"],
                    ("contacts", "calls", "701") => &["901", "902", "903"],
                    _ => &[],
                };
                let to: Vec<_> = targets
                    .iter()
                    .map(|t| json!({"toObjectId": t, "associationTypes": []}))
                    .collect();
                json!({"from": {"id": id}, "to": to})
            })
            .collect();
        Json(json!({ "results": results }))
    }

    async fn call_read(State(s): State<Arc<Seen>>, Json(body): Json<Value>) -> Json<Value> {
        *s.hits.lock().unwrap() += 1;
        let mut ids: Vec<&str> = body["inputs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["id"].as_str().unwrap())
            .collect();
        ids.sort();
        // 取引の電話と担当者の電話の重なりは 1 回だけ読む
        assert_eq!(ids, ["901", "902", "903"]);
        let props: Vec<&str> = body["properties"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_str().unwrap())
            .collect();
        assert!(props.contains(&"hs_call_source") && props.contains(&"hs_call_direction"));
        let results: Vec<_> = [
            ("901", "INTEGRATIONS_PLATFORM"),
            ("902", "INTEGRATIONS_PLATFORM"),
            ("903", "CRM_UI"),
        ]
        .iter()
        .map(|(id, src)| {
            json!({"id": id, "properties": {
                "hs_timestamp": "1790000000000", "hs_call_duration": "90000",
                "hs_call_direction": "OUTBOUND", "hs_call_source": src}})
        })
        .collect();
        Json(json!({ "results": results }))
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn deal_calls_are_the_union_of_deal_and_contact_calls_from_the_integration() {
        let seen = Arc::new(Seen::default());
        let client = serve(
            Router::new()
                .route(
                    "/crm/v4/associations/{from}/{to}/batch/read",
                    post(associations),
                )
                .route("/crm/v3/objects/calls/batch/read", post(call_read))
                .with_state(seen.clone()),
        )
        .await;
        let dc = client.deal_calls("801").await.unwrap();
        assert!(dc.has_contacts);
        let mut ids: Vec<&str> = dc.calls.iter().map(|c| c.id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, ["901", "902"]);
        assert_eq!(*seen.hits.lock().unwrap(), 1);
        // 何も付いていない取引は電話を読まない
        let dc = client.deal_calls("802").await.unwrap();
        assert_eq!(dc, DealCalls::default());
        assert_eq!(*seen.hits.lock().unwrap(), 1);
    }
}
