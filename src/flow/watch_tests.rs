//! 土台の止まりの見張りの試験。値はすべて架空 (リポジトリ・処理の名前・時刻)。
use super::*;
use axum::{extract::Query, routing::get, Json, Router};
use serde_json::json;
use std::collections::HashMap;

fn at(s: &str) -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(s).unwrap()
}

/// 2026-12-25 (金) 08:15 (日本時間)
fn now() -> DateTime<FixedOffset> {
    at("2026-12-25T08:15:00+09:00")
}

fn task(name: &str, state: &str, failures: u32, since: Option<&str>) -> BgTaskStatus {
    BgTaskStatus {
        name: name.into(),
        state: state.into(),
        failures,
        failing_since: since.map(String::from),
        next_try_at: None,
        last_ok_at: Some("2026-12-20T09:00:00Z".into()),
    }
}

#[test]
fn hr_hr_の止まった処理だけを止まっているとする() {
    let rows = bg_rows(
        &[
            task(
                "job_copy.notice_dm",
                "stuck",
                5,
                Some("2026-12-21T00:00:00Z"),
            ),
            task(
                "talk_review.known_ids",
                "retrying",
                1,
                Some("2026-12-25T08:00:00+09:00"),
            ),
            task("deal_note.worker", "ok", 0, None),
        ],
        now(),
    );
    assert_eq!(rows[0].state, WatchState::Stopped);
    assert_eq!(rows[0].stopped_days, Some(3));
    assert_eq!(
        rows[0].last_at.as_deref(),
        Some("2026-12-20T18:00:00+09:00")
    );
    // やり直し中は止まっているとはしない (管理者の口だけに出す)
    assert_eq!(rows[1].state, WatchState::Ok);
    assert_eq!(rows[1].note, "失敗してやり直しています");
    assert_eq!(rows[2].state, WatchState::Ok);
}

#[test]
fn 心拍は設定が無い_届いていない_止まっているを分ける() {
    // 設定が無い
    let rows = heartbeat_rows(&[], &[], now(), now());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, WatchState::NotConfigured);
    let names = vec![
        ("gas.applicant".to_string(), 1),
        ("gas.daily".to_string(), 26),
        ("gas.new".to_string(), 26),
    ];
    let beats = vec![
        ("gas.applicant".to_string(), at("2026-12-25T06:00:00+09:00")),
        ("gas.daily".to_string(), at("2026-12-24T09:00:00+09:00")),
    ];
    // 起動して 10 分
    let rows = heartbeat_rows(&names, &beats, now(), at("2026-12-25T08:05:00+09:00"));
    // 1 時間おきの処理が 2 時間以上届いていない → 止まっている
    assert_eq!(rows[0].state, WatchState::Stopped);
    assert_eq!(rows[0].stopped_days, Some(0));
    // 毎日の処理が 23 時間前に届いた → 動いている
    assert_eq!(rows[1].state, WatchState::Ok);
    // 起動してから、まだ届いていない → 見られなかった (止まっているとは言わない)
    assert_eq!(rows[2].state, WatchState::Unseen);
    // 起動してから 3 日たっても届かない → 止まっている
    let rows = heartbeat_rows(&names, &beats, now(), at("2026-12-22T08:00:00+09:00"));
    assert_eq!(rows[2].state, WatchState::Stopped);
    assert_eq!(rows[2].last_at, None);
}

#[test]
fn mac_の毎朝の回は最後に貼った時刻で見る() {
    let cfg = MacConfig {
        sheet_id: "x".into(),
        range: "毎朝!B1".into(),
        max_hours: 26,
    };
    assert_eq!(mac_row(None, None, now()).state, WatchState::NotConfigured);
    assert_eq!(mac_row(Some(&cfg), None, now()).state, WatchState::Unseen);
    let unseen = mac_row(
        Some(&cfg),
        Some(&Err("シートを読めませんでした".into())),
        now(),
    );
    assert_eq!(unseen.state, WatchState::Unseen);
    assert_eq!(unseen.note, "シートを読めませんでした");
    let ok = mac_row(Some(&cfg), Some(&Ok("2026/12/25 07:32".into())), now());
    assert_eq!(ok.state, WatchState::Ok);
    assert_eq!(ok.last_at.as_deref(), Some("2026-12-25T07:32:00+09:00"));
    let stopped = mac_row(Some(&cfg), Some(&Ok("2026-12-22 07:30:00".into())), now());
    assert_eq!(stopped.state, WatchState::Stopped);
    assert_eq!(stopped.stopped_days, Some(3));
    assert_eq!(
        mac_row(Some(&cfg), Some(&Ok("貼っていません".into())), now()).state,
        WatchState::Unseen
    );
}

fn github_cfg(api: &str) -> GithubConfig {
    GithubConfig {
        token: "secret-token-value".into(),
        repos: vec!["example-org/automation".into()],
        expected_off: BTreeSet::new(),
        stale_days: 2,
        minutes_alert: 1_400,
        max_calls: 60,
        api: api.into(),
    }
}

fn wf(
    name: &str,
    file: &str,
    state: &str,
    last: Option<&str>,
    conclusion: Option<&str>,
) -> Workflow {
    Workflow {
        repo: "example-org/automation".into(),
        name: name.into(),
        file: file.into(),
        state: state.into(),
        last_at: last.map(at),
        conclusion: conclusion.map(String::from),
    }
}

#[test]
fn github_の行は止まっている_失敗_止めてあるを分ける() {
    // トークンが無い / リポジトリが無い
    let none = WatchConfig::default();
    assert_eq!(
        github_rows(&none, None, now())[0].state,
        WatchState::NotConfigured
    );
    let no_repos = WatchConfig::from_lookup(|k| (k == ENV_GITHUB_TOKEN).then(|| "t".into()));
    assert!(no_repos.github.is_none() && no_repos.github_no_repos);
    assert!(github_rows(&no_repos, None, now())[0]
        .note
        .contains(ENV_GITHUB_REPOS));
    let mut g = github_cfg("https://api.github.com");
    g.expected_off.insert("manual.yml".into());
    let cfg = WatchConfig {
        github: Some(g),
        ..Default::default()
    };
    // まだ読んでいない
    assert_eq!(github_rows(&cfg, None, now())[0].state, WatchState::Unseen);
    let snap = GithubSnap {
        read_at: now(),
        workflows: vec![
            // 12/22 から止まっている (3 日)
            wf(
                "前確の見張り",
                "pre.yml",
                "active",
                Some("2026-12-22T07:00:00+09:00"),
                Some("success"),
            ),
            wf(
                "夜の更新",
                "night.yml",
                "active",
                Some("2026-12-25T01:00:00+09:00"),
                Some("failure"),
            ),
            wf(
                "毎朝",
                "morning.yml",
                "active",
                Some("2026-12-25T07:00:00+09:00"),
                Some("success"),
            ),
            wf(
                "手で止めた",
                "manual.yml",
                "active",
                Some("2026-12-01T07:00:00+09:00"),
                Some("success"),
            ),
            wf(
                "無効",
                "off.yml",
                "disabled_manually",
                Some("2026-11-01T07:00:00+09:00"),
                None,
            ),
        ],
        errors: vec![(
            "example-org/other".into(),
            "GitHub が HTTP 404 を返しました".into(),
        )],
        minutes: 10,
        minutes_month: "2026-12".into(),
        partial: false,
    };
    let rows = github_rows(&cfg, Some(&snap), now());
    let state = |n: &str| rows.iter().find(|r| r.name.ends_with(n)).unwrap().state;
    assert_eq!(state("前確の見張り"), WatchState::Stopped);
    assert_eq!(
        rows.iter()
            .find(|r| r.name.ends_with("前確の見張り"))
            .unwrap()
            .stopped_days,
        Some(3)
    );
    assert_eq!(state("夜の更新"), WatchState::Failed);
    assert_eq!(state("毎朝"), WatchState::Ok);
    assert_eq!(state("手で止めた"), WatchState::ExpectedOff);
    assert_eq!(state("無効"), WatchState::ExpectedOff);
    assert_eq!(state("example-org/other"), WatchState::Unseen);
}

#[test]
fn トークンは_debug_にも設定の読み方にも出さない() {
    let g = github_cfg("https://api.github.com");
    assert!(!format!("{g:?}").contains("secret-token-value"));
    // API の場所は https か手元の試験だけ
    let cfg = WatchConfig::from_lookup(|k| match k {
        ENV_GITHUB_TOKEN => Some("t".into()),
        ENV_GITHUB_REPOS => Some("example-org/a, bad repo, example-org/b".into()),
        ENV_GITHUB_API => Some("http://evil.example.com".into()),
        _ => None,
    });
    let g = cfg.github.unwrap();
    assert_eq!(g.repos, vec!["example-org/a", "example-org/b"]);
    assert_eq!(g.api, "https://api.github.com");
}

#[test]
fn 一回の実行は一分に切り上げる() {
    let run = |status: &str, a: &str, b: &str| json!({"status": status, "run_started_at": a, "updated_at": b});
    assert_eq!(
        run_minutes(&run(
            "completed",
            "2026-12-01T00:00:00Z",
            "2026-12-01T00:01:01Z"
        )),
        2
    );
    assert_eq!(
        run_minutes(&run(
            "completed",
            "2026-12-01T00:00:00Z",
            "2026-12-01T00:00:30Z"
        )),
        1
    );
    assert_eq!(
        run_minutes(&run(
            "completed",
            "2026-12-01T00:00:00Z",
            "2026-12-01T00:00:00Z"
        )),
        0
    );
    assert_eq!(
        run_minutes(&run(
            "in_progress",
            "2026-12-01T00:00:00Z",
            "2026-12-01T00:10:00Z"
        )),
        0
    );
}

/// 偽の GitHub。`auth` を返した値で数え、受け取った Authorization を覚える
async fn fake_github(status: u16) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use axum::http::{HeaderMap, StatusCode};
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let s1 = seen.clone();
    let app = Router::new()
        .route(
            "/repos/example-org/automation",
            get(move |h: HeaderMap| {
                let s1 = s1.clone();
                async move {
                    s1.lock().unwrap().push(
                        h.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("").into(),
                    );
                    (StatusCode::from_u16(status).unwrap(), Json(json!({"private": true})))
                }
            }),
        )
        .route(
            "/repos/example-org/automation/actions/workflows",
            get(|| async {
                Json(json!({"workflows": [
                    {"id": 1, "name": "前確の見張り", "path": ".github/workflows/pre.yml", "state": "active"},
                    {"id": 2, "name": "テスト", "path": ".github/workflows/ci.yml", "state": "active"}
                ]}))
            }),
        )
        .route(
            "/repos/example-org/automation/actions/workflows/{id}/runs",
            get(
                |axum::extract::Path(id): axum::extract::Path<u64>,
                 Query(q): Query<HashMap<String, String>>| async move {
                    assert_eq!(q.get("event").map(String::as_str), Some("schedule"));
                    if id == 1 {
                        Json(json!({"total_count": 1, "workflow_runs": [
                            {"created_at": "2026-12-22T07:00:00+09:00", "conclusion": "success"}
                        ]}))
                    } else {
                        Json(json!({"total_count": 0, "workflow_runs": []}))
                    }
                },
            ),
        )
        .route(
            "/repos/example-org/automation/actions/runs",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                assert_eq!(q.get("created").map(String::as_str), Some(">=2026-12-01"));
                Json(json!({"workflow_runs": [
                    {"status": "completed", "run_started_at": "2026-12-02T00:00:00Z", "updated_at": "2026-12-02T00:01:01Z"},
                    {"status": "completed", "run_started_at": "2026-12-03T00:00:00Z", "updated_at": "2026-12-03T00:00:30Z"}
                ]}))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, seen)
}

/// 本番と同じ形の偽の GitHub で、12/22 から止まっている定期のワークフローが「止まっている」と出る。
/// 定期で動かないワークフロー (テスト) は見張らない。その月の実行時間は 1 回ごとに 1 分に切り上げて足す
#[tokio::test]
async fn 偽の_github_で止まった定期のワークフローが出る() {
    let (url, seen) = fake_github(200).await;
    let cfg = github_cfg(&url);
    let snap = read_github(&reqwest::Client::new(), &cfg, now()).await;
    assert!(snap.errors.is_empty(), "{:?}", snap.errors);
    assert_eq!(snap.workflows.len(), 1, "定期で動かないものは見張らない");
    assert_eq!(snap.minutes, 3);
    assert!(!snap.partial);
    assert_eq!(seen.lock().unwrap()[0], "Bearer secret-token-value");
    let rows = github_rows(
        &WatchConfig {
            github: Some(cfg),
            ..Default::default()
        },
        Some(&snap),
        now(),
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, WatchState::Stopped);
    assert_eq!(rows[0].stopped_days, Some(3));
}

/// 読めなかったときは状態の番号だけを残し、トークンの値は出さない。読む回数の上限も守る
#[tokio::test]
async fn 読めないときと上限のとき() {
    let (url, _) = fake_github(401).await;
    let snap = read_github(&reqwest::Client::new(), &github_cfg(&url), now()).await;
    assert_eq!(snap.errors.len(), 1);
    assert_eq!(snap.errors[0].1, "GitHub が HTTP 401 を返しました");
    assert!(!format!("{snap:?}").contains("secret-token-value"));

    let (url, _) = fake_github(200).await;
    let mut cfg = github_cfg(&url);
    cfg.max_calls = 2;
    let snap = read_github(&reqwest::Client::new(), &cfg, now()).await;
    assert!(snap.errors[0].1.contains("上限"), "{:?}", snap.errors);
}

#[test]
fn github_は一日に一回だけ読みに行く() {
    reset_for_test();
    let day = now().date_naive();
    assert!(take_github_turn(day));
    assert!(!take_github_turn(day));
    assert!(take_github_turn(day + chrono::Duration::days(1)));
    reset_for_test();
}

#[test]
fn mac_の行はオーナーにだけ出す() {
    let cfg = WatchConfig::default();
    let owner = compose(&cfg, &[], &[], None, None, true, now(), now());
    assert!(owner.rows.iter().any(|r| r.source == "Mac の毎朝の回"));
    assert_eq!(owner.hidden_owner_only, 0);
    let admin = compose(&cfg, &[], &[], None, None, false, now(), now());
    assert!(!admin.rows.iter().any(|r| r.source == "Mac の毎朝の回"));
    assert_eq!(admin.hidden_owner_only, 1);
    // HubSpot のワークフローは、数え方を決めるまで見張らない
    assert!(admin
        .rows
        .iter()
        .any(|r| r.source == "HubSpot のワークフロー" && r.state == WatchState::NotConfigured));
}

/// 心拍の口は大きい本文を断る (ルートに付けた上限で 413)
#[tokio::test]
async fn 心拍の口は大きい本文を断る() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;
    let app: Router = Router::new().route(
        "/api/flow/heartbeat",
        axum::routing::post(super::super::heartbeat::post).layer(
            axum::extract::DefaultBodyLimit::max(super::super::heartbeat::BODY_LIMIT),
        ),
    );
    let big = "x".repeat(super::super::heartbeat::BODY_LIMIT + 1);
    let res = app
        .oneshot(
            Request::post("/api/flow/heartbeat")
                .header("content-type", "application/json")
                .body(Body::from(big))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 413);
}
