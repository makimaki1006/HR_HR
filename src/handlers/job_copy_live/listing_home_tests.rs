use super::*;

pub(super) fn date(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
}
fn perf(rows: &[(&str, &str, i64, i64)]) -> Value {
    json!({"rows": rows.iter().map(|(s, e, cost, apps)| json!({"period_start":s,"period_end":e,"cost_yen":cost,"applications":apps})).collect::<Vec<_>>()})
}
fn weeks(recent: [(i64, i64); 4], prev: [(i64, i64); 4]) -> Value {
    // 最新の週は 09-28（月）。前の 4 週 = 最新から 28〜55 日前、直近 4 週 = 0〜27 日前。
    let starts = [
        "2026-08-10",
        "2026-08-17",
        "2026-08-24",
        "2026-08-31",
        "2026-09-07",
        "2026-09-14",
        "2026-09-21",
        "2026-09-28",
    ];
    let mut rows = vec![];
    for (i, (cost, apps)) in prev.iter().enumerate() {
        rows.push((starts[i], starts[i], *cost, *apps));
    }
    for (i, (cost, apps)) in recent.iter().enumerate() {
        rows.push((starts[4 + i], starts[4 + i], *cost, *apps));
    }
    let rows: Vec<_> = rows
        .into_iter()
        .map(|(s, _, c, a)| {
            (
                s.to_owned(),
                (date(s) + chrono::Duration::days(6)).to_string(),
                c,
                a,
            )
        })
        .collect();
    json!({"test_previous": prev.iter().map(|r| r.1).sum::<i64>(), "test_recent":recent.iter().map(|r|r.1).sum::<i64>(), "rows": rows.iter().map(|(s, e, c, a)| json!({"period_start":s,"period_end":e,"cost_yen":c,"applications":a})).collect::<Vec<_>>()})
}
pub(crate) fn fixture_apps(
    id: &str,
    prev: i64,
    recent: i64,
    as_of: NaiveDate,
) -> Arc<crate::handlers::job_copy_live::deal_summary::Applications> {
    Arc::new(
        [(prev, 40), (recent, 14)]
            .into_iter()
            .flat_map(|(n, days)| {
                (0..n).map(move |i| {
                    (
                        format!("{id}-{days}-{i}"),
                        Some((as_of - chrono::Duration::days(days), false)),
                    )
                })
            })
            .collect(),
    )
}
pub(super) fn listing(
    id: &str,
    deals: &[&str],
    status: &str,
    state: &'static str,
    perf: Option<&Value>,
) -> Listing {
    Listing {
        id: id.into(),
        media: "hrh",
        media_job_id: format!("HR-{id}"),
        account_id: None,
        title: Some(format!("合成求人{id}")),
        prefecture: None,
        municipality: None,
        category: None,
        indeed_title: None,
        indeed_title_state: state,
        publication_status: Some(status.into()),
        draft_status: None,
        last_csv_detected_at: None,
        listing_started_on: None,
        listing_ended_on: None,
        listing_planned_end_on: None,
        deal_ids: deals.iter().map(|d| d.to_string()).collect(),
        summary: Summary::default(),
        body_summary: None,
        applications: perf.map(|p| {
            fixture_apps(
                id,
                p["test_previous"].as_i64().unwrap_or(0),
                p["test_recent"].as_i64().unwrap_or(0),
                date("2026-10-16"),
            )
        }),
        indexed_application_count: None,
        perf: perf.and_then(|p| PerfDigest::from_json_on(p, date("2026-10-04"))),
    }
}
fn map() -> CompanyMap {
    CompanyMap {
        built_for: String::new(),
        at: None,
        deal_company: [("d1", "c1"), ("d2", "c1"), ("d3", "c2")]
            .into_iter()
            .map(|(d, c)| (d.to_owned(), c.to_owned()))
            .collect(),
        names: [("c1", "合成運輸"), ("c2", "合成介護")]
            .into_iter()
            .map(|(c, n)| (c.to_owned(), Some(n.to_owned())))
            .collect(),
        deal_info: [
            ("d1", "合成運輸 2026年案件", "契約中", true, "2026-03-01"),
            ("d2", "合成運輸 2025年案件", "契約終了", false, "2025-01-15"),
            ("d3", "合成介護 案件", "契約終了", false, "2024-06-01"),
        ]
        .into_iter()
        .map(|(id, name, stage, active, created)| {
            (
                id.to_owned(),
                DealInfo {
                    name: Some(name.to_owned()),
                    stage_label: Some(stage.to_owned()),
                    active,
                    created_at: Some(created.to_owned()),
                },
            )
        })
        .collect(),
    }
}

#[test]
fn digest_sums_four_weeks_and_the_four_before() {
    let value = weeks(
        [(1000, 3), (2000, 4), (0, 0), (500, 1)],
        [(100, 1), (100, 1), (100, 1), (100, 1)],
    );
    let digest = PerfDigest::from_json(&value).unwrap();
    assert_eq!(
        (digest.recent_apps, digest.recent_cost, digest.prev_apps),
        (8, 3500, 4)
    );
    assert_eq!(digest.latest_end, date("2026-10-04"));
    assert!(PerfDigest::from_json(&perf(&[])).is_none());
    // 日付が壊れた行は使わない。
    assert!(PerfDigest::from_json(&perf(&[("2026-13-40", "2026-13-41", 1, 1)])).is_none());
}

#[test]
fn cards_count_with_concrete_rules() {
    let more = weeks(
        [(0, 5), (0, 5), (0, 0), (0, 0)],
        [(0, 1), (0, 1), (0, 1), (0, 1)],
    ); // 10 vs 4
    let flat = weeks(
        [(0, 1), (0, 1), (0, 1), (0, 1)],
        [(0, 1), (0, 1), (0, 1), (0, 1)],
    ); // 4 vs 4: 同数
    let less = weeks(
        [(0, 0), (0, 0), (0, 1), (0, 0)],
        [(0, 1), (0, 1), (0, 1), (0, 0)],
    ); // 1 vs 3: 差 -2
    let rows = vec![
        listing("1", &["d1"], "掲載中", "set", Some(&more)),
        listing("2", &["d1"], "掲載中", "unset", Some(&flat)),
        listing("3", &["d3"], "掲載中", "none", Some(&less)),
        listing("4", &["d3"], "掲載終了", "unset", Some(&more)), // 掲載終了は数えない
        listing("5", &[], "掲載中", "unset", None),              // 実績なし: 増減に入らない
    ];
    let home = compute(&rows, &map(), date("2026-10-06"));
    let by = |key: &str| home.cards.iter().find(|c| c.key == key).unwrap();
    assert_eq!(by("more").count, 1);
    assert_eq!(by("more").listings[0].id, "1");
    assert_eq!(
        (
            by("more").listings[0].recent_apps,
            by("more").listings[0].prev_apps
        ),
        (Some(10), Some(4))
    );
    assert_eq!(by("more").listings[0].company.as_deref(), Some("合成運輸"));
    assert_eq!(by("flat").count, 1);
    assert_eq!(by("flat").listings[0].id, "2");
    assert_eq!(by("less").count, 1);
    assert_eq!(by("less").listings[0].id, "3");
    assert_eq!(home.cards.len(), 7);
    assert!(home.cards.iter().all(|c| c.key != "occupation"));
    assert_eq!(home.live_without_company, 1);
}

#[test]
fn costly_and_stale_use_the_documented_thresholds() {
    // 応募あり: 1 件あたり 1000 円（課金 5000 / 応募 5）が基準になる中央値の材料。
    let cheap = weeks([(1000, 1), (1000, 1), (1000, 1), (2000, 2)], [(0, 0); 4]); // 5000/5 = 1000
    let cheap2 = weeks([(1000, 1), (1000, 1), (1000, 1), (1000, 1)], [(0, 0); 4]); // 4000/4 = 1000
    let pricey = weeks([(5000, 1), (5000, 0), (0, 0), (0, 0)], [(0, 0); 4]); // 10000/1 = 10000 >= 2000
    let none = weeks([(6000, 0), (6000, 0), (0, 0), (0, 0)], [(0, 0); 4]); // 12000 円・応募 0
    let small = weeks([(4000, 0), (4000, 0), (0, 0), (0, 0)], [(0, 0); 4]); // 8000 円は下限未満
    let old = perf(&[("2026-08-03", "2026-08-09", 100, 1)]); // 最新の週が 8/09 に終わった
    let rows = vec![
        listing("1", &["d1"], "掲載中", "set", Some(&cheap)),
        listing("2", &["d1"], "掲載中", "set", Some(&cheap2)),
        listing("3", &["d1"], "掲載中", "set", Some(&pricey)),
        listing("4", &["d2"], "掲載中", "set", Some(&none)),
        listing("5", &["d2"], "掲載中", "set", Some(&small)),
        listing("6", &["d3"], "掲載中", "set", Some(&old)),
    ];
    let home = compute(&rows, &map(), date("2026-10-06"));
    // 中央値は 1000, 1000, 10000 の 1000。
    assert_eq!(home.median_cost_per_app, Some(1000));
    let ids = |key: &str| {
        let card = home.cards.iter().find(|c| c.key == key).unwrap();
        card.listings
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids("costly"), vec!["3", "4"]);
    // 今日 10/06 - 最新の週の終わり: 1〜5 は 10/04 の 2 日前（止まっていない）、6 は 58 日前。
    assert_eq!(ids("stale"), vec!["6"]);
    // 境界: 14 日ちょうどは止まっていない、15 日目から止まっている。
    let edge = perf(&[("2026-09-14", "2026-09-20", 0, 0)]);
    let rows = vec![listing("7", &["d1"], "掲載中", "set", Some(&edge))];
    let stale_on = |today: &str| {
        compute(&rows, &map(), date(today))
            .cards
            .iter()
            .find(|c| c.key == "stale")
            .unwrap()
            .count
    };
    assert_eq!(stale_on("2026-10-04"), 0);
    assert_eq!(stale_on("2026-10-05"), 1);
}

#[test]
fn customer_table_adds_up_live_listings_per_company() {
    let a = weeks(
        [(1000, 2), (1000, 2), (0, 0), (0, 0)],
        [(0, 1), (0, 0), (0, 0), (0, 0)],
    ); // 4 (cost 2000) vs 1
    let b = weeks(
        [(3000, 1), (0, 0), (0, 0), (0, 0)],
        [(0, 2), (0, 0), (0, 0), (0, 0)],
    ); // 1 (cost 3000) vs 2
    let c = weeks([(500, 3), (0, 0), (0, 0), (0, 0)], [(0, 0); 4]);
    let rows = vec![
        listing("1", &["d1"], "掲載中", "set", Some(&a)),
        listing("2", &["d2"], "掲載中", "set", Some(&b)),
        // 2 つの取引が同じ事業所でも、求人は 1 回だけ数える。
        listing("3", &["d1", "d2"], "掲載中", "set", Some(&c)),
        listing("4", &["d1"], "掲載終了", "set", Some(&a)),
        listing("5", &["d3"], "掲載中", "set", None),
    ];
    let home = compute(&rows, &map(), date("2026-10-04"));
    let c1 = home
        .customers
        .iter()
        .find(|c| c.company_id == "c1")
        .unwrap();
    assert_eq!(c1.name.as_deref(), Some("合成運輸"));
    assert_eq!(c1.deals, 2);
    // d1 は進行中、d2 は契約終了。求人は 4 件結び付いていて、掲載中は 3 件。
    assert_eq!(
        (c1.active_deals, c1.live_listings, c1.total_listings),
        (1, 3, 4)
    );
    let latest = c1.latest_deal.as_ref().unwrap();
    assert_eq!(latest.name.as_deref(), Some("合成運輸 2026年案件"));
    assert_eq!(latest.stage_label.as_deref(), Some("契約中"));
    assert_eq!(latest.created_at.as_deref(), Some("2026-03-01"));
    assert_eq!(
        (c1.recent_apps, c1.prev_apps, c1.recent_cost),
        (Some(8), Some(3), Some(5500))
    );
    assert_eq!(c1.cost_per_app, Some(688));
    let c2 = home
        .customers
        .iter()
        .find(|c| c.company_id == "c2")
        .unwrap();
    assert_eq!(
        (c2.deals, c2.live_listings, c2.recent_apps, c2.cost_per_app),
        (1, 1, None, None)
    );
    // c2 の案件は契約終了だけ（進行中 0）。
    assert_eq!((c2.active_deals, c2.total_listings), (0, 1));
    // 進行中の案件がある顧客が先。
    assert_eq!(home.customers[0].company_id, "c1");
}

#[test]
fn customers_sort_active_first_then_latest_deal_created_desc() {
    let mut m = map();
    m.deal_company.insert("d4".into(), "c3".into());
    m.deal_company.insert("d5".into(), "c4".into());
    m.names.insert("c3".into(), Some("合成建設".into()));
    m.names.insert("c4".into(), Some("合成商事".into()));
    for (id, active, created) in [("d4", true, "2026-09-01"), ("d5", true, "2026-05-01")] {
        m.deal_info.insert(
            id.into(),
            DealInfo {
                name: Some(id.into()),
                stage_label: None,
                active,
                created_at: Some(created.into()),
            },
        );
    }
    let rows = vec![
        listing("1", &["d1"], "掲載中", "set", None),
        listing("2", &["d3"], "掲載終了", "set", None),
        listing("3", &["d4"], "掲載中", "set", None),
        listing("4", &["d5"], "掲載中", "set", None),
    ];
    let home = compute(&rows, &m, date("2026-10-06"));
    let order: Vec<&str> = home
        .customers
        .iter()
        .map(|c| c.company_id.as_str())
        .collect();
    // 進行中: c3(9/1) → c1(3/1) → c4(5/1)? 作成日の新しい順なので c3, c4, c1。最後が進行中なしの c2。
    assert_eq!(order, vec!["c3", "c4", "c1", "c2"]);
}

#[test]
fn current_deal_prefers_active_over_a_newer_ended_one_and_falls_back_to_the_newest() {
    let mut m = map();
    // c1: d1 は契約中（2026-03-01）、d2 は契約終了だが新しい（2026-09-30）にする。
    m.deal_info.get_mut("d2").unwrap().created_at = Some("2026-09-30".into());
    let rows = vec![
        listing("1", &["d1"], "掲載中", "set", None),
        listing("2", &["d2"], "掲載終了", "set", None),
        listing("3", &["d3"], "掲載終了", "set", None),
    ];
    let home = compute(&rows, &m, date("2026-10-06"));
    let c1 = home
        .customers
        .iter()
        .find(|c| c.company_id == "c1")
        .unwrap();
    assert_eq!(
        c1.latest_deal.as_ref().unwrap().name.as_deref(),
        Some("合成運輸 2026年案件")
    );
    // 同じ求人が 2 つの取引に付いていても、求人は 1 回だけ数える。
    let rows = vec![listing("9", &["d1", "d2"], "掲載中", "set", None)];
    let home = compute(&rows, &m, date("2026-10-06"));
    let c1 = home
        .customers
        .iter()
        .find(|c| c.company_id == "c1")
        .unwrap();
    assert_eq!((c1.deals, c1.live_listings, c1.total_listings), (2, 1, 1));
    // c2 は契約中が無い → 最新の取引（d3 だけ）。
    let rows = vec![listing("3", &["d3"], "掲載終了", "set", None)];
    let home = compute(&rows, &m, date("2026-10-06"));
    let c2 = home
        .customers
        .iter()
        .find(|c| c.company_id == "c2")
        .unwrap();
    assert_eq!(
        (
            c2.active_deals,
            c2.latest_deal.as_ref().unwrap().created_at.as_deref()
        ),
        (0, Some("2024-06-01"))
    );
}

#[test]
fn only_a_single_company_deal_is_linked_and_lists_are_capped() {
    let value = weeks([(0, 9), (0, 0), (0, 0), (0, 0)], [(0, 0); 4]);
    let rows: Vec<Listing> = (0..130)
        .map(|i| listing(&i.to_string(), &["d1"], "掲載中", "set", Some(&value)))
        .collect();
    let home = compute(&rows, &map(), date("2026-10-06"));
    let more = home.cards.iter().find(|c| c.key == "more").unwrap();
    assert_eq!(more.count, 130);
    assert_eq!(more.listings.len(), LIST_CAP);
}

#[test]
fn trend_examples_belong_to_exactly_one_card() {
    for (prev, recent, expected) in [
        (0, 0, "zero_stay"),
        (1, 0, "to_zero"),
        (5, 0, "to_zero"),
        (2, 1, "less"),
        (3, 2, "less"),
        (5, 4, "less"),
        (10, 8, "less"),
        (10, 9, "flat"),
        (0, 1, "more"),
        (4, 5, "more"),
        (10, 11, "flat"),
        (10, 12, "more"),
        (5, 5, "flat"),
        (101, 100, "flat"),
    ] {
        let value = weeks(
            [(0, recent), (0, 0), (0, 0), (0, 0)],
            [(0, prev), (0, 0), (0, 0), (0, 0)],
        );
        let rows = [listing("example", &[], "掲載中", "set", Some(&value))];
        let home = compute(&rows, &map(), date("2026-10-06"));
        for card in home.cards.iter().take(5) {
            assert_eq!(
                card.count,
                usize::from(card.key == expected),
                "{prev} → {recent}: {}",
                card.key
            );
            assert_eq!(
                card.listings
                    .iter()
                    .map(|r| r.id.as_str())
                    .collect::<Vec<_>>(),
                if card.key == expected {
                    vec!["example"]
                } else {
                    vec![]
                }
            );
        }
        for status in ["掲載終了", "下書き"] {
            let rows = [listing("excluded", &[], status, "set", Some(&value))];
            assert!(compute(&rows, &map(), date("2026-10-06"))
                .cards
                .iter()
                .take(5)
                .all(|c| c.count == 0));
        }
    }
    let rows = [listing("no-performance", &[], "掲載中", "set", None)];
    assert!(compute(&rows, &map(), date("2026-10-06"))
        .cards
        .iter()
        .take(5)
        .all(|c| c.count == 0));
}

#[test]
fn zero_stay_is_first_and_sorted_by_recent_cost_before_capping() {
    let rows: Vec<_> = (0..130)
        .map(|i| {
            let value = weeks([(i * 1000, 0), (0, 0), (0, 0), (0, 0)], [(999999, 0); 4]);
            listing(&i.to_string(), &[], "掲載中", "set", Some(&value))
        })
        .collect();
    let home = compute(&rows, &map(), date("2026-10-06"));
    assert_eq!(
        home.cards.iter().map(|c| c.key).collect::<Vec<_>>(),
        vec![
            "zero_stay",
            "to_zero",
            "less",
            "more",
            "flat",
            "costly",
            "stale"
        ]
    );
    let card = &home.cards[0];
    assert_eq!(card.count, 130);
    assert_eq!(card.listings.len(), LIST_CAP);
    for (row, i) in card.listings.iter().zip((30..130).rev()) {
        assert_eq!(row.id, i.to_string());
        assert_eq!(row.recent_cost, Some(i * 1000));
        assert_eq!((row.prev_apps, row.recent_apps), (Some(0), Some(0)));
    }
}

#[test]
fn trend_percentage_multiplication_handles_large_integer_counts() {
    let perf = PerfDigest {
        costs: vec![],
        comparison_recent: None,
        latest_end: date("2026-10-04"),
        recent_apps: i64::MAX - 1,
        recent_cost: 0,
        prev_apps: i64::MAX,
    };
    assert_eq!(trend_key(&perf), "flat");
    assert_eq!(
        trend_key(&PerfDigest {
            comparison_recent: None,
            recent_apps: 1,
            ..perf
        }),
        "less"
    );
}

#[test]
fn owner_scope_includes_any_matching_deal_and_only_its_customer_links() {
    let mut snapshot = owner_todo::Snapshot::default();
    for (id, owner) in [("d1", "11"), ("d2", "11"), ("d3", "22")] {
        let record = Record {
            id: id.into(),
            properties: [
                ("consultant".into(), Some(owner.into())),
                ("hubspot_owner_id".into(), Some("22".into())),
            ]
            .into_iter()
            .collect(),
        };
        snapshot.deals.insert(
            id.into(),
            owner_todo::WorkDeal {
                assignment: owner_todo::Assignment::from_record(&record),
                record,
            },
        );
    }
    let rows = vec![
        listing("1", &["d1", "d3"], "掲載中", "unset", None),
        listing("2", &["d3"], "掲載中", "unset", None),
        listing("3", &[], "掲載中", "unset", None),
    ];
    let (selected, map) = scoped(&rows, &map(), &snapshot, "consultant", Some("11"));
    assert_eq!(
        selected.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["1"]
    );
    assert_eq!(selected[0].deal_ids, ["d1"]);
    let home = compute(&selected, &map, date("2026-10-16"));
    assert!(home.cards.iter().all(|c| c.count == 0));
    assert_eq!(home.customers.len(), 1);
    assert_eq!(home.customers[0].company_id, "c1");
    assert_eq!(home.customers[0].deals, 1);
    assert_eq!(home.live_without_company, 0);
    let (selected, _) = scoped(&rows, &map, &snapshot, "hubspot_owner_id", Some("22"));
    assert_eq!(selected.len(), 2);
    let (selected, _) = scoped(&rows, &map, &snapshot, "consultant", None);
    assert_eq!(selected.len(), 3);
}

#[test]
fn comparison_recent_uses_exactly_four_completed_week_rows_and_nullable_metrics() {
    let today = date("2026-10-16");
    let full = perf(&[
        ("2026-09-14", "2026-09-20", 100, 1),
        ("2026-09-21", "2026-09-27", 200, 2),
        ("2026-09-28", "2026-10-04", 300, 3),
        ("2026-10-05", "2026-10-11", 400, 4),
        ("2026-10-12", "2026-10-18", 500, 5),
    ]);
    let expected = ComparisonRecent {
        period_start: date("2026-09-14"),
        period_end: date("2026-10-11"),
        applications: Some(10),
        cost_yen: Some(1000.0),
    };
    assert_eq!(
        PerfDigest::from_json_on(&full, today)
            .unwrap()
            .comparison_recent,
        Some(expected.clone())
    );
    let mut missing = full.clone();
    missing["rows"].as_array_mut().unwrap().remove(2);
    assert_eq!(
        PerfDigest::from_json_on(&missing, today)
            .unwrap()
            .comparison_recent,
        None
    );
    let mut null = full.clone();
    null["rows"][0]["applications"] = Value::Null;
    assert_eq!(
        PerfDigest::from_json_on(&null, today)
            .unwrap()
            .comparison_recent,
        Some(ComparisonRecent {
            applications: None,
            ..expected
        })
    );
    null["rows"][0]["cost_yen"] = Value::Null;
    assert_eq!(
        PerfDigest::from_json_on(&null, today)
            .unwrap()
            .comparison_recent,
        Some(ComparisonRecent {
            applications: None,
            cost_yen: None,
            ..expected
        })
    );
    assert_eq!(
        PerfDigest::from_json_on(&full, date("2026-11-16"))
            .unwrap()
            .comparison_recent,
        Some(ComparisonRecent {
            period_start: date("2026-09-21"),
            period_end: date("2026-10-18"),
            applications: Some(14),
            cost_yen: Some(1400.0)
        })
    );
    // 旧5週集計は、新しい4週集計と解釈しない。保存形式の後方互換。
    let old: PerfDigest = serde_json::from_value(json!({"latest_end":"2026-10-11", "comparison_window":["2026-10-16",15], "recent_apps":10, "recent_cost":1000, "prev_apps":0})).unwrap();
    assert_eq!(old.comparison_recent, None);
}

#[test]
fn recent_breakdown_counts_jobs_and_matches_home_rules_and_membership() {
    let today = date("2026-10-16");
    let mut records = Vec::new();
    for (id, prev, recent, cost, end) in [
        ("zero", 0, 0, 10_000, "2026-10-01"),
        ("to_zero", 1, 0, 0, "2026-10-02"),
        ("less", 10, 8, 800, "2026-10-15"),
        ("more", 0, 1, 100, "2026-10-15"),
        ("flat", 10, 9, 900, "2026-10-15"),
        ("costly", 1, 1, 10_000, "2026-10-15"),
        // 変更されていない求人もホームの中央値の母集団に含める。
        ("unchanged", 1, 1, 100, "2026-10-15"),
    ] {
        let mut row = listing(id, &["d1", "d2"], "掲載中", "unset", None);
        row.perf = Some(PerfDigest {
            costs: vec![],
            latest_end: date(end),
            recent_apps: recent,
            prev_apps: prev,
            recent_cost: cost,
            comparison_recent: None,
        });
        records.push(row);
    }
    records.push(listing("ended", &["d1"], "掲載終了", "unset", None));
    records.push(listing("no_perf", &["d1"], "掲載中", "unset", None));
    let mut unknown_status = listing("no_status", &[], "掲載中", "unset", None);
    unknown_status.publication_status = None;
    records.push(unknown_status);
    let mut data = json!({"status":"ready", "report":{"count":10,"listings":[
        {"id":"zero"},{"id":"to_zero"},{"id":"less"},{"id":"more"},{"id":"flat"},{"id":"costly"},
        {"id":"ended"},{"id":"no_perf"},{"id":"no_status"},{"id":"not_indexed"}
    ]}});
    let refs: Vec<_> = records.iter().collect();
    enrich_recent_changes(&mut data, Some(&refs), today);
    let cards = data["report"]["breakdown"]["cards"].as_array().unwrap();
    let counts: BTreeMap<_, _> = cards
        .iter()
        .map(|c| (c["key"].as_str().unwrap(), c["count"].as_u64().unwrap()))
        .collect();
    assert_eq!(
        counts,
        BTreeMap::from([
            ("zero_stay", 1),
            ("to_zero", 1),
            ("less", 1),
            ("more", 1),
            ("flat", 2),
            ("costly", 2),
            ("stale", 1),
            ("out_of_scope", 1),
            ("unknown", 3)
        ])
    );
    assert_eq!(data["report"]["count"], 10);
    assert_eq!(
        data["report"]["listings"][0]["classifications"],
        json!(["zero_stay", "costly", "stale"])
    );
    assert_eq!(
        data["report"]["listings"][1]["classifications"],
        json!(["to_zero"])
    );
    let home = compute(&records, &CompanyMap::default(), today);
    assert_eq!(home.median_cost_per_app, Some(100));
    for card in cards {
        let key = card["key"].as_str().unwrap();
        if let Some(home_card) = home.cards.iter().find(|c| c.key == key) {
            assert_eq!(card["rule"], home_card.rule);
            for row in data["report"]["listings"].as_array().unwrap() {
                let classified = row["classifications"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|k| k == key);
                assert_eq!(
                    classified,
                    home_card
                        .listings
                        .iter()
                        .any(|r| r.id == row["id"].as_str().unwrap()),
                    "{key}: {}",
                    row["id"]
                );
            }
        }
    }
}

#[test]
fn recent_breakdown_preparing_keeps_list_and_missing_performance_is_unknown() {
    let today = date("2026-10-16");
    let mut data = json!({"status":"ready", "report":{"count":1,"listings":[{"id":"old_cache"}]}});
    enrich_recent_changes(&mut data, None, today);
    assert_eq!(data["report"]["breakdown"], json!({"status":"preparing"}));
    assert_eq!(data["report"]["listings"], json!([{"id":"old_cache"}]));
    let row = listing("old_cache", &[], "掲載中", "unset", None);
    enrich_recent_changes(&mut data, Some(&[&row]), today);
    let cards = data["report"]["breakdown"]["cards"].as_array().unwrap();
    assert_eq!(
        data["report"]["listings"][0]["classifications"],
        json!(["unknown"])
    );
    for card in cards {
        assert_eq!(card["count"], if card["key"] == "unknown" { 1 } else { 0 });
    }
}

#[test]
fn recent_breakdown_is_not_limited_by_home_card_list_cap() {
    let records: Vec<_> = (0..105)
        .map(|i| {
            let mut row = listing(&i.to_string(), &["d1"], "掲載中", "unset", None);
            row.perf = Some(PerfDigest {
                costs: vec![],
                latest_end: date("2026-10-15"),
                recent_apps: 0,
                prev_apps: 0,
                recent_cost: 0,
                comparison_recent: None,
            });
            row
        })
        .collect();
    let mut data = json!({"report":{"listings":records.iter().map(|r| json!({"id":r.id})).collect::<Vec<_>>()}});
    enrich_recent_changes(
        &mut data,
        Some(&records.iter().collect::<Vec<_>>()),
        date("2026-10-16"),
    );
    assert_eq!(data["report"]["breakdown"]["cards"][0]["count"], 105);
    assert_eq!(
        data["report"]["listings"][104]["classifications"],
        json!(["zero_stay"])
    );
    assert_eq!(
        compute(&records, &CompanyMap::default(), date("2026-10-16")).cards[0]
            .listings
            .len(),
        100
    );
}

#[test]
fn consultant_applications_share_home_more_and_week_boundaries() {
    for (prev, recent, expected) in [
        (0, 0, false),
        (0, 1, true),
        (3, 7, true),
        (7, 7, false),
        (100, 101, false),
    ] {
        let performance = weeks(
            [(0, recent), (0, 0), (0, 0), (0, 0)],
            [(0, prev), (0, 0), (0, 0), (0, 0)],
        );
        let row = listing("501", &["d1", "d1"], "掲載中", "none", Some(&performance));
        let home = compute(std::slice::from_ref(&row), &map(), date("2026-10-19"));
        let more = home.cards.iter().find(|c| c.key == "more").unwrap();
        let totals = super::application_totals(&[row]);
        assert_eq!(totals["d1"], (prev, recent));
        assert_eq!(more.count, usize::from(expected));
        assert_eq!(
            application_trend(totals["d1"].0, totals["d1"].1) == "more",
            expected
        );
    }
    let a = weeks([(0, 2); 4], [(0, 1); 4]);
    let b = weeks([(0, 3); 4], [(0, 2); 4]);
    let totals = super::application_totals(&[
        listing("501", &["d1"], "掲載中", "none", Some(&a)),
        listing("502", &["d1", "d2"], "掲載終了", "none", Some(&b)),
    ]);
    assert_eq!(totals["d1"], (12, 20));
    assert_eq!(totals["d2"], (8, 12));
}

/// 顧客の求人の表の分類（listing_flags.rs）が、担当者で絞ったときも絞らないときも、
/// 同じ範囲のホームのカード（compute）と同じ求人に同じ分類を付け、同じ数字を返すこと。
#[tokio::test]
async fn customer_listing_flags_match_home_cards_with_and_without_owner_scope() {
    use crate::handlers::job_copy_live::listing_flags::classify_ids;
    let today = date("2026-10-16");
    let mut snapshot = owner_todo::Snapshot::default();
    for (id, owner) in [("d1", "11"), ("d3", "22")] {
        let record = Record {
            id: id.into(),
            properties: [("consultant".into(), Some(owner.into()))]
                .into_iter()
                .collect(),
        };
        snapshot.deals.insert(
            id.into(),
            owner_todo::WorkDeal {
                assignment: owner_todo::Assignment::from_record(&record),
                record,
            },
        );
    }
    let mut records = Vec::new();
    // 応募1件あたり: 1 = 3,000円, 2 = 1,000円（担当 11）、3・4 = 200円（担当 22）。
    for (id, deal, prev, recent, cost) in [
        ("1", "d1", 6, 4, 12_000),
        ("2", "d1", 10, 10, 10_000),
        ("3", "d3", 50, 50, 10_000),
        ("4", "d3", 0, 50, 10_000),
    ] {
        let mut row = listing(id, &[deal], "掲載中", "unset", None);
        row.perf = Some(PerfDigest {
            costs: vec![],
            latest_end: date("2026-10-15"),
            recent_apps: recent,
            prev_apps: prev,
            recent_cost: cost,
            comparison_recent: None,
        });
        records.push(row);
    }
    let service = JobReadService::for_test("http://127.0.0.1:9".into());
    service.listing_index.state.write().await.snapshot = Some(Arc::new(Index {
        records: records.clone(),
        titles: vec![],
        deals: vec![],
        built_at: "2026-10-16T00:00:00Z".into(),
    }));
    let ids: Vec<String> = ["1", "2", "3", "4"].map(String::from).to_vec();
    let flags_of = |data: &Value, id: &str| -> Vec<String> {
        data["flags"][id]
            .as_array()
            .unwrap()
            .iter()
            .map(|k| k.as_str().unwrap().to_owned())
            .collect()
    };
    let home_keys = |home: &Home, id: &str| -> Vec<String> {
        let mut keys: Vec<String> = home
            .cards
            .iter()
            .filter(|card| card.listings.iter().any(|row| row.id == id))
            .map(|card| card.key.to_owned())
            .collect();
        keys.sort();
        keys
    };
    let sorted = |mut keys: Vec<String>| {
        keys.sort();
        keys
    };
    // 絞らない: 中央値 (200 + 1,000) / 2 = 600円、2倍 = 1,200円。1 は 3,000円で「課金が高い」。
    let all = classify_ids(&service, &ids, today, None).await;
    let home = compute(&records, &CompanyMap::default(), today);
    assert_eq!(home.median_cost_per_app, Some(600));
    assert_eq!(flags_of(&all, "1"), ["less", "costly"]);
    for id in ["1", "2", "3", "4"] {
        assert_eq!(sorted(flags_of(&all, id)), home_keys(&home, id), "{id}");
        let row = home
            .cards
            .iter()
            .flat_map(|c| &c.listings)
            .find(|r| r.id == id)
            .unwrap();
        assert_eq!(
            all["numbers"][id]["prev_apps"],
            json!(row.prev_apps),
            "{id}"
        );
        assert_eq!(
            all["numbers"][id]["recent_apps"],
            json!(row.recent_apps),
            "{id}"
        );
        assert_eq!(
            all["numbers"][id]["recent_cost"],
            json!(row.recent_cost),
            "{id}"
        );
        assert_eq!(
            all["numbers"][id]["latest_end"],
            json!(row.latest_week_end),
            "{id}"
        );
    }
    // 担当 11 で絞る: 中央値 (1,000 + 3,000) / 2 = 2,000円、2倍 = 4,000円。1 は「課金が高い」にならない。
    let query = owner_todo::OwnerQuery {
        owner_field: Some("consultant".into()),
        owner: Some("11".into()),
    };
    let scoped_flags = classify_ids(
        &service,
        &ids,
        today,
        Some((&snapshot, &query, "reader@example.test")),
    )
    .await;
    let (selected, map) = scoped(
        &records,
        &CompanyMap::default(),
        &snapshot,
        "consultant",
        Some("11"),
    );
    let home = compute(&selected, &map, today);
    assert_eq!(home.median_cost_per_app, Some(2000));
    assert_eq!(flags_of(&scoped_flags, "1"), ["less"]);
    assert_eq!(flags_of(&scoped_flags, "2"), ["flat"]);
    for id in ["1", "2"] {
        assert_eq!(
            sorted(flags_of(&scoped_flags, id)),
            home_keys(&home, id),
            "{id}"
        );
    }
    // 範囲の外の求人は、ホームにも出ないので「判定できない」。
    assert_eq!(flags_of(&scoped_flags, "3"), ["unknown"]);
    assert!(home_keys(&home, "3").is_empty());
}

#[test]
fn media_weeks_count_every_live_listing_and_split_newer_older_and_no_data() {
    // 本番の形: Indeed の多くは 10/11 で止まり、一部だけ 11/08、実績の無い求人もある。AirWork は 11/08。
    let stuck = perf(&[("2026-10-05", "2026-10-11", 100, 1)]);
    let fresh = perf(&[("2026-11-02", "2026-11-08", 100, 1)]);
    let old = perf(&[("2026-08-03", "2026-08-09", 100, 1)]);
    let airwork = |id: &str, perf: Option<&Value>| {
        let mut row = listing(id, &["d1"], "掲載中", "set", perf);
        row.media = "airwork";
        row
    };
    let rows = vec![
        listing("1", &["d1"], "掲載中", "set", Some(&stuck)),
        listing("2", &["d1"], "掲載中", "set", Some(&stuck)),
        listing("3", &["d1"], "掲載中", "set", Some(&stuck)),
        listing("4", &["d1"], "掲載中", "set", Some(&fresh)),
        listing("5", &["d1"], "掲載中", "set", Some(&old)),
        listing("6", &["d1"], "掲載中", "set", None),
        // 掲載終了は数えない
        listing("7", &["d1"], "掲載終了", "set", Some(&fresh)),
        airwork("8", Some(&fresh)),
        airwork("9", Some(&fresh)),
    ];
    let home = compute(&rows, &map(), date("2026-11-15"));
    assert_eq!(
        home.media_weeks,
        vec![
            MediaWeek {
                label: "Indeed",
                week_end: Some("2026-10-11".into()),
                listings: 3,
                newer: 1,
                older: 1,
                no_data: 1,
                total: 6
            },
            MediaWeek {
                label: "AirWork",
                week_end: Some("2026-11-08".into()),
                listings: 2,
                newer: 0,
                older: 0,
                no_data: 0,
                total: 2
            },
        ]
    );
}

#[test]
fn media_weeks_tie_picks_the_newer_week_and_keep_a_media_without_data() {
    let recent = perf(&[("2026-10-05", "2026-10-11", 100, 1)]);
    let old = perf(&[("2026-08-03", "2026-08-09", 100, 1)]);
    let mut aw = listing("3", &["d1"], "掲載中", "set", None);
    aw.media = "airwork";
    let rows = vec![
        listing("1", &["d1"], "掲載中", "set", Some(&recent)),
        listing("2", &["d1"], "掲載中", "set", Some(&old)),
        aw,
    ];
    let home = compute(&rows, &map(), date("2026-11-15"));
    assert_eq!(
        home.media_weeks,
        vec![
            MediaWeek {
                label: "Indeed",
                week_end: Some("2026-10-11".into()),
                listings: 1,
                newer: 0,
                older: 1,
                no_data: 0,
                total: 2
            },
            // 実績が 1 件も無い媒体も黙って消さない
            MediaWeek {
                label: "AirWork",
                week_end: None,
                listings: 0,
                newer: 0,
                older: 0,
                no_data: 1,
                total: 1
            },
        ]
    );
}
#[test]
fn home_counts_only_live_hubspot_records_and_requires_all_28_billing_days() {
    let today = date("2026-10-04");
    let start = today - chrono::Duration::days(27);
    let perf = weeks([(0, 3), (0, 0), (0, 0), (0, 0)], [(0, 0); 4]);
    let mut a = listing("1", &["d1"], "掲載中", "set", Some(&perf));
    a.applications = Some(fixture_apps("source", 0, 5, today));
    let mut b = a.clone();
    b.id = "2".into();
    b.deal_ids = vec!["d2".into()];
    let mut ended = listing("3", &["d2"], "掲載終了", "set", None);
    ended.applications = Some(fixture_apps("ended", 0, 7, today));
    for (periods, cost, cpa) in [
        (
            vec![(start, today, Some(10_000.0))],
            Some(10_000),
            Some(2000),
        ),
        (vec![(start, today, Some(0.0))], Some(0), Some(0)),
        (
            vec![(
                start.pred_opt().unwrap(),
                start.pred_opt().unwrap(),
                Some(10_000.0),
            )],
            None,
            None,
        ),
        (
            vec![(start, today.pred_opt().unwrap(), Some(10_000.0))],
            None,
            None,
        ),
        (vec![(start, today, None)], None, None),
        (
            vec![(
                today.succ_opt().unwrap(),
                today + chrono::Duration::days(7),
                Some(10000.0),
            )],
            None,
            None,
        ),
        (
            vec![(start, today, Some(10_000.0)), (start, start, Some(0.0))],
            None,
            None,
        ),
    ] {
        a.perf.as_mut().unwrap().costs = periods;
        let home = compute(&[a.clone(), b.clone(), ended.clone()], &map(), today);
        let company = &home.customers[0];
        assert_eq!(company.recent_apps, Some(5));
        let media_card = home.cards.iter().find(|c| c.key == "more").unwrap();
        assert!(media_card
            .listings
            .iter()
            .all(|row| row.recent_apps == Some(3)));
        assert_eq!(company.recent_cost, cost);
        assert_eq!(company.cost_per_app, cpa);
        assert_eq!(
            home.cards.iter().find(|c| c.key == "more").unwrap().count,
            2
        );
    }
    a.applications = Some(Arc::default());
    a.perf.as_mut().unwrap().costs = vec![(start, today, Some(1200.0))];
    let home = compute(&[a.clone()], &map(), today);
    let customer = &home.customers[0];
    assert_eq!(
        (
            customer.recent_apps,
            customer.recent_cost,
            customer.cost_per_app
        ),
        (Some(0), Some(1200), None)
    );
    a.applications = None;
    let home = compute(&[a], &map(), today);
    assert_eq!(home.unknown_applications, 1);
    assert_eq!(home.customers[0].recent_apps, None);
    assert_eq!(home.customers[0].recent_cost, Some(1200));
}
