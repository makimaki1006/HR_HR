use std::sync::Arc;

use crate::audit::fake_turso::start_sqlite_audit;
use crate::db::local_sqlite::LocalDb;
use crate::handlers::admin::contract_tests::{get, login, test_state, USER_EMAIL};
use axum::http::StatusCode;

#[tokio::test(flavor = "multi_thread")]
async fn tab_read_regression_region_remote_local_empty_and_retry() {
    let (remote, conn) = start_sqlite_audit().await;
    let file = tempfile::NamedTempFile::new().unwrap();
    let local = rusqlite::Connection::open(file.path()).unwrap();
    let mut state = test_state(None);
    let writable = Arc::get_mut(&mut state).unwrap();
    writable.turso_db = Some(remote.turso().clone());
    writable.hw_db = Some(LocalDb::new(file.path().to_str().unwrap()).unwrap());
    let app = crate::build_app(state);
    let cookie = login(&app, USER_EMAIL).await;
    let prefs = "/tab/regional_analysis";
    let muni = "/api/regional/municipalities?prefecture=Tokyo";
    let request = |path| get(&app, path, Some(&cookie));
    let schema = "CREATE TABLE municipality_code_master(prefecture, municipality_name);";

    let (status, _, html) = request(prefs).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("都道府県一覧を取得できませんでした") && html.contains("再試行"));
    assert_eq!(request(muni).await.0, StatusCode::SERVICE_UNAVAILABLE);

    conn.lock().unwrap().execute_batch(schema).unwrap();
    assert!(request(prefs)
        .await
        .2
        .contains("登録されている都道府県はありません"));
    let (status, _, html) = request(muni).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("登録市区町村なし"));

    conn.lock()
        .unwrap()
        .execute(
            "INSERT INTO municipality_code_master VALUES ('Tokyo','Chiyoda')",
            [],
        )
        .unwrap();
    assert!(request(prefs).await.2.contains(r#"value="Tokyo""#));
    assert!(request(muni).await.2.contains(r#"value="Chiyoda""#));

    conn.lock()
        .unwrap()
        .execute("DROP TABLE municipality_code_master", [])
        .unwrap();
    local.execute_batch(schema).unwrap();
    local
        .execute(
            "INSERT INTO municipality_code_master VALUES ('Tokyo','Shinjuku')",
            [],
        )
        .unwrap();
    assert!(request(prefs).await.2.contains(r#"value="Tokyo""#));
    let (status, _, html) = request(muni).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"value="Shinjuku""#));
}
