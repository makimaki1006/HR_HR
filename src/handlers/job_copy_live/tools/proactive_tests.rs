//! 応募が急に減った案件の知らせの決まりの試験。値はすべて作り物。
use super::proactive::*;
use super::proactive_read::*;
use super::*;
use chrono::{DateTime, Utc};

fn d(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
}
/// 2026-12-14（月）を最後の週にした、`n` 週の並び。`apps(i)` は古い方から i 番目の週の応募。
fn weeks(n: u64, apps: impl Fn(u64) -> u64) -> BTreeMap<NaiveDate, Week> {
    let last = d("2026-12-14");
    (0..n)
        .map(|i| {
            (
                last - Days::new(7 * (n - 1 - i)),
                Week {
                    impressions: 1000,
                    clicks: 10,
                    apps: apps(i),
                    cost: 500,
                },
            )
        })
        .collect()
}
fn deal(id: &str, consultant: &str) -> Deal {
    Deal {
        id: id.into(),
        name: Some(format!("架空の案件{id}")),
        stage: Some("21596026".into()),
        pipeline: Some("21596025".into()),
        assignment: owner_todo::Assignment {
            acquired: true,
            consultant: Some(consultant.into()),
            ..Default::default()
        },
        count: 1,
        ..Default::default()
    }
}
fn job(id: &str, deal: &str, pay: &str, status: &str) -> Listing {
    let record: Record = serde_json::from_value(json!({"id": id, "properties": {
        "id_hrhakkaa": id, "hs_name": "架空の配送ドライバー", "kyuujin_status": status, "todoufuken": "奈良県",
        "hrh_kyuujinhyou_honbun": format!("雇用形態：正社員\nIndeed表示職種名：配送ドライバー\n給与形態：月給\n基本給与 最小：{pay}"),
    }}))
    .unwrap();
    let mut row = listing(&record).unwrap();
    row.deal_ids = vec![deal.into()];
    row
}
fn base(records: Vec<Listing>, deals: Vec<Deal>) -> Base {
    let index = Arc::new(Index {
        records,
        titles: vec![],
        built_at: "2026-12-24T00:00:00Z".into(),
        deals,
    });
    let deals = index
        .deals
        .iter()
        .enumerate()
        .map(|(i, d)| (d.id.clone(), i))
        .collect();
    Base {
        index,
        deals,
        companies: Arc::new(home::CompanyMap::default()),
    }
}
fn facts(w: BTreeMap<NaiveDate, Week>) -> Facts {
    Facts {
        weeks: w,
        ..Default::default()
    }
}
fn calendars(facts: &HashMap<String, Facts>) -> HashMap<&'static str, Calendar> {
    let cal = Calendar::of(facts.values().map(|f| &f.weeks)).unwrap();
    [("hrh", cal)].into_iter().collect()
}

#[test]
fn reformatting_is_not_a_change_but_pay_and_holidays_are() {
    let at =
        |s: &str| -> DateTime<Utc> { DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc) };
    let v1 = "案件名：架空\n仕事内容：配送です\n荷物を運びます\nキャッチコピー：未経験歓迎\n応募資格：普通免許\n給与形態：月給\n基本給与 最小：220000\n仕事情報補足1のタイトル：休日\n年間休日105日";
    // 補足の並びだけを変えた版（取り込み直し）。
    let v2 = "案件名：架空\n仕事内容：配送です\n荷物を運びます\nキャッチコピー：未経験歓迎\n応募資格：普通免許\n給与形態：月給\n基本給与 最小：220000\n自由項目1のタイトル：休日\n年間休日105日";
    // 給与と休日を上げた版。
    let v3 = "案件名：架空\n仕事内容：配送です\n荷物を運びます\nキャッチコピー：未経験歓迎\n応募資格：普通免許\n給与形態：月給\n基本給与 最小：250000\n自由項目1のタイトル：休日\n年間休日120日";
    let history = vec![
        (at("2026-10-09T01:00:00Z"), v1.to_owned()),
        (at("2026-11-12T10:00:00Z"), v2.to_owned()),
        (at("2026-11-24T03:00:00Z"), v3.to_owned()),
    ];
    let found = changes(&history, true);
    let kinds: Vec<ChangeKind> = found.iter().map(|c| c.kind).collect();
    assert_eq!(kinds, vec![ChangeKind::PayUp, ChangeKind::HolidaysUp]);
    assert_eq!(found[0].day, d("2026-11-24"));
    assert_eq!(
        (found[0].before.as_str(), found[0].after.as_str()),
        ("月給220,000円", "月給250,000円")
    );
    assert_eq!(
        (found[1].before.as_str(), found[1].after.as_str()),
        ("105日", "120日")
    );
}

#[test]
fn airwork_pay_line_in_man_yen_is_read() {
    let at =
        |s: &str| -> DateTime<Utc> { DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc) };
    let a = "キャッチコピー：A\n給与：月給 22万710円 〜 26万円\n仕事内容：\n配送";
    let b = "キャッチコピー：A\n給与：月給 24万円 〜 26万円\n仕事内容：\n配送";
    let found = changes(
        &[
            (at("2026-12-01T00:00:00Z"), a.into()),
            (at("2026-12-10T00:00:00Z"), b.into()),
        ],
        false,
    );
    assert_eq!(found.len(), 1);
    assert_eq!(
        (
            found[0].kind,
            found[0].before.as_str(),
            found[0].after.as_str()
        ),
        (ChangeKind::PayUp, "月給220,710円", "月給240,000円")
    );
}

#[test]
fn weeks_without_numbers_are_not_zero() {
    let perf = json!({"rows": [
        {"period_start": "2026-10-05", "impressions": null, "applications": null, "cost_yen": 0},
        {"period_start": "2026-10-12", "impressions": 120, "clicks": 4, "applications": 1, "cost_yen": 300}
    ]});
    let w = parse_weeks(&perf);
    assert_eq!(w.len(), 1);
    assert_eq!(
        w[&d("2026-10-12")],
        Week {
            impressions: 120,
            clicks: 4,
            apps: 1,
            cost: 300
        }
    );
}

#[test]
fn calendar_finds_the_last_full_week_and_holes() {
    // 10 求人。12/14 の週は 2 求人だけ（取り込み途中）、11/16 の週は 0（止まった）。
    let mut all = vec![];
    for k in 0..10 {
        let mut w = weeks(10, |_| 0);
        w.remove(&d("2026-11-16"));
        if k >= 2 {
            w.remove(&d("2026-12-14"));
        }
        all.push(w);
    }
    let cal = Calendar::of(all.iter()).unwrap();
    assert_eq!(cal.latest, d("2026-12-07"));
    assert!(cal.holes.contains(&d("2026-11-16")));
    assert_eq!(cal.recent(), (d("2026-11-16"), d("2026-12-07")));
}

#[test]
fn zero_impression_rows_do_not_make_earlier_weeks_look_like_holes() {
    // 表示のある求人は毎週 3 件。12/7 の週からは表示 0 の行も 20 件入る（AirWork の 11/30 の週からの形）。
    let mut all = vec![];
    for _ in 0..3 {
        all.push(weeks(16, |_| 0));
    }
    for _ in 0..20 {
        let mut w = weeks(2, |_| 0);
        for v in w.values_mut() {
            v.impressions = 0;
        }
        all.push(w);
    }
    let cal = Calendar::of(all.iter()).unwrap();
    assert_eq!(cal.latest, d("2026-12-14"));
    assert!(cal.holes.is_empty(), "{:?}", cal.holes);
}

/// 1 案件の求人（`n` 件、同じ会社）。職種は配送、地域は奈良県（近畿）。
fn deal_with_jobs(records: &mut Vec<Listing>, deals: &mut Vec<Deal>, id: &str, n: usize) {
    for k in 0..n {
        records.push(job(&format!("{id}-{k}"), id, "220000", "公開中"));
    }
    deals.push(deal(id, "11"));
}
/// 12 週（9/28〜12/20）の週ごとの応募を、求人 `listing` に付ける。`per_week[i]` は古い方から i 番目の週。
fn apps_for(listing: &str, per_week: &[u32]) -> Vec<(NaiveDate, Vec<String>)> {
    let start = d("2026-09-28");
    let mut out = vec![];
    for (i, n) in per_week.iter().enumerate() {
        for k in 0..*n {
            out.push((
                start + Days::new(7 * i as u64 + u64::from(k % 7)),
                vec![listing.to_owned()],
            ));
        }
    }
    out
}

#[test]
fn counts_since_and_chance_are_from_the_records() {
    // 前の 8 週 10 件・直近 4 週 1 件 → 1 週あたり 20%。全体は 90% なので、その半分以下。
    assert_eq!(ratio(10, 1), Some(0.2));
    assert!(dropped(10, 1, Some(0.9)));
    // 全体も同じくらい減った時期は選ばない。
    assert!(!dropped(10, 1, Some(0.3)));
    // 前の 8 週が 8 件未満は見ない。35% より上も選ばない。
    assert!(!dropped(7, 0, Some(1.0)));
    assert!(!dropped(16, 3, Some(1.0)));
    // いつから: 前の 8 週の 1 週あたり（1.25 件）以上に来た最後の週の次の週。
    let weekly = [1, 2, 1, 1, 2, 1, 2, 0, 0, 0, 1, 0];
    assert_eq!(since(&weekly, 10), Some(7));
    // 偶然でも起きる割合（12 週の 9 件のうち直近 4 週が 1 件以下）は約 14%。
    assert!((chance(8, 1) - 0.1431).abs() < 0.001, "{}", chance(8, 1));
    assert!((chance(40, 2) - 0.0).abs() < 0.001);
}

#[test]
fn dropped_deals_are_split_into_open_acted_and_expiring() {
    let mut records = vec![];
    let mut deals = vec![];
    // A: 手を打っていない。B: 12/9 に求人を公開し直した。C: 満了日が過ぎている。
    // F: 前の 8 週 5 件・直近 0 件（件数が少ない）。Z: 12 週とも 0 件。G: 減っていない。
    for id in ["A", "B", "C", "F", "Z", "G"] {
        deal_with_jobs(&mut records, &mut deals, id, 2);
    }
    // 同じ職種・地域の他社（30 件以上で、ほとんど減っていない）。
    for c in 0..4 {
        deal_with_jobs(&mut records, &mut deals, &format!("P{c}"), 1);
    }
    deals
        .iter_mut()
        .find(|x| x.id == "C")
        .unwrap()
        .assignment
        .contract_expiration_date = Some("2026-12-20".into());
    deals
        .iter_mut()
        .find(|x| x.id == "A")
        .unwrap()
        .assignment
        .actionyotei = Some("2026-12-01".into());
    let b = base(records, deals);
    let mut apps = vec![];
    for id in ["A", "B", "C"] {
        apps.extend(apps_for(
            &format!("{id}-0"),
            &[2, 1, 2, 1, 2, 1, 2, 1, 0, 1, 0, 0],
        ));
    }
    apps.extend(apps_for("F-0", &[1, 0, 1, 1, 0, 1, 0, 1, 0, 0, 0, 0]));
    apps.extend(apps_for("G-0", &[2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2]));
    for c in 0..4 {
        apps.extend(apps_for(&format!("P{c}-0"), &[2; 12]));
    }
    // B の求人を 12/9 に公開し直した（10/1 に一度公開している）。12/9 より後に 1 件。
    let mut facts_map: HashMap<String, Facts> = HashMap::new();
    facts_map.insert(
        "B-0".into(),
        Facts {
            published: vec![d("2026-10-01"), d("2026-12-09")],
            ..Default::default()
        },
    );
    apps.push((d("2026-12-22"), vec!["B-0".into()]));
    let cals = HashMap::new();
    let touches: HashMap<String, Touch> = [(
        "A".to_owned(),
        Touch {
            email: Some(d("2026-11-24")),
            call: Some(d("2026-11-20")),
            meeting: None,
        },
    )]
    .into_iter()
    .collect();
    let stages: HashMap<String, String> = [("C".to_owned(), "架空のステージ".to_owned())]
        .into_iter()
        .collect();
    let input = Inputs {
        base: &b,
        facts: &facts_map,
        calendars: &cals,
        windows: Windows::of(d("2026-12-14")),
        apps: &apps,
        today: d("2026-12-24"),
        owners: &[],
        touches: &touches,
        stages: &stages,
    };
    let (r, _) = assemble(&input);
    assert_eq!(r.recent, "11/23〜12/20");
    assert_eq!(r.base, "9/28〜11/22");
    assert_eq!(r.weeks.first().map(String::as_str), Some("9/28"));
    assert_eq!((r.checked, r.eligible, r.dropped, r.zero), (10, 8, 3, 1));
    // 手を打っていない: A だけ。
    let open: Vec<&ProactiveItem> = r.open.iter().flat_map(|o| &o.items).collect();
    assert_eq!(open.len(), 1);
    let a = open[0];
    assert_eq!(a.deal_id, "A");
    assert_eq!(
        a.counts,
        "前の 8 週 12 件 → 直近 4 週 1 件（1 週あたり 前の 17%）"
    );
    assert_eq!(a.since.as_deref(), Some("11/16 の週から減った"));
    assert_eq!(a.weekly, vec![2, 1, 2, 1, 2, 1, 2, 1, 0, 1, 0, 0]);
    assert_eq!(a.contact, "送ったメール 11/24・電話 11/20");
    assert_eq!(
        a.next_action.as_deref(),
        Some("12/1（過ぎています）（内容は未入力）")
    );
    assert!(
        a.last_action.starts_with("記録に残る範囲"),
        "{}",
        a.last_action
    );
    assert_eq!(a.listings[0].records, "12 件 → 1 件");
    // A-1 は 12 週とも 0 件の掲載中の求人なので並べず、数に入れる。
    assert_eq!(a.listings_more, 1);
    assert!(a.budget.is_none());
    // 他社 = A 以外の案件の求人（B 12・C 12・F 5・G 16・P 4 社 64 = 109 件 → 1・1・0・8・32 = 42 件）。
    // A 自身の 12 件は入れない（入れると 121 件）。
    assert_eq!(
        a.peers,
        vec!["運転・近畿の他社 77%（前の 8 週 109 件 → 直近 4 週 42 件）".to_owned()]
    );
    // 手を打った後: B。打った日より後の応募を並べる。
    assert_eq!(r.acted.len(), 1);
    let bb = &r.acted[0];
    assert_eq!(bb.deal_id, "B");
    assert_eq!(
        bb.last_action,
        "12/9 求人を公開し直した・10/1 求人を公開した（最後は 12/9）"
    );
    assert_eq!(
        bb.after.as_deref(),
        Some("12/9 より後の 15 日: 応募 1 件（前の 8 週の調子なら 約 3.2 件）。12/30 を過ぎても減ったままなら「手を打っていない案件」に移ります。")
    );
    // 満了が近い（過ぎたもの）: C。満了日とステージ付き。
    assert_eq!(r.expiring.len(), 1);
    assert_eq!(
        r.expiring[0].expires.as_deref(),
        Some("2026/12/20（過ぎています）")
    );
    assert_eq!(r.expiring[0].stage.as_deref(), Some("架空のステージ"));
    // 件数が少ない案件: F（数だけ）。
    assert_eq!(r.few.len(), 1);
    assert_eq!(r.few[0].counts, "前の 8 週 5 件 → 直近 4 週 0 件");
}

#[test]
fn media_numbers_show_where_it_fell_and_budget_only_when_cost_and_views_fall_together() {
    let mut records = vec![];
    let mut deals = vec![];
    deal_with_jobs(&mut records, &mut deals, "A", 1);
    let b = base(records, deals);
    let apps = apps_for("A-0", &[2, 1, 2, 1, 2, 1, 2, 1, 0, 0, 0, 0]);
    // 前の 8 週は表示 1000 回・費用 800 円、直近 4 週は表示 200 回・費用 150 円。
    let w = weeks(14, |_| 0);
    let w: BTreeMap<NaiveDate, Week> = w
        .into_iter()
        .enumerate()
        .map(|(i, (day, mut v))| {
            if i >= 10 {
                v.impressions = 200;
                v.cost = 150;
            } else {
                v.cost = 800;
            }
            (day, v)
        })
        .collect();
    let facts_map: HashMap<String, Facts> = [("A-0".to_owned(), facts(w))].into_iter().collect();
    let cals = calendars(&facts_map);
    let input = Inputs {
        base: &b,
        facts: &facts_map,
        calendars: &cals,
        windows: Windows::of(d("2026-12-14")),
        apps: &apps,
        today: d("2026-12-24"),
        owners: &[],
        touches: &HashMap::new(),
        stages: &HashMap::new(),
    };
    let (r, _) = assemble(&input);
    let a = &r.open[0].items[0];
    assert_eq!(
        a.listings[0].media_line.as_deref(),
        Some("媒体の数字（1 週あたり、前 → 直近）: 表示 1,000 → 200 回・クリック 10 → 10 回・費用 800 → 150 円・応募 0 → 0")
    );
    assert_eq!(
        a.budget.as_deref(),
        Some("HRハッカー: 案件の求人の 1 求人 1 週あたりの費用 800 → 150 円、表示 1,000 → 200 回と、一緒に減っています。予算が下がっていないか確かめてください。")
    );
    assert!(a.chance.is_none());
}

#[test]
fn publishing_again_is_read_from_the_status_history() {
    let at =
        |s: &str| -> DateTime<Utc> { DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc) };
    let h = vec![
        (at("2026-12-01T01:00:00Z"), "公開前".to_owned()),
        (at("2026-12-09T01:00:00Z"), "公開中".to_owned()),
        (at("2026-12-10T01:00:00Z"), "公開中".to_owned()),
    ];
    assert_eq!(published_days(&h), vec![d("2026-12-09")]);
    assert!(is_notice("年末年始の応募者対応について"));
}
