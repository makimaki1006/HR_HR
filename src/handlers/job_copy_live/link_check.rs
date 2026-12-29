//! 昨夜の紐付け。毎晩の処理（電話・メール・MTG を案件に付ける）が動いたかと、残った漏れを
//! 「未連携のMTG」の上に出すための読み取り。元は専用のシートの隠しタブ「紐付けの点検」で、ここからは書かない。
//!
//! タブの名前が `CS_` で始まらないので、共通のクライアントに渡すと共通のシートを探してしまう。
//! 必ず `SheetsClient::from_env_for` で専用のシートを読む。
use super::owner_todo::OwnerQuery;
use super::unlinked_mtg::parse_candidates;
use super::*;
use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, Timelike, Utc};
#[cfg(test)]
use ts_rs::TS;

const TAB: &str = "紐付けの点検";
const COLUMNS: [&str; 11] = [
    "区分",
    "項目",
    "値",
    "まとまり",
    "理由",
    "種類",
    "担当",
    "担当ID",
    "日付",
    "候補の取引",
    "件数",
];
const FIXABLE: &str = "直せる漏れ";
const REMAINING: &str = "理由つきの残り";
/// 1 日 1 回しか変わらない。
const TTL: Duration = Duration::from_secs(10 * 60);
/// 読めなかった・用意されていない・形が違うときは、早めに読み直す。
const RETRY: Duration = Duration::from_secs(60);
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// この時刻（日本時間）からは、今日の回が無ければ「昨夜の記録がまだありません」。
const MORNING_HOUR: u32 = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(TS))]
#[serde(rename_all = "snake_case")]
pub(super) enum LinkCheckState {
    /// タブがまだ無い・読み先の設定が無い。
    NotPrepared,
    /// シートを読めない。
    Unreadable,
    /// 途中まで・形が違う。画面の言葉は `Unreadable` と同じ。
    Malformed,
    /// 昨夜の記録が無い。動いていないのか、書けていないのかは、タブからは見分けられない。
    NoRecord,
    /// ほかの場所の更新が成功しているときなど。失敗とは分ける。
    Skipped,
    Failed,
    /// 成功したが、数は前の夜のまま。
    OldCounts,
    Ok,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(TS))]
#[serde(rename_all = "snake_case")]
pub(super) enum LinkCheckOwner {
    Ready,
    /// 担当者の一覧を作っている。画面は少し待って読み直す。
    Preparing,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(TS))]
pub(super) struct LinkCheckReason {
    group: String,
    reason: String,
    count: u32,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(TS))]
pub(super) struct LinkCheckOwnerCount {
    owner: String,
    fixable: u32,
    remaining: u32,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(TS))]
pub(super) struct LinkCheckDeal {
    id: String,
    name: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(TS))]
pub(super) struct LinkCheckRow {
    date: String,
    kind: String,
    reason: String,
    owner: String,
    deals: Vec<LinkCheckDeal>,
    other_deals: u32,
    count: u32,
}
/// 押すと開く中身。`excluded_in_contract` のほかは、選んだ担当の分だけ。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(TS))]
pub(super) struct LinkCheckDetail {
    owner_status: LinkCheckOwner,
    /// 担当で絞らず全員を出しているか。
    everyone: bool,
    from: String,
    to: String,
    fixable: u32,
    remaining: u32,
    excluded_in_contract: Option<u32>,
    reasons: Vec<LinkCheckReason>,
    owners: Vec<LinkCheckOwnerCount>,
    rows: Vec<LinkCheckRow>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(TS))]
pub(super) struct LinkCheckAnswer {
    state: LinkCheckState,
    /// 画面に出す 1 行。数は全員の合計。
    line: String,
    /// 数を出せないときは無い（1 行だけを出す）。
    detail: Option<LinkCheckDetail>,
    hubspot_portal_id: String,
}

/// TS の型を書き出す（`app_api` のテストから呼ぶ）。
#[cfg(test)]
pub(crate) fn export_ts(cfg: &ts_rs::Config) {
    LinkCheckAnswer::export_all(cfg).expect("LinkCheckAnswer");
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunResult {
    Success,
    Skipped,
    Failed,
}
#[derive(Debug)]
struct CountRow {
    group: String,
    reason: String,
    owner: String,
    owner_id: String,
    count: u32,
}
#[derive(Debug)]
struct Counts {
    at: DateTime<FixedOffset>,
    from: String,
    to: String,
    fixable: u32,
    remaining: u32,
    excluded_in_contract: Option<u32>,
}
#[derive(Debug)]
struct Check {
    started: DateTime<FixedOffset>,
    finished: DateTime<FixedOffset>,
    result: RunResult,
    last_success: Option<DateTime<FixedOffset>>,
    counts: Option<Counts>,
    count_rows: Vec<CountRow>,
    /// (担当ID, 行)
    list: Vec<(String, LinkCheckRow)>,
}
enum Loaded {
    NotPrepared,
    Unreadable,
    Malformed,
    Read(Check),
}

fn jst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).expect("JST")
}
fn time(v: &str) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(v)
        .ok()
        .map(|t| t.with_timezone(&jst()))
}
/// 空なら None。書いてあるのに読めなければ形が違う。
fn optional_time(v: &str) -> Result<Option<DateTime<FixedOffset>>, &'static str> {
    if v.is_empty() {
        return Ok(None);
    }
    time(v).map(Some).ok_or("時刻を読めない")
}

/// 表を読む。途中まで書いたもの・形の違うものは理由（ログ用）を返し、数は使わない。
fn parse(header: &[String], rows: &[Vec<String>]) -> Result<Check, &'static str> {
    let mut at = [0; COLUMNS.len()];
    for (i, name) in COLUMNS.iter().enumerate() {
        at[i] = header
            .iter()
            .position(|h| h.trim() == *name)
            .ok_or("見出しの列が足りない")?;
    }
    let cells = |row: &Vec<String>| -> [String; COLUMNS.len()] {
        at.map(|i| row.get(i).map(|v| v.trim().to_string()).unwrap_or_default())
    };
    let count = |v: &str| {
        v.parse::<u32>()
            .ok()
            .filter(|n| *n >= 1)
            .ok_or("件数を読めない")
    };
    let mut state: BTreeMap<String, String> = BTreeMap::new();
    let mut count_rows = Vec::new();
    let mut list = Vec::new();
    for row in rows {
        let [section, item, value, group, reason, kind, owner, owner_id, date, deals, n] =
            cells(row);
        match section.as_str() {
            "状態" => {
                state.insert(item, value);
            }
            "件数" => count_rows.push(CountRow {
                group,
                reason,
                owner,
                owner_id,
                count: count(&n)?,
            }),
            "一覧" => {
                if group != FIXABLE {
                    return Err("一覧に直せる漏れでない行がある");
                }
                NaiveDate::parse_from_str(&date, "%Y-%m-%d").map_err(|_| "日付を読めない")?;
                let found = parse_candidates(&deals);
                list.push((
                    owner_id,
                    LinkCheckRow {
                        date,
                        kind,
                        reason,
                        owner,
                        deals: found
                            .deals
                            .into_iter()
                            .map(|(id, name)| LinkCheckDeal { id, name })
                            .collect(),
                        other_deals: u32::try_from(found.others).unwrap_or(u32::MAX),
                        count: count(&n)?,
                    },
                ));
            }
            _ => {}
        }
    }
    let get = |k: &str| state.get(k).map(String::as_str).unwrap_or("");
    let number = |k: &str| get(k).parse::<u32>().ok();
    if get("形の版") != "1" {
        return Err("形の版が違う");
    }
    if number("件数の行数").map(|n| n as usize) != Some(count_rows.len())
        || number("一覧の行数").map(|n| n as usize) != Some(list.len())
    {
        return Err("行数が合わない");
    }
    let started = time(get("夜の処理の開始")).ok_or("夜の処理の開始を読めない")?;
    let counts = match optional_time(get("数の時点"))? {
        None => None,
        Some(at) => Some(Counts {
            at,
            from: get("対象の初日").to_string(),
            to: get("対象の終わり").to_string(),
            fixable: number(FIXABLE).ok_or("数を読めない")?,
            remaining: number(REMAINING).ok_or("数を読めない")?,
            excluded_in_contract: number("外した数のうち契約の期間内"),
        }),
    };
    let sum = |group: &str| -> u64 {
        count_rows
            .iter()
            .filter(|r| r.group == group)
            .map(|r| u64::from(r.count))
            .sum()
    };
    let (fixable, remaining) = counts.as_ref().map_or((0, 0), |c| (c.fixable, c.remaining));
    if sum(FIXABLE) != u64::from(fixable)
        || sum(REMAINING) != u64::from(remaining)
        || count_rows
            .iter()
            .any(|r| r.group != FIXABLE && r.group != REMAINING)
    {
        return Err("件数の合計が合わない");
    }
    list.sort_by(|a: &(String, LinkCheckRow), b| b.1.date.cmp(&a.1.date));
    Ok(Check {
        started,
        finished: optional_time(get("夜の処理の終了"))?.unwrap_or(started),
        result: match get("結果") {
            "成功" => RunResult::Success,
            "見送り" => RunResult::Skipped,
            "失敗" => RunResult::Failed,
            _ => return Err("結果を読めない"),
        },
        last_success: optional_time(get("最後に成功した時刻"))?,
        counts,
        count_rows,
        list,
    })
}

/// 上から順に、最初に当たる状態。
fn judge(loaded: &Loaded, now: DateTime<Utc>) -> LinkCheckState {
    let check = match loaded {
        Loaded::NotPrepared => return LinkCheckState::NotPrepared,
        Loaded::Unreadable => return LinkCheckState::Unreadable,
        Loaded::Malformed => return LinkCheckState::Malformed,
        Loaded::Read(check) => check,
    };
    let now = now.with_timezone(&jst());
    let night = check.started.date_naive();
    let today = now.date_naive();
    // 6:00 より前は、前の夜（開始が昨日）の分も出す。
    let recorded = night == today || (now.hour() < MORNING_HOUR && Some(night) == today.pred_opt());
    if !recorded {
        return LinkCheckState::NoRecord;
    }
    match check.result {
        RunResult::Skipped => return LinkCheckState::Skipped,
        RunResult::Failed => return LinkCheckState::Failed,
        RunResult::Success => {}
    }
    match &check.counts {
        Some(c) if c.at.date_naive() >= night => LinkCheckState::Ok,
        _ => LinkCheckState::OldCounts,
    }
}

fn day(t: &DateTime<FixedOffset>) -> String {
    format!("{}/{}", t.month(), t.day())
}
fn day_time(t: &DateTime<FixedOffset>) -> String {
    format!("{} {}:{:02}", day(t), t.hour(), t.minute())
}
fn thousands(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn line(loaded: &Loaded, state: LinkCheckState) -> String {
    let Loaded::Read(check) = loaded else {
        return match state {
            LinkCheckState::NotPrepared => "昨夜の紐付けは、まだ用意されていません",
            _ => "昨夜の紐付けを読めませんでした",
        }
        .to_string();
    };
    let numbers = check.counts.as_ref().map(|c| {
        format!(
            "{FIXABLE} {} 件・{REMAINING} {} 件",
            thousands(c.fixable),
            thousands(c.remaining)
        )
    });
    let as_of = check
        .counts
        .as_ref()
        .map(|c| format!("数は {} の時点", day(&c.at)));
    let head = match state {
        LinkCheckState::NoRecord => format!(
            "昨夜の記録がまだありません（最後の記録 {}）",
            day_time(&check.finished)
        ),
        LinkCheckState::Skipped | LinkCheckState::Failed => {
            let what = match state {
                LinkCheckState::Skipped => "昨夜の紐付けは見送りました",
                _ => "昨夜の更新は失敗しました",
            };
            match &check.last_success {
                Some(t) => format!("{what}（最後の成功 {}）", day_time(t)),
                None => what.to_string(),
            }
        }
        _ => format!("昨夜の紐付け {} 成功", day_time(&check.finished)),
    };
    [
        Some(head),
        as_of.filter(|_| state != LinkCheckState::Ok),
        numbers,
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("・")
}

/// `owner` が None なら全員。
fn detail(check: &Check, status: LinkCheckOwner, owner: Option<&str>) -> Option<LinkCheckDetail> {
    let counts = check.counts.as_ref()?;
    let mine = |id: &str| status == LinkCheckOwner::Ready && owner.is_none_or(|o| o == id);
    let mut reasons: BTreeMap<(bool, &str), u32> = BTreeMap::new();
    let mut owners: BTreeMap<(&str, &str), (u32, u32)> = BTreeMap::new();
    let (mut fixable, mut remaining) = (0, 0);
    for r in check.count_rows.iter().filter(|r| mine(&r.owner_id)) {
        let left = r.group != FIXABLE;
        *reasons.entry((left, &r.reason)).or_default() += r.count;
        let of_owner = owners.entry((&r.owner_id, &r.owner)).or_default();
        if left {
            remaining += r.count;
            of_owner.1 += r.count;
        } else {
            fixable += r.count;
            of_owner.0 += r.count;
        }
    }
    let mut reasons: Vec<((bool, &str), u32)> = reasons.into_iter().collect();
    reasons.sort_by_key(|((left, _), n)| (*left, std::cmp::Reverse(*n)));
    let mut owners: Vec<_> = owners.into_iter().collect();
    owners.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    Some(LinkCheckDetail {
        owner_status: status,
        everyone: owner.is_none(),
        from: counts.from.clone(),
        to: counts.to.clone(),
        fixable,
        remaining,
        excluded_in_contract: counts.excluded_in_contract,
        reasons: reasons
            .into_iter()
            .map(|((left, reason), count)| LinkCheckReason {
                group: if left { REMAINING } else { FIXABLE }.to_string(),
                reason: reason.to_string(),
                count,
            })
            .collect(),
        owners: owners
            .into_iter()
            .map(|((_, owner), (fixable, remaining))| LinkCheckOwnerCount {
                owner: owner.to_string(),
                fixable,
                remaining,
            })
            .collect(),
        rows: check
            .list
            .iter()
            .filter(|(id, _)| mine(id))
            .map(|(_, r)| r.clone())
            .collect(),
    })
}

fn answer(
    loaded: &Loaded,
    now: DateTime<Utc>,
    status: LinkCheckOwner,
    owner: Option<&str>,
) -> LinkCheckAnswer {
    let state = judge(loaded, now);
    LinkCheckAnswer {
        state,
        line: line(loaded, state),
        detail: match loaded {
            Loaded::Read(check) => detail(check, status, owner),
            _ => None,
        },
        hubspot_portal_id: crate::hubspot::deep_link::hubspot_portal_id(),
    }
}

/// 読み先の ID。ほかの `CS_` の表の読み先を変えずに、このタブだけ先に出せるよう専用の設定を先に見る。
fn spreadsheet_id(get: impl Fn(&str) -> Option<String>) -> Option<String> {
    [
        "CONSULTING_LINK_CHECK_SPREADSHEET_ID",
        "CONSULTING_SPREADSHEET_ID",
    ]
    .into_iter()
    .filter_map(get)
    .map(|v| v.trim().to_string())
    .find(|v| !v.is_empty())
}
/// タブが無いときの Sheets の返事（400 の「Unable to parse range」）か。
fn tab_is_missing(error: &str) -> bool {
    error.contains("status=400") && error.contains("Unable to parse range")
}

async fn load() -> Loaded {
    let Some(id) = spreadsheet_id(|k| std::env::var(k).ok()) else {
        return Loaded::NotPrepared;
    };
    let read = async {
        crate::db::sheets_client::SheetsClient::from_env_for(id.clone())?
            .get_sheet_as_table(TAB)
            .await
    };
    match tokio::time::timeout(READ_TIMEOUT, read).await {
        Ok(Ok((header, rows))) => match parse(&header, &rows) {
            Ok(check) => Loaded::Read(check),
            Err(reason) => {
                tracing::warn!(reason, "link check: the tab is not usable");
                Loaded::Malformed
            }
        },
        Ok(Err(e)) => {
            // 通信の失敗の文には URL（シートの ID）が入る。
            let e = format!("{e:#}").replace(&id, "(ID)");
            if tab_is_missing(&e) {
                return Loaded::NotPrepared;
            }
            tracing::warn!(error = %e, "link check: read failed");
            Loaded::Unreadable
        }
        Err(_) => {
            tracing::warn!("link check: read timed out");
            Loaded::Unreadable
        }
    }
}

static CACHE: tokio::sync::Mutex<Option<(Instant, Arc<Loaded>)>> =
    tokio::sync::Mutex::const_new(None);

/// 同時に来た要求は、先の 1 回の読み取りを待って使う。
async fn cached() -> Arc<Loaded> {
    let mut guard = CACHE.lock().await;
    if let Some((at, loaded)) = guard.as_ref() {
        let ttl = match **loaded {
            Loaded::Read(_) => TTL,
            _ => RETRY,
        };
        if at.elapsed() < ttl {
            return loaded.clone();
        }
    }
    let loaded = Arc::new(load().await);
    *guard = Some((Instant::now(), loaded.clone()));
    loaded
}

pub(super) async fn read(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Query(query): Query<OwnerQuery>,
) -> Result<impl IntoResponse, ReadError> {
    let email = authorized_user(&state, &access, &session).await?;
    query.validate()?;
    let (status, owner) = match query.owner.as_deref().unwrap_or("me") {
        "all" => (LinkCheckOwner::Ready, None),
        // 本人の担当者番号だけは、担当者の一覧が要る。
        "me" => {
            let view = owner_todo::view(listings::service(&access)?).await;
            match view.snapshot.filter(|s| s.complete) {
                Some(snapshot) => (LinkCheckOwner::Ready, snapshot.selection(&query, &email).0),
                None if view.failed => (LinkCheckOwner::Failed, None),
                None => (LinkCheckOwner::Preparing, None),
            }
        }
        id => (LinkCheckOwner::Ready, Some(id.to_string())),
    };
    let loaded = cached().await;
    let body = answer(&loaded, Utc::now(), status, owner.as_deref());
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(body)))
}

#[cfg(test)]
#[path = "link_check_tests.rs"]
mod tests;
