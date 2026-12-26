//! 決まった時刻に、知らせを 1 通にまとめて Slack の DM で届ける (ADR-050)。既定は止まっている。
//!
//! 流れ:
//! 1. 平日の決めた時刻 (`NOTICE_DM_TIME`、既定 8:45 日本時間。仮の値) に、画面と同じ計算を呼ぶ。計算は作り直さない。
//!    時間のかかる計算は 30 分前から始めておく。間に合わなければ 15 分だけ待ち、読めなかったと書いて送る。
//! 2. 監査 DB の `notice_dm_sends` に今日の行を取る。取れた人だけが送るので、再起動しても同じ日に 2 通送らない。
//! 3. 送る。届いたか分からないときは送り直さず `unknown` と残す。
//!    届かなかった日は、次に届く知らせの頭に書く。続いている間は管理者の口 (`/api/admin/background-tasks`) にも出る。
//!
//! 決まり:
//! - 宛先は `NOTICE_DM_OWNER_EMAIL` の 1 人だけ。`CONSULTING_TESTER_EMAILS` (画面を見られる人の一覧) に無ければ送らない。
//! - 知らせることが無い日は送らない。元の数字が古い・読めないときは「読めませんでした」と書き、0 件とは書かない。
//! - 電話・メール・MTG の本文と引用、メールの件名、応募者のこと、ID・パスワードは載せない。約束は件数だけ。
//! - ログに宛先・会社名・文面を出さない。
//!
//! 知らせの種類を足すには、[`Kind`] に 1 つ足し、[`collect`] で [`Read`] を作る。
use super::listings::tools;
use super::listings::tools::{
    mtg_reminder::{self, ReminderQuery},
    proactive::{self, ProactiveStatus},
    ToolError,
};
use super::JobReadService;
use crate::audit::AuditDb;
use crate::auth::consulting_testers::ConsultingTesters;
use crate::crm::talk_review::{
    progress::{is_business_day, prev_business_day},
    slack::app_url_from,
    slack_bot::{self, SheetSource},
};
use chrono::{DateTime, Duration as Span, NaiveDate, NaiveTime, Utc};
use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
    time::Duration,
};

mod logins;
mod message;
mod store;
#[cfg(test)]
#[path = "notice_dm/tests.rs"]
mod tests;

const ENABLED: &str = "NOTICE_DM_ENABLED";
const OWNER: &str = "NOTICE_DM_OWNER_EMAIL";
const TIME: &str = "NOTICE_DM_TIME";
const TOKEN: &str = "TALK_REVIEW_SLACK_BOT_TOKEN";
const ROUTING_SHEET: &str = "TALK_REVIEW_SLACK_ROUTING_SHEET_ID";
/// 送る時刻の既定 (日本時間)。仮の値で、オーナーの決定ではない。
const DEFAULT_TIME: &str = "08:45";
/// 時間のかかる計算を、送る時刻のこの分だけ前に始める。
const WARMUP_MIN: i64 = 30;
/// 計算が終わらないとき、送る時刻からこの分まで待つ。過ぎたら読めなかったと書いて送る。
const WAIT_MIN: i64 = 15;
/// 送る時刻からこの分を過ぎたら、その日は送らない (昼に起動して朝の知らせを送らない)。
const WINDOW_MIN: i64 = 75;
/// 送りかけの行がこの分だけ動かなければ、送っている途中で止まったとみなす。
const STUCK_MIN: i64 = 10;
/// Slack がはっきり断ったとき (届いていないと分かるとき) だけ、この回数まで送る。
const ATTEMPTS: u32 = 3;
/// `ok:false` でも、Slack の説明では「一部が成功したかもしれない」もの。届いたか分からないとする。
/// (`chat_post` のほかの使い手の動きは変えない)
const PARTIAL: [&str; 2] = ["slack error: internal_error", "slack error: fatal_error"];
const POLL: Duration = Duration::from_secs(60);
/// 応募が急に減った案件の結果を受け取る上限 (計算そのものは裏で走る)。
const DROPS_TIMEOUT: Duration = Duration::from_secs(30);
/// MTG の計算の上限。ログインの記録 ([`logins::LIMIT`]) と同時に読むので、1 回の読み取りは全体で 4 分以内。
const MTG_TIMEOUT: Duration = Duration::from_secs(180);
/// 同じ会社の別の契約を見分けるための、会社の契約の一覧を読む上限。
/// 過ぎたら読めなかったとして、空の集まりで進める (知らせは止めない)。
const SHARED_TIMEOUT: Duration = Duration::from_secs(30);
/// 媒体の週の数字・求人の一覧が、この日数・時間より古ければ「読めなかった」とする。
const WEEKS_MAX_AGE_DAYS: i64 = 14;
const LISTINGS_MAX_AGE_HOURS: i64 = 48;

/// 知らせの種類。並びが DM の並び。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    /// 今日の MTG の前に確かめること
    Mtg,
    /// 応募が急に減った案件 (前に知らせた後で新しく入ったものだけ)
    Drops,
    /// 媒体にログインできなくなった会社 (増えた・直った・対象から外れた会社だけ)
    Logins,
}
impl Kind {
    /// 記録 (`seen`) の鍵。変えると、前に知らせたものを忘れる。
    fn key(self) -> &'static str {
        match self {
            Kind::Mtg => "mtg",
            Kind::Drops => "drops",
            Kind::Logins => "logins",
        }
    }
    fn title(self) -> &'static str {
        match self {
            Kind::Mtg => "今日の MTG の前に確かめること",
            Kind::Drops => "応募が急に減った案件",
            Kind::Logins => "媒体にログインできない会社",
        }
    }
    /// その人に出してよいか。ログインの知らせはオーナー本人にだけ出す (オーナーの決定)。
    fn for_role(self, role: Role) -> bool {
        role == Role::Owner || self != Kind::Logins
    }
}

/// 宛先の立場。いまはオーナー本人だけに送る。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Owner,
    /// 担当。送る道はまだ無い (足すときに、出さない種類を間違えないための形)。
    #[allow(dead_code)]
    Staff,
}

/// 1 種類の計算の結果。
#[derive(Clone, Debug, PartialEq)]
enum Read {
    /// まだ計算が終わっていない。
    Wait,
    /// 読めなかった・古すぎる。理由は「○○」の形 (「…は読めませんでした」と続ける)。
    Unread(String),
    /// 毎日そのまま並べる。
    Daily {
        items: Vec<String>,
        /// 見出しに添える 1 行 (いつの記録か、など)。
        about: String,
        gaps: Vec<String>,
        /// 0 件でも書くこと。
        notes: Vec<String>,
        /// 項目の後ろに出す 1 行 (並べる数の上限で切らない)。
        rest: Vec<String>,
        /// 0 件でも、読めなかったことを知らせる (0 件と言い切れない)。
        uncertain: bool,
        path: String,
    },
    /// 前に知らせた後で新しく入ったものだけを並べる (番号 → 1 行と前の契約の番号)。
    Listed {
        now: BTreeMap<String, message::Listed>,
        path: String,
    },
    /// 媒体ごとのログインの状態。前と比べて変わった会社だけを並べる。
    Logins(Vec<logins::Media>),
}

struct Config {
    owner: String,
    time: NaiveTime,
    token: String,
    api: String,
    app_url: String,
}
impl Config {
    /// 動かさないとき `Ok(None)`、設定がおかしいとき `Err` (理由に値を入れない)。
    fn from_lookup(
        get: impl Fn(&str) -> Option<String>,
        testers: &ConsultingTesters,
    ) -> Result<Option<Self>, String> {
        let text = |k: &str| {
            get(k)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        if text(ENABLED).as_deref() != Some("1") {
            return Ok(None);
        }
        let owner = text(OWNER)
            .ok_or(format!("{OWNER} が未設定"))?
            .to_lowercase();
        if !testers.contains(&owner) {
            return Err(format!(
                "{OWNER} の人が {} の一覧に無い (宛先は 1 人だけ書く)",
                crate::auth::consulting_testers::ENV
            ));
        }
        let time = text(TIME).unwrap_or_else(|| DEFAULT_TIME.into());
        let time = NaiveTime::parse_from_str(&time, "%H:%M")
            .ok()
            // 前の用意と送る時間が、日をまたがない範囲だけ。
            .filter(|t| (6..22).contains(&chrono::Timelike::hour(t)))
            .ok_or(format!("{TIME} が 06:00〜21:59 の時刻でない"))?;
        let token = text(TOKEN)
            .filter(|t| t.starts_with("xoxb-"))
            .ok_or(format!("{TOKEN} が無いか、Bot の鍵の形でない"))?;
        Ok(Some(Self {
            owner,
            time,
            token,
            api: slack_bot::SLACK_API.into(),
            app_url: app_url_from(&get),
        }))
    }
}

/// 「止めた」を残してよいか。本番 (Render) で動かしているときだけ。
/// 手元や試しのプロセスが本番の DB につながっても、本番が止まったことにならないようにする。
fn records_stopped(configured: bool, on_render: bool) -> bool {
    !configured && on_render
}

/// 起動時に呼ぶ。設定がそろっていなければ何もしない。
pub(super) fn start_worker(service: &Arc<JobReadService>, testers: &ConsultingTesters) {
    let env = |k: &str| std::env::var(k).ok();
    let cfg = match Config::from_lookup(env, testers) {
        Ok(Some(c)) => c,
        Ok(None) => {
            // 動かしていたのを止めたときだけ、止めた時刻を残す (止めていた日を「送れなかった日」に数えない)。
            // 手元や試しのプロセスは、本番の DB につながっても書かない (設定が無い: `configured` は false)。
            if records_stopped(false, crate::config::is_production_env()) {
                if let Some(audit) = service.audit.clone() {
                    tokio::spawn(async move {
                        if let Err(e) = store::switch(&audit, None, Utc::now()).await {
                            tracing::warn!(error = %e, "知らせの DM: 止めたことを記録できませんでした");
                        }
                    });
                }
            }
            return;
        }
        Err(e) => {
            tracing::error!("知らせの DM: {e}ため動かしません");
            broken();
            return;
        }
    };
    let Some(audit) = service.audit.clone() else {
        tracing::error!("知らせの DM: 監査 DB につながらず、送った記録を残せないため動かしません");
        broken();
        return;
    };
    let sheet = env(ROUTING_SHEET)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("{ROUTING_SHEET} が未設定"))
        .and_then(crate::db::sheets_client::SheetsClient::from_env_for);
    let sheet: Arc<dyn SheetSource> = match sheet {
        Ok(s) => Arc::new(s),
        Err(e) => {
            tracing::error!(error = %e, "知らせの DM: 宛先の表を開けないため動かしません");
            broken();
            return;
        }
    };
    // 読み取りは、画面の操作の後ろに並ぶ。
    let mut reader = JobReadService::clone(service);
    reader.hs = service.hs.background();
    tracing::info!(time = %cfg.time, "知らせの DM: 平日に送ります");
    let mut worker = Worker::new(cfg, audit, sheet);
    tokio::spawn(async move {
        loop {
            worker.tick(&reader, Utc::now()).await;
            tokio::time::sleep(POLL).await;
        }
    });
}

/// 今日の行を、ほかの起動が取っていた。
const TAKEN: &str = "taken";
/// 管理者の口に出す名前。
const TASK: &str = "job_copy.notice_dm";
/// 続けてこの日数届かなければ「止まっている」と出す。
const STUCK_DAYS: u32 = 2;
/// 動かす設定なのに、始められなかった。
fn broken() {
    crate::bg_retry::report(TASK, 1, 1, Some(Utc::now()), None);
}

/// 今どうするか。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    /// 計算だけ始めておく。
    Warmup,
    /// 送る。`last_call` なら、終わっていない計算を待たない。
    Send {
        last_call: bool,
    },
    /// 送る時間を過ぎた。
    Missed,
}
/// 日本時間の今日と、今どうするか。
fn phase(now: DateTime<Utc>, at: NaiveTime) -> (NaiveDate, Phase) {
    let jst = (now + Span::hours(9)).naive_utc();
    let day = jst.date();
    if !is_business_day(day) {
        return (day, Phase::Idle);
    }
    let min = (jst - day.and_time(at)).num_seconds().div_euclid(60);
    let phase = match min {
        m if m < -WARMUP_MIN => Phase::Idle,
        m if m < 0 => Phase::Warmup,
        m if m < WINDOW_MIN => Phase::Send {
            last_call: m >= WAIT_MIN,
        },
        _ => Phase::Missed,
    };
    (day, phase)
}

struct Worker {
    cfg: Config,
    audit: AuditDb,
    sheet: Arc<dyn SheetSource>,
    http: reqwest::Client,
    /// この起動の印。自分が取った行かを見分ける。
    claim: String,
    /// 動かし始めたことを残したか。
    switched: bool,
    /// 今日の分が済んだ日。
    done: Option<NaiveDate>,
    retry_wait: Duration,
}

impl Worker {
    fn new(cfg: Config, audit: AuditDb, sheet: Arc<dyn SheetSource>) -> Self {
        Self {
            cfg,
            audit,
            sheet,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .build()
                .unwrap_or_default(),
            claim: crate::audit::new_uuid(),
            switched: false,
            done: None,
            retry_wait: Duration::from_secs(5),
        }
    }

    async fn tick(&mut self, service: &JobReadService, now: DateTime<Utc>) {
        let (day, phase) = phase(now, self.cfg.time);
        if !self.switched {
            match store::switch(&self.audit, Some(&self.cfg.owner), now).await {
                Ok(()) => {
                    self.switched = true;
                    if phase != Phase::Missed {
                        self.report(day).await;
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "知らせの DM: 動かし始めたことを記録できませんでした")
                }
            }
        }
        if self.done == Some(day) {
            return;
        }
        match phase {
            Phase::Idle => {}
            Phase::Warmup => {
                let _ = tokio::time::timeout(DROPS_TIMEOUT, proactive::current(service)).await;
            }
            Phase::Missed => {
                // 送りかけで止まった行があれば、ここで残す。
                if self.open(day, now).await.is_ok() {
                    self.done = Some(day);
                    self.report(day + Span::days(1)).await;
                }
            }
            Phase::Send { last_call } => {
                match self.open(day, now).await {
                    Ok(true) => {}
                    // 今日の分はもう済んでいる・ほかの起動が送っている。
                    Ok(false) => {
                        if self.done == Some(day) {
                            self.report(day + Span::days(1)).await;
                        }
                        return;
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "知らせの DM: 送った記録を読めないため、まだ送りません");
                        return;
                    }
                }
                let _task = crate::mem_watch::task("job_copy.notice_dm");
                let Some(reads) = collect(service, day, now, last_call).await else {
                    return;
                };
                match self.deliver(day, now, &reads).await {
                    // ほかの起動が送っている。結果は次の回に見る。
                    Ok(TAKEN) => {}
                    Ok(status) => {
                        tracing::info!(%day, status, "知らせの DM: 今日の分を終えました");
                        self.done = Some(day);
                        self.report(day + Span::days(1)).await;
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "知らせの DM: まだ送れていません (1 分後にやり直します)")
                    }
                }
            }
        }
    }

    /// その日の送る時間の終わり。
    fn end(&self, day: NaiveDate) -> DateTime<Utc> {
        day.and_time(self.cfg.time).and_utc() - Span::hours(9) + Span::minutes(WINDOW_MIN)
    }

    /// `until` より前で、最後に届いた後の届いていない日数を、管理者の口に出す。
    async fn report(&self, until: NaiveDate) {
        let b = match store::before(&self.audit, until, &self.cfg.owner, |d| self.end(d)).await {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!(error = %e, "知らせの DM: 送った記録を読めませんでした");
                return;
            }
        };
        let since = b.failed.iter().chain(&b.unsure).min().map(|d| self.end(*d));
        let days = (b.failed.len() + b.unsure.len()) as u32;
        if days > 0 {
            tracing::error!(days, "知らせの DM: 届いていない日があります");
        }
        crate::bg_retry::report(TASK, days, STUCK_DAYS, since, b.sent_at);
    }

    /// 今日の分をこれから送ってよいか。送りかけのまま止まった行は、届いたか分からないと残す。
    async fn open(&mut self, day: NaiveDate, now: DateTime<Utc>) -> Result<bool, String> {
        let Some(row) = store::row(&self.audit, day, &self.cfg.owner).await? else {
            return Ok(true);
        };
        if row.status == store::SENDING {
            // 自分が行を取った応答だけ届かなかったとき。まだ送っていない (送ったら `done` になる)。
            if row.claim == self.claim {
                return Ok(true);
            }
            if now - row.updated_at < Span::minutes(STUCK_MIN) {
                return Ok(false);
            }
            store::finish(
                &self.audit,
                day,
                &self.cfg.owner,
                &row.claim,
                store::UNKNOWN,
                "stopped_while_sending",
                now,
            )
            .await?;
            tracing::error!(%day, "知らせの DM: 送っている途中で止まった記録があります。届いたか分からないため送り直しません");
        }
        self.done = Some(day);
        Ok(false)
    }

    /// 1 通にまとめて送る。`Err` は、まだ送っていない (やり直してよい)。
    async fn deliver(
        &self,
        day: NaiveDate,
        now: DateTime<Utc>,
        reads: &[(Kind, Read)],
    ) -> Result<&'static str, String> {
        let to = &self.cfg.owner;
        let last = store::before(&self.audit, day, to, |d| self.end(d)).await?;
        let composed = message::compose(day, Role::Owner, reads, &last, &self.cfg.app_url);
        let Some(text) = composed.text else {
            // 送らない日も、見たものは残す (次に比べるため)。
            store::claim(
                &self.audit,
                day,
                to,
                &self.claim,
                store::QUIET,
                &composed.seen,
                now,
            )
            .await?;
            return Ok(store::QUIET);
        };
        let staff = self
            .sheet
            .table(slack_bot::TAB_STAFF)
            .await
            .map_err(|e| format!("宛先の表を読めない: {e}"))?;
        let ids = slack_bot::slack_ids_of(&staff, to);
        // 人の ID (U・W で始まる) が 1 つに決まるときだけ。チャンネルには送らない。
        let person = match ids.as_slice() {
            [one] if one.starts_with(['U', 'W']) => Some(one),
            _ => None,
        };
        if !store::claim(
            &self.audit,
            day,
            to,
            &self.claim,
            store::SENDING,
            &composed.seen,
            now,
        )
        .await?
        {
            return Ok(TAKEN);
        }
        let (status, note) = match person {
            None => {
                tracing::error!(
                    "知らせの DM: 宛先の表で Slack の ID が 1 つに決まらないため送りません"
                );
                (store::FAILED, "slack_id_not_found".to_string())
            }
            Some(person) => self.post(&text.body(person)).await,
        };
        // ここから先は、記録に失敗しても送り直さない。
        for attempt in 1..=3u32 {
            match store::finish(&self.audit, day, to, &self.claim, status, &note, Utc::now()).await
            {
                Ok(()) => break,
                Err(e) => {
                    tracing::error!(error = %e, attempt, status, "知らせの DM: 送った結果を記録できませんでした")
                }
            }
            tokio::time::sleep(self.retry_wait).await;
        }
        Ok(status)
    }

    async fn post(&self, body: &serde_json::Value) -> (&'static str, String) {
        let mut reason = String::new();
        for attempt in 1..=ATTEMPTS {
            match slack_bot::chat_post(&self.http, &self.cfg.api, &self.cfg.token, body).await {
                Ok(_) => return (store::SENT, String::new()),
                Err(e) if e.maybe_sent || PARTIAL.contains(&e.reason.as_str()) => {
                    tracing::error!(error = %e.reason, "知らせの DM: 届いたか分かりません。送り直しません");
                    return (store::UNKNOWN, e.reason);
                }
                Err(e) => {
                    tracing::warn!(error = %e.reason, attempt, "知らせの DM: Slack に送れませんでした");
                    reason = e.reason;
                }
            }
            if attempt < ATTEMPTS {
                tokio::time::sleep(self.retry_wait).await;
            }
        }
        (store::FAILED, reason)
    }
}

/// 全部の種類を読む。まだ計算中のものがあれば None (`last_call` なら、読めなかったことにして進める)。
async fn collect(
    service: &JobReadService,
    day: NaiveDate,
    now: DateTime<Utc>,
    last_call: bool,
) -> Option<Vec<(Kind, Read)>> {
    let settle = |read: Read, what: &str| match read {
        Read::Wait if last_call => Some(Read::Unread(format!("{what}（計算が終わっていません）"))),
        Read::Wait => None,
        r => Some(r),
    };
    // 待つことの多い方を先に見る。同じ会社の別の契約を見分けるための一覧も、同時に読む。
    let (drops, shared) = tokio::join!(
        tokio::time::timeout(DROPS_TIMEOUT, proactive::current(service)),
        tokio::time::timeout(SHARED_TIMEOUT, tools::shared_companies(service)),
    );
    // 読めなくても知らせは止めない (短い名前は足さない)。
    let shared = match shared {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            tracing::warn!(error = ?e, "知らせの DM: 会社の契約の一覧を読めませんでした");
            HashSet::new()
        }
        Err(_) => {
            tracing::warn!("知らせの DM: 会社の契約の一覧が時間内に読めませんでした");
            HashSet::new()
        }
    };
    let drops = drops.map_or(Read::Wait, |r| read_drops(&r, day, now, &shared));
    let drops = settle(drops, Kind::Drops.title())?;
    let query = ReminderQuery {
        owner: Some("all".into()),
        days: Some(1),
    };
    let ((logins, retry), mtg) = tokio::join!(
        logins::read(service, day),
        tokio::time::timeout(MTG_TIMEOUT, mtg_reminder::run(service, &query, "")),
    );
    if retry && !last_call {
        return None;
    }
    let mtg = match mtg {
        Ok(Ok(answer)) => read_mtg(&answer, day, &shared),
        Err(_) | Ok(Err(ToolError::Preparing)) => Read::Wait,
        Ok(Err(e)) => {
            tracing::warn!(error = ?e, "知らせの DM: MTG の記録を読めませんでした");
            Read::Wait
        }
    };
    let mtg = settle(mtg, Kind::Mtg.title())?;
    Some(vec![
        (Kind::Mtg, mtg),
        (Kind::Drops, drops),
        (Kind::Logins, Read::Logins(logins)),
    ])
}

/// 「応募が急に減った案件」の画面の結果から。
fn read_drops(
    r: &proactive::ProactiveResponse,
    day: NaiveDate,
    now: DateTime<Utc>,
    shared: &HashSet<String>,
) -> Read {
    let age = |at: &str| {
        DateTime::parse_from_rfc3339(at)
            .ok()
            .map(|t| now - t.with_timezone(&Utc))
    };
    // 古い結果は、裏の作り直しが終わるのを待つ。
    let fresh =
        age(&r.computed_at).is_some_and(|a| a.num_seconds() < proactive::TTL.as_secs() as i64);
    if r.status != ProactiveStatus::Ready || !fresh {
        return Read::Wait;
    }
    let what = Kind::Drops.title();
    match r.recent_to {
        Some(to) if (day - to).num_days() <= WEEKS_MAX_AGE_DAYS => {}
        Some(to) => {
            return Read::Unread(format!(
                "{what}（媒体の週の数字が {} までしかありません）",
                message::md(to)
            ))
        }
        None => return Read::Unread(format!("{what}（媒体の週の数字がありません）")),
    }
    if age(&r.listings_at).is_none_or(|a| a.num_hours() >= LISTINGS_MAX_AGE_HOURS) {
        return Read::Unread(format!("{what}（求人の一覧が古いままです）"));
    }
    Read::Listed {
        now: message::drops(r, shared),
        path: "/app/proactive".into(),
    }
}

/// 「MTG の前に確かめること」の画面の結果から、今日の分だけ。
fn read_mtg(a: &mtg_reminder::ReminderAnswer, day: NaiveDate, shared: &HashSet<String>) -> Read {
    let meetings = message::meetings(a, day, shared);
    // 夜の更新は平日の分だけなので、前の営業日より古ければ「古いまま」とする。
    let old = match a.data_day {
        Some(d) if d >= prev_business_day(day) => None,
        Some(d) => Some(format!(
            "コンサルKPI のシート（{} の記録のままです）",
            message::md(d)
        )),
        None => Some("コンサルKPI のシートの日付".into()),
    };
    let uncertain = old.is_some() || a.gaps.iter().any(|g| g.plans);
    let mut gaps: Vec<String> = old.into_iter().collect();
    // MTG が 1 件も無い日は、予定に関わるものだけを書く。
    gaps.extend(
        a.gaps
            .iter()
            .filter(|g| g.plans || meetings.all > 0)
            .map(|g| g.what.clone()),
    );
    // 見出しの件数は、推定の時刻不明を除いた数と、そのうち並べる会社の数。
    let mut about = vec![format!(
        "{} 件・うち弊社の作業が残る会社 {} 件",
        meetings.all,
        meetings.items.len()
    )];
    about.extend(
        a.data_day
            .map(|d| format!("記録は {} 時点", message::md(d))),
    );
    let unlinked = a
        .unlinked_zoom
        .iter()
        .filter(|z| z.date == day.to_string())
        .count();
    // どの案件か分からない予定だけの日も、MTG があるかもしれないので書く。
    let notes = (unlinked > 0)
        .then(|| format!("ほかに、どの案件か分からない Zoom の予定が {unlinked} 件あります。"))
        .into_iter()
        .collect();
    Read::Daily {
        items: meetings.items,
        about: about.join("・"),
        gaps,
        notes,
        rest: meetings.rest,
        uncertain,
        path: message::REMINDER_PATH.into(),
    }
}
