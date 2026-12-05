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
/// 累計を持つ最大の週の数。
const MAX_WEEKS: usize = 104;

/// 求人ひとつ分の要約。週ごとの累計（掲載開始を 0 日目にした 7 日ごと）と、閲覧数との対応。
#[derive(Clone, Default, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub(super) struct ListingCurve {
    pub(super) id: String,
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
    pub(super) end: Option<NaiveDate>,
    /// 閲覧数のある週（開始日, 終了日, 閲覧数）。
    pub(super) views: Vec<(NaiveDate, NaiveDate, u64)>,
}

/// 求人の読み取りで頼む項目（`todo_publications` の項目に足す）。
pub(super) const META_PROPERTIES: [&str; 5] = [
    "jobcopy_indeed_title",
    "koukai_kaishi_nichiji",
    "keisaishuuryounichi",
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
            end: day("keisaishuuryounichi"),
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

/// 求人ひとつの要約。掲載開始が無ければ、最初の応募か最初の閲覧実績の日を起点にする。
pub(super) fn curve(
    id: &str,
    meta: &ListingMeta,
    days: &[NaiveDate],
    today: NaiveDate,
) -> Option<ListingCurve> {
    let start = meta.start.or_else(|| {
        days.iter()
            .copied()
            .chain(meta.views.iter().map(|v| v.0))
            .min()
    })?;
    let until = meta.end.filter(|end| *end < today).unwrap_or(today);
    let cumulative = weekly_cumulative(start, until, days);
    let mut views_apps = 0u32;
    let mut views = 0u64;
    for (from, to, n) in &meta.views {
        views += n;
        views_apps += days.iter().filter(|d| *d >= from && *d <= to).count() as u32;
    }
    Some(ListingCurve {
        id: id.to_owned(),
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
    })
}
