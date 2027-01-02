//! 初回 MTG の前半。FS が顧客に聞いた候補日を入れると、予定の合う CS を、担当件数の少ない順に、合う候補日と一緒に挙げる。
//! CS の責任者が 1 人と日時を選ぶと、後半 ([`super::first_mtg`]) が担当・会議・予定・案内を続けて動かす。
//!
//! - 候補日は枠の中の値 [`DATES`] に置く (HubSpot には書かない)。ここが変えるのはこの 1 つだけで、担当と日時は後半だけが書く
//! - 顧客の知らない日は出さない。選べるのは、入れた候補日のうち CS が空いているものだけ
//! - CS の予定は Zoom の「これからの会議」で見る。Google カレンダーは、許可を押した本人の分だけを重ねる
//! - 予定を読めない人・日は「空いている」とせず、確かめる人として分けて出す
//! - 契約の手続きの間 (A ヨミ・成約) と運用MTG実施前の、新しい契約だけ。過ぎた日かは練習の日付で見る

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use chrono::{DateTime, Duration, FixedOffset, NaiveDateTime, TimeZone, Utc};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::first_mtg::{home, not_new, rows_of, ASSUMED, MINUTES};
use super::gate::{Act, Gate, Stopped};
use super::steps::{is_done, FRAME};
use super::store;
use crate::consulting_sync::mail::topic::TEAM;
use crate::crm::applicant_calendar::google::ApplicantCalendar;
use crate::flow::actions::FlowActionState;
use crate::flow::detect::{jst, parse_hubspot_time};
use crate::flow::drafts::apo_handover::{read_owners, OwnerRow};
use crate::flow::drafts::cs_assigned::{read_zoom, Busy, Slot, ZoomState};
use crate::flow::records::date_time;
use crate::flow::rules::CONTRACT_TYPE;
use crate::handlers::job_copy_live::{deal_access, flow_feed};

/// 枠の中の値の名前 (HubSpot の項目ではない)。`YYYY-MM-DDTHH:MM` を `,` でつなぐ
pub const DATES: &str = "first_mtg_candidates";
/// 候補日の数の上限 (仮)
const MAX_DATES: usize = 10;
/// Zoom の予定を読む先の日数 (`cs_assigned` と同じ)。これより先は空きか分からない
const KNOWN_DAYS: i64 = 59;
/// 同時に予定を読む人数
const AT_ONCE: usize = 4;
/// A ヨミ (契約手続き中)・成約・運用MTG実施前
const STAGES: [&str; 3] = ["52035891", "52017683", "52016153"];

/// 次にすること
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum FlowPracticeDatesStep {
    /// 出す時ではない (理由は `message`)
    #[default]
    None,
    /// FS: 顧客に候補日を聞いて入れる
    Ask,
    /// FS: 別の候補日を聞く (予定の合う CS がいない)
    AskAgain,
    /// CS の責任者: 担当の CS と日時を選ぶ
    Pick,
    /// 決まった
    Chosen,
}

/// 候補日 1 つ
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FlowPracticeDate {
    /// `YYYY-MM-DDTHH:MM`
    pub at: String,
    /// 「2027年01月20日（水）10:00〜11:30」
    pub label: String,
}

/// 予定の合う CS 1 人
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FlowPracticeCs {
    pub id: String,
    pub name: String,
    /// 運用中の担当件数 (読めなければ null)
    pub load: Option<u32>,
    /// 空いている候補日 (`at`)
    pub free: Vec<String>,
    /// 空いているか確かめられなかった候補日 (`at`)
    pub unknown: Vec<String>,
    /// Google カレンダーも見たか
    pub calendar: bool,
    /// 練習で選べる担当か
    pub allowed: bool,
}

/// 候補日の画面の全部
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FlowPracticeDates {
    pub deal_id: String,
    pub step: FlowPracticeDatesStep,
    /// 取引の担当 (FS) の名前
    pub fs: String,
    pub dates: Vec<FlowPracticeDate>,
    /// 空いている候補日のある CS。担当件数の少ない順
    pub candidates: Vec<FlowPracticeCs>,
    /// 空いているとは言えない CS (読めなかった理由つき)。人が確かめる
    pub unread: Vec<String>,
    /// 決まった担当と日時
    pub chosen: String,
    pub message: String,
}

/// CS 1 人の予定を見た結果
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Seen {
    pub busy: Vec<Busy>,
    /// 読めなかった理由 (あれば、空いているとは言わない)
    pub problem: Option<&'static str>,
    pub calendar: bool,
}

/// CS 1 人の予定を、この間について見る
pub(super) type Look = Arc<
    dyn Fn(
            OwnerRow,
            DateTime<FixedOffset>,
            DateTime<FixedOffset>,
        ) -> Pin<Box<dyn Future<Output = Seen> + Send>>
        + Send
        + Sync,
>;

/// 本物の見方。Zoom は全員、Google カレンダーは許可を押した本人だけ
pub(super) fn look(calendar: Option<Arc<ApplicantCalendar>>) -> Look {
    Arc::new(move |o, from, to| {
        let calendar = calendar.clone();
        Box::pin(async move { see(o, from, to, calendar).await })
    })
}

async fn see(
    o: OwnerRow,
    from: DateTime<FixedOffset>,
    to: DateTime<FixedOffset>,
    calendar: Option<Arc<ApplicantCalendar>>,
) -> Seen {
    let failed = |why| Seen {
        problem: Some(why),
        ..Default::default()
    };
    let Some(email) = o.email.as_deref() else {
        return failed("HubSpot にメールがありません");
    };
    let mut seen = match read_zoom(email, Utc::now().with_timezone(&jst())).await {
        ZoomState::Read(busy) => Seen {
            busy,
            ..Default::default()
        },
        ZoomState::NotConfigured => return failed("Zoom の鍵がありません"),
        ZoomState::NotUsing => return failed("Zoom にこの人が見つかりません"),
        ZoomState::NoOwner | ZoomState::Failed(_) => {
            return failed("Zoom の予定を読めませんでした")
        }
    };
    let mine = calendar.filter(|c| c.account().eq_ignore_ascii_case(email));
    if let Some(c) = mine {
        let got = match c.access().await {
            Ok(token) => (c.calendar(token))
                .busy(from.with_timezone(&Utc), to.with_timezone(&Utc))
                .await
                .ok(),
            Err(_) => None,
        };
        let Some(got) = got else {
            return failed(
                "Google カレンダーを読めませんでした（練習の画面で許可を確かめてください）",
            );
        };
        seen.calendar = true;
        seen.busy.extend(got.into_iter().map(|(s, e)| Busy {
            start: s.with_timezone(&jst()),
            minutes: u32::try_from((e - s).num_minutes()).ok(),
            topic: String::new(),
        }));
    }
    seen
}

/// 運用中の担当件数 (担当者の番号 → 件数)。案件の一覧をまだ読めていなければ None
pub(super) async fn loads() -> Option<BTreeMap<String, u32>> {
    let service = deal_access::registered()?;
    let deals = flow_feed::operating(&service).await.ok()?;
    let mut out = BTreeMap::new();
    for d in deals.into_values().filter(|d| !d.consultant.is_empty()) {
        *out.entry(d.consultant).or_default() += 1;
    }
    Some(out)
}

/// 候補日に空いているか
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fit {
    Free,
    Busy,
    Unknown,
}

fn fit(seen: &Seen, at: NaiveDateTime, now: DateTime<FixedOffset>) -> Fit {
    let Some(start) = jst().from_local_datetime(&at).single() else {
        return Fit::Unknown;
    };
    let end = start + Duration::minutes(i64::from(MINUTES));
    let mut unsure = (start.date_naive() - now.date_naive()).num_days() > KNOWN_DAYS;
    for b in &seen.busy {
        match b.minutes {
            Some(m) if b.start < end && start < b.start + Duration::minutes(i64::from(m)) => {
                return Fit::Busy
            }
            Some(_) => {}
            // 長さの分からない会議と始まりが重なれば空いていない。前に始まっていれば分からない
            None if b.start < end && start <= b.start => return Fit::Busy,
            None => unsure |= b.start.date_naive() == at.date() && b.start < start,
        }
    }
    if unsure {
        Fit::Unknown
    } else {
        Fit::Free
    }
}

fn parse(v: &str) -> Vec<NaiveDateTime> {
    v.split(',').filter_map(date_time).collect()
}

fn text(t: NaiveDateTime) -> String {
    t.format("%Y-%m-%dT%H:%M").to_string()
}

fn label(t: NaiveDateTime) -> String {
    Slot {
        day: t.date(),
        start: t.time(),
        minutes: MINUTES,
    }
    .label()
}

/// 取引の今 (枠の中の値を重ねたもの)
struct Deal {
    props: BTreeMap<String, Option<String>>,
    dates: Vec<NaiveDateTime>,
    now: DateTime<FixedOffset>,
}

impl Deal {
    async fn read(gate: &Gate, deal_id: &str) -> Result<Self, Stopped> {
        let audit = gate.open_for(deal_id).await?;
        let state = (store::load(audit).await)
            .map_err(|_| Stopped::from("練習の一覧を読めませんでした"))?;
        let frame =
            (state.deals.iter().find(|d| d.id == deal_id)).ok_or("練習の一覧に無い取引です")?;
        let props = [
            "dealstage",
            "hubspot_owner_id",
            "contract_start_date",
            CONTRACT_TYPE,
        ];
        let mut deal = (gate
            .hubspot()?
            .get_object_fresh("deals", deal_id, &props)
            .await)
            .map_err(|_| Stopped::from("HubSpot から取引を読めませんでした"))?;
        frame.overlay(&mut deal.properties);
        let dates = frame.values.get(DATES).cloned().flatten();
        Ok(Self {
            props: deal.properties,
            dates: dates.as_deref().map(parse).unwrap_or_default(),
            now: store::now_at(state.clock),
        })
    }

    fn prop(&self, k: &str) -> Option<&str> {
        let v = self.props.get(k)?.as_deref()?.trim();
        (!v.is_empty()).then_some(v)
    }

    /// 候補日を扱う時か。違えば理由
    fn closed(&self) -> Option<String> {
        if !self.prop("dealstage").is_some_and(|s| STAGES.contains(&s)) {
            return Some(
                "契約の手続きの間（A ヨミ・成約）と、運用MTG実施前にいる間だけ出ます".into(),
            );
        }
        self.prop(CONTRACT_TYPE).and_then(not_new)
    }

    /// この候補日を使えるか。使えなければ理由
    fn refuses(&self, at: NaiveDateTime) -> Option<&'static str> {
        if at <= self.now.naive_local() {
            return Some("過ぎています");
        }
        let start = (self.prop("contract_start_date")).and_then(parse_hubspot_time);
        (start.is_some_and(|s| at.date() < s.date_naive())).then_some("契約開始日より前です")
    }
}

/// 候補日を入れ替える。1 つでも使えない日時があれば、何も保存しない
pub(super) async fn save(
    gate: &Gate,
    deal_id: &str,
    dates: &[String],
    by: &str,
) -> Result<(), Stopped> {
    let deal_id = home(gate, deal_id).await?;
    let deal_id = deal_id.as_str();
    let deal = Deal::read(gate, deal_id).await?;
    if let Some(why) = deal.closed() {
        return Err(Stopped(why));
    }
    let mut want = Vec::new();
    for s in dates {
        let at = date_time(s.trim()).ok_or("候補日の日時を読めません。日と時刻を入れてください")?;
        if let Some(why) = deal.refuses(at) {
            return Err(Stopped(format!("{} は{why}", label(at))));
        }
        want.push(at);
    }
    want.sort();
    want.dedup();
    if want.is_empty() || want.len() > MAX_DATES {
        return Err(Stopped(format!("候補日は 1〜{MAX_DATES} 個入れてください")));
    }
    if want == deal.dates {
        return Ok(());
    }
    let joined = want.into_iter().map(text).collect::<Vec<_>>().join(",");
    let (rows, _) = rows_of(gate, deal_id, Utc::now()).await?;
    let n = (rows.iter())
        .filter(|r| r.drafter == FRAME && r.draft_id.starts_with("dates-") && is_done(r))
        .count();
    let act = Act::Frame {
        applicant: None,
        stage: None,
        values: [(DATES.to_string(), Some(joined.clone()))].into(),
    };
    // 前と同じ並びに戻したときも保存できるよう、回の数を付ける
    let r = gate
        .run(deal_id, &format!("dates-{joined}#{n}"), act, by)
        .await?;
    match r.action.state {
        FlowActionState::Done => Ok(()),
        _ => Err(Stopped(r.action.result)),
    }
}

/// 画面に出す今の状態
pub(super) async fn view(
    gate: &Gate,
    deal_id: &str,
    look: &Look,
    loads: Option<BTreeMap<String, u32>>,
) -> Result<FlowPracticeDates, Stopped> {
    if home(gate, deal_id).await? != deal_id {
        return Ok(FlowPracticeDates {
            deal_id: deal_id.into(),
            message: "候補日と担当は、元の商談の取引で決めます".into(),
            ..Default::default()
        });
    }
    let deal = Deal::read(gate, deal_id).await?;
    let mut v = view_of(gate, deal_id, &deal, look, loads).await?;
    let open = !matches!(
        v.step,
        FlowPracticeDatesStep::None | FlowPracticeDatesStep::Chosen
    );
    if open && deal.prop(CONTRACT_TYPE).is_none() {
        v.message = match v.message.as_str() {
            "" => ASSUMED.into(),
            m => format!("{ASSUMED}。{m}"),
        };
    }
    Ok(v)
}

async fn view_of(
    gate: &Gate,
    deal_id: &str,
    deal: &Deal,
    look: &Look,
    loads: Option<BTreeMap<String, u32>>,
) -> Result<FlowPracticeDates, Stopped> {
    let mut v = FlowPracticeDates {
        deal_id: deal_id.into(),
        ..Default::default()
    };
    if let Some(why) = deal.closed() {
        v.message = why;
        return Ok(v);
    }
    let (owners, _) = (read_owners(gate.hubspot()?).await).map_err(|e| Stopped(e.0))?;
    let name = |id: &str| (owners.iter().find(|o| o.id == id)).map_or("", |o| o.name.as_str());
    v.fs = name(deal.prop("hubspot_owner_id").unwrap_or("")).into();
    let (rows, pick) = rows_of(gate, deal_id, Utc::now()).await?;
    if let Some(p) = &pick {
        v.chosen = format!("{} / {}", name(&p.cs), label(p.at));
    }
    let dates: Vec<NaiveDateTime> = (deal.dates.iter().copied())
        .filter(|d| deal.refuses(*d).is_none())
        .collect();
    v.dates = (dates.iter())
        .map(|d| FlowPracticeDate {
            at: text(*d),
            label: label(*d),
        })
        .collect();
    // 選んだ後に候補日を入れ直していなければ、ここは終わり (記録は新しい順)
    let newest = (rows.iter().filter(|r| r.drafter == FRAME && is_done(r)))
        .find(|r| r.draft_id.starts_with("cs-") || r.draft_id.starts_with("dates-"));
    if pick.is_some() && newest.is_some_and(|r| r.draft_id.starts_with("cs-")) {
        v.step = FlowPracticeDatesStep::Chosen;
        return Ok(v);
    }
    let (Some(first), Some(last)) = (dates.first(), dates.last()) else {
        v.step = FlowPracticeDatesStep::Ask;
        if !deal.dates.is_empty() {
            v.message = "前に入れた候補日は、どれも過ぎたか、契約開始日より前になりました".into();
        }
        return Ok(v);
    };
    let edge = |t: NaiveDateTime| jst().from_local_datetime(&t).single().unwrap_or(deal.now);
    let (from, to) = (
        edge(*first),
        edge(*last) + Duration::minutes(i64::from(MINUTES)),
    );
    let allowed = |id: &str| (gate.env().owners.as_ref()).is_some_and(|o| o.contains(id));
    let team: Vec<OwnerRow> = (owners.iter())
        .filter(|o| allowed(&o.id) || o.teams.iter().any(|t| t == TEAM))
        .cloned()
        .collect();
    // 予定は今の日付から先しか読めないので、見える範囲は実際の今日で数える
    let real = store::now_at(None);
    let mut seen: Vec<(OwnerRow, Seen)> = futures::stream::iter(team)
        .map(|o| {
            let got = look(o.clone(), from, to);
            async move { (o, got.await) }
        })
        .buffer_unordered(AT_ONCE)
        .collect()
        .await;
    seen.sort_by(|a, b| (&a.0.name, &a.0.id).cmp(&(&b.0.name, &b.0.id)));
    for (o, s) in seen {
        if let Some(why) = s.problem {
            v.unread.push(format!("{}: {why}", o.name));
            continue;
        }
        let of = |want: Fit| -> Vec<String> {
            (dates.iter().copied())
                .filter(|d| fit(&s, *d, real) == want)
                .map(text)
                .collect()
        };
        let (free, unknown) = (of(Fit::Free), of(Fit::Unknown));
        if free.is_empty() {
            if !unknown.is_empty() {
                v.unread.push(format!(
                    "{}: 候補日に空いているか、予定から分かりません",
                    o.name
                ));
            }
            continue;
        }
        v.candidates.push(FlowPracticeCs {
            load: (loads.as_ref()).map(|l| l.get(&o.id).copied().unwrap_or(0)),
            allowed: allowed(&o.id),
            id: o.id,
            name: o.name,
            free,
            unknown,
            calendar: s.calendar,
        });
    }
    // 名前順に並んでいるので、同じ件数なら名前順のまま
    v.candidates.sort_by_key(|c| c.load);
    if loads.is_none() && !v.candidates.is_empty() {
        v.message = "担当件数をまだ読めていないため、名前の順に並べています".into();
    }
    v.step = if v.candidates.is_empty() {
        v.message = if v.unread.is_empty() {
            "候補日に予定の空いている CS がいません。別の候補日を聞いてください".into()
        } else {
            "候補日に空いていると確かめられた CS がいません。下の人の予定を確かめるか、別の候補日を聞いてください".into()
        };
        FlowPracticeDatesStep::AskAgain
    } else {
        FlowPracticeDatesStep::Pick
    };
    Ok(v)
}
