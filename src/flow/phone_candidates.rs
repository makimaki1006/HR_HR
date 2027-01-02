//! 番号の候補 (A04)。電話番号が無くて架電できない取引の会社に、番号の候補を出どころつきで出す。
//!
//! 1. **HubSpot の中**: 同じ会社に付くほかの取引・コンタクト・同じ法人番号の会社にある番号
//! 2. 無い会社は、**HubSpot に登録されている会社のサイト** ([`site`])。1 社 3 ページまで、間を空けて 1 社ずつ
//! 3. それでも無い会社と、サイトの登録が無い会社は「人が調べる」に残す
//!
//! - 使わないもの: `SalesNow_` で始まる項目 (もう更新していないため)、求人媒体から取った番号の項目、検索・名簿・求人媒体のサイト
//! - 始まり: 管理者が「リストの受け取り」の画面で押したときだけ。起動時・定期には動かない。
//!   スイッチ `FLOW_PHONE_CANDIDATES` が `button` のときだけ押せる
//! - 対象 (仮): 「未済」(BPO とアポ前) の取引のうち、この [`DAYS`] 日に作られ、取引にも会社にも電話番号が無いもの
//! - 1 回に読むサイトは [`MAX_SITES`] 社、1 日 [`MAX_PER_DAY`] 社まで (仮)。残りは「続きのサイトを読む」で進める
//! - 携帯の番号・FAX は出さない
//!
//! **HubSpot には書かない**。どの番号を使うかは人が選び、選んだ分だけを画面が CSV にする。
//! 結果はプロセス内に 2 時間だけ持つ (単一インスタンス前提)。会社名・番号はログに出さない。

use std::collections::{BTreeMap, HashMap, HashSet};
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
    first_number, fold_variants, is_separator, normalize_company_name, phone_for_csv, site_name,
    ListIntakeErrorResponse,
};
use crate::hubspot::deep_link::{hubspot_portal_id, record_url};
use crate::hubspot::{HubSpotClient, HubSpotError, HubSpotRecord, RecordType};
use crate::AppState;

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
    /// この回にサイトを読み終えた会社 / 読む会社
    pub sites_done: u32,
    pub sites_total: u32,
    pub message: Option<String>,
    pub rows: Vec<PhoneRow>,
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

/// 取引の拠点 (「会社名＿大分営業所」) と、番号のあった記録の拠点が同じか
fn match_branch(deal: &str, other: &str) -> PhoneMatch {
    // 「本社 人事課」なども本社とみなす
    let site = |name: &str| site_name(name).filter(|s| !s.contains("本社"));
    match (site(deal), site(other)) {
        (a, b) if a == b => PhoneMatch::Yes,
        (Some(_), None) => PhoneMatch::Partly,
        _ => PhoneMatch::No,
    }
}

/// HubSpot の欄の番号を、候補にしてよい形にする。携帯・桁の足りない番号は `None`
fn usable(raw: &str) -> Option<String> {
    site::kind_of(&first_number(raw))?;
    Some(phone_for_csv(raw))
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
    urls: Vec<reqwest::Url>,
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

/// 対象の取引 (ID, 名前)。新しい順
async fn deals_without_phone(
    hs: &HubSpotClient,
    since_ms: i64,
) -> Result<Vec<(String, String)>, HubSpotError> {
    let mut out: Vec<(String, String)> = Vec::new();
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
                    "properties": ["dealname"],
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
        out.extend(results.iter().filter_map(|r| {
            let name = r.pointer("/properties/dealname").and_then(Value::as_str);
            Some((
                r["id"].as_str()?.to_string(),
                name.unwrap_or("").to_string(),
            ))
        }));
        if out.len() >= MAX_DEALS {
            break;
        }
    }
    out.reverse();
    Ok(out)
}

/// 番号の無い会社 (新しい取引の順)
async fn targets(
    hs: &HubSpotClient,
    deals: &[(String, String)],
    blocked: &[String],
) -> Result<Vec<Target>, HubSpotError> {
    let ids: Vec<String> = deals.iter().map(|(id, _)| id.clone()).collect();
    let refs = hs.batch_associations("deals", "companies", &ids).await?;
    let mut order: Vec<(String, &(String, String))> = Vec::new();
    let mut seen = HashSet::new();
    for d in deals {
        let company = refs.get(&d.0).and_then(|r| primary_company(r).ok()?);
        if let Some(c) = company.filter(|c| seen.insert(c.clone())) {
            order.push((c, d));
        }
    }
    let ids: Vec<String> = order.iter().map(|(c, _)| c.clone()).collect();
    let companies = by_id(
        hs,
        "companies",
        &ids,
        &[
            "name",
            "phone",
            "daihyoudenwabangou",
            "website",
            "domain",
            "state",
            "city",
            "address",
            "rikulogi_honnsyajuusyo",
            HOUJIN,
        ],
    )
    .await?;
    Ok(order
        .into_iter()
        .filter_map(|(id, deal)| {
            let c = companies.get(&id)?;
            // 番号のある会社は、架電一覧から掛けられる
            if !text(c, "phone").is_empty() || !text(c, "daihyoudenwabangou").is_empty() {
                return None;
            }
            Some(Target {
                name: text(c, "name"),
                address: company_address(c),
                houjin: text(c, HOUJIN),
                deal_id: deal.0.clone(),
                deal_name: deal.1.clone(),
                urls: site_urls(c, blocked),
                company_id: id,
            })
        })
        .collect())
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

/// HubSpot の中にある番号 (会社の ID → 候補)
async fn known_phones(
    hs: &HubSpotClient,
    list: &[Target],
) -> Result<HashMap<String, Vec<PhoneCandidate>>, HubSpotError> {
    let mut out: HashMap<String, Vec<PhoneCandidate>> = HashMap::new();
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

    for t in list {
        let here = area(&t.address);
        let mut found = Vec::new();
        let mut add =
            |raw: String, source, branch, from: String, url: String, name: &str, addr: &str| {
                if let Some(phone) = usable(&raw) {
                    found.push(PhoneCandidate {
                        phone,
                        source,
                        from,
                        url,
                        name: match_name(&t.name, &[name]),
                        address: match_address(here.as_ref(), &[addr]),
                        branch,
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
                );
            }
        }
        if !found.is_empty() {
            out.insert(t.company_id.clone(), arrange(found));
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// 行にする
// ---------------------------------------------------------------------------

fn row_of(t: &Target, known: Option<Vec<PhoneCandidate>>) -> PhoneRow {
    let portal = hubspot_portal_id();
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
        note: note.into(),
        candidates: known.unwrap_or_default(),
    }
}

/// サイトを読んだ結果 (状態・説明・候補)
fn site_result(
    t: &Target,
    read: &Result<Vec<Page>, String>,
) -> (PhoneRowState, String, Vec<PhoneCandidate>) {
    match read {
        Err(e) => (
            PhoneRowState::NotFound,
            format!("会社のサイトを読めませんでした（{e}）"),
            Vec::new(),
        ),
        Ok(pages) => {
            let list = site::candidates(pages, &t.name, area(&t.address).as_ref());
            if list.is_empty() {
                let note = format!(
                    "会社のサイトを {} ページ読みましたが、固定電話の番号は見つかりません",
                    pages.len()
                );
                (PhoneRowState::NotFound, note, list)
            } else {
                let note = if list[0].name == PhoneMatch::No {
                    "会社名がサイトに見つかりません。別の会社のサイトかもしれません"
                } else {
                    ""
                };
                (PhoneRowState::Found, note.into(), list)
            }
        }
    }
}

/// 1 社ずつサイトを読む。同じサイトの会社は、先に読んだページを使う
async fn read_sites(
    list: Vec<Target>,
    blocked: &[String],
    net: &dyn Fetcher,
    done: &(dyn Fn(&Target, (PhoneRowState, String, Vec<PhoneCandidate>)) + Sync),
) {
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
        done(t, site_result(t, &pages[&host]));
    }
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
            sites_done: self.sites_done,
            sites_total: self.sites_total,
            message: self.message.clone(),
            rows: self.rows.clone(),
        }
    }
}

static SLOT: Mutex<Slot> = Mutex::new(Slot::empty());
/// その日 (JST) にサイトを読んだ会社の数
static TODAY: Mutex<(String, usize)> = Mutex::new((String::new(), 0));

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

/// 今日の残りから、この回に読む数を取る
fn take_quota(want: usize) -> usize {
    let day = now_text()[..10].to_string();
    let mut t = TODAY.lock().unwrap_or_else(|e| e.into_inner());
    if t.0 != day {
        *t = (day, 0);
    }
    let n = want.min(MAX_SITES).min(MAX_PER_DAY - t.1.min(MAX_PER_DAY));
    t.1 += n;
    n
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
    // 読まないサイトの一覧を読めないまま、初期の一覧で読みに行かない
    let stored =
        match state.audit.as_ref() {
            Some(audit) => match settings::load(audit).await {
                Ok(v) => v,
                Err(_) => return refuse(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "settings_unavailable",
                    "読まないサイトの設定を読めませんでした。少し待ってからやり直してください。",
                ),
            },
            None => BTreeMap::new(),
        };
    let spec = &meeting_prep::BLOCKED_SITES;
    let blocked = meeting_prep::host_list(&settings::effective(spec, stored.get(spec.key)));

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
        if !req.more {
            search_hubspot(&hs, &blocked).await.map_err(|e| {
                tracing::warn!(kind = e.error_kind(), "phone candidates: hubspot failed");
                "HubSpot を読めませんでした。少し待ってからやり直してください。".to_string()
            })?;
        }
        read_waiting(&blocked, &site::Net).await
    }));
    reply(StatusCode::ACCEPTED, view)
}

/// 対象の会社と、HubSpot の中の番号を読んで、行を置く
async fn search_hubspot(hs: &HubSpotClient, blocked: &[String]) -> Result<(), HubSpotError> {
    let since = chrono::Utc::now() - chrono::Duration::days(DAYS);
    let deals = deals_without_phone(hs, since.timestamp_millis()).await?;
    let list = targets(hs, &deals, blocked).await?;
    let mut known = known_phones(hs, &list).await?;
    let mut rows = Vec::new();
    let mut waiting = Vec::new();
    for t in list {
        let row = row_of(&t, known.remove(&t.company_id));
        if row.state == PhoneRowState::Waiting {
            waiting.push(t);
        }
        rows.push(row);
    }
    with_slot(|s| {
        s.deals = deals.len() as u32;
        s.rows = rows;
        s.waiting = waiting;
    });
    Ok(())
}

/// まだ読んでいない会社のサイトを、上限まで読む
async fn read_waiting(blocked: &[String], net: &dyn Fetcher) -> Result<(), String> {
    let left = with_slot(|s| s.waiting.len());
    let n = take_quota(left);
    if n == 0 && left > 0 {
        return Err("今日サイトを読む数の上限に達しました。続きは明日読めます。".into());
    }
    let now: Vec<Target> = with_slot(|s| {
        s.sites_total = n as u32;
        s.waiting.iter().take(n).cloned().collect()
    });
    read_sites(now, blocked, net, &|t, (state, note, candidates)| {
        with_slot(|s| {
            s.sites_done += 1;
            s.waiting.retain(|w| w.company_id != t.company_id);
            if let Some(row) = s.rows.iter_mut().find(|r| r.company_id == t.company_id) {
                (row.state, row.note, row.candidates) = (state, note, candidates);
            }
        });
    })
    .await;
    Ok(())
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
