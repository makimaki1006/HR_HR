//! 「週ごとの応募」の累計グラフに重ねる比べる線（弊社の全案件の平均・同じ職種の平均）と、
//! 閲覧数に対する予想応募数の率。数え方はユーザー未合意の案（PR 本文を参照）。
//!
//! 求人と応募の集計（`todo_signals::fetch`）の途中で、求人ごとの小さな要約（`ListingCurve`）を作って
//! 既存の集計の保存先にそのまま載せる。画面ごとに HubSpot を読まない。新しい保存先は作らない。
use super::owner_todo::{date, today};
use super::*;
use chrono::NaiveDate;

/// 平均に入れる最小の母数。これ未満の週は線を切る。
pub(super) const MIN_N: usize = 5;
/// 「ふつうの求人 1 件」の線に使う求人は、この日以降に掲載を始めたものだけ
/// （2026-12-10 ユーザー決定: 直近半年ほどの求人からデータが正しい）。
const RELIABLE_FROM: (i32, u32, u32) = (2026, 6, 10);
/// `RELIABLE_FROM` 以降の求人だけでは `EXPECT_MIN_N` に満たない週から先は、この日以降に掲載を始めた求人の
/// 増え分で延ばす（2026-12-10 ユーザー決定: 4〜5 月は掲載開始日の記録と応募の記録が 6 月以降に近い）。
const TAIL_FROM: (i32, u32, u32) = (2026, 4, 1);
/// 「ふつうの求人 1 件」の線の各週に要る求人の数。これ未満の週から先は最後の値のまま
/// （2026-12-10 ユーザー決定）。
const EXPECT_MIN_N: usize = 100;
/// 通しで見るとき、前の契約の満了から次の契約の開始までこの日数以内なら続いているとみなす。
const CHAIN_GAP_DAYS: i64 = 31;
/// 累計を持つ最大の週の数。
const MAX_WEEKS: usize = 104;

/// 求人ひとつ分の要約。週ごとの累計（掲載開始を 0 日目にした 7 日ごと）と、閲覧数との対応。
#[derive(Clone, Default, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub(super) struct ListingCurve {
    pub(super) id: String,
    /// 求人の起点（`listing_start`）。古い保存データでは無い。
    #[serde(default)]
    pub(super) start: Option<NaiveDate>,
    /// 掲載開始日が空で応募も無い求人（掲載されていないとみなす）。「ふつうの求人 1 件」の線にも
    /// 案件の予想にも入れない（2026-12-10 ユーザー決定）。古い保存データでは false。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) unlisted: bool,
    /// 人が付けた「比べる職種」。付いていない・「市場と比べない」は None。
    pub(super) title: Option<String>,
    /// 各週の終わり（開始から 7 日ごと）までの応募の累計。終わりまで通して経過した週だけ。
    pub(super) cumulative: Vec<u32>,
    /// 閲覧数が記録されている週の応募の合計と、その週の閲覧数の合計。
    pub(super) views_apps: u32,
    pub(super) views: u64,
}

/// 求人の記録から取る、集計に必要な値（保存はしない）。
#[derive(Clone, Debug, Default)]
pub(super) struct ListingMeta {
    pub(super) title: Option<String>,
    pub(super) start: Option<NaiveDate>,
    /// HubSpot に求人が入った日（日本時間）。
    pub(super) created: Option<NaiveDate>,
    /// 閲覧数のある週（開始日, 終了日, 閲覧数）。
    pub(super) views: Vec<(NaiveDate, NaiveDate, u64)>,
}

/// 求人の読み取りで頼む項目（`todo_publications` の項目に足す）。
pub(super) const META_PROPERTIES: [&str; 5] = [
    "jobcopy_indeed_title",
    "hs_createdate",
    "koukai_kaishi_nichiji",
    listings::INDEED_WEEKLY_PERF,
    listings::AIRWORK_WEEKLY_PERF,
];

fn count(value: &Value) -> Option<u64> {
    value
        .as_f64()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v.round() as u64)
}

/// 閲覧数の数え方。合計の記録（basis=total、HRハッカーの古い形も合計）はそのまま、
/// 有料だけの記録（AirWork の古い形）は有料と無料の内訳が両方あるときだけ足す。それ以外は使わない。
fn views_of(row: &Value, total_basis: bool) -> Option<u64> {
    if total_basis {
        return count(&row["impressions"]);
    }
    Some(count(&row["sponsored"]["impressions"])? + count(&row["organic"]["impressions"])?)
}

impl ListingMeta {
    pub(super) fn from_record(record: &Record) -> Self {
        let title = record
            .value(listings::INDEED_TITLE_PROPERTY)
            .map(str::trim)
            .filter(|v| !v.is_empty() && *v != listings::INDEED_TITLE_NONE)
            .map(str::to_owned);
        let day = |name: &str| {
            listing_status::day(record.value(name))
                .as_deref()
                .and_then(date)
        };
        let (perf, hrh) = match listings::indeed_weekly_perf(record) {
            Some(perf) => (Some(perf), true),
            None => (listings::airwork_weekly_perf(record), false),
        };
        let views = perf
            .and_then(|perf| {
                let total = match perf["basis"].as_str() {
                    Some(basis) => basis == "total",
                    None => hrh,
                };
                Some(
                    perf["rows"]
                        .as_array()?
                        .iter()
                        .filter_map(|row| {
                            let start = date(row["period_start"].as_str()?)?;
                            let end = date(row["period_end"].as_str()?)?;
                            (end >= start).then_some(())?;
                            Some((start, end, views_of(row, total)?))
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .unwrap_or_default();
        Self {
            title,
            start: day("koukai_kaishi_nichiji"),
            created: super::deal_summary::application_day_of(None, record.value("hs_createdate"))
                .and_then(|(d, _)| date(&d)),
            views,
        }
    }
}

/// 起点から 7 日ごとの累計。終わりの日まで通して経過した週だけ（途中の週は出さない）。
/// 起点より前の応募は数えない。
pub(super) fn weekly_cumulative(
    start: NaiveDate,
    until: NaiveDate,
    days: &[NaiveDate],
) -> Vec<u32> {
    if until < start {
        return vec![];
    }
    let full = (((until - start).num_days() + 1) / 7) as usize;
    let mut weeks = vec![0u32; full.min(MAX_WEEKS)];
    for day in days.iter().filter(|d| **d >= start) {
        let week = ((*day - start).num_days() / 7) as usize;
        if let Some(n) = weeks.get_mut(week) {
            *n += 1;
        }
    }
    let mut running = 0;
    for n in &mut weeks {
        running += *n;
        *n = running;
    }
    weeks
}

/// 求人の起点（2026-12-09・12-10 ユーザー決定）: 掲載開始日。それより前に応募が来ていれば最初の応募日。
/// 掲載開始日が空なら最初の応募日。応募も無ければ HubSpot に入った日（この求人は `unlisted`）。
/// どれも無ければ最初の閲覧実績の日。
pub(super) fn listing_start(meta: &ListingMeta, days: &[NaiveDate]) -> Option<NaiveDate> {
    let first_app = days.iter().copied().min();
    match (meta.start, first_app) {
        (Some(s), Some(a)) => Some(s.min(a)),
        (Some(s), None) => Some(s),
        (None, Some(a)) => Some(a),
        (None, None) => meta
            .created
            .or_else(|| meta.views.iter().map(|v| v.0).min()),
    }
}

/// 求人ひとつの要約。累計は掲載を終えた後も今日まで数える（終わった後の 0 件も平均に入れるため、
/// 2026-12-09 ユーザー決定）。
pub(super) fn curve(
    id: &str,
    meta: &ListingMeta,
    days: &[NaiveDate],
    today: NaiveDate,
) -> Option<ListingCurve> {
    let start = listing_start(meta, days)?;
    let cumulative = weekly_cumulative(start, today, days);
    let mut views_apps = 0u32;
    let mut views = 0u64;
    for (from, to, n) in &meta.views {
        views += n;
        views_apps += days.iter().filter(|d| *d >= from && *d <= to).count() as u32;
    }
    Some(ListingCurve {
        id: id.to_owned(),
        start: Some(start),
        unlisted: meta.start.is_none() && days.is_empty(),
        title: meta.title.clone(),
        cumulative,
        views_apps,
        views,
    })
}

/// 週ごとの平均。母数が `MIN_N` 未満の週は None（線を切る）。
/// `weeks` があれば、その週数まで通して記録のある集まりだけで平均する（週によって母数が入れ替わらない）。
/// その週数まで通して記録のあるものが `MIN_N` に満たなければ、満たす最も長い週数まで縮める。
fn averages(lines: &[Vec<f64>], weeks: Option<usize>) -> Vec<Value> {
    let (members, longest): (Vec<&Vec<f64>>, usize) = match weeks {
        Some(want) => {
            let reach = (1..=want.min(MAX_WEEKS))
                .rev()
                .find(|w| lines.iter().filter(|l| l.len() >= *w).count() >= MIN_N)
                .unwrap_or(0);
            (lines.iter().filter(|l| l.len() >= reach).collect(), reach)
        }
        None => (
            lines.iter().collect(),
            lines.iter().map(Vec::len).max().unwrap_or(0),
        ),
    };
    let mut out: Vec<Value> = (0..longest)
        .map(|week| {
            let values: Vec<f64> = members
                .iter()
                .filter_map(|c| c.get(week).copied())
                .collect();
            if values.len() < MIN_N {
                json!({"mean": null, "n": values.len()})
            } else {
                let mean = values.iter().sum::<f64>() / values.len() as f64;
                json!({"mean": (mean * 100.0).round() / 100.0, "n": values.len()})
            }
        })
        .collect();
    while out.last().is_some_and(|v| v["mean"].is_null()) {
        out.pop();
    }
    out
}

/// 応募 ÷ 閲覧。全求人の合計どうしで出す。
fn rate(curves: &[&ListingCurve]) -> Value {
    let (apps, views) = curves.iter().fold((0u64, 0u64), |a, c| {
        (a.0 + u64::from(c.views_apps), a.1 + c.views)
    });
    let listings = curves.iter().filter(|c| c.views > 0).count();
    json!({"apps": apps, "views": views, "listings": listings,
        "per_view": (views > 0).then(|| apps as f64 / views as f64)})
}

#[derive(Deserialize)]
pub(super) struct Query {
    /// 案件の詳細から見るときの案件 ID。同じ職種は、その案件の求人で一番多い区分。
    deal: Option<String>,
    /// 求人のページから見るときの求人 ID。同じ職種は、その求人の区分。
    listing: Option<String>,
    /// グラフの週の数。平均を、この週数まで通して記録のある集まりだけで出す。
    weeks: Option<usize>,
}

/// 比べる相手。
pub(super) enum Target<'a> {
    Deal(&'a str),
    Listing(&'a str),
    None,
}

pub(super) async fn read(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    axum::extract::Query(query): axum::extract::Query<Query>,
) -> Result<impl IntoResponse, ReadError> {
    authorized_user(&state, &access, &session).await?;
    let service = listings::service(&access)?;
    let view = owner_todo::work_view(service).await;
    let target = match (query.deal.as_deref(), query.listing.as_deref()) {
        (_, Some(id)) if !id.trim().is_empty() => Target::Listing(id.trim()),
        (Some(id), _) if !id.trim().is_empty() => Target::Deal(id.trim()),
        _ => Target::None,
    };
    let body = match view.snapshot {
        Some(snapshot) if snapshot.facts.values().any(|f| f.curves.is_some()) => {
            let (groups, deal_groups) = listings::occupation_groups(service).await;
            compute(
                &snapshot,
                &groups,
                &deal_groups,
                &target,
                query.weeks.filter(|w| *w > 0),
                today(chrono::Utc::now()),
                view.facts_built_at,
            )
        }
        _ => json!({"status": if view.failed {"failed"} else {"preparing"}}),
    };
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(body)))
}

/// 同じ職種の区分。求人ならその求人の区分、案件ならその案件の求人で一番多い区分（同数なら名前順で先）。
fn target_group(
    groups: &BTreeMap<String, &'static str>,
    deal_groups: &BTreeMap<String, BTreeMap<&'static str, usize>>,
    target: &Target,
) -> Option<&'static str> {
    match target {
        Target::Listing(id) => groups.get(*id).copied(),
        Target::Deal(id) => deal_groups
            .get(*id)?
            .iter()
            .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
            .map(|(group, _)| *group),
        Target::None => None,
    }
}

pub(super) fn compute(
    snapshot: &owner_todo::Snapshot,
    groups: &BTreeMap<String, &'static str>,
    deal_groups: &BTreeMap<String, BTreeMap<&'static str, usize>>,
    target: &Target,
    weeks: Option<usize>,
    today: NaiveDate,
    built_at: Option<chrono::DateTime<chrono::Utc>>,
) -> Value {
    // 案件ごと: 契約開始を 0 日目にした、求人 1 件あたりの応募の累計。
    let deal_lines: Vec<(&str, Vec<f64>)> = snapshot
        .facts
        .iter()
        .filter_map(|(id, facts)| {
            let deal = snapshot.deals.get(id)?;
            if !listings::is_delivery(deal.record.value("pipeline")) || facts.unknown_dates > 0 {
                return None;
            }
            let per = facts.listings.filter(|n| *n >= 1)? as f64;
            let start = deal.record.value("contract_start_date").and_then(date)?;
            let until = deal
                .record
                .value("contract_expiration_date")
                .and_then(date)
                .filter(|end| *end < today)
                .unwrap_or(today);
            let weeks = weekly_cumulative(start, until, &facts.days);
            (!weeks.is_empty()).then(|| {
                (
                    id.as_str(),
                    weeks.iter().map(|n| f64::from(*n) / per).collect(),
                )
            })
        })
        .collect();
    // 求人ごと（同じ求人は複数の案件にまたがるので 1 回だけ）。
    let mut by_id: BTreeMap<&str, &ListingCurve> = BTreeMap::new();
    for curve in snapshot
        .facts
        .values()
        .filter_map(|f| f.curves.as_ref())
        .flatten()
    {
        by_id.entry(curve.id.as_str()).or_insert(curve);
    }
    let all: Vec<&ListingCurve> = by_id.values().copied().collect();
    let lines = |list: &[&ListingCurve]| -> Vec<Vec<f64>> {
        list.iter()
            .filter(|c| !c.cumulative.is_empty())
            .map(|c| c.cumulative.iter().map(|n| f64::from(*n)).collect())
            .collect()
    };
    let group = target_group(groups, deal_groups, target);
    let same: Vec<&ListingCurve> = group
        .map(|g| {
            all.iter()
                .copied()
                .filter(|c| groups.get(&c.id).copied() == Some(g))
                .collect()
        })
        .unwrap_or_default();
    // 案件の詳細は、同じ職種も案件どうし（契約開始から・求人 1 件あたり）で比べる。
    // 案件の職種はその案件の求人で一番多い区分。求人のページは求人どうし（掲載開始から）。
    let same_lines: Vec<Vec<f64>> = match (target, group) {
        (Target::Deal(_), Some(g)) => deal_lines
            .iter()
            .filter(|(id, _)| target_group(groups, deal_groups, &Target::Deal(id)) == Some(g))
            .map(|(_, line)| line.clone())
            .collect(),
        _ => lines(&same),
    };
    let enough = same_lines.len() >= MIN_N;
    let deal_expected = match target {
        Target::Deal(id) => expected_for_deal(snapshot, &all, id, today),
        _ => Value::Null,
    };
    let deal_lines: Vec<Vec<f64>> = deal_lines.into_iter().map(|(_, line)| line).collect();
    json!({
        "status": "ready",
        "built_at": built_at,
        "min_n": MIN_N,
        "deals_all": averages(&deal_lines, weeks),
        "listings_all": averages(&lines(&all), weeks),
        "title": group.map(|name| json!({
            "name": name,
            "listings": same.len(),
            "lines": same_lines.len(),
            "enough": enough,
            "line": enough.then(|| averages(&same_lines, weeks)),
            "rate": rate(&same),
        })),
        "rate_all": rate(&all),
        "deal_expected": deal_expected,
    })
}

/// 「ふつうの求人 1 件」の線と、その作り方の内訳。
pub(super) struct Expectation {
    /// 掲載開始から w 週で集める応募の累計（w = 0, 1, 2, ...）。
    pub(super) curve: Vec<f64>,
    /// `RELIABLE_FROM` 以降に始まった求人の数。
    pub(super) population: usize,
    /// `TAIL_FROM` 以降の求人で延ばし始めた週と、その求人の数。延ばしていなければ None。
    pub(super) tail: Option<(usize, usize)>,
}

fn ymd(d: (i32, u32, u32)) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(d.0, d.1, d.2)
}

/// 「ふつうの求人 1 件」が掲載開始から w 週で集める応募の累計。週ごとに「その週に増えた応募」を
/// w 週以上たった求人全部で平均し、1 週目から足していく（2026-12-10 ユーザー決定）。増え分は 0 以上なので
/// 線は下がらない。求人は `RELIABLE_FROM` 以降に始まったもの。それが `EXPECT_MIN_N` に満たない週から先は
/// `TAIL_FROM` 以降に始まったもので延ばし、それも満たない週で止める。
pub(super) fn listing_expectation(curves: &[&ListingCurve]) -> Expectation {
    let since = |from: Option<NaiveDate>| -> Vec<&ListingCurve> {
        curves
            .iter()
            .copied()
            .filter(|c| !c.unlisted && c.start.is_some_and(|s| Some(s) >= from))
            .collect()
    };
    let main = since(ymd(RELIABLE_FROM));
    let tail_pop = since(ymd(TAIL_FROM));
    let increments = |pop: &[&ListingCurve], week: usize| -> Option<f64> {
        let values: Vec<f64> = pop
            .iter()
            .filter_map(|c| {
                let now = *c.cumulative.get(week - 1)?;
                let before = if week >= 2 { c.cumulative[week - 2] } else { 0 };
                Some(f64::from(now.saturating_sub(before)))
            })
            .collect();
        (values.len() >= EXPECT_MIN_N).then(|| values.iter().sum::<f64>() / values.len() as f64)
    };
    let mut curve = vec![0.0];
    let mut total = 0.0;
    let mut tail = None;
    for week in 1..=MAX_WEEKS {
        let step = match tail {
            None => match increments(&main, week) {
                Some(v) => Some(v),
                None => {
                    let v = increments(&tail_pop, week);
                    if v.is_some() {
                        tail = Some((week, tail_pop.len()));
                    }
                    v
                }
            },
            Some(_) => increments(&tail_pop, week),
        };
        let Some(step) = step else { break };
        total += step;
        curve.push(total);
    }
    Expectation {
        curve,
        population: main.len(),
        tail,
    }
}

/// 週数（小数）での値。線の間は直線でつなぎ、最後より先は最後の値。
fn expectation_at(curve: &[f64], weeks: f64) -> f64 {
    if weeks <= 0.0 || curve.len() < 2 {
        return 0.0;
    }
    let i = weeks.floor() as usize;
    if i >= curve.len() - 1 {
        return curve[curve.len() - 1];
    }
    curve[i] + (curve[i + 1] - curve[i]) * (weeks - i as f64)
}

/// 同じ会社の納品管理の取引のうち、この案件まで間を空けずに続いている契約（古い順）。
/// 続いている = 前の契約の満了から次の契約の開始まで `CHAIN_GAP_DAYS` 日以内。
pub(super) fn contract_chain<'a>(
    snapshot: &'a owner_todo::Snapshot,
    id: &'a str,
) -> Vec<(&'a str, NaiveDate)> {
    let start_of = |deal: &str| {
        snapshot
            .deals
            .get(deal)?
            .record
            .value("contract_start_date")
            .and_then(date)
    };
    let end_of = |deal: &str| {
        snapshot
            .deals
            .get(deal)?
            .record
            .value("contract_expiration_date")
            .and_then(date)
    };
    let Some(own_start) = start_of(id) else {
        return vec![];
    };
    let company = snapshot.companies.get(id).map(|c| c.0.as_str());
    let mut same: Vec<(&str, NaiveDate)> = match company {
        Some(company) => snapshot
            .deals
            .iter()
            .filter(|(other, deal)| {
                snapshot.companies.get(*other).map(|c| c.0.as_str()) == Some(company)
                    && listings::is_delivery(deal.record.value("pipeline"))
            })
            .filter_map(|(other, _)| Some((other.as_str(), start_of(other)?)))
            .filter(|(_, start)| *start <= own_start)
            .collect(),
        None => vec![],
    };
    if !same.iter().any(|(other, _)| *other == id) {
        same.push((id, own_start));
    }
    same.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(b.0)));
    let Some(at) = same.iter().position(|(other, _)| *other == id) else {
        return vec![];
    };
    // この案件からさかのぼって、間が空いた所で切る。
    let mut chain = vec![same[at]];
    let mut next_start = own_start;
    for &(deal, start) in same[..at].iter().rev() {
        let Some(end) = end_of(deal) else { break };
        if (next_start - end).num_days() > CHAIN_GAP_DAYS {
            break;
        }
        chain.push((deal, start));
        next_start = start;
    }
    chain.reverse();
    chain
}

/// 案件の比べる線（2026-12-09 ユーザー決定）: 契約の更新をまたいで通しで、この案件の求人それぞれの
/// 掲載開始からの日数に「ふつうの求人 1 件」の累計を当てはめて足す。通しの開始より前から出ていた求人は、
/// 通しの開始より後に増える分だけを足す。`expected[k]` は通しの開始から 7×k 日目までの累計。
fn expected_for_deal(
    snapshot: &owner_todo::Snapshot,
    all: &[&ListingCurve],
    id: &str,
    today: NaiveDate,
) -> Value {
    let chain = contract_chain(snapshot, id);
    let Some(&(_, start)) = chain.first() else {
        return Value::Null;
    };
    if start > today {
        return Value::Null;
    }
    let mut curves: BTreeMap<&str, &ListingCurve> = BTreeMap::new();
    for (deal, _) in &chain {
        for c in snapshot
            .facts
            .get(*deal)
            .and_then(|f| f.curves.as_ref())
            .into_iter()
            .flatten()
        {
            curves.entry(c.id.as_str()).or_insert(c);
        }
    }
    if curves.is_empty()
        || curves
            .values()
            .any(|c| c.start.is_none() && !c.cumulative.is_empty())
    {
        // 古い形の保存データ（求人の起点を持たない）。作り直しを待つ。
        return Value::Null;
    }
    let Expectation {
        curve: expectation,
        population,
        tail,
    } = listing_expectation(all);
    if expectation.len() < 2 {
        return Value::Null;
    }
    let weeks = (((today - start).num_days()) / 7) as usize;
    let starts: Vec<NaiveDate> = curves
        .values()
        .filter(|c| !c.unlisted)
        .filter_map(|c| c.start)
        .collect();
    if starts.is_empty() {
        return Value::Null;
    }
    let expected: Vec<f64> = (0..=weeks.min(MAX_WEEKS))
        .map(|k| {
            let t = start + chrono::Duration::days(7 * k as i64);
            let sum: f64 = starts
                .iter()
                .map(|s| {
                    expectation_at(&expectation, (t - *s).num_days() as f64 / 7.0)
                        - expectation_at(&expectation, (start - *s).num_days() as f64 / 7.0)
                })
                .sum();
            (sum * 100.0).round() / 100.0
        })
        .collect();
    json!({
        "start": start.to_string(),
        "deals": chain.iter().map(|(d, s)| json!({"id": d, "start": s.to_string()})).collect::<Vec<_>>(),
        "expected": expected,
        "listings": starts.len(),
        "before_start": starts.iter().filter(|s| **s < start).count(),
        "population": population,
        "population_from": ymd(RELIABLE_FROM).map(|d| d.to_string()),
        "tail": tail.map(|(week, listings)| json!({
            "week": week,
            "from": ymd(TAIL_FROM).map(|d| d.to_string()),
            "listings": listings,
        })),
        "curve": expectation.iter().map(|v| (v * 1000.0).round() / 1000.0).collect::<Vec<_>>(),
    })
}
