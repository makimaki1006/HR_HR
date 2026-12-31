//! 値はすべて架空。

use super::*;

#[test]
fn 取引の値は読めるものだけ入れる() {
    let p: Props = [
        ("company_name", " 株式会社架空 "),
        ("sales_amount", "1476000"),
        ("contract_start_date", "2026-08-10"),
        ("contract_period", "12"),
        ("contract_plan", ""),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), Some(v.to_string())))
    .collect();
    let d = deal_values(&p);
    assert_eq!(d.company.as_deref(), Some("株式会社架空"));
    assert_eq!(
        (d.amount, d.months, d.plan),
        (Some(1_476_000), Some(12), None)
    );
    assert_eq!(d.start, "2026-08-10".parse().ok());
    // 端数のある金額は丸めない
    let p: Props = [("sales_amount".to_string(), Some("100.5".to_string()))].into();
    assert_eq!(deal_values(&p).amount, None);
}

#[test]
fn ステージは表示名で1つに決まるときだけ() {
    let v = json!({"results": [
        {"id": "other", "stages": [{"id": "x", "label": "計上待ち"}]},
        {"id": PIPELINE, "stages": [
            {"id": "1", "label": "計上待ち"},
            {"id": "2", "label": "計上済"},
            {"id": "3", "label": "MF計上済み"}
        ]}
    ]});
    let s = parse_stages(&v);
    assert_eq!(stage_id(&s, "計上待ち").as_deref(), Some("1"));
    assert_eq!(stage_id(&s, "計上済み").as_deref(), Some("2"));
    assert_eq!(stage_id(&s, "MF計上済").as_deref(), Some("3"));
    assert_eq!(stage_id(&s, "キャンセル"), None);
}

/// 計上した月は「計上済み」に入った日で決める。翌月に「MF計上済み」へ移っても、計上した月から動かさない
#[tokio::test]
async fn 計上した月は計上済みに入った日で決める() {
    use axum::{routing::post, Json, Router};
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let s2 = seen.clone();
    let app = Router::new().route(
        "/crm/v3/objects/deals/search",
        post(move |Json(b): Json<Value>| {
            s2.lock().unwrap().push(b.clone());
            let empty_done = b.to_string().contains("NOT_HAS_PROPERTY");
            let (id, done) = if empty_done {
                ("2", Value::Null)
            } else {
                ("1", json!("2026-12-10T03:00:00Z"))
            };
            async move {
                Json(json!({"results": [{"id": id, "properties": {
                    "company_name": "株式会社架空", "sales_amount": "110000",
                    "hs_v2_date_entered_10": done,
                    "hs_v2_date_entered_20": if empty_done { "2026-12-20T03:00:00Z" } else { "2027-01-08T03:00:00Z" }
                }}]}))
            }
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let hs = HubSpotClient::new("fake".into(), &base, Default::default()).unwrap();
    let range = month_range("2027-01-04".parse().unwrap(), 1);
    let got = booked_between(&hs, "10", "20", range).await.unwrap();
    let months: Vec<_> = got
        .deals
        .iter()
        .map(|d| (d.deal_id.as_str(), d.entered.unwrap().to_string()))
        .collect();
    assert_eq!(
        months,
        [
            ("1", "2026-12-10".to_string()),
            ("2", "2026-12-20".to_string())
        ]
    );
    // 「計上済み」「MF計上済み」のどちらにいても、「計上済み」に入った日で絞る
    // 鍵は 1 文ごとに放す (参照で受けると終わりまで鍵を持ち続け、次に取る所で止まる)
    let first = seen.lock().unwrap()[0]["filterGroups"][0]["filters"].clone();
    assert_eq!(first[0]["values"], json!(["10", "20"]));
    assert_eq!(first[1]["propertyName"], "hs_v2_date_entered_10");
    // 入金の一覧は、上限で切れても新しい計上が残る順に読む
    seen.lock().unwrap().clear();
    booked_newest(&hs, "10", "20", range).await.unwrap();
    let sorts: Vec<Value> = (seen.lock().unwrap().iter())
        .map(|b| b["sorts"][0].clone())
        .collect();
    let by = |p: &str| json!({"propertyName": p, "direction": "DESCENDING"});
    assert_eq!(
        sorts,
        [by("hs_v2_date_entered_10"), by("hs_v2_date_entered_20")]
    );
}
