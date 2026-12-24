//! コンサルKPI の夜の更新を HR_HR の中で定時に回す (C5)。
//!
//! 既定は動かさない。`CONSULTING_SYNC_ENABLED=1` のときだけ周回を始め、`CONSULTING_SYNC_MODE=live` のときだけ書く
//! (それ以外は作って数えるだけ)。書き先は `CONSULTING_SPREADSHEET_ID` の専用のシートだけで、無いとき・
//! `SPREADSHEET_ID` (今の共通のシート) と同じとき・書き先だけ別 (`CONSULTING_WRITE_SPREADSHEET_ID`) のときは始めない。
//!
//! 時刻: 日本時間の火〜土の 2:00〜3:30 に始める (Python の夜の更新は月〜金の 21:30 で、同じ夜を受け持つ)。
//! 営業KPI の同期 (6:30・18:00) とコンサルKPI の台帳 (4:30) に重ならないよう、読み取りと組み立ては 80 分か 4:05 の
//! 早い方で打ち切り、書く段は 4:20 を過ぎたら次の表に進まず戻す。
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
//! 書かない表: `CS_メール履歴`・`CS_MTG実施日_メール由来` (C6 まで。`writer::HELD_UNTIL_C6`)、`CS_通話要約` (C6 が作る)、
//! `CS_月次スナップショット` (台帳から作る。この更新では作らない)。
//!
//! 済んだかは `CS_日次状態` の「どこまで読んだか」(through) で決める。今日の 2:00 より後なら済み
//! (再起動しても流し直さない)。読み取りに失敗した取引を外して続ける Python の仕組みは無い。読み取りの
//! 一時的な失敗は、HubSpot は 1 回の呼び出しで 6 回まで、段 (C1・C2・C4) ごとに 2 回まで (30 秒・90 秒あけて)、
//! 周回で 3 回までやり直し、それでも駄目ならその夜は書かずに前の表のまま残す。

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveTime, TimeZone, Utc, Weekday};

use super::writer::{self, GoogleSheets, Planned, SheetApi, WriteError};
use super::{calls, mail, mtg, state, Previous, Table};
use crate::crm::talk_review::zoom::ZoomClient;
use crate::handlers::portal_test::google::GoogleSa;
use crate::hubspot::{HubSpotClient, HubSpotError};

pub const META: &str = "CS_メタ";
const AT: (u32, u32) = (2, 0);
/// これより後には始めない
const LAST_START: (u32, u32) = (3, 30);
/// 読み取りと組み立てはこの時刻で打ち切る (80 分より早ければ)
const BUILD_END: (u32, u32) = (4, 5);
/// 書く段はこの時刻を過ぎたら次の表に進まない (4:30 の台帳の前に終える)
const WRITE_END: (u32, u32) = (4, 20);
/// やり直しの間隔 (前の回が終わった時刻から)
const RETRY_AFTER: Duration = Duration::from_secs(15 * 60);
/// 書いてはいけない理由で止めた回のあとの間隔
const RETRY_AFTER_BLOCKED: Duration = Duration::from_secs(45 * 60);
const MAX_ATTEMPTS: u32 = 3;
/// MTG の内容の読み取りは、組み立ての締め切りのこの長さ前で新しい件を止める (Python は 40 分)
const AI_RESERVE: Duration = Duration::from_secs(40 * 60);
/// この長さ前には、読んでいる途中の件も待たずに終える
const AI_HARD_RESERVE: Duration = Duration::from_secs(8 * 60);
const BUILD_LIMIT: Duration = Duration::from_secs(80 * 60);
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

/// 今が始めてよい時刻か (曜日・2:00〜3:30)
pub fn in_window(now: DateTime<FixedOffset>) -> bool {
    runs_on(now.date_naive()) && now.time() >= hm(AT) && now.time() < hm(LAST_START)
}

/// `CS_日次状態` の through が今日の 2:00 より後なら済み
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
    /// 作ったが書かない表 (C6 まで止めるメールの 2 表。突き合わせ用)
    pub held: Vec<(String, Table)>,
    pub blockers: Vec<String>,
    pub warnings: Vec<String>,
    pub hubspot_requests: u32,
    pub zoom_requests: u32,
}

const FAILURES: &str = "consulting_dashboard/failures.json";
const READ_RETRY: &str = "consulting_dashboard/read_retry.json";
/// 夜の更新が使わないので読まない表 (読むと 20MB 近くになる)
const NOT_READ: [&str; 2] = ["CS_通話要約", "CS_月次スナップショット"];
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
    // HR_HR が読み直した元データ。メール由来の MTG は C6 まで書かないので前回のまま
    for k in ["元データ:取引", "元データ:通話", "元データ:プロパティ履歴"] {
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
    let reads = writer::read_all(api, |n| !NOT_READ.contains(&n))
        .await
        .map_err(|e| match e {
            WriteError::Google { .. } => {
                NightlyError::Transient(format!("前回の表を読めません: {e}"))
            }
            other => NightlyError::Stopped(format!("前回の表を読めません: {other}")),
        })?;
    super::mark("read.tables");
    let mut previous = Previous::default();
    let mut digests: BTreeMap<String, (String, Vec<bool>)> = BTreeMap::new();
    for (name, r) in reads {
        digests.insert(name.clone(), (r.digest, r.numeric));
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
    drop(mem);
    super::mark("c2.end");
    // MTG の内容の読み取り (C6)。Python と同じく、組み立ての締め切りの 40 分前で新しい件を止め
    // (読んでいる途中の件の分)、8 分前には途中の件も待たずに終える
    let mm = if cfg.ai {
        let m = super::ai::MiniMax::from_env(0);
        if m.is_none() {
            tracing::warn!("consulting sync: MINIMAX_API_KEY が無いので、MTG の内容は読みません");
        }
        m
    } else {
        None
    };
    let minutes_cfg = mtg::minutes::MinutesConfig {
        limit: cfg.mtg_limit,
        workers: cfg.mtg_workers,
        stop_at: deadline.map(|d| d - AI_RESERVE),
        hard_stop: deadline.map(|d| d - AI_HARD_RESERVE),
        capture: false,
    };
    let mem = crate::mem_watch::task("consulting_sync.c4");
    tracing::info!("consulting sync: C3・C4 (メール・MTG) を始めます");
    let mut c4 = stage("C4", || {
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
            },
        )
    })
    .await?;
    drop(mem);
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
    let held: Vec<(String, Table)> = writer::HELD_UNTIL_C6
        .iter()
        .filter_map(|n| c4.c3.tables.remove(*n).map(|t| (n.to_string(), t)))
        .collect();
    let new_files = std::mem::take(&mut c4.artifacts);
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
    arts.put(READ_RETRY, &rr).map_err(NightlyError::Stopped)?;
    let (ledger, failures_text) =
        update_failures(&*arts, &today.to_string()).map_err(NightlyError::Stopped)?;
    arts.put(FAILURES, &ledger).map_err(NightlyError::Stopped)?;
    super::mark("assemble.encode");
    let st = state::encode_files(&now_jst.to_rfc3339(), &prev_extra, &arts)
        .map_err(NightlyError::Stopped)?;
    drop(arts);
    super::mark("assemble.encoded");
    let written: BTreeMap<String, usize> = tables
        .iter()
        .map(|(n, t)| (n.clone(), t.rows.len()))
        .collect();
    // Python の `build_meta` は CS_日次状態 を作る前に数えるので、その行数は書かない
    let mut meta = build_meta(prev_meta.as_ref(), &written, waiting, now_jst, since);
    meta_set(&mut meta, "失敗の再試行", failures_text);
    tables.push((META.to_string(), meta));
    tables.push((calls::STATE_TABLE.to_string(), st));

    let plan = tables
        .into_iter()
        .map(|(name, table)| {
            let (baseline, numeric) = match digests.get(&name) {
                Some((d, n)) => (Some(d.clone()), n.clone()),
                None => (None, Vec::new()),
            };
            Planned {
                name,
                table,
                numeric,
                baseline,
            }
        })
        .collect();
    Ok(Built {
        plan,
        held,
        blockers,
        warnings,
        hubspot_requests,
        zoom_requests,
    })
}

/// 1 回流す。書いたら画面が覚えた表を捨てる
pub async fn run_once(
    cfg: &Config,
    hubspot: &HubSpotClient,
    zoom: &ZoomClient,
) -> Result<(), NightlyError> {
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
    let build_limit = BUILD_LIMIT.min(until(started, BUILD_END));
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
        return Ok(());
    }
    let deadline = std::time::Instant::now() + until(Utc::now(), WRITE_END);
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
            Ok(())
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
    let Some(token) = std::env::var("HUBSPOT_ACCESS_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    else {
        tracing::warn!("consulting sync: HUBSPOT_ACCESS_TOKEN が未設定のため起動しません");
        return;
    };
    let Some(zoom) = ZoomClient::from_env() else {
        tracing::warn!("consulting sync: Zoom の鍵が未設定のため起動しません");
        return;
    };
    let hubspot = match crate::sales_kpi_sync::fetch::hubspot_client(token) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(error = %e, "consulting sync: HubSpot のクライアントを作れません");
            return;
        }
    };
    tracing::info!(
        live = cfg.live,
        temp_fs = super::temp_dir_fstype().as_deref().unwrap_or("-"),
        "consulting sync: 定時の更新を始めます (火〜土 2:00〜3:30)"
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

/// 残ったロックを見て、途中で止まった回なら戻す
async fn recover_lock(cfg: &Config, w: &mut Worker) {
    let Some(sa) = GoogleSa::from_env() else {
        w.recover_due = None;
        return;
    };
    let api = GoogleSheets::new(sa, cfg.spreadsheet_id.clone());
    match writer::recover(&api, Utc::now()).await {
        Ok(writer::Recovery::NoLock) => {
            w.recover_due = None;
            w.broken = false;
        }
        Ok(r @ (writer::Recovery::RolledBack | writer::Recovery::Cleaned)) => {
            tracing::warn!(result = ?r, "consulting sync: 途中で止まった回の残りを片付けました");
            crate::handlers::cs_dashboard::forget_cached_sheets().await;
            w.recover_due = None;
            w.broken = false;
        }
        Ok(r @ (writer::Recovery::Busy | writer::Recovery::Foreign)) => {
            tracing::warn!(result = ?r, "consulting sync: ロックが残っています。15 分後に見直します");
            w.recover_due = Some(std::time::Instant::now() + RECOVER_EVERY);
        }
        Err(e) => {
            tracing::error!(error = %e, "consulting sync: 残ったロックを片付けられません。15 分後に見直します");
            w.recover_due = Some(std::time::Instant::now() + RECOVER_EVERY);
        }
    }
}

async fn tick(cfg: &Config, hubspot: &HubSpotClient, zoom: &ZoomClient, w: &mut Worker) {
    let Some(_guard) = Guard::take() else { return };
    if w.recover_due
        .is_some_and(|t| t <= std::time::Instant::now())
    {
        recover_lock(cfg, w).await;
    }
    let now = Utc::now().with_timezone(&jst());
    let today = now.date_naive();
    if w.broken || w.done == Some(today) || !in_window(now) {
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
        Ok(()) => {
            w.done = Some(today);
            tracing::info!("consulting sync: 済みました");
            Ended::Other
        }
        Err(NightlyError::Broken(m)) => {
            w.broken = true;
            w.recover_due = Some(ended + RECOVER_EVERY);
            tracing::error!(error = %m, "consulting sync: 書く途中で止まり、戻せませんでした。15 分おきに見直して戻します");
            Ended::Other
        }
        Err(NightlyError::Blocked(b)) => {
            tracing::error!(attempt = n, error = %b.join(" / "), "consulting sync: 書いてはいけない理由があるので止めました (前の表のまま)");
            let mut b = b.clone();
            b.sort();
            Ended::Blocked(b)
        }
        Err(NightlyError::OverMemory { message, at_start }) => {
            tracing::error!(attempt = n, error = %message, "consulting sync: メモリで止めました (前の表のまま)");
            Ended::Memory(*at_start)
        }
        Err(e) => {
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
    fn 時刻と済んだかの判定() {
        let t = |s: &str| DateTime::parse_from_rfc3339(s).unwrap();
        // 2026-12-24 は木曜
        assert!(in_window(t("2026-12-24T02:10:00+09:00")));
        assert!(in_window(t("2026-12-24T03:29:00+09:00")));
        assert!(!in_window(t("2026-12-24T03:30:00+09:00")));
        assert!(!in_window(t("2026-12-24T01:59:00+09:00")));
        assert!(
            !in_window(t("2026-12-28T02:10:00+09:00")),
            "月曜は動かさない"
        );
        let now = t("2026-12-24T02:30:00+09:00");
        assert!(done_today("2026-12-24T02:05:00+09:00", now));
        assert!(!done_today("2026-12-23T21:30:00+09:00", now));
        // 組み立ては 4:05、書く段は 4:20 まで (4:30 の台帳の前)
        let u = |s: &str| t(s).with_timezone(&Utc);
        assert_eq!(
            until(u("2026-12-24T03:30:00+09:00"), BUILD_END),
            Duration::from_secs(35 * 60)
        );
        assert_eq!(
            until(u("2026-12-24T04:25:00+09:00"), WRITE_END),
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
}
