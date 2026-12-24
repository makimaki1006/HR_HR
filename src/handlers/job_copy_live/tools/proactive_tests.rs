//! 先回りの提案の決まりの試験。値はすべて作り物。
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

/// 案件 A（担当 11、求人 2 件・直近 4 週 0 件）と、近い他社 6 社（各 1 求人、4 週で 2 件ずつ）。
struct World {
    base: Base,
    facts: HashMap<String, Facts>,
    pool: Vec<usize>,
}
fn world() -> World {
    let mut records = vec![
        job("1", "A", "220000", "公開中"),
        job("2", "A", "220000", "公開中"),
    ];
    let mut deals = vec![deal("A", "11")];
    let mut facts_map = HashMap::new();
    // 自分: 12 週あり、前の 8 週は 4 週あたり 2 件、直近 4 週は 0 件。
    for id in ["1", "2"] {
        facts_map.insert(
            id.to_owned(),
            facts(weeks(14, |i| u64::from(i < 10 && i % 2 == 0))),
        );
    }
    let mut pool = vec![];
    for c in 0..6 {
        let id = format!("P{c}");
        let did = format!("D{c}");
        records.push(job(&id, &did, "260000", "公開中"));
        deals.push(deal(&did, "12"));
        pool.push(records.len() - 1);
        facts_map.insert(id, facts(weeks(14, |i| u64::from(i % 2 == 0))));
    }
    World {
        base: base(records, deals),
        facts: facts_map,
        pool,
    }
}
fn kinds_of(b: &Base) -> Vec<Option<String>> {
    b.index.records.iter().map(occupation::of).collect()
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
fn a_deal_far_below_near_companies_is_flagged_with_numbers_and_since() {
    let w = world();
    let cals = calendars(&w.facts);
    let (by_deal, companies) = layout(&w.base);
    let kinds = kinds_of(&w.base);
    let ctx = Ctx {
        base: &w.base,
        facts: &w.facts,
        calendars: &cals,
        records: None,
        records_base: None,
        today: d("2026-12-24"),
        by_deal: &by_deal,
        companies: &companies,
        kinds: &kinds,
    };
    let unit = Unit {
        deal: w.base.deal("A").unwrap(),
        media: "hrh",
        kind: kinds[0].clone().unwrap(),
        pool: w.pool.clone(),
        employment: Some("正社員"),
        nationwide: false,
        scope: String::new(),
    };
    let Verdict::Flag(e) = evaluate(&ctx, &unit) else {
        panic!("not flagged")
    };
    // 直近 4 週（11/23〜12/20）: 2 求人 × 4 週 = 8 週、応募 0。他社は 4 週で 2 件。
    assert_eq!((e.recent.weeks, e.recent.apps), (8, 0));
    assert_eq!(e.pool_rate, Some(2.0));
    assert_eq!(e.pool_companies, 6);
    assert_eq!(e.shortfall, 4.0);
    let (lines, since) = why(&ctx, &e);
    assert_eq!(since, "11/9 の週を最後に応募なし");
    assert!(
        lines[2].contains("11/9 の週。そこから 5 週"),
        "{}",
        lines[2]
    );
    assert!(
        lines[0].starts_with("直近 4 週（11/23〜12/20）の応募は 0 件（求人 2 件"),
        "{}",
        lines[0]
    );
    assert!(lines[1].contains("1 求人 4 週あたり 2 件"), "{}", lines[1]);
    // 変えた後の効果が無ければ、近い他社との数字の比べ（応募になる割合が半分・給与が低い）。
    let p = propose(&ctx, &e, &[]);
    assert_eq!(p.ground_kind, GroundKind::Numbers);
    assert!(p
        .action
        .as_deref()
        .unwrap()
        .starts_with("給与の下限を見直す"));
    // 給与も近い他社並みなら、根拠が無いので提案しない。
    let mut same = w.base.index.records.clone();
    for r in same.iter_mut().filter(|r| r.deal_ids == ["A"]) {
        r.summary.salary_min = Some("260000".into());
    }
    let same_base = base(same, w.base.index.deals.clone());
    let p = propose(
        &Ctx {
            base: &same_base,
            ..ctx
        },
        &e,
        &[],
    );
    assert!(p.action.is_none());
    assert!(p.unknown.unwrap().starts_with("理由は分からない。"));

    // 応募の記録で数え直しても低ければ、そのまま選ぶ（1 件 → 1 求人 4 週あたり 0.5 件、3 件足りない）。
    let records: HashMap<String, u64> = [("1".to_owned(), 1)].into_iter().collect();
    let ctx_low = Ctx {
        records: Some(&records),
        ..ctx
    };
    assert!(matches!(evaluate(&ctx_low, &unit), Verdict::Flag(_)));
    // 記録で数えると近い他社並みなら、媒体の数字の穴として除く。
    let records: HashMap<String, u64> = [("1".to_owned(), 4)].into_iter().collect();
    let ctx2 = Ctx {
        records: Some(&records),
        ..ctx
    };
    assert!(
        matches!(evaluate(&ctx2, &unit), Verdict::Skip(s, _) if format!("{s:?}") == "RecordGap")
    );
}

#[test]
fn holes_are_excluded_not_flagged() {
    let mut w = world();
    let cals = calendars(&w.facts);
    let (by_deal, companies) = layout(&w.base);
    let kinds = kinds_of(&w.base);
    // 掲載中なのに最後の 2 週の数字が無い → 取得の止まった週。
    for id in ["1", "2"] {
        let f = w.facts.get_mut(id).unwrap();
        f.weeks.remove(&d("2026-12-14"));
        f.weeks.remove(&d("2026-12-07"));
    }
    let unit = Unit {
        deal: w.base.deal("A").unwrap(),
        media: "hrh",
        kind: kinds[0].clone().unwrap(),
        pool: w.pool.clone(),
        employment: Some("正社員"),
        nationwide: false,
        scope: String::new(),
    };
    let skip = |facts: &HashMap<String, Facts>| {
        let ctx = Ctx {
            base: &w.base,
            facts,
            calendars: &cals,
            records: None,
            records_base: None,
            today: d("2026-12-24"),
            by_deal: &by_deal,
            companies: &companies,
            kinds: &kinds,
        };
        match evaluate(&ctx, &unit) {
            Verdict::Skip(s, n) => format!("{s:?}:{n}"),
            Verdict::Flag(_) => "flag".into(),
            Verdict::Fine => "fine".into(),
        }
    };
    assert_eq!(skip(&w.facts), "Stale:2");
    // 数字が 1 つも無い → 紐付け漏れの疑い。
    let mut none = w.facts.clone();
    none.remove("1");
    none.remove("2");
    assert_eq!(skip(&none), "NoData:2");
    // 番号の違う数字 → 結び付けの誤り。
    let mut wrong = w.facts.clone();
    for id in ["1", "2"] {
        let f = wrong.get_mut(id).unwrap();
        f.wrong_job = true;
    }
    assert_eq!(skip(&wrong), "WrongJob:2");
    // 直近 4 週の半分以上が出したばかりの求人 → 切り替えた直後。
    let mut fresh = w.facts.clone();
    for id in ["1", "2"] {
        fresh.insert(id.to_owned(), facts(weeks(4, |_| 0)));
    }
    assert_eq!(skip(&fresh), "Switched:0");
}

#[test]
fn change_effect_is_used_only_when_enough_and_bigger_than_unchanged_peers() {
    let mut w = world();
    let mut records = w.base.index.records.clone();
    let mut deals = w.base.index.deals.clone();
    // 給与を 10/27 の週に上げた他社 6 社（前 4 週 0 件 → 後 4 週 2 件）と、変えていない 6 社（前後とも 4 週 1 件）。
    let mut pool = vec![];
    for c in 0..12 {
        let id = format!("E{c}");
        let did = format!("F{c}");
        records.push(job(&id, &did, "240000", "公開中"));
        deals.push(deal(&did, "13"));
        pool.push(records.len() - 1);
        let changed = c < 6;
        let mut f = facts(weeks(14, |i| {
            // 古い方から 0..14、10/27 の週は i=6。
            if changed {
                u64::from(i >= 7 && i <= 10 && i % 2 == 1)
            } else {
                u64::from(i % 4 == 0)
            }
        }));
        f.history_from = Some(d("2026-10-09"));
        if changed {
            f.changes = vec![Change {
                kind: ChangeKind::PayUp,
                day: d("2026-10-28"),
                before: "月給220,000円".into(),
                after: "月給250,000円".into(),
            }];
        }
        w.facts.insert(id, f);
    }
    w.base = base(records, deals);
    let cals = calendars(&w.facts);
    let (by_deal, companies) = layout(&w.base);
    let kinds = kinds_of(&w.base);
    let ctx = Ctx {
        base: &w.base,
        facts: &w.facts,
        calendars: &cals,
        records: None,
        records_base: None,
        today: d("2026-12-24"),
        by_deal: &by_deal,
        companies: &companies,
        kinds: &kinds,
    };
    let fx = effects(&ctx, &pool, d("2026-12-14"));
    let pay = fx.iter().find(|x| x.kind == ChangeKind::PayUp).unwrap();
    assert_eq!((pay.events.len(), pay.companies, pay.controls), (6, 6, 6));
    // 変えた求人: 前 0 → 後 2、変えていない求人: 前 1 → 後 1。差し引き +2。
    assert_eq!(pay.lift, 2.0);
    assert!(pay.strong());
    let unit = Unit {
        deal: w.base.deal("A").unwrap(),
        media: "hrh",
        kind: kinds[0].clone().unwrap(),
        pool: w.pool.clone(),
        employment: Some("正社員"),
        nationwide: false,
        scope: String::new(),
    };
    let Verdict::Flag(e) = evaluate(&ctx, &unit) else {
        panic!("not flagged")
    };
    let p = propose(&ctx, &e, &fx);
    assert_eq!(p.action.as_deref(), Some("給与の下限を上げる"));
    assert!(
        p.grounds[0].contains("給与の下限を上げた6 件（6 社）"),
        "{}",
        p.grounds[0]
    );
    assert!(p.grounds[0].contains("0 件 → 2 件"), "{}", p.grounds[0]);
    assert_eq!(p.examples.len(), 3);

    // 件数が足りなければ使わない。
    let few = Effect {
        events: pay.events[..4].to_vec(),
        companies: 4,
        ..pay.clone()
    };
    assert!(!few.strong());
    // そのときは、近い他社との数字の比べ（クリックのうち応募になった割合が半分・給与が低い）になる。
    let numbers = propose(&ctx, &e, &[few]);
    assert_eq!(numbers.ground_kind, GroundKind::Numbers);
    assert_eq!(
        numbers.action.as_deref(),
        Some("給与の下限を見直す（いま月給22万円、近い他社の真ん中は月給26万円）")
    );
    // 自分の給与が近い他社より高ければ、給与は出さない。
    let mut rich = w.base.index.records.clone();
    for r in rich.iter_mut().filter(|r| r.deal_ids == ["A"]) {
        r.summary.salary_min = Some("300000".into());
    }
    let rich_base = base(rich, w.base.index.deals.clone());
    let ctx3 = Ctx {
        base: &rich_base,
        ..ctx
    };
    assert!(propose(&ctx3, &e, &fx).action.is_none());
}

#[test]
fn recent_changes_mark_the_deal_as_waiting() {
    let mut w = world();
    let cals = calendars(&w.facts);
    let (by_deal, companies) = layout(&w.base);
    let kinds = kinds_of(&w.base);
    w.facts.get_mut("1").unwrap().changes = vec![Change {
        kind: ChangeKind::Catch,
        day: d("2026-12-15"),
        before: String::new(),
        after: String::new(),
    }];
    let acted_text = |facts: &HashMap<String, Facts>| {
        let ctx = Ctx {
            base: &w.base,
            facts,
            calendars: &cals,
            records: None,
            records_base: None,
            today: d("2026-12-24"),
            by_deal: &by_deal,
            companies: &companies,
            kinds: &kinds,
        };
        acted(&ctx, w.base.deal("A").unwrap())
    };
    assert_eq!(
        acted_text(&w.facts).as_deref(),
        Some("12/15 キャッチコピーを変えた（最後は 12/15）")
    );
    // 22 日より前の変更は数えない。
    let mut older = w.facts.clone();
    older.get_mut("1").unwrap().changes[0].day = d("2026-12-02");
    assert!(acted_text(&older).is_none());
}

#[test]
fn a_sharp_drop_from_its_own_past_is_flagged_even_when_near_companies_are_not_low() {
    // 自分: 前の 8 週は 1 求人 1 週 2 件、直近 4 週は 2 求人で計 2 件（1 求人 4 週あたり 1 件）。
    // 近い他社: 前も後も 1 求人 4 週あたり 1 件（落ちていない）。近い他社並みなので「低い」では選ばれない。
    let mut w = world();
    for id in ["1", "2"] {
        w.facts.insert(
            id.to_owned(),
            facts(weeks(14, |i| match i {
                2..=9 => 2,
                10 | 12 => u64::from(id == "1"),
                _ => 0,
            })),
        );
    }
    for c in 0..6 {
        w.facts
            .insert(format!("P{c}"), facts(weeks(14, |i| u64::from(i % 4 == 0))));
    }
    let cals = calendars(&w.facts);
    let (by_deal, companies) = layout(&w.base);
    let kinds = kinds_of(&w.base);
    let ctx = Ctx {
        base: &w.base,
        facts: &w.facts,
        calendars: &cals,
        records: None,
        records_base: None,
        today: d("2026-12-24"),
        by_deal: &by_deal,
        companies: &companies,
        kinds: &kinds,
    };
    let unit = Unit {
        deal: w.base.deal("A").unwrap(),
        media: "hrh",
        kind: kinds[0].clone().unwrap(),
        pool: w.pool.clone(),
        employment: Some("正社員"),
        nationwide: false,
        scope: String::new(),
    };
    let Verdict::Flag(e) = evaluate(&ctx, &unit) else {
        panic!("not flagged")
    };
    assert!(matches!(
        e.path,
        Pick::Drop {
            ref_label: "同じ媒体の全体",
            ..
        }
    ));
    // 前 8 週: 32 件 / 16 求人週 → 4 週あたり 8 件。媒体全体は 4 週あたり 2.75 件 → 1 件（36%）。
    // 全体並みに落ちていたら 8 求人週で約 5.82 件。実際は 2 件で、3.82 件足りない。
    assert_eq!((e.base.apps, e.recent.apps, e.shortfall), (32, 2, 3.82));
    let (lines, since) = why(&ctx, &e);
    assert_eq!(since, "11/23 の週から前の 8 週より大きく落ちた");
    assert!(
        lines[1].contains("4 週あたり 8 件（応募 32 件）。直近 4 週はその 13%"),
        "{}",
        lines[1]
    );

    // 掲載中の求人が 1 件も無い案件は、数字があっても出さない。
    let mut ended = w.base.index.records.clone();
    for r in ended.iter_mut().filter(|r| r.deal_ids == ["A"]) {
        r.publication_status = Some("掲載終了".into());
    }
    let ended_base = base(ended, w.base.index.deals.clone());
    let unit2 = Unit {
        deal: ended_base.deal("A").unwrap(),
        ..unit
    };
    let ctx2 = Ctx {
        base: &ended_base,
        ..ctx
    };
    assert!(matches!(evaluate(&ctx2, &unit2), Verdict::Skip(s, _) if format!("{s:?}") == "Ended"));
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
    let mut w = world();
    let cals = calendars(&w.facts);
    let (by_deal, companies) = layout(&w.base);
    let kinds = kinds_of(&w.base);
    w.facts.get_mut("1").unwrap().published = vec![d("2026-10-01"), d("2026-12-09")];
    let ctx = Ctx {
        base: &w.base,
        facts: &w.facts,
        calendars: &cals,
        records: None,
        records_base: None,
        today: d("2026-12-24"),
        by_deal: &by_deal,
        companies: &companies,
        kinds: &kinds,
    };
    assert_eq!(
        acted(&ctx, w.base.deal("A").unwrap()).as_deref(),
        Some("12/9 求人を公開し直した（最後は 12/9）")
    );
    assert!(is_notice("年末年始の応募者対応について"));
}
