//! 案件管理で扱う取引のパイプライン（納品管理だけ）と、顧客の案件一覧。
//! 計上・商談・債権管理などのパイプラインの取引は、一覧にも件数にも入れない（正本はこのファイルの定数）。
use super::*;
use std::time::Instant as StdInstant;

/// 案件管理に出すパイプライン（HubSpot のパイプライン ID と、定義が読めないときの呼び名）。
pub(super) const DELIVERY_PIPELINES: [(&str, &str); 2] = [
    ("21596025", "リクロジ_納品管理"),
    ("743961896", "請負契約_納品管理"),
];
const DEFS_TTL: Duration = Duration::from_secs(6 * 60 * 60);

pub(super) fn is_delivery(pipeline: Option<&str>) -> bool {
    pipeline.is_some_and(|id| DELIVERY_PIPELINES.iter().any(|(own, _)| *own == id))
}
fn fallback_label(id: &str) -> Option<&'static str> {
    DELIVERY_PIPELINES
        .iter()
        .find(|(own, _)| *own == id)
        .map(|(_, label)| *label)
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct StageDef {
    pub(super) label: String,
    /// 完了（受注・失注など）のステージ。契約中の案件を先に並べるのに使う。
    pub(super) closed: bool,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Defs {
    /// パイプライン ID → (名前, ステージ ID → ステージ)
    pub(super) pipelines: BTreeMap<String, (String, BTreeMap<String, StageDef>)>,
}
pub(super) struct CachedDefs {
    at: StdInstant,
    defs: Arc<Defs>,
}

pub(super) fn parse_defs(data: &Value) -> Defs {
    let mut defs = Defs::default();
    for pipeline in data["results"].as_array().into_iter().flatten() {
        let Some(id) = pipeline["id"].as_str() else {
            continue;
        };
        let stages = pipeline["stages"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|stage| {
                Some((
                    stage["id"].as_str()?.to_owned(),
                    StageDef {
                        label: stage["label"].as_str()?.to_owned(),
                        closed: stage.pointer("/metadata/isClosed").and_then(Value::as_str)
                            == Some("true"),
                    },
                ))
            })
            .collect();
        defs.pipelines.insert(
            id.to_owned(),
            (pipeline["label"].as_str().unwrap_or(id).to_owned(), stages),
        );
    }
    defs
}

/// 定義は一度読んで使い回す。読めなかったときは空（名前は呼び名とステージ未取得で出す）。
pub(super) async fn load_defs(service: &JobReadService) -> Arc<Defs> {
    let mut slot = service.listing_index.pipeline_defs.lock().await;
    if let Some(cached) = slot.as_ref() {
        if cached.at.elapsed() < DEFS_TTL {
            return cached.defs.clone();
        }
    }
    match service.request("/crm/v3/pipelines/deals", &[], None).await {
        Ok(data) => {
            let defs = Arc::new(parse_defs(&data));
            *slot = Some(CachedDefs {
                at: StdInstant::now(),
                defs: defs.clone(),
            });
            defs
        }
        Err(error) => {
            tracing::warn!(code = error.1, "job-copy pipeline definitions read failed");
            slot.as_ref()
                .map(|cached| cached.defs.clone())
                .unwrap_or_default()
        }
    }
}

#[derive(Serialize, Debug, PartialEq)]
pub(super) struct DealRow {
    pub(super) id: String,
    pub(super) name: Option<String>,
    pub(super) pipeline_id: String,
    pub(super) pipeline_label: String,
    pub(super) stage_label: Option<String>,
    /// 完了していない（契約中の）ステージか。ステージが分からないときは契約中として扱う。
    pub(super) active: bool,
    /// その顧客の「今の取引」。契約中の取引のうち作成日が最新のもの。契約中が無ければ最新の取引。顧客ごとに 1 件だけ true。
    pub(super) current: bool,
    pub(super) created_at: Option<String>,
    pub(super) contract_start: Option<String>,
    pub(super) contract_end: Option<String>,
    /// 結び付いた求人。索引が未準備なら null。
    pub(super) listings_total: Option<usize>,
    pub(super) listings_live: Option<usize>,
    /// 掲載中の求人の、直近 4 週の応募と課金。週ごとの実績のある求人が無ければ null。
    pub(super) recent_apps: Option<i64>,
    pub(super) recent_cost: Option<i64>,
}

/// 契約中を先に、同じなら作成日の新しい順。
pub(super) fn sort_deals(deals: &mut [DealRow]) {
    deals.sort_by(|a, b| {
        b.active
            .cmp(&a.active)
            .then_with(|| b.created_at.cmp(&a.created_at))
            .then_with(|| a.id.cmp(&b.id))
    });
}

type Counts = (Option<usize>, Option<usize>, Option<i64>, Option<i64>);
fn counts(linked: Option<&[&Listing]>, as_of: chrono::NaiveDate) -> Counts {
    let Some(linked) = linked else {
        return (None, None, None, None);
    };
    let live = linked
        .iter()
        .filter(|row| row.publication_status.as_deref() == Some("掲載中"))
        .count();
    let apps = super::super::deal_summary::window_counts(
        linked.iter().map(|r| r.applications.as_deref()),
        as_of,
    );
    let cost = (!linked.is_empty())
        .then(|| {
            linked
                .iter()
                .try_fold(0_i64, |sum, r| sum.checked_add(r.cost_on(as_of)?))
        })
        .flatten();
    (Some(linked.len()), Some(live), apps.map(|a| a.recent), cost)
}

fn date_part(value: Option<&str>) -> Option<String> {
    value
        .map(|v| v.chars().take(10).collect::<String>())
        .filter(|v| !v.is_empty())
}

/// ステージ名と「契約中か」。契約中の定義はここだけ: 完了（受注・失注など）のステージでなければ契約中。
/// ステージが分からないときは契約中として扱う。ホームの顧客表と案件一覧が同じ定義を使う。
pub(super) fn stage_state(
    defs: &Defs,
    pipeline: Option<&str>,
    stage: Option<&str>,
) -> (Option<String>, bool) {
    let found = pipeline
        .and_then(|p| defs.pipelines.get(p))
        .zip(stage)
        .and_then(|((_, stages), id)| stages.get(id));
    (
        found.map(|s| s.label.clone()),
        found.is_none_or(|s| !s.closed),
    )
}

pub(super) fn build_rows(
    records: &[Record],
    defs: &Defs,
    listings: Option<&[Listing]>,
    as_of: chrono::NaiveDate,
) -> Vec<DealRow> {
    let mut linked = BTreeMap::new();
    if let Some(listings) = listings {
        for deal in records.iter().filter(|r| is_delivery(r.value("pipeline"))) {
            linked.insert(deal.id.as_str(), Vec::new());
        }
        for listing in listings {
            for deal in &listing.deal_ids {
                if let Some(group) = linked.get_mut(deal.as_str()) {
                    group.push(listing);
                }
            }
        }
    }
    let mut rows: Vec<DealRow> = records
        .iter()
        .filter(|record| is_delivery(record.value("pipeline")))
        .filter_map(|record| {
            let pipeline = record.value("pipeline")?;
            let known = defs.pipelines.get(pipeline);
            let (stage_label, active) =
                stage_state(defs, Some(pipeline), record.value("dealstage"));
            let (total, live, apps, cost) =
                counts(linked.get(record.id.as_str()).map(Vec::as_slice), as_of);
            Some(DealRow {
                id: record.id.clone(),
                name: record.value("dealname").map(str::to_owned),
                pipeline_id: pipeline.to_owned(),
                pipeline_label: known
                    .map(|(label, _)| label.clone())
                    .or_else(|| fallback_label(pipeline).map(str::to_owned))
                    .unwrap_or_else(|| pipeline.to_owned()),
                stage_label,
                active,
                current: false,
                created_at: date_part(record.value("createdate")),
                contract_start: date_part(record.value("contract_start_date")),
                contract_end: date_part(record.value("contract_expiration_date")),
                listings_total: total,
                listings_live: live,
                recent_apps: apps,
                recent_cost: cost,
            })
        })
        .collect();
    sort_deals(&mut rows);
    // 並びは「契約中を先に、作成日の新しい順」なので、先頭が今の取引。
    if let Some(first) = rows.first_mut() {
        first.current = true;
    }
    rows
}

#[derive(Deserialize)]
pub(in crate::handlers::job_copy_live) struct CompanyDealsQuery {
    company: String,
    owner: Option<String>,
    owner_field: Option<String>,
}

/// 顧客（事業所）の案件。納品管理のパイプラインの取引だけを、結び付いた求人の数と一緒に返す。
pub(in crate::handlers::job_copy_live) async fn company_deals(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Query(query): Query<CompanyDealsQuery>,
) -> Result<impl IntoResponse, ReadError> {
    let email = authorized_user(&state, &access, &session).await?;
    let service = service(&access)?;
    valid_id(&query.company)?;
    let ids = service
        .all_associations("companies", &query.company, "deals")
        .await?;
    let mut records = service
        .batch(
            "deals",
            &ids,
            &[
                "dealname",
                "pipeline",
                "dealstage",
                "createdate",
                "contract_start_date",
                "contract_expiration_date",
            ],
        )
        .await?;
    let owner_query = owner_todo::OwnerQuery {
        owner: query.owner.clone(),
        owner_field: query.owner_field.clone(),
    };
    owner_query.validate()?;
    if owner_query.owner.is_some() || owner_query.owner_field.is_some() {
        let view = owner_todo::view(service).await;
        let Some(snapshot) = view.snapshot else {
            return Err(ReadError(StatusCode::SERVICE_UNAVAILABLE, "hubspot_busy"));
        };
        let (owner, _) = snapshot.selection(&owner_query, &email);
        records.retain(|r| snapshot.matches(&r.id, owner_query.field(), owner.as_deref()));
    }
    let defs = load_defs(service).await;
    let snapshot = service.listing_index.state.read().await.snapshot.clone();
    let now = owner_todo::today(chrono::Utc::now());
    let as_of = snapshot.as_ref().map_or(now, |i| i.as_of(now));
    let deals = build_rows(
        &records,
        &defs,
        snapshot.as_ref().map(|i| i.records.as_slice()),
        as_of,
    );
    let name = service
        .batch("companies", std::slice::from_ref(&query.company), &["name"])
        .await
        .map_err(|error| tracing::warn!(code = error.1, "job-copy company name unavailable"))
        .ok()
        .and_then(|records| {
            records
                .into_iter()
                .find_map(|record| record.value("name").map(str::to_owned))
        });
    let pipelines: Vec<Value> = DELIVERY_PIPELINES
        .iter()
        .map(|(id, label)| json!({"id": id, "label": label}))
        .collect();
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(json!({
            "company": {"id": query.company, "name": name},
            "deals": deals,
            "applications_as_of": as_of,
            "delivery_pipelines": pipelines,
            "index_ready": snapshot.is_some(),
        })),
    ))
}

#[cfg(test)]
#[path = "listing_pipelines_tests.rs"]
mod tests;
