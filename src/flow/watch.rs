//! 土台の止まりの見張り (2-14、D04・D14)。**読むだけ** (どこにも書かない・何も動かさない)。
//!
//! どの土台 (HR_HR の背景の処理・Mac の毎朝の回・GAS・GitHub Actions) が止まっても、次の朝の知らせで
//! 気づけるようにする。1 つの読み先が落ちても、ほかの見張りと朝の知らせは止めない。
//!
//! 状態を分ける:
//! - 止まっている ([`WatchState::Stopped`])・最後の実行が失敗 ([`WatchState::Failed`])
//! - 見られなかった ([`WatchState::Unseen`]): 読み先が読めない・まだ読んでいない
//! - 設定が無くて見張れていない ([`WatchState::NotConfigured`])
//! - 無料の枠が切れて動いていない ([`WatchState::QuotaOut`]): 始まった日と、そのあとは週 1 回だけ知らせる
//! - 止めてあると分かっている ([`WatchState::ExpectedOff`]): schedule をコメントにした・GitHub の画面で止めた・
//!   設定に書いた。知らせには出さず、画面では別の欄に出す
//!
//! 読み先と決まり (値はすべて仮。環境変数で変えられる):
//! - HR_HR: [`crate::bg_retry::snapshot`] (`GET /api/admin/background-tasks` と同じ中身)。`stuck` を止まっているとする
//! - Mac の毎朝の回: 貼り付け先のシートの「最後に貼った時刻」のセル (`FLOW_WATCH_MAC_SHEET_ID`・`FLOW_WATCH_MAC_RANGE`)。
//!   リクロジの毎朝のシートはオーナーだけが見るので、結果もオーナーにだけ出す (管理者の表では隠す)
//! - GAS: 心拍の口 ([`super::heartbeat`])。名前ごとの「これだけ空いたら止まっている」時間
//! - GitHub Actions: 読むだけのトークン (`FLOW_GITHUB_READ_TOKEN`) で読む。読む回数に上限を付ける。
//!   yml の `schedule` から「動くはずだった最後の時刻」を出し、それから 12 時間 (設定) たっても動いていなければ止まっている。
//!   朝の知らせは 3 時間以内に読んだ結果だけを使う。非公開リポジトリのその月の実行時間 (1 回ごとに 1 分に切り上げ)
//! - 本番の版: main の新しい版が 24 時間 (設定) たっても本番に出ていない ([`super::watch_deploy`])
//! - HubSpot のワークフロー (成約 → 計上の取引): まだ見張らない (数え方を決めてから)
//!
//! トークンの値は、ログにもエラーの文にも出さない (状態の番号だけを出す)。

use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveDateTime, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use super::detect::BusinessCalendar;
use super::watch_cron::{last_due, read_schedule, Schedule};
use crate::audit::AuditDb;
use crate::bg_retry::BgTaskStatus;

/// 日本時間
fn jst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).expect("JST")
}

/// GitHub のトークン (読むだけ)。無ければ GitHub は「設定が無い」と出すだけ
pub const ENV_GITHUB_TOKEN: &str = "FLOW_GITHUB_READ_TOKEN";
/// 見張るリポジトリ (`持ち主/名前` をカンマ区切り)
pub const ENV_GITHUB_REPOS: &str = "FLOW_WATCH_GITHUB_REPOS";
/// 止めてあると分かっているもの。`名前=2026-12-20 理由` をカンマ区切り (日付と理由は無くてもよい)。
/// 名前は、ワークフローの `ファイル名` か `持ち主/名前:ファイル名`、心拍の名前、`mac`
pub const ENV_EXPECTED_OFF: &str = "FLOW_WATCH_EXPECTED_OFF";
/// 動くはずの時刻からこれだけ過ぎても動いていなければ止まっている (時間)
pub const ENV_GITHUB_GRACE_HOURS: &str = "FLOW_WATCH_GITHUB_GRACE_HOURS";
/// 定期でなく、別の所 (GAS など) から起動されるワークフロー。`ファイル名:時間` か `ファイル名:時間:平日` をカンマ区切り。
/// 起動の仕方を問わず、最後の実行からこの時間が空いたら止まっている
pub const ENV_GITHUB_DISPATCHED: &str = "FLOW_WATCH_GITHUB_DISPATCHED";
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

/// 定期の実行は大きく遅れる (真ん中が 7 時間ほどのものもある) ので、半日待つ
const DEFAULT_GITHUB_GRACE_HOURS: u32 = 12;
const DEFAULT_ACTIONS_MINUTES_ALERT: u32 = 1_400;
const DEFAULT_GITHUB_MAX_CALLS: u32 = 150;
const DEFAULT_GITHUB_API: &str = "https://api.github.com";
const DEFAULT_MAC_MAX_HOURS: u32 = 26;
/// GitHub の 1 回の呼び出しの時間の上限
const GITHUB_TIMEOUT: Duration = Duration::from_secs(10);
/// GitHub を 1 回読む全体の時間の上限 (朝の知らせを遅らせない)
pub const GITHUB_BUDGET: Duration = Duration::from_secs(60);
/// 読み取りに失敗したあと、読み直すまでの時間
const GITHUB_RETRY: chrono::Duration = chrono::Duration::minutes(10);
/// 朝の知らせに使ってよい、GitHub の結果の古さ
pub const FRESH_FOR_NOTICE: chrono::Duration = chrono::Duration::hours(3);
/// 管理者の画面に使ってよい古さ (その日のうちに 1 回読む)
pub const FRESH_FOR_SCREEN: chrono::Duration = chrono::Duration::hours(24);
/// 1 回の実行の長さの上限 (分)。記録が後から変わって何日分にもなるのを防ぐ (GitHub の 1 つの仕事の上限は 6 時間)
const MAX_RUN_MINUTES: u32 = 360;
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
    /// 無料の枠が切れて動いていない (仕事が 1 つも始まらずに落ちている)
    QuotaOut,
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
pub(super) fn days_since(from: DateTime<FixedOffset>, now: DateTime<FixedOffset>) -> u32 {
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
    pub dispatched: Vec<Interval>,
    pub grace_hours: u32,
    pub minutes_alert: u32,
    pub max_calls: u32,
    pub api: String,
}

impl std::fmt::Debug for GithubConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GithubConfig")
            .field("repos", &self.repos)
            .field("grace_hours", &self.grace_hours)
            .finish_non_exhaustive()
    }
}

/// これだけ空いたら止まっている、という間隔 (`名前:時間` か `名前:時間:平日`)
#[derive(Debug, Clone, PartialEq)]
pub struct Interval {
    pub name: String,
    pub hours: u32,
    /// 土日と、決まりの表の休みの日を時間に数えない
    pub weekdays: bool,
}

impl Interval {
    /// `名前:時間:平日` を読む。時間が無い・読めなければ `default`
    pub fn parse(item: &str, default: u32) -> Option<Self> {
        let item = item.trim();
        let (item, weekdays) = match item.strip_suffix(":平日") {
            Some(i) => (i, true),
            None => (item, false),
        };
        let (name, hours) = match item.rsplit_once(':') {
            Some((n, h)) => (
                n.trim(),
                h.trim()
                    .parse()
                    .ok()
                    .filter(|h| (1..=24 * 31).contains(h))
                    .unwrap_or(default),
            ),
            None => (item, default),
        };
        (!name.is_empty()).then(|| Self {
            name: name.to_string(),
            hours,
            weekdays,
        })
    }

    /// `last` から `now` までが、この間隔を (`slack` 時間のゆとりを足して) 超えたか
    fn over(
        &self,
        last: DateTime<FixedOffset>,
        now: DateTime<FixedOffset>,
        slack: i64,
        cal: &BusinessCalendar,
    ) -> bool {
        let gone = if self.weekdays {
            weekday_time(last, now, cal)
        } else {
            now - last
        };
        gone > chrono::Duration::hours(i64::from(self.hours) + slack)
    }

    fn label(&self) -> String {
        format!(
            "{}{} 時間",
            if self.weekdays { "平日の " } else { "" },
            self.hours
        )
    }
}

/// `from` から `to` までのうち、営業日の分の時間
fn weekday_time(
    from: DateTime<FixedOffset>,
    to: DateTime<FixedOffset>,
    cal: &BusinessCalendar,
) -> chrono::Duration {
    let (from, to) = (from.with_timezone(&jst()), to.with_timezone(&jst()));
    let midnight = |d: NaiveDate| {
        jst()
            .from_local_datetime(&d.and_hms_opt(0, 0, 0).expect("0 時"))
            .single()
            .expect("JST は一意")
    };
    let mut sum = chrono::Duration::zero();
    // 長く止まっているものは、400 日で打ち切っても間隔を超えることに変わりはない
    let mut d = from
        .date_naive()
        .max(to.date_naive() - chrono::Duration::days(400));
    while d <= to.date_naive() {
        let next = d + chrono::Duration::days(1);
        if cal.is_business_day(d) {
            sum += (to.min(midnight(next)) - from.max(midnight(d))).max(chrono::Duration::zero());
        }
        d = next;
    }
    sum
}

/// 止めてあると分かっているもの 1 つ
#[derive(Debug, Clone, PartialEq)]
pub struct Off {
    pub key: String,
    /// 止めた日と理由 (人が書いたまま)
    pub why: String,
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
    pub heartbeats: Vec<Interval>,
    /// 止めてあると分かっているもの
    pub off: Vec<Off>,
}

impl WatchConfig {
    /// 止めてあると書いてあれば、その補足
    fn off(&self, keys: &[&str]) -> Option<String> {
        self.off
            .iter()
            .find(|o| keys.contains(&o.key.as_str()))
            .map(|o| {
                if o.why.is_empty() {
                    "止めてあります（理由は書かれていません）".to_string()
                } else {
                    format!("止めてあります（{}）", o.why)
                }
            })
    }
}

fn list(v: Option<String>) -> Vec<String> {
    v.unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

pub(super) fn num(v: Option<String>, default: u32, range: std::ops::RangeInclusive<u32>) -> u32 {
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
                dispatched: list(get(ENV_GITHUB_DISPATCHED))
                    .iter()
                    .filter_map(|i| Interval::parse(i, super::heartbeat::DEFAULT_MAX_HOURS))
                    .collect(),
                grace_hours: num(
                    get(ENV_GITHUB_GRACE_HOURS),
                    DEFAULT_GITHUB_GRACE_HOURS,
                    1..=48,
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
            off: list(get(ENV_EXPECTED_OFF))
                .iter()
                .map(|i| match i.split_once('=') {
                    Some((k, why)) => Off {
                        key: k.trim().into(),
                        why: why.trim().into(),
                    },
                    None => Off {
                        key: i.clone(),
                        why: String::new(),
                    },
                })
                .collect(),
        }
    }
}

/// `持ち主/名前` の形か (英数字・`-`・`_`・`.` だけ)
pub(crate) fn valid_repo(r: &str) -> bool {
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

/// 朝の知らせ (DM) が届かなかった宛先の行の名前。オーナーの知らせには別の欄で書くので、この表だけに出す
pub const NOTICE_RECIPIENTS: &str = "朝の知らせの宛先";

/// 前日の確認のまとめ (営業日の朝の Slack の 1 通) の行の名前。続けて失敗した回数でなく、どの日の 1 通がどうなったかを書く
pub const MAEKAKU_MORNING: &str = "前日の確認のまとめ（朝の Slack の 1 通）";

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
            if task.name == NOTICE_RECIPIENTS {
                let missed = task.failures > 0;
                return WatchRow {
                    source: "HR_HR".into(),
                    name: task.name.clone(),
                    state: if missed {
                        WatchState::Failed
                    } else {
                        WatchState::Ok
                    },
                    last_at: None,
                    stopped_days: None,
                    note: if missed {
                        task.detail.clone()
                    } else {
                        "最後の知らせで、届かなかった人はいません".into()
                    },
                };
            }
            if task.name == MAEKAKU_MORNING {
                let bad = task.failures > 0;
                return WatchRow {
                    source: "HR_HR".into(),
                    name: task.name.clone(),
                    state: if bad {
                        WatchState::Failed
                    } else {
                        WatchState::Ok
                    },
                    last_at: t(&task.last_ok_at).map(iso),
                    stopped_days: None,
                    note: if task.detail.is_empty() {
                        "送る日の 1 通が出たかを、送った記録で見ています".into()
                    } else {
                        task.detail.clone()
                    },
                };
            }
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
                    "stuck" if !task.detail.is_empty() => task.detail.clone(),
                    "stuck" => format!("{} 回続けて失敗しています", task.failures),
                    "retrying" => "起動時の読み取りに失敗して、やり直しています".into(),
                    _ => "起動時の読み取りが済んだかだけを見ています".into(),
                },
            }
        })
        .collect()
}

/// 届いた心拍 1 つ
#[derive(Debug, Clone, PartialEq)]
pub struct Beat {
    pub name: String,
    pub at: DateTime<FixedOffset>,
    /// 記録から読んだもの (この起動ではまだ届いていない)。記録は 6 時間おきなので、その分だけ古いことがある
    pub stored: bool,
}

/// GAS の心拍。`beats` は記録を読めなければ None (この起動で届いた分だけが分かるときは Some)
pub fn heartbeat_rows(
    cfg: &WatchConfig,
    beats: &[Beat],
    records_read: bool,
    now: DateTime<FixedOffset>,
    cal: &BusinessCalendar,
) -> Vec<WatchRow> {
    let row =
        |name: &str, state, last: Option<DateTime<FixedOffset>>, days, note: String| WatchRow {
            source: "GAS".into(),
            name: name.into(),
            state,
            last_at: last.map(iso),
            stopped_days: days,
            note,
        };
    if cfg.heartbeats.is_empty() {
        return vec![row(
            "心拍",
            WatchState::NotConfigured,
            None,
            None,
            "見張る名前が設定されていません（GAS に心拍の 1 行を足してから設定します）".into(),
        )];
    }
    cfg.heartbeats
        .iter()
        .map(|c| {
            let beat = beats.iter().find(|b| b.name == c.name);
            if let Some(why) = cfg.off(&[&c.name]) {
                return row(
                    &c.name,
                    WatchState::ExpectedOff,
                    beat.map(|b| b.at),
                    None,
                    why,
                );
            }
            match beat {
                Some(b) => {
                    let slack = if b.stored {
                        super::heartbeat::WRITE_EVERY.num_hours()
                    } else {
                        0
                    };
                    if c.over(b.at, now, slack, cal) {
                        row(
                            &c.name,
                            WatchState::Stopped,
                            Some(b.at),
                            Some(days_since(b.at, now)),
                            format!("{}より長く心拍がありません", c.label()),
                        )
                    } else {
                        row(&c.name, WatchState::Ok, Some(b.at), None, String::new())
                    }
                }
                None if records_read => row(
                    &c.name,
                    WatchState::NotConfigured,
                    None,
                    None,
                    "心拍がまだ一度も届いていません（GAS に 1 行を足してから見張れます）".into(),
                ),
                None => row(
                    &c.name,
                    WatchState::Unseen,
                    None,
                    None,
                    "心拍の記録を読めませんでした".into(),
                ),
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
            "見るシートが設定されていないので、見張っていません".into(),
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

/// 最後の実行
#[derive(Debug, Clone, PartialEq)]
pub struct LastRun {
    pub at: DateTime<FixedOffset>,
    /// 結果 (`success`・`failure` など。動いている途中なら None)
    pub conclusion: Option<String>,
    /// 仕事が 1 つも始まらずに落ちた (無料の枠切れ)
    pub not_started: bool,
}

/// GitHub のワークフロー 1 つ
#[derive(Debug, Clone, PartialEq)]
pub struct Workflow {
    pub repo: String,
    pub name: String,
    /// `.github/workflows/xxx.yml` のファイル名
    pub file: String,
    /// GitHub の `state` (`active`・`disabled_manually` など)
    pub state: String,
    pub created_at: Option<DateTime<FixedOffset>>,
    pub schedule: Schedule,
    pub last: Option<LastRun>,
    /// 最後に本当に動いた (仕事が始まった) 時刻
    pub last_real: Option<DateTime<FixedOffset>>,
    /// 最後に成功した時刻
    pub last_success: Option<DateTime<FixedOffset>>,
    /// 枠切れで落ち始めた時刻
    pub quota_since: Option<DateTime<FixedOffset>>,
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

impl GithubSnap {
    /// 何も読めなかった (少し後で読み直す)
    fn nothing(&self) -> bool {
        self.workflows.is_empty() && !self.errors.is_empty()
    }
}

pub(super) fn md(t: DateTime<FixedOffset>) -> String {
    t.with_timezone(&jst()).format("%m/%d %H:%M").to_string()
}

/// ワークフロー 1 つの状態 (状態, 最後の時刻, 日数, 補足)
fn judge(
    cfg: &WatchConfig,
    g: &GithubConfig,
    w: &Workflow,
    now: DateTime<FixedOffset>,
    cal: &BusinessCalendar,
) -> (
    WatchState,
    Option<DateTime<FixedOffset>>,
    Option<u32>,
    String,
) {
    let last_at = w.last.as_ref().map(|l| l.at);
    let key = format!("{}:{}", w.repo, w.file);
    if let Some(why) = cfg.off(&[&w.file, &key]) {
        return (WatchState::ExpectedOff, last_at, None, why);
    }
    let days = |t: Option<DateTime<FixedOffset>>| t.map(|t| days_since(t, now));
    let interval = g
        .dispatched
        .iter()
        .find(|i| i.name == w.file || i.name == key);
    if w.state != "active" && w.state != "disabled_inactivity" {
        return (
            WatchState::ExpectedOff,
            last_at,
            None,
            "GitHub の画面で止めてあります".into(),
        );
    }
    // コメントにして止めた後で GitHub が自動で止めたものも、人が止めたもの
    if w.schedule.crons.is_empty() && interval.is_none() {
        return (
            WatchState::ExpectedOff,
            last_at,
            None,
            "定期の設定をコメントにして止めてあります".into(),
        );
    }
    // 60 日動きが無いと GitHub が自動で止める。だれも止めていないので「止まっている」
    if w.state == "disabled_inactivity" {
        return (
            WatchState::Stopped,
            last_at,
            days(last_at),
            "GitHub が自動で止めました（60 日動きが無いため）".into(),
        );
    }
    let due = match last_due(
        &w.schedule.crons,
        (now - chrono::Duration::hours(i64::from(g.grace_hours))).to_utc(),
    ) {
        Ok(d) => d.map(|d| d.with_timezone(&jst())),
        Err(()) => {
            return (
                WatchState::Unseen,
                last_at,
                None,
                "定期の設定（cron）を読めませんでした".into(),
            )
        }
    };
    let Some(last) = &w.last else {
        return match due {
            Some(d) if w.created_at.is_some_and(|c| c < d) => (
                WatchState::Stopped,
                None,
                days(w.created_at),
                format!("{} に動くはずでしたが、一度も動いていません", md(d)),
            ),
            _ => (WatchState::Ok, None, None, "まだ最初の実行の前です".into()),
        };
    };
    if let Some(d) = due.filter(|d| last.at < *d) {
        return (
            WatchState::Stopped,
            last_at,
            days(last_at),
            format!("{} に動くはずでしたが、動いていません", md(d)),
        );
    }
    if let Some(i) = interval.filter(|i| due.is_none() && i.over(last.at, now, 0, cal)) {
        return (
            WatchState::Stopped,
            last_at,
            days(last_at),
            format!("{}より長く動いていません", i.label()),
        );
    }
    if last.not_started {
        let since = w
            .quota_since
            .map(|t| format!("{} から、", md(t)))
            .unwrap_or_default();
        return (
            WatchState::QuotaOut,
            w.last_real,
            days(w.last_real),
            format!("{since}仕事が 1 つも始まらずに落ちています"),
        );
    }
    let failed = match last.conclusion.as_deref() {
        Some("failure" | "timed_out" | "startup_failure") => true,
        // 1 回の取り消しはよくあるので、動くはずの回に成功が 1 つも無いときだけ
        Some("cancelled") => w
            .last_success
            .is_none_or(|s| due.map_or(now - s > chrono::Duration::days(2), |d| s < d)),
        _ => false,
    };
    if failed {
        return (
            WatchState::Failed,
            last_at,
            days(w.last_success),
            match w.last_success {
                Some(s) => format!("最後に成功したのは {}", md(s)),
                None => "成功した記録がありません".into(),
            },
        );
    }
    (WatchState::Ok, last_at, None, String::new())
}

/// GitHub Actions の行。`snap` は使ってよい新しさのものだけ (古ければ None)
pub fn github_rows(
    cfg: &WatchConfig,
    snap: Option<&GithubSnap>,
    now: DateTime<FixedOffset>,
    cal: &BusinessCalendar,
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
            "見るリポジトリが設定されていないので、見張っていません".into()
        } else {
            "GitHub を読む鍵が設定されていないので、見張っていません".into()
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
            "今日の分をまだ読めていません".into(),
        )];
    };
    let mut out: Vec<WatchRow> = s
        .errors
        .iter()
        .map(|(repo, why)| row(repo.clone(), WatchState::Unseen, None, None, why.clone()))
        .collect();
    out.extend(s.workflows.iter().map(|w| {
        let (state, last, days, note) = judge(cfg, g, w, now, cal);
        row(
            format!("{} {}", w.repo, w.name),
            state,
            last.map(iso),
            days,
            note,
        )
    }));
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
        let text = self.text(path, "application/vnd.github+json").await?;
        serde_json::from_str(&text).map_err(|_| "GitHub の応答を読めませんでした".to_string())
    }

    /// 実行の一覧の 1 件目
    async fn first_run(
        &mut self,
        repo: &str,
        id: u64,
        query: &str,
    ) -> Result<Option<Value>, String> {
        let v = self
            .get(&format!(
                "/repos/{repo}/actions/workflows/{id}/runs?{query}per_page=1"
            ))
            .await?;
        Ok(v["workflow_runs"].get(0).cloned())
    }

    /// 仕事が 1 つも始まらずに落ちた実行か (始まる前に取り消された実行は、人や重なりの整理によるので数えない。
    /// 飛ばした仕事は数えない。仕事の一覧が空なら、枠切れとは決めない)
    async fn not_started(&mut self, repo: &str, run: &Value) -> Result<bool, String> {
        if !matches!(
            run["conclusion"].as_str(),
            Some("failure" | "startup_failure")
        ) {
            return Ok(false);
        }
        let Some(id) = run["id"].as_u64() else {
            return Ok(false);
        };
        let v = self
            .get(&format!(
                "/repos/{repo}/actions/runs/{id}/jobs?per_page=100"
            ))
            .await?;
        let jobs: Vec<&Value> = v["jobs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|j| j["conclusion"] != "skipped")
            .collect();
        Ok(!jobs.is_empty()
            && jobs
                .iter()
                .all(|j| j["steps"].as_array().is_none_or(Vec::is_empty)))
    }

    /// 枠切れで落ち始めた実行と、その前の最後に本当に動いた時刻を探す。
    /// 最後の成功より後の実行は「動いて失敗 → 枠切れ」の順に並ぶとみて、境目を半分ずつ絞る
    async fn quota_edge(
        &mut self,
        repo: &str,
        id: u64,
        query: &str,
        success: Option<DateTime<FixedOffset>>,
    ) -> Result<(Option<DateTime<FixedOffset>>, Option<DateTime<FixedOffset>>), String> {
        let from = success
            .map(|s| format!("created=%3E{}&", s.to_utc().format("%Y-%m-%dT%H:%M:%SZ")))
            .unwrap_or_default();
        let v = self
            .get(&format!(
                "/repos/{repo}/actions/workflows/{id}/runs?{query}{from}per_page=100"
            ))
            .await?;
        let mut runs: Vec<Value> = v["workflow_runs"].as_array().cloned().unwrap_or_default();
        // 100 件より多いときは、一番古い実行がすでに枠切れなら、始まりは分からない
        let cut = v["total_count"].as_u64().unwrap_or(0) > runs.len() as u64;
        // 取り消された実行は、枠切れかどうかの手がかりにならない
        runs.retain(|r| r["conclusion"] != "cancelled");
        runs.reverse();
        let (mut lo, mut hi) = (0, runs.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.not_started(repo, &runs[mid]).await? {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        let at = |i: usize| runs.get(i).and_then(|r| time_of(r, "created_at"));
        let since = if lo == 0 && cut { None } else { at(lo) };
        let real = lo.checked_sub(1).and_then(at).or(success);
        Ok((since, real))
    }

    async fn text(&mut self, path: &str, accept: &str) -> Result<String, String> {
        if self.calls >= self.cfg.max_calls || tokio::time::Instant::now() >= self.deadline {
            return Err("limit".into());
        }
        self.calls += 1;
        let url = format!("{}{}", self.cfg.api.trim_end_matches('/'), path);
        let res = self
            .http
            .get(&url)
            .bearer_auth(&self.cfg.token)
            .header("Accept", accept)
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
        res.text()
            .await
            .map_err(|_| "GitHub の応答を読めませんでした".to_string())
    }
}

pub(super) fn time_of(v: &Value, key: &str) -> Option<DateTime<FixedOffset>> {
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
    (((secs + 59) / 60) as u32).min(MAX_RUN_MINUTES)
}

/// ワークフロー 1 つを読む。定期で動かず、止めた跡も無く、見張る設定も無いものは None
async fn read_workflow(gh: &mut Gh<'_>, repo: &str, w: &Value) -> Result<Option<Workflow>, String> {
    let text = |k: &str| w[k].as_str().unwrap_or_default().to_string();
    let Some(id) = w["id"].as_u64() else {
        return Ok(None);
    };
    let path = text("path");
    let mut out = Workflow {
        repo: repo.to_string(),
        name: text("name"),
        file: path.rsplit('/').next().unwrap_or_default().to_string(),
        state: text("state"),
        created_at: time_of(w, "created_at"),
        schedule: Schedule::default(),
        last: None,
        last_real: None,
        last_success: None,
        quota_since: None,
    };
    if out.state != "active" && out.state != "disabled_inactivity" {
        return Ok(Some(out));
    }
    let key = format!("{repo}:{}", out.file);
    let dispatched = gh
        .cfg
        .dispatched
        .iter()
        .any(|i| i.name == out.file || i.name == key);
    // GitHub が自動で作る項目 (`dynamic/...`) には yml が無い
    if !path.starts_with(".github/workflows/") {
        return Ok(None);
    }
    let yml = gh
        .text(
            &format!("/repos/{repo}/contents/{path}"),
            "application/vnd.github.raw+json",
        )
        .await;
    out.schedule = match yml {
        Ok(y) => read_schedule(&y),
        // 消したワークフローも、実行が残っていれば一覧に出る
        Err(e) if e.contains("HTTP 404") && !dispatched => return Ok(None),
        Err(_) if dispatched => Schedule::default(),
        // "limit" は、そのまま返す (ほかのワークフローを読むのもやめる)
        Err(e) if e == "limit" => return Err(e),
        Err(e) => return Err(format!("定期の設定を読めませんでした。{e}")),
    };
    if out.schedule.crons.is_empty() && !dispatched {
        return Ok(out.schedule.commented.then_some(out));
    }
    // 定期のものは定期の実行だけを見る (人が手で動かした回で「動いている」としない)
    let query = if out.schedule.crons.is_empty() {
        ""
    } else {
        "event=schedule&"
    };
    let Some(run) = gh.first_run(repo, id, query).await? else {
        return Ok(Some(out));
    };
    let Some(at) = time_of(&run, "created_at") else {
        return Ok(Some(out));
    };
    let conclusion = run["conclusion"].as_str().map(str::to_string);
    out.last_success = if conclusion.as_deref() == Some("success") {
        Some(at)
    } else {
        gh.first_run(repo, id, &format!("{query}status=success&"))
            .await?
            .and_then(|r| time_of(&r, "created_at"))
    };
    let not_started = gh.not_started(repo, &run).await?;
    if not_started {
        (out.quota_since, out.last_real) = gh.quota_edge(repo, id, query, out.last_success).await?;
    }
    out.last = Some(LastRun {
        at,
        conclusion,
        not_started,
    });
    Ok(Some(out))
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
            match read_workflow(&mut gh, repo, w).await {
                Ok(Some(w)) => snap.workflows.push(w),
                Ok(None) => {}
                Err(e) => {
                    let stop = e == "limit";
                    let name = w["name"].as_str().unwrap_or_default();
                    note_error(&mut snap, &format!("{repo} {name}"), e);
                    if stop {
                        break;
                    }
                }
            }
        }
        if !private {
            continue;
        }
        // 非公開リポジトリのその月の実行時間 (1 回ごとに 1 分に切り上げて足す)
        for page in 1..=10u32 {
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
            // この絞り方で GitHub が返すのは 1,000 件まで
            snap.partial |= page == 10;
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
    /// 最後に**読み終えた**結果
    github: Option<GithubSnap>,
    /// 最後に読み始めた時刻 (失敗が続くとき、続けて読まない)
    tried: Option<DateTime<FixedOffset>>,
    mac: Option<(DateTime<FixedOffset>, Result<String, String>)>,
}

static CACHE: Mutex<Cache> = Mutex::new(Cache {
    github: None,
    tried: None,
    mac: None,
});
/// GitHub を同時に 2 つ読まない
static READING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn cache<R>(f: impl FnOnce(&mut Cache) -> R) -> R {
    let mut g = CACHE.lock().unwrap_or_else(|p| p.into_inner());
    f(&mut g)
}

/// 使ってよい新しさ (同じ日に読み、`fresh` より古くない) の結果
fn usable(now: DateTime<FixedOffset>, fresh: chrono::Duration) -> Option<GithubSnap> {
    let day = |t: DateTime<FixedOffset>| t.with_timezone(&jst()).date_naive();
    cache(|c| c.github.clone()).filter(|s| day(s.read_at) == day(now) && now - s.read_at <= fresh)
}

/// GitHub の結果。使える結果が無ければ読む。読む処理は要求と切り離し、画面を閉じても最後まで読む
async fn github_snap(
    cfg: &GithubConfig,
    now: DateTime<FixedOffset>,
    fresh: chrono::Duration,
) -> Option<GithubSnap> {
    let good = |now, fresh| usable(now, fresh).filter(|s| !s.nothing());
    if let Some(s) = good(now, fresh) {
        return Some(s);
    }
    let cfg = cfg.clone();
    let read = tokio::spawn(async move {
        let _one = READING.lock().await;
        let soon = cache(|c| c.tried.is_some_and(|t| now - t < GITHUB_RETRY));
        if good(now, fresh).is_some() || soon {
            return;
        }
        cache(|c| c.tried = Some(now));
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_default();
        let snap = read_github(&http, &cfg, now).await;
        tracing::info!(
            workflows = snap.workflows.len(),
            errors = snap.errors.len(),
            minutes = snap.minutes,
            partial = snap.partial,
            "土台の止まりの見張り: GitHub を読みました"
        );
        cache(|c| c.github = Some(snap));
    });
    let _ = tokio::time::timeout(GITHUB_BUDGET + GITHUB_TIMEOUT, read).await;
    // 前の日・古い結果は、今日のものとして出さない
    usable(now, fresh)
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
/// `fresh` は使ってよい GitHub の結果の古さ ([`FRESH_FOR_NOTICE`]・[`FRESH_FOR_SCREEN`])
pub async fn check(
    audit: Option<&AuditDb>,
    now: DateTime<FixedOffset>,
    owner: bool,
    fresh: chrono::Duration,
) -> WatchResponse {
    let cfg = WatchConfig::from_env();
    let github = async {
        match cfg.github.as_ref() {
            Some(g) => github_snap(g, now, fresh).await,
            None => None,
        }
    };
    let mac = async {
        match (owner, cfg.mac.as_ref()) {
            (true, Some(m)) if cfg.off(&["mac"]).is_none() => Some(read_mac(m, now).await),
            _ => None,
        }
    };
    let beats = async {
        if cfg.heartbeats.is_empty() {
            (Vec::new(), true)
        } else {
            super::heartbeat::latest(audit).await
        }
    };
    let cal = async {
        let s = super::worker::FlowState::global().settings(audit).await;
        let (days, yearly) = super::worker::FlowState::effective(&s).holiday_set();
        BusinessCalendar::new(days, yearly)
    };
    let deploy = super::watch_deploy::check(now);
    let (github, mac, (beats, records_read), cal, deploy) =
        tokio::join!(github, mac, beats, cal, deploy);
    compose(
        &cfg,
        &Seen {
            tasks: crate::bg_retry::snapshot(),
            beats,
            records_read,
            github,
            mac,
            deploy,
        },
        owner,
        now,
        &cal,
    )
}

/// 見張りが読んだもの
#[derive(Default)]
pub struct Seen {
    pub tasks: Vec<BgTaskStatus>,
    pub beats: Vec<Beat>,
    /// 心拍の記録を読めたか
    pub records_read: bool,
    pub github: Option<GithubSnap>,
    pub mac: Option<Result<String, String>>,
    /// 本番の版が古いときの行
    pub deploy: Option<WatchRow>,
}

/// 読んだものから応答を組み立てる (純粋な計算)
pub fn compose(
    cfg: &WatchConfig,
    seen: &Seen,
    owner: bool,
    now: DateTime<FixedOffset>,
    cal: &BusinessCalendar,
) -> WatchResponse {
    let mut rows = bg_rows(&seen.tasks, now);
    rows.extend(seen.deploy.clone());
    let mut hidden = 0;
    if owner {
        let mut m = mac_row(cfg.mac.as_ref(), seen.mac.as_ref(), now);
        if let Some(why) = cfg.off(&["mac"]) {
            m.state = WatchState::ExpectedOff;
            m.note = why;
        }
        rows.push(m);
    } else {
        hidden += 1;
    }
    let github = seen.github.as_ref();
    rows.extend(heartbeat_rows(
        cfg,
        &seen.beats,
        seen.records_read,
        now,
        cal,
    ));
    rows.extend(github_rows(cfg, github, now, cal));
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
