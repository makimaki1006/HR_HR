//! Synthetic index fixture and local latency probe. No production credentials or records.
use super::*;
use axum::{body::Body, http::Request, routing::any};
use std::sync::atomic::{AtomicUsize, Ordering};

fn synthetic_index_body(large: bool) -> String {
    if !large {
        return String::new();
    }
    // The body reader follows canonical column order: description precedes title.
    let prefix = "仕事内容：";
    let fields = "\nIndeed表示職種名：看護補助\n給与形態：時給\n基本給与 最小：0\n基本給与 最大：1800\n勤務時間：9時〜17時\n自由項目1のタイトル：休日・休暇\n自由項目1の内容：日曜";
    format!(
        "{prefix}{}{fields}",
        "x".repeat(13_500 - prefix.len() - fields.len())
    )
}

#[test]
fn synthetic_index_body_has_exact_summary_before_measuring() {
    let body = synthetic_index_body(true);
    assert_eq!(body.len(), 13_500);
    let record: Record = serde_json::from_value(
        json!({"id":"1", "properties":{"id_hrhakkaa":"synthetic", "hrh_kyuujinhyou_honbun":body}}),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(summary(&record, "hrh")).unwrap(),
        json!({"occupation":"看護補助","job_kind":null,"employment":"","location":null,"salary_kind":"時給","salary_min":"0","salary_max":"1800","hours":"9時〜17時","holidays":"日曜","body_changed_at":null})
    );
}

struct Fixture {
    service: JobReadService,
    calls: Arc<AtomicUsize>,
    payload_bytes: Arc<AtomicUsize>,
    server: tokio::task::JoinHandle<()>,
    association_calls: Arc<AtomicUsize>,
    fail_on: Arc<AtomicUsize>,
    fail_status: Arc<AtomicUsize>,
    max_active: Arc<AtomicUsize>,
    page_fail_on: Arc<AtomicUsize>,
    page_fail_status: Arc<AtomicUsize>,
    page_calls: Arc<AtomicUsize>,
    call_times: Arc<std::sync::Mutex<Vec<(bool, std::time::Instant)>>>,
    /// 一覧のページには出ない求人の項目 (batch read だけが返す)。1 件の差し替えの試験に使う。
    extra: Arc<std::sync::Mutex<BTreeMap<String, Value>>>,
    /// 書き込みで取っている間、一覧のページの応答を止める (作り直しを途中で止める)。
    page_gate: Arc<tokio::sync::RwLock<()>>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}
impl Fixture {
    async fn new(total: usize, latency: Duration) -> Self {
        Self::with_ids((1..=total as u128).collect(), latency, false, false).await
    }
    async fn with_ids(ids: Vec<u128>, latency: Duration, limited: bool, large_body: bool) -> Self {
        let total = ids.len();
        let ids = Arc::new(ids);
        let page_fail_on = Arc::new(AtomicUsize::new(usize::MAX));
        let page_fail_status = Arc::new(AtomicUsize::new(503));
        let page_calls = Arc::new(AtomicUsize::new(0));
        let call_times = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (page_failed, page_status, pages, times) = (
            page_fail_on.clone(),
            page_fail_status.clone(),
            page_calls.clone(),
            call_times.clone(),
        );
        let calls = Arc::new(AtomicUsize::new(0));
        let association_calls = Arc::new(AtomicUsize::new(0));
        let fail_on = Arc::new(AtomicUsize::new(usize::MAX));
        let fail_status = Arc::new(AtomicUsize::new(503));
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let (seen, failed, status, maximum) = (
            association_calls.clone(),
            fail_on.clone(),
            fail_status.clone(),
            max_active.clone(),
        );
        let payload_bytes = Arc::new(AtomicUsize::new(0));
        let payload = payload_bytes.clone();
        let extra = Arc::new(std::sync::Mutex::new(BTreeMap::<String, Value>::new()));
        let page_gate = Arc::new(tokio::sync::RwLock::new(()));
        let (extra_rows, gate) = (extra.clone(), page_gate.clone());
        let observed = calls.clone();
        let bandwidth = Arc::new(tokio::sync::Mutex::new(()));
        let app = Router::new().fallback(any(move |request: Request<Body>| {
            let calls = observed.clone();
            let bandwidth = bandwidth.clone();
            let payload = payload.clone();
            let (ids, page_failed, page_status, pages, times) = (ids.clone(), page_failed.clone(), page_status.clone(), pages.clone(), times.clone());
            let (seen, failed, status, active, maximum) = (seen.clone(), failed.clone(), status.clone(), active.clone(), maximum.clone());
            let (extra_rows, gate) = (extra_rows.clone(), gate.clone());
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                let path = request.uri().path().to_owned();
                times.lock().unwrap().push((path.ends_with("/search"), std::time::Instant::now()));
                let light = request.uri().query().is_some_and(|q| q.contains("properties=hs_object_id"));
                let wants_body = request.uri().query().is_some_and(|q| q.contains("hrh_kyuujinhyou_honbun"));
                let is_page = path == "/crm/v3/objects/0-420" && !light;
                let page_nth = if is_page { pages.fetch_add(1, Ordering::SeqCst) + 1 } else { 0 };
                if is_page { drop(gate.read().await); }
                let is_association = path.contains("/associations/");
                let nth = if is_association {
                    maximum.fetch_max(active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    seen.fetch_add(1, Ordering::SeqCst) + 1
                } else { 0 };
                tokio::time::sleep(if is_page {latency} else {latency.min(Duration::from_millis(if large_body { 30 } else { 200 }))}).await;
                if is_page && page_nth == page_failed.load(Ordering::SeqCst) {
                    return (StatusCode::from_u16(page_status.load(Ordering::SeqCst) as u16).unwrap(), Json(json!({}))).into_response();
                }
                if path.ends_with("/search") {
                    return Json(json!({"results":ids.last().map(|id| vec![json!({"id":id.to_string(),"properties":{}})]).unwrap_or_default(),"total":total})).into_response();
                }
                if is_association {
                    active.fetch_sub(1, Ordering::SeqCst);
                    if nth == failed.load(Ordering::SeqCst) {
                        return (StatusCode::from_u16(status.load(Ordering::SeqCst) as u16).unwrap(), Json(json!({}))).into_response();
                    }
                }
                if path == "/crm/v3/objects/0-420" {
                    let after = request.uri().query().unwrap_or("").split('&').find_map(|p|p.strip_prefix("after=")).and_then(|s|s.parse::<u128>().ok());
                    // Real 0-420 behavior verified 2026-10-15: after includes its ID.
                    let start = after.map(|a| ids.partition_point(|&id| id < a)).unwrap_or(0);
                    let end = (start + 100).min(total);
                    let results: Vec<_> = ids[start..end].iter().map(|id| {
                        if light { json!({"id":id.to_string(),"properties":{"hs_object_id":id.to_string()}}) }
                        else {
                            let position = ids.binary_search(id).unwrap();
                            let mut row = json!({"id":id.to_string(),"properties":{"id_hrhakkaa":format!("HR-{id}"),"hs_name":"合成求人","kyuujin_status":if position < 3000 {"公開中"} else {"公開終了"}}});
                            if large_body { row["properties"]["indeed_weekly_perf"] = json!("x".repeat(2300)); }
                            if wants_body { row["properties"]["hrh_kyuujinhyou_honbun"] = json!(synthetic_index_body(large_body)); }
                            row
                        }
                    }).collect();
                    let mut body = json!({"results":results,"total":total});
                    // next.after is the last ID + 1, even when the next ID is far away.
                    if end < total { body["paging"] = json!({"next":{"after":(ids[end-1] + 1).to_string()}}); }
                    if large_body && latency.is_zero() && !light {
                        let size = serde_json::to_vec(&body).unwrap().len();
                        payload.fetch_add(size, Ordering::SeqCst);
                        let _guard = bandwidth.lock().await;
                        tokio::time::sleep(Duration::from_secs_f64(size as f64 / 3_000_000.0)).await;
                    }
                    return Json(body).into_response();
                }
                let bytes = axum::body::to_bytes(request.into_body(),1_000_000).await.unwrap();
                let body: Value = serde_json::from_slice(&bytes).unwrap();
                let results: Vec<_> = body["inputs"].as_array().unwrap().iter().map(|v| {
                    let id = v["id"].as_str().unwrap();
                    if path == "/crm/v3/objects/0-420/batch/read" {
                        match extra_rows.lock().unwrap().get(id) {
                            Some(props) => json!({"id":id,"properties":props}),
                            None => json!({"id":id,"properties":{"hrh_kyuujinhyou_honbun":synthetic_index_body(large_body)}}),
                        }
                    } else if path.contains("/associations/") {
                        let targets = if path.contains("/deals/") {vec![json!({"toObjectId":(id.parse::<u128>().unwrap()%205+1).to_string()})]} else {vec![]};
                        json!({"from":{"id":id},"to":targets})
                    } else {
                        json!({"id":id,"properties":{"dealname":"合成案件","pipeline":"21596025"}})
                    }
                }).collect();
                let response = json!({"results":results});
                if large_body && latency.is_zero() && path == "/crm/v3/objects/0-420/batch/read" {
                    let size = serde_json::to_vec(&response).unwrap().len();
                    payload.fetch_add(size, Ordering::SeqCst);
                    let _guard = bandwidth.lock().await;
                    tokio::time::sleep(Duration::from_secs_f64(size as f64 / 3_000_000.0)).await;
                }
                Json(response).into_response()
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let service = if limited {
            JobReadService::from_client(
                crate::hubspot::HubSpotClient::with_gateway(
                    "synthetic".into(),
                    &base,
                    JobReadService::options(),
                    Arc::new(crate::hubspot::gateway::Gateway::new(
                        crate::hubspot::gateway::GatewayConfig::default(),
                    )),
                )
                .unwrap(),
            )
        } else {
            JobReadService::for_test(base)
        };
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            service,
            calls,
            payload_bytes,
            server,
            association_calls,
            fail_on,
            fail_status,
            max_active,
            page_fail_on,
            page_fail_status,
            page_calls,
            call_times,
            extra,
            page_gate,
        }
    }
}

// Large JSON responses must not block the fake server's request receiver on the
// client's single-thread executor. Production HubSpot runs independently.
fn probe_tracing() {
    let _ = tracing_subscriber::fmt()
        .with_ansi(false)
        .without_time()
        .try_init();
}
async fn serial_probe(f: &Fixture, ids: &[u128]) -> u128 {
    let started = std::time::Instant::now();
    let index = build_index(
        &f.service.listing_index,
        &f.service,
        vec![],
        Duration::ZERO,
        1,
    )
    .await
    .unwrap();
    let elapsed = started.elapsed().as_millis();
    assert_eq!(
        index
            .records
            .iter()
            .map(|r| numeric_id(&r.id).unwrap())
            .collect::<BTreeSet<_>>(),
        ids.iter().copied().collect()
    );
    assert_eq!(
        f.service.listing_index.state.read().await.read_count,
        41_000
    );
    let (second, ten) = assert_windows(f);
    eprintln!(
        "index_serial records=41000 elapsed_ms={elapsed} max_calls_1s={second} max_calls_10s={ten}"
    );
    elapsed
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "41,000-record local latency probe; run explicitly"]
async fn index_build_latency_probe() {
    probe_tracing();
    let ids = production_like_ids();
    let f = Fixture::with_ids(ids.clone(), Duration::from_millis(1200), true, true).await;
    let serial_ms = serial_probe(&f, &ids).await;
    parallel_probe(&f, &ids, serial_ms).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "41,000-record serial-only latency probe; run explicitly"]
async fn index_build_serial_latency_probe() {
    probe_tracing();
    let ids = production_like_ids();
    let f = Fixture::with_ids(ids.clone(), Duration::from_millis(1200), true, true).await;
    serial_probe(&f, &ids).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "41,000-record parallel-only latency probe; run explicitly"]
async fn index_build_parallel_latency_probe() {
    probe_tracing();
    let ids = production_like_ids();
    let f = Fixture::with_ids(ids.clone(), Duration::from_millis(1200), true, true).await;
    parallel_probe(&f, &ids, 0).await;
}
async fn parallel_probe(f: &Fixture, ids: &[u128], serial_ms: u128) {
    f.call_times.lock().unwrap().clear();
    for mode in ["cold", "warm"] {
        let started = std::time::Instant::now();
        refresh(&f.service.listing_index, &f.service, vec![], PAGE_PAUSE)
            .await
            .unwrap();
        let elapsed = started.elapsed();
        let state = f.service.listing_index.state.read().await;
        let index = state.snapshot.as_ref().unwrap();
        assert_eq!(index.records.len(), 41_000);
        assert_eq!(index.deals.len(), 205);
        assert_eq!(state.read_count, 41_000);
        assert_eq!(
            index
                .records
                .iter()
                .map(|r| numeric_id(&r.id).unwrap())
                .collect::<BTreeSet<_>>(),
            ids.iter().copied().collect()
        );
        // A cold build now acquires every body; restored builds reuse ended rows.
        let budget = if mode == "cold" { 180 } else { 90 };
        assert!(elapsed < Duration::from_secs(budget), "{mode}: {elapsed:?}");
        let (max_second, max_ten) = assert_windows(f);
        eprintln!("index_parallel mode={mode} records=41000 serial_ms={serial_ms} elapsed_ms={} max_calls_1s={max_second} max_calls_10s={max_ten}", elapsed.as_millis());
    }
}

#[tokio::test]
async fn sixth_association_call_can_fail_once_and_the_index_still_completes() {
    let f = Fixture::new(6_100, Duration::from_millis(1)).await;
    f.fail_on.store(6, Ordering::SeqCst);
    refresh(&f.service.listing_index, &f.service, vec![], PAGE_PAUSE)
        .await
        .unwrap();
    let state = f.service.listing_index.state.read().await;
    let index = state.snapshot.as_ref().unwrap();
    assert_eq!(index.records.len(), 6_100);
    assert!(index
        .records
        .iter()
        .all(|r| r.deal_ids.len() == 1 && r.indexed_application_count == Some(0)));
    assert_eq!(
        f.association_calls.load(Ordering::SeqCst),
        17,
        "8 range chunks per target + 1 retry; no restart"
    );
    assert!(!state.refresh_failed);
    assert_eq!(state.consecutive_failures, 0);
}

#[tokio::test]
async fn bad_request_is_not_retried_and_rebuild_backoff_starts_at_one_minute() {
    let f = Fixture::new(200, Duration::ZERO).await;
    f.fail_on.store(1, Ordering::SeqCst);
    f.fail_status.store(400, Ordering::SeqCst);
    let started = std::time::Instant::now();
    assert!(
        refresh(&f.service.listing_index, &f.service, vec![], PAGE_PAUSE)
            .await
            .is_err()
    );
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(f.association_calls.load(Ordering::SeqCst) <= 4);
    let mut state = f.service.listing_index.state.write().await;
    assert!(state.snapshot.is_none());
    assert!(state.refresh_failed);
    assert_eq!(state.consecutive_failures, 1);
    tokio::time::pause();
    let remaining = state.progress().retry_after_seconds.unwrap();
    assert!(
        (59..=60).contains(&remaining),
        "the first failed build must schedule its actual retry one minute later"
    );
    tokio::time::advance(Duration::from_secs(60)).await;
    assert!(state.retry_at.unwrap() <= tokio::time::Instant::now());
    for seconds in [120, 300, 600, 600] {
        state.failed();
        assert_eq!(state.progress().retry_after_seconds, Some(seconds));
    }
}

#[tokio::test]
async fn page_wait_is_removed_and_association_concurrency_is_bounded() {
    let f = Fixture::new(2_800, Duration::from_millis(200)).await;
    let started = std::time::Instant::now();
    refresh(&f.service.listing_index, &f.service, vec![], PAGE_PAUSE)
        .await
        .unwrap();
    assert!(PAGE_PAUSE.is_zero());
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "per-range batches and paced starts must not add the old 27-second page wait"
    );
    // A small range may need only one batch. Exercise a full four-way group too.
    let ids: Vec<_> = (1..=2800).map(|id| id.to_string()).collect();
    index_associations(&IndexReader::new(&f.service.hs.background()), &ids, "deals")
        .await
        .unwrap();
    let max = f.max_active.load(Ordering::SeqCst);
    assert!(
        (2..=4).contains(&max),
        "associations should run concurrently, at most four at once"
    );
    assert_eq!(f.service.listing_index.state.read().await.read_count, 2_800);
}

#[tokio::test]
async fn preparing_progress_is_returned_by_home_and_listings() {
    let f = Fixture::new(100, Duration::ZERO).await;
    {
        let mut state = f.service.listing_index.state.write().await;
        state.read_count = 12_300;
        state.estimated_total = Some(41_000);
    }
    let session = Session::new(None, Arc::new(tower_sessions::MemoryStore::default()), None);
    session
        .insert(SESSION_USER_KEY, "reader@example.test")
        .await
        .unwrap();
    session
        .insert(SESSION_LOGIN_METHOD_KEY, LOGIN_METHOD_GOOGLE_OIDC)
        .await
        .unwrap();
    let access = Access {
        service: Some(Arc::new(f.service.clone())),
        moc_path: None,
        moc_drive: Ok(None),
        snapshot_reader: None,
        snapshot_cache: Arc::default(),
        resolved_jobs: Arc::default(),
        images: None,
        drive_listings: BTreeSet::new(),
        drive_config_error: None,
    };
    let app = crate::handlers::job_copy_live::integration_tests::moc_state();
    let home = home::read(
        State(app.clone()),
        Extension(access.clone()),
        session.clone(),
        Query(Default::default()),
    )
    .await
    .unwrap()
    .into_response();
    let listings = read(
        State(app),
        Extension(access),
        session,
        Query(ListingsQuery::default()),
    )
    .await
    .unwrap()
    .into_response();
    for response in [home, listings] {
        let bytes = axum::body::to_bytes(response.into_body(), 100_000)
            .await
            .unwrap();
        let data: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(data["status"], "preparing");
        assert_eq!(
            data["progress"],
            json!({"read_count":12300,"estimated_total":41000,"retry_after_seconds":null})
        );
    }
}

fn production_like_ids() -> Vec<u128> {
    // Increasing, deliberately uneven gaps over 557e9..597e9; no production records.
    (0..41_000u128)
        .map(|i| {
            557_000_000_000 + 40_000_000_000 * (4 * i * 40_999 + i * i) / (5 * 40_999 * 40_999)
        })
        .collect()
}
fn assert_windows(f: &Fixture) -> (usize, usize) {
    let times = f.call_times.lock().unwrap();
    let times: Vec<_> = times
        .iter()
        .filter(|(search, _)| !search)
        .map(|(_, time)| *time)
        .collect();
    let max = |window| {
        times
            .iter()
            .enumerate()
            .map(|(i, t)| {
                times[i..]
                    .iter()
                    .take_while(|next| next.duration_since(*t) < window)
                    .count()
            })
            .max()
            .unwrap_or(0)
    };
    let (second, ten) = (max(Duration::from_secs(1)), max(Duration::from_secs(10)));
    if second > 8 {
        let (i, time) = times
            .iter()
            .enumerate()
            .find(|(i, t)| {
                times[*i..]
                    .iter()
                    .take_while(|next| next.duration_since(**t) < Duration::from_secs(1))
                    .count()
                    > 8
            })
            .unwrap();
        eprintln!(
            "receiver window offsets_us={:?}",
            times[i..]
                .iter()
                .take_while(|next| next.duration_since(*time) < Duration::from_secs(1))
                .map(|next| next.duration_since(*time).as_micros())
                .collect::<Vec<_>>()
        );
    }
    assert!(second <= 8, "maximum calls in 1s: {second}");
    assert!(ten <= 80, "maximum calls in 10s: {ten}");
    (second, ten)
}
#[tokio::test]
async fn half_open_boundaries_empty_and_single_record_ranges() {
    let f = Fixture::with_ids(vec![10, 20, 21, 40, 99], Duration::ZERO, false, false).await;
    let ranges = ranges_from_cuts(vec![10, 20, 21, 22, 30, 40, 100]);
    let mut all = BTreeSet::new();
    let mut counts = vec![];
    for (i, range) in ranges.into_iter().enumerate() {
        let (ids, _) = read_index_range(
            &f.service.listing_index,
            &IndexReader::new(&f.service.hs.background()),
            range,
            i,
            Duration::ZERO,
        )
        .await
        .unwrap();
        counts.push(ids.len());
        for id in ids {
            assert!(all.insert(id));
        }
    }
    assert_eq!(counts, vec![0, 1, 1, 1, 0, 0, 2, 0]);
    assert_eq!(
        all,
        [10, 20, 21, 40, 99]
            .map(|n| n.to_string())
            .into_iter()
            .collect()
    );
    assert_eq!(f.service.listing_index.state.read().await.read_count, 5);
}
#[tokio::test]
async fn failed_range_preserves_snapshot_and_one_transient_page_retries_locally() {
    let f = Fixture::new(2100, Duration::from_millis(1)).await;
    refresh(&f.service.listing_index, &f.service, vec![], PAGE_PAUSE)
        .await
        .unwrap();
    let old = f
        .service
        .listing_index
        .state
        .read()
        .await
        .snapshot
        .clone()
        .unwrap();
    let calls = f.page_calls.load(Ordering::SeqCst);
    f.page_fail_on.store(calls + 2, Ordering::SeqCst);
    f.page_fail_status.store(400, Ordering::SeqCst);
    assert!(
        refresh(&f.service.listing_index, &f.service, vec![], PAGE_PAUSE)
            .await
            .is_err()
    );
    assert!(Arc::ptr_eq(
        &old,
        f.service
            .listing_index
            .state
            .read()
            .await
            .snapshot
            .as_ref()
            .unwrap()
    ));
    // Drain cancellation before choosing the next call to fail.
    tokio::task::yield_now().await;
    f.page_fail_on
        .store(f.page_calls.load(Ordering::SeqCst) + 2, Ordering::SeqCst);
    f.page_fail_status.store(503, Ordering::SeqCst);
    let before = f.page_calls.load(Ordering::SeqCst);
    refresh(&f.service.listing_index, &f.service, vec![], PAGE_PAUSE)
        .await
        .unwrap();
    let retried = f.page_calls.load(Ordering::SeqCst) - before;
    f.page_fail_on.store(usize::MAX, Ordering::SeqCst);
    let before = f.page_calls.load(Ordering::SeqCst);
    refresh(&f.service.listing_index, &f.service, vec![], PAGE_PAUSE)
        .await
        .unwrap();
    assert_eq!(retried, f.page_calls.load(Ordering::SeqCst) - before + 1);
}
#[tokio::test]
async fn shared_gateway_windows_hold_for_concurrent_pages_and_batches() {
    let f = Fixture::with_ids((1..=1200).collect(), Duration::from_millis(5), true, false).await;
    refresh(&f.service.listing_index, &f.service, vec![], PAGE_PAUSE)
        .await
        .unwrap();
    assert_windows(&f);
    assert!(f.service.hs.background().last_rate_limit().is_none());
}

#[tokio::test]
async fn previous_index_quantiles_keep_new_low_and_high_ids_and_sparse_gaps() {
    let f = Fixture::with_ids(vec![10, 20, 21, 40, 99], Duration::ZERO, false, false).await;
    let rows = [20, 40].map(|id| {
        listing(
            &serde_json::from_value(json!({
                "id":id.to_string(), "properties":{"id_hrhakkaa":"synthetic"}
            }))
            .unwrap(),
        )
        .unwrap()
    });
    f.service.listing_index.state.write().await.snapshot = Some(Arc::new(Index {
        records: rows.to_vec(),
        titles: vec![],
        built_at: String::new(),
        deals: vec![],
    }));
    let reader = IndexReader::new(&f.service.hs.background());
    let ranges = index_ranges(&f.service.listing_index, &reader, 8)
        .await
        .unwrap();
    assert_eq!(
        ranges
            .iter()
            .map(|r| (r.lower, r.upper))
            .collect::<Vec<_>>(),
        vec![(0, Some(20)), (20, Some(40)), (40, None)]
    );
    assert_eq!(
        f.calls.load(Ordering::SeqCst),
        0,
        "previous distribution needs no probe"
    );
    refresh(&f.service.listing_index, &f.service, vec![], PAGE_PAUSE)
        .await
        .unwrap();
    let state = f.service.listing_index.state.read().await;
    assert_eq!(state.read_count, 5);
    assert_eq!(
        state
            .snapshot
            .as_ref()
            .unwrap()
            .records
            .iter()
            .map(|r| r.id.clone())
            .collect::<BTreeSet<_>>(),
        [10, 20, 21, 40, 99]
            .map(|n| n.to_string())
            .into_iter()
            .collect()
    );
}

#[tokio::test]
async fn inclusive_fixture_and_serial_paging_preserve_sparse_ids() {
    let ids: Vec<u128> = (0..203).map(|i| 557_000_000_000 + i * 17).collect();
    let f = Fixture::with_ids(ids.clone(), Duration::ZERO, false, false).await;
    let client = f.service.hs.background();
    let first = client
        .read_raw(
            false,
            "/crm/v3/objects/0-420",
            &[
                ("after", ids[0].to_string()),
                ("limit", "100".into()),
                ("properties", "hs_object_id".into()),
            ],
            None,
        )
        .await
        .unwrap()
        .body
        .unwrap();
    assert_eq!(first["results"][0]["id"], ids[0].to_string());
    assert_eq!(first["paging"]["next"]["after"], (ids[99] + 1).to_string());
    assert_ne!(ids[99] + 1, ids[100]);
    let index = build_index(
        &f.service.listing_index,
        &f.service,
        vec![],
        Duration::ZERO,
        1,
    )
    .await
    .unwrap();
    assert_eq!(
        index
            .records
            .iter()
            .map(|r| numeric_id(&r.id).unwrap())
            .collect::<BTreeSet<_>>(),
        ids.into_iter().collect()
    );
    assert_eq!(f.page_calls.load(Ordering::SeqCst), 3);
    assert_eq!(f.service.listing_index.state.read().await.read_count, 203);
}

#[tokio::test]
async fn next_cursor_must_exceed_last_id_but_need_not_equal_last_plus_one() {
    // Synthetic gap cursors also guard against accidentally requiring exact +1.
    for (next, second_next, valid) in [
        (10, 21, false),
        (9, 21, false),
        (0, 21, false),
        (15, 21, true),
        (15, 15, false),
        (15, 19, false),
    ] {
        let observed = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = observed.clone();
        let app = Router::new().fallback(any(move |request: Request<Body>| {
            let seen = seen.clone();
            async move {
                let after = request.uri().query().unwrap().split('&')
                    .find_map(|p| p.strip_prefix("after=")).unwrap().parse::<u128>().unwrap();
                seen.lock().unwrap().push(after);
                let record = |id: u128| json!({"id": id.to_string(), "properties":{"id_hrhakkaa":"synthetic"}});
                Json(if after == 10 {
                    json!({"results":[record(10)], "paging":{"next":{"after":next.to_string()}}})
                } else if after == 15 {
                    json!({"results":[record(20)], "paging":{"next":{"after":second_next.to_string()}}})
                } else {
                    assert_eq!(after, 21);
                    json!({"results":[record(30)]})
                })
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let service =
            JobReadService::for_test(format!("http://{}", listener.local_addr().unwrap()));
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let result = read_index_range(
            &service.listing_index,
            &IndexReader::new(&service.hs.background()),
            IdRange {
                lower: 10,
                upper: None,
            },
            0,
            Duration::ZERO,
        )
        .await;
        if valid {
            assert_eq!(
                result.unwrap().0,
                [10, 20, 30].map(|id| id.to_string()).into_iter().collect()
            );
            assert_eq!(*observed.lock().unwrap(), vec![10, 15, 21]);
        } else {
            assert_eq!(result.err().unwrap().1, "listing_paging_invalid");
            assert_eq!(
                *observed.lock().unwrap(),
                if next == 15 { vec![10, 15] } else { vec![10] }
            );
        }
        server.abort();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "41,000 synthetic records, 3 MB/s shared response bandwidth"]
async fn index_payload_latency_probe() {
    let f = Fixture::with_ids(production_like_ids(), Duration::ZERO, true, true).await;
    for mode in ["cold", "restored"] {
        if mode == "restored" {
            let index = f
                .service
                .listing_index
                .state
                .read()
                .await
                .snapshot
                .as_ref()
                .unwrap()
                .as_ref()
                .clone();
            let restored = snapshot::test_round_trip(index).await;
            f.service.listing_index.state.write().await.snapshot = Some(Arc::new(restored));
        }
        f.calls.store(0, Ordering::SeqCst);
        f.payload_bytes.store(0, Ordering::SeqCst);
        f.page_calls.store(0, Ordering::SeqCst);
        f.call_times.lock().unwrap().clear();
        let started = std::time::Instant::now();
        refresh(&f.service.listing_index, &f.service, vec![], PAGE_PAUSE)
            .await
            .unwrap();
        let elapsed = started.elapsed().as_millis();
        let state = f.service.listing_index.state.read().await;
        let index = state.snapshot.as_ref().unwrap();
        assert_eq!(index.records.len(), 41000);
        assert_eq!(index.deals.len(), 205);
        for row in &index.records {
            assert_eq!(row.summary.occupation.as_deref(), Some("看護補助"));
            assert_eq!(row.summary.salary_kind.as_deref(), Some("時給"));
            assert_eq!(row.summary.salary_min.as_deref(), Some("0"));
            assert_eq!(row.summary.salary_max.as_deref(), Some("1800"));
            assert_eq!(row.summary.hours.as_deref(), Some("9時〜17時"));
            assert_eq!(row.summary.holidays.as_deref(), Some("日曜"));
        }
        // Receiver windows are observations; dedicated gateway tests enforce limits.
        let times = f.call_times.lock().unwrap();
        let times: Vec<_> = times
            .iter()
            .filter(|(search, _)| !search)
            .map(|(_, time)| *time)
            .collect();
        let max = |window| {
            times
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    times[i..]
                        .iter()
                        .take_while(|next| next.duration_since(*t) < window)
                        .count()
                })
                .max()
                .unwrap_or(0)
        };
        let (one, ten) = (max(Duration::from_secs(1)), max(Duration::from_secs(10)));
        eprintln!("payload_probe mode={mode} records=41000 active=3000 elapsed_ms={elapsed} bytes={} pages={} calls={} max_1s={one} max_10s={ten}",f.payload_bytes.load(Ordering::SeqCst),f.page_calls.load(Ordering::SeqCst),f.calls.load(Ordering::SeqCst));
    }
}

/// リクロジ向けに作った公開前の求人 (一覧のページには出ない ID)。取引は `id % 205 + 1`。
fn add_prepublication_listing(f: &Fixture, id: &str) {
    f.extra.lock().unwrap().insert(
        id.to_owned(),
        json!({"reclogi_moto_hr_kyuujin_id":"1234567","kyuujin_status":"公開前","hs_name":"合成のリクロジ求人"}),
    );
}
/// 一覧のページの応答を止めたまま (呼び出し側が `page_gate` の書き込みを持つ) 作り直しを始め、
/// 作り直しが始まってページで止まるまで待つ。
async fn start_paused_refresh(f: &Fixture) -> tokio::task::JoinHandle<Result<(), ReadError>> {
    let (cache, service) = (f.service.listing_index.clone(), f.service.clone());
    let pages = f.page_calls.load(Ordering::SeqCst);
    let task = tokio::spawn(async move { refresh(&cache, &service, vec![], PAGE_PAUSE).await });
    for _ in 0..500 {
        if f.service.listing_index.state.read().await.refreshing
            && f.page_calls.load(Ordering::SeqCst) > pages
        {
            return task;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("作り直しが始まりませんでした");
}
fn deal_count(index: &Index, id: &str) -> Option<usize> {
    index.deals.iter().find(|d| d.id == id).map(|d| d.count)
}

#[tokio::test]
async fn a_listing_added_during_a_rebuild_stays_in_the_rebuilt_index() {
    let f = Fixture::new(200, Duration::ZERO).await;
    refresh(&f.service.listing_index, &f.service, vec![], PAGE_PAUSE)
        .await
        .unwrap();
    // 取引 181 は求人 180 だけに付いている。新しい求人 1000 も取引 181 (1000 % 205 + 1) に付く。
    assert_eq!(
        deal_count(
            f.service
                .listing_index
                .state
                .read()
                .await
                .snapshot
                .as_ref()
                .unwrap(),
            "181"
        ),
        Some(1)
    );
    add_prepublication_listing(&f, "1000");
    let gate = f.page_gate.write().await;
    let task = start_paused_refresh(&f).await;
    refresh_listing(&f.service, "1000", &[]).await.unwrap();
    assert!(f
        .service
        .listing_index
        .state
        .read()
        .await
        .listing_updates
        .contains_key("1000"));
    drop(gate);
    task.await.unwrap().unwrap();
    let state = f.service.listing_index.state.read().await;
    assert!(state.listing_updates.is_empty());
    let index = state.snapshot.as_ref().unwrap();
    assert_eq!(index.records.len(), 201);
    let row = index.records.iter().find(|r| r.id == "1000").unwrap();
    assert_eq!((row.media, row.media_job_id.as_str()), ("reclogi", ""));
    assert_eq!(row.publication_status.as_deref(), Some("掲載前"));
    assert_eq!(row.deal_ids, ["181"]);
    assert_eq!(deal_count(index, "181"), Some(2));
    assert_eq!(index.deals.iter().map(|d| d.count).sum::<usize>(), 201);
}

#[tokio::test]
async fn a_failed_rebuild_keeps_the_added_listing_in_the_previous_index() {
    let f = Fixture::new(200, Duration::ZERO).await;
    refresh(&f.service.listing_index, &f.service, vec![], PAGE_PAUSE)
        .await
        .unwrap();
    add_prepublication_listing(&f, "1000");
    // 作り直しの 2 枚目のページを 400 にして失敗させる。
    f.page_fail_on
        .store(f.page_calls.load(Ordering::SeqCst) + 2, Ordering::SeqCst);
    f.page_fail_status.store(400, Ordering::SeqCst);
    let gate = f.page_gate.write().await;
    let task = start_paused_refresh(&f).await;
    refresh_listing(&f.service, "1000", &[]).await.unwrap();
    drop(gate);
    assert!(task.await.unwrap().is_err());
    let state = f.service.listing_index.state.read().await;
    assert!(state.refresh_failed);
    assert!(state.listing_updates.is_empty());
    let index = state.snapshot.as_ref().unwrap();
    assert_eq!(index.records.len(), 201);
    let row = index.records.iter().find(|r| r.id == "1000").unwrap();
    assert_eq!(row.deal_ids, ["181"]);
    assert_eq!(deal_count(index, "181"), Some(2));
}
