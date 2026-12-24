use super::*;
fn date(day: &str) -> NaiveDate {
    NaiveDate::parse_from_str(day, "%Y-%m-%d").unwrap()
}
fn history(key: &str, entries: &[(&str, &str)]) -> Value {
    json!({"properties":{key:entries.last().unwrap().1}, "propertiesWithHistory":{key:entries.iter().map(|(at,value)| json!({"timestamp":at,"value":value})).collect::<Vec<_>>()}})
}
#[test]
fn first_record_and_same_value_rewrites_do_not_count() {
    let (start, end) = bounds(date("2026-10-16"));
    let first = history("hs_name", &[("2026-10-15T01:00:00Z", "配送")]);
    assert_eq!(detect(&first, start, end), BTreeMap::new());
    let same = history(
        "hs_name",
        &[
            ("2026-10-01T00:00:00Z", "配送"),
            ("2026-10-15T01:00:00Z", "配送"),
        ],
    );
    assert_eq!(detect(&same, start, end), BTreeMap::new());
}
#[test]
fn jst_window_includes_six_days_ago_midnight_and_excludes_next_midnight() {
    let (start, end) = bounds(date("2026-10-16"));
    assert_eq!(start.to_rfc3339(), "2026-10-09T15:00:00+00:00");
    assert_eq!(end.to_rfc3339(), "2026-10-16T15:00:00+00:00");
    for (at, expected) in [
        ("2026-10-09T14:59:59.999Z", false),
        ("2026-10-09T15:00:00Z", true),
        ("2026-10-16T14:59:59.999Z", true),
        ("2026-10-16T15:00:00Z", false),
    ] {
        let data = history("hs_name", &[("2026-10-01T00:00:00Z", "配送"), (at, "倉庫")]);
        assert_eq!(
            detect(&data, start, end).contains_key("求人名"),
            expected,
            "{at}"
        );
    }
}
#[test]
fn earlier_change_counts_even_when_current_value_was_reverted() {
    let (start, end) = bounds(date("2026-10-16"));
    let data = history(
        "hs_name",
        &[
            ("2026-10-01T00:00:00Z", "配送"),
            ("2026-10-11T00:00:00Z", "倉庫"),
            ("2026-10-12T00:00:00Z", "配送"),
            ("2026-10-13T00:00:00Z", "配送"),
        ],
    );
    assert_eq!(
        detect(&data, start, end)["求人名"].to_rfc3339(),
        "2026-10-12T00:00:00+00:00"
    );
}
#[test]
fn ambiguous_or_invalid_history_cannot_establish_change() {
    let (start, end) = bounds(date("2026-10-16"));
    let mut data = history(
        "hs_name",
        &[
            ("2026-10-01T00:00:00Z", "配送"),
            ("2026-10-11T00:00:00Z", "倉庫"),
            ("2026-10-11T00:00:00Z", "配送"),
        ],
    );
    assert!(detect(&data, start, end).is_empty());
    data = history(
        "hs_name",
        &[
            ("2026-10-01T00:00:00Z", "配送"),
            ("2026-10-11T00:00:00Z", "倉庫"),
        ],
    );
    data["properties"]["hs_name"] = json!("別の値");
    assert!(detect(&data, start, end).is_empty());
    data["propertiesWithHistory"]["hs_name"][0]["timestamp"] = json!("invalid");
    assert!(detect(&data, start, end).is_empty());
}
#[test]
fn salary_uses_summary_fields_for_both_media() {
    let (start, end) = bounds(date("2026-10-16"));
    for key in ["hrh_kyuujinhyou_honbun", "shigotonaiyou"] {
        let data = history(
            key,
            &[
                (
                    "2026-10-01T00:00:00Z",
                    "基本給与 最小：1000\n基本給与 最大：1500\n",
                ),
                (
                    "2026-10-11T00:00:00Z",
                    "基本給与 最小：1200\n基本給与 最大：1800\n",
                ),
            ],
        );
        assert_eq!(
            detect(&data, start, end)
                .keys()
                .copied()
                .collect::<Vec<_>>(),
            vec!["本文", "給与"]
        );
        assert_eq!(
            salary(data["properties"][key].as_str().unwrap(), false),
            vec![Some("1200".into()), Some("1800".into())]
        );
    }
    for key in ["hrh_kyuujinhyou_honbun", "kyuuyokeitai"] {
        let (a, b) = if key == "kyuuyokeitai" {
            ("時給", "月給")
        } else {
            ("給与形態：1\n", "給与形態：2\n")
        };
        let data = history(
            key,
            &[("2026-10-01T00:00:00Z", a), ("2026-10-11T00:00:00Z", b)],
        );
        assert!(detect(&data, start, end).contains_key("給与"));
    }
    let data = history(
        "hrh_kyuujinhyou_honbun",
        &[
            (
                "2026-10-01T00:00:00Z",
                "仕事内容：配送\n基本給与 最小：1000\n",
            ),
            (
                "2026-10-11T00:00:00Z",
                "仕事内容：倉庫\n基本給与 最小：1000\n",
            ),
        ],
    );
    assert_eq!(
        detect(&data, start, end)
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        vec!["本文"]
    );
}
#[test]
fn listings_count_once_with_multiple_deals_and_sort_newest_first() {
    let (start, end) = bounds(date("2026-10-16"));
    let mut ended = history(
        "hs_name",
        &[
            ("2026-10-01T00:00:00Z", "配送"),
            ("2026-10-11T00:00:00Z", "倉庫"),
        ],
    );
    ended["properties"]["kyuujin_status"] = json!("掲載終了");
    let changed = BTreeMap::from([
        ("1".into(), detect(&ended, start, end)),
        ("2".into(), BTreeMap::from([("給与", start)])),
        (
            "3".into(),
            BTreeMap::from([("本文", start + chrono::Duration::days(2))]),
        ),
        ("4".into(), BTreeMap::from([("本文", start)])),
    ]);
    let associations = BTreeMap::from([
        (
            "1".into(),
            vec!["10".into(), "10".into(), "20".into(), "30".into()],
        ),
        ("2".into(), vec!["10".into()]),
        ("3".into(), vec!["20".into()]),
        ("4".into(), vec!["30".into()]),
    ]);
    let deals: Vec<Record> = serde_json::from_value(json!([
        {"id":"10","properties":{"dealname":"合成案件A","pipeline":"21596025"}},
        {"id":"20","properties":{"dealname":"合成案件B","pipeline":"743961896"}},
        {"id":"30","properties":{"dealname":"合成対象外","pipeline":"other"}}
    ]))
    .unwrap();
    let report = aggregate(&changed, &associations, &deals);
    assert_eq!(report.count, 3);
    assert_eq!(
        report
            .listings
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>(),
        vec!["3", "1", "2"]
    );
    assert_eq!(
        report.listings[1]
            .deals
            .iter()
            .map(|d| d.id.as_str())
            .collect::<Vec<_>>(),
        vec!["10", "20"]
    );
    assert_eq!(report.listings[1].fields, BTreeSet::from(["求人名"]));
    assert_eq!(report.listings[2].fields, BTreeSet::from(["給与"]));
}

/// 本番読み取り専用の計測。出力は件数と呼び出し回数のみ。
#[tokio::test]
#[ignore]
async fn production_read_probe() {
    let token = std::env::var("HUBSPOT_ACCESS_TOKEN").expect("token supplied through environment");
    let mut service = JobReadService::new(token).unwrap();
    service.hs = service.hs.background();
    let today = (Utc::now() + chrono::Duration::hours(9)).date_naive();
    let (start, _) = bounds(today);
    let mut stats = Stats::default();
    let ids = candidates(
        &service,
        start.timestamp_millis(),
        Utc::now().timestamp_millis(),
        &mut stats,
    )
    .await
    .unwrap();
    eprintln!(
        "recent_changes_search day={today} candidates={} search_calls={}",
        stats.candidates, stats.search_calls
    );
    let changed = histories(
        &service,
        &to_read(&ids, &Seen::default()),
        start,
        Utc::now(),
        &mut stats,
    )
    .await;
    let usage = service.hs.gateway().snapshot();
    eprintln!("recent_changes_history candidates={} search_calls={} history_calls={} network_calls={} rate_limited={}",stats.candidates,stats.search_calls,stats.history_calls,usage.total_calls,usage.rate_limited);
    let changed = changed.unwrap();
    let report = resolve(&service, &changed.fields).await.unwrap();
    let usage = service.hs.gateway().snapshot();
    eprintln!("recent_changes_probe day={today} candidates={} search_calls={} history_calls={} changed_listings={} delivery_listings={} network_calls={} network_search_calls={} rate_limited={}",stats.candidates,stats.search_calls,stats.history_calls,changed.fields.len(),report.count,usage.total_calls,usage.search_calls,usage.rate_limited);
}

#[tokio::test]
async fn search_splits_over_limit_before_paging_and_deduplicates_ids() {
    use axum::{body::Body, http::Request, routing::post};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let app = Router::new().route("/crm/v3/objects/0-420/search", post(move |req: Request<Body>| {
        let calls=observed.clone();
        async move {
            calls.fetch_add(1,Ordering::SeqCst);
            let body: Value=serde_json::from_slice(&axum::body::to_bytes(req.into_body(),10000).await.unwrap()).unwrap();
            let filters=body["filterGroups"][0]["filters"].as_array().unwrap();
            let low=filters[0]["value"].as_str().unwrap().parse::<i64>().unwrap();
            let high=filters[1]["value"].as_str().unwrap().parse::<i64>().unwrap();
            assert!(body["properties"].as_array().unwrap().contains(&json!(STATUS)));
            assert!(body.get("propertiesWithHistory").is_none());
            if high-low>10 { assert!(body.get("after").is_none()); Json(json!({"total":10000,"results":[]})) }
            else if body.get("after").is_none() { Json(json!({"total":2,"results":[{"id":low.to_string()}],"paging":{"next":{"after":"1"}}})) }
            else { Json(json!({"total":2,"results":[{"id":(low+1).to_string()}]})) }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = JobReadService::for_test(format!("http://{}", listener.local_addr().unwrap()));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut stats = Stats::default();
    let ids = candidates(&service, 100, 120, &mut stats).await.unwrap();
    assert_eq!(ids.into_keys().collect::<Vec<_>>(), [100, 101, 110, 111]);
    assert_eq!(stats.candidates, 4);
    assert_eq!(stats.search_calls, 5);
    assert_eq!(calls.load(Ordering::SeqCst), 5);
    server.abort();
}

#[tokio::test]
async fn cold_and_stale_reads_never_wait_and_share_one_background_refresh() {
    use axum::{body::Body, http::Request, routing::any};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let calls = Arc::new(AtomicUsize::new(0));
    let fails = Arc::new(AtomicBool::new(false));
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let (observed, failing, wait) = (calls.clone(), fails.clone(), gate.clone());
    let today = (Utc::now() + chrono::Duration::hours(9)).date_naive();
    let (start, _) = bounds(today);
    let at = (start + chrono::Duration::hours(1)).to_rfc3339();
    let app=Router::new().fallback(any(move |req: Request<Body>| {
        let (calls,fails,gate,at)=(observed.clone(),failing.clone(),wait.clone(),at.clone());
        async move {
            calls.fetch_add(1,Ordering::SeqCst);
            let path=req.uri().path().to_owned();
            if path.ends_with("/search") { gate.acquire().await.unwrap().forget(); }
            if fails.load(Ordering::SeqCst) { return (StatusCode::FORBIDDEN,Json(json!({}))).into_response(); }
            let value=if path.ends_with("/search") { json!({"total":1,"results":[{"id":"1"}]}) }
            else if path=="/crm/v3/objects/0-420/batch/read" {
                let body:Value=serde_json::from_slice(&axum::body::to_bytes(req.into_body(),10000).await.unwrap()).unwrap();
                assert_eq!(body["propertiesWithHistory"],json!(PROPERTIES));
                let mut row=history("hs_name",&[("2020-01-01T00:00:00Z","旧求人"),(&at,"新求人")]);
                row["id"]=json!("1"); row["properties"]["kyuujin_status"]=json!("掲載終了");
                json!({"results":[row]})
            } else if path=="/crm/v4/associations/0-420/deals/batch/read" { json!({"results":[{"from":{"id":"1"},"to":[{"toObjectId":10}]}]}) }
            else if path=="/crm/v3/objects/deals/batch/read" { json!({"results":[{"id":"10","properties":{"dealname":"合成案件","pipeline":"21596025"}}]}) }
            else if path=="/crm/v4/associations/deals/companies/batch/read" { json!({"results":[{"from":{"id":"10"},"to":[{"toObjectId":100}]}]}) }
            else if path=="/crm/v3/objects/companies/batch/read" { json!({"results":[{"id":"100","properties":{"name":"合成会社"}}]}) }
            else { panic!("unexpected read"); };
            Json(value).into_response()
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = JobReadService::for_test(format!("http://{}", listener.local_addr().unwrap()));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let records = serde_json::from_value::<Vec<Record>>(json!([
        {"id":"1","properties":{"hs_name":"合成終了求人","id_airwork":"synthetic","kyuujin_status":"公開終了"}}
    ])).unwrap();
    listings::seed_recent_change_index(&service, &records).await;
    for _ in 0..20 {
        assert_eq!(
            tokio::time::timeout(Duration::from_millis(100), answer(&service, today, false))
                .await
                .unwrap()["status"],
            "preparing"
        );
    }
    gate.add_permits(1);
    settle(&service).await;
    let ready = answer(&service, today, false).await;
    assert_eq!(ready["status"], "ready");
    assert_eq!(ready["report"]["count"], 1);
    assert_eq!(
        ready["report"]["listings"][0]["deals"][0]["company"],
        "合成会社"
    );
    assert_eq!(ready["report"]["listings"][0]["title"], "合成終了求人");
    assert_eq!(ready["report"]["listings"][0]["media"], "airwork");
    assert_eq!(
        ready["report"]["listings"][0]["publication_status"],
        "掲載終了"
    );
    assert_eq!(ready["report"]["listings"][0]["fields"], json!(["求人名"]));
    assert_eq!(calls.load(Ordering::SeqCst), 6);
    assert_eq!(answer(&service, today, false).await, ready);
    assert_eq!(calls.load(Ordering::SeqCst), 6);
    assert_eq!(TTL, Duration::from_secs(10_800));
    service
        .recent_changes
        .state
        .lock()
        .await
        .snapshot
        .as_mut()
        .unwrap()
        .1 = Instant::now() - Duration::from_secs(10_799);
    assert_eq!(answer(&service, today, false).await, ready);
    assert_eq!(calls.load(Ordering::SeqCst), 6);
    service
        .recent_changes
        .state
        .lock()
        .await
        .snapshot
        .as_mut()
        .unwrap()
        .1 = Instant::now() - Duration::from_secs(10_800);
    // 期限が切れても、要求が来るまでは更新を始めない。
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(calls.load(Ordering::SeqCst), 6);
    assert!(!service.recent_changes.state.lock().await.refreshing);
    fails.store(true, Ordering::SeqCst);
    for _ in 0..20 {
        let stale =
            tokio::time::timeout(Duration::from_millis(100), answer(&service, today, false))
                .await
                .unwrap();
        assert_eq!(stale["report"], ready["report"]);
        assert_eq!(stale["status"], "ready");
        assert_eq!(stale["stale"], true);
        assert_eq!(stale["refreshing"], true);
    }
    gate.add_permits(1);
    settle(&service).await;
    let failed = answer(&service, today, false).await;
    assert_eq!(failed["report"], ready["report"]);
    assert_eq!(failed["refresh_failed"], true);
    assert_eq!(calls.load(Ordering::SeqCst), 7);
    assert_eq!(
        answer(&service, today + chrono::Duration::days(1), false).await["status"],
        "ready"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 7);
    assert_eq!(
        service.hs.background().priority(),
        crate::hubspot::gateway::Priority::Background
    );
    server.abort();
}
async fn settle(service: &JobReadService) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while service.recent_changes.state.lock().await.refreshing {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn history_batches_are_at_most_twenty_five_and_partial_results_fail() {
    use axum::routing::post;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let sizes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let partial = Arc::new(AtomicBool::new(false));
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let (observed, missing, running, maximum) =
        (sizes.clone(), partial.clone(), active.clone(), peak.clone());
    let app = Router::new().route(
        "/crm/v3/objects/0-420/batch/read",
        post(move |Json(body): Json<Value>| {
            let (sizes, partial, active, peak) = (
                observed.clone(),
                missing.clone(),
                running.clone(),
                maximum.clone(),
            );
            async move {
                let count = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(count, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(30)).await;
                active.fetch_sub(1, Ordering::SeqCst);
                let inputs = body["inputs"].as_array().unwrap();
                sizes.lock().unwrap().push(inputs.len());
                assert!(inputs.len() <= 25);
                let mut rows: Vec<_> = inputs
                    .iter()
                    .map(|v| json!({"id":v["id"],"properties":{},"propertiesWithHistory":{}}))
                    .collect();
                if partial.load(Ordering::SeqCst) {
                    rows.pop();
                }
                Json(json!({"results":rows}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = JobReadService::for_test(format!("http://{}", listener.local_addr().unwrap()));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let ids: Vec<_> = (1..=201).map(|id| id.to_string()).collect();
    let (start, end) = bounds(date("2026-10-16"));
    let mut stats = Stats::default();
    assert!(histories(&service, &ids, start, end, &mut stats)
        .await
        .unwrap()
        .fields
        .is_empty());
    sizes.lock().unwrap().sort_unstable();
    let mut expected = vec![25; 8];
    expected.insert(0, 1);
    assert_eq!(*sizes.lock().unwrap(), expected);
    assert_eq!(stats.history_calls, 9);
    assert_eq!(peak.load(Ordering::SeqCst), 2);
    partial.store(true, Ordering::SeqCst);
    assert!(histories(&service, &ids, start, end, &mut stats)
        .await
        .is_err());
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn restored_previous_day_is_visible_until_refresh_succeeds_then_survives_restart() {
    use axum::routing::any;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (audit, _) = crate::audit::fake_turso::start_sqlite_audit().await;
    let now = Utc::now();
    let today = owner_todo::today(now);
    let old_day = today - chrono::Duration::days(1);
    let old_report: Report = serde_json::from_value(json!({"count":1,"listings":[{
        "id":"123","title":"合成求人","media":"hrh","publication_status":"掲載中",
        "deals":[{"id":"456","name":"合成案件","company":"合成事業所"}],
        "fields":["本文","給与","求人名"],"last_changed_at":now.to_rfc3339()
    }]}))
    .unwrap();
    // 状態の履歴は画面へは返さない（掲載の動きに直して `moves` で返す）。
    let mut expected = serde_json::to_value(&old_report).unwrap();
    expected.as_object_mut().unwrap().remove("statuses");
    report_snapshot::persist(
        Some(audit.clone()),
        report_snapshot::Kind::Recent,
        Arc::new(SavedReport {
            day: old_day,
            report: old_report,
            seen: Seen {
                values: BTreeMap::from([(123, 7)]),
                moved: BTreeSet::from([123]),
            },
        }),
        now,
    )
    .await;
    let calls = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let (count, blocked) = (calls.clone(), gate.clone());
    let app = Router::new().fallback(any(move || {
        let (count, blocked) = (count.clone(), blocked.clone());
        async move {
            count.fetch_add(1, Ordering::SeqCst);
            blocked.acquire().await.unwrap().forget();
            Json(json!({"total":0,"results":[]}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut service = JobReadService::for_test(base.clone());
    service.audit = Some(audit.clone());
    let stale = answer(&service, today, false).await;
    assert_eq!(stale["report"], expected);
    // 値の控えも戻る。作り直しが終わるまで前の控えのまま。
    assert_eq!(
        service.recent_changes.state.lock().await.seen.values,
        BTreeMap::from([(123, 7)])
    );
    assert_eq!(stale["status"], "ready");
    assert_eq!(
        stale["stale"], true,
        "日付の違う結果は3時間以内でも更新する"
    );
    assert_eq!(stale["refreshing"], true);
    for _ in 0..5 {
        assert_eq!(answer(&service, today, false).await["report"], expected);
    }
    gate.add_permits(20);
    settle(&service).await;
    let fresh = answer(&service, today, false).await;
    assert_eq!(fresh["report"]["count"], 0);
    assert_eq!(fresh["stale"], false);
    let before_restart = calls.load(Ordering::SeqCst);
    let mut restarted = JobReadService::for_test(base);
    restarted.audit = Some(audit);
    assert_eq!(answer(&restarted, today, false).await, fresh);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        before_restart,
        "復元した日時から期限を判定する"
    );
    server.abort();
}

#[test]
fn measure_synthetic_recent_report_41000() {
    let now = Utc::now();
    let report = SavedReport {
        day: owner_todo::today(now),
        seen: Seen {
            values: (0..41_000u64)
                .map(|i| (i + 100000, (i as u32).wrapping_mul(2_654_435_761)))
                .collect(),
            moved: (100000..101000).collect(),
        },
        report: Report {
            statuses: Some(
                (0..5_000)
                    .map(|i| StatusLog {
                        id: (i + 100000).to_string(),
                        before: vec![],
                        steps: vec![StatusStep {
                            at: now - chrono::Duration::seconds(i),
                            value: "公開終了".into(),
                        }],
                        vanished: Some(false),
                    })
                    .collect(),
            ),
            count: 41_000,
            listings: (0..41_000)
                .map(|i| ChangedListing {
                    id: (i + 100000).to_string(),
                    title: Some(format!("合成求人{i}・配送と倉庫作業")),
                    media: Some(if i % 2 == 0 { "hrh" } else { "airwork" }.into()),
                    publication_status: Some("掲載中".into()),
                    deals: vec![ChangedDeal {
                        id: (i % 500 + 800000).to_string(),
                        name: Some(format!("合成案件{}", i % 500)),
                        company: Some(format!("合成事業所{}", i % 500)),
                    }],
                    fields: BTreeSet::from(["本文", "給与", "求人名"]),
                    last_changed_at: now - chrono::Duration::seconds(i),
                })
                .collect(),
        },
    };
    let (json, gzip, parts, base64) = report_snapshot::sizes(&report);
    eprintln!("synthetic_recent count=41000 json={json} gzip={gzip} parts={parts} base64={base64}");
    // 全求人が 7 日で変わり、5,000 件の状態も動いた極端な場合でも 2 分割に収まる。
    assert!(parts <= 2);
}

#[test]
fn status_steps_keep_the_state_before_the_window_and_report_unreadable_history() {
    let (start, end) = bounds(date("2026-10-16"));
    let values = |v: Vec<StatusStep>| v.into_iter().map(|s| s.value).collect::<Vec<_>>();
    let read = |entries: &[(&str, &str)]| {
        status_steps(&history(STATUS, entries), start, end)
            .unwrap()
            .map(|(before, steps)| (values(before), values(steps)))
    };
    // 同じ値の書き直しは変化に数えない。
    assert_eq!(
        read(&[
            ("2026-10-01T00:00:00Z", "公開中"),
            ("2026-10-11T00:00:00Z", "公開中"),
            ("2026-10-12T00:00:00Z", "公開終了"),
            ("2026-10-13T00:00:00Z", "公開中"),
        ]),
        Some((
            vec!["公開中".into()],
            vec!["公開終了".into(), "公開中".into()]
        ))
    );
    // 期間の前に「公開前」をはさんでも、その前に公開中だったことを残す。
    assert_eq!(
        read(&[
            ("2026-09-01T00:00:00Z", "公開終了"),
            ("2026-09-10T00:00:00Z", "公開中"),
            ("2026-10-01T00:00:00Z", "公開前"),
            ("2026-10-12T00:00:00Z", "公開終了"),
        ]),
        Some((
            vec!["公開中".into(), "公開前".into()],
            vec!["公開終了".into()]
        ))
    );
    assert_eq!(
        read(&[("2026-10-12T00:00:00Z", "公開中")]),
        Some((vec![], vec!["公開中".into()]))
    );
    assert_eq!(read(&[("2026-10-01T00:00:00Z", "公開中")]), None);
    // 今の値と合わない履歴は、変化なしではなく「読めなかった」。
    let mut broken = history(STATUS, &[("2026-10-12T00:00:00Z", "公開中")]);
    broken["properties"][STATUS] = json!("公開終了");
    assert!(status_steps(&broken, start, end).is_err());
    // 状態の変化は「直近7日に変更」（本文・給与・求人名）には数えない。
    let data = history(
        STATUS,
        &[
            ("2026-10-01T00:00:00Z", "公開中"),
            ("2026-10-12T00:00:00Z", "公開終了"),
        ],
    );
    assert!(detect(&data, start, end).is_empty());
}

/// 掲載の動きはテスターだけ。ほかの人の応答に項目を足さず、古い保存の作り直し（HubSpot の読み取り）も始めない。
#[tokio::test]
async fn only_testers_get_the_moves_and_trigger_the_rebuild_for_them() {
    use crate::auth::{consulting_testers::ConsultingTesters, LOGIN_METHOD_GOOGLE_OIDC};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let app = Router::new().fallback(axum::routing::any(move || {
        count.fetch_add(1, Ordering::SeqCst);
        async { Json(json!({"total":0,"results":[]})) }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = JobReadService::for_test(format!("http://{}", listener.local_addr().unwrap()));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    // 状態の記録が無い、期限内の古い保存。
    {
        let mut cache = service.recent_changes.state.lock().await;
        let old: Report = serde_json::from_value(json!({"count":0,"listings":[]})).unwrap();
        cache.snapshot = Some((owner_todo::today(Utc::now()), Instant::now(), Arc::new(old)));
        cache.built_at = Some(Utc::now());
    }
    let mut state = crate::handlers::admin::contract_tests::test_state(None);
    let config = &mut Arc::get_mut(&mut state).unwrap().config;
    config.allowed_domains = vec!["example.test".into()];
    config.consulting_testers = ConsultingTesters::from_list("tester@example.test");
    let access = Access {
        service: Some(Arc::new(service.clone())),
        moc_path: None,
        moc_drive: Ok(None),
        snapshot_reader: None,
        snapshot_cache: Default::default(),
        resolved_jobs: Default::default(),
        images: None,
        drive_listings: BTreeSet::new(),
        drive_config_error: None,
    };
    let get = |email: &'static str| {
        let (state, access) = (state.clone(), access.clone());
        async move {
            let store = Arc::new(tower_sessions::MemoryStore::default());
            let session = Session::new(None, store, None);
            session.insert(SESSION_USER_KEY, email).await.unwrap();
            session
                .insert(SESSION_LOGIN_METHOD_KEY, LOGIN_METHOD_GOOGLE_OIDC)
                .await
                .unwrap();
            let query = Query(serde_json::from_value(json!({})).unwrap());
            let response = read(State(state), Extension(access), session, query)
                .await
                .ok()
                .unwrap()
                .into_response();
            let body = axum::body::to_bytes(response.into_body(), 100_000);
            serde_json::from_slice::<Value>(&body.await.unwrap()).unwrap()
        }
    };
    let other = get("other@example.test").await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(other["status"], "ready");
    assert!(other.get("moves").is_none());
    assert_eq!(other["refreshing"], false);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let tester = get("tester@example.test").await;
    assert_eq!(tester["moves"], Value::Null);
    assert!(tester.get("moves").is_some());
    assert_eq!(tester["refreshing"], true);
    settle(&service).await;
    assert!(calls.load(Ordering::SeqCst) > 0);
    server.abort();
}

#[test]
fn only_listings_whose_values_changed_are_read_again() {
    let props =
        |status: &str, seen: &str| digest(&json!({STATUS:status,"saishuu_csv_kenshutsu_bi":seen}));
    // 毎日の取り込みが書く「最後に見た日」だけの更新は、変化にしない。
    assert_eq!(props(LIVE, "2026-10-15"), props(LIVE, "2026-10-16"));
    let now = BTreeMap::from([
        (1, props(LIVE, "")),
        (2, props(ENDED, "")),
        (3, props(LIVE, "")),
        (4, props(LIVE, "")),
    ]);
    let before = Seen {
        // 1 = 変わらない / 2 = 終わった / 3 = 前回の集計に入っていた / 4 = 初めて見た
        values: [1, 2, 3].map(|id| (id, props(LIVE, ""))).into(),
        moved: BTreeSet::from([3]),
    };
    assert_eq!(to_read(&now, &before), ["2", "3", "4"]);
    assert_eq!(to_read(&now, &Seen::default()).len(), 4);
    // 前回と今回の間に終わって戻った求人は、状態は前と同じでも、段階に入った時刻が変わる。
    let entered = |at: &str| digest(&json!({STATUS:LIVE, ENTERED:at}));
    assert_ne!(
        entered("2026-10-15T00:00:00Z"),
        entered("2026-10-16T00:00:00Z")
    );
}
