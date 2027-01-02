//! 架電の順に点を付ける (作る順番 5-2)。架電一覧に「つながりやすさ順」の並びを 1 つ足す。
//!
//! ## 点の中身
//! 点は **業種 × 曜日 × 時間帯 の接触率**。過去 `lookback_days` (既定 90 日 = 3 か月) の発信から
//! 枠ごとの (発信数, 接触数) を作り、いま架電する時間帯 (JST の曜日と時) の枠の率を取引ごとに返す。
//! 件数の少ない枠はそのまま使わず、広い枠の率に寄せる。寄せる順は
//! **業種 × 曜日 × 時間帯 → 全業種の 曜日 × 時間帯 → 業種 → 全体**。寄せ方と最低の件数は設定
//! ([`RankConfig`])。点と一緒に「何件から出したか」と寄せた先の枠を返す ([`ContactScore`])。
//!
//! ## 材料の確かめ (実装前にコードで確かめたこと)
//! - **架電一覧** (`call_queue.rs`): 取引は `DEAL_PROPERTIES` の固定の項目だけで読む。業種は今は読んでいない。
//!   取引の項目定義 (`stage_rule_property_defs.json`、HubSpot から読んだもの) に `gyoukai` = 業種_大分類 があるので、
//!   点は取引 ID を渡して `batch_read` でこの項目を読み直す (項目名は設定 `CALL_RANK_INDUSTRY_PROPERTY`)。
//!   読めない (項目が無い・権限が無い) ときは業種なしとして全体の率に寄せる。
//! - **従業員数は使わない**。取引の項目定義に「企業全体人数 (従業員数)」はあるが、点の定義 (業種 × 曜日 × 時間帯) に
//!   Employees は入らないため読まない。将来、規模で分けるときは設定と読み取りを足す。
//! - **トークの振り返りの接触の印** (`talk_review/contact_store.rs` の `call_contact_marks`): 1 行 = つながった発信 1 本。
//!   `owner_id`・`call_at`・`status`・`contacted` はあるが **取引 ID は無い**。取引とは、HubSpot の Call を
//!   同じ担当者・時刻の差 3 分以内で結ぶ (`talk_review/target.rs` と同じ結び方) ことでつなぐ。
//!   印は対象チーム (`CALL_REVIEW_TEAMS`、既定は BPO と新規営業) の人しか付かないので、分母も同じチームの人だけにする。
//! - **通話ログ**: HubSpot の Call (`hs_call_source = INTEGRATIONS_PLATFORM`・`hs_call_direction = OUTBOUND`) を
//!   日ごとに Search で読み、Call → 取引 / Call → 担当者 → 取引の関連で取引に結ぶ (`talk_review/list_coverage.rs` と同じ)。
//!   時刻 `hs_timestamp` から JST の曜日・時間帯を作る。つながっていない発信は印が無いので分母だけに入る。
//!
//! ## 仮で決めたこと (設定で変えられる)
//! - 時間帯の枠は 1 時間 (`CALL_RANK_SLOT_HOURS`)。曜日は JST の月〜日。
//! - 件数が最低件数に足りない枠は、広い枠の率を prior として `prior_weight` 件ぶん足して寄せる
//!   (`(接触数 + w × prior) / (発信数 + w)`)。`prior_weight = 0` なら広い枠の率に置き換える。
//! - 点は「いまの時間帯」の枠で出す。深夜などデータのない時間帯は全部が広い枠に寄る (点は出るが差は出ない)。
//! - 分母は架電一覧に出るパイプライン (`queue_pipelines::QUEUE_PIPELINES`) の取引の発信だけ。
//! - 1 本の発信が複数の取引に紐づくときは、その取引の数だけ数える (`list_coverage.rs` と同じ)。
//! - **同じ取引への電話は、取引 × 日で最初の 1 本だけ数える** (かけ方の癖が点に混ざらないように)。
//! - **印が `out_of_scope` (アポ取り以外)・`pending` (判定待ち)・`unavailable` (取れない) の電話は分母からも外す**。
//!   印が無い電話は「つながらなかった」のまま (つながっていない発信には印が付かないため)。
//! - **判定が済んでいない日 (今日と昨日) の発信は表に入れない** (`CALL_RANK_SETTLE_DAYS`、既定 2 日)。
//! - **印のある最初の日より前の発信は使わない** (接触の判定は 10 月下旬に始まったため、それより前は全部
//!   「つながらなかった」になる)。
//! - 毎朝の作り直しは、足りない日 (ふつうは前々日の 1 日ぶん) だけを読む。2 日目からの HubSpot の読み取りは 1 日分だけ。
//! - 初回の 90 日分は、朝の業務時間 (8〜19 時 JST) には始めない。
//! - 担当者の食い違い (HubSpot の Call の担当者と印の担当者が違う) は、いまは件数を [`RankStatus`] に出すだけ。
//!
//! ## 外に出る動き
//! なし (HubSpot と監査 Turso の読み取りだけ)。
//!
//! ## 再起動しても点が消えないように
//! 作った表 (枠ごとの件数だけ。取引・人・会社の名前は入らない) を、監査 Turso の `flow_settings` の 1 行
//! ([`SAVED_KEY`]) に残し、起動したときに戻す。書くのは作り直すたびに 1 回 (ふつう 1 日 1 回)。
//! 設定が変わった・作ってから [`SAVED_DAYS`] 日を過ぎた表は使わない。発信そのものは残さないので、
//! 起動の後の読み直しは今までどおり (時間帯も同じ)。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use chrono::{DateTime, Datelike, Duration as ChronoDuration, NaiveDate, Timelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ts_rs::TS;

use super::call_queue::CallQueueItem;
use super::queue_pipelines::QUEUE_PIPELINES;
use crate::audit::AuditDb;
use crate::crm::caller_metrics::{parse_time_ms, CALL_SOURCE};
use crate::crm::talk_review::store::blocking;
use crate::crm::talk_review::zoom::CALLER_WINDOW_MS;
use crate::db::turso_http::{ToSqlTurso, TursoDb};
use crate::hubspot::{HubSpotClient, HubSpotError};
use crate::AppState;

/// HubSpot の Search の 1 回で読める件数の上限
pub const MAX_SEARCH_LIMIT: u32 = 200;
/// 1 回の Search で読むページサイズ
const PAGE: u32 = 200;
/// 1 つの窓で 9,000 件を超えるときは半分に割る (Search は 1 回で 1 万件まで)
const SPLIT_AT: u64 = 9_000;
/// 一時的な失敗をやり直す回数
const RETRIES: u32 = 6;
/// 印を 1 回の問い合わせで読む行数
const MARKS_PAGE: usize = 2_000;
/// 取引の項目の読み直しを覚えておく件数の上限 (超えたら全部捨てる)
const DEAL_INFO_MAX: usize = 200_000;
/// 作り直しに失敗したとき、やり直す回数の上限
const REBUILD_ATTEMPTS: u32 = 6;
/// 作り直しのやり直しまでの待ち (秒)
const REBUILD_RETRY_SECS: u64 = 600;

// ---------------------------------------------------------------------------
// 設定
// ---------------------------------------------------------------------------

/// 点の作り方の設定。すべて環境変数で変えられる (値は既定)
#[derive(Debug, Clone, PartialEq)]
pub struct RankConfig {
    /// `CALL_RANK_ENABLED=1` のときだけ毎朝の作り直しが動く (既定は止めている)
    pub enabled: bool,
    /// さかのぼる日数 (`CALL_RANK_LOOKBACK_DAYS`、既定 90)
    pub lookback_days: i64,
    /// 枠の件数がこれ未満なら、その枠の率をそのまま使わない (`CALL_RANK_MIN_COUNT`、既定 20)
    pub min_count: u32,
    /// 広い枠の率へ寄せる強さ (件数換算。`CALL_RANK_PRIOR_WEIGHT`、既定 20。0 なら置き換える)
    pub prior_weight: f64,
    /// 時間帯の枠の長さ (時間。`CALL_RANK_SLOT_HOURS`、既定 1)
    pub slot_hours: u32,
    /// 業種を読む取引の項目名 (`CALL_RANK_INDUSTRY_PROPERTY`、既定 `gyoukai` = 業種_大分類)
    pub industry_property: String,
    /// 架電一覧を点順に並べるときに読む件数 (`CALL_RANK_WINDOW`、既定 200)
    pub window: usize,
    /// 作り直す時刻 (JST の時。`CALL_RANK_REBUILD_HOUR_JST`、既定 7)
    pub rebuild_hour_jst: u32,
    /// 判定が済んでいない日数 (今日からこの日数ぶんの発信は表に入れない。`CALL_RANK_SETTLE_DAYS`、既定 2)
    pub settle_days: i64,
}

impl Default for RankConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            lookback_days: 90,
            min_count: 20,
            prior_weight: 20.0,
            slot_hours: 1,
            industry_property: "gyoukai".to_string(),
            window: 200,
            rebuild_hour_jst: 7,
            settle_days: 2,
        }
    }
}

impl RankConfig {
    pub fn from_env() -> Self {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Self {
        let text = |k: &str| {
            get(k)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        let d = Self::default();
        Self {
            enabled: text("CALL_RANK_ENABLED").as_deref() == Some("1"),
            lookback_days: text("CALL_RANK_LOOKBACK_DAYS")
                .and_then(|s| s.parse::<i64>().ok())
                .filter(|n| (1..=366).contains(n))
                .unwrap_or(d.lookback_days),
            min_count: text("CALL_RANK_MIN_COUNT")
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|n| (1..=100_000).contains(n))
                .unwrap_or(d.min_count),
            prior_weight: text("CALL_RANK_PRIOR_WEIGHT")
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|v| v.is_finite() && (0.0..=100_000.0).contains(v))
                .unwrap_or(d.prior_weight),
            slot_hours: text("CALL_RANK_SLOT_HOURS")
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|n| (1..=12).contains(n))
                .unwrap_or(d.slot_hours),
            industry_property: text("CALL_RANK_INDUSTRY_PROPERTY")
                .filter(|s| {
                    s.len() <= 200 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                })
                .unwrap_or(d.industry_property),
            window: text("CALL_RANK_WINDOW")
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|n| (1..=MAX_SEARCH_LIMIT as usize).contains(n))
                .unwrap_or(d.window),
            rebuild_hour_jst: text("CALL_RANK_REBUILD_HOUR_JST")
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|n| *n <= 23)
                .unwrap_or(d.rebuild_hour_jst),
            settle_days: text("CALL_RANK_SETTLE_DAYS")
                .and_then(|s| s.parse::<i64>().ok())
                .filter(|n| (0..=30).contains(n))
                .unwrap_or(d.settle_days),
        }
    }
}

/// いまの設定 (環境変数を読む。process ごとに 1 回)
pub fn config() -> &'static RankConfig {
    static C: OnceLock<RankConfig> = OnceLock::new();
    C.get_or_init(RankConfig::from_env)
}

/// 架電一覧を点順に並べるときに読む件数
pub fn window() -> usize {
    config().window
}

// ---------------------------------------------------------------------------
// 枠と集計 (純粋な計算)
// ---------------------------------------------------------------------------

/// 時間帯の枠 (JST)。曜日は 0 = 月 〜 6 = 日。`bucket` は 0 始まり (時 / `slot_hours`)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Slot {
    pub weekday: u8,
    pub bucket: u8,
}

impl Slot {
    /// 時刻 (エポック ms) → JST の枠
    pub fn of(at_ms: i64, slot_hours: u32) -> Self {
        let jst = DateTime::from_timestamp_millis(at_ms).unwrap_or_else(|| DateTime::UNIX_EPOCH)
            + ChronoDuration::hours(9);
        Self {
            weekday: jst.weekday().num_days_from_monday() as u8,
            bucket: (jst.hour() / slot_hours.max(1)) as u8,
        }
    }
}

/// 枠の件数
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, TS)]
pub struct Tally {
    pub dials: u32,
    pub contacts: u32,
}

impl Tally {
    pub fn rate(self) -> f64 {
        if self.dials == 0 {
            0.0
        } else {
            f64::from(self.contacts) / f64::from(self.dials)
        }
    }
    fn add(&mut self, contacted: bool) {
        self.dials = self.dials.saturating_add(1);
        if contacted {
            self.contacts = self.contacts.saturating_add(1);
        }
    }
}

/// 点をどの枠から出したか
pub const BASIS_CELL: &str = "cell";
pub const BASIS_SLOT: &str = "slot";
pub const BASIS_INDUSTRY: &str = "industry";
pub const BASIS_OVERALL: &str = "overall";
pub const BASIS_BLEND: &str = "blend";

/// 取引 1 件の点。`rate` は 0〜1。`dials` / `contacts` は枠の件数、`prior_*` は寄せた先の件数
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
pub struct ContactScore {
    pub rate: f64,
    pub dials: u32,
    pub contacts: u32,
    /// `cell` (枠そのまま) / `slot` (同じ曜日・時間帯) / `industry` (業種だけ) / `overall` (全体) / `blend` (枠と広い枠を合わせた)
    pub basis: String,
    pub prior_dials: u32,
    pub prior_contacts: u32,
    /// 寄せた先の枠 (`slot` / `industry` / `overall`)。枠をそのまま使ったときは空
    pub prior_basis: String,
    /// 点の表を作った日 (JST。YYYY-MM-DD)
    pub built_on: String,
}

/// 枠ごとの接触率の表
#[derive(Debug, Clone, Default)]
pub struct Table {
    /// 業種 × 曜日 × 時間帯
    cells: HashMap<(String, u8, u8), Tally>,
    /// 全業種の 曜日 × 時間帯
    slots: HashMap<(u8, u8), Tally>,
    /// 業種
    industries: HashMap<String, Tally>,
    overall: Tally,
}

impl Table {
    /// 1 本の発信を数える。業種が無くても全体と「全業種の 曜日 × 時間帯」には入る
    pub fn add(&mut self, industry: Option<&str>, slot: Slot, contacted: bool) {
        self.overall.add(contacted);
        self.slots
            .entry((slot.weekday, slot.bucket))
            .or_default()
            .add(contacted);
        let Some(ind) = industry.map(str::trim).filter(|s| !s.is_empty()) else {
            return;
        };
        self.industries
            .entry(ind.to_string())
            .or_default()
            .add(contacted);
        self.cells
            .entry((ind.to_string(), slot.weekday, slot.bucket))
            .or_default()
            .add(contacted);
    }

    /// 表に入っている枠の数 (業種 × 曜日 × 時間帯)
    pub fn cells(&self) -> usize {
        self.cells.len()
    }

    /// 表に入っている業種の数
    pub fn industries(&self) -> usize {
        self.industries.len()
    }

    /// 全体の件数
    pub fn overall(&self) -> Tally {
        self.overall
    }

    /// 業種 × 曜日 × 時間帯の点。件数の少ない枠は広い枠の率に寄せる。寄せる順は
    /// 全業種の 曜日 × 時間帯 → 業種 → 全体。全体が空なら `None` (点が作れない)
    pub fn score(
        &self,
        industry: Option<&str>,
        slot: Slot,
        cfg: &RankConfig,
    ) -> Option<ContactScore> {
        if self.overall.dials == 0 {
            return None;
        }
        let ind = industry.map(str::trim).filter(|s| !s.is_empty());
        let cell = ind
            .and_then(|i| self.cells.get(&(i.to_string(), slot.weekday, slot.bucket)))
            .copied()
            .unwrap_or_default();
        if cell.dials >= cfg.min_count {
            return Some(ContactScore {
                rate: cell.rate(),
                dials: cell.dials,
                contacts: cell.contacts,
                basis: BASIS_CELL.to_string(),
                prior_dials: 0,
                prior_contacts: 0,
                prior_basis: String::new(),
                built_on: String::new(),
            });
        }
        let by_slot = self
            .slots
            .get(&(slot.weekday, slot.bucket))
            .copied()
            .unwrap_or_default();
        let by_industry = ind
            .and_then(|i| self.industries.get(i))
            .copied()
            .unwrap_or_default();
        // 広い枠: 全業種の同じ曜日・時間帯 → 業種 → 全体 (件数が足りている順に使う)
        let (prior, prior_basis) = if by_slot.dials >= cfg.min_count {
            (by_slot, BASIS_SLOT)
        } else if by_industry.dials >= cfg.min_count {
            (by_industry, BASIS_INDUSTRY)
        } else {
            (self.overall, BASIS_OVERALL)
        };
        let w = cfg.prior_weight.max(0.0);
        if w <= 0.0 {
            // 置き換える (枠の件数は参考として返す)
            return Some(ContactScore {
                rate: prior.rate(),
                dials: cell.dials,
                contacts: cell.contacts,
                basis: prior_basis.to_string(),
                prior_dials: prior.dials,
                prior_contacts: prior.contacts,
                prior_basis: prior_basis.to_string(),
                built_on: String::new(),
            });
        }
        let rate = (f64::from(cell.contacts) + w * prior.rate()) / (f64::from(cell.dials) + w);
        Some(ContactScore {
            rate,
            dials: cell.dials,
            contacts: cell.contacts,
            basis: BASIS_BLEND.to_string(),
            prior_dials: prior.dials,
            prior_contacts: prior.contacts,
            prior_basis: prior_basis.to_string(),
            built_on: String::new(),
        })
    }
}

/// 1 本の発信 (取引に結び付いたもの)。点は作らない
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dial {
    pub owner: String,
    pub at_ms: i64,
    pub deal: u64,
}

/// 接触の印 1 行 (`call_contact_marks`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    pub owner: String,
    pub at_ms: i64,
    /// `pending` / `judged` / `unavailable` / `out_of_scope`
    pub status: String,
    pub contacted: Option<bool>,
}

/// 発信と印を突き合わせた結果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Match {
    /// 接触した
    Contact,
    /// 接触していない (判定済みで接触なし・印なし)
    NoContact,
    /// 接触したかどうか分からない電話 (アポ取り以外・判定待ち・取れない)。分母からも外す
    OutOfScope,
    /// 近くに印はあるが担当者が違う (分母には入るが接触に数えない。件数だけを状態に出す)
    OwnerMismatch,
}

fn mark_match(m: &Mark) -> Match {
    match (m.status.as_str(), m.contacted) {
        // アポ取り以外・判定待ち・取れない電話は、接触かどうか分からないので分母からも外す
        ("out_of_scope" | "pending" | "unavailable", _) => Match::OutOfScope,
        ("judged", Some(true)) => Match::Contact,
        _ => Match::NoContact,
    }
}

/// 発信と接触の印を突き合わせる。戻り値は `dials` と同じ長さ。
///
/// - **同じ人・同じ時刻の行は 1 本の電話**としてまとめ (1 本が複数の取引に結ぶとき)、結果をその行全部に写す
/// - 同じ担当者の (電話, 印) の組を**時刻の差が小さい順**に決める。印 1 つは 1 本の電話にだけ当てる
///   (古い順に決めると、不在の電話がすぐ後のつながった電話の印を取ってしまう)
/// - `dials` には、表に入れるかを選ぶ**前の**発信を全部渡す (外す電話の印を、そばの別の電話が取らないように)
/// - 担当者の食い違い ([`Match::OwnerMismatch`]) は、同じ担当者の印が当たらなかった電話のうち、
///   ほかの担当者の印で、その人のどの電話にも当たらずに残ったものが近くにあるときだけ (これも差の小さい順に 1 対 1)
pub fn classify(dials: &[Dial], marks: &[Mark], window_ms: i64) -> Vec<Match> {
    // 1 本の電話 (同じ人・同じ時刻) にまとめる
    let mut index: HashMap<(&str, i64), usize> = HashMap::new();
    let mut calls: Vec<(&str, i64)> = Vec::new();
    let call_of: Vec<usize> = dials
        .iter()
        .map(|d| {
            *index.entry((d.owner.as_str(), d.at_ms)).or_insert_with(|| {
                calls.push((d.owner.as_str(), d.at_ms));
                calls.len() - 1
            })
        })
        .collect();
    let by_call = match_calls(&calls, marks, window_ms);
    call_of.into_iter().map(|c| by_call[c]).collect()
}

/// 電話 (担当者, 時刻) ごとの結果。[`classify`] の本体
fn match_calls(calls: &[(&str, i64)], marks: &[Mark], window_ms: i64) -> Vec<Match> {
    let mut by_owner: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, m) in marks.iter().enumerate() {
        by_owner.entry(m.owner.as_str()).or_default().push(i);
    }
    for v in by_owner.values_mut() {
        v.sort_by_key(|&i| marks[i].at_ms);
    }
    // (差, 電話の時刻, 印の時刻, 電話, 印) の順に決める (同じ差なら古い電話・古い印から。並びは決まる)
    let mut pairs: Vec<(i64, i64, i64, usize, usize)> = Vec::new();
    for (ci, (owner, at)) in calls.iter().enumerate() {
        let Some(cands) = by_owner.get(owner) else {
            continue;
        };
        let lo = cands.partition_point(|&i| marks[i].at_ms < at - window_ms);
        for &mi in &cands[lo..] {
            let m = &marks[mi];
            if m.at_ms > at + window_ms {
                break;
            }
            pairs.push(((m.at_ms - at).abs(), *at, m.at_ms, ci, mi));
        }
    }
    pairs.sort_unstable();
    let mut out = vec![Match::NoContact; calls.len()];
    let mut call_done = vec![false; calls.len()];
    let mut used = vec![false; marks.len()];
    for (_, _, _, ci, mi) in pairs {
        if call_done[ci] || used[mi] {
            continue;
        }
        call_done[ci] = true;
        used[mi] = true;
        out[ci] = mark_match(&marks[mi]);
    }
    // 2 回目: 同じ担当者の印が当たらなかった電話と、ほかの担当者の残った印
    let mut left: Vec<usize> = (0..marks.len()).filter(|&i| !used[i]).collect();
    left.sort_by_key(|&i| marks[i].at_ms);
    let mut pairs: Vec<(i64, i64, i64, usize, usize)> = Vec::new();
    for (ci, (owner, at)) in calls.iter().enumerate() {
        if call_done[ci] {
            continue;
        }
        let lo = left.partition_point(|&i| marks[i].at_ms < at - window_ms);
        for &mi in &left[lo..] {
            let m = &marks[mi];
            if m.at_ms > at + window_ms {
                break;
            }
            if m.owner != *owner {
                pairs.push(((m.at_ms - at).abs(), *at, m.at_ms, ci, mi));
            }
        }
    }
    pairs.sort_unstable();
    for (_, _, _, ci, mi) in pairs {
        if call_done[ci] || used[mi] {
            continue;
        }
        call_done[ci] = true;
        used[mi] = true;
        out[ci] = Match::OwnerMismatch;
    }
    out
}

// ---------------------------------------------------------------------------
// 効き目を確かめる計算 (過去の日で、いまの並びと点の並びの上位の接触率を比べる)
// ---------------------------------------------------------------------------

/// 確かめ方 (評価) の設定
#[derive(Debug, Clone, PartialEq)]
pub struct EvalConfig {
    /// 確かめる期間の日数 (最後のこの日数が確かめる期間。それより前が学習に使う期間)
    pub eval_days: i64,
    /// 1 組 (1 日・1 人) ごとに比べる上位の件数
    pub top_k: usize,
    /// これ未満の本数の組は比べない
    pub min_calls: usize,
}

impl Default for EvalConfig {
    fn default() -> Self {
        Self {
            eval_days: 14,
            top_k: 10,
            min_calls: 5,
        }
    }
}

/// 1 本の発信 (業種と接触の印まで付いたもの)。表作りと確かめの両方に使う
#[derive(Debug, Clone, PartialEq)]
pub struct Observed {
    pub owner: String,
    pub at_ms: i64,
    pub deal: u64,
    pub industry: Option<String>,
    pub contacted: bool,
}

/// 判定が済んでいない日 (最後の日から `settle_days` 日以内) の発信を外す。
/// 確かめの道具が `--records` で読んだデータに、本番と同じ決まりを掛けるために使う
pub fn drop_unsettled(observed: Vec<Observed>, settle_days: i64) -> Vec<Observed> {
    if settle_days <= 0 || observed.is_empty() {
        return observed;
    }
    let Some(last) = observed.iter().map(|o| jst_day_of(o.at_ms)).max() else {
        return observed;
    };
    let limit = last - ChronoDuration::days(settle_days);
    observed
        .into_iter()
        .filter(|o| jst_day_of(o.at_ms) <= limit)
        .collect()
}

/// 確かめの道具が JSON から読む 1 本の発信 (`{"owner":"o1","at":"2026-10-05T01:00:00Z","deal":"123","industry":"物流","contacted":true}`)
#[derive(Debug, Clone, Deserialize)]
pub struct ObservedJson {
    pub owner: String,
    /// RFC 3339 の時刻 (UTC)
    pub at: String,
    /// 取引 ID (数字の文字列)
    pub deal: String,
    #[serde(default)]
    pub industry: Option<String>,
    pub contacted: bool,
}

impl ObservedJson {
    pub fn into_observed(self) -> Result<Observed, String> {
        let at = DateTime::parse_from_rfc3339(&self.at)
            .map_err(|_| format!("時刻が読めません: {}", self.at))?
            .timestamp_millis();
        let deal = self
            .deal
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("取引 ID が数字ではありません: {}", self.deal))?;
        let owner = self.owner.trim().to_string();
        if owner.is_empty() {
            return Err("かけた人が空です".to_string());
        }
        Ok(Observed {
            owner,
            at_ms: at,
            deal,
            industry: self
                .industry
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            contacted: self.contacted,
        })
    }
}

/// 確かめの結果
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EvalReport {
    /// 学習に使った期間 (JST の日)
    pub train_from: String,
    pub train_to: String,
    /// 確かめた期間 (JST の日)
    pub eval_from: String,
    pub eval_to: String,
    pub train_dials: u32,
    pub eval_dials: u32,
    /// 比べた組の数 (1 日 × 1 人)
    pub groups: usize,
    /// いまの並び (実際にかけた順) の上位の接触
    pub baseline: Tally,
    /// 点の高い順の上位の接触
    pub scored: Tally,
    /// 学習で使った表の広さ
    pub cells: usize,
    pub industries: usize,
    pub train_overall: Tally,
}

impl EvalReport {
    /// 点の並びの接触率 − いまの並びの接触率 (パーセントポイント)
    pub fn lift_points(&self) -> f64 {
        (self.scored.rate() - self.baseline.rate()) * 100.0
    }
}

/// 過去の発信を「学習に使う期間」と「確かめる期間」に分け、確かめる期間の各 (日, 人) で
/// いまの並び (実際にかけた時刻の順) の上位 `top_k` 本と、点の高い順の上位 `top_k` 本の接触率を比べる。
/// 点は学習の期間の表だけから作る (確かめる期間の発信は表に入れない)。
///
/// 点の並びは、1 組 (日 × 人) につき 1 つの時刻の枠 (その組の最初の電話の時刻) で出す。本番の並びと同じく、
/// 組の中で点が変わるのは業種だけ。枠の件数が足りないときは広い枠に寄る。
pub fn evaluate(observed: &[Observed], cfg: &RankConfig, eval: &EvalConfig) -> Option<EvalReport> {
    let day_of = |at_ms: i64| -> NaiveDate {
        (DateTime::from_timestamp_millis(at_ms).unwrap_or_else(|| DateTime::UNIX_EPOCH)
            + ChronoDuration::hours(9))
        .date_naive()
    };
    let last = observed.iter().map(|o| day_of(o.at_ms)).max()?;
    let eval_from = last - ChronoDuration::days(eval.eval_days.max(1) - 1);
    let mut table = Table::default();
    let mut train = Tally::default();
    let mut eval_dials = 0u32;
    let mut groups: BTreeMap<(NaiveDate, String), Vec<&Observed>> = BTreeMap::new();
    for o in observed {
        let day = day_of(o.at_ms);
        if day < eval_from {
            table.add(
                o.industry.as_deref(),
                Slot::of(o.at_ms, cfg.slot_hours),
                o.contacted,
            );
            train.add(o.contacted);
        } else {
            eval_dials = eval_dials.saturating_add(1);
            groups.entry((day, o.owner.clone())).or_default().push(o);
        }
    }
    let mut baseline = Tally::default();
    let mut scored = Tally::default();
    let mut used_groups = 0usize;
    for (_, mut calls) in groups {
        if calls.len() < eval.min_calls {
            continue;
        }
        calls.sort_by_key(|o| o.at_ms);
        for o in calls.iter().take(eval.top_k) {
            baseline.add(o.contacted);
        }
        // 本番の並びと同じく、1 組の電話には 1 つの時刻の枠 (その組の最初の電話の時刻) で点を付ける。
        // 組の中で点が変わるのは業種だけ (電話をかける時刻は並べ替えでは変えられないため)
        let slot = Slot::of(calls[0].at_ms, cfg.slot_hours);
        let mut with_score: Vec<(Option<f64>, i64, bool)> = calls
            .iter()
            .map(|o| {
                let s = table
                    .score(o.industry.as_deref(), slot, cfg)
                    .map(|s| s.rate);
                (s, o.at_ms, o.contacted)
            })
            .collect();
        // 点の高い順。同じ点なら実際にかけた順
        with_score.sort_by(|a, b| {
            b.0.unwrap_or(-1.0)
                .partial_cmp(&a.0.unwrap_or(-1.0))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.1.cmp(&b.1))
        });
        for (_, _, contacted) in with_score.iter().take(eval.top_k) {
            scored.add(*contacted);
        }
        used_groups += 1;
    }
    let first = observed
        .iter()
        .map(|o| day_of(o.at_ms))
        .min()
        .unwrap_or(eval_from);
    Some(EvalReport {
        train_from: first.to_string(),
        train_to: (eval_from - ChronoDuration::days(1)).to_string(),
        eval_from: eval_from.to_string(),
        eval_to: last.to_string(),
        train_dials: train.dials,
        eval_dials,
        groups: used_groups,
        baseline,
        scored,
        cells: table.cells(),
        industries: table.industries(),
        train_overall: table.overall(),
    })
}

// ---------------------------------------------------------------------------
// プロセス内の持ち物
// ---------------------------------------------------------------------------

/// 1 日分の発信
struct DayDials {
    read_at: DateTime<Utc>,
    dials: Vec<Dial>,
}

/// 取引 1 件の情報 (架電一覧の対象か・業種)
#[derive(Debug, Clone, Default)]
struct DealInfo {
    in_queue: bool,
    industry: Option<String>,
}

struct Built {
    table: Table,
    built_at: DateTime<Utc>,
    from: NaiveDate,
    to: NaiveDate,
    /// 表に入れた発信の数と、そのうち接触した数
    kept: Tally,
    /// 突き合わせた印の数
    marks: usize,
    /// 近くに印は有るが担当者が違う発信の数
    owner_mismatch: u32,
    /// 印のある最初の日より前なので外した発信の数
    before_marks: u32,
    /// 同じ取引 × 日の 2 本目以降なので外した発信の数
    repeats: u32,
    /// 印のある最初の日 (JST)
    first_mark_day: Option<NaiveDate>,
}

#[derive(Default)]
struct Store {
    days: Mutex<BTreeMap<NaiveDate, Arc<DayDials>>>,
    loading: Mutex<bool>,
    deals: Mutex<HashMap<u64, DealInfo>>,
    /// 取引の情報が上限 (`DEAL_INFO_MAX`) を超えたか (超えても捨てずに warn を出すだけ)
    deal_info_over_cap: std::sync::atomic::AtomicBool,
    built: Mutex<Option<Arc<Built>>>,
}

fn store() -> &'static Store {
    static S: OnceLock<Store> = OnceLock::new();
    S.get_or_init(Store::default)
}

/// いま使える表 (作れていなければ `None`)。表の中身は `call_rank` の外に出さない
fn table() -> Option<Arc<Built>> {
    store().built.lock().ok()?.clone()
}

/// 点の表が作れているか (架電一覧が、HubSpot を読む前に確かめる)
pub fn ready() -> bool {
    table().is_some()
}

/// 表の状態 (管理画面・確かめ用)
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RankStatus {
    pub ready: bool,
    pub built_at: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub dials: u32,
    pub contacts: u32,
    pub cells: usize,
    pub industries: usize,
    pub marks: usize,
    pub days: usize,
    pub loading: bool,
    /// 近くに印は有るが担当者が違う発信の数 (いまは数えるだけ)
    pub owner_mismatch: u32,
    /// 印のある最初の日より前なので外した発信の数
    pub before_marks: u32,
    /// 同じ取引 × 日の 2 本目以降なので外した発信の数
    pub repeats: u32,
    /// 印のある最初の日 (JST)
    pub first_mark_day: Option<String>,
    /// 覚えている取引の情報 (架電一覧の対象か・業種) の件数
    pub deal_info: usize,
    /// 取引の情報が上限を超えたか (超えても捨てずに続行する)
    pub deal_info_over_cap: bool,
}

/// テスト用: プロセス内の表を、作った表に差し替える (HubSpot も Turso も読まない)
#[cfg(test)]
pub(crate) fn install_table_for_test(table: Table, now: DateTime<Utc>) {
    let kept = table.overall();
    *store().built.lock().expect("call rank built") = Some(Arc::new(Built {
        table,
        built_at: now,
        from: jst_date(now),
        to: jst_date(now),
        kept,
        marks: 0,
        owner_mismatch: 0,
        before_marks: 0,
        repeats: 0,
        first_mark_day: None,
    }));
}

/// テスト用: プロセス内の表を捨てる
#[cfg(test)]
pub(crate) fn clear_table_for_test() {
    *store().built.lock().expect("call rank built") = None;
}

pub fn status() -> RankStatus {
    let st = store();
    let built = st.built.lock().ok().and_then(|g| g.clone());
    let days = st.days.lock().map(|g| g.len()).unwrap_or(0);
    let loading = st.loading.lock().map(|g| *g).unwrap_or(false);
    let deal_info = st.deals.lock().map(|g| g.len()).unwrap_or(0);
    let deal_info_over_cap = st
        .deal_info_over_cap
        .load(std::sync::atomic::Ordering::Relaxed);
    match built {
        Some(b) => RankStatus {
            ready: true,
            built_at: Some(
                b.built_at
                    .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            ),
            from: Some(b.from.to_string()),
            to: Some(b.to.to_string()),
            dials: b.kept.dials,
            contacts: b.kept.contacts,
            cells: b.table.cells(),
            industries: b.table.industries(),
            marks: b.marks,
            days,
            loading,
            owner_mismatch: b.owner_mismatch,
            before_marks: b.before_marks,
            repeats: b.repeats,
            first_mark_day: b.first_mark_day.map(|d| d.to_string()),
            deal_info,
            deal_info_over_cap,
        },
        None => RankStatus {
            ready: false,
            built_at: None,
            from: None,
            to: None,
            dials: 0,
            contacts: 0,
            cells: 0,
            industries: 0,
            marks: 0,
            days,
            loading,
            owner_mismatch: 0,
            before_marks: 0,
            repeats: 0,
            first_mark_day: None,
            deal_info,
            deal_info_over_cap,
        },
    }
}

// ---------------------------------------------------------------------------
// HubSpot の読み取り
// ---------------------------------------------------------------------------

async fn retry<T, F, Fut>(mut f: F) -> Result<T, HubSpotError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, HubSpotError>>,
{
    let mut attempt = 0u32;
    loop {
        match f().await {
            Ok(v) => return Ok(v),
            Err(e) if e.is_transient() && attempt < RETRIES => {
                attempt += 1;
                tokio::time::sleep(Duration::from_secs(u64::from(attempt.min(6)) * 10)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

fn f_op(prop: &str, op: &str, v: &str) -> Value {
    json!({ "propertyName": prop, "operator": op, "value": v })
}

/// JST の `day` の [開始, 終了) の UTC ms
fn day_ms(day: NaiveDate) -> (i64, i64) {
    let start = day
        .and_hms_opt(0, 0, 0)
        .expect("midnight")
        .and_utc()
        .timestamp_millis()
        - 9 * 3_600_000;
    (start, start + 86_400_000)
}

fn jst_date(now: DateTime<Utc>) -> NaiveDate {
    (now + ChronoDuration::hours(9)).date_naive()
}

/// [a, b) ms の Zoom の発信の Call (ID・時刻・かけた人)
async fn read_calls(
    client: &HubSpotClient,
    a: i64,
    b: i64,
) -> Result<Vec<(String, i64, String)>, HubSpotError> {
    let mut out = Vec::new();
    let mut windows = vec![(a, b)];
    while let Some((a, b)) = windows.pop() {
        let mut after: Option<String> = None;
        let mut first = true;
        loop {
            let mut body = json!({
                "filterGroups": [{ "filters": [
                    f_op("hs_call_source", "EQ", CALL_SOURCE),
                    f_op("hs_call_direction", "EQ", "OUTBOUND"),
                    f_op("hs_timestamp", "GTE", &a.to_string()),
                    f_op("hs_timestamp", "LT", &b.to_string()),
                ]}],
                "properties": ["hs_timestamp", "hubspot_owner_id"],
                "sorts": [{ "propertyName": "hs_timestamp", "direction": "ASCENDING" }],
                "limit": PAGE,
            });
            if let Some(x) = &after {
                body["after"] = json!(x);
            }
            let v = retry(|| client.search("calls", body.clone())).await?;
            if first {
                first = false;
                let total = v.get("total").and_then(Value::as_u64).unwrap_or(0);
                if total > SPLIT_AT && b - a > 60_000 {
                    let m = a + (b - a) / 2;
                    windows.push((a, m));
                    windows.push((m, b));
                    break;
                }
            }
            for r in v
                .get("results")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(id) = r.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let Some(at) = r
                    .pointer("/properties/hs_timestamp")
                    .and_then(parse_time_ms)
                else {
                    continue;
                };
                let owner = r
                    .pointer("/properties/hubspot_owner_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if owner.is_empty() {
                    continue;
                }
                out.push((id.to_string(), at, owner));
            }
            after = v.pointer("/paging/next/after").and_then(|x| {
                x.as_str()
                    .map(str::to_string)
                    .or_else(|| x.as_u64().map(|n| n.to_string()))
            });
            if after.is_none() {
                break;
            }
        }
    }
    Ok(out)
}

/// 取引に結び付かない電話の取引 ID (HubSpot の ID は 1 から)
const NO_DEAL: u64 = 0;

/// 1 日分の発信を読み、取引に結び付ける (1 本が複数の取引に紐づくときは、その取引の数だけ作る。
/// 取引に結び付かない電話は [`NO_DEAL`] で 1 行)
async fn read_day(client: &HubSpotClient, day: NaiveDate) -> Result<Vec<Dial>, HubSpotError> {
    let (a, b) = day_ms(day);
    let mut calls = read_calls(client, a, b).await?;
    calls.sort_by(|x, y| x.0.cmp(&y.0));
    calls.dedup_by(|x, y| x.0 == y.0);
    if calls.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<String> = calls.iter().map(|c| c.0.clone()).collect();
    let c2d = retry(|| client.batch_association_ids("calls", "deals", &ids)).await?;
    let c2c = retry(|| client.batch_association_ids("calls", "contacts", &ids)).await?;
    let mut contacts: Vec<String> = c2c.values().flatten().cloned().collect();
    contacts.sort();
    contacts.dedup();
    let ct2d = if contacts.is_empty() {
        HashMap::new()
    } else {
        retry(|| client.batch_association_ids("contacts", "deals", &contacts)).await?
    };
    let mut out = Vec::new();
    for (id, at, owner) in &calls {
        let mut deals: HashSet<&str> = HashSet::new();
        deals.extend(c2d.get(id).into_iter().flatten().map(String::as_str));
        for ct in c2c.get(id).into_iter().flatten() {
            deals.extend(ct2d.get(ct).into_iter().flatten().map(String::as_str));
        }
        let mut sorted: Vec<u64> = deals
            .into_iter()
            .filter_map(|d| d.parse::<u64>().ok())
            .collect();
        sorted.sort_unstable();
        // 取引に結び付かない電話も残す (表には入らないが、その電話の印をそばの別の電話が取らないように)
        if sorted.is_empty() {
            sorted.push(NO_DEAL);
        }
        for deal in sorted {
            out.push(Dial {
                owner: owner.clone(),
                at_ms: *at,
                deal,
            });
        }
    }
    Ok(out)
}

/// 取引の (パイプライン, 業種) を読み、プロセス内に覚える。読めない取引は「架電一覧の対象外」として覚える
async fn ensure_deal_info(
    client: &HubSpotClient,
    cfg: &RankConfig,
    deals: &[u64],
) -> Result<(), HubSpotError> {
    let st = store();
    let missing: Vec<u64> = {
        let g = st.deals.lock().expect("call rank deals");
        let mut seen = HashSet::new();
        deals
            .iter()
            .copied()
            .filter(|d| !g.contains_key(d) && seen.insert(*d))
            .collect()
    };
    if missing.is_empty() {
        return Ok(());
    }
    let ids: Vec<String> = missing.iter().map(u64::to_string).collect();
    let props: Vec<&str> = vec!["pipeline", cfg.industry_property.as_str()];
    let recs = retry(|| client.batch_read("deals", &ids, &props)).await?;
    let mut got: HashMap<u64, DealInfo> = HashMap::new();
    for r in recs {
        let Ok(id) = r.id.parse::<u64>() else {
            continue;
        };
        let pipeline = r
            .properties
            .get("pipeline")
            .and_then(|v| v.as_deref())
            .map(str::trim)
            .unwrap_or_default();
        let industry = r
            .properties
            .get(&cfg.industry_property)
            .and_then(|v| v.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        got.insert(
            id,
            DealInfo {
                in_queue: QUEUE_PIPELINES.iter().any(|p| p.id == pipeline),
                industry,
            },
        );
    }
    let mut g = st.deals.lock().expect("call rank deals");
    // 作り直しの途中では捨てない (捨てると、それまでに読んだ日の取引の情報が消えて、前の日の発信が表から落ちる)。
    // 上限を超えたら warn と件数だけを出す (いらない取引は、作り直しを始める前にまとめて消す)
    if g.len() + missing.len() > DEAL_INFO_MAX {
        st.deal_info_over_cap
            .store(true, std::sync::atomic::Ordering::Relaxed);
        tracing::warn!(
            known = g.len(),
            adding = missing.len(),
            cap = DEAL_INFO_MAX,
            "call rank: 取引の情報が上限を超えた (捨てずに続ける)"
        );
    }
    for d in missing {
        let info = got.remove(&d).unwrap_or_default();
        g.insert(d, info);
    }
    Ok(())
}

/// もう使わない取引の情報を消す (作り直しを始める前に呼ぶ。残っている日の発信が参照する取引だけ残す)
fn prune_deal_info() {
    let st = store();
    let used: HashSet<u64> = {
        let days = st.days.lock().expect("call rank days");
        let mut used = HashSet::new();
        for day in days.values() {
            for d in &day.dials {
                used.insert(d.deal);
            }
        }
        used
    };
    let mut deals = st.deals.lock().expect("call rank deals");
    deals.retain(|k, _| used.contains(k));
    st.deal_info_over_cap
        .store(false, std::sync::atomic::Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// 監査 Turso の読み取り (接触の印)
// ---------------------------------------------------------------------------

fn s(r: &HashMap<String, Value>, k: &str) -> Option<String> {
    r.get(k).and_then(Value::as_str).map(str::to_string)
}
fn n(r: &HashMap<String, Value>, k: &str) -> Option<i64> {
    r.get(k).and_then(|v| match v {
        Value::Number(x) => x.as_i64(),
        Value::String(t) => t.parse().ok(),
        _ => None,
    })
}

fn ts_text(ms: i64) -> String {
    DateTime::from_timestamp_millis(ms)
        .unwrap_or_else(|| DateTime::UNIX_EPOCH)
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

/// `[from_ms, to_ms)` の印を全部読む (SELECT のみ)
fn read_marks(t: &TursoDb, from_ms: i64, to_ms: i64) -> Result<Vec<Mark>, String> {
    let from = ts_text(from_ms);
    let to = ts_text(to_ms);
    let mut out: Vec<Mark> = Vec::new();
    let mut after: Option<(String, i64)> = None;
    loop {
        let lower = after.as_ref().map_or(from.clone(), |(at, _)| at.clone());
        let mut sql = String::from(
            "SELECT rowid AS rid, owner_id, call_at, status, contacted FROM call_contact_marks \
             WHERE call_at >= ?1 AND call_at < ?2",
        );
        let mut params: Vec<&dyn ToSqlTurso> = vec![&lower, &to];
        if let Some((_, last_id)) = &after {
            params.push(last_id);
            sql.push_str(" AND (call_at > ?1 OR rowid > ?3)");
        }
        sql.push_str(&format!(
            " ORDER BY call_at ASC, rowid ASC LIMIT {MARKS_PAGE}"
        ));
        let rows = t.query(&sql, &params)?;
        let page: Vec<Mark> = rows
            .iter()
            .filter_map(|r| {
                let at = chrono::DateTime::parse_from_rfc3339(&s(r, "call_at")?).ok()?;
                let owner = s(r, "owner_id")?.trim().to_string();
                if owner.is_empty() {
                    return None;
                }
                Some(Mark {
                    owner,
                    at_ms: at.timestamp_millis(),
                    status: s(r, "status").unwrap_or_default(),
                    contacted: n(r, "contacted").map(|v| v == 1),
                })
            })
            .collect();
        out.extend(page);
        let Some(last) = rows.last().filter(|_| rows.len() >= MARKS_PAGE) else {
            return Ok(out);
        };
        let (Some(at), Some(id)) = (s(last, "call_at"), n(last, "rid")) else {
            return Err("call rank: marks page cursor is missing".to_string());
        };
        let next = (at, id);
        if after.as_ref().is_some_and(|prev| next <= *prev) {
            return Err("call rank: marks page cursor did not advance".to_string());
        }
        after = Some(next);
    }
}

// ---------------------------------------------------------------------------
// 表を作る
// ---------------------------------------------------------------------------

/// 時刻 (エポック ms) → JST の日
fn jst_day_of(at_ms: i64) -> NaiveDate {
    (DateTime::from_timestamp_millis(at_ms).unwrap_or_else(|| DateTime::UNIX_EPOCH)
        + ChronoDuration::hours(9))
    .date_naive()
}

/// 印のある最初の日 (JST)。それより前の日の発信は、全部「つながらなかった」になるので使わない
fn first_mark_day(marks: &[Mark]) -> Option<NaiveDate> {
    marks.iter().map(|m| jst_day_of(m.at_ms)).min()
}

/// 表に入れる発信を選ぶ (純粋な計算)。
/// - 印が付く人・架電一覧の取引だけ
/// - 印のある最初の日より前の日は外す (印が 1 つも無ければ全部外す)
/// - 同じ取引 × 日の 2 本目以降は外す (かけ方の癖が点に混ざらないように)
/// 戻り値は (時刻の古い順の選べた発信, 印より前で外した数, 繰り返しで外した数)
fn select_dials(
    dials: &[Dial],
    deals: &HashMap<u64, DealInfo>,
    owners: &HashSet<String>,
    first_mark: Option<NaiveDate>,
) -> (Vec<Dial>, u32, u32) {
    let mut order: Vec<&Dial> = dials.iter().collect();
    order.sort_by_key(|d| (d.at_ms, d.deal));
    let mut seen: HashSet<(u64, NaiveDate)> = HashSet::new();
    let mut out = Vec::new();
    let mut before_marks = 0u32;
    let mut repeats = 0u32;
    for d in order {
        if !owners.contains(&d.owner) {
            continue;
        }
        if !deals.get(&d.deal).map(|i| i.in_queue).unwrap_or(false) {
            continue;
        }
        let day = jst_day_of(d.at_ms);
        // 印が 1 つも無いときは、どの日も「印のある最初の日より前」と同じ (全部が「つながらなかった」になる)
        if first_mark.is_none_or(|f| day < f) {
            before_marks = before_marks.saturating_add(1);
            continue;
        }
        if !seen.insert((d.deal, day)) {
            repeats = repeats.saturating_add(1);
            continue;
        }
        out.push(d.clone());
    }
    (out, before_marks, repeats)
}

/// 対象チームの人 (接触の印が付く人)。印が付かない人の発信を分母に入れると率が下がるため
async fn covered_owners(client: &HubSpotClient) -> Result<HashSet<String>, HubSpotError> {
    let list = crate::crm::owners::fetch_all(client).await?;
    let teams = crate::crm::talk_review::config::TalkReviewConfig::from_env().teams;
    Ok(
        crate::crm::talk_review::worker::team_members(&list.owners, &teams)
            .into_iter()
            .map(|m| m.id)
            .collect(),
    )
}

/// 足りない日を読み、印と突き合わせて表を作り直す。
/// `observed` を返してほしいときは `keep_observed` を立てる (確かめの道具用)
/// 作り直しの結果
struct BuildOutcome {
    table: Table,
    observed: Vec<Observed>,
    from: NaiveDate,
    to: NaiveDate,
    kept: Tally,
    marks: usize,
    owner_mismatch: u32,
    before_marks: u32,
    repeats: u32,
    first_mark_day: Option<NaiveDate>,
}

async fn build(
    client: &HubSpotClient,
    audit: &AuditDb,
    cfg: &RankConfig,
    now: DateTime<Utc>,
    keep_observed: bool,
) -> Result<BuildOutcome, String> {
    // 判定が済んでいない日 (今日と昨日) の発信は表に入れない
    let last = jst_date(now) - ChronoDuration::days(cfg.settle_days.max(0));
    let first = last - ChronoDuration::days(cfg.lookback_days - 1);
    let st = store();
    {
        let mut days = st.days.lock().expect("call rank days");
        days.retain(|d, _| *d >= first && *d <= last);
    }
    // もう使わない取引の情報を、作り直しを始める前に消す (作り直しの途中では捨てない)
    prune_deal_info();
    // 足りない日 (まだ読んでいない日・日の終わりより前に読んだ日) を新しい日から読む。
    // 2 日目以降は、ふつう 1 日ぶんだけ
    let mut missing: Vec<NaiveDate> = (0..cfg.lookback_days)
        .map(|i| first + ChronoDuration::days(i))
        .filter(|d| {
            let days = st.days.lock().expect("call rank days");
            match days.get(d) {
                None => true,
                Some(day) => day.read_at.timestamp_millis() < day_ms(*d).1 + 2 * 3_600_000,
            }
        })
        .collect();
    missing.reverse();
    let bg = client.background();
    for day in missing {
        match read_day(&bg, day).await {
            Ok(dials) => {
                let deals: Vec<u64> = dials
                    .iter()
                    .map(|d| d.deal)
                    .filter(|d| *d != NO_DEAL)
                    .collect();
                if let Err(e) = ensure_deal_info(&bg, cfg, &deals).await {
                    tracing::warn!(
                        error_kind = e.error_kind(),
                        %day,
                        "call rank: deal info read failed (業種なしで続ける)"
                    );
                }
                st.days.lock().expect("call rank days").insert(
                    day,
                    Arc::new(DayDials {
                        read_at: Utc::now(),
                        dials,
                    }),
                );
            }
            Err(e) => {
                return Err(format!("calls read failed ({day}): {}", e.error_kind()));
            }
        }
    }
    let all: Vec<Dial> = {
        let g = st.days.lock().expect("call rank days");
        g.values().flat_map(|d| d.dials.iter().cloned()).collect()
    };
    let owners = covered_owners(&bg)
        .await
        .map_err(|e| format!("owners read failed: {}", e.error_kind()))?;
    let (from_ms, to_ms) = (day_ms(first).0, day_ms(last).1);
    let marks = blocking(audit, move |t| read_marks(t, from_ms, to_ms))
        .await
        .map_err(|e| format!("contact marks read failed: {e}"))?;
    let first_mark = first_mark_day(&marks);
    // ここからは await しない (取引の情報のロックを持ったまま表を作る)
    let deals = st.deals.lock().expect("call rank deals");
    // 印は、表に入れる発信を選ぶ前の発信ぜんぶに当てる (外す電話の印を、そばの別の電話が取らないように)
    let matched: HashMap<(&str, i64, u64), Match> = all
        .iter()
        .zip(classify(&all, &marks, CALLER_WINDOW_MS))
        .map(|(d, m)| ((d.owner.as_str(), d.at_ms, d.deal), m))
        .collect();
    let (dials, before_marks, repeats) = select_dials(&all, &deals, &owners, first_mark);
    let mut table = Table::default();
    let mut kept = Tally::default();
    let mut owner_mismatch = 0u32;
    let mut observed = Vec::new();
    for d in &dials {
        let m = matched
            .get(&(d.owner.as_str(), d.at_ms, d.deal))
            .copied()
            .unwrap_or(Match::NoContact);
        if m == Match::OutOfScope {
            continue;
        }
        if m == Match::OwnerMismatch {
            owner_mismatch = owner_mismatch.saturating_add(1);
        }
        let contacted = m == Match::Contact;
        let industry = deals.get(&d.deal).and_then(|i| i.industry.clone());
        table.add(
            industry.as_deref(),
            Slot::of(d.at_ms, cfg.slot_hours),
            contacted,
        );
        kept.add(contacted);
        if keep_observed {
            observed.push(Observed {
                owner: d.owner.clone(),
                at_ms: d.at_ms,
                deal: d.deal,
                industry,
                contacted,
            });
        }
    }
    drop(deals);
    Ok(BuildOutcome {
        table,
        observed,
        from: first,
        to: last,
        kept,
        marks: marks.len(),
        owner_mismatch,
        before_marks,
        repeats,
        first_mark_day: first_mark,
    })
}

/// 残した表の鍵 (`flow_settings`)
const SAVED_KEY: &str = "call_rank_table";
/// 残した表を使う日数 (仮。表は 90 日分なので、数日古くても点はほとんど変わらない)
const SAVED_DAYS: i64 = 7;
/// 残す大きさの上限 (監査 Turso の 1 行に入る大きさ)
const SAVED_MAX_BYTES: usize = 900_000;

/// 残す形。件数だけを持つ
#[derive(Serialize, Deserialize)]
struct Saved {
    /// 点の作り方 ([`saved_rule`])。違えば使わない
    rule: String,
    built_at: DateTime<Utc>,
    from: NaiveDate,
    to: NaiveDate,
    marks: usize,
    /// (業種, 曜日, 時間帯, 発信, 接触)
    cells: Vec<(String, u8, u8, u32, u32)>,
    /// (曜日, 時間帯, 発信, 接触)
    slots: Vec<(u8, u8, u32, u32)>,
    /// (業種, 発信, 接触)
    industries: Vec<(String, u32, u32)>,
    overall: (u32, u32),
}

/// 表の中身が変わる設定。最低件数・寄せる強さは点を出すときに使うので入れない
fn saved_rule(cfg: &RankConfig) -> String {
    format!(
        "1|{}|{}|{}|{}",
        cfg.lookback_days, cfg.slot_hours, cfg.industry_property, cfg.settle_days
    )
}

impl Saved {
    fn of(b: &Built, cfg: &RankConfig) -> Self {
        let t = &b.table;
        Self {
            rule: saved_rule(cfg),
            built_at: b.built_at,
            from: b.from,
            to: b.to,
            marks: b.marks,
            cells: (t.cells.iter())
                .map(|((i, w, h), n)| (i.clone(), *w, *h, n.dials, n.contacts))
                .collect(),
            slots: (t.slots.iter())
                .map(|((w, h), n)| (*w, *h, n.dials, n.contacts))
                .collect(),
            industries: (t.industries.iter())
                .map(|(i, n)| (i.clone(), n.dials, n.contacts))
                .collect(),
            overall: (t.overall.dials, t.overall.contacts),
        }
    }

    /// 使ってよければ表に戻す
    fn restore(self, cfg: &RankConfig, now: DateTime<Utc>) -> Option<Built> {
        let age = now - self.built_at;
        if self.rule != saved_rule(cfg)
            || age < ChronoDuration::zero()
            || age > ChronoDuration::days(SAVED_DAYS)
            || self.overall.0 == 0
        {
            return None;
        }
        let n = |dials, contacts| Tally { dials, contacts };
        let table = Table {
            cells: (self.cells.into_iter())
                .map(|(i, w, h, d, c)| ((i, w, h), n(d, c)))
                .collect(),
            slots: (self.slots.into_iter())
                .map(|(w, h, d, c)| ((w, h), n(d, c)))
                .collect(),
            industries: (self.industries.into_iter())
                .map(|(i, d, c)| (i, n(d, c)))
                .collect(),
            overall: n(self.overall.0, self.overall.1),
        };
        Some(Built {
            kept: table.overall,
            table,
            built_at: self.built_at,
            from: self.from,
            to: self.to,
            marks: self.marks,
            owner_mismatch: 0,
            before_marks: 0,
            repeats: 0,
            first_mark_day: None,
        })
    }
}

/// 今の表を残す。残せなくても、点はそのまま使える
async fn save_table(audit: &AuditDb, cfg: &RankConfig) {
    let Some(text) = table().and_then(|b| serde_json::to_string(&Saved::of(&b, cfg)).ok()) else {
        return;
    };
    if text.len() > SAVED_MAX_BYTES {
        tracing::warn!(
            bytes = text.len(),
            "[call rank] 表が大きいので残しませんでした"
        );
        return;
    }
    let bytes = text.len();
    let saved = blocking(audit, move |t| {
        t.execute(
            "INSERT INTO flow_settings (key, value, updated_by, updated_at) VALUES (?1, ?2, 'call_rank', ?3)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_by = excluded.updated_by,
               updated_at = excluded.updated_at",
            &[&SAVED_KEY, &text, &Utc::now().to_rfc3339()],
        )
    })
    .await;
    match saved {
        Ok(()) => tracing::info!(bytes, "[call rank] 点の表を残した"),
        Err(e) => tracing::warn!(error = %e, "[call rank] 点の表を残せなかった"),
    }
}

/// 残してある表を読む。無い・使えない・読めないときは `None` (作り直しを待つ)
async fn load_table(audit: &AuditDb, cfg: &RankConfig, now: DateTime<Utc>) -> Option<Built> {
    let rows = blocking(audit, |t| {
        t.query(
            "SELECT value FROM flow_settings WHERE key = ?1",
            &[&SAVED_KEY],
        )
    })
    .await;
    let rows = match rows {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, "[call rank] 残した表を読めなかった");
            return None;
        }
    };
    let saved: Saved = serde_json::from_str(&s(rows.first()?, "value")?).ok()?;
    saved.restore(cfg, now)
}

/// 作った表を使ってよいか。表に入った発信が 0 本なら作れなかった扱いにする
/// (前の表を残す。前の表も無ければ、架電一覧は「まだ用意できていない」と出す)。
/// 印がまだ無い・読めた発信が無いときに、空の表で「できた」とすると、点の無い行が何も知らせずに元の順で並ぶ
fn usable(kept: Tally, marks: usize, before_marks: u32) -> Result<(), String> {
    if kept.dials == 0 {
        return Err(format!(
            "表に入る発信が 0 本でした (印 {marks} 件・印より前で外した発信 {before_marks} 本)。前の表を使い続けます"
        ));
    }
    Ok(())
}

/// 表を作り直してプロセス内に置く
pub async fn rebuild(
    client: &HubSpotClient,
    audit: &AuditDb,
    cfg: &RankConfig,
    now: DateTime<Utc>,
) -> Result<RankStatus, String> {
    let st = store();
    {
        let mut loading = st.loading.lock().expect("call rank loading");
        if *loading {
            return Err("already loading".to_string());
        }
        *loading = true;
    }
    let result = build(client, audit, cfg, now, false).await;
    {
        let mut loading = st.loading.lock().expect("call rank loading");
        *loading = false;
    }
    let o = result?;
    usable(o.kept, o.marks, o.before_marks)?;
    *st.built.lock().expect("call rank built") = Some(Arc::new(Built {
        table: o.table,
        built_at: Utc::now(),
        from: o.from,
        to: o.to,
        kept: o.kept,
        marks: o.marks,
        owner_mismatch: o.owner_mismatch,
        before_marks: o.before_marks,
        repeats: o.repeats,
        first_mark_day: o.first_mark_day,
    }));
    Ok(status())
}

/// 確かめの道具用: 期間の発信 (業種と接触まで付いたもの) を読み直す
pub async fn load_observed(
    client: &HubSpotClient,
    audit: &AuditDb,
    cfg: &RankConfig,
    now: DateTime<Utc>,
) -> Result<Vec<Observed>, String> {
    Ok(build(client, audit, cfg, now, true).await?.observed)
}

/// 朝の業務時間 (8〜19 時 JST) なら 19 時までの時間。そうでなければ 0
pub fn until_off_hours(now: DateTime<Utc>) -> Duration {
    let jst = now + ChronoDuration::hours(9);
    if !(8..19).contains(&jst.hour()) {
        return Duration::ZERO;
    }
    let target = jst
        .date_naive()
        .and_hms_opt(19, 0, 0)
        .expect("19:00")
        .and_utc()
        - ChronoDuration::hours(9);
    (target - now).to_std().unwrap_or(Duration::ZERO)
}

/// 前の起動の表を戻せたとき: 夜の空いた時間 (3:20〜6:00 JST) まで待つ。その間なら 0。
/// 0:10〜3:15 (コンサルKPI の夜の更新など) と 7:00〜9:30 は、ほかの読み取りと重なるので使わない
fn until_night(now: DateTime<Utc>) -> Duration {
    let jst = (now + ChronoDuration::hours(9)).naive_utc();
    let at = |h, m| chrono::NaiveTime::from_hms_opt(h, m, 0).expect("time");
    let start = jst.date().and_time(at(3, 20));
    if jst >= start && jst.time() < at(6, 0) {
        return Duration::ZERO;
    }
    let next = if jst < start {
        start
    } else {
        start + ChronoDuration::days(1)
    };
    (next - jst).to_std().unwrap_or(Duration::ZERO)
}

/// 次の作り直しの時刻 (JST の `hour` 時) までの時間
pub fn until_next_rebuild(now: DateTime<Utc>, hour: u32) -> Duration {
    let jst = now + ChronoDuration::hours(9);
    let today_at = jst
        .date_naive()
        .and_hms_opt(hour.min(23), 0, 0)
        .expect("hour")
        .and_utc()
        - ChronoDuration::hours(9);
    let target = if today_at > now {
        today_at
    } else {
        today_at + ChronoDuration::days(1)
    };
    (target - now).to_std().unwrap_or(Duration::from_secs(60))
}

/// 毎朝 `rebuild_hour_jst` 時に表を作り直す。`CALL_RANK_ENABLED=1` のときだけ動く
pub fn spawn_worker(state: Arc<AppState>) {
    let cfg = RankConfig::from_env();
    if !cfg.enabled {
        return;
    }
    let Some(client) = state.crm_hubspot() else {
        tracing::warn!("[call rank] HubSpot が未接続のため起動しません");
        return;
    };
    let Some(audit) = state.audit.clone() else {
        tracing::warn!("[call rank] 監査 DB が未接続のため起動しません");
        return;
    };
    tracing::info!(
        lookback_days = cfg.lookback_days,
        min_count = cfg.min_count,
        prior_weight = cfg.prior_weight,
        "[call rank] 架電の点の作り直しを始める"
    );
    tokio::spawn(async move {
        // 前の起動で残した表があれば、読み直しを待たずに使う
        let saved = load_table(&audit, &cfg, Utc::now()).await;
        let restored = saved.is_some();
        if let Some(b) = saved {
            tracing::info!(built_at = %b.built_at, dials = b.kept.dials, "[call rank] 残した表を戻した");
            *store().built.lock().expect("call rank built") = Some(Arc::new(b));
        }
        // 初回の 90 日分は、表を戻せていれば夜の空いた時間まで、無ければ業務時間 (8〜19 時 JST) の後まで待つ
        let wait = if restored {
            until_night(Utc::now())
        } else {
            until_off_hours(Utc::now())
        };
        if !wait.is_zero() {
            tracing::info!(
                secs = wait.as_secs(),
                restored,
                "[call rank] 初回の読み込みは空いた時間まで待つ"
            );
            tokio::time::sleep(wait).await;
        }
        loop {
            let mut attempt = 1u32;
            loop {
                let result = {
                    // 起動直後の重い処理は順番待ちにする (最初の 1 回だけ。やり直しで順番を持たない)
                    let _turn = if attempt == 1 {
                        crate::startup_queue::turn("call_rank.build").await
                    } else {
                        None
                    };
                    let _task = crate::mem_watch::task("call_rank.build");
                    rebuild(&client, &audit, &cfg, Utc::now()).await
                };
                match result {
                    Ok(s) => {
                        tracing::info!(
                            dials = s.dials,
                            contacts = s.contacts,
                            cells = s.cells,
                            industries = s.industries,
                            "[call rank] 点の表を作り直した"
                        );
                        save_table(&audit, &cfg).await;
                        break;
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, attempt, "[call rank] 点の表を作れなかった");
                        if attempt >= REBUILD_ATTEMPTS {
                            break;
                        }
                        attempt += 1;
                        // 1 回の失敗で朝が終わるのを避ける (10 分おきに最大 6 回)
                        tokio::time::sleep(Duration::from_secs(REBUILD_RETRY_SECS)).await;
                    }
                }
            }
            tokio::time::sleep(until_next_rebuild(Utc::now(), cfg.rebuild_hour_jst)).await;
        }
    });
}

// ---------------------------------------------------------------------------
// 架電一覧への点
// ---------------------------------------------------------------------------

/// 点順の並びを、点がまだ作れていないときに使ったときの失敗
#[derive(Debug)]
pub enum RankError {
    /// 表がまだ作れていない (`CALL_RANK_ENABLED=1` で毎朝の作り直しが動いているか、起動直後で読み込み中)
    NotReady,
}

/// 一覧の行に点を付け、点の高い順に並べ替える (同じ点は読んだ順)。
/// 業種が読めない取引は業種なし (全体の率に寄る) として扱う
pub async fn rank_items(
    client: &HubSpotClient,
    mut items: Vec<CallQueueItem>,
    now: DateTime<Utc>,
) -> Result<Vec<CallQueueItem>, RankError> {
    let cfg = config();
    let Some(built) = table() else {
        return Err(RankError::NotReady);
    };
    let ids: Vec<u64> = items
        .iter()
        .filter_map(|i| i.deal_id.parse::<u64>().ok())
        .collect();
    if let Err(e) = ensure_deal_info(client, cfg, &ids).await {
        // 業種が読めないときは、読める取引だけ業種あり・読めない取引は全体へ寄せる
        tracing::warn!(
            error_kind = e.error_kind(),
            "call rank: 業種の読み取りに失敗した (読めた取引だけ業種を使う)"
        );
    }
    let deals = store().deals.lock().expect("call rank deals");
    let slot = Slot::of(now.timestamp_millis(), cfg.slot_hours);
    let built_on = jst_date(built.built_at).to_string();
    let mut keyed: Vec<(Option<ContactScore>, usize, CallQueueItem)> = items
        .drain(..)
        .enumerate()
        .map(|(i, mut item)| {
            let industry = item
                .deal_id
                .parse::<u64>()
                .ok()
                .and_then(|d| deals.get(&d))
                .and_then(|info| info.industry.clone());
            let score = built
                .table
                .score(industry.as_deref(), slot, cfg)
                .map(|s| ContactScore {
                    built_on: built_on.clone(),
                    ..s
                });
            item.contact_score = score.clone();
            (score, i, item)
        })
        .collect();
    drop(deals);
    keyed.sort_by(|a, b| {
        let ra = a.0.as_ref().map(|s| s.rate).unwrap_or(-1.0);
        let rb = b.0.as_ref().map(|s| s.rate).unwrap_or(-1.0);
        rb.partial_cmp(&ra)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.1.cmp(&b.1))
    });
    Ok(keyed.into_iter().map(|(_, _, item)| item).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> RankConfig {
        RankConfig {
            min_count: 5,
            prior_weight: 10.0,
            ..RankConfig::default()
        }
    }

    fn slot(weekday: u8, bucket: u8) -> Slot {
        Slot { weekday, bucket }
    }

    /// JST の 2026-10-05 (月) の `hour` 時 `minute` 分のエポック ms
    fn jst(day: u32, hour: u32, minute: u32) -> i64 {
        chrono::NaiveDate::from_ymd_opt(2026, 10, day)
            .unwrap()
            .and_hms_opt(hour, minute, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis()
            - 9 * 3_600_000
    }

    #[test]
    fn 設定の既定と範囲() {
        let d = RankConfig::default();
        assert!(!d.enabled);
        assert_eq!(d.lookback_days, 90);
        assert_eq!(d.industry_property, "gyoukai");
        assert_eq!(d.settle_days, 2);
        let c = RankConfig::from_lookup(|k| {
            Some(match k {
                "CALL_RANK_ENABLED" => "1".to_string(),
                "CALL_RANK_MIN_COUNT" => "0".to_string(),
                "CALL_RANK_PRIOR_WEIGHT" => "-1".to_string(),
                "CALL_RANK_SLOT_HOURS" => "24".to_string(),
                "CALL_RANK_INDUSTRY_PROPERTY" => "日本語".to_string(),
                "CALL_RANK_LOOKBACK_DAYS" => "120".to_string(),
                "CALL_RANK_WINDOW" => "1000".to_string(),
                "CALL_RANK_REBUILD_HOUR_JST" => "24".to_string(),
                "CALL_RANK_SETTLE_DAYS" => "99".to_string(),
                _ => return None,
            })
        });
        assert!(c.enabled);
        assert_eq!(c.min_count, d.min_count, "0 は受け付けない");
        assert_eq!(c.prior_weight, d.prior_weight, "負は受け付けない");
        assert_eq!(c.slot_hours, d.slot_hours, "24 は受け付けない");
        assert_eq!(c.industry_property, d.industry_property);
        assert_eq!(c.lookback_days, 120);
        assert_eq!(c.window, d.window, "上限を超える値は受け付けない");
        assert_eq!(c.rebuild_hour_jst, d.rebuild_hour_jst);
        assert_eq!(c.settle_days, d.settle_days, "31 日以上は受け付けない");
    }

    #[test]
    fn 枠はjstの曜日と時になる() {
        // 2026-10-05 は月曜日。JST 10:00 = UTC 01:00
        assert_eq!(Slot::of(jst(5, 10, 0), 1), slot(0, 10));
        // 2 時間枠なら 5 番目 (10〜11 時)
        assert_eq!(Slot::of(jst(5, 10, 0), 2), slot(0, 5));
        // JST 0:00 は前の日の UTC 15:00
        assert_eq!(Slot::of(jst(6, 0, 0), 1), slot(1, 0), "火曜の 0 時");
        assert_eq!(
            jst_day_of(jst(6, 0, 0)),
            chrono::NaiveDate::from_ymd_opt(2026, 10, 6).unwrap()
        );
    }

    /// 業種 A: 月 10 時 10 本中 5 接触 / 火 14 時 15 本中 1 接触 / 金 11 時 2 本中 0 接触
    /// 業種 B: 月 10 時 1 本中 1 接触 / 金 11 時 1 本中 1 接触
    /// 業種なし: 水 9 時 100 本中 10 接触
    fn sample_table() -> Table {
        let mut t = Table::default();
        for _ in 0..5 {
            t.add(Some("A"), slot(0, 10), true);
            t.add(Some("A"), slot(0, 10), false);
        }
        for _ in 0..14 {
            t.add(Some("A"), slot(1, 14), false);
        }
        t.add(Some("A"), slot(1, 14), true);
        for _ in 0..2 {
            t.add(Some("A"), slot(4, 11), false);
        }
        t.add(Some("B"), slot(0, 10), true);
        t.add(Some("B"), slot(4, 11), true);
        for i in 0..100 {
            t.add(None, slot(2, 9), i < 10);
        }
        t
    }

    #[test]
    fn 件数の足りない枠は_同じ曜日時間帯_業種_全体_の順に寄せる() {
        let t = sample_table();
        let c = cfg();
        // 枠の件数が足りている → 枠そのまま
        let s = t.score(Some("A"), slot(0, 10), &c).unwrap();
        assert_eq!(s.basis, BASIS_CELL);
        assert_eq!(s.prior_basis, "");
        assert!((s.rate - 0.5).abs() < 1e-9);
        assert_eq!((s.dials, s.contacts), (10, 5));
        assert_eq!((s.prior_dials, s.prior_contacts), (0, 0));

        // 枠が 0 本・同じ曜日時間帯も 0 本・業種は足りている → 業種の率 (27 本中 6 接触 = 22.2%)
        let s = t.score(Some("A"), slot(3, 15), &c).unwrap();
        assert_eq!(s.basis, BASIS_BLEND);
        assert_eq!(s.prior_basis, BASIS_INDUSTRY);
        assert!((s.rate - 6.0 / 27.0).abs() < 1e-9, "{}", s.rate);
        assert_eq!((s.dials, s.contacts), (0, 0));
        assert_eq!((s.prior_dials, s.prior_contacts), (27, 6));

        // 枠が足りない・同じ曜日時間帯は足りている → 業種より先に、同じ曜日時間帯の率に寄せる
        // (B の業種は 2 本しかないので、業種の率には寄らない)
        let s = t.score(Some("B"), slot(0, 10), &c).unwrap();
        assert_eq!(s.basis, BASIS_BLEND);
        assert_eq!(s.prior_basis, BASIS_SLOT);
        assert_eq!((s.dials, s.contacts), (1, 1));
        assert_eq!((s.prior_dials, s.prior_contacts), (11, 6));
        assert!(
            (s.rate - (1.0 + 10.0 * 6.0 / 11.0) / 11.0).abs() < 1e-9,
            "{}",
            s.rate
        );

        // 業種なしも、同じ曜日時間帯の率に寄せる
        let s = t.score(None, slot(0, 10), &c).unwrap();
        assert_eq!(s.prior_basis, BASIS_SLOT);
        assert_eq!(s.prior_dials, 11);

        // 同じ曜日時間帯の件数が足りない → 業種へ
        let s = t.score(Some("A"), slot(4, 11), &c).unwrap();
        assert_eq!(s.prior_basis, BASIS_INDUSTRY);
        assert_eq!((s.dials, s.contacts), (2, 0));
        assert_eq!((s.prior_dials, s.prior_contacts), (27, 6));

        // 業種も足りない → 全体へ
        let s = t.score(Some("B"), slot(4, 11), &c).unwrap();
        assert_eq!(s.prior_basis, BASIS_OVERALL);
        assert_eq!(
            (s.prior_dials, s.prior_contacts),
            (t.overall().dials, t.overall().contacts)
        );

        // 表が空なら点は無い
        assert!(Table::default().score(Some("A"), slot(0, 10), &c).is_none());
    }

    #[test]
    fn 寄せる強さが0なら広い枠の率に置き換える() {
        let t = sample_table();
        let c = RankConfig {
            min_count: 5,
            prior_weight: 0.0,
            ..RankConfig::default()
        };
        // 枠の件数が足りている → 枠そのまま
        let s = t.score(Some("A"), slot(0, 10), &c).unwrap();
        assert_eq!(s.basis, BASIS_CELL);
        // 枠の件数が足りない (0 本) → 業種の率 (27 本中 6 接触) に置き換える
        let s = t.score(Some("A"), slot(3, 15), &c).unwrap();
        assert_eq!(s.basis, BASIS_INDUSTRY);
        assert_eq!(s.prior_basis, BASIS_INDUSTRY);
        assert!((s.rate - 6.0 / 27.0).abs() < 1e-9);
        assert_eq!((s.dials, s.contacts), (0, 0));
        assert_eq!((s.prior_dials, s.prior_contacts), (27, 6));
    }

    fn dial(owner: &str, at_ms: i64, deal: u64) -> Dial {
        Dial {
            owner: owner.to_string(),
            at_ms,
            deal,
        }
    }
    fn mark(owner: &str, at_ms: i64, status: &str, contacted: Option<bool>) -> Mark {
        Mark {
            owner: owner.to_string(),
            at_ms,
            status: status.to_string(),
            contacted,
        }
    }

    #[test]
    fn 印は同じ担当者で時刻の近いものに1つだけ当たる() {
        let dials = vec![
            dial("o1", 1_000_000, 1),
            dial("o1", 1_060_000, 1),
            dial("o2", 1_000_000, 1),
            dial("o1", 5_000_000, 1),
        ];
        let marks = vec![
            mark("o1", 1_010_000, "judged", Some(true)),
            mark("o1", 1_050_000, "judged", Some(false)),
            mark("o2", 1_000_000, "out_of_scope", None),
            mark("o9", 1_000_000, "judged", Some(true)),
        ];
        let got = classify(&dials, &marks, 180_000);
        assert_eq!(
            got,
            vec![
                Match::Contact,
                Match::NoContact,
                Match::OutOfScope,
                Match::NoContact
            ]
        );
        // 同じ印は 2 本の発信には当たらない (1 本目に使われたら 2 本目は印なし)
        let dials = vec![dial("o1", 1_000_000, 1), dial("o1", 1_010_000, 1)];
        let marks = vec![mark("o1", 1_005_000, "judged", Some(true))];
        assert_eq!(
            classify(&dials, &marks, 180_000),
            vec![Match::Contact, Match::NoContact]
        );
        // 3 分を超える印には当たらない
        let dials = vec![dial("o1", 1_000_000, 1)];
        let marks = vec![mark("o1", 1_000_000 + 180_001, "judged", Some(true))];
        assert_eq!(classify(&dials, &marks, 180_000), vec![Match::NoContact]);
    }

    #[test]
    fn 判定待ちと取れない印は分母からも外し_担当者の食い違いは数える() {
        let dials = vec![dial("o1", 1_000_000, 1)];
        // 判定待ち・取れない電話は、接触かどうか分からないので分母からも外す
        for status in ["pending", "unavailable", "out_of_scope"] {
            let marks = vec![mark("o1", 1_000_000, status, None)];
            assert_eq!(
                classify(&dials, &marks, 180_000),
                vec![Match::OutOfScope],
                "{status}"
            );
        }
        // 近くに他の担当者の印だけがあるときは食い違い (分母には入るが接触に数えない)
        let marks = vec![mark("o2", 1_000_000, "judged", Some(true))];
        assert_eq!(
            classify(&dials, &marks, 180_000),
            vec![Match::OwnerMismatch]
        );
        // ほかの担当者の印でも、その人の発信に当たる印 (同じ時刻にその人がかけた電話) は食い違いにしない
        let both = vec![dial("o1", 1_000_000, 1), dial("o2", 1_000_000, 2)];
        assert_eq!(
            classify(&both, &marks, 180_000),
            vec![Match::NoContact, Match::Contact]
        );
        // 残った印 1 つは、食い違いとしても 1 本にだけ当てる
        let two = vec![dial("o1", 1_000_000, 1), dial("o3", 1_010_000, 3)];
        assert_eq!(
            classify(&two, &marks, 180_000),
            vec![Match::OwnerMismatch, Match::NoContact]
        );
    }

    /// レビュー PR765 (3 回目) の再現 1: 不在の電話が、すぐ後のつながった電話の印を取らない
    #[test]
    fn 不在の電話はすぐ後のつながった電話の印を取らない() {
        // 同じ人。取引 1 に 0 秒 (不在)、取引 2 に 90 秒 (つながった。印は 90 秒)
        let dials = vec![dial("o1", 1_000_000, 1), dial("o1", 1_090_000, 2)];
        let marks = vec![mark("o1", 1_090_000, "judged", Some(true))];
        assert_eq!(
            classify(&dials, &marks, 180_000),
            vec![Match::NoContact, Match::Contact]
        );
    }

    /// レビュー PR765 (3 回目) の再現 2: 1 本の電話が 2 つの取引に結ぶときは、両方に同じ印
    #[test]
    fn 一本の電話が二つの取引に結ぶときは両方に同じ印() {
        let dials = vec![dial("o1", 1_000_000, 1), dial("o1", 1_000_000, 2)];
        let marks = vec![mark("o1", 1_000_000, "judged", Some(true))];
        assert_eq!(
            classify(&dials, &marks, 180_000),
            vec![Match::Contact, Match::Contact]
        );
        // 食い違いも、同じ 1 本の電話の行には同じ結果
        let marks = vec![mark("o2", 1_000_000, "judged", Some(true))];
        assert_eq!(
            classify(&dials, &marks, 180_000),
            vec![Match::OwnerMismatch, Match::OwnerMismatch]
        );
    }

    /// 表に入れない電話 (取引に結び付かない電話など) の印を、そばの別の担当者の電話が食い違いとして取らない
    #[test]
    fn 外す電話の印もその電話に当てる() {
        let dials = vec![dial("o1", 1_000_000, NO_DEAL), dial("o2", 1_000_000, 5)];
        let marks = vec![mark("o1", 1_000_000, "judged", Some(true))];
        assert_eq!(
            classify(&dials, &marks, 180_000),
            vec![Match::Contact, Match::NoContact]
        );
    }

    /// レビュー PR765 (3 回目) の再現 3: 印が 1 つも無く、表に入る発信が 0 本なら、作れなかった扱い
    #[test]
    fn 表に入る発信が0本なら作れなかった扱い() {
        assert!(usable(Tally::default(), 0, 4).is_err());
        assert!(usable(
            Tally {
                dials: 1,
                contacts: 0
            },
            3,
            0
        )
        .is_ok());
    }

    #[test]
    fn 複数の印から最も近いものに当たる() {
        let dials = vec![dial("o1", 1_000_000, 1)];
        let marks = vec![
            mark("o1", 1_090_000, "judged", Some(false)),
            mark("o1", 1_010_000, "judged", Some(true)),
        ];
        assert_eq!(classify(&dials, &marks, 180_000), vec![Match::Contact]);
    }

    #[test]
    fn 表に入れる発信を選ぶ() {
        let mut deals = HashMap::new();
        deals.insert(
            1,
            DealInfo {
                in_queue: true,
                industry: Some("A".to_string()),
            },
        );
        deals.insert(2, DealInfo::default());
        let owners: HashSet<String> = ["o1".to_string()].into_iter().collect();
        let dials = vec![
            dial("o1", jst(5, 11, 0), 1), // 同じ取引 × 日の 2 本目 → 外す
            dial("o1", jst(5, 10, 0), 1), // 入れる
            dial("o1", jst(6, 10, 0), 1), // 別の日 → 入れる
            dial("o2", jst(5, 12, 0), 1), // 印が付かない人 → 外す
            dial("o1", jst(5, 13, 0), 2), // 架電一覧の取引でない → 外す
            dial("o1", jst(4, 10, 0), 1), // 印のある最初の日より前 → 外す
        ];
        let first_mark = chrono::NaiveDate::from_ymd_opt(2026, 10, 5).unwrap();
        let (got, before_marks, repeats) = select_dials(&dials, &deals, &owners, Some(first_mark));
        assert_eq!(before_marks, 1);
        assert_eq!(repeats, 1);
        // 時刻の古い順。同じ取引 × 日は最初の 1 本だけ
        assert_eq!(
            got.iter().map(|d| d.at_ms).collect::<Vec<_>>(),
            vec![jst(5, 10, 0), jst(6, 10, 0)]
        );
        // 印が 1 つも無ければ、どの日も「印のある最初の日より前」と同じなので、全部外す
        // (入れると、全部が「つながらなかった」の表になる)
        let (all, before, repeats) = select_dials(&dials, &deals, &owners, None);
        assert_eq!((before, repeats), (4, 0));
        assert!(all.is_empty());
    }

    fn obs_at(
        owner: &str,
        day: u32,
        hour: u32,
        minute: u32,
        industry: Option<&str>,
        contacted: bool,
    ) -> Observed {
        Observed {
            owner: owner.to_string(),
            at_ms: jst(day, hour, minute),
            deal: u64::from(day) * 10_000 + u64::from(hour) * 100 + u64::from(minute),
            industry: industry.map(str::to_string),
            contacted,
        }
    }

    #[test]
    fn 確かめは学習と確かめる期間を分け点の並びと実際にかけた順を比べる() {
        // 学習: 業種 A は 9 時につながりやすい (10 本中 8)、業種 B はつながりにくい (10 本中 1)
        let mut all = Vec::new();
        for i in 0..10 {
            all.push(obs_at("o1", 1, 9, i, Some("A"), i < 8));
            all.push(obs_at("o1", 1, 9, 20 + i, Some("B"), i < 1));
        }
        // 確かめる日 (10/15): 実際は B 6 本 → A 6 本の順にかけた (分は 0〜5 と 6〜11)。点の並びなら A が先に来る
        for i in 0..6u32 {
            all.push(obs_at("o1", 15, 9, i, Some("B"), i == 0));
            all.push(obs_at("o1", 15, 9, 6 + i, Some("A"), i < 4));
        }
        let c = RankConfig {
            min_count: 5,
            prior_weight: 10.0,
            ..RankConfig::default()
        };
        let e = EvalConfig {
            eval_days: 1,
            top_k: 6,
            min_calls: 5,
        };
        let r = evaluate(&all, &c, &e).unwrap();
        assert_eq!(r.train_from, "2026-10-01");
        assert_eq!(r.train_to, "2026-10-14");
        assert_eq!(r.eval_from, "2026-10-15");
        assert_eq!(r.eval_to, "2026-10-15");
        assert_eq!(r.train_dials, 20);
        assert_eq!(r.eval_dials, 12);
        assert_eq!(r.groups, 1);
        // 実際にかけた順の上位 6 本 = B 6 本 (接触 1)
        assert_eq!(
            r.baseline,
            Tally {
                dials: 6,
                contacts: 1
            }
        );
        // 点の並びの上位 6 本 = A 6 本 (接触 4)
        assert_eq!(
            r.scored,
            Tally {
                dials: 6,
                contacts: 4
            }
        );
        assert!(r.lift_points() > 0.0);
        assert_eq!(r.train_overall.dials, 20);
        // 確かめる期間の発信は表に入っていない
        assert_eq!(r.train_overall.contacts, 9);
    }

    #[test]
    fn 確かめでは_1組の電話に1つの時刻の枠で点を付ける() {
        // 学習: 業種 A は 9 時につながりにくく 10 時につながりやすい。業種 B は逆
        let mut all = Vec::new();
        for i in 0..10u32 {
            all.push(obs_at("o1", 1, 9, i, Some("A"), i < 1));
            all.push(obs_at("o1", 1, 10, i, Some("A"), i < 9));
            all.push(obs_at("o1", 1, 9, 20 + i, Some("B"), i < 9));
            all.push(obs_at("o1", 1, 10, 20 + i, Some("B"), i < 1));
        }
        // 確かめる日: 同じ組に 9 時と 10 時の電話が混ざる。B は 2 本とも接触、A は 2 本とも非接触
        all.push(obs_at("o1", 15, 9, 0, Some("B"), true));
        all.push(obs_at("o1", 15, 9, 1, Some("A"), false));
        all.push(obs_at("o1", 15, 10, 0, Some("B"), true));
        all.push(obs_at("o1", 15, 10, 1, Some("A"), false));
        let c = RankConfig {
            min_count: 5,
            prior_weight: 10.0,
            ..RankConfig::default()
        };
        let e = EvalConfig {
            eval_days: 1,
            top_k: 2,
            min_calls: 4,
        };
        let r = evaluate(&all, &c, &e).unwrap();
        assert_eq!(r.groups, 1);
        // 実際にかけた順の上位 2 本 = B (9 時) と A (9 時) → 接触 1
        assert_eq!(
            r.baseline,
            Tally {
                dials: 2,
                contacts: 1
            }
        );
        // 組の時刻 (最初の電話の 9 時) の枠で点を付けるので、9 時につながりやすい B が 2 本とも先に来る → 接触 2。
        // 電話ごとの時刻で点を付けると「10 時につながりやすい A (10 時)」が混ざって 1 になる (本番で取れない差)
        assert_eq!(
            r.scored,
            Tally {
                dials: 2,
                contacts: 2
            }
        );
    }

    #[test]
    fn 確かめる期間の本数が足りない組は比べない() {
        let all = vec![
            obs_at("o1", 1, 9, 0, Some("A"), true),
            obs_at("o1", 2, 9, 0, Some("A"), false),
            obs_at("o1", 2, 9, 1, Some("A"), true),
        ];
        let r = evaluate(
            &all,
            &RankConfig::default(),
            &EvalConfig {
                eval_days: 1,
                top_k: 2,
                min_calls: 5,
            },
        )
        .unwrap();
        assert_eq!(r.groups, 0);
        assert_eq!(r.baseline, Tally::default());
        assert_eq!(r.scored, Tally::default());
        // 発信が無ければ何も返さない
        assert!(evaluate(&[], &RankConfig::default(), &EvalConfig::default()).is_none());
    }

    #[test]
    fn 次の作り直しの時間と_初回の読み込みを避ける時間() {
        // JST 2026-10-05 06:00 (= UTC 2026-10-04 21:00) → 7 時まで 1 時間
        let now = chrono::NaiveDate::from_ymd_opt(2026, 10, 4)
            .unwrap()
            .and_hms_opt(21, 0, 0)
            .unwrap()
            .and_utc();
        assert_eq!(until_next_rebuild(now, 7), Duration::from_secs(3_600));
        // JST 08:00 → 次の日の 7 時まで 23 時間
        let now = chrono::NaiveDate::from_ymd_opt(2026, 10, 4)
            .unwrap()
            .and_hms_opt(23, 0, 0)
            .unwrap()
            .and_utc();
        assert_eq!(until_next_rebuild(now, 7), Duration::from_secs(23 * 3_600));
        // 朝の業務時間 (8〜19 時 JST) は 19 時まで待つ
        let now = chrono::NaiveDate::from_ymd_opt(2026, 10, 4)
            .unwrap()
            .and_hms_opt(23, 0, 0)
            .unwrap()
            .and_utc();
        assert_eq!(until_off_hours(now), Duration::from_secs(11 * 3_600));
        // 19 時ちょうど (UTC 10:00) と 7 時 (UTC 22:00) は待たない
        let jst19 = chrono::NaiveDate::from_ymd_opt(2026, 10, 5)
            .unwrap()
            .and_hms_opt(10, 0, 0)
            .unwrap()
            .and_utc();
        assert_eq!(until_off_hours(jst19), Duration::ZERO, "19 時");
        let jst7 = chrono::NaiveDate::from_ymd_opt(2026, 10, 4)
            .unwrap()
            .and_hms_opt(22, 0, 0)
            .unwrap()
            .and_utc();
        assert_eq!(until_off_hours(jst7), Duration::ZERO, "7 時");
    }

    #[test]
    fn 表を戻せたときの読み直しは_夜の空いた時間まで待つ() {
        let wait = |h, m| until_night(DateTime::from_timestamp_millis(jst(5, h, m)).unwrap());
        let mins = |m: u64| Duration::from_secs(m * 60);
        assert_eq!(wait(1, 30), mins(110));
        assert_eq!(wait(3, 20), Duration::ZERO);
        assert_eq!(wait(5, 59), Duration::ZERO);
        assert_eq!(wait(7, 0), mins(20 * 60 + 20));
        assert_eq!(wait(19, 5), mins(8 * 60 + 15));
    }

    #[test]
    fn 残した表は同じ点に戻り_設定が違うか古ければ使わない() {
        let c = cfg();
        let mut t = Table::default();
        for i in 0..6 {
            t.add(Some("物流"), slot(1, 10), i % 2 == 0);
            t.add(None, slot(2, 11), i == 0);
        }
        let now = DateTime::from_timestamp(1_798_000_000, 0).unwrap();
        let built = Built {
            kept: t.overall(),
            table: t,
            built_at: now,
            from: jst_date(now),
            to: jst_date(now),
            marks: 3,
            owner_mismatch: 0,
            before_marks: 0,
            repeats: 0,
            first_mark_day: None,
        };
        let text = serde_json::to_string(&Saved::of(&built, &c)).unwrap();
        let back = |c: &RankConfig, days: i64| {
            serde_json::from_str::<Saved>(&text)
                .unwrap()
                .restore(c, now + ChronoDuration::days(days))
        };
        let b = back(&c, 7).unwrap();
        for (i, at) in [
            (Some("物流"), slot(1, 10)),
            (None, slot(2, 11)),
            (Some("物流"), slot(3, 9)),
        ] {
            assert_eq!(b.table.score(i, at, &c), built.table.score(i, at, &c));
        }
        assert_eq!(b.kept, built.kept);
        assert!(back(&c, 8).is_none() && back(&c, -1).is_none());
        let other = RankConfig {
            slot_hours: 2,
            ..cfg()
        };
        assert!(back(&other, 1).is_none());
    }
}
