//! 決まりの表のうち、HR_HR の中の計算から行を作る決まりに渡す記録 ([`RecordSource`])。
//!
//! | 決まり | 計算 | いつ |
//! |---|---|---|
//! | J22b 掲載中 0 件・J22c 7 日応募なし | 案件管理の手元の控え (`tools::flow_feed`) | 周回ごと (HubSpot は、J22c の手がかりを 1 時間・1 日に 1 回だけ読む) |
//! | J22d 定期 MTG の 2 営業日前 | MTG の前の知らせと同じ予定 (`tools::mtg_reminder`) | 営業日の朝 1 回 |
//! | J20d MTG のまとめ (D216) | 今日の MTG の予定と、録画・開催の記録 | 周回ごと (HubSpot は読まない) |
//! | J20e 掲載の知らせ (D217) | 求人の一覧 (索引) で、掲載中になった日時 | 周回ごと (HubSpot は読まない) |
//! | J20f 顧客の宿題の催促 (D218) | 議事の約束の一覧 | 周回ごと (HubSpot は読まない) |
//! | J13 申込書が返ってきた | CloudSign の締結済みの書類 (中身も読む) と、A ヨミの取引。人の印の分は `hand` | 営業日の朝 1 回 |
//! | J16e 入金の期日を過ぎた | 経理の入金のシート (4-4 と同じ照らし)。人の印の分は `hand` | 営業日の朝 1 回 |
//! | J03c 二重に配られた会社 | HubSpot の担当が付いた取引と、その会社の取引 | 営業日の朝 1 回 |
//!
//! - 朝 1 回のものは周回と別のタスクで計算し、周回を待たせない。結果はプロセス内に持ち、周回ごとに渡し直す
//!   (再起動したら、営業日の 7〜19 時なら計算し直す)
//! - 読めないこと・決められないことを「無い」と言わない。読めなければ理由を、決められない件数は注意を渡す
//! - 書き込み・送信はしない。行の題に額・連絡先・応募者の名前を入れない

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, Timelike, Utc, Weekday};
use serde_json::{json, Value};

use super::detect::{jst, midnight, BusinessCalendar, FlowRecord, OwnerInfo, KEY_DAY, UNSURE};
use super::drafts;
use super::external::ExternalPromise;
use super::order::first_check::DealValues;
use super::rules::{HoldingSpec, RecordSource};
use super::worker::{Fed, FlowState};
use crate::handlers::job_copy_live::deal_access;
use crate::handlers::job_copy_live::flow_feed::{self, FeedDeal, Found, Works};
use crate::hubspot::HubSpotClient;
use crate::AppState;

/// 朝 1 回の計算をしてよい時 (日本時間。営業日だけ)
const HOURS: std::ops::Range<u32> = 7..19;
/// 1 日に試す回数
const MAX_TRIES: u32 = 3;
/// やり直すまでに空ける時間
const RETRY_AFTER: chrono::Duration = chrono::Duration::minutes(15);
/// 1 つの計算の上限
const DEADLINE: Duration = Duration::from_secs(10 * 60);
/// 記録がもう当てはまらなくなる日 (この日を過ぎたら渡さない)。計算は朝だけなので、日付で落とす
const UNTIL: &str = "until";

/// 新規営業・BPO・商談のパイプライン
const FS: &str = "default";
const BPO: &str = "753186575";
const SHODAN: &str = "21724969";
/// 申込書のやり取りをしている商談のステージ (J10 と同じ)
const A_YOMI: &str = "Aヨミ：90％（契約手続き中）";

/// 周回の前に、使う決まりの記録を渡す。朝 1 回の計算は別のタスクで始め、ここでは待たない
pub(crate) async fn feed_all(flow: &Arc<FlowState>, state: &Arc<AppState>) {
    let audit = state.audit.as_ref();
    let cal = flow.calendar(audit).await;
    let now = Utc::now().with_timezone(&jst());
    let today = now.date_naive();
    flow.set_mtg_dates(crate::handlers::job_copy_live::recorded_mtg_dates().await);
    let (zero, quiet) = (RecordSource::ZeroLive, RecordSource::QuietWeek);
    let (use_zero, use_quiet) = (flow.uses(zero, audit).await, flow.uses(quiet, audit).await);
    if use_zero || use_quiet {
        let mut works = works().await;
        if use_zero {
            // アイデム・ジモティーは求人票が HubSpot に載らない。公開した記録があれば、その旨を添える (読むのは 1 文)
            let off = match (&works, audit) {
                (Ok(w), Some(a)) if !w.zero_live(today).deals.is_empty() => {
                    crate::flow::drafts::listing_status::off_hubspot_public_listings(a)
                        .await
                        .ok()
                }
                _ => None,
            };
            flow.feed(zero, zero_live(&works, today, off.as_ref()));
        }
        if use_quiet {
            let on = weekly_day(today, &cal);
            if weekday_holidays(on, &cal) < QUIET_SKIP_HOLIDAYS {
                if let (Ok(w), Some(service)) = (&mut works, deal_access::registered()) {
                    w.read_clues(&service, on, today).await;
                }
            }
            flow.feed(quiet, quiet_week(&works, today, &cal));
        }
    }
    for source in [
        RecordSource::NextMtg,
        RecordSource::OrderReturned,
        RecordSource::OverduePayments,
        RecordSource::DuplicateCompanies,
    ] {
        if !flow.uses(source, audit).await {
            continue;
        }
        // 読む鍵・シートが無いものは、朝を待たずにそう出す
        if let Some(why) = not_ready(source) {
            flow.feed(source, Err(why));
            continue;
        }
        let morning = Morning::global();
        if morning.start(source, now, &cal) {
            let (flow, state, cal) = (flow.clone(), state.clone(), cal.clone());
            tokio::spawn(async move {
                let run = tokio::spawn(async move {
                    let _task = crate::mem_watch::task(task_name(source));
                    tokio::time::timeout(DEADLINE, calculate(source, &flow, &state, &cal))
                        .await
                        .unwrap_or_else(|_| Err("計算が時間内に終わりませんでした".into()))
                });
                let got = (run.await).unwrap_or_else(|_| Err("計算が途中で止まりました".into()));
                if let Err(why) = &got {
                    tracing::warn!(?source, why, "流れの見張り役: 朝の計算ができませんでした");
                }
                Morning::global().finish(source, Utc::now().with_timezone(&jst()), got);
            });
        }
        if let Some(fed) = morning.held(source, now, &cal) {
            flow.feed(source, fed);
        }
    }
    after_mtg(flow, state, now, &cal).await;
}

fn task_name(source: RecordSource) -> &'static str {
    match source {
        RecordSource::NextMtg => "flow.feed_next_mtg",
        RecordSource::OrderReturned => "flow.feed_order_returned",
        RecordSource::OverduePayments => "flow.feed_overdue",
        _ => "flow.feed_duplicates",
    }
}

fn not_ready(source: RecordSource) -> Option<String> {
    match source {
        RecordSource::OrderReturned => drafts::first_check::cloudsign().is_none().then(|| {
            "CloudSign を読む鍵がまだ入っていないため、返ってきた申込書をまだ読めません".into()
        }),
        RecordSource::OverduePayments => drafts::payments::sheet().err().map(|e| e.0),
        _ => None,
    }
}

async fn calculate(
    source: RecordSource,
    flow: &FlowState,
    state: &Arc<AppState>,
    cal: &BusinessCalendar,
) -> Fed {
    match source {
        RecordSource::NextMtg => next_mtg(cal).await,
        RecordSource::OverduePayments => overdue(state).await,
        RecordSource::OrderReturned => order_returned(state).await,
        RecordSource::DuplicateCompanies => {
            let today = Utc::now().with_timezone(&jst()).date_naive();
            let (spec, roles) = flow.holding(state.audit.as_ref()).await;
            duplicates(&hubspot(state)?, (&spec, &roles), today, cal).await
        }
        _ => Err("朝の計算ではありません".into()),
    }
}

fn hubspot(state: &AppState) -> Result<HubSpotClient, String> {
    (state.crm_hubspot())
        .map(|c| c.background())
        .ok_or_else(|| "HubSpot の鍵がありません".into())
}

// ---------------------------------------------------------------------------
// 朝 1 回の計算の、始める時と結果
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Slot {
    /// 今日の (最後に始めた時刻, 回数, 読めたか)
    tried: Option<(DateTime<FixedOffset>, u32, bool)>,
    running: bool,
    /// 最後に読めた結果
    ok: Option<(DateTime<FixedOffset>, Vec<FlowRecord>, Vec<String>)>,
    /// 最後の失敗の理由 (その後に読めたら消す)
    failed: Option<String>,
}

#[derive(Default)]
pub(crate) struct Morning(Mutex<HashMap<RecordSource, Slot>>);

impl Morning {
    fn global() -> &'static Morning {
        static M: OnceLock<Morning> = OnceLock::new();
        M.get_or_init(Morning::default)
    }

    /// 今始めてよければ印を付けて true (営業日の 7〜19 時、読めるまで 1 日 3 回、15 分空ける)
    fn start(&self, s: RecordSource, now: DateTime<FixedOffset>, cal: &BusinessCalendar) -> bool {
        if !HOURS.contains(&now.hour()) || !cal.is_business_day(now.date_naive()) {
            return false;
        }
        let Ok(mut m) = self.0.lock() else {
            return false;
        };
        let slot = m.entry(s).or_default();
        let tries = match slot.tried {
            _ if slot.running => return false,
            Some((at, tries, ok)) if at.date_naive() == now.date_naive() => {
                if ok || tries >= MAX_TRIES || now - at < RETRY_AFTER {
                    return false;
                }
                tries + 1
            }
            _ => 1,
        };
        slot.tried = Some((now, tries, false));
        slot.running = true;
        true
    }

    fn finish(&self, s: RecordSource, now: DateTime<FixedOffset>, got: Fed) {
        let Ok(mut m) = self.0.lock() else {
            return;
        };
        let slot = m.entry(s).or_default();
        slot.running = false;
        match got {
            Ok((records, notes)) => {
                if let Some(t) = &mut slot.tried {
                    t.2 = true;
                }
                slot.failed = None;
                slot.ok = Some((now, records, notes));
            }
            Err(why) => slot.failed = Some(why),
        }
    }

    /// 周回に渡す結果。読めた次の営業日まで使い、当てはまらなくなった記録は落とす。
    /// まだ一度も計算していなければ None (「まだ確かめていません」と出る)
    fn held(
        &self,
        s: RecordSource,
        now: DateTime<FixedOffset>,
        cal: &BusinessCalendar,
    ) -> Option<Fed> {
        let m = self.0.lock().ok()?;
        let slot = m.get(&s)?;
        let today = now.date_naive();
        match &slot.ok {
            Some((at, records, notes)) if cal.between(at.date_naive(), today) <= 1 => {
                let day = today.to_string();
                let records = (records.iter())
                    .filter(|r| r.prop(UNTIL).is_none_or(|u| u >= day.as_str()))
                    .cloned()
                    .collect();
                let mut notes = notes.clone();
                if let Some(why) = &slot.failed {
                    notes.push(format!(
                        "{why}（{}に確かめた結果を出しています）",
                        at.format("%m/%d %H:%M")
                    ));
                }
                Some(Ok((records, notes)))
            }
            Some((at, ..)) => Some(Err(slot.failed.clone().unwrap_or_else(|| {
                format!("{}より後に確かめていません", at.format("%m/%d %H:%M"))
            }))),
            None => slot.failed.clone().map(Err),
        }
    }
}

// ---------------------------------------------------------------------------
// J22b・J22c: 掲載と応募
// ---------------------------------------------------------------------------

async fn works() -> Result<Works, String> {
    let service = deal_access::registered().ok_or("HubSpot の鍵がありません")?;
    flow_feed::works(&service).await
}

fn deal_name(d: &FeedDeal) -> String {
    match d.name.trim() {
        "" => format!("取引 {}", d.id),
        n => n.to_string(),
    }
}

fn cs_record(source: RecordSource, d: &FeedDeal, title: String, start: NaiveDate) -> FlowRecord {
    record(
        &d.id,
        title,
        (&d.pipeline, &d.stage),
        &[
            (source.start_property(), start.to_string()),
            ("consultant", d.consultant.clone()),
            ("hubspot_owner_id", d.owner.clone()),
            (super::rules::CONTRACT_TYPE, d.contract_type.clone()),
        ],
    )
}

fn record(id: &str, title: String, at: (&str, &str), props: &[(&str, String)]) -> FlowRecord {
    FlowRecord {
        id: id.into(),
        title,
        pipeline: at.0.into(),
        stage: at.1.into(),
        props: (props.iter())
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect(),
        ..Default::default()
    }
}

/// 見つかった案件を記録にする。確かめられなかった件数は注意に出す
fn found(
    w: &Works,
    f: Found,
    unknown: &str,
    make: impl Fn(&FeedDeal, NaiveDate) -> FlowRecord,
) -> Fed {
    let mut notes: Vec<String> = w.old_note(Utc::now()).into_iter().collect();
    if f.unknown > 0 {
        notes.push(format!(
            "{unknown}案件が {} 件あります（やることには出していません）",
            f.unknown
        ));
    }
    Ok((
        f.deals.iter().map(|(d, day)| make(d, *day)).collect(),
        notes,
    ))
}

fn zero_live(
    works: &Result<Works, String>,
    today: NaiveDate,
    off_hubspot: Option<&BTreeSet<String>>,
) -> Fed {
    let w = works.as_ref().map_err(String::clone)?;
    let unknown = "掲載中の求人が 0 件か、いつ終わったかを確かめられない";
    found(w, w.zero_live(today), unknown, |d, ended| {
        let off =
            off_hubspot.is_some_and(|set| w.listing_ids(&d.id).iter().any(|l| set.contains(l)));
        let note = if off {
            "。アイデム・ジモティーに公開した記録があります（この媒体の掲載は自動では見ていないので、媒体の画面で確かめます）"
        } else {
            ""
        };
        let title = format!(
            "{}（掲載中の求人 0 件、最後の掲載は {} まで。アイデム・ブルルは見ていません{note}）",
            deal_name(d),
            ended.format("%m/%d")
        );
        cs_record(RecordSource::ZeroLive, d, title, ended)
    })
}

/// 今日までで一番新しい週の回の日 (金曜。休みならその後の営業日)
fn weekly_day(today: NaiveDate, cal: &BusinessCalendar) -> NaiveDate {
    let back =
        (today.weekday().num_days_from_monday() + 7 - Weekday::Fri.num_days_from_monday()) % 7;
    let mut friday = today - chrono::Duration::days(back as i64);
    // 年末年始のように、金曜の後の営業日がまだ来ていなければ、前の週の回
    for _ in 0..8 {
        let on = cal.on_or_after(friday);
        if on <= today {
            return on;
        }
        friday -= chrono::Duration::days(7);
    }
    friday
}

/// 週の回が見る 7 日 (回の日まで) に平日の休みがこの日数以上あれば、その回は出さず次の回に回す (D137。仮)。
/// 年末年始などは、休みで応募が無いだけの案件が混ざるため
pub const QUIET_SKIP_HOLIDAYS: usize = 2;

/// 回の日 `on` までの 7 日のうち、平日 (月〜金) で営業日でない日の数
fn weekday_holidays(on: NaiveDate, cal: &BusinessCalendar) -> usize {
    (0..7)
        .map(|i| on - chrono::Duration::days(i))
        .filter(|d| d.weekday().num_days_from_monday() < 5 && !cal.is_business_day(*d))
        .count()
}

/// `on` の次の週の回のうち、休みで飛ばさない最初の回
fn next_quiet_day(on: NaiveDate, cal: &BusinessCalendar) -> NaiveDate {
    let back = (on.weekday().num_days_from_monday() + 7 - Weekday::Fri.num_days_from_monday()) % 7;
    let mut friday = on - chrono::Duration::days(back as i64);
    let mut next = on;
    for _ in 0..8 {
        friday += chrono::Duration::days(7);
        next = cal.on_or_after(friday);
        if weekday_holidays(next, cal) < QUIET_SKIP_HOLIDAYS {
            break;
        }
    }
    next
}

fn quiet_week(works: &Result<Works, String>, today: NaiveDate, cal: &BusinessCalendar) -> Fed {
    let on = weekly_day(today, cal);
    let holidays = weekday_holidays(on, cal);
    if holidays >= QUIET_SKIP_HOLIDAYS {
        let notes = vec![format!(
            "{} の回は、見る 7 日に平日の休みが {holidays} 日あるので出していません。休みをはさむため、次は {} に出します",
            on.format("%m/%d"),
            next_quiet_day(on, cal).format("%m/%d")
        )];
        return Ok((Vec::new(), notes));
    }
    let w = works.as_ref().map_err(String::clone)?;
    let unknown = "掲載中の求人の応募が 7 日無いかを確かめられない";
    let quiet = w.quiet_week(on, today);
    let hints = quiet.hints.clone();
    let (rows, mut notes) = found(w, quiet, unknown, |d, on| {
        let hint = (hints.get(&d.id)).map_or(String::new(), |h| format!("。{h}"));
        let title = format!(
            "{}（7 日応募なし、{} 時点{hint}）",
            deal_name(d),
            on.format("%m/%d")
        );
        cs_record(RecordSource::QuietWeek, d, title, on)
    })?;
    notes.extend(w.clue_notes.iter().cloned());
    Ok((rows, notes))
}

// ---------------------------------------------------------------------------
// J22d: 定期 MTG の予定日
// ---------------------------------------------------------------------------

/// 予定日が分かる取引の全部 (先の予定も入れる。J22 は、ここに入った取引には出ない)
async fn next_mtg(cal: &BusinessCalendar) -> Fed {
    let service = deal_access::registered().ok_or("HubSpot の鍵がありません")?;
    let (dates, gaps) = flow_feed::next_mtg(&service).await?;
    let records = (dates.iter())
        .map(|(d, day)| mtg_record(d, *day, cal))
        .collect();
    let notes = (!gaps.is_empty())
        .then(|| {
            format!(
                "{}を読めなかったので、その分の予定日は分かりません（分からない取引は、今までの「定期 MTG」の行で出します）",
                gaps.join("・")
            )
        })
        .into_iter()
        .collect();
    Ok((records, notes))
}

fn mtg_record(d: &FeedDeal, day: NaiveDate, cal: &BusinessCalendar) -> FlowRecord {
    let title = format!("{}（MTG の予定 {}）", deal_name(d), day.format("%m/%d"));
    let mut r = cs_record(RecordSource::NextMtg, d, title, cal.sub(day, 2));
    // 期限は MTG の前の営業日。MTG の日を過ぎたら出さない
    r.props
        .insert("mtg_ready_by".into(), cal.sub(day, 1).to_string());
    r.props.insert("mtg_on".into(), day.to_string());
    // 短い契約の、初回の次の MTG かを見るのに使う (D240)
    let (from, to) = d.term.clone();
    r.props.insert(super::rules::CONTRACT_START.into(), from);
    r.props.insert(super::rules::CONTRACT_END.into(), to);
    r.props.insert(UNTIL.into(), day.to_string());
    r
}

// ---------------------------------------------------------------------------
// J20d・J20e・J20f: MTG のまとめ・掲載の知らせ・顧客の宿題の催促
// ---------------------------------------------------------------------------

/// 動かし始める日が決まっていないとき、MTG のまとめ・掲載の知らせ・催促を何日前の分まで見るか (仮)
const AFTER_DAYS: i64 = 14;
/// 番号の末尾に、どこまでの分の行かを時刻で入れる
pub(crate) const UNTIL_KEY: &str = ":until:";
/// 掲載の知らせ・催促の決まりの ID (「済み」の印で、どこまで済みかを見る)
pub(crate) const NEW_LIVE: &str = "J20e";
pub(crate) const HOMEWORK: &str = "J20f";
/// 初回 MTG の前のステージ (ここを出ていれば、初回 MTG は済んでいる)
const BEFORE_FIRST_MTG: &str = super::records::BEFORE_FIRST_MTG;

/// MTG のまとめ・掲載の知らせ・催促を見始める日。動かし始める日から後の分は、済むまで残す (D252)
fn after_from(go_live: Option<NaiveDate>, today: NaiveDate) -> NaiveDate {
    go_live.unwrap_or_else(|| today - chrono::Duration::days(AFTER_DAYS))
}

async fn after_mtg(
    flow: &Arc<FlowState>,
    state: &Arc<AppState>,
    now: DateTime<FixedOffset>,
    cal: &BusinessCalendar,
) {
    let audit = state.audit.as_ref();
    let (mtg, live, homework) = (
        RecordSource::MtgDone,
        RecordSource::NewLive,
        RecordSource::CustomerHomework,
    );
    let mut used = Vec::new();
    for s in [mtg, live, homework] {
        if flow.uses(s, audit).await {
            used.push(s);
        }
    }
    if used.is_empty() {
        return;
    }
    let today = now.date_naive();
    let from = after_from(flow.go_live(audit).await, today);
    let deals = match deal_access::registered() {
        Some(service) => flow_feed::operating(&service).await,
        None => Err("HubSpot の鍵がありません".into()),
    };
    for s in used {
        let got = match (&deals, s) {
            (Err(why), _) => Err(why.clone()),
            (Ok(deals), RecordSource::MtgDone) => {
                let plans = Plans::read(audit, flow, now, cal).await;
                let last = flow.mtg_dates();
                // MTG の日に「継続済」へ移した契約も、まとめは送る (D258)
                let mut deals = deals.clone();
                if let Some(service) = deal_access::registered() {
                    deals.extend(flow_feed::renewed(&service).await.unwrap_or_default());
                }
                Ok(mtg_done(&deals, &plans, last.as_deref(), from, today))
            }
            (Ok(deals), RecordSource::NewLive) => match deal_access::registered() {
                Some(service) => flow_feed::live_since(&service, deals, from).await.map(|l| {
                    let rows = new_live(deals, &l.by_deal, &flow.done_until(NEW_LIVE), from);
                    (rows, l.notes)
                }),
                None => Err("HubSpot の鍵がありません".into()),
            },
            (Ok(deals), _) => (flow.promise_list())
                .ok_or_else(|| "議事の約束をまだ読めていません".to_string())
                .map(|list| {
                    let done = flow.done_until(HOMEWORK);
                    (
                        customer_homework(deals, &list, &done, from..=today, cal),
                        vec![],
                    )
                }),
        };
        flow.feed(s, got);
    }
}

/// MTG の予定
#[derive(Default)]
struct Plans {
    /// 今日 MTG の予定がある取引 (Zoom の予定・議事の次回予定・メールの推定)
    today: BTreeSet<String>,
    /// HR_HR の記録にある初回 MTG の予定日
    first: HashMap<String, NaiveDate>,
    /// 読めなかった所
    gaps: Vec<&'static str>,
}

impl Plans {
    async fn read(
        audit: Option<&crate::audit::AuditDb>,
        flow: &FlowState,
        now: DateTime<FixedOffset>,
        cal: &BusinessCalendar,
    ) -> Self {
        use super::records;
        let mut out = Self::default();
        let today = now.date_naive().to_string();
        match Morning::global().held(RecordSource::NextMtg, now, cal) {
            Some(Ok((rows, _))) => {
                out.today = (rows.iter())
                    .filter(|r| r.prop("mtg_on") == Some(today.as_str()))
                    .map(|r| r.id.clone())
                    .collect()
            }
            _ => out.gaps.push("今日の MTG の予定"),
        }
        let rows = match audit {
            Some(a) => records::all(a).await.ok(),
            None => None,
        };
        match rows {
            Some(rows) => {
                // 日時の記録があれば、日だけの記録より先に使う
                for kind in [records::FIRST_MTG_DATE, records::FIRST_MTG_AT] {
                    for r in rows.iter().filter(|r| r.kind == kind) {
                        let day = (r.value.get(..10)).and_then(|d| d.parse().ok());
                        if let Some(day) = day.filter(|_| !flow.is_previous_contract(r)) {
                            out.first.insert(r.deal_id.clone(), day);
                        }
                    }
                }
            }
            None => out.gaps.push("初回 MTG の予定日の記録"),
        }
        out
    }
}

/// MTG があった (今日ある) 取引。1 つの取引に 1 行で、一番新しい MTG の分だけ。
/// 当日は予定で出し、翌日からは録画・開催の記録がある分だけ残す (記録は夜に入る。初回は、ステージが進んでいれば残す)
fn mtg_done(
    deals: &BTreeMap<String, FeedDeal>,
    plans: &Plans,
    last: Option<&HashMap<String, NaiveDate>>,
    from: NaiveDate,
    today: NaiveDate,
) -> (Vec<FlowRecord>, Vec<String>) {
    let mut out = Vec::new();
    for (id, d) in deals {
        let held = last.and_then(|l| l.get(id)).copied();
        let first = (plans.first.get(id).copied())
            .filter(|day| *day == today || d.stage != BEFORE_FIRST_MTG);
        let plan = plans.today.contains(id).then_some(today);
        let Some(day) = [held, first, plan]
            .into_iter()
            .flatten()
            .filter(|day| (from..=today).contains(day))
            // 「継続済」へ移した後の MTG は、次の契約の分
            .filter(|day| d.renewed_on.is_none_or(|moved| *day <= moved))
            .max()
        else {
            continue;
        };
        let what = if held == Some(day) { "" } else { "の予定" };
        let title = format!("{}（{} の MTG{what}）", deal_name(d), day.format("%m/%d"));
        out.push(cs_record(RecordSource::MtgDone, d, title, day));
    }
    let mut gaps = plans.gaps.clone();
    if last.is_none() {
        gaps.push("MTG の記録");
    }
    let notes = (!gaps.is_empty())
        .then(|| {
            format!(
                "{}を読めていないので、その分の MTG は出ていないことがあります",
                gaps.join("・")
            )
        })
        .into_iter()
        .collect();
    (out, notes)
}

/// 済みにした分 (`done` まで) より後のもの。1 つも残らなければ、済みにした行のもの
/// (行は済みのまま手元に残り、「済み」を戻せる)。済みにした行とも違えば空
fn since_done<T: Copy>(
    all: &[T],
    done: Option<&DateTime<FixedOffset>>,
    at: impl Fn(T) -> i64,
) -> Vec<T> {
    let Some(done) = done.map(DateTime::timestamp) else {
        return all.to_vec();
    };
    let rest: Vec<T> = all.iter().copied().filter(|x| at(*x) > done).collect();
    if rest.is_empty() && all.iter().any(|x| at(*x) == done) {
        return all.to_vec();
    }
    rest
}

/// 掲載中になった求人を、まだ知らせていない取引 (取引に 1 行)。始まりは一番古い分、番号は一番新しい分で決めるので、
/// 済みにした後に別の求人が掲載中になったら、その求人だけで別の行になる
fn new_live(
    deals: &BTreeMap<String, FeedDeal>,
    by_deal: &BTreeMap<String, Vec<DateTime<Utc>>>,
    done: &HashMap<String, DateTime<FixedOffset>>,
    from: NaiveDate,
) -> Vec<FlowRecord> {
    let mut out = Vec::new();
    for (id, times) in by_deal {
        let Some(d) = deals.get(id) else {
            continue;
        };
        let mut times: Vec<DateTime<FixedOffset>> = (times.iter())
            .map(|t| t.with_timezone(&jst()))
            .filter(|t| t.date_naive() >= from)
            .collect();
        times.sort();
        let times = since_done(&times, done.get(id), |t| t.timestamp());
        let (Some(first), Some(last)) = (times.first(), times.last()) else {
            continue;
        };
        let title = format!(
            "{}（{} から掲載中になった求人 {} 件）",
            deal_name(d),
            first.format("%m/%d"),
            times.len()
        );
        let mut r = cs_record(RecordSource::NewLive, d, title, first.date_naive());
        r.props
            .insert(KEY_DAY.into(), last.date_naive().to_string());
        r.key_suffix = format!("{UNTIL_KEY}{}", last.timestamp());
        out.push(r);
    }
    out
}

/// 議事の「顧客の約束」が期限を過ぎた取引 (取引に 1 行)。催促する日が `window` の中の約束だけを見る
/// (動かし始める日より前の分を混ぜると、古い日付の 1 行になり、新しい分まで「前から残っているもの」に畳まれる)。約束の文は出さず、件数だけを題に書く
fn customer_homework(
    deals: &BTreeMap<String, FeedDeal>,
    promises: &[ExternalPromise],
    done: &HashMap<String, DateTime<FixedOffset>>,
    window: std::ops::RangeInclusive<NaiveDate>,
    cal: &BusinessCalendar,
) -> Vec<FlowRecord> {
    let mut by_deal: BTreeMap<&str, BTreeSet<(NaiveDate, &str)>> = BTreeMap::new();
    for p in promises {
        if let Some(on) = p.remind_on(cal).filter(|d| window.contains(d)) {
            (by_deal.entry(&p.deal_id).or_default()).insert((on, &p.mark));
        }
    }
    let mut out = Vec::new();
    for (id, items) in by_deal {
        let Some(d) = deals.get(id) else {
            continue;
        };
        let items: Vec<(NaiveDate, &str)> = items.into_iter().collect();
        let items = since_done(&items, done.get(id), |(day, _)| midnight(day).timestamp());
        let (Some((first, _)), Some((last, _))) = (items.first(), items.last()) else {
            continue;
        };
        let title = format!(
            "{}（期限を過ぎた、お願いしたこと {} 件）",
            deal_name(d),
            items.len()
        );
        let mut r = cs_record(RecordSource::CustomerHomework, d, title, *first);
        r.props.insert(KEY_DAY.into(), last.to_string());
        out.push(r);
    }
    out
}

// ---------------------------------------------------------------------------
// J13: 申込書が返ってきた
// ---------------------------------------------------------------------------

/// 締結した申込書を、何日前まで見るか (仮。下書きが書類を探す範囲と同じ)
const SIGNED_DAYS: i64 = 14;
/// 1 つの商談で中身を読む書類の数 (新しい順。仮)
const MAX_READ: usize = 3;

/// 朝の計算で、下書きの部品と設定 (請求・申込書の読み方) を使うための材料
async fn draft_ctx(state: &Arc<AppState>, hs: &HubSpotClient) -> Result<drafts::DraftCtx, String> {
    let stored = match &state.audit {
        Some(a) => (drafts::settings::load(a).await)
            .map_err(|_| "下書きの設定を読めませんでした".to_string())?,
        None => BTreeMap::new(),
    };
    Ok(drafts::DraftCtx {
        state: state.clone(),
        hubspot: Some(Arc::new(hs.clone())),
        audit: state.audit.clone(),
        now: Utc::now().with_timezone(&jst()),
        actions: vec![],
        records: vec![],
        unread: false,
        stored_settings: Arc::new(stored),
        folded_from: None,
        sent_urls: Arc::default(),
        fresh: false,
    })
}

/// A ヨミの商談のうち、締結した申込書が見つかったもの (会社名で当て、書類の中身を読んで取引と照らす)
async fn order_returned(state: &Arc<AppState>) -> Fed {
    let hs = hubspot(state)?;
    let client = drafts::first_check::cloudsign().ok_or("CloudSign を読む鍵がありません")?;
    let from = (Utc::now() - chrono::Duration::days(SIGNED_DAYS)).to_rfc3339();
    let docs = drafts::first_check::signed_since(client, Some(from)).await?;
    let docs: Vec<_> = (docs.into_iter())
        .filter(|d| d.title.contains("申込書"))
        .collect();
    if docs.is_empty() {
        return Ok((vec![], vec![]));
    }
    let deals = a_yomi_deals(&hs).await?;
    let (mut hits, notes) = match_orders(&docs, &deals);
    let twins = twins(&hs, &hits).await?;
    let ctx = draft_ctx(state, &hs).await?;
    for h in &mut hits {
        // 同じ中身の取引がほかにあれば、書類を読んでも決められない
        if twins.contains(&h.deal.deal.id) {
            continue;
        }
        for (_, doc) in h.docs.iter().take(MAX_READ) {
            if drafts::order_returned::confirms(client, doc, &h.deal.values, &ctx).await {
                h.confirmed = Some(*doc);
                break;
            }
        }
    }
    Ok((hits.iter().map(OrderHit::record).collect(), notes))
}

/// 契約の中身を比べる項目 (プラン・金額・開始日・期間)
const CONTENT: [&str; 5] = [
    "contract_plan",
    "sales_amount",
    "amount",
    "contract_start_date",
    "contract_period",
];

/// 商談の取引 (会社名と契約の中身つき)
struct OrderDeal {
    deal: FeedDeal,
    company: String,
    content: Content,
    /// 申込書と照らす値
    values: DealValues,
}

/// プラン・金額・開始日・期間。金額は売上額が空なら金額 (下書きの照らし方と同じ)
type Content = [String; 4];

fn content<'a>(v: impl Fn(&str) -> &'a str) -> Content {
    let [plan, sales, amount, start, period] = CONTENT.map(|k| v(k).trim());
    let yen = if sales.is_empty() { amount } else { sales };
    let number = |s: &str| s.parse::<f64>().map_or(s.to_string(), |n| n.to_string());
    [plan.into(), number(yen), start.into(), number(period)]
}

async fn a_yomi_deals(hs: &HubSpotClient) -> Result<Vec<OrderDeal>, String> {
    let defs = hs.deal_pipelines().await.map_err(unread)?;
    let stage = list(&defs, "results")
        .filter(|p| p["id"] == SHODAN)
        .flat_map(|p| list(p, "stages"))
        .find(|s| s["label"].as_str().map(str::trim) == Some(A_YOMI))
        .and_then(|s| s["id"].as_str())
        .ok_or("商談のステージ「A ヨミ」が HubSpot に見つかりません")?
        .to_string();
    let filters = json!([
        {"propertyName": "pipeline", "operator": "EQ", "value": SHODAN},
        {"propertyName": "dealstage", "operator": "EQ", "value": stage},
    ]);
    let mut props = vec!["dealname", "hubspot_owner_id"];
    props.extend(super::order::source::DEAL_PROPERTIES);
    props.extend(CONTENT);
    props.sort_unstable();
    props.dedup();
    let rows = search_all(hs, filters, &props).await?;
    Ok(rows
        .iter()
        .map(|r| {
            let v = |k: &str| r["properties"][k].as_str().unwrap_or("").trim().to_string();
            let own = (r["properties"].as_object().into_iter().flatten())
                .map(|(k, v)| (k.clone(), v.as_str().map(String::from)))
                .collect();
            OrderDeal {
                values: drafts::order_returned::values(&own).0,
                content: content(|k| r["properties"][k].as_str().unwrap_or("")),
                deal: FeedDeal {
                    id: r["id"].as_str().unwrap_or("").into(),
                    name: v("dealname"),
                    pipeline: SHODAN.into(),
                    stage: stage.clone(),
                    owner: v("hubspot_owner_id"),
                    ..Default::default()
                },
                company: v("company_name"),
            }
        })
        .collect())
}

/// 申込書が見つかった商談
struct OrderHit<'a> {
    deal: &'a OrderDeal,
    /// 会社名が同じ申込書 (締結の時刻, ID)。新しい順
    docs: Vec<(DateTime<FixedOffset>, &'a str)>,
    /// 会社名が同じ A ヨミの商談の数
    rivals: usize,
    /// 中身を読んで、この商談のものだと確かめられた書類
    confirmed: Option<&'a str>,
}

impl OrderHit<'_> {
    /// 書類の ID (`:doc:<ID>`) を付けるのは、この商談の書類だと確かめられたときだけ。会社名だけで付けると、
    /// 同じ会社の別の契約の書類で「返ってきた」と出てしまうため
    fn record(&self) -> FlowRecord {
        let d = &self.deal.deal;
        let doc = self.confirmed;
        let signed = (self.docs.iter())
            .find(|(_, id)| doc.is_none_or(|x| x == *id))
            .map(|(at, _)| *at);
        let day = signed.map(|t| t.format("%m/%d").to_string());
        let day = day.unwrap_or_default();
        let check = match (doc, self.rivals) {
            (Some(_), _) => String::new(),
            (None, 0 | 1) => "。この商談の申込書かを確かめる".to_string(),
            (None, n) => format!("。同じ会社の商談が {n} 件あり、この商談の申込書かを確かめる"),
        };
        let title = format!("{}（申込書の締結 {day}{check}）", deal_name(d));
        let mut props = vec![
            (
                RecordSource::OrderReturned.start_property(),
                signed.map(|t| t.to_rfc3339()).unwrap_or_default(),
            ),
            ("hubspot_owner_id", d.owner.clone()),
        ];
        if doc.is_none() {
            // 返事を待つ行 (J10・J10c) は、この商談のものだと言えるときだけ消す (D127)
            props.push((UNSURE, "yes".into()));
        }
        FlowRecord {
            key_suffix: doc.map(|x| format!(":doc:{x}")).unwrap_or_default(),
            ..record(&d.id, title, (&d.pipeline, &d.stage), &props)
        }
    }
}

fn match_orders<'a>(
    docs: &'a [super::order::cloudsign::Document],
    deals: &'a [OrderDeal],
) -> (Vec<OrderHit<'a>>, Vec<String>) {
    // 書類 → 会社名が同じ取引
    let mut by_doc: BTreeMap<&str, Vec<&OrderDeal>> = BTreeMap::new();
    for d in deals {
        for doc in drafts::first_check::same_company(docs, &d.company).0 {
            by_doc.entry(&doc.id).or_default().push(d);
        }
    }
    let mut undated = 0;
    let mut best: BTreeMap<&str, OrderHit> = BTreeMap::new();
    for doc in docs {
        // A ヨミに同じ会社の取引が無い (もう成約に移っている・別の書類) なら何もしない
        let Some(found) = by_doc.get(doc.id.as_str()) else {
            continue;
        };
        let at = (doc.last_processed_at.as_deref()).and_then(super::detect::parse_hubspot_time);
        let Some(signed_at) = at else {
            undated += 1;
            continue;
        };
        for deal in found.iter().copied() {
            let hit = best.entry(&deal.deal.id).or_insert_with(|| OrderHit {
                deal,
                docs: vec![],
                rivals: 0,
                confirmed: None,
            });
            hit.docs.push((signed_at, doc.id.as_str()));
            hit.rivals = hit.rivals.max(found.len());
        }
    }
    for hit in best.values_mut() {
        hit.docs.sort_by(|a, b| b.cmp(a));
    }
    let mut notes = vec![];
    if undated > 0 {
        notes.push(format!(
            "締結の日時が読めない申込書が {undated} 件あります。CloudSign で確かめてください"
        ));
    }
    let nameless = deals.iter().filter(|d| d.company.is_empty()).count();
    if nameless > 0 {
        notes.push(format!(
            "会社名が空の商談が {nameless} 件あり、申込書と照らせていません"
        ));
    }
    (best.into_values().collect(), notes)
}

/// 同じ会社に、契約の中身が同じ取引がほかにある商談 (会社が付いていなければ、確かめられないので入れる)
async fn twins(hs: &HubSpotClient, hits: &[OrderHit<'_>]) -> Result<BTreeSet<String>, String> {
    let ids: Vec<String> = hits.iter().map(|h| h.deal.deal.id.clone()).collect();
    if ids.is_empty() {
        return Ok(BTreeSet::new());
    }
    let companies = hs
        .batch_association_ids_complete("deals", "companies", &ids)
        .await
        .map_err(unread)?;
    let all: BTreeSet<String> = companies.values().flatten().cloned().collect();
    let all: Vec<String> = all.into_iter().collect();
    let deals = hs
        .batch_association_ids_complete("companies", "deals", &all)
        .await
        .map_err(unread)?;
    let others: BTreeSet<String> = deals.values().flatten().cloned().collect();
    let others: Vec<String> = others.into_iter().collect();
    let contents: HashMap<String, Content> = hs
        .batch_read("deals", &others, &CONTENT)
        .await
        .map_err(unread)?
        .into_iter()
        .map(|r| {
            let c = content(|k| r.properties.get(k).and_then(|v| v.as_deref()).unwrap_or(""));
            (r.id, c)
        })
        .collect();
    let same = |h: &&OrderHit| {
        let of = companies.get(&h.deal.deal.id).filter(|c| !c.is_empty());
        of.is_none_or(|of| {
            (of.iter().filter_map(|c| deals.get(c)).flatten())
                .any(|d| *d != h.deal.deal.id && contents.get(d) == Some(&h.deal.content))
        })
    };
    let found = hits.iter().filter(same);
    Ok(found.map(|h| h.deal.deal.id.clone()).collect())
}

// ---------------------------------------------------------------------------
// J16e: 入金の期日を過ぎた
// ---------------------------------------------------------------------------

/// 期日を過ぎて、D68・D93 の条件がそろった請求 (催促の案を出せるもの) だけ。取引ごとに業務管理部と CS の 2 つ
async fn overdue(state: &Arc<AppState>) -> Fed {
    let hs = hubspot(state)?;
    let ctx = draft_ctx(state, &hs).await?;
    let sheet = drafts::payments::sheet().map_err(|e| e.0)?;
    let due = drafts::payments::overdue(&ctx, &sheet)
        .await
        .map_err(|e| e.0)?;
    let ids: Vec<String> = due.ready.iter().map(|n| n.deal_id.clone()).collect();
    if ids.is_empty() {
        return Ok(overdue_records(&due, &HashMap::new(), ctx.now.date_naive()));
    }
    let mut who = consultants(&hs, &ids).await?;
    // 退職者などで使えない担当なら、CS の行を業務管理部に出さず、件数だけにする
    let owners = owners(&hs).await?;
    who.retain(|_, id| owners.get(&*id).is_some_and(usable));
    Ok(overdue_records(&due, &who, ctx.now.date_naive()))
}

async fn owners(hs: &HubSpotClient) -> Result<HashMap<String, OwnerInfo>, String> {
    super::read::read_owners(hs, &mut Default::default())
        .await
        .map_err(unread)
}

/// 「やること」の担当にできる人 (判定と同じ)
fn usable(o: &OwnerInfo) -> bool {
    o.active && !o.email.trim().is_empty()
}

/// 計上の取引 → コンサル担当。取引の項目が空なら、同じ会社の運用中の契約の担当 (1 人に決まるときだけ)
async fn consultants(
    hs: &HubSpotClient,
    ids: &[String],
) -> Result<HashMap<String, String>, String> {
    let rows = hs
        .batch_read("deals", ids, &["consultant"])
        .await
        .map_err(unread)?;
    let mut out: HashMap<String, String> = (rows.into_iter())
        .filter_map(|r| {
            let who = r.properties.get("consultant").cloned().flatten()?;
            (!who.trim().is_empty()).then(|| (r.id, who.trim().to_string()))
        })
        .collect();
    let rest: Vec<String> = (ids.iter())
        .filter(|id| !out.contains_key(*id))
        .cloned()
        .collect();
    if !rest.is_empty() {
        let by_company = works().await?.consultant_by_company();
        let linked = hs
            .batch_association_ids_complete("deals", "companies", &rest)
            .await
            .map_err(unread)?;
        for (deal, companies) in linked {
            let who: BTreeSet<&String> =
                companies.iter().filter_map(|c| by_company.get(c)).collect();
            if let (1, Some(one)) = (who.len(), who.first()) {
                out.insert(deal, (*one).clone());
            }
        }
    }
    Ok(out)
}

fn overdue_records(
    due: &drafts::payments::Overdue,
    consultants: &HashMap<String, String>,
    today: NaiveDate,
) -> (Vec<FlowRecord>, Vec<String>) {
    let mut records = Vec::new();
    let mut no_cs = 0;
    for n in &due.ready {
        let cs = consultants.get(&n.deal_id).map(String::as_str);
        no_cs += usize::from(cs.is_none());
        records.extend(super::hand::overdue_rows(
            &n.deal_id, &n.company, n.due_on, today, cs,
        ));
    }
    let mut notes = due.warnings.clone();
    if due.held > 0 {
        notes.push(format!(
            "期日を過ぎていても、入金が無いとは言い切れない請求が {} 件あります（「入金の確かめと未入金」の下書きに並べています）",
            due.held
        ));
    }
    if no_cs > 0 {
        notes.push(format!(
            "CS の担当が決まらない請求が {no_cs} 件あり、業務管理部の行だけを出しています"
        ));
    }
    (records, notes)
}

// ---------------------------------------------------------------------------
// J03c: 二重に配られた会社
// ---------------------------------------------------------------------------

/// 題に並べる会社の数
const NAMES: usize = 3;
/// 1 回で読む取引の上限 (HubSpot の検索は 1 つの条件で 10,000 件まで)
const MAX_DEALS: usize = 9_800;

/// 前の営業日から後に担当が付いた未済の取引のうち、同じ会社の未済の取引が、もう一方のパイプラインにもある会社の数。
/// 0 社なら何も出さない。配る前の預かりの人 (J03 と同じ見分け) に付いた取引は数えない (D128)
async fn duplicates(
    hs: &HubSpotClient,
    holding: (&HoldingSpec, &BTreeMap<String, String>),
    today: NaiveDate,
    cal: &BusinessCalendar,
) -> Fed {
    let stages = waiting_stages(&hs.deal_pipelines().await.map_err(unread)?);
    if [FS, BPO].iter().any(|p| !stages.values().any(|x| x == p)) {
        return Err("未済のステージが HubSpot に見つかりません".into());
    }
    let since = cal
        .sub(today, 1)
        .and_hms_opt(0, 0, 0)
        .and_then(|t| t.and_local_timezone(jst()).single())
        .ok_or("日付を読めません")?;
    let holders = holders(hs, holding, &stages).await?;
    let mut filters = json!([
        {"propertyName": "pipeline", "operator": "IN", "values": [FS, BPO]},
        {"propertyName": "dealstage", "operator": "IN", "values": stages.keys().collect::<Vec<_>>()},
        {"propertyName": "hubspot_owner_assigneddate", "operator": "GTE",
         "value": since.timestamp_millis().to_string()},
    ]);
    if let (Some(f), false) = (filters.as_array_mut(), holders.is_empty()) {
        f.push(
            json!({"propertyName": "hubspot_owner_id", "operator": "NOT_IN", "values": holders}),
        );
    }
    let fresh: Vec<String> = search_all(hs, filters, &["pipeline"])
        .await?
        .iter()
        .filter_map(|r| Some(r["id"].as_str()?.to_string()))
        .collect();
    if fresh.is_empty() {
        return Ok((vec![], vec![]));
    }
    let companies = |m: std::collections::HashMap<String, Vec<String>>| -> Vec<String> {
        let all: BTreeSet<String> = m.into_values().flatten().collect();
        all.into_iter().collect()
    };
    let ids = companies(
        hs.batch_association_ids_complete("deals", "companies", &fresh)
            .await
            .map_err(unread)?,
    );
    let linked = hs
        .batch_association_ids_complete("companies", "deals", &ids)
        .await
        .map_err(unread)?;
    // 取引が 1 つの会社は、二重にならない
    let linked: BTreeMap<String, Vec<String>> =
        (linked.into_iter()).filter(|(_, d)| d.len() > 1).collect();
    let deals: BTreeSet<String> = linked.values().flatten().cloned().collect();
    let deals: Vec<String> = deals.into_iter().collect();
    let rows = hs
        .batch_read(
            "deals",
            &deals,
            &["pipeline", "dealstage", "hubspot_owner_id"],
        )
        .await
        .map_err(unread)?;
    let place: HashMap<String, &str> = (rows.iter())
        .filter_map(|r| {
            let v = |k: &str| r.properties.get(k).and_then(|v| v.as_deref()).unwrap_or("");
            // 配った先の担当が付いた、まだ架電していない取引だけ
            let pipeline = stages.get(v("dealstage"))?;
            let owner = v("hubspot_owner_id");
            (*pipeline == v("pipeline") && !owner.is_empty() && !holders.contains(owner))
                .then(|| (r.id.clone(), pipeline.as_str()))
        })
        .collect();
    let both = in_both(&linked, &place);
    let shown: Vec<String> = both.iter().take(NAMES).cloned().collect();
    let mut names = Vec::new();
    if !shown.is_empty() {
        for r in (hs.batch_read("companies", &shown, &["name"]).await).map_err(unread)? {
            names.extend(r.properties.get("name").cloned().flatten());
        }
    }
    Ok((duplicate_record(both.len(), &names, today), vec![]))
}

/// 配る前の預かりの人 (J03 と同じ見分け)。預かり役がいればその人だけで、件数は数えない (D287)。
/// 預かり役を 1 人も使えない間だけ、担当者ごとに、まだ架電していない未済の取引を Search の件数で数えて見分ける。
/// J04 の件数は担当が付いて 5 営業日たった分だけなので、配った次の日に見分けられるよう数え直す
async fn holders(
    hs: &HubSpotClient,
    (spec, roles): (&HoldingSpec, &BTreeMap<String, String>),
    stages: &BTreeMap<String, String>,
) -> Result<BTreeSet<String>, String> {
    let owners = owners(hs).await?;
    let (named, _) = super::detect::named_holders(roles, &owners);
    if !named.is_empty() {
        return Ok(named.into_iter().collect());
    }
    let mut active: Vec<&String> = (owners.iter())
        .filter(|(_, o)| o.active)
        .map(|(id, _)| id)
        .collect();
    active.sort();
    let mut out = BTreeSet::new();
    for id in active {
        let body = json!({
            "filterGroups": [{"filters": [
                {"propertyName": "dealstage", "operator": "IN", "values": stages.keys().collect::<Vec<_>>()},
                {"propertyName": "hubspot_owner_id", "operator": "EQ", "value": id},
                {"propertyName": "bpo_20", "operator": "NOT_HAS_PROPERTY"},
                {"propertyName": "risuto_kadennbi", "operator": "NOT_HAS_PROPERTY"},
            ]}],
            "properties": ["pipeline"],
            "limit": 1,
        });
        let v = hs.search("deals", body).await.map_err(unread)?;
        let n = v["total"].as_u64().ok_or("HubSpot の応答を読めません")?;
        if n >= u64::from(spec.threshold) {
            out.insert(id.clone());
        }
    }
    Ok(out)
}

/// まだ架電していないステージ (ステージの ID → パイプライン)。表示名に「未済」を含むもの (在庫の表と同じ)
fn waiting_stages(defs: &Value) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for p in list(defs, "results") {
        let Some(id) = p["id"].as_str().filter(|id| [FS, BPO].contains(id)) else {
            continue;
        };
        for s in list(p, "stages") {
            if let (Some(sid), Some(label)) = (s["id"].as_str(), s["label"].as_str()) {
                if label.contains("未済") {
                    out.insert(sid.to_string(), id.to_string());
                }
            }
        }
    }
    out
}

/// 両方のパイプラインに取引がある会社 (会社の ID の順)
fn in_both(linked: &BTreeMap<String, Vec<String>>, place: &HashMap<String, &str>) -> Vec<String> {
    (linked.iter())
        .filter(|(_, deals)| {
            let has = |p: &str| deals.iter().any(|d| place.get(d) == Some(&p));
            has(FS) && has(BPO)
        })
        .map(|(c, _)| c.clone())
        .collect()
}

fn duplicate_record(n: usize, names: &[String], today: NaiveDate) -> Vec<FlowRecord> {
    if n == 0 {
        return vec![];
    }
    let sample = match (names.is_empty(), n > names.len()) {
        (true, _) => String::new(),
        (false, more) => format!(
            "（{}{}）",
            names.join("・"),
            if more { " ほか" } else { "" }
        ),
    };
    let start = RecordSource::DuplicateCompanies.start_property();
    vec![record(
        "",
        format!("FS と BPO の両方に配られた会社 {n} 社{sample}"),
        ("", ""),
        &[(start, today.to_string())],
    )]
}

// ---------------------------------------------------------------------------
// HubSpot の読み方
// ---------------------------------------------------------------------------

fn unread(e: crate::hubspot::HubSpotError) -> String {
    tracing::warn!(
        error_kind = e.error_kind(),
        "flow: 朝の計算で HubSpot を読めませんでした"
    );
    "HubSpot を読めませんでした".into()
}

fn list<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    v[key].as_array().into_iter().flatten()
}

/// 条件に合う取引の全部。多すぎて読み切れないときは失敗にする (一部だけで数えない)
async fn search_all(
    hs: &HubSpotClient,
    filters: Value,
    props: &[&str],
) -> Result<Vec<Value>, String> {
    let mut out: Vec<Value> = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let mut body = json!({
            "filterGroups": [{"filters": filters}],
            "properties": props,
            "sorts": [{"propertyName": "hs_object_id", "direction": "ASCENDING"}],
            "limit": 200,
        });
        if let Some(a) = &after {
            body["after"] = json!(a);
        }
        let v = hs.search("deals", body).await.map_err(unread)?;
        let total = v["total"].as_u64().ok_or("HubSpot の応答を読めません")?;
        if total as usize > MAX_DEALS {
            return Err(format!(
                "対象の取引が {total} 件あり、多すぎて数えられません"
            ));
        }
        out.extend(list(&v, "results").cloned());
        after = v["paging"]["next"]["after"].as_str().map(String::from);
        if after.is_none() {
            return Ok(out);
        }
    }
}

#[cfg(test)]
#[path = "feeds_tests.rs"]
mod tests;
