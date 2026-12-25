//! 人の予定入力とは独立した、事実から消長する要対応。
use super::owner_todo::{date, WorkDeal, ENDED_STAGES};
use super::*;
use chrono::NaiveDate;

// ユーザー決定 2026-10-16。判定に使う閾値の正本。
pub(super) const EXPIRATION_DAYS: i64 = 60;
/// 接触が空いている: 最後の接触からこの日数を**超えた**とき（31日以上）。危ない案件の名札
/// 「接触が30日を超えて空いている」（`cs_dashboard::routes`、`days_since > 30`）と同じ境目にする。
pub(super) const CONTACT_GAP_DAYS: i64 = 30;
/// 接触の記録が無いと言うのは、契約開始からこの日数が過ぎてから（立ち上がり直後は言わない）。
const NO_CONTACT_START_DAYS: i64 = 30;
/// 契約開始から `NO_CONTACT_START_DAYS` 日が過ぎたか（開始日が空なら false）。
/// 「接触の記録が無い」の印と、案件一覧の「応募ゼロの案件」から立ち上がり直後の案件を外すときに使う。
pub(super) fn no_contact_due(start: Option<NaiveDate>, today: NaiveDate) -> bool {
    start.is_some_and(|start| (today - start).num_days() >= NO_CONTACT_START_DAYS)
}
const APPLICATION_DAYS: i64 = 14;
const FIRST_CONTRACT_TARGETS: [(i64, usize); 2] = [(30, 5), (60, 10)];

#[derive(Clone, Default, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub(super) struct Facts {
    #[serde(default)]
    pub(super) selections: Option<BTreeMap<String, BTreeMap<String, Vec<String>>>>,
    pub(super) live: usize,
    pub(super) unknown_dates: usize,
    // 既存の期間集計用の日付と、取引をまたぐ重複排除用の応募 ID。
    pub(super) application_days: BTreeMap<String, Option<NaiveDate>>,
    pub(super) days: Vec<NaiveDate>,
    // 取引に付いた求人票の数（掲載の有無を問わない）。古い保存データでは不明。
    #[serde(default)]
    pub(super) listings: Option<usize>,
    // 求人ごとの累計の要約（週ごとの応募のグラフの比べる線用）。古い保存データでは無い。
    #[serde(default)]
    pub(super) curves: Option<Vec<super::weekly_benchmark::ListingCurve>>,
}

/// 求人票が付いているのに、全期間で応募が 1 件も無い取引。
/// 応募日が分からない応募も応募として数えるため、日付の欠けで 0 件扱いにならない。
pub(super) fn zero_applicants(facts: Option<&Facts>) -> bool {
    facts.is_some_and(|f| {
        f.listings.is_some_and(|n| n >= 1) && f.days.is_empty() && f.unknown_dates == 0
    })
}

/// #244 と案件一覧で共用する初回契約の判定。
/// 初回契約 = 取引の「売上回数」（number_of_sales）が 1（2026-11-10 ユーザー決定。コンサルKPIと同じ。
/// 前は契約種別 contract_type が「新規契約」で見ていた）。空欄・数値でない値は初回契約にしない。
pub(super) fn is_first_contract(record: &Record) -> bool {
    record
        .value("number_of_sales")
        .and_then(|v| v.trim().parse::<f64>().ok())
        == Some(1.0)
}

/// 契約の回数（売上回数 number_of_sales）。1 以上の整数だけ。空欄・数値でない値・小数は出さない。
/// 1 のときは `is_first_contract` と必ず一致する。
pub(super) fn contract_count(record: &Record) -> Option<i64> {
    let n = record
        .value("number_of_sales")
        .and_then(|v| v.trim().parse::<f64>().ok())?;
    (n.is_finite() && n >= 1.0 && n.fract() == 0.0 && n < 1e6).then_some(n as i64)
}

/// 再契約か。契約種別（contract_type）の値に「再契約」を含むとき（「再契約」「FS - 再契約」「CS - 再契約」）。
pub(super) fn is_recontract(record: &Record) -> bool {
    record
        .value("contract_type")
        .is_some_and(|v| v.contains("再契約"))
}

#[derive(Serialize, Deserialize, ts_rs::TS)]
pub(super) struct Launch {
    start: Option<String>,
    #[ts(type = "number | null")]
    elapsed: Option<i64>,
    #[ts(type = "'warming' | 'on_track' | 'below' | 'no_listings' | 'unavailable'")]
    status: String,
    #[ts(type = "number | null")]
    total: Option<usize>,
    #[ts(type = "number | null")]
    remaining: Option<usize>,
    first: Option<String>,
    #[ts(type = "number | null")]
    first_day: Option<i64>,
    #[ts(type = "number[] | null")]
    weeks: Option<Vec<usize>>,
    #[ts(type = "number | null")]
    live: Option<usize>,
}

pub(super) fn launch(record: &Record, facts: Option<&Facts>, today: NaiveDate) -> Launch {
    let start = record.value("contract_start_date").and_then(date);
    let elapsed = start.map(|d| (today - d).num_days());
    let mut result = Launch {
        start: start.map(|d| d.to_string()),
        elapsed,
        status: "unavailable".into(),
        total: None,
        remaining: None,
        first: None,
        first_day: None,
        weeks: None,
        live: facts.map(|f| f.live),
    };
    if let (Some(start), Some(age), Some(facts)) = (start, elapsed, facts) {
        if facts.unknown_dates > 0 {
            return result;
        }
        // 求人票が 1 件も付いていない案件は、応募が少ないのではなく数える求人が無い（「目安より少ない」に入れない）。
        if facts.listings == Some(0) {
            result.status = "no_listings".into();
            return result;
        }
        let days: Vec<_> = facts
            .days
            .iter()
            .filter(|d| **d >= start && **d <= today)
            .collect();
        let total = days.len();
        let target = FIRST_CONTRACT_TARGETS
            .iter()
            .rev()
            .find(|(min, _)| age >= *min)
            .map(|(_, n)| *n);
        result.status = match target {
            None => "warming",
            Some(n) if total >= n => "on_track",
            Some(_) => "below",
        }
        .into();
        result.total = Some(total);
        result.remaining = target.map(|n| n.saturating_sub(total));
        let first = days.iter().min().copied();
        result.first = first.map(|d| d.to_string());
        result.first_day = first.map(|d| (*d - start).num_days() + 1);
        let mut weeks = vec![
            0;
            if age < 0 {
                0
            } else {
                ((age / 7 + 1) as usize).min(8)
            }
        ];
        for day in days {
            let week = (*day - start).num_days() as usize / 7;
            if let Some(n) = weeks.get_mut(week) {
                *n += 1;
            }
        }
        result.weeks = Some(weeks);
    }
    result
}

/// 最後の接触。接触 = MTG または60秒超の通話（メールは数えない。危ない案件・コンサルKPIと同じ
/// `cs_dashboard::contacts_by_deal`）。HubSpot の `notes_last_contacted` はメールを含むので使わない。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Contact {
    /// 接触の記録を集めていない取引（請負契約）か、記録をまだ読めていない。印を立てない。
    Unknown,
    /// 最後の接触日。記録が無ければ `None`。
    Last(Option<NaiveDate>),
}

pub(super) fn reasons(
    deal: &WorkDeal,
    facts: Option<&Facts>,
    contact: Contact,
    today: NaiveDate,
) -> Vec<Value> {
    if !listings::is_delivery(deal.record.value("pipeline"))
        || ENDED_STAGES.contains(&deal.record.value("dealstage").unwrap_or(""))
    {
        return vec![];
    }
    let mut reasons = vec![];
    let mut add = |kind: &str, text: String| reasons.push(json!({"kind":kind,"text":text}));
    if let Some(days) = deal
        .assignment
        .contract_expiration_date
        .as_deref()
        .and_then(date)
        .map(|d| (d - today).num_days())
        .filter(|d| (0..=EXPIRATION_DAYS).contains(d))
    {
        add("expiration", format!("満了まで {days} 日"));
    }
    // 満了日を過ぎたのに終了していないステージにいる取引。ステージの直しは HubSpot で行う。
    if let Some(days) = deal
        .assignment
        .contract_expiration_date
        .as_deref()
        .and_then(date)
        .map(|d| (today - d).num_days())
        .filter(|d| *d > 0)
    {
        add("expired", format!("満了日から {days} 日が過ぎている"));
    }
    let start = deal.record.value("contract_start_date").and_then(date);
    let elapsed = start.map(|d| (today - d).num_days());
    match contact {
        Contact::Last(Some(last)) if (today - last).num_days() > CONTACT_GAP_DAYS => add(
            "contact",
            format!("最後の接触から {} 日", (today - last).num_days()),
        ),
        Contact::Last(None) if no_contact_due(start, today) => {
            add("contact", "接触の記録が無い".into())
        }
        _ => {}
    }
    if let (Some(days), Some(facts)) = (elapsed, facts) {
        // 直近14暦日 = 今日とその前の13日。未来の応募は含めない。
        let recent = facts
            .days
            .iter()
            .filter(|d| (0..APPLICATION_DAYS).contains(&(today - **d).num_days()))
            .count();
        if days >= APPLICATION_DAYS && facts.live > 0 && facts.unknown_dates == 0 && recent == 0 {
            add(
                "stalled",
                format!(
                    "直近{APPLICATION_DAYS}日の応募 0 件（掲載中の求人 {} 件）",
                    facts.live
                ),
            );
        }
        let launch = launch(&deal.record, Some(facts), today);
        // 求人票が 1 件も付いていないと分かっている案件（note の記事作成など）は、応募を数えられないので付けない。
        if is_first_contract(&deal.record) && launch.status == "below" && facts.listings != Some(0)
        {
            let total = launch.total.unwrap_or(0);
            add(
                "first_contract",
                format!("初回契約・開始から {days} 日で応募 {total} 件"),
            );
        }
    }
    reasons
}

/// 案件一覧の直近4週・前の4週を数える取引。終了した取引は、満了日が前の4週の始まり以降のものだけ。
pub(super) fn eligible(deal: &WorkDeal, today: NaiveDate) -> bool {
    let stage = deal.record.value("dealstage").unwrap_or("");
    listings::is_delivery(deal.record.value("pipeline"))
        // 紹介料・オプション契約（求人追加・一次対応など）は案件一覧にもやることにも出さないので、応募も読まない。
        && !crate::handlers::cs_dashboard::is_excluded_deal(
            deal.record.value("dealname").unwrap_or(""),
            stage,
        )
        && (!ENDED_STAGES.contains(&stage)
            || deal
                .record
                .value("contract_expiration_date")
                .and_then(date)
                .is_some_and(|end| (today - end).num_days() < 56))
}

pub(super) async fn fetch(
    service: &JobReadService,
    deals: &BTreeMap<String, WorkDeal>,
) -> Result<BTreeMap<String, Facts>, ReadError> {
    let started = std::time::Instant::now();
    // 契約開始日のない取引と、最近終わった取引も、案件一覧の集計に含める。
    let today = super::owner_todo::today(chrono::Utc::now());
    let ids: Vec<_> = deals
        .iter()
        .filter(|(_, d)| eligible(d, today))
        .map(|(id, _)| id.clone())
        .collect();
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let relations = service.association_map("deals", &ids, "0-420").await?;
    let listing_ids: Vec<_> = relations
        .values()
        .flatten()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    tracing::info!(
        stage = "deal_listings",
        count = ids.len(),
        related = listing_ids.len(),
        elapsed_ms = started.elapsed().as_millis() as u64,
        "job-copy todo facts stage"
    );
    let phase = std::time::Instant::now();
    let (live, metas) = listings::todo_publications(service, &listing_ids).await?;
    tracing::info!(
        stage = "publications",
        count = listing_ids.len(),
        elapsed_ms = phase.elapsed().as_millis() as u64,
        "job-copy todo facts stage"
    );
    let phase = std::time::Instant::now();
    let applications = service
        .association_map("0-420", &listing_ids, "0-421")
        .await?;
    let ids: Vec<_> = applications
        .values()
        .flatten()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    tracing::info!(
        stage = "listing_applications",
        count = listing_ids.len(),
        related = ids.len(),
        elapsed_ms = phase.elapsed().as_millis() as u64,
        "job-copy todo facts stage"
    );
    let phase = std::time::Instant::now();
    let properties: Vec<_> = super::deal_summary::DATE_PROPERTIES
        .into_iter()
        .chain(super::apply_reasons::SELECT_PROPERTIES)
        .chain(super::deal_summary::IDENTITY_PROPERTIES)
        .collect();
    let records = service.batch("0-421", &ids, &properties).await?;
    // 同じ求人への同じ人の 2 件目以降は数えない（求人ごとに見分ける）。
    let applications = without_repeats(applications, &records);
    let selections = records
        .iter()
        .filter_map(|r| {
            let values: BTreeMap<_, _> = super::apply_reasons::SELECT_PROPERTIES
                .into_iter()
                .filter_map(|property| {
                    let values: Vec<_> = r
                        .value(property)
                        .unwrap_or("")
                        .split(';')
                        .map(str::trim)
                        .filter(|v| !v.is_empty() && !super::apply_reasons::is_unset(v, None))
                        .map(|v| {
                            applicant_reasons::mask_personal_details(v)
                                .chars()
                                .take(applicant_reasons::MAX_VALUE_CHARS)
                                .collect::<String>()
                        })
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect();
                    (!values.is_empty()).then(|| (property.to_owned(), values))
                })
                .collect();
            (!values.is_empty()).then(|| (r.id.clone(), values))
        })
        .collect();
    let dates: BTreeMap<_, _> = records
        .into_iter()
        .map(|r| {
            (
                r.id.clone(),
                r.application_day()
                    .map(|(day, _)| day)
                    .as_deref()
                    .and_then(date),
            )
        })
        .collect();
    tracing::info!(
        stage = "application_dates",
        count = ids.len(),
        elapsed_ms = phase.elapsed().as_millis() as u64,
        "job-copy todo facts stage"
    );
    Ok(assemble(
        relations,
        &applications,
        &dates,
        &live,
        &selections,
        &metas,
        today,
    ))
}

/// 求人ごとの応募から、同じ人の 2 件目以降を除く。
fn without_repeats(
    applications: BTreeMap<String, Vec<String>>,
    records: &[Record],
) -> BTreeMap<String, Vec<String>> {
    let by_id: BTreeMap<&str, &Record> = records.iter().map(|r| (r.id.as_str(), r)).collect();
    applications
        .into_iter()
        .map(|(listing, apps)| {
            let rows: Vec<Record> = apps
                .iter()
                .filter_map(|id| by_id.get(id.as_str()).map(|r| (*r).clone()))
                .collect();
            let repeats = super::deal_summary::repeat_applications(&rows);
            let kept = apps
                .into_iter()
                .filter(|id| !repeats.contains(id))
                .collect();
            (listing, kept)
        })
        .collect()
}

fn assemble(
    relations: BTreeMap<String, Vec<String>>,
    applications: &BTreeMap<String, Vec<String>>,
    dates: &BTreeMap<String, Option<NaiveDate>>,
    live: &BTreeSet<String>,
    selections: &BTreeMap<String, BTreeMap<String, Vec<String>>>,
    metas: &BTreeMap<String, super::weekly_benchmark::ListingMeta>,
    today: NaiveDate,
) -> BTreeMap<String, Facts> {
    relations
        .into_iter()
        .map(|(deal, listings)| {
            let apps: BTreeSet<_> = listings
                .iter()
                .flat_map(|id| applications.get(id).into_iter().flatten())
                .collect();
            let facts = Facts {
                selections: Some(
                    apps.iter()
                        .filter_map(|id| selections.get(*id).map(|v| ((*id).clone(), v.clone())))
                        .collect(),
                ),
                application_days: apps
                    .iter()
                    .map(|id| ((*id).clone(), dates.get(*id).copied().flatten()))
                    .collect(),
                unknown_dates: apps
                    .iter()
                    .filter(|id| dates.get(**id).copied().flatten().is_none())
                    .count(),
                live: listings.iter().filter(|id| live.contains(*id)).count(),
                listings: Some(listings.len()),
                curves: Some(
                    listings
                        .iter()
                        .filter_map(|id| {
                            let days: Vec<NaiveDate> = applications
                                .get(id)
                                .into_iter()
                                .flatten()
                                .filter_map(|app| dates.get(app).copied().flatten())
                                .collect();
                            super::weekly_benchmark::curve(id, metas.get(id)?, &days, today)
                        })
                        .collect(),
                ),
                days: apps
                    .into_iter()
                    .filter_map(|id| dates.get(id).copied().flatten())
                    .collect(),
            };
            (deal, facts)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::owner_todo::Assignment;
    use super::*;
    fn day(s: &str) -> NaiveDate {
        date(s).unwrap()
    }
    fn deal(age: i64, contact: Option<&str>, expiration: i64) -> WorkDeal {
        let today = day("2026-10-16");
        let record = Record {
            id: "1".into(),
            properties: [
                ("pipeline", Some("21596025".into())),
                ("dealstage", Some("open".into())),
                (
                    "contract_start_date",
                    Some((today - chrono::Duration::days(age)).to_string()),
                ),
                (
                    "contract_expiration_date",
                    Some((today + chrono::Duration::days(expiration)).to_string()),
                ),
                ("number_of_sales", Some("1".into())),
                (TEST_CONTACT, contact.map(str::to_owned)),
            ]
            .into_iter()
            .map(|(k, v)| (k.into(), v))
            .collect(),
        };
        WorkDeal {
            assignment: Assignment::from_record(&record),
            record,
        }
    }
    /// テストの取引に持たせる最後の接触日の置き場所（HubSpot の項目ではない）。
    /// 本番は記録（MTG か60秒超の通話）から `Contact` を作って渡す。
    const TEST_CONTACT: &str = "test_last_contact";
    fn test_contact(d: &WorkDeal) -> Contact {
        Contact::Last(d.record.value(TEST_CONTACT).and_then(date))
    }
    fn kinds(d: &WorkDeal, f: &Facts) -> Vec<String> {
        reasons(d, Some(f), test_contact(d), day("2026-10-16"))
            .iter()
            .map(|v| v["kind"].as_str().unwrap().into())
            .collect()
    }
    #[test]
    fn facts_cover_delivery_deals_without_start_and_recently_ended() {
        let today = day("2026-11-09");
        let mut d = deal(1, None, 90);
        d.record.properties.remove("contract_start_date");
        assert!(eligible(&d, today));
        d.record
            .properties
            .insert("dealstage".into(), Some(ENDED_STAGES[0].into()));
        for (end, expected) in [("2026-09-15", true), ("2026-09-14", false)] {
            d.record
                .properties
                .insert("contract_expiration_date".into(), Some(end.into()));
            assert_eq!(eligible(&d, today), expected, "{end}");
        }
        d.record.properties.remove("contract_expiration_date");
        assert!(!eligible(&d, today));
        let mut referral = deal(1, None, 90);
        referral
            .record
            .properties
            .insert("dealname".into(), Some("紹介料_架空の会社".into()));
        assert!(!eligible(&referral, today));
        d.record
            .properties
            .insert("dealstage".into(), Some("other".into()));
        d.record
            .properties
            .insert("pipeline".into(), Some("unrelated".into()));
        assert!(!eligible(&d, today));
    }
    #[test]
    fn launch_boundaries_unknown_dates_and_shared_contract_filter() {
        let today = day("2026-10-16");
        for (age, count, status, remaining) in [
            (29, 4, "warming", None),
            (30, 4, "below", Some(1)),
            (30, 5, "on_track", Some(0)),
            (59, 4, "below", Some(1)),
            (59, 5, "on_track", Some(0)),
            (60, 9, "below", Some(1)),
            (60, 10, "on_track", Some(0)),
        ] {
            let d = deal(age, None, 90);
            let mut facts = Facts {
                selections: None,
                application_days: BTreeMap::new(),
                live: 2,
                unknown_dates: 0,
                listings: None,
                curves: None,
                days: vec![today; count],
            };
            facts.days.push(today - chrono::Duration::days(age + 1));
            facts.days.push(today + chrono::Duration::days(1));
            let result = launch(&d.record, Some(&facts), today);
            assert_eq!(
                (result.status.as_str(), result.total, result.remaining),
                (status, Some(count), remaining)
            );
            assert!(is_first_contract(&d.record));
            facts.unknown_dates = 1;
            let result = launch(&d.record, Some(&facts), today);
            assert_eq!(
                (result.status.as_str(), result.total, result.weeks),
                ("unavailable", None, None)
            );
            assert!(!kinds(&d, &facts).contains(&"first_contract".into()));
            assert_eq!(launch(&d.record, None, today).total, None);
        }
        let mut d = deal(60, None, 90);
        // 売上回数が 1 以外・空・数値でないものは初回契約にしない。契約種別は見ない
        d.record
            .properties
            .insert("contract_type".into(), Some("新規契約".into()));
        for value in ["2", "0", "", "一"] {
            d.record
                .properties
                .insert("number_of_sales".into(), Some(value.into()));
            assert!(!is_first_contract(&d.record), "{value}");
        }
        d.record.properties.remove("number_of_sales");
        assert!(!is_first_contract(&d.record));
        for value in ["1", " 1 ", "1.0"] {
            d.record
                .properties
                .insert("number_of_sales".into(), Some(value.into()));
            assert!(is_first_contract(&d.record), "{value}");
        }
        d.record.properties.remove("contract_start_date");
        assert_eq!(
            launch(&d.record, Some(&Facts::default()), today).status,
            "unavailable"
        );
    }

    #[test]
    fn launch_jst_first_day_and_eight_seven_day_weeks() {
        let today = day("2026-10-16");
        let d = deal(14, None, 90);
        let start = today - chrono::Duration::days(14);
        let parse = |value| {
            super::super::deal_summary::jst_day(value)
                .and_then(|s| date(&s))
                .unwrap()
        };
        let facts = Facts {
            selections: None,
            application_days: BTreeMap::new(),
            live: 3,
            unknown_dates: 0,
            listings: None,
            curves: None,
            days: vec![
                parse("2026-10-01T14:59:59Z"),
                parse("2026-10-01T15:00:00Z"),
                start + chrono::Duration::days(6),
                start + chrono::Duration::days(7),
                start + chrono::Duration::days(13),
                start + chrono::Duration::days(14),
            ],
        };
        let result = launch(&d.record, Some(&facts), today);
        assert_eq!(result.total, Some(5));
        assert_eq!(result.first, Some(start.to_string()));
        assert_eq!(result.first_day, Some(1));
        assert_eq!(result.weeks, Some(vec![2, 2, 1]));
        assert_eq!(
            launch(&deal(6, None, 90).record, Some(&Facts::default()), today).weeks,
            Some(vec![0])
        );
        let d = deal(60, None, 90);
        let start = today - chrono::Duration::days(60);
        let facts = Facts {
            days: vec![
                start + chrono::Duration::days(55),
                start + chrono::Duration::days(56),
            ],
            ..Facts::default()
        };
        let result = launch(&d.record, Some(&facts), today);
        assert_eq!(result.total, Some(2));
        assert_eq!(result.weeks, Some(vec![0, 0, 0, 0, 0, 0, 0, 1]));
    }

    #[test]
    fn the_same_person_on_one_listing_is_counted_once_in_deal_facts() {
        let rec = |id: &str, day: &str, phone: &str| Record {
            id: id.into(),
            properties: BTreeMap::from([
                ("yingmuri".into(), Some(day.into())),
                ("denwabangou".into(), Some(phone.into())),
            ]),
        };
        let records = vec![
            rec("100", "2026-11-02", "090-0000-1111"),
            rec("200", "2026-11-05", "09000001111"),
            rec("300", "2026-11-03", "080-0000-2222"),
            // 別の求人への同じ人の応募は数える（求人ごとに見分ける）
            rec("400", "2026-11-06", "090-0000-1111"),
        ];
        let applications = without_repeats(
            BTreeMap::from([
                ("10".into(), vec!["100".into(), "200".into(), "300".into()]),
                ("20".into(), vec!["400".into()]),
            ]),
            &records,
        );
        let dates = records
            .iter()
            .map(|r| (r.id.clone(), r.value("yingmuri").and_then(date)))
            .collect();
        let facts = assemble(
            BTreeMap::from([("1".into(), vec!["10".into(), "20".into()])]),
            &applications,
            &dates,
            &BTreeSet::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            day("2026-10-16"),
        );
        assert_eq!(
            facts["1"].application_days.keys().collect::<Vec<_>>(),
            ["100", "300", "400"]
        );
        assert_eq!(facts["1"].days.len(), 3);
    }
    #[test]
    fn one_application_linked_to_two_listings_counts_once_and_unknown_date_is_not_zero_day() {
        let relations = BTreeMap::from([("1".into(), vec!["10".into(), "20".into()])]);
        let applications = BTreeMap::from([
            ("10".into(), vec!["100".into(), "200".into()]),
            ("20".into(), vec!["100".into(), "300".into()]),
        ]);
        let dates = BTreeMap::from([
            ("100".into(), Some(day("2026-10-16"))),
            ("200".into(), None),
            ("300".into(), Some(day("2026-10-01"))),
        ]);
        let facts = assemble(
            relations,
            &applications,
            &dates,
            &BTreeSet::from(["10".into()]),
            &BTreeMap::from([(
                "100".into(),
                BTreeMap::from([("oubodouki_1".into(), vec!["給与".into()])]),
            )]),
            &BTreeMap::new(),
            day("2026-10-16"),
        );
        assert_eq!(facts["1"].application_days, dates);
        assert_eq!(facts["1"].selections.as_ref().unwrap().len(), 1);
        assert_eq!(
            facts["1"].selections.as_ref().unwrap()["100"]["oubodouki_1"],
            ["給与"]
        );
        assert_eq!(facts["1"].live, 1);
        assert_eq!(facts["1"].unknown_dates, 1);
        assert_eq!(facts["1"].days, [day("2026-10-16"), day("2026-10-01")]);
    }
    #[test]
    fn exact_expiration_and_contact_boundaries_in_jst() {
        let f = Facts::default();
        for (n, has) in [(-1, false), (0, true), (60, true), (61, false)] {
            assert_eq!(
                kinds(&deal(0, Some("2026-10-16"), n), &f).contains(&"expiration".into()),
                has
            );
        }
        // 今日は 10/16。危ない案件と同じく 30 日を超えたら（31 日から）印。
        for (contact, has) in [
            ("2026-09-15", true),
            ("2026-09-16", false),
            ("2026-10-16", false),
            ("2026-10-17", false),
        ] {
            assert_eq!(
                kinds(&deal(0, Some(contact), 61), &f).contains(&"contact".into()),
                has
            );
        }
        for (age, has) in [(29, false), (30, true)] {
            assert_eq!(
                kinds(&deal(age, None, 61), &f).contains(&"contact".into()),
                has
            );
        }
        assert_eq!(
            reasons(
                &deal(30, None, 61),
                Some(&f),
                Contact::Last(None),
                day("2026-10-16")
            )[0]["text"],
            "接触の記録が無い"
        );
    }
    #[test]
    fn expired_while_still_active_starts_the_day_after_expiration() {
        let f = Facts::default();
        // 満了日が今日（0 日後）はまだ「満了が近い」。今日より前になって初めて「満了後も稼働中」。
        for (expiration, expired, near) in [
            (1, false, true),
            (0, false, true),
            (-1, true, false),
            (-14, true, false),
        ] {
            let k = kinds(&deal(100, Some("2026-10-16"), expiration), &f);
            assert_eq!(
                k.contains(&"expired".into()),
                expired,
                "expiration={expiration}"
            );
            assert_eq!(
                k.contains(&"expiration".into()),
                near,
                "expiration={expiration}"
            );
        }
        let d = deal(100, Some("2026-10-16"), -14);
        let r = reasons(&d, Some(&f), test_contact(&d), day("2026-10-16"));
        let expired = r.iter().find(|v| v["kind"] == "expired").unwrap();
        assert_eq!(expired["text"], "満了日から 14 日が過ぎている");
        // 終了したステージは対象外（案件管理の稼働中 = 終了ステージでない）
        let mut ended = deal(100, Some("2026-10-16"), -14);
        ended
            .record
            .properties
            .insert("dealstage".into(), Some(ENDED_STAGES[0].into()));
        assert!(reasons(&ended, Some(&f), test_contact(&ended), day("2026-10-16")).is_empty());
    }
    #[test]
    fn stalled_fourteen_calendar_days_and_start_boundary() {
        let today = day("2026-10-16");
        let mut f = Facts {
            selections: None,
            application_days: BTreeMap::new(),
            unknown_dates: 0,
            listings: None,
            curves: None,
            live: 2,
            days: vec![],
        };
        for (age, has) in [(13, false), (14, true)] {
            assert_eq!(
                kinds(&deal(age, Some("2026-10-16"), 61), &f).contains(&"stalled".into()),
                has
            );
        }
        for (since, has) in [(-1, true), (0, false), (13, false), (14, true)] {
            f.days = vec![today - chrono::Duration::days(since)];
            assert_eq!(
                kinds(&deal(14, Some("2026-10-16"), 61), &f).contains(&"stalled".into()),
                has
            );
        }
        f.live = 0;
        f.days.clear();
        assert!(!kinds(&deal(14, None, 61), &f).contains(&"stalled".into()));
    }
    #[test]
    fn first_contract_targets_and_auto_disappearance() {
        for (age, total, has) in [
            (29, 0, false),
            (30, 4, true),
            (30, 5, false),
            (59, 5, false),
            (60, 9, true),
            (60, 10, false),
            (61, 10, false),
        ] {
            let d = deal(age, Some("2026-10-16"), 61);
            let f = Facts {
                selections: None,
                application_days: BTreeMap::new(),
                unknown_dates: 0,
                listings: None,
                curves: None,
                live: 1,
                days: vec![day("2026-10-16"); total],
            };
            assert_eq!(
                kinds(&d, &f).contains(&"first_contract".into()),
                has,
                "age={age} count={total}"
            );
        }
        let mut d = deal(60, None, 0);
        let mut f = Facts {
            selections: None,
            application_days: BTreeMap::new(),
            unknown_dates: 0,
            listings: None,
            curves: None,
            live: 1,
            days: vec![],
        };
        assert_eq!(
            kinds(&d, &f),
            ["expiration", "contact", "stalled", "first_contract"]
        );
        d.record
            .properties
            .insert(TEST_CONTACT.into(), Some("2026-10-16".into()));
        d.assignment.contract_expiration_date = Some("2027-01-01".into());
        f.days = vec![day("2026-10-16"); 10];
        assert!(kinds(&d, &f).is_empty());
        f.days = vec![day("2026-08-16"); 10]; // 開始前の応募を除く。
        assert!(kinds(&d, &f).contains(&"first_contract".into()));
        d.record
            .properties
            .insert("number_of_sales".into(), Some("2".into()));
        assert!(!kinds(&d, &f).contains(&"first_contract".into()));
        for stage in ENDED_STAGES {
            d.record
                .properties
                .insert("dealstage".into(), Some(stage.into()));
            assert!(kinds(&d, &f).is_empty());
        }
        d.record
            .properties
            .insert("dealstage".into(), Some("open".into()));
        d.record
            .properties
            .insert("pipeline".into(), Some("other".into()));
        assert!(kinds(&d, &f).is_empty());
    }
}
