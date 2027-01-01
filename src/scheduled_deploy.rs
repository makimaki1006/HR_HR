//! 本番への反映を 1 日 2 回 (12:30 と 19:00、日本時間) にまとめる (2027-01-01 オーナー決定)。
//!
//! 動いているアプリが、時刻になったら Render の「出す」URL (deploy hook) を 1 回呼ぶ。
//! Render は新しい版を別に起動し、動き出したらこのプロセスと入れ替える。
//! 手順・戻し方・ほかの案との比べは `docs/scheduled_deploy.md`。
//!
//! - 出すのは、main の本筋 (1 つ目の親) の一番新しいコミット。CI が通り、実行ファイル (Release `app-binaries`) もある
//!   ときだけ。CI が途中なら次の回まで待つ。落ちていれば、古い版に戻って選ばず、止めて知らせる
//! - 本番で動いた版を `flow_settings` に覚え、前の版に戻してある (Rollback) ときは、戻した後に main に入った版が
//!   出せるようになるまで頼まない
//! - 出す物が無い・GitHub にブランチ `deploy-hold` がある (止めてある) ときは呼ばない
//! - 1 つの時刻に呼ぶのは 1 回。時刻を過ぎてから起動したプロセスは、その回を飛ばす (入れ替わった直後にもう一度出さない)
//! - うまくいかなければ管理者の口 (`GET /api/admin/background-tasks`)・見張りの表・朝の知らせに「止まっている」と出る
//!
//! 単一インスタンス前提。`SCHEDULED_DEPLOY_HOOK_URL` が無ければ何もしない。URL は秘密なので、ログにもエラーの文にも出さない。

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chrono::{DateTime, FixedOffset, NaiveTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::audit::AuditDb;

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
/// 本番で動いた版の記録 (監査 Turso の `flow_settings` の 1 行) と、覚えておく数
const BOOTS_KEY: &str = "deploy_boots";
const BOOTS_KEEP: usize = 30;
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

/// main に入ったときの CI (`ci.yml`) の結果
#[derive(Debug, PartialEq)]
enum Ci {
    Passed,
    /// 途中 (まだ始まっていないものも)
    Running,
    /// 動かす物が無かった (`[skip ci]` など)
    NotRun,
    Failed,
    Cancelled,
}

/// `runs` は 1 つのコミットの実行の一覧 (新しい順)。一部の仕事だけが飛ばされた実行は、GitHub が success にする
fn ci_of(runs: &[Value]) -> Ci {
    let Some(run) = runs.first() else {
        return Ci::NotRun;
    };
    if run["status"] != "completed" {
        return Ci::Running;
    }
    match run["conclusion"].as_str() {
        Some("success") => Ci::Passed,
        Some("skipped" | "neutral") => Ci::NotRun,
        Some("cancelled") => Ci::Cancelled,
        _ => Ci::Failed,
    }
}

/// 本番で動き始めた版と時刻。古い順に並べる
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Boot {
    sha: String,
    at: DateTime<Utc>,
}

/// 保存してある JSON そのものと、読んだ中身
fn load_boots(audit: &AuditDb) -> Result<(String, Vec<Boot>), String> {
    let rows = audit
        .turso()
        .query(
            "SELECT value FROM flow_settings WHERE key = ?1",
            &[&BOOTS_KEY],
        )
        .map_err(|_| "本番で動いた版の記録を読めません")?;
    let Some(row) = rows.first() else {
        return Ok((String::new(), vec![]));
    };
    let raw = row["value"].as_str().unwrap_or_default().to_string();
    let boots =
        serde_json::from_str(&raw).map_err(|_| "本番で動いた版の記録が壊れています".to_string())?;
    Ok((raw, boots))
}

/// この版が動き始めたことを残す。最後の記録が同じ版なら書かない (同じ版の再起動で時刻を進めない)
fn save_boot(audit: &AuditDb, own: &str, at: DateTime<Utc>) -> Result<(), String> {
    let (old, mut boots) = load_boots(audit)?;
    if boots.last().is_some_and(|b| b.sha == own) {
        return Ok(());
    }
    boots.push(Boot {
        sha: own.into(),
        at,
    });
    boots.drain(..boots.len().saturating_sub(BOOTS_KEEP));
    let value = serde_json::to_string(&boots).map_err(|e| e.to_string())?;
    let now = Utc::now().to_rfc3339();
    // 読んだ後に別のプロセスが書いていたら書かない (次にやり直す)
    let rows = audit
        .turso()
        .query(
            "INSERT INTO flow_settings (key, value, updated_by, updated_at)
             SELECT ?1, ?2, 'scheduled_deploy', ?3
             WHERE IFNULL((SELECT value FROM flow_settings WHERE key = ?1), '') = ?4
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_by = excluded.updated_by, updated_at = excluded.updated_at
             RETURNING key",
            &[&BOOTS_KEY, &value, &now, &old],
        )
        .map_err(|_| "本番で動いた版の記録を書けません")?;
    if rows.is_empty() {
        return Err("本番で動いた版の記録を書けません".into());
    }
    Ok(())
}

/// 前の版に戻してある (動いている版より新しい版が、もう本番で動いた) なら、`target` を出さない理由を返す。
/// 戻した後に main に入った版なら、直しとみなして出す
fn rolled_back(boots: &[Boot], own: &str, newer: &[Commit], target: &Commit) -> Option<String> {
    let ran = |sha: &str| boots.iter().any(|b| b.sha == sha);
    let bad = newer.iter().find(|c| ran(&c.sha))?;
    let back_at = boots.iter().rev().find(|b| b.sha == own).map(|b| b.at);
    if !ran(&target.sha) && back_at.is_some_and(|t| target.at > t) {
        return None;
    }
    Some(format!(
        "一度動いた新しい版 ({}) から前の版に戻っているので、止めています。直しを main に入れて CI が通れば次の時刻に出ます。手で出しても再開します",
        short(&bad.sha)
    ))
}

fn short(sha: &str) -> String {
    sha.chars().take(8).collect()
}

#[derive(Debug, PartialEq)]
enum Outcome {
    /// 出す物が無い
    Nothing,
    /// 一番新しい版の CI か実行ファイルが途中。次の回まで待つ
    Waiting,
    /// 人の直しが要る。やり直さず、理由を知らせる
    Stopped(String),
    /// `deploy-hold` があるので出さない
    Held,
    /// Render に頼んだ
    Started(String),
}

struct Deployer {
    http: reqwest::Client,
    /// Render を呼ぶ側だけに使う。転送先に URL (秘密) を渡さないため、転送をたどらない
    hook_http: reqwest::Client,
    github_api: String,
    github: String,
    hook: reqwest::Url,
    repo: String,
    own: String,
    token: Option<String>,
    audit: Option<AuditDb>,
    started: DateTime<Utc>,
    /// この版が動いたことを残し終えたか。1 つのプロセスで残すのは 1 回だけ
    /// (入れ替えの最中に、古い方が新しい版の後ろへ書き足さないように)
    recorded: AtomicBool,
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

    async fn ci(&self, c: &Commit, now: DateTime<FixedOffset>) -> Result<Ci, String> {
        let runs = self
            .api(&format!(
                "actions/workflows/ci.yml/runs?head_sha={}&branch=main&event=push&per_page=10",
                c.sha
            ))
            .await?;
        let runs = runs["workflow_runs"]
            .as_array()
            .ok_or("GitHub の応答を読めません")?;
        // 入ったばかりで実行がまだ無いものは、これから始まるとみなす
        if runs.is_empty() && now - c.at < BINARY_WITHIN {
            return Ok(Ci::Running);
        }
        Ok(ci_of(runs))
    }

    /// この版が動いたことを残してから、記録を読む。できなければ頼まない
    async fn boots(&self) -> Result<Vec<Boot>, String> {
        let audit = self
            .audit
            .clone()
            .ok_or("本番で動いた版の記録を読めません (監査 DB につながっていません)")?;
        let (own, started) = (self.own.clone(), self.started);
        let recorded = self.recorded.load(Ordering::Relaxed);
        let boots = tokio::task::spawn_blocking(move || {
            if !recorded {
                save_boot(&audit, &own, started)?;
            }
            load_boots(&audit).map(|(_, b)| b)
        })
        .await
        .map_err(|_| "本番で動いた版の記録を読めません".to_string())??;
        self.recorded.store(true, Ordering::Relaxed);
        Ok(boots)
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
            match self.ci(c, now).await? {
                Ci::Passed => {}
                Ci::Running => return Ok(Outcome::Waiting),
                // CI の要らない変更。1 つ前の版を見る
                Ci::NotRun => continue,
                ci => {
                    let what = if ci == Ci::Cancelled {
                        "取り消されています"
                    } else {
                        "落ちています"
                    };
                    return Ok(Outcome::Stopped(format!(
                        "main の新しい版 ({}) の CI が{what}。GitHub Actions の CI をやり直すか、直しを main に入れてください",
                        short(&c.sha)
                    )));
                }
            }
            if let Some(why) = rolled_back(&self.boots().await?, &self.own, &newer, c) {
                return Ok(Outcome::Stopped(why));
            }
            if self.has_binary(&c.sha).await? {
                return self.start(&c.sha).await;
            }
            if now - c.at < BINARY_WITHIN {
                return Ok(Outcome::Waiting);
            }
            return Err(format!(
                "main の新しい版 ({}) の実行ファイルがありません (GitHub Actions の Release binary を見てください)",
                short(&c.sha)
            ));
        }
        Ok(Outcome::Nothing)
    }

    async fn start(&self, sha: &str) -> Result<Outcome, String> {
        let mut url = self.hook.clone();
        url.query_pairs_mut().append_pair("ref", sha);
        match self.hook_http.post(url).send().await {
            Ok(r) if r.status().is_success() => Ok(Outcome::Started(sha.into())),
            Ok(r) => Err(format!(
                "Render に断られました ({})。出すための URL を確かめてください",
                r.status().as_u16()
            )),
            // 届いたかもしれないので呼び直さない。届いていなければ、入れ替わらないことで分かる
            Err(e) if e.is_timeout() && !e.is_connect() => Ok(Outcome::Started(sha.into())),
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
                Ok(Outcome::Waiting) => {
                    tracing::info!("決まった時刻の反映: 新しい版の CI か実行ファイルが途中なので、次の回まで待ちます");
                    return Ok(());
                }
                Ok(Outcome::Stopped(why)) => return Err(why),
                Ok(Outcome::Held) => {
                    tracing::warn!("決まった時刻の反映: deploy-hold があるので出しません");
                    return Ok(());
                }
                Ok(Outcome::Started(sha)) => {
                    tracing::info!(commit = %sha, "決まった時刻の反映: Render に頼みました");
                    tokio::time::sleep(SWAP_WITHIN).await;
                    return Err(format!(
                        "{} を出すよう頼みましたが、45 分たっても入れ替わっていません。Render のデプロイの記録を見てください",
                        short(&sha)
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

fn from_env(audit: Option<AuditDb>) -> Option<Result<Deployer, String>> {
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
        let own = crate::app_commit::get()
            .ok_or("動いている版が分からないので、自動では出しません")?
            .to_string();
        let repo = env("RENDER_GIT_REPO_SLUG")
            .filter(|r| crate::flow::watch::valid_repo(r))
            .ok_or("リポジトリが分かりません")?;
        let client = |redirect| {
            reqwest::Client::builder()
                .user_agent("hrhr-scheduled-deploy")
                .timeout(TIMEOUT)
                .redirect(redirect)
                .build()
                .map_err(|_| "通信の準備ができません")
        };
        Ok(Deployer {
            http: client(reqwest::redirect::Policy::default())?,
            hook_http: client(reqwest::redirect::Policy::none())?,
            github_api: "https://api.github.com".into(),
            github: "https://github.com".into(),
            hook,
            repo,
            own,
            token: env("FLOW_GITHUB_READ_TOKEN"),
            audit,
            started: Utc::now(),
            recorded: AtomicBool::new(false),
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

pub fn spawn_worker(audit: Option<AuditDb>) {
    let Some(deployer) = from_env(audit) else {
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
                // 起動してすぐに残す。書けなければ 10 分ごとと、時刻の回でやり直す
                if !deployer.recorded.load(Ordering::Relaxed) {
                    if let Err(e) = deployer.boots().await {
                        tracing::warn!(error = %e, "決まった時刻の反映: 動いた版を残せません");
                    }
                }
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

    /// main: m3 (10 分前) → m2 → m1 → old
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

    /// 1 回分の条件。`ci` は (コミット, status, conclusion)。無いコミットは CI の実行が無い
    #[derive(Clone, Copy)]
    struct Case {
        own: &'static str,
        ci: &'static [(&'static str, &'static str, &'static str)],
        binaries: &'static [&'static str],
        boots: &'static [(&'static str, &'static str)],
        hold: bool,
        hook_status: u16,
    }

    const OK: &str = "success";
    const CASE: Case = Case {
        own: "old",
        ci: &[
            ("m3", "completed", OK),
            ("m2", "completed", OK),
            ("m1", "completed", OK),
        ],
        binaries: &["m1", "m2", "m3"],
        boots: &[],
        hold: false,
        hook_status: 200,
    };

    async fn run(case: Case) -> (Result<Outcome, String>, Vec<String>) {
        let (audit, conn) = crate::audit::fake_turso::start_sqlite_audit().await;
        if !case.boots.is_empty() {
            let boots: Vec<_> = case
                .boots
                .iter()
                .map(|(sha, t)| json!({"sha": sha, "at": t}))
                .collect();
            conn.lock()
                .unwrap()
                .execute(
                    "INSERT INTO flow_settings VALUES (?1, ?2, 'x', 'x')",
                    [BOOTS_KEY, &json!(boots).to_string()],
                )
                .unwrap();
        }
        run_with(case, Some(audit)).await
    }

    async fn run_with(
        case: Case,
        audit: Option<AuditDb>,
    ) -> (Result<Outcome, String>, Vec<String>) {
        let called = Arc::new(Mutex::new(Vec::new()));
        let seen = called.clone();
        let app = Router::new()
            .route(
                "/repos/example-org/app/git/matching-refs/heads/deploy-hold",
                get(move || async move {
                    // 名前の頭が同じだけのブランチは止めの印にしない
                    Json(if case.hold {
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
                "/repos/example-org/app/actions/workflows/ci.yml/runs",
                get(move |Query(q): Query<HashMap<String, String>>| async move {
                    assert_eq!(
                        (q["branch"].as_str(), q["event"].as_str()),
                        ("main", "push")
                    );
                    let runs: Vec<_> = case
                        .ci
                        .iter()
                        .filter(|r| r.0 == q["head_sha"])
                        .map(|r| json!({"status": r.1, "conclusion": r.2}))
                        .collect();
                    Json(json!({"workflow_runs": runs}))
                }),
            )
            .route(
                "/example-org/app/releases/download/app-binaries/{file}",
                get(
                    move |axum::extract::Path(f): axum::extract::Path<String>| async move {
                        let ok = case
                            .binaries
                            .iter()
                            .any(|b| f == format!("SHA256SUMS-{b}.txt"));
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
                        StatusCode::from_u16(case.hook_status).unwrap()
                    }
                }),
            );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        let d = Deployer {
            http: reqwest::Client::new(),
            hook_http: reqwest::Client::new(),
            github_api: base.clone(),
            github: base.clone(),
            hook: reqwest::Url::parse(&format!("{base}/deploy/srv-x?key=secret")).unwrap(),
            repo: "example-org/app".into(),
            own: case.own.into(),
            token: None,
            audit,
            started: at("2027-01-04T02:30:00Z").to_utc(),
            recorded: AtomicBool::new(false),
        };
        let out = d.attempt(at("2027-01-04T12:30:00+09:00")).await;
        let refs = called.lock().unwrap().clone();
        (out, refs)
    }

    async fn started(case: Case) -> String {
        match run(case).await {
            (Ok(Outcome::Started(sha)), refs) => {
                assert_eq!(refs, [sha.clone()], "頼むのは 1 回");
                sha
            }
            other => panic!("{other:?}"),
        }
    }

    async fn stopped(case: Case) -> String {
        match run(case).await {
            (Ok(Outcome::Stopped(why)), refs) if refs.is_empty() => why,
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn ci_が通り実行ファイルのある一番新しい版を_1_回頼む() {
        assert_eq!(started(CASE).await, "m3");
        // 後から入った変更で取り消された・落ちた古い版は、新しい版が通っていれば関係ない
        let ci = &[
            ("m3", "completed", OK),
            ("m2", "completed", "cancelled"),
            ("m1", "completed", "failure"),
        ];
        assert_eq!(started(Case { ci, ..CASE }).await, "m3");
    }

    #[tokio::test]
    async fn ci_が途中なら次の回まで待ち_落ちていれば理由を出して止める() {
        // 実行ファイルはあり、1 つ前の版は通っていても、古い版に戻って選ばない
        for status in ["in_progress", "queued"] {
            let ci: &[_] = Box::leak(Box::new([("m3", status, ""), ("m2", "completed", OK)]));
            assert_eq!(
                run(Case { ci, ..CASE }).await,
                (Ok(Outcome::Waiting), vec![])
            );
        }
        for (end, word) in [
            ("failure", "落ちて"),
            ("timed_out", "落ちて"),
            ("cancelled", "取り消されて"),
        ] {
            let ci: &[_] = Box::leak(Box::new([
                ("m3", "completed", end),
                ("m2", "completed", OK),
            ]));
            let why = stopped(Case { ci, ..CASE }).await;
            assert!(why.contains("m3") && why.contains(word), "{why}");
        }
        // やり直して通れば、一番新しい実行の結果を使う
        let ci = &[("m3", "completed", OK), ("m3", "completed", "failure")];
        assert_eq!(started(Case { ci, ..CASE }).await, "m3");
    }

    #[tokio::test]
    async fn ci_の動かない文書だけの変更で止まったままにならない() {
        // 全部の仕事が飛ばされた版は、1 つ前の版で決める
        let ci = &[("m3", "completed", "skipped"), ("m2", "completed", OK)];
        assert_eq!(started(Case { ci, ..CASE }).await, "m2");
        // 実行が無い版も同じ (m2 は 90 分前)。その前が落ちていれば止める
        let case = |ci| Case { ci, ..CASE };
        assert_eq!(
            started(case(&[
                ("m3", "completed", "neutral"),
                ("m1", "completed", OK)
            ]))
            .await,
            "m1"
        );
        let why = stopped(case(&[
            ("m3", "completed", "skipped"),
            ("m2", "completed", "failure"),
        ]))
        .await;
        assert!(why.contains("m2"), "{why}");
        // 入ったばかりで実行がまだ無い版は、始まるのを待つ
        assert_eq!(
            run(case(&[("m2", "completed", OK)])).await,
            (Ok(Outcome::Waiting), vec![])
        );
    }

    #[tokio::test]
    async fn 前の版に戻したら止め_直しか手で出すと再開する() {
        // m2 を出した後、02:30 に old へ戻した (戻した記録は、この回の中で残る)
        let boots = &[
            ("old", "2027-01-03T10:00:00Z"),
            ("m2", "2027-01-04T02:10:00Z"),
        ];
        let case = Case { boots, ..CASE };
        // 戻した後に main に入った m3 は直しとみなして出す
        assert_eq!(started(case).await, "m3");
        // 一番新しいのが、戻した版そのもの (m3 は CI の要らない変更)
        let ci = &[
            ("m3", "completed", "skipped"),
            ("m2", "completed", OK),
            ("m1", "completed", OK),
        ];
        let why = stopped(Case { ci, ..case }).await;
        assert!(why.contains("m2") && why.contains("直し"), "{why}");
        // 戻したのが m3 の後なら、m3 は直しではない (悪い版と戻した時刻の間に入ったもの)
        let why = stopped(Case {
            boots: &[
                ("m2", "2027-01-04T02:10:00Z"),
                ("old", "2027-01-04T03:25:00Z"),
            ],
            ..CASE
        })
        .await;
        assert!(why.contains("m2"), "{why}");
        // 直し (m2) を手で出してあれば、次の版から出る
        assert_eq!(
            started(Case {
                own: "m2",
                boots: &[
                    ("m1", "2027-01-04T01:10:00Z"),
                    ("old", "2027-01-04T01:30:00Z")
                ],
                ..CASE
            })
            .await,
            "m3"
        );
    }

    #[tokio::test]
    async fn 動いた版は変わったときだけ残し_読めなければ頼まない() {
        let (audit, conn) = crate::audit::fake_turso::start_sqlite_audit().await;
        let db = audit.clone();
        let t = |m| at("2027-01-04T00:00:00Z").to_utc() + chrono::Duration::minutes(m);
        tokio::task::spawn_blocking(move || {
            // 同じ版の再起動では時刻を進めない
            for (sha, m) in [("a", 0), ("b", 1), ("b", 2), ("a", 3)] {
                save_boot(&db, sha, t(m)).unwrap();
            }
            let got = load_boots(&db).unwrap().1;
            let got: Vec<_> = got.iter().map(|b| (b.sha.as_str(), b.at)).collect();
            assert_eq!(got, [("a", t(0)), ("b", t(1)), ("a", t(3))]);
            for i in 0..40 {
                save_boot(&db, &format!("v{i}"), t(10 + i)).unwrap();
            }
            let got = load_boots(&db).unwrap().1;
            assert_eq!((got.len(), got[29].sha.as_str()), (BOOTS_KEEP, "v39"));
        })
        .await
        .unwrap();
        conn.lock()
            .unwrap()
            .execute("UPDATE flow_settings SET value = 'x'", [])
            .unwrap();
        for audit in [Some(audit), None] {
            let (out, refs) = run_with(CASE, audit).await;
            assert!(out.unwrap_err().contains("記録") && refs.is_empty());
        }
    }

    #[tokio::test]
    async fn 出す物が無い_止めてある_作れていない_ときは頼まない() {
        // 動いている版が最新
        assert_eq!(
            run(Case { own: "m3", ..CASE }).await,
            (Ok(Outcome::Nothing), vec![])
        );
        // 10 分前に入った版の実行ファイルがまだ無い
        let binaries = &["m1", "m2"];
        assert_eq!(
            run(Case { binaries, ..CASE }).await,
            (Ok(Outcome::Waiting), vec![])
        );
        // 止めてある
        assert_eq!(
            run(Case { hold: true, ..CASE }).await,
            (Ok(Outcome::Held), vec![])
        );
        // 90 分前の版の実行ファイルが無い
        let (out, refs) = run(Case {
            ci: &[("m3", "completed", "skipped"), ("m2", "completed", OK)],
            binaries: &["m1"],
            ..CASE
        })
        .await;
        assert!(out.unwrap_err().contains("Release binary") && refs.is_empty());
        // main の記録に無い版が動いている
        let (out, refs) = run(Case {
            own: "gone",
            ..CASE
        })
        .await;
        assert!(out.unwrap_err().contains("見つかりません") && refs.is_empty());
    }

    #[tokio::test]
    async fn 断られたら_url_を出さずに理由を返す() {
        let (out, _) = run(Case {
            hook_status: 404,
            ..CASE
        })
        .await;
        let e = out.unwrap_err();
        assert!(e.contains("404") && !e.contains("secret"), "{e}");
    }
}
