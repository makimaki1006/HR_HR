//! 番号の候補 (A04)。電話番号が無くて架電できない取引の会社に、番号の候補を出どころつきで出す。
//!
//! 1. **HubSpot の中**: 同じ会社に付くほかの取引・コンタクト・同じ法人番号の会社にある番号
//! 2. 無い会社は、**HubSpot に登録されている会社のサイト** ([`site`])。1 社 3 ページまで、間を空けて 1 社ずつ
//! 3. それでも無い会社と、サイトの登録が無い会社は「人が調べる」に残す
//!
//! - 使わないもの: `SalesNow_` で始まる項目 (もう更新していないため)、求人媒体から取った番号の項目、検索・名簿・求人媒体のサイト
//! - 始まり: 管理者が「リストの受け取り」の画面で押したときだけ。起動時・定期には動かない。
//!   スイッチ `FLOW_PHONE_CANDIDATES` が `button` のときだけ押せる
//! - 対象 (仮): 「未済」(BPO とアポ前) の取引のうち、この [`DAYS`] 日に作られ、取引にも、付いている担当者にも、会社にも電話番号が無いもの。
//!   担当者は架電一覧と同じ見方 ([`deals_with_contact_phone`])。読み切れなかった会社は対象に残さず、数だけ出す (D319)
//! - 1 回に読むサイトは [`MAX_SITES`] 社、1 日 [`MAX_PER_DAY`] 社まで (仮)。残りは「続きのサイトを読む」で進める
//! - 携帯の番号・FAX は出さない
//! - 架電禁止 (仮の決め): 架電禁止・ブロックの印がある取引は対象にせず、印のある取引に付いた番号は候補から外す。
//!   外した件数を出す。同じ会社の別の取引に印がある・契約中のときは外さず、架電一覧と同じ言葉の注意を添える
//! - CSV を作る直前に、会社の番号がまだ空かを [`api_check`] で読み直す
//! - 番号は区切りを入れて出す ([`hyphen`])
//!
//! **HubSpot には書かない**。どの番号を使うかは人が選び、選んだ分だけを画面が CSV にする。
//! 結果はプロセス内に 2 時間だけ持つ (単一インスタンス前提)。会社名・番号はログに出さない。

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ts_rs::TS;
use unicode_normalization::UnicodeNormalization;

use super::drafts::meeting_prep::{
    self, blocked_host, name_on_page, primary_company, site_url_from, strip_www, Fetcher, Page,
};
use super::drafts::settings;
use super::drafts::switch::{FlowSwitch, FlowSwitchMode, Switch};
use super::list_intake::{
    first_number, fold_variants, is_separator, normalize_company_name, site_name,
    ListIntakeErrorResponse,
};
use super::rules::NoCallStage;
use super::worker::FlowState;
use crate::audit::AuditDb;
use crate::crm::call_queue::{
    deal_mark, deals_with_contact_phone, notices_of_companies, stopped, MARK_PROPS,
};
use crate::crm::talk_review::store::blocking;
use crate::hubspot::deep_link::{hubspot_portal_id, record_url};
use crate::hubspot::{HubSpotClient, HubSpotError, HubSpotRecord, RecordType};
use crate::AppState;

mod hyphen;
mod site;

static SWITCH: Switch = Switch::button("FLOW_PHONE_CANDIDATES");

/// 対象のステージ (「未済」)。アポ前と bpo_リクロジ
const STAGES: [&str; 2] = ["appointmentscheduled", "1095387442"];
/// 何日前までに作られた取引を見るか (仮)。それより古い取引は見ない
const DAYS: i64 = 365;
/// 見る取引の数の上限
const MAX_DEALS: usize = 10_000;
/// 1 回にサイトを読む会社の数 (仮)
const MAX_SITES: usize = 30;
/// 1 日 (JST) にサイトを読む会社の数 (仮)
const MAX_PER_DAY: usize = 150;
/// 1 社に出す候補の数
const MAX_CANDIDATES: usize = 5;
/// 1 回の仕事の時間の上限
const DEADLINE: Duration = Duration::from_secs(40 * 60);
/// 結果を持つ時間
const KEEP: Duration = Duration::from_secs(2 * 60 * 60);

/// 取引の番号の欄 (人・申込書・取り込みで入るもの)
const DEAL_PHONES: [(&str, &str); 4] = [
    ("dennwa", "電話"),
    ("telephone_number", "事業所電話番号"),
    ("bpo_29", "担当者接続電話番号"),
    ("tel_top", "事業所代表電話番号"),
];
const HOUJIN: &str = "houjinnbanngou";
/// 会社の番号の欄
const COMPANY_PHONES: [&str; 2] = ["phone", "daihyoudenwabangou"];

// ---------------------------------------------------------------------------
// 応答の形
// ---------------------------------------------------------------------------

/// 候補の出どころ。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum PhoneSource {
    /// 同じ会社に付くほかの取引
    Deal,
    /// 同じ会社に付くコンタクト
    Contact,
    /// 同じ法人番号の会社
    SameHoujin,
    /// 会社のサイト
    Site,
}

/// 会社名か所在地が合うか。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum PhoneMatch {
    Yes,
    /// 一部だけ合う (拠点の名前が無い・市区町村まで)
    Partly,
    No,
    /// 比べるものが無い
    Unknown,
}

/// 番号の候補 1 つ。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
pub struct PhoneCandidate {
    pub phone: String,
    pub source: PhoneSource,
    /// どこにあったか (取引の名前と欄・ページの行)
    pub from: String,
    /// HubSpot の記録か、読んだページ
    pub url: String,
    pub name: PhoneMatch,
    pub address: PhoneMatch,
    /// 取引の拠点と同じか (`Partly` は本社の番号、`No` は別の拠点の番号、`Unknown` は分からない)
    pub branch: PhoneMatch,
    /// この番号に添える注意 (出どころの取引が契約中など)
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum PhoneRowState {
    /// 候補がある
    Found,
    /// まだサイトを読んでいない
    Waiting,
    /// サイトを読んだか、読めなくて、見つからない (人が調べる)
    NotFound,
    /// サイトの登録が無い (人が調べる)
    ByHand,
}

/// 会社 1 社の結果。
#[derive(Debug, Clone, Serialize, TS)]
pub struct PhoneRow {
    pub company_id: String,
    pub company_name: String,
    pub company_url: String,
    /// 所在地 (HubSpot)
    pub address: String,
    pub deal_name: String,
    pub deal_url: String,
    pub state: PhoneRowState,
    /// 気をつけること・見つからなかった理由
    pub note: String,
    /// 同じ会社の取引の注意 (架電一覧の行と同じ文)
    pub notices: Vec<String>,
    pub candidates: Vec<PhoneCandidate>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum PhoneCandidatesStatus {
    None,
    Reading,
    Ready,
    Failed,
}

/// `GET /api/admin/flow/phone-candidates` と、始めたときの応答。
#[derive(Debug, Clone, Serialize, TS)]
pub struct PhoneCandidatesResponse {
    /// `button` のときだけ押せる
    pub switch: FlowSwitch,
    pub status: PhoneCandidatesStatus,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    /// 何日前までに作られた取引を見るか
    pub days: u32,
    /// 見た取引 (「未済」で、取引に番号が無いもの)
    pub deals: u32,
    /// 架電禁止・ブロックの印があり、外した取引
    pub stopped_deals: u32,
    /// 架電禁止・ブロックの印がある取引に付いていて、外した番号
    pub blocked_phones: u32,
    /// 同じ番号の取引が多すぎて、架電禁止の印が無いかを確かめきれず、外した番号
    pub unsure_phones: u32,
    /// 担当者に番号があるかを読み切れず、行に出していない会社
    pub unchecked_companies: u32,
    /// この回にサイトを読み終えた会社 / 読む会社
    pub sites_done: u32,
    pub sites_total: u32,
    pub message: Option<String>,
    pub rows: Vec<PhoneRow>,
}

/// `POST /api/admin/flow/phone-candidates/check` の応答。CSV に入れてよい会社。
#[derive(Debug, Clone, Serialize, TS)]
pub struct PhoneCheckResponse {
    /// 番号がまだ空の会社
    pub empty: Vec<String>,
    /// 後から番号が入っていた会社
    pub filled: u32,
    /// 読めなかった会社 (消された・別の会社にまとめられたなど)
    pub missing: u32,
}

// ---------------------------------------------------------------------------
// 会社名と所在地を比べる (純粋)
// ---------------------------------------------------------------------------

/// 比べるための形 (全角半角・異体字・空白・区切りをそろえる)
fn squash(s: &str) -> String {
    fold_variants(&s.nfkc().collect::<String>().to_lowercase())
        .chars()
        .filter(|c| !is_separator(*c))
        .collect()
}

/// 所在地の (市区町村, 町名まで)。市区町村が読めなければ `None`
fn area(address: &str) -> Option<(String, String)> {
    static CITIES: LazyLock<Vec<String>> = LazyLock::new(|| {
        let mut v: Vec<String> = crate::geo::city_code::all_city_names()
            .map(squash)
            .filter(|c| c.chars().count() >= 2)
            .collect();
        v.sort_by_key(|c| std::cmp::Reverse(c.chars().count()));
        v.dedup();
        v
    });
    let a = squash(address);
    let city = CITIES.iter().find(|c| a.contains(c.as_str()))?;
    let rest = &a[a.find(city.as_str())? + city.len()..];
    let town: String = rest
        .chars()
        .take_while(|c| !c.is_ascii_digit() && !"一二三四五六七八九十".contains(*c))
        .take(12)
        .collect();
    Some((city.clone(), format!("{city}{town}")))
}

/// 会社名が、相手の文 (ページ・取引の名前) にあるか
fn match_name(company: &str, texts: &[&str]) -> PhoneMatch {
    let base = normalize_company_name(company);
    if base.chars().count() < 2 || texts.iter().all(|t| t.trim().is_empty()) {
        return PhoneMatch::Unknown;
    }
    if texts.iter().any(|t| name_on_page(company, t)) {
        return PhoneMatch::Yes;
    }
    let base = squash(&base);
    if texts.iter().any(|t| squash(t).contains(&base)) {
        PhoneMatch::Partly
    } else {
        PhoneMatch::No
    }
}

/// 所在地が、相手の文にあるか。町名まで合えば `Yes`、市区町村までなら `Partly`
fn match_address(area: Option<&(String, String)>, texts: &[&str]) -> PhoneMatch {
    let Some((city, town)) = area.filter(|_| texts.iter().any(|t| !t.trim().is_empty())) else {
        return PhoneMatch::Unknown;
    };
    let texts: Vec<String> = texts.iter().map(|t| squash(t)).collect();
    if town != city && texts.iter().any(|t| t.contains(town)) {
        PhoneMatch::Yes
    } else if texts.iter().any(|t| t.contains(city)) {
        PhoneMatch::Partly
    } else {
        PhoneMatch::No
    }
}

/// 名前に付いた拠点 (「会社名＿大分営業所」の「大分営業所」)。本社は `None`
fn branch_of(name: &str) -> Option<String> {
    site_name(name).filter(|s| !s.contains("本社"))
}

/// 取引の拠点 (「会社名＿大分営業所」) と、番号のあった記録の拠点が同じか
fn match_branch(deal: &str, other: &str) -> PhoneMatch {
    // 「本社 人事課」なども本社とみなす
    let head = |name: &str| name.contains("本社") || name.contains("本店");
    match (branch_of(deal), branch_of(other)) {
        // どちらにも拠点の名前が無ければ、同じ拠点とは言えない
        (None, None) if !head(deal) && !head(other) => PhoneMatch::Unknown,
        (a, b) if a == b => PhoneMatch::Yes,
        (Some(_), None) => PhoneMatch::Partly,
        _ => PhoneMatch::No,
    }
}

/// HubSpot の欄の番号を、候補にしてよい形にする。携帯・桁の足りない番号は `None`
fn usable(raw: &str) -> Option<String> {
    let digits = first_number(raw);
    site::kind_of(&digits)?;
    Some(hyphen::with_hyphens(&digits, raw))
}

fn digits(phone: &str) -> String {
    phone.chars().filter(char::is_ascii_digit).collect()
}

/// 同じ番号は 1 つにまとめ、会社名・所在地・拠点が合うものを先にする (同じなら出どころの順)
fn arrange(list: Vec<PhoneCandidate>) -> Vec<PhoneCandidate> {
    let point = |m: PhoneMatch| match m {
        PhoneMatch::Yes => 2,
        PhoneMatch::Partly | PhoneMatch::Unknown => 1,
        PhoneMatch::No => 0,
    };
    let mut list = list;
    list.sort_by_key(|c| std::cmp::Reverse(point(c.name) + point(c.address) + point(c.branch)));
    let mut seen = HashSet::new();
    list.retain(|c| seen.insert(digits(&c.phone)));
    list.truncate(MAX_CANDIDATES);
    list
}

// ---------------------------------------------------------------------------
// HubSpot を読む (読むだけ)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Target {
    company_id: String,
    name: String,
    address: String,
    houjin: String,
    deal_id: String,
    deal_name: String,
    /// 取引に付く会社 (全部)。同じ会社の注意を見るため
    companies: Vec<String>,
    urls: Vec<reqwest::Url>,
}

/// 対象のステージの取引
#[derive(Debug, Clone)]
struct Deal {
    id: String,
    name: String,
    /// 架電禁止・ブロックの印がある
    stopped: bool,
}

fn text(r: &HubSpotRecord, key: &str) -> String {
    r.properties
        .get(key)
        .and_then(Option::as_deref)
        .map(str::trim)
        .unwrap_or("")
        .to_string()
}

/// 会社の所在地。「本社住所」か、標準の住所の欄のうち、市区町村が読めるもの
fn company_address(c: &HubSpotRecord) -> String {
    let parts = ["state", "city", "address"].map(|k| text(c, k));
    // 「住所」の欄に都道府県から全部入っていることが多い
    let own = if area(&parts[2]).is_some() {
        parts[2].clone()
    } else {
        parts.concat()
    };
    [own, text(c, "rikulogi_honnsyajuusyo")]
        .into_iter()
        .find(|a| area(a).is_some())
        .unwrap_or_default()
}

/// 会社のサイト。「ウェブサイト」→ ドメインの順。求人媒体などの読まないサイトは外す
fn site_urls(company: &HubSpotRecord, blocked: &[String]) -> Vec<reqwest::Url> {
    let mut out: Vec<reqwest::Url> = Vec::new();
    for key in ["website", "domain"] {
        if let Some(u) = site_url_from(&text(company, key)) {
            if !blocked_host(u.host_str().unwrap_or_default(), blocked) && !out.contains(&u) {
                out.push(u);
            }
        }
    }
    out
}

/// 番号の無い、対象のステージの取引。新しい順
async fn deals_without_phone(hs: &HubSpotClient, since_ms: i64) -> Result<Vec<Deal>, HubSpotError> {
    let mut props = vec!["dealname"];
    props.extend(MARK_PROPS.iter().filter(|p| **p != "dealname"));
    let mut out: Vec<Deal> = Vec::new();
    let mut last = "0".to_string();
    loop {
        let page = hs
            .search(
                "deals",
                json!({
                    "filterGroups": [{ "filters": [
                        { "propertyName": "dealstage", "operator": "IN", "values": STAGES },
                        { "propertyName": "dennwa", "operator": "NOT_HAS_PROPERTY" },
                        { "propertyName": "bpo_29", "operator": "NOT_HAS_PROPERTY" },
                        { "propertyName": "createdate", "operator": "GTE", "value": since_ms.to_string() },
                        { "propertyName": "hs_object_id", "operator": "GT", "value": last },
                    ] }],
                    "sorts": [{ "propertyName": "hs_object_id", "direction": "ASCENDING" }],
                    "properties": props,
                    "limit": 200,
                }),
            )
            .await?;
        let results = page
            .get("results")
            .and_then(Value::as_array)
            .ok_or_else(|| HubSpotError::Decode("search without results".into()))?;
        let Some(id) = results.last().and_then(|r| r["id"].as_str()) else {
            break;
        };
        last = id.to_string();
        out.extend(results.iter().map(record_of).map(|r| Deal {
            name: text(&r, "dealname"),
            stopped: stopped(&r),
            id: r.id,
        }));
        if out.len() >= MAX_DEALS {
            break;
        }
    }
    out.reverse();
    Ok(out)
}

/// 対象の会社と、外した数
struct Targets {
    /// 番号の無い会社 (新しい取引の順)
    list: Vec<Target>,
    /// 会社に番号の無い取引のうち、架電禁止の印があって外した数
    stopped: u32,
    /// 担当者に番号があるかを読み切れず、対象に入れていない会社の数
    unchecked: u32,
}

async fn targets(
    hs: &HubSpotClient,
    deals: &[Deal],
    blocked: &[String],
) -> Result<Targets, HubSpotError> {
    let ids: Vec<String> = deals.iter().map(|d| d.id.clone()).collect();
    let refs = hs.batch_associations("deals", "companies", &ids).await?;
    let company_of = |d: &Deal| refs.get(&d.id).and_then(|r| primary_company(r).ok()?);
    let mut ids: Vec<String> = deals.iter().filter_map(company_of).collect();
    ids.sort();
    ids.dedup();
    let mut props = vec![
        "name",
        "website",
        "domain",
        "state",
        "city",
        "address",
        "rikulogi_honnsyajuusyo",
        HOUJIN,
    ];
    props.extend(COMPANY_PHONES);
    let mut companies = by_id(hs, "companies", &ids, &props).await?;
    // 番号のある会社は、架電一覧から掛けられる
    companies.retain(|_, c| !has_phone(c));
    let (off, open): (Vec<_>, Vec<_>) = (deals.iter())
        .filter_map(|d| {
            let id = company_of(d)?;
            companies.get(&id).map(|c| (d, id, c))
        })
        .partition(|(d, _, _)| d.stopped);
    // 担当者に番号があれば、架電一覧から掛けられる
    let ids: Vec<String> = open.iter().map(|(d, _, _)| d.id.clone()).collect();
    let contact = deals_with_contact_phone(hs, &ids).await;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut unread = HashSet::new();
    for (d, id, c) in open {
        match contact.get(&d.id) {
            Some(true) => continue,
            Some(false) => {}
            None => {
                unread.insert(id);
                continue;
            }
        }
        if !seen.insert(id.clone()) {
            continue;
        }
        out.push(Target {
            name: text(c, "name"),
            address: company_address(c),
            houjin: text(c, HOUJIN),
            deal_id: d.id.clone(),
            deal_name: d.name.clone(),
            companies: refs[&d.id].iter().map(|r| r.id.clone()).collect(),
            urls: site_urls(c, blocked),
            company_id: id,
        });
    }
    Ok(Targets {
        list: out,
        stopped: off.len() as u32,
        unchecked: unread.difference(&seen).count() as u32,
    })
}

/// 会社の番号の欄のどれかに値がある
fn has_phone(c: &HubSpotRecord) -> bool {
    COMPANY_PHONES.iter().any(|k| !text(c, k).is_empty())
}

async fn by_id(
    hs: &HubSpotClient,
    object: &str,
    ids: &[String],
    props: &[&str],
) -> Result<HashMap<String, HubSpotRecord>, HubSpotError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let list = hs.batch_read(object, ids, props).await?;
    Ok(list.into_iter().map(|r| (r.id.clone(), r)).collect())
}

/// 検索の結果 1 件
fn record_of(v: &Value) -> HubSpotRecord {
    let props = v["properties"].as_object().into_iter().flatten();
    HubSpotRecord {
        id: v["id"].as_str().unwrap_or_default().to_string(),
        properties: props
            .map(|(k, v)| (k.clone(), v.as_str().map(str::to_string)))
            .collect(),
        created_at: None,
        updated_at: None,
        archived: false,
    }
}

/// 番号 (数字だけ) ごとの、その番号が付いている取引の印
#[derive(Default)]
struct NumberMarks {
    blocked: HashSet<String>,
    /// 付いている取引が多すぎて、印が無いと確かめきれない番号
    unsure: HashSet<String>,
    notes: HashMap<String, Vec<String>>,
}

impl NumberMarks {
    fn add(&mut self, deal: &HubSpotRecord, no_call: &[NoCallStage]) {
        let mark = deal_mark(deal, no_call);
        if !mark.blocked && mark.notes.is_empty() {
            return;
        }
        for (key, _) in DEAL_PHONES {
            let digits = first_number(&text(deal, key));
            if digits.is_empty() {
                continue;
            }
            if mark.blocked {
                self.blocked.insert(digits.clone());
            }
            let notes = self.notes.entry(digits).or_default();
            for n in &mark.notes {
                if !notes.contains(n) {
                    notes.push(n.clone());
                }
            }
        }
    }

    /// 架電禁止の印がある番号と、確かめきれない番号を外し、残りに注意を添える。外した番号の数を返す
    fn apply(&self, list: &mut Vec<PhoneCandidate>) -> Dropped {
        let (mut blocked, mut unsure) = (HashSet::new(), HashSet::new());
        list.retain(|c| {
            let d = digits(&c.phone);
            if self.blocked.contains(&d) {
                blocked.insert(d);
            } else if self.unsure.contains(&d) {
                unsure.insert(d);
            } else {
                return true;
            }
            false
        });
        for c in list {
            for n in self.notes.get(&digits(&c.phone)).into_iter().flatten() {
                if !c.notes.contains(n) {
                    c.notes.push(n.clone());
                }
            }
        }
        Dropped {
            blocked: blocked.len() as u32,
            unsure: unsure.len() as u32,
        }
    }
}

/// 候補から外した番号の数
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Dropped {
    /// 架電禁止・ブロックの印がある取引に付いている
    blocked: u32,
    /// 付いている取引が多すぎて、確かめきれない
    unsure: u32,
}

impl Dropped {
    fn add(&mut self, other: Self) {
        self.blocked += other.blocked;
        self.unsure += other.unsure;
    }

    fn any(self) -> bool {
        self.blocked + self.unsure > 0
    }

    /// 行の注意に足す。サイトを読んだ後も残り、同じ文は重ねない
    fn note(self, notices: &mut Vec<String>) {
        for (n, text) in [
            (self.blocked, DROPPED_BLOCKED),
            (self.unsure, DROPPED_UNSURE),
        ] {
            if n > 0 && !notices.iter().any(|x| x == text) {
                notices.push(text.into());
            }
        }
    }
}

const DROPPED_BLOCKED: &str =
    "架電禁止の印がある取引の番号が見つかったため、外しました。同じ番号を入れないでください";
const DROPPED_UNSURE: &str =
    "同じ番号の取引が多く、架電禁止の印が無いかを確かめきれない番号を外しました";

/// 1 回の検索に入れる番号の数 (検索の本文は 3,000 文字まで)
const NUMBERS_AT_ONCE: usize = 10;
/// 1 つの検索で読む取引の上限 (200 件ずつ)
const MARK_DEALS: u64 = 5_000;

/// 同じ番号が付いている取引を HubSpot 全体から探し、印を `marks` に足す。
/// 番号は、数字だけ・区切り入り・`+81` の書き方で探す (ほかの書き方の取引は見つからない)。
/// 取引が多すぎるときは 1 つずつ読み直し、それでも多い番号だけを「確かめきれない」とする
async fn read_number_marks(
    hs: &HubSpotClient,
    list: impl IntoIterator<Item = &PhoneCandidate>,
    no_call: &[NoCallStage],
    marks: &mut NumberMarks,
) -> Result<(), HubSpotError> {
    let mut numbers: Vec<(String, &str)> = list
        .into_iter()
        .map(|c| (digits(&c.phone), c.phone.as_str()))
        .collect();
    numbers.sort();
    numbers.dedup();
    let mut props: Vec<&str> = MARK_PROPS.to_vec();
    props.extend(DEAL_PHONES.map(|(k, _)| k));
    for chunk in numbers.chunks(NUMBERS_AT_ONCE) {
        if read_marks_of(hs, chunk, &props, no_call, marks).await? {
            continue;
        }
        for one in chunk.chunks(1) {
            if !(chunk.len() > 1 && read_marks_of(hs, one, &props, no_call, marks).await?) {
                marks.unsure.insert(one[0].0.clone());
            }
        }
    }
    Ok(())
}

/// `numbers` が付いている取引を全部読み、印を足す。多すぎて読み切れなければ `false`
async fn read_marks_of(
    hs: &HubSpotClient,
    numbers: &[(String, &str)],
    props: &[&str],
    no_call: &[NoCallStage],
    marks: &mut NumberMarks,
) -> Result<bool, HubSpotError> {
    let mut values: Vec<String> = numbers
        .iter()
        .flat_map(|(d, p)| [d.clone(), p.to_string(), format!("+81{}", &d[1..])])
        .collect();
    values.sort();
    values.dedup();
    let groups: Vec<Value> = DEAL_PHONES
            .iter()
            .map(|(k, _)| json!({ "filters": [{ "propertyName": k, "operator": "IN", "values": values }] }))
            .collect();
    let mut after: Option<String> = None;
    let mut read = 0;
    loop {
        let mut body = json!({ "filterGroups": groups, "properties": props, "limit": 200 });
        if let Some(a) = &after {
            body["after"] = json!(a);
        }
        let page = hs.search("deals", body).await?;
        let results = page["results"]
            .as_array()
            .ok_or_else(|| HubSpotError::Decode("search without results".into()))?;
        for r in results {
            marks.add(&record_of(r), no_call);
        }
        read += results.len() as u64;
        after = page
            .pointer("/paging/next/after")
            .and_then(Value::as_str)
            .map(str::to_string);
        if after.is_none() {
            return Ok(true);
        }
        // 件数は 1 ページ目で分かるので、読み切れないと分かったら続きを読まない
        if page["total"].as_u64().unwrap_or(0).max(read + 1) > MARK_DEALS {
            return Ok(false);
        }
    }
}

/// HubSpot の中で見つけた番号
#[derive(Default)]
struct Known {
    /// 会社の ID → 候補
    phones: HashMap<String, Vec<PhoneCandidate>>,
    /// 番号を外した会社の ID → 外した数
    dropped: HashMap<String, Dropped>,
}

/// HubSpot の中にある番号
async fn known_phones(
    hs: &HubSpotClient,
    list: &[Target],
    no_call: &[NoCallStage],
) -> Result<Known, HubSpotError> {
    let mut out = Known::default();
    if list.is_empty() {
        return Ok(out);
    }
    let portal = hubspot_portal_id();
    let ids: Vec<String> = list.iter().map(|t| t.company_id.clone()).collect();
    let all = |m: &HashMap<String, Vec<String>>| -> Vec<String> {
        let mut v: Vec<String> = m.values().flatten().cloned().collect();
        v.sort();
        v.dedup();
        v
    };

    let of_deals = hs.batch_association_ids("companies", "deals", &ids).await?;
    let mut props = vec!["dealname", "company_name", "head_office_address"];
    props.extend(DEAL_PHONES.map(|(k, _)| k));
    props.extend(MARK_PROPS.iter().filter(|p| **p != "dealname"));
    let deals = by_id(hs, "deals", &all(&of_deals), &props).await?;

    let of_contacts = hs
        .batch_association_ids("companies", "contacts", &ids)
        .await?;
    let props = ["phone", "company", "state", "city", "address"];
    let contacts = by_id(hs, "contacts", &all(&of_contacts), &props).await?;

    let mut houjin: Vec<String> = list.iter().map(|t| t.houjin.clone()).collect();
    houjin.retain(|h| !h.is_empty());
    houjin.sort();
    houjin.dedup();
    let mut same: HashMap<String, Vec<HubSpotRecord>> = HashMap::new();
    for chunk in houjin.chunks(100) {
        let page = hs
            .search(
                "companies",
                json!({
                    "filterGroups": [{ "filters": [
                        { "propertyName": HOUJIN, "operator": "IN", "values": chunk },
                        { "propertyName": "phone", "operator": "HAS_PROPERTY" },
                    ] }],
                    "properties": ["name", "phone", HOUJIN, "state", "city", "address", "rikulogi_honnsyajuusyo"],
                    "limit": 200,
                }),
            )
            .await?;
        for v in page["results"].as_array().into_iter().flatten() {
            let c = record_of(v);
            same.entry(text(&c, HOUJIN)).or_default().push(c);
        }
    }

    // 同じ法人番号の会社の番号には、その会社の取引の注意を添える
    let others: Vec<(String, Vec<String>)> = same
        .values()
        .flatten()
        .map(|c| (String::new(), vec![c.id.clone()]))
        .collect();
    let notices = notices_of_companies(hs, &others, no_call).await;
    let other_notes: HashMap<&str, Vec<String>> = others
        .iter()
        .zip(&notices)
        .map(|((_, c), n)| {
            let notes = n.notices.iter();
            let notes = notes
                .map(|n| format!("番号の出どころの会社: {n}"))
                .collect();
            (c[0].as_str(), notes)
        })
        .collect();

    let mut marks = NumberMarks::default();
    for d in deals.values() {
        marks.add(d, no_call);
    }
    let mut all_found: Vec<(&Target, Vec<PhoneCandidate>)> = Vec::new();
    for t in list {
        let here = area(&t.address);
        let mut found = Vec::new();
        let mut add = |raw: String,
                       source,
                       branch,
                       from: String,
                       url: String,
                       name: &str,
                       addr: &str,
                       notes: &[String]| {
            if let Some(phone) = usable(&raw) {
                found.push(PhoneCandidate {
                    phone,
                    source,
                    from,
                    url,
                    name: match_name(&t.name, &[name]),
                    address: match_address(here.as_ref(), &[addr]),
                    branch,
                    notes: notes.to_vec(),
                });
            }
        };
        for id in of_deals.get(&t.company_id).into_iter().flatten() {
            let Some(d) = deals.get(id) else { continue };
            let name = text(d, "dealname");
            for (key, label) in DEAL_PHONES {
                add(
                    text(d, key),
                    PhoneSource::Deal,
                    match_branch(&t.deal_name, &name),
                    format!("取引「{name}」の「{label}」"),
                    record_url(&portal, RecordType::Deal, id),
                    &format!("{name}\n{}", text(d, "company_name")),
                    &text(d, "head_office_address"),
                    &[],
                );
            }
        }
        for id in of_contacts.get(&t.company_id).into_iter().flatten() {
            let Some(c) = contacts.get(id) else { continue };
            add(
                text(c, "phone"),
                PhoneSource::Contact,
                PhoneMatch::Unknown,
                "この会社のコンタクトの「電話番号」".into(),
                record_url(&portal, RecordType::Contact, id),
                &text(c, "company"),
                &["state", "city", "address"].map(|k| text(c, k)).concat(),
                &[],
            );
        }
        for c in same.get(&t.houjin).into_iter().flatten() {
            if c.id != t.company_id {
                add(
                    text(c, "phone"),
                    PhoneSource::SameHoujin,
                    match_branch(&t.deal_name, &text(c, "name")),
                    format!("法人番号が同じ会社「{}」の「電話番号」", text(c, "name")),
                    record_url(&portal, RecordType::Company, &c.id),
                    &text(c, "name"),
                    &company_address(c),
                    other_notes.get(c.id.as_str()).map_or(&[], Vec::as_slice),
                );
            }
        }
        if !found.is_empty() {
            all_found.push((t, found));
        }
    }
    read_number_marks(
        hs,
        all_found.iter().flat_map(|(_, f)| f),
        no_call,
        &mut marks,
    )
    .await?;
    for (t, mut found) in all_found {
        let dropped = marks.apply(&mut found);
        if dropped.any() {
            out.dropped.insert(t.company_id.clone(), dropped);
        }
        if !found.is_empty() {
            out.phones.insert(t.company_id.clone(), arrange(found));
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// 行にする
// ---------------------------------------------------------------------------

fn row_of(t: &Target, known: Option<Vec<PhoneCandidate>>, dropped: Dropped) -> PhoneRow {
    let portal = hubspot_portal_id();
    let mut notices = Vec::new();
    dropped.note(&mut notices);
    let (state, note) = match (&known, t.urls.is_empty()) {
        (Some(_), _) => (PhoneRowState::Found, ""),
        (None, false) => (
            PhoneRowState::Waiting,
            "HubSpot の中には無く、サイトはまだ読んでいません",
        ),
        (None, true) => (
            PhoneRowState::ByHand,
            "HubSpot の中に無く、読める会社のサイトの登録もありません",
        ),
    };
    PhoneRow {
        company_id: t.company_id.clone(),
        company_name: t.name.clone(),
        company_url: record_url(&portal, RecordType::Company, &t.company_id),
        address: t.address.clone(),
        deal_name: t.deal_name.clone(),
        deal_url: record_url(&portal, RecordType::Deal, &t.deal_id),
        state,
        note: if dropped.any() {
            // 番号はあったので「HubSpot の中には無く」とは書かない
            note.split_once('、').map_or(note, |(_, r)| r).into()
        } else {
            note.into()
        },
        notices,
        candidates: known.unwrap_or_default(),
    }
}

impl PhoneRow {
    /// サイトを読んだ結果に置き換える。外した番号の注意は残す
    fn put_site(&mut self, (state, note, list): SiteResult, dropped: Dropped) {
        (self.state, self.note, self.candidates) = (state, note, list);
        dropped.note(&mut self.notices);
    }
}

/// サイトを読んだ結果 (状態・説明・候補)
fn site_result(t: &Target, read: &Result<Vec<Page>, String>) -> SiteResult {
    match read {
        Err(e) => (
            PhoneRowState::NotFound,
            format!("会社のサイトを読めませんでした（{e}）"),
            Vec::new(),
        ),
        Ok(pages) => {
            let list = site::candidates(pages, &t.name, area(&t.address).as_ref(), &t.deal_name);
            if list.is_empty() {
                let note = format!(
                    "会社のサイトを {} ページ読みましたが、固定電話の番号は見つかりません",
                    pages.len()
                );
                (PhoneRowState::NotFound, note, list)
            } else {
                let texts: Vec<&str> = pages.iter().map(|p| p.text.as_str()).collect();
                let note = if match_name(&t.name, &texts) == PhoneMatch::No {
                    "会社名がサイトに見つかりません。別の会社のサイトかもしれません"
                } else {
                    ""
                };
                (PhoneRowState::Found, note.into(), list)
            }
        }
    }
}

/// 会社のサイトの番号から、架電禁止の番号と確かめきれない番号を外す。外した数を返す
async fn drop_blocked(
    hs: &HubSpotClient,
    no_call: &[NoCallStage],
    (mut state, mut note, mut list): SiteResult,
) -> Result<(SiteResult, Dropped), HubSpotError> {
    if list.is_empty() {
        return Ok(((state, note, list), Dropped::default()));
    }
    let mut marks = NumberMarks::default();
    read_number_marks(hs, list.iter(), no_call, &mut marks).await?;
    let dropped = marks.apply(&mut list);
    if list.is_empty() {
        (state, note) = (
            PhoneRowState::NotFound,
            "会社のサイトに、ほかの番号は見つかりません".into(),
        );
    }
    Ok(((state, note, list), dropped))
}

/// 架電禁止の番号を外した結果と、外した数
type Checked = futures::future::BoxFuture<'static, Result<(SiteResult, Dropped), HubSpotError>>;
type SiteResult = (PhoneRowState, String, Vec<PhoneCandidate>);

/// 1 社ずつサイトを読む。同じサイトの会社は、先に読んだページを使う
async fn read_sites(
    list: Vec<Target>,
    blocked: &[String],
    net: &dyn Fetcher,
    check: &(dyn Fn(SiteResult) -> Checked + Sync),
    done: &(dyn Fn(&Target, SiteResult, Dropped) + Sync),
) -> Result<(), HubSpotError> {
    let mut pages: HashMap<String, Result<Vec<Page>, String>> = HashMap::new();
    for t in &list {
        let Some(first) = t.urls.first() else {
            continue;
        };
        let host = strip_www(first.host_str().unwrap_or_default());
        if !pages.contains_key(&host) {
            let read = site::read_site(&t.urls, blocked, net).await;
            pages.insert(host.clone(), read);
        }
        let (result, n) = check(site_result(t, &pages[&host])).await?;
        done(t, result, n);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 1 本ずつの仕事と口
// ---------------------------------------------------------------------------

struct Slot {
    status: PhoneCandidatesStatus,
    started_at: Option<String>,
    finished_at: Option<String>,
    finished: Option<Instant>,
    deals: u32,
    stopped_deals: u32,
    dropped: Dropped,
    unchecked: u32,
    sites_done: u32,
    sites_total: u32,
    message: Option<String>,
    rows: Vec<PhoneRow>,
    /// まだサイトを読んでいない会社
    waiting: Vec<Target>,
}

impl Slot {
    const fn empty() -> Self {
        Self {
            status: PhoneCandidatesStatus::None,
            started_at: None,
            finished_at: None,
            finished: None,
            deals: 0,
            stopped_deals: 0,
            dropped: Dropped {
                blocked: 0,
                unsure: 0,
            },
            unchecked: 0,
            sites_done: 0,
            sites_total: 0,
            message: None,
            rows: Vec::new(),
            waiting: Vec::new(),
        }
    }

    fn view(&self) -> PhoneCandidatesResponse {
        PhoneCandidatesResponse {
            switch: SWITCH.read(),
            status: self.status,
            started_at: self.started_at.clone(),
            finished_at: self.finished_at.clone(),
            days: DAYS as u32,
            deals: self.deals,
            stopped_deals: self.stopped_deals,
            blocked_phones: self.dropped.blocked,
            unsure_phones: self.dropped.unsure,
            unchecked_companies: self.unchecked,
            sites_done: self.sites_done,
            sites_total: self.sites_total,
            message: self.message.clone(),
            rows: self.rows.clone(),
        }
    }
}

static SLOT: Mutex<Slot> = Mutex::new(Slot::empty());
/// その日 (JST) にサイトを読んだ会社の数を残す鍵 (監査 Turso の `flow_settings`)
const QUOTA_KEY: &str = "phone_candidates_sites";

fn with_slot<T>(f: impl FnOnce(&mut Slot) -> T) -> T {
    let mut slot = SLOT.lock().unwrap_or_else(|e| e.into_inner());
    if slot.finished.is_some_and(|t| t.elapsed() > KEEP) {
        *slot = Slot::empty();
    }
    f(&mut slot)
}

fn now_text() -> String {
    chrono::Utc::now()
        .with_timezone(&super::detect::jst())
        .format("%Y/%m/%d %H:%M")
        .to_string()
}

/// 今日の残りから、この回に読む数を取る。数は監査 DB に残すので、再起動しても戻らない。
/// 書き換えは 1 文で、読んだ値から変わっていないときだけ行う (別の起動と重なっても数え落とさない)
async fn take_quota(audit: &AuditDb, want: usize) -> Result<usize, String> {
    let day = now_text()[..10].to_string();
    blocking(audit, move |t| {
        for _ in 0..3 {
            let rows = t.query(
                "SELECT value FROM flow_settings WHERE key = ?1",
                &[&QUOTA_KEY],
            )?;
            let old = (rows.first())
                .and_then(|r| r.get("value")?.as_str())
                .unwrap_or("")
                .to_string();
            let used = match old.split_once(' ') {
                Some((d, n)) if d == day => n.parse().map_err(|_| "数の形が違います")?,
                _ => 0usize,
            };
            let n = want.min(MAX_SITES).min(MAX_PER_DAY.saturating_sub(used));
            if n == 0 {
                return Ok(0);
            }
            let new = format!("{day} {}", used + n);
            let now = chrono::Utc::now().to_rfc3339();
            t.execute(
                "INSERT INTO flow_settings (key, value, updated_by, updated_at)
                 SELECT ?1, ?2, ?3, ?4
                 WHERE IFNULL((SELECT value FROM flow_settings WHERE key = ?1), '') = ?5
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value,
                   updated_by = excluded.updated_by, updated_at = excluded.updated_at",
                &[&QUOTA_KEY, &new, &"system", &now, &old],
            )?;
            let kept = t.query(
                "SELECT updated_at FROM flow_settings WHERE key = ?1 AND value = ?2",
                &[&QUOTA_KEY, &new],
            )?;
            let at = kept.first().and_then(|r| r.get("updated_at")?.as_str());
            if at == Some(now.as_str()) {
                return Ok(n);
            }
        }
        Err("数を書き換えられませんでした".into())
    })
    .await
}

fn reply(status: StatusCode, body: impl Serialize) -> Response {
    (
        status,
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(body),
    )
        .into_response()
}

fn refuse(status: StatusCode, kind: &str, message: &str) -> Response {
    reply(
        status,
        ListIntakeErrorResponse {
            error_kind: kind.into(),
            message: message.into(),
        },
    )
}

/// `GET /api/admin/flow/phone-candidates` (管理者だけ): 今の様子と結果。
pub async fn api_status() -> Response {
    reply(StatusCode::OK, with_slot(|s| s.view()))
}

#[derive(Debug, Default, Deserialize)]
pub struct StartRequest {
    /// 前の結果を残して、まだ読んでいない会社のサイトの続きを読む
    #[serde(default)]
    more: bool,
}

/// `POST /api/admin/flow/phone-candidates` (管理者だけ): 候補を探し始める。すぐ 202 を返す。
pub async fn api_start(
    State(state): State<Arc<AppState>>,
    Json(req): Json<StartRequest>,
) -> Response {
    if SWITCH.mode() != FlowSwitchMode::Button {
        return refuse(
            StatusCode::CONFLICT,
            "switched_off",
            "この機能は設定で止まっています。",
        );
    }
    let Some(hs) = state.crm_hubspot() else {
        return refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "not_configured",
            "HubSpot につながる設定がありません。",
        );
    };
    let Some(audit) = state.audit.clone() else {
        return refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "not_configured",
            "1 日に読む数を残す所（監査 DB）につながっていません。",
        );
    };
    // 読まないサイトの一覧を読めないまま、初期の一覧で読みに行かない
    let Ok(stored) = settings::load(&audit).await else {
        return refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "settings_unavailable",
            "読まないサイトの設定を読めませんでした。少し待ってからやり直してください。",
        );
    };
    let spec = &meeting_prep::BLOCKED_SITES;
    let blocked = meeting_prep::host_list(&settings::effective(spec, stored.get(spec.key)));

    let settings = FlowState::global().settings(Some(&audit)).await;
    let no_call = FlowState::effective(&settings).no_call_stages;

    let begun = with_slot(|s| {
        if s.status == PhoneCandidatesStatus::Reading {
            return Err((
                "busy",
                "候補を探している途中です。終わってからやり直してください。",
            ));
        }
        if req.more && s.waiting.is_empty() {
            return Err(("nothing_left", "サイトを読む会社は残っていません。"));
        }
        if !req.more {
            *s = Slot::empty();
        }
        s.status = PhoneCandidatesStatus::Reading;
        s.started_at = Some(now_text());
        s.finished_at = None;
        s.finished = None;
        s.message = None;
        (s.sites_done, s.sites_total) = (0, 0);
        Ok(s.view())
    });
    let view = match begun {
        Ok(v) => v,
        Err((kind, message)) => return refuse(StatusCode::CONFLICT, kind, message),
    };
    let hs = hs.background();
    tokio::spawn(finish(async move {
        let _running = crate::mem_watch::task("flow.phone_candidates");
        let failed = |e: HubSpotError| {
            tracing::warn!(kind = e.error_kind(), "phone candidates: hubspot failed");
            "HubSpot を読めませんでした。少し待ってからやり直してください。".to_string()
        };
        if !req.more {
            search_hubspot(&hs, &blocked, &no_call)
                .await
                .map_err(failed)?;
        }
        let left = with_slot(|s| s.waiting.len());
        if left == 0 {
            return Ok(());
        }
        let n = take_quota(&audit, left).await.map_err(|e| {
            tracing::warn!(error = %e, "phone candidates: daily count unavailable");
            "今日サイトを読んだ数を確かめられないため、サイトは読んでいません。少し待ってから「続きのサイトを読む」を押してください。".to_string()
        })?;
        if n == 0 {
            return Err("今日サイトを読む数の上限に達しました。続きは明日読めます。".into());
        }
        let check = move |r: SiteResult| -> Checked {
            let (hs, no_call) = (hs.clone(), no_call.clone());
            Box::pin(async move { drop_blocked(&hs, &no_call, r).await })
        };
        read_waiting(n, &blocked, &site::Net, &check)
            .await
            .map_err(failed)
    }));
    reply(StatusCode::ACCEPTED, view)
}

#[derive(Debug, Deserialize)]
pub struct CheckRequest {
    company_ids: Vec<String>,
}

/// `POST /api/admin/flow/phone-candidates/check` (管理者だけ): CSV を作る直前に、会社の番号がまだ空かを読み直す。
pub async fn api_check(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CheckRequest>,
) -> Response {
    let known: HashSet<String> =
        with_slot(|s| s.rows.iter().map(|r| r.company_id.clone()).collect());
    let mut ids = req.company_ids;
    ids.sort();
    ids.dedup();
    if ids.is_empty() || ids.iter().any(|id| !known.contains(id)) {
        return refuse(
            StatusCode::CONFLICT,
            "expired",
            "結果が消えているか、変わっています。もう一度「候補を探す」を押してください。",
        );
    }
    let Some(hs) = state.crm_hubspot() else {
        return refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "not_configured",
            "HubSpot につながる設定がありません。",
        );
    };
    match still_empty(&hs, &ids).await {
        Ok(v) => reply(StatusCode::OK, v),
        Err(e) => {
            tracing::warn!(kind = e.error_kind(), "phone candidates: check failed");
            refuse(
                StatusCode::SERVICE_UNAVAILABLE,
                "check_failed",
                "番号がまだ空かを HubSpot で確かめられなかったため、CSV を作っていません。少し待ってからやり直してください。",
            )
        }
    }
}

async fn still_empty(
    hs: &HubSpotClient,
    ids: &[String],
) -> Result<PhoneCheckResponse, HubSpotError> {
    let now = by_id(hs, "companies", ids, &COMPANY_PHONES).await?;
    let (mut empty, mut filled, mut missing) = (Vec::new(), 0, 0);
    for id in ids {
        match now.get(id) {
            None => missing += 1,
            Some(c) if has_phone(c) => filled += 1,
            Some(_) => empty.push(id.clone()),
        }
    }
    Ok(PhoneCheckResponse {
        empty,
        filled,
        missing,
    })
}

/// 対象の会社と、HubSpot の中の番号を読んで、行を置く
async fn search_hubspot(
    hs: &HubSpotClient,
    blocked: &[String],
    no_call: &[NoCallStage],
) -> Result<(), HubSpotError> {
    let since = chrono::Utc::now() - chrono::Duration::days(DAYS);
    let deals = deals_without_phone(hs, since.timestamp_millis()).await?;
    let Targets {
        list,
        stopped,
        unchecked,
    } = targets(hs, &deals, blocked).await?;
    let mut known = known_phones(hs, &list, no_call).await?;
    let items: Vec<(String, Vec<String>)> = list
        .iter()
        .map(|t| (t.deal_id.clone(), t.companies.clone()))
        .collect();
    let notices = notices_of_companies(hs, &items, no_call).await;
    let mut rows = Vec::new();
    let mut waiting = Vec::new();
    let mut dropped = Dropped::default();
    for (t, n) in list.into_iter().zip(notices) {
        let out = (known.dropped.get(&t.company_id).copied()).unwrap_or_default();
        dropped.add(out);
        let mut row = row_of(&t, known.phones.remove(&t.company_id), out);
        row.notices.extend(n.notices);
        if row.state == PhoneRowState::Waiting {
            waiting.push(t);
        }
        rows.push(row);
    }
    with_slot(|s| {
        s.deals = deals.len() as u32;
        s.stopped_deals = stopped;
        s.dropped = dropped;
        s.unchecked = unchecked;
        s.rows = rows;
        s.waiting = waiting;
    });
    Ok(())
}

/// まだ読んでいない会社のサイトを、`n` 社まで読む
async fn read_waiting(
    n: usize,
    blocked: &[String],
    net: &dyn Fetcher,
    check: &(dyn Fn(SiteResult) -> Checked + Sync),
) -> Result<(), HubSpotError> {
    let now: Vec<Target> = with_slot(|s| {
        s.sites_total = n as u32;
        s.waiting.iter().take(n).cloned().collect()
    });
    read_sites(now, blocked, net, check, &|t, (state, note, list), out| {
        with_slot(|s| {
            s.sites_done += 1;
            s.dropped.add(out);
            s.waiting.retain(|w| w.company_id != t.company_id);
            if let Some(row) = s.rows.iter_mut().find(|r| r.company_id == t.company_id) {
                row.put_site((state, note, list), out);
            }
        });
    })
    .await
}

/// 仕事を最後まで見て、結果を置く。途中で落ちても「探している途中」のまま残さない。
async fn finish(work: impl Future<Output = Result<(), String>> + Send + 'static) {
    let mut job = tokio::spawn(work);
    let result = match tokio::time::timeout(DEADLINE, &mut job).await {
        Ok(Ok(r)) => r,
        Ok(Err(_)) => {
            tracing::error!("phone candidates: panicked");
            Err("途中で失敗しました。もう一度やり直してください。".to_string())
        }
        Err(_) => {
            job.abort();
            Err("時間がかかりすぎたため止めました。読めた分だけを出しています。".to_string())
        }
    };
    with_slot(|s| {
        s.finished = Some(Instant::now());
        s.finished_at = Some(now_text());
        s.status = match &result {
            Ok(()) => PhoneCandidatesStatus::Ready,
            Err(_) => PhoneCandidatesStatus::Failed,
        };
        s.message = result.err();
        let found = |r: &&PhoneRow| r.state == PhoneRowState::Found;
        tracing::info!(
            companies = s.rows.len(),
            found = s.rows.iter().filter(found).count(),
            waiting = s.waiting.len(),
            "phone candidates: done"
        );
    });
}

#[cfg(test)]
mod tests;
