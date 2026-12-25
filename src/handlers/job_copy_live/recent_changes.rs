//! 直近7日に更新された求人の今の値を読み、前回から変わった求人だけ履歴を背景で取得。本文は集計後に捨て、求人ごとの結果だけを保持する。
use super::listings::AW_BODY;
use super::*;
use chrono::{DateTime, NaiveDate, Utc};
use std::time::Instant;

const PROPERTIES: &[&str] = &[
    "hrh_kyuujinhyou_honbun",
    "shigotonaiyou",
    AW_BODY,
    "kyuuyokeitai",
    "hs_name",
    STATUS,
];
/// 求人の状態（公開前 / 公開中 / 公開終了）。掲載の動き（listing_moves.rs）だけに使い、「変更」には数えない。
const STATUS: &str = "kyuujin_status";
/// 直近の取り込みで媒体の一覧にあったか。終了と記録したときに false なら、一覧から消えたことからの判定。
const LISTED: &str = "konkai_csv_kenshutsu_flag";
/// 今の段階に入った時刻。段階は状態と一緒に動き、終わって戻るたびに HubSpot がこの時刻を書き直す。
/// 状態や終了日は戻ると前と同じ値になるので、前回と今回の間に終わって戻った求人はこれで見つける。
const ENTERED: &str = "hs_v2_date_entered_current_stage";
pub(super) const LIVE: &str = "公開中";
pub(super) const ENDED: &str = "公開終了";
/// HubSpot が返す履歴の件数の上限。これに達していれば、一番古い記録は「最初の値」とは限らない。
const HISTORY_LIMIT: usize = 20;
// 本番読み取りで100件は400、50件は200を確認。履歴付きの要求は上限50件のところ、
// 1 回に受け取る本文と履歴の量 (メモリ) を抑えるため 25 件・同時 2 本にする。
const HISTORY_BATCH: usize = 25;
const HISTORY_PARALLEL: usize = 2;
const TTL: Duration = Duration::from_secs(3 * 60 * 60);
const RETRY: Duration = Duration::from_secs(60);
/// 前回の値の控えがこれより古ければ、控えを使わず全部の履歴を読む（間に変わって元へ戻ったものを落とさないため）。
const SEEN_MAX_AGE_HOURS: i64 = 72;
#[derive(Default)]
pub(super) struct Cache {
    state: tokio::sync::Mutex<CacheState>,
}
#[derive(Default)]
struct CacheState {
    snapshot: Option<(NaiveDate, Instant, Arc<Report>)>,
    built_at: Option<DateTime<Utc>>,
    seen: Arc<Seen>,
    refreshing: bool,
    failed_at: Option<Instant>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ChangedDeal {
    id: String,
    name: Option<String>,
    company: Option<String>,
}
/// 状態が変わった 1 回。`at` は HubSpot に記録された時刻。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct StatusStep {
    pub at: DateTime<Utc>,
    pub value: String,
}
/// 前回の集計で見た値の控え。値が変わっていない求人の履歴は読み直さない。
/// 毎日の取り込みはほぼ全部の求人に「最後に見た日」を書くので、更新日時だけでは絞れない。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Seen {
    /// 求人の ID → 見ている項目の値の要約。
    values: BTreeMap<u64, u32>,
    /// 前回、直近7日に変化のあった求人と、履歴を読めなかった求人。前者は日が進むと数え方が変わるので、毎回読み直す。
    moved: BTreeSet<u64>,
}
/// 直近7日に状態が変わった求人の記録。案件・会社は、使うときに求人の一覧（索引）から付ける（HubSpot を余計に読まない）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct StatusLog {
    pub id: String,
    /// 直近7日より前の状態（古い順）。最後に公開中だったところから。空なら、直近7日に初めて取り込んだ求人。
    pub before: Vec<StatusStep>,
    /// 直近7日の変化（古い順、1 つ以上）。
    pub steps: Vec<StatusStep>,
    /// 媒体の記録に終了と書いてあったのではなく、一覧から消えたことから終了とした求人。古い保存では分からない（None）。
    #[serde(default)]
    pub vanished: Option<bool>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ChangedListing {
    id: String,
    title: Option<String>,
    media: Option<String>,
    publication_status: Option<String>,
    deals: Vec<ChangedDeal>,
    #[serde(deserialize_with = "saved_fields")]
    fields: BTreeSet<&'static str>,
    last_changed_at: DateTime<Utc>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Report {
    count: usize,
    listings: Vec<ChangedListing>,
    /// 応答の `report` には出さない（`moves` として別に出す）。この項目が無い古い保存は None。
    #[serde(default)]
    statuses: Option<Vec<StatusLog>>,
}
fn saved_fields<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<BTreeSet<&'static str>, D::Error> {
    Vec::<String>::deserialize(d)?
        .iter()
        .map(|v| match v.as_str() {
            "本文" => Ok("本文"),
            "給与" => Ok("給与"),
            "求人名" => Ok("求人名"),
            _ => Err(serde::de::Error::custom("invalid changed field")),
        })
        .collect()
}
#[derive(Serialize, Deserialize)]
struct SavedReport {
    day: NaiveDate,
    report: Report,
    /// 控えの無い古い保存は、一度だけ全部の履歴を読む。
    #[serde(default)]
    seen: Seen,
}
pub(super) async fn restore(service: &JobReadService) {
    if let Some(saved) = report_snapshot::restore::<SavedReport>(
        service.audit.clone(),
        report_snapshot::Kind::Recent,
    )
    .await
    {
        if saved.data.report.count != saved.data.report.listings.len()
            || saved.data.day > owner_todo::today(saved.built_at)
        {
            return;
        }
        let mut cache = service.recent_changes.state.lock().await;
        if cache.snapshot.is_none() {
            cache.snapshot = Some((
                saved.data.day,
                report_snapshot::instant(saved.built_at, TTL),
                Arc::new(saved.data.report),
            ));
            cache.built_at = Some(saved.built_at);
            cache.seen = Arc::new(saved.data.seen);
        }
    }
}
pub(super) async fn start_refresh(service: &JobReadService) {
    let _ = answer(service, owner_todo::today(Utc::now()), false).await;
}
fn bounds(today: NaiveDate) -> (DateTime<Utc>, DateTime<Utc>) {
    let midnight = today.and_hms_opt(0, 0, 0).unwrap().and_utc() - chrono::Duration::hours(9);
    (
        midnight - chrono::Duration::days(6),
        midnight + chrono::Duration::days(1),
    )
}

/// 不正な履歴・同時刻の異なる値・現在値との不一致は判定不能。
/// 隣り合う異なる値の組だけを見るため、最初の記録や同値の再保存は数えない。
fn changes<T: PartialEq>(
    data: &Value,
    key: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    project: impl Fn(&str) -> T,
) -> Option<DateTime<Utc>> {
    let mut history: Vec<_> = data["propertiesWithHistory"][key]
        .as_array()?
        .iter()
        .map(|v| {
            Some((
                DateTime::parse_from_rfc3339(v["timestamp"].as_str()?)
                    .ok()?
                    .with_timezone(&Utc),
                v["value"].as_str()?,
            ))
        })
        .collect::<Option<_>>()?;
    history.sort_by_key(|entry| entry.0);
    if history
        .windows(2)
        .any(|w| w[0].0 == w[1].0 && w[0].1 != w[1].1)
    {
        return None;
    }
    if history.last()?.1 != data["properties"][key].as_str()? {
        return None;
    }
    history
        .windows(2)
        // 空から初めて値が入った回は変更に数えない (AirWork の本文は最初の取得で全件に入る)。
        .filter(|w| key != AW_BODY || !w[0].1.trim().is_empty())
        .filter(|w| w[1].0 >= start && w[1].0 < end && project(w[0].1) != project(w[1].1))
        .map(|w| w[1].0)
        .max()
}
fn salary(body: &str, hrh: bool) -> Vec<Option<String>> {
    let fields = hrh_copy::fields(body);
    let keys: &[&str] = if hrh {
        &["基本給与 最小", "基本給与 最大", "給与形態"]
    } else {
        &["基本給与 最小", "基本給与 最大"]
    };
    keys.iter()
        .map(|key| fields.get(key).filter(|v| !v.is_empty()).cloned())
        .collect()
}
/// AirWork の求人票の本文の「給与：」の行 (最初の 1 行。試用期間の「給与：本採用時と同じ」より前にある)。
fn aw_salary(body: &str) -> Option<String> {
    body.lines().find_map(|line| {
        let line = line.trim();
        line.strip_prefix("給与：")
            .or_else(|| line.strip_prefix("給与:"))
            .map(|value| value.split_whitespace().collect::<Vec<_>>().join(" "))
    })
}
fn detect(
    data: &Value,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> BTreeMap<&'static str, DateTime<Utc>> {
    let mut found = BTreeMap::new();
    for (key, label) in [
        ("hrh_kyuujinhyou_honbun", "本文"),
        ("shigotonaiyou", "本文"),
        (AW_BODY, "本文"),
        ("hs_name", "求人名"),
        ("kyuuyokeitai", "給与"),
    ] {
        if let Some(at) = changes(data, key, start, end, str::to_owned) {
            found
                .entry(label)
                .and_modify(|old: &mut DateTime<Utc>| *old = (*old).max(at))
                .or_insert(at);
        }
    }
    for (key, hrh) in [("hrh_kyuujinhyou_honbun", true), ("shigotonaiyou", false)] {
        if let Some(at) = changes(data, key, start, end, |body| salary(body, hrh)) {
            found
                .entry("給与")
                .and_modify(|old| *old = (*old).max(at))
                .or_insert(at);
        }
    }
    if let Some(at) = changes(data, AW_BODY, start, end, aw_salary) {
        found
            .entry("給与")
            .and_modify(|old| *old = (*old).max(at))
            .or_insert(at);
    }
    found
}

/// 直近7日に状態が変わっていれば、その前の状態と変化。読めない履歴・現在値と合わない履歴は Err（件数をログに出す）。
fn status_steps(
    data: &Value,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<Option<StatusMoves>, ()> {
    let Some(raw) = data["propertiesWithHistory"][STATUS]
        .as_array()
        .filter(|raw| !raw.is_empty())
    else {
        return Ok(None);
    };
    let mut entries: Vec<StatusStep> = raw
        .iter()
        .map(|v| {
            Some(StatusStep {
                at: DateTime::parse_from_rfc3339(v["timestamp"].as_str()?)
                    .ok()?
                    .with_timezone(&Utc),
                value: v["value"].as_str().unwrap_or("").trim().to_owned(),
            })
        })
        .collect::<Option<_>>()
        .ok_or(())?;
    entries.sort_by_key(|e| e.at);
    if entries
        .windows(2)
        .any(|w| w[0].at == w[1].at && w[0].value != w[1].value)
        || entries.last().map(|e| e.value.as_str())
            != Some(data["properties"][STATUS].as_str().unwrap_or("").trim())
    {
        return Err(());
    }
    // 同じ値の書き直しは変化ではない。空は状態ではない。
    entries.retain(|e| !e.value.is_empty());
    entries.dedup_by(|b, a| a.value == b.value);
    let mut before = Vec::new();
    let mut steps = Vec::new();
    for (i, entry) in entries.into_iter().enumerate() {
        if entry.at < start || (i == 0 && raw.len() >= HISTORY_LIMIT) {
            before.push(entry);
        } else if entry.at < end {
            steps.push(entry);
        }
    }
    // 「公開前」をはさんでも、公開中だったか・終わっていたかが分かるところまで残す。
    let keep = before
        .iter()
        .rposition(|e| e.value == LIVE)
        .or_else(|| before.iter().rposition(|e| e.value == ENDED))
        .unwrap_or(before.len().saturating_sub(1));
    before.drain(..keep);
    Ok((!steps.is_empty()).then_some((before, steps)))
}

type StatusMoves = (Vec<StatusStep>, Vec<StatusStep>);
type Fields = BTreeMap<String, BTreeMap<&'static str, DateTime<Utc>>>;
#[derive(Default)]
struct Found {
    fields: Fields,
    statuses: Vec<StatusLog>,
    /// 状態の履歴を読めず、掲載の動きに入れられなかった求人の数。
    unreadable: Vec<String>,
}
#[derive(Default)]
struct Stats {
    candidates: usize,
    changed: usize,
    search_calls: usize,
    history_calls: usize,
}
/// 見ている項目の今の値の要約。前回と同じなら、前回から変わっていない。
fn digest(properties: &Value) -> u32 {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for key in PROPERTIES.iter().chain(&[LISTED, ENTERED]) {
        let value = properties[*key].as_str().unwrap_or("");
        hash.update((value.len() as u64).to_be_bytes());
        hash.update(value.as_bytes());
    }
    let bytes = hash.finalize();
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}
/// 履歴を読む求人: 前回から値が変わった・前回は無かった・前回の集計に変化が入っていた。
fn to_read(now: &BTreeMap<u64, u32>, before: &Seen) -> Vec<String> {
    now.iter()
        .filter(|(id, value)| before.values.get(id) != Some(value) || before.moved.contains(id))
        .map(|(id, _)| id.to_string())
        .collect()
}
/// 直近7日に更新された求人と、その今の値の要約。
/// 1万件以上の区間は二分割。ページを取得する前に total を確認する。
async fn candidates(
    service: &JobReadService,
    start: i64,
    end: i64,
    stats: &mut Stats,
) -> Result<BTreeMap<u64, u32>, ReadError> {
    let properties: Vec<&str> = PROPERTIES
        .iter()
        .copied()
        .chain([LISTED, ENTERED])
        .collect();
    let mut ranges = vec![(start, end)];
    let mut found = BTreeMap::new();
    while let Some((low, high)) = ranges.pop() {
        let mut after: Option<Value> = None;
        loop {
            let mut body = json!({"filterGroups":[{"filters":[
                {"propertyName":"hs_lastmodifieddate","operator":"GTE","value":low.to_string()},
                {"propertyName":"hs_lastmodifieddate","operator":"LT","value":high.to_string()}
            ]}],"properties":properties,"limit":200,"sorts":["hs_lastmodifieddate"]});
            if let Some(cursor) = &after {
                body["after"] = cursor.clone();
            }
            let data = service
                .request("/crm/v3/objects/0-420/search", &[], Some(body))
                .await?;
            stats.search_calls += 1;
            let total = data["total"]
                .as_u64()
                .ok_or_else(|| fail("recent_changes_invalid_search"))?;
            if total >= 10_000 {
                if high - low <= 1 {
                    return Err(fail("recent_changes_search_limit"));
                }
                let mid = low + (high - low) / 2;
                ranges.extend([(low, mid), (mid, high)]);
                break;
            }
            for row in data["results"]
                .as_array()
                .ok_or_else(|| fail("recent_changes_invalid_search"))?
            {
                let id = row["id"].as_str().and_then(|id| id.parse().ok());
                found.insert(
                    id.ok_or_else(|| fail("recent_changes_invalid_id"))?,
                    digest(&row["properties"]),
                );
            }
            let next = data.pointer("/paging/next/after").cloned();
            if next.is_none() {
                break;
            }
            if next == after {
                return Err(fail("recent_changes_invalid_paging"));
            }
            after = next;
        }
    }
    stats.candidates = found.len();
    Ok(found)
}
async fn histories(
    service: &JobReadService,
    ids: &[String],
    start: DateTime<Utc>,
    cutoff: DateTime<Utc>,
    stats: &mut Stats,
) -> Result<Found, ReadError> {
    let mut found = Found::default();
    // Background の要求だけを最大 HISTORY_PARALLEL 本。本文・履歴を全件分メモリに積まない。
    for group in ids.chunks(HISTORY_BATCH * HISTORY_PARALLEL) {
        let mut tasks = tokio::task::JoinSet::new();
        for chunk in group.chunks(HISTORY_BATCH) {
            let service = service.clone();
            let chunk = chunk.to_vec();
            tasks.spawn(async move { history_batch(&service, &chunk, start, cutoff).await });
        }
        while let Some(result) = tasks.join_next().await {
            let rows = result.map_err(|_| fail("recent_changes_worker_failed"))??;
            stats.history_calls += 1;
            found.fields.extend(rows.fields);
            found.statuses.extend(rows.statuses);
            found.unreadable.extend(rows.unreadable);
        }
    }
    Ok(found)
}
async fn history_batch(
    service: &JobReadService,
    chunk: &[String],
    start: DateTime<Utc>,
    cutoff: DateTime<Utc>,
) -> Result<Found, ReadError> {
    let mut found = Found::default();
    let data = service
        .request(
            "/crm/v3/objects/0-420/batch/read",
            &[],
            Some(json!({
                "inputs":chunk.iter().map(|id| json!({"id":id})).collect::<Vec<_>>(),
                "properties":PROPERTIES.iter().chain(&[LISTED]).collect::<Vec<_>>(),
                "propertiesWithHistory":PROPERTIES
            })),
        )
        .await?;
    let rows = data["results"]
        .as_array()
        .ok_or_else(|| fail("recent_changes_invalid_history"))?;
    let received: BTreeSet<_> = rows.iter().filter_map(|row| row["id"].as_str()).collect();
    if data["errors"].as_array().is_some_and(|e| !e.is_empty())
        || rows.len() != chunk.len()
        || received.len() != chunk.len()
        || chunk.iter().any(|id| !received.contains(id.as_str()))
    {
        return Err(fail("recent_changes_incomplete_history"));
    }
    for row in rows {
        let id = row["id"].as_str().unwrap();
        let fields = detect(row, start, cutoff);
        if !fields.is_empty() {
            found.fields.insert(id.to_owned(), fields);
        }
        match status_steps(row, start, cutoff) {
            Ok(Some((before, steps))) => found.statuses.push(StatusLog {
                id: id.to_owned(),
                before,
                steps,
                vanished: Some(row["properties"][LISTED].as_str() == Some("false")),
            }),
            Ok(None) => {}
            Err(()) => found.unreadable.push(id.to_owned()),
        }
    }
    Ok(found)
}

async fn fetch(
    service: &JobReadService,
    today: NaiveDate,
    before: &Seen,
) -> Result<(Report, Seen), ReadError> {
    // 起動直後の重い処理は 1 本ずつ (普段の周期では待たない)
    let _turn = crate::startup_queue::turn("job_copy.recent_fetch").await;
    // メモリ計測: 直近 7 日の変更の作り直し 1 回
    let _task = crate::mem_watch::task("job_copy.recent_fetch");
    let (start, end) = bounds(today);
    let mut stats = Stats::default();
    // 現時刻まで。翌日の値や Search 中の更新による窓の移動を避ける。
    let cutoff = Utc::now().min(end);
    let values = candidates(
        service,
        start.timestamp_millis(),
        cutoff.timestamp_millis(),
        &mut stats,
    )
    .await?;
    let ids = to_read(&values, before);
    stats.changed = ids.len();
    let changed = histories(service, &ids, start, cutoff, &mut stats).await?;
    tracing::info!(
        candidates = stats.candidates,
        changed = stats.changed,
        search_calls = stats.search_calls,
        history_calls = stats.history_calls,
        status_unreadable = changed.unreadable.len(),
        "job-copy recent changes reads"
    );
    let mut report = resolve(service, &changed.fields).await?;
    let moved = changed
        .fields
        .keys()
        .chain(changed.statuses.iter().map(|log| &log.id))
        .chain(&changed.unreadable)
        .filter_map(|id| id.parse().ok())
        .collect();
    report.statuses = Some(changed.statuses);
    Ok((report, Seen { values, moved }))
}

async fn resolve(
    service: &JobReadService,
    changed: &BTreeMap<String, BTreeMap<&'static str, DateTime<Utc>>>,
) -> Result<Report, ReadError> {
    let ids: Vec<_> = changed.keys().cloned().collect();
    let associations = service.association_map("0-420", &ids, "deals").await?;
    let deal_ids: Vec<_> = associations
        .values()
        .flatten()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let deals = service
        .batch("deals", &deal_ids, &["dealname", "pipeline"])
        .await?;
    let mut report = aggregate(changed, &associations, &deals);
    let ids: Vec<_> = report
        .listings
        .iter()
        .flat_map(|r| &r.deals)
        .map(|d| d.id.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let companies = service.association_map("deals", &ids, "companies").await?;
    let ids: Vec<_> = companies
        .values()
        .filter_map(|ids| match ids.as_slice() {
            [id] => Some(id.clone()),
            _ => None,
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let names: BTreeMap<_, _> = service
        .batch("companies", &ids, &["name"])
        .await?
        .into_iter()
        .map(|r| (r.id.clone(), r.value("name").map(str::to_owned)))
        .collect();
    for deal in report.listings.iter_mut().flat_map(|r| &mut r.deals) {
        deal.company = companies
            .get(&deal.id)
            .and_then(|ids| match ids.as_slice() {
                [id] => names.get(id).cloned().flatten(),
                _ => None,
            });
    }
    let changed_ids = changed.keys().map(String::as_str).collect();
    let details = listings::recent_change_details(service, &changed_ids).await;
    for row in &mut report.listings {
        if let Some(detail) = details.get(&row.id) {
            row.title = detail.title.clone();
            row.media = detail.media.clone();
            row.publication_status = detail.publication_status.clone();
        }
    }
    Ok(report)
}
/// 直近7日に本文・給与・求人名が変わった求人の 1 件（MTG の前の知らせが、約束が反映されたかの手がかりに使う）。
pub(super) struct DealListingChange {
    pub listing_id: String,
    pub title: Option<String>,
    pub fields: Vec<&'static str>,
    pub at: DateTime<Utc>,
}
/// いまある集計を、取引ごとに引ける形で返す（読み直しは始めない）。集計が無ければ None。
/// (集計した時刻, 取引 → 変わった求人)
pub(super) async fn changes_by_deal(
    service: &JobReadService,
) -> Option<(DateTime<Utc>, BTreeMap<String, Vec<DealListingChange>>)> {
    let cache = service.recent_changes.state.lock().await;
    let (_, _, report) = cache.snapshot.as_ref()?;
    let built = cache.built_at?;
    let mut out: BTreeMap<String, Vec<DealListingChange>> = BTreeMap::new();
    for l in &report.listings {
        for d in &l.deals {
            out.entry(d.id.clone())
                .or_default()
                .push(DealListingChange {
                    listing_id: l.id.clone(),
                    title: l.title.clone(),
                    fields: l.fields.iter().copied().collect(),
                    at: l.last_changed_at,
                });
        }
    }
    Some((built, out))
}
pub(super) struct ListingDetails {
    pub title: Option<String>,
    pub media: Option<String>,
    pub publication_status: Option<String>,
}
fn aggregate(
    changed: &BTreeMap<String, BTreeMap<&'static str, DateTime<Utc>>>,
    associations: &BTreeMap<String, Vec<String>>,
    deals: &[Record],
) -> Report {
    let mut result = Vec::new();
    for (id, fields) in changed {
        let related: Vec<_> = deals
            .iter()
            .filter(|deal| {
                listings::is_delivery(deal.value("pipeline"))
                    && associations
                        .get(id)
                        .is_some_and(|ids| ids.contains(&deal.id))
            })
            .map(|deal| ChangedDeal {
                id: deal.id.clone(),
                name: deal.value("dealname").map(str::to_owned),
                company: None,
            })
            .collect();
        if let Some(last) = fields.values().max().filter(|_| !related.is_empty()) {
            result.push(ChangedListing {
                id: id.clone(),
                title: None,
                media: None,
                publication_status: None,
                deals: related,
                fields: fields.keys().copied().collect(),
                last_changed_at: *last,
            });
        }
    }
    result.sort_by(|a, b| {
        b.last_changed_at
            .cmp(&a.last_changed_at)
            .then(a.id.cmp(&b.id))
    });
    Report {
        count: result.len(),
        listings: result,
        statuses: None,
    }
}

pub(super) async fn read(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Query(query): Query<owner_todo::OwnerQuery>,
) -> Result<impl IntoResponse, ReadError> {
    let email = authorized_user(&state, &access, &session).await?;
    query.validate()?;
    let service = listings::service(&access)?;
    let today = (Utc::now() + chrono::Duration::hours(9)).date_naive();
    // 掲載の動き（moves）はテスターだけ。ほかの人の応答と読み直しの条件は変えない。
    let tester = crate::auth::consulting_testers::require(&session, &state)
        .await
        .is_ok();
    let mut data = answer(service, today, tester).await;
    let logs = if tester {
        let cache = service.recent_changes.state.lock().await;
        cache
            .snapshot
            .as_ref()
            .and_then(|(_, _, report)| report.statuses.clone())
            .zip(cache.built_at)
    } else {
        None
    };
    if query.owner.is_some() || query.owner_field.is_some() {
        let view = owner_todo::view(service).await;
        if let Some(snapshot) = view.snapshot {
            let (owner, _) = snapshot.selection(&query, &email);
            if let Some(rows) = data["report"]["listings"].as_array_mut() {
                rows.retain(|r| {
                    r["deals"].as_array().is_some_and(|ds| {
                        ds.iter().any(|d| {
                            d["id"].as_str().is_some_and(|id| {
                                snapshot.matches(id, query.field(), owner.as_deref())
                            })
                        })
                    })
                });
                data["report"]["count"] = json!(rows.len());
            }
            listings::enrich_recent_changes(
                service,
                &mut data,
                today,
                Some((&snapshot, &query, &email)),
            )
            .await;
            if tester {
                listings::attach_moves(service, &mut data, logs, Some((&snapshot, &query, &email)))
                    .await;
            }
        } else {
            data = json!({"status":if view.failed {"failed"} else {"preparing"}});
        }
    } else {
        listings::enrich_recent_changes(service, &mut data, today, None).await;
        if tester {
            listings::attach_moves(service, &mut data, logs, None).await;
        }
    }
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(data)))
}

/// `need_statuses`: 状態の動きを持たない古い保存なら、期限内でも作り直す（掲載の動きを見る人の要求だけ）。
async fn answer(service: &JobReadService, today: NaiveDate, need_statuses: bool) -> Value {
    report_snapshot::ensure_restored(service).await;
    let mut cache = service.recent_changes.state.lock().await;
    let fresh = cache.snapshot.as_ref().is_some_and(|(day, at, report)| {
        *day == today && at.elapsed() < TTL && (!need_statuses || report.statuses.is_some())
    });
    if !fresh && !cache.refreshing && !cache.failed_at.is_some_and(|at| at.elapsed() < RETRY) {
        cache.refreshing = true;
        // 状態の動きを持たない古い保存・古すぎる控えは使わず、全部の履歴を読む。
        let reusable = cache
            .snapshot
            .as_ref()
            .is_some_and(|(_, _, report)| report.statuses.is_some())
            && cache
                .built_at
                .is_some_and(|at| (Utc::now() - at).num_hours() < SEEN_MAX_AGE_HOURS);
        let before = if reusable {
            cache.seen.clone()
        } else {
            Arc::default()
        };
        let mut service = service.clone();
        service.hs = service.hs.background();
        tokio::spawn(async move {
            let result = fetch(&service, today, &before).await;
            let mut cache = service.recent_changes.state.lock().await;
            let saved = match result {
                Ok((report, seen)) => {
                    let built_at = Utc::now();
                    let report = Arc::new(report);
                    cache.seen = Arc::new(seen);
                    cache.snapshot = Some((today, Instant::now(), report.clone()));
                    cache.built_at = Some(built_at);
                    cache.failed_at = None;
                    Some((report, cache.seen.clone(), built_at))
                }
                Err(_) => {
                    cache.failed_at = Some(Instant::now());
                    tracing::warn!("job-copy recent changes refresh failed");
                    None
                }
            };
            drop(cache);
            if let Some((report, seen, built_at)) = saved {
                report_snapshot::persist(
                    service.audit.clone(),
                    report_snapshot::Kind::Recent,
                    Arc::new(SavedReport {
                        day: today,
                        report: (*report).clone(),
                        seen: (*seen).clone(),
                    }),
                    built_at,
                )
                .await;
            }
            service.recent_changes.state.lock().await.refreshing = false;
        });
    }
    if let Some((_, _, report)) = &cache.snapshot {
        json!({"status":"ready", "report":{"count":report.count,"listings":report.listings}, "refresh_failed":cache.failed_at.is_some(),
            "built_at":cache.built_at, "stale":!fresh, "refreshing":cache.refreshing})
    } else {
        json!({"status":if cache.failed_at.is_some() {"failed"} else {"preparing"}})
    }
}

#[cfg(test)]
#[path = "recent_changes_tests.rs"]
mod tests;
