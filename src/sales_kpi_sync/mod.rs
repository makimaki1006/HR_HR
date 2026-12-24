//! 営業KPI の日次同期 (シート `KPI営業_*` を作る)。
//!
//! 元は非公開リポジトリの GitHub Actions (`sales_kpi_daily.yml` → `scripts/sales_kpi/sync_daily.py`)。
//! Actions の無料枠が尽きて止まったため、HR_HR の中で同じ表を作る (2026-12-23)。
//! 画面 (`handlers::sales_kpi`) はこのシートを読む。数え方・列・並びは Python と同じにする。
//!
//! - 既定は止まっている。`SALES_KPI_SYNC_ENABLED=1` で定時に動き、`SALES_KPI_SYNC_MODE=live` のときだけ書く
//!   (それ以外は数えるだけで、書くはずだった行数をログに出す)。
//! - 定時: 平日と土曜の 6:30 (全部。架電は前日と当日)、平日の 18:00 (当日の架電と週次だけ)。日本時間。
//!   Python の Actions と同じ時刻。再起動・デプロイで時刻を逃したら、起動後に取り戻す
//!   (`KPI営業_取得条件` の取得時刻で済んだかを判断する)。
//! - 架電は、直近 14 日のうち取れていない日・途中の数のまま残った日も取り直す
//!   (`run::KADEN_REDO_DAYS`。`KPI営業_架電の取得` に日ごとの取得時刻を残す)。
//! - 1 つの枠は 15 分おきに 3 回まで試す。朝に 3 回失敗しても、18 時を過ぎたら数え直して試す。
//! - 単一インスタンス前提。同じプロセスでは同時に 1 本だけ走る。**Actions のワークフローを止めてから** `live` にする。
//! - HubSpot は関所の背景の優先度で 1 本ずつ。Zoom は通話ログを 1 日ずつ。

pub mod fetch;
pub mod rows;
pub mod run;
pub mod sheet;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveTime, Utc, Weekday};

use crate::crm::talk_review::zoom::ZoomClient;
use crate::handlers::portal_test::google::GoogleSa;
use crate::handlers::sales_kpi::SHEET_META;
use run::{Plan, Roster};
use sheet::SheetIo;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// シートに書く (Actions のワークフローを止めてから)
    Live,
    /// 数えるだけ。書かない
    DryRun,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub mode: Mode,
    pub spreadsheet_id: String,
    pub roster: Roster,
}

impl Config {
    /// 環境変数から。止まっていれば `Ok(None)`、動かすのに足りなければ `Err`。
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, String> {
        let val = |k: &str| {
            get(k)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        if val("SALES_KPI_SYNC_ENABLED").as_deref() != Some("1") {
            return Ok(None);
        }
        Ok(Some(Self::read(&val)?))
    }

    /// 有効かどうかを見ずに読む (CLI 用)
    pub fn read(val: &dyn Fn(&str) -> Option<String>) -> Result<Self, String> {
        let mode = if val("SALES_KPI_SYNC_MODE").as_deref() == Some("live") {
            Mode::Live
        } else {
            Mode::DryRun
        };
        let spreadsheet_id = val("SALES_KPI_SYNC_SPREADSHEET_ID")
            .or_else(|| val("SPREADSHEET_ID"))
            .ok_or("SALES_KPI_SYNC_SPREADSHEET_ID (または SPREADSHEET_ID) が未設定")?;
        let roster = Roster {
            spreadsheet_id: val("SALES_KPI_ROSTER_SPREADSHEET_ID")
                .ok_or("SALES_KPI_ROSTER_SPREADSHEET_ID (名簿のスプレッドシート) が未設定")?,
            sheet: val("SALES_KPI_ROSTER_SHEET")
                .ok_or("SALES_KPI_ROSTER_SHEET (名簿のシート名) が未設定")?,
        };
        Ok(Self {
            mode,
            spreadsheet_id,
            roster,
        })
    }

    pub fn from_env() -> Result<Option<Self>, String> {
        Self::from_lookup(|k| std::env::var(k).ok())
    }
}

/// シートを読み書きする鍵。専用の鍵が無ければ HR_HR の共通の鍵。
pub fn service_account() -> Option<GoogleSa> {
    GoogleSa::from_env_var("SALES_KPI_SYNC_SA_KEY_B64")
        .or_else(|| GoogleSa::from_env_var("GOOGLE_SA_KEY_B64"))
}

pub fn jst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).expect("JST")
}

pub fn now_jst() -> DateTime<FixedOffset> {
    Utc::now().with_timezone(&jst())
}

// ---------------------------------------------------------------- 定時

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    /// 6:30 (月〜土): 全部
    Morning,
    /// 18:00 (月〜金): 当日の架電と週次
    Evening,
}

impl Slot {
    pub fn at(self) -> NaiveTime {
        match self {
            Slot::Morning => NaiveTime::from_hms_opt(6, 30, 0).expect("6:30"),
            Slot::Evening => NaiveTime::from_hms_opt(18, 0, 0).expect("18:00"),
        }
    }

    fn runs_on(self, d: NaiveDate) -> bool {
        !matches!(
            (self, d.weekday()),
            (_, Weekday::Sun) | (Slot::Evening, Weekday::Sat)
        )
    }

    pub fn plan(self, today: NaiveDate) -> Plan {
        match self {
            Slot::Morning => Plan::morning(today),
            Slot::Evening => Plan::evening(today),
        }
    }
}

/// その日に済んだ時刻 (`KPI営業_取得条件` の「取得時刻」「架電の取得時刻」)。`yyyy-MM-dd HH:mm`。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Done {
    pub shodan_at: String,
    pub kaden_at: String,
}

fn stamp(d: NaiveDate, t: NaiveTime) -> String {
    format!("{} {}", d.format("%Y-%m-%d"), t.format("%H:%M"))
}

/// いま走らせる枠。時刻を過ぎていて、まだ済んでいない一番新しい枠。
/// 朝が済んでいないまま夕方になったら朝 (全部) を走らせる (朝の分に当日の架電も入る)。
pub fn due(now: DateTime<FixedOffset>, done: &Done) -> Option<Slot> {
    let today = now.date_naive();
    let t = now.time();
    let morning_done = |s: &Done| {
        let at = stamp(today, Slot::Morning.at());
        s.shodan_at >= at && s.kaden_at >= at
    };
    let evening_done = |s: &Done| s.kaden_at >= stamp(today, Slot::Evening.at());
    if Slot::Evening.runs_on(today) && t >= Slot::Evening.at() {
        if !morning_done(done) {
            return Some(Slot::Morning);
        }
        return (!evening_done(done)).then_some(Slot::Evening);
    }
    if Slot::Morning.runs_on(today) && t >= Slot::Morning.at() && !morning_done(done) {
        return Some(Slot::Morning);
    }
    None
}

/// 取得条件のシートから、済んだ時刻を読む
pub async fn read_done(io: &mut SheetIo) -> Result<Done, sheet::SheetError> {
    let (head, rows) = io.read_table(SHEET_META).await?;
    let s = rows::sheet_data(&head, &rows);
    let mut done = Done::default();
    for r in &s.rows {
        let v = s.get(r, "値").trim().to_string();
        match s.get(r, "項目").trim() {
            "取得時刻" => done.shodan_at = v,
            "架電の取得時刻" => done.kaden_at = v,
            _ => {}
        }
    }
    Ok(done)
}

// ---------------------------------------------------------------- 周回

static RUNNING: AtomicBool = AtomicBool::new(false);

/// 同じプロセスで同時に 1 本だけ走らせる印
pub struct RunGuard;

impl RunGuard {
    pub fn take() -> Option<Self> {
        RUNNING
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| RunGuard)
    }
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

/// 失敗した枠を次に試すまで
const RETRY_AFTER: Duration = Duration::from_secs(15 * 60);
/// 1 つの枠を試す回数
const MAX_ATTEMPTS: u32 = 3;

/// 起動時に定時の周回を始める (`SALES_KPI_SYNC_ENABLED=1` のときだけ)
pub fn spawn_worker() {
    let cfg = match Config::from_env() {
        Ok(Some(c)) => c,
        Ok(None) => return,
        Err(e) => {
            tracing::warn!("sales kpi sync: 設定が足りないため起動しません: {e}");
            return;
        }
    };
    let Some(token) = std::env::var("HUBSPOT_ACCESS_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    else {
        tracing::warn!("sales kpi sync: HUBSPOT_ACCESS_TOKEN が未設定のため起動しません");
        return;
    };
    let Some(zoom) = ZoomClient::from_env() else {
        tracing::warn!("sales kpi sync: ZOOM_ACCOUNT_ID / ZOOM_CLIENT_ID / ZOOM_CLIENT_SECRET が未設定のため起動しません");
        return;
    };
    if service_account().is_none() {
        tracing::warn!("sales kpi sync: SALES_KPI_SYNC_SA_KEY_B64 (または GOOGLE_SA_KEY_B64) が読めないため起動しません");
        return;
    }
    let hubspot = match fetch::hubspot_client(token) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(error = %e, "sales kpi sync: HubSpot のクライアントを作れません");
            return;
        }
    };
    tracing::info!(mode = ?cfg.mode, "sales kpi sync: 定時の同期を始めます");
    tokio::spawn(async move {
        // 起動直後の重い処理と重ならないよう少し待つ
        tokio::time::sleep(Duration::from_secs(120)).await;
        if let Some(sa) = service_account() {
            let io = SheetIo::new(sa, cfg.spreadsheet_id.clone(), true);
            // 鍵の値ではなくメールアドレスだけを出す (共有の設定で名指しするため)
            match io.can_edit().await {
                Ok(can) => tracing::info!(
                    service_account = io.client_email(),
                    can_edit = can,
                    "sales kpi sync: 書き先の権限"
                ),
                Err(e) => tracing::warn!(
                    service_account = io.client_email(),
                    error = %e,
                    "sales kpi sync: 書き先の権限を確かめられません"
                ),
            }
        }
        let mut st = WorkerState::default();
        loop {
            tick(&cfg, &hubspot, &zoom, &mut st).await;
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
}

/// 周回の状態 (プロセス内だけ)
#[derive(Default)]
struct WorkerState {
    /// 済んだ時刻。起動後に 1 回シートから読み、以後は自分の実行で進める (毎分シートを読まない)
    done: Option<Done>,
    /// 失敗した枠 (日付, 枠, 18 時より後か, 回数, 最後に試した時刻)。
    /// 18 時を過ぎたら別に数える (朝に 3 回失敗しても夕方は試す)
    failed: Option<(NaiveDate, Slot, bool, u32, std::time::Instant)>,
    /// 取得条件を読めなかった時刻
    read_failed: Option<std::time::Instant>,
}

async fn tick(
    cfg: &Config,
    hubspot: &crate::hubspot::HubSpotClient,
    zoom: &ZoomClient,
    st: &mut WorkerState,
) {
    let now = now_jst();
    let today = now.date_naive();
    let Some(sa) = service_account() else { return };
    let mut io = SheetIo::new(sa, cfg.spreadsheet_id.clone(), cfg.mode == Mode::DryRun);
    if st.done.is_none() {
        if st.read_failed.is_some_and(|t| t.elapsed() < RETRY_AFTER) {
            return;
        }
        match read_done(&mut io).await {
            Ok(d) => st.done = Some(d),
            Err(e) => {
                tracing::warn!(error = %e, "sales kpi sync: 取得条件を読めません");
                st.read_failed = Some(std::time::Instant::now());
                return;
            }
        }
    }
    let Some(slot) = st.done.as_ref().and_then(|d| due(now, d)) else {
        return;
    };
    let evening = now.time() >= Slot::Evening.at();
    let attempt = match st.failed {
        Some((d, s, e, n, at)) if d == today && s == slot && e == evening => {
            if n >= MAX_ATTEMPTS || at.elapsed() < RETRY_AFTER {
                return;
            }
            n + 1
        }
        _ => 1,
    };
    let Some(_guard) = RunGuard::take() else {
        return;
    };
    let plan = slot.plan(today);
    tracing::info!(
        ?slot,
        attempt,
        kaden_days = plan.kaden_days.len(),
        redo_days = plan.redo_days,
        dry_run = cfg.mode == Mode::DryRun,
        "sales kpi sync: 開始"
    );
    let result = run::run(&mut io, hubspot, zoom, &cfg.roster, &plan, now).await;
    match result {
        Ok(sum) => {
            for w in &sum.warnings {
                tracing::warn!("sales kpi sync: {w}");
            }
            let planned: usize = io.planned.iter().map(|p| p.rows.len()).sum();
            tracing::info!(
                ?slot,
                kaden_redo = ?sum.kaden_redo,
                took_secs = sum.took_secs,
                hubspot_requests = sum.hubspot_requests,
                sheets = sum.rows.len(),
                planned_rows = planned,
                "sales kpi sync: 完了"
            );
            // 空実行でも済んだことにする (書かないので、そうしないと毎分走る)
            let at = now.format("%Y-%m-%d %H:%M").to_string();
            if let Some(d) = st.done.as_mut() {
                if plan.shodan {
                    d.shodan_at = at.clone();
                }
                if !plan.kaden_days.is_empty() {
                    d.kaden_at = at;
                }
            }
            st.failed = None;
        }
        Err(e) => {
            tracing::error!(?slot, attempt, kind = %e.kind(), error = %e, "sales kpi sync: 失敗");
            st.failed = Some((today, slot, evening, attempt, std::time::Instant::now()));
            if attempt >= MAX_ATTEMPTS {
                tracing::error!(
                    ?slot,
                    "sales kpi sync: 今日のこの枠はあきらめます (手で流し直す)"
                );
            }
            if cfg.mode == Mode::Live {
                let which = if slot == Slot::Morning {
                    "朝の更新"
                } else {
                    "夕方の更新"
                };
                run::record_failure(&mut io, now, &format!("{which}: {}", e.label())).await;
            }
        }
    }
    // 書いたら (失敗で終わったときも、途中まで書いているかもしれないので) 画面が覚えたシートを捨てる。
    // 失敗の理由を取得条件に書いたあとで捨てるので、次に開いた人には失敗の理由も出る。
    // 書いている途中に開いた人が覚えさせた値も、ここで消える
    if cfg.mode == Mode::Live {
        crate::handlers::sales_kpi::routes::forget_cached_sheets().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(d: u32, h: u32, m: u32) -> DateTime<FixedOffset> {
        jst().with_ymd_and_hms(2026, 12, d, h, m, 0).unwrap()
    }

    fn done(s: &str, k: &str) -> Done {
        Done {
            shodan_at: s.into(),
            kaden_at: k.into(),
        }
    }

    #[test]
    fn 朝は6時半から_済んだら走らない() {
        // 2026-12-23 は水曜
        assert_eq!(due(at(23, 6, 29), &Done::default()), None);
        assert_eq!(due(at(23, 6, 30), &Done::default()), Some(Slot::Morning));
        assert_eq!(
            due(at(23, 9, 0), &done("2026-12-22 06:35", "2026-12-22 18:05")),
            Some(Slot::Morning)
        );
        assert_eq!(
            due(at(23, 9, 0), &done("2026-12-23 06:41", "2026-12-23 06:43")),
            None
        );
        // 商談だけ書けて架電の前に落ちた朝は、もう一度
        assert_eq!(
            due(at(23, 9, 0), &done("2026-12-23 06:41", "2026-12-22 18:05")),
            Some(Slot::Morning)
        );
    }

    #[test]
    fn 夕方は18時から_朝が済んでいなければ朝を走らせる() {
        let morning = done("2026-12-23 06:41", "2026-12-23 06:43");
        assert_eq!(due(at(23, 18, 0), &morning), Some(Slot::Evening));
        assert_eq!(
            due(at(23, 18, 0), &done("2026-12-23 06:41", "2026-12-23 18:04")),
            None
        );
        assert_eq!(
            due(at(23, 19, 0), &done("2026-12-22 06:41", "2026-12-22 18:04")),
            Some(Slot::Morning)
        );
    }

    #[test]
    fn 土曜は朝だけ_日曜は走らない() {
        // 2026-12-26 は土曜、27 は日曜
        assert_eq!(due(at(26, 7, 0), &Done::default()), Some(Slot::Morning));
        assert_eq!(
            due(at(26, 19, 0), &done("2026-12-26 06:41", "2026-12-26 06:43")),
            None
        );
        assert_eq!(due(at(27, 7, 0), &Done::default()), None);
    }

    #[test]
    fn 設定は止まっていれば読まない_書くのは_live_のときだけ() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(a, _)| *a == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        assert!(Config::from_lookup(env(&[])).unwrap().is_none());
        assert!(Config::from_lookup(env(&[("SALES_KPI_SYNC_ENABLED", "1")])).is_err());
        let base: &[(&str, &str)] = &[
            ("SALES_KPI_SYNC_ENABLED", "1"),
            ("SPREADSHEET_ID", "s"),
            ("SALES_KPI_ROSTER_SPREADSHEET_ID", "r"),
            ("SALES_KPI_ROSTER_SHEET", "n"),
        ];
        let c = Config::from_lookup(env(base)).unwrap().unwrap();
        assert_eq!(c.mode, Mode::DryRun);
        assert_eq!(c.spreadsheet_id, "s");
        let live: &[(&str, &str)] = &[
            ("SALES_KPI_SYNC_ENABLED", "1"),
            ("SALES_KPI_SYNC_MODE", "live"),
            ("SALES_KPI_SYNC_SPREADSHEET_ID", "x"),
            ("SPREADSHEET_ID", "s"),
            ("SALES_KPI_ROSTER_SPREADSHEET_ID", "r"),
            ("SALES_KPI_ROSTER_SHEET", "n"),
        ];
        let c = Config::from_lookup(env(live)).unwrap().unwrap();
        assert_eq!(c.mode, Mode::Live);
        assert_eq!(c.spreadsheet_id, "x");
    }
}
