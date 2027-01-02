//! 商談の下調べを、アポが取れたらすぐ裏で作る (オーナー決定 2027-01-02「アポを取ったらやり始める」)。
//!
//! 周回のあとに、アポのステージにいて商談の日がこれからの取引を探し、まだ作っていない分を順に作って残す ([`prepared`])。
//! 同じ商談では作り直さない。商談の日か主の会社が変わったときだけ、もう一度作る。以下の値はどれも仮。
//!
//! - スイッチ `FLOW_MEETING_PREP_AHEAD` (既定 off。`auto` で動く)。`FLOW_MEETING_PREP_AI` が止まっていれば動かない
//! - 8〜22 時 (休みの日も)。商談が近い (2 日以内) ものを先に、残りはアポの新しい順。同時に 2 件まで、間をあけて始める
//! - 始める前に毎回 MiniMax の枠を見て、止める線 (週 40%・5 時間 30%。`consulting_sync` と同じ) に当たっていれば作らない
//! - アポの電話の文字起こしがまだ無いときは、アポから 6 時間まで待つ (約 1 時間おきに見直し、AI は呼ばない)。
//!   商談が当日なら待たない。過ぎたら、ある材料で作る
//! - 失敗が続いたらその日は止める。HubSpot を読めないことだけが続いたときは、30 分後に 1 回だけ残りから始め直す
//! - 監査 DB が無い・読めないときは作らない (残せないと、再起動のたびに同じ商談で AI を呼ぶため)
//! - 作るのは控えだけ。下書きそのもの (HubSpot の値・ほかの部品) は、開いたときに今までどおり作る

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, FixedOffset, NaiveDate, Timelike};

use super::prepared::Index;
use super::*;
use crate::flow::detect::{jst, parse_hubspot_time};
use crate::flow::drafts::build::Drafts;
use crate::flow::rules::CURRENT_STAGE_ENTERED;
use crate::handlers::sales_kpi::{ST_APO, ST_APO_BPO};

/// 開く前に作るか (既定 off)。`auto` で動く
pub static AHEAD: Switch = Switch::up_to_auto("FLOW_MEETING_PREP_AHEAD");

/// アポが取れて商談を待っているステージ (新規営業・BPO のアポ日確定、リクロジエージェントのアポ確定)
const STAGES: [&str; 3] = [ST_APO, ST_APO_BPO, "4766327533"];
const MEETING: &str = "scheduled_business_meeting_date";
/// 作り始める時刻と、新しく作り始めるのをやめる時刻 (日本時間)
const START_HOUR: u32 = 8;
const STOP_HOUR: u32 = 22;
/// 1 日に作る上限 (件)
const DAY_MAX: usize = 120;
/// 同時に作る数
const AT_ONCE: usize = 2;
/// 作り始めの間。1 件で HubSpot を 8 回ほど読むので、固めない
const GAP: Duration = Duration::from_secs(30);
/// 取引の一覧を読み直す間
const LIST_EVERY: Duration = Duration::from_secs(15 * 60);
/// 商談がこの日数以内なら、先に作る
const NEAR_DAYS: i64 = 2;
/// アポの電話の文字起こしを待つ時間と、見直す間
const CALL_WAIT: chrono::Duration = chrono::Duration::hours(6);
const CALL_RECHECK: chrono::Duration = chrono::Duration::minutes(60);
/// 失敗 (AI の答えを読めない・枠切れ・HubSpot を読めない) がこの回数続いたら、その日は止める
const FAIL_STOP: u32 = 3;
/// HubSpot を読めなかった商談を、もう 1 回だけ作り直すまでの間
const RETRY_AFTER: chrono::Duration = chrono::Duration::minutes(10);
/// HubSpot を読めないことが続いて止めたときに、残りから始め直すまでの間 (1 日 1 回だけ)
const RESUME_AFTER: chrono::Duration = chrono::Duration::minutes(30);
/// 1 回に読む取引のページ数 (200 件ずつ)
const PAGES: usize = 10;

/// 開く前に作るときの時間の上限。AI の答えが返るまで待つ
const AHEAD_BUDGETS: Budgets = Budgets {
    part: Duration::from_secs(AI_BG_LIMIT.as_secs() + 60),
    ahead: true,
    ..BUDGETS
};

/// 商談を待っている取引
#[derive(Debug, Clone, PartialEq)]
struct Candidate {
    deal: String,
    meeting: String,
    day: NaiveDate,
    /// アポのステージに入った時刻
    entered: Option<DateTime<FixedOffset>>,
    /// 主の会社 (1 つに決まらなければ空)。読めなかったときは None (変わったとはみなさない)
    company: Option<String>,
}

impl Candidate {
    /// 今の商談日と会社の分が、もう作ってあるか
    fn made(&self, index: &Index) -> bool {
        (index.get(&self.deal)).is_some_and(|(meeting, company)| {
            *meeting == self.meeting && self.company.as_ref().is_none_or(|c| c == company)
        })
    }

    /// 文字起こしを待つか
    fn waits(&self, now: DateTime<FixedOffset>) -> bool {
        self.day > now.date_naive() && self.entered.is_some_and(|e| now - e < CALL_WAIT)
    }
}

/// その日の進み具合 (プロセスの中だけ)
#[derive(Debug, Default)]
struct Day {
    day: Option<NaiveDate>,
    /// 作った (作り始めた) 取引 → そのときの商談日と会社
    done: HashMap<String, (String, Option<String>)>,
    /// 文字起こしがまだ無かったので、この時刻を過ぎたらもう一度見る取引
    wait_at: HashMap<String, DateTime<FixedOffset>>,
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
    OutOfHours,
    Stopped,
    DayMax,
    Nothing,
    /// MiniMax の枠が止める線に当たっている・読めない
    Quota,
    /// 取引の一覧か、残してある分の一覧を読めない
    Unread,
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

    /// 次に作る取引。商談が近いものを先に (早い順)、残りはアポの新しい順
    fn pick(
        &mut self,
        now: DateTime<FixedOffset>,
        list: &[Candidate],
        index: &Index,
    ) -> Result<Candidate, Skip> {
        let today = now.date_naive();
        self.roll(today);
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
        let due = |at: &HashMap<String, DateTime<FixedOffset>>, id: &str| {
            at.get(id).is_some_and(|at| now >= *at)
        };
        // その日にもう作った分は、商談の日か会社が変わったときだけ
        let tried = |c: &Candidate| {
            (self.done.get(&c.deal)).is_some_and(|(meeting, company)| {
                *meeting == c.meeting
                    && (company.is_none() || c.company.is_none() || *company == c.company)
            })
        };
        let next = list
            .iter()
            .filter(|c| c.day >= today && !c.made(index))
            .filter(|c| !tried(c) || due(&self.retry_at, &c.deal) || due(&self.wait_at, &c.deal))
            // まだ作っていない商談を先に (読めなかった分の作り直しは後)
            .min_by_key(|c| {
                let near = (c.day - today).num_days() <= NEAR_DAYS;
                (
                    self.retry_at.contains_key(&c.deal),
                    !near,
                    near.then_some(c.day),
                    Reverse(c.entered),
                    &c.deal,
                )
            })
            .cloned()
            .ok_or(Skip::Nothing)?;
        self.wait_at.remove(&next.deal);
        if self.retry_at.remove(&next.deal).is_some() {
            self.retried.insert(next.deal.clone());
        }
        let target = (next.meeting.clone(), next.company.clone());
        self.done.insert(next.deal.clone(), target);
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
            // AI を呼んでいないので、1 日の件数に数えない
            AiOutcome::Already | AiOutcome::NotYet => {
                self.started = self.started.saturating_sub(1);
                self.unread_fails = 0;
                if outcome == AiOutcome::NotYet {
                    self.wait_at.insert(deal.to_string(), at + CALL_RECHECK);
                }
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

fn now_jst() -> DateTime<FixedOffset> {
    chrono::Utc::now().with_timezone(&jst())
}

/// 今日からの商談を待っている取引の検索。日付は UTC の 0 時のミリ秒で渡す (`2027-01-05` の形は HubSpot が 400 を返す)
fn search_body(today: NaiveDate, after: Option<&str>) -> Value {
    let from = today.and_time(chrono::NaiveTime::MIN).and_utc();
    let mut body = json!({
        "filterGroups": [{"filters": [
            {"propertyName": "dealstage", "operator": "IN", "values": STAGES},
            {"propertyName": MEETING, "operator": "GTE", "value": from.timestamp_millis().to_string()},
        ]}],
        "properties": [MEETING, CURRENT_STAGE_ENTERED],
        "sorts": [{"propertyName": MEETING, "direction": "ASCENDING"}],
        "limit": 200,
    });
    if let Some(a) = after {
        body["after"] = json!(a);
    }
    body
}

/// 商談の日がこれからのアポの取引と、その主の会社を読む (HubSpot は読むだけ)
async fn candidates(hs: &HubSpotClient, today: NaiveDate) -> Result<Vec<Candidate>, String> {
    let mut out: Vec<Candidate> = Vec::new();
    let mut after: Option<String> = None;
    for _ in 0..PAGES {
        let body = search_body(today, after.as_deref());
        let v = (hs.search("deals", body).await).map_err(|e| e.to_string())?;
        for r in v["results"].as_array().into_iter().flatten() {
            let p = |k: &str| r["properties"][k].as_str().unwrap_or("").to_string();
            let meeting = p(MEETING);
            let (Some(deal), Some(at)) = (r["id"].as_str(), parse_hubspot_time(&meeting)) else {
                continue;
            };
            out.push(Candidate {
                deal: deal.to_string(),
                day: (meeting.parse()).unwrap_or_else(|_| at.with_timezone(&jst()).date_naive()),
                meeting,
                entered: parse_hubspot_time(&p(CURRENT_STAGE_ENTERED))
                    .map(|t| t.with_timezone(&jst())),
                company: None,
            });
        }
        after = (v.pointer("/paging/next/after").and_then(Value::as_str)).map(str::to_string);
        if after.is_none() {
            break;
        }
    }
    let ids: Vec<String> = out.iter().map(|c| c.deal.clone()).collect();
    match hs.batch_associations("deals", "companies", &ids).await {
        Ok(map) => {
            for c in &mut out {
                // 応答に無い取引は「会社が無い」のか読めなかったのか分からないので、変わったとみなさない
                c.company = (map.get(&c.deal).filter(|r| !r.is_empty()))
                    .map(|refs| primary_company(refs).ok().flatten().unwrap_or_default());
            }
        }
        Err(e) => tracing::warn!(error = %e, "商談の下調べ: 会社を読めませんでした"),
    }
    Ok(out)
}

/// 周回のあとに呼ぶ。動いていなければ、裏で作り始める (すぐ返る)
pub fn kick(state: &Arc<AppState>) {
    if AHEAD.mode() != FlowSwitchMode::Auto
        || USE_AI.mode() == FlowSwitchMode::Off
        || MiniMax::from_env().is_none()
        || state.audit.is_none()
    {
        return;
    }
    let Some(client) = state.crm_hubspot() else {
        return;
    };
    // 画面の操作を先に通す
    let hs = Arc::new(client.background());
    if !(START_HOUR..STOP_HOUR).contains(&now_jst().hour()) {
        return;
    }
    if !with_day(|d| !std::mem::replace(&mut d.running, true)) {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move {
        // 途中で落ちても、次の周回で始められるようにする
        struct Done;
        impl Drop for Done {
            fn drop(&mut self) {
                with_day(|d| d.running = false);
            }
        }
        let _done = Done;
        run(&state, &hs).await;
    });
}

async fn run(state: &Arc<AppState>, hs: &Arc<HubSpotClient>) {
    let sem = Arc::new(tokio::sync::Semaphore::new(AT_ONCE));
    // 枠を見るためだけに使う (聞くのは `MiniMaxAi`)
    let quota = crate::consulting_sync::ai::MiniMax::from_env(0);
    let mut made = 0usize;
    let mut list: Option<(Instant, Vec<Candidate>)> = None;
    let why = loop {
        let now = now_jst();
        if list
            .as_ref()
            .is_none_or(|(at, _)| at.elapsed() >= LIST_EVERY)
        {
            match candidates(hs, now.date_naive()).await {
                Ok(l) => list = Some((Instant::now(), l)),
                Err(e) => {
                    tracing::warn!(error = %e, "商談の下調べ: アポの取引を読めませんでした");
                    break Skip::Unread;
                }
            }
        }
        let Some(audit) = &state.audit else {
            break Skip::Unread;
        };
        let index = match prepared::index(audit).await {
            Ok(i) => i,
            Err(e) => {
                tracing::warn!(error = %e, "商談の下調べ: 作ってある分の一覧を読めませんでした");
                break Skip::Unread;
            }
        };
        let why = match &quota {
            Some(q) => q.stop_reason().await,
            None => Some("鍵がありません".into()),
        };
        if let Some(why) = why {
            tracing::info!(%why, "商談の下調べ: MiniMax の枠を残すため、先に作りません");
            break Skip::Quota;
        }
        let empty = vec![];
        let all = list.as_ref().map_or(&empty, |(_, l)| l);
        let c = match with_day(|d| d.pick(now, all, &index)) {
            Ok(c) => c,
            Err(skip) => break skip,
        };
        let Ok(permit) = sem.clone().acquire_owned().await else {
            break Skip::Stopped;
        };
        made += 1;
        let (state, hs) = (state.clone(), hs.clone());
        tokio::spawn(async move {
            let outcome = build_one(&state, hs, &c).await;
            if outcome != AiOutcome::Answered {
                tracing::info!(?outcome, "商談の下調べ: 開く前に作れませんでした");
            }
            with_day(|d| d.record(now_jst(), &c.deal, outcome));
            drop(permit);
        });
        tokio::time::sleep(GAP).await;
    };
    // 走っている分が終わるまで待つ (次の周回で重ねて始めないため)
    let _ = sem.acquire_many(AT_ONCE as u32).await;
    if made > 0 || why != Skip::Nothing {
        let stopped = with_day(|d| d.stopped);
        tracing::info!(
            made,
            reason = ?why,
            stopped = stopped.unwrap_or(""),
            "商談の下調べ: 開く前に作るのを終えました"
        );
    }
}

/// 1 件を作って残す (下書きは開いたときに作る)
async fn build_one(state: &Arc<AppState>, hs: Arc<HubSpotClient>, c: &Candidate) -> AiOutcome {
    let now = now_jst();
    let ctx = DraftCtx {
        state: state.clone(),
        hubspot: Some(hs),
        audit: state.audit.clone(),
        now,
        actions: vec![],
        records: vec![],
        unread: false,
        stored_settings: Drafts::global().stored(state.audit.as_ref()).await,
        folded_from: None,
        sent_urls: Arc::default(),
        fresh: false,
    };
    let budgets = Budgets {
        wait_call: c.waits(now),
        ..AHEAD_BUDGETS
    };
    build_sheet_out(
        &c.deal,
        &ctx,
        USE_AI.mode(),
        Some(&MiniMaxAi as &dyn Ai),
        AiRuns::global(),
        &Net,
        budgets,
    )
    .await
    // HubSpot につなげない
    .map_or(AiOutcome::Unread, |(_, outcome)| outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(s).unwrap()
    }

    fn cand(deal: &str, meeting: &str, entered: &str) -> Candidate {
        Candidate {
            deal: deal.into(),
            meeting: meeting.into(),
            day: meeting.parse().unwrap(),
            entered: Some(at(entered)),
            company: Some("900".into()),
        }
    }

    fn many(n: usize) -> Vec<Candidate> {
        (0..n)
            .map(|i| {
                cand(
                    &format!("{}", 9100 + i),
                    "2027-02-01",
                    "2027-01-04T10:00:00+09:00",
                )
            })
            .collect()
    }

    fn pick(d: &mut Day, t: DateTime<FixedOffset>, l: &[Candidate]) -> Result<String, Skip> {
        d.pick(t, l, &Index::new()).map(|c| c.deal)
    }

    #[test]
    fn 検索の日付はミリ秒で渡す() {
        let b = search_body("2027-01-02".parse().unwrap(), Some("200"));
        let f = &b["filterGroups"][0]["filters"];
        assert_eq!(f[1]["value"], "1798848000000");
        assert_eq!(f[0]["values"].as_array().unwrap().len(), 3);
        assert_eq!(b["after"], "200");
    }

    #[test]
    fn 近い商談を先に_残りはアポの新しい順に_一度だけ作る() {
        let list = [
            cand("1", "2027-01-20", "2027-01-04T10:00:00+09:00"),
            cand("2", "2027-01-15", "2027-01-05T10:00:00+09:00"),
            cand("3", "2027-01-07", "2026-12-20T10:00:00+09:00"),
            cand("4", "2027-01-05", "2026-12-20T10:00:00+09:00"),
            cand("5", "2027-01-04", "2026-12-20T10:00:00+09:00"), // 過ぎた商談
        ];
        let now = at("2027-01-05T12:00:00+09:00");
        let mut d = Day::default();
        let got: Vec<String> = std::iter::from_fn(|| pick(&mut d, now, &list).ok()).collect();
        assert_eq!(got, ["4", "3", "2", "1"]);
        assert_eq!(pick(&mut d, now, &list), Err(Skip::Nothing));
        // 残してある分は、次の日も、再起動の後も作らない
        let index: Index = (list.iter())
            .map(|c| (c.deal.clone(), (c.meeting.clone(), "900".into())))
            .collect();
        let next = at("2027-01-06T08:10:00+09:00");
        for mut d in [d, Day::default()] {
            assert_eq!(d.pick(next, &list, &index), Err(Skip::Nothing));
        }
    }

    #[test]
    fn 商談の日か会社が変わったときだけ_もう一度作る() {
        let now = at("2027-01-05T12:00:00+09:00");
        let old = cand("1", "2027-01-20", "2027-01-04T10:00:00+09:00");
        let index = Index::from([("1".into(), ("2027-01-20".into(), "900".into()))]);
        let day = cand("1", "2027-01-22", "2027-01-04T10:00:00+09:00");
        let with = |company: Option<&str>| Candidate {
            company: company.map(Into::into),
            ..old.clone()
        };
        for (c, again) in [
            (old.clone(), false),
            (with(None), false), // 会社を読めなかった
            (with(Some("901")), true),
            (day, true),
        ] {
            let mut d = Day::default();
            let list = [c];
            assert_eq!(d.pick(now, &list, &index).is_ok(), again, "{list:?}");
            // 変わったままでも、その日に 2 度は作らない
            assert_eq!(d.pick(now, &list, &index), Err(Skip::Nothing));
        }
    }

    #[test]
    fn 文字起こしがまだ無ければ待ち_1日の件数に数えない() {
        let c = cand("1", "2027-01-20", "2027-01-05T10:00:00+09:00");
        assert!(c.waits(at("2027-01-05T15:59:00+09:00")));
        assert!(!c.waits(at("2027-01-05T16:00:00+09:00")));
        let today = cand("1", "2027-01-05", "2027-01-05T10:00:00+09:00");
        assert!(
            !today.waits(at("2027-01-05T10:10:00+09:00")),
            "当日は待たない"
        );
        let list = [c];
        let mut d = Day::default();
        let mut t = at("2027-01-05T10:10:00+09:00");
        for _ in 0..3 {
            assert!(pick(&mut d, t, &list).is_ok());
            d.record(t, "1", AiOutcome::NotYet);
            assert_eq!((d.started, d.fails), (0, 0));
            assert_eq!(pick(&mut d, t, &list), Err(Skip::Nothing));
            t += CALL_RECHECK;
        }
        assert!(pick(&mut d, t, &list).is_ok());
        d.record(t, "1", AiOutcome::Answered);
        assert_eq!(pick(&mut d, t + CALL_RECHECK, &list), Err(Skip::Nothing));
    }

    #[test]
    fn 決まった時間だけ動き_上限と続く失敗で止まる() {
        let list = many(DAY_MAX + 5);
        let mut d = Day::default();
        for t in ["2027-01-05T07:59:00+09:00", "2027-01-05T22:00:00+09:00"] {
            assert_eq!(pick(&mut d, at(t), &list), Err(Skip::OutOfHours));
        }
        let now = at("2027-01-05T08:10:00+09:00");
        let n = std::iter::from_fn(|| pick(&mut d, now, &list).ok()).count();
        assert_eq!(n, DAY_MAX);
        assert_eq!(pick(&mut d, now, &list), Err(Skip::DayMax));
        // 成功をはさめば数え直す
        let mut d = Day::default();
        pick(&mut d, now, &list).unwrap();
        for o in [
            AiOutcome::Failed,
            AiOutcome::Failed,
            AiOutcome::Answered,
            AiOutcome::Failed,
            AiOutcome::Waiting,
        ] {
            d.record(now, "9000", o);
        }
        assert!(pick(&mut d, now, &list).is_ok());
        d.record(now, "9000", AiOutcome::Failed);
        assert_eq!(pick(&mut d, now, &list), Err(Skip::Stopped));
        // AI の失敗で止めたときは、その日は始め直さない。次の日は、また作る
        assert_eq!(
            pick(&mut d, now + RESUME_AFTER * 2, &list),
            Err(Skip::Stopped)
        );
        assert!(pick(&mut d, at("2027-01-06T08:10:00+09:00"), &list).is_ok());
    }

    #[test]
    fn hubspotを読めなければ_少し後に1回だけ作り直し_続いたら30分止める() {
        let t0 = at("2027-01-05T08:10:00+09:00");
        let one = many(1);
        let mut d = Day::default();
        pick(&mut d, t0, &one).unwrap();
        d.record(t0, "9100", AiOutcome::Unread);
        assert_eq!(pick(&mut d, t0, &one), Err(Skip::Nothing));
        let t1 = t0 + RETRY_AFTER;
        pick(&mut d, t1, &one).unwrap();
        d.record(t1, "9100", AiOutcome::Unread);
        assert_eq!(pick(&mut d, t1 + RETRY_AFTER * 2, &one), Err(Skip::Nothing));
        // 3 件続けて読めない → 止めて、30 分後に 1 回だけ、まだ作っていない残りから始め直す
        let list = many(8);
        let mut d = Day::default();
        let mut first = Vec::new();
        for _ in 0..FAIL_STOP {
            let id = pick(&mut d, t0, &list).unwrap();
            d.record(t0, &id, AiOutcome::Unread);
            first.push(id);
        }
        let soon = t0 + chrono::Duration::minutes(29);
        assert_eq!(pick(&mut d, soon, &list), Err(Skip::Stopped));
        let t1 = t0 + RESUME_AFTER;
        for _ in 0..FAIL_STOP {
            let id = pick(&mut d, t1, &list).unwrap();
            assert!(!first.contains(&id), "{id}");
            d.record(t1, &id, AiOutcome::Unread);
        }
        assert_eq!(
            pick(&mut d, t1 + RESUME_AFTER * 4, &list),
            Err(Skip::Stopped)
        );
    }
}
