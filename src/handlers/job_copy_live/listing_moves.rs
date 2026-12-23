//! 掲載の動き（直近7日）: 新しく公開された求人・公開が終わった求人・公開中に戻った求人・公開中が 0 件になった案件。
//!
//! 元は HubSpot の求人の状態 (`kyuujin_status`) の変更履歴。直近7日の変更の集計（recent_changes.rs）が同じ読み取りに
//! 項目を 1 つ足して持ち帰る。求人名・媒体・案件・会社・担当はメモリ上の一覧（索引）から付けるので、HubSpot の呼び出しは増えない。
//! HubSpot には書かない。
//!
//! 取り込み側は「一覧から消えた」ことからも終了と判定するため、終了が後で取り消されることがある。そこで
//! - 終了の記録から CONFIRM_HOURS 時間は「確認待ち」。その間も後も終了のままで、取得が続いていれば「確定」。
//! - 公開中に戻ったら終了の一覧から外し、「公開中に戻った」に終了と戻りの両方の日時を出す。
//! - 取得が止まっている間は、確定にも「変化なし」にもせず「分からない」と出す。
//!   取得は HRハッカーは全体で 1 つ、AirWork はアカウントごとなので、止まったかもその単位（`Group`）で見る。
use super::*;
use crate::handlers::job_copy_live::recent_changes::{
    StatusLog, StatusStep, ENDED, LIVE as LIVE_RAW,
};
use chrono::{DateTime, NaiveDate, Utc};

/// 終了と出てから確定にするまでの時間。AirWork の求人の取得は毎晩 1 回なので、2 回分にあたる。
pub(super) const CONFIRM_HOURS: i64 = 48;
/// 終了から公開中までがこの日数以内なら「公開中に戻った」、それより空いていれば「再び公開」として新しく公開に入れる。
const RETURN_DAYS: i64 = 14;
/// 媒体の一覧でどの求人も見ていない日数がこれを超えたら、その媒体の取得は止まっているとみなす。
/// 取り込み側は差の無い回に「最後に見た日」を進めないことがあるため、1〜2 日では止まったと言わない。
const SOURCE_STOP_DAYS: i64 = 3;
/// 公開中の求人を一覧で見ていない日数がこれ以上なら「確かめられていない」と数える。
const UNSEEN_DAYS: i64 = 7;
/// 公開中の求人が残っていないアカウントの取得が止まってからこの日数を過ぎたら、もう使っていないとみなして知らせない。
const UNUSED_DAYS: i64 = 30;
const LIVE: &str = "掲載中";

/// 終わったことをどこまで確かめたか。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = concat!(env!("CARGO_MANIFEST_DIR"), "/frontend/src/generated/ListingEndState.ts")
)]
#[serde(rename_all = "snake_case")]
pub(super) enum ListingEndState {
    /// 終了と出てからまだ日が浅い。戻ることがある。
    Pending,
    /// 日を空けても終了のまま。
    Confirmed,
    /// 媒体の取得が止まっていて、終了のままかを確かめられない。
    Unknown,
}
#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = concat!(env!("CARGO_MANIFEST_DIR"), "/frontend/src/generated/ListingMoveStep.ts")
)]
pub(super) struct ListingMoveStep {
    at: String,
    label: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = concat!(env!("CARGO_MANIFEST_DIR"), "/frontend/src/generated/ListingMoveDeal.ts")
)]
pub(super) struct ListingMoveDeal {
    id: String,
    name: Option<String>,
    company: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = concat!(env!("CARGO_MANIFEST_DIR"), "/frontend/src/generated/ListingMove.ts")
)]
pub(super) struct ListingMove {
    id: String,
    title: Option<String>,
    #[ts(type = "'hrh' | 'airwork' | 'reclogi' | null")]
    media: Option<String>,
    deals: Vec<ListingMoveDeal>,
    /// この動きが記録された日時（UTC）。媒体で実際に変わったのは、この時刻か、それより前。
    at: String,
    /// 公開が終わった求人だけ。
    end_state: Option<ListingEndState>,
    /// 初めて取り込んだときにもう公開中だった求人（前の状態が分からない）。
    first_seen: bool,
    /// 直近7日の前の状態と、直近7日の動き（古い順）。
    steps: Vec<ListingMoveStep>,
}
#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = concat!(env!("CARGO_MANIFEST_DIR"), "/frontend/src/generated/ListingZeroDeal.ts")
)]
pub(super) struct ListingZeroDeal {
    deal: ListingMoveDeal,
    /// 最後の公開中の求人が終わったと記録された日時（UTC）。
    at: String,
    end_state: ListingEndState,
    /// 直近7日に公開中でなくなった求人の数。
    ended: usize,
    /// 同じ会社名で掲載中の求人が、案件に結び付いていない媒体にあれば、その媒体。空は「無い」ではなく「分からない」。
    #[ts(type = "('jobgear' | 'bruru')[]")]
    elsewhere: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = concat!(env!("CARGO_MANIFEST_DIR"), "/frontend/src/generated/ListingSource.ts")
)]
pub(super) struct ListingSource {
    #[ts(type = "'hrh' | 'airwork' | 'reclogi' | 'jobgear' | 'bruru'")]
    pub(super) media: String,
    /// ok: 取得できている / partial: 一部のアカウントの取得が止まっている / stopped: 取得が止まっている /
    /// no_end_check: 終わりを確かめる仕組みが無い / not_tracked: 取得はできているが、変化を比べる記録が無い /
    /// unread: 取得の結果のシートを読めなかった / checking: シートを読んでいる途中
    #[ts(
        type = "'ok' | 'partial' | 'stopped' | 'no_end_check' | 'not_tracked' | 'unread' | 'checking'"
    )]
    pub(super) state: String,
    /// 最後に見た日（YYYY-MM-DD）。
    pub(super) last_seen: Option<String>,
    /// 担当の範囲で公開中の求人の数。HubSpot に無い媒体は null。
    pub(super) live: Option<usize>,
    /// そのうち、UNSEEN_DAYS 日以上、媒体の一覧で見ていない求人の数。
    pub(super) unseen: usize,
    /// AirWork だけ: 担当の範囲のアカウントの数。
    accounts: Option<usize>,
    /// 取得が止まっている（取れなかった）アカウントの数。ブルルは会社の数。
    stopped: usize,
    /// そのうち、最後に見た日が最も古いものの日付。
    stopped_last_seen: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = concat!(env!("CARGO_MANIFEST_DIR"), "/frontend/src/generated/ListingMoves.ts")
)]
pub(super) struct ListingMoves {
    published: Vec<ListingMove>,
    ended: Vec<ListingMove>,
    returned: Vec<ListingMove>,
    /// null は、契約中の案件かがまだ分からない（事業所の情報を読んでいる途中）。
    zero_deals: Option<Vec<ListingZeroDeal>>,
    /// 取得が止まっている所があり、0 件でも「動きなし」とは言えない。
    zero_unknown: bool,
    pub(super) sources: Vec<ListingSource>,
    #[ts(type = "number")]
    confirm_hours: i64,
    #[ts(type = "number")]
    unseen_days: i64,
}

fn label(value: &str) -> &'static str {
    match value {
        "公開中" => LIVE,
        "公開終了" => "掲載終了",
        "公開前" => "掲載前",
        _ => "不明",
    }
}
fn seen_day(row: &Listing) -> Option<NaiveDate> {
    crate::handlers::job_copy_live::listing_status::day(row.last_csv_detected_at.as_deref())?
        .parse()
        .ok()
}
/// 取得のまとまり。AirWork はアカウントごとにログインして取るので、止まるのもアカウント単位。
type Group<'a> = (&'static str, Option<&'a str>);
fn group(row: &Listing) -> Group<'_> {
    let account = row.account_id.as_deref();
    (row.media, account.filter(|_| row.media == "airwork"))
}
/// まとまりごとの最後に見た日（担当で絞らない全求人の最大）。
fn last_seen(records: &[Listing]) -> BTreeMap<Group<'_>, NaiveDate> {
    let mut out = BTreeMap::new();
    for row in records {
        if let Some(day) = seen_day(row) {
            let last = out.entry(group(row)).or_insert(day);
            *last = (*last).max(day);
        }
    }
    out
}
fn stopped(last: Option<&NaiveDate>, today: NaiveDate) -> bool {
    last.is_none_or(|day| (today - *day).num_days() > SOURCE_STOP_DAYS)
}
fn end_state(
    ended_at: DateTime<Utc>,
    last: Option<&NaiveDate>,
    now: DateTime<Utc>,
) -> ListingEndState {
    if (now - ended_at).num_hours() < CONFIRM_HOURS {
        return ListingEndState::Pending;
    }
    // 終了と出た日より後の日にも、その媒体の求人を一覧で見ている = 取得は続いていて、終了のまま。
    let ended_on = owner_todo::today(ended_at);
    match last {
        Some(day) if *day > ended_on => ListingEndState::Confirmed,
        // 取り込みが動いていても、差の無い回は「最後に見た日」が進まない。止まったと言える日数までは待つ。
        Some(day) if !stopped(Some(day), owner_todo::today(now)) => ListingEndState::Pending,
        _ => ListingEndState::Unknown,
    }
}
/// 弱い方（分からない > 確認待ち > 確定）を残す。
fn weaker(a: ListingEndState, b: ListingEndState) -> ListingEndState {
    let rank = |s| match s {
        ListingEndState::Unknown => 2,
        ListingEndState::Pending => 1,
        ListingEndState::Confirmed => 0,
    };
    if rank(b) > rank(a) {
        b
    } else {
        a
    }
}

/// 直近7日の動きの種類。日時は、その動きが記録された時刻。
#[derive(Debug, PartialEq)]
enum Kind {
    Published,
    Returned,
    Ended(DateTime<Utc>),
    /// 公開中でなくなったが、終了とは記録されていない（公開前に戻した）。
    Left(DateTime<Utc>),
    Other,
}
/// `seq` = 直近7日の前の状態と直近7日の変化（古い順）。「公開前」をはさんでも、公開中・公開終了の前後で判断する。
fn kind(seq: &[&StatusStep]) -> Kind {
    let Some(last) = seq.last() else {
        return Kind::Other;
    };
    let past = &seq[..seq.len() - 1];
    let was_live = past.iter().rposition(|s| s.value == LIVE_RAW);
    let since = &past[was_live.map_or(0, |i| i + 1)..];
    if last.value == LIVE_RAW {
        // 公開中でなくなった時刻。公開中だった記録が無ければ、終了と記録された時刻。
        let left = match was_live {
            Some(_) => since.first(),
            None => since.iter().find(|s| s.value == ENDED),
        };
        return match left {
            Some(left) if (last.at - left.at).num_days() < RETURN_DAYS => Kind::Returned,
            _ => Kind::Published,
        };
    }
    let Some(i) = was_live else {
        return Kind::Other;
    };
    match seq[i + 1..].iter().find(|s| s.value == ENDED) {
        Some(ended) => Kind::Ended(ended.at),
        None => Kind::Left(seq[i + 1].at),
    }
}
/// 会社名の突き合わせ用。表記の揺れ（株式会社・空白・全角半角）だけをそろえる。
fn company_key(name: &str) -> String {
    let mut key: String = name.nfkc().collect();
    for word in ["株式会社", "有限会社", "合同会社", "(株)", "(有)", "(同)"] {
        key = key.replace(word, "");
    }
    normalize(&key)
}

pub(super) struct Input<'a> {
    records: &'a [Listing],
    deals: &'a [Deal],
    index_at: DateTime<Utc>,
    logs: &'a [StatusLog],
    logs_at: DateTime<Utc>,
    /// 事業所の対応表。まだ無ければ None。
    companies: Option<&'a home::CompanyMap>,
    sheets: &'a Sheets,
    now: DateTime<Utc>,
}

/// `in_scope` = 選んだ担当の案件か。
pub(super) fn compute(input: &Input, in_scope: impl Fn(&str) -> bool) -> ListingMoves {
    let Input {
        records,
        logs,
        companies,
        now,
        ..
    } = *input;
    let today = owner_todo::today(now);
    let last = last_seen(records);
    let by_id: BTreeMap<&str, &Listing> = records.iter().map(|r| (r.id.as_str(), r)).collect();
    // 担当の範囲の、納品管理の案件。
    let deals: BTreeMap<&str, ListingMoveDeal> = input
        .deals
        .iter()
        .filter(|d| is_delivery(d.pipeline.as_deref()) && in_scope(&d.id))
        .map(|d| {
            let company = companies.and_then(|m| {
                let id = m.deal_company.get(&d.id)?;
                m.names.get(id).cloned().flatten()
            });
            let deal = ListingMoveDeal {
                id: d.id.clone(),
                name: d.name.clone(),
                company,
            };
            (d.id.as_str(), deal)
        })
        .collect();
    let active = |deal: &str| {
        companies
            .and_then(|m| m.deal_info.get(deal))
            .is_none_or(|info| info.active)
    };
    // 索引より集計の方が新しければ、動いた求人は集計の状態を使う。
    let overlay: BTreeMap<&str, bool> = logs
        .iter()
        .filter(|_| input.logs_at >= input.index_at)
        .filter_map(|log| Some((log.id.as_str(), log.steps.last()?.value == LIVE_RAW)))
        .collect();
    let live_of = |row: &Listing| {
        overlay
            .get(row.id.as_str())
            .copied()
            .unwrap_or(row.publication_status.as_deref() == Some(LIVE))
    };

    let (mut published, mut ended, mut returned) = (vec![], vec![], vec![]);
    /// 直近7日に公開中でなくなった求人を案件ごとにまとめる。
    struct Left {
        at: DateTime<Utc>,
        state: ListingEndState,
        ended: usize,
    }
    let mut left: BTreeMap<&str, Left> = BTreeMap::new();
    for log in logs {
        let Some((row, step)) = by_id.get(log.id.as_str()).zip(log.steps.last()) else {
            continue;
        };
        // 集計のあとに作り直した索引と食い違う動きは、もう古い。
        if live_of(row) != (step.value == LIVE_RAW) {
            continue;
        }
        let mine: Vec<&ListingMoveDeal> = row
            .deal_ids
            .iter()
            .filter_map(|id| deals.get(id.as_str()))
            .collect();
        if mine.is_empty() {
            continue;
        }
        let seq: Vec<&StatusStep> = log.before.iter().chain(&log.steps).collect();
        let kind = kind(&seq);
        let mut entry = ListingMove {
            id: log.id.clone(),
            title: row.title.clone(),
            media: Some(row.media.to_owned()),
            deals: mine.iter().map(|d| (*d).clone()).collect(),
            at: step.at.to_rfc3339(),
            end_state: None,
            first_seen: seq.len() == 1,
            steps: seq
                .iter()
                .map(|s| ListingMoveStep {
                    at: s.at.to_rfc3339(),
                    label: label(&s.value).to_owned(),
                })
                .collect(),
        };
        match kind {
            Kind::Published => published.push(entry),
            Kind::Returned => returned.push(entry),
            Kind::Ended(at) | Kind::Left(at) => {
                let state = end_state(at, last.get(&group(row)), now);
                for deal in &row.deal_ids {
                    if !deals.contains_key(deal.as_str()) {
                        continue;
                    }
                    left.entry(deal)
                        .and_modify(|l| {
                            l.at = l.at.max(at);
                            l.state = weaker(l.state, state);
                            l.ended += 1;
                        })
                        .or_insert(Left {
                            at,
                            state,
                            ended: 1,
                        });
                }
                if kind == Kind::Ended(at) {
                    entry.at = at.to_rfc3339();
                    entry.end_state = Some(state);
                    ended.push(entry);
                }
            }
            Kind::Other => {}
        }
    }
    // 終わった求人の代わりに載せた新しい求人は、索引を作り直すまで見えない。索引がまだ公開中と言う間は、
    // 集計で終わっていても 0 件とは言わない（作り直した索引には、終了も新しい求人も入る）。
    let live_deals: BTreeSet<&str> = records
        .iter()
        .filter(|row| live_of(row) || row.publication_status.as_deref() == Some(LIVE))
        .flat_map(|row| row.deal_ids.iter().map(String::as_str))
        .collect();
    let zero_deals = companies.map(|_| {
        let mut rows: Vec<ListingZeroDeal> = left
            .into_iter()
            .filter(|(id, _)| !live_deals.contains(id) && active(id))
            .filter_map(|(id, l)| {
                let deal = deals.get(id)?.clone();
                let key = deal.company.as_deref().map(company_key);
                Some(ListingZeroDeal {
                    elsewhere: input
                        .sheets
                        .iter()
                        .filter(|s| key.as_ref().is_some_and(|k| s.live_companies.contains(k)))
                        .map(|s| s.source.media.clone())
                        .collect(),
                    deal,
                    at: l.at.to_rfc3339(),
                    end_state: l.state,
                    ended: l.ended,
                })
            })
            .collect();
        rows.sort_by(|a, b| b.at.cmp(&a.at));
        rows
    });
    for rows in [&mut published, &mut ended, &mut returned] {
        rows.sort_by(|a, b| b.at.cmp(&a.at).then(a.id.cmp(&b.id)));
    }

    let mut sources = vec![];
    let mut zero_unknown = false;
    for media in ["hrh", "airwork", "reclogi"] {
        let mine: Vec<(&Listing, bool)> = records
            .iter()
            .filter(|r| r.media == media)
            .filter(|r| r.deal_ids.iter().any(|d| deals.contains_key(d.as_str())))
            .map(|r| (r, live_of(r)))
            .collect();
        let live = mine.iter().filter(|(_, live)| *live).count();
        if media == "reclogi" {
            if live > 0 {
                sources.push(ListingSource {
                    live: Some(live),
                    ..ListingSource::new(media, "no_end_check")
                });
            }
            continue;
        }
        // この担当に関わる取得のまとまり。公開中の求人が無くても、契約中の案件があり最近まで取れていたものは含める。
        let groups: BTreeSet<Group> = mine
            .iter()
            .filter(|(r, live)| {
                *live
                    || (r
                        .deal_ids
                        .iter()
                        .any(|d| deals.contains_key(d.as_str()) && active(d))
                        && last
                            .get(&group(r))
                            .is_some_and(|day| (today - *day).num_days() <= UNUSED_DAYS))
            })
            .map(|(r, _)| group(r))
            .collect();
        let halted: Vec<Option<&NaiveDate>> = groups
            .iter()
            .map(|g| last.get(g))
            .filter(|day| stopped(*day, today))
            .collect();
        let whole = last
            .iter()
            .filter(|((m, _), _)| *m == media)
            .map(|(_, day)| day)
            .max();
        let seen = groups.iter().filter_map(|g| last.get(g)).max().or(whole);
        let all = stopped(whole, today) || (!groups.is_empty() && halted.len() == groups.len());
        zero_unknown |= all || !halted.is_empty();
        sources.push(ListingSource {
            last_seen: seen.map(NaiveDate::to_string),
            live: Some(live),
            unseen: mine
                .iter()
                .filter(|(r, live)| {
                    *live && seen_day(r).is_none_or(|day| (today - day).num_days() >= UNSEEN_DAYS)
                })
                .count(),
            accounts: (media == "airwork").then_some(groups.len()),
            stopped: halted.len(),
            stopped_last_seen: halted.iter().flatten().min().map(|d| d.to_string()),
            ..ListingSource::new(
                media,
                if all {
                    "stopped"
                } else if halted.is_empty() {
                    "ok"
                } else {
                    "partial"
                },
            )
        });
    }
    sources.extend(input.sheets.iter().map(|s| s.source.clone()));
    ListingMoves {
        published,
        ended,
        returned,
        zero_deals,
        zero_unknown,
        sources,
        confirm_hours: CONFIRM_HOURS,
        unseen_days: UNSEEN_DAYS,
    }
}

/// 応答に `moves` を足す。索引か状態の履歴がまだ無ければ `null`（画面は集計中と出す）。
pub(in crate::handlers::job_copy_live) async fn attach(
    service: &JobReadService,
    data: &mut Value,
    logs: Option<(Vec<StatusLog>, DateTime<Utc>)>,
    selection: Option<(&owner_todo::Snapshot, &owner_todo::OwnerQuery, &str)>,
) {
    data["moves"] = Value::Null;
    let index = service.listing_index.state.read().await.snapshot.clone();
    let (Some(index), Some((logs, logs_at))) = (index, logs) else {
        return;
    };
    let Ok(index_at) = DateTime::parse_from_rfc3339(&index.built_at) else {
        return;
    };
    let companies = home::cached_companies(service).await;
    let owner = selection.and_then(|(snapshot, query, email)| snapshot.selection(query, email).0);
    let moves = compute(
        &Input {
            records: &index.records,
            deals: &index.deals,
            index_at: index_at.with_timezone(&Utc),
            logs: &logs,
            logs_at,
            companies: companies.as_deref(),
            sheets: &sheets(),
            now: Utc::now(),
        },
        |deal| {
            selection.is_none_or(|(snapshot, query, _)| {
                snapshot.matches(deal, query.field(), owner.as_deref())
            })
        },
    );
    data["moves"] = json!(moves);
}

/// HubSpot に求人が無い媒体（アイデム・ブルル）の、毎朝の取得の結果。巡回のシートを読むだけ。
#[derive(Clone)]
struct SheetMedia {
    source: ListingSource,
    /// 掲載中の求人がある会社（`company_key`）。画面には出さない。
    live_companies: BTreeSet<String>,
}
type Sheets = Vec<SheetMedia>;
impl ListingSource {
    fn new(media: &str, state: &str) -> Self {
        Self {
            media: media.to_owned(),
            state: state.to_owned(),
            last_seen: None,
            live: None,
            unseen: 0,
            accounts: None,
            stopped: 0,
            stopped_last_seen: None,
        }
    }
}
const SHEET_TTL: Duration = Duration::from_secs(30 * 60);
const SHEET_FAILURE_TTL: Duration = Duration::from_secs(5 * 60);
const SHEET_TIMEOUT: Duration = Duration::from_secs(20);
#[derive(Default)]
struct SheetCache {
    /// 読み終えた時刻・読めたか・中身。
    done: Option<(std::time::Instant, bool, Arc<Sheets>)>,
    started: Option<std::time::Instant>,
}

/// 手元の結果をすぐ返し、期限が切れていれば裏で読み直す（表示を待たせない）。
fn sheets() -> Arc<Sheets> {
    static CACHE: std::sync::Mutex<SheetCache> = std::sync::Mutex::new(SheetCache {
        done: None,
        started: None,
    });
    let lock = || CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let mut cache = lock();
    let fresh = cache
        .done
        .as_ref()
        .is_some_and(|(at, ok, _)| at.elapsed() < if *ok { SHEET_TTL } else { SHEET_FAILURE_TTL });
    // 途中で落ちても、打ち切りの倍の時間でまた始められる。
    let running = cache
        .started
        .is_some_and(|at| at.elapsed() < SHEET_TIMEOUT * 2);
    if !fresh && !running {
        cache.started = Some(std::time::Instant::now());
        tokio::spawn(async move {
            let read = tokio::time::timeout(SHEET_TIMEOUT, read_sheets())
                .await
                .unwrap_or_else(|_| Err("時間切れ".into()));
            if let Err(e) = &read {
                tracing::warn!("掲載の動き: 巡回のシートを読めなかった（{e}）");
            }
            let ok = read.is_ok();
            let rows = read.unwrap_or_else(|_| placeholder("unread"));
            let mut cache = lock();
            cache.done = Some((std::time::Instant::now(), ok, Arc::new(rows)));
            cache.started = None;
        });
    }
    cache
        .done
        .as_ref()
        .map_or_else(|| Arc::new(placeholder("checking")), |d| d.2.clone())
}
fn placeholder(state: &str) -> Sheets {
    ["jobgear", "bruru"]
        .map(|media| SheetMedia {
            source: ListingSource::new(media, state),
            live_companies: BTreeSet::new(),
        })
        .into()
}
/// 「アイデム 取得」「ブルル 取得」の先頭 4 列と、専用PC の「アイデム 元データ」の取得日時の行。無いタブは空。
async fn read_sheets() -> Result<Sheets, String> {
    use super::super::jobgear_patrol::SOURCE_TAB;
    use super::super::listing_fix_list::{self as fix, BRURU_TAB, JOBGEAR_TAB};
    let sheet = std::env::var("LISTING_PATROL_SHEET_ID")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .ok_or("LISTING_PATROL_SHEET_ID が未設定")?;
    let sa = crate::handlers::portal_test::google::GoogleSa::from_env_var("GOOGLE_SA_KEY_B64")
        .ok_or("GOOGLE_SA_KEY_B64 を読めない")?;
    let metas = fix::sheets_meta(&sa, sheet.trim()).await?;
    let mut tabs = [vec![], vec![], vec![]];
    for (rows, (tab, cells)) in tabs.iter_mut().zip([
        (JOBGEAR_TAB, "A2:D"),
        (BRURU_TAB, "A2:D"),
        (SOURCE_TAB, "A1:B1"),
    ]) {
        if metas
            .iter()
            .any(|m| m["properties"]["title"].as_str() == Some(tab))
        {
            *rows = fix::read_range(&sa, sheet.trim(), tab, cells).await?;
        }
    }
    let today = owner_todo::today(Utc::now());
    let [jobgear, bruru, source] = tabs;
    Ok(vec![
        sheet_media("jobgear", &jobgear, source.first(), today),
        sheet_media("bruru", &bruru, None, today),
    ])
}
/// `rows` = 取得のタブの行（取得日時・会社名・求人ID・状態）。求人ID が空の行は、取れなかった理由の行。
/// 「見た日」にするのは、求人を 1 件でも取れた日だけ。
/// `source` = 専用PC が写した CSV の取得日時の行（「取得日時」, 日時）。
fn sheet_media(
    media: &str,
    rows: &[Vec<String>],
    source: Option<&Vec<String>>,
    today: NaiveDate,
) -> SheetMedia {
    let cell = |row: &Vec<String>, i: usize| {
        row.get(i)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    let day = |text: Option<String>| text?.get(..10)?.parse::<NaiveDate>().ok();
    let fetched = |row: &&Vec<String>| cell(row, 2).is_some();
    let last = rows
        .iter()
        .filter(fetched)
        .filter_map(|r| day(cell(r, 0)))
        .max()
        .max(source.and_then(|r| day(cell(r, 1))));
    let any = rows.iter().any(|r| fetched(&r));
    let failed: BTreeSet<String> = rows
        .iter()
        .filter(|r| !fetched(r))
        .filter_map(|r| cell(r, 1))
        .collect();
    let state = if !any || stopped(last.as_ref(), today) {
        "stopped"
    } else {
        "not_tracked"
    };
    let live_companies = rows
        .iter()
        // 止まっている間の古い行からは「掲載中」と言わない。
        .filter(|r| state != "stopped" && fetched(r))
        .filter(|r| cell(r, 3).is_some_and(|v| v == LIVE || v == LIVE_RAW))
        .filter_map(|r| cell(r, 1))
        .map(|name| company_key(&name))
        .filter(|key| !key.is_empty())
        .collect();
    SheetMedia {
        source: ListingSource {
            last_seen: last.map(|d| d.to_string()),
            stopped: failed.len(),
            ..ListingSource::new(media, state)
        },
        live_companies,
    }
}

#[cfg(test)]
#[path = "listing_moves_tests.rs"]
mod tests;
