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
        detail: String::new(),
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
    assert_eq!(rows[1].note, "起動時の読み取りに失敗して、やり直しています");
    assert_eq!(rows[2].state, WatchState::Ok);
}

/// 朝の知らせが届かなかった宛先は、名前と日を管理者の表に出す (「N 回続けて失敗」とは書かない)
#[test]
fn 朝の知らせが届かなかった宛先を表に出す() {
    let mut t = task(NOTICE_RECIPIENTS, "stuck", 1, None);
    t.detail = "12/25 に送れなかった: cs-a@example.com".into();
    let rows = bg_rows(&[t, task(NOTICE_RECIPIENTS, "ok", 0, None)], now());
    assert_eq!(rows[0].state, WatchState::Failed);
    assert_eq!(rows[0].note, "12/25 に送れなかった: cs-a@example.com");
    assert_eq!(rows[1].state, WatchState::Ok);
}

fn cal() -> BusinessCalendar {
    let (days, yearly) = crate::flow::rules::FlowConfig::default_rules().holiday_set();
    BusinessCalendar::new(days, yearly)
}

/// 2026-12-21 (月) 08:15 (日本時間)
fn monday() -> DateTime<FixedOffset> {
    at("2026-12-21T08:15:00+09:00")
}

fn beats_cfg(names: &str) -> WatchConfig {
    WatchConfig::from_lookup(|k| match k {
        super::super::heartbeat::ENV_NAMES => Some(names.to_string()),
        ENV_EXPECTED_OFF => Some("gas.off=2026-12-01 架空の理由".into()),
        _ => None,
    })
}

fn beat(name: &str, t: &str, stored: bool) -> Beat {
    Beat {
        name: name.into(),
        at: at(t),
        stored,
    }
}

#[test]
fn 心拍は設定が無い_届いていない_止まっているを分ける() {
    let rows = heartbeat_rows(&WatchConfig::default(), &[], true, now(), &cal());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, WatchState::NotConfigured);

    let cfg = beats_cfg("gas.hourly:1,gas.daily:26,gas.new:26,gas.old:26,gas.off:1");
    let beats = [
        beat("gas.hourly", "2026-12-25T06:00:00+09:00", false),
        beat("gas.daily", "2026-12-24T09:00:00+09:00", false),
        // 前の晩に再起動しても、記録から 10 日止まっていると分かる
        beat("gas.old", "2026-12-15T08:00:00+09:00", true),
    ];
    let rows = heartbeat_rows(&cfg, &beats, true, now(), &cal());
    let got: Vec<_> = rows.iter().map(|r| (r.state, r.stopped_days)).collect();
    assert_eq!(
        got,
        [
            (WatchState::Stopped, Some(0)),
            (WatchState::Ok, None),
            (WatchState::NotConfigured, None),
            (WatchState::Stopped, Some(10)),
            (WatchState::ExpectedOff, None),
        ]
    );
    assert!(rows[4].note.contains("2026-12-01 架空の理由"));
    // 記録を読めなければ「見られなかった」
    let rows = heartbeat_rows(&cfg, &[], false, now(), &cal());
    assert_eq!(rows[0].state, WatchState::Unseen);
    // 記録は 6 時間おきなので、再起動の直後は 6 時間のゆとりを見る
    let stored = [beat("gas.hourly", "2026-12-25T02:00:00+09:00", true)];
    let rows = heartbeat_rows(&cfg, &stored, true, now(), &cal());
    assert_eq!(rows[0].state, WatchState::Ok);
}

#[test]
fn 平日だけの心拍は休み明けに鳴らない() {
    let cfg = beats_cfg("gas.weekday:26:平日,gas.every:26");
    let b = |t: &str| [beat("gas.weekday", t, false), beat("gas.every", t, false)];
    let states = |t: &str, now| -> Vec<_> {
        heartbeat_rows(&cfg, &b(t), true, now, &cal())
            .iter()
            .map(|r| r.state)
            .collect()
    };
    // 金曜 18 時の次の月曜
    assert_eq!(
        states("2026-12-18T18:00:00+09:00", monday()),
        [WatchState::Ok, WatchState::Stopped]
    );
    // 年末年始 (12/29〜1/3) をはさんでも鳴らない
    assert_eq!(
        states("2026-12-28T18:00:00+09:00", at("2027-01-04T08:15:00+09:00"))[0],
        WatchState::Ok
    );
    // 木曜から止まっていれば、月曜に鳴る
    assert_eq!(
        states("2026-12-17T18:00:00+09:00", monday())[0],
        WatchState::Stopped
    );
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
        dispatched: vec![],
        grace_hours: DEFAULT_GITHUB_GRACE_HOURS,
        minutes_alert: 1_400,
        max_calls: 150,
        api: api.into(),
    }
}

fn wf(crons: &[&str], last: Option<(&str, &str)>) -> Workflow {
    Workflow {
        repo: "example-org/automation".into(),
        name: "架空".into(),
        file: "a.yml".into(),
        state: "active".into(),
        created_at: Some(at("2026-01-01T00:00:00Z")),
        schedule: Schedule {
            crons: crons.iter().map(|c| c.to_string()).collect(),
            commented: false,
        },
        last: last.map(|(t, c)| LastRun {
            at: at(t),
            conclusion: Some(c.into()),
            not_started: false,
        }),
        last_real: None,
        last_success: None,
        quota_since: None,
    }
}

fn judged(cfg: &WatchConfig, w: &Workflow, now: DateTime<FixedOffset>) -> (WatchState, String) {
    let g = cfg.github.as_ref().unwrap();
    let (state, _, _, note) = judge(cfg, g, w, now, &cal());
    (state, note)
}

fn with_github(g: GithubConfig) -> WatchConfig {
    WatchConfig {
        github: Some(g),
        ..Default::default()
    }
}

/// 動くはずの時刻を schedule から出し、12 時間たっても動いていないときだけ「止まっている」とする
#[test]
fn 平日だけ_週1の処理は_動くはずの時刻で見る() {
    let cfg = with_github(github_cfg("https://api.github.com"));
    let state = |cron: &str, last: &str, now: DateTime<FixedOffset>| {
        judged(&cfg, &wf(&[cron], Some((last, "success"))), now).0
    };
    // 平日 19 時: 金曜に動いていれば、月曜の朝は鳴らない。金曜に動いていなければ鳴る
    let weekday = "0 10 * * 1-5";
    assert_eq!(
        state(weekday, "2026-12-18T19:40:00+09:00", monday()),
        WatchState::Ok
    );
    assert_eq!(
        state(weekday, "2026-12-17T19:40:00+09:00", monday()),
        WatchState::Stopped
    );
    // 週 1 (水曜 9 時)
    let weekly = "0 0 * * 3";
    assert_eq!(
        state(weekly, "2026-12-16T09:05:00+09:00", monday()),
        WatchState::Ok
    );
    assert_eq!(
        state(weekly, "2026-12-09T09:05:00+09:00", monday()),
        WatchState::Stopped
    );
    // 毎日 7:00: 1 時間 15 分しか過ぎていない朝は待つ。19:15 なら鳴る
    let daily = "0 22 * * *";
    let last = "2026-12-20T07:03:00+09:00";
    assert_eq!(state(daily, last, monday()), WatchState::Ok);
    let later = monday() + chrono::Duration::hours(11);
    assert_eq!(state(daily, last, later), WatchState::Stopped);
    let note = judged(&cfg, &wf(&[daily], Some((last, "success"))), later).1;
    assert_eq!(note, "12/21 07:00 に動くはずでしたが、動いていません");
    // 一度も動いていない
    assert_eq!(
        judged(&cfg, &wf(&[daily], None), later).0,
        WatchState::Stopped
    );
    // cron を読めなければ「動いている」としない
    assert_eq!(state("bad cron x y z", last, monday()), WatchState::Unseen);
}

/// 本物で見た形: 夜 0:37 から 2 時間おきに 5 回で、GitHub が 4〜8 時間遅らせる。朝 8:15 にはその夜の分が 1 回も
/// 動いていないことがあるが、止まってはいない。前の日から止まっていれば、朝に鳴る
#[test]
fn 遅れて動く夜の処理を_止まっているとしない() {
    let cfg = with_github(github_cfg("https://api.github.com"));
    let nightly = ["37 15,17,19,21,23 * * *"];
    let morning = |last: &str| judged(&cfg, &wf(&nightly, Some((last, "success"))), now()).0;
    // 前の日の最後の回 (8:37) が 4〜8 時間遅れて動いたのが、最後の記録
    for last in ["2026-12-24T12:40:00+09:00", "2026-12-24T16:30:00+09:00"] {
        assert_eq!(morning(last), WatchState::Ok, "{last}");
    }
    // その夜の分が、遅れて動いている
    assert_eq!(morning("2026-12-25T05:10:00+09:00"), WatchState::Ok);
    assert_eq!(morning("2026-12-23T16:30:00+09:00"), WatchState::Stopped);
}

#[test]
fn 止めてあるものは鳴らさず_自動で止まったものは鳴らす() {
    let mut cfg = with_github(github_cfg("https://api.github.com"));
    let old = Some(("2026-08-24T07:00:00+09:00", "failure"));
    // schedule をコメントにした
    let mut w = wf(&[], old);
    w.schedule.commented = true;
    assert_eq!(judged(&cfg, &w, now()).0, WatchState::ExpectedOff);
    // GitHub の画面で止めた
    let mut w = wf(&["0 0 * * *"], old);
    w.state = "disabled_manually".into();
    assert_eq!(judged(&cfg, &w, now()).0, WatchState::ExpectedOff);
    // GitHub が 60 日で自動で止めた。だれも止めていないので鳴らす
    w.state = "disabled_inactivity".into();
    let (state, note) = judged(&cfg, &w, now());
    assert_eq!(state, WatchState::Stopped);
    assert!(note.contains("自動で止めました"));
    // コメントにして止めた後で GitHub が自動で止めたものは、人が止めたもの
    w.schedule = Schedule {
        crons: vec![],
        commented: true,
    };
    assert_eq!(judged(&cfg, &w, now()).0, WatchState::ExpectedOff);
    // 設定に書いた (日付と理由が出る)。ほかの名前には効かない
    let w = wf(&["0 0 * * *"], old);
    assert_eq!(judged(&cfg, &w, now()).0, WatchState::Stopped);
    cfg.off = WatchConfig::from_lookup(|k| {
        (k == ENV_EXPECTED_OFF)
            .then(|| "mac, example-org/automation:a.yml=2026-08-31 正本が別にある".into())
    })
    .off;
    let (state, note) = judged(&cfg, &w, now());
    assert_eq!(state, WatchState::ExpectedOff);
    assert_eq!(note, "止めてあります（2026-08-31 正本が別にある）");
    assert!(cfg
        .off(&["mac"])
        .unwrap()
        .contains("理由は書かれていません"));
    assert!(cfg.off(&["b.yml"]).is_none());
}

#[test]
fn 失敗と取り消しと_別の所から起動するもの() {
    let mut cfg = with_github(github_cfg("https://api.github.com"));
    let today = "2026-12-25T01:00:00+09:00";
    let nightly = ["37 15 * * *"];
    let mut w = wf(&nightly, Some((today, "failure")));
    w.last_success = Some(at("2026-12-22T01:00:00+09:00"));
    let (state, note) = judged(&cfg, &w, now());
    assert_eq!(state, WatchState::Failed);
    assert!(note.contains("最後に成功したのは 12/22 01:00"));
    // 取り消しは、その回に成功が無いときだけ失敗とする
    let mut w = wf(&nightly, Some((today, "cancelled")));
    w.last_success = Some(at("2026-12-25T00:50:00+09:00"));
    assert_eq!(judged(&cfg, &w, now()).0, WatchState::Ok);
    w.last_success = Some(at("2026-12-22T01:00:00+09:00"));
    assert_eq!(judged(&cfg, &w, now()).0, WatchState::Failed);
    // 別の所から平日に起動するもの
    cfg.github.as_mut().unwrap().dispatched = vec![Interval::parse("a.yml:20:平日", 26).unwrap()];
    let state = |last: &str| judged(&cfg, &wf(&[], Some((last, "success"))), monday()).0;
    assert_eq!(state("2026-12-18T16:02:00+09:00"), WatchState::Ok);
    assert_eq!(state("2026-12-17T16:02:00+09:00"), WatchState::Stopped);
}

#[test]
fn 設定が無い_まだ読めていないを分ける() {
    let c = cal();
    let state = |cfg: &WatchConfig| github_rows(cfg, None, now(), &c)[0].clone();
    assert_eq!(
        state(&WatchConfig::default()).state,
        WatchState::NotConfigured
    );
    let no_repos = WatchConfig::from_lookup(|k| (k == ENV_GITHUB_TOKEN).then(|| "t".into()));
    assert!(no_repos.github.is_none() && no_repos.github_no_repos);
    // 何が足りないかは普通の言葉で出し、設定の内部の名前は画面に出さない
    assert!(state(&no_repos).note.contains("リポジトリ"));
    for cfg in [&no_repos, &WatchConfig::default()] {
        assert!(!state(cfg).note.contains("FLOW_"));
    }
    let cfg = with_github(github_cfg("https://api.github.com"));
    assert_eq!(state(&cfg).state, WatchState::Unseen);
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
    // 記録が 4 か月後に変わっても、何日分にもしない
    assert_eq!(
        run_minutes(&run(
            "completed",
            "2026-08-01T00:00:00Z",
            "2026-12-01T00:00:00Z"
        )),
        MAX_RUN_MINUTES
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

type Paths = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

/// 偽の GitHub。本物で見た形: 12/22 の後に 1 回だけ本当に失敗し、12/23 から枠切れで落ち続ける (手順が空)
async fn fake_github(status: u16) -> (String, Paths) {
    fake_github_with(status, "failure").await
}

/// `last` は、最後の実行 (手順が空) の結果
async fn fake_github_with(status: u16, last: &'static str) -> (String, Paths) {
    use axum::http::{StatusCode, Uri};
    let seen: Paths = Default::default();
    let s1 = seen.clone();
    let app = Router::new().fallback(get(
        move |uri: Uri, Query(q): Query<HashMap<String, String>>, h: axum::http::HeaderMap| {
            let s1 = s1.clone();
            async move {
                assert_eq!(
                    h.get("authorization").and_then(|v| v.to_str().ok()),
                    Some("Bearer secret-token-value")
                );
                let path = uri.path().trim_start_matches("/repos/example-org/automation").to_string();
                s1.lock().unwrap().push(path.clone());
                // 実行 11 = 12/22 の成功、12 = 12/22 の本当の失敗、13〜 = 枠切れ
                let run = |id: i64| json!({
                    "id": id, "status": "completed",
                    "created_at": format!("2026-12-{:02}T{}:00:00+09:00", if id == 11 { 22 } else { id + 10 }, if id == 11 { "01" } else { "20" }),
                    "conclusion": match id { 11 => "success", 14 => last, _ => "failure" },
                    "run_started_at": "2026-12-02T00:00:00Z", "updated_at": "2026-12-02T00:01:01Z"
                });
                let runs = |ids: Vec<i64>| json!({"total_count": ids.len(), "workflow_runs": ids.into_iter().map(run).collect::<Vec<_>>()});
                let text = match path.as_str() {
                    "" => json!({"private": true}).to_string(),
                    "/actions/workflows" => json!({"workflows": [
                        {"id": 1, "name": "夜の更新", "path": ".github/workflows/night.yml", "state": "active", "created_at": "2026-01-01T00:00:00Z"},
                        {"id": 2, "name": "テスト", "path": ".github/workflows/ci.yml", "state": "active"},
                        {"id": 3, "name": "手で止めた", "path": ".github/workflows/off.yml", "state": "active"},
                        {"id": 4, "name": "画面で止めた", "path": ".github/workflows/man.yml", "state": "disabled_manually"}
                    ]}).to_string(),
                    "/contents/.github/workflows/night.yml" => "on:\n  schedule:\n    - cron: '0 11 * * *'\n".into(),
                    "/contents/.github/workflows/ci.yml" => "on: [push]\n".into(),
                    "/contents/.github/workflows/off.yml" => "on:\n  #schedule:\n  #  - cron: '0 1 * * *'\n  workflow_dispatch:\n".into(),
                    "/actions/workflows/1/runs" => {
                        assert_eq!(q.get("event").map(String::as_str), Some("schedule"));
                        if q.get("status").map(String::as_str) == Some("success") {
                            runs(vec![11])
                        } else if q.contains_key("created") {
                            assert_eq!(q["created"], ">2026-12-21T16:00:00Z");
                            runs(vec![14, 13, 12])
                        } else {
                            runs(vec![14])
                        }
                        .to_string()
                    }
                    p if p.starts_with("/actions/runs/") => {
                        let steps = if p.contains("/12/") { json!([{"name": "x"}]) } else { json!([]) };
                        json!({"total_count": 2, "jobs": [
                            {"conclusion": "failure", "steps": steps},
                            {"conclusion": "skipped", "steps": []}
                        ]}).to_string()
                    }
                    "/actions/runs" => {
                        assert_eq!(q.get("created").map(String::as_str), Some(">=2026-12-01"));
                        runs(vec![11, 12]).to_string()
                    }
                    p => panic!("想定外: {p}"),
                };
                (StatusCode::from_u16(status).unwrap(), text)
            }
        },
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, seen)
}

/// 枠切れは「無料の枠が切れて動いていない」とし、最後に本当に動いた日 (失敗でも仕事が始まった回) から数える
#[tokio::test]
async fn 偽の_github_で枠切れと止めてあるものを分ける() {
    let (url, seen) = fake_github(200).await;
    let cfg = with_github(github_cfg(&url));
    let snap = read_github(&reqwest::Client::new(), cfg.github.as_ref().unwrap(), now()).await;
    assert!(snap.errors.is_empty(), "{:?}", snap.errors);
    assert_eq!(snap.minutes, 4, "2 分 × 2 回");
    let rows = github_rows(&cfg, Some(&snap), now(), &cal());
    let find = |n: &str| rows.iter().find(|r| r.name.ends_with(n));
    let night = find("夜の更新").unwrap();
    assert_eq!(night.state, WatchState::QuotaOut, "{night:?}");
    assert_eq!(night.last_at.as_deref(), Some("2026-12-22T20:00:00+09:00"));
    assert_eq!(night.stopped_days, Some(2));
    assert!(night.note.starts_with("12/23 20:00 から"), "{}", night.note);
    assert_eq!(find("手で止めた").unwrap().state, WatchState::ExpectedOff);
    assert_eq!(find("画面で止めた").unwrap().state, WatchState::ExpectedOff);
    assert!(find("テスト").is_none(), "定期で動かないものは見張らない");
    // 止めてあるものの実行は読みに行かない
    assert!(!seen
        .lock()
        .unwrap()
        .iter()
        .any(|p| p.contains("workflows/3/runs")));
}

/// 始まる前に取り消された実行 (手順が空) は、枠切れとしない
#[tokio::test]
async fn 始まる前に取り消された実行は_枠切れとしない() {
    let (url, _) = fake_github_with(200, "cancelled").await;
    let cfg = with_github(github_cfg(&url));
    let snap = read_github(&reqwest::Client::new(), cfg.github.as_ref().unwrap(), now()).await;
    let night = snap
        .workflows
        .iter()
        .find(|w| w.name == "夜の更新")
        .unwrap();
    let last = night.last.as_ref().unwrap();
    assert_eq!(last.conclusion.as_deref(), Some("cancelled"));
    assert!(!last.not_started);
    // 動くはずの回に成功が無いので「最後の実行が失敗」
    assert_eq!(judged(&cfg, night, now()).0, WatchState::Failed);
}

/// 読めなかったときは状態の番号だけを残し、トークンの値は出さない。読む回数の上限も守る
#[tokio::test]
async fn 読めないときと上限のとき() {
    let (url, _) = fake_github(401).await;
    let snap = read_github(&reqwest::Client::new(), &github_cfg(&url), now()).await;
    assert_eq!(snap.errors.len(), 1);
    assert!(snap.nothing());
    assert_eq!(snap.errors[0].1, "GitHub が HTTP 401 を返しました");
    assert!(!format!("{snap:?}").contains("secret-token-value"));

    let (url, _) = fake_github(200).await;
    let mut cfg = github_cfg(&url);
    cfg.max_calls = 2;
    let snap = read_github(&reqwest::Client::new(), &cfg, now()).await;
    assert_eq!(snap.errors.len(), 1, "{:?}", snap.errors);
    assert!(snap.errors[0].1.contains("上限"), "{:?}", snap.errors);
}

/// 読み終えたものだけを使い、前の日・古い結果は今日のものとして出さない。画面を閉じても、読む処理は最後まで続く
#[tokio::test]
async fn github_の結果は読み終えた今日の分だけを使う() {
    reset_for_test();
    let (url, seen) = fake_github(200).await;
    let cfg = github_cfg(&url);
    // 要求を途中でやめる (1 回だけ進めて捨てる)
    let gone = tokio::time::timeout(
        Duration::from_millis(1),
        github_snap(&cfg, now(), FRESH_FOR_SCREEN),
    )
    .await;
    drop(gone);
    for _ in 0..200 {
        if usable(now(), FRESH_FOR_SCREEN).is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let calls = seen.lock().unwrap().len();
    let got = github_snap(&cfg, now(), FRESH_FOR_NOTICE).await;
    assert!(got.is_some(), "閉じた後も読み終えている");
    assert_eq!(seen.lock().unwrap().len(), calls, "読み直さない");
    // 0 時台に画面で読んだ結果は、朝の知らせには使わない。翌日にも使わない
    let midnight = at("2026-12-25T00:10:00+09:00");
    cache(|c| c.github.as_mut().unwrap().read_at = midnight);
    assert!(usable(now(), FRESH_FOR_SCREEN).is_some());
    assert!(usable(now(), FRESH_FOR_NOTICE).is_none());
    let next = now() + chrono::Duration::days(1);
    assert!(usable(next, FRESH_FOR_SCREEN).is_none());
    // 読み直せなければ「見られなかった」
    let (bad, _) = fake_github(500).await;
    let got = github_snap(&github_cfg(&bad), next, FRESH_FOR_NOTICE)
        .await
        .unwrap();
    assert!(got.nothing() && got.workflows.is_empty());
    reset_for_test();
}

#[test]
fn mac_の行はオーナーにだけ出す() {
    let cfg = WatchConfig::default();
    let seen = Seen::default();
    let owner = compose(&cfg, &seen, true, now(), &cal());
    assert!(owner.rows.iter().any(|r| r.source == "Mac の毎朝の回"));
    assert_eq!(owner.hidden_owner_only, 0);
    let admin = compose(&cfg, &seen, false, now(), &cal());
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
    let app: Router = Router::new()
        .route(
            "/api/flow/heartbeat",
            axum::routing::post(super::super::heartbeat::post).layer(
                axum::extract::DefaultBodyLimit::max(super::super::heartbeat::BODY_LIMIT),
            ),
        )
        .with_state(crate::handlers::admin::contract_tests::test_state(None));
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
