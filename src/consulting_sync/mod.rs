//! コンサルKPI の夜の更新 (非公開リポジトリの `consulting_nightly.yml` → `fill_from_sheet.py`) を段ごとに移す。
//!
//! C1: CS_取引・CS_顧客・CS_担当履歴・CS_プロパティ履歴 (HubSpot の取引・会社・履歴から作る表)。
//! この段ではシートに書かない。`bin/consulting_sync` で書かずに作り、元の表と比べる。
//! 列・値の書き方は Python と同じ (`pyfmt`)。HubSpot は関所の背景の優先度で、読み取りだけ。

pub mod deals;
pub mod history;
pub mod pyfmt;
pub mod renewal;

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use chrono::NaiveDate;
use serde::Serialize;
use serde_json::{json, Value};

use self::deals::{DealRaw, DEAL_PROPS};
use crate::consulting_snapshot::stages::{self, PIPELINE_NOUHIN};
use crate::hubspot::{HubSpotClient, HubSpotError, RecordType};

/// 関所が混んで断ったときに投げ直す回数 (5 秒おき。最大 10 分)
const BUSY_RETRIES: u32 = 120;

/// 1 枚の表 (列の並びと行)
#[derive(Clone, Debug, Default, Serialize)]
pub struct Table {
    pub cols: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

impl Table {
    /// (列名, 値) の行から作る。列は全部の行に出てきた順 (Python の `write_tsv` と同じ)
    pub fn from_rows(rows: Vec<Vec<(&'static str, String)>>) -> Self {
        let mut cols: Vec<String> = Vec::new();
        for r in &rows {
            for (k, _) in r {
                if !cols.iter().any(|c| c == k) {
                    cols.push((*k).to_string());
                }
            }
        }
        let rows = rows
            .into_iter()
            .map(|r| {
                let m: HashMap<&str, String> = r.into_iter().collect();
                cols.iter()
                    .map(|c| m.get(c.as_str()).cloned().unwrap_or_default())
                    .collect()
            })
            .collect();
        Self { cols, rows }
    }
}

/// 履歴の 2 表のうち、前回の表から行を引き継ぐもの
pub const CARRIED_TABLES: [&str; 2] = ["CS_担当履歴", "CS_プロパティ履歴"];

/// 納品管理から外れた取引の履歴の行を、前回の表 (今のシート) から引き継ぐ。
///
/// Python は担当・プロパティの履歴を前回のファイルに足していくので、パイプラインから外れた取引の行も
/// 表に残り続ける。同じ表にするため、今の取引に無い取引の行を前回の並びのまま末尾に足す
/// (画面はこの 2 表を取引ごとに読み、取引の中の並びだけを使う)。足した行の数を返す。
pub fn carry_over(
    table: &mut Table,
    previous: &Table,
    current: &HashSet<&str>,
) -> Result<usize, String> {
    let Some(di) = previous.cols.iter().position(|c| c == "deal_id") else {
        return Err("前回の表に deal_id の列がありません".into());
    };
    let idx: Vec<Option<usize>> = table
        .cols
        .iter()
        .map(|c| previous.cols.iter().position(|p| p == c))
        .collect();
    let mut n = 0;
    for r in &previous.rows {
        let deal = r.get(di).map(String::as_str).unwrap_or("");
        if deal.is_empty() || current.contains(deal) {
            continue;
        }
        table.rows.push(
            idx.iter()
                .map(|i| i.and_then(|i| r.get(i).cloned()).unwrap_or_default())
                .collect(),
        );
        n += 1;
    }
    Ok(n)
}

#[derive(Debug, Default, Serialize)]
pub struct C1Outcome {
    pub tables: Vec<(String, Table)>,
    pub warnings: Vec<String>,
    pub hubspot_requests: u32,
    pub took_secs: u64,
    pub houjin_mismatch: usize,
    /// 前回の表から引き継いだ行 (表の名前, 行数)
    pub carried: Vec<(String, usize)>,
    pub despiked: usize,
}

struct Hs<'a> {
    client: &'a HubSpotClient,
    requests: u32,
}

impl Hs<'_> {
    async fn retry<T, F, Fut>(&mut self, mut f: F) -> Result<T, HubSpotError>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<T, HubSpotError>>,
    {
        for _ in 0..BUSY_RETRIES {
            self.requests += 1;
            match f().await {
                Err(HubSpotError::Busy) => tokio::time::sleep(Duration::from_secs(5)).await,
                other => return other,
            }
        }
        Err(HubSpotError::Busy)
    }
}

fn id_of(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// 納品管理パイプラインの取引を全部 (ID の昇順)
async fn fetch_deals(hs: &mut Hs<'_>) -> Result<Vec<DealRaw>, HubSpotError> {
    let fg = json!([{"filters": [{"propertyName": "pipeline", "operator": "EQ", "value": PIPELINE_NOUHIN}]}]);
    let client = hs.client;
    let mut out: Vec<DealRaw> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut after: Option<String> = None;
    loop {
        let mut body = json!({
            "filterGroups": fg,
            "properties": DEAL_PROPS,
            "limit": 200,
            "sorts": [{"propertyName": "hs_object_id", "direction": "ASCENDING"}],
        });
        if let Some(a) = &after {
            body["after"] = json!(a);
        }
        let j = hs.retry(|| client.search("deals", body.clone())).await?;
        let results = j
            .get("results")
            .and_then(Value::as_array)
            .ok_or_else(|| HubSpotError::Decode("search without results".into()))?;
        for r in results {
            let Some(id) = id_of(r.get("id")) else {
                continue;
            };
            if !seen.insert(id.clone()) {
                continue;
            }
            let props = r
                .get("properties")
                .and_then(Value::as_object)
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                        .collect()
                })
                .unwrap_or_default();
            out.push(DealRaw { id, props });
        }
        match id_of(j.pointer("/paging/next/after")) {
            Some(a) if !results.is_empty() => {
                if out.len() >= 9_800 {
                    return Err(HubSpotError::Decode(
                        "取引が 1 回の検索で取り切れる数を超えました".into(),
                    ));
                }
                after = Some(a)
            }
            _ => break,
        }
    }
    Ok(out)
}

/// C1 の 4 枚を作る (書かない)。`today` は打ち切りの基準日 (日本時間の今日)
/// `previous` は今のシートの履歴の 2 表 (`CARRIED_TABLES`)。無ければ外れた取引の行は引き継がない (警告を残す)。
pub async fn build_c1(
    client: &HubSpotClient,
    today: NaiveDate,
    previous: Option<&HashMap<String, Table>>,
) -> Result<C1Outcome, HubSpotError> {
    let started = Instant::now();
    let mut hs = Hs {
        client,
        requests: 0,
    };
    let mut out = C1Outcome::default();

    // ステージの表の突き合わせ (止めない)
    let pipes = hs.retry(|| client.deal_pipelines()).await?;
    let labels: Vec<(String, String)> = pipes
        .get("results")
        .and_then(Value::as_array)
        .and_then(|a| {
            a.iter()
                .find(|p| id_of(p.get("id")).as_deref() == Some(PIPELINE_NOUHIN))
        })
        .and_then(|p| p.get("stages").and_then(Value::as_array))
        .map(|a| {
            a.iter()
                .filter_map(|s| {
                    Some((
                        id_of(s.get("id"))?,
                        s.get("label")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    out.warnings.extend(stages::check_labels(&labels));

    let defs = hs
        .retry(|| client.property_definitions(RecordType::Deal))
        .await?;
    let enums = deals::enum_labels(&defs, &["contract_type", "ikou"]);
    drop(defs);

    let raw = fetch_deals(&mut hs).await?;
    let ids: Vec<String> = raw.iter().map(|d| d.id.clone()).collect();

    // 取引 → 会社、会社の名前と法人番号
    let assoc = hs
        .retry(|| client.batch_association_ids("deals", "companies", &ids))
        .await?;
    let mut cids: Vec<String> = assoc.values().flatten().cloned().collect();
    cids.sort();
    cids.dedup();
    let comps = hs
        .retry(|| client.batch_read("companies", &cids, &["name", "houjinnbanngou"]))
        .await?;
    let prop = |r: &crate::hubspot::HubSpotRecord, k: &str| {
        r.properties.get(k).cloned().flatten().unwrap_or_default()
    };
    let comp_houjin: HashMap<String, String> = comps
        .iter()
        .map(|r| (r.id.clone(), prop(r, "houjinnbanngou")))
        .collect();
    let comp_name: HashMap<String, String> = comps
        .iter()
        .map(|r| (r.id.clone(), prop(r, "name")))
        .collect();

    let (records, mismatch) = deals::build_records(&raw, &assoc, &comp_houjin, &enums, today);
    out.houjin_mismatch = mismatch;
    let customers = deals::build_customers(&records, &assoc, &comp_name);
    let deal_rows: Vec<Vec<(&'static str, String)>> =
        records.iter().map(|r| r.cells.clone()).collect();
    drop(records);
    drop(raw);

    // 担当者の名簿 (退職者も)
    let mut owners = HashMap::new();
    for archived in [false, true] {
        let mut after: Option<String> = None;
        loop {
            let a = after.clone();
            let page = hs
                .retry(|| client.owners_page(archived, a.as_deref()))
                .await?;
            history::add_owners(&page, archived, &mut owners);
            match id_of(page.pointer("/paging/next/after")) {
                Some(n) => after = Some(n),
                None => break,
            }
        }
    }

    // 履歴は 50 件ずつ読み、行にしてから捨てる (生の履歴を全部持たない)
    let mut hist_props = history::hist_props();
    hist_props.push(history::PROP_CONSULTANT);
    let mut owner_rows = Vec::new();
    let mut month_rows = Vec::new();
    for chunk in ids.chunks(50) {
        let recs = hs
            .retry(|| client.batch_read_with_history("deals", chunk, &["dealname"], &hist_props))
            .await?;
        let map: HashMap<String, Value> = recs
            .into_iter()
            .filter_map(|r| Some((id_of(r.get("id"))?, r)))
            .collect();
        if map.len() != chunk.len() {
            return Err(HubSpotError::Decode(format!(
                "履歴を読めない取引があります ({}/{} 件)",
                map.len(),
                chunk.len()
            )));
        }
        owner_rows.extend(history::owner_rows(chunk, &map, &owners));
        let (m, fixed) = history::monthly_rows(chunk, &map);
        out.despiked += fixed;
        month_rows.extend(m);
    }

    out.tables = vec![
        ("CS_取引".into(), Table::from_rows(deal_rows)),
        ("CS_顧客".into(), Table::from_rows(customers)),
        ("CS_担当履歴".into(), Table::from_rows(owner_rows)),
        ("CS_プロパティ履歴".into(), Table::from_rows(month_rows)),
    ];
    let current: HashSet<&str> = ids.iter().map(String::as_str).collect();
    for (name, table) in out.tables.iter_mut() {
        if !CARRIED_TABLES.contains(&name.as_str()) {
            continue;
        }
        match previous.map(|p| p.get(name.as_str())) {
            Some(Some(prev)) => match carry_over(table, prev, &current) {
                Ok(n) => out.carried.push((name.clone(), n)),
                Err(e) => out
                    .warnings
                    .push(format!("{name}: {e}。外れた取引の行は引き継いでいません")),
            },
            Some(None) => out.warnings.push(format!(
                "{name}: 前回の表がありません。外れた取引の行は引き継いでいません"
            )),
            None => out.warnings.push(format!(
                "{name}: 前回の表を渡していないので、外れた取引の行は引き継いでいません"
            )),
        }
    }
    out.hubspot_requests = hs.requests;
    out.took_secs = started.elapsed().as_secs();
    Ok(out)
}
