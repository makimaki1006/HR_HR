//! 本番への反映を 1 日 2 回 (12:30 と 19:00、日本時間) にまとめる (2027-01-01 オーナー決定)。
//!
//! 動いているアプリが、時刻になったら Render の「出す」URL (deploy hook) を 1 回呼ぶ。
//! Render は新しい版を別に起動し、動き出したらこのプロセスと入れ替える。
//! 手順・戻し方・ほかの案との比べは `docs/scheduled_deploy.md`。
//!
//! - 出すのは、main の本筋 (1 つ目の親) の中で、実行ファイル (Release `app-binaries`) ができている一番新しいコミット
//! - 出す物が無い・GitHub にブランチ `deploy-hold` がある (止めてある) ときは呼ばない
//! - 1 つの時刻に呼ぶのは 1 回。時刻を過ぎてから起動したプロセスは、その回を飛ばす (入れ替わった直後にもう一度出さない)
//! - うまくいかなければ管理者の口 (`GET /api/admin/background-tasks`)・見張りの表・朝の知らせに「止まっている」と出る
//!
//! 単一インスタンス前提。`SCHEDULED_DEPLOY_HOOK_URL` が無ければ何もしない。URL は秘密なので、ログにもエラーの文にも出さない。

use std::time::Duration;

use chrono::{DateTime, FixedOffset, NaiveTime, TimeZone, Utc};
use serde_json::Value;

/// Render の deploy hook の URL (秘密)
const ENV_HOOK: &str = "SCHEDULED_DEPLOY_HOOK_URL";
const HOOK_PREFIX: &str = "https://api.render.com/deploy/";
/// 出す時刻 (日本時間)。出さない時間帯 (平日 7:30〜9:30、毎日 0:10〜1:30) に、[`RETRY_FOR`] を足しても掛からないこと
const SLOTS: [(u32, u32); 2] = [(12, 30), (19, 0)];
/// 読めない・呼べないときに試し続ける長さと間隔
const RETRY_FOR: chrono::Duration = chrono::Duration::minutes(60);
const RETRY_EVERY: Duration = Duration::from_secs(180);
/// 呼んでから、これだけたってもこのプロセスが動いていれば、入れ替わらなかったとみなす
const SWAP_WITHIN: Duration = Duration::from_secs(45 * 60);
/// 実行ファイルは main に入って約 15 分でできる。これを過ぎても無ければ、作るのに失敗したとみなす
const BINARY_WITHIN: chrono::Duration = chrono::Duration::minutes(60);
/// このブランチがある間は出さない
const HOLD_BRANCH: &str = "deploy-hold";
const TIMEOUT: Duration = Duration::from_secs(20);
/// 読む commit の一覧のページ数 (1 ページ 100 件)
const PAGES: u32 = 5;
/// 管理者の口・見張りの表・朝の知らせに出る名前
const TASK: &str = "決まった時刻の反映";

fn jst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).expect("JST")
}

/// `now` より後の、次に出す時刻
fn next_slot(now: DateTime<FixedOffset>) -> DateTime<FixedOffset> {
    (0..=1)
        .flat_map(|d| {
            let day = now.date_naive() + chrono::Duration::days(d);
            SLOTS.map(|(h, m)| {
                let at = day.and_time(NaiveTime::from_hms_opt(h, m, 0).expect("時刻"));
                jst().from_local_datetime(&at).single().expect("JST")
            })
        })
        .find(|at| *at > now)
        .expect("翌日までに次の時刻がある")
}

#[derive(Debug, PartialEq)]
struct Commit {
    sha: String,
    at: DateTime<FixedOffset>,
}

/// main の先頭から `own` の手前まで、本筋 (1 つ目の親) だけを新しい順に並べる。
/// 一覧が足りず `own` に届かなければ None
fn newer_than(commits: &[Value], own: &str) -> Option<Vec<Commit>> {
    let sha = |c: &Value| c["sha"].as_str().unwrap_or_default().to_string();
    let mut out = Vec::new();
    let mut want = sha(commits.first()?);
    while want != own {
        let c = commits.iter().find(|c| sha(c) == want)?;
        out.push(Commit {
            at: DateTime::parse_from_rfc3339(c["commit"]["committer"]["date"].as_str()?).ok()?,
            sha: want,
        });
        want = c["parents"][0]["sha"].as_str()?.to_string();
    }
    Some(out)
}

#[derive(Debug, PartialEq)]
enum Outcome {
    /// 出す物が無い (動いている版が最新か、次の版の実行ファイルをまだ作っている途中)
    Nothing,
    /// `deploy-hold` があるので出さない
    Held,
    /// Render に頼んだ
    Started(String),
}

struct Deployer {
    http: reqwest::Client,
    github_api: String,
    github: String,
    hook: reqwest::Url,
    repo: String,
    own: String,
    token: Option<String>,
}

impl Deployer {
    /// 公開リポジトリなので鍵なしで読む。回数の上限などで断られたときだけ、読むだけの鍵があれば付けて読む
    async fn api(&self, path: &str) -> Result<Value, String> {
        let url = format!("{}/repos/{}/{path}", self.github_api, self.repo);
        let mut last = String::new();
        for token in [None, self.token.as_deref()] {
            if token.is_none() && !last.is_empty() {
                break;
            }
            let mut req = self
                .http
                .get(&url)
                .header("Accept", "application/vnd.github+json");
            if let Some(t) = token {
                req = req.bearer_auth(t);
            }
            match req.send().await {
                Ok(r) if r.status().is_success() => {
                    return r
                        .json()
                        .await
                        .map_err(|_| "GitHub の応答を読めません".to_string())
                }
                Ok(r) => last = format!("GitHub を読めません ({})", r.status().as_u16()),
                Err(_) => last = "GitHub につながりません".into(),
            }
        }
        Err(last)
    }

    async fn has_binary(&self, sha: &str) -> Result<bool, String> {
        let url = format!(
            "{}/{}/releases/download/app-binaries/SHA256SUMS-{sha}.txt",
            self.github, self.repo
        );
        match self.http.get(url).send().await {
            Ok(r) if r.status().is_success() => Ok(true),
            Ok(r) if r.status().as_u16() == 404 => Ok(false),
            Ok(r) => Err(format!(
                "実行ファイルの有無を読めません ({})",
                r.status().as_u16()
            )),
            Err(_) => Err("実行ファイルの有無を読めません".into()),
        }
    }

    async fn attempt(&self, now: DateTime<FixedOffset>) -> Result<Outcome, String> {
        let held = self
            .api(&format!("git/matching-refs/heads/{HOLD_BRANCH}"))
            .await?;
        let held = held.as_array().ok_or("GitHub の応答を読めません")?;
        if held
            .iter()
            .any(|r| r["ref"] == format!("refs/heads/{HOLD_BRANCH}"))
        {
            return Ok(Outcome::Held);
        }

        let mut commits = Vec::new();
        let mut newer = None;
        for page in 1..=PAGES {
            let list = self
                .api(&format!("commits?sha=main&per_page=100&page={page}"))
                .await?;
            let list = list.as_array().ok_or("GitHub の応答を読めません")?;
            commits.extend(list.iter().cloned());
            newer = newer_than(&commits, &self.own);
            if newer.is_some() || list.len() < 100 {
                break;
            }
        }
        let newer = newer.ok_or("動いている版が main の記録に見つかりません")?;

        for c in &newer {
            if self.has_binary(&c.sha).await? {
                return self.start(&c.sha).await;
            }
        }
        match newer.last() {
            Some(oldest) if now - oldest.at > BINARY_WITHIN => Err(
                "main の新しい版の実行ファイルがありません (GitHub Actions の Release binary を見てください)"
                    .into(),
            ),
            _ => Ok(Outcome::Nothing),
        }
    }

    async fn start(&self, sha: &str) -> Result<Outcome, String> {
        let mut url = self.hook.clone();
        url.query_pairs_mut().append_pair("ref", sha);
        match self.http.post(url).send().await {
            Ok(r) if r.status().is_success() => Ok(Outcome::Started(sha.into())),
            Ok(r) => Err(format!(
                "Render に断られました ({})。出すための URL を確かめてください",
                r.status().as_u16()
            )),
            // 届いたかもしれないので呼び直さない。届いていなければ、入れ替わらないことで分かる
            Err(e) if e.is_timeout() => Ok(Outcome::Started(sha.into())),
            // エラーの文には URL (秘密) が入るので出さない
            Err(_) => Err("Render につながりません".into()),
        }
    }

    /// 1 つの時刻の回。うまくいかなければ理由を返す
    async fn run_slot(&self, slot: DateTime<FixedOffset>) -> Result<(), String> {
        loop {
            let now = Utc::now().with_timezone(&jst());
            match self.attempt(now).await {
                Ok(Outcome::Nothing) => {
                    tracing::info!("決まった時刻の反映: 出す物がありません");
                    return Ok(());
                }
                Ok(Outcome::Held) => {
                    tracing::warn!("決まった時刻の反映: deploy-hold があるので出しません");
                    return Ok(());
                }
                Ok(Outcome::Started(sha)) => {
                    tracing::info!(commit = %sha, "決まった時刻の反映: Render に頼みました");
                    tokio::time::sleep(SWAP_WITHIN).await;
                    return Err(format!(
                        "{} を出すよう頼みましたが、45 分たっても入れ替わっていません。Render のデプロイの記録を見てください",
                        sha.chars().take(8).collect::<String>()
                    ));
                }
                Err(e) if now - slot < RETRY_FOR => {
                    tracing::warn!(error = %e, "決まった時刻の反映: 間を空けてやり直します");
                    tokio::time::sleep(RETRY_EVERY).await;
                }
                Err(e) => return Err(e),
            }
        }
    }
}

fn from_env() -> Option<Result<Deployer, String>> {
    let env = |k: &str| {
        std::env::var(k)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let hook = env(ENV_HOOK)?;
    Some((|| {
        let hook = reqwest::Url::parse(&hook)
            .ok()
            .filter(|u| u.as_str().starts_with(HOOK_PREFIX))
            .ok_or(format!(
                "{ENV_HOOK} が Render の deploy hook の形ではありません"
            ))?;
        let own = env("RENDER_GIT_COMMIT").ok_or("動いている版が分かりません")?;
        let repo = env("RENDER_GIT_REPO_SLUG")
            .filter(|r| crate::flow::watch::valid_repo(r))
            .ok_or("リポジトリが分かりません")?;
        let http = reqwest::Client::builder()
            .user_agent("hrhr-scheduled-deploy")
            .timeout(TIMEOUT)
            .build()
            .map_err(|_| "通信の準備ができません")?;
        Ok(Deployer {
            http,
            github_api: "https://api.github.com".into(),
            github: "https://github.com".into(),
            hook,
            repo,
            own,
            token: env("FLOW_GITHUB_READ_TOKEN"),
        })
    })())
}

fn report(result: &Result<(), String>) {
    let now = Utc::now();
    match result {
        Ok(()) => crate::bg_retry::report(TASK, 0, 1, None, Some(now)),
        Err(e) => {
            tracing::error!(error = %e, "決まった時刻の反映ができませんでした");
            crate::bg_retry::report(TASK, 1, 1, Some(now), None);
            crate::bg_retry::describe(TASK, format!("本番への反映ができませんでした。{e}"));
        }
    }
}

pub fn spawn_worker() {
    let Some(deployer) = from_env() else {
        return;
    };
    let deployer = match deployer {
        Ok(d) => d,
        Err(e) => return report(&Err(e)),
    };
    tokio::spawn(async move {
        loop {
            let slot = next_slot(Utc::now().with_timezone(&jst()));
            tracing::info!(next = %slot, "決まった時刻の反映: 待っています");
            // 時計のずれを拾うため、長くても 10 分ごとに見直す
            while let Ok(left) = (slot - Utc::now().with_timezone(&jst())).to_std() {
                tokio::time::sleep(left.min(Duration::from_secs(600))).await;
                if left.is_zero() {
                    break;
                }
            }
            report(&deployer.run_slot(slot).await);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::Query, http::StatusCode, routing::get, Json, Router};
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    fn at(s: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(s).unwrap()
    }

    #[test]
    fn 次の時刻は_12_時半と_19_時で_出さない時間帯に掛からない() {
        for (now, want) in [
            ("2027-01-04T07:00:00+09:00", "2027-01-04T12:30:00+09:00"),
            ("2027-01-04T12:30:00+09:00", "2027-01-04T19:00:00+09:00"),
            ("2027-01-04T19:00:01+09:00", "2027-01-05T12:30:00+09:00"),
        ] {
            assert_eq!(next_slot(at(now)), at(want));
        }
        for (h, m) in SLOTS {
            let (from, to) = (h * 60 + m, h * 60 + m + RETRY_FOR.num_minutes() as u32);
            assert!(from >= 9 * 60 + 30 && to < 24 * 60, "{h}:{m}");
        }
    }

    /// main: m3 (実行ファイルはまだ) → m2 (ある) → m1 (ある) → old
    fn history() -> Value {
        let c = |sha: &str, date: &str, parents: &[&str]| {
            json!({"sha": sha, "commit": {"committer": {"date": date}},
                "parents": parents.iter().map(|p| json!({"sha": p})).collect::<Vec<_>>()})
        };
        json!([
            c("m3", "2027-01-04T03:20:00Z", &["m2", "w"]),
            c("w", "2027-01-04T03:10:00Z", &["m2"]),
            c("m2", "2027-01-04T02:00:00Z", &["m1"]),
            c("m1", "2027-01-04T01:00:00Z", &["old"]),
            c("old", "2027-01-03T00:00:00Z", &["older"]),
        ])
    }

    async fn run(
        own: &str,
        binaries: &'static [&'static str],
        hold: bool,
        hook_status: u16,
    ) -> (Result<Outcome, String>, Vec<String>) {
        let called = Arc::new(Mutex::new(Vec::new()));
        let seen = called.clone();
        let app = Router::new()
            .route(
                "/repos/example-org/app/git/matching-refs/heads/deploy-hold",
                get(move || async move {
                    // 名前の頭が同じだけのブランチは止めの印にしない
                    Json(if hold {
                        json!([{"ref": "refs/heads/deploy-hold"}])
                    } else {
                        json!([{"ref": "refs/heads/deploy-hold-note"}])
                    })
                }),
            )
            .route(
                "/repos/example-org/app/commits",
                get(|| async { Json(history()) }),
            )
            .route(
                "/example-org/app/releases/download/app-binaries/{file}",
                get(
                    move |axum::extract::Path(f): axum::extract::Path<String>| async move {
                        let ok = binaries.iter().any(|b| f == format!("SHA256SUMS-{b}.txt"));
                        if ok {
                            StatusCode::OK
                        } else {
                            StatusCode::NOT_FOUND
                        }
                    },
                ),
            )
            .route(
                "/deploy/srv-x",
                axum::routing::post(move |Query(q): Query<HashMap<String, String>>| {
                    let seen = seen.clone();
                    async move {
                        assert_eq!(q["key"], "secret");
                        seen.lock().unwrap().push(q["ref"].clone());
                        StatusCode::from_u16(hook_status).unwrap()
                    }
                }),
            );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        let d = Deployer {
            http: reqwest::Client::new(),
            github_api: base.clone(),
            github: base.clone(),
            hook: reqwest::Url::parse(&format!("{base}/deploy/srv-x?key=secret")).unwrap(),
            repo: "example-org/app".into(),
            own: own.into(),
            token: None,
        };
        let out = d.attempt(at("2027-01-04T12:30:00+09:00")).await;
        let refs = called.lock().unwrap().clone();
        (out, refs)
    }

    #[tokio::test]
    async fn 実行ファイルのある一番新しい版だけを_1_回頼む() {
        let (out, refs) = run("old", &["m1", "m2"], false, 200).await;
        assert_eq!(out, Ok(Outcome::Started("m2".into())));
        assert_eq!(refs, ["m2"]);
    }

    #[tokio::test]
    async fn 出す物が無い_止めてある_作れていない_ときは頼まない() {
        // 動いている版が最新
        assert_eq!(
            run("m3", &["m3"], false, 200).await,
            (Ok(Outcome::Nothing), vec![])
        );
        // 次の版は 10 分前に入ったばかりで、作っている途中
        assert_eq!(
            run("m2", &["m2"], false, 200).await,
            (Ok(Outcome::Nothing), vec![])
        );
        // 止めてある
        assert_eq!(
            run("old", &["m2"], true, 200).await,
            (Ok(Outcome::Held), vec![])
        );
        // 2 時間前の版の実行ファイルも無い
        let (out, refs) = run("old", &[], false, 200).await;
        assert!(out.unwrap_err().contains("Release binary") && refs.is_empty());
        // main の記録に無い版が動いている
        let (out, refs) = run("gone", &["m2"], false, 200).await;
        assert!(out.unwrap_err().contains("見つかりません") && refs.is_empty());
    }

    #[tokio::test]
    async fn 断られたら_url_を出さずに理由を返す() {
        let (out, _) = run("old", &["m2"], false, 404).await;
        let e = out.unwrap_err();
        assert!(e.contains("404") && !e.contains("secret"), "{e}");
    }
}
