//! 「月ごとの応募」（コンサルKPI v2）。月を選ぶと、担当ごと・案件ごとの応募数と掲載求人数を出す。
//!
//! 数え方（2026-12-16 ユーザー決定）:
//! - 応募数 = 取引の応募数（`oubo`、累計）の月ごとの増え方。元は `CS_プロパティ履歴`（月末の値）。
//!   今のコンサルKPI と同じ元で、求人ごとには分かれていない。数え方は立ち上がりの図（`launch_trend`）と同じ:
//!   契約開始の月は 0 から、それ以外は前の月の値から。前の月の値が分からない・値が減った月は数えない（0 にしない）。
//! - 掲載求人数 = その月に 1 日でも掲載していた HRハッカーの求人（案件管理の索引の掲載開始日・掲載終了日）。
//!   AirWork の求人には掲載期間が無いので数えない。開始日が無い・終わった日が分からない求人は「分からない」に数える。
//! - 1 求人あたり = 応募数 ÷ 掲載求人数。掲載求人数が 1 以上で応募数が分かる案件だけで割る。
//!
//! 担当は、その月の末日時点の担当（`CS_担当履歴`）。その日より前の記録が無い取引は、最初の記録の担当にする。
//! （この 2 つの決まりと「1 求人あたり」の割り方は Claude の判断。2026-12-16 時点で未合意）

use std::collections::{BTreeMap, HashMap};

use chrono::{Datelike, NaiveDate};
use serde_json::{json, Value};

use crate::handlers::call_quality::sheets::SheetData;

use super::{deals_of, fill_forward, series_of, ym_of, Deal, Sheets};

/// 選べる月の数（今月を含む）
const MONTHS: usize = 12;

/// HRハッカーの求人 1 件の掲載期間（案件管理の索引から）。
#[derive(Debug, Clone)]
pub struct ListingPeriod {
    pub deal_ids: Vec<String>,
    /// 掲載開始日 `yyyy-MM-dd`
    pub started_on: Option<String>,
    /// 掲載終了日 `yyyy-MM-dd`
    pub ended_on: Option<String>,
    /// いまも掲載中（または掲載前）。終了日が無くても終わっていない
    pub live: bool,
}

fn prev_month(m: &str) -> Option<String> {
    let (y, mo) = ym_of(m)?;
    Some(if mo == 1 {
        format!("{:04}-12", y - 1)
    } else {
        format!("{y:04}-{:02}", mo - 1)
    })
}

/// 今月から遡って `MONTHS` か月（新しい順）
fn month_list(today: NaiveDate) -> Vec<String> {
    let mut out = vec![format!("{:04}-{:02}", today.year(), today.month())];
    while out.len() < MONTHS {
        let p = prev_month(out.last().expect("月")).expect("月");
        out.push(p);
    }
    out
}

/// 月の応募数が数えられなかった理由
#[derive(Debug, Clone, Copy, PartialEq)]
enum AppsGap {
    /// 応募数の記録が 1 つも無い
    NoRecord,
    /// その月か前の月の値が分からない（記録が始まったのが後）
    Unknown,
    /// 前の月より減った（入力の直し）
    Decrease,
}

impl AppsGap {
    fn label(self) -> &'static str {
        match self {
            AppsGap::NoRecord => "応募数の記録なし",
            AppsGap::Unknown => "前の月の値が分からない",
            AppsGap::Decrease => "前の月より減った",
        }
    }
}

/// 取引のその月の応募数（累計の増え方）
fn apps_in_month(d: &Deal, pts: Option<&Vec<(String, f64)>>, month: &str) -> Result<f64, AppsGap> {
    let pts = match pts {
        Some(p) if !p.is_empty() => p,
        _ => return Err(AppsGap::NoRecord),
    };
    let filled = fill_forward(pts, month);
    let at = |m: &str| filled.iter().find(|x| x.month == m).map(|x| x.v);
    let cur = at(month).ok_or(AppsGap::Unknown)?;
    let base = if d.contract_start_date.get(..7) == Some(month) {
        Some(0.0)
    } else {
        prev_month(month).and_then(|p| at(&p))
    };
    let base = base.ok_or(AppsGap::Unknown)?;
    let delta = cur - base;
    if delta < 0.0 {
        return Err(AppsGap::Decrease);
    }
    Ok(delta)
}

/// その日（`yyyy-MM-dd` 以前で最新）の担当。それより前の記録が無ければ最初の記録の担当。
fn consultant_at(owner_hist: &SheetData, until: &str) -> HashMap<String, (String, bool)> {
    // deal → (その日以前で最新の (日付, 担当, 退職), 最初の (日付, 担当, 退職))
    type Rec = (String, String, bool);
    let mut best: HashMap<String, (Option<Rec>, Rec)> = HashMap::new();
    for row in &owner_hist.rows {
        let deal = owner_hist.get(row, "deal_id");
        let owner = owner_hist.get(row, "owner").trim();
        let date = owner_hist.get(row, "date").get(..10).unwrap_or("");
        if deal.is_empty() || owner.is_empty() || date.is_empty() {
            continue;
        }
        let retired = super::flag_true(owner_hist.get(row, "retired"));
        let rec = (date.to_string(), owner.to_string(), retired);
        let e = best
            .entry(deal.to_string())
            .or_insert_with(|| (None, rec.clone()));
        if rec.0 < e.1 .0 {
            e.1 = rec.clone();
        }
        if rec.0.as_str() <= until && e.0.as_ref().is_none_or(|b| rec.0 >= b.0) {
            e.0 = Some(rec);
        }
    }
    best.into_iter()
        .map(|(deal, (at, first))| {
            let (_, o, r) = at.unwrap_or(first);
            (deal, (o, r))
        })
        .collect()
}

#[derive(Default)]
struct ListingCount {
    /// その月に 1 日でも掲載していた
    n: usize,
    /// 掲載したか分からない（開始日が無い・終わった日が分からない）
    unknown: usize,
}

/// 取引ごとの、その月の HRハッカーの掲載求人数
fn listings_in_month(periods: &[ListingPeriod], month: &str) -> HashMap<String, ListingCount> {
    let first = format!("{month}-01");
    let last = format!("{month}-31");
    let mut out: HashMap<String, ListingCount> = HashMap::new();
    for p in periods {
        // 数える = true、分からない = false、掲載していない = None
        let counted: Option<bool> = match p.started_on.as_deref() {
            None => Some(false),
            Some(s) if s > last.as_str() => None,
            Some(s) => match p.ended_on.as_deref() {
                Some(e) if e < first.as_str() => None,
                Some(_) => Some(true),
                None if p.live => Some(true),
                // 終わっているが終わった日が無い: 開始した月だけは掲載していたと分かる
                None if s >= first.as_str() => Some(true),
                None => Some(false),
            },
        };
        let Some(counted) = counted else { continue };
        let mut seen: Vec<&str> = Vec::new();
        for id in &p.deal_ids {
            if seen.contains(&id.as_str()) {
                continue;
            }
            seen.push(id);
            let c = out.entry(id.clone()).or_default();
            if counted {
                c.n += 1;
            } else {
                c.unknown += 1;
            }
        }
    }
    out
}

#[derive(Default)]
struct Sum {
    deals: usize,
    apps: f64,
    apps_known: usize,
    hrh: usize,
    hrh_unknown: usize,
    /// 1 求人あたりの分子・分母（掲載求人数が 1 以上で応募数が分かる案件）
    ratio_apps: f64,
    ratio_hrh: usize,
    ratio_deals: usize,
}

impl Sum {
    fn add(&mut self, apps: Option<f64>, hrh: Option<&ListingCount>) {
        self.deals += 1;
        if let Some(a) = apps {
            self.apps += a;
            self.apps_known += 1;
        }
        if let Some(h) = hrh {
            self.hrh += h.n;
            self.hrh_unknown += h.unknown;
            if let (Some(a), true) = (apps, h.n > 0) {
                self.ratio_apps += a;
                self.ratio_hrh += h.n;
                self.ratio_deals += 1;
            }
        }
    }

    fn json(&self, listings_ready: bool) -> Value {
        json!({
            "deals": self.deals,
            "apps": self.apps,
            "apps_known": self.apps_known,
            "hrh": if listings_ready { json!(self.hrh) } else { Value::Null },
            "hrh_unknown": self.hrh_unknown,
            "per_listing": if listings_ready && self.ratio_hrh > 0 {
                json!(self.ratio_apps / self.ratio_hrh as f64)
            } else {
                Value::Null
            },
            "ratio_deals": self.ratio_deals,
        })
    }
}

/// `month` が選べる月でなければ先月（今月が 1 番目なので 2 番目）。
pub fn build_monthly_apps(
    sheets: &Sheets,
    today: NaiveDate,
    month: Option<&str>,
    periods: Option<&[ListingPeriod]>,
) -> Value {
    let months = month_list(today);
    let month = month
        .filter(|m| months.iter().any(|x| x == m))
        .map(str::to_string)
        .unwrap_or_else(|| months[1].clone());
    let partial = month == months[0];
    let until = if partial {
        today.to_string()
    } else {
        format!("{month}-31")
    };
    let deals = deals_of(&sheets.deal);
    let series = series_of(&sheets.history);
    let owners = consultant_at(&sheets.owner_hist, &until);
    let hrh = periods.map(|p| listings_in_month(p, &month));
    let listings_ready = hrh.is_some();

    let mut n_no_start = 0usize;
    let mut gaps: BTreeMap<&'static str, usize> = BTreeMap::new();
    // 担当 → (退職, 合計, 行)
    let mut by_member: BTreeMap<String, (bool, Sum, Vec<Value>)> = BTreeMap::new();
    let mut total = Sum::default();
    for d in &deals {
        let Some(start) = d
            .contract_start_date
            .get(..7)
            .filter(|m| ym_of(m).is_some())
        else {
            n_no_start += 1;
            continue;
        };
        if start > month.as_str() {
            continue;
        }
        if d.manryou_month().is_some_and(|m| m < month.as_str()) {
            continue;
        }
        let apps = apps_in_month(d, series.get(&(d.id.clone(), "oubo".to_string())), &month);
        if let Err(g) = apps {
            *gaps.entry(g.label()).or_default() += 1;
        }
        let apps = apps.ok();
        let h = hrh.as_ref().map(|m| m.get(&d.id));
        let empty = ListingCount::default();
        let h = h.map(|x| x.unwrap_or(&empty));
        let (owner, retired) = owners
            .get(&d.id)
            .cloned()
            .unwrap_or_else(|| ("担当なし".to_string(), false));
        let e = by_member
            .entry(owner.clone())
            .or_insert_with(|| (retired, Sum::default(), Vec::new()));
        e.1.add(apps, h);
        total.add(apps, h);
        e.2.push(json!({
            "deal_id": d.id,
            "name": d.name,
            "start": d.contract_start_date.get(..10),
            "expiry": d.contract_expiration_date.get(..10),
            "apps": apps,
            "apps_gap": match &apps { Some(_) => Value::Null, None => json!(
                apps_in_month(d, series.get(&(d.id.clone(), "oubo".to_string())), &month)
                    .err().map(AppsGap::label)) },
            "hrh": h.map(|x| x.n),
            "hrh_unknown": h.map(|x| x.unknown).unwrap_or(0),
            "per_listing": match (apps, h) {
                (Some(a), Some(x)) if x.n > 0 => json!(a / x.n as f64),
                _ => Value::Null,
            },
        }));
    }
    let mut members: Vec<Value> = by_member
        .into_iter()
        .map(|(name, (retired, sum, mut rows))| {
            rows.sort_by(|a, b| {
                let k = |v: &Value| v["apps"].as_f64().unwrap_or(-1.0);
                k(b).total_cmp(&k(a))
            });
            let mut v = sum.json(listings_ready);
            v["name"] = json!(name);
            v["retired"] = json!(retired);
            v["deals_rows"] = json!(rows);
            v
        })
        .collect();
    members.sort_by(|a, b| {
        b["apps"]
            .as_f64()
            .unwrap_or(0.0)
            .total_cmp(&a["apps"].as_f64().unwrap_or(0.0))
            .then_with(|| a["name"].as_str().cmp(&b["name"].as_str()))
    });
    json!({
        "meta": {
            "month": month,
            "months": months,
            "partial": partial,
            "listings_ready": listings_ready,
        },
        "total": total.json(listings_ready),
        "members": members,
        "gaps": gaps.into_iter().map(|(k, n)| json!({"label": k, "n": n})).collect::<Vec<_>>(),
        "n_no_start": n_no_start,
    })
}
