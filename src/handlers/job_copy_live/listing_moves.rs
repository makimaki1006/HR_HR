//! 掲載の動き（直近7日）: 新しく公開された求人・公開が終わった求人・公開中に戻った求人・公開中が 0 件になった案件。
//!
//! 元は HubSpot の求人の状態 (`kyuujin_status`) の変更履歴。直近7日の変更の集計（recent_changes.rs）が同じ読み取りに
//! 項目を 1 つ足して持ち帰る（履歴の読み取りの回数は同じ。状態だけが変わった求人の関連の読み取りだけ増える）。求人名・媒体・担当はメモリ上の索引から付ける。HubSpot には書かない。
//!
//! 取り込み側は「一覧から消えた」ことからも終了と判定するため、終了が後で取り消されることがある。そこで
//! - 終了の記録から CONFIRM_HOURS 時間は「確認待ち」。その間も後も終了のままで、媒体の取得が続いていれば「確定」。
//! - 公開中に戻ったら終了の一覧から外し、「公開中に戻った」に終了と戻りの両方の日時を出す。
//! - その媒体の取得が止まっている間は、確定にも「変化なし」にもせず「分からない」と出す。
use super::*;
use crate::handlers::job_copy_live::recent_changes::{ChangedDeal, StatusLog};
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
}
#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = concat!(env!("CARGO_MANIFEST_DIR"), "/frontend/src/generated/ListingSource.ts")
)]
pub(super) struct ListingSource {
    #[ts(type = "'hrh' | 'airwork' | 'reclogi' | 'jobgear' | 'bruru'")]
    pub(super) media: String,
    /// ok: 取得できている / stopped: 取得が止まっている / no_end_check: 終わりを確かめる仕組みが無い /
    /// not_tracked: 取得はできているが、変化を比べる記録が無い
    #[ts(type = "'ok' | 'stopped' | 'no_end_check' | 'not_tracked'")]
    pub(super) state: String,
    /// 最後に見た日（YYYY-MM-DD）。
    pub(super) last_seen: Option<String>,
    /// 担当の範囲で公開中の求人の数。HubSpot に無い媒体は null。
    pub(super) live: Option<usize>,
    /// そのうち、UNSEEN_DAYS 日以上、媒体の一覧で見ていない求人の数。
    pub(super) unseen: usize,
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
    zero_deals: Vec<ListingZeroDeal>,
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
/// 媒体ごとの最後に見た日（担当で絞らない全求人の最大）。
fn last_seen(records: &[Listing]) -> BTreeMap<&'static str, NaiveDate> {
    let mut out = BTreeMap::new();
    for row in records {
        if let Some(day) = seen_day(row) {
            let last = out.entry(row.media).or_insert(day);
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
fn move_deal(deal: &ChangedDeal) -> ListingMoveDeal {
    ListingMoveDeal {
        id: deal.id.clone(),
        name: deal.name.clone(),
        company: deal.company.clone(),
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

/// `in_scope` = 選んだ担当の案件か。`active` = 契約中の案件か（分からなければ true）。
pub(super) fn compute(
    records: &[Listing],
    index_at: DateTime<Utc>,
    logs: &[StatusLog],
    logs_at: DateTime<Utc>,
    in_scope: impl Fn(&str) -> bool,
    active: impl Fn(&str) -> bool,
    now: DateTime<Utc>,
) -> ListingMoves {
    let today = owner_todo::today(now);
    let last = last_seen(records);
    let by_id: BTreeMap<&str, &Listing> = records.iter().map(|r| (r.id.as_str(), r)).collect();
    let mut moves = ListingMoves {
        published: vec![],
        ended: vec![],
        returned: vec![],
        zero_deals: vec![],
        sources: vec![],
        confirm_hours: CONFIRM_HOURS,
        unseen_days: UNSEEN_DAYS,
    };
    /// 直近7日に公開中でなくなった求人を案件ごとにまとめる。
    struct Left<'a> {
        deal: &'a ChangedDeal,
        at: DateTime<Utc>,
        state: ListingEndState,
        ended: usize,
    }
    let mut left: BTreeMap<&str, Left> = BTreeMap::new();
    // 索引より集計の方が新しければ、動いた求人は集計の状態を使う。
    let mut overlay: BTreeMap<&str, bool> = BTreeMap::new();
    let mut extra_live: BTreeSet<&str> = BTreeSet::new();
    for log in logs {
        let row = by_id.get(log.id.as_str());
        let (Some(step), Some(previous)) = (
            log.steps.last(),
            log.steps
                .len()
                .checked_sub(2)
                .map_or(Some(log.before.as_ref()), |i| Some(log.steps.get(i))),
        ) else {
            continue;
        };
        let live = step.value == "公開中";
        if logs_at >= index_at {
            overlay.insert(&log.id, live);
        }
        if live && row.is_none() {
            extra_live.extend(log.deals.iter().map(|d| d.id.as_str()));
        }
        let deals: Vec<&ChangedDeal> = log.deals.iter().filter(|d| in_scope(&d.id)).collect();
        if deals.is_empty() {
            continue;
        }
        let state = end_state(step.at, row.and_then(|r| last.get(r.media)), now);
        let mut entry = ListingMove {
            id: log.id.clone(),
            title: row.and_then(|r| r.title.clone()),
            media: row.map(|r| r.media.to_owned()),
            deals: deals.iter().map(|d| move_deal(d)).collect(),
            at: step.at.to_rfc3339(),
            end_state: None,
            first_seen: previous.is_none(),
            steps: log
                .before
                .iter()
                .chain(&log.steps)
                .map(|s| ListingMoveStep {
                    at: s.at.to_rfc3339(),
                    label: label(&s.value).to_owned(),
                })
                .collect(),
        };
        if live {
            let back = previous.is_some_and(|p| {
                p.value == "公開終了" && (step.at - p.at).num_days() < RETURN_DAYS
            });
            if back {
                moves.returned.push(entry);
            } else {
                moves.published.push(entry);
            }
        } else if previous.is_some_and(|p| p.value == "公開中") {
            for deal in deals {
                left.entry(&deal.id)
                    .and_modify(|l| {
                        l.at = l.at.max(step.at);
                        l.state = weaker(l.state, state);
                        l.ended += 1;
                    })
                    .or_insert(Left {
                        deal,
                        at: step.at,
                        state,
                        ended: 1,
                    });
            }
            if step.value == "公開終了" {
                entry.end_state = Some(state);
                moves.ended.push(entry);
            }
        }
    }
    let live_of = |row: &Listing| {
        overlay
            .get(row.id.as_str())
            .copied()
            .unwrap_or(row.publication_status.as_deref() == Some(LIVE))
    };
    let live_deals: BTreeSet<&str> = records
        .iter()
        .filter(|row| live_of(row))
        .flat_map(|row| row.deal_ids.iter().map(String::as_str))
        .chain(extra_live)
        .collect();
    moves.zero_deals = left
        .into_iter()
        .filter(|(id, _)| !live_deals.contains(id) && active(id))
        .map(|(_, l)| ListingZeroDeal {
            deal: move_deal(l.deal),
            at: l.at.to_rfc3339(),
            end_state: l.state,
            ended: l.ended,
        })
        .collect();
    moves.zero_deals.sort_by(|a, b| b.at.cmp(&a.at));
    for rows in [&mut moves.published, &mut moves.ended, &mut moves.returned] {
        rows.sort_by(|a, b| b.at.cmp(&a.at).then(a.id.cmp(&b.id)));
    }
    for media in ["hrh", "airwork", "reclogi"] {
        let mine: Vec<&Listing> = records
            .iter()
            .filter(|r| r.media == media && live_of(r) && r.deal_ids.iter().any(|d| in_scope(d)))
            .collect();
        let day = last.get(media);
        if media == "reclogi" && mine.is_empty() {
            continue;
        }
        let reclogi = media == "reclogi";
        moves.sources.push(ListingSource {
            media: media.to_owned(),
            state: if reclogi {
                "no_end_check"
            } else if stopped(day, today) {
                "stopped"
            } else {
                "ok"
            }
            .to_owned(),
            last_seen: day.filter(|_| !reclogi).map(NaiveDate::to_string),
            unseen: if reclogi {
                0
            } else {
                mine.iter()
                    .filter(|r| {
                        seen_day(r).is_none_or(|day| (today - day).num_days() >= UNSEEN_DAYS)
                    })
                    .count()
            },
            live: Some(mine.len()),
        });
    }
    moves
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
    let mut moves = compute(
        &index.records,
        index_at.with_timezone(&Utc),
        &logs,
        logs_at,
        |deal| {
            selection.is_none_or(|(snapshot, query, _)| {
                snapshot.matches(deal, query.field(), owner.as_deref())
            })
        },
        |deal| {
            companies
                .as_ref()
                .and_then(|map| map.deal_info.get(deal))
                .is_none_or(|info| info.active)
        },
        Utc::now(),
    );
    moves.sources.extend(sheet_sources().await);
    data["moves"] = json!(moves);
}

/// HubSpot に求人が無い媒体（アイデム・ブルル）。毎朝の取得の結果を巡回のシートの先頭の行だけで見る（読むだけ）。
const SHEET_TTL: Duration = Duration::from_secs(30 * 60);
const SHEET_FAILURE_TTL: Duration = Duration::from_secs(5 * 60);
const SHEET_TIMEOUT: Duration = Duration::from_secs(6);
type SheetCache = tokio::sync::Mutex<Option<(std::time::Instant, bool, Vec<ListingSource>)>>;

async fn sheet_sources() -> Vec<ListingSource> {
    static CACHE: std::sync::OnceLock<SheetCache> = std::sync::OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().await;
    if let Some((at, ok, rows)) = cache.as_ref() {
        if at.elapsed() < if *ok { SHEET_TTL } else { SHEET_FAILURE_TTL } {
            return rows.clone();
        }
    }
    let heads = tokio::time::timeout(SHEET_TIMEOUT, read_heads())
        .await
        .ok()
        .and_then(|r| {
            r.map_err(|e| tracing::warn!("掲載の動き: 巡回のシートを読めなかった（{e}）"))
                .ok()
        });
    let today = owner_todo::today(Utc::now());
    let head = |i: usize| heads.as_ref().and_then(|h| h[i].as_deref());
    let rows = vec![
        sheet_source("jobgear", head(0), head(2), today),
        sheet_source("bruru", head(1), None, today),
    ];
    *cache = Some((std::time::Instant::now(), heads.is_some(), rows.clone()));
    rows
}
type Head = Option<Vec<String>>;
/// 「アイデム 取得」「ブルル 取得」の先頭の求人の行と、専用PC の「アイデム 元データ」の取得日時の行。無いタブは None。
async fn read_heads() -> Result<[Head; 3], String> {
    use super::super::jobgear_patrol::SOURCE_TAB;
    use super::super::listing_fix_list::{self as fix, BRURU_TAB, JOBGEAR_TAB};
    let sheet = std::env::var("LISTING_PATROL_SHEET_ID")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .ok_or("LISTING_PATROL_SHEET_ID が未設定")?;
    let sa = crate::handlers::portal_test::google::GoogleSa::from_env_var("GOOGLE_SA_KEY_B64")
        .ok_or("GOOGLE_SA_KEY_B64 を読めない")?;
    let metas = fix::sheets_meta(&sa, sheet.trim()).await?;
    let mut out: [Head; 3] = [None, None, None];
    for (slot, (tab, cells)) in out.iter_mut().zip([
        (JOBGEAR_TAB, "A2:D2"),
        (BRURU_TAB, "A2:D2"),
        (SOURCE_TAB, "A1:B1"),
    ]) {
        if metas
            .iter()
            .any(|m| m["properties"]["title"].as_str() == Some(tab))
        {
            *slot = fix::read_range(&sa, sheet.trim(), tab, cells)
                .await?
                .into_iter()
                .next();
        }
    }
    Ok(out)
}
/// `row` = 取得のタブの先頭の行（取得日時・会社名・求人ID・状態）。求人ID が空の行は、取れなかった理由の行。
/// `source` = 専用PC が写した CSV の取得日時の行（「取得日時」, 日時）。
fn sheet_source(
    media: &str,
    row: Option<&[String]>,
    source: Option<&[String]>,
    today: NaiveDate,
) -> ListingSource {
    let day = |text: Option<&String>| {
        text.and_then(|t| t.get(..10))
            .and_then(|t| t.parse::<NaiveDate>().ok())
    };
    let filled = |i: usize| {
        row.and_then(|r| r.get(i))
            .is_some_and(|v| !v.trim().is_empty())
    };
    let source = source.and_then(|r| day(r.get(1)));
    // アイデムの理由の行は会社名も求人ID も空。ブルルのログインできない会社の行は会社名があり、ほかの会社は取れている。
    let failed = !filled(1) && !filled(2);
    let last = if failed {
        source
    } else {
        day(row.and_then(|r| r.first())).max(source)
    };
    ListingSource {
        media: media.to_owned(),
        state: if failed || stopped(last.as_ref(), today) {
            "stopped"
        } else {
            "not_tracked"
        }
        .to_owned(),
        last_seen: last.map(|d| d.to_string()),
        live: None,
        unseen: 0,
    }
}

#[cfg(test)]
#[path = "listing_moves_tests.rs"]
mod tests;
