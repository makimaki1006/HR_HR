//! コンサルKPI の夜の更新を HR_HR の中で定時に回す (C5)。
//!
//! 既定は動かさない。`CONSULTING_SYNC_ENABLED=1` のときだけ周回を始め、`CONSULTING_SYNC_MODE=live` のときだけ書く
//! (それ以外は作って数えるだけ)。書き先は `CONSULTING_SPREADSHEET_ID` の専用のシートだけで、無いとき・
//! `SPREADSHEET_ID` (今の共通のシート) と同じとき・書き先だけ別 (`CONSULTING_WRITE_SPREADSHEET_ID`) のときは始めない。
//!
//! 時刻: 日本時間の火〜土の 1:00〜2:30 に始める (Python の夜の更新は月〜金の 21:30 で、同じ夜を受け持つ)。
//! 3:30〜5:00 はシートに書かない (朝 4:30 にコンサルKPI の台帳がシートを読むため)。読み取りと組み立ては 80 分か 3:05 の
//! 早い方で打ち切り、書く段は 3:15 を過ぎたら次の表に進まず戻す。途中で止まった回の残りを片付ける・戻すのを始めるのも
//! 3:15 までで、3:15〜5:00 は待つ。1:00 に始めるので、失敗した夜も 2:30 までにやり直せる。
//!
//! やり直し: 間隔は前の回が終わった時刻から 15 分 (書いてはいけない理由で止めた回は 45 分)、1 晩 3 回まで。
//! - 始める前にアプリのメモリを測り、上限まで `CONSULTING_SYNC_MEM_HEADROOM_MB` (既定 800MB) の空きが無ければ始めない
//!   (回数に数えない。空いたら同じ時間帯の中で始める)。
//! - メモリで止めた回のあとは、アプリの量がそのときより 200MB 以上減るまで始めない。
//! - 書いてはいけない理由で止めた回のあと、次の回も同じ理由で止まったら、その夜はもう始めない。
//!
//! 途中で止まった書き込み: 起動したとき (時刻・曜日によらない) と、書く途中で戻せなかったあと・別の起動が書いていたあとは
//! 15 分おきに、残ったロックを見て戻す (`writer::recover`)。ロックには起動ごとの印と最後の更新時刻があり、
//! 入れ替えで新旧 2 つの起動が重なる間は、別の起動のロックを 30 分は触らない。
//!
//! 1 回の流れ: 専用のシートの `CS_` のタブを全部読む → C1 → C2 → C4 (C3 を含む) → 書く表・`CS_メタ`・
//! `CS_日次状態` を作る → 書く (`writer::commit`) → 画面が覚えた表を捨てる。
//! AI の夜 (`CONSULTING_NIGHTLY_AI=1` で MiniMax の鍵がある夜) だけ書く表: `CS_メール履歴`・`CS_MTG実施日_メール由来`・
//! `CS_通話要約` (`writer::AI_NIGHT_TABLES`)。AI を使わない夜は作るが書かない。
//! 書かない表: `CS_月次スナップショット` (台帳から作る。この更新では作らない)。
//!
//! 済んだかは `CS_日次状態` の「どこまで読んだか」(through) で決める。今日の 1:00 より後なら済み
//! (再起動しても流し直さない)。読み取りに失敗した取引を外して続ける Python の仕組みは無い。読み取りの
//! 一時的な失敗は、HubSpot は 1 回の呼び出しで 6 回まで、段 (C1・C2・C4) ごとに 2 回まで (30 秒・90 秒あけて)、
//! 周回で 3 回までやり直し、それでも駄目ならその夜は書かずに前の表のまま残す。

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveTime, TimeZone, Utc, Weekday};

use super::writer::{self, GoogleSheets, Planned, SheetApi, WriteError};
use super::{calls, mail, mtg, night_log, state, Previous, Table};
use crate::crm::talk_review::zoom::ZoomClient;
use crate::handlers::portal_test::google::GoogleSa;
use crate::hubspot::{HubSpotClient, HubSpotError};

pub const META: &str = "CS_メタ";
const AT: (u32, u32) = (1, 0);
/// これより後には始めない
const LAST_START: (u32, u32) = (2, 30);
/// 読み取りと組み立てはこの時刻で打ち切る (80 分より早ければ)
const BUILD_END: (u32, u32) = (3, 5);
/// AI の夜 (`ai_night`) の組み立ての締め切り。AI の夜は書く表が 3 枚増えて書く段が長くなるので、3:15 の前に書き終え、
/// 書く途中で失敗しても戻し終えられるよう早める。AI の段を止める時刻 (`AiTimes`) もこの締め切りから数える
const AI_BUILD_END: (u32, u32) = (2, 50);
/// 書く段はこの時刻を過ぎたら次の表に進まない (4:30 の台帳の前に終える)
const WRITE_END: (u32, u32) = (3, 15);
/// 残りの片付け・戻しを始めない時間帯。3:30〜5:00 はシートに書かない (朝 4:30 に台帳がシートを読む) ので、
/// 書く段の終わり (3:15) から待つ
const NO_WRITE: ((u32, u32), (u32, u32)) = ((3, 15), (5, 0));
/// やり直しの間隔 (前の回が終わった時刻から)
const RETRY_AFTER: Duration = Duration::from_secs(15 * 60);
/// 書いてはいけない理由で止めた回のあとの間隔
const RETRY_AFTER_BLOCKED: Duration = Duration::from_secs(45 * 60);
const MAX_ATTEMPTS: u32 = 3;
/// 種別の判定・会社名の読み取り・取引の選択は、組み立ての締め切りのこの長さ前で新しい件を止める (Python の 40 分)
const AI_RESERVE: Duration = Duration::from_secs(40 * 60);
/// この長さ前には、読んでいる途中の件も待たずに終える
/// 通話の要約は締め切りの 25 分前で新しい件を止める (Python の `stop_at(1500)`)
const CALL_RESERVE: Duration = Duration::from_secs(25 * 60);
/// MTG の内容の読み取り (議事) の新しい件は締め切りの 25 分前まで始める。通話の要約と並べて動かすので、
/// Python の 40 分 (議事のあとに通話を回すための残し) より遅くまで始められる。途中の件は 8 分前に打ち切る
const MTG_RESERVE: Duration = Duration::from_secs(25 * 60);
const AI_HARD_RESERVE: Duration = Duration::from_secs(8 * 60);
/// 毎晩の新しいメールの読み取りは締め切りの 55 分前で新しいメールを止め、50 分前で途中のメールも待たずに終える
/// (MTG の内容の読み取りと通話の要約の時間を残す。読めなかったメールは過去分の読み取りに回る)
const MAIL_RESERVE: Duration = Duration::from_secs(55 * 60);
const MAIL_HARD_RESERVE: Duration = Duration::from_secs(50 * 60);
/// 過去分のメールの読み取りは、ほかの段のあと、締め切りの 10 分前で新しいメールを止める (途中のメールは 8 分前で打ち切る)
const BACKFILL_RESERVE: Duration = Duration::from_secs(10 * 60);
const BUILD_LIMIT: Duration = Duration::from_secs(80 * 60);

/// AI の段の時刻 (組み立ての締め切りから逆に数える)。議事と通話の要約は並べて動かし、
/// どちらも毎晩の新しい分から読む (たまった分は残りの時間で読む)
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct AiTimes {
    /// 毎晩の新しいメールを止める・打ち切る
    pub mail_stop: Option<Instant>,
    pub mail_hard: Option<Instant>,
    /// 種別の判定・会社名の読み取り・取引の選択の新しい件を止める
    pub link_stop: Option<Instant>,
    /// 議事の新しい件を止める
    pub mtg_stop: Option<Instant>,
    /// 通話の要約の新しい電話を止める
    pub call_stop: Option<Instant>,
    /// 過去分のメールの新しいメールを止める
    pub backfill_stop: Option<Instant>,
    /// 読んでいる途中の件も待たずに終える (議事・取引の選択・通話・過去分のメール)
    pub hard: Option<Instant>,
}

impl AiTimes {
    pub fn new(deadline: Option<Instant>) -> Self {
        Self::scaled(deadline, 1, 1)
    }

    /// 試験用に時間を縮める (`num / den` 倍)
    pub fn scaled(deadline: Option<Instant>, num: u32, den: u32) -> Self {
        let at = |r: Duration| deadline.map(|d| d - r * num / den);
        Self {
            mail_stop: at(MAIL_RESERVE),
            mail_hard: at(MAIL_HARD_RESERVE),
            link_stop: at(AI_RESERVE),
            mtg_stop: at(MTG_RESERVE),
            call_stop: at(CALL_RESERVE),
            backfill_stop: at(BACKFILL_RESERVE),
            hard: at(AI_HARD_RESERVE),
        }
    }
}
/// 残ったロックを見直す間隔 (戻せなかったあと・別の起動が書いていたあと)
const RECOVER_EVERY: Duration = Duration::from_secs(15 * 60);
/// 始める前に要る空き (MB)。夜の更新が足す分の目安
const HEADROOM_ENV: &str = "CONSULTING_SYNC_MEM_HEADROOM_MB";
const HEADROOM_DEFAULT_MB: u64 = 800;
/// メモリで止めた回のあと、アプリの量がこれだけ減るまで始めない (MB)
const MEM_RETRY_DROP_MB: u64 = 200;

fn jst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).expect("日本時間")
}

fn hm((h, m): (u32, u32)) -> NaiveTime {
    NaiveTime::from_hms_opt(h, m, 0).expect("時刻")
}

/// 動かす曜日 (火〜土)
fn runs_on(d: NaiveDate) -> bool {
    !matches!(d.weekday(), Weekday::Sun | Weekday::Mon)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub live: bool,
    pub spreadsheet_id: String,
    pub internal_domains: Vec<String>,
    pub depts: Vec<String>,
    pub signals_stamp: String,
    pub choices_stamp: String,
    /// AI の段 (C6) を動かすか (`CONSULTING_NIGHTLY_AI=1`。鍵は `MINIMAX_API_KEY`)
    pub ai: bool,
    /// MTG の内容の読み取りの 1 晩の件数の上限 (`CONSULTING_MTG_LIMIT`、既定 1000。Python の `--mtg-limit`)
    pub mtg_limit: usize,
    /// MTG の内容の読み取りの並列 (`CONSULTING_MTG_WORKERS`、既定 8)
    pub mtg_workers: usize,
    /// 通話の要約の 1 晩の件数の上限 (`CONSULTING_CALL_LIMIT`、既定 395。Python の `call_limit`)
    pub call_limit: usize,
    /// 通話の要約の並列 (`CONSULTING_CALL_WORKERS`、既定 8)
    pub call_workers: usize,
    /// 種別の判定・会社名の読み取り・取引の選択のそれぞれの 1 晩の件数 (`CONSULTING_CLASSIFY_LIMIT`、既定 1000)
    pub classify_limit: usize,
}

fn list(v: Option<String>) -> Vec<String> {
    v.unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

impl Config {
    /// 動かさないなら `Ok(None)`。書き先が使えないなら `Err` (始めない)
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, String> {
        let get = |k: &str| {
            get(k)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        if get("CONSULTING_SYNC_ENABLED").as_deref() != Some("1") {
            return Ok(None);
        }
        let Some(id) = get("CONSULTING_SPREADSHEET_ID") else {
            return Err("専用のシート (CONSULTING_SPREADSHEET_ID) が未設定".into());
        };
        if get("SPREADSHEET_ID").as_deref() == Some(id.as_str()) {
            return Err("CONSULTING_SPREADSHEET_ID が今の共通のシートと同じ".into());
        }
        if get("CONSULTING_WRITE_SPREADSHEET_ID").is_some_and(|w| w != id) {
            return Err(
                "CONSULTING_WRITE_SPREADSHEET_ID が読み先と違う (書き先と画面の読み先を同じにする)"
                    .into(),
            );
        }
        Ok(Some(Self {
            live: get("CONSULTING_SYNC_MODE").as_deref() == Some("live"),
            spreadsheet_id: id,
            internal_domains: list(get("CONSULTING_INTERNAL_DOMAINS"))
                .into_iter()
                .map(|d| d.to_lowercase())
                .collect(),
            depts: list(get("CONSULTING_ZOOM_DEPTS")),
            signals_stamp: get("CONSULTING_LINK_SIGNALS_STAMP").unwrap_or_default(),
            choices_stamp: get("CONSULTING_DEAL_CHOICE_STAMP").unwrap_or_default(),
            ai: get("CONSULTING_NIGHTLY_AI").as_deref() == Some("1"),
            mtg_limit: get("CONSULTING_MTG_LIMIT")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1000),
            mtg_workers: get("CONSULTING_MTG_WORKERS")
                .and_then(|v| v.parse().ok())
                .filter(|&n: &usize| n > 0)
                .unwrap_or(8),
            call_limit: get("CONSULTING_CALL_LIMIT")
                .and_then(|v| v.parse().ok())
                .unwrap_or(395),
            call_workers: get("CONSULTING_CALL_WORKERS")
                .and_then(|v| v.parse().ok())
                .filter(|&n: &usize| n > 0)
                .unwrap_or(8),
            classify_limit: get("CONSULTING_CLASSIFY_LIMIT")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1000),
        }))
    }
}

/// `from` から、その日 (日本時間) の `at` までの長さ。過ぎていれば 0
fn until(from: DateTime<Utc>, at: (u32, u32)) -> Duration {
    let local = from.with_timezone(&jst());
    let end = jst()
        .from_local_datetime(&local.date_naive().and_time(hm(at)))
        .single()
        .expect("時刻");
    (end - local).to_std().unwrap_or(Duration::ZERO)
}

/// 今がシートに書かない時間帯 (3:30〜5:00) か
pub fn no_write_now(now: DateTime<FixedOffset>) -> bool {
    now.time() >= hm(NO_WRITE.0) && now.time() < hm(NO_WRITE.1)
}

/// 今が始めてよい時刻か (曜日・1:00〜2:30)
pub fn in_window(now: DateTime<FixedOffset>) -> bool {
    runs_on(now.date_naive()) && now.time() >= hm(AT) && now.time() < hm(LAST_START)
}

/// `CS_日次状態` の through が今日の 1:00 より後なら済み
pub fn done_today(through: &str, now: DateTime<FixedOffset>) -> bool {
    let Ok(t) = DateTime::parse_from_rfc3339(through) else {
        return false;
    };
    let at = jst()
        .from_local_datetime(&now.date_naive().and_time(hm(AT)))
        .single()
        .expect("時刻");
    t >= at
}

// ------------------------------------------------------------------ 1 回の流れ

#[derive(Debug)]
pub enum NightlyError {
    /// 読み取りの失敗 (やり直せば通るかもしれない)
    Transient(String),
    /// 書かずに止めた
    Stopped(String),
    /// 書いてはいけない理由があるので書かずに止めた
    Blocked(Vec<String>),
    /// メモリが上限を超えたので止めた (始めたときのアプリの量)
    OverMemory { message: String, at_start: u64 },
    /// 書く途中で止まり、元に戻せなかった (ロックと控えのタブが残っている)
    Broken(String),
}

impl std::fmt::Display for NightlyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NightlyError::Transient(m)
            | NightlyError::Stopped(m)
            | NightlyError::Broken(m)
            | NightlyError::OverMemory { message: m, .. } => write!(f, "{m}"),
            NightlyError::Blocked(b) => {
                write!(f, "書いてはいけない理由があります: {}", b.join(" / "))
            }
        }
    }
}

fn hubspot_transient(e: &HubSpotError) -> bool {
    matches!(
        e,
        HubSpotError::RateLimited
            | HubSpotError::Upstream { .. }
            | HubSpotError::Timeout
            | HubSpotError::Transport(_)
            | HubSpotError::Busy
    )
}

/// 段のやり直しの対象か
trait Transient {
    fn transient(&self) -> bool;
}

impl Transient for super::C1Error {
    fn transient(&self) -> bool {
        matches!(self, super::C1Error::HubSpot(e) if hubspot_transient(e))
    }
}

impl Transient for calls::C2Error {
    fn transient(&self) -> bool {
        match self {
            calls::C2Error::HubSpot(e) => hubspot_transient(e),
            calls::C2Error::Zoom(_) => true,
            calls::C2Error::Stopped(_) => false,
        }
    }
}

impl Transient for mtg::C4Error {
    fn transient(&self) -> bool {
        use crate::crm::talk_review::zoom::ZoomError;
        match self {
            mtg::C4Error::HubSpot(e) => hubspot_transient(e),
            mtg::C4Error::Zoom(ZoomError::Transient(_)) => true,
            mtg::C4Error::Zoom(_) => false,
            mtg::C4Error::C3(mail::C3Error::HubSpot(e)) => hubspot_transient(e),
            mtg::C4Error::C3(mail::C3Error::Zoom(_)) => true,
            mtg::C4Error::C3(_) | mtg::C4Error::Stopped(_) => false,
        }
    }
}

/// 段を、一時的な失敗なら 30 秒・90 秒あけて 2 回までやり直す (Python の `run_phase` と同じ回数)
async fn stage<T, E, F, Fut>(name: &str, mut f: F) -> Result<T, NightlyError>
where
    E: Transient + std::fmt::Display,
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, E>>,
{
    for (attempt, wait) in [30u64, 90, 0].into_iter().enumerate() {
        match f().await {
            Ok(v) => return Ok(v),
            Err(e) if e.transient() && wait > 0 => {
                tracing::warn!(stage = name, attempt, error = %e, "consulting sync: 段をやり直します");
                tokio::time::sleep(Duration::from_secs(wait)).await;
            }
            Err(e) if e.transient() => return Err(NightlyError::Transient(format!("{name}: {e}"))),
            Err(e) => return Err(NightlyError::Stopped(format!("{name}: {e}"))),
        }
    }
    unreachable!()
}

/// 作った結果 (書く前)
pub struct Built {
    pub plan: Vec<Planned>,
    /// 作ったが書かない表 (AI を使わない夜のメールの 2 表と通話の要約。突き合わせ用。AI の夜は空)
    pub held: Vec<(String, Table)>,
    pub blockers: Vec<String>,
    pub warnings: Vec<String>,
    /// 前の夜の控えが無くて比べられなかった所 (`CS_メタ` と `CS_夜の記録` に出す)
    pub notes: Vec<String>,
    pub hubspot_requests: u32,
    pub zoom_requests: u32,
}

const FAILURES: &str = "consulting_dashboard/failures.json";
const READ_RETRY: &str = "consulting_dashboard/read_retry.json";
/// 夜の更新が使わないので読まない表 (読むと 20MB 近くになる)
const NOT_READ: [&str; 3] = [
    "CS_通話要約",
    "CS_月次スナップショット",
    super::night_log::TAB,
];
const REPEATED: u64 = 3;
/// 段の並び (Python の `failure_ledger` の `_current` と同じ)
const FAILURE_STAGES: [(&str, &str); 6] = [
    ("classify", "種別判定"),
    ("identify", "会社名の読み取り"),
    ("choose", "取引の選択"),
    ("zoom", "Zoomの取得"),
    ("extract", "MTGの要約"),
    ("call_summary", "通話の要約"),
];

fn chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// 失敗の台帳を、その夜の終わりの状態で更新する (Python の `failure_ledger.update` と `summary_text`)。
/// 残っているものは晩の数を 1 つ進め (同じ夜に 2 回は進めない)、終わったものは外す。
/// (更新した台帳の JSON, CS_メタ の「失敗の再試行」の文)
pub fn update_failures(arts: &impl state::ArtGet, night: &str) -> Result<(String, String), String> {
    use serde_json::{json, Map, Value};
    let read = |rel: &str| -> Result<Value, String> {
        match arts.art(rel) {
            None => Ok(Value::Null),
            Some(s) => serde_json::from_str(&s).map_err(|_| format!("{rel} が読めません")),
        }
    };
    let lines = |rel: &str| -> Result<Vec<Value>, String> {
        let mut out = Vec::new();
        for l in arts.art(rel).unwrap_or_default().lines() {
            if !l.trim().is_empty() {
                out.push(serde_json::from_str(l).map_err(|_| format!("{rel} が読めません"))?);
            }
        }
        Ok(out)
    };
    let text = |v: Option<&Value>| match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => if *b { "True" } else { "False" }.to_string(),
        Some(v) => v.to_string(),
    };
    let mut now: Vec<(&str, Vec<(String, String)>)> = Vec::new();
    // 種別判定・会社名の読み取り・取引の選択: 結果の置き場で done / no_transcript でないもの
    let scope: std::collections::HashSet<String> =
        read("consulting_mtg/link_zero/nightly_scope.json")?
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(String::from))
            .collect();
    for (stage, rel) in [
        ("classify", "consulting_mtg/link_zero/ai_reviews.json"),
        ("identify", "consulting_mtg/link_zero/link_signals.json"),
        ("choose", "consulting_mtg/link_zero/deal_choices.json"),
    ] {
        let mut items = Vec::new();
        if let Some(m) = read(rel)?.as_object() {
            for (uid, r) in m {
                let Some(r) = r.as_object() else { continue };
                let status = r.get("status").and_then(Value::as_str);
                if matches!(status, Some("done" | "no_transcript")) {
                    continue;
                }
                if stage == "classify" && !scope.contains(uid) {
                    continue;
                }
                let e = text(r.get("error"));
                let e = if e.is_empty() {
                    text(r.get("status"))
                } else {
                    e
                };
                items.push((uid.clone(), e));
            }
        }
        now.push((stage, items));
    }
    // Zoom の取得: 試した録画のうち、参加者が読めていない・文字起こしが待ちのもの
    let mut rows: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
    for r in lines("meeting_digest/meetings.jsonl")? {
        rows.insert(text(r.get("uuid")), r);
    }
    let mut zoom = Vec::new();
    if let Some(m) = read("consulting_mtg/nightly_attempts.json")?.as_object() {
        for uid in m.keys() {
            let row = rows.get(uid);
            let ps = row.and_then(|r| r.get("participants_status"));
            let pending =
                row.and_then(|r| r.get("vtt_state")).and_then(Value::as_str) == Some("pending");
            if ps.and_then(Value::as_i64) != Some(200) || pending {
                let shown = match ps {
                    None | Some(Value::Null) => "None".to_string(),
                    Some(v) => text(Some(v)),
                };
                zoom.push((uid.clone(), format!("participants:{shown}")));
            }
        }
    }
    now.push(("zoom", zoom));
    let mut extract = Vec::new();
    if let Some(m) = read("consulting_mtg/extract_failures.json")?.as_object() {
        for (uid, e) in m {
            extract.push((uid.clone(), text(Some(e))));
        }
    }
    now.push(("extract", extract));
    // 通話の要約: 通話ごとの最後の行が失敗のもの
    let mut latest: Vec<(String, Value)> = Vec::new();
    let mut at: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for r in lines("consulting_call/call_summaries.jsonl")? {
        let id = text(r.get("call_id"));
        match at.get(&id) {
            Some(&i) => latest[i].1 = r,
            None => {
                at.insert(id.clone(), latest.len());
                latest.push((id, r));
            }
        }
    }
    let mut calls = Vec::new();
    for (id, r) in latest {
        let st = text(r.get("status"));
        if ["failed", "llm_failed", "invalid_output", "fetch_failed"].contains(&st.as_str()) {
            calls.push((id, format!("{st}: {}", chars(&text(r.get("reason")), 40))));
        }
    }
    now.push(("call_summary", calls));

    let previous = read(FAILURES)?;
    let mut ledger = Map::new();
    let mut parts = Vec::new();
    for (stage, items) in now {
        let before = previous.get(stage).and_then(Value::as_object);
        let mut out = Map::new();
        let mut repeated = 0;
        for (uid, error) in items {
            let mut e = before
                .and_then(|b| b.get(&uid))
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_else(|| {
                    let mut m = Map::new();
                    m.insert("first_night".into(), json!(night));
                    m.insert("nights".into(), json!(0));
                    m
                });
            if e.get("last_night").and_then(Value::as_str) != Some(night) {
                let n = e.get("nights").and_then(Value::as_u64).unwrap_or(0);
                e.insert("nights".into(), json!(n + 1));
                e.insert("last_night".into(), json!(night));
            }
            e.insert("error".into(), json!(chars(&error, 80)));
            if e.get("nights").and_then(Value::as_u64).unwrap_or(0) >= REPEATED {
                repeated += 1;
            }
            out.insert(uid, Value::Object(e));
        }
        let resolved = before.map_or(0, |b| b.keys().filter(|k| !out.contains_key(*k)).count());
        let label = FAILURE_STAGES
            .iter()
            .find(|(s, _)| *s == stage)
            .map_or(stage, |(_, l)| l);
        if !out.is_empty() || resolved > 0 {
            parts.push(format!(
                "{label} 未解決{}件（うち{REPEATED}晩以上 {repeated}件）・今回解決{resolved}件",
                out.len()
            ));
        }
        ledger.insert(stage.to_string(), Value::Object(out));
    }
    let summary = format!(
        "失敗の再試行: {}",
        if parts.is_empty() {
            "なし".to_string()
        } else {
            parts.join("、")
        }
    );
    Ok((Value::Object(ledger).to_string(), summary))
}

fn meta_set(t: &mut Table, k: &str, v: String) {
    match t
        .rows
        .iter_mut()
        .find(|r| r.first().map(String::as_str) == Some(k))
    {
        Some(r) => {
            r.resize(2, String::new());
            r[1] = v;
        }
        None => t.rows.push(vec![k.to_string(), v]),
    }
}

/// 前回の `CS_メタ` を引き継いで作る (Python の `build_meta` と夜の更新の追記)
pub fn build_meta(
    previous: Option<&Table>,
    written: &BTreeMap<String, usize>,
    waiting: usize,
    started: DateTime<FixedOffset>,
    since: NaiveDate,
    refreshed: &[&str],
) -> Table {
    let fmt = |t: DateTime<FixedOffset>| t.format("%Y-%m-%d %H:%M:%S").to_string();
    let mut rows: Vec<(String, String)> = previous
        .map(|t| {
            t.rows
                .iter()
                .filter_map(|r| Some((r.first()?.clone(), r.get(1).cloned().unwrap_or_default())))
                .collect()
        })
        .unwrap_or_default();
    fn set(rows: &mut Vec<(String, String)>, k: &str, v: String) {
        match rows.iter_mut().find(|(key, _)| key == k) {
            Some(r) => r.1 = v,
            None => rows.push((k.to_string(), v)),
        }
    }
    let now = fmt(started);
    set(&mut rows, "生成時刻(JST)", now.clone());
    // HR_HR が読み直した元データ。メール由来の MTG と通話の要約は、書いた夜 (AI の夜) だけ進める (`refreshed`)
    for k in ["元データ:取引", "元データ:通話", "元データ:プロパティ履歴"]
        .iter()
        .chain(refreshed)
    {
        set(&mut rows, k, now.clone());
    }
    for (name, n) in written {
        set(&mut rows, &format!("行数:{name}"), n.to_string());
    }
    set(&mut rows, "結び付け待ち件数", waiting.to_string());
    set(
        &mut rows,
        "復旧方式",
        format!("HR_HR の夜の更新 (現シート保持＋{since}以降の差分)"),
    );
    set(&mut rows, "土台取得時刻(JST)", now);
    // データ取得時刻はいちばん古い元データ (古いデータを新しく見せない。Python と同じ)
    let got: Vec<String> = rows
        .iter()
        .filter(|(k, v)| k.starts_with("元データ:") && k != "元データ:通話要約" && v.len() == 19)
        .map(|(_, v)| v.clone())
        .collect();
    let (lo, hi) = (got.iter().min().cloned(), got.iter().max().cloned());
    if let (Some(lo), Some(hi)) = (lo, hi) {
        set(&mut rows, "データ取得時刻(JST)", lo);
        set(&mut rows, "データ取得時刻_最新(JST)", hi);
    }
    Table {
        cols: vec!["key".into(), "value".into()],
        rows: rows.into_iter().map(|(k, v)| vec![k, v]).collect(),
    }
}

/// 読んで作る (書かない)
pub async fn build(
    cfg: &Config,
    api: &impl SheetApi,
    hubspot: &HubSpotClient,
    zoom: &ZoomClient,
    started: DateTime<Utc>,
    deadline: Option<std::time::Instant>,
) -> Result<Built, NightlyError> {
    let now_jst = started.with_timezone(&jst());
    let today = now_jst.date_naive();
    let _mem = crate::mem_watch::task("consulting_sync.read");
    // 台帳が書いている途中の仮のタブは読まない (名前で見分ける)
    let reads = writer::read_all(api, |n| {
        // 通話の要約 (C6) を動かす夜だけ CS_通話要約 を読む (シートに無い電話を選び、前の行を残して足すため)
        (!NOT_READ.contains(&n) || (cfg.ai && n == super::call_summary::TABLE))
            && !n.starts_with(super::extras::DRAFT_PREFIX)
    })
    .await
    .map_err(|e| match e {
        WriteError::Google { .. } => NightlyError::Transient(format!("前回の表を読めません: {e}")),
        other => NightlyError::Stopped(format!("前回の表を読めません: {other}")),
    })?;
    super::mark("read.tables");
    let mut previous = Previous::default();
    let mut digests: BTreeMap<String, (String, Vec<bool>, usize)> = BTreeMap::new();
    for (name, r) in reads {
        digests.insert(name.clone(), (r.digest, r.numeric, r.chars));
        if name == META {
            previous.read_meta(&r.table);
        }
        previous.tables.insert(name, r.table);
    }
    let state_table = previous.tables.get(calls::STATE_TABLE);
    // 前の夜の中身は手元の一時フォルダに 1 ファイルずつ置く (200MB を超える中身をメモリに持たない)
    state::clean_stale();
    let prev_state = match state_table {
        Some(t) => state::decode_to_files(t).map_err(NightlyError::Stopped)?,
        None => {
            return Err(NightlyError::Stopped(format!(
                "{} がありません",
                calls::STATE_TABLE
            )))
        }
    };
    let since = calls::window_since_from(
        &prev_state.through,
        prev_state.arts.get(READ_RETRY).as_deref(),
    )
    .map_err(NightlyError::Stopped)?;
    let state::FileState {
        arts: prev_arts,
        extra: prev_extra,
        ..
    } = prev_state;
    // 台帳 (Mac) が足す行と外す組。無い・読めないときは書かずに止める
    let extras = super::extras::Extras::read(&previous, prev_extra.get(super::extras::STATE_KEY))
        .map_err(NightlyError::Stopped)?;
    // 前の夜の値が無い (初めての回・Python が書いた次の夜) と、台帳のメールの減りと外した組の 0 行を比べられない
    let ledger_note = (!prev_extra.contains_key(super::extras::STATE_KEY)).then(|| {
        format!(
            "前の夜の {} に台帳の行数 ({}) が無いので、台帳のメールと外した組を前の夜と比べていません",
            calls::STATE_TABLE,
            super::extras::STATE_KEY
        )
    });
    for t in [
        super::extras::TAB_CALLS,
        super::extras::TAB_MAILS,
        super::extras::TAB_STATE,
    ] {
        previous.tables.remove(t);
    }
    // 書く直前の行数の下限 (今のシートの行数。Python の CONSULTING_FLOOR_ROWS と同じ)
    let floor: BTreeMap<String, usize> = previous
        .tables
        .iter()
        .map(|(n, t)| (n.clone(), t.rows.len()))
        .collect();
    // 読み解いた中身は C2〜C4 と共有する (段ごとに読み解き直さない)
    previous.artifacts = Some(std::sync::Arc::new(prev_arts));
    // 前回の表の CS_日次状態 はもう要らない (40MB 近い)
    previous.tables.remove(calls::STATE_TABLE);
    super::mark("read.state");
    drop(_mem);

    let mem = crate::mem_watch::task("consulting_sync.c1");
    tracing::info!("consulting sync: C1 (取引) を始めます");
    let mut c1 = stage("C1", || super::build_c1(hubspot, today, Some(&previous))).await?;
    drop(mem);
    super::mark("c1.end");
    let deals = c1
        .tables
        .iter()
        .find(|(n, _)| n == "CS_取引")
        .map(|(_, t)| t.clone())
        .ok_or_else(|| NightlyError::Stopped("C1 の CS_取引 がありません".into()))?;
    let mem = crate::mem_watch::task("consulting_sync.c2");
    tracing::info!("consulting sync: C2 (通話) を始めます");
    let mut c2 = stage("C2", || {
        calls::build_c2(hubspot, zoom, &deals, Some(&previous), since, started)
    })
    .await?;
    let added_calls = extras.add_calls(&mut c2.table);
    drop(mem);
    super::mark("c2.end");
    // AI の段 (C6)。新しい件を止める時刻と、途中の件も待たずに終える時刻 (8 分前) は `AiTimes`。
    // その夜に読めた答えは覚えておき、段のやり直しと同じ夜の次の回で MiniMax に送り直さない
    let mm = if cfg.ai {
        super::ai::MiniMax::from_env(0)
            .map(|m| m.with_memo(super::ai::night_memo(&today.to_string())))
    } else {
        None
    };
    // MiniMax の枠の残りが下限を切っていたら、CS_メタ に止めたことを書く (Python は AI の段の手前ごとに見て、
    // 最初に切った所で以後の段の件数を 0 にする。Rust の段は 1 件ごとに枠を見て、新しい件を投げない)
    let mut quota_stopped: Option<String> = None;
    if cfg.ai && mm.is_none() {
        tracing::warn!(
            "consulting sync: MINIMAX_API_KEY が無いので、MiniMax を使う段は止まっています"
        );
        quota_stopped = Some(KEY_MISSING.to_string());
    }
    if let Some(m) = mm.as_ref() {
        if let Some(why) = m.reason_to_stop().await {
            tracing::warn!(reason = %why, "consulting sync: MiniMax の枠が下限を切っています");
            quota_stopped = Some(super::ai::stopped_text(&why));
        }
    }
    // AI の段の始めの枠の残りと時刻 (終わりに、呼んだ回数・枠の減り・かかった時間を 1 行出す)
    let ai_started = Instant::now();
    let weekly_before = match mm.as_ref() {
        Some(m) => m.weekly_left().await,
        None => None,
    };
    let times = AiTimes::new(deadline);
    let minutes_cfg = mtg::minutes::MinutesConfig {
        limit: cfg.mtg_limit,
        workers: cfg.mtg_workers,
        stop_at: times.mtg_stop,
        hard_stop: times.hard,
        capture: false,
    };
    // 通話の要約 (C6。Python の `llm-calls`) は C4 (メール・MTG) と並べて動かす。
    // 議事がたまっていても通話の時間を食いつぶさないように (締め切りの 25 分前まで新しい電話を始める)。
    // 通話は新しい順に読むので、毎晩の新しい電話が先になる
    let calls_fut = async {
        match mm.as_ref() {
            Some(mm) => {
                let _m = crate::mem_watch::task("consulting_sync.call_summary");
                tracing::info!("consulting sync: 通話の要約を始めます");
                Some(
                    run_call_summary(
                        zoom,
                        mm,
                        &previous,
                        &deals,
                        &c2,
                        cfg,
                        times.call_stop,
                        times.hard,
                    )
                    .await,
                )
            }
            None => None,
        }
    };
    let mem = crate::mem_watch::task("consulting_sync.c4");
    tracing::info!("consulting sync: C3・C4 (メール・MTG) を始めます");
    let c4_fut = stage("C4", || {
        mtg::build_c4(
            hubspot,
            zoom,
            mtg::C4Input {
                deals_table: &deals,
                owner_history: &c1.owner_history,
                previous: &previous,
                since,
                now: started,
                internal_domains: cfg.internal_domains.clone(),
                depts: cfg.depts.clone(),
                signals_stamp: cfg.signals_stamp.clone(),
                choices_stamp: cfg.choices_stamp.clone(),
                minutes: mm.as_ref().map(|mm| mtg::MinutesRun {
                    mm,
                    cfg: minutes_cfg,
                }),
                // 種別の判定などは Python と同じく並列 8
                link_ai: mm.as_ref().map(|mm| mtg::LinkAiRun {
                    mm,
                    cfg: mtg::link_ai::LinkAiConfig {
                        limit: cfg.classify_limit,
                        workers: 8,
                        stop_at: times.link_stop,
                        hard_stop: times.hard,
                    },
                }),
                mail_stops: mail::llm::Stops {
                    stop_new: times.mail_stop,
                    hard_stop: times.mail_hard,
                },
                mtg_tries: prev_extra
                    .get(mtg::tries::STATE_KEY)
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
            },
        )
    });
    let (mut c4, calls_out) = c4_with_calls(c4_fut, calls_fut).await?;
    drop(mem);
    if quota_stopped.is_none() {
        if let Some(m) = mm.as_ref() {
            if let Some(why) = m.reason_to_stop().await {
                tracing::warn!(reason = %why, "consulting sync: MiniMax の枠が下限を切っています");
                quota_stopped = Some(super::ai::stopped_text(&why));
            }
        }
    }
    // 過去分のメールの読み取り (Python の `mail_kind_backfill`)。ほかの段のあと、残りの時間と枠だけで読む。
    // 足した読みは次の夜のメールの表から使う (この夜の表はもう組み立てた)
    let mut mail_backfilled = 0usize;
    if let (Some(mm), true) = (mm.as_ref(), mail::llm_enabled()) {
        if let Some(sig) = c4.artifacts.get(mail::SIGNALS_FILE) {
            let _m = crate::mem_watch::task("consulting_sync.mail_backfill");
            let secs = env_secs("CONSULTING_MAIL_BACKFILL_SECONDS", 3600);
            let cap = std::time::Instant::now() + Duration::from_secs(secs);
            let stop_new = Some(match times.backfill_stop {
                Some(d) => cap.min(d),
                None => cap,
            });
            let workers = env_secs("CONSULTING_MAIL_BACKFILL_WORKERS", 16) as usize;
            let min_weekly_pct = std::env::var("CONSULTING_MAIL_BACKFILL_MIN_WEEKLY_PCT")
                .ok()
                .and_then(|v| v.trim().parse::<f64>().ok())
                .filter(|v| (0.0..=100.0).contains(v))
                .unwrap_or(mail::BACKFILL_MIN_WEEKLY_PCT);
            tracing::info!("consulting sync: 過去分のメールの読み取りを始めます");
            let b = mail::backfill(
                hubspot,
                mm,
                &sig,
                mail::BackfillConfig {
                    stops: mail::llm::Stops {
                        stop_new,
                        hard_stop: times.hard,
                    },
                    workers,
                    min_weekly_pct,
                },
            )
            .await;
            tracing::info!(
                todo = b.todo,
                read = b.read,
                failed = b.failed,
                stopped = ?b.stopped,
                "consulting sync: 過去分のメールの読み取り"
            );
            mail_backfilled = b.read;
            // 続けて読めなかったので止めた夜は、CS_メタ の「MiniMax の枠」にも出す (429・401・402 は下で出す)
            if let Some(w) = b
                .stopped
                .as_deref()
                .filter(|w| w.contains("続けて読めなかった"))
            {
                if quota_stopped.is_none() && mm.halted().is_none() {
                    quota_stopped = Some(format!(
                        "過去分のメールを {w}ため、過去分のメールの読み取りを止めました。次の夜に続きを読みます"
                    ));
                }
            }
            if let Some(t) = b.signals {
                c4.artifacts.insert(mail::SIGNALS_FILE.to_string(), t);
            }
        }
    }
    // 過去分のメールの途中で 429・401・402 が返ったときも、CS_メタ の「MiniMax の枠」に止めた理由を出す
    if quota_stopped.is_none() {
        if let Some(why) = mm.as_ref().and_then(|m| m.halted()) {
            quota_stopped = Some(super::ai::stopped_text(&why));
        }
    }
    if let Some(m) = mm.as_ref() {
        use std::sync::atomic::Ordering::Relaxed;
        let weekly_after = m.weekly_remaining_percent().await;
        tracing::info!(
            ai_secs = ai_started.elapsed().as_secs(),
            calls = m.calls.load(Relaxed),
            tokens_in = m.tokens_in.load(Relaxed),
            tokens_out = m.tokens_out.load(Relaxed),
            weekly_before = ?weekly_before,
            weekly_after = ?weekly_after,
            mail_backfilled,
            "consulting sync: AI の段の結果"
        );
    }
    // まだ要約していない電話の数 (AI の段を動かさない夜も、Python と同じく前の台帳で数える)
    let call_left = match &calls_out {
        Some(co) => co.backlog,
        None => {
            let old = previous
                .artifacts
                .as_ref()
                .and_then(|a| a.get(super::call_summary::LEDGER))
                .unwrap_or_default();
            call_backlog(&call_targets(&previous, &deals, &c2).1, &old)
        }
    };
    let mtg_left = c4.mtg_backlog;
    let mail_left = c4.c3.mail_backlog.saturating_sub(mail_backfilled);
    let _mem = crate::mem_watch::task("consulting_sync.assemble");
    tracing::info!("consulting sync: 書く表と次の夜の中身を組み立てます");

    let mut blockers = Vec::new();
    if !c1.ready_to_write {
        blockers.push("C1 の表が書ける形ではありません".to_string());
    }
    if !c2.ready_to_write {
        blockers.push("C2 の表が書ける形ではありません".to_string());
    }
    blockers.extend(c4.write_blockers.iter().cloned());
    // Python の `validate` と同じ線 (C1 の表は作り直し、通話明細は前回の行を残して足す)
    for (n, t) in &c1.tables {
        if let Err(e) = super::write_ready(n, t, &previous, super::WriteKind::Rebuilt, false) {
            blockers.push(e);
        }
    }
    if let Err(e) = super::write_ready(
        calls::TABLE,
        &c2.table,
        &previous,
        super::WriteKind::Appended,
        false,
    ) {
        blockers.push(e);
    }
    let mut warnings: Vec<String> = c1.warnings.clone();
    warnings.extend(c2.warnings.iter().cloned());
    warnings.extend(c4.warnings.iter().cloned());
    warnings.extend(c4.c3.warnings.iter().cloned());
    let mut notes = std::mem::take(&mut c4.c3.compare_notes);
    notes.extend(ledger_note);
    warnings.extend(notes.iter().cloned());

    // 書く表 (CS_日次状態 は最後)
    // 表は複製せずに移す (作った中身の残りは使わないので手放す)
    let hubspot_requests = c1.hubspot_requests + c2.hubspot_requests + c4.hubspot_requests;
    let zoom_requests = c2.zoom_requests + c4.zoom_requests;
    let waiting = c4.tables.get(mtg::TAB_WAIT).map_or(0, |t| t.rows.len());
    let mut tables: Vec<(String, Table)> = std::mem::take(&mut c1.tables);
    drop(c1);
    tables.push((calls::TABLE.to_string(), std::mem::take(&mut c2.table)));
    drop(c2);
    tables.extend(std::mem::take(&mut c4.tables));
    if let Some(t) = c4.c3.tables.remove(mail::TAB_ZOOM) {
        tables.push((mail::TAB_ZOOM.to_string(), t));
    }
    // メールの 2 表と通話の要約 (`writer::AI_NIGHT_TABLES`)。AI の夜 (`CONSULTING_NIGHTLY_AI=1` で鍵がある) だけ書く。
    // AI を使わない夜は作るが書かない (突き合わせ用に `held` に残す)
    let mut ai_tables: Vec<(String, Table)> = writer::AI_NIGHT_TABLES
        .iter()
        .filter_map(|n| c4.c3.tables.remove(*n).map(|t| (n.to_string(), t)))
        .collect();
    let mut call_ledger: Option<String> = None;
    if let Some(co) = calls_out {
        warnings.extend(co.notes.iter().cloned());
        call_ledger = Some(co.ledger);
        ai_tables.push((super::call_summary::TABLE.to_string(), co.table));
    }
    let placed = place_tables(
        cfg.ai,
        mm.is_some(),
        ai_tables,
        &mut tables,
        &previous,
        &extras,
        &floor,
    );
    tracing::info!(
        calls = added_calls,
        mails = placed.added_mails,
        removed = ?placed.removed,
        made_at = %extras.made_at,
        "consulting sync: 台帳の追加と外した結び付け"
    );
    for b in &placed.blockers {
        if !blockers.contains(b) {
            blockers.push(b.clone());
        }
    }
    let new_files = std::mem::take(&mut c4.artifacts);
    // 読めなかった議事の回数と、CS_メタ の「読めない議事」(AI の夜だけ出す)
    let mtg_tries = c4.mtg_tries.take();
    let tries_meta = cfg.ai.then(|| {
        let t = mtg_tries
            .as_ref()
            .or_else(|| prev_extra.get(mtg::tries::STATE_KEY));
        let plan = mtg::minutes::plan_mark(
            mm.as_ref()
                .map(|m| m.model.as_str())
                .unwrap_or(crate::consulting_sync::ai::DEFAULT_MODEL),
        );
        mtg::tries::meta_text(&mtg::tries::parse(t), mtg::tries::give_up_after(), &plan)
    });
    drop(c4);
    let prev_meta = previous.tables.remove(META);
    let shared = previous.artifacts.take();
    drop(previous);
    drop(deals);
    // 次の夜へ (前回の中身に、作り直したファイルを重ねる。一時フォルダの上で 1 ファイルずつ)
    let arts = shared.ok_or_else(|| NightlyError::Stopped("前の夜の中身がありません".into()))?;
    let rr = state::read_retry_after_clean_night(
        arts.get(READ_RETRY).as_deref(),
        &since.to_string(),
        &today.to_string(),
    )
    .map_err(NightlyError::Stopped)?;
    for k in new_files.keys() {
        let v = new_files
            .get(&k)
            .ok_or_else(|| NightlyError::Stopped(format!("{k} を一時フォルダから読めません")))?;
        arts.put(&k, &v).map_err(NightlyError::Stopped)?;
    }
    drop(new_files);
    if let Some(l) = &call_ledger {
        arts.put(super::call_summary::LEDGER, l)
            .map_err(NightlyError::Stopped)?;
    }
    arts.put(READ_RETRY, &rr).map_err(NightlyError::Stopped)?;
    let (ledger, failures_text) =
        update_failures(&*arts, &today.to_string()).map_err(NightlyError::Stopped)?;
    arts.put(FAILURES, &ledger).map_err(NightlyError::Stopped)?;
    super::mark("assemble.encode");
    let st = next_state(&now_jst.to_rfc3339(), prev_extra, &extras, mtg_tries, &arts)
        .map_err(NightlyError::Stopped)?;
    drop(arts);
    super::mark("assemble.encoded");
    let written: BTreeMap<String, usize> = tables
        .iter()
        .map(|(n, t)| (n.clone(), t.rows.len()))
        .collect();
    // Python の `build_meta` は CS_日次状態 を作る前に数えるので、その行数は書かない
    let mut meta = build_meta(
        prev_meta.as_ref(),
        &written,
        waiting,
        now_jst,
        since,
        placed.refreshed,
    );
    meta_set(&mut meta, "失敗の再試行", failures_text);
    meta_set(
        &mut meta,
        "要約の積み残し",
        backlog_text(Some(mtg_left), Some(call_left), Some(mail_left)),
    );
    if let Some(t) = tries_meta {
        meta_set(&mut meta, mtg::tries::META_KEY, t);
    }
    meta_set(
        &mut meta,
        "MiniMax の枠",
        quota_stopped.unwrap_or_else(|| format!("止めていません。{}", super::ai::limit_text())),
    );
    meta_set(&mut meta, super::extras::META_KEY, extras.made_at.clone());
    meta_set(&mut meta, META_COMPARED, compared_text(&notes));
    tables.push((META.to_string(), meta));
    tables.push((calls::STATE_TABLE.to_string(), st));

    let plan = tables
        .into_iter()
        .map(|(name, table)| {
            let (baseline, numeric, prev_chars) = match digests.get(&name) {
                Some((d, n, c)) => (Some(d.clone()), n.clone(), *c),
                None => (None, Vec::new(), 0),
            };
            Planned {
                name,
                table,
                numeric,
                baseline,
                prev_chars,
            }
        })
        .collect();
    Ok(Built {
        plan,
        held: placed.held,
        blockers,
        warnings,
        notes,
        hubspot_requests,
        zoom_requests,
    })
}

/// C4 と通話の要約を並べて動かす。C4 が失敗したら通話の要約を待たずに止める
/// (読めた答えはその夜の覚えに残るので、次の回で送り直さない)。C4 が済めば通話の要約の終わりを待つ
async fn c4_with_calls<A, B, T, E, C>(c4: A, calls: B) -> Result<(T, C), E>
where
    A: std::future::Future<Output = Result<T, E>>,
    B: std::future::Future<Output = C>,
{
    tokio::pin!(c4);
    tokio::pin!(calls);
    let mut done: Option<C> = None;
    let r = loop {
        tokio::select! {
            r = &mut c4 => break r,
            c = &mut calls, if done.is_none() => done = Some(c),
        }
    };
    let t = r?;
    let c = match done {
        Some(c) => c,
        None => calls.await,
    };
    Ok((t, c))
}

struct CallsOut {
    /// 次の夜の台帳 (前の夜の行 + この夜の行)
    ledger: String,
    /// `CS_通話要約` (前の表 + 足した行)
    table: Table,
    notes: Vec<String>,
    /// まだ要約していない電話の数 (この夜の分を足した台帳で数える)
    backlog: usize,
}

/// 要約の対象の電話と、その元の (取引, 電話) の組 (Python の `summarize_calls.plan('1970-01-01')` の rows)
fn call_targets(
    previous: &Previous,
    deals: &Table,
    c2: &calls::C2Outcome,
) -> (
    Vec<(String, serde_json::Map<String, serde_json::Value>)>,
    Vec<super::call_summary::Call>,
) {
    use super::call_summary as cs;
    let active: std::collections::HashSet<String> = calls::pdeals(deals)
        .into_iter()
        .filter(|p| p.active && !p.is_option())
        .map(|p| p.id)
        .collect();
    let empty = Table::default();
    let base_detail = previous.tables.get(calls::TABLE).unwrap_or(&empty);
    let built = Table {
        cols: c2.table.cols.clone(),
        rows: c2.built.clone(),
    };
    let dc = cs::deal_calls(&c2.table, &built, base_detail);
    let rows = cs::targets(&dc, &active);
    (dc, rows)
}

/// まだ要約していない電話の数 (Python の `failure_ledger.backlog` の calls。台帳はこの夜の分を足したもの)
fn call_backlog(rows: &[super::call_summary::Call], ledger: &str) -> usize {
    use super::call_summary as cs;
    let done = cs::load_done(ledger);
    rows.iter()
        .filter(|c| cs::needs_work(c, done.get(&c.call_id)))
        .count()
}

/// `CS_メタ` の「要約の積み残し」(Python の `failure_ledger.backlog_text`)
pub fn backlog_text(mtg: Option<usize>, calls: Option<usize>, mail: Option<usize>) -> String {
    let show = |v: Option<usize>| v.map_or_else(|| "不明".to_string(), |n| n.to_string());
    format!(
        "要約の積み残し: MTGの要約 {}件・通話の要約 {}件・メールの種類の読み取り {}通（次の夜に続きから読む）",
        show(mtg),
        show(calls),
        show(mail)
    )
}

/// AI の夜なのに MiniMax の鍵が無いときの `CS_メタ` の「MiniMax の枠」
pub const KEY_MISSING: &str = "MiniMax の鍵 (MINIMAX_API_KEY) が無いため、MiniMax を使う段 (要約・メールの読み取り・種別判定) は止まっています";

/// 数の設定 (無い・読めないときは既定)
fn env_secs(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

/// 通話の要約を選んで作り、台帳とシートの表にする (Python の `fill_from_sheet.llm(kind='calls')` と
/// `finalize` の `CS_通話要約` の部分)
async fn run_call_summary(
    zoom: &ZoomClient,
    mm: &super::ai::MiniMax,
    previous: &Previous,
    deals: &Table,
    c2: &calls::C2Outcome,
    cfg: &Config,
    stop_at: Option<std::time::Instant>,
    hard_stop: Option<std::time::Instant>,
) -> CallsOut {
    use super::call_summary as cs;
    let old = previous
        .artifacts
        .as_ref()
        .and_then(|a| a.get(cs::LEDGER))
        .unwrap_or_default();
    let base = previous.tables.get(cs::TABLE).cloned().unwrap_or_default();
    let base_maps = mtg::sheet::table_maps(&base);
    // 表に前からある「失敗」の行だけの電話は、1 回読めなかったものとして、まだ試していない電話の後ろで読み直す
    let failed_rows = cs::failed_only(&base_maps);
    let mut done = cs::load_done(&old);
    cs::seed_failed(&mut done, &failed_rows);
    let (dc, rows) = call_targets(previous, deals, c2);
    let todo: Vec<cs::Call> = rows
        .iter()
        .filter(|c| cs::needs_work(c, done.get(&c.call_id)))
        .cloned()
        .collect();
    let have: std::collections::HashSet<String> = base_maps
        .iter()
        .filter_map(|r| {
            r.get("call_id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
        .filter(|id| !failed_rows.contains(id))
        .collect();
    let eligible = todo.iter().filter(|c| !have.contains(&c.call_id)).count();
    let new = cs::select_with(todo, &have, cfg.call_limit, &done, &failed_rows);
    let mut notes = Vec::new();
    let out = cs::run(
        zoom,
        mm,
        new.clone(),
        &done,
        &cs::Config {
            limit: cfg.call_limit,
            workers: cfg.call_workers,
            stop_at,
            hard_stop,
        },
    )
    .await;
    if let Some((why, n)) = &out.skipped {
        notes.push(format!(
            "通話の要約: {why}のため {n} 件は読まずに次の夜へ回しました"
        ));
    }
    tracing::info!(
        eligible,
        selected = new.len(),
        made = out.rows.len(),
        "consulting sync: 通話の要約"
    );
    let mut ledger = old;
    if !ledger.is_empty() && !ledger.ends_with('\n') {
        ledger.push('\n');
    }
    for r in &out.rows {
        ledger.push_str(&super::pyfmt::py_dumps(&serde_json::Value::Object(
            r.clone(),
        )));
        ledger.push('\n');
    }
    let new_rows = cs::sheet_rows(&ledger, &dc, &out.transcripts);
    let merged = mtg::sheet::append_events(
        cs::drop_replaced_failed(base_maps, &new_rows),
        &new_rows,
        &["call_id", "deal_id"],
        "ts",
        "1970-01-01",
    );
    let cols: Vec<String> = if base.cols.is_empty() {
        cs::COLS.iter().map(|c| c.to_string()).collect()
    } else {
        base.cols.clone()
    };
    let backlog = call_backlog(&rows, &ledger);
    CallsOut {
        ledger,
        table: mtg::sheet::to_table(&cols, &merged),
        notes,
        backlog,
    }
}

/// `CS_メタ` の、メールの表と台帳を前の夜と比べたかの項目
pub const META_COMPARED: &str = "前の夜との比べ";

fn compared_text(notes: &[String]) -> String {
    if notes.is_empty() {
        "比べました".into()
    } else {
        format!("前の夜と比べていません: {}", notes.join(" ／ "))
    }
}

/// 次の夜の `CS_日次状態` を作る。台帳のメールの行数は、ファイルの決まった一覧 (`state::ARTIFACTS`) に
/// 足さず、ファイル以外の値 (`extras::STATE_KEY`) に入れる (一覧に無いファイルは書けず、Python も読めない)
fn next_state(
    through: &str,
    prev_extra: serde_json::Map<String, serde_json::Value>,
    extras: &super::extras::Extras,
    mtg_tries: Option<serde_json::Value>,
    arts: &state::Arts,
) -> Result<Table, String> {
    let mut extra = prev_extra;
    extra.insert(super::extras::STATE_KEY.to_string(), extras.state_value());
    // 読めなかった議事の回数 (MTG の内容を読まなかった夜は前の夜のまま)
    if let Some(t) = mtg_tries {
        extra.insert(mtg::tries::STATE_KEY.to_string(), t);
    }
    state::encode_files(through, &extra, arts)
}

/// 台帳が見つけたメールを足し、外した組を外してから、書く直前の行数の下限を見る
/// (Python の build_sheets の ledger_mails と finalize の drop_rows・check_floor)。
/// 表は丸ごと書き直すので、前回の行を残して足す表 (通話明細) の途中の行を外しても、
/// 残りの行の並びはそのままで、行の位置の確かめは無い (減った数は下限の 1% だけで見る)
fn apply_extras(
    extras: &super::extras::Extras,
    tables: &mut [(String, Table)],
    held: &mut [(String, Table)],
    floor: &BTreeMap<String, usize>,
) -> (usize, BTreeMap<String, usize>, Vec<String>) {
    let mut added_mails = 0;
    let mut removed: BTreeMap<String, usize> = BTreeMap::new();
    for (n, t) in tables.iter_mut().chain(held.iter_mut()) {
        if n == mail::TAB_HISTORY {
            added_mails += extras.add_mails(t);
        }
        let k = extras.excluded.drop_rows(n, t);
        if k > 0 {
            removed.insert(n.clone(), k);
        }
    }
    (added_mails, removed, floor_blockers(tables, floor))
}

/// AI の夜に 3 枚を書いたとき進める `CS_メタ` の元データの時刻
const AI_SOURCES: [&str; 2] = ["元データ:メール由来MTG", "元データ:通話要約"];

/// AI の夜か (`CONSULTING_NIGHTLY_AI=1` で MiniMax の鍵がある)。`build` の 3 枚の分け方と、組み立ての締め切りで同じに決める
fn ai_night(ai: bool, key: bool) -> bool {
    ai && key
}

/// 組み立ての締め切り。AI の夜だけ `AI_BUILD_END` に早める (書く段の締め切り `WRITE_END` は同じ)
fn build_end(ai_night: bool) -> (u32, u32) {
    if ai_night {
        AI_BUILD_END
    } else {
        BUILD_END
    }
}

/// 組み立てに使ってよい長さ (80 分か、締め切り (`build_end`) までの短い方)
fn build_limit(started: DateTime<Utc>, ai_night: bool) -> Duration {
    BUILD_LIMIT.min(until(started, build_end(ai_night)))
}

/// `place_tables` の結果
#[derive(Debug)]
struct Placed {
    /// 書かない表 (AI を使わない夜の 3 枚。突き合わせ用)
    held: Vec<(String, Table)>,
    /// 書いてはいけない理由 (AI の夜の 3 枚の確かめと、書く直前の行数の下限)
    blockers: Vec<String>,
    /// `CS_メタ` で時刻を進める元データ (AI の夜だけ `AI_SOURCES`)
    refreshed: &'static [&'static str],
    added_mails: usize,
    removed: BTreeMap<String, usize>,
}

/// AI の夜だけ書く 3 枚 (`writer::AI_NIGHT_TABLES`) を書く表か書かない表に分け、台帳の追加と外した結び付けをかける。
/// AI の夜は 3 枚を書く表の後ろ (`CS_メタ`・`CS_日次状態` の前) に足し、前の夜と比べる (`ai_table_blockers`)。
/// AI を使わない夜 (鍵が無い夜も) は作るが書かない (`held`)。
fn place_tables(
    ai: bool,
    key: bool,
    ai_tables: Vec<(String, Table)>,
    tables: &mut Vec<(String, Table)>,
    previous: &Previous,
    extras: &super::extras::Extras,
    floor: &BTreeMap<String, usize>,
) -> Placed {
    let write_ai = ai_night(ai, key);
    let mut held = Vec::new();
    let mut blockers = Vec::new();
    if write_ai {
        tables.extend(ai_tables);
        // 行数と列の比べは、外した結び付けを除く前の表で見る (通話明細と同じ。除いた後の行数は `floor_blockers` が見る)
        blockers.extend(ai_ready_blockers(tables, previous));
    } else {
        held = ai_tables;
    }
    let (added_mails, removed, floor_stop) = apply_extras(extras, tables, &mut held, floor);
    if write_ai {
        // 中身の比べは、台帳のメールを足し、外した結び付けを除いたあとの表で見る
        blockers.extend(ai_table_blockers(tables, previous, &extras.excluded));
    }
    for b in floor_stop {
        if !blockers.contains(&b) {
            blockers.push(b);
        }
    }
    Placed {
        held,
        blockers,
        refreshed: if write_ai { &AI_SOURCES } else { &[] },
        added_mails,
        removed,
    }
}

/// AI の夜の 3 枚が作れていて、前回の表を読めていて (`CS_メタ` の行数と同じ)、列の並びが同じで、行が減りすぎないか。
/// `CS_メール履歴`・`CS_MTG実施日_メール由来` は作り直す表 (2 割を超えて減らない)、`CS_通話要約` は足す表 (減らない)。
/// 外した結び付けを除く前の表で見る
fn ai_ready_blockers(tables: &[(String, Table)], previous: &Previous) -> Vec<String> {
    let mut out = Vec::new();
    for n in writer::AI_NIGHT_TABLES {
        let Some((_, t)) = tables.iter().find(|(name, _)| name == n) else {
            out.push(format!("{n}: AI の夜なのに作れていません"));
            continue;
        };
        let kind = if n == super::call_summary::TABLE {
            super::WriteKind::Appended
        } else {
            super::WriteKind::Rebuilt
        };
        if let Err(e) = super::write_ready(n, t, previous, kind, false) {
            out.push(e);
        }
    }
    out
}

/// AI の夜に 3 枚を書く前の中身の確かめ。前の夜までの読み・要約が減りそうなら止める
/// (AI が途中で止まった夜 (429・401・402・枠の下限・締め切り) も、作り方は前の夜の読みと前の表を引き継ぐので、
/// 減るのは引き継ぎが外れたとき)。台帳のメールを足し、外した結び付けを除いたあとの表で見る。
/// - `CS_メール履歴` の種類の付いた行が、前回の表 (外した結び付けの行を除く) より 1% を超えて減らない。
/// - `CS_通話要約`: 前回の表で要約の文が入っていた行 (`status` が `ok` の行と、`summary` が空でない行) の
///   (電話, 取引) が、外した結び付けの分を除いて全部残り、要約の文が入ったまま。
fn ai_table_blockers(
    tables: &[(String, Table)],
    previous: &Previous,
    excluded: &super::extras::Excluded,
) -> Vec<String> {
    use super::call_summary as cs;
    let mut out = Vec::new();
    let get = |n: &str| tables.iter().find(|(name, _)| name == n).map(|(_, t)| t);
    let col = |t: &Table, c: &str| t.cols.iter().position(|x| x == c);
    let cell =
        |r: &[String], i: Option<usize>| i.and_then(|i| r.get(i)).cloned().unwrap_or_default();
    if let (Some(new), Some(old)) = (
        get(mail::TAB_HISTORY),
        previous.tables.get(mail::TAB_HISTORY),
    ) {
        let kinded = |t: &Table, drop_excluded: bool| {
            let (k, m, d) = (col(t, "種類"), col(t, "mail_id"), col(t, "deal_id"));
            if k.is_none() {
                return 0;
            }
            t.rows
                .iter()
                .filter(|r| {
                    let kind = cell(r, k);
                    !kind.is_empty() && kind != mail::NO_KIND
                })
                .filter(|r| !drop_excluded || !excluded.mails.contains(&(cell(r, m), cell(r, d))))
                .count()
        };
        let (before, now) = (kinded(old, true), kinded(new, false));
        if before > 0 && (now as f64) < before as f64 * 0.99 {
            out.push(format!(
                "{}: 種類の付いた行が前回の表より 1% を超えて減ります ({before} → {now} 行)",
                mail::TAB_HISTORY
            ));
        }
    }
    if let (Some(new), Some(old)) = (get(cs::TABLE), previous.tables.get(cs::TABLE)) {
        let summarized = |t: &Table| -> std::collections::HashSet<(String, String)> {
            let (c, d, st, sm) = (
                col(t, "call_id"),
                col(t, "deal_id"),
                col(t, "status"),
                col(t, "summary"),
            );
            if c.is_none() || d.is_none() {
                return Default::default();
            }
            t.rows
                .iter()
                .filter(|r| cell(r, st) == "ok" || !cell(r, sm).trim().is_empty())
                .map(|r| (cell(r, c), cell(r, d)))
                .collect()
        };
        let now = summarized(new);
        let lost = summarized(old)
            .into_iter()
            .filter(|k| !now.contains(k) && !excluded.calls.contains(k))
            .count();
        if lost > 0 {
            out.push(format!(
                "{}: 前回の表で要約が入っていた電話のうち {lost} 件が、残らないか要約が無くなります",
                cs::TABLE
            ));
        }
    }
    out
}

/// 行数の下限を見ない表 (毎晩の中身で大きく変わってよい)
const FLOOR_EXEMPT: [&str; 3] = [calls::STATE_TABLE, META, mtg::TAB_WAIT];

/// 書く直前に、今のシートより 1% を超えて行が減った表があれば止める (Python の `check_floor` と同じ)
fn floor_blockers(tables: &[(String, Table)], floor: &BTreeMap<String, usize>) -> Vec<String> {
    tables
        .iter()
        .filter(|(n, _)| !FLOOR_EXEMPT.contains(&n.as_str()))
        .filter_map(|(n, t)| {
            let before = *floor.get(n)?;
            ((t.rows.len() as f64) < before as f64 * 0.99).then(|| {
                format!(
                    "{n}: 書く直前の確かめで行が減っていました ({before} → {} 行)",
                    t.rows.len()
                )
            })
        })
        .collect()
}

/// 1 回流す。書いたら画面が覚えた表を捨てる
pub async fn run_once(
    cfg: &Config,
    hubspot: &HubSpotClient,
    zoom: &ZoomClient,
) -> Result<Vec<String>, NightlyError> {
    let Some(sa) = GoogleSa::from_env() else {
        return Err(NightlyError::Stopped(
            "GOOGLE_SA_KEY_B64 が読めません".into(),
        ));
    };
    let api = GoogleSheets::new(sa, cfg.spreadsheet_id.clone());
    let started = Utc::now();
    let limit = mem_stop_bytes(std::env::var(MEM_STOP_ENV).ok().as_deref());
    let at_start = super::mem_in_use().map(|(u, _)| u).unwrap_or(0);
    // 待たずに一気に増える所の手前でも、同じ上限で確かめる (`super::near_limit`)
    let _armed = super::ArmedLimit::new(limit);
    let key = std::env::var("MINIMAX_API_KEY").is_ok_and(|k| !k.trim().is_empty());
    let build_limit = build_limit(started, ai_night(cfg.ai, key));
    let build_deadline = std::time::Instant::now() + build_limit;
    let built = tokio::select! {
        r = tokio::time::timeout(build_limit, build(cfg, &api, hubspot, zoom, started, Some(build_deadline))) => r
            .map_err(|_| {
                NightlyError::Transient(format!(
                    "読み取りと組み立てが {} 分で終わりませんでした",
                    build_limit.as_secs() / 60
                ))
            })??,
        (used, place) = over_memory(limit, super::mem_in_use) => {
            // ここで返ると、組み立て中の値は build ごと捨てられる
            tracing::error!(
                used_mb = used / MB,
                limit_mb = limit / MB,
                measured = place,
                "consulting sync: メモリが上限を超えたので夜の更新だけを止めます (前の表のまま)"
            );
            return Err(NightlyError::OverMemory {
                message: format!("メモリが {} MB を超えました ({} MB)", limit / MB, used / MB),
                at_start,
            });
        }
    };
    for w in &built.warnings {
        tracing::warn!(warning = %w, "consulting sync: 注意");
    }
    for p in &built.plan {
        tracing::info!(table = %p.name, rows = p.table.rows.len(), "consulting sync: 書く表");
    }
    tracing::info!(
        blockers = built.blockers.len(),
        hubspot_requests = built.hubspot_requests,
        zoom_requests = built.zoom_requests,
        live = cfg.live,
        "consulting sync: 作り終えました"
    );
    if !built.blockers.is_empty() {
        for b in &built.blockers {
            tracing::warn!(blocker = %b, "consulting sync: 書かない理由");
        }
        return Err(NightlyError::Blocked(built.blockers.clone()));
    }
    if !cfg.live {
        return Ok(built.notes);
    }
    // 別の機械で動かすときは、書く直前にもう一度アプリと比べる (組み立ての間にデプロイされたら書かない)
    let left = write_window(PRE_WRITE_CHECK.get(), Utc::now).await?;
    let deadline = std::time::Instant::now() + left;
    let (result, write_secs, write_peak) = measure_write(writer::commit(
        &api,
        &built.plan,
        Utc::now(),
        Some(deadline),
    ))
    .await;
    tracing::info!(
        write_secs,
        peak_mb = write_peak.map(|p| p / MB),
        "consulting sync: 書く段の時間とメモリ"
    );
    // 書けても、戻しても、画面は次に開いた人がシートを読み直す
    crate::handlers::cs_dashboard::forget_cached_sheets().await;
    match result {
        Ok(r) => {
            tracing::info!(
                tables = r.written.len(),
                peak_cells = r.peak_cells,
                settled = r.settled,
                "consulting sync: 書き終えました"
            );
            Ok(built.notes)
        }
        Err(WriteError::RollbackFailed(m)) => Err(NightlyError::Broken(m)),
        Err(e @ WriteError::Google { .. }) => Err(NightlyError::Transient(e.to_string())),
        Err(e) => Err(NightlyError::Stopped(e.to_string())),
    }
}

/// 書く段の時間 (秒) と、その間のメモリの最大 (2 秒おき。測れない所では None)
pub async fn measure_write<T>(fut: impl std::future::Future<Output = T>) -> (T, u64, Option<u64>) {
    let t0 = std::time::Instant::now();
    let peak = std::cell::Cell::new(super::mem_in_use().map(|(u, _)| u));
    let sample = async {
        loop {
            tokio::time::sleep(MEM_CHECK_EVERY).await;
            if let Some((u, _)) = super::mem_in_use() {
                peak.set(Some(peak.get().map_or(u, |p| p.max(u))));
            }
        }
    };
    let out = tokio::select! {
        v = fut => v,
        _ = sample => unreachable!(),
    };
    if let Some((u, _)) = super::mem_in_use() {
        peak.set(Some(peak.get().map_or(u, |p| p.max(u))));
    }
    (out, t0.elapsed().as_secs(), peak.get())
}

// ------------------------------------------------------------------ メモリの上限

/// 夜の更新を止めるメモリの上限 (MB)。アプリごと落ちる前に、夜の更新だけを止める
const MEM_STOP_ENV: &str = "CONSULTING_SYNC_MEM_STOP_MB";
/// 既定は 1,900MB。機械の上限 2,048MB から、見張りが測れない一気の増え (待たずに続く計算) の分は
/// `near_limit` が手前で見るので、残りの余白 (約 150MB) を引いた値
const MEM_STOP_DEFAULT_MB: u64 = 1900;
const MEM_CHECK_EVERY: Duration = Duration::from_secs(2);
const MB: u64 = 1024 * 1024;

fn mem_stop_bytes(v: Option<&str>) -> u64 {
    v.and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(MEM_STOP_DEFAULT_MB)
        * MB
}

/// 匿名メモリが上限を超えたら返る (2 秒おきに測る)。測れない所 (Linux 以外) ではずっと返らない。
/// 実行器は 1 本なので、測るのは組み立てが待ちに入ったとき (HubSpot・Zoom・シートを待つ間)
async fn over_memory(
    limit: u64,
    measure: impl Fn() -> Option<(u64, &'static str)>,
) -> (u64, &'static str) {
    if measure().is_none() {
        return std::future::pending().await;
    }
    loop {
        tokio::time::sleep(MEM_CHECK_EVERY).await;
        if let Some((used, place)) = measure() {
            if used > limit {
                return (used, place);
            }
        }
    }
}

// ------------------------------------------------------------------ 周回

static RUNNING: AtomicBool = AtomicBool::new(false);

struct Guard;

impl Guard {
    fn take() -> Option<Self> {
        RUNNING
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| Guard)
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

/// 前の回がどう終わったか (次に始めてよいかを決める)
#[derive(Debug, Clone, PartialEq)]
enum Ended {
    Other,
    Blocked(Vec<String>),
    /// メモリで止めた。始めたときのアプリの量
    Memory(u64),
}

#[derive(Debug, Clone)]
struct Tries {
    day: NaiveDate,
    n: u32,
    /// 前の回が終わった時刻
    ended: std::time::Instant,
    last: Ended,
    /// 書いてはいけない理由で 2 回続けて同じ理由で止まった。この夜はもう始めない
    give_up: bool,
}

#[derive(Default)]
struct Worker {
    /// 済んだ日 (シートの through で決めたか、この起動で済ませた)
    done: Option<NaiveDate>,
    tries: Option<Tries>,
    /// 書く途中で戻せなかった。残りを戻せるまで書かない
    broken: bool,
    /// 次に残ったロックを見る時刻
    recover_due: Option<std::time::Instant>,
    /// 空きが足りないと最後に知らせた時刻 (10 分に 1 回まで)
    short_logged: Option<std::time::Instant>,
    /// 前の回が止まった理由 (`CS_夜の記録` に書く)
    last_msg: Option<String>,
    /// 済んだ回で、前の夜と比べられなかった所 (`CS_夜の記録` の理由に書く)
    done_note: Option<String>,
    /// 周回の中で残りを戻した (別の機械の夜の回は、次に始める前に「動いている」を書き直す)
    relog_running: bool,
}

/// 始めてよいか (時刻・回数・前の回の終わり方・今のアプリの量)。`used` は測れないとき None
#[derive(Debug, PartialEq)]
enum Gate {
    Go,
    Wait,
    /// 空きが足りない (回数に数えない)
    Short {
        used: u64,
        limit: u64,
        need: u64,
    },
}

fn gate(
    tries: Option<&Tries>,
    today: NaiveDate,
    now: std::time::Instant,
    used: Option<u64>,
    limit: u64,
    need: u64,
) -> Gate {
    if let Some(t) = tries.filter(|t| t.day == today) {
        if t.give_up || t.n >= MAX_ATTEMPTS {
            return Gate::Wait;
        }
        let wait = match t.last {
            Ended::Blocked(_) => RETRY_AFTER_BLOCKED,
            _ => RETRY_AFTER,
        };
        if now.saturating_duration_since(t.ended) < wait {
            return Gate::Wait;
        }
        // メモリで止めた回のあとは、アプリの量がそのときより減るまで同じことを繰り返さない
        if let (Ended::Memory(before), Some(u)) = (&t.last, used) {
            if u + MEM_RETRY_DROP_MB * MB > *before {
                return Gate::Short {
                    used: u,
                    limit,
                    need,
                };
            }
        }
    }
    match used {
        Some(u) if u + need > limit => Gate::Short {
            used: u,
            limit,
            need,
        },
        _ => Gate::Go,
    }
}

/// 終わった回を記録する
fn record_end(
    prev: Option<Tries>,
    today: NaiveDate,
    ended: std::time::Instant,
    last: Ended,
) -> Tries {
    let prev = prev.filter(|t| t.day == today);
    let n = prev.as_ref().map_or(0, |t| t.n) + 1;
    // 同じ理由で 2 回続けて止まったら、その夜はもう始めない
    let give_up = matches!((&last, prev.as_ref().map(|t| &t.last)), (Ended::Blocked(a), Some(Ended::Blocked(b))) if a == b);
    Tries {
        day: today,
        n,
        ended,
        last,
        give_up,
    }
}

fn headroom_bytes(v: Option<&str>) -> u64 {
    v.and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(HEADROOM_DEFAULT_MB)
        * MB
}

/// HubSpot と Zoom のクライアント (鍵が無ければ理由)
fn clients() -> Result<(HubSpotClient, std::sync::Arc<ZoomClient>), String> {
    let token = std::env::var("HUBSPOT_ACCESS_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or("HUBSPOT_ACCESS_TOKEN が未設定")?;
    let zoom = ZoomClient::from_env().ok_or("Zoom の鍵が未設定")?;
    let hubspot = crate::sales_kpi_sync::fetch::hubspot_client(token)
        .map_err(|e| format!("HubSpot のクライアントを作れません: {e}"))?;
    Ok((hubspot, zoom))
}

/// 夜の更新のソース (`src/consulting_sync/` の全部の `.rs`)。版を比べるためだけに埋め込む
const CODE_FILES: &[(&str, &[u8])] = &[
    ("ai/lang.rs", include_bytes!("ai/lang.rs")),
    ("ai/mod.rs", include_bytes!("ai/mod.rs")),
    ("call_summary.rs", include_bytes!("call_summary.rs")),
    (
        "call_summary_prompt.txt",
        include_bytes!("call_summary_prompt.txt"),
    ),
    (
        "call_summary_schema.txt",
        include_bytes!("call_summary_schema.txt"),
    ),
    (
        "call_summary_verify.txt",
        include_bytes!("call_summary_verify.txt"),
    ),
    ("calls.rs", include_bytes!("calls.rs")),
    ("deals.rs", include_bytes!("deals.rs")),
    ("extras.rs", include_bytes!("extras.rs")),
    ("fake_hubspot.rs", include_bytes!("fake_hubspot.rs")),
    ("history.rs", include_bytes!("history.rs")),
    ("mail/ev.rs", include_bytes!("mail/ev.rs")),
    ("mail/llm.rs", include_bytes!("mail/llm.rs")),
    ("mail/llm_prompt.txt", include_bytes!("mail/llm_prompt.txt")),
    ("mail/llm_schema.txt", include_bytes!("mail/llm_schema.txt")),
    ("mail/mod.rs", include_bytes!("mail/mod.rs")),
    ("mail/names.rs", include_bytes!("mail/names.rs")),
    ("mail/resolver.rs", include_bytes!("mail/resolver.rs")),
    ("mail/text.rs", include_bytes!("mail/text.rs")),
    ("mail/times.rs", include_bytes!("mail/times.rs")),
    ("mail/topic.rs", include_bytes!("mail/topic.rs")),
    ("mail/zcache.rs", include_bytes!("mail/zcache.rs")),
    ("mod.rs", include_bytes!("mod.rs")),
    (
        "mtg/choose_policy.txt",
        include_bytes!("mtg/choose_policy.txt"),
    ),
    (
        "mtg/choose_schema.txt",
        include_bytes!("mtg/choose_schema.txt"),
    ),
    (
        "mtg/classify_policy.txt",
        include_bytes!("mtg/classify_policy.txt"),
    ),
    (
        "mtg/classify_schema.txt",
        include_bytes!("mtg/classify_schema.txt"),
    ),
    ("mtg/first_goals.rs", include_bytes!("mtg/first_goals.rs")),
    (
        "mtg/first_goals_prompt.txt",
        include_bytes!("mtg/first_goals_prompt.txt"),
    ),
    ("mtg/hiring.rs", include_bytes!("mtg/hiring.rs")),
    (
        "mtg/identify_policy_extra.txt",
        include_bytes!("mtg/identify_policy_extra.txt"),
    ),
    (
        "mtg/identify_schema.txt",
        include_bytes!("mtg/identify_schema.txt"),
    ),
    ("mtg/ledger.rs", include_bytes!("mtg/ledger.rs")),
    ("mtg/link.rs", include_bytes!("mtg/link.rs")),
    ("mtg/link_ai.rs", include_bytes!("mtg/link_ai.rs")),
    ("mtg/minutes.rs", include_bytes!("mtg/minutes.rs")),
    (
        "mtg/minutes_prompt.txt",
        include_bytes!("mtg/minutes_prompt.txt"),
    ),
    (
        "mtg/minutes_schema.txt",
        include_bytes!("mtg/minutes_schema.txt"),
    ),
    ("mtg/mod.rs", include_bytes!("mtg/mod.rs")),
    ("mtg/sheet.rs", include_bytes!("mtg/sheet.rs")),
    ("mtg/strict.rs", include_bytes!("mtg/strict.rs")),
    ("mtg/tries.rs", include_bytes!("mtg/tries.rs")),
    ("night_log.rs", include_bytes!("night_log.rs")),
    ("nightly.rs", include_bytes!("nightly.rs")),
    ("pyfmt.rs", include_bytes!("pyfmt.rs")),
    ("renewal.rs", include_bytes!("renewal.rs")),
    ("stages.rs", include_bytes!("stages.rs")),
    ("state.rs", include_bytes!("state.rs")),
    ("writer.rs", include_bytes!("writer.rs")),
];

/// 夜の更新のコードの版 (ソースの SHA-256 の先頭 12 文字)。夜だけ別の機械 (Render の cron job) で動かすとき、
/// アプリの `/health` の値と比べて、違えば書かずに止まる。`src/consulting_sync/` を 1 文字でも直せば変わるので、
/// アプリと cron job を同じコミットから作り直す (手で上げる番号は持たない)
pub fn code_version() -> &'static str {
    static V: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    V.get_or_init(|| {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        for (name, body) in CODE_FILES {
            h.update(name.as_bytes());
            h.update([0u8]);
            h.update((body.len() as u64).to_le_bytes());
            h.update(body);
        }
        h.finalize()
            .iter()
            .take(6)
            .map(|b| format!("{b:02x}"))
            .collect()
    })
}

/// アプリの中の定時の更新が動いているか (`/health` に出す。別の機械の夜の更新と二重に動かないように見る)
static IN_APP: AtomicBool = AtomicBool::new(false);

/// 書き先のシートの ID の要約値 (先頭 12 文字。`/health` に出して、別の機械の夜の更新と書き先が同じかを比べる。
/// ID そのものは出さない)
pub fn sheet_tag(id: &str) -> String {
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(id.trim().as_bytes());
    h.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// `/health` に出す夜の更新の値 (コードの版・アプリの中で動いているか・画面が読むシートの要約値)
pub fn health_fields() -> serde_json::Value {
    // 画面が CS_ のタブを読むシート (CONSULTING_SPREADSHEET_ID → SPREADSHEET_ID)
    let sheet = [
        crate::db::sheets_client::ENV_CONSULTING_SPREADSHEET,
        "SPREADSHEET_ID",
    ]
    .iter()
    .find_map(|k| {
        std::env::var(k)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    })
    .map(|id| sheet_tag(&id));
    serde_json::json!({
        "code": code_version(),
        "in_app": IN_APP.load(Ordering::Relaxed),
        "sheet": sheet,
    })
}

/// 起動時に定時の周回を始める (`CONSULTING_SYNC_ENABLED=1` のときだけ)
pub fn spawn_worker() {
    let cfg = match Config::from_lookup(|k| std::env::var(k).ok()) {
        Ok(Some(c)) => c,
        Ok(None) => return,
        Err(e) => {
            tracing::warn!("consulting sync: 書き先が使えないため起動しません: {e}");
            return;
        }
    };
    let (hubspot, zoom) = match clients() {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("consulting sync: {e}のため起動しません");
            return;
        }
    };
    IN_APP.store(true, Ordering::Relaxed);
    tracing::info!(
        live = cfg.live,
        temp_fs = super::temp_dir_fstype().as_deref().unwrap_or("-"),
        "consulting sync: 定時の更新を始めます (火〜土 1:00〜2:30)"
    );
    // C3・C4 はスレッドをまたげない値 (RefCell) を持つので、専用のスレッドの 1 本の実行器で回す
    let spawned = std::thread::Builder::new()
        .name("consulting-sync".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    tracing::error!(error = %e, "consulting sync: 実行器を作れません");
                    return;
                }
            };
            rt.block_on(async move {
                tokio::time::sleep(Duration::from_secs(120)).await;
                let mut w = Worker::default();
                // 起動したら時刻・曜日によらず、途中で止まった回の残りを見る (書く回だけ)
                if cfg.live {
                    w.recover_due = Some(std::time::Instant::now());
                }
                loop {
                    tick(&cfg, &hubspot, &zoom, &mut w).await;
                    tokio::time::sleep(Duration::from_secs(60)).await;
                }
            });
        });
    if let Err(e) = spawned {
        tracing::error!(error = %e, "consulting sync: スレッドを作れません");
    }
}

/// アプリの `/health` と合わなかった理由。`sheet` はアプリの読むシートと書き先が違うとき
#[derive(Debug, PartialEq)]
pub struct AppMismatch {
    pub msg: String,
    pub sheet: bool,
    /// アプリの中の定時の更新が動いている (二重に動く)。このときは残ったロックも触らない
    pub twice: bool,
}

impl AppMismatch {
    fn new(msg: impl Into<String>) -> Self {
        Self {
            msg: msg.into(),
            sheet: false,
            twice: false,
        }
    }
}

/// アプリの `/health` の夜の更新の値と比べる。合わなければ理由 (書かずに止める)
///
/// `spreadsheet_id` が `None` のとき (写しのシートへの試し書き) は、書き先のシートは比べない。
pub fn check_app(app: &serde_json::Value, spreadsheet_id: Option<&str>) -> Result<(), AppMismatch> {
    let c = app.get("consulting_sync").ok_or_else(|| {
        AppMismatch::new("アプリの /health に夜の更新の値がありません (アプリの版が古い)")
    })?;
    // 二重の動きと書き先を、版より先に見る (版も違うときに、アプリの中で動いていても戻しに行ったり、
    // 画面が読まないシートに夜の記録を書いたりしないように)
    if c.get("in_app").and_then(serde_json::Value::as_bool) != Some(false) {
        return Err(AppMismatch {
            twice: true,
            ..AppMismatch::new("アプリの中の定時の更新が動いています (二重に動かさない)")
        });
    }
    if let Some(id) = spreadsheet_id {
        let tag = sheet_tag(id);
        if c.get("sheet").and_then(serde_json::Value::as_str) != Some(tag.as_str()) {
            return Err(AppMismatch {
                sheet: true,
                ..AppMismatch::new("アプリが読むシートと、この機械の書き先のシートが違います")
            });
        }
    }
    let code = c
        .get("code")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    if code != code_version() {
        return Err(AppMismatch::new(format!(
            "夜の更新のコードの版がアプリ ({code}) とこの機械 ({}) で違います (同じコミットから作り直す)",
            code_version()
        )));
    }
    Ok(())
}

/// アプリの `/health` を読む (3 回まで)
async fn read_app_health(url: &str) -> Result<serde_json::Value, String> {
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;
    let mut last = String::new();
    for i in 0..3u64 {
        if i > 0 {
            tokio::time::sleep(Duration::from_secs(20 * i)).await;
        }
        match http
            .get(format!("{}/health", url.trim_end_matches('/')))
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => match r.json::<serde_json::Value>().await {
                Ok(v) => return Ok(v),
                Err(e) => last = format!("応答を読めません ({e})"),
            },
            Ok(r) => last = format!("HTTP {}", r.status().as_u16()),
            Err(e) => last = format!("つながりません ({e})"),
        }
    }
    Err(format!("アプリの /health を読めません: {last}"))
}

/// 読んで比べる (読めないのも合わないのと同じに扱う。書き先が違うのではない)
async fn app_matches(url: &str, expect: Option<&str>) -> Result<(), AppMismatch> {
    let v = read_app_health(url).await.map_err(AppMismatch::new)?;
    check_app(&v, expect)
}

/// 別の機械で動かすとき、書く直前にもう一度アプリと比べるための値 (アプリの URL と、比べる書き先)。
/// アプリの中で動かすときは入れない (比べない)
static PRE_WRITE_CHECK: std::sync::OnceLock<(String, Option<String>)> = std::sync::OnceLock::new();

/// 書く直前の確かめと、書いてよい残り時間。組み立ての 20〜30 分の間にアプリがデプロイされて版が変わって
/// いたら書かない (`check` は別の機械で動かすときだけある)。3:15 を過ぎていたら書かない
async fn write_window(
    check: Option<&(String, Option<String>)>,
    now: impl Fn() -> DateTime<Utc>,
) -> Result<Duration, NightlyError> {
    if let Some((url, expect)) = check {
        app_matches(url, expect.as_deref()).await.map_err(|m| {
            NightlyError::Stopped(format!("書く直前にアプリと合いませんでした: {}", m.msg))
        })?;
    }
    // 残りは /health を読んだあとの時刻で数える (読むのに最大で 2 分半ほどかかる)
    let left = until(now(), WRITE_END);
    if left.is_zero() {
        return Err(NightlyError::Stopped(
            "書く段の時刻 (3:15) を過ぎたので書きません (前の表のまま)".into(),
        ));
    }
    Ok(left)
}

/// 周回で始めてよいか (時刻・済んだか・戻せていない残り)。残ったロックを片付けるまでは、済んだかも見ない
/// (最後の表を入れ替えたあと、書き終えた印を付ける前に止まった回は、CS_日次状態 が新しくても、残りを
/// 戻すと前の夜の中身に戻る)
fn may_start(w: &Worker, now: DateTime<FixedOffset>) -> bool {
    !w.broken && w.recover_due.is_none() && w.done != Some(now.date_naive()) && in_window(now)
}

/// 別の機械の回の始めにすること (`run_cron` から呼ぶ。時刻と /health の結果だけで決める)
#[derive(Debug, PartialEq)]
pub struct CronStart {
    /// 残ったロックを見て戻すか
    pub recover: bool,
    /// アプリと合わなかったことを `CS_夜の記録` に書くか
    pub log_mismatch: bool,
}

pub fn cron_start(
    mode: Wake,
    mismatch: Option<&AppMismatch>,
    live: bool,
    now: DateTime<FixedOffset>,
) -> CronStart {
    CronStart {
        recover: live && !no_write_now(now) && mismatch.is_none_or(|m| !m.twice),
        // 書き先が画面の読むシートと違うときは、そのシートに記録しても画面に出ないので書かない
        log_mismatch: mode == Wake::Night && mismatch.is_some_and(|m| !m.sheet),
    }
}

/// 起きた時刻で決める動き方
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Wake {
    /// 火〜土の 0:00〜3:15 に起きた。夜の更新を回す
    Night,
    /// それ以外 (昼の Trigger Run など)。版を比べ、残ったロックを戻し、済んだかを見て終わる。書かない
    Check,
}

pub fn wake_mode(now: DateTime<FixedOffset>) -> Wake {
    if runs_on(now.date_naive()) && now.time() < hm(WRITE_END) {
        Wake::Night
    } else {
        Wake::Check
    }
}

/// 夜の周回を終えるかと、終えるときの (終了の番号, `CS_夜の記録` の結果, 理由)。続けるなら None
fn night_end(w: &Worker, now: DateTime<FixedOffset>) -> Option<(i32, &'static str, String)> {
    let today = now.date_naive();
    if w.done == Some(today) && !w.broken {
        return Some((0, night_log::DONE, w.done_note.clone().unwrap_or_default()));
    }
    let msg = || w.last_msg.clone().unwrap_or_default();
    let tried = w.tries.as_ref().filter(|t| t.day == today);
    if tried.is_some_and(|t| t.give_up || t.n >= MAX_ATTEMPTS) && !w.broken {
        return Some((1, night_log::STOPPED, msg()));
    }
    let past_end = now.time() >= hm(WRITE_END);
    let past_start = now.time() >= hm(LAST_START) && !w.broken && w.recover_due.is_none();
    if !(past_end || past_start) {
        return None;
    }
    Some(if w.broken {
        (1, night_log::BROKEN, msg())
    } else if w.recover_due.is_some() {
        // 残ったロックを片付けられていない。表は途中の中身のことがあるので「前の夜のまま」とは言わない
        (
            1,
            night_log::BROKEN,
            "残ったロックを片付けられないまま 3:15 を過ぎた".to_string(),
        )
    } else if tried.is_some() {
        (1, night_log::STOPPED, msg())
    } else if w.short_logged.is_some() {
        (
            1,
            night_log::NOT_STARTED,
            "メモリの空きが足りないまま 2:30 を過ぎた".to_string(),
        )
    } else {
        (
            1,
            night_log::NOT_STARTED,
            "2:30 までに始められなかった".to_string(),
        )
    })
}

/// 夜だけ別の機械 (Render の cron job) で動かす。0:55 ごろに起こされ、1:00〜2:30 に始め、済むか 3:15 を過ぎたら終わる。
/// 始める前にアプリの `/health` と比べ (コードの版・アプリの中で動いていないか・書き先)、合わなければ書かずに止まる。
/// 書く直前にももう一度比べる。途中で機械ごと止まった回の残り (ロック) は、時刻を見る前に戻す (3:15〜5:00 は待つ)。
/// 火〜土の 0:00〜3:15 以外に起きた回 (昼の Trigger Run) は、比べて・戻して・済んだかを見て終わる (表も `CS_夜の記録` も書かない)。
/// やり直し・メモリの確かめは、アプリの中で回すときと同じ (`tick`)。
/// 戻り値は終了の番号 (0 = 済んだ・今日は動かさない日・確かめの回で問題なし、1 = 済まなかった・止めた・合わない、2 = 設定が足りない)
///
/// `trial` は写しのシートの ID (確かめ済み)。あれば、そのシートから読んでそのシートに書く (画面の読むシートには書かない)。
pub async fn run_cron(trial: Option<String>) -> i32 {
    let woke = Utc::now().with_timezone(&jst());
    let mut cfg = match Config::from_lookup(|k| std::env::var(k).ok()) {
        Ok(Some(c)) => c,
        Ok(None) => {
            tracing::error!(
                "consulting sync (cron): CONSULTING_SYNC_ENABLED が無いので動かしません"
            );
            return 2;
        }
        Err(e) => {
            tracing::error!("consulting sync (cron): 書き先が使えないので動かしません: {e}");
            return 2;
        }
    };
    let (hubspot, zoom) = match clients() {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("consulting sync (cron): {e}");
            return 2;
        }
    };
    let Some(url) = std::env::var("CONSULTING_SYNC_APP_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    else {
        tracing::error!("consulting sync (cron): CONSULTING_SYNC_APP_URL が未設定 (アプリと版を比べられないので動かしません)");
        return 2;
    };
    let expect = if trial.is_some() {
        None
    } else {
        Some(cfg.spreadsheet_id.clone())
    };
    if let Some(id) = &trial {
        cfg.spreadsheet_id = id.clone();
        tracing::warn!(
            "consulting sync (cron): 写しのシートへの試し書きです (画面の読むシートには書きません)"
        );
    }
    let mode = wake_mode(woke);
    let mut w = Worker::default();
    let mismatch = app_matches(&url, expect.as_deref()).await.err();
    if let Some(m) = &mismatch {
        tracing::error!("consulting sync (cron): 書かずに止めました: {}", m.msg);
    }
    // /health を待つ間に時刻が進むので、今の時刻で決める
    let plan = cron_start(
        mode,
        mismatch.as_ref(),
        cfg.live,
        Utc::now().with_timezone(&jst()),
    );
    // 途中で機械ごと止まった回の残りを、時刻を見る前に戻す。版が合わなくても戻す (戻さないと半端な表が
    // cron job を同じ版にするまで残る)。3:15〜5:00 は台帳が読むので戻さない。アプリの中で動いていれば触らない
    if plan.recover {
        recover_lock(&cfg, &mut w).await;
    } else if cfg.live && mismatch.as_ref().is_none_or(|m| !m.twice) {
        tracing::warn!("consulting sync (cron): 3:15〜5:00 は残ったロックを見ません (5:00 を過ぎてから動かしてください)");
    }
    if let Some(m) = mismatch {
        if plan.log_mismatch {
            let (result, reason) = if w.broken || w.recover_due.is_some() {
                (
                    night_log::BROKEN,
                    format!("{} (書く途中で止まった回の残りも戻せていません)", m.msg),
                )
            } else {
                (night_log::NOT_STARTED, m.msg)
            };
            log_night(&cfg, woke, result, reason, &w).await;
        }
        return 1;
    }
    let _ = PRE_WRITE_CHECK.set((url, expect));
    if mode == Wake::Check {
        return check_only(&cfg, woke, &w).await;
    }
    if !runs_on(woke.date_naive()) {
        tracing::info!("consulting sync (cron): 今日は動かさない日です");
        return 0;
    }
    tracing::info!(
        live = cfg.live,
        temp_fs = super::temp_dir_fstype().as_deref().unwrap_or("-"),
        "consulting sync (cron): 夜の更新を始めます (1:00〜2:30 に始め、3:15 までに終える)"
    );
    // 始めた印。終わりに書き直す。機械ごと止まって書き直せなかったら、朝の画面に出る
    log_night(&cfg, woke, night_log::RUNNING, String::new(), &w).await;
    loop {
        tick(&cfg, &hubspot, &zoom, &mut w).await;
        // 夜のうちに残りを戻した (その夜の行を「書かずに止めた」にした) あと、もう一度始める前に印を書き直す
        if std::mem::take(&mut w.relog_running) {
            log_night(&cfg, woke, night_log::RUNNING, String::new(), &w).await;
        }
        let now = Utc::now().with_timezone(&jst());
        if let Some((code, result, reason)) = night_end(&w, now) {
            match result {
                night_log::DONE => tracing::info!("consulting sync (cron): 済みました"),
                _ => {
                    tracing::error!(result, reason = %reason, "consulting sync (cron): 今夜は済んでいません (前の表のまま)")
                }
            }
            log_night(&cfg, woke, result, reason, &w).await;
            return code;
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

/// 昼に起きた回 (確かめの回)。表は書かない。`CS_夜の記録` は、ロックが無いのに「動いている」のまま残った夜だけ書き直す
async fn check_only(cfg: &Config, now: DateTime<FixedOffset>, w: &Worker) -> i32 {
    tracing::info!("consulting sync (cron): 夜の更新の時間の外なので、確かめだけをします (アプリとの版は合っています)");
    if w.broken || w.recover_due.is_some() {
        tracing::error!("consulting sync (cron): 途中で止まった回の残りを戻せていません");
        return 1;
    }
    let Some(sa) = GoogleSa::from_env() else {
        return 0;
    };
    let api = GoogleSheets::new(sa, cfg.spreadsheet_id.clone());
    let mut through: Option<String> = None;
    match api.read(calls::STATE_TABLE).await {
        Ok(v) => {
            let (t, _) = writer::to_table(&v);
            match state::decode_to_files(&t) {
                Ok(s) => {
                    if done_today(&s.through, now) {
                        tracing::info!("consulting sync (cron): 今日の分は済んでいます");
                    } else {
                        tracing::info!(
                            through = %s.through,
                            "consulting sync (cron): 今日の分はまだ済んでいません (日曜・月曜は、土曜の分が済んでいてもこう出ます)"
                        );
                    }
                    through = Some(s.through);
                }
                Err(e) => {
                    tracing::warn!(error = %e, "consulting sync (cron): CS_日次状態 を読み解けません")
                }
            }
        }
        Err(e) => tracing::warn!(error = %e, "consulting sync (cron): CS_日次状態 を読めません"),
    }
    // ロックが無いのに最後の夜が「動いている」のままなら書き直す (CS_日次状態 を読めたときだけ。3:15〜5:00 は書かない)
    let at = Utc::now().with_timezone(&jst());
    if let (true, false, Some(th)) = (cfg.live, no_write_now(at), through) {
        let done = |night: NaiveDate| {
            jst()
                .from_local_datetime(&night.and_hms_opt(12, 0, 0).unwrap_or_default())
                .single()
                .is_some_and(|noon| done_today(&th, noon))
        };
        match night_log::settle_running(&api, done, at).await {
            Ok(Some(r)) => tracing::warn!(
                result = r,
                "consulting sync (cron): 「動いている」のままだった夜の記録を書き直しました"
            ),
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(error = %e, "consulting sync (cron): CS_夜の記録 を書き直せませんでした")
            }
        }
    }
    0
}

/// `CS_夜の記録` に書いてよい最後の時刻 (4:30 に台帳がシートを読むので、3:30 より前に終える)
const NIGHT_LOG_END: (u32, u32) = (3, 25);

/// その夜の結果を `CS_夜の記録` に 1 行書く。書く設定 (`live`) のときだけ。書けなくても終わり方は変えない
async fn log_night(
    cfg: &Config,
    woke: DateTime<FixedOffset>,
    result: &'static str,
    reason: String,
    w: &Worker,
) {
    let ended = Utc::now().with_timezone(&jst());
    tracing::info!(result, reason = %reason, "consulting sync (cron): 今夜の結果");
    if !cfg.live {
        return;
    }
    if ended.time() >= hm(NIGHT_LOG_END) && ended.time() < hm(NO_WRITE.1) {
        tracing::warn!("consulting sync (cron): 3:25 を過ぎたので CS_夜の記録 には書きません");
        return;
    }
    let Some(sa) = GoogleSa::from_env() else {
        return;
    };
    let api = GoogleSheets::new(sa, cfg.spreadsheet_id.clone());
    let e = night_log::Entry {
        night: woke.date_naive(),
        result,
        reason,
        attempts: w.tries.as_ref().map_or(0, |t| t.n),
        woke,
        ended,
        machine: "cron",
    };
    if let Err(err) = night_log::append(&api, &e).await {
        tracing::warn!(error = %err, "consulting sync (cron): CS_夜の記録 に書けませんでした");
    }
}

/// 残ったロックを見たあとの状態
#[derive(Debug, PartialEq)]
pub enum LockState {
    /// ロックは無い・片付けた
    Clear,
    /// 途中で止まった回の残りを戻した・片付けた
    Recovered(writer::Recovery),
    /// まだ片付けられない (別の起動が書いている・読めない)。理由
    Wait(String),
}

/// 残ったロックを見て、途中で止まった回なら戻す。戻したら `CS_夜の記録` の止まった夜の行も書き直す
pub async fn recover_at<A: SheetApi>(api: &A, now: DateTime<Utc>) -> LockState {
    match writer::recover(api, now).await {
        Ok(writer::Recovery::NoLock) => LockState::Clear,
        Ok(r @ (writer::Recovery::RolledBack | writer::Recovery::Cleaned)) => {
            let at = now.with_timezone(&jst());
            if let Err(e) = night_log::mark_recovered(api, at).await {
                tracing::warn!(error = %e, "consulting sync: CS_夜の記録 を書き直せませんでした");
            }
            LockState::Recovered(r)
        }
        Ok(r @ (writer::Recovery::Busy | writer::Recovery::Foreign)) => {
            LockState::Wait(format!("{r:?}"))
        }
        Err(e) => LockState::Wait(e.to_string()),
    }
}

/// 残ったロックを見て、途中で止まった回なら戻す
async fn recover_lock(cfg: &Config, w: &mut Worker) {
    let Some(sa) = GoogleSa::from_env() else {
        w.recover_due = None;
        return;
    };
    let api = GoogleSheets::new(sa, cfg.spreadsheet_id.clone());
    match recover_at(&api, Utc::now()).await {
        LockState::Clear => {
            w.recover_due = None;
            w.broken = false;
        }
        LockState::Recovered(r) => {
            tracing::warn!(result = ?r, "consulting sync: 途中で止まった回の残りを片付けました");
            crate::handlers::cs_dashboard::forget_cached_sheets().await;
            w.recover_due = None;
            w.broken = false;
        }
        LockState::Wait(why) => {
            tracing::warn!(why = %why, "consulting sync: ロックが残っています。15 分後に見直します");
            w.recover_due = Some(std::time::Instant::now() + RECOVER_EVERY);
        }
    }
}

async fn tick(cfg: &Config, hubspot: &HubSpotClient, zoom: &ZoomClient, w: &mut Worker) {
    let Some(_guard) = Guard::take() else { return };
    let now = Utc::now().with_timezone(&jst());
    // 戻すのもシートに書くので、3:15〜5:00 は始めない (時刻が過ぎたら次の周回で見る)
    if w.recover_due
        .is_some_and(|t| t <= std::time::Instant::now())
        && !no_write_now(now)
    {
        recover_lock(cfg, w).await;
        if w.recover_due.is_none() {
            // 戻した周回では始めない (別の機械の夜の回が、始める前に印を書き直せるように)
            w.relog_running = true;
            return;
        }
    }
    let today = now.date_naive();
    if !may_start(w, now) {
        return;
    }
    let limit = mem_stop_bytes(std::env::var(MEM_STOP_ENV).ok().as_deref());
    let need = headroom_bytes(std::env::var(HEADROOM_ENV).ok().as_deref());
    crate::mem_watch::trim_now();
    let used = super::mem_in_use().map(|(u, _)| u);
    match gate(
        w.tries.as_ref(),
        today,
        std::time::Instant::now(),
        used,
        limit,
        need,
    ) {
        Gate::Go => {}
        Gate::Wait => return,
        Gate::Short { used, limit, need } => {
            if w.short_logged
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(600))
            {
                w.short_logged = Some(std::time::Instant::now());
                tracing::warn!(
                    used_mb = used / MB,
                    limit_mb = limit / MB,
                    need_mb = need / MB,
                    "consulting sync: アプリのメモリの空きが足りないので、まだ始めません (空いたら始めます)"
                );
            }
            return;
        }
    }
    // 済んだか (書く回だけ。数えるだけの回はこの起動の記録だけで決める)
    if cfg.live {
        if let Some(sa) = GoogleSa::from_env() {
            let api = GoogleSheets::new(sa, cfg.spreadsheet_id.clone());
            if let Ok(v) = api.read(calls::STATE_TABLE).await {
                let (t, _) = writer::to_table(&v);
                // 控えは一時フォルダに書き出して読む (メモリに丸ごと載せない。読み終えたら消える)
                if state::decode_to_files(&t).is_ok_and(|s| done_today(&s.through, now)) {
                    tracing::info!("consulting sync: 今日の分は済んでいます");
                    w.done = Some(today);
                    return;
                }
            }
        }
    }
    let n = w
        .tries
        .as_ref()
        .filter(|t| t.day == today)
        .map_or(0, |t| t.n)
        + 1;
    tracing::info!(
        attempt = n,
        live = cfg.live,
        used_mb = used.map(|u| u / MB),
        "consulting sync: 始めます"
    );
    let result = run_once(cfg, hubspot, zoom).await;
    let ended = std::time::Instant::now();
    let last = match &result {
        Ok(notes) => {
            w.done = Some(today);
            w.done_note = (!notes.is_empty()).then(|| compared_text(notes));
            tracing::info!("consulting sync: 済みました");
            Ended::Other
        }
        Err(NightlyError::Broken(m)) => {
            w.last_msg = Some(m.to_string());
            w.broken = true;
            w.recover_due = Some(ended + RECOVER_EVERY);
            tracing::error!(error = %m, "consulting sync: 書く途中で止まり、戻せませんでした。15 分おきに見直して戻します");
            Ended::Other
        }
        Err(NightlyError::Blocked(b)) => {
            w.last_msg = Some(format!("書いてはいけない理由: {}", b.join(" / ")));
            tracing::error!(attempt = n, error = %b.join(" / "), "consulting sync: 書いてはいけない理由があるので止めました (前の表のまま)");
            let mut b = b.clone();
            b.sort();
            Ended::Blocked(b)
        }
        Err(NightlyError::OverMemory { message, at_start }) => {
            w.last_msg = Some(format!("メモリで止めた: {message}"));
            tracing::error!(attempt = n, error = %message, "consulting sync: メモリで止めました (前の表のまま)");
            Ended::Memory(*at_start)
        }
        Err(e) => {
            w.last_msg = Some(e.to_string());
            tracing::error!(attempt = n, error = %e, "consulting sync: 失敗しました (前の表のまま)");
            Ended::Other
        }
    };
    w.tries = Some(record_end(w.tries.take(), today, ended, last));
    if w.tries.as_ref().is_some_and(|t| t.give_up) {
        tracing::error!("consulting sync: 同じ理由で 2 回止まったので、今夜はもう始めません");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// たまった夜の作り物 (MiniMax は呼ばない)。1 分を 10 ミリ秒に縮め (待ちの誤差で 1 割ほど遅く出る)、1 晩 80 分の組み立てのうち
    /// 取引・通話・台帳 (C1・C2) に 15 分、メールの新しい分と種別の判定に 5 分かかるとみる。
    /// 議事は 1 件 6 分 (並列 8)。たまった議事の `bad_every` 件に 1 件は答えが切れる: `cut_model` が無ければ
    /// M3 の 5 回 (30 分) のあと読めず、あれば M3 1 回 + M4 1 回 (11 分) で読める。通話は 1 本 1 分 (並列 8)。
    /// 読めなかった議事は本番と同じく `tries.rs` で後ろへ回し、3 回の夜で読めなければ読み直さない。
    /// 毎晩、新しい議事 8 件・新しい電話 35 本が増える。読める議事と通話を読み終えた夜で止める
    async fn たまった夜を回す(
        bad_every: usize,
        cut_model: bool,
        nights: usize,
    ) -> Vec<Night> {
        use super::super::call_summary as cs;
        use super::super::mtg::{minutes as mn, tries};
        use serde_json::json;
        use std::collections::HashSet;
        use std::sync::atomic::AtomicUsize;
        const DEN: u32 = 6_000; // 60 秒 → 10 ミリ秒
        let u = Duration::from_millis(10);
        let day = |n: usize| {
            (chrono::NaiveDate::from_ymd_opt(2027, 1, 1).unwrap() + chrono::Days::new(n as u64))
                .to_string()
        };
        let is_bad = move |id: &str| {
            id.strip_prefix("old")
                .is_some_and(|k| k.parse::<usize>().unwrap() % bad_every == 0)
        };
        // たまった議事 500 件・通話 1,700 本
        let mut ledger: Vec<serde_json::Value> = (0..500)
            .map(|i| json!({"uuid": format!("old{i}"), "start_jst": format!("2026-10-{:02} 10:00", 1 + i % 28)}))
            .collect();
        let bad_total = (0..500).filter(|i| i % bad_every == 0).count();
        let mut calls: Vec<cs::Call> = (0..1700)
            .map(|i| cs::Call {
                call_id: format!("oc{i}"),
                ts: format!("2026-11-{:02}T{:02}:00:00+09:00", 1 + i % 28, i % 24),
                duration: json!(120),
                recording_id: format!("or{i}"),
                direction: "outbound".into(),
                deal_ids: Vec::new(),
            })
            .collect();
        let mut mtg_done: HashSet<String> = HashSet::new();
        let mut call_done: HashSet<String> = HashSet::new();
        let mut t = tries::Tries::new();
        let mut out = Vec::new();
        for n in 0..nights {
            let today = day(n);
            let new_mtg: Vec<String> = (0..8).map(|i| format!("n{n}m{i}")).collect();
            let new_calls: Vec<String> = (0..35).map(|i| format!("n{n}c{i}")).collect();
            for u_ in &new_mtg {
                ledger.push(json!({"uuid": u_, "start_jst": format!("{today} 15:00")}));
            }
            for (i, c) in new_calls.iter().enumerate() {
                calls.push(cs::Call {
                    call_id: c.clone(),
                    ts: format!("{today}T{:02}:30:00+09:00", 9 + i % 9),
                    duration: json!(120),
                    recording_id: format!("r{c}"),
                    direction: "outbound".into(),
                    deal_ids: Vec::new(),
                });
            }
            let start = Instant::now();
            let times = AiTimes::scaled(Some(start + u * 80), 1, DEN);
            tokio::time::sleep(u * 15).await;
            let act: Vec<(String, String)> = ledger
                .iter()
                .map(|r| (r["uuid"].as_str().unwrap().to_string(), "d".to_string()))
                .collect();
            let (targets, _) = tries::order(
                mn::select_targets(&ledger, &act, &mtg_done, "2020-01-01", false),
                &today,
                &t,
                3,
                "p",
            );
            let todo: Vec<cs::Call> = calls
                .iter()
                .filter(|c| !call_done.contains(&c.call_id))
                .cloned()
                .collect();
            let todo = cs::select(todo, &HashSet::new(), 395);
            let mcfg = mn::MinutesConfig {
                limit: 1000,
                workers: 8,
                stop_at: times.mtg_stop,
                hard_stop: times.hard,
                capture: false,
            };
            let ccfg = cs::Config {
                limit: 395,
                workers: 8,
                stop_at: times.call_stop,
                hard_stop: times.hard,
            };
            let attempted = AtomicUsize::new(0);
            let mtg_side = async {
                tokio::time::sleep(u * 5).await;
                mn::run_with(
                    targets,
                    &mcfg,
                    &attempted,
                    || async { None },
                    |row| async move {
                        let id = row["uuid"].as_str().unwrap().to_string();
                        let vtt = mn::Vtt {
                            uuid: id.clone(),
                            state: "ok".into(),
                            chars: 1000,
                            speakers: json!({}),
                        };
                        if !is_bad(&id) {
                            tokio::time::sleep(u * 6).await;
                        } else if cut_model {
                            tokio::time::sleep(u * 11).await;
                        } else {
                            tokio::time::sleep(u * 30).await;
                            // 答えは返ったが使えなかった (回数に数える)
                            return mn::One::Failed(id, "LLM応答なし".into(), None, vtt, true);
                        }
                        mn::One::Done(Box::new(json!({"uuid": id})), None, vtt)
                    },
                )
                .await
            };
            let call_side = cs::run_with(
                todo,
                &ccfg,
                || async { None },
                |c: cs::Call| async move {
                    tokio::time::sleep(u).await;
                    let mut m = serde_json::Map::new();
                    m.insert("call_id".into(), json!(c.call_id));
                    (m, None)
                },
            );
            let (mo, co) = tokio::join!(mtg_side, call_side);
            assert!(start.elapsed() < u * 80, "その夜の表を書く時間が残る");
            let ok: HashSet<String> = mo
                .results
                .iter()
                .map(|r| r["uuid"].as_str().unwrap().to_string())
                .collect();
            tries::update(&mut t, &today, "p", &ok, &mo.failures, &mo.counted);
            mtg_done.extend(ok);
            for r in &co.rows {
                call_done.insert(r["call_id"].as_str().unwrap().to_string());
            }
            // 毎晩の新しい分は必ず読む
            assert!(
                new_mtg.iter().all(|x| mtg_done.contains(x)),
                "{n} 晩目の新しい議事"
            );
            assert!(
                new_calls.iter().all(|x| call_done.contains(x)),
                "{n} 晩目の新しい電話"
            );
            let bad_done = mtg_done.iter().filter(|x| is_bad(x)).count();
            let readable_left = ledger.len() - mtg_done.len() - (bad_total - bad_done);
            let night = Night {
                n: n + 1,
                readable_left: if cut_model {
                    ledger.len() - mtg_done.len()
                } else {
                    readable_left
                },
                unreadable_left: if cut_model { 0 } else { bad_total - bad_done },
                gave_up: tries::gave_up(&t, 3, "p").len(),
                call_left: calls.len() - call_done.len(),
            };
            let finished = night.readable_left == 0 && night.call_left == 0;
            out.push(night);
            if finished {
                break;
            }
        }
        out
    }

    /// 作り物の 1 晩のあとの数
    #[derive(Debug)]
    struct Night {
        n: usize,
        /// まだ読んでいない、読める議事
        readable_left: usize,
        /// まだ読めないと決めていない、読めない議事 (読み直すモデルが無いときだけ)
        unreadable_left: usize,
        /// 3 回の夜で読めず、読み直さないとした議事
        gave_up: usize,
        call_left: usize,
    }

    #[tokio::test]
    async fn たまった議事と通話は毎晩の新しい分を先に読み_読めない議事にふさがれず追いつく() {
        // 手元では 18 晩・28 晩・14 晩 (通話はどれも 8 晩)。遅い機械の分の余裕を見る。
        // 読めない議事も 1 回は試す (M3 の 5 回で 30 分) ので、その割合が高いほど読める議事が遅れる
        for (bad_every, cut_model, max_nights, label) in [
            (10, false, 24, "10 件に 1 件読めない (読み直すモデルなし)"),
            (3, false, 36, "3 件に 1 件読めない (読み直すモデルなし)"),
            (10, true, 20, "10 件に 1 件切れ、M4 で読み直す"),
        ] {
            let r = たまった夜を回す(bad_every, cut_model, 40).await;
            let mtg_night = r.iter().find(|x| x.readable_left == 0).map(|x| x.n);
            let call_night = r.iter().find(|x| x.call_left == 0).map(|x| x.n);
            let last = r.last().unwrap();
            eprintln!(
                "{label}: 読める議事が追いつく夜 {mtg_night:?}・通話が追いつく夜 {call_night:?}・そのときの読めない議事 {} 件 (うち読み直さないとした {} 件)",
                last.unreadable_left, last.gave_up
            );
            for x in &r {
                eprintln!(
                    "  {} 晩目のあと: 読める議事の残り {}・読めない議事の残り {} (読み直さない {})・通話の残り {}",
                    x.n, x.readable_left, x.unreadable_left, x.gave_up, x.call_left
                );
            }
            // 読めない議事が先頭をふさがず、読める議事は毎晩減っていく
            assert!(
                r.windows(2)
                    .all(|w| w[1].readable_left < w[0].readable_left || w[1].readable_left == 0),
                "{label}: {r:?}"
            );
            assert!(
                call_night.is_some_and(|n| n <= 10),
                "{label}: {call_night:?}"
            );
            assert!(
                mtg_night.is_some_and(|n| n <= max_nights),
                "{label}: {mtg_night:?}"
            );
        }
    }

    #[tokio::test]
    async fn c4が失敗したら通話の要約を待たずに止める() {
        let started = Instant::now();
        let slow_calls = async {
            tokio::time::sleep(Duration::from_secs(30)).await;
            "通話"
        };
        let failed = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            Err::<(), _>("C4 の失敗")
        };
        assert_eq!(c4_with_calls(failed, slow_calls).await, Err("C4 の失敗"));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        // C4 が済めば通話の要約の終わりを待つ (先に終わっていても、あとから終わっても)
        let calls = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            "通話"
        };
        let ok = async { Ok::<_, &str>("C4") };
        assert_eq!(c4_with_calls(ok, calls).await, Ok(("C4", "通話")));
        let late_c4 = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            Ok::<_, &str>("C4")
        };
        assert_eq!(
            c4_with_calls(late_c4, async { "通話" }).await,
            Ok(("C4", "通話"))
        );
    }

    #[test]
    fn 段の締め切りは順に並び_最後に表を作る時間が残る() {
        // メールの新しい分 → 種別・会社名・取引の選択 → 議事と通話 (並べて動かす) → メールの過去分 の順に新しい件を止め、
        // 途中の件は 8 分前に打ち切る
        let order = [
            MAIL_RESERVE,
            MAIL_HARD_RESERVE,
            AI_RESERVE,
            MTG_RESERVE,
            BACKFILL_RESERVE,
            AI_HARD_RESERVE,
        ];
        assert!(order.windows(2).all(|w| w[0] >= w[1]), "{order:?}");
        let t = AiTimes::new(Some(Instant::now() + BUILD_LIMIT));
        assert_eq!(t.mtg_stop, t.call_stop);
        assert!(
            t.link_stop < t.mtg_stop && t.mtg_stop < t.backfill_stop && t.backfill_stop < t.hard
        );
        let order = [
            MAIL_RESERVE,
            MAIL_HARD_RESERVE,
            AI_RESERVE,
            CALL_RESERVE,
            BACKFILL_RESERVE,
            AI_HARD_RESERVE,
        ];
        assert!(order.windows(2).all(|w| w[0] > w[1]), "{order:?}");
        assert!(AI_HARD_RESERVE >= Duration::from_secs(5 * 60));
        assert!(MAIL_RESERVE < BUILD_LIMIT);
        assert!(KEY_MISSING.contains("止まっています"));
    }

    #[test]
    fn 積み残しと枠の文はpythonと同じ() {
        // 期待値は Python の failure_ledger.backlog_text・minimax_quota の文
        assert_eq!(
            backlog_text(Some(3), None, Some(120)),
            "要約の積み残し: MTGの要約 3件・通話の要約 不明件・メールの種類の読み取り 120通（次の夜に続きから読む）"
        );
        assert_eq!(
            super::super::ai::stopped_text(
                "MiniMax の 1 週間の枠の残りが 37.5% で、下限 40% を切ったため"
            ),
            "MiniMax の 1 週間の枠の残りが 37.5% で、下限 40% を切ったため、MiniMax を使う段 (要約・メールの読み取り・種別判定) を止めました。次の夜以降に続きを読みます"
        );
        if std::env::var("CONSULTING_MINIMAX_MIN_WEEKLY_PCT").is_err()
            && std::env::var("CONSULTING_MINIMAX_MIN_INTERVAL_PCT").is_err()
        {
            assert_eq!(
                super::super::ai::limit_text(),
                "下限 1 週間 40%・5 時間 30%"
            );
        }
    }

    #[test]
    fn 台帳のメールの行数は次の夜の状態に残り大きく減れば次の夜が止まる() {
        use super::super::extras::{self, Extras};
        let mail_rows = |n: usize| Table {
            cols: mail::HISTORY_COLS.iter().map(|c| c.to_string()).collect(),
            rows: (0..n)
                .map(|i| {
                    let mut r = vec![String::new(); mail::HISTORY_COLS.len()];
                    r[0] = "d1".into();
                    r[7] = format!("m{i}");
                    r
                })
                .collect(),
        };
        // 夜の更新が読む台帳のタブ (メール n 行・作った時刻 at)
        let tabs = |n: usize, at: &str| {
            let mut p = Previous::default();
            let kv = |k: &str, v: String| vec![k.to_string(), v];
            p.tables.insert(
                extras::TAB_STATE.into(),
                Table {
                    cols: vec!["key".into(), "value".into()],
                    rows: vec![
                        kv("作った時刻", at.into()),
                        kv("通話の行数", "0".into()),
                        kv("メールの行数", n.to_string()),
                        kv(extras::KEY_EXCLUDED, "0".into()),
                    ],
                },
            );
            p.tables.insert(
                extras::TAB_CALLS.into(),
                Table {
                    cols: calls::COLS.iter().map(|c| c.to_string()).collect(),
                    rows: vec![],
                },
            );
            p.tables.insert(extras::TAB_MAILS.into(), mail_rows(n));
            p.tables.insert(
                extras::TAB_EXCLUDED.into(),
                Table {
                    cols: vec!["種類".into(), "番号".into(), "deal_id".into()],
                    rows: vec![],
                },
            );
            p
        };
        // 1 晩目: 前の夜の値が無い。読んで、次の夜の状態を作る (一覧に無いファイルとして断られない)
        let first = Extras::read(&tabs(20, "2026-12-24T00:40:00+09:00"), None).unwrap();
        let arts = state::Arts::new().unwrap();
        for f in state::REQUIRED {
            arts.put(f, "").unwrap();
        }
        let mut prev_extra = serde_json::Map::new();
        prev_extra.insert("budget_day".into(), serde_json::json!("2026-12-24"));
        let st = next_state("2026-12-25T01:00:00+09:00", prev_extra, &first, None, &arts)
            .expect("次の夜の状態を作れる");
        // 2 晩目: 書いた状態を読み戻し、台帳のメールが 1 割を超えて減っていれば止める
        let back = state::decode_to_files(&st).unwrap();
        assert_eq!(
            back.extra.get("budget_day"),
            Some(&serde_json::json!("2026-12-24"))
        );
        let prev = back.extra.get(extras::STATE_KEY);
        assert!(prev.is_some(), "台帳のメールの行数が残る");
        let err = Extras::read(&tabs(15, "2026-12-25T00:40:00+09:00"), prev).unwrap_err();
        assert!(err.contains("減りました"), "{err}");
        // 1 割以内なら通る。作った時刻が同じ (Mac が動かなかった夜) なら比べない
        assert!(Extras::read(&tabs(18, "2026-12-25T00:40:00+09:00"), prev).is_ok());
        assert!(Extras::read(&tabs(15, "2026-12-24T00:40:00+09:00"), prev).is_ok());
    }

    #[test]
    fn 通話明細の途中にある電話を外しても止まらず次の夜も続く() {
        let row = |call: &str, deal: &str| {
            calls::COLS
                .iter()
                .map(|c| match *c {
                    "call_id" => call.to_string(),
                    "deal_id" => deal.to_string(),
                    _ => format!("{call}-{c}"),
                })
                .collect::<Vec<String>>()
        };
        let cols: Vec<String> = calls::COLS.iter().map(|c| c.to_string()).collect();
        // 今のシート: 外す組 (c3, d1) が途中の 3 行目にある。同じ電話のほかの取引 (c3, d2) は残す
        let sheet = Table {
            cols: cols.clone(),
            rows: vec![
                row("c1", "d1"),
                row("c2", "d1"),
                row("c3", "d1"),
                row("c3", "d2"),
                row("c4", "d1"),
            ],
        };
        let prev = |t: &Table| super::super::Previous {
            tables: [(calls::TABLE.to_string(), t.clone())].into(),
            recorded_rows: [(calls::TABLE.to_string(), t.rows.len())].into(),
            artifacts: None,
        };
        let mut excluded = super::super::extras::Excluded::default();
        excluded.calls.insert(("c3".into(), "d1".into()));
        let ex = super::super::extras::Extras {
            excluded,
            ..Default::default()
        };
        let night = |sheet: &Table, new: Vec<Vec<String>>| {
            let previous = prev(sheet);
            super::super::check_previous(calls::TABLE, &cols, &previous).expect("前回の表");
            let mut t = sheet.clone();
            t.rows.extend(new);
            super::super::write_ready(
                calls::TABLE,
                &t,
                &previous,
                super::super::WriteKind::Appended,
                false,
            )
            .expect("足す表の確かめ");
            let floor: BTreeMap<String, usize> =
                [(calls::TABLE.to_string(), sheet.rows.len())].into();
            let mut tables = vec![(calls::TABLE.to_string(), t)];
            let (_, removed, stop) = apply_extras(&ex, &mut tables, &mut [], &floor);
            (tables.remove(0).1, removed, stop)
        };
        // 1 晩目: 途中の行を外し、新しい電話を後ろに足す。残りの行の並びは変わらない
        let (written, removed, stop) = night(&sheet, vec![row("c5", "d1")]);
        assert!(stop.is_empty(), "{stop:?}");
        assert_eq!(removed.get(calls::TABLE), Some(&1));
        let ids = |t: &Table| {
            t.rows
                .iter()
                .map(|r| format!("{}/{}", r[0], r[10]))
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&written), ["c1/d1", "c2/d1", "c3/d2", "c4/d1", "c5/d1"]);
        // 2 晩目: HubSpot がまだ同じ組を返し (前回の表に無いので新しい行になる)、また外す。止まらない
        let (written2, removed2, stop2) = night(&written, vec![row("c3", "d1"), row("c6", "d1")]);
        assert!(stop2.is_empty(), "{stop2:?}");
        assert_eq!(removed2.get(calls::TABLE), Some(&1));
        assert_eq!(
            ids(&written2),
            ["c1/d1", "c2/d1", "c3/d2", "c4/d1", "c5/d1", "c6/d1"]
        );
        // 今のシートの 1% を超えて一度に外すと、書く直前の下限で止まる (Python の check_floor と同じ)
        let mut big = super::super::extras::Excluded::default();
        big.calls.insert(("c1".into(), "d1".into()));
        let ex_big = super::super::extras::Extras {
            excluded: big,
            ..Default::default()
        };
        let mut tables = vec![(calls::TABLE.to_string(), sheet.clone())];
        let floor: BTreeMap<String, usize> = [(calls::TABLE.to_string(), 5)].into();
        let (_, _, stop3) = apply_extras(&ex_big, &mut tables, &mut [], &floor);
        assert_eq!(stop3.len(), 1);
    }

    fn cfg(pairs: &[(&str, &str)]) -> Result<Option<Config>, String> {
        let m: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Config::from_lookup(|k| m.get(k).cloned())
    }

    #[test]
    fn 設定が無ければ動かさず書き先が共通のシートと同じなら始めない() {
        assert_eq!(cfg(&[]).unwrap(), None);
        assert!(cfg(&[("CONSULTING_SYNC_ENABLED", "1")]).is_err());
        assert!(cfg(&[
            ("CONSULTING_SYNC_ENABLED", "1"),
            ("CONSULTING_SPREADSHEET_ID", "a"),
            ("SPREADSHEET_ID", "a")
        ])
        .is_err());
        assert!(cfg(&[
            ("CONSULTING_SYNC_ENABLED", "1"),
            ("CONSULTING_SPREADSHEET_ID", "a"),
            ("CONSULTING_WRITE_SPREADSHEET_ID", "b")
        ])
        .is_err());
        let c = cfg(&[
            ("CONSULTING_SYNC_ENABLED", "1"),
            ("CONSULTING_SPREADSHEET_ID", "a"),
            ("SPREADSHEET_ID", "b"),
        ])
        .unwrap()
        .unwrap();
        assert!(!c.live, "既定は書かない");
    }

    #[tokio::test(start_paused = true)]
    async fn メモリが上限を超えたら組み立てを待たずに返る() {
        assert_eq!(mem_stop_bytes(None), 1900 * MB);
        assert_eq!(mem_stop_bytes(Some(" 900 ")), 900 * MB);
        assert_eq!(mem_stop_bytes(Some("0")), 1900 * MB);
        let used = std::sync::atomic::AtomicU64::new(100 * MB);
        let measure = || Some((used.load(Ordering::SeqCst), "test"));
        let slow = async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            used.store(2000 * MB, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_secs(3600)).await;
        };
        let got = tokio::select! {
            _ = slow => None,
            r = over_memory(1700 * MB, measure) => Some(r),
        };
        assert_eq!(got, Some((2000 * MB, "test")));
        // 測れない所では返らない (組み立てが先に終わる)
        let got = tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(60)) => "done",
            _ = over_memory(1, || None) => "stopped",
        };
        assert_eq!(got, "done");
    }

    #[test]
    fn 別の機械の夜の更新はアプリと版や書き先が合わなければ止まる() {
        let ok = |in_app: bool, code: &str, sheet: &str| {
            serde_json::json!({"status": "healthy",
                "consulting_sync": {"code": code, "in_app": in_app, "sheet": sheet_tag(sheet)}})
        };
        let v = code_version();
        let s = Some("s");
        assert!(check_app(&ok(false, v, "s"), s).is_ok());
        let e = check_app(&ok(true, v, "s"), s).unwrap_err();
        assert!(e.msg.contains("二重") && !e.sheet);
        let e = check_app(&ok(false, "古い版", "s"), s).unwrap_err();
        assert!(e.msg.contains("版") && !e.sheet);
        // 書き先が違うときは、その書き先に夜の記録も書かない
        let e = check_app(&ok(false, v, "別"), s).unwrap_err();
        assert!(e.msg.contains("シート") && e.sheet);
        assert!(check_app(&serde_json::json!({"status": "healthy"}), s).is_err());
        // 版も違うときも、二重の動きと書き先の違いを先に見分ける
        assert!(check_app(&ok(true, "古い版", "s"), s).unwrap_err().twice);
        assert!(check_app(&ok(false, "古い版", "別"), s).unwrap_err().sheet);
        // 写しへの試し書きは書き先を比べないが、版と二重はいつも見る
        assert!(check_app(&ok(false, v, "別"), None).is_ok());
        assert!(check_app(&ok(true, v, "別"), None).is_err());
        assert!(check_app(&ok(false, "古い版", "別"), None).is_err());
        assert_eq!(sheet_tag(" s "), sheet_tag("s"));
        assert_eq!(sheet_tag("s").len(), 12);
        assert_eq!(v.len(), 12);
    }

    #[test]
    fn 版の要約値はこのフォルダの全部のソースを含む() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/consulting_sync");
        let mut found = Vec::new();
        let mut stack = vec![dir.clone()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "rs" || x == "txt") {
                    found.push(
                        p.strip_prefix(&dir)
                            .unwrap()
                            .to_string_lossy()
                            .replace('\\', "/"),
                    );
                }
            }
        }
        found.sort();
        let listed: Vec<String> = CODE_FILES.iter().map(|(n, _)| n.to_string()).collect();
        assert_eq!(
            listed, found,
            "CODE_FILES に src/consulting_sync/ の .rs と .txt を全部並べる"
        );
    }

    #[test]
    fn 別の機械は火から土の3時15分までに起きた回だけ夜の更新を回す() {
        let t = |s: &str| DateTime::parse_from_rfc3339(s).unwrap();
        // 2026-12-24 は木曜、2026-12-28 は月曜
        assert_eq!(wake_mode(t("2026-12-24T00:55:00+09:00")), Wake::Night);
        assert_eq!(wake_mode(t("2026-12-24T03:14:00+09:00")), Wake::Night);
        assert_eq!(wake_mode(t("2026-12-24T03:15:00+09:00")), Wake::Check);
        assert_eq!(
            wake_mode(t("2026-12-24T13:00:00+09:00")),
            Wake::Check,
            "昼の Trigger Run は確かめだけ"
        );
        assert_eq!(wake_mode(t("2026-12-28T00:55:00+09:00")), Wake::Check);
    }

    #[test]
    fn 夜の周回の終わり方と記録() {
        let t = |s: &str| DateTime::parse_from_rfc3339(s).unwrap();
        let day = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
        let tries = |n: u32, give_up: bool| Tries {
            day,
            n,
            ended: std::time::Instant::now(),
            last: Ended::Other,
            give_up,
        };
        let mut w = Worker::default();
        // 始める前は続ける
        assert_eq!(night_end(&w, t("2026-12-24T01:10:00+09:00")), None);
        // 2:30 までに始められなければ「始めなかった」
        let (code, r, why) = night_end(&w, t("2026-12-24T02:30:00+09:00")).unwrap();
        assert_eq!((code, r), (1, night_log::NOT_STARTED));
        assert!(why.contains("2:30"));
        w.short_logged = Some(std::time::Instant::now());
        assert!(night_end(&w, t("2026-12-24T02:30:00+09:00"))
            .unwrap()
            .2
            .contains("メモリ"));
        // 済んだ
        w.done = Some(day);
        assert_eq!(
            night_end(&w, t("2026-12-24T01:40:00+09:00")),
            Some((0, night_log::DONE, String::new()))
        );
        // 前の夜と比べられなかった所があれば、済んだ記録の理由に出す
        w.done_note = Some(compared_text(&["前の夜の x が無い".to_string()]));
        let (_, r, why) = night_end(&w, t("2026-12-24T01:40:00+09:00")).unwrap();
        assert_eq!(r, night_log::DONE);
        assert_eq!(why, "前の夜と比べていません: 前の夜の x が無い");
        assert_eq!(compared_text(&[]), "比べました");
        // 3 回失敗したら「書かずに止めた」と最後の理由
        let mut w = Worker {
            tries: Some(tries(MAX_ATTEMPTS, false)),
            last_msg: Some("書いてはいけない理由: x".into()),
            ..Worker::default()
        };
        assert_eq!(
            night_end(&w, t("2026-12-24T02:10:00+09:00")),
            Some((1, night_log::STOPPED, "書いてはいけない理由: x".into()))
        );
        // 1 回失敗して 2:30 を過ぎた
        w.tries = Some(tries(1, false));
        assert_eq!(
            night_end(&w, t("2026-12-24T02:31:00+09:00")).unwrap().1,
            night_log::STOPPED
        );
        // 書く途中で止まって戻せないまま 3:15 を過ぎた
        w.broken = true;
        w.recover_due = Some(std::time::Instant::now());
        assert_eq!(
            night_end(&w, t("2026-12-24T02:45:00+09:00")),
            None,
            "戻せるまで待つ"
        );
        assert_eq!(
            night_end(&w, t("2026-12-24T03:15:00+09:00")).unwrap().1,
            night_log::BROKEN
        );
        // 残ったロックを片付けられないまま 3:15 を過ぎた夜も「戻せていない」(表が途中の中身のことがある)
        let w = Worker {
            tries: Some(tries(1, false)),
            recover_due: Some(std::time::Instant::now()),
            ..Worker::default()
        };
        assert_eq!(night_end(&w, t("2026-12-24T02:45:00+09:00")), None);
        let (code, r, why) = night_end(&w, t("2026-12-24T03:15:00+09:00")).unwrap();
        assert_eq!((code, r), (1, night_log::BROKEN));
        assert!(why.contains("ロック"));
    }

    #[test]
    fn 別の機械の回の始めにすること() {
        let t = |s: &str| DateTime::parse_from_rfc3339(s).unwrap();
        let night = t("2026-12-24T00:55:00+09:00");
        let wait = t("2026-12-24T03:30:00+09:00");
        let noon = t("2026-12-24T13:00:00+09:00");
        let version = AppMismatch::new("版が違います");
        let twice = AppMismatch {
            twice: true,
            ..AppMismatch::new("二重")
        };
        let sheet = AppMismatch {
            sheet: true,
            ..AppMismatch::new("シート")
        };
        let go = |mode, m: Option<&AppMismatch>, live, now| cron_start(mode, m, live, now);
        // 合っていれば、書く設定のときだけ戻す。夜の回は合わなかった記録を書かない
        assert_eq!(
            go(Wake::Night, None, true, night),
            CronStart {
                recover: true,
                log_mismatch: false
            }
        );
        assert!(!go(Wake::Night, None, false, night).recover);
        // 3:15〜5:00 は残ったロックを見ない (台帳が読む)
        assert!(!go(Wake::Check, None, true, wait).recover);
        assert!(go(Wake::Check, None, true, noon).recover);
        // 版が違っても、半端な表を残さないよう戻す。夜の回は記録も書く
        assert_eq!(
            go(Wake::Night, Some(&version), true, night),
            CronStart {
                recover: true,
                log_mismatch: true
            }
        );
        assert!(
            !go(Wake::Check, Some(&version), true, noon).log_mismatch,
            "昼の回は記録を書かない"
        );
        // アプリの中で動いていれば触らない
        assert!(!go(Wake::Night, Some(&twice), true, night).recover);
        // 書き先が画面の読むシートと違えば、記録を書いても画面に出ないので書かない
        assert!(!go(Wake::Night, Some(&sheet), true, night).log_mismatch);
    }

    #[test]
    fn 残ったロックを片付けるまでは始めず済んだかも見ない() {
        let t = |s: &str| DateTime::parse_from_rfc3339(s).unwrap();
        let now = t("2026-12-24T01:30:00+09:00");
        let mut w = Worker::default();
        assert!(may_start(&w, now));
        w.recover_due = Some(std::time::Instant::now());
        assert!(!may_start(&w, now));
        w.recover_due = None;
        w.broken = true;
        assert!(!may_start(&w, now));
        w.broken = false;
        w.done = Some(now.date_naive());
        assert!(!may_start(&w, now));
        assert!(!may_start(
            &Worker::default(),
            t("2026-12-24T02:31:00+09:00")
        ));
    }

    #[tokio::test]
    async fn 書く直前にアプリと比べて合わなければ書かない() {
        use axum::{routing::get, Json, Router};
        let serve = |body: serde_json::Value| async move {
            let app = Router::new().route("/health", get(move || async move { Json(body) }));
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", l.local_addr().unwrap());
            tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
            url
        };
        let before = DateTime::parse_from_rfc3339("2026-12-24T01:40:00+09:00")
            .unwrap()
            .with_timezone(&Utc);
        let ok = serve(serde_json::json!({"consulting_sync":
            {"code": code_version(), "in_app": false, "sheet": sheet_tag("s")}}))
        .await;
        let old = serve(serde_json::json!({"consulting_sync":
            {"code": "古い版", "in_app": false, "sheet": sheet_tag("s")}}))
        .await;
        let check = |u: &str| (u.to_string(), Some("s".to_string()));
        assert!(write_window(Some(&check(&ok)), || before).await.is_ok());
        let e = write_window(Some(&check(&old)), || before)
            .await
            .unwrap_err();
        assert!(
            matches!(&e, NightlyError::Stopped(m) if m.contains("書く直前")),
            "{e:?}"
        );
        // アプリの中で回すとき (比べる値が無い) は比べない。3:15 を過ぎたら書かない
        assert!(write_window(None, || before).await.is_ok());
        let late = DateTime::parse_from_rfc3339("2026-12-24T03:16:00+09:00")
            .unwrap()
            .with_timezone(&Utc);
        assert!(write_window(None, || late).await.is_err());
        // 時刻は /health を読み終えてから取る (読む前の時刻で残りを数えない)
        let read = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = read.clone();
        let app = Router::new().route(
            "/health",
            get(move || {
                let flag = flag.clone();
                async move {
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    Json(serde_json::json!({"consulting_sync":
                        {"code": code_version(), "in_app": false, "sheet": sheet_tag("s")}}))
                }
            }),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        let seen = read.clone();
        assert!(write_window(Some(&check(&url)), move || {
            assert!(
                seen.load(std::sync::atomic::Ordering::SeqCst),
                "読む前に時刻を取った"
            );
            before
        })
        .await
        .is_ok());
    }

    #[test]
    fn 時刻と済んだかの判定() {
        let t = |s: &str| DateTime::parse_from_rfc3339(s).unwrap();
        // 2026-12-24 は木曜
        assert!(in_window(t("2026-12-24T02:10:00+09:00")));
        assert!(in_window(t("2026-12-24T02:29:00+09:00")));
        assert!(!in_window(t("2026-12-24T02:30:00+09:00")));
        assert!(no_write_now(t("2026-12-24T03:15:00+09:00")));
        assert!(no_write_now(t("2026-12-24T04:59:00+09:00")));
        assert!(!no_write_now(t("2026-12-24T05:00:00+09:00")));
        assert!(!no_write_now(t("2026-12-24T03:14:00+09:00")));
        assert!(in_window(t("2026-12-24T01:00:00+09:00")));
        assert!(!in_window(t("2026-12-24T00:59:00+09:00")));
        assert!(
            !in_window(t("2026-12-28T02:10:00+09:00")),
            "月曜は動かさない"
        );
        let now = t("2026-12-24T02:30:00+09:00");
        assert!(done_today("2026-12-24T01:05:00+09:00", now));
        assert!(!done_today("2026-12-24T00:55:00+09:00", now));
        assert!(!done_today("2026-12-23T21:30:00+09:00", now));
        // 組み立ては 3:05、書く段は 3:15 まで (3:30〜5:00 は書かない)
        let u = |s: &str| t(s).with_timezone(&Utc);
        assert_eq!(
            until(u("2026-12-24T02:30:00+09:00"), build_end(false)),
            Duration::from_secs(35 * 60)
        );
        // AI の夜は 2:50 で打ち切る。鍵が無い夜・AI を使わない夜は 3:05 のまま。書く段は 3:15 のまま
        assert_eq!(build_end(ai_night(true, true)), (2, 50));
        assert_eq!(build_end(ai_night(true, false)), (3, 5));
        assert_eq!(build_end(ai_night(false, true)), (3, 5));
        assert_eq!(WRITE_END, (3, 15));
        assert_eq!(
            build_limit(u("2026-12-24T02:30:00+09:00"), true),
            Duration::from_secs(20 * 60)
        );
        assert_eq!(
            build_limit(u("2026-12-24T02:30:00+09:00"), false),
            Duration::from_secs(35 * 60)
        );
        assert_eq!(
            build_limit(u("2026-12-24T01:00:00+09:00"), true),
            BUILD_LIMIT
        );
        assert_eq!(
            build_limit(u("2026-12-24T01:45:00+09:00"), true),
            Duration::from_secs(65 * 60)
        );
        // AI の段を止める時刻も締め切りから数えるので一緒に早まる (過去分のメールは 10 分前 = 2:40)
        let now = Instant::now();
        let at_ai = now + until(u("2026-12-24T01:00:00+09:00"), build_end(true));
        let at_plain = now + until(u("2026-12-24T01:00:00+09:00"), build_end(false));
        let (t_ai, t_plain) = (AiTimes::new(Some(at_ai)), AiTimes::new(Some(at_plain)));
        assert_eq!(
            t_plain.backfill_stop.unwrap() - t_ai.backfill_stop.unwrap(),
            Duration::from_secs(15 * 60)
        );
        assert_eq!(at_ai - t_ai.backfill_stop.unwrap(), BACKFILL_RESERVE);
        assert_eq!(
            until(u("2026-12-24T03:20:00+09:00"), WRITE_END),
            Duration::ZERO
        );
    }

    #[test]
    fn やり直しは終わった時刻から数え同じ理由では繰り返さない() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
        let t0 = std::time::Instant::now();
        let min = Duration::from_secs(60);
        let (limit, need) = (1900 * MB, 800 * MB);
        // 空きが足りなければ始めない (回数に数えない)
        assert_eq!(
            gate(None, day, t0, Some(1200 * MB), limit, need),
            Gate::Short {
                used: 1200 * MB,
                limit,
                need
            }
        );
        assert_eq!(gate(None, day, t0, Some(900 * MB), limit, need), Gate::Go);
        assert_eq!(
            gate(None, day, t0, None, limit, need),
            Gate::Go,
            "測れない所では止めない"
        );
        // 読み取りの失敗: 終わってから 15 分
        let tr = record_end(None, day, t0, Ended::Other);
        assert_eq!(
            gate(Some(&tr), day, t0 + 14 * min, Some(500 * MB), limit, need),
            Gate::Wait
        );
        assert_eq!(
            gate(Some(&tr), day, t0 + 15 * min, Some(500 * MB), limit, need),
            Gate::Go
        );
        // 書いてはいけない理由: 45 分あけ、同じ理由で 2 回止まったらその夜はやめる
        let b = |x: &str| Ended::Blocked(vec![x.to_string()]);
        let tr = record_end(None, day, t0, b("a"));
        assert_eq!(
            gate(Some(&tr), day, t0 + 30 * min, Some(500 * MB), limit, need),
            Gate::Wait
        );
        assert_eq!(
            gate(Some(&tr), day, t0 + 45 * min, Some(500 * MB), limit, need),
            Gate::Go
        );
        let again = record_end(Some(tr.clone()), day, t0 + 90 * min, b("a"));
        assert!(again.give_up);
        assert_eq!(
            gate(
                Some(&again),
                day,
                t0 + 300 * min,
                Some(500 * MB),
                limit,
                need
            ),
            Gate::Wait
        );
        assert!(
            !record_end(Some(tr), day, t0 + 90 * min, b("b")).give_up,
            "理由が変われば続ける"
        );
        // メモリ: 始めたときより 200MB 以上減るまで始めない
        let tr = record_end(None, day, t0, Ended::Memory(800 * MB));
        assert!(matches!(
            gate(Some(&tr), day, t0 + 20 * min, Some(700 * MB), limit, need),
            Gate::Short { .. }
        ));
        assert_eq!(
            gate(Some(&tr), day, t0 + 20 * min, Some(600 * MB), limit, need),
            Gate::Go
        );
        // 3 回まで。翌日は数え直す
        let mut tr = None;
        for _ in 0..3 {
            tr = Some(record_end(tr, day, t0, Ended::Other));
        }
        assert_eq!(
            gate(tr.as_ref(), day, t0 + 60 * min, Some(500 * MB), limit, need),
            Gate::Wait
        );
        assert_eq!(
            gate(
                tr.as_ref(),
                day.succ_opt().unwrap(),
                t0,
                Some(500 * MB),
                limit,
                need
            ),
            Gate::Go
        );
    }

    #[test]
    fn メタは前回を引き継ぎ取得時刻は一番古い元データ() {
        let prev = Table {
            cols: vec!["key".into(), "value".into()],
            rows: vec![
                vec!["生成時刻(JST)".into(), "2026-12-22 21:40:00".into()],
                vec!["元データ:取引".into(), "2026-12-22 21:31:00".into()],
                vec![
                    "元データ:メール由来MTG".into(),
                    "2026-12-22 21:35:00".into(),
                ],
                vec!["行数:CS_メール履歴".into(), "10".into()],
                vec!["行数:CS_取引".into(), "5".into()],
            ],
        };
        let written: BTreeMap<String, usize> = [("CS_取引".to_string(), 6)].into();
        let started = DateTime::parse_from_rfc3339("2026-12-24T02:00:00+09:00").unwrap();
        let m = build_meta(
            Some(&prev),
            &written,
            3,
            started,
            "2026-12-22".parse().unwrap(),
            &[],
        );
        let get = |k: &str| m.rows.iter().find(|r| r[0] == k).map(|r| r[1].clone());
        assert_eq!(get("行数:CS_取引").as_deref(), Some("6"));
        assert_eq!(
            get("行数:CS_メール履歴").as_deref(),
            Some("10"),
            "書かない表は前回のまま"
        );
        assert_eq!(
            get("元データ:メール由来MTG").as_deref(),
            Some("2026-12-22 21:35:00")
        );
        assert_eq!(
            get("データ取得時刻(JST)").as_deref(),
            Some("2026-12-22 21:35:00")
        );
        assert_eq!(
            get("データ取得時刻_最新(JST)").as_deref(),
            Some("2026-12-24 02:00:00")
        );
        assert_eq!(get("結び付け待ち件数").as_deref(), Some("3"));

        // AI の夜は 3 枚を書くので、メール由来の MTG と通話の要約の元データの時刻と行数も進む
        let written: BTreeMap<String, usize> = [
            ("CS_取引".to_string(), 6),
            ("CS_メール履歴".to_string(), 11),
        ]
        .into();
        let m = build_meta(
            Some(&prev),
            &written,
            3,
            started,
            "2026-12-22".parse().unwrap(),
            &AI_SOURCES,
        );
        let get = |k: &str| m.rows.iter().find(|r| r[0] == k).map(|r| r[1].clone());
        assert_eq!(get("行数:CS_メール履歴").as_deref(), Some("11"));
        for k in AI_SOURCES {
            assert_eq!(get(k).as_deref(), Some("2026-12-24 02:00:00"), "{k}");
        }
        assert_eq!(
            get("データ取得時刻(JST)").as_deref(),
            Some("2026-12-24 02:00:00"),
            "古い元データが残らない"
        );
    }

    #[test]
    fn 失敗の台帳は晩の数を進めて終わったものを外す() {
        let mut a = std::collections::HashMap::new();
        a.insert(
            "consulting_mtg/extract_failures.json".to_string(),
            r#"{"u1":"llm","u2":"llm"}"#.to_string(),
        );
        a.insert(
            super::FAILURES.to_string(),
            r#"{"extract":{"u1":{"first_night":"2026-12-21","nights":2,"last_night":"2026-12-23","error":"llm"},"u9":{"first_night":"2026-12-22","nights":1,"last_night":"2026-12-23","error":"x"}}}"#.to_string(),
        );
        let (ledger, text) = super::update_failures(&a, "2026-12-24").unwrap();
        let v: serde_json::Value = serde_json::from_str(&ledger).unwrap();
        assert_eq!(v["extract"]["u1"]["nights"], 3);
        assert_eq!(v["extract"]["u2"]["nights"], 1);
        assert!(v["extract"].get("u9").is_none());
        assert_eq!(
            text,
            "失敗の再試行: MTGの要約 未解決2件（うち3晩以上 1件）・今回解決1件"
        );
        // 同じ夜にもう一度流しても進めない
        a.insert(super::FAILURES.to_string(), ledger);
        let (again, _) = super::update_failures(&a, "2026-12-24").unwrap();
        let v: serde_json::Value = serde_json::from_str(&again).unwrap();
        assert_eq!(v["extract"]["u1"]["nights"], 3);
    }

    fn tbl(cols: &[&str], rows: &[&[&str]]) -> Table {
        Table {
            cols: cols.iter().map(|c| c.to_string()).collect(),
            rows: rows
                .iter()
                .map(|r| r.iter().map(|c| c.to_string()).collect())
                .collect(),
        }
    }

    /// AI の夜の 3 枚 (作り物。名前・番号は架空)。メールは (mail_id, deal_id, 種類)、要約は (call_id, deal_id, status, summary)
    fn ai_tables(
        mails: &[(&str, &str, &str)],
        mtgs: usize,
        summaries: &[(&str, &str, &str, &str)],
    ) -> Vec<(String, Table)> {
        let mail_rows: Vec<Vec<&str>> = mails.iter().map(|(m, d, k)| vec![*m, *d, *k]).collect();
        let mtg_rows: Vec<Vec<String>> = (0..mtgs)
            .map(|i| vec![format!("d{i}"), "2026-12-01".into()])
            .collect();
        let sum_rows: Vec<Vec<&str>> = summaries
            .iter()
            .map(|(c, d, st, sm)| vec![*c, *d, *st, *sm])
            .collect();
        let refs = |rows: &[Vec<&str>]| -> Vec<Vec<String>> {
            rows.iter()
                .map(|r| r.iter().map(|c| c.to_string()).collect())
                .collect()
        };
        let mut mtg = tbl(&["deal_id", "日付"], &[]);
        mtg.rows = mtg_rows;
        let mut hist = tbl(&["mail_id", "deal_id", "種類"], &[]);
        hist.rows = refs(&mail_rows);
        let mut sums = tbl(&["call_id", "deal_id", "status", "summary"], &[]);
        sums.rows = refs(&sum_rows);
        vec![
            (mail::TAB_HISTORY.to_string(), hist),
            (writer::AI_NIGHT_TABLES[1].to_string(), mtg),
            (super::super::call_summary::TABLE.to_string(), sums),
        ]
    }

    fn previous_of(tables: &[(String, Table)]) -> Previous {
        let mut p = Previous::default();
        for (n, t) in tables {
            p.recorded_rows.insert(n.clone(), t.rows.len());
            p.tables.insert(n.clone(), t.clone());
        }
        p
    }

    fn no_extras() -> super::super::extras::Extras {
        super::super::extras::Extras {
            calls: Table::default(),
            mails: Table::default(),
            made_at: String::new(),
            excluded: Default::default(),
        }
    }

    const MAILS: [(&str, &str, &str); 10] = [
        ("m0", "d1", "日程"),
        ("m1", "d1", "日程"),
        ("m2", "d2", "MTG実施"),
        ("m3", "d2", mail::NO_KIND),
        ("m4", "d3", "日程"),
        ("m5", "d3", "日程"),
        ("m6", "d4", "日程"),
        ("m7", "d4", "日程"),
        ("m8", "d5", "日程"),
        ("m9", "d5", "日程"),
    ];
    const SUMS: [(&str, &str, &str, &str); 4] = [
        ("c1", "d1", "ok", "求人の相談"),
        ("c2", "d2", "ok", "掲載の確認"),
        ("c3", "d3", "failed", ""),
        // 昔の行は status が空で、要約の文だけが入っている
        ("c5", "d5", "", "前の要約"),
    ];

    /// `place_tables` を流す (書く表は CS_取引 1 枚 + AI の夜の 3 枚)
    fn place(
        ai: bool,
        key: bool,
        made: Vec<(String, Table)>,
        prev: &Previous,
        extras: &super::super::extras::Extras,
        floor: &BTreeMap<String, usize>,
    ) -> (Vec<String>, Placed) {
        let mut tables = vec![("CS_取引".to_string(), tbl(&["deal_id"], &[&["d1"]]))];
        let p = place_tables(ai, key, made, &mut tables, prev, extras, floor);
        (tables.into_iter().map(|(n, _)| n).collect(), p)
    }

    #[test]
    fn ai_の夜だけ3枚を書く表に入れ_使わない夜と鍵なしは書かない() {
        let none = no_extras();
        let floor = BTreeMap::new();
        let prev = previous_of(&ai_tables(&MAILS, 5, &SUMS));
        // AI の夜: 3 枚は書く表の後ろ。CS_メタ の元データの時刻も進める
        let (names, p) = place(
            true,
            true,
            ai_tables(&MAILS, 5, &SUMS),
            &prev,
            &none,
            &floor,
        );
        assert_eq!(
            names,
            [
                "CS_取引",
                "CS_メール履歴",
                "CS_MTG実施日_メール由来",
                "CS_通話要約"
            ]
        );
        assert!(p.held.is_empty());
        assert_eq!(p.refreshed, AI_SOURCES);
        assert!(p.blockers.is_empty(), "{:?}", p.blockers);
        // AI を使わない夜・鍵の無い夜: 3 枚は書かない表。元データの時刻は進めない。前の夜と比べない
        let empty = Previous::default();
        for (ai, key) in [(false, true), (true, false), (false, false)] {
            let (names, p) = place(ai, key, ai_tables(&MAILS, 5, &SUMS), &empty, &none, &floor);
            assert_eq!(names, ["CS_取引"], "{ai} {key}");
            let held: Vec<&str> = p.held.iter().map(|(n, _)| n.as_str()).collect();
            assert_eq!(held, writer::AI_NIGHT_TABLES, "{ai} {key}");
            assert!(p.refreshed.is_empty(), "{ai} {key}");
            assert!(p.blockers.is_empty(), "{ai} {key}: {:?}", p.blockers);
        }
        // AI の夜は前回の表を読めていないと止める (使わない夜は上のとおり止めない)
        let (_, p) = place(
            true,
            true,
            ai_tables(&MAILS, 5, &SUMS),
            &empty,
            &none,
            &floor,
        );
        assert_eq!(p.blockers.len(), 3, "{:?}", p.blockers);
        assert!(p
            .blockers
            .iter()
            .all(|e| e.contains("前回の表を読めていません")));
        // AI の夜は中身も比べる (要約が消える)
        let (_, p) = place(
            true,
            true,
            ai_tables(&MAILS, 5, &SUMS[..3]),
            &prev,
            &none,
            &floor,
        );
        assert!(
            p.blockers
                .iter()
                .any(|e| e.contains("要約が入っていた電話のうち 1 件")),
            "{:?}",
            p.blockers
        );
        // 書く直前の行数の下限も 3 枚にかける
        let floor: BTreeMap<String, usize> =
            [(super::super::call_summary::TABLE.to_string(), 9)].into();
        let (_, p) = place(
            true,
            true,
            ai_tables(&MAILS, 5, &SUMS),
            &prev,
            &none,
            &floor,
        );
        assert!(
            p.blockers.iter().any(|e| e.contains("書く直前の確かめ")),
            "{:?}",
            p.blockers
        );
    }

    #[test]
    fn ai_の夜の3枚は前の夜の読み_要約_行が減れば止める() {
        use super::super::extras::Excluded;
        let none = no_extras();
        let floor = BTreeMap::new();
        let prev = previous_of(&ai_tables(&MAILS, 5, &SUMS));
        let run = |made, prev: &Previous, extras| {
            place(true, true, made, prev, extras, &floor).1.blockers
        };

        // 前と同じか増えるなら止めない (失敗の行が読めた要約に差し替わるのもよい)
        let more = [
            SUMS[0],
            SUMS[1],
            ("c3", "d3", "ok", "読めた"),
            SUMS[3],
            ("c4", "d4", "failed", ""),
        ];
        assert!(run(ai_tables(&MAILS, 6, &more), &prev, &none).is_empty());

        // 作れていない表がある
        let mut lack = ai_tables(&MAILS, 5, &SUMS);
        lack.remove(1);
        let b = run(lack, &prev, &none);
        assert!(b.iter().any(|e| e.contains("作れていません")), "{b:?}");

        // 前回の表を読めていない・途中までしか読めていない
        let mut cut = previous_of(&ai_tables(&MAILS, 5, &SUMS));
        cut.recorded_rows.insert(mail::TAB_HISTORY.to_string(), 99);
        cut.tables.remove(writer::AI_NIGHT_TABLES[1]);
        let b = run(ai_tables(&MAILS, 5, &SUMS), &cut, &none);
        assert!(b.iter().any(|e| e.contains("途中までしか")), "{b:?}");
        assert!(
            b.iter().any(|e| e.contains("前回の表を読めていません")),
            "{b:?}"
        );

        // 種類の付いた行が減る (行の数は同じ)。読み直しで種類が外れた夜
        let mut fewer = MAILS;
        fewer[0].2 = mail::NO_KIND;
        let b = run(ai_tables(&fewer, 5, &SUMS), &prev, &none);
        assert_eq!(b.len(), 1, "{b:?}");
        assert!(
            b[0].contains("種類の付いた行") && b[0].contains("9 → 8"),
            "{b:?}"
        );

        // メール由来の MTG が 2 割を超えて減る
        let b = run(ai_tables(&MAILS, 3, &SUMS), &prev, &none);
        assert!(b.iter().any(|e| e.contains("2 割")), "{b:?}");

        // 要約が失敗に変わる・消える。status が空で要約の文だけ入っていた昔の行も数える
        let worse = [
            ("c1", "d1", "failed", ""),
            SUMS[1],
            SUMS[2],
            ("c5", "d5", "", ""),
            ("c4", "d4", "ok", "新しい"),
        ];
        let b = run(ai_tables(&MAILS, 5, &worse), &prev, &none);
        assert_eq!(b.len(), 1, "{b:?}");
        assert!(b[0].contains("2 件"), "{b:?}");

        // 外した結び付けの電話は数えない
        let mut ex = no_extras();
        ex.excluded = Excluded::default();
        ex.excluded.calls.insert(("c2".into(), "d2".into()));
        let gone = [SUMS[0], SUMS[2], SUMS[3], ("c4", "d4", "ok", "新しい")];
        assert!(run(ai_tables(&MAILS, 5, &gone), &prev, &ex).is_empty());
    }

    #[test]
    fn 種類の付いたメールは台帳を足し外した組を除いたあとで比べる() {
        // 前の夜のシートの表には、台帳が足したメール (m9) と、今夜から外す組 (m0) が入っている
        let prev = previous_of(&ai_tables(&MAILS, 5, &SUMS));
        // 今夜 HubSpot から作った表には台帳のメールが無く、外す組はまだ入っている
        let built: Vec<_> = MAILS.iter().copied().filter(|m| m.0 != "m9").collect();
        let mut ex = no_extras();
        ex.mails = tbl(&["mail_id", "deal_id", "種類"], &[&["m9", "d5", "日程"]]);
        ex.excluded.mails.insert(("m0".into(), "d1".into()));
        let floor = BTreeMap::new();
        // 足して除いたあとで比べれば、種類の付いた行は減っていない (前の夜の m0 も除いて数える)
        let p = place(true, true, ai_tables(&built, 5, &SUMS), &prev, &ex, &floor).1;
        assert!(p.blockers.is_empty(), "{:?}", p.blockers);
        assert_eq!(p.added_mails, 1);
        assert_eq!(p.removed.get(mail::TAB_HISTORY), Some(&1));
        // 台帳が無ければ (m9 が足されない) 減ったとして止める
        let mut ex2 = no_extras();
        ex2.excluded = ex.excluded.clone();
        let p = place(true, true, ai_tables(&built, 5, &SUMS), &prev, &ex2, &floor).1;
        assert!(
            p.blockers
                .iter()
                .any(|e| e.contains("種類の付いた行") && e.contains("8 → 7")),
            "{:?}",
            p.blockers
        );
    }
}
