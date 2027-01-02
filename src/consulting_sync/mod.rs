//! コンサルKPI の夜の更新 (非公開リポジトリの `consulting_nightly.yml` → `fill_from_sheet.py`) を段ごとに移す。
//!
//! C1: CS_取引・CS_顧客・CS_担当履歴・CS_プロパティ履歴 (HubSpot の取引・会社・履歴から作る表)。
//! この段ではシートに書かない。`bin/consulting_sync` で書かずに作り、元の表と比べる。
//! 列・値の書き方は Python と同じ (`pyfmt`)。HubSpot は関所の背景の優先度で、読み取りだけ。

pub mod ai;
pub mod call_summary;
pub mod calls;
pub mod deals;
pub mod extras;
#[cfg(test)]
pub(crate) mod fake_hubspot;
pub mod history;
pub mod mail;
pub mod mtg;
pub mod night_log;
pub mod nightly;
pub mod pyfmt;
pub mod renewal;
pub mod stages;
pub mod state;
pub mod writer;

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use chrono::NaiveDate;
use serde::Serialize;
use serde_json::{json, Value};

use self::deals::{DealRaw, DEAL_PROPS};
use self::stages::PIPELINE_NOUHIN;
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

/// 今の納品管理の取引に無い取引の履歴の行を、前回の表 (書き先のシートの今の中身) から引き継ぐ。
///
/// Python は担当・プロパティの履歴を前回のファイルに足していくので、今の取引に無くなった取引の行も
/// 表に残り続ける。無くなるのは、別の取引にまとめられた (古い ID が残る)・別のパイプラインへ移った・
/// 消された、のどれか。同じ表にするため、今の取引に無い取引の行を前回の並びのまま末尾に足す。
///
/// まとめられた取引は、ほぼ同じ履歴が古い ID と新しい ID の両方に残る (Python の表も同じ)。
/// 画面 (コンサルKPI・案件管理) はこの 2 表を今の CS_取引 にある取引 ID で引くので、古い ID の行は
/// 数に入らない。表を取引をまたいで足すと二重になる。足した行の数を返す。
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

/// 夜の更新の定時の回 (`nightly::run_once`) が組み立てている間だけ入る、匿名メモリの上限 (バイト。0 は見ない)
static ARMED_LIMIT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 組み立ての間だけ上限を入れ、手放したら外す
pub(crate) struct ArmedLimit;

impl ArmedLimit {
    pub(crate) fn new(limit: u64) -> Self {
        ARMED_LIMIT.store(limit, std::sync::atomic::Ordering::Relaxed);
        Self
    }
}

impl Drop for ArmedLimit {
    fn drop(&mut self) {
        ARMED_LIMIT.store(0, std::sync::atomic::Ordering::Relaxed);
    }
}

/// 待たずに一気に増える所 (2 秒おきの見張りが測れない所) の手前で呼ぶ。今の匿名メモリに `jump_mb` を足すと
/// 上限を超えるなら、(今の量, 上限) を返す。上限が入っていない回 (手元の道具・試験) と、測れない所 (Linux 以外) では None
pub fn near_limit(jump_mb: u64) -> Option<(u64, u64)> {
    let limit = ARMED_LIMIT.load(std::sync::atomic::Ordering::Relaxed);
    if limit == 0 {
        return None;
    }
    crate::mem_watch::trim_now();
    let (used, _) = mem_in_use()?;
    (used + (jump_mb << 20) > limit).then_some((used, limit))
}

/// 夜の更新が数えるメモリ: 匿名メモリと、一時ファイルが tmpfs のときに使う共有メモリ (cgroup の shmem)。
/// 一時ファイルが disk にあれば shmem はほぼ 0 なので、いつも足す。Linux 以外では None
pub fn mem_in_use() -> Option<(u64, &'static str)> {
    let (anon, place) = crate::mem_watch::anon_in_use()?;
    Some(match crate::mem_watch::shmem_in_use() {
        Some(sh) if place == "cgroup_anon" => (anon + sh, "cgroup_anon+shmem"),
        _ => (anon, place),
    })
}

/// 一時ファイルの置き場 (`std::env::temp_dir()`) の種類 (`/proc/mounts` の、一番長く一致する置き場の種類)。
/// 読めなければ None (Linux 以外)
pub fn temp_dir_fstype() -> Option<String> {
    let mounts = std::fs::read_to_string("/proc/mounts").ok()?;
    let dir = std::env::temp_dir();
    let dir = std::fs::canonicalize(&dir).unwrap_or(dir);
    fstype_of(&mounts, &dir.to_string_lossy())
}

fn fstype_of(mounts: &str, path: &str) -> Option<String> {
    mounts
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let _dev = it.next()?;
            let at = it.next()?.replace("\\040", " ");
            let ty = it.next()?;
            let inside = path == at
                || at == "/"
                || path.starts_with(&format!("{}/", at.trim_end_matches('/')));
            inside.then(|| (at.len(), ty.to_string()))
        })
        .max_by_key(|(n, _)| *n)
        .map(|(_, t)| t)
}

/// 段の中の区切り。測れる所 (Linux) では、その時点の匿名メモリを添えて info で出す
/// (Render のログで、夜の更新のどこで増えたかが分かる)。測れない所では debug
pub fn mark(name: &'static str) {
    // 夜の更新は専用のスレッドで動くので、ここで手放した分を OS に返してから測る (Linux の glibc のときだけ)
    crate::mem_watch::trim_now();
    match crate::mem_watch::anon_in_use() {
        Some((used, place)) => tracing::info!(
            target: "consulting_sync::mark",
            anon_mb = used >> 20,
            measured = place,
            "consulting sync: 区切り {name}"
        ),
        None => tracing::debug!(target: "consulting_sync::mark", "区切り {name}"),
    }
}

/// 前回の表 (書き先のシートの今の中身)。履歴の 2 表と、前回書いた行数 (`CS_メタ` の `行数:<表>`)。
#[derive(Debug, Default)]
pub struct Previous {
    pub tables: HashMap<String, Table>,
    pub recorded_rows: HashMap<String, usize>,
    /// `CS_日次状態` を読み解いた中身 (夜の更新が 1 回だけ読み解いて C3・C4 に渡す。無ければ各段が読み解く)
    pub artifacts: Option<std::sync::Arc<state::Arts>>,
}

impl Previous {
    /// `CS_メタ` (1 列目が項目、2 列目が値) から `行数:<表>` を読む
    pub fn read_meta(&mut self, meta: &Table) {
        for r in &meta.rows {
            let (Some(k), Some(v)) = (r.first(), r.get(1)) else {
                continue;
            };
            if let (Some(name), Ok(n)) = (k.strip_prefix("行数:"), v.trim().parse::<usize>()) {
                self.recorded_rows.insert(name.to_string(), n);
            }
        }
    }
}

/// 前回の表が、引き継ぎに使える形か。使えなければ理由を返す。
///
/// 今ある取引の行は毎回 HubSpot から作るので、前回の表から失われるのは今の取引に無い取引の行だけ。
/// ただし一度落ちると次の回でも戻らないので、表が無い・見出しだけ・途中まで・列が違うときは止める。
/// 途中までかは、読んだ行数と前回書いた行数 (`CS_メタ`) が同じかで見る。
pub fn check_previous(name: &str, cols: &[String], previous: &Previous) -> Result<(), String> {
    let Some(prev) = previous.tables.get(name) else {
        return Err(format!("{name}: 前回の表を読めていません"));
    };
    if prev.cols != cols {
        return Err(format!(
            "{name}: 前回の表の列が今の表と違います (前回 {} 列・今 {} 列)",
            prev.cols.len(),
            cols.len()
        ));
    }
    if prev.rows.is_empty() {
        return Err(format!("{name}: 前回の表に行がありません"));
    }
    match previous.recorded_rows.get(name) {
        None => Err(format!("{name}: 前回書いた行数が CS_メタ にありません")),
        Some(&n) if n != prev.rows.len() => Err(format!(
            "{name}: 前回の表が途中までしか読めていません ({} 行。前回書いたのは {n} 行)",
            prev.rows.len()
        )),
        Some(_) => Ok(()),
    }
}

/// 書く段に渡してよい表か (Python の `sheet_transaction.validate` と `finalize` の確かめ)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteKind {
    /// 毎回作り直す表。前回より 2 割を超えて減ったら止める
    Rebuilt,
    /// 前回の行を残して足す表。前回が 0 行で読めたとき・前回より減ったときは止める
    Appended,
    /// 前回の行を残して足す表のうち、前回が 0 行でもよいもの (担当交代)。減ったら止める
    Growing,
    /// 行が 0 でもよい表 (結び付け待ち)。列と前回の読み取りだけ見る
    Free,
}

/// `may_create`: 前回の表が無くてもよい (Python が新しく作るのを許している表)
pub fn write_ready(
    name: &str,
    new: &Table,
    previous: &Previous,
    kind: WriteKind,
    may_create: bool,
) -> Result<(), String> {
    let Some(prev) = previous.tables.get(name) else {
        return if may_create {
            Ok(())
        } else {
            Err(format!("{name}: 前回の表を読めていません"))
        };
    };
    if prev.cols != new.cols {
        return Err(format!(
            "{name}: 列の並びが前回と違います (前回 {} 列・今 {} 列)",
            prev.cols.len(),
            new.cols.len()
        ));
    }
    match previous.recorded_rows.get(name) {
        None => return Err(format!("{name}: 前回書いた行数が CS_メタ にありません")),
        Some(&n) if n != prev.rows.len() => {
            return Err(format!(
                "{name}: 前回の表が途中までしか読めていません ({} 行。前回書いたのは {n} 行)",
                prev.rows.len()
            ))
        }
        Some(_) => {}
    }
    let (old, now) = (prev.rows.len(), new.rows.len());
    match kind {
        WriteKind::Rebuilt if (now as f64) < old as f64 * 0.8 => Err(format!(
            "{name}: 前回より 2 割を超えて減りました ({old} → {now} 行)"
        )),
        WriteKind::Appended if old == 0 => Err(format!("{name}: 前回の表に行がありません")),
        WriteKind::Appended | WriteKind::Growing if now < old => Err(format!(
            "{name}: 前回の行を残して足す表なのに減りました ({old} → {now} 行)"
        )),
        _ => Ok(()),
    }
}

/// C1 が止まった理由
#[derive(Debug)]
pub enum C1Error {
    HubSpot(HubSpotError),
    /// 読み取りが足りない・前回の表が使えないなど。書かずに止める
    Stopped(String),
}

impl std::fmt::Display for C1Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::HubSpot(e) => write!(f, "HubSpot: {e}"),
            Self::Stopped(s) => write!(f, "{s}"),
        }
    }
}

impl std::error::Error for C1Error {}

impl From<HubSpotError> for C1Error {
    fn from(e: HubSpotError) -> Self {
        Self::HubSpot(e)
    }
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
    /// 書いてよい形か。前回の表を渡して確かめが通ったときだけ true (書く段はこれが true でなければ書かない)
    pub ready_to_write: bool,
    pub despiked: usize,
    /// 担当の変更履歴 (Python の `owner_history.json` と同じ形: owners / deals / history)。C4 が使う
    #[serde(skip)]
    pub owner_history: Value,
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
/// 検索の総数 (`total`) と取った数が違えば止める。0 件も止める。
async fn fetch_deals(hs: &mut Hs<'_>) -> Result<Vec<DealRaw>, C1Error> {
    let fg = json!([{"filters": [{"propertyName": "pipeline", "operator": "EQ", "value": PIPELINE_NOUHIN}]}]);
    let client = hs.client;
    let mut out: Vec<DealRaw> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut after: Option<String> = None;
    let mut total: Option<u64> = None;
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
        if total.is_none() {
            total = j.get("total").and_then(Value::as_u64);
        }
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
                    return Err(C1Error::Stopped(
                        "取引が 1 回の検索で取り切れる数を超えました".into(),
                    ));
                }
                after = Some(a)
            }
            _ => break,
        }
    }
    if out.is_empty() {
        return Err(C1Error::Stopped("HubSpot が取引を 0 件と返しました".into()));
    }
    match total {
        Some(t) if t == out.len() as u64 => {
            // 総数と照らした後に外す (先に外すと「取り切れない」と読む)
            out.retain(|d| !crate::flow::practice::exclude::is_out(&d.id));
            Ok(out)
        }
        Some(t) => Err(C1Error::Stopped(format!(
            "取引を取り切れませんでした (検索の総数 {t}・取れた数 {})",
            out.len()
        ))),
        None => Err(C1Error::Stopped("検索の応答に総数がありません".into())),
    }
}

/// 取引の数が前回書いた数 (`CS_メタ` の `行数:CS_取引`) より 2 割を超えて減っていたら止める (Python と同じ線)
fn check_deal_count(n: usize, previous: Option<&Previous>) -> Result<(), C1Error> {
    let Some(prev) = previous.and_then(|p| p.recorded_rows.get("CS_取引").copied()) else {
        return Ok(());
    };
    if prev >= 20 && n * 10 < prev * 8 {
        return Err(C1Error::Stopped(format!(
            "取引が前回より大きく減っています (前回 {prev}・今 {n})"
        )));
    }
    Ok(())
}

/// C1 の 4 枚を作る (書かない)。`today` は打ち切りの基準日 (日本時間の今日)
/// `previous` は今のシートの履歴の 2 表 (`CARRIED_TABLES`)。無ければ外れた取引の行は引き継がない (警告を残す)。
pub async fn build_c1(
    client: &HubSpotClient,
    today: NaiveDate,
    previous: Option<&Previous>,
) -> Result<C1Outcome, C1Error> {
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
    check_deal_count(raw.len(), previous)?;
    let ids: Vec<String> = raw.iter().map(|d| d.id.clone()).collect();

    // 取引 → 会社、会社の名前と法人番号。一部だけ読めた関連・会社で表を作らない
    let assoc = hs
        .retry(|| client.batch_association_ids_strict("deals", "companies", &ids))
        .await?;
    let mut cids: Vec<String> = assoc.values().flatten().cloned().collect();
    cids.sort();
    cids.dedup();
    let comps = hs
        .retry(|| client.batch_read("companies", &cids, &["name", "houjinnbanngou"]))
        .await?;
    let got: HashSet<&str> = comps.iter().map(|r| r.id.as_str()).collect();
    let missing = cids.iter().filter(|c| !got.contains(c.as_str())).count();
    if missing > 0 {
        return Err(C1Error::Stopped(format!(
            "関連する会社を読めませんでした ({missing} 件)"
        )));
    }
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
    let raw_brief: Vec<(String, [String; 4])> = raw
        .iter()
        .map(|d| {
            let p = |k: &str| d.props.get(k).cloned().unwrap_or_default();
            (
                d.id.clone(),
                [
                    p("dealname"),
                    p("hubspot_owner_id"),
                    p("createdate"),
                    p("closedate"),
                ],
            )
        })
        .collect();
    drop(raw);

    // 担当者の名簿 (退職者も)
    let mut owners = HashMap::new();
    let mut owner_order: Vec<String> = Vec::new();
    for archived in [false, true] {
        let mut after: Option<String> = None;
        loop {
            let a = after.clone();
            let page = hs
                .retry(|| client.owners_page(archived, a.as_deref()))
                .await?;
            for o in page
                .get("results")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(id) = id_of(o.get("id")) {
                    if !owners.contains_key(&id) {
                        owner_order.push(id);
                    }
                }
            }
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
    let mut consultant_now: HashMap<String, String> = HashMap::new();
    let mut consultant_hist = serde_json::Map::new();
    for chunk in ids.chunks(50) {
        let recs = hs
            .retry(|| {
                client.batch_read_with_history(
                    "deals",
                    chunk,
                    &["dealname", history::PROP_CONSULTANT],
                    &hist_props,
                )
            })
            .await?;
        let map: HashMap<String, Value> = recs
            .into_iter()
            .filter_map(|r| Some((id_of(r.get("id"))?, r)))
            .collect();
        // 件数でなく ID で確かめる。読んでいる間にまとめられた取引は、古い ID で聞くと
        // 新しい ID の取引が返り、件数は合ってもその取引の履歴が抜ける
        let lost = chunk.iter().filter(|id| !map.contains_key(*id)).count();
        if lost > 0 {
            return Err(C1Error::Stopped(format!(
                "履歴を読めない取引があります ({lost} 件。読んでいる間にまとめられた取引かもしれません)"
            )));
        }
        owner_rows.extend(history::owner_rows(chunk, &map, &owners));
        for (id, rec) in &map {
            consultant_now.insert(
                id.clone(),
                rec.pointer(&format!("/properties/{}", history::PROP_CONSULTANT))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            );
            let rows: Vec<Value> = rec
                .pointer(&format!("/propertiesWithHistory/{}", history::PROP_CONSULTANT))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|h| {
                    let s = |k: &str| match h.get(k) {
                        Some(Value::String(s)) => s.clone(),
                        Some(Value::Null) | None => String::new(),
                        Some(v) => v.to_string(),
                    };
                    json!({"timestamp": s("timestamp"), "value": s("value"), "sourceType": s("sourceType")})
                })
                .collect();
            consultant_hist.insert(id.clone(), json!({ history::PROP_CONSULTANT: rows }));
        }
        let (m, fixed) = history::monthly_rows(chunk, &map);
        out.despiked += fixed;
        month_rows.extend(m);
    }

    let mut oh_deals = serde_json::Map::new();
    for (id, [name, owner, created, closed]) in raw_brief {
        oh_deals.insert(
            id.clone(),
            json!({
                "deal_id": id,
                "dealname": name,
                "consultant_now": consultant_now.get(&id).cloned().unwrap_or_default(),
                "owner_id_now": owner,
                "createdate": created,
                "closedate": closed,
            }),
        );
    }
    let mut oh_owners = serde_json::Map::new();
    for (id, o) in owner_order
        .iter()
        .filter_map(|i| owners.get(i).map(|o| (i, o)))
    {
        oh_owners.insert(
            id.clone(),
            json!({"name": o.name, "email": o.email, "archived": o.archived}),
        );
    }
    out.owner_history = json!({"owners": oh_owners, "deals": oh_deals, "history": consultant_hist});
    out.tables = vec![
        ("CS_取引".into(), Table::from_rows(deal_rows)),
        ("CS_顧客".into(), Table::from_rows(customers)),
        ("CS_担当履歴".into(), Table::from_rows(owner_rows)),
        ("CS_プロパティ履歴".into(), Table::from_rows(month_rows)),
    ];
    let current: HashSet<&str> = ids.iter().map(String::as_str).collect();
    // 前回の表を渡していれば、確かめが通らないときは止める。渡していなければ比べる用で、書いてよい形にしない
    out.ready_to_write = previous.is_some();
    for (name, table) in out.tables.iter_mut() {
        if !CARRIED_TABLES.contains(&name.as_str()) {
            continue;
        }
        let Some(prev) = previous else {
            out.warnings.push(format!(
                "{name}: 前回の表を渡していないので、今の取引に無い取引の行は引き継いでいません"
            ));
            continue;
        };
        check_previous(name, &table.cols, prev).map_err(C1Error::Stopped)?;
        let n =
            carry_over(table, &prev.tables[name.as_str()], &current).map_err(C1Error::Stopped)?;
        out.carried.push((name.clone(), n));
    }
    out.hubspot_requests = hs.requests;
    out.took_secs = started.elapsed().as_secs();
    Ok(out)
}

#[cfg(test)]
mod temp_fs_tests {
    #[test]
    fn 一時ファイルの置き場の種類は一番長く一致する所() {
        let m = "overlay / overlay rw 0 0\ntmpfs /tmp tmpfs rw 0 0\n/dev/x /data ext4 rw 0 0\n";
        assert_eq!(super::fstype_of(m, "/tmp").as_deref(), Some("tmpfs"));
        assert_eq!(super::fstype_of(m, "/tmp/a").as_deref(), Some("tmpfs"));
        assert_eq!(super::fstype_of(m, "/tmpx").as_deref(), Some("overlay"));
        assert_eq!(super::fstype_of(m, "/var/tmp").as_deref(), Some("overlay"));
    }
}
