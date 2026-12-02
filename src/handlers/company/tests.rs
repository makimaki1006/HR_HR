use std::sync::Arc;

use axum::http::{header, StatusCode};

use crate::audit::fake_turso::start_sqlite_audit;
use crate::db::local_sqlite::LocalDb;
use crate::handlers::admin::contract_tests::{get, login, test_state, USER_EMAIL};

#[tokio::test(flavor = "multi_thread")]
async fn tab_read_regression_company_failure_empty_and_recovery() {
    let (remote, conn) = start_sqlite_audit().await;
    let hw = tempfile::NamedTempFile::new().unwrap();
    let mut state = test_state(None);
    let writable = Arc::get_mut(&mut state).unwrap();
    writable.salesnow_db = Some(remote.turso().clone());
    writable.hw_db = Some(LocalDb::new(hw.path().to_str().unwrap()).unwrap());
    let app = crate::build_app(state);
    let cookie = login(&app, USER_EMAIL).await;
    let request = |path| get(&app, path, Some(&cookie));

    for short in ["A", "%20%E6%9D%B1%20"] {
        let path = format!("/api/company/search?q={short}");
        let (status, _, body) = get(&app, &path, Some(&cookie)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("2文字以上"));
    }
    let search = "/api/company/search?q=Fixture";
    let profile = "/api/company/profile/1000000000001";
    let report = "/report/company/1000000000001";
    let csv = "/api/company/bulk-csv?corps=1000000000001";

    // テーブルが読めない段階。0件の応答・空の添付ファイルに変換してはいけない。
    for path in [search, profile, report] {
        let (status, _, body) = request(path).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert!(body.contains("取得できませんでした") && body.contains("再試行"));
    }
    let (status, headers, _) = request(csv).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(!headers.contains_key(header::CONTENT_DISPOSITION));

    conn.lock()
        .unwrap()
        .execute_batch(
            "CREATE TABLE v2_salesnow_companies(
            corporate_number TEXT, company_name TEXT, employee_count, employee_range,
            employee_delta_1y, sales_range, sn_industry, sn_industry2, prefecture, credit_score,
            address, postal_code, hubspot_id, employee_delta_1m, employee_delta_3m,
            employee_delta_6m, employee_delta_2y, capital_stock, capital_stock_range,
            salesnow_score, business_tags, established_date, listing_category, sales_amount,
            tob_toc, company_url, group_employee_count);",
        )
        .unwrap();
    for path in [search, profile] {
        let (status, _, body) = request(path).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("見つかりません"));
    }
    let (status, headers, _) = request(csv).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(!headers.contains_key(header::CONTENT_DISPOSITION));

    conn.lock()
        .unwrap()
        .execute(
            "INSERT INTO v2_salesnow_companies(corporate_number,company_name,prefecture)
         VALUES ('1000000000001','Fixture運送株式会社','東京都')",
            [],
        )
        .unwrap();
    for path in [search, profile, report] {
        let (status, _, body) = request(path).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("Fixture運送株式会社"), "{path}");
    }
    let (status, headers, data) = request(csv).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers[header::CONTENT_DISPOSITION]
        .to_str()
        .unwrap()
        .starts_with("attachment;"));
    assert!(data.starts_with('\u{feff}'));
    assert_eq!(data.lines().count(), 2);
    assert!(data.lines().nth(1).unwrap().contains("Fixture運送株式会社"));

    // 正常に取得できたプロフィールのキャッシュは使い続ける。
    conn.lock()
        .unwrap()
        .execute("DROP TABLE v2_salesnow_companies", [])
        .unwrap();
    assert!(request(profile).await.2.contains("Fixture運送株式会社"));
}
