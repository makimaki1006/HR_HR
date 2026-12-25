//! コンサルKPI の夜の更新の C4 (CS_MTG・CS_MTG結び付け待ち・CS_担当交代)。書かずに作る。
//!
//! Python の夜の更新と同じ順: Zoom の録画の台帳を最新にする (`zoom-fetch`) → メールの段 (C3。
//! 案内メールの会議番号で取引が分かる録画も、ここで最新の台帳から作る) → 録画を取引に結び付ける
//! (`link-mtg`) → 担当交代 (`handover`) → 表を組む (`finalize` の CS_MTG と CS_担当交代の部分)。
//!
//! 読むだけ (Zoom・HubSpot の GET と検索)。AI を使う段 (種別の判定・会社名の読み取り・取引の選択・
//! MTG の内容の読み取り) は C6 に残し、その段の前の夜までの結果 (`CS_日次状態` の中) だけを使う。

pub mod first_goals;
pub mod hiring;
pub mod ledger;
pub mod link;
pub mod link_ai;
pub mod minutes;
pub mod sheet;
pub mod strict;
pub mod tries;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Instant;

use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{json, Map, Value};

use self::link::{s, LDeal, LinkInput, LinkReport, Row};
use self::sheet::Handover;
use super::mail::{self, C3Error, C3Outcome};
use super::{Previous, Table, WriteKind};
use crate::crm::talk_review::zoom::{ZoomClient, ZoomError};
use crate::hubspot::{HubSpotClient, HubSpotError};

pub const TAB_MTG: &str = "CS_MTG";
pub const TAB_WAIT: &str = "CS_MTG結び付け待ち";
pub const TAB_HANDOVER: &str = "CS_担当交代";
const TAB_ZOOM: &str = "CS_MTG実施日_Zoom由来";

const A_LEDGER: &str = "meeting_digest/meetings.jsonl";
const A_EXTRACTED: &str = "consulting_mtg/consulting_extracted_main.jsonl";
const A_ATTEMPTS: &str = "consulting_mtg/nightly_attempts.json";
const A_OWNER: &str = "consulting_owner/owner_history.json";
const A_REVIEWS: &str = "consulting_mtg/link_zero/reviews.json";
const A_SIGNALS: &str = "consulting_mtg/link_zero/link_signals.json";
const A_CHOICES: &str = "consulting_mtg/link_zero/deal_choices.json";
const A_FAILURES: &str = "consulting_dashboard/failures.json";
const A_EXTRACT_FAILURES: &str = "consulting_mtg/extract_failures.json";
/// 手で選んだ取引を読むページの上限 (100 件ずつ)
const MANUAL_PAGES: usize = 200;

#[derive(Debug)]
pub enum C4Error {
    HubSpot(HubSpotError),
    Zoom(ZoomError),
    C3(C3Error),
    Stopped(String),
}

impl std::fmt::Display for C4Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::HubSpot(e) => write!(f, "HubSpot: {e}"),
            Self::Zoom(e) => write!(f, "Zoom: {e:?}"),
            Self::C3(e) => write!(f, "メールの段: {e}"),
            Self::Stopped(e) => write!(f, "{e}"),
        }
    }
}

impl From<HubSpotError> for C4Error {
    fn from(e: HubSpotError) -> Self {
        Self::HubSpot(e)
    }
}
impl From<ZoomError> for C4Error {
    fn from(e: ZoomError) -> Self {
        Self::Zoom(e)
    }
}
impl From<ledger::LedgerError> for C4Error {
    fn from(e: ledger::LedgerError) -> Self {
        match e {
            ledger::LedgerError::Zoom(z) => Self::Zoom(z),
            ledger::LedgerError::Stop(s) => Self::Stopped(s),
        }
    }
}
impl From<C3Error> for C4Error {
    fn from(e: C3Error) -> Self {
        Self::C3(e)
    }
}

/// C4 の結果
#[derive(Debug, Default, serde::Serialize)]
pub struct C4Outcome {
    /// 3 つの表 (出力の JSON には入れない)
    #[serde(skip)]
    pub tables: BTreeMap<String, Table>,
    /// メールの段 (C3) の結果
    #[serde(skip)]
    pub c3: C3Outcome,
    /// 結び付いた録画・待ちの録画 (Python の `nouhin_relink.jsonl`・`waiting.json`)
    #[serde(skip)]
    pub linked: Vec<Map<String, Value>>,
    #[serde(skip)]
    pub waiting: Vec<Map<String, Value>>,
    /// 担当交代 (全部。表に足すのはそのうち前回の続きの日以降のもの)
    #[serde(skip)]
    pub handovers: Vec<Handover>,
    /// 最新にした台帳
    #[serde(skip)]
    pub ledger: Vec<Value>,
    /// 次の夜へ引き継ぐファイル (C3 の分を含む。`CS_日次状態` に入れるパス → 中身)
    #[serde(skip)]
    pub artifacts: crate::consulting_sync::state::OutArts,
    pub since: String,
    pub mtg_since: String,
    pub link: LinkReport,
    pub warnings: Vec<String>,
    pub stats: BTreeMap<String, String>,
    pub hubspot_requests: u32,
    pub zoom_requests: u32,
    pub took_secs: u64,
    /// 書いてよい形か (C3 の分を含む)
    pub ready_to_write: bool,
    /// 書いてはいけない理由 (空なら書いてよい)
    pub write_blockers: Vec<String>,
    /// MTG の内容の読み取りで残した、渡した文と受け取った JSON (試しのときだけ)
    #[serde(skip)]
    pub minutes_capture: Vec<minutes::Capture>,
    /// まだ内容を読んでいない MTG の数 (CS_メタ の「要約の積み残し」。Python の `failure_ledger.backlog`)
    pub mtg_backlog: usize,
    /// 読めなかった議事の回数 (`tries.rs`。MTG の内容を読んだ夜だけ。次の夜の `CS_日次状態` の `mtg_tries` に入れる)
    #[serde(skip)]
    pub mtg_tries: Option<Value>,
}

fn jsonl(s: Option<String>) -> Result<Vec<Value>, C4Error> {
    let mut out = Vec::new();
    for line in s.as_deref().unwrap_or("").lines() {
        let line = line.trim();
        if !line.is_empty() {
            out.push(
                serde_json::from_str(line)
                    .map_err(|_| C4Error::Stopped("状態の行が読めません".into()))?,
            );
        }
    }
    Ok(out)
}

fn json_obj(arts: &super::state::Arts, k: &str) -> Result<Map<String, Value>, C4Error> {
    match arts.get(k) {
        None => Ok(Map::new()),
        Some(t) => match serde_json::from_str::<Value>(&t) {
            Ok(Value::Object(m)) => Ok(m),
            Ok(_) => Ok(Map::new()),
            Err(_) => Err(C4Error::Stopped(format!("{k} が読めません"))),
        },
    }
}

/// シートの「抽出」列を辞書に戻す (Python の `nightly.parse_extracted`)
fn parse_extracted(text: &str) -> Option<Map<String, Value>> {
    let t = text.trim();
    if t.is_empty() {
        return Some(Map::new());
    }
    let parsed: Value = match serde_json::from_str(t) {
        Ok(v) => v,
        Err(_) => {
            if t.len() < 2 || !t.starts_with('"') || !t.ends_with('"') {
                return None;
            }
            serde_json::from_str(&t[1..t.len() - 1].replace("\"\"", "\"")).ok()?
        }
    };
    let parsed = match parsed {
        Value::String(x) => serde_json::from_str(&x).ok()?,
        v => v,
    };
    match parsed {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

/// 担当の変更履歴を前の夜の分に重ねる (Python の `{**previous, **fresh}`。担当者の名簿は今回の分だけ)
fn merge_owner_history(previous: Option<String>, fresh: &Value) -> Result<Value, C4Error> {
    let prev: Value = match previous {
        Some(t) => serde_json::from_str(&t)
            .map_err(|_| C4Error::Stopped("owner_history.json が読めません".into()))?,
        None => json!({}),
    };
    let merge = |k: &str| -> Value {
        let mut m = prev
            .get(k)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (id, v) in fresh
            .get(k)
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            m.insert(id.clone(), v.clone());
        }
        Value::Object(m)
    };
    Ok(json!({
        "owners": fresh.get("owners").cloned().unwrap_or(json!({})),
        "deals": merge("deals"),
        "history": merge("history"),
    }))
}

/// 担当者が手で選んだ取引を持つ取引 (Python の `manual_links.fetch_deals`。読むだけ)
async fn fetch_manual(hs: &mail::Hs<'_>) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    let mut after: Option<String> = None;
    for page in 0.. {
        if page == MANUAL_PAGES {
            return Err(format!("{MANUAL_PAGES} ページで読み終わりませんでした"));
        }
        let mut body = json!({
            "filterGroups": [{"filters": [{"propertyName": "mtg_manual_links", "operator": "HAS_PROPERTY"}]}],
            "properties": ["dealname", "mtg_manual_links"],
            "limit": 100,
            "sorts": [{"propertyName": "hs_object_id", "direction": "ASCENDING"}],
        });
        if let Some(a) = &after {
            body["after"] = json!(a);
        }
        let c = hs.client;
        let j = hs
            .retry(|| c.search("deals", body.clone()))
            .await
            .map_err(|e| e.to_string())?;
        out.extend(
            j.get("results")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
        );
        match j.pointer("/paging/next/after") {
            Some(Value::String(a)) if !a.is_empty() => after = Some(a.clone()),
            Some(Value::Number(n)) => after = Some(n.to_string()),
            _ => break,
        }
    }
    Ok(out)
}

/// C4 の入力
pub struct C4Input<'a> {
    pub deals_table: &'a Table,
    /// C1 が読んだ担当の変更履歴 (`C1Outcome::owner_history`)
    pub owner_history: &'a Value,
    pub previous: &'a Previous,
    /// 前回の続きの日 (C2・C3 と同じ)
    pub since: NaiveDate,
    pub now: DateTime<Utc>,
    pub internal_domains: Vec<String>,
    /// 録画を読む Zoom の部署
    pub depts: Vec<String>,
    /// 会社名の読み取り・取引の選択の結果のうち使う印 (未設定ならその段は使わない)
    pub signals_stamp: String,
    pub choices_stamp: String,
    /// MTG の内容の読み取り (C6)。None なら読まず、前の夜の抽出のまま
    pub minutes: Option<MinutesRun<'a>>,
    /// 結び付けの前の種別の判定・会社名の読み取り・取引の選択 (C6)。None なら前の夜の結果のまま
    pub link_ai: Option<LinkAiRun<'a>>,
    /// メールを新しく読む締め切り (C6)
    pub mail_stops: mail::llm::Stops,
    /// 前の夜の、読めなかった議事の回数 (`CS_日次状態` の `mtg_tries`。無ければ Null)
    pub mtg_tries: Value,
}

/// 結び付けの前に MiniMax で読む段の設定 (Python の `classify-mtg`)
pub struct LinkAiRun<'a> {
    pub mm: &'a crate::consulting_sync::ai::MiniMax,
    pub cfg: link_ai::LinkAiConfig,
}

/// MTG の内容を読む段の設定 (Python の `llm-mtg`)
pub struct MinutesRun<'a> {
    pub mm: &'a crate::consulting_sync::ai::MiniMax,
    pub cfg: minutes::MinutesConfig,
}

/// C4 を作る (書かない)
pub async fn build_c4(
    client: &HubSpotClient,
    zoom: &ZoomClient,
    input: C4Input<'_>,
) -> Result<C4Outcome, C4Error> {
    let started = Instant::now();
    let mut out = C4Outcome {
        since: input.since.to_string(),
        ..Default::default()
    };
    let prev = input.previous;
    let arts = mail::previous_artifacts(prev).map_err(C4Error::Stopped)?;
    let mtg_base = prev
        .tables
        .get(TAB_MTG)
        .ok_or_else(|| C4Error::Stopped(format!("{TAB_MTG} を読めていません")))?;
    let handover_base = prev
        .tables
        .get(TAB_HANDOVER)
        .ok_or_else(|| C4Error::Stopped(format!("{TAB_HANDOVER} を読めていません")))?;
    let jst = chrono::FixedOffset::east_opt(9 * 3600).expect("jst");
    let today = input.now.with_timezone(&jst).date_naive();

    super::mark("c4.owner");
    // 担当の変更履歴 (前の夜の分 + 今回)
    let oh = merge_owner_history(arts.get(A_OWNER), input.owner_history)?;
    let empty = Map::new();
    let owners = oh
        .get("owners")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let oh_deals = oh.get("deals").and_then(Value::as_object).unwrap_or(&empty);
    let consultant_ids: HashSet<String> =
        oh_deals.values().map(|d| s(d, "consultant_now")).collect();
    let mut hosts: HashMap<String, String> = HashMap::new();
    for (id, o) in owners {
        let m = s(o, "email");
        if consultant_ids.contains(id) && !m.is_empty() {
            hosts.insert(m.to_lowercase(), id.clone());
        }
    }

    super::mark("c4.extracted");
    // 内容を読み終えた録画 (前回の表の「抽出」から補う。Python の `seed_meeting_results`)
    let base_rows = sheet::table_maps(mtg_base);
    let mut done: HashSet<String> = HashSet::new();
    // 次の夜へ引き継ぐ `consulting_extracted_main.jsonl` (前の行のまま + 補った行。Python と同じ並び)
    let mut extracted_next: Vec<Value> = jsonl(arts.get(A_EXTRACTED))?;
    for e in &extracted_next {
        done.insert(s(e, "uuid"));
    }
    let mut seeded = 0;
    for r in &base_rows {
        let uid = s(&Value::Object(r.clone()), "録画UUID");
        if uid.is_empty()
            || done.contains(&uid)
            || s(&Value::Object(r.clone()), "_src") != "実データ"
        {
            continue;
        }
        match parse_extracted(&s(&Value::Object(r.clone()), "抽出")) {
            Some(mut m) => {
                m.insert("uuid".into(), json!(uid));
                extracted_next.push(Value::Object(m));
                done.insert(uid);
                seeded += 1;
            }
            // Python はここで止まる。書く回は止め、書かない回は警告にする
            None => {
                let m = "前回の CS_MTG の「抽出」に読めない値があります".to_string();
                if !out.write_blockers.contains(&m) {
                    out.write_blockers.push(m.clone());
                }
                out.warnings.push(m);
            }
        }
    }
    out.stats
        .insert("抽出を前回の表から補った録画".into(), seeded.to_string());
    let have = done.clone();

    super::mark("c4.ledger");
    // Zoom の台帳 (Python の `zoom-fetch`。始める日は Python の `mtg_since`)
    let prev_ledger = jsonl(arts.get(A_LEDGER))?;
    let mut mtg_since = input.since;
    for r in &prev_ledger {
        let start = s(r, "start_jst");
        if done.contains(&s(r, "uuid")) || start.is_empty() {
            continue;
        }
        if ledger::TOPIC_PREFIX.is_match(&s(r, "topic")) || s(r, "vtt_state") == "pending" {
            if let Ok(d) =
                NaiveDate::parse_from_str(&start.chars().take(10).collect::<String>(), "%Y-%m-%d")
            {
                mtg_since = mtg_since.min(d);
            }
        }
    }
    out.mtg_since = mtg_since.to_string();
    let consultant_emails: HashSet<String> = owners
        .iter()
        .filter(|(id, o)| consultant_ids.contains(*id) && !s(o, "email").is_empty())
        .map(|(_, o)| s(o, "email").to_lowercase())
        .collect();
    let held: HashSet<String> = prev
        .tables
        .get(TAB_ZOOM)
        .map(|t| {
            sheet::table_maps(t)
                .into_iter()
                .filter(|r| {
                    ["契約期間内", "満了後", "契約の間"]
                        .contains(&s(&Value::Object(r.clone()), "period").as_str())
                })
                .map(|r| s(&Value::Object(r), "zoom_meeting_id"))
                .filter(|m| !m.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let z = ledger::Z {
        zoom,
        requests: std::sync::atomic::AtomicU32::new(0),
    };
    let mut lo = ledger::refresh(
        &z,
        ledger::LedgerInput {
            ledger: prev_ledger,
            have,
            consultant_emails,
            held,
            attempts: match arts.get(A_ATTEMPTS) {
                // 壊れていたら空にせず止める (Python も json.loads で止まる)
                Some(t) => serde_json::from_str(&t)
                    .map_err(|_| C4Error::Stopped(format!("{A_ATTEMPTS} が読めません")))?,
                None => json!({}),
            },
            depts: &input.depts,
        },
        mtg_since,
        today,
        input.now,
    )
    .await?;
    out.stats
        .insert("Zoom の録画の一覧".into(), lo.listed.to_string());
    out.stats.insert("読む録画".into(), lo.targets.to_string());
    out.stats
        .insert("参加者を読んだ録画".into(), lo.fetched.to_string());
    out.stats.insert("台帳".into(), lo.ledger.len().to_string());
    if lo.similar_depts > 0 {
        out.warnings.push(format!(
            "設定に無い似た名前の部署が {} つあります (その部署の録画は読んでいません)",
            lo.similar_depts
        ));
    }

    super::mark("c4.c3");
    // メールの段 (C3)。最新の台帳を渡す
    let mut c3 = mail::build_c3(
        client,
        zoom,
        input.deals_table,
        prev,
        input.since,
        input.now,
        input.internal_domains.clone(),
        &lo.ledger,
        input.minutes.as_ref().map(|r| r.mm),
        input.mail_stops,
    )
    .await?;

    super::mark("c4.link");
    // 結び付け
    let col = |n: &str| input.deals_table.cols.iter().position(|c| c == n);
    let (ci, cn, cs, ce) = (
        col("deal_id"),
        col("dealname"),
        col("contract_start_date"),
        col("contract_expiration_date"),
    );
    let cell =
        |r: &Vec<String>, i: Option<usize>| i.and_then(|i| r.get(i)).cloned().unwrap_or_default();
    let deals: Vec<LDeal> = input
        .deals_table
        .rows
        .iter()
        .map(|r| {
            let id = cell(r, ci);
            let owner = oh_deals
                .get(&id)
                .map(|d| s(d, "consultant_now"))
                .unwrap_or_default();
            LDeal::new(id, cell(r, cn), cell(r, cs), cell(r, ce), owner)
        })
        .collect();
    let mut reverse: HashMap<&str, BTreeSet<String>> = HashMap::new();
    for (did, mids) in &c3.graph {
        for m in mids {
            reverse.entry(m.as_str()).or_default().insert(did.clone());
        }
    }
    let mut mail_ix: HashMap<String, BTreeSet<String>> = HashMap::new();
    for e in &c3.zoom_evidence {
        for z in e
            .get("zoom_ids")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let mid = link::meeting_id(z.as_str().unwrap_or(""));
            if !mid.is_empty() {
                mail_ix.entry(mid).or_default().extend(
                    reverse
                        .get(s(e, "id").as_str())
                        .into_iter()
                        .flatten()
                        .cloned(),
                );
            }
        }
    }
    let mut old_by: HashMap<String, BTreeMap<String, String>> = HashMap::new();
    for r in &base_rows {
        let m: BTreeMap<String, String> = r
            .iter()
            .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string()))
            .collect();
        let u = m.get("録画UUID").cloned().unwrap_or_default();
        if !u.is_empty() {
            old_by.insert(u, m);
        }
    }
    let hs = mail::Hs {
        client,
        requests: std::cell::Cell::new(0),
    };
    let manual = match fetch_manual(&hs).await {
        Ok(v) => Some(v),
        Err(e) => {
            let m = format!("手で選んだ取引を読めませんでした ({e})");
            out.warnings
                .push(format!("{m}。手の結び付けなしで続けます"));
            // 手の結び付けが外れた表で上書きしない
            out.write_blockers.push(m);
            None
        }
    };
    let mut signals = json_obj(&arts, A_SIGNALS)?;
    let mut choices = json_obj(&arts, A_CHOICES)?;
    let mut reviews = json_obj(&arts, A_REVIEWS)?;
    let failures: Value = match arts.get(A_FAILURES) {
        Some(t) => serde_json::from_str(&t)
            .map_err(|_| C4Error::Stopped(format!("{A_FAILURES} が読めません")))?,
        None => json!({}),
    };
    let mut link_ai_files: Option<Vec<(&str, String)>> = None;
    let mut signals_stamp = input.signals_stamp.clone();
    let mut choices_stamp = input.choices_stamp.clone();
    // 種別の判定・会社名の読み取り・取引の選択 (C6。Python の `classify-mtg`)。結び付けの前に回す
    if let Some(run) = &input.link_ai {
        super::mark("c4.link_ai");
        let baseline: HashSet<String> = base_rows
            .iter()
            .map(|r| s(&Value::Object(r.clone()), "録画UUID"))
            .collect();
        let baseline_linked: HashSet<String> = base_rows
            .iter()
            .filter(|r| minutes::truthy(r.get("deal_id").unwrap_or(&Value::Null)))
            .map(|r| s(&Value::Object(r.clone()), "録画UUID"))
            .collect();
        let choose_ids: HashSet<&str> = deals
            .iter()
            .filter(|d| !d.owner.is_empty())
            .map(|d| d.owner.as_str())
            .collect();
        let choose_hosts: HashMap<String, String> = owners
            .iter()
            .filter(|(id, o)| choose_ids.contains(id.as_str()) && !s(o, "email").is_empty())
            .map(|(id, o)| (s(o, "email").to_lowercase(), id.clone()))
            .collect();
        let failing: HashMap<String, HashSet<String>> = failures
            .as_object()
            .map(|m| {
                m.iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            v.as_object()
                                .map(|o| o.keys().cloned().collect())
                                .unwrap_or_default(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let scope: Vec<String> = match arts.get(link_ai::A_SCOPE) {
            Some(t) => serde_json::from_str::<Vec<String>>(&t)
                .map_err(|_| C4Error::Stopped(format!("{} が読めません", link_ai::A_SCOPE)))?,
            None => Vec::new(),
        };
        let texts = link_ai::Texts::new(&z);
        let consultant_emails: HashSet<String> = hosts.keys().cloned().collect();
        let res = link_ai::run(
            run.mm,
            &texts,
            link_ai::LinkAiInput {
                ledger: &lo.ledger,
                baseline: &baseline,
                baseline_linked: &baseline_linked,
                hosts: &consultant_emails,
                deals: &deals,
                choose_hosts: &choose_hosts,
                reviews: reviews.clone(),
                ai_reviews: json_obj(&arts, link_ai::A_AI_REVIEWS)?,
                scope,
                signals: signals.clone(),
                choices: choices.clone(),
                failing,
            },
            &run.cfg,
        )
        .await;
        match res {
            Ok(o) => {
                for (k, v) in &o.stats {
                    out.stats.insert(k.clone(), v.clone());
                }
                for (what, why) in &o.stopped {
                    out.warnings
                        .push(format!("{what}を途中で止めました ({why})"));
                }
                // ここで読んだ結果は今の基準の印で入る。設定の印が違えば結び付けで使われないので書く回は止める
                for (what, set, now) in [
                    (
                        "会社名の読み取り",
                        &mut signals_stamp,
                        link_ai::signals_stamp(),
                    ),
                    ("取引の選択", &mut choices_stamp, link_ai::choose_stamp()),
                ] {
                    if !set.is_empty() && *set != now {
                        out.write_blockers
                            .push(format!("{what}の印の設定が、移した読み方の印と違います"));
                    }
                    *set = now;
                }
                reviews = o.reviews;
                signals = o.signals;
                choices = o.choices;
                link_ai_files = Some(vec![
                    (A_REVIEWS, Value::Object(reviews.clone()).to_string()),
                    (
                        link_ai::A_AI_REVIEWS,
                        Value::Object(o.ai_reviews).to_string(),
                    ),
                    (link_ai::A_SCOPE, json!(o.scope).to_string()),
                    (link_ai::A_PROGRESS, o.classify_progress.to_string()),
                    (A_SIGNALS, Value::Object(signals.clone()).to_string()),
                    (A_CHOICES, Value::Object(choices.clone()).to_string()),
                ]);
            }
            Err(e) => {
                out.warnings.push(format!(
                    "種別の判定を回しませんでした ({e})。前の夜の結果で結び付けます"
                ));
                out.write_blockers.push(format!("種別の判定: {e}"));
            }
        }
    }
    // 印が前の夜の読みのどれとも合わなければ、Python 側で読み方が変わって印が古い。書く回は止める
    for (what, rows, stamp) in [
        ("会社名の読み取り", &signals, &signals_stamp),
        ("取引の選択", &choices, &choices_stamp),
    ] {
        if !stamp.is_empty()
            && !rows.is_empty()
            && !rows.values().any(|v| s(v, "policy_sha256") == *stamp)
        {
            out.write_blockers.push(format!(
                "{what}の印が前の夜の結果のどれとも合いません (Python 側の印が変わった可能性)"
            ));
        }
    }
    let (linked, waiting, report): (Vec<Row>, Vec<Row>, LinkReport) = link::run(LinkInput {
        ledger: &lo.ledger,
        deals,
        hosts,
        mail: mail_ix,
        old_by,
        reviews,
        signals,
        choices,
        signals_stamp: signals_stamp.clone(),
        choices_stamp: choices_stamp.clone(),
        manual,
        failures,
        today: today.to_string(),
    });
    // 印が無いと AI の読みで付いた結び付けが外れる。書く回は止める
    if signals_stamp.is_empty() {
        out.warnings
            .push("会社名の読み取りの印が未設定なので、その結果は使っていません".into());
        out.write_blockers
            .push("会社名の読み取りの印 (CONSULTING_LINK_SIGNALS_STAMP) がありません".into());
    }
    if choices_stamp.is_empty() {
        out.warnings
            .push("取引の選択の印が未設定なので、その結果は使っていません".into());
        out.write_blockers
            .push("取引の選択の印 (CONSULTING_DEAL_CHOICE_STAMP) がありません".into());
    }

    // MTG の内容の読み取り (C6。Python の `llm-mtg`)。稼働中の本体取引の契約期間中の録画のうち、
    // まだ読んでいないものを古い順に読む。読めた分を抽出に足し、読めなかった分は次の夜に同じ対象として読む
    let mut extract_failures: Option<String> = None;
    if let Some(run) = &input.minutes {
        super::mark("c4.minutes");
        let pdeals = super::calls::pdeals(input.deals_table);
        let act = minutes::active_contract_uuids(&pdeals, linked.iter().map(|r| &r.cells));
        let targets = minutes::select_targets(
            &lo.ledger,
            &act,
            &done,
            &out.mtg_since,
            minutes::newest_first(),
        );
        // その夜の新しい録画を先に読み、たまった録画は残りの時間で読む。前に読めなかった録画は最後に回し、
        // 今の読み方で決めた回数 (別々の夜) 答えが使えなかった録画は読み直さない (`tries.rs`)
        let mut tries = tries::parse(Some(&input.mtg_tries));
        let give_up = tries::give_up_after();
        let plan = minutes::plan_mark(&run.mm.model);
        let (targets, gave_up) =
            tries::order(targets, &input.since.to_string(), &tries, give_up, &plan);
        out.stats
            .insert("MTG の内容を読む対象".into(), targets.len().to_string());
        if gave_up > 0 {
            out.stats.insert(
                "MTG の内容を読めないとして読まなかった録画".into(),
                gave_up.to_string(),
            );
        }
        let mo = minutes::run(&z, run.mm, targets, &run.cfg).await;
        minutes::apply_vtt(&mut lo.ledger, &mo.vtt);
        out.stats.insert(
            "MTG の内容を読んだ録画".into(),
            mo.results.len().to_string(),
        );
        out.stats.insert(
            "MTG の内容を読めなかった録画".into(),
            mo.failures.len().to_string(),
        );
        for (why, n) in &mo.skipped {
            out.stats.insert(
                format!("MTG の内容を読まなかった録画 ({why})"),
                n.to_string(),
            );
        }
        if let Some(why) = &mo.stopped {
            out.stats
                .insert("MTG の内容の読み取りを止めた理由".into(), why.clone());
        }
        // 読めた分を足す (Python は終わった順に追記する)
        let ok: HashSet<String> = mo.results.iter().map(|r| s(r, "uuid")).collect();
        tries::update(
            &mut tries,
            &today.to_string(),
            &plan,
            &ok,
            &mo.failures,
            &mo.counted,
        );
        out.mtg_tries = Some(tries::to_value(&tries));
        extracted_next.extend(mo.results);
        // 読めなかった録画 (読めたものは除く。Python の `extract_failures.json`)
        let fails: Map<String, Value> = mo
            .failures
            .into_iter()
            .filter(|(u, _)| !ok.contains(u))
            .map(|(u, why)| (u, Value::String(why)))
            .collect();
        extract_failures = Some(Value::Object(fails).to_string());
        out.minutes_capture = mo.capture;
    }
    // まだ内容を読んでいない MTG (稼働中の本体取引の契約期間中の録画のうち、抽出に無く、
    // 台帳の文字起こしが読めていて 500 字を超えるもの。期間では区切らない。Python の `failure_ledger.backlog`)
    {
        let pdeals = super::calls::pdeals(input.deals_table);
        let act = minutes::active_contract_uuids(&pdeals, linked.iter().map(|r| &r.cells));
        let read: HashSet<String> = extracted_next.iter().map(|e| s(e, "uuid")).collect();
        let rows: HashMap<String, &Value> = lo.ledger.iter().map(|r| (s(r, "uuid"), r)).collect();
        out.mtg_backlog = act
            .iter()
            .filter(|(u, _)| !read.contains(u))
            .filter(|(u, _)| {
                rows.get(u).is_some_and(|r| {
                    s(r, "vtt_state") == "ok"
                        && r.get("vtt_chars").and_then(Value::as_f64).unwrap_or(0.0) > 500.0
                })
            })
            .count();
    }
    // 録画ごとの抽出 (同じ録画が 2 行あれば後の行。行は写さず指すだけ)
    let extracted: HashMap<String, &Value> = extracted_next
        .iter()
        .map(|e| (s(e, "uuid"), e))
        .filter(|(u, _)| !u.is_empty())
        .collect();

    super::mark("c4.tables");
    // 表
    let (mtg_table, plain) = sheet::build_mtg(mtg_base, &linked, &extracted, &c3.recording_links);
    let wait_table = sheet::build_waiting(&waiting);
    let since_s = input.since.to_string();
    let merged_for_handover =
        sheet::append_events(base_rows, &plain, &["録画UUID"], "開催日", &since_s);
    let ledger_hosts: HashMap<String, String> = lo
        .ledger
        .iter()
        .map(|r| (s(r, "uuid"), s(r, "host_email")))
        .collect();
    let (handovers, ambiguous) = sheet::handovers(&oh, &merged_for_handover, &ledger_hosts);
    out.stats
        .insert("担当交代 (全部)".into(), handovers.len().to_string());
    out.stats.insert(
        "ホストを決められずに外した MTG".into(),
        ambiguous.to_string(),
    );
    let handover_table = sheet::build_handover(handover_base, &handovers, &since_s);
    out.tables.insert(TAB_MTG.into(), mtg_table);
    out.tables.insert(TAB_WAIT.into(), wait_table);
    out.tables.insert(TAB_HANDOVER.into(), handover_table);

    for (n, kind, create) in [
        (TAB_MTG, WriteKind::Appended, false),
        (TAB_HANDOVER, WriteKind::Growing, false),
        (TAB_WAIT, WriteKind::Free, true),
    ] {
        if let Err(e) = super::write_ready(n, &out.tables[n], prev, kind, create) {
            out.write_blockers.push(e);
        }
    }
    out.write_blockers.extend(c3.write_blockers.iter().cloned());
    out.ready_to_write = out.write_blockers.is_empty();
    super::mark("c4.next");
    // 次の夜へ (C3 の分 + 台帳・読もうとした回数・抽出・担当の変更履歴)
    // C3 の中身は複製せずに移す (C3 の結果にはもう要らない)
    out.artifacts = std::mem::take(&mut c3.artifacts);
    out.artifacts.insert(
        A_LEDGER.into(),
        crate::consulting_sync::state::lines(lo.ledger.iter()),
    );
    out.artifacts
        .insert(A_ATTEMPTS.into(), lo.attempts.to_string());
    out.artifacts.insert(
        A_EXTRACTED.into(),
        crate::consulting_sync::state::lines(extracted_next.iter()),
    );
    out.artifacts.insert(A_OWNER.into(), oh.to_string());
    if let Some(f) = extract_failures {
        out.artifacts.insert(A_EXTRACT_FAILURES.into(), f);
    }
    for (k, v) in link_ai_files.unwrap_or_default() {
        out.artifacts.insert(k.into(), v);
    }
    out.linked = linked.into_iter().map(|r| r.cells).collect();
    out.waiting = waiting.into_iter().map(|r| r.cells).collect();
    out.handovers = handovers;
    out.ledger = lo.ledger;
    out.link = report;
    out.hubspot_requests = c3.hubspot_requests + hs.requests.get();
    out.zoom_requests = c3.zoom_requests + z.requests.load(std::sync::atomic::Ordering::Relaxed);
    out.c3 = c3;
    out.took_secs = started.elapsed().as_secs();
    super::mark("c4.end");
    Ok(out)
}
