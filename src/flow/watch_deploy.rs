//! 「本番に出ていない」の見張り (2-14)。**読むだけ**。
//!
//! 動いている版 (`app_commit`) が、main に次の版が入ってから 24 時間 (設定) たっても古いままなら知らせる。
//! 2026-12-30 に、ビルドの時間切れで新しい版が出なくなったのに、だれにも知らせが来なかったため。
//!
//! - 公開リポジトリの commit の一覧だけを読む (鍵が無くても読める。回数の上限があるので、成功も失敗も 1 時間覚える)
//! - 読めなければ何も言わない (止まっているとも、動いているとも出さない)
//! - リポジトリとブランチは、Render が入れる `RENDER_GIT_REPO_SLUG`・`RENDER_GIT_BRANCH` から取る

use std::time::Duration;

use chrono::{DateTime, FixedOffset};
use serde_json::Value;

use super::watch::{days_since, md, num, time_of, valid_repo, WatchRow, WatchState};

/// 見張りの表の「土台」の名前 (朝の知らせは、この名前で 1 回だけの扱いにする)
pub const SOURCE: &str = "本番の版";
/// main に次の版が入ってから、これだけ古いままなら知らせる (時間)
pub const ENV_DEPLOY_HOURS: &str = "FLOW_WATCH_DEPLOY_HOURS";
/// まとめて 1 日 1〜2 回だけ本番に出す運用でも鳴らない長さ
const DEFAULT_DEPLOY_HOURS: u32 = 24;
/// 読み直すまでの時間
const EVERY: chrono::Duration = chrono::Duration::hours(1);
const TIMEOUT: Duration = Duration::from_secs(10);
/// 読む commit の一覧のページ数 (1 ページ 100 件)
const PAGES: u32 = 5;

type Seen = (DateTime<FixedOffset>, Option<DateTime<FixedOffset>>);

/// 最後に読んだ時刻と、次の版が main に入った時刻 (新しければ・読めなければ None)
static CACHE: tokio::sync::Mutex<Option<Seen>> = tokio::sync::Mutex::const_new(None);

/// `own` の次の版が main に入った時刻。`commits` は新しい順の一覧で、main の本筋 (1 つ目の親) だけをたどる。
/// 一覧の中に `own` が無ければ、たどれた一番古い版の時刻と false を返す
fn behind_since(commits: &[Value], own: &str) -> Option<(DateTime<FixedOffset>, bool)> {
    let sha = |c: &Value| c["sha"].as_str().unwrap_or_default().to_string();
    let mut at = commits.first()?;
    if sha(at) == own {
        return None;
    }
    loop {
        let parent = at["parents"][0]["sha"].as_str().unwrap_or_default();
        let next = commits.iter().find(|c| sha(c) == parent);
        match next {
            Some(p) if parent != own => at = p,
            _ => return time_of(&at["commit"]["committer"], "date").map(|t| (t, parent == own)),
        }
    }
}

async fn read(
    http: &reqwest::Client,
    api: &str,
    repo: &str,
    branch: &str,
    own: &str,
) -> Option<DateTime<FixedOffset>> {
    let mut commits: Vec<Value> = Vec::new();
    for page in 1..=PAGES {
        let res = http
            .get(format!(
                "{api}/repos/{repo}/commits?sha={branch}&per_page=100&page={page}"
            ))
            .header("Accept", "application/vnd.github+json")
            .header("User-Agent", "hrhr-flow-watch")
            .timeout(TIMEOUT)
            .send()
            .await
            .ok()?;
        if !res.status().is_success() {
            return None;
        }
        let list: Vec<Value> = res.json().await.ok()?;
        let end = list.len() < 100;
        commits.extend(list);
        let (since, found) = behind_since(&commits, own)?;
        if found || end || page == PAGES {
            return Some(since);
        }
    }
    None
}

/// 見張りの 1 行。まだ待つ時間の中・版が新しい・読めない・本番でないときは None。
/// 本番なのに動いている版が分からなければ、見られないと出す
pub async fn check(now: DateTime<FixedOffset>) -> Option<WatchRow> {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
    let repo = env("RENDER_GIT_REPO_SLUG").filter(|r| valid_repo(r))?;
    let Some(own) = crate::app_commit::get() else {
        return Some(unknown());
    };
    let branch = env("RENDER_GIT_BRANCH")
        .filter(|b| {
            b.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c))
        })
        .unwrap_or_else(|| "main".into());
    let since = {
        let mut seen = CACHE.lock().await;
        match *seen {
            Some((at, since)) if now - at < EVERY => since,
            _ => {
                let since = read(
                    &reqwest::Client::new(),
                    "https://api.github.com",
                    &repo,
                    &branch,
                    own,
                )
                .await;
                *seen = Some((now, since));
                since
            }
        }
    }?;
    let hours = num(env(ENV_DEPLOY_HOURS), DEFAULT_DEPLOY_HOURS, 1..=24 * 14);
    row(own, since, hours, now)
}

fn unknown() -> WatchRow {
    WatchRow {
        source: SOURCE.into(),
        name: "番号が分からない".into(),
        state: WatchState::Unseen,
        last_at: None,
        stopped_days: None,
        note: "動いている版の番号が画像に入っていません。新しい版が出ているかを見張れず、決まった時刻の反映も止まります".into(),
    }
}

fn row(
    own: &str,
    since: DateTime<FixedOffset>,
    hours: u32,
    now: DateTime<FixedOffset>,
) -> Option<WatchRow> {
    (now - since >= chrono::Duration::hours(i64::from(hours))).then(|| WatchRow {
        source: SOURCE.into(),
        name: own.chars().take(8).collect(),
        state: WatchState::Stopped,
        last_at: None,
        stopped_days: Some(days_since(since, now)),
        note: format!(
            "{} より後に main に入った版が、本番に出ていません。Render のデプロイの記録と、反映を止めるブランチ (deploy-hold) が残っていないかを見てください",
            md(since)
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::Query, http::StatusCode, routing::get, Json, Router};
    use serde_json::json;
    use std::collections::HashMap;

    fn at(s: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(s).unwrap()
    }

    fn commit(sha: &str, date: &str, parents: &[&str]) -> Value {
        json!({"sha": sha, "commit": {"committer": {"date": date}},
            "parents": parents.iter().map(|p| json!({"sha": p})).collect::<Vec<_>>()})
    }

    /// 本筋は old → m1 → m2。work は m2 に取り込まれた作業の commit で、日付は古い
    fn history() -> Vec<Value> {
        vec![
            commit("m2", "2026-12-30T12:00:00Z", &["m1", "work"]),
            commit("m1", "2026-12-30T05:00:00Z", &["old", "x"]),
            commit("work", "2026-12-28T00:00:00Z", &["old"]),
            commit("old", "2026-12-27T00:00:00Z", &["older"]),
        ]
    }

    #[test]
    fn 次の版が_main_に入った時刻から_24_時間で知らせる() {
        let h = history();
        assert_eq!(behind_since(&h, "m2"), None);
        // 本番が old のままなら、次の版 m1 が入った時刻から数える (作業の commit の古い日付は使わない)
        let (since, found) = behind_since(&h, "old").unwrap();
        assert_eq!((since, found), (at("2026-12-30T05:00:00Z"), true));
        assert_eq!(
            behind_since(&h, "m1").unwrap().0,
            at("2026-12-30T12:00:00Z")
        );
        // 一覧に無いときは、たどれた一番古い版の時刻
        assert_eq!(
            behind_since(&h, "gone").unwrap(),
            (at("2026-12-27T00:00:00Z"), false)
        );
        assert!(row(
            "old",
            since,
            DEFAULT_DEPLOY_HOURS,
            at("2026-12-31T04:59:00Z")
        )
        .is_none());
        let r = row(
            "0123456789",
            since,
            DEFAULT_DEPLOY_HOURS,
            at("2026-12-31T05:00:00Z"),
        )
        .unwrap();
        assert_eq!(
            (r.name.as_str(), r.state),
            ("01234567", WatchState::Stopped)
        );
        assert!(r.note.starts_with("12/30 14:00 より後に"), "{}", r.note);
    }

    #[tokio::test]
    async fn 読めなければ何も言わない() {
        async fn serve(ok: bool) -> String {
            let app = Router::new().route(
                "/repos/example-org/app/commits",
                get(move |Query(q): Query<HashMap<String, String>>| async move {
                    assert_eq!(q["sha"], "main");
                    let code = if ok {
                        StatusCode::OK
                    } else {
                        StatusCode::FORBIDDEN
                    };
                    (code, Json(history()))
                }),
            );
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", l.local_addr().unwrap());
            tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
            url
        }
        let http = reqwest::Client::new();
        let read = |url: String, own: &'static str| {
            let http = http.clone();
            async move { read(&http, &url, "example-org/app", "main", own).await }
        };
        assert_eq!(
            read(serve(true).await, "old").await,
            Some(at("2026-12-30T05:00:00Z"))
        );
        assert_eq!(
            read(serve(true).await, "m2").await,
            None,
            "新しい版が動いている"
        );
        assert_eq!(
            read(serve(false).await, "old").await,
            None,
            "回数の上限など"
        );
    }
}
