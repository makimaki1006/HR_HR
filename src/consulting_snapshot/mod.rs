//! 納品管理パイプラインの取引の応募数・面接数・採用数などを、日ごとの台帳に積む
//! (非公開リポジトリの GitHub Actions `consulting_snapshot_daily.yml` → `collect_snapshot.py` から移したもの)。
//!
//! HubSpot の取引は応募数などを 1 つの項目で持ち、更新のたびに上書きされる。その日の値はここで積まないと
//! 後から取り直せない。保存先は 台帳の Turso (Actions と同じ DB) の `consulting_snapshot` 表で、Python と同じ表・同じ形。
//!
//! - `CONSULTING_SNAPSHOT_ENABLED=1` のときだけ動く。既定は数えるだけ (`CONSULTING_SNAPSHOT_MODE=live` で書く)。
//! - 毎日 4:30 (日本時間) に 1 回、その日の日付で書く (これまでの Actions は毎日未明に動き、その日の日付で書いていた)。
//!   逃したらその日の 23:50 まで取り戻す。日付をまたいだら書かない。
//! - 前回うまくいった時刻は台帳の `_meta` にある。その日のうちに済んでいれば (Actions の未明の実行を含む) 流さない。
//! - HubSpot が 0 件・稼働中の取引が大きく減った数・ふだんより多い行を返したら、書かずに失敗にする。
//! - 書く設定のときに、6:00 を過ぎてもその日の分が済んでいなければ、コンサルKPI の画面に知らせる。
//!   その日に 3 回失敗して自動で試すのをやめたときも知らせる。
//!   設定が足りない・台帳を 3 回続けて読めないときは「確かめられない」と出す (1 回の失敗では出さない)。
//! - 単一インスタンス前提。

pub mod ledger;
pub mod run;
pub mod stages;

use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, NaiveTime, TimeZone, Utc};
use serde_json::{json, Value};

use self::ledger::Scope;
use self::run::{jst, now_jst, Options};

#[derive(Clone, Debug)]
pub struct Config {
    pub live: bool,
    pub turso_url: String,
    pub turso_token: String,
}

fn val(k: &str) -> Option<String> {
    std::env::var(k)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

impl Config {
    /// `CONSULTING_SNAPSHOT_ENABLED=1` でなければ `Ok(None)`
    pub fn from_env() -> Result<Option<Self>, String> {
        if val("CONSULTING_SNAPSHOT_ENABLED").as_deref() != Some("1") {
            return Ok(None);
        }
        Self::read().map(Some)
    }

    /// 有効かどうかを見ずに読む (CLI 用)
    pub fn read() -> Result<Self, String> {
        let (Some(turso_url), Some(turso_token)) =
            (val("TURSO_RECLOG_URL"), val("TURSO_RECLOG_TOKEN"))
        else {
            return Err("TURSO_RECLOG_URL / TURSO_RECLOG_TOKEN が未設定".into());
        };
        Ok(Self {
            live: val("CONSULTING_SNAPSHOT_MODE").as_deref() == Some("live"),
            turso_url,
            turso_token,
        })
    }
}

/// 毎日の時刻。これまでの Actions は毎日未明に動き、その日の日付で書いていた (9/20 以降の全部)。
/// 日付の意味をそろえるため、朝 4:30 に動き、その日の日付で書く。
const AT: (u32, u32) = (4, 30);
/// 取り戻す最後の時刻 (日付をまたいだら書かない)
const UNTIL: (u32, u32) = (23, 50);
/// この時刻を過ぎてもその日の分が済んでいなければ、画面に止まりとして出す
const LATE_AFTER: (u32, u32) = (6, 0);
const RETRY_AFTER: Duration = Duration::from_secs(15 * 60);
const MAX_ATTEMPTS: u32 = 3;
/// 前回の時刻を読み直す間隔 (画面の知らせのため)
const REFRESH_LAST_RUN: Duration = Duration::from_secs(60 * 60);
/// 台帳を読めなかったときに読み直すまでの間隔
const REFRESH_AFTER_FAILURE: Duration = Duration::from_secs(5 * 60);
/// 続けてこの回数読めなかったら、画面に「確かめられない」と出す (1 回の失敗では出さない)
const READ_FAILURES_TO_SHOW: u32 = 3;
/// 定時の便で 1 回に書く行の上限。ふだんは 0〜150 行。超えたら取り違えを疑って書かない
pub const DAILY_MAX_ROWS: usize = 500;

fn hm(h: u32, m: u32) -> NaiveTime {
    NaiveTime::from_hms_opt(h, m, 0).expect("時刻")
}

fn jst_at(d: NaiveDate, t: (u32, u32)) -> DateTime<Utc> {
    jst()
        .from_local_datetime(&d.and_time(hm(t.0, t.1)))
        .single()
        .expect("日本時間")
        .with_timezone(&Utc)
}

/// その日の分が済んでいるか (その日 (日本時間) のうちに 1 回済んでいれば済み。Actions の未明の実行も含める)
pub fn done_on(day: NaiveDate, last_run: Option<DateTime<Utc>>) -> bool {
    last_run.is_some_and(|t| t >= jst_at(day, (0, 0)))
}

/// 止まっているか。6:00 を過ぎたら今日の分、それより前なら昨日の分が済んでいなければ止まり。
pub fn stalled(now: DateTime<Utc>, last_run: Option<DateTime<Utc>>) -> bool {
    let local = now.with_timezone(&jst());
    let today = local.date_naive();
    let day = if local.time() >= hm(LATE_AFTER.0, LATE_AFTER.1) {
        today
    } else {
        today - ChronoDuration::days(1)
    };
    !done_on(day, last_run)
}

/// 画面に出すための状態 (プロセスの中だけ)
#[derive(Default)]
struct Status {
    /// 有効にされている (`CONSULTING_SNAPSHOT_ENABLED=1`)
    enabled: bool,
    /// 書く設定 (`CONSULTING_SNAPSHOT_MODE=live`)。数えるだけの間は止まりを出さない
    live: bool,
    /// 台帳から読めた前回の時刻。まだ読めていなければ None
    known: bool,
    last_run: Option<DateTime<Utc>>,
    /// 確かめられない理由 (設定が足りない・台帳を読めない)。読めたら消す
    unknown: Option<String>,
    /// 最後の失敗 (時刻, 短い理由)
    failure: Option<(DateTime<Utc>, String)>,
    /// この日は 3 回失敗したので、自動ではもう試さない
    gave_up_on: Option<NaiveDate>,
}

static STATUS: Mutex<Status> = Mutex::new(Status {
    enabled: false,
    live: false,
    known: false,
    last_run: None,
    unknown: None,
    failure: None,
    gave_up_on: None,
});

fn status() -> std::sync::MutexGuard<'static, Status> {
    STATUS.lock().unwrap_or_else(|e| e.into_inner())
}

/// コンサルKPI の応答の `meta` に、台帳が止まっていないかを足す (`meta.ledger`)。
/// 有効にされていなければ足さない。数えるだけの間は止まりを出さない。
/// 設定が足りない・台帳を読めないときは「確かめられない」(`unknown`) を出す。
pub fn add_meta(meta: &mut serde_json::Map<String, Value>) {
    let st = status();
    if !st.enabled {
        return;
    }
    let fmt = |t: DateTime<Utc>| t.with_timezone(&jst()).format("%Y-%m-%d %H:%M").to_string();
    let unknown = st.unknown.clone();
    let now = Utc::now();
    let stopped = unknown.is_none() && st.live && st.known && stalled(now, st.last_run);
    let today = now.with_timezone(&jst()).date_naive();
    // 止まりとして見ている日が今日で、まだ書ける時刻か (当日のうちは「今日中に記録できなければ」と出す)
    let local = now.with_timezone(&jst());
    let today_open =
        local.time() >= hm(LATE_AFTER.0, LATE_AFTER.1) && local.time() < hm(UNTIL.0, UNTIL.1);
    // その日に 3 回失敗して、まだ済んでいない
    let gave_up =
        st.live && st.gave_up_on == Some(today) && !(st.known && done_on(today, st.last_run));
    // 前回うまくいった後の失敗だけを出す
    let failure = st
        .failure
        .as_ref()
        .filter(|_| st.live)
        .filter(|(at, _)| st.last_run.is_none_or(|l| *at > l))
        .map(|(at, why)| json!({"at": fmt(*at), "reason": why}));
    meta.insert(
        "ledger".into(),
        json!({
            "stalled": stopped,
            "gave_up": gave_up,
            "today_open": today_open || (gave_up && local.time() < hm(UNTIL.0, UNTIL.1)),
            "unknown": unknown,
            "last_run": st.last_run.map(fmt),
            "failure": failure,
        }),
    );
}

/// 起動時に定時の周回を始める (`CONSULTING_SNAPSHOT_ENABLED=1` のときだけ)
pub fn spawn_worker() {
    let misconfigured = |why: &str| {
        let mut st = status();
        st.enabled = true;
        st.unknown = Some("設定が足りません".into());
        tracing::warn!("consulting snapshot: {why}");
    };
    let cfg = match Config::from_env() {
        Ok(Some(c)) => c,
        Ok(None) => return,
        Err(e) => {
            misconfigured(&format!("設定が足りないため起動しません: {e}"));
            return;
        }
    };
    let Some(token) = val("HUBSPOT_ACCESS_TOKEN") else {
        misconfigured("HUBSPOT_ACCESS_TOKEN が未設定のため起動しません");
        return;
    };
    let hubspot = match crate::sales_kpi_sync::fetch::hubspot_client(token) {
        Ok(c) => c,
        Err(e) => {
            misconfigured(&format!("HubSpot のクライアントを作れません: {e}"));
            return;
        }
    };
    {
        let mut st = status();
        st.enabled = true;
        st.live = cfg.live;
    }
    tracing::info!(
        live = cfg.live,
        "consulting snapshot: 日ごとの台帳を始めます"
    );
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(90)).await;
        let mut w = Worker::default();
        loop {
            w.tick(&cfg, &hubspot).await;
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
}

#[derive(Default)]
struct Worker {
    /// 次に前回の時刻を読む時刻
    next_refresh: Option<Instant>,
    /// 台帳を続けて読めなかった回数
    read_failures: u32,
    /// この起動で済ませた日 (dry でも同じ日に何度も流さない)
    done_day: Option<NaiveDate>,
    /// その日の失敗の回数と、最後に試した時刻
    failed: Option<(NaiveDate, u32, Instant)>,
}

impl Worker {
    /// 台帳の前回の時刻を読む。読めたら true
    async fn refresh(&mut self, cfg: &Config) -> bool {
        match run::read_last_run(&cfg.turso_url, &cfg.turso_token).await {
            Ok(t) => {
                let mut st = status();
                st.known = true;
                st.last_run = t;
                st.unknown = None;
                self.read_failures = 0;
                self.next_refresh = Some(Instant::now() + REFRESH_LAST_RUN);
                true
            }
            Err(e) => {
                self.read_failures += 1;
                tracing::warn!(error = %e, failures = self.read_failures, "consulting snapshot: 台帳の前回の時刻を読めません");
                // 1 回の失敗では画面に出さず、5 分後に読み直す。前に読めた時刻はそのまま使う
                if self.read_failures >= READ_FAILURES_TO_SHOW {
                    status().unknown = Some("台帳を読めません".into());
                }
                self.next_refresh = Some(Instant::now() + REFRESH_AFTER_FAILURE);
                false
            }
        }
    }

    async fn tick(&mut self, cfg: &Config, hubspot: &crate::hubspot::HubSpotClient) {
        if self.next_refresh.is_none_or(|t| Instant::now() >= t) {
            self.refresh(cfg).await;
        }
        let now = now_jst();
        let today = now.date_naive();
        let t = now.time();
        if t < hm(AT.0, AT.1) || t >= hm(UNTIL.0, UNTIL.1) || self.done_day == Some(today) {
            return;
        }
        let attempt = match self.failed {
            Some((d, n, at)) if d == today => {
                if n >= MAX_ATTEMPTS || at.elapsed() < RETRY_AFTER {
                    return;
                }
                n + 1
            }
            _ => 1,
        };
        // 台帳を読めなかったあとは、次に読み直す時刻 (5 分後) まで待つ
        if self.read_failures > 0 && self.next_refresh.is_some_and(|t| Instant::now() < t) {
            return;
        }
        // 流す直前に台帳を読み直し、Actions などが済ませていれば流さない。
        // 読めなかった回は書かずに次を待つ (済んだ日の行を今の値で上書きしないため。失敗の回数にも数えない)
        if !self.refresh(cfg).await {
            tracing::warn!("consulting snapshot: 書く前に台帳を読めないので、書かずに待ちます");
            return;
        }
        let last = status().last_run;
        if done_on(today, last) {
            tracing::info!("consulting snapshot: 今日の分は済んでいます");
            self.done_day = Some(today);
            return;
        }
        let opts = Options {
            live: cfg.live,
            scope: Scope::Writable,
            date: None,
            max_rows: DAILY_MAX_ROWS,
        };
        match run::run(hubspot, &cfg.turso_url, &cfg.turso_token, &opts).await {
            Ok(o) => {
                tracing::info!(
                    attempt,
                    written = o.written,
                    deals = o.deals,
                    rows = o.rows,
                    scope = %o.scope,
                    since_last_run_h = ?o.since_last_run_h,
                    stat = ?o.stat,
                    changed = ?o.changed_fields,
                    warnings = ?o.warnings,
                    hubspot_requests = o.hubspot_requests,
                    took_secs = o.took_secs,
                    "consulting snapshot: 完了"
                );
                if o.since_last_run_h.is_some_and(|h| h > 36.0) {
                    tracing::warn!(
                        since_last_run_h = ?o.since_last_run_h,
                        "consulting snapshot: 前回の実行から時間が空いています (空いた日の値はその日の日付では残りません)"
                    );
                }
                self.done_day = Some(today);
                self.failed = None;
                // 流した中で台帳を読めたので、「確かめられない」は消す
                self.read_failures = 0;
                let mut st = status();
                st.unknown = None;
                if o.written {
                    st.last_run = Some(Utc::now());
                    st.known = true;
                }
            }
            Err(e) => {
                tracing::warn!(attempt, error = %e, "consulting snapshot: 失敗");
                let mut st = status();
                st.failure = Some((Utc::now(), e.label()));
                if attempt >= MAX_ATTEMPTS {
                    tracing::warn!("consulting snapshot: 今日は 3 回失敗したので、自動ではもう試しません (再起動するともう一度試します)");
                    st.gave_up_on = Some(today);
                }
                self.failed = Some((today, attempt, Instant::now()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(d: &str, h: u32, m: u32) -> DateTime<Utc> {
        jst_at(NaiveDate::parse_from_str(d, "%Y-%m-%d").unwrap(), (h, m))
    }

    #[test]
    fn 止まりは_6時を過ぎた日の分が済んでいないとき() {
        // 12/24 の未明 (Actions) に済んだ
        let last = Some(at("2026-12-24", 4, 50));
        assert!(!stalled(at("2026-12-24", 7, 0), last));
        assert!(!stalled(at("2026-12-25", 5, 0), last)); // 12/25 の分はまだ待つ
        assert!(stalled(at("2026-12-25", 6, 0), last)); // 12/25 の分が済んでいない
        assert!(!done_on(
            NaiveDate::parse_from_str("2026-12-24", "%Y-%m-%d").unwrap(),
            Some(at("2026-12-23", 23, 59))
        ));
        assert!(stalled(at("2026-12-25", 10, 0), None));
    }
}
