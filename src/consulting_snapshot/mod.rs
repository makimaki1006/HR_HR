//! 納品管理パイプラインの取引の応募数・面接数・採用数などを、日ごとの台帳に積む
//! (非公開リポジトリの GitHub Actions `consulting_snapshot_daily.yml` → `collect_snapshot.py` から移したもの)。
//!
//! HubSpot の取引は応募数などを 1 つの項目で持ち、更新のたびに上書きされる。その日の値はここで積まないと
//! 後から取り直せない。保存先は 台帳の Turso (Actions と同じ DB) の `consulting_snapshot` 表で、Python と同じ表・同じ形。
//!
//! - `CONSULTING_SNAPSHOT_ENABLED=1` のときだけ動く。既定は数えるだけ (`CONSULTING_SNAPSHOT_MODE=live` で書く)。
//! - 毎日 22:00 (日本時間) に 1 回。逃したら 23:50 まで取り戻す。日付をまたいだら取り戻さない
//!   (snapshot_date が次の日になり、その日の値にならないため)。
//! - 前回うまくいった時刻は台帳の `_meta` にある。Actions の Python が先に済ませていれば流さない。
//! - 止まっているとき (最後に済んだのがその日の 21:00 より前のまま 23:50 を過ぎた) は、コンサルKPI の画面に知らせる。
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

/// 毎日の時刻
const AT: (u32, u32) = (22, 0);
/// 取り戻す最後の時刻
const UNTIL: (u32, u32) = (23, 50);
/// この時刻より後に済んでいれば、その日の分は済み (Actions が少し早く動いた分も含める)
const DONE_AFTER: (u32, u32) = (21, 0);
const RETRY_AFTER: Duration = Duration::from_secs(15 * 60);
const MAX_ATTEMPTS: u32 = 3;
/// 前回の時刻を読み直す間隔 (画面の知らせのため)
const REFRESH_LAST_RUN: Duration = Duration::from_secs(60 * 60);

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

/// その日の分が済んでいるか
pub fn done_on(day: NaiveDate, last_run: Option<DateTime<Utc>>) -> bool {
    last_run.is_some_and(|t| t >= jst_at(day, DONE_AFTER))
}

/// 止まっているか。取り戻しの時刻 (23:50) を過ぎた直近の日の分が済んでいなければ止まり。
pub fn stalled(now: DateTime<Utc>, last_run: Option<DateTime<Utc>>) -> bool {
    let local = now.with_timezone(&jst());
    let today = local.date_naive();
    let day = if local.time() >= hm(UNTIL.0, UNTIL.1) {
        today
    } else {
        today - ChronoDuration::days(1)
    };
    !done_on(day, last_run)
}

/// 画面に出すための状態 (プロセスの中だけ)
#[derive(Default)]
struct Status {
    running: bool,
    /// 台帳から読めた前回の時刻。まだ読めていなければ None
    known: bool,
    last_run: Option<DateTime<Utc>>,
    /// 最後の失敗 (時刻, 短い理由)
    failure: Option<(DateTime<Utc>, String)>,
}

static STATUS: Mutex<Status> = Mutex::new(Status {
    running: false,
    known: false,
    last_run: None,
    failure: None,
});

fn status() -> std::sync::MutexGuard<'static, Status> {
    STATUS.lock().unwrap_or_else(|e| e.into_inner())
}

/// コンサルKPI の応答の `meta` に、台帳が止まっているかを足す (`meta.ledger`)。
/// 周回が動いていない、または前回の時刻をまだ読めていなければ足さない。
pub fn add_meta(meta: &mut serde_json::Map<String, Value>) {
    let st = status();
    if !st.running || !st.known {
        return;
    }
    let stopped = stalled(Utc::now(), st.last_run);
    let fmt = |t: DateTime<Utc>| t.with_timezone(&jst()).format("%Y-%m-%d %H:%M").to_string();
    // 前回うまくいった後の失敗だけを出す
    let failure = st
        .failure
        .as_ref()
        .filter(|(at, _)| st.last_run.is_none_or(|l| *at > l))
        .map(|(at, why)| json!({"at": fmt(*at), "reason": why}));
    meta.insert(
        "ledger".into(),
        json!({
            "stalled": stopped,
            "last_run": st.last_run.map(fmt),
            "failure": failure,
        }),
    );
}

/// 起動時に定時の周回を始める (`CONSULTING_SNAPSHOT_ENABLED=1` のときだけ)
pub fn spawn_worker() {
    let cfg = match Config::from_env() {
        Ok(Some(c)) => c,
        Ok(None) => return,
        Err(e) => {
            tracing::warn!("consulting snapshot: 設定が足りないため起動しません: {e}");
            return;
        }
    };
    let Some(token) = val("HUBSPOT_ACCESS_TOKEN") else {
        tracing::warn!("consulting snapshot: HUBSPOT_ACCESS_TOKEN が未設定のため起動しません");
        return;
    };
    let hubspot = match crate::sales_kpi_sync::fetch::hubspot_client(token) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(error = %e, "consulting snapshot: HubSpot のクライアントを作れません");
            return;
        }
    };
    status().running = true;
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
    /// 前回の時刻を読んだ時刻
    refreshed: Option<Instant>,
    /// この起動で済ませた日 (dry でも同じ日に何度も流さない)
    done_day: Option<NaiveDate>,
    /// その日の失敗の回数と、最後に試した時刻
    failed: Option<(NaiveDate, u32, Instant)>,
}

impl Worker {
    async fn refresh(&mut self, cfg: &Config) {
        match run::read_last_run(&cfg.turso_url, &cfg.turso_token).await {
            Ok(t) => {
                let mut st = status();
                st.known = true;
                st.last_run = t;
                self.refreshed = Some(Instant::now());
            }
            Err(e) => {
                tracing::warn!(error = %e, "consulting snapshot: 台帳の前回の時刻を読めません");
                // 1 時間待たずに次の周回で読み直さないよう、時刻だけ進める
                self.refreshed = Some(Instant::now());
            }
        }
    }

    async fn tick(&mut self, cfg: &Config, hubspot: &crate::hubspot::HubSpotClient) {
        if self
            .refreshed
            .is_none_or(|t| t.elapsed() >= REFRESH_LAST_RUN)
        {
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
        // 流す直前に台帳を読み直し、Actions などが済ませていれば流さない
        self.refresh(cfg).await;
        let last = status().last_run;
        if done_on(today, last) {
            tracing::info!("consulting snapshot: 今日の分は済んでいます");
            self.done_day = Some(today);
            return;
        }
        let opts = Options {
            live: cfg.live,
            scope: Scope::Writable,
            date: Some(today.format("%Y-%m-%d").to_string()),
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
                if o.written {
                    let mut st = status();
                    st.last_run = Some(Utc::now());
                    st.known = true;
                }
            }
            Err(e) => {
                tracing::warn!(attempt, error = %e, "consulting snapshot: 失敗");
                status().failure = Some((Utc::now(), e.label()));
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
    fn 止まりは_23時50分を過ぎた日の分が済んでいないとき() {
        // 12/24 22:05 に済んだ
        let last = Some(at("2026-12-24", 22, 5));
        assert!(!stalled(at("2026-12-24", 23, 55), last));
        assert!(!stalled(at("2026-12-25", 23, 0), last)); // 12/25 の分はまだ取り戻せる
        assert!(stalled(at("2026-12-25", 23, 50), last)); // 12/25 の分が済まなかった
                                                          // 12/24 は 21:00 より前にしか済んでいない
        assert!(stalled(
            at("2026-12-24", 23, 55),
            Some(at("2026-12-24", 15, 0))
        ));
        assert!(stalled(at("2026-12-25", 10, 0), None));
    }
}
