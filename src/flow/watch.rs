//! 土台の止まりの見張り (2-14、D04・D14)。**読むだけ** (どこにも書かない・何も動かさない)。
//!
//! どの土台 (HR_HR の背景の処理・Mac の毎朝の回・GAS・GitHub Actions) が止まっても、次の朝の知らせで
//! 気づけるようにする。1 つの読み先が落ちても、ほかの見張りと朝の知らせは止めない。
//!
//! 状態は 4 つに分ける:
//! - 止まっている ([`WatchState::Stopped`])・最後の実行が失敗 ([`WatchState::Failed`])
//! - 見られなかった ([`WatchState::Unseen`]): 読み先が読めない・まだ読んでいない
//! - 設定が無くて見張れていない ([`WatchState::NotConfigured`])
//! - 止めてあると分かっている ([`WatchState::ExpectedOff`]): 手で止めた Actions など。知らせには出さない
//!
//! 読み先と決まり (値はすべて仮。環境変数で変えられる):
//! - HR_HR: [`crate::bg_retry::snapshot`] (`GET /api/admin/background-tasks` と同じ中身)。`stuck` を止まっているとする
//! - Mac の毎朝の回: 貼り付け先のシートの「最後に貼った時刻」のセル (`FLOW_WATCH_MAC_SHEET_ID`・`FLOW_WATCH_MAC_RANGE`)。
//!   リクロジの毎朝のシートはオーナーだけが見るので、結果もオーナーにだけ出す (管理者の表では隠す)
//! - GAS: 心拍の口 ([`super::heartbeat`])。名前ごとの「これだけ空いたら止まっている」時間
//! - GitHub Actions: 読むだけのトークン (`FLOW_GITHUB_READ_TOKEN`) で、1 日 1 回だけ読む。読む回数に上限を付ける。
//!   定期 (`schedule`) で動くワークフローの最後の実行と、非公開リポジトリのその月の実行時間 (1 回ごとに 1 分に切り上げ)
//! - HubSpot のワークフロー (成約 → 計上の取引): まだ見張らない (数え方を決めてから)
//!
//! トークンの値は、ログにもエラーの文にも出さない (状態の番号だけを出す)。

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveDateTime, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::bg_retry::BgTaskStatus;

/// 日本時間
fn jst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).expect("JST")
}

/// GitHub のトークン (読むだけ)。無ければ GitHub は「設定が無い」と出すだけ
pub const ENV_GITHUB_TOKEN: &str = "FLOW_GITHUB_READ_TOKEN";
/// 見張るリポジトリ (`持ち主/名前` をカンマ区切り)
pub const ENV_GITHUB_REPOS: &str = "FLOW_WATCH_GITHUB_REPOS";
/// 止めてあると分かっているワークフロー (`持ち主/名前:ファイル名` か `ファイル名` をカンマ区切り)
pub const ENV_GITHUB_EXPECTED_OFF: &str = "FLOW_WATCH_GITHUB_EXPECTED_OFF";
/// 定期のワークフローの最後の実行が、これより古ければ止まっている (日。仮)
pub const ENV_GITHUB_STALE_DAYS: &str = "FLOW_WATCH_GITHUB_STALE_DAYS";
/// その月の実行時間がこれを超えたら知らせる (分。無料枠 2,000 分の 7 割。D14)
pub const ENV_ACTIONS_MINUTES_ALERT: &str = "FLOW_WATCH_ACTIONS_MINUTES_ALERT";
/// 1 回の読み取りで GitHub を呼ぶ回数の上限
pub const ENV_GITHUB_MAX_CALLS: &str = "FLOW_WATCH_GITHUB_MAX_CALLS";
/// GitHub の API の場所 (試験で差し替える)
pub const ENV_GITHUB_API: &str = "FLOW_WATCH_GITHUB_API";
/// Mac の毎朝の回の貼り付け先のシート
pub const ENV_MAC_SHEET: &str = "FLOW_WATCH_MAC_SHEET_ID";
/// 「最後に貼った時刻」のセル (`タブ名!B2` の形)
pub const ENV_MAC_RANGE: &str = "FLOW_WATCH_MAC_RANGE";
/// 最後に貼った時刻が、これより古ければ止まっている (時間。仮)
pub const ENV_MAC_MAX_HOURS: &str = "FLOW_WATCH_MAC_MAX_HOURS";

const DEFAULT_GITHUB_STALE_DAYS: u32 = 2;
const DEFAULT_ACTIONS_MINUTES_ALERT: u32 = 1_400;
const DEFAULT_GITHUB_MAX_CALLS: u32 = 60;
const DEFAULT_GITHUB_API: &str = "https://api.github.com";
const DEFAULT_MAC_MAX_HOURS: u32 = 26;
/// GitHub の 1 回の呼び出しの時間の上限
const GITHUB_TIMEOUT: Duration = Duration::from_secs(10);
/// GitHub を 1 回読む全体の時間の上限 (朝の知らせを遅らせない)
pub const GITHUB_BUDGET: Duration = Duration::from_secs(60);
/// Mac のシートを読む時間の上限
const MAC_TIMEOUT: Duration = Duration::from_secs(20);
/// Mac のシートの読み取りを覚える時間 (管理者が画面を開くたびに読まない)
const MAC_CACHE: chrono::Duration = chrono::Duration::minutes(10);

/// 見張りの状態
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum WatchState {
    /// 動いている
    Ok,
    /// 止まっている
    Stopped,
    /// 最後の実行が失敗した
    Failed,
    /// 見られなかった (読み先が読めない・まだ読んでいない)
    Unseen,
    /// 設定が無くて見張れていない
    NotConfigured,
    /// 止めてあると分かっている (知らせには出さない)
    ExpectedOff,
}

/// 見張りの 1 行
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
pub struct WatchRow {
    /// 土台 (`HR_HR`・`Mac の毎朝の回`・`GAS`・`GitHub Actions`・`HubSpot のワークフロー`)
    pub source: String,
    /// 処理の名前
    pub name: String,
    pub state: WatchState,
    /// 最後に動いた時刻 (RFC 3339、日本時間)。分からなければ null
    pub last_at: Option<String>,
    /// 止まって何日 (止まっている・失敗のときだけ)
    pub stopped_days: Option<u32>,
    /// 人に見せる補足 (値・鍵は入れない)
    pub note: String,
}

/// GitHub Actions のその月の実行時間
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
pub struct ActionsMinutes {
    /// `YYYY-MM`
    pub month: String,
    /// 非公開リポジトリの実行時間の合計 (分。1 回ごとに 1 分に切り上げ)
    pub minutes: u32,
    /// 知らせる線 (分)
    pub alert_at: u32,
    /// 読む回数の上限で途中までしか数えていない (実際はもっと多いかもしれない)
    pub partial: bool,
}

/// `GET /api/flow/watch` の応答 (管理者だけ)
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
pub struct WatchResponse {
    /// 確かめた時刻 (RFC 3339、日本時間)
    pub checked_at: String,
    pub rows: Vec<WatchRow>,
    pub actions_minutes: Option<ActionsMinutes>,
    /// GitHub を最後に読んだ時刻 (1 日 1 回)。まだ読んでいなければ null
    pub github_read_at: Option<String>,
    /// オーナーにだけ出す行を隠した数 (Mac の毎朝の回)
    pub hidden_owner_only: u32,
}

fn iso(t: DateTime<FixedOffset>) -> String {
    t.with_timezone(&jst())
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

/// 止まって何日 (切り捨て)
fn days_since(from: DateTime<FixedOffset>, now: DateTime<FixedOffset>) -> u32 {
    (now - from).num_days().max(0) as u32
}

// ---------------------------------------------------------------------------
// 設定
// ---------------------------------------------------------------------------

/// GitHub の設定。`Debug` でトークンを出さない
#[derive(Clone, PartialEq)]
pub struct GithubConfig {
    pub token: String,
    pub repos: Vec<String>,
    pub expected_off: BTreeSet<String>,
    pub stale_days: u32,
    pub minutes_alert: u32,
    pub max_calls: u32,
    pub api: String,
}

impl std::fmt::Debug for GithubConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GithubConfig")
            .field("repos", &self.repos)
            .field("stale_days", &self.stale_days)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MacConfig {
    pub sheet_id: String,
    pub range: String,
    pub max_hours: u32,
}

/// 見張りの設定 (環境変数から)
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WatchConfig {
    pub github: Option<GithubConfig>,
    /// トークンはあるが、見張るリポジトリが無い (設定の途中)
    pub github_no_repos: bool,
    pub mac: Option<MacConfig>,
    /// 心拍の名前と、これだけ空いたら止まっている時間
    pub heartbeats: Vec<(String, u32)>,
}

fn list(v: Option<String>) -> Vec<String> {
    v.unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn num(v: Option<String>, default: u32, range: std::ops::RangeInclusive<u32>) -> u32 {
    v.and_then(|s| s.trim().parse::<u32>().ok())
        .filter(|n| range.contains(n))
        .unwrap_or(default)
}

impl WatchConfig {
    pub fn from_env() -> Self {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Self {
        let text = |k: &str| {
            get(k)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        let token = text(ENV_GITHUB_TOKEN);
        let repos: Vec<String> = list(get(ENV_GITHUB_REPOS))
            .into_iter()
            .filter(|r| valid_repo(r))
            .collect();
        let github_no_repos = token.is_some() && repos.is_empty();
        let github = token
            .filter(|_| !repos.is_empty())
            .map(|token| GithubConfig {
                token,
                repos,
                expected_off: list(get(ENV_GITHUB_EXPECTED_OFF)).into_iter().collect(),
                stale_days: num(
                    get(ENV_GITHUB_STALE_DAYS),
                    DEFAULT_GITHUB_STALE_DAYS,
                    1..=60,
                ),
                minutes_alert: num(
                    get(ENV_ACTIONS_MINUTES_ALERT),
                    DEFAULT_ACTIONS_MINUTES_ALERT,
                    1..=100_000,
                ),
                max_calls: num(get(ENV_GITHUB_MAX_CALLS), DEFAULT_GITHUB_MAX_CALLS, 1..=500),
                api: text(ENV_GITHUB_API)
                    .filter(|a| a.starts_with("https://") || a.starts_with("http://127.0.0.1"))
                    .unwrap_or_else(|| DEFAULT_GITHUB_API.to_string()),
            });
        let mac = match (text(ENV_MAC_SHEET), text(ENV_MAC_RANGE)) {
            (Some(sheet_id), Some(range)) => Some(MacConfig {
                sheet_id,
                range,
                max_hours: num(get(ENV_MAC_MAX_HOURS), DEFAULT_MAC_MAX_HOURS, 1..=24 * 14),
            }),
            _ => None,
        };
        Self {
            github,
            github_no_repos,
            mac,
            heartbeats: super::heartbeat::configured(&get),
        }
    }
}

/// `持ち主/名前` の形か (英数字・`-`・`_`・`.` だけ)
fn valid_repo(r: &str) -> bool {
    let ok = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    matches!(r.split_once('/'), Some((a, b)) if ok(a) && ok(b))
}

// ---------------------------------------------------------------------------
// 行を作る (純粋な計算)
// ---------------------------------------------------------------------------

/// HR_HR の背景の処理。続けて失敗して止まっているものを「止まっている」にする
pub fn bg_rows(tasks: &[BgTaskStatus], now: DateTime<FixedOffset>) -> Vec<WatchRow> {
    let t = |s: &Option<String>| {
        s.as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.with_timezone(&jst()))
    };
    tasks
        .iter()
        .map(|task| {
            let stuck = task.state == "stuck";
            let since = t(&task.failing_since);
            WatchRow {
                source: "HR_HR".into(),
                name: task.name.clone(),
                state: if stuck {
                    WatchState::Stopped
                } else {
                    WatchState::Ok
                },
                last_at: t(&task.last_ok_at).map(iso),
                stopped_days: stuck.then(|| since.map(|s| days_since(s, now)).unwrap_or(0)),
                note: match task.state.as_str() {
                    "stuck" => format!("{} 回続けて失敗しています", task.failures),
                    "retrying" => "失敗してやり直しています".into(),
                    _ => String::new(),
                },
            }
        })
        .collect()
}

/// GAS の心拍。`beats` は (名前, 最後に届いた時刻)。`up_since` はこの起動の時刻 (記録は再起動で消える)
pub fn heartbeat_rows(
    configured: &[(String, u32)],
    beats: &[(String, DateTime<FixedOffset>)],
    now: DateTime<FixedOffset>,
    up_since: DateTime<FixedOffset>,
) -> Vec<WatchRow> {
    if configured.is_empty() {
        return vec![WatchRow {
            source: "GAS".into(),
            name: "心拍".into(),
            state: WatchState::NotConfigured,
            last_at: None,
            stopped_days: None,
            note: format!(
                "{} が無いので見張っていません（GAS に心拍の 1 行を足してから）",
                super::heartbeat::ENV_NAMES
            ),
        }];
    }
    configured
        .iter()
        .map(|(name, hours)| {
            let max = chrono::Duration::hours(i64::from(*hours));
            let last = beats.iter().find(|(n, _)| n == name).map(|(_, t)| *t);
            let (state, stopped_days, note) = match last {
                Some(t) if now - t > max => (
                    WatchState::Stopped,
                    Some(days_since(t, now)),
                    format!("{hours} 時間より長く心拍がありません"),
                ),
                Some(_) => (WatchState::Ok, None, String::new()),
                None if now - up_since > max => (
                    WatchState::Stopped,
                    Some(days_since(up_since, now)),
                    format!("起動してから {hours} 時間より長く心拍が届いていません"),
                ),
                None => (
                    WatchState::Unseen,
                    None,
                    "起動してから、まだ心拍が届いていません（記録は再起動で消えます）".into(),
                ),
            };
            WatchRow {
                source: "GAS".into(),
                name: name.clone(),
                state,
                last_at: last.map(iso),
                stopped_days,
                note,
            }
        })
        .collect()
}

/// セルの時刻を読む (RFC 3339・`YYYY-MM-DD HH:MM(:SS)`・`YYYY/MM/DD HH:MM(:SS)`。時刻だけのものは日本時間とする)
pub fn parse_cell_time(s: &str) -> Option<DateTime<FixedOffset>> {
    let s = s.trim();
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Some(t.with_timezone(&jst()));
    }
    for f in [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y/%m/%d %H:%M:%S",
        "%Y/%m/%d %H:%M",
    ] {
        if let Ok(t) = NaiveDateTime::parse_from_str(s, f) {
            return jst().from_local_datetime(&t).single();
        }
    }
    None
}

/// Mac の毎朝の回。`read` はセルの値 (読めなければ理由)
pub fn mac_row(
    cfg: Option<&MacConfig>,
    read: Option<&Result<String, String>>,
    now: DateTime<FixedOffset>,
) -> WatchRow {
    let row = |state, last_at, stopped_days, note: String| WatchRow {
        source: "Mac の毎朝の回".into(),
        name: "毎朝の数".into(),
        state,
        last_at,
        stopped_days,
        note,
    };
    let Some(cfg) = cfg else {
        return row(
            WatchState::NotConfigured,
            None,
            None,
            format!("{ENV_MAC_SHEET}・{ENV_MAC_RANGE} が無いので見張っていません"),
        );
    };
    match read {
        None => row(WatchState::Unseen, None, None, "まだ読んでいません".into()),
        Some(Err(why)) => row(WatchState::Unseen, None, None, why.clone()),
        Some(Ok(v)) => match parse_cell_time(v) {
            None => row(
                WatchState::Unseen,
                None,
                None,
                "最後に貼った時刻のセルが空か、時刻の形ではありません".into(),
            ),
            Some(t) if now - t > chrono::Duration::hours(i64::from(cfg.max_hours)) => row(
                WatchState::Stopped,
                Some(iso(t)),
                Some(days_since(t, now)),
                format!("{} 時間より長く貼られていません", cfg.max_hours),
            ),
            Some(t) => row(WatchState::Ok, Some(iso(t)), None, String::new()),
        },
    }
}

/// GitHub のワークフロー 1 つの最後の定期の実行
#[derive(Debug, Clone, PartialEq)]
pub struct Workflow {
    pub repo: String,
    pub name: String,
    /// `.github/workflows/xxx.yml` のファイル名
    pub file: String,
    /// GitHub の `state` (`active`・`disabled_manually` など)
    pub state: String,
    /// 最後の定期の実行の時刻
    pub last_at: Option<DateTime<FixedOffset>>,
    /// 最後の定期の実行の結果 (`success`・`failure` など。動いている途中なら None)
    pub conclusion: Option<String>,
}

/// GitHub を 1 回読んだ結果
#[derive(Debug, Clone, PartialEq)]
pub struct GithubSnap {
    pub read_at: DateTime<FixedOffset>,
    pub workflows: Vec<Workflow>,
    /// 読めなかったリポジトリ (名前, 理由)。理由に値・鍵は入れない
    pub errors: Vec<(String, String)>,
    pub minutes: u32,
    pub minutes_month: String,
    pub partial: bool,
}

/// 止めてあると分かっているか (`持ち主/名前:ファイル名` か `ファイル名` で書く)
fn expected_off(cfg: &GithubConfig, w: &Workflow) -> bool {
    cfg.expected_off.contains(&w.file)
        || cfg.expected_off.contains(&format!("{}:{}", w.repo, w.file))
}

/// GitHub Actions の行
pub fn github_rows(
    cfg: &WatchConfig,
    snap: Option<&GithubSnap>,
    now: DateTime<FixedOffset>,
) -> Vec<WatchRow> {
    let row = |name: String, state, last_at, stopped_days, note: String| WatchRow {
        source: "GitHub Actions".into(),
        name,
        state,
        last_at,
        stopped_days,
        note,
    };
    let Some(g) = cfg.github.as_ref() else {
        let note = if cfg.github_no_repos {
            format!("{ENV_GITHUB_REPOS} が無いので見張っていません")
        } else {
            format!("{ENV_GITHUB_TOKEN} が無いので見張っていません")
        };
        return vec![row(
            "ワークフロー".into(),
            WatchState::NotConfigured,
            None,
            None,
            note,
        )];
    };
    let Some(s) = snap else {
        return vec![row(
            "ワークフロー".into(),
            WatchState::Unseen,
            None,
            None,
            "まだ読んでいません（朝の知らせの前に 1 日 1 回読みます）".into(),
        )];
    };
    let mut out: Vec<WatchRow> = s
        .errors
        .iter()
        .map(|(repo, why)| row(repo.clone(), WatchState::Unseen, None, None, why.clone()))
        .collect();
    let stale = chrono::Duration::days(i64::from(g.stale_days));
    for w in &s.workflows {
        let name = format!("{} {}", w.repo, w.name);
        let last = w.last_at.map(iso);
        if expected_off(g, w) || w.state != "active" {
            out.push(row(
                name,
                WatchState::ExpectedOff,
                last,
                None,
                "止めてあります".into(),
            ));
            continue;
        }
        let Some(at) = w.last_at else {
            continue;
        };
        if now - at > stale {
            out.push(row(
                name,
                WatchState::Stopped,
                last,
                Some(days_since(at, now)),
                format!("{} 日より長く定期の実行がありません", g.stale_days),
            ));
        } else if matches!(
            w.conclusion.as_deref(),
            Some("failure" | "timed_out" | "startup_failure")
        ) {
            out.push(row(
                name,
                WatchState::Failed,
                last,
                Some(days_since(at, now)),
                "最後の定期の実行が失敗しました".into(),
            ));
        } else {
            out.push(row(name, WatchState::Ok, last, None, String::new()));
        }
    }
    out
}

/// HubSpot のワークフロー (成約 → 計上の取引)。数え方を決めるまで見張らない
pub fn hubspot_workflow_row() -> WatchRow {
    WatchRow {
        source: "HubSpot のワークフロー".into(),
        name: "成約 → 計上の取引".into(),
        state: WatchState::NotConfigured,
        last_at: None,
        stopped_days: None,
        note: "成約から 1 日たって計上の取引が無い取引の数え方を決めてから見張ります".into(),
    }
}

// ---------------------------------------------------------------------------
// GitHub を読む (読むだけ。トークンの値はどこにも出さない)
// ---------------------------------------------------------------------------

struct Gh<'a> {
    http: &'a reqwest::Client,
    cfg: &'a GithubConfig,
    calls: u32,
    deadline: tokio::time::Instant,
}

impl Gh<'_> {
    /// 1 回読む。上限を超えたら `Err("limit")`。失敗は状態の番号だけを返す
    async fn get(&mut self, path: &str) -> Result<Value, String> {
        if self.calls >= self.cfg.max_calls || tokio::time::Instant::now() >= self.deadline {
            return Err("limit".into());
        }
        self.calls += 1;
        let url = format!("{}{}", self.cfg.api.trim_end_matches('/'), path);
        let res = self
            .http
            .get(&url)
            .bearer_auth(&self.cfg.token)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .header("User-Agent", "hrhr-flow-watch")
            .timeout(GITHUB_TIMEOUT)
            .send()
            .await
            .map_err(|_| "GitHub につながりませんでした".to_string())?;
        let status = res.status();
        if !status.is_success() {
            return Err(format!("GitHub が HTTP {} を返しました", status.as_u16()));
        }
        res.json::<Value>()
            .await
            .map_err(|_| "GitHub の応答を読めませんでした".to_string())
    }
}

fn time_of(v: &Value, key: &str) -> Option<DateTime<FixedOffset>> {
    v.get(key)
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|t| t.with_timezone(&jst()))
}

/// 1 回分の実行の時間 (分、1 分に切り上げ)。終わっていない実行は数えない
pub fn run_minutes(run: &Value) -> u32 {
    if run.get("status").and_then(Value::as_str) != Some("completed") {
        return 0;
    }
    let (Some(a), Some(b)) = (time_of(run, "run_started_at"), time_of(run, "updated_at")) else {
        return 0;
    };
    let secs = (b - a).num_seconds().max(0);
    ((secs + 59) / 60) as u32
}

/// GitHub を読む。リポジトリ 1 つが読めなくても、ほかのリポジトリは読む
pub async fn read_github(
    http: &reqwest::Client,
    cfg: &GithubConfig,
    now: DateTime<FixedOffset>,
) -> GithubSnap {
    let mut gh = Gh {
        http,
        cfg,
        calls: 0,
        deadline: tokio::time::Instant::now() + GITHUB_BUDGET,
    };
    let local = now.with_timezone(&jst());
    let month_start = NaiveDate::from_ymd_opt(local.year(), local.month(), 1).expect("月の初め");
    let mut snap = GithubSnap {
        read_at: now,
        workflows: Vec::new(),
        errors: Vec::new(),
        minutes: 0,
        minutes_month: month_start.format("%Y-%m").to_string(),
        partial: false,
    };
    for repo in &cfg.repos {
        let info = match gh.get(&format!("/repos/{repo}")).await {
            Ok(v) => v,
            Err(e) => {
                note_error(&mut snap, repo, e);
                continue;
            }
        };
        let private = info.get("private").and_then(Value::as_bool).unwrap_or(true);
        let list = match gh
            .get(&format!("/repos/{repo}/actions/workflows?per_page=100"))
            .await
        {
            Ok(v) => v,
            Err(e) => {
                note_error(&mut snap, repo, e);
                continue;
            }
        };
        for w in list
            .get("workflows")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(id) = w.get("id").and_then(Value::as_u64) else {
                continue;
            };
            let state = w
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let name = w
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let file = w
                .get("path")
                .and_then(Value::as_str)
                .and_then(|p| p.rsplit('/').next())
                .unwrap_or_default()
                .to_string();
            // 定期 (schedule) で動いた最後の 1 回。定期で動かないワークフローは見張らない
            let runs = match gh
                .get(&format!(
                    "/repos/{repo}/actions/workflows/{id}/runs?event=schedule&per_page=1"
                ))
                .await
            {
                Ok(v) => v,
                Err(e) => {
                    note_error(&mut snap, repo, e);
                    break;
                }
            };
            let Some(last) = runs
                .get("workflow_runs")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
            else {
                continue;
            };
            snap.workflows.push(Workflow {
                repo: repo.clone(),
                name,
                file,
                state,
                last_at: time_of(last, "created_at"),
                conclusion: last
                    .get("conclusion")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            });
        }
        if !private {
            continue;
        }
        // 非公開リポジトリのその月の実行時間 (1 回ごとに 1 分に切り上げて足す)
        for page in 1..=50u32 {
            let path = format!(
                "/repos/{repo}/actions/runs?created=%3E%3D{}&per_page=100&page={page}",
                month_start.format("%Y-%m-%d")
            );
            let v = match gh.get(&path).await {
                Ok(v) => v,
                Err(e) => {
                    if e == "limit" {
                        snap.partial = true;
                    } else {
                        note_error(&mut snap, repo, e);
                        snap.partial = true;
                    }
                    break;
                }
            };
            let runs = v
                .get("workflow_runs")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            snap.minutes = snap
                .minutes
                .saturating_add(runs.iter().map(run_minutes).sum::<u32>());
            if runs.len() < 100 {
                break;
            }
        }
    }
    snap
}

fn note_error(snap: &mut GithubSnap, repo: &str, e: String) {
    let why = if e == "limit" {
        "読む回数・時間の上限に当たり、途中までしか読めていません".to_string()
    } else {
        e
    };
    snap.errors.push((repo.to_string(), why));
}

// ---------------------------------------------------------------------------
// プロセス内の持ち物 (1 日 1 回の GitHub・10 分の Mac)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Cache {
    github: Option<GithubSnap>,
    /// GitHub を読みに行った日 (日本時間)。同じ日は読み直さない
    github_day: Option<NaiveDate>,
    mac: Option<(DateTime<FixedOffset>, Result<String, String>)>,
}

static CACHE: Mutex<Cache> = Mutex::new(Cache {
    github: None,
    github_day: None,
    mac: None,
});

fn cache<R>(f: impl FnOnce(&mut Cache) -> R) -> R {
    let mut g = CACHE.lock().unwrap_or_else(|p| p.into_inner());
    f(&mut g)
}

/// この日に GitHub を読みに行くか (1 日 1 回。読みに行くと決めたら、その日はもう読まない)
fn take_github_turn(today: NaiveDate) -> bool {
    cache(|c| {
        if c.github_day == Some(today) {
            false
        } else {
            c.github_day = Some(today);
            true
        }
    })
}

async fn read_mac(cfg: &MacConfig, now: DateTime<FixedOffset>) -> Result<String, String> {
    if let Some((at, r)) = cache(|c| c.mac.clone()) {
        if now - at < MAC_CACHE {
            return r;
        }
    }
    let client = crate::db::sheets_client::SheetsClient::from_env_for(cfg.sheet_id.clone())
        .map_err(|_| "シートを開けませんでした".to_string());
    let read = match client {
        Err(e) => Err(e),
        Ok(c) => match tokio::time::timeout(MAC_TIMEOUT, c.get_sheet_as_table(&cfg.range)).await {
            Err(_) => Err("シートを時間内に読めませんでした".to_string()),
            Ok(Err(_)) => Err("シートを読めませんでした".to_string()),
            Ok(Ok((header, rows))) => Ok(header
                .into_iter()
                .next()
                .or_else(|| rows.into_iter().next().and_then(|r| r.into_iter().next()))
                .unwrap_or_default()),
        },
    };
    cache(|c| c.mac = Some((now, read.clone())));
    read
}

/// 見張りを 1 回確かめる。`owner` なら Mac の毎朝の回の行も出す (オーナーにだけ出す)。
/// `may_read_github` なら、今日まだ読んでいなければ GitHub を読む (朝の知らせの前と管理者の画面)
pub async fn check(
    now: DateTime<FixedOffset>,
    owner: bool,
    may_read_github: bool,
) -> WatchResponse {
    let cfg = WatchConfig::from_env();
    let today = now.with_timezone(&jst()).date_naive();
    if let Some(g) = cfg.github.as_ref() {
        if may_read_github && take_github_turn(today) {
            let http = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap_or_default();
            let snap = read_github(&http, g, now).await;
            tracing::info!(
                workflows = snap.workflows.len(),
                errors = snap.errors.len(),
                minutes = snap.minutes,
                partial = snap.partial,
                "土台の止まりの見張り: GitHub を読みました"
            );
            cache(|c| c.github = Some(snap));
        }
    }
    let github = cache(|c| c.github.clone());
    let mac = match (owner, cfg.mac.as_ref()) {
        (true, Some(m)) => Some(read_mac(m, now).await),
        _ => None,
    };
    let beats = super::heartbeat::snapshot();
    compose(
        &cfg,
        &crate::bg_retry::snapshot(),
        &beats,
        github.as_ref(),
        mac.as_ref(),
        owner,
        now,
        super::heartbeat::started_at(),
    )
}

/// 読んだものから応答を組み立てる (純粋な計算)
#[allow(clippy::too_many_arguments)]
pub fn compose(
    cfg: &WatchConfig,
    tasks: &[BgTaskStatus],
    beats: &[(String, DateTime<FixedOffset>)],
    github: Option<&GithubSnap>,
    mac: Option<&Result<String, String>>,
    owner: bool,
    now: DateTime<FixedOffset>,
    up_since: DateTime<FixedOffset>,
) -> WatchResponse {
    let mut rows = bg_rows(tasks, now);
    let mut hidden = 0;
    if owner {
        rows.push(mac_row(cfg.mac.as_ref(), mac, now));
    } else {
        hidden += 1;
    }
    rows.extend(heartbeat_rows(&cfg.heartbeats, beats, now, up_since));
    rows.extend(github_rows(cfg, github, now));
    rows.push(hubspot_workflow_row());
    let actions_minutes = match (cfg.github.as_ref(), github) {
        (Some(g), Some(s)) => Some(ActionsMinutes {
            month: s.minutes_month.clone(),
            minutes: s.minutes,
            alert_at: g.minutes_alert,
            partial: s.partial,
        }),
        _ => None,
    };
    WatchResponse {
        checked_at: iso(now),
        rows,
        actions_minutes,
        github_read_at: github.map(|s| iso(s.read_at)),
        hidden_owner_only: hidden,
    }
}

/// 試験用: 持ち物を空に戻す
#[cfg(test)]
pub(crate) fn reset_for_test() {
    cache(|c| *c = Cache::default());
}

#[cfg(test)]
#[path = "watch_tests.rs"]
mod tests;
