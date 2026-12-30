//! 裏の処理 (worker) が動き始める前の読み取りを、一時的な失敗で諦めずにやり直す。
//!
//! 以前は起動直後に Turso などとの通信が 1 回失敗しただけで worker が終わり、次の再起動まで
//! 動かなかった (2026-12-23 のトークの振り返り)。ここでは失敗するたびに間を延ばしてやり直す
//! (30 秒 → 1 分 → 2 分 → … 最長 10 分)。回数の上限は置かず、直るまで 10 分おきに試し続ける。
//! 5 回続けて失敗したら error のログで「止まっている」ことを出す (設定の誤りなどで直らないとき)。
//!
//! やり直しは呼び出し元の同じタスクの中で待つだけなので、worker が二重に動き出すことはない。
//!
//! 処理ごとの状態 (やり直している最中か・続けて失敗しているか・最後に成功した時刻) をプロセス内に持ち、
//! 管理者の口 (`GET /api/admin/background-tasks`) とトークの振り返りの画面の 1 行が読む (2026-12-24)。
//! 単一インスタンス前提 (他の worker と同じ)。再起動すると空に戻る。

use std::collections::BTreeMap;
use std::fmt::Display;
use std::future::Future;
use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::Serialize;
use ts_rs::TS;

/// 最初の待ち
const FIRST: Duration = Duration::from_secs(30);
/// 待ちの上限
const MAX: Duration = Duration::from_secs(600);
/// この回数続けて失敗したら error で知らせる。5 回目の失敗は最初の失敗の
/// 30 + 60 + 120 + 240 秒 = 450 秒 (約 7.5 分) 後 (最初の試みが起動の何秒後かで少しずれる)
const ALERT_AFTER: u32 = 5;

/// `n` 回目 (1 から) の失敗のあとに待つ時間
fn wait_after(n: u32) -> Duration {
    let shift = n.saturating_sub(1).min(16);
    FIRST.saturating_mul(1u32 << shift).min(MAX)
}

/// 処理 1 つの状態 (画面・管理者の口に出す形)
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
pub struct BgTaskStatus {
    /// 処理の名前 (`talk_review.known_ids` など。ログの `task=` と同じ)
    pub name: String,
    /// "ok" (起動時の読み取りは済んだ) | "retrying" (失敗してやり直している最中) | "stuck" (続けて失敗し、動いていない)
    pub state: String,
    /// 続けて失敗した回数 (成功したら 0)
    pub failures: u32,
    /// 今の失敗が始まった時刻 (RFC 3339)。動いていれば null
    pub failing_since: Option<String>,
    /// 次に試す時刻の見込み (RFC 3339)。動いていれば null
    pub next_try_at: Option<String>,
    /// 最後に成功した時刻 (RFC 3339)。この起動でまだ一度も成功していなければ null
    pub last_ok_at: Option<String>,
    /// 管理者の見張りの表に出す説明 ([`describe`]。この応答には出さない)
    #[serde(skip)]
    #[ts(skip)]
    pub detail: String,
}

#[derive(Default)]
struct Entry {
    failures: u32,
    failing_since: Option<DateTime<Utc>>,
    next_try_at: Option<DateTime<Utc>>,
    last_ok_at: Option<DateTime<Utc>>,
    /// この回数から「止まっている」とみなす。無ければ `ALERT_AFTER`
    stuck_from: Option<u32>,
    detail: String,
}

static TASKS: Mutex<BTreeMap<&'static str, Entry>> = Mutex::new(BTreeMap::new());

fn with_tasks<R>(f: impl FnOnce(&mut BTreeMap<&'static str, Entry>) -> R) -> R {
    let mut g = TASKS.lock().unwrap_or_else(|p| p.into_inner());
    f(&mut g)
}

fn note_failure(name: &'static str, failures: u32, wait: Duration, now: DateTime<Utc>) {
    with_tasks(|t| {
        let e = t.entry(name).or_default();
        e.failures = failures;
        e.failing_since.get_or_insert(now);
        e.next_try_at =
            Some(now + chrono::Duration::from_std(wait).unwrap_or(chrono::Duration::zero()));
    });
}

fn note_ok(name: &'static str, now: DateTime<Utc>) {
    with_tasks(|t| {
        let e = t.entry(name).or_default();
        e.failures = 0;
        e.failing_since = None;
        e.next_try_at = None;
        e.last_ok_at = Some(now);
    });
}

fn ts(t: Option<DateTime<Utc>>) -> Option<String> {
    t.map(|t| t.to_rfc3339_opts(SecondsFormat::Secs, true))
}

fn is_stuck(e: &Entry) -> bool {
    e.failures >= e.stuck_from.unwrap_or(ALERT_AFTER)
}

/// `until_ok` を使わない処理が、自分の状態を書く (知らせの DM: 届いていない日数)。
/// `stuck_from` 回から「止まっている」とみなす
pub fn report(
    name: &'static str,
    failures: u32,
    stuck_from: u32,
    failing_since: Option<DateTime<Utc>>,
    last_ok_at: Option<DateTime<Utc>>,
) {
    with_tasks(|t| {
        t.insert(
            name,
            Entry {
                failures,
                failing_since,
                next_try_at: None,
                last_ok_at,
                stuck_from: Some(stuck_from),
                detail: String::new(),
            },
        );
    });
}

/// [`report`] で書いた処理に、管理者の見張りの表に出す説明を添える
pub fn describe(name: &'static str, detail: String) {
    with_tasks(|t| t.entry(name).or_default().detail = detail);
}

fn to_status(name: &str, e: &Entry) -> BgTaskStatus {
    let state = if e.failures == 0 {
        "ok"
    } else if is_stuck(e) {
        "stuck"
    } else {
        "retrying"
    };
    BgTaskStatus {
        name: name.to_string(),
        state: state.to_string(),
        failures: e.failures,
        failing_since: ts(e.failing_since),
        next_try_at: ts(e.next_try_at),
        last_ok_at: ts(e.last_ok_at),
        detail: e.detail.clone(),
    }
}

/// これまでに `until_ok` を通った処理と、[`report`] で書いた処理すべての状態 (名前の順)。管理者の口が読む
pub fn snapshot() -> Vec<BgTaskStatus> {
    with_tasks(|t| t.iter().map(|(n, e)| to_status(n, e)).collect())
}

/// `names` のうち、続けて失敗して止まっている (`stuck`) 処理だけ。やり直し中 (`retrying`) は
/// 含めない (管理者の口だけに出す)。止まっているものが無ければ空
pub fn stuck(names: &[&str]) -> Vec<BgTaskStatus> {
    with_tasks(|t| {
        names
            .iter()
            .filter_map(|n| t.get_key_value(n))
            .filter(|(_, e)| is_stuck(e))
            .map(|(n, e)| to_status(n, e))
            .collect()
    })
}

/// `f` が成功するまでやり直して、その値を返す。`name` はログに出す処理の名前 (固定の文字列)
pub async fn until_ok<T, E, F, Fut>(name: &'static str, mut f: F) -> T
where
    E: Display,
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, E>>,
{
    let mut failures: u32 = 0;
    loop {
        match f().await {
            Ok(v) => {
                note_ok(name, Utc::now());
                if failures > 0 {
                    tracing::info!(
                        task = name,
                        failures,
                        "起動時の読み取りができたので動き始めます"
                    );
                }
                return v;
            }
            Err(e) => {
                failures += 1;
                let wait = wait_after(failures);
                note_failure(name, failures, wait, Utc::now());
                if failures >= ALERT_AFTER {
                    tracing::error!(
                        task = name,
                        failures,
                        wait_secs = wait.as_secs(),
                        error = %e,
                        "起動時の読み取りが続けて失敗し、動いていません (やり直し続けます。設定・接続を確かめてください)"
                    );
                } else {
                    tracing::warn!(
                        task = name,
                        failures,
                        wait_secs = wait.as_secs(),
                        error = %e,
                        "起動時の読み取りに失敗。間を空けてやり直します"
                    );
                }
                tokio::time::sleep(wait).await;
            }
        }
    }
}

/// `GET /api/admin/background-tasks` (管理者だけ。`require_admin_mw` の内側)。
/// 処理ごとの状態だけを返す。エラーの文は返さない (ログで見る)。
/// この起動で一度でも `until_ok` を通った処理だけが出る (まだ通っていない処理は出ない)。
/// 知らせの DM (`job_copy.notice_dm`) は、届いていない日数を [`report`] で書く
pub async fn api_admin_background_tasks() -> axum::response::Response {
    use axum::response::IntoResponse;
    (
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        axum::Json(serde_json::json!({ "tasks": snapshot() })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    fn status_of(name: &str) -> Option<BgTaskStatus> {
        snapshot().into_iter().find(|s| s.name == name)
    }

    #[test]
    fn 間は30秒から倍々で10分で止まる() {
        let waits: Vec<u64> = (1..=8).map(|n| wait_after(n).as_secs()).collect();
        assert_eq!(waits, [30, 60, 120, 240, 480, 600, 600, 600]);
        assert_eq!(wait_after(u32::MAX).as_secs(), 600);
    }

    /// 6 回続けて失敗 → やり直し中 (retrying) → 止まっている (stuck) → 7 回目に成功して ok に戻り、
    /// 成功した時刻が残る。待った時間は 30 + 60 + 120 + 240 + 480 + 600 秒
    #[tokio::test(start_paused = true)]
    async fn 失敗が続いてから戻ると状態がokに戻り成功の時刻が残る() {
        const NAME: &str = "test.recover_after_failures";
        let calls = Arc::new(AtomicU32::new(0));
        let started = tokio::time::Instant::now();
        let task = tokio::spawn({
            let calls = calls.clone();
            async move {
                until_ok(NAME, || {
                    let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
                    async move {
                        if n <= 6 {
                            Err(format!("失敗 {n}"))
                        } else {
                            Ok(n)
                        }
                    }
                })
                .await
            }
        });

        // 1 回目の失敗のあと (次は 30 秒後)
        tokio::time::sleep(Duration::from_secs(1)).await;
        let s = status_of(NAME).expect("状態がある");
        assert_eq!((s.state.as_str(), s.failures), ("retrying", 1));
        assert!(s.failing_since.is_some() && s.next_try_at.is_some());
        assert_eq!(s.last_ok_at, None, "まだ一度も成功していない");
        assert!(
            stuck(&[NAME, "test.unknown"]).is_empty(),
            "やり直し中は画面には出さない"
        );

        // 5 回目の失敗は 30 + 60 + 120 + 240 = 450 秒後。その直後は止まっている扱い
        tokio::time::sleep(Duration::from_secs(450)).await;
        let s = status_of(NAME).expect("状態がある");
        assert_eq!((s.state.as_str(), s.failures), ("stuck", 5));
        assert_eq!(
            stuck(&[NAME, "test.unknown"]).len(),
            1,
            "止まっていれば画面に出す"
        );

        // 7 回目で成功して値が返る
        assert_eq!(task.await.expect("終わる"), 7);
        assert_eq!(calls.load(Ordering::SeqCst), 7);
        assert_eq!(started.elapsed().as_secs(), 30 + 60 + 120 + 240 + 480 + 600);
        let s = status_of(NAME).expect("状態がある");
        assert_eq!(s.state, "ok");
        assert_eq!(s.failures, 0);
        assert_eq!((s.failing_since, s.next_try_at), (None, None));
        assert!(s.last_ok_at.is_some(), "成功した時刻が残る");
        assert!(
            stuck(&[NAME]).is_empty(),
            "動いていれば画面には何も出さない"
        );
    }

    #[tokio::test]
    async fn 一度で成功すれば何も出さない() {
        const NAME: &str = "test.ok_first_time";
        assert_eq!(until_ok(NAME, || async { Ok::<_, String>(1) }).await, 1);
        assert!(stuck(&[NAME]).is_empty());
        assert_eq!(status_of(NAME).map(|s| s.state), Some("ok".to_string()));
    }
}
