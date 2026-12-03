//! 案件管理ホーム: 「まず見るもの」の件数と、事業所（顧客）ごとの表。
//! 全件索引（メモリ上）と、求人に付いた週ごとの実績だけから計算する。求人ごとの HubSpot 呼び出しはしない。
//! 事業所は索引完成後に先読みし、更新中は前回分を返す。読み直しは背景で 1 本だけ。
//! 見る基準はすべてこのファイルの定数。画面にも同じ数字を注記として出す（応募の増減は 2026-10-15 合意）。
use super::*;
use chrono::NaiveDate;
use std::time::Instant as StdInstant;

/// 応募の増減を数える差（件）。割合の基準と、どちらかを満たせば対象。
pub(super) const TREND_MIN_DIFF: i64 = 2;
/// 前の 4 週の応募に対する増減の割合（%）。
pub(super) const TREND_MIN_PERCENT: i64 = 20;
/// 「課金が高いまま応募が少ない」の下限。直近 4 週の課金がこの金額（円）以上であること。
pub(super) const COST_FLOOR_YEN: i64 = 10_000;

/// 画面の文言用の金額表記。1万円以上で万円で割り切れるときは「1万円」、それ以外は「9,500円」。
fn yen_label(value: i64) -> String {
    if value >= 10_000 && value % 10_000 == 0 {
        format!("{}万円", value / 10_000)
    } else {
        let digits = value.to_string();
        let mut out = String::new();
        for (i, c) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i) % 3 == 0 {
                out.push(',');
            }
            out.push(c);
        }
        format!("{out}円")
    }
}
/// 直近 4 週の応募 1 件あたりが、応募のある求人の中央値のこの倍以上なら「高い」。応募 0 件ならその時点で対象。
pub(super) const COST_PER_APP_TIMES: i64 = 2;
/// 最新の週の終わりがこの日数より前なら「データが止まっている」。
pub(super) const STALE_DAYS: i64 = 14;
/// 1 つのカードで一覧に出す求人の上限（件数は全件を数える）。
pub(super) const LIST_CAP: usize = 100;
const COMPANY_TTL: Duration = Duration::from_secs(30 * 60);

/// 週ごとの実績から求人ごとに 1 度だけ作る要約。週ごとの JSON は索引に残さない。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct PerfDigest {
    pub(super) latest_end: NaiveDate,
    /// Compact billing periods for the customer window. Older snapshots have unknown costs.
    #[serde(default)]
    pub(super) costs: Vec<(NaiveDate, NaiveDate, Option<f64>)>,
    /// 求人比較の最新の連続4週。旧キャッシュの5週集計は再利用しない。
    /// 古い保存済み索引は未取得扱い。新しい永続化先は増やさない。
    #[serde(default)]
    pub(super) comparison_recent: Option<ComparisonRecent>,
    /// 最新の週を含む 4 週（週の開始日が最新の開始日の 21 日前まで）の応募と課金。
    pub(super) recent_apps: i64,
    pub(super) recent_cost: i64,
    /// その前の 4 週の応募。
    pub(super) prev_apps: i64,
}
fn day(value: &Value) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(value.as_str()?, "%Y-%m-%d").ok()
}
fn whole(value: &Value) -> i64 {
    value
        .as_f64()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map_or(0, |v| v.round() as i64)
}
impl PerfDigest {
    pub(super) fn from_json(perf: &Value) -> Option<Self> {
        let today = chrono::Utc::now()
            .with_timezone(&chrono::FixedOffset::east_opt(9 * 3600).unwrap())
            .date_naive();
        Self::from_json_on(perf, today)
    }
    fn from_json_on(perf: &Value, today: NaiveDate) -> Option<Self> {
        let rows: Vec<(NaiveDate, NaiveDate, Option<f64>, i64)> = perf["rows"]
            .as_array()?
            .iter()
            .filter_map(|row| {
                Some((
                    day(&row["period_start"])?,
                    day(&row["period_end"])?,
                    row["cost_yen"]
                        .as_f64()
                        .filter(|v| v.is_finite() && *v >= 0.0),
                    whole(&row["applications"]),
                ))
            })
            .collect();
        let (latest_start, latest_end, _, _) = rows.iter().max_by_key(|row| row.0).copied()?;
        let mut digest = Self {
            latest_end,
            costs: rows
                .iter()
                .filter(|(start, end, _, _)| {
                    end >= start && *end >= today - chrono::Duration::days(27)
                })
                .map(|&(start, end, cost, _)| (start, end, cost))
                .collect(),
            comparison_recent: comparison_recent(perf, today),
            recent_apps: 0,
            recent_cost: 0,
            prev_apps: 0,
        };
        for (start, _, cost, apps) in rows {
            let age = (latest_start - start).num_days();
            if (0..28).contains(&age) {
                digest.recent_apps += apps;
                digest.recent_cost += cost.map_or(0, |v| v.round() as i64);
            } else if (28..56).contains(&age) {
                digest.prev_apps += apps;
            }
        }
        Some(digest)
    }
    pub(super) fn from_record(record: &Record, media: &str) -> Option<Self> {
        if !["hrh", "airwork"].contains(&media) {
            return None;
        }
        let perf = if media == "hrh" {
            listings::indeed_weekly_perf(record)
        } else {
            listings::airwork_weekly_perf(record)
        }?;
        let mut digest = Self::from_json(&perf)?;
        let id = record.value(if media == "hrh" {
            "id_hrhakkaa"
        } else {
            "id_airwork"
        });
        if perf["job_id"].as_str() != id {
            digest.comparison_recent = None;
            digest.costs.clear();
        }
        Some(digest)
    }
}

/// 全件索引が既に読んだ週別実績から作る。課金や応募の未取得を0にしない。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct ComparisonRecent {
    pub(super) period_start: NaiveDate,
    pub(super) period_end: NaiveDate,
    pub(super) applications: Option<i64>,
    pub(super) cost_yen: Option<f64>,
}
fn comparison_recent(perf: &Value, today: NaiveDate) -> Option<ComparisonRecent> {
    let mut rows: Vec<_> = perf["rows"]
        .as_array()?
        .iter()
        .filter_map(|r| {
            let a = day(&r["period_start"])?;
            let b = day(&r["period_end"])?;
            (a + chrono::Duration::days(6) == b && b <= today).then_some((a, b, r))
        })
        .collect();
    rows.sort_by_key(|r| r.0);
    for (_, end, _) in rows.iter().rev() {
        let start = *end - chrono::Duration::days(27);
        let selected: Vec<_> = rows
            .iter()
            .filter(|(a, b, _)| *a >= start && b <= end)
            .collect();
        if selected.len() != 4
            || !selected
                .iter()
                .enumerate()
                .all(|(i, (a, _, _))| *a == start + chrono::Duration::days(i as i64 * 7))
        {
            continue;
        }
        let applications = selected
            .iter()
            .try_fold(0_i64, |sum, (_, _, r)| {
                sum.checked_add(r["applications"].as_i64().filter(|v| *v >= 0)?)
            })
            .filter(|v| *v <= 9_007_199_254_740_991);
        let cost_yen = selected
            .iter()
            .try_fold(0.0_f64, |sum, (_, _, r)| {
                Some(
                    sum + r["cost_yen"]
                        .as_f64()
                        .filter(|v| v.is_finite() && *v >= 0.0)?,
                )
            })
            .filter(|v| v.is_finite() && *v <= 9_007_199_254_740_991.0);
        return Some(ComparisonRecent {
            period_start: start,
            period_end: *end,
            applications,
            cost_yen,
        });
    }
    None
}

/// 取引→事業所の対応と事業所名。索引の作成時刻ごとに作り直す。
#[derive(Clone, Default)]
pub(super) struct CompanyMap {
    built_for: String,
    at: Option<StdInstant>,
    pub(super) deal_company: BTreeMap<String, String>,
    pub(super) names: BTreeMap<String, Option<String>>,
    /// 取引 ID → 名前・ステージ・作成日（納品管理の取引だけ）。顧客表の「契約中」と最新の案件に使う。
    pub(super) deal_info: BTreeMap<String, DealInfo>,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct DealInfo {
    pub(super) name: Option<String>,
    pub(super) stage_label: Option<String>,
    /// 完了していないステージか（`pipelines::stage_state` の定義）。
    pub(super) active: bool,
    pub(super) created_at: Option<String>,
}

#[derive(Serialize, Debug, PartialEq)]
pub(super) struct HomeRow {
    pub(super) id: String,
    title: Option<String>,
    company: Option<String>,
    media: &'static str,
    recent_apps: Option<i64>,
    prev_apps: Option<i64>,
    recent_cost: Option<i64>,
    latest_week_end: Option<String>,
}
#[derive(Serialize, Debug, PartialEq)]
pub(super) struct Card {
    pub(super) key: &'static str,
    title: &'static str,
    rule: String,
    pub(super) count: usize,
    pub(super) listings: Vec<HomeRow>,
}
#[derive(Serialize, Debug, PartialEq)]
pub(super) struct Customer {
    pub(super) company_id: String,
    pub(super) name: Option<String>,
    /// 納品管理の案件の数（求人が結び付いたもの）。
    pub(super) deals: usize,
    /// そのうち契約中（完了のステージでない）の数。
    pub(super) active_deals: usize,
    /// 作成日がいちばん新しい案件。
    pub(super) latest_deal: Option<DealInfo>,
    pub(super) live_listings: usize,
    /// 掲載中・掲載終了などを合わせた、結び付いた求人の数。
    pub(super) total_listings: usize,
    pub(super) recent_apps: Option<i64>,
    pub(super) prev_apps: Option<i64>,
    pub(super) missing_date: Option<usize>,
    pub(super) recent_cost: Option<i64>,
    /// 応募 1 件あたりの課金（円）。応募が 0 件なら null。
    pub(super) cost_per_app: Option<i64>,
}
#[derive(Serialize, Debug, PartialEq)]
pub(super) struct Home {
    pub(super) missing_date: usize,
    pub(super) unknown_applications: usize,
    pub(super) cards: Vec<Card>,
    pub(super) customers: Vec<Customer>,
    /// 取引に結び付いていない（または事業所が分からない）掲載中の求人の数。
    pub(super) live_without_company: usize,
    pub(super) median_cost_per_app: Option<i64>,
    /// 媒体ごとの実績の時点（「まず見るもの」の数字の時点）。媒体ごとに取込の止まり方が違うため分けて出す。
    pub(super) media_weeks: Vec<MediaWeek>,
}
/// 1 つの媒体の実績の時点。掲載中の求人それぞれの最新の週の終わりのうち、**最も多くの求人がそろっている週**
/// （同数なら新しい方）。最大値だと 1 件だけ新しい求人があっても全体がそろって見え、取込が止まった求人の
/// 多さが分からないため（2026-11-15、HRハッカーの多くは 10/11 のまま、一部だけ 11/08）。
#[derive(Serialize, Debug, PartialEq)]
pub(super) struct MediaWeek {
    /// 画面の呼び名（Indeed / AirWork）。
    pub(super) label: &'static str,
    /// 最新の週が同じ求人が最も多い週の終わり（同数なら新しい方）。実績のある求人が無ければ null。
    pub(super) week_end: Option<String>,
    /// 最新の週がその週の求人の数。
    pub(super) listings: usize,
    /// 最新の週がそれより新しい求人の数。
    pub(super) newer: usize,
    /// 最新の週がそれより古い求人の数。
    pub(super) older: usize,
    /// 実績が 1 週も無い掲載中の求人の数。
    pub(super) no_data: usize,
    /// その媒体の掲載中の求人の数（実績の有無を問わない）。
    pub(super) total: usize,
}
fn media_weeks(live: &[&Listing]) -> Vec<MediaWeek> {
    [("hrh", "Indeed"), ("airwork", "AirWork")]
        .into_iter()
        .map(|(media, label)| {
            let rows: Vec<_> = live.iter().filter(|row| row.media == media).collect();
            let mut by_week: BTreeMap<NaiveDate, usize> = BTreeMap::new();
            for perf in rows.iter().filter_map(|row| row.perf.as_ref()) {
                *by_week.entry(perf.latest_end).or_default() += 1;
            }
            let with_data: usize = by_week.values().sum();
            // 件数が多い週、同数なら新しい週（BTreeMap は古い順なので max_by_key は同数で後＝新しい方）。
            let mode = by_week
                .iter()
                .max_by_key(|(_, n)| **n)
                .map(|(w, n)| (*w, *n));
            let count = |pick: &dyn Fn(&NaiveDate) -> bool| -> usize {
                by_week
                    .iter()
                    .filter(|(w, _)| pick(w))
                    .map(|(_, n)| n)
                    .sum()
            };
            MediaWeek {
                label,
                week_end: mode.map(|(w, _)| w.to_string()),
                listings: mode.map_or(0, |(_, n)| n),
                newer: mode.map_or(0, |(m, _)| count(&|w| *w > m)),
                older: mode.map_or(0, |(m, _)| count(&|w| *w < m)),
                no_data: rows.len() - with_data,
                total: rows.len(),
            }
        })
        .collect()
}

fn is_live(row: &Listing) -> bool {
    row.publication_status.as_deref() == Some("掲載中")
}
fn median(mut values: Vec<i64>) -> Option<i64> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    let mid = values.len() / 2;
    Some(if values.len() % 2 == 1 {
        values[mid]
    } else {
        (values[mid - 1] + values[mid]) / 2
    })
}
/// Prorate each recorded period, requiring exactly one amount for every day.
impl Listing {
    pub(super) fn cost_on(&self, end: NaiveDate) -> Option<i64> {
        let start = end - chrono::Duration::days(27);
        let mut total = 0.0;
        let mut mask = 0_u32;
        for &(a, b, cost) in &self.perf.as_ref()?.costs {
            if a > end || b < start {
                continue;
            }
            if a > b {
                return None;
            }
            let first = (a.max(start) - start).num_days();
            let days = (b.min(end) - a.max(start)).num_days() + 1;
            let bits = ((1_u32 << days) - 1) << first;
            if mask & bits != 0 {
                return None;
            }
            mask |= bits;
            total += cost? * days as f64 / ((b - a).num_days() + 1) as f64;
        }
        (mask == (1 << 28) - 1 && total <= 9_007_199_254_740_991.0).then(|| total.round() as i64)
    }
}
fn cost_per_app(perf: &PerfDigest) -> Option<i64> {
    (perf.recent_apps > 0).then(|| perf.recent_cost / perf.recent_apps)
}

/// 応募の増減の 5 分類は排他的。割合の掛け算は i128 に広げて桁あふれも防ぐ。
fn trend_key(perf: &PerfDigest) -> &'static str {
    application_trend(perf.prev_apps, perf.recent_apps)
}

/// ホームと案件の合算で共用する応募増減の定義。
pub(in crate::handlers::job_copy_live) fn application_trend(
    prev: i64,
    recent: i64,
) -> &'static str {
    let changed = |diff: i64| {
        diff >= TREND_MIN_DIFF
            || i128::from(diff) * 100 >= i128::from(TREND_MIN_PERCENT) * i128::from(prev)
    };
    if prev == 0 && recent == 0 {
        "zero_stay"
    } else if recent == 0 {
        "to_zero"
    } else if recent < prev && changed(prev - recent) {
        "less"
    } else if recent > prev && (prev == 0 || changed(recent - prev)) {
        "more"
    } else {
        "flat"
    }
}

/// ホームと変更求人で共用する判定。応募の分類は1つ、課金・鮮度の印は重複する。
fn classify(row: &Listing, median_cpa: Option<i64>, today: NaiveDate) -> Vec<&'static str> {
    if row.publication_status.is_none() {
        return vec!["unknown"];
    }
    if !is_live(row) {
        return vec!["out_of_scope"];
    }
    let Some(p) = &row.perf else {
        return vec!["unknown"];
    };
    let mut keys = vec![trend_key(p)];
    if p.recent_cost >= COST_FLOOR_YEN
        && match cost_per_app(p) {
            None => true,
            Some(value) => median_cpa.is_some_and(|m| value >= m * COST_PER_APP_TIMES),
        }
    {
        keys.push("costly");
    }
    if (today - p.latest_end).num_days() > STALE_DAYS {
        keys.push("stale");
    }
    keys
}
fn median_cost_per_app<'a>(records: impl Iterator<Item = &'a Listing>) -> Option<i64> {
    median(
        records
            .filter(|row| is_live(row))
            .filter_map(|row| row.perf.as_ref())
            .filter(|perf| perf.recent_cost > 0)
            .filter_map(cost_per_app)
            .collect(),
    )
}
fn card_definitions() -> Vec<(&'static str, &'static str, String)> {
    vec![
        ("zero_stay", "応募がゼロのままの求人", "掲載中で、前の4週も直近4週も応募が0件の求人。直近4週の課金が多い順に表示します。".to_owned()),
        ("to_zero", "応募がゼロになった求人", "掲載中で、前の4週に応募が1件以上あり、直近4週は0件になった求人。".to_owned()),
        ("less", "直近4週の応募が、前の4週より少ない求人", format!("掲載中で、直近4週の応募が1件以上あり、前の4週より{TREND_MIN_DIFF}件以上、または{TREND_MIN_PERCENT}%以上少ない求人。")),
        ("more", "直近4週の応募が、前の4週より多い求人", format!("掲載中で、直近4週の応募が前の4週より{TREND_MIN_DIFF}件以上、または{TREND_MIN_PERCENT}%以上多い求人。前の4週が0件で応募があった求人も含みます。")),
        ("flat", "応募はあるが、前の4週とほぼ同じ求人", format!("掲載中で、直近4週に応募があり、前の4週と同じ件数、または差が{TREND_MIN_DIFF}件未満かつ{TREND_MIN_PERCENT}%未満の求人。")),
        ("costly", "課金が高いまま応募が少ない求人", format!("掲載中で、直近4週の課金が{}以上あり、応募が0件、または応募1件あたりの課金が応募のある求人の中央値の{COST_PER_APP_TIMES}倍以上の求人。", yen_label(COST_FLOOR_YEN))),
        ("stale", "データが止まっている求人", format!("掲載中で、週ごとの実績の最新の週が{STALE_DAYS}日より前に終わっている求人。この間の応募・課金は少なく見えます。")),
    ]
}

/// 要求時に完成済み索引だけを参照する。取得やキャッシュへの書き込みはしない。
pub(super) fn enrich_recent_changes(
    data: &mut Value,
    records: Option<&[&Listing]>,
    today: NaiveDate,
) {
    let Some(rows) = data["report"]["listings"].as_array_mut() else {
        return;
    };
    let Some(records) = records else {
        data["report"]["breakdown"] = json!({"status":"preparing"});
        return;
    };
    let median = median_cost_per_app(records.iter().copied());
    let by_id: BTreeMap<_, _> = records.iter().map(|r| (r.id.as_str(), r)).collect();
    let mut counts = BTreeMap::<&str, usize>::new();
    for row in rows {
        let record = row["id"].as_str().and_then(|id| by_id.get(id));
        let keys = record
            .map(|r| classify(r, median, today))
            .unwrap_or_else(|| vec!["unknown"]);
        for key in &keys {
            *counts.entry(key).or_default() += 1;
        }
        row["classifications"] = json!(keys);
        // 顧客の求人の表（listing_flags.rs）だけが求める、判定に使った数字。直近7日の変更の応答は変えない。
        if row.get("with_perf") == Some(&json!(true)) {
            row["perf"] = record
                .and_then(|r| r.perf.as_ref())
                .map_or(Value::Null, |p| json!({"prev_apps":p.prev_apps,"recent_apps":p.recent_apps,"recent_cost":p.recent_cost,"latest_end":p.latest_end.to_string()}));
            if let Some(object) = row.as_object_mut() {
                object.remove("with_perf");
            }
        }
    }
    let mut definitions = card_definitions();
    definitions.extend([
        (
            "out_of_scope",
            "対象外（掲載終了など）",
            "掲載終了など、ホームのカードの対象に含まれない求人。".to_owned(),
        ),
        (
            "unknown",
            "判定できない",
            "応募・課金や掲載状態の情報がまだなく、分類を判定できない求人。".to_owned(),
        ),
    ]);
    data["report"]["breakdown"] = json!({"status":"ready", "cards": definitions.into_iter().map(|(key, title, rule)|
        json!({"key":key,"title":title,"rule":rule,"count":counts.get(key).copied().unwrap_or(0)})).collect::<Vec<_>>()});
}

#[cfg(test)]
pub(super) fn compute(records: &[Listing], map: &CompanyMap, today: NaiveDate) -> Home {
    compute_on(records, map, today, today)
}

fn compute_on(records: &[Listing], map: &CompanyMap, today: NaiveDate, as_of: NaiveDate) -> Home {
    let company_of = |row: &Listing| -> Option<String> {
        row.deal_ids
            .iter()
            .find_map(|deal| map.deal_company.get(deal))
            .and_then(|id| map.names.get(id).cloned().flatten())
    };
    let live: Vec<&Listing> = records.iter().filter(|row| is_live(row)).collect();
    let median_cpa = median_cost_per_app(records.iter());
    let row_of = |row: &Listing| HomeRow {
        id: row.id.clone(),
        title: row.title.clone(),
        company: company_of(row),
        media: row.media,
        recent_apps: row.perf.as_ref().map(|p| p.recent_apps),
        prev_apps: row.perf.as_ref().map(|p| p.prev_apps),
        recent_cost: row.perf.as_ref().map(|p| p.recent_cost),
        latest_week_end: row.perf.as_ref().map(|p| p.latest_end.to_string()),
    };
    let card = |key, title, rule: String, picked: Vec<&Listing>| Card {
        key,
        title,
        rule,
        count: picked.len(),
        listings: picked
            .iter()
            .take(LIST_CAP)
            .map(|row| row_of(row))
            .collect(),
    };
    let pick = |key: &str| -> Vec<&Listing> {
        let mut picked: Vec<_> = live
            .iter()
            .copied()
            .filter(|row| classify(row, median_cpa, today).contains(&key))
            .collect();
        if key == "zero_stay" {
            picked.sort_by_key(|row| std::cmp::Reverse(row.perf.as_ref().map(|p| p.recent_cost)));
        }
        picked
    };
    let marked = |key| {
        live.iter()
            .copied()
            .filter(|row| classify(row, median_cpa, today).contains(&key))
            .collect()
    };
    let costly: Vec<&Listing> = marked("costly");
    let stale: Vec<&Listing> = marked("stale");
    let cards = card_definitions()
        .into_iter()
        .map(|(key, title, rule)| {
            let picked = match key {
                "costly" => costly.clone(),
                "stale" => stale.clone(),
                _ => pick(key),
            };
            card(key, title, rule, picked)
        })
        .collect();

    #[derive(Default)]
    struct Agg<'a> {
        deals: BTreeSet<String>,
        live: usize,
        total: usize,
        rows: Vec<&'a Listing>,
    }
    let mut by_company: BTreeMap<String, Agg> = BTreeMap::new();
    let mut live_without_company = 0;
    for row in records {
        let companies: BTreeSet<&String> = row
            .deal_ids
            .iter()
            .filter_map(|deal| map.deal_company.get(deal))
            .collect();
        if companies.is_empty() && is_live(row) {
            live_without_company += 1;
        }
        for company in companies {
            let agg = by_company.entry(company.clone()).or_default();
            agg.deals.extend(
                row.deal_ids
                    .iter()
                    .filter(|deal| map.deal_company.get(*deal) == Some(company))
                    .cloned(),
            );
            agg.total += 1;
            if is_live(row) {
                agg.live += 1;
                agg.rows.push(row);
            }
        }
    }
    let mut customers: Vec<Customer> = by_company
        .into_iter()
        .map(|(id, agg)| {
            let infos: Vec<(&String, Option<&DealInfo>)> = agg
                .deals
                .iter()
                .map(|deal| (deal, map.deal_info.get(deal)))
                .collect();
            let active_deals = infos
                .iter()
                .filter(|(_, info)| info.is_none_or(|i| i.active))
                .count();
            // 今の取引: 契約中のうち作成日が最新。契約中が無ければ最新の取引（案件一覧の current と同じ定義）。
            let latest_deal = infos
                .iter()
                .filter_map(|(deal, info)| info.map(|i| (*deal, i)))
                .max_by(|a, b| {
                    a.1.active
                        .cmp(&b.1.active)
                        .then_with(|| a.1.created_at.cmp(&b.1.created_at))
                        .then_with(|| b.0.cmp(a.0))
                })
                .map(|(_, info)| info.clone());
            let apps = super::super::deal_summary::window_counts(
                agg.rows.iter().map(|row| row.applications.as_deref()),
                as_of,
            );
            let cost = (!agg.rows.is_empty())
                .then(|| {
                    agg.rows
                        .iter()
                        .try_fold(0_i64, |sum, row| sum.checked_add(row.cost_on(as_of)?))
                })
                .flatten();
            Customer {
                name: map.names.get(&id).cloned().flatten(),
                company_id: id,
                deals: agg.deals.len(),
                active_deals,
                latest_deal,
                live_listings: agg.live,
                total_listings: agg.total,
                recent_apps: apps.map(|a| a.recent),
                missing_date: apps.map(|a| a.missing_date),
                prev_apps: apps.map(|a| a.previous),
                recent_cost: cost,
                cost_per_app: apps
                    .filter(|a| a.recent > 0)
                    .zip(cost)
                    .map(|(a, c)| (c as f64 / a.recent as f64).round() as i64),
            }
        })
        .collect();
    // 契約中の案件がある顧客を先に、同じなら最新の案件の作成日が新しい順。
    customers.sort_by(|a, b| {
        (b.active_deals > 0)
            .cmp(&(a.active_deals > 0))
            .then_with(|| {
                let created =
                    |c: &Customer| c.latest_deal.as_ref().and_then(|d| d.created_at.clone());
                created(b).cmp(&created(a))
            })
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.company_id.cmp(&b.company_id))
    });
    Home {
        missing_date: live
            .iter()
            .filter_map(|r| r.applications.as_deref())
            .flat_map(|apps| {
                apps.iter()
                    .filter(|(_, date)| date.is_none())
                    .map(|(id, _)| id)
            })
            .collect::<BTreeSet<_>>()
            .len(),
        unknown_applications: live.iter().filter(|r| r.applications.is_none()).count(),
        cards,
        customers,
        live_without_company,
        median_cost_per_app: median_cpa,
        media_weeks: media_weeks(&live),
    }
}

/// 求人は複数の取引のどれかが一致すれば含める。顧客集計には一致した結び付けだけを残す。
fn scoped(
    records: &[Listing],
    map: &CompanyMap,
    snapshot: &owner_todo::Snapshot,
    field: &str,
    owner: Option<&str>,
) -> (Vec<Listing>, CompanyMap) {
    let mut map = map.clone();
    map.deal_company
        .retain(|deal, _| snapshot.matches(deal, field, owner));
    map.deal_info
        .retain(|deal, _| snapshot.matches(deal, field, owner));
    let records = records
        .iter()
        .filter(|row| {
            owner.is_none()
                || row
                    .deal_ids
                    .iter()
                    .any(|deal| snapshot.matches(deal, field, owner))
        })
        .map(|row| {
            let mut row = row.clone();
            row.deal_ids
                .retain(|deal| snapshot.matches(deal, field, owner));
            row
        })
        .collect();
    (records, map)
}

/// Short locks only: HubSpot I/O never holds the company-state lock.
#[derive(Default)]
pub(super) struct CompanyState {
    map: Option<Arc<CompanyMap>>,
    refreshing: bool,
    failed_at: Option<StdInstant>,
}
#[derive(Default)]
pub(super) struct Cache {
    revision: std::sync::atomic::AtomicU64,
    companies: tokio::sync::Mutex<CompanyState>,
    changed: tokio::sync::Notify,
    response: tokio::sync::Mutex<Option<CachedHome>>,
}
struct CachedHome {
    // 索引の本体は握らない (Weak)。Arc で握ると、編集のたびに `Arc::make_mut` が索引全体を
    // 複製し、古い版もここに残っていた。Weak は割り当てを残すだけなので同じ番地が別の索引に
    // 使い回されず、編集 (make_mut で別の割り当てへ移る) や作り直しで一致しなくなる。
    index: std::sync::Weak<Index>,
    company_at: Option<StdInstant>,
    today: NaiveDate,
    body: axum::body::Bytes,
}
const COMPANY_RETRY: Duration = Duration::from_secs(10);

/// Used by both the index worker and requests; reserves the single refresh before spawning.
async fn companies_or_refresh(
    service: &JobReadService,
    index: &Arc<Index>,
) -> Option<Arc<CompanyMap>> {
    let cache = &service.listing_index.home;
    let mut state = cache.companies.lock().await;
    let fresh = state.map.as_ref().is_some_and(|map| {
        map.built_for == index.built_at && map.at.is_some_and(|at| at.elapsed() < COMPANY_TTL)
    });
    if !fresh
        && !state.refreshing
        && !state
            .failed_at
            .is_some_and(|at| at.elapsed() < COMPANY_RETRY)
    {
        state.refreshing = true;
        state.failed_at = None;
        let mut service = service.clone();
        service.hs = service.hs.background();
        let index = index.clone();
        let revision = cache.revision.load(std::sync::atomic::Ordering::SeqCst);
        tokio::spawn(async move {
            let result = fetch_companies(&service, &index).await;
            let cache = &service.listing_index.home;
            let mut state = cache.companies.lock().await;
            // 保存後に対象取引を再読込したら、移動前の先読み結果を採用しない。
            let current = revision == cache.revision.load(std::sync::atomic::Ordering::SeqCst);
            match result {
                Ok(_) if !current => {}
                Ok(map) => {
                    state.map = Some(Arc::new(map));
                    state.failed_at = None;
                }
                Err(_) => {
                    state.failed_at = Some(StdInstant::now());
                    tracing::warn!("job-copy home company refresh failed");
                }
            }
            state.refreshing = false;
            drop(state);
            cache.changed.notify_waiters();
        });
    }
    state.map.clone()
}

/// テスト用: 事業所の対応表をすでに読んだ状態にする（HubSpot を読まない）。
#[cfg(test)]
pub(super) async fn seed_companies(service: &JobReadService, index: &Index, mut map: CompanyMap) {
    map.built_for = index.built_at.clone();
    map.at = Some(StdInstant::now());
    service.listing_index.home.companies.lock().await.map = Some(Arc::new(map));
}

pub(super) async fn prefetch(service: &JobReadService, index: &Arc<Index>) {
    companies_or_refresh(service, index).await;
}

pub(super) async fn load_companies(
    service: &JobReadService,
    index: &Arc<Index>,
) -> Result<Arc<CompanyMap>, ReadError> {
    loop {
        // Register before inspecting state so a fast completion cannot be missed.
        let changed = service.listing_index.home.changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();
        if let Some(map) = companies_or_refresh(service, index).await {
            return Ok(map);
        }
        if service
            .listing_index
            .home
            .companies
            .lock()
            .await
            .failed_at
            .is_some()
        {
            return Err(fail("home_companies_unavailable"));
        }
        changed.await;
    }
}

async fn fetch_companies(service: &JobReadService, index: &Index) -> Result<CompanyMap, ReadError> {
    // メモリ計測: ホームの会社の読み直し 1 回 (取引から会社名までを HubSpot から読む)
    let _task = crate::mem_watch::task("job_copy.home_companies");
    let started = StdInstant::now();
    let stage = StdInstant::now();
    let defs = super::pipelines::load_defs(service).await;
    tracing::info!(
        elapsed_ms = stage.elapsed().as_millis() as u64,
        "job-copy home pipeline definitions"
    );
    let deal_info: BTreeMap<String, DealInfo> = index
        .deals
        .iter()
        .map(|deal| {
            let (stage_label, active) = super::pipelines::stage_state(
                &defs,
                deal.pipeline.as_deref(),
                deal.stage.as_deref(),
            );
            (
                deal.id.clone(),
                DealInfo {
                    name: deal.name.clone(),
                    stage_label,
                    active,
                    created_at: deal.created_at.clone(),
                },
            )
        })
        .collect();
    let deal_ids: Vec<String> = index.deals.iter().map(|d| d.id.clone()).collect();
    let stage = StdInstant::now();
    let related = service
        .association_map("deals", &deal_ids, "companies")
        .await?;
    tracing::info!(
        count = deal_ids.len(),
        elapsed_ms = stage.elapsed().as_millis() as u64,
        "job-copy home company associations"
    );
    // 事業所が 2 つ以上ある取引は、結び付けを決められないので事業所なしとして扱う。
    let deal_company: BTreeMap<String, String> = related
        .into_iter()
        .filter_map(|(deal, companies)| match companies.as_slice() {
            [only] => Some((deal, only.clone())),
            _ => None,
        })
        .collect();
    let wanted: Vec<String> = deal_company
        .values()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let stage = StdInstant::now();
    let names = service
        .batch("companies", &wanted, &["name"])
        .await?
        .into_iter()
        .map(|record| {
            let name = record.value("name").map(str::to_owned);
            (record.id, name)
        })
        .collect();
    tracing::info!(
        count = wanted.len(),
        elapsed_ms = stage.elapsed().as_millis() as u64,
        "job-copy home company names"
    );
    let map = CompanyMap {
        built_for: index.built_at.clone(),
        at: Some(StdInstant::now()),
        deal_company,
        names,
        deal_info,
    };
    tracing::info!(
        count = map.names.len(),
        elapsed_ms = started.elapsed().as_millis() as u64,
        "job-copy home company refresh"
    );
    Ok(map)
}

/// Cache the complete encoded answer: neither scanning nor JSON encoding repeats on a hit.
async fn answer(
    service: &JobReadService,
    index: Arc<Index>,
    today: NaiveDate,
) -> axum::body::Bytes {
    let started = StdInstant::now();
    let (map, companies_ok) = match load_companies(service, &index).await {
        Ok(map) => (map, true),
        Err(_) => (Arc::new(CompanyMap::default()), false),
    };
    tracing::info!(
        elapsed_ms = started.elapsed().as_millis() as u64,
        "job-copy home company wait"
    );
    let mut slot = service.listing_index.home.response.lock().await;
    if let Some(cached) = slot.as_ref() {
        if std::ptr::eq(cached.index.as_ptr(), Arc::as_ptr(&index))
            && cached.company_at == map.at
            && cached.today == today
        {
            return cached.body.clone();
        }
    }
    let stage = StdInstant::now();
    let home = compute_on(&index.records, &map, today, index.as_of(today));
    tracing::info!(
        count = index.records.len(),
        elapsed_ms = stage.elapsed().as_millis() as u64,
        "job-copy home compute"
    );
    let stage = StdInstant::now();
    let body = axum::body::Bytes::from(serde_json::to_vec(&json!({
        "status":"ready", "index_built_at":index.built_at, "today":index.as_of(today).to_string(), "companies_ok":companies_ok,
        "rules": {"trend_min_diff":TREND_MIN_DIFF, "trend_min_percent":TREND_MIN_PERCENT, "cost_floor_yen":COST_FLOOR_YEN, "cost_per_app_times":COST_PER_APP_TIMES, "stale_days":STALE_DAYS, "list_cap":LIST_CAP, "delivery_pipelines":super::pipelines::DELIVERY_PIPELINES.iter().map(|(id, label)| json!({"id":id,"label":label})).collect::<Vec<_>>()},
        "home": home,
    })).expect("home response contains only JSON-safe values"));
    tracing::info!(
        count = body.len(),
        elapsed_ms = stage.elapsed().as_millis() as u64,
        "job-copy home JSON bytes"
    );
    if companies_ok {
        *slot = Some(CachedHome {
            index: Arc::downgrade(&index),
            company_at: map.at,
            today,
            body: body.clone(),
        });
    }
    body
}

/// CRM 保存後、正本から対象取引だけを再読込する。ブラウザーから保存値は受け取らない。
/// HubSpot・永続ストアへの書込は行わない。
pub(in crate::handlers::job_copy_live) async fn refresh_deal(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    AxumPath(id): AxumPath<String>,
) -> Result<impl IntoResponse, ReadError> {
    authorized_user(&state, &access, &session).await?;
    let service = service(&access)?;
    valid_id(&id)?;
    let record = service
        .hs
        .get_object_fresh("deals", &id, owner_todo::DEAL_PROPERTIES)
        .await
        .map_err(client_error)?;
    let pipeline = record.properties.get("pipeline").cloned().flatten();
    if !super::pipelines::is_delivery(pipeline.as_deref()) {
        return Err(ReadError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_pipeline",
        ));
    }
    owner_todo::apply_fresh_deal(
        service,
        Record {
            id: id.clone(),
            properties: record.properties.clone(),
        },
    )
    .await;
    let stage = record.properties.get("dealstage").cloned().flatten();
    let defs = super::pipelines::load_defs(service).await;
    let (stage_label, active) =
        super::pipelines::stage_state(&defs, pipeline.as_deref(), stage.as_deref());
    let mut state = service.listing_index.state.write().await;
    if let Some(index) = state.snapshot.as_mut() {
        if let Some(deal) = Arc::make_mut(index).deals.iter_mut().find(|d| d.id == id) {
            deal.pipeline = pipeline;
            deal.stage = stage;
            deal.assignment = owner_todo::Assignment::from_record(&Record {
                id: id.clone(),
                properties: record.properties.clone(),
            });
        }
    }
    // index → companies の順で更新し、移動前の先読み結果による巻き戻しを防ぐ。
    let mut companies = service.listing_index.home.companies.lock().await;
    service
        .listing_index
        .home
        .revision
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if let Some(map) = companies.map.as_mut() {
        if let Some(info) = Arc::make_mut(map).deal_info.get_mut(&id) {
            info.stage_label = stage_label;
            info.active = active;
        }
    }
    *service.listing_index.home.response.lock().await = None;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(json!({"status":"refreshed"})),
    ))
}

pub(in crate::handlers::job_copy_live) async fn read(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Query(query): Query<owner_todo::OwnerQuery>,
) -> Result<impl IntoResponse, ReadError> {
    let started = StdInstant::now();
    let email = authorized_user(&state, &access, &session).await?;
    query.validate()?;
    let service = service(&access)?;
    let stage = StdInstant::now();
    // Refreshing/failed builds retain the last complete snapshot.
    let cached = service.listing_index.state.read().await;
    let snapshot = cached.snapshot.clone();
    let progress = cached.progress();
    drop(cached);
    tracing::info!(
        elapsed_ms = stage.elapsed().as_millis() as u64,
        "job-copy home index wait"
    );
    let body = match snapshot {
        Some(index) => {
            let today = (chrono::Utc::now() + chrono::Duration::hours(9)).date_naive();
            let work = owner_todo::work_view(service).await;
            let base = answer(service, index.clone(), today).await;
            let mut data: Value = serde_json::from_slice(&base).expect("home JSON");
            if let Some(work_snapshot) = work.snapshot {
                let (owner, _) = work_snapshot.selection(&query, &email);
                if owner.is_some() {
                    let map = load_companies(service, &index).await.unwrap_or_default();
                    let (records, map) = scoped(
                        &index.records,
                        &map,
                        &work_snapshot,
                        query.field(),
                        owner.as_deref(),
                    );
                    data["home"] =
                        serde_json::to_value(compute_on(&records, &map, today, index.as_of(today)))
                            .expect("home values");
                }
                let meetings = super::deal_board::MeetingData::cached().await;
                data["work"] = work_snapshot.report_with_metrics(
                    &query,
                    &email,
                    today,
                    work.failed,
                    &meetings,
                );
                data["work"]["refreshing"] = json!(work.refreshing);
                data["work"]["facts_built_at"] = json!(work.facts_built_at);
                data["work"]["facts_stale"] = json!(work.facts_stale);
                if work.partial {
                    data["work"]["todos_status"] =
                        json!(if work.failed { "failed" } else { "preparing" });
                }
            } else {
                data["work"] = json!({"status":if work.failed {"failed"} else {"preparing"}});
            }
            axum::body::Bytes::from(serde_json::to_vec(&data).expect("home JSON"))
        }
        None => {
            axum::body::Bytes::from(json!({"status":"preparing", "progress":progress}).to_string())
        }
    };
    tracing::info!(
        count = body.len(),
        elapsed_ms = started.elapsed().as_millis() as u64,
        "job-copy home request"
    );
    Ok((
        [
            (header::CACHE_CONTROL, "private, no-store"),
            (header::CONTENT_TYPE, "application/json"),
        ],
        body,
    ))
}

#[cfg(test)]
#[path = "listing_home_tests.rs"]
pub(super) mod tests;

#[cfg(test)]
#[path = "listing_home_loading_tests.rs"]
mod loading_tests;
