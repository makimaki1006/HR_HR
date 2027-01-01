//! 商談の下調べを、人が開く前に作っておく。
//!
//! 画面で開いたときは、部品の待ちが 36 秒なので、AI の答えはほぼ必ず間に合わない。
//! そこで営業日の朝の周回のあと、その日に「商談の前日の確認」(J07) の行が出ている商談の分を裏で順に作り、
//! AI の答えをその日の終わりまで覚えておく ([`AskFor::Ahead`])。人が開いたときは、同じ材料なら覚えた答えを使う。
//! 材料に欠けがある (電話・会社を読めない、文字起こしが無い、サイトが時間切れ) ときは 30 分だけ覚え、
//! 開いたときに材料 (使った電話・文字起こしの有無・主の会社・サイト) が違えば聞き直す。
//! HubSpot を読めなかった商談は作れたとみなさず、その朝のうちに 1 回だけ作り直す。
//! HubSpot を読めないことが続いて止めたときは、30 分後に 1 回だけ残りから始め直す (AI の失敗で止めたときは、その日は止める)
//!
//! - スイッチ `FLOW_MEETING_PREP_AHEAD` (既定 off。`auto` で動く)。`FLOW_MEETING_PREP_AI` が止まっていれば動かない
//! - 商談 1 件につき 1 日 1 回、同時に 2 件まで。作り始めの間をあけ、HubSpot の読み取りを朝に固めない
//! - 失敗 (枠切れを含む) が続いたら、その日は止める (人が開いたときの分を残す)。HubSpot を読めないことだけが続いたときは下のとおり
//! - 覚えるのはプロセスの中だけ。再起動で消えても、新しく作り始めるのは朝の決まった時間の間だけで、
//!   同じ間をあけて 1 件ずつ作る (昼の反映の後に、その日の分を全部作り直さない)
//! - 作るのは AI の答えだけを覚えるため。下書きそのもの (HubSpot の値・ほかの部品) は、開いたときに今までどおり作る

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, FixedOffset, NaiveDate, Timelike};

use super::*;
use crate::flow::drafts::build::Drafts;
use crate::flow::worker::{FlowState, INVITE_PARTNER};

/// 開く前に作るか (既定 off)。`auto` で動く
pub static AHEAD: Switch = Switch::up_to_auto("FLOW_MEETING_PREP_AHEAD");

/// 作り始める時刻 (日本時間)。この時刻を過ぎた最初の周回から
const START_HOUR: u32 = 8;
/// 新しく作り始めるのをやめる時刻 (仮)。昼の反映 (再起動) の後に、その日の分を作り直さないため
const STOP_HOUR: u32 = 11;
/// 1 日に作る上限 (件)。J07 の行は、その日の商談と翌営業日の商談の両方に出るので、
/// 1 日に並ぶ行は、商談の多い日の件数の 2 倍ほどになる。そこで止める (1 件につき 1 日 1 回)
const DAY_MAX: usize = 64;
/// 同時に作る数
const AT_ONCE: usize = 2;
/// 作り始めの間 (仮)。1 件で HubSpot を 8 回ほど読むので、朝の混む時間に固めない
const GAP: Duration = Duration::from_secs(90);
/// 失敗 (AI の答えを読めない・枠切れ・HubSpot を読めない) がこの回数続いたら、その日は止める
const FAIL_STOP: u32 = 3;
/// HubSpot を読めなかった商談を、その朝にもう 1 回だけ作り直すまでの間 (仮。次の周回で拾う)
const RETRY_AFTER: chrono::Duration = chrono::Duration::minutes(10);
/// HubSpot を読めないことが続いて止めたときに、残りから始め直すまでの間 (1 日 1 回だけ)
const RESUME_AFTER: chrono::Duration = chrono::Duration::minutes(30);

/// 開く前に作るときの時間の上限。AI の答えが返るまで待つ
const AHEAD_BUDGETS: Budgets = Budgets {
    part: Duration::from_secs(AI_BG_LIMIT.as_secs() + 60),
    ahead: true,
    ..BUDGETS
};

/// その日の進み具合 (プロセスの中だけ)
#[derive(Debug, Default)]
struct Day {
    day: Option<NaiveDate>,
    /// 作った (作り始めた) 取引
    done: HashSet<String>,
    /// HubSpot を読めなかったので、この時刻を過ぎたらもう 1 回だけ作る取引
    retry_at: HashMap<String, DateTime<FixedOffset>>,
    /// もう 1 回作った (作り始めた) 取引 (3 回目は作らない)
    retried: HashSet<String>,
    started: usize,
    /// 続けて失敗した数
    fails: u32,
    /// そのうち、続けて HubSpot を読めなかった数
    unread_fails: u32,
    /// HubSpot を読めないことが続いて止めたとき、この時刻を過ぎたら残りから始め直す
    resume_at: Option<DateTime<FixedOffset>>,
    /// その日に 1 回、始め直した
    resumed: bool,
    /// その日は止めた理由
    stopped: Option<&'static str>,
    running: bool,
}

/// 作らない理由
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Skip {
    Holiday,
    OutOfHours,
    Stopped,
    DayMax,
    Nothing,
}

impl Day {
    fn roll(&mut self, today: NaiveDate) {
        if self.day != Some(today) {
            let running = self.running;
            *self = Day {
                day: Some(today),
                running,
                ..Day::default()
            };
        }
    }

    /// 次に作る「やること」。その日の商談を先に、商談の日時の早い順
    fn pick(
        &mut self,
        now: DateTime<FixedOffset>,
        business_day: bool,
        tasks: &[FlowTask],
        hidden: impl Fn(&FlowTask) -> bool,
    ) -> Result<FlowTask, Skip> {
        self.roll(now.date_naive());
        if !business_day {
            return Err(Skip::Holiday);
        }
        if !(START_HOUR..STOP_HOUR).contains(&now.hour()) {
            return Err(Skip::OutOfHours);
        }
        if self.stopped.is_some() {
            match self.resume_at {
                Some(at) if now >= at => {
                    // HubSpot を読めないことが続いて止めた: 1 回だけ、残りから始め直す
                    self.stopped = None;
                    self.resume_at = None;
                    self.resumed = true;
                    self.fails = 0;
                    self.unread_fails = 0;
                }
                _ => return Err(Skip::Stopped),
            }
        }
        if self.started >= DAY_MAX {
            return Err(Skip::DayMax);
        }
        let next = tasks
            .iter()
            .filter(|t| {
                t.junction == INVITE_PARTNER
                    && build::is_deal(t)
                    && !hidden(t)
                    && (!self.done.contains(&t.object_id)
                        || self.retry_at.get(&t.object_id).is_some_and(|at| now >= *at))
            })
            // まだ作っていない商談を先に (読めなかった分の作り直しは後)
            .min_by_key(|t| {
                (
                    self.done.contains(&t.object_id),
                    t.meeting_on.as_deref().unwrap_or("9"),
                    &t.key,
                )
            })
            .cloned()
            .ok_or(Skip::Nothing)?;
        if self.retry_at.remove(&next.object_id).is_some() {
            self.retried.insert(next.object_id.clone());
        }
        self.done.insert(next.object_id.clone());
        self.started += 1;
        Ok(next)
    }

    /// 作った結果。失敗が続いたら、その日は止める。
    /// HubSpot を読めなかった商談は作れたとみなさず、少し後にもう 1 回だけ作る
    fn record(&mut self, at: DateTime<FixedOffset>, deal: &str, outcome: AiOutcome) {
        if self.day != Some(at.date_naive()) {
            return;
        }
        match outcome {
            AiOutcome::Answered | AiOutcome::NotAsked => {
                self.fails = 0;
                self.unread_fails = 0;
            }
            AiOutcome::Failed | AiOutcome::Waiting | AiOutcome::Unread => {
                self.fails += 1;
                if outcome == AiOutcome::Unread {
                    self.unread_fails += 1;
                } else {
                    self.unread_fails = 0;
                }
                if self.fails >= FAIL_STOP && self.stopped.is_none() {
                    if self.unread_fails >= FAIL_STOP && !self.resumed {
                        // HubSpot が一時的に止まっただけかもしれないので、少し後に 1 回だけ始め直す
                        self.stopped = Some("HubSpot を読めないことが続いたため");
                        self.resume_at = Some(at + RESUME_AFTER);
                    } else {
                        // AI の失敗 (枠切れなど) が続いた・始め直した後もまた続いた: その日は止める
                        self.stopped = Some("失敗が続いたため");
                        self.resume_at = None;
                    }
                }
            }
        }
        if outcome == AiOutcome::Unread && !self.retried.contains(deal) {
            self.retry_at.insert(deal.to_string(), at + RETRY_AFTER);
        }
    }
}

static DAY: Mutex<Option<Day>> = Mutex::new(None);

fn with_day<T>(f: impl FnOnce(&mut Day) -> T) -> T {
    let mut g = DAY.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Day::default))
}

/// 周回のあとに呼ぶ。動いていなければ、裏で作り始める (すぐ返る)
pub fn kick(state: &Arc<AppState>, flow: &Arc<FlowState>) {
    if AHEAD.mode() != FlowSwitchMode::Auto
        || USE_AI.mode() == FlowSwitchMode::Off
        || MiniMax::from_env().is_none()
        || state.crm_hubspot().is_none()
    {
        return;
    }
    let now = chrono::Utc::now().with_timezone(&crate::flow::detect::jst());
    if !(START_HOUR..STOP_HOUR).contains(&now.hour()) {
        return;
    }
    if !with_day(|d| !std::mem::replace(&mut d.running, true)) {
        return;
    }
    let (state, flow) = (state.clone(), flow.clone());
    tokio::spawn(async move {
        run(&state, &flow).await;
        with_day(|d| d.running = false);
    });
}

async fn run(state: &Arc<AppState>, flow: &Arc<FlowState>) {
    let sem = Arc::new(tokio::sync::Semaphore::new(AT_ONCE));
    let mut made = 0usize;
    let why = loop {
        let now = chrono::Utc::now().with_timezone(&crate::flow::detect::jst());
        let cal = flow.calendar(state.audit.as_ref()).await;
        let tasks = flow.snapshot().tasks;
        let picked = with_day(|d| {
            d.pick(now, cal.is_business_day(now.date_naive()), &tasks, |t| {
                flow.is_hidden(t)
            })
        });
        let task = match picked {
            Ok(t) => t,
            Err(skip) => break skip,
        };
        let Ok(permit) = sem.clone().acquire_owned().await else {
            break Skip::Stopped;
        };
        made += 1;
        let state = state.clone();
        tokio::spawn(async move {
            let outcome = build_one(&state, &task).await;
            if outcome != AiOutcome::Answered {
                tracing::info!(?outcome, "商談の下調べ: 開く前に作れませんでした");
            }
            let at = chrono::Utc::now().with_timezone(&crate::flow::detect::jst());
            with_day(|d| d.record(at, &task.object_id, outcome));
            drop(permit);
        });
        tokio::time::sleep(GAP).await;
    };
    // 走っている分が終わるまで待つ (次の周回で重ねて始めないため)
    let _ = sem.acquire_many(AT_ONCE as u32).await;
    let stopped = with_day(|d| d.stopped);
    tracing::info!(
        made,
        reason = ?why,
        stopped = stopped.unwrap_or(""),
        "商談の下調べ: 開く前に作るのを終えました"
    );
}

/// 1 件を作る。覚えるのは AI の答えだけ (下書きは開いたときに作る)
async fn build_one(state: &Arc<AppState>, task: &FlowTask) -> AiOutcome {
    let Some(client) = state.crm_hubspot() else {
        return AiOutcome::Unread;
    };
    let drafts = Drafts::global();
    let ctx = DraftCtx {
        state: state.clone(),
        // 画面の操作を先に通す
        hubspot: Some(Arc::new(client.background())),
        audit: state.audit.clone(),
        now: chrono::Utc::now().with_timezone(&crate::flow::detect::jst()),
        actions: vec![],
        records: vec![],
        unread: false,
        stored_settings: drafts.stored(state.audit.as_ref()).await,
        folded_from: None,
        sent_urls: Arc::default(),
        fresh: false,
    };
    match build_sheet_out(
        task,
        &ctx,
        USE_AI.mode(),
        Some(&MiniMaxAi as &dyn Ai),
        AiRuns::global(),
        &Net,
        AHEAD_BUDGETS,
    )
    .await
    {
        Ok((_, outcome)) => outcome,
        // HubSpot につなげない
        Err(_) => AiOutcome::Unread,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(s).unwrap()
    }

    fn row(key: &str, deal: &str, meeting: &str) -> FlowTask {
        let mut t = crate::flow::drafts::listing_forecast::test_task(deal);
        t.key = key.into();
        t.junction = INVITE_PARTNER.into();
        t.object_type = crate::flow::FlowObjectType::Deal;
        t.meeting_on = Some(meeting.into());
        t
    }

    #[test]
    fn picks_each_deal_once_a_day_in_meeting_order() {
        let tasks = vec![
            row("J07:9002", "9002", "2027-01-06"),
            row("J07:9001", "9001", "2027-01-05"),
            row("J07:9003", "9003", "2027-01-05"),
            {
                let mut t = row("J08:9004", "9004", "2027-01-05");
                t.junction = "J08".into();
                t
            },
        ];
        let mut d = Day::default();
        let now = at("2027-01-05T08:10:00+09:00");
        let got: Vec<String> = std::iter::from_fn(|| d.pick(now, true, &tasks, |_| false).ok())
            .map(|t| t.object_id)
            .collect();
        // その日の商談を先に。J07 でない行は作らない。同じ日は 2 度作らない
        assert_eq!(got, ["9001", "9003", "9002"]);
        assert_eq!(d.pick(now, true, &tasks, |_| false), Err(Skip::Nothing));
        // 次の日はまた作る
        let next = at("2027-01-06T08:10:00+09:00");
        assert_eq!(
            d.pick(next, true, &tasks, |_| false).map(|t| t.object_id),
            Ok("9001".to_string())
        );
        // 済みにした行は作らない
        let mut d = Day::default();
        assert_eq!(
            d.pick(now, true, &tasks, |t| t.object_id == "9001")
                .map(|t| t.object_id),
            Ok("9003".to_string())
        );
    }

    #[test]
    fn works_only_on_business_mornings() {
        let tasks = vec![row("J07:9001", "9001", "2027-01-05")];
        let mut d = Day::default();
        let pick = |d: &mut Day, s: &str, business: bool| {
            d.pick(at(s), business, &tasks, |_| false)
                .map(|t| t.object_id)
        };
        assert_eq!(
            pick(&mut d, "2027-01-05T07:59:00+09:00", true),
            Err(Skip::OutOfHours)
        );
        assert_eq!(
            pick(&mut d, "2027-01-05T11:00:00+09:00", true),
            Err(Skip::OutOfHours)
        );
        assert_eq!(
            pick(&mut d, "2027-01-04T08:30:00+09:00", false),
            Err(Skip::Holiday)
        );
        assert_eq!(
            pick(&mut d, "2027-01-05T08:00:00+09:00", true),
            Ok("9001".to_string())
        );
    }

    #[test]
    fn stops_for_the_day_after_failures_and_at_the_day_max() {
        let now = at("2027-01-05T08:10:00+09:00");
        let tasks: Vec<FlowTask> = (0..DAY_MAX + 5)
            .map(|i| row(&format!("J07:{i}"), &format!("{}", 9000 + i), "2027-01-05"))
            .collect();
        let mut d = Day::default();
        d.pick(now, true, &tasks, |_| false).unwrap();
        // 成功をはさめば数え直す
        d.record(now, "9000", AiOutcome::Failed);
        d.record(now, "9000", AiOutcome::Failed);
        d.record(now, "9000", AiOutcome::Answered);
        d.record(now, "9000", AiOutcome::Failed);
        d.record(now, "9000", AiOutcome::Waiting);
        assert!(d.pick(now, true, &tasks, |_| false).is_ok());
        d.record(now, "9000", AiOutcome::Failed);
        assert_eq!(d.pick(now, true, &tasks, |_| false), Err(Skip::Stopped));
        // 次の日は、また作る
        let next = at("2027-01-06T08:10:00+09:00");
        assert!(d.pick(next, true, &tasks, |_| false).is_ok());
        // 1 日の上限
        let mut d = Day::default();
        let n = std::iter::from_fn(|| d.pick(now, true, &tasks, |_| false).ok()).count();
        assert_eq!(n, DAY_MAX);
        assert_eq!(d.pick(now, true, &tasks, |_| false), Err(Skip::DayMax));
    }

    #[test]
    fn a_deal_whose_hubspot_could_not_be_read_is_made_once_more_that_morning() {
        let tasks = vec![
            row("J07:9001", "9001", "2027-01-05"),
            row("J07:9002", "9002", "2027-01-05"),
        ];
        let mut d = Day::default();
        let t0 = at("2027-01-05T08:10:00+09:00");
        assert_eq!(
            d.pick(t0, true, &tasks, |_| false).unwrap().object_id,
            "9001"
        );
        // 読めなかった: 作れたとはみなさず、失敗に数える
        d.record(t0, "9001", AiOutcome::Unread);
        assert_eq!(d.fails, 1);
        assert_eq!(
            d.pick(t0, true, &tasks, |_| false).unwrap().object_id,
            "9002"
        );
        d.record(t0, "9002", AiOutcome::Answered);
        assert_eq!(d.fails, 0);
        // 少し後 (次の周回) に、もう 1 回だけ作る
        assert_eq!(d.pick(t0, true, &tasks, |_| false), Err(Skip::Nothing));
        let t1 = t0 + RETRY_AFTER;
        assert_eq!(
            d.pick(t1, true, &tasks, |_| false).unwrap().object_id,
            "9001"
        );
        // 2 回目も読めなくても、3 回目は作らない
        d.record(t1, "9001", AiOutcome::Unread);
        let t2 = t1 + RETRY_AFTER * 2;
        assert_eq!(d.pick(t2, true, &tasks, |_| false), Err(Skip::Nothing));
        // 読めない朝が続けば、その日は止める
        let mut d = Day::default();
        let many: Vec<FlowTask> = (0..5)
            .map(|i| row(&format!("J07:{i}"), &format!("{}", 9100 + i), "2027-01-05"))
            .collect();
        for _ in 0..FAIL_STOP {
            let t = d.pick(t0, true, &many, |_| false).unwrap();
            d.record(t0, &t.object_id, AiOutcome::Unread);
        }
        assert_eq!(d.pick(t0, true, &many, |_| false), Err(Skip::Stopped));
    }

    #[test]
    fn stopping_because_hubspot_was_unreadable_resumes_once_after_30_minutes() {
        let many: Vec<FlowTask> = (0..8)
            .map(|i| row(&format!("J07:{i}"), &format!("{}", 9100 + i), "2027-01-05"))
            .collect();
        let pick = |d: &mut Day, t: DateTime<FixedOffset>| {
            d.pick(t, true, &many, |_| false).map(|t| t.object_id)
        };
        // 8:10〜8:13 に HubSpot が止まり、3 件続けて読めない → 止める
        let mut d = Day::default();
        let t0 = at("2027-01-05T08:10:00+09:00");
        let mut first = Vec::new();
        for _ in 0..FAIL_STOP {
            let id = pick(&mut d, t0).unwrap();
            d.record(t0, &id, AiOutcome::Unread);
            first.push(id);
        }
        assert_eq!(
            pick(&mut d, t0 + chrono::Duration::minutes(29)),
            Err(Skip::Stopped)
        );
        // 30 分後、まだ作っていない残りから始め直す (読めなかった 3 件は、間を置いてもう 1 回だけ)
        let t1 = t0 + RESUME_AFTER;
        let next = pick(&mut d, t1).unwrap();
        assert!(!first.contains(&next), "{next}");
        d.record(t1, &next, AiOutcome::Answered);
        let rest: Vec<String> = std::iter::from_fn(|| pick(&mut d, t1).ok()).collect();
        assert_eq!(rest.len(), many.len() - 1);
        // 始め直した後にまた続けて読めなければ、その日は止める
        let mut d = Day::default();
        for _ in 0..FAIL_STOP {
            let id = pick(&mut d, t0).unwrap();
            d.record(t0, &id, AiOutcome::Unread);
        }
        for _ in 0..FAIL_STOP {
            let id = pick(&mut d, t1).unwrap();
            d.record(t1, &id, AiOutcome::Unread);
        }
        assert_eq!(pick(&mut d, t1 + RESUME_AFTER * 4), Err(Skip::Stopped));
        // 11 時を過ぎたら始め直さない
        let mut d = Day::default();
        let late = at("2027-01-05T10:40:00+09:00");
        for _ in 0..FAIL_STOP {
            let id = pick(&mut d, late).unwrap();
            d.record(late, &id, AiOutcome::Unread);
        }
        assert_eq!(pick(&mut d, late + RESUME_AFTER), Err(Skip::OutOfHours));
        // AI の失敗 (枠切れ) で止めたときは、その日は始め直さない
        let mut d = Day::default();
        for _ in 0..FAIL_STOP {
            let id = pick(&mut d, t0).unwrap();
            d.record(t0, &id, AiOutcome::Failed);
        }
        assert_eq!(pick(&mut d, t0 + RESUME_AFTER * 2), Err(Skip::Stopped));
        // 読めない 2 件と AI の失敗 1 件が混ざったときも、その日は止める
        let mut d = Day::default();
        for o in [AiOutcome::Unread, AiOutcome::Unread, AiOutcome::Failed] {
            let id = pick(&mut d, t0).unwrap();
            d.record(t0, &id, o);
        }
        assert_eq!(pick(&mut d, t0 + RESUME_AFTER * 2), Err(Skip::Stopped));
    }
}
