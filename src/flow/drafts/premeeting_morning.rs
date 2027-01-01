//! 前確のまとめを、営業日の朝と夕方に 1 通ずつ Slack のチャンネルへ送る周回。
//!
//! `FLOW_ENABLED=1` かつ `FLOW_MAEKAKU_SLACK=auto` のときだけ動く。どちらかが違えば HubSpot を 1 回も読まない。
//!
//! - 対象: BPO のアポ日確定にいて、商談予定日が今日 (朝だけ) か翌営業日の取引。予定日が空・読めない・過ぎたまま・その前の休みの日の取引は、件数だけを添える
//! - 時刻: 設定 `maekaku.slack_time` (既定 08:00) と `maekaku.evening_time` (既定 16:00。空なら夕方は送らない)。
//!   再起動などで過ぎても 2 時間以内なら送る
//! - 判定: 通話の文字起こしが手元に無ければ Zoom から取り、MiniMax で判定する。全部の取引を並べて待ち、
//!   [`JUDGE_WAIT`] を過ぎた分は「要確認」にして送る
//! - 朝と夕方それぞれ 1 日 1 通: 送る前に `flow_actions` の行を取る ([`actions::once_auto`])。届いたか分からないときは送り直さない
//! - 失敗は 10 分あけて 3 回まで。3 回目か、送る時間の最後の回でも HubSpot を読めなければ「作れませんでした」と
//!   1 通送る (「対象なし」と読ませない)
//! - 毎回、今日と前の営業日の 1 通を監査 DB の記録で確かめ ([`Watch`])、「送れた」と言えなければ理由を付けて
//!   見張り ([`crate::bg_retry`]) に残す (管理者の見張りの表と、オーナーの朝の知らせに出る。HSA の見張りの代わり)。
//!   前の営業日も見るのは、朝の知らせの後で分かった分を、次の朝に知らせるため
//! - 1 つの取引の通話だけ読めないときは、その取引を「確かめられない」の行にして続ける

use std::time::Duration as StdDuration;

use super::*;
use crate::crm::talk_review::slack_bot::{chat_post, escape, MAYBE_POSTED, SLACK_API};
use crate::flow::actions::{self, ActionId};
use crate::flow::detect::BusinessCalendar;
use crate::flow::watch::MAEKAKU_MORNING;
use crate::flow::worker::FlowState;
use crate::hubspot::deep_link::{hubspot_portal_id, record_url};
use crate::hubspot::types::RecordType;

/// メモリの記録に出す名前
const TASK: &str = "flow.maekaku_morning";
const TICK: StdDuration = StdDuration::from_secs(300);
/// 送る時刻を過ぎても取り返す長さ (分)
const CATCH_UP_MINUTES: i64 = 120;
const RETRY_MINUTES: i64 = 10;
const ATTEMPTS: u32 = 3;
/// まとめを作るときに、判定を待つ最長 (仮)。MiniMax は 1 回 1 分ほどかかることがあり、4 本ずつ呼ぶ
const JUDGE_WAIT: StdDuration = StdDuration::from_secs(8 * 60);
/// 「作れませんでした」とだけ送った日の、記録に残す文
const NOT_MADE: &str = "まとめを作れず、「作れませんでした」とだけ送りました";
/// 1 回の Search で読む件数
const PAGE: usize = 200;
/// 読むページの上限 (これを超えたら、全部読めたように見せず失敗にする)
const MAX_PAGES: usize = 25;

pub(super) static SLACK_TIME: SettingSpec = SettingSpec {
    key: "maekaku.slack_time",
    label: "前確のまとめを送る時刻 (営業日の朝)",
    default: || json!("08:00"),
    check: |v| match v.as_str().and_then(minutes_of) {
        Some(_) => Ok(()),
        None => Err("08:00 のように、時刻を 1 つ書いてください".into()),
    },
};

pub(super) static EVENING_TIME: SettingSpec = SettingSpec {
    key: "maekaku.evening_time",
    label: "前確のまとめを送る時刻 (営業日の夕方。翌営業日の商談だけ。空なら送らない)",
    default: || json!("16:00"),
    check: |v| match v.as_str() {
        // 朝の 1 通の送る時間 (2 時間) と重ねない
        Some(s) if s.trim().is_empty() || minutes_of(s).is_some_and(|m| m >= 12 * 60) => Ok(()),
        _ => Err("16:00 のように、12:00 以降の時刻を 1 つ書いてください (空なら送りません)".into()),
    },
};

/// 1 日のうちの、どの 1 通か
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Slot {
    Morning,
    Evening,
}

impl Slot {
    /// 見張りの文で、日付の後に付ける言葉
    fn word(self) -> &'static str {
        match self {
            Slot::Morning => "朝の",
            Slot::Evening => "夕方の",
        }
    }
}

/// 送る 1 通 (どの 1 通か, 送る時刻の分)
type Plan = Vec<(Slot, i64)>;

/// 設定から、今日送る 1 通の並び
fn plan_of(ctx: &DraftCtx) -> Plan {
    let morning = minutes_of(&setting_text(ctx, &SLACK_TIME)).unwrap_or(8 * 60);
    let mut out = vec![(Slot::Morning, morning)];
    out.extend(minutes_of(&setting_text(ctx, &EVENING_TIME)).map(|m| (Slot::Evening, m)));
    out
}

fn minutes_of(s: &str) -> Option<i64> {
    let t = chrono::NaiveTime::parse_from_str(s.trim(), "%H:%M").ok()?;
    Some(chrono::Timelike::num_seconds_from_midnight(&t) as i64 / 60)
}

/// いま送る時間か (営業日で、送る時刻から 2 時間以内)
fn due(now: DateTime<FixedOffset>, at: i64, cal: &BusinessCalendar) -> bool {
    let m = chrono::Timelike::num_seconds_from_midnight(&now) as i64 / 60;
    cal.is_business_day(now.date_naive()) && (at..at + CATCH_UP_MINUTES).contains(&m)
}

/// 次にやり直すころには、送る時間が終わっているか
fn last_slot(now: DateTime<FixedOffset>, at: i64) -> bool {
    let m = chrono::Timelike::num_seconds_from_midnight(&now) as i64 / 60;
    // 周回の間隔の分だけ遅れることがある
    m + RETRY_MINUTES + TICK.as_secs() as i64 / 60 >= at + CATCH_UP_MINUTES
}

/// 今日の 1 通の試し方 (プロセス内だけ。一度だけ送る記録は監査 DB にある)
#[derive(Default)]
struct Today {
    day: Option<NaiveDate>,
    tries: u32,
    last: Option<DateTime<FixedOffset>>,
    done: bool,
    /// もう試さない (最後の回も失敗した)
    gave_up: bool,
}

/// その日の 1 通の記録
#[derive(Debug, Clone, PartialEq)]
enum Seen {
    Nothing,
    Row(FlowActionState, String),
}

/// その日の 1 通がどうなったか
#[derive(Debug, PartialEq)]
enum Fate {
    Sent,
    /// まだ送る時間の途中
    Waiting,
    /// 出ていない・出たか分からない
    Bad(String),
}

/// `open` はまだ送る時間の途中でやり直せること、`error` はその日の最後の失敗
fn fate(day: NaiveDate, slot: Slot, seen: &Seen, open: bool, error: Option<&str>) -> Fate {
    use FlowActionState::{Done, Failed, Reserved, Unknown};
    let d = format!("{} {}", day.format("%m/%d"), slot.word());
    let missing = |why: &str| Fate::Bad(format!("{d} 1 通は出ていません（{why}）"));
    match seen {
        Seen::Row(Done, r) if r == NOT_MADE => Fate::Bad(format!("{d} 1 通は、{NOT_MADE}")),
        Seen::Row(Done, _) => Fate::Sent,
        Seen::Row(Reserved, _) if open => Fate::Waiting,
        Seen::Row(Unknown | Reserved, r) => Fate::Bad(format!(
            "{d} 1 通は、出たか分かりません。送り直していないので、チャンネルを見てください（{}）",
            if r.is_empty() { "送っている途中で止まりました" } else { r }
        )),
        Seen::Nothing | Seen::Row(Failed, _) if open => Fate::Waiting,
        Seen::Row(Failed, r) => missing(r),
        Seen::Nothing => missing(error.unwrap_or(
            "送る時間に送った記録がありません。アプリが止まっていたか、送る時間の後に動かし始めました",
        )),
    }
}

/// 1 通が出たかの見張り
#[derive(Default)]
struct Watch {
    /// もう変わらない記録 (読み直さない)
    settled: BTreeMap<(NaiveDate, Slot), Seen>,
    errors: BTreeMap<(NaiveDate, Slot), String>,
    last_ok: Option<DateTime<chrono::Utc>>,
}

/// 見張りに書く中身
#[derive(Debug, PartialEq)]
struct Report {
    /// 出ていない・分からない一番古い 1 通の (日, 送る時刻の分)
    since: Option<(NaiveDate, i64)>,
    note: String,
}

fn key_of(day: NaiveDate, slot: Slot) -> String {
    match slot {
        Slot::Morning => format!("MAEKAKU:{day}"),
        Slot::Evening => format!("MAEKAKU:{day}:evening"),
    }
}

impl Watch {
    async fn seen(
        &mut self,
        audit: &crate::audit::AuditDb,
        one: (NaiveDate, Slot),
        over: bool,
        now: DateTime<FixedOffset>,
    ) -> Result<Seen, String> {
        if let Some(s) = self.settled.get(&one) {
            return Ok(s.clone());
        }
        let key = key_of(one.0, one.1);
        let rows = actions::load(audit, &key, now.with_timezone(&chrono::Utc)).await?;
        let Some(r) = rows.into_iter().next() else {
            if over {
                self.settled.insert(one, Seen::Nothing);
            }
            return Ok(Seen::Nothing);
        };
        if r.state == FlowActionState::Done {
            let at = DateTime::parse_from_rfc3339(&r.at)
                .ok()
                .map(|t| t.with_timezone(&chrono::Utc));
            self.last_ok = self.last_ok.max(at);
        }
        let seen = Seen::Row(r.state, r.result);
        // 「分からない」は、管理者が結果を入れると変わるので読み直す
        if r.state == FlowActionState::Done || (over && r.state == FlowActionState::Failed) {
            self.settled.insert(one, seen.clone());
        }
        Ok(seen)
    }

    /// 今日 (送る時刻を過ぎた分) と前の営業日の 1 通を確かめる。`gave_up` はもう試さない 1 通
    async fn check(
        &mut self,
        audit: &crate::audit::AuditDb,
        now: DateTime<FixedOffset>,
        plan: &[(Slot, i64)],
        cal: &BusinessCalendar,
        gave_up: &[Slot],
    ) -> Report {
        let day = now.date_naive();
        let m = chrono::Timelike::num_seconds_from_midnight(&now) as i64 / 60;
        let prev = cal.sub(day, 1);
        self.settled.retain(|(d, _), _| *d >= prev);
        self.errors.retain(|(d, _), _| *d >= prev);
        let mut all: Vec<(NaiveDate, Slot, i64)> =
            plan.iter().map(|(s, at)| (prev, *s, *at)).collect();
        if cal.is_business_day(day) {
            let passed = plan.iter().filter(|(_, at)| m >= *at);
            all.extend(passed.map(|(s, at)| (day, *s, *at)));
        }
        let (mut since, mut notes, mut waiting) = (None, Vec::new(), false);
        for (d, slot, at) in all {
            let one = (d, slot);
            let in_time = d == day && m < at + CATCH_UP_MINUTES;
            let seen = match self.seen(audit, one, !in_time, now).await {
                Ok(s) => s,
                Err(e) => {
                    since = since.or(Some((d, at)));
                    notes.push(format!(
                        "送った記録を読めず、{} の 1 通が出たか分かりません（{e}）",
                        d.format("%m/%d")
                    ));
                    break;
                }
            };
            let error = self.errors.get(&one).map(String::as_str);
            // 動かし始める前の日は数えない
            if d != day && seen == Seen::Nothing && error.is_none() {
                match actions::any_between(audit, "MAEKAKU:", &key_of(d, slot)).await {
                    Ok(false) => continue,
                    Ok(true) => {}
                    Err(_) => {
                        self.settled.remove(&one);
                        continue;
                    }
                }
            }
            let open = in_time && !gave_up.contains(&slot);
            match fate(d, slot, &seen, open, error) {
                Fate::Sent => {}
                Fate::Waiting => waiting = true,
                Fate::Bad(n) => {
                    since = since.or(Some((d, at)));
                    notes.push(n);
                }
            }
        }
        if notes.is_empty() && waiting {
            notes.push("今の時間の 1 通はまだ送っていません（送る時間の途中です）".into());
        }
        Report {
            since,
            note: notes.join("。"),
        }
    }

    fn write(&self, r: Report) {
        let since = r.since.map(|(d, at)| {
            (d.and_time(chrono::NaiveTime::MIN) + Duration::minutes(at) - Duration::hours(9))
                .and_utc()
        });
        let failures = u32::from(since.is_some());
        crate::bg_retry::report(MAEKAKU_MORNING, failures, 1, since, self.last_ok);
        crate::bg_retry::describe(MAEKAKU_MORNING, r.note);
    }
}

/// 送れるかどうかも分からない状態を、見張りに書く
fn report_blocked(why: String, last_ok: Option<DateTime<chrono::Utc>>) {
    let now = Some(chrono::Utc::now());
    crate::bg_retry::report(MAEKAKU_MORNING, 1, 1, now, last_ok);
    crate::bg_retry::describe(MAEKAKU_MORNING, why);
}

impl Today {
    /// 試すなら回数を足して true
    fn take(&mut self, now: DateTime<FixedOffset>) -> bool {
        if self.day != Some(now.date_naive()) {
            *self = Self {
                day: Some(now.date_naive()),
                ..Default::default()
            };
        }
        let waited = self
            .last
            .is_none_or(|t| now - t >= Duration::minutes(RETRY_MINUTES));
        if self.done || self.tries >= ATTEMPTS || !waited {
            return false;
        }
        self.tries += 1;
        self.last = Some(now);
        true
    }
}

/// 朝の周回を始める。動かす設定でなければ何もしない
pub fn spawn_worker(state: Arc<crate::AppState>) {
    if !FlowState::global().enabled || SLACK.mode() != FlowSwitchMode::Auto {
        if SLACK.mode() == FlowSwitchMode::Auto {
            report_blocked(
                "FLOW_ENABLED が入っていないので、始められません。1 通も出ません".into(),
                None,
            );
        }
        tracing::info!("前確のまとめ: 無効 (FLOW_ENABLED=1 と FLOW_MAEKAKU_SLACK=auto のときだけ)");
        return;
    }
    let (Some(hubspot), Some(audit)) = (state.crm_hubspot(), state.audit.clone()) else {
        tracing::warn!("前確のまとめ: 無効 (HubSpot の鍵か監査 DB が無い)");
        report_blocked(
            "HubSpot の鍵か監査 DB が無いので、始められません。1 通も出ません".into(),
            None,
        );
        return;
    };
    let hubspot = Arc::new(hubspot.background());
    tracing::info!("前確のまとめ: 有効");
    tokio::spawn(async move {
        loop {
            let (s, h, a) = (state.clone(), hubspot.clone(), audit.clone());
            let run = tokio::spawn(async move {
                let (mut today, mut watch) = (BTreeMap::new(), Watch::default());
                loop {
                    tick(&s, &h, &a, &mut today, &mut watch).await;
                    tokio::time::sleep(TICK).await;
                }
            });
            // 終わらない周回なので、ここに来るのは途中で落ちたときだけ。始め直す (送ったかは監査 DB の記録で決まる)
            let _: Result<(), _> = run.await;
            tracing::error!("前確のまとめ: 周回が途中で止まりました。始め直します");
            report_blocked(
                "周回が途中で止まり、始め直しています。今日の 1 通が出たか分かりません".into(),
                None,
            );
            tokio::time::sleep(TICK).await;
        }
    });
}

async fn tick(
    state: &Arc<crate::AppState>,
    hubspot: &Arc<HubSpotClient>,
    audit: &crate::audit::AuditDb,
    today: &mut BTreeMap<Slot, Today>,
    watch: &mut Watch,
) {
    let now = chrono::Utc::now().with_timezone(&jst());
    // 設定を読めないと、送る時刻も送り先も決められない。次の周回で読み直す
    let stored = match super::super::settings::load(audit).await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "前確のまとめ: 設定を読めませんでした");
            // 今日の分がもう出ていれば、前の書き込みのままにする
            let sent = |s| {
                let seen = watch.settled.get(&(now.date_naive(), s));
                matches!(seen, Some(Seen::Row(FlowActionState::Done, _)))
            };
            let m = chrono::Timelike::num_seconds_from_midnight(&now) / 60;
            if !sent(Slot::Morning) || (m >= 16 * 60 && !sent(Slot::Evening)) {
                report_blocked(
                    format!("設定を読めないので、1 通を送れません。今日の分が出たかも分かりません（{e}）"),
                    watch.last_ok,
                );
            }
            return;
        }
    };
    let ctx = DraftCtx {
        state: state.clone(),
        hubspot: Some(hubspot.clone()),
        audit: Some(audit.clone()),
        now,
        actions: vec![],
        records: vec![],
        unread: false,
        stored_settings: Arc::new(stored),
        folded_from: None,
        sent_urls: Arc::default(),
        fresh: false,
    };
    let cfg = FlowState::effective(&FlowState::global().settings(Some(audit)).await);
    let (days, yearly) = cfg.holiday_set();
    let cal = BusinessCalendar::new(days, yearly);
    let plan = plan_of(&ctx);
    for (slot, at) in &plan {
        let t = today.entry(*slot).or_default();
        if due(now, *at, &cal) && t.take(now) {
            attempt(&ctx, audit, &cal, (*slot, *at), t, watch).await;
        }
    }
    let gave_up: Vec<Slot> = (today.iter())
        .filter(|(_, t)| t.gave_up && t.day == Some(now.date_naive()))
        .map(|(s, _)| *s)
        .collect();
    let report = watch.check(audit, now, &plan, &cal, &gave_up).await;
    watch.write(report);
}

/// 1 回試す。失敗の理由は見張りに出すので残す
async fn attempt(
    ctx: &DraftCtx,
    audit: &crate::audit::AuditDb,
    cal: &BusinessCalendar,
    (slot, at): (Slot, i64),
    today: &mut Today,
    watch: &mut Watch,
) {
    let now = ctx.now;
    let _task = crate::mem_watch::task(TASK);
    let last_try = today.tries >= ATTEMPTS || last_slot(now, at);
    match send_today(ctx, audit, cal, slot, last_try).await {
        // 出たかどうかは、残った記録で [`Watch`] が決める
        Ok(()) => {
            today.done = true;
            watch.errors.remove(&(now.date_naive(), slot));
        }
        Err(e) => {
            tracing::warn!(error = %e, tries = today.tries, "前確のまとめ: 送れませんでした");
            today.gave_up = last_try;
            watch.errors.insert((now.date_naive(), slot), e);
        }
    }
}

/// 1 通を作って送る。`Ok` は今日はもうしない (出たとは限らない)、`Err` は後でやり直す
async fn send_today(
    ctx: &DraftCtx,
    audit: &crate::audit::AuditDb,
    cal: &BusinessCalendar,
    slot: Slot,
    last_try: bool,
) -> Result<(), String> {
    let channel = slack_channel(ctx);
    let token = ["FLOW_MAEKAKU_SLACK_TOKEN", "TALK_REVIEW_SLACK_BOT_TOKEN"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()))
        .map(|v| v.trim().to_string());
    let Some(token) = token else {
        return Err("Slack の Bot のトークンがありません".into());
    };
    if channel.is_empty() {
        return Err("投稿先のチャンネルが設定されていません".into());
    }
    let day = ctx.now.date_naive();
    // もう送った・届いたか分からないなら、HubSpot を読まずに終わる
    let id = ActionId::new(&key_of(day, slot), "premeeting", "slack");
    let before = actions::load(audit, &id.task_key, ctx.now.with_timezone(&chrono::Utc)).await?;
    if before.iter().any(|a| a.state != FlowActionState::Failed) {
        return Ok(());
    }
    let target = cal.add(day + Duration::days(1), 0);
    let (text, made) = match compose(&DRAFTER, ctx, target, slot, JUDGE_WAIT).await {
        Ok(t) => (t, true),
        Err(e) if last_try => {
            tracing::warn!(error = %e.0, "前確のまとめ: 作れませんでした");
            (escape(&failed_text(target, slot)), false)
        }
        Err(e) => return Err(e.0),
    };
    let sent = actions::once_auto(audit, &id, &SLACK, move || async move {
        match post(SLACK_API, &token, &channel, &text).await {
            SendOutcome::Done(_) if !made => SendOutcome::Done(NOT_MADE.into()),
            o => o,
        }
    })
    .await?;
    match sent {
        // スイッチが閉じていた
        None => Ok(()),
        Some(r) if r.action.state == FlowActionState::Failed => Err(r.action.result),
        Some(r) => {
            tracing::info!(state = ?r.action.state, "前確のまとめ: 送り終えました");
            Ok(())
        }
    }
}

fn failed_text(target: NaiveDate, slot: Slot) -> String {
    let (days, look) = match slot {
        Slot::Morning => ("今日と", "今日と翌営業日"),
        Slot::Evening => ("", "翌営業日"),
    };
    format!(
        "前確チェック（{days}{}の商談）を作れませんでした。HubSpot の取引を読めていません。該当 0 件という意味ではありません。HubSpot で{look}の商談を確かめてください。",
        target.format("%m/%d")
    )
}

/// 投稿を 1 回だけする (`text` は [`escape`] 済み)。届いたか分からないときは「分からない」(送り直さない)
async fn post(api: &str, token: &str, channel: &str, text: &str) -> SendOutcome {
    let http = match reqwest::Client::builder()
        .timeout(StdDuration::from_secs(20))
        .build()
    {
        Ok(h) => h,
        Err(_) => return SendOutcome::Failed("通信の用意ができませんでした".into()),
    };
    let body = json!({
        "channel": channel,
        "text": text,
        "unfurl_links": false,
        "unfurl_media": false
    });
    match chat_post(&http, api, token, &body).await {
        Ok(_) => SendOutcome::Done("チャンネルへ送りました".into()),
        Err(e) if e.maybe_sent || MAYBE_POSTED.contains(&e.reason.as_str()) => {
            SendOutcome::Unknown(format!("Slack の答え: {}", e.reason))
        }
        Err(e) => SendOutcome::Failed(format!("送れませんでした（{}）", e.reason)),
    }
}

/// アポ日確定にいる取引を全部読む (ID の順に続きを読む)。
/// 途中のページが少なく返ることがあるので、0 件のページが返るまで続け、最初の `total` に足りなければ失敗にする
async fn read_deals(hs: &HubSpotClient) -> Result<Vec<HubSpotRecord>, DraftError> {
    let entered = maekaku::entered_prop();
    let mut out: Vec<HubSpotRecord> = Vec::new();
    let mut last = "0".to_string();
    let mut total: Option<u64> = None;
    for _ in 0..MAX_PAGES {
        let v = hs
            .search(
                "deals",
                json!({
                    "filterGroups": [{"filters": [
                        {"propertyName": "dealstage", "operator": "EQ", "value": maekaku::APPO_STAGE},
                        {"propertyName": "hs_object_id", "operator": "GT", "value": last}
                    ]}],
                    "sorts": [{"propertyName": "hs_object_id", "direction": "ASCENDING"}],
                    "properties": [
                        "dealname", "hubspot_owner_id",
                        maekaku::DATE_PROPS[0], maekaku::DATE_PROPS[1], TIME_PROP, entered
                    ],
                    "limit": PAGE
                }),
            )
            .await?;
        // 形が違う応答を「0 件」と読まない
        let rows = v
            .get("results")
            .and_then(Value::as_array)
            .and_then(|r| {
                r.iter()
                    .map(|x| crate::hubspot::client::parse_record(x).ok())
                    .collect::<Option<Vec<HubSpotRecord>>>()
            })
            .ok_or_else(|| DraftError("取引の検索の応答を読めませんでした".into()))?;
        let all = match total {
            Some(t) => t,
            None => v
                .get("total")
                .and_then(Value::as_u64)
                .ok_or_else(|| DraftError("取引の検索の応答を読めませんでした".into()))?,
        };
        total = Some(all);
        let Some(r) = rows.last() else {
            if (out.len() as u64) < all {
                return Err(DraftError(format!(
                    "アポ日確定の取引 {all} 件のうち {} 件しか読めませんでした",
                    out.len()
                )));
            }
            return Ok(out);
        };
        last = r.id.clone();
        out.extend(rows);
    }
    Err(DraftError(
        "アポ日確定の取引が多すぎて、全部は読めませんでした".into(),
    ))
}

/// 1 つの取引の、判定に使う分
struct Target {
    meeting: NaiveDate,
    /// 商談の時刻 (0 時からの分)。読めなければ None
    minutes: Option<i64>,
    /// 取引へのリンクと担当
    base: String,
    entered: Option<DateTime<FixedOffset>>,
    /// 付いている通話。None は読めなかった
    calls: Option<Vec<CallMeta>>,
}

/// まとめの 1 通の文を作る (読むだけ)。`wait` は判定を待つ最長。そのまま Slack に渡せる形 ([`escape`] 済み・取引へのリンクつき)
async fn compose(
    drafter: &Premeeting,
    ctx: &DraftCtx,
    target: NaiveDate,
    slot: Slot,
    wait: StdDuration,
) -> Result<String, DraftError> {
    let hs = ctx.hubspot()?;
    let today = ctx.now.date_naive();
    let (mut undated, mut unreadable, mut stale, mut holiday) = (0, 0, 0, 0);
    // (取引, 商談の日)
    let mut targets = Vec::new();
    for d in read_deals(hs).await? {
        let written = maekaku::DATE_PROPS
            .iter()
            .any(|p| !text_of(&d.properties, p).is_empty());
        match maekaku::meeting_date(&d.properties) {
            None if written => unreadable += 1,
            None => undated += 1,
            Some(m) if m < today => stale += 1,
            Some(m) if m == target || (m == today && slot == Slot::Morning) => targets.push((d, m)),
            // 今日と翌営業日の間 (土日・祝日)
            Some(m) if m > today && m < target => holiday += 1,
            Some(_) => {}
        }
    }

    let ids: Vec<String> = targets.iter().map(|(d, _)| d.id.clone()).collect();
    let (mut calls_of, mut contacts_of) = if ids.is_empty() {
        Default::default()
    } else {
        (
            hs.batch_association_ids_complete("deals", "calls", &ids)
                .await?,
            hs.batch_association_ids_complete("deals", "contacts", &ids)
                .await?,
        )
    };
    let judge = drafter.judge();
    let transcripts = drafter.transcripts();
    let cutoff = setting_u64(ctx, &CUTOFF_MINUTES) as i64;
    let max_calls = setting_u64(ctx, &MAX_CALLS) as usize;
    let mut owners: BTreeMap<String, Option<String>> = BTreeMap::new();
    let portal = hubspot_portal_id();
    let mut read = Vec::new();
    for (d, meeting) in &targets {
        let owner_id = text_of(&d.properties, "hubspot_owner_id");
        if !owners.contains_key(&owner_id) {
            owners.insert(owner_id.clone(), read_owner_name(hs, &owner_id).await);
        }
        let name = text_of(&d.properties, "dealname");
        let name = if name.is_empty() {
            "（取引名なし）".to_string()
        } else {
            name
        };
        // 取引へのリンク。「|」は Slack のリンクの区切りなので置き換える
        let link = format!(
            "<{}|{}>",
            record_url(&portal, RecordType::Deal, &d.id),
            escape(&name).replace('|', "｜")
        );
        let base = match &owners[&owner_id] {
            Some(o) => format!("{link}（担当: {}）", escape(o)),
            None => format!("{link}（担当が分かりません）"),
        };
        let direct = calls_of.remove(&d.id).unwrap_or_default();
        let contacts = contacts_of.remove(&d.id).unwrap_or_default();
        read.push(Target {
            meeting: *meeting,
            minutes: parse_jikan(&text_of(&d.properties, TIME_PROP)),
            base,
            entered: maekaku::entered_at(&d.properties),
            // 1 件の失敗で全体を止めない
            calls: read_calls(hs, direct, &contacts).await.ok(),
        });
    }
    // 判定は全部の取引を並べて待つ (1 件ずつ待つと、送る時間に間に合わない)
    let by = Judging {
        judge: judge.as_ref(),
        zoom: transcripts.as_ref(),
        memory: &drafter.memory,
        limit: wait,
    };
    let lines = futures::future::join_all(read.iter().map(|t| async move {
        // 読めなかったのを「未実施」にしない
        let Some(calls) = &t.calls else {
            let why = "通話の記録を読めませんでした → 記録を確かめてください";
            return (t.meeting, Status::Unjudged, format!("{} — {why}", t.base));
        };
        let after = maekaku::calls_after_cutoff(t.entered, calls, cutoff);
        let untimed = calls.iter().filter(|c| c.at.is_none()).count();
        let meeting = maekaku::Meeting {
            day: t.meeting,
            minutes: t.minutes,
        };
        let mut judged = maekaku::judge_calls(by, meeting, &after, max_calls).await;
        for j in &mut judged {
            // 下書きの画面向けの「作り直すと」は、送る文には合わない
            if j.failure.as_deref() == Some(maekaku::TOO_SLOW) {
                j.failure = Some("判定が間に合いませんでした".into());
            }
        }
        let mut o = maekaku::decide(t.entered, &after, &judged, untimed);
        if by.judge.is_none() {
            if let Some(r) = maekaku::unjudged_reason(&o) {
                o.reason = r;
            }
        }
        o.reason = escape(&o.reason);
        (t.meeting, o.status, o.line(&t.base))
    }))
    .await;
    let of = |day: NaiveDate| -> Vec<(Status, String)> {
        let hit = lines.iter().filter(|(m, ..)| *m == day);
        hit.map(|(_, s, l)| (*s, l.clone())).collect()
    };
    let (today_lines, lines) = (of(today), of(target));
    let at = ctx.now.format("%Y-%m-%d %H:%M").to_string();
    let mut text = maekaku::summary_text(&maekaku::Summary {
        today,
        target,
        today_lines: (slot == Slot::Morning).then_some(&today_lines),
        lines: &lines,
        undated,
        stale,
        at: &at,
        ai: judge.is_some(),
    });
    if holiday > 0 {
        text.push_str(&format!(
            "\nその前の休みの日に商談予定の取引が {holiday} 件あります。対象に入れていません（日付が正しいか確かめてください）"
        ));
    }
    if unreadable > 0 {
        text.push_str(&format!(
            "\n商談予定日を読めない取引が {unreadable} 件あります。対象に入れていません"
        ));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{client, spawn_fake};
    use super::*;

    fn at(s: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(s).unwrap()
    }

    #[test]
    fn 営業日の送る時刻から2時間だけ動く() {
        let cal = cs_assigned::calendar(&[]);
        for (now, want) in [
            ("2026-12-15T07:59:00+09:00", false),
            ("2026-12-15T08:00:00+09:00", true),
            ("2026-12-15T09:59:00+09:00", true),
            ("2026-12-15T10:00:00+09:00", false),
            // 土曜・元日
            ("2026-12-19T08:00:00+09:00", false),
            ("2027-01-01T08:00:00+09:00", false),
        ] {
            assert_eq!(due(at(now), 8 * 60, &cal), want, "{now}");
        }
        // 送る時間の最後の回 (次にやり直すころには時間が終わっている)
        assert!(!last_slot(at("2026-12-15T09:40:00+09:00"), 8 * 60));
        assert!(last_slot(at("2026-12-15T09:46:00+09:00"), 8 * 60));
        assert!((SLACK_TIME.check)(&json!("08:30")).is_ok());
        assert!((SLACK_TIME.check)(&json!("朝")).is_err());
    }

    #[test]
    fn やり直しは10分あけて3回まで_日が変われば戻る() {
        let mut t = Today::default();
        assert!(t.take(at("2026-12-15T08:00:00+09:00")));
        assert!(!t.take(at("2026-12-15T08:05:00+09:00")));
        assert!(t.take(at("2026-12-15T08:10:00+09:00")));
        assert!(t.take(at("2026-12-15T08:20:00+09:00")));
        assert!(!t.take(at("2026-12-15T08:30:00+09:00")));
        assert!(t.take(at("2026-12-16T08:00:00+09:00")));
        t.done = true;
        assert!(!t.take(at("2026-12-16T08:30:00+09:00")));
    }

    fn deal(id: &str, name: &str, day: &str) -> Value {
        json!({"id": id, "properties": {
            "dealname": name,
            "hubspot_owner_id": "9",
            "scheduled_business_meeting_date": day,
            (maekaku::entered_prop()): "2026-12-10T01:00:00Z"
        }})
    }

    /// 11 = 架電なし、12 = 通話の本文を読めない、ほかは対象外
    fn deals() -> Vec<Value> {
        vec![
            deal("11", "架空A & B", "2026-12-16"),
            deal("12", "架空C", "2026-12-16"),
            deal("13", "予定日なし", ""),
            deal("14", "読めない", "いつか"),
            deal("15", "過ぎた", "2026-12-01"),
            deal("16", "先の日", "2026-12-20"),
            deal("17", "今日の<社|名>", "2026-12-15"),
        ]
    }

    /// 関連が無いことの答え
    fn none(ids: &[&str]) -> Value {
        json!([{
            "subCategory": "crm.associations.NO_ASSOCIATIONS_FOUND",
            "context": {"fromObjectId": ids}
        }])
    }

    /// 検索の続き (ID の順)。1 回に `page` 件まで返す
    fn page_of(deals: &[Value], total: usize, page: usize, b: &Value) -> Value {
        let after: u64 = b["filterGroups"][0]["filters"][1]["value"]
            .as_str()
            .and_then(|v| v.parse().ok())
            .unwrap();
        let rows: Vec<&Value> = deals
            .iter()
            .filter(|d| d["id"].as_str().unwrap().parse::<u64>().unwrap() > after)
            .take(page)
            .collect();
        json!({"total": total, "results": rows})
    }

    #[tokio::test]
    async fn 途中のページが少なくても最後まで読み_足りなければ失敗にする() {
        let all: Vec<Value> = (1000..1201)
            .map(|i| deal(&i.to_string(), "架空", "2026-12-16"))
            .collect();
        for (have, total, ok) in [(201, 201, true), (199, 201, false)] {
            let rows = all[..have].to_vec();
            let (base, seen) = spawn_fake(Arc::new(move |_: &str, _: &str, b: &Value| {
                page_of(&rows, total, 150, b)
            }))
            .await;
            let r = read_deals(&client(&base)).await;
            assert_eq!(seen.lock().unwrap().len(), 3, "0 件のページまで読む");
            match r {
                Ok(v) => assert!(ok && v.len() == 201),
                Err(e) => assert!(!ok && e.0.contains("201 件のうち 199 件"), "{}", e.0),
            }
        }
    }

    async fn text_with(deals: Vec<Value>, slot: Slot) -> Result<String, DraftError> {
        let (base, seen) = spawn_fake(Arc::new(
            move |_m: &str, path: &str, b: &Value| match path {
                "/crm/v3/objects/deals/search" => page_of(&deals, deals.len(), 200, b),
                "/crm/v3/owners/9" => json!({"id": "9", "lastName": "担当", "firstName": "一号"}),
                "/crm/v4/associations/deals/calls/batch/read" => json!({"results": [
                    {"from": {"id": "12"}, "to": [{"toObjectId": "501"}]}
                ], "errors": none(&["11", "17"])}),
                "/crm/v4/associations/deals/contacts/batch/read" => {
                    json!({"results": [], "errors": none(&["11", "12", "17"])})
                }
                // 形が違う応答 = 読めない
                "/crm/v3/objects/calls/batch/read" => json!("壊れた応答"),
                _ => json!({"results": []}),
            },
        ))
        .await;
        let ctx = DraftCtx::for_test(Some(client(&base)), None);
        let p = Premeeting {
            judge: None,
            transcripts: None,
            memory: JudgeMemory::new(),
            judge_limit: StdDuration::from_secs(1),
            zoom: Some(ZoomState::NotConfigured),
        };
        let day = NaiveDate::from_ymd_opt(2026, 12, 16).unwrap();
        let r = compose(&p, &ctx, day, slot, StdDuration::from_secs(1)).await;
        assert!(seen.lock().unwrap().iter().all(|(m, _)| m != "PATCH"));
        r
    }

    #[tokio::test]
    async fn 翌営業日の商談だけを並べ_数えられないものは分けて出す() {
        let t = text_with(deals(), Slot::Morning).await.unwrap();
        assert!(t.contains("12/16の商談 2件"), "{t}");
        // 今日の商談が先に並ぶ。取引名は HubSpot へのリンクで、Slack の記号は置き換える
        assert!(t.starts_with("📅 今日の商談(12/15 1件)"), "{t}");
        assert!(
            t.contains("/record/0-3/17/|今日の&lt;社｜名&gt;>（担当: 担当一号） — アポ確定"),
            "{t}"
        );
        assert!(t.contains("→ 商談の前に前確を"), "{t}");
        assert!(
            t.contains("/record/0-3/11/|架空A &amp; B>（担当: 担当一号） — アポ確定"),
            "{t}"
        );
        assert!(
            t.contains("|架空C>（担当: 担当一号） — 通話の記録を読めませんでした"),
            "{t}"
        );
        assert!(t.contains("未入力のアポ確定 1件"), "{t}");
        assert!(t.contains("過去のままステージ残留 1件"), "{t}");
        assert!(t.contains("読めない取引が 1 件"), "{t}");
        assert!(!t.contains("先の日"), "{t}");

        // 夕方の 1 通は翌営業日の分だけ
        let e = text_with(deals(), Slot::Evening).await.unwrap();
        assert!(e.starts_with("📞 前確チェック(12/16の商談 2件)"), "{e}");
        assert!(!e.contains("今日の&lt;") && !e.contains("📅"), "{e}");

        let none = text_with(vec![], Slot::Morning).await.unwrap();
        assert!(
            none.contains("翌営業日に商談予定の案件はありません"),
            "{none}"
        );
    }

    #[tokio::test]
    async fn 取引を読めなければ対象なしと言わない() {
        let (base, _) =
            spawn_fake(Arc::new(|_m: &str, _p: &str, _b: &Value| json!({"x": 1}))).await;
        let ctx = DraftCtx::for_test(Some(client(&base)), None);
        let day = NaiveDate::from_ymd_opt(2026, 12, 16).unwrap();
        let wait = StdDuration::from_secs(1);
        assert!(compose(&DRAFTER, &ctx, day, Slot::Morning, wait)
            .await
            .is_err());
        for s in [Slot::Morning, Slot::Evening] {
            let t = failed_text(day, s);
            assert!(t.contains("該当 0 件という意味ではありません"));
            assert_eq!(t.contains("今日と"), s == Slot::Morning);
        }
    }

    #[tokio::test]
    async fn 送った結果を分ける() {
        let ok = spawn_fake(Arc::new(|_: &str, _: &str, b: &Value| {
            assert_eq!(b["channel"], "C1");
            // 文は作る側で置き換え済み。リンクを壊さないよう、そのまま送る
            assert_eq!(b["text"], "<https://x|A &amp; B>");
            json!({"ok": true, "ts": "1.2"})
        }))
        .await
        .0;
        assert!(matches!(
            post(&ok, "t", "C1", "<https://x|A &amp; B>").await,
            SendOutcome::Done(_)
        ));
        let ng = spawn_fake(Arc::new(
            |_: &str, _: &str, _: &Value| json!({"ok": false, "error": "channel_not_found"}),
        ))
        .await
        .0;
        assert!(matches!(
            post(&ng, "t", "C1", "x").await,
            SendOutcome::Failed(_)
        ));
        // 応答が読めない = 届いたかもしれない
        let odd = spawn_fake(Arc::new(|_: &str, _: &str, _: &Value| json!({"ok": true})))
            .await
            .0;
        assert!(matches!(
            post(&odd, "t", "C1", "x").await,
            SendOutcome::Unknown(_)
        ));
    }

    #[tokio::test]
    async fn slack_の中の失敗は届いたか分からないとする() {
        for e in ["internal_error", "fatal_error"] {
            let base = spawn_fake(Arc::new(
                move |_: &str, _: &str, _: &Value| json!({"ok": false, "error": e}),
            ))
            .await
            .0;
            assert!(
                matches!(post(&base, "t", "C1", "x").await, SendOutcome::Unknown(_)),
                "{e}"
            );
        }
    }

    const PLAN: [(Slot, i64); 1] = [(Slot::Morning, 8 * 60)];

    /// その日の 1 通の記録を、本番と同じ道で残す
    async fn put(audit: &crate::audit::AuditDb, day: &str, outcome: SendOutcome) {
        let id = ActionId::new(&format!("MAEKAKU:{day}"), "premeeting", "slack");
        actions::once(audit, &id, "auto", actions::What::send(), move || async {
            outcome
        })
        .await
        .unwrap();
    }

    async fn look(audit: &crate::audit::AuditDb, now: &str, gave_up: bool) -> Report {
        let cal = cs_assigned::calendar(&[]);
        Watch::default()
            .check(
                audit,
                at(now),
                &PLAN,
                &cal,
                if gave_up { &[Slot::Morning] } else { &[] },
            )
            .await
    }

    #[tokio::test]
    async fn 送れたと言えない日は理由を付けて見張りに出す() {
        let (audit, conn) = crate::audit::fake_turso::start_sqlite_audit().await;
        // 動かし始める前 (記録が 1 つも無い)。休みの日と、送る時刻の前は何も言わない
        for now in ["2026-12-13T09:00:00+09:00", "2026-12-14T07:00:00+09:00"] {
            let r = look(&audit, now, false).await;
            assert!(r.since.is_none() && r.note.is_empty(), "{r:?}");
        }
        // 送る時間の途中はまだ。あきらめた後と、時間が終わった後 (起動が遅れた日も) は出ていない
        let r = look(&audit, "2026-12-14T08:20:00+09:00", false).await;
        assert!(
            r.since.is_none() && r.note.contains("まだ送っていません"),
            "{r:?}"
        );
        for (now, gave_up) in [
            ("2026-12-14T08:20:00+09:00", true),
            ("2026-12-14T13:00:00+09:00", false),
        ] {
            let r = look(&audit, now, gave_up).await;
            assert!(r.since.is_some(), "{r:?}");
            assert!(r.note.contains("12/14 朝の 1 通は出ていません"), "{r:?}");
        }

        // 送れた日は正常。次の日の朝の前も正常のまま
        put(&audit, "2026-12-14", SendOutcome::Done("送りました".into())).await;
        for now in ["2026-12-14T08:06:00+09:00", "2026-12-15T07:30:00+09:00"] {
            let r = look(&audit, now, false).await;
            assert!(r.since.is_none() && r.note.is_empty(), "{r:?}");
        }
        // 前の営業日に朝の間ずっと止まっていた
        let r = look(&audit, "2026-12-16T08:01:00+09:00", false).await;
        assert!(r.note.contains("12/15 朝の 1 通は出ていません"), "{r:?}");

        // 届いたか分からないときは、その場ですぐ出し、次の営業日の朝にも残す
        put(
            &audit,
            "2026-12-16",
            SendOutcome::Unknown("Slack の答え: x".into()),
        )
        .await;
        for now in ["2026-12-16T08:06:00+09:00", "2026-12-17T08:01:00+09:00"] {
            let r = look(&audit, now, false).await;
            assert!(r.since.is_some(), "{r:?}");
            assert!(
                r.note.contains("12/16 朝の 1 通は、出たか分かりません"),
                "{r:?}"
            );
        }
        // 断られた
        put(
            &audit,
            "2026-12-17",
            SendOutcome::Failed("送れませんでした（x）".into()),
        )
        .await;
        let r = look(&audit, "2026-12-17T10:00:00+09:00", false).await;
        assert!(
            r.note
                .contains("12/17 朝の 1 通は出ていません（送れませんでした（x））"),
            "{r:?}"
        );
        // 「作れませんでした」とだけ送った
        put(&audit, "2026-12-18", SendOutcome::Done(NOT_MADE.into())).await;
        let r = look(&audit, "2026-12-18T10:00:00+09:00", false).await;
        assert!(
            r.since.is_some() && r.note.contains("とだけ送りました"),
            "{r:?}"
        );

        // 送っている途中で止まった (予約のまま)。時間の途中は待ち、終わったら分からない
        put(&audit, "2026-12-21", SendOutcome::Done("x".into())).await;
        conn.lock()
            .unwrap()
            .execute(
                "UPDATE flow_actions SET state = 'reserved', result = '', \
                 reserved_at = '2026-12-20T23:01:00.000Z' WHERE task_key = 'MAEKAKU:2026-12-21'",
                [],
            )
            .unwrap();
        let r = look(&audit, "2026-12-21T08:05:00+09:00", true).await;
        assert!(
            r.note.contains("12/21 朝の 1 通は、出たか分かりません"),
            "{r:?}"
        );
        let r = look(&audit, "2026-12-21T08:30:00+09:00", false).await;
        assert!(
            r.note.contains("12/21 朝の 1 通は、出たか分かりません"),
            "{r:?}"
        );

        // 記録を読めない
        conn.lock()
            .unwrap()
            .execute("DROP TABLE flow_actions", [])
            .unwrap();
        let r = look(&audit, "2026-12-21T08:30:00+09:00", false).await;
        assert!(
            r.since.is_some() && r.note.contains("記録を読めず"),
            "{r:?}"
        );
    }

    #[tokio::test]
    async fn 夕方の1通は朝とは別に1日1回で_出ていなければ見張りに出す() {
        assert!((EVENING_TIME.check)(&json!("")).is_ok());
        assert!((EVENING_TIME.check)(&json!("16:00")).is_ok());
        assert!((EVENING_TIME.check)(&json!("09:00")).is_err());

        let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
        let cal = cs_assigned::calendar(&[]);
        let plan = [(Slot::Morning, 8 * 60), (Slot::Evening, 16 * 60)];
        put(&audit, "2026-12-14", SendOutcome::Done("x".into())).await;
        let mut w = Watch::default();
        // 朝の分が出ていても、夕方の分は別に見る
        for (now, want) in [
            ("2026-12-14T15:00:00+09:00", None),
            ("2026-12-14T16:10:00+09:00", Some("まだ送っていません")),
            (
                "2026-12-14T18:10:00+09:00",
                Some("12/14 夕方の 1 通は出ていません"),
            ),
            (
                "2026-12-15T07:30:00+09:00",
                Some("12/14 夕方の 1 通は出ていません"),
            ),
        ] {
            let r = w.check(&audit, at(now), &plan, &cal, &[]).await;
            match want {
                None => assert!(r.note.is_empty(), "{now} {r:?}"),
                Some(x) => assert!(r.note.contains(x), "{now} {r:?}"),
            }
        }
        put(&audit, "2026-12-14:evening", SendOutcome::Done("x".into())).await;
        let r = Watch::default()
            .check(&audit, at("2026-12-15T07:30:00+09:00"), &plan, &cal, &[])
            .await;
        assert!(r.since.is_none() && r.note.is_empty(), "{r:?}");
    }

    #[test]
    fn 始められない_設定を読めないときは_理由が見張りの表に出る() {
        report_blocked("設定を読めないので、1 通を送れません".into(), None);
        let now = at("2026-12-15T09:00:00+09:00");
        let rows = crate::flow::watch::bg_rows(&crate::bg_retry::snapshot(), now);
        let r = rows.iter().find(|r| r.name == MAEKAKU_MORNING).unwrap();
        assert_eq!(r.state, crate::flow::watch::WatchState::Failed);
        assert_eq!(r.note, "設定を読めないので、1 通を送れません");
    }
}
