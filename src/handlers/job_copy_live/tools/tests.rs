//! 値はすべて作り物。
use super::applied::{AppliedQuery, ContractState};
use super::similar::SimilarQuery;
use super::*;
use axum::{extract::State as S, http::Uri};

fn day(offset: i64) -> String {
    (today() + chrono::Duration::days(offset)).to_string()
}
fn deal(id: &str, stage: &str, created: &str, employees: u32) -> Deal {
    Deal {
        id: id.into(),
        name: Some(format!("架空の案件{id}")),
        stage: Some(stage.into()),
        created_at: Some(created.into()),
        assignment: owner_todo::Assignment {
            acquired: true,
            consultant: Some(if id == "802" { "12" } else { "11" }.into()),
            contract_expiration_date: Some(day(30)),
            ..Default::default()
        },
        profile: DealProfile {
            industry: Some("運送業".into()),
            employees: Some(employees),
        },
        count: 1,
        ..Default::default()
    }
}
/// 配送の求人。`weeks` 週で `apps` 件の応募。
pub(super) fn job(id: &str, deals: &[&str], pay: &str, weeks: i64, apps: u64) -> Listing {
    let end = last_sunday(today());
    let rows: Vec<Value> = (0..weeks)
        .map(|w| {
            let to = end - chrono::Duration::days(7 * w);
            json!({"period_start": (to - chrono::Duration::days(6)).to_string(), "period_end": to.to_string(),
                "impressions": 100, "clicks": 10, "applications": if w == 0 {apps} else {0}, "cost_yen": 50})
        })
        .collect();
    let perf =
        json!({"schema_version": 1, "source": "hrhacker", "job_id": id, "rows": rows}).to_string();
    let record: Record = serde_json::from_value(json!({"id": id, "properties": {
        "id_hrhakkaa": id, "hs_name": "架空の配送ドライバー", "kyuujin_status": "公開中", "todoufuken": "奈良県",
        "hrh_kyuujinhyou_honbun": format!("雇用形態：正社員\n給与形態：月給\n基本給与 最小：{pay}"),
        "indeed_weekly_perf": perf}}))
    .unwrap();
    let mut row = listing(&record).unwrap();
    row.deal_ids = deals.iter().map(|d| (*d).to_owned()).collect();
    row
}
async fn service(records: Vec<Listing>, deals: Vec<Deal>, apps: Vec<Value>) -> JobReadService {
    let router = Router::new()
        .fallback(
            |S(apps): S<Arc<Vec<Value>>>, uri: Uri, body: axum::body::Bytes| async move {
                let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let inputs = body["inputs"].as_array().cloned().unwrap_or_default();
                Json(match uri.path() {
                    "/crm/v3/owners" => json!({"results": if uri.query().unwrap_or("").contains("archived=true") {json!([])} else {json!([
                        {"id":"11","lastName":"架空","firstName":"一郎","email":"one@example.invalid"},
                        {"id":"12","lastName":"架空","firstName":"二郎","email":"two@example.invalid"}])}}),
                    "/crm/v3/objects/0-421/search" => {
                        // 氏名・電話・メールを頼まない。
                        let asked = body["properties"].to_string();
                        assert!(!["ouboshashimei", "denwabangou", "meeruadoresu"].iter().any(|p| asked.contains(p)));
                        json!({"total": apps.len(), "results": *apps})
                    }
                    "/crm/v4/associations/0-421/0-420/batch/read" => json!({"results": inputs.iter().map(|i| {
                        let app = apps.iter().find(|a| a["id"] == i["id"]).unwrap();
                        json!({"from":{"id":i["id"]},"to":[{"toObjectId":app["job"]}]})}).collect::<Vec<_>>()}),
                    "/crm/v4/associations/deals/companies/batch/read" => json!({"results": inputs.iter().map(|i|
                        json!({"from":{"id":i["id"]},"to":[{"toObjectId":format!("7{}", i["id"].as_str().unwrap())}]})).collect::<Vec<_>>()}),
                    "/crm/v3/objects/companies/batch/read" => json!({"results": inputs.iter().map(|i|
                        json!({"id":i["id"],"properties":{"name":format!("架空運輸{}", i["id"].as_str().unwrap())}})).collect::<Vec<_>>()}),
                    _ => json!({"results": []}),
                })
            },
        )
        .with_state(Arc::new(apps));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = JobReadService::for_test(format!("http://{}", listener.local_addr().unwrap()));
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    service.listing_index.state.write().await.snapshot = Some(Arc::new(Index {
        records,
        titles: vec![],
        built_at: chrono::Utc::now().to_rfc3339(),
        deals,
    }));
    service
}
fn app(id: &str, job: &str, offset: i64, stage: &str) -> Value {
    json!({"id": id, "job": job, "properties": {"yingmuri": day(offset), "hs_pipeline_stage": stage, "ichijitaiounoumu": "必要"}})
}

#[test]
fn year_perf_counts_only_shown_weeks_inside_52_weeks() {
    let today = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
    let week = |start: &str, end: &str, imp: u32| json!({"period_start":start,"period_end":end,"impressions":imp,"clicks":3,"applications":2,"cost_yen":10.4});
    let perf = json!({"rows":[
        week("2026-12-14","2026-12-20",5), week("2025-12-22","2025-12-28",5),
        week("2025-12-15","2025-12-21",5), week("2026-12-21","2026-12-27",5), week("2026-12-07","2026-12-13",0)]});
    let y = year_perf(&perf, today).unwrap();
    assert_eq!(
        (
            y.to.to_string().as_str(),
            y.weeks,
            y.applications,
            y.cost_yen
        ),
        ("2026-12-20", 2, 4, 20)
    );
}

#[tokio::test]
async fn applied_separates_ended_contracts_and_filters() {
    let mut second = job("2", &["802"], "280000", 1, 0);
    second.title = Some("架空の一般事務".into());
    second.summary.occupation = None;
    // 契約中の取引があれば、新しくても終わった方は使わない。
    let first = job("1", &["801", "803"], "280000", 1, 0);
    let s = service(
        vec![
            first,
            second,
            job("3", &["803"], "280000", 1, 0),
            job("4", &[], "280000", 1, 0),
        ],
        vec![
            deal("801", "a", "2026-01-01", 150),
            deal("802", "a", "2026-01-01", 150),
            deal("803", "52016159", "2026-09-01", 150),
        ],
        vec![
            app("91", "1", 0, "1343099551"),
            app("92", "1", -20, "done"),
            app("93", "2", -6, "1470659590"),
            app("94", "3", -7, "done"),
            app("95", "4", 0, "done"),
        ],
    )
    .await;
    let a = applied::run(&s, &AppliedQuery::default(), "one@example.invalid")
        .await
        .unwrap();
    let counts: Vec<_> = a
        .groups
        .iter()
        .map(|g| {
            (
                g.contract,
                g.counts
                    .iter()
                    .map(|c| (c.listings, c.applications))
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    assert_eq!(
        counts,
        vec![
            (ContractState::Active, vec![(2, 2), (2, 3)]),
            (ContractState::Expired, vec![(0, 0), (0, 0)]),
            (ContractState::Ended, vec![(0, 0), (1, 1)]),
            (ContractState::Unlinked, vec![(1, 1), (1, 1)])
        ]
    );
    assert_eq!(
        (
            a.groups[0].counts[1].received,
            a.groups[0].counts[1].unhandled
        ),
        (1, 1)
    );
    assert_eq!(a.rows[0].owner.as_deref(), Some("架空 一郎"));
    let ids = |q: AppliedQuery| {
        let s = s.clone();
        async move {
            applied::run(&s, &q, "two@example.invalid")
                .await
                .unwrap()
                .rows
                .into_iter()
                .map(|r| r.id)
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(
        ids(AppliedQuery {
            occupation: Some("事務".into()),
            ..Default::default()
        })
        .await,
        ["2"]
    );
    assert_eq!(
        ids(AppliedQuery {
            owner: Some("me".into()),
            ..Default::default()
        })
        .await,
        ["2"]
    );
    assert_eq!(
        ids(AppliedQuery {
            company: Some("架空運輸7801".into()),
            ..Default::default()
        })
        .await,
        ["1"]
    );
    assert_eq!(
        ids(AppliedQuery {
            from: Some(day(-7)),
            to: Some(day(-7)),
            ..Default::default()
        })
        .await,
        ["3"]
    );
    let choose = applied::run(
        &s,
        &AppliedQuery {
            owner: Some("架空さん".into()),
            ..Default::default()
        },
        "",
    )
    .await
    .unwrap();
    assert_eq!((choose.owner_choices.len(), choose.rows.len()), (2, 0));
    assert!(matches!(
        applied::run(
            &s,
            &AppliedQuery {
                owner: Some("いない人".into()),
                ..Default::default()
            },
            ""
        )
        .await,
        Err(ToolError::Cannot(_))
    ));
}

/// 一覧に当たらない条件は使わずに知らせ、担当と会社名の取り違えは直し、0 件なら 1 つ外した数を出す。
#[tokio::test]
async fn conditions_are_checked_against_the_known_lists() {
    let s = service(
        vec![
            job("1", &["801"], "280000", 1, 0),
            job("2", &["802"], "280000", 1, 0),
        ],
        vec![
            deal("801", "a", "2026-01-01", 150),
            deal("802", "a", "2026-01-01", 150),
            deal("803", "a", "2026-01-01", 150),
        ],
        vec![app("91", "1", 0, "done"), app("92", "2", 0, "done")],
    )
    .await;
    let run = |q: AppliedQuery| {
        let s = s.clone();
        async move { applied::run(&s, &q, "").await.unwrap() }
    };
    let word = |w: &str| Some(w.to_owned());
    let a = run(AppliedQuery {
        occupation: word("高時給"),
        ..Default::default()
    })
    .await;
    assert_eq!((a.rows.len(), a.unused.len()), (2, 1));
    assert!(a.unused[0].contains("高時給"));
    // 担当の名前が会社名に入っている。
    let a = run(AppliedQuery {
        company: word("一郎"),
        ..Default::default()
    })
    .await;
    assert_eq!(a.rows.len(), 1);
    assert_eq!(a.rows[0].owner.as_deref(), Some("架空 一郎"));
    // 会社名が担当に入っている。
    let a = run(AppliedQuery {
        owner: word("架空運輸7802"),
        ..Default::default()
    })
    .await;
    assert_eq!(a.rows[0].id, "2");
    // 職種は話し言葉でも同じ数。会社が一覧にあり応募が無ければ、ほかの条件を外した数は出さない。
    let a = run(AppliedQuery {
        occupation: word("運転手"),
        ..Default::default()
    })
    .await;
    assert_eq!(a.rows.len(), 2);
    // 設備の運転も職種として探す（ドライバーは数えない。知らない言葉として外して、全部を数えることもしない）。
    let a = run(AppliedQuery {
        occupation: word("設備運転"),
        ..Default::default()
    })
    .await;
    assert_eq!((a.rows.len(), a.unused.len()), (0, 0));
    assert_eq!(a.machine_listings, 0);
    let a = run(AppliedQuery {
        company: word("架空運輸7803"),
        occupation: word("運転手"),
        ..Default::default()
    })
    .await;
    assert_eq!(
        (a.rows.len(), a.relaxed.len(), a.company_applications),
        (0, 0, Some(0))
    );
    let a = run(AppliedQuery {
        company: word("見本の無い会社"),
        occupation: word("配送"),
        ..Default::default()
    })
    .await;
    assert!(a.rows.is_empty());
    assert_eq!(
        a.relaxed
            .iter()
            .map(|r| (r.condition.as_str(), r.listings, r.applications))
            .collect::<Vec<_>>(),
        [("職種「配送」", 0, 0), ("会社名「見本の無い会社」", 2, 2)]
    );
    assert!(a.company_missing.is_some_and(|w| !w.contains("職種")));
    // 職種の言葉が会社名として返り、その職種の求人が無いときは、職種の求人が無いことも理由に出す。
    let a = run(AppliedQuery {
        company: word("型枠大工"),
        ..Default::default()
    })
    .await;
    assert!(a
        .conditions
        .iter()
        .any(|c| c.contains("職種としても、当たる求人がありません")));
}

#[tokio::test]
async fn similar_relaxes_in_order_and_refuses_when_few() {
    let mut records = vec![job("1", &["900"], "280000", 8, 4)];
    let mut deals = vec![deal("900", "a", "2026-01-01", 150)];
    // 他社 5 社 × 4 求人。人数の帯だけが違うので、1 段目で足りる。1 社だけ応募が多い。
    for c in 0..5 {
        let id = (901 + c).to_string();
        deals.push(deal(&id, "a", "2026-01-01", 40));
        for n in 0..4 {
            records.push(job(
                &format!("{id}{n}"),
                &[&id],
                "300000",
                4,
                if c == 0 { 10 } else { 1 },
            ));
        }
    }
    // 給与が離れた 6 社目は、2 段目で入って値を動かす。
    deals.push(deal("909", "a", "2026-01-01", 40));
    records.push(job("9090", &["909"], "500000", 40, 0));
    let s = service(records.clone(), deals.clone(), vec![]).await;
    let ask = |id: &str| SimilarQuery {
        deal_id: Some(id.into()),
        ..Default::default()
    };
    let a = similar::run(&s, &ask("900")).await.unwrap();
    assert!(a.enough);
    assert_eq!(a.steps.iter().position(|x| x.adopted), Some(1));
    assert_eq!(
        (
            a.stats.companies,
            a.stats.listings,
            a.stats.applications,
            a.stats.weeks
        ),
        (5, 20, 56, 80)
    );
    assert_eq!(
        (a.stats.company_median, a.stats.without_top, a.stats.per4w),
        (Some(1.0), Some(1.0), Some(2.8))
    );
    assert_eq!(a.own.per4w, Some(2.0));
    // 除いた値が 1.0 → 0.62（64/104 週…）に変わるので、次の段も出す。
    assert_eq!(a.swing.as_ref().map(|x| x.stats.companies), Some(6));
    // 5-5 の下書き: 求人の一覧がある読み取りなら、同じ実績から幅を出す（会社名は出さない）
    let task = |id: &str| crate::flow::drafts::listing_forecast::test_task(id);
    let cfg = crate::flow::drafts::listing_forecast::ForecastCfg {
        min_companies: 3,
        min_listings: 20,
        min_weeks: 8,
        low_pct: 25.0,
        high_pct: 75.0,
    };
    let forecast = crate::flow::drafts::listing_forecast::forecast;
    let draft = forecast(&s, &task("900"), &cfg).await.unwrap().remove(0);
    let body = draft.body_text.expect("見込み");
    assert!(body.contains("会社 5 社・求人 20 件"), "{body}");
    assert!(!format!("{body}{:?}", draft.warnings).contains("架空運輸"));
    // 求人がまだ付いていない取引は、失敗ではなく理由を出す
    let mut more = deals.clone();
    more.push(deal("950", "a", "2026-01-01", 40));
    let none = service(records.clone(), more, vec![]).await;
    let draft = forecast(&none, &task("950"), &cfg).await.unwrap().remove(0);
    assert!(draft.body_text.is_none());
    assert!(
        draft.warnings.iter().any(|w| w.contains("求人が付いて")),
        "{:?}",
        draft.warnings
    );
    // 一覧がまだ無い読み取りでは「準備しています」
    none.listing_index.state.write().await.snapshot = None;
    assert!(forecast(&none, &task("950"), &cfg)
        .await
        .unwrap_err()
        .0
        .contains("準備しています"));
    let few = service(records[..5].to_vec(), deals, vec![]).await;
    let b = similar::run(&few, &ask("900")).await.unwrap();
    assert!(!b.enough && b.swing.is_none());
    let many = similar::run(
        &s,
        &SimilarQuery {
            deal_name: Some("架空運輸".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!((many.choices.len(), many.deal_id.as_str()), (7, ""));
    assert!(matches!(
        similar::run(&s, &ask("12345")).await,
        Err(ToolError::Cannot(_))
    ));
}

/// 「林土木」のような短い会社名は会社として探す。一覧に無ければ会社名のまま 0 件にし、
/// 求人のある職種の言葉（「軽配送」）が会社名として返ったときだけ、職種に直す。
#[tokio::test]
async fn short_company_names_with_job_words_are_searched_as_companies() {
    let mut named = deal("801", "a", "2026-01-01", 150);
    named.name = Some("林土木".into());
    let mut light = job("2", &["802"], "280000", 1, 0);
    light.title = Some("軽配送".into());
    let s = service(
        vec![job("1", &["801"], "280000", 1, 0), light],
        vec![named, deal("802", "a", "2026-01-01", 150)],
        vec![app("91", "1", 0, "done"), app("92", "2", 0, "done")],
    )
    .await;
    for (word, want) in [
        ("林土木", vec!["1"]),
        ("東鉄筋", vec![]),
        ("軽配送", vec!["2"]),
    ] {
        let query = AppliedQuery {
            company: Some(word.into()),
            ..Default::default()
        };
        let a = applied::run(&s, &query, "").await.unwrap();
        let ids: Vec<&str> = a.rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, want, "{word}");
        let as_company = a
            .conditions
            .iter()
            .any(|c| c.contains(&format!("会社名か取引名に「{word}」")));
        assert_eq!(as_company, word != "軽配送", "{:?}", a.conditions);
    }
}

/// 求人が同じ会社の別の契約に付いていれば、その契約を候補に出す。
#[tokio::test]
async fn similar_offers_the_sister_contract_that_has_the_listings() {
    let s = service(
        vec![job("1", &["802"], "280000", 8, 4)],
        vec![
            deal("801", "a", "2026-01-01", 150),
            deal("802", "a", "2026-02-01", 150),
        ],
        vec![],
    )
    .await;
    let base = Base::load(&s).await.unwrap();
    let run = |houjin: [&str; 2]| {
        let map = HashMap::from([
            ("801".to_owned(), houjin[0].to_owned()),
            ("802".to_owned(), houjin[1].to_owned()),
        ]);
        let query = SimilarQuery::default();
        similar::compare(&base, base.deal("801").unwrap(), None, &query, Some(&map))
    };
    let a = run(["9", "9"]).unwrap();
    assert_eq!((a.choices.len(), a.choices[0].id.as_str()), (1, "802"));
    assert!(
        a.choices[0].note.contains("求人 1件（奈良県）"),
        "{}",
        a.choices[0].note
    );
    assert!(a.choices_reason.unwrap().contains("架空の案件801"));
    assert!(matches!(run(["9", "8"]), Err(ToolError::Cannot(_))));
}

/// 数件だけ差し替わった古い控えは、まだ使わない。
#[tokio::test]
async fn a_few_replaced_listings_do_not_make_an_old_index_ready() {
    let records = |with: usize| {
        (0..30)
            .map(|n| {
                let mut row = job(&n.to_string(), &[], "280000", 1, 0);
                if n >= with {
                    row.perf.as_mut().unwrap().year = None;
                }
                row
            })
            .collect::<Vec<_>>()
    };
    let index = |with| Index {
        records: records(with),
        titles: vec![],
        built_at: String::new(),
        deals: vec![],
    };
    assert!(!has_tool_columns(&index(0)) && !has_tool_columns(&index(2)));
    assert!(has_tool_columns(&index(25)));
}

/// ドライバーから外した機械の運転の求人は、応募があり、ほかの条件に合うものだけを数えて知らせる。
#[tokio::test]
async fn left_out_machine_jobs_are_counted_within_the_other_conditions() {
    let titled = |id: &str, title: &str| {
        let mut row = job(id, &[], "280000", 1, 0);
        row.title = Some(title.into());
        row.summary.occupation = None;
        row
    };
    let s = service(
        vec![
            titled("1", "架空の配送ドライバー"),
            titled("2", "架空工場の設備運転"),
            titled("3", "応募の無い設備運転"),
        ],
        vec![],
        vec![app("91", "1", 0, "done"), app("92", "2", 0, "done")],
    )
    .await;
    for (word, prefecture, rows, left_out) in [
        ("ドライバー", "奈良県", 1, 1),
        ("ドライバー", "大阪府", 0, 0),
        ("設備運転", "奈良県", 1, 0),
        ("営業", "奈良県", 0, 0),
    ] {
        let query = AppliedQuery {
            occupation: Some(word.into()),
            prefecture: vec![prefecture.into()],
            ..Default::default()
        };
        let a = applied::run(&s, &query, "").await.unwrap();
        assert_eq!(
            (a.rows.len(), a.machine_listings),
            (rows, left_out),
            "{word} {prefecture}"
        );
    }
}

/// 満了日の過ぎたオプションの取引は、その求人にオプションでない取引も付いているときは今の契約にしない
/// （今の契約が終わっていれば、終わった契約の方に付く）。
#[tokio::test]
async fn a_past_option_does_not_take_over_from_the_real_contract() {
    let ended = |id: &str, created: &str| {
        let mut d = deal(id, "52016159", created, 150);
        d.assignment.contract_expiration_date = Some(day(-10));
        d
    };
    let option = |id: &str, created: &str, offset: i64| {
        let mut d = deal(id, "1281526627", created, 150);
        d.assignment.contract_expiration_date = Some(day(offset));
        d
    };
    let s = service(
        vec![
            // 終わった今の契約 + 満了日の過ぎたオプション。
            job("1", &["801", "802"], "280000", 1, 0),
            // 終わった今の契約 + 満了日が先のオプション。
            job("2", &["803", "804"], "280000", 1, 0),
            // オプションだけ。
            job("3", &["805", "806"], "280000", 1, 0),
            // 稼働中の契約 + 満了日の過ぎたオプション。
            job("4", &["807", "808"], "280000", 1, 0),
        ],
        vec![
            ended("801", "2026-01-01"),
            option("802", "2026-02-01", -10),
            ended("803", "2026-01-01"),
            option("804", "2026-02-01", 30),
            option("805", "2026-01-01", -10),
            option("806", "2026-02-01", -10),
            deal("807", "a", "2026-01-01", 150),
            option("808", "2026-02-01", -10),
        ],
        vec![],
    )
    .await;
    let base = Base::load(&s).await.unwrap();
    let pick = |i: usize| {
        let c = base.contract(&base.index.records[i]).unwrap();
        (c.deal.id.clone(), c.active)
    };
    // 終わった契約に付く（稼働中ではない）。
    assert_eq!(pick(0), ("801".to_string(), false));
    // 満了日が先のオプションは、そのままオプションに付く。
    assert_eq!(pick(1), ("804".to_string(), true));
    // オプションしか付いていない求人は、今までのとおり。
    assert_eq!(pick(2), ("806".to_string(), true));
    // 稼働中の契約があれば、そちらに付く。
    assert_eq!(pick(3), ("807".to_string(), true));
}
