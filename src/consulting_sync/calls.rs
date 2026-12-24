//! C2: `CS_通話明細` を作る (書かない)。
//!
//! 元は非公開リポジトリの夜の更新の段 `calls` (前回の続きの日からの電話を HubSpot で日ごとに検索し、
//! 取引の側からも電話を引く) → `match-calls` (Zoom Phone の録音と番号・時刻で突き合わせ、取引ごとに並べる)
//! → `finalize` の通話明細の部分 (前回の表の行はそのまま残し、無かった (電話, 取引) の組だけ足す)。
//!
//! AI の段は使わない (`has_transcript` は文字起こしを取る AI の段で付くので、ここでは常に FALSE。C6 で扱う)。
//! 取引の表 (`CS_取引`) は C1 と同じ回に作ったものを使う。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use chrono::{DateTime, FixedOffset, NaiveDate, TimeZone, Utc};
use serde_json::{json, Value};

use super::stages::PIPELINE_NOUHIN;
use super::{check_previous, Previous, Table};
use crate::crm::talk_review::zoom::{ZoomClient, ZoomError};
use crate::hubspot::{HubSpotClient, HubSpotError};

pub const TABLE: &str = "CS_通話明細";
pub const STATE_TABLE: &str = "CS_日次状態";

/// 通話の読む項目 (Python の `fetch_consulting_calls.CALL_PROPS` と同じ)
const CALL_PROPS: [&str; 10] = [
    "hs_call_from_number",
    "hs_call_to_number",
    "hs_call_direction",
    "hs_call_duration",
    "hs_timestamp",
    "hubspot_owner_id",
    "hs_call_title",
    "hs_call_body",
    "hs_object_source",
    "hs_call_status",
];

/// 列 (Python の `link_calls_to_deals.row_of` の並び + `deal_id`)
pub const COLS: [&str; 11] = [
    "call_id",
    "ts",
    "via",
    "direction",
    "duration_sec",
    "owner_id",
    "owner",
    "recording_id",
    "handler",
    "has_transcript",
    "deal_id",
];

/// 時刻の許容幅 (秒)
const MATCH_TOLERANCE_SEC: f64 = 60.0;
/// HubSpot の isClosed=false だが意味は解約済のステージの名前
const CLOSED_IN_MEANING: &str = "解約済（充足）";
/// オプション契約 (HR_HR の cs_dashboard と同じ値)
const OPTION_KINDS: [&str; 6] = [
    "求人追加",
    "AirWork広告運用",
    "AirWork",
    "一次対応",
    "エントリーフォーム",
    "追加",
];
const OPTION_STAGES: [&str; 2] = ["1049738304", "1281526627"];
/// 「もともと本番の通話明細にあった行」の境界 (Python の `prior_contracts.EXISTING_ROWS_FROM`)
fn existing_rows_from() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 3, 23).expect("日付")
}
/// 前回の続きが無いときの開始日 (Python の `--since` の既定)
fn fallback_since() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 10, 7).expect("日付")
}

fn jst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).expect("日本時間")
}

/// C2 が止まった理由
#[derive(Debug)]
pub enum C2Error {
    HubSpot(HubSpotError),
    Zoom(String),
    Stopped(String),
}

impl std::fmt::Display for C2Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::HubSpot(e) => write!(f, "HubSpot: {e}"),
            Self::Zoom(e) => write!(f, "Zoom: {e}"),
            Self::Stopped(s) => write!(f, "{s}"),
        }
    }
}

impl std::error::Error for C2Error {}

impl From<HubSpotError> for C2Error {
    fn from(e: HubSpotError) -> Self {
        Self::HubSpot(e)
    }
}

/// C2 の結果
#[derive(Debug, Default, serde::Serialize)]
pub struct C2Outcome {
    /// 前回の表 + 足した行 (出力の JSON には入れない)
    #[serde(skip)]
    pub table: Table,
    /// 足した行 (`table` の末尾と同じ)
    pub added: Vec<Vec<String>>,
    /// 前回の表と比べる前の、この回に作った行 (突き合わせ用)
    pub built: Vec<Vec<String>>,
    /// 検索の開始日 (日本時間)
    pub since: String,
    pub warnings: Vec<String>,
    pub stats: BTreeMap<String, String>,
    pub hubspot_requests: u32,
    pub zoom_requests: u32,
    pub took_secs: u64,
    /// 前回の表の確かめが通ったか
    pub ready_to_write: bool,
}

/// 取引の表 (`CS_取引`) の 1 行のうち、ここで使う値
#[derive(Debug, Clone, Default)]
pub struct PDeal {
    pub id: String,
    pub name: String,
    pub stage: String,
    pub stage_label: String,
    pub owner: String,
    pub start_raw: String,
    pub end_raw: String,
    pub site: String,
    pub kind: String,
    pub active: bool,
}

impl PDeal {
    pub fn is_option(&self) -> bool {
        OPTION_KINDS.contains(&self.kind.as_str()) || OPTION_STAGES.contains(&self.stage.as_str())
    }
}

/// `CS_取引` の表から読む (並びはそのまま)
pub fn pdeals(t: &Table) -> Vec<PDeal> {
    let col = |n: &str| t.cols.iter().position(|c| c == n);
    let get = |r: &Vec<String>, i: Option<usize>| -> String {
        i.and_then(|i| r.get(i)).cloned().unwrap_or_default()
    };
    let (id, name, stage, label, owner, s, e, site, kind, active) = (
        col("deal_id"),
        col("dealname"),
        col("dealstage"),
        col("dealstage_label"),
        col("hubspot_owner_id"),
        col("contract_start_date"),
        col("contract_expiration_date"),
        col("kyoten_key"),
        col("contract_kind"),
        col("is_active"),
    );
    t.rows
        .iter()
        .map(|r| PDeal {
            id: get(r, id),
            name: get(r, name),
            stage: get(r, stage),
            stage_label: get(r, label),
            owner: get(r, owner),
            start_raw: get(r, s),
            end_raw: get(r, e),
            site: get(r, site).trim().to_string(),
            kind: get(r, kind),
            active: get(r, active).eq_ignore_ascii_case("true"),
        })
        .filter(|d| !d.id.is_empty())
        .collect()
}

/// 先頭 10 文字を日付として読む
fn date10(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s.get(..10)?, "%Y-%m-%d").ok()
}

/// 文字の先頭 10 文字 (Python の `str(x)[:10]`)
fn head10(s: &str) -> &str {
    match s.char_indices().nth(10) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// ISO の時刻を読む (`Z`・`+09:00`・小数秒)
fn parse_ts(ts: &str) -> Option<DateTime<FixedOffset>> {
    let s = ts.trim();
    if s.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(s)
        .ok()
        .or_else(|| DateTime::parse_from_rfc3339(&s.replace(' ', "T")).ok())
}

fn epoch(ts: &str) -> Option<f64> {
    parse_ts(ts).map(|t| t.timestamp_millis() as f64 / 1000.0)
}

/// 通話の時刻を日本時間の日付にする (Python の `call_date_jst`)
fn call_date_jst(ts: &str) -> Option<NaiveDate> {
    let s = ts.trim();
    if s.is_empty() {
        return None;
    }
    match parse_ts(s) {
        Some(t) => Some(t.with_timezone(&jst()).date_naive()),
        None => chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S")
            .ok()
            .map(|t| t.date())
            .or_else(|| date10(s)),
    }
}

/// 電話番号の末尾 8 桁
fn d8(s: &str) -> String {
    let digits: Vec<char> = s.chars().filter(char::is_ascii_digit).collect();
    let n = digits.len();
    digits[n.saturating_sub(8)..].iter().collect()
}

/// 付け直しの決まり (Python の `prior_contracts.AttachRule`。HR_HR の `contact_trend.rs` の AttachIndex と同じ)
struct AttachRule {
    site: HashMap<String, String>,
    span: HashMap<String, (NaiveDate, NaiveDate)>,
    by_site: HashMap<String, Vec<(String, NaiveDate, NaiveDate)>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Attach {
    Own,
    Moved,
    Ambiguous,
    Dropped,
}

impl AttachRule {
    fn new(deals: &[PDeal]) -> Self {
        let mut r = Self {
            site: HashMap::new(),
            span: HashMap::new(),
            by_site: HashMap::new(),
        };
        for d in deals {
            r.site.insert(d.id.clone(), d.site.clone());
        }
        for d in deals {
            if d.is_option() {
                continue;
            }
            if let (Some(s), Some(e)) = (date10(&d.start_raw), date10(&d.end_raw)) {
                if s <= e {
                    r.span.insert(d.id.clone(), (s, e));
                    if !d.site.is_empty() {
                        r.by_site
                            .entry(d.site.clone())
                            .or_default()
                            .push((d.id.clone(), s, e));
                    }
                }
            }
        }
        r
    }

    fn target(&self, deal: &str, day: NaiveDate) -> (Attach, Option<String>) {
        if let Some(&(s, e)) = self.span.get(deal) {
            if s <= day && day <= e {
                return (Attach::Own, Some(deal.to_string()));
            }
        }
        let k = self.site.get(deal).map(String::as_str).unwrap_or("");
        if k.is_empty() {
            return (Attach::Dropped, None);
        }
        let hit: Vec<&String> = self
            .by_site
            .get(k)
            .into_iter()
            .flatten()
            .filter(|(_, s, e)| *s <= day && day <= *e)
            .map(|(x, _, _)| x)
            .collect();
        match hit.len() {
            1 => (Attach::Moved, Some(hit[0].clone())),
            0 => (Attach::Dropped, None),
            _ => (Attach::Ambiguous, None),
        }
    }
}

/// 稼働中の本体案件 (オプション除外)
fn core_active(deals: &[PDeal]) -> HashSet<String> {
    deals
        .iter()
        .filter(|d| d.active && !d.is_option())
        .map(|d| d.id.clone())
        .collect()
}

/// 取引に付いた電話 1 件 (Python の `calls_all.json` の links の要素)
#[derive(Debug, Clone)]
struct Link {
    call_id: String,
    ts: String,
    via: &'static str,
}

/// 通話 1 件の項目 (null は無い扱い)
type Props = HashMap<String, String>;

fn props_of(p: &BTreeMap<String, Option<String>>) -> Props {
    p.iter()
        .filter_map(|(k, v)| Some((k.clone(), v.clone()?)))
        .collect()
}

/// 並びを保った ID → 値
struct Ordered<V> {
    keys: Vec<String>,
    map: HashMap<String, V>,
}

impl<V> Default for Ordered<V> {
    fn default() -> Self {
        Self {
            keys: Vec::new(),
            map: HashMap::new(),
        }
    }
}

impl<V> Ordered<V> {
    /// Python の `dict.update` と同じ (前からある鍵は位置を変えずに値を替える)
    fn insert(&mut self, k: String, v: V) {
        if !self.map.contains_key(&k) {
            self.keys.push(k.clone());
        }
        self.map.insert(k, v);
    }
    fn iter(&self) -> impl Iterator<Item = (&String, &V)> {
        self.keys.iter().map(|k| (k, &self.map[k]))
    }
}

/// Zoom の録音 (突き合わせに使う項目だけ)
#[derive(Debug, Clone)]
struct Rec {
    handler: String,
    direction: String,
}

/// 録音の索引 (Python の `ZoomIndex`)
#[derive(Default)]
struct ZoomIndex {
    by_id: HashMap<String, Rec>,
    idx: HashMap<String, Vec<(f64, String)>>,
}

impl ZoomIndex {
    fn add(&mut self, r: &Value) {
        let Some(rid) = r
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        if self.by_id.contains_key(rid) {
            return;
        }
        let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let ob = r
            .pointer("/outgoing_by/name")
            .and_then(Value::as_str)
            .unwrap_or("");
        let own = r
            .pointer("/owner/name")
            .and_then(Value::as_str)
            .unwrap_or("");
        let handler = if ob.is_empty() { own } else { ob }.to_string();
        let ep = epoch(&s("date_time"));
        self.by_id.insert(
            rid.to_string(),
            Rec {
                handler,
                direction: s("direction"),
            },
        );
        let Some(ep) = ep else { return };
        for f in ["caller_number", "callee_number"] {
            let key = d8(&s(f));
            if key.len() == 8 {
                self.idx.entry(key).or_default().push((ep, rid.to_string()));
            }
        }
    }

    fn sort(&mut self) {
        for v in self.idx.values_mut() {
            v.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        }
    }

    /// 番号の候補と時刻から、最も時刻の近い録音
    fn find(&self, numbers: &[&str], at: f64) -> Option<String> {
        let mut cands: Vec<(String, f64)> = Vec::new();
        let mut seen = HashSet::new();
        for n in numbers {
            let key = d8(n);
            if key.len() != 8 || !seen.insert(key.clone()) {
                continue;
            }
            let Some(arr) = self.idx.get(&key) else {
                continue;
            };
            let lo = arr.partition_point(|(e, _)| *e < at - MATCH_TOLERANCE_SEC);
            let hi = arr.partition_point(|(e, _)| *e <= at + MATCH_TOLERANCE_SEC);
            for (e, rid) in &arr[lo..hi] {
                match cands.iter_mut().find(|(r, _)| r == rid) {
                    Some(c) => c.1 = *e,
                    None => cands.push((rid.clone(), *e)),
                }
            }
        }
        let mut best: Option<&(String, f64)> = None;
        for c in &cands {
            if best.is_none_or(|b| (c.1 - at).abs() < (b.1 - at).abs()) {
                best = Some(c);
            }
        }
        best.map(|b| b.0.clone())
    }
}

/// HubSpot の呼び出しを数え、混雑 (`Busy`) のときだけ待って送り直す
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
        for _ in 0..20 {
            self.requests += 1;
            match f().await {
                Err(HubSpotError::Busy) => tokio::time::sleep(Duration::from_secs(5)).await,
                other => return other,
            }
        }
        Err(HubSpotError::Busy)
    }

    async fn assoc(
        &mut self,
        from: &str,
        to: &str,
        ids: &[String],
    ) -> Result<HashMap<String, Vec<String>>, HubSpotError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let c = self.client;
        self.retry(|| c.batch_association_ids_complete(from, to, ids))
            .await
    }
}

fn id_of(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v.dedup();
    v
}

/// 一括の読み取りで、頼んだ ID が全部返ったか (Python の夜の設定の `require_complete`)。
/// まとめられた取引は別の ID で返ることがあるので、ID で確かめる
fn complete(
    what: &str,
    ids: &[String],
    recs: &[crate::hubspot::HubSpotRecord],
) -> Result<(), C2Error> {
    let got: HashSet<&str> = recs.iter().map(|r| r.id.as_str()).collect();
    if ids.iter().any(|i| !got.contains(i.as_str())) {
        return Err(C2Error::Stopped(format!(
            "{what}の一括の読み取りで、頼んだ分の一部が返りませんでした"
        )));
    }
    Ok(())
}

/// 前回の続きの日 (Python の `nightly.window`)。`CS_日次状態` (gzip の JSON を base64 で分けた行) の
/// `through` と、読み直し待ちの取引の開始日から決める。表が無ければ既定の日
pub fn window_since(state: Option<&Table>) -> Result<NaiveDate, String> {
    let Some(t) = state.filter(|t| !t.rows.is_empty()) else {
        return Ok(fallback_since());
    };
    window_since_of(&super::state::decode(t)?)
}

/// `window_since` の、読み解いた状態から決める版 (同じ中身を何度も読み解かない)
pub fn window_since_of(st: &super::state::State) -> Result<NaiveDate, String> {
    window_since_from(
        &st.through,
        st.artifacts
            .get("consulting_dashboard/read_retry.json")
            .map(String::as_str),
    )
}

/// `window_since` の、どこまで読んだかと `read_retry.json` の中身から決める版
pub fn window_since_from(through: &str, read_retry: Option<&str>) -> Result<NaiveDate, String> {
    let through = DateTime::parse_from_rfc3339(through)
        .map_err(|_| format!("{STATE_TABLE}: 時刻が読めません"))?;
    let day = |d: i64| {
        (through - chrono::Duration::days(d))
            .with_timezone(&jst())
            .date_naive()
            .to_string()
    };
    let boundary = day(1);
    let floor = day(3);
    let mut oldest = boundary.clone();
    for since in retry_pending_from(read_retry)?.into_values() {
        if since < oldest {
            oldest = since;
        }
    }
    let w = boundary.min(floor.max(oldest));
    date10(&w).ok_or_else(|| format!("{STATE_TABLE}: 日付が読めません"))
}

/// 読み直し待ちの取引 (`read_retry.json` の `pending` から、持ち越しをやめた `retired` を除く)。
/// 取引 ID → 読み直す開始日。表が無ければ空
pub fn retry_pending(state: Option<&Table>) -> Result<BTreeMap<String, String>, String> {
    match state.filter(|t| !t.rows.is_empty()) {
        Some(t) => retry_pending_in(&super::state::decode(t)?),
        None => Ok(BTreeMap::new()),
    }
}

fn retry_pending_in(st: &super::state::State) -> Result<BTreeMap<String, String>, String> {
    retry_pending_from(
        st.artifacts
            .get("consulting_dashboard/read_retry.json")
            .map(String::as_str),
    )
}

fn retry_pending_from(rr: Option<&str>) -> Result<BTreeMap<String, String>, String> {
    let Some(rr) = rr else {
        return Ok(BTreeMap::new());
    };
    let v: Value =
        serde_json::from_str(rr).map_err(|_| "read_retry.json が読めません".to_string())?;
    let retired: HashSet<String> = v
        .get("retired")
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    Ok(v.get("pending")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(did, _)| !retired.contains(*did))
        .filter_map(|(did, since)| Some((did.clone(), since.as_str()?.to_string())))
        .collect())
}

/// C2 を作る (書かない)。`deals` は同じ回の C1 の `CS_取引`、`previous` は前回の表 (通話明細と `CS_メタ`)。
/// `consultant` は取引の今のコンサル担当 (取引 ID → owner ID)。`since` は検索の開始日 (日本時間)
pub async fn build_c2(
    client: &HubSpotClient,
    zoom: &ZoomClient,
    deals_table: &Table,
    previous: Option<&Previous>,
    since: NaiveDate,
    now: DateTime<Utc>,
) -> Result<C2Outcome, C2Error> {
    let started = Instant::now();
    let mut hs = Hs {
        client,
        requests: 0,
    };
    let mut out = C2Outcome {
        since: since.to_string(),
        ..Default::default()
    };
    let deals = pdeals(deals_table);
    if deals.is_empty() {
        return Err(C2Error::Stopped("取引の表がありません".into()));
    }
    let empty = Table::default();
    let old = match previous {
        Some(p) => {
            check_previous(TABLE, &COLS.map(String::from), p).map_err(C2Error::Stopped)?;
            out.ready_to_write = true;
            &p.tables[TABLE]
        }
        None => {
            out.warnings.push(format!(
                "{TABLE}: 前回の表を渡していないので、全部を新しい行として出します"
            ));
            &empty
        }
    };
    let now_jst = now.with_timezone(&jst());
    let today = now_jst.date_naive();

    // 1) 前回の続きの日からの電話を、日本時間の日ごとに検索 (1 日 1 万件の上限を超えないように)
    let mut objects: Ordered<Props> = Ordered::default();
    let mut day = since;
    while day <= today {
        let start = jst()
            .from_local_datetime(&day.and_hms_opt(0, 0, 0).expect("時刻"))
            .single()
            .expect("日本時間");
        let stop = (start + chrono::Duration::days(1)).min(now_jst);
        if start >= stop {
            break;
        }
        let mut after: Option<String> = None;
        let mut seen = HashSet::new();
        let mut day_total: Option<u64> = None;
        let mut day_ids: HashSet<String> = HashSet::new();
        loop {
            let mut body = json!({
                "filterGroups": [{"filters": [
                    {"propertyName": "hs_timestamp", "operator": "GTE", "value": start.timestamp_millis().to_string()},
                    {"propertyName": "hs_timestamp", "operator": "LT", "value": stop.timestamp_millis().to_string()}]}],
                "properties": CALL_PROPS,
                "limit": 100,
            });
            if let Some(a) = &after {
                body["after"] = json!(a);
            }
            let j = hs.retry(|| client.search("calls", body.clone())).await?;
            let Some(total) = j.get("total").and_then(Value::as_u64) else {
                return Err(C2Error::Stopped(format!(
                    "{day} の電話の検索の応答に総数がありません"
                )));
            };
            if total >= 10_000 {
                return Err(C2Error::Stopped(format!(
                    "{day} の電話が 1 万件を超えました"
                )));
            }
            day_total.get_or_insert(total);
            for r in j
                .get("results")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(id) = id_of(r.get("id")) {
                    day_ids.insert(id.clone());
                    let p = r
                        .get("properties")
                        .and_then(Value::as_object)
                        .map(|m| {
                            m.iter()
                                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                                .collect()
                        })
                        .unwrap_or_default();
                    objects.insert(id, p);
                }
            }
            match id_of(j.pointer("/paging/next/after")) {
                Some(a) => {
                    if !seen.insert(a.clone()) {
                        return Err(C2Error::Stopped(
                            "電話の検索の続きの位置が進みません".into(),
                        ));
                    }
                    after = Some(a);
                }
                None => break,
            }
        }
        // 途中までの応答で進まない (C1 の取引の検索と同じ確かめ)。読んでいる間に増えた分は多くてよい
        if (day_ids.len() as u64) < day_total.unwrap_or(0) {
            return Err(C2Error::Stopped(format!(
                "{day} の電話の検索が途中までしか返りませんでした"
            )));
        }
        day = day.succ_opt().expect("日付");
    }
    out.stats
        .insert("検索で見つけた電話".into(), objects.keys.len().to_string());

    // 2) 取引の側から電話を引く (後から取引に結び付いた電話)
    let by_id: HashMap<&str, &PDeal> = deals.iter().map(|d| (d.id.as_str(), d)).collect();
    let today_s = today.to_string();
    let tracked = sorted(
        deals
            .iter()
            .filter(|d| head10(&d.end_raw) >= today_s.as_str() && !head10(&d.start_raw).is_empty())
            .map(|d| d.id.clone())
            .collect(),
    );
    let direct = hs.assoc("deals", "calls", &tracked).await?;
    let contacts = hs.assoc("deals", "contacts", &tracked).await?;
    let contact_ids = sorted(contacts.values().flatten().cloned().collect());
    let contact_calls = hs.assoc("contacts", "calls", &contact_ids).await?;
    let companies = hs.assoc("deals", "companies", &tracked).await?;
    let mut deals_of: HashMap<String, HashSet<String>> = HashMap::new();
    for (d, cos) in &companies {
        for co in cos {
            deals_of.entry(co.clone()).or_default().insert(d.clone());
        }
    }
    let single = sorted(
        deals_of
            .iter()
            .filter(|(_, ds)| ds.len() == 1)
            .map(|(co, _)| co.clone())
            .collect(),
    );
    let company_calls = hs.assoc("companies", "calls", &single).await?;
    let mut pairs: HashSet<(String, String)> = HashSet::new();
    for (d, cs) in &direct {
        for c in cs {
            pairs.insert((c.clone(), d.clone()));
        }
    }
    for (d, ps) in &contacts {
        for p in ps {
            for c in contact_calls.get(p).into_iter().flatten() {
                pairs.insert((c.clone(), d.clone()));
            }
        }
    }
    let mut by_company: HashSet<(String, String)> = HashSet::new();
    for co in &single {
        let d = deals_of[co].iter().next().cloned().unwrap_or_default();
        for c in company_calls.get(co).into_iter().flatten() {
            by_company.insert((c.clone(), d.clone()));
        }
    }
    let ci = old.cols.iter().position(|c| c == "call_id");
    let sheet_calls: HashSet<&str> = old
        .rows
        .iter()
        .filter_map(|r| ci.and_then(|i| r.get(i)).map(String::as_str))
        .collect();
    let want = sorted(
        pairs
            .iter()
            .chain(by_company.iter())
            .map(|(c, _)| c.clone())
            .filter(|c| !sheet_calls.contains(c.as_str()) && !objects.map.contains_key(c))
            .collect(),
    );
    let mut found: Ordered<Props> = Ordered::default();
    for chunk in want.chunks(100) {
        let ids = chunk.to_vec();
        let recs = hs
            .retry(|| client.batch_read("calls", &ids, &CALL_PROPS))
            .await?;
        complete("電話", &ids, &recs)?;
        for r in recs {
            found.insert(r.id.clone(), props_of(&r.properties));
        }
    }
    // コンサル担当 (会社にだけ付いた電話を、その取引の担当がかけたときだけ足す)
    let consultant: HashMap<String, String> = {
        let mut m = HashMap::new();
        for chunk in tracked.chunks(100) {
            let ids = chunk.to_vec();
            let recs = hs
                .retry(|| client.batch_read("deals", &ids, &["consultant"]))
                .await?;
            complete("取引", &ids, &recs)?;
            for r in recs {
                if let Some(Some(v)) = r.properties.get("consultant") {
                    m.insert(r.id.clone(), v.clone());
                }
            }
        }
        m
    };
    let in_contract = |cid: &str, did: &str| -> bool {
        let ts = found
            .map
            .get(cid)
            .and_then(|p| p.get("hs_timestamp"))
            .map(String::as_str)
            .unwrap_or("");
        let start = by_id
            .get(did)
            .map(|d| head10(&d.start_raw).to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "9999".into());
        head10(ts) >= start.as_str()
    };
    let mut keep: HashSet<String> = pairs
        .iter()
        .filter(|(c, d)| found.map.contains_key(c) && in_contract(c, d))
        .map(|(c, _)| c.clone())
        .collect();
    let mut company_links: HashMap<String, HashSet<String>> = HashMap::new();
    for (c, d) in &by_company {
        let Some(p) = found.map.get(c) else { continue };
        if !in_contract(c, d) {
            continue;
        }
        let who = consultant
            .get(d)
            .filter(|s| !s.is_empty())
            .cloned()
            .or_else(|| {
                by_id
                    .get(d.as_str())
                    .map(|x| x.owner.clone())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| "-".into());
        if p.get("hubspot_owner_id").map(String::as_str).unwrap_or("") == who {
            company_links
                .entry(c.clone())
                .or_default()
                .insert(d.clone());
            keep.insert(c.clone());
        }
    }
    let mut n_backfill = 0;
    for (k, v) in found.iter() {
        if keep.contains(k) {
            objects.insert(k.clone(), v.clone());
            n_backfill += 1;
        }
    }
    out.stats
        .insert("取引の側から足した電話".into(), n_backfill.to_string());

    // 3) 電話 → 取引 (直接・担当者経由)
    let ids = objects.keys.clone();
    let direct2 = hs.assoc("calls", "deals", &ids).await?;
    let contacts2 = hs.assoc("calls", "contacts", &ids).await?;
    let c_ids = sorted(contacts2.values().flatten().cloned().collect());
    let c2d = hs.assoc("contacts", "deals", &c_ids).await?;
    let valid: HashSet<&str> = deals.iter().map(|d| d.id.as_str()).collect();
    let mut links: Ordered<Vec<Link>> = Ordered::default();
    for (cid, p) in objects.iter() {
        let d: HashSet<&String> = direct2.get(cid).into_iter().flatten().collect();
        let mut targets: HashSet<&String> = d.clone();
        for c in contacts2.get(cid).into_iter().flatten() {
            targets.extend(c2d.get(c).into_iter().flatten());
        }
        targets.extend(company_links.get(cid).into_iter().flatten());
        let mut targets: Vec<&String> = targets
            .into_iter()
            .filter(|t| valid.contains(t.as_str()))
            .collect();
        targets.sort();
        for did in targets {
            let link = Link {
                call_id: cid.clone(),
                ts: p.get("hs_timestamp").cloned().unwrap_or_default(),
                via: if d.contains(&did) { "deal" } else { "contact" },
            };
            match links.map.get_mut(did) {
                Some(v) => v.push(link),
                None => links.insert(did.clone(), vec![link]),
            }
        }
    }
    let linked: HashSet<&str> = links
        .map
        .values()
        .flatten()
        .map(|l| l.call_id.as_str())
        .collect();
    out.stats
        .insert("取引に結び付いた電話".into(), linked.len().to_string());

    // 4) 突き合わせる取引 (納品管理の稼働中 + 取引の表の稼働中の本体案件)
    let pipes = hs.retry(|| client.deal_pipelines()).await?;
    let stages: HashMap<String, (String, bool)> = pipes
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
                    let closed = match s.pointer("/metadata/isClosed") {
                        Some(Value::Bool(b)) => *b,
                        Some(Value::String(x)) => x.eq_ignore_ascii_case("true"),
                        _ => false,
                    };
                    Some((
                        id_of(s.get("id"))?,
                        (
                            s.get("label")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                            closed,
                        ),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    if stages.is_empty() {
        return Err(C2Error::Stopped(
            "納品管理のステージを読めませんでした".into(),
        ));
    }
    let mut targets: Vec<String> = Vec::new();
    let mut have: HashSet<String> = HashSet::new();
    let mut after: Option<String> = None;
    let mut deals_total: Option<u64> = None;
    loop {
        let mut body = json!({
            "filterGroups": [{"filters": [{"propertyName": "pipeline", "operator": "EQ", "value": PIPELINE_NOUHIN}]}],
            "properties": ["dealstage", "dealname", "hubspot_owner_id", "createdate", "closedate"],
            "limit": 200,
        });
        if let Some(a) = &after {
            body["after"] = json!(a);
        }
        let j = hs.retry(|| client.search("deals", body.clone())).await?;
        if after.is_none() {
            deals_total = j.get("total").and_then(Value::as_u64);
        }
        for r in j
            .get("results")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(id) = id_of(r.get("id")) else {
                continue;
            };
            if !have.insert(id.clone()) {
                continue;
            }
            let st = r
                .pointer("/properties/dealstage")
                .and_then(Value::as_str)
                .unwrap_or("");
            let (label, closed) = stages.get(st).cloned().unwrap_or_default();
            if !closed && label != CLOSED_IN_MEANING {
                targets.push(id);
            }
        }
        match id_of(j.pointer("/paging/next/after")) {
            Some(a) => after = Some(a),
            None => break,
        }
    }
    match deals_total {
        Some(n) if have.len() as u64 >= n && n > 0 => {}
        _ => {
            return Err(C2Error::Stopped(
                "納品管理の取引の検索が途中までしか返りませんでした".into(),
            ))
        }
    }
    // 足すのは、絞った取引に無い稼働中の本体案件 (基本料プランのように HubSpot では閉じたステージにいるものなど)
    let picked: HashSet<&String> = targets.iter().collect();
    let mut added: Vec<String> = core_active(&deals)
        .into_iter()
        .filter(|d| !picked.contains(d))
        .collect();
    added.sort();
    let added_set: HashSet<String> = added.iter().cloned().collect();
    targets.extend(added.iter().cloned());
    // 読み直し待ちの取引も足す (Python の `consulting_targets`: 対象の一覧にあるものだけ)
    let pending = match previous.and_then(|p| p.artifacts.as_ref()) {
        Some(a) => retry_pending_from(a.get("consulting_dashboard/read_retry.json").as_deref()),
        None => retry_pending(previous.and_then(|p| p.tables.get(STATE_TABLE))),
    }
    .map_err(C2Error::Stopped)?;
    let mut in_targets: HashSet<String> = targets.iter().cloned().collect();
    let mut from_retry = 0;
    for did in pending.keys() {
        if (have.contains(did) || added_set.contains(did)) && in_targets.insert(did.clone()) {
            targets.push(did.clone());
            from_retry += 1;
        }
    }
    targets.sort();
    out.stats
        .insert("読み直し待ちから足した取引".into(), from_retry.to_string());
    let target_set: HashSet<&str> = targets.iter().map(String::as_str).collect();
    out.stats
        .insert("突き合わせる取引".into(), targets.len().to_string());

    // 5) 期間 (Python の --months / --days と同じ)
    let days = (today - since).num_days() + 1;
    let lo = now.timestamp() as f64 - (days as f64 + 0.05 * 30.44) * 86_400.0;
    let mut calls_meta: HashSet<String> = HashSet::new();
    for did in &targets {
        for c in links.map.get(did).into_iter().flatten() {
            if c.ts.is_empty() {
                continue;
            }
            if epoch(&c.ts).is_some_and(|t| t >= lo) {
                calls_meta.insert(c.call_id.clone());
            }
        }
    }
    let rule = AttachRule::new(&deals);
    let active = core_active(&deals);
    let prior = prior_candidates(&deals, &links, &target_set, &rule, &active, lo);
    out.stats
        .insert("前の契約に付いた電話".into(), prior.len().to_string());

    // 6) Zoom の録音の一覧 (日本時間の日ごと)
    let mut index = ZoomIndex::default();
    let mut covered: HashSet<NaiveDate> = HashSet::new();
    let mut zoom_requests = 0u32;
    for i in 0..days {
        let d = (now_jst - chrono::Duration::days(i)).date_naive();
        let start = jst()
            .from_local_datetime(&d.and_hms_opt(0, 0, 0).expect("時刻"))
            .single()
            .expect("日本時間");
        let end = start + chrono::Duration::days(1);
        let from = start.with_timezone(&Utc).date_naive().to_string();
        let to = end.with_timezone(&Utc).date_naive().to_string();
        let mut recs = None;
        for attempt in 0..4 {
            zoom_requests += 1;
            match zoom.phone_recordings(&from, &to).await {
                Ok(r) => {
                    recs = Some(r);
                    break;
                }
                Err(ZoomError::Transient(_)) if attempt < 3 => {
                    tokio::time::sleep(Duration::from_secs(5 * (attempt + 1))).await
                }
                Err(e) => return Err(C2Error::Zoom(format!("{d} の録音を読めません: {e:?}"))),
            }
        }
        let recs = recs.ok_or_else(|| C2Error::Zoom(format!("{d} の録音を読めません")))?;
        let (s, e) = (start.timestamp() as f64, end.timestamp() as f64);
        let mut n = 0;
        for r in &recs {
            let Some(t) = r.get("date_time").and_then(Value::as_str).and_then(epoch) else {
                continue;
            };
            if s <= t && t < e {
                index.add(r);
                n += 1;
            }
        }
        if n > 0 {
            covered.insert(d);
        }
    }
    out.zoom_requests = zoom_requests;
    if covered.is_empty() {
        return Err(C2Error::Stopped("録音が 1 件も取れていません".into()));
    }
    index.sort();
    let mut pairs_rec: HashMap<String, String> = HashMap::new();
    let mut want_match: Vec<&String> = calls_meta.iter().chain(prior.keys()).collect();
    want_match.sort();
    want_match.dedup();
    for cid in want_match {
        let Some(p) = objects.map.get(cid) else {
            continue;
        };
        let ts = p.get("hs_timestamp").map(String::as_str).unwrap_or("");
        let (Some(at), Some(day)) = (epoch(ts), call_date_jst(ts)) else {
            continue;
        };
        if !covered.contains(&day) {
            continue;
        }
        let nums = [
            p.get("hs_call_from_number")
                .map(String::as_str)
                .unwrap_or(""),
            p.get("hs_call_to_number").map(String::as_str).unwrap_or(""),
        ];
        if let Some(rid) = index.find(&nums, at) {
            pairs_rec.insert(cid.clone(), rid);
        }
    }
    out.stats
        .insert("録音に一致した電話".into(), pairs_rec.len().to_string());

    // 7) 取引ごとの行
    let mut names: HashMap<String, String> = HashMap::new();
    let mut after: Option<String> = None;
    loop {
        let a = after.clone();
        let v = hs.retry(|| client.owners_page(false, a.as_deref())).await?;
        for o in v
            .get("results")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(id) = id_of(o.get("id")) else {
                continue;
            };
            let s = |k: &str| o.get(k).and_then(Value::as_str).unwrap_or("");
            let nm = format!("{}{}", s("lastName"), s("firstName"))
                .trim()
                .to_string();
            let nm = if !nm.is_empty() {
                nm
            } else if !s("email").is_empty() {
                s("email").to_string()
            } else {
                id.clone()
            };
            names.insert(id, nm);
        }
        match id_of(v.pointer("/paging/next/after")) {
            Some(a) => after = Some(a),
            None => break,
        }
    }
    let row_of = |c: &Link, did: &str| -> Vec<String> {
        let p = objects.map.get(&c.call_id).cloned().unwrap_or_default();
        let get = |k: &str| p.get(k).cloned().unwrap_or_default();
        let rid = pairs_rec.get(&c.call_id);
        let rec = rid.and_then(|r| index.by_id.get(r));
        let dur_ms = get("hs_call_duration").trim().parse::<f64>().unwrap_or(0.0) as i64;
        let mut dir = get("hs_call_direction").to_lowercase();
        if dir.is_empty() {
            dir = rec.map(|r| r.direction.clone()).unwrap_or_default();
        }
        let owner_id = get("hubspot_owner_id");
        vec![
            c.call_id.clone(),
            get("hs_timestamp"),
            c.via.to_string(),
            dir,
            dur_ms.div_euclid(1000).to_string(),
            owner_id.clone(),
            names.get(&owner_id).cloned().unwrap_or_default(),
            rid.cloned().unwrap_or_default(),
            rec.map(|r| r.handler.clone()).unwrap_or_default(),
            "FALSE".into(),
            did.to_string(),
        ]
    };
    let is_new = |did: &str, c: &Link| -> bool {
        added_set.contains(did) || call_date_jst(&c.ts).is_some_and(|d| d < existing_rows_from())
    };
    let skip = new_row_duplicates(&links, &targets, &rule, &is_new);
    let mut rows: Vec<Vec<String>> = Vec::new();
    for did in &targets {
        let mut uniq: Ordered<&Link> = Ordered::default();
        for c in links.map.get(did).into_iter().flatten() {
            uniq.insert(c.call_id.clone(), c);
        }
        let mut deal_rows: Vec<Vec<String>> = uniq
            .iter()
            .filter(|(cid, _)| !skip.contains(&(did.clone(), (*cid).clone())))
            .map(|(_, c)| row_of(c, did))
            .collect();
        deal_rows.sort_by(|a, b| a[1].cmp(&b[1]));
        rows.extend(deal_rows);
    }
    // 前の契約の行 (電話の ID の順に取引を並べ、取引の中は時刻の順)
    let mut prior_ids: Vec<&String> = prior.keys().collect();
    prior_ids.sort();
    let mut prior_rows: Ordered<Vec<Vec<String>>> = Ordered::default();
    for cid in prior_ids {
        let did = &prior[cid];
        let c = links
            .map
            .get(did)
            .and_then(|v| v.iter().find(|x| &x.call_id == cid))
            .cloned()
            .unwrap_or(Link {
                call_id: cid.clone(),
                ts: String::new(),
                via: "",
            });
        let r = row_of(&c, did);
        match prior_rows.map.get_mut(did) {
            Some(v) => v.push(r),
            None => prior_rows.insert(did.clone(), vec![r]),
        }
    }
    for k in prior_rows.keys.clone() {
        let mut v = prior_rows.map.remove(&k).unwrap_or_default();
        v.sort_by(|a, b| a[1].cmp(&b[1]));
        rows.extend(v);
    }

    // 8) 前回の表に無い (電話, 取引) の組だけ足す
    let di = old.cols.iter().position(|c| c == "deal_id");
    let mut seen: HashSet<(String, String)> = old
        .rows
        .iter()
        .map(|r| {
            let g = |i: Option<usize>| i.and_then(|i| r.get(i)).cloned().unwrap_or_default();
            (g(ci), g(di))
        })
        .collect();
    let mut table = Table {
        cols: COLS.map(String::from).to_vec(),
        rows: old.rows.clone(),
    };
    out.built = rows.clone();
    for r in rows {
        let key = (r[0].clone(), r[10].clone());
        if key.0.is_empty() || key.1.is_empty() || call_date_jst(&r[1]).is_none() {
            continue;
        }
        if seen.insert(key) {
            out.added.push(r.clone());
            table.rows.push(r);
        }
    }
    out.stats
        .insert("足した行".into(), out.added.len().to_string());
    out.table = table;
    out.hubspot_requests = hs.requests;
    out.took_secs = started.elapsed().as_secs();
    Ok(out)
}

/// 前の契約に付いた電話 (Python の `prior_contracts.prior_candidates`)。電話 → 前の契約の取引
fn prior_candidates(
    deals: &[PDeal],
    links: &Ordered<Vec<Link>>,
    targets: &HashSet<&str>,
    rule: &AttachRule,
    active: &HashSet<String>,
    since_ts: f64,
) -> HashMap<String, String> {
    let mut spans: HashMap<&str, Vec<(&str, NaiveDate, NaiveDate)>> = HashMap::new();
    for d in deals {
        if !active.contains(&d.id) || d.site.is_empty() {
            continue;
        }
        if let (Some(s), Some(e)) = (date10(&d.start_raw), date10(&d.end_raw)) {
            if s <= e {
                spans
                    .entry(d.site.as_str())
                    .or_default()
                    .push((d.id.as_str(), s, e));
            }
        }
    }
    let mut on_targets: HashMap<&str, HashSet<&str>> = HashMap::new();
    for t in targets {
        for c in links.map.get(*t).into_iter().flatten() {
            on_targets.entry(c.call_id.as_str()).or_default().insert(t);
        }
    }
    let already = |cid: &str, p: &str, day: NaiveDate| -> bool {
        let Some(rows) = on_targets.get(cid) else {
            return false;
        };
        let to: HashSet<String> = rows.iter().filter_map(|t| rule.target(t, day).1).collect();
        if to.iter().any(|t| active.contains(t)) {
            return true;
        }
        rule.target(p, day).1.is_some_and(|x| to.contains(&x))
    };
    let mut best: HashMap<String, (NaiveDate, String)> = HashMap::new();
    for d in deals {
        let p = d.id.as_str();
        if targets.contains(p) || d.site.is_empty() {
            continue;
        }
        let Some(sp) = spans.get(d.site.as_str()) else {
            continue;
        };
        let p_start = date10(&d.start_raw).unwrap_or(NaiveDate::MIN);
        let mut uniq: Ordered<&Link> = Ordered::default();
        for c in links.map.get(p).into_iter().flatten() {
            uniq.insert(c.call_id.clone(), c);
        }
        for (cid, c) in uniq.iter() {
            let Some(t) = epoch(&c.ts) else { continue };
            if t < since_ts {
                continue;
            }
            let Some(day) = call_date_jst(&c.ts) else {
                continue;
            };
            let hit = sp.iter().any(|(a, s, e)| *a != p && *s <= day && day <= *e);
            if !hit || already(cid, p, day) {
                continue;
            }
            let key = (p_start, p.to_string());
            if best.get(cid).is_none_or(|cur| key > *cur) {
                best.insert(cid.clone(), key);
            }
        }
    }
    best.into_iter().map(|(c, (_, p))| (c, p)).collect()
}

/// 足す行のうち、同じ電話が付け直しで同じ取引に 2 回数えられる行 (Python の `new_row_duplicates`)
fn new_row_duplicates(
    links: &Ordered<Vec<Link>>,
    targets: &[String],
    rule: &AttachRule,
    is_new: &dyn Fn(&str, &Link) -> bool,
) -> HashSet<(String, String)> {
    let mut on: Ordered<Vec<(&str, &Link)>> = Ordered::default();
    for t in targets {
        let mut uniq: Ordered<&Link> = Ordered::default();
        for c in links.map.get(t).into_iter().flatten() {
            uniq.insert(c.call_id.clone(), c);
        }
        for (cid, c) in uniq.iter() {
            match on.map.get_mut(cid) {
                Some(v) => v.push((t.as_str(), *c)),
                None => on.insert(cid.clone(), vec![(t.as_str(), *c)]),
            }
        }
    }
    let mut skip = HashSet::new();
    for (cid, rows) in on.iter() {
        if rows.len() < 2 || !rows.iter().any(|(t, c)| is_new(t, c)) {
            continue;
        }
        let mut taken: HashSet<String> = HashSet::new();
        let mut new: Vec<(bool, String, String)> = Vec::new();
        for (t, c) in rows {
            let Some(day) = call_date_jst(&c.ts) else {
                continue;
            };
            let (kind, to) = rule.target(t, day);
            let Some(to) = to else { continue };
            if is_new(t, c) {
                new.push((kind != Attach::Own, t.to_string(), to));
            } else {
                taken.insert(to);
            }
        }
        new.sort();
        for (_, t, to) in new {
            if taken.contains(&to) {
                skip.insert((t, cid.clone()));
            } else {
                taken.insert(to);
            }
        }
    }
    skip
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 末尾8桁と日本時間の日付() {
        assert_eq!(d8("+81 90-1234-5678"), "12345678");
        assert_eq!(d8("123"), "123");
        assert_eq!(
            call_date_jst("2026-12-22T16:30:00Z"),
            NaiveDate::from_ymd_opt(2026, 12, 23)
        );
        assert_eq!(
            call_date_jst("2026-12-22T16:30:00.123Z"),
            NaiveDate::from_ymd_opt(2026, 12, 23)
        );
    }

    #[test]
    fn 録音は時刻の近いものを選び_同じ近さなら先のもの() {
        let mut z = ZoomIndex::default();
        for (id, t) in [("b", "2026-12-23T01:00:30Z"), ("a", "2026-12-23T00:59:30Z")] {
            z.add(&json!({"id": id, "date_time": t, "callee_number": "+81312345678"}));
        }
        z.sort();
        let at = epoch("2026-12-23T01:00:00Z").unwrap();
        assert_eq!(z.find(&["03-1234-5678", ""], at).as_deref(), Some("a"));
        assert_eq!(z.find(&["03-1234-5678"], at + 200.0), None);
    }
}
