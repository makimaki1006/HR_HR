//! `GET /api/crm/call-queue/list-segments` (リストの母数。従業員数の帯 × 担当者名の有無などで、
//! bpo_リクロジ と リクロジ受注管理_アポ前 の取引を数え、ステージの内訳と未済の残りを出す)。
//!
//! 定義 (2026-12-10 ユーザー決定):
//! - 担当者名あり = 取引の「担当者名」(`tanntousya`) に値があり、「不明」「担当者」「採用担当」を含まない。
//! - 募集職種あり = 「募集職種（リストデータ）」(`syokusyu_risuto`) に文字がある (暫定)。
//! - 業種 = 「業種_大分類」(`gyoukai`) の文字をそのまま数える (表記の統一は後で)。
//! - 従業員数 = 「企業全体人数（従業員数）」(`kigyouzentaininzuu`)。
//!
//! 読み方: 2 つのパイプラインの取引を全部 (2026-12-10 時点で約 27 万件) Search で ID 順に 200 件ずつ読み、
//! 数えるのに要る値だけをプロセス内に持つ (1 件 十数バイト)。保存はしない (ADR-006)。
//! 絞り込みと数えは持っている値から行い、HubSpot を呼ばない。
//! 読み直しは 1 時間に 1 回まで (要求が来たときだけ。読み直している間は前の結果を出す)。
//! HubSpot: 1 回の読み込みで Search 約 1,400 回 (Background。2 本並べて約 8〜15 分)。1 日に数回まで。
//! 単一インスタンス前提。

use std::sync::atomic::{AtomicU64, Ordering};

use super::*;

const PIPELINES: [&str; 2] = ["753186575", "default"];
const PAGE: u32 = 200;
/// 1 ページの一時的な失敗をやり直す回数 (10・20・…・60 秒あけて)
const PAGE_RETRIES: u32 = 8;
/// 前の読み込みから、この時間を過ぎた要求で読み直す
const STALE_AFTER: Duration = Duration::from_secs(60 * 60);
/// 「最新にする」で読み直せる間隔
const FRESH_MIN: Duration = Duration::from_secs(10 * 60);
/// 失敗したあと読み直さない時間
const FAILED_WAIT: Duration = Duration::from_secs(60);
/// 1 回の読み込みの上限 (関所の待ちを含む)
const JOB_DEADLINE: Duration = Duration::from_secs(40 * 60);
const MAX_INDUSTRY_CHARS: usize = 100;

const PROPS: &[&str] = &[
    "dealstage",
    "pipeline",
    "kigyouzentaininzuu",
    "tanntousya",
    "syokusyu_risuto",
    "gyoukai",
    "hs_object_source",
    "hs_object_source_detail_1",
];

/// 取り込み (`hs_object_source` = IMPORT) の名前の末尾に HubSpot が付ける「 (31-40)」のような分割の印を外す
fn import_name(source: Option<&str>, detail: Option<&str>) -> String {
    if source != Some("IMPORT") {
        return String::new();
    }
    let t = detail.unwrap_or("").trim();
    match t.rfind(" (") {
        Some(i)
            if t.ends_with(')')
                && t[i + 2..t.len() - 1]
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == '-') =>
        {
            t[..i].trim().to_string()
        }
        _ => t.to_string(),
    }
}

/// 専用 PC のスクレイピングから取り込んだ取引の取り込み名の頭
const SCRAPE_PREFIX: &str = "新規リード_";
/// 取り込みの絞り込みで「スクレイピングの新規リード (全部)」を表す値
const SOURCE_SCRAPE: &str = "__scrape__";

/// 従業員数の帯 (表の行の並び)
const BANDS: &[(&str, &str)] = &[
    ("10_29", "10〜29名"),
    ("30_99", "30〜99名"),
    ("100_299", "100〜299名"),
    ("300_499", "300〜499名"),
    ("500_999", "500〜999名"),
    ("1000_4999", "1000〜4999名"),
    ("5000_", "5000名〜"),
    ("lt10", "10名未満"),
    ("none", "従業員数なし"),
];

fn band_of(emp: Option<f64>) -> u8 {
    match emp {
        None => 8,
        Some(n) if n < 10.0 => 7,
        Some(n) if n < 30.0 => 0,
        Some(n) if n < 100.0 => 1,
        Some(n) if n < 300.0 => 2,
        Some(n) if n < 500.0 => 3,
        Some(n) if n < 1000.0 => 4,
        Some(n) if n < 5000.0 => 5,
        Some(_) => 6,
    }
}

/// 担当者名あり (値があり、「不明」「担当者」「採用担当」を含まない)
pub(super) fn has_person_name(v: Option<&str>) -> bool {
    let t = v.map(str::trim).unwrap_or("");
    !t.is_empty() && !["不明", "担当者", "採用担当"].iter().any(|w| t.contains(w))
}

fn has_text(v: Option<&str>) -> bool {
    v.is_some_and(|s| !s.trim().is_empty())
}

#[derive(Clone, Copy)]
struct Row {
    pipeline: u8,
    stage: u32,
    band: u8,
    name: bool,
    job: bool,
    /// 0 = 業種なし
    industry: u32,
    /// 0 = 取り込みでない
    source: u32,
}

struct Snapshot {
    rows: Vec<Row>,
    stages: Vec<String>,
    /// 先頭は "" (業種なし)
    industries: Vec<String>,
    /// 先頭は "" (取り込みでない)
    sources: Vec<String>,
    built_at: DateTime<Utc>,
}

#[derive(Default)]
struct Interner {
    map: HashMap<String, u32>,
    list: Vec<String>,
}

impl Interner {
    fn with_empty() -> Self {
        let mut s = Self::default();
        s.id("");
        s
    }
    fn id(&mut self, v: &str) -> u32 {
        if let Some(&i) = self.map.get(v) {
            return i;
        }
        let i = self.list.len() as u32;
        self.list.push(v.to_string());
        self.map.insert(v.to_string(), i);
        i
    }
}

#[derive(Default)]
struct Slot {
    snap: Option<Arc<Snapshot>>,
    loading: bool,
    started: Option<Instant>,
    failed_at: Option<Instant>,
}

/// 読み込んだ取引 (プロセス内。単一インスタンス前提)
pub struct SegmentStore {
    slot: Mutex<Slot>,
    read: AtomicU64,
    expected: AtomicU64,
}

impl SegmentStore {
    pub fn new() -> Self {
        Self {
            slot: Mutex::new(Slot::default()),
            read: AtomicU64::new(0),
            expected: AtomicU64::new(0),
        }
    }
}

impl Default for SegmentStore {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Serialize, TS)]
pub struct ListSegmentStage {
    pub id: String,
    pub label: String,
    /// 表示名に「未済」を含む
    pub unconsumed: bool,
}

#[derive(Debug, Clone, Serialize, TS)]
pub struct ListSegmentRow {
    pub key: String,
    pub label: String,
    pub total: u32,
    /// 未済のステージにいる件数
    pub unconsumed: u32,
    /// `stages` と同じ並びの件数
    pub by_stage: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, TS)]
pub struct ListSegmentPipeline {
    pub id: String,
    pub label: String,
    pub stages: Vec<ListSegmentStage>,
    /// 30〜299名の合計 (常に見る行)
    pub focus: ListSegmentRow,
    /// 帯ごと (`BANDS` の順)
    pub rows: Vec<ListSegmentRow>,
    /// 全部の帯の合計
    pub all: ListSegmentRow,
}

#[derive(Debug, Clone, Serialize, TS)]
pub struct ListSegmentIndustry {
    pub value: String,
    /// 2 つのパイプラインの取引のうち、この業種の件数 (絞り込み前)
    pub count: u32,
}

#[derive(Debug, Clone, Serialize, TS)]
pub struct ListSegmentSource {
    /// 絞り込みに渡す値 (`__scrape__` = スクレイピングの新規リードの全部)
    pub value: String,
    pub label: String,
    /// 2 つのパイプラインの取引のうち、この取り込みの件数 (絞り込み前)
    pub count: u32,
}

#[derive(Debug, Clone, Serialize, TS)]
pub struct ListSegmentsResponse {
    /// `ready` / `loading` / `failed`
    pub status: String,
    pub pipelines: Vec<ListSegmentPipeline>,
    pub industries: Vec<ListSegmentIndustry>,
    /// 取り込みの選択肢 (件数の多い順。先頭はスクレイピングの新規リードの全部)
    pub sources: Vec<ListSegmentSource>,
    /// 集計した時点
    pub built_at: Option<String>,
    /// 裏で読み直している
    pub refreshing: bool,
    /// 読み込み中の進み具合 (読んだ件数 / 見込みの件数)
    pub progress_read: u32,
    pub progress_expected: u32,
    pub message: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tri {
    Has,
    None,
    Any,
}

fn tri(v: Option<&str>, default: Tri) -> Result<Tri, &'static str> {
    match v {
        None | Some("") => Ok(default),
        Some("has") => Ok(Tri::Has),
        Some("none") => Ok(Tri::None),
        Some("any") => Ok(Tri::Any),
        Some(_) => Err("invalid"),
    }
}

fn ok_tri(t: Tri, v: bool) -> bool {
    match t {
        Tri::Any => true,
        Tri::Has => v,
        Tri::None => !v,
    }
}

struct Filters {
    name: Tri,
    job: Tri,
    /// None = 問わない。Some("") = 業種なし
    industry: Option<String>,
    /// None = 問わない
    source: Option<String>,
}

fn parse_filters(raw: &str) -> Result<(Filters, bool), &'static str> {
    let url = reqwest::Url::parse(&format!("http://x/?{raw}")).map_err(|_| "query")?;
    let mut name = None;
    let mut job = None;
    let mut industry = None;
    let mut source = None;
    let mut fresh = false;
    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "name" => name = Some(v.to_string()),
            "job" => job = Some(v.to_string()),
            "industry" => {
                if v.chars().count() > MAX_INDUSTRY_CHARS {
                    return Err("industry");
                }
                industry = Some(v.to_string());
            }
            "industry_none" if v == "1" => industry = Some(String::new()),
            "source" => {
                if v.chars().count() > MAX_INDUSTRY_CHARS {
                    return Err("source");
                }
                if !v.is_empty() {
                    source = Some(v.to_string());
                }
            }
            "fresh" => fresh = v == "1",
            _ => return Err("query"),
        }
    }
    Ok((
        Filters {
            name: tri(name.as_deref(), Tri::Has).map_err(|_| "name")?,
            job: tri(job.as_deref(), Tri::Any).map_err(|_| "job")?,
            industry,
            source,
        },
        fresh,
    ))
}

pub(in crate::crm) async fn get_list_segments(
    session: Session,
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<Arc<CrmCtx>>,
    RawQuery(raw): RawQuery,
) -> Response {
    if let Err(denied) =
        rbac::authorize(&session, &state, &ctx.access, Some(RecordType::Deal)).await
    {
        return denied.into_response();
    }
    let (filters, fresh) = match parse_filters(raw.as_deref().unwrap_or("")) {
        Ok(v) => v,
        Err(name) => return bad_param(name),
    };
    let Some(client) = state.crm_hubspot() else {
        return error_json(StatusCode::SERVICE_UNAVAILABLE, "not_configured");
    };
    let defs =
        match tokio::time::timeout(CRM_REQUEST_DEADLINE, ctx.queue.pipeline_defs(&client)).await {
            Ok(Ok(d)) => d,
            Ok(Err(e)) => return hubspot_error_response(&e),
            Err(_) => return timeout_response(),
        };
    let store = &ctx.queue.segments;
    let (snap, refreshing, failed) = {
        let mut slot = store.slot.lock().expect("segment store");
        let age_ok = |s: &Snapshot| {
            let age = (Utc::now() - s.built_at).to_std().unwrap_or_default();
            if fresh {
                age < FRESH_MIN
            } else {
                age < STALE_AFTER
            }
        };
        let need = slot.snap.as_deref().is_none_or(|s| !age_ok(s));
        let waiting = slot.failed_at.is_some_and(|t| t.elapsed() < FAILED_WAIT);
        if need && !slot.loading && !waiting {
            slot.loading = true;
            slot.started = Some(Instant::now());
            let ctx2 = ctx.clone();
            let bg = client.background();
            tokio::spawn(async move {
                let store = &ctx2.queue.segments;
                store.read.store(0, Ordering::Relaxed);
                store.expected.store(0, Ordering::Relaxed);
                let res = tokio::time::timeout(JOB_DEADLINE, build(&bg, store)).await;
                let mut slot = store.slot.lock().expect("segment store");
                slot.loading = false;
                match res {
                    Ok(Ok(snap)) => {
                        tracing::info!(rows = snap.rows.len(), "list segments built");
                        slot.snap = Some(Arc::new(snap));
                        slot.failed_at = None;
                    }
                    Ok(Err(e)) => {
                        tracing::warn!(error_kind = e.error_kind(), "list segments failed");
                        slot.failed_at = Some(Instant::now());
                    }
                    Err(_) => {
                        tracing::warn!("list segments timed out");
                        slot.failed_at = Some(Instant::now());
                    }
                }
            });
        }
        (
            slot.snap.clone(),
            slot.loading,
            slot.failed_at.is_some() && !slot.loading,
        )
    };
    let progress = (
        u32::try_from(store.read.load(Ordering::Relaxed)).unwrap_or(u32::MAX),
        u32::try_from(store.expected.load(Ordering::Relaxed)).unwrap_or(u32::MAX),
    );
    let resp = match snap {
        Some(s) => {
            let mut r = tally(&s, &defs, &filters);
            r.refreshing = refreshing;
            if failed {
                r.message =
                    Some("最新の読み直しに失敗したため、前の集計を出しています。".to_string());
            }
            r
        }
        None => ListSegmentsResponse {
            status: if refreshing { "loading" } else { "failed" }.to_string(),
            pipelines: Vec::new(),
            industries: Vec::new(),
            sources: Vec::new(),
            built_at: None,
            refreshing,
            progress_read: progress.0,
            progress_expected: progress.1,
            message: (!refreshing).then(|| {
                "HubSpot から読めませんでした。1 分ほど待ってから開き直してください。".to_string()
            }),
        },
    };
    Json(resp).into_response()
}

/// 2 つのパイプラインの取引を全部読む (2 本並べる)
async fn build(client: &HubSpotClient, store: &SegmentStore) -> Result<Snapshot, HubSpotError> {
    let (a, b) = tokio::join!(
        read_pipeline(client, store, PIPELINES[0]),
        read_pipeline(client, store, PIPELINES[1])
    );
    let mut stages = Interner::default();
    let mut industries = Interner::with_empty();
    let mut sources = Interner::with_empty();
    let mut rows = Vec::new();
    for (pi, list) in [a?, b?].into_iter().enumerate() {
        rows.reserve(list.len());
        for d in list {
            rows.push(Row {
                pipeline: pi as u8,
                stage: stages.id(&d.stage),
                band: band_of(d.emp),
                name: d.name,
                job: d.job,
                industry: industries.id(d.industry.trim()),
                source: sources.id(&d.source),
            });
        }
    }
    Ok(Snapshot {
        rows,
        stages: stages.list,
        industries: industries.list,
        sources: sources.list,
        built_at: Utc::now(),
    })
}

struct RawDeal {
    stage: String,
    emp: Option<f64>,
    name: bool,
    job: bool,
    industry: String,
    source: String,
}

/// 1 つのパイプラインの取引を ID 順に読む (`hs_object_id > 前のページの最後` で、Search の 1 万件の上限を避ける)
async fn read_pipeline(
    client: &HubSpotClient,
    store: &SegmentStore,
    pipeline: &str,
) -> Result<Vec<RawDeal>, HubSpotError> {
    let mut out = Vec::new();
    let mut last: Option<String> = None;
    let mut first = true;
    loop {
        let mut fs = vec![f_op("pipeline", "EQ", pipeline)];
        if let Some(l) = &last {
            fs.push(f_op("hs_object_id", "GT", l));
        }
        let body = json!({
            "filterGroups": [{ "filters": fs }],
            "sorts": [{ "propertyName": "hs_object_id", "direction": "ASCENDING" }],
            "properties": PROPS,
            "limit": PAGE,
        });
        // 一時的な失敗 (関所の混雑・429・5xx など) はそのページだけやり直す (読み込み全体を捨てない)
        let mut attempt = 0u32;
        let v = loop {
            match client.search("deals", body.clone()).await {
                Ok(v) => break v,
                Err(e) if e.is_transient() && attempt < PAGE_RETRIES => {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_secs(u64::from(attempt.min(6)) * 10)).await;
                }
                Err(e) => return Err(e),
            }
        };
        if first {
            let total = v.get("total").and_then(Value::as_u64).unwrap_or(0);
            store.expected.fetch_add(total, Ordering::Relaxed);
            first = false;
        }
        let results = v
            .get("results")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let n = results.len();
        for d in &results {
            if let Some(id) = d.get("id").and_then(Value::as_str) {
                last = Some(id.to_string());
            }
            if last
                .as_deref()
                .is_some_and(crate::flow::practice::exclude::is_out)
            {
                continue;
            }
            let p = |k: &str| {
                d.pointer(&format!("/properties/{k}"))
                    .and_then(Value::as_str)
            };
            // 読んでいる間に別のパイプラインへ移った取引は数えない
            if p("pipeline") != Some(pipeline) {
                continue;
            }
            out.push(RawDeal {
                stage: p("dealstage").unwrap_or("").to_string(),
                emp: p("kigyouzentaininzuu").and_then(|s| s.trim().parse::<f64>().ok()),
                name: has_person_name(p("tanntousya")),
                job: has_text(p("syokusyu_risuto")),
                industry: p("gyoukai").unwrap_or("").to_string(),
                source: import_name(p("hs_object_source"), p("hs_object_source_detail_1")),
            });
        }
        store.read.fetch_add(n as u64, Ordering::Relaxed);
        if n < PAGE as usize || last.is_none() {
            break;
        }
    }
    Ok(out)
}

fn empty_row(key: &str, label: &str, n: usize) -> ListSegmentRow {
    ListSegmentRow {
        key: key.to_string(),
        label: label.to_string(),
        total: 0,
        unconsumed: 0,
        by_stage: vec![0; n],
    }
}

/// 持っている値から数える (HubSpot を呼ばない)
fn tally(s: &Snapshot, defs: &[CrmPipeline], f: &Filters) -> ListSegmentsResponse {
    // パイプラインごとの段の並び (HubSpot の並び。定義に無い段は最後に「その他」)
    let mut out = Vec::new();
    // stage の intern 番号 → (パイプライン, 列)
    let mut col: Vec<Vec<Option<usize>>> = Vec::new();
    for pid in PIPELINES {
        let def = defs.iter().find(|d| d.id == pid);
        let mut stages: Vec<ListSegmentStage> = def
            .map(|d| {
                d.stages
                    .iter()
                    .map(|st| ListSegmentStage {
                        id: st.id.clone(),
                        label: st.label.clone(),
                        unconsumed: st.label.contains("未済"),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let other = stages.len();
        stages.push(ListSegmentStage {
            id: String::new(),
            label: "その他のステージ".to_string(),
            unconsumed: false,
        });
        let map: Vec<Option<usize>> = s
            .stages
            .iter()
            .map(|id| Some(stages.iter().position(|x| &x.id == id).unwrap_or(other)))
            .collect();
        col.push(map);
        let n = stages.len();
        out.push(ListSegmentPipeline {
            id: pid.to_string(),
            label: def
                .map(|d| d.label.clone())
                .unwrap_or_else(|| pid.to_string()),
            stages,
            focus: empty_row("30_299", "30〜299名", n),
            rows: BANDS.iter().map(|(k, l)| empty_row(k, l, n)).collect(),
            all: empty_row("all", "合計", n),
        });
    }
    let industry_id: Option<Option<u32>> = f.industry.as_ref().map(|v| {
        s.industries
            .iter()
            .position(|x| x == v.trim())
            .map(|i| i as u32)
    });
    let scrape: Vec<bool> = s
        .sources
        .iter()
        .map(|v| v.starts_with(SCRAPE_PREFIX))
        .collect();
    // None = 問わない。Some(None) = 当たる取り込みが無い
    let source_ok: Option<Option<Vec<bool>>> = f.source.as_ref().map(|v| {
        if v == SOURCE_SCRAPE {
            Some(scrape.clone())
        } else {
            s.sources
                .iter()
                .position(|x| x == v.trim())
                .map(|i| (0..s.sources.len()).map(|j| j == i).collect())
        }
    });
    let mut ind_count = vec![0u32; s.industries.len()];
    let mut src_count = vec![0u32; s.sources.len()];
    for r in &s.rows {
        ind_count[r.industry as usize] += 1;
        src_count[r.source as usize] += 1;
        match &source_ok {
            Some(None) => continue,
            Some(Some(m)) if !m[r.source as usize] => continue,
            _ => {}
        }
        if !ok_tri(f.name, r.name) || !ok_tri(f.job, r.job) {
            continue;
        }
        match industry_id {
            Some(None) => continue,
            Some(Some(i)) if i != r.industry => continue,
            _ => {}
        }
        let p = &mut out[r.pipeline as usize];
        let c = col[r.pipeline as usize][r.stage as usize].unwrap_or(p.stages.len() - 1);
        let un = p.stages[c].unconsumed;
        let add = |row: &mut ListSegmentRow| {
            row.total += 1;
            row.by_stage[c] += 1;
            if un {
                row.unconsumed += 1;
            }
        };
        add(&mut p.rows[r.band as usize]);
        add(&mut p.all);
        if (1..=2).contains(&r.band) {
            add(&mut p.focus);
        }
    }
    let mut industries: Vec<ListSegmentIndustry> = s
        .industries
        .iter()
        .zip(ind_count)
        .filter(|(_, c)| *c > 0)
        .map(|(v, c)| ListSegmentIndustry {
            value: v.clone(),
            count: c,
        })
        .collect();
    industries.sort_by(|a, b| b.count.cmp(&a.count).then(a.value.cmp(&b.value)));
    let mut sources: Vec<ListSegmentSource> = s
        .sources
        .iter()
        .zip(src_count.iter())
        .skip(1)
        .filter(|(_, c)| **c > 0)
        .map(|(v, c)| ListSegmentSource {
            value: v.clone(),
            label: v.clone(),
            count: *c,
        })
        .collect();
    sources.sort_by(|a, b| b.count.cmp(&a.count).then(a.value.cmp(&b.value)));
    let scraped: u32 = src_count
        .iter()
        .zip(&scrape)
        .filter(|(_, sc)| **sc)
        .map(|(c, _)| *c)
        .sum();
    if scraped > 0 {
        sources.insert(
            0,
            ListSegmentSource {
                value: SOURCE_SCRAPE.to_string(),
                label: "スクレイピングの新規リード（全部）".to_string(),
                count: scraped,
            },
        );
    }
    ListSegmentsResponse {
        status: "ready".to_string(),
        pipelines: out,
        industries,
        sources,
        built_at: Some(s.built_at.to_rfc3339_opts(SecondsFormat::Secs, true)),
        refreshing: false,
        progress_read: 0,
        progress_expected: 0,
        message: None,
    }
}
