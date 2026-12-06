//! 顧客の応募者管理シート (採用管理表) → HubSpot の応募 (0-421) の同期。
//! 顧客向け応募者画面の計画 (docs/architecture/customer-applicant-portal-plan.html) の段階 2。
//!
//! 流れ:
//! 1. 変わったシートを Drive の変更一覧で見つける (シートの枚数によらず 1 回。`google`)
//! 2. 採用管理表のタブを読み、読み替えの層でシートの書き方の違いをそろえる (`normalize`)
//! 3. 行と HubSpot の応募を電話番号・氏名で結び付け、シートを優先して差分を決める (`plan`)
//! 4. 新しく結び付いた行の応募 ID を、採用管理表の右端の隠し列に書く。差分を HubSpot に PATCH する (`worker`)
//!
//! 既定 OFF (`SHEET_SYNC_ENABLED=1` で動く)。`SHEET_SYNC_WRITE=1` が無い間は計画を作ってログに件数を出すだけで、
//! シートにも HubSpot にも書かない。対象は `SHEET_SYNC_SPREADSHEETS` に並べたシートだけ (数社で試す)。
//! **単一インスタンス前提** (他の worker と同じ)。

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde_json::{json, Value};

use crate::hubspot::{HubSpotClient, HubSpotError};

pub mod google;
pub mod normalize;
pub mod plan;
pub mod worker;

pub use worker::spawn_worker;

/// 一次対応_CS / 一次対応_BPO のパイプライン ID
pub const PIPELINE_CS: &str = "931728026";
pub const PIPELINE_BPO: &str = "t_3c8f8179ebedb62c890f1cf2c73ff9c8";

/// 応募のプロパティ (2026-12-04 ユーザー決定: 一次面接 → 面接予定日、二次面接 → 二次面接日時_実施、内定 → 内定日、入社 → 入社日)
pub const PROP_INTERVIEW1: &str = "mensetsuyoteibi";
pub const PROP_INTERVIEW2: &str = "nijimensetsubitoki_jisshi";
pub const PROP_OFFER: &str = "naiteinichi";
pub const PROP_JOIN: &str = "nyuushabi";
pub const PROP_PIPELINE: &str = "hs_pipeline";
pub const PROP_STAGE: &str = "hs_pipeline_stage";
/// 応募が転記されたシートの URL (外部バッチ `customer_sheet_sync.py` が書く)
pub const PROP_SHEET_URL: &str = "customer_sheet_url_synced";
const PROP_PHONE: &str = "denwabangou";
const PROP_NAME: &str = "ouboshashimei";
const PROP_APPLIED: &str = "yingmuri";
/// 氏名の読み (カナ) と年齢。氏名の表記が違うとき (ローマ字・カナ) の結び付けに使う。HubSpot には書かない
const PROP_KANA: &str = "ouboshashimei_kana";
const PROP_KANA_NORM: &str = "shimeikanaseikika";
const PROP_AGE: &str = "nenrei";

const READ_PROPS: [&str; 12] = [
    PROP_PHONE,
    PROP_NAME,
    PROP_APPLIED,
    PROP_KANA,
    PROP_KANA_NORM,
    PROP_AGE,
    PROP_PIPELINE,
    PROP_STAGE,
    PROP_INTERVIEW1,
    PROP_INTERVIEW2,
    PROP_OFFER,
    PROP_JOIN,
];

/// 顧客のシート用のサービスアカウントの鍵 (顧客向け応募者画面と同じ)
pub const ENV_SA_KEY: &str = crate::portal::sheets::ENV_CUSTOMER_KEY;

#[derive(Debug, Clone, PartialEq)]
pub struct SheetSyncConfig {
    pub enabled: bool,
    /// false の間は書かずに計画だけ作る
    pub write: bool,
    /// 変更一覧を見る間隔
    pub interval: Duration,
    /// 対象のスプレッドシート ID
    pub spreadsheets: Vec<String>,
    /// 1 分あたりに読むシートの枚数の上限 (1 枚 = 2 回)。既定 15 は案 (未合意): Sheets の読み取りの枠 60 回/分の半分ほど
    pub sheets_per_min: u32,
}

impl SheetSyncConfig {
    pub fn from_env() -> Self {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Self {
        let on = |k: &str| get(k).map(|v| v.trim() == "1").unwrap_or(false);
        let num = |k: &str, lo: u64, hi: u64, d: u64| {
            get(k)
                .and_then(|v| v.trim().parse::<u64>().ok())
                .map(|v| v.clamp(lo, hi))
                .unwrap_or(d)
        };
        let spreadsheets = get("SHEET_SYNC_SPREADSHEETS")
            .unwrap_or_default()
            .split([',', '\n', ' '])
            .map(str::trim)
            .filter(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            })
            .map(str::to_string)
            .collect();
        Self {
            enabled: on("SHEET_SYNC_ENABLED"),
            write: on("SHEET_SYNC_WRITE"),
            interval: Duration::from_secs(num("SHEET_SYNC_INTERVAL_SECS", 60, 3600, 300)),
            spreadsheets,
            sheets_per_min: num("SHEET_SYNC_SHEETS_PER_MIN", 1, 25, 15) as u32,
        }
    }
}

fn applicant_from(id: String, props: &HashMap<String, String>) -> plan::Applicant {
    let get = |k: &str| props.get(k).map(String::as_str).unwrap_or("");
    let mut reading_keys = Vec::new();
    for k in [PROP_NAME, PROP_KANA, PROP_KANA_NORM]
        .iter()
        .flat_map(|p| normalize::reading_keys(get(p)))
    {
        if !reading_keys.contains(&k) {
            reading_keys.push(k);
        }
    }
    plan::Applicant {
        name_key: normalize::name_key(get(PROP_NAME)),
        reading_keys,
        age: get(PROP_AGE)
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| (15.0..100.0).contains(n))
            .map(|n| n as u32),
        name_has_kanji: normalize::has_kanji(get(PROP_NAME)),
        phone_key: normalize::phone_key(get(PROP_PHONE)),
        applied: chrono::NaiveDate::parse_from_str(
            get(PROP_APPLIED).get(..10).unwrap_or(""),
            "%Y-%m-%d",
        )
        .ok(),
        id,
        props: props.clone(),
    }
}

/// シートに結び付く応募を集める: シートの URL を持つ応募 (Search) と、シートに ID が書かれた応募 (batch read)
pub async fn candidates(
    client: &HubSpotClient,
    spreadsheet: &str,
    written_ids: &HashSet<String>,
) -> Result<Vec<plan::Applicant>, HubSpotError> {
    let mut out: Vec<plan::Applicant> = Vec::new();
    let mut after: Option<String> = None;
    // 安全装置: 1 枚のシートで 2,000 件まで
    for _ in 0..20 {
        let mut body = json!({
            "filterGroups": [{ "filters": [{
                "propertyName": PROP_SHEET_URL, "operator": "CONTAINS_TOKEN", "value": format!("*{spreadsheet}*")
            }]}],
            "properties": READ_PROPS,
            "limit": 100,
        });
        if let Some(a) = &after {
            body["after"] = json!(a);
        }
        let v = client.search("0-421", body).await?;
        for r in v
            .get("results")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(id) = r.get("id").and_then(Value::as_str) else {
                continue;
            };
            let props: HashMap<String, String> = r
                .get("properties")
                .and_then(Value::as_object)
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                        .collect()
                })
                .unwrap_or_default();
            out.push(applicant_from(id.to_string(), &props));
        }
        after = v
            .pointer("/paging/next/after")
            .and_then(Value::as_str)
            .map(str::to_string);
        if after.is_none() {
            break;
        }
    }
    let have: HashSet<String> = out.iter().map(|a| a.id.clone()).collect();
    let missing: Vec<String> = written_ids
        .iter()
        .filter(|id| !have.contains(*id))
        .cloned()
        .collect();
    if !missing.is_empty() {
        for r in client.batch_read("0-421", &missing, &READ_PROPS).await? {
            let props: HashMap<String, String> = r
                .properties
                .into_iter()
                .filter_map(|(k, v)| v.map(|v| (k, v)))
                .collect();
            out.push(applicant_from(r.id, &props));
        }
    }
    Ok(out)
}

/// 1 枚のスプレッドシートの読み替え結果
#[derive(Debug, Default)]
pub struct Prepared {
    pub rows: Vec<normalize::SheetRow>,
    /// 読めたタブ (名前, 列の対応)
    pub layouts: Vec<(String, normalize::Layout)>,
    /// 対象外にしたタブ (名前, 理由)
    pub skipped: Vec<(String, normalize::LayoutError)>,
}

/// タブの表から行を読み替える。`today` (日本時間) は年の無い日付の年を決めるのに使う
pub fn prepare(tabs: &[(String, Vec<Vec<normalize::Cell>>)], today: chrono::NaiveDate) -> Prepared {
    let mut p = Prepared::default();
    for (title, grid) in tabs {
        match normalize::detect_layout(grid) {
            Ok(layout) => {
                p.rows
                    .extend(normalize::read_rows(title, grid, &layout, today));
                p.layouts.push((title.clone(), layout));
            }
            Err(e) => p.skipped.push((title.clone(), e)),
        }
    }
    p
}
