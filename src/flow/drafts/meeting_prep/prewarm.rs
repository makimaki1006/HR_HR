//! 商談の下調べを、人が開く前に作っておく。
//!
//! 画面で開いたときは、部品の待ちが 36 秒なので、AI の答えはほぼ必ず間に合わない。
//! そこで営業日の朝の周回のあと、その日に「商談の前日の確認」(J07) の行が出ている商談の分を裏で順に作り、
//! AI の答えをその日の終わりまで覚えておく ([`AskFor::Ahead`])。人が開いたときは、同じ材料なら覚えた答えを使う。
//!
//! - スイッチ `FLOW_MEETING_PREP_AHEAD` (既定 off。`auto` で動く)。`FLOW_MEETING_PREP_AI` が止まっていれば動かない
//! - 商談 1 件につき 1 日 1 回、同時に 2 件まで。作り始めの間をあけ、HubSpot の読み取りを朝に固めない
//! - 失敗 (枠切れを含む) が続いたら、その日は止める (人が開いたときの分を残す)
//! - 覚えるのはプロセスの中だけ。再起動で消えても、新しく作り始めるのは朝の決まった時間の間だけで、
//!   同じ間をあけて 1 件ずつ作る (昼の反映の後に、その日の分を全部作り直さない)
//! - 作るのは AI の答えだけを覚えるため。下書きそのもの (HubSpot の値・ほかの部品) は、開いたときに今までどおり作る

use std::collections::HashSet;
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
    started: usize,
    /// 続けて失敗した数
    fails: u32,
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
            return Err(Skip::Stopped);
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
                    && !self.done.contains(&t.object_id)
            })
            .min_by(|a, b| {
                (a.meeting_on.as_deref().unwrap_or("9"), &a.key)
                    .cmp(&(b.meeting_on.as_deref().unwrap_or("9"), &b.key))
            })
            .cloned()
            .ok_or(Skip::Nothing)?;
        self.done.insert(next.object_id.clone());
        self.started += 1;
        Ok(next)
    }

    /// 作った結果。失敗が続いたら、その日は止める
    fn record(&mut self, day: NaiveDate, outcome: AiOutcome) {
        if self.day != Some(day) {
            return;
        }
        match outcome {
            AiOutcome::Answered | AiOutcome::NotAsked => self.fails = 0,
            AiOutcome::Failed | AiOutcome::Waiting => {
                self.fails += 1;
                if self.fails >= FAIL_STOP {
                    self.stopped = Some("失敗が続いたため");
                }
            }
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
            with_day(|d| d.record(now.date_naive(), outcome));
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
        return AiOutcome::Failed;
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
        Err(_) => AiOutcome::Failed,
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
        let day = NaiveDate::from_ymd_opt(2027, 1, 5).unwrap();
        let now = at("2027-01-05T08:10:00+09:00");
        let tasks: Vec<FlowTask> = (0..DAY_MAX + 5)
            .map(|i| row(&format!("J07:{i}"), &format!("{}", 9000 + i), "2027-01-05"))
            .collect();
        let mut d = Day::default();
        d.pick(now, true, &tasks, |_| false).unwrap();
        // 成功をはさめば数え直す
        d.record(day, AiOutcome::Failed);
        d.record(day, AiOutcome::Failed);
        d.record(day, AiOutcome::Answered);
        d.record(day, AiOutcome::Failed);
        d.record(day, AiOutcome::Waiting);
        assert!(d.pick(now, true, &tasks, |_| false).is_ok());
        d.record(day, AiOutcome::Failed);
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
}
