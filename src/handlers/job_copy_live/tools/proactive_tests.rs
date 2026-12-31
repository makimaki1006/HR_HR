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
    // 本文は HRハッカーの項目の並び（補足のタイトル → 補足の内容 → … → 自由項目 → 応募方法）。
    let body = |pay_min: &str, pay_max: &str, tilde: &str, extras: &str, apply: &str| {
        // 化けた絵文字（「??」）は、取り込み直しのたびに付いたり消えたりする。
        let mark = if tilde == "〜" { "??" } else { "" };
        let (sup, free) = extras.split_once("||").unwrap_or((extras, ""));
        format!(
            "案件名：架空\n仕事内容：配送です{mark}\n荷物を運びます{mark}\nキャッチコピー：未経験歓迎\n{sup}\n応募資格：普通免許\n給与形態：月給\n基本給与 最小：{pay_min}\n基本給与 最大：{pay_max}\n勤務時間：8:00{tilde}17:00\n{free}\n応募方法：{apply}"
        )
    };
    let extras_a = "仕事情報補足1のタイトル：休日\n仕事情報補足2のタイトル：待遇\n仕事情報補足1の内容：年間休日111日\n仕事情報補足2の内容：社保完備||自由項目1のタイトル：【労働条件の明示】\n自由項目1の内容：変更なし";
    // ひな形で「労働条件の明示」が「各種変更の範囲」に移り、ほかの補足が後ろにずれた版。
    let extras_b = "仕事情報補足1のタイトル：各種変更の範囲\n仕事情報補足2のタイトル：休日\n仕事情報補足3のタイトル：待遇\n仕事情報補足1の内容：変更なし\n仕事情報補足2の内容：年間休日111日\n仕事情報補足3の内容：社保完備||";
    // 休日だけを減らした版。
    let extras_c = "仕事情報補足1のタイトル：各種変更の範囲\n仕事情報補足2のタイトル：休日\n仕事情報補足3のタイトル：待遇\n仕事情報補足1の内容：変更なし\n仕事情報補足2の内容：年間休日106日\n仕事情報補足3の内容：社保完備||";
    let history = vec![
        (
            at("2026-10-09T01:00:00Z"),
            body("300000", "350000", "〜", extras_a, "WEB"),
        ),
        // 〜 が ~ に・化けた絵文字が消えた・応募方法だけ・補足の並び替え（ひな形）は変更に数えない。
        (
            at("2026-10-19T01:00:00Z"),
            body("300000", "350000", "~", extras_a, "電話"),
        ),
        (
            at("2026-11-13T02:00:00Z"),
            body("300000", "350000", "~", extras_b, "電話"),
        ),
        // 給与の上下を下げた。
        (
            at("2026-11-24T03:00:00Z"),
            body("240000", "304000", "~", extras_b, "電話"),
        ),
        // 給与の上だけを変えた。
        (
            at("2026-12-02T03:00:00Z"),
            body("240000", "320000", "~", extras_b, "電話"),
        ),
        // 休日だけを減らした。
        (
            at("2026-12-09T03:00:00Z"),
            body("240000", "320000", "~", extras_c, "電話"),
        ),
    ];
    let found = changes(&history, true, &[]);
    let got: Vec<(NaiveDate, &str, &str, &str)> = found
        .iter()
        .map(|c| (c.day, c.field, c.before.as_str(), c.after.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![
            (
                d("2026-11-24"),
                "給与",
                "月給 300,000円〜350,000円",
                "月給 240,000円〜304,000円"
            ),
            (
                d("2026-12-02"),
                "給与",
                "月給 240,000円〜304,000円",
                "月給 240,000円〜320,000円"
            ),
            (d("2026-12-09"), "年間休日", "111日", "106日"),
        ]
    );
}

#[test]
fn edits_while_the_listing_is_not_live_are_not_actions() {
    let at =
        |s: &str| -> DateTime<Utc> { DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc) };
    let a = "案件名：コピー 架空\n給与形態：月給\n基本給与 最小：1400";
    let b = "案件名：架空\n給与形態：月給\n基本給与 最小：270000";
    let history = vec![
        (at("2026-11-01T00:00:00Z"), a.to_owned()),
        (at("2026-11-30T11:00:00Z"), b.to_owned()),
    ];
    // 11/30 3:00 に公開を終え、その後に書き換えた（終えた求人のコピーを直した）。
    let ended = vec![
        (at("2026-10-01T00:00:00Z"), "公開中".to_owned()),
        (at("2026-11-30T03:00:00Z"), "公開終了".to_owned()),
    ];
    assert!(changes(&history, true, &ended).is_empty());
    // 公開中の間に書き換えたなら数える。
    let live = vec![(at("2026-10-01T00:00:00Z"), "公開中".to_owned())];
    let found = changes(&history, true, &live);
    assert_eq!(
        found.iter().map(|c| c.field).collect::<Vec<_>>(),
        vec!["求人名", "給与"]
    );
}

#[test]
fn airwork_pay_and_holidays_are_read_by_section() {
    let at =
        |s: &str| -> DateTime<Utc> { DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc) };
    let a = "キャッチコピー：A\n給与：月給 22万710円 〜 26万円\n仕事内容：\n配送\n休日休暇：\n年間休日110日\n試用・研修期間：\nあり（3か月）\n給与：本採用時と同じ\n勤務地：\n奈良県";
    // 給与の行を変え、勤務地を書き換えた（勤務地は数えない）。
    let b = "キャッチコピー：A\n給与：月給 24万円 〜 26万円\n仕事内容：\n配送\n休日休暇：\n年間休日110日\n試用・研修期間：\nあり（3か月）\n給与：本採用時と同じ\n勤務地：\n奈良県の北部";
    // 休日を変えた。
    let c = "キャッチコピー：A\n給与：月給 24万円 〜 26万円\n仕事内容：\n配送\n休日休暇：\n年間休日120日\n試用・研修期間：\nあり（3か月）\n給与：本採用時と同じ\n勤務地：\n奈良県の北部";
    let found = changes(
        &[
            (at("2026-12-01T00:00:00Z"), a.into()),
            (at("2026-12-10T00:00:00Z"), b.into()),
            (at("2026-12-15T00:00:00Z"), c.into()),
        ],
        false,
        &[],
    );
    let got: Vec<(&str, &str, &str)> = found
        .iter()
        .map(|c| (c.field, c.before.as_str(), c.after.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![
            ("給与", "月給 22万710円 〜 26万円", "月給 24万円 〜 26万円"),
            // 休日の欄の変わったのが日数だけなら「年間休日」だけを出す。
            ("年間休日", "110日", "120日"),
        ]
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
fn drop_rule_and_since() {
    // 前の 8 週 10 件・直近 4 週 1 件 → 1 週あたり 20%。全体は 90% なので、その半分以下。
    assert_eq!(ratio(10, 1), Some(0.2));
    assert!(dropped(10, 1, Some(0.9)));
    assert!(!dropped(10, 1, Some(0.3)));
    assert!(!dropped(7, 0, Some(1.0)));
    assert!(!dropped(16, 3, Some(1.0)));
    // いつから: 前の 8 週の 1 週あたり（1.25 件）より多く来た最後の週の次の週。
    let weekly = [1, 2, 1, 1, 2, 1, 2, 0, 0, 0, 1, 0];
    assert_eq!(since(&weekly, 10), Some(7));
}

/// 数える週の並び（古い方から）。前半 `pre` 週は毎週 2 件、その後は 0 件。
fn records(pre: usize) -> DealRecords {
    let mut weekly = vec![0u32; SPAN];
    for w in weekly.iter_mut().take(pre) {
        *w = 2;
    }
    DealRecords {
        weekly,
        days: vec![],
    }
}
/// `n` 週先に進める（応募がこれ以上来ないとして、古い週を捨てて 0 の週を足す）。
fn shift(r: &DealRecords, n: usize) -> DealRecords {
    let mut weekly = r.weekly[n..].to_vec();
    weekly.extend(std::iter::repeat_n(0, n));
    DealRecords {
        weekly,
        days: vec![],
    }
}

#[test]
fn a_deal_stays_while_the_base_fills_with_low_weeks() {
    // 全体は落ちていない。案件は直近 4 週の前まで 2 件ずつ来ていて、そこから 0 件。
    let totals = vec![100u64; SPAN];
    let now = records(SPAN - 4);
    let a = anchor(&now, &totals).unwrap();
    assert_eq!((a.k, a.base, a.recent), (0, 16, 0));
    // 何週先に進めても、減る前の 8 週（16 件）と比べ続ける。毎週の前の 8 週は 14・12・… と減っていく。
    for n in 1..=LONG_WEEKS as usize {
        let a = anchor(&shift(&now, n), &totals).unwrap_or_else(|| panic!("{n} 週先で消えた"));
        assert_eq!((a.k, a.base, a.recent), (n, 16, 0), "{n} 週先");
    }
    // 26 週より先は、比べる前の 8 週に減る前の週が残る間だけ（その分、比べる数は小さくなる）。
    let a = anchor(&shift(&now, 30), &totals).unwrap();
    assert_eq!((a.k, a.base), (LONG_WEEKS as usize, 8));
    assert!(anchor(&shift(&now, 31), &totals).is_none());
    // 戻った（直近 4 週が減る前の 35% を超えた）なら外れる。
    let mut back = shift(&now, 3);
    for w in &mut back.weekly[SPAN - 4..] {
        *w = 1;
    }
    assert!(anchor(&back, &totals).is_none());
}

#[test]
fn republishing_every_day_counts_from_the_first_time() {
    let act = |day: &str, again: bool, change: bool| Action {
        day: d(day),
        what: String::new(),
        change,
        again,
    };
    // 11/1 に初めて公開し、12/1 から毎日出し直している。
    let mut done = vec![act("2026-11-01", false, false)];
    for day in 1..=20 {
        done.push(act(&format!("2026-12-{day:02}"), true, false));
    }
    done.reverse();
    assert_eq!(acted_from(&done), Some(d("2026-12-01")));
    // 本文を変えたら、その日から数え直す（その後の出し直しは続きにする）。
    done.push(act("2026-12-15", false, true));
    assert_eq!(acted_from(&done), Some(d("2026-12-15")));
    // 22 日より空いた出し直しは、続きにしない。
    let done = vec![
        act("2026-12-30", true, false),
        act("2026-12-01", true, false),
    ];
    assert_eq!(acted_from(&done), Some(d("2026-12-30")));
    // 本文を変えた後に 1〜2 回出し直しただけなら、続きにせず最後に出し直した日に手を打ったとみなす。
    let once = vec![
        act("2026-12-08", true, false),
        act("2026-11-27", false, true),
    ];
    assert_eq!(acted_from(&once), Some(d("2026-12-08")));
    let twice = vec![
        act("2026-12-14", true, false),
        act("2026-12-08", true, false),
        act("2026-11-27", false, true),
    ];
    assert_eq!(acted_from(&twice), Some(d("2026-12-14")));
    // 3 回続けば、続きの最初の日（その前の本文の変更）から。
    let three = vec![
        act("2026-12-20", true, false),
        act("2026-12-14", true, false),
        act("2026-12-08", true, false),
        act("2026-11-27", false, true),
    ];
    assert_eq!(acted_from(&three), Some(d("2026-11-27")));
}

struct Scenario {
    base: Base,
    facts: HashMap<String, Facts>,
    apps: Vec<(NaiveDate, Vec<String>)>,
    touches: HashMap<String, Touch>,
    mtgs: HashMap<String, NaiveDate>,
    stages: HashMap<String, String>,
}
/// A: 手を打っていない。B: 12/9 に求人を公開し直した。C: 満了日が過ぎている（急に減った）。
/// E: 満了日が 1/10（30 日以内）。X: 満了日が過ぎているが減っていない。
/// F: 前の 8 週 5 件・直近 0 件（件数が少ない）。Z: 12 週とも 0 件。G: 減っていない。
fn scenario() -> Scenario {
    let mut records = vec![];
    let mut deals = vec![];
    for id in ["A", "B", "C", "E", "X", "F", "Z", "G"] {
        deal_with_jobs(&mut records, &mut deals, id, 2);
    }
    for c in 0..4 {
        deal_with_jobs(&mut records, &mut deals, &format!("P{c}"), 1);
    }
    let set = |deals: &mut Vec<Deal>, id: &str, f: &dyn Fn(&mut Deal)| {
        f(deals.iter_mut().find(|x| x.id == id).unwrap())
    };
    set(&mut deals, "C", &|x| {
        x.assignment.contract_expiration_date = Some("2026-12-20".into())
    });
    set(&mut deals, "X", &|x| {
        x.assignment.contract_expiration_date = Some("2026-12-01".into())
    });
    set(&mut deals, "E", &|x| {
        x.assignment.contract_expiration_date = Some("2027-01-10".into())
    });
    set(&mut deals, "A", &|x| {
        x.assignment.actionyotei = Some("2026-12-01".into())
    });
    let base = base(records, deals);
    let mut apps = vec![];
    for id in ["A", "B", "C", "E"] {
        apps.extend(apps_for(
            &format!("{id}-0"),
            &[2, 1, 2, 1, 2, 1, 2, 1, 0, 1, 0, 0],
        ));
    }
    apps.extend(apps_for("F-0", &[1, 0, 1, 1, 0, 1, 0, 1, 0, 0, 0, 0]));
    for id in ["G", "X"] {
        apps.extend(apps_for(&format!("{id}-0"), &[2; 12]));
    }
    for c in 0..4 {
        apps.extend(apps_for(&format!("P{c}-0"), &[2; 12]));
    }
    apps.push((d("2026-12-22"), vec!["B-0".into()]));
    let mut facts: HashMap<String, Facts> = HashMap::new();
    facts.insert(
        "B-0".into(),
        Facts {
            published: vec![d("2026-10-01"), d("2026-12-09")],
            ..Default::default()
        },
    );
    // A の求人は 11/24 に給与を下げ、10/20 に仕事内容を書き直した（どちらも 21 日より前）。
    facts.insert(
        "A-0".into(),
        Facts {
            changes: vec![
                Change {
                    field: "仕事内容",
                    day: d("2026-10-20"),
                    before: String::new(),
                    after: String::new(),
                },
                Change {
                    field: "給与",
                    day: d("2026-11-24"),
                    before: "月給 300,000円".into(),
                    after: "月給 240,000円".into(),
                },
            ],
            ..Default::default()
        },
    );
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
    // 録画に記録された MTG（HubSpot の MTG の記録より新しい）。
    let mtgs: HashMap<String, NaiveDate> =
        [("A".to_owned(), d("2026-12-03"))].into_iter().collect();
    let stages: HashMap<String, String> = [("C".to_owned(), "架空のステージ".to_owned())]
        .into_iter()
        .collect();
    Scenario {
        base,
        facts,
        apps,
        touches,
        mtgs,
        stages,
    }
}
fn run(s: &Scenario, weeks_later: u64) -> ProactiveResponse {
    let cals = HashMap::new();
    let input = Inputs {
        base: &s.base,
        facts: &s.facts,
        calendars: &cals,
        windows: Windows::of(d("2026-12-14") + Days::new(7 * weeks_later)),
        apps: &s.apps,
        today: d("2026-12-24") + Days::new(7 * weeks_later),
        owners: &[],
        touches: &s.touches,
        mtgs: &s.mtgs,
        stages: &s.stages,
    };
    assemble(&input).0
}

#[test]
fn dropped_deals_are_split_into_sections() {
    let s = scenario();
    let r = run(&s, 0);
    assert_eq!(r.recent, "11/23〜12/20");
    assert_eq!(r.base, "9/28〜11/22");
    assert_eq!((r.checked, r.eligible, r.dropped, r.zero), (12, 10, 4, 1));
    // 手を打っていない: A だけ。
    let open: Vec<&ProactiveItem> = r.open.iter().flat_map(|o| &o.items).collect();
    assert_eq!(open.len(), 1);
    let a = open[0];
    assert_eq!(a.deal_id, "A");
    assert_eq!(
        a.counts,
        "前の 8 週（9/28〜11/22）12 件 → 直近 4 週（11/23〜12/20）1 件（1 週あたり 前の 17%）"
    );
    assert_eq!(a.row.counts, "12 → 1");
    assert_eq!(a.row.since.as_deref(), Some("11/16 の週"));
    assert_eq!(a.row.last_action.as_deref(), Some("11/24"));
    assert_eq!(a.row.period, "9/28〜11/22");
    assert_eq!(
        a.row.reason.as_deref(),
        Some("11/24 に手を打ってから 3 週を過ぎても減ったまま")
    );
    assert_eq!(
        a.last_action,
        "11/24 給与（月給 300,000円 → 月給 240,000円）を変えた／10/20 仕事内容を変えた（最後は 11/24）"
    );
    // MTG は録画の記録（12/3）を使う。
    assert_eq!(a.contact, "MTG 12/3・送ったメール 11/24・電話 11/20");
    assert_eq!(
        a.next_action.as_deref(),
        Some("12/1（過ぎています）（内容は未入力）")
    );
    // 件数が少ないので、確率の数字は出さずに 1 行だけ。
    assert_eq!(
        a.small.as_deref(),
        Some("件数が少ないので、偶然のこともあります。")
    );
    assert!(a.anchor.is_none());
    // 直近 4 週より後（12/21〜12/24）の応募と、週の並び。
    assert_eq!(
        a.this_week.as_deref(),
        Some("12/21〜12/24 の応募 0 件（直近 4 週より後）")
    );
    assert_eq!(a.weeks.len(), 13);
    assert_eq!(a.weeks[0].part, "base");
    assert_eq!(a.weeks[8].part, "recent");
    assert_eq!(a.weeks[12].part, "now");
    assert_eq!(a.listings[0].records, "12 件 → 1 件");
    assert_eq!(a.listings_more, 1);
    assert!(a.budget.is_none());
    // 他社 = A 以外の案件の求人。満了日が過ぎた X も、比べる相手には入る。
    assert_eq!(
        a.peers,
        vec!["運転・近畿の他社 74%（前の 8 週 137 件 → 直近 4 週 51 件）".to_owned()]
    );
    // 手を打った後: B。
    assert_eq!(r.acted.len(), 1);
    let bb = &r.acted[0];
    assert_eq!(bb.deal_id, "B");
    assert_eq!(
        bb.last_action,
        "12/9 求人を公開し直した／10/1 求人を公開した（最後は 12/9）"
    );
    assert_eq!(
        bb.after.as_deref(),
        Some("12/9 より後の 15 日: 応募 1 件（前の 8 週の調子なら 約 3.2 件）。12/30 を過ぎても減ったままなら「手を打ってから 3 週たった・打っていない案件」に移ります。")
    );
    // 満了が近い: E だけ（満了日が過ぎた C は混ぜない）。
    assert_eq!(r.expiring.len(), 1);
    assert_eq!(r.expiring[0].deal_id, "E");
    assert_eq!(
        r.expiring[0].expires.as_deref(),
        Some("2027/01/10（あと 17 日）")
    );
    // 満了日が過ぎたまま: 減った C を先に、印と中身つきで。減っていない X は数だけ。
    let expired: Vec<(&str, bool)> = r
        .expired
        .iter()
        .map(|e| (e.deal_id.as_str(), e.item.is_some()))
        .collect();
    assert_eq!(expired, vec![("C", true), ("X", false)]);
    assert_eq!(r.expired[0].stage, "架空のステージ");
    assert_eq!(r.expired[0].expires, "2026/12/20");
    assert_eq!(r.expired[1].counts, "前の 8 週 16 件 → 直近 4 週 8 件");
    // 件数が少ない案件: F（数だけ）。
    assert_eq!(r.few.len(), 1);
    assert_eq!(r.few[0].counts, "前の 8 週 5 件 → 直近 4 週 0 件");
}

#[test]
fn dropped_deals_never_disappear_when_the_weeks_move_on() {
    // 応募がこれ以上来ないとして、1〜4 週先に進める。急に減った案件は、どの週でもどこかの欄に出る。
    let s = scenario();
    let now = sections(&run(&s, 0));
    let shown = |v: &&str| {
        matches!(
            *v,
            "open" | "acted" | "expiring" | "expired_dropped" | "long"
        )
    };
    let dropped: Vec<&String> = now
        .iter()
        .filter(|(_, v)| shown(v))
        .map(|(k, _)| k)
        .collect();
    assert_eq!(dropped, ["A", "B", "C", "E"]);
    for n in 1..=4 {
        let later = sections(&run(&s, n));
        for id in &dropped {
            let v = later.get(*id).copied();
            assert!(v.as_ref().is_some_and(shown), "{n} 週先に {id} が {v:?}");
        }
        // 12/9 に手を打った B は、12/30 を過ぎたら「手を打っていない」に移る。
        assert_eq!(later["B"], "open", "{n} 週先");
        // 1/10 に満了する E は、過ぎたら満了日が過ぎた欄に移る。
        assert_eq!(
            later["E"],
            if n >= 3 {
                "expired_dropped"
            } else {
                "expiring"
            },
            "{n} 週先"
        );
    }
    // 減ってから 12 週を過ぎても減ったままなら、別の欄に移す（消さない）。
    let later = sections(&run(&s, 13));
    assert_eq!((later["A"], later["B"]), ("long", "long"));
    // 進めた先では、減る前の 8 週と比べていることを書く。
    let r = run(&s, 2);
    let a = r
        .open
        .iter()
        .flat_map(|o| &o.items)
        .find(|i| i.deal_id == "A")
        .unwrap();
    assert_eq!(a.row.counts, "12 → 0");
    // 減る前の 8 週と比べているので、行の期間は画面の上の期間（2 週進めた 10/12〜12/6）と違う。
    assert_eq!(r.base, "10/12〜12/6");
    assert_eq!(a.row.period, "9/28〜11/22");
    assert_eq!(
        a.anchor.as_deref(),
        Some("2 週前の時点で急に減っていて、今も減ったままです。減る前の 8 週と比べています。")
    );
}

#[test]
fn budget_hint_ignores_listings_that_only_ended() {
    let mut records = vec![];
    let mut deals = vec![];
    deal_with_jobs(&mut records, &mut deals, "A", 2);
    // A-0 は高い求人で、直近 4 週の最初の週（11/23）で終えた。A-1 は安い求人で、ずっと同じ。
    records[0].publication_status = Some("掲載終了".into());
    let b = base(records, deals);
    let apps = apps_for("A-1", &[2, 1, 2, 1, 2, 1, 2, 1, 0, 0, 0, 0]);
    let expensive: BTreeMap<NaiveDate, Week> = weeks(14, |_| 0)
        .into_iter()
        .filter(|(day, _)| *day <= d("2026-11-23"))
        .map(|(day, mut v)| {
            v.cost = if day == d("2026-11-23") { 300 } else { 5000 };
            (day, v)
        })
        .collect();
    let facts_map: HashMap<String, Facts> = [
        ("A-0".to_owned(), facts(expensive)),
        ("A-1".to_owned(), facts(weeks(14, |_| 0))),
    ]
    .into_iter()
    .collect();
    let cal = Calendar::of(facts_map.get("A-1").map(|f| &f.weeks).into_iter()).unwrap();
    let cals: HashMap<&'static str, Calendar> = [("hrh", cal)].into_iter().collect();
    let input = Inputs {
        base: &b,
        facts: &facts_map,
        calendars: &cals,
        windows: Windows::of(d("2026-12-14")),
        apps: &apps,
        today: d("2026-12-24"),
        owners: &[],
        touches: &HashMap::new(),
        mtgs: &HashMap::new(),
        stages: &HashMap::new(),
    };
    let (r, _) = assemble(&input);
    let a = &r.open[0].items[0];
    assert!(a.budget.is_none(), "{:?}", a.budget);
}

#[test]
fn budget_hint_when_cost_and_views_fall_together() {
    let mut records = vec![];
    let mut deals = vec![];
    deal_with_jobs(&mut records, &mut deals, "A", 1);
    let b = base(records, deals);
    let apps = apps_for("A-0", &[2, 1, 2, 1, 2, 1, 2, 1, 0, 0, 0, 0]);
    // 前の 8 週は表示 1000 回・費用 800 円、直近 4 週は表示 200 回・費用 150 円。
    let w: BTreeMap<NaiveDate, Week> = weeks(14, |_| 0)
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
        mtgs: &HashMap::new(),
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
        Some("HRハッカー: 前の 8 週から直近 4 週の最後まで掲載していた求人の 1 求人 1 週あたりの費用 800 → 150 円、表示 1,000 → 200 回と、一緒に減っています。予算が下がっていないか確かめてください。")
    );
    // 状態の履歴で直近 4 週の中（12/15）に終えていたら、表示が最後の週まで残っていても出さない。
    let with_end = |end: &str| {
        let mut m = facts_map.clone();
        let f = m.get_mut("A-0").unwrap();
        f.history_from = Some(d("2026-10-09"));
        f.ended = Some(d(end));
        m
    };
    let ended = with_end("2026-12-15");
    let (r, _) = assemble(&Inputs {
        facts: &ended,
        ..input
    });
    assert!(r.open[0].items[0].budget.is_none());
    // 直近 4 週の後（12/21）に終えたなら、最後まで掲載していたので出す。
    let later = with_end("2026-12-21");
    let (r, _) = assemble(&Inputs {
        base: &b,
        facts: &later,
        calendars: &cals,
        windows: Windows::of(d("2026-12-14")),
        apps: &apps,
        today: d("2026-12-24"),
        owners: &[],
        touches: &HashMap::new(),
        mtgs: &HashMap::new(),
        stages: &HashMap::new(),
    });
    assert!(r.open[0].items[0].budget.is_some());
}

#[test]
fn publishing_and_ending_are_read_from_the_status_history() {
    let at =
        |s: &str| -> DateTime<Utc> { DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc) };
    let h = vec![
        (at("2026-12-01T01:00:00Z"), "公開前".to_owned()),
        (at("2026-12-09T01:00:00Z"), "公開中".to_owned()),
        (at("2026-12-10T01:00:00Z"), "公開中".to_owned()),
        (at("2026-12-18T01:00:00Z"), "公開終了".to_owned()),
    ];
    assert_eq!(published_days(&h), vec![d("2026-12-09")]);
    assert_eq!(ended_day(&h), Some(d("2026-12-18")));
    assert_eq!(ended_day(&h[..3]), None);
    assert!(is_notice("年末年始の応募者対応について"));
    assert!(is_applicant_report("【応募者発生のご連絡】架空の会社"));
    assert!(!is_applicant_report("Re: 【応募者発生のご連絡】架空の会社"));
    assert!(!is_applicant_report("【お打ち合わせ実施の御礼】架空の会社"));
}

#[test]
fn extras_edited_on_many_deals_the_same_day_are_a_template() {
    let mut records = vec![];
    let mut deals = vec![];
    for k in 0..20 {
        deal_with_jobs(&mut records, &mut deals, &format!("T{k}"), 1);
    }
    let b = base(records, deals);
    let edit = |day: &str| Change {
        field: EXTRAS,
        day: d(day),
        before: String::new(),
        after: String::new(),
    };
    let mut facts_map: HashMap<String, Facts> = HashMap::new();
    for k in 0..20 {
        // 11/13 に 12 件（6 割）の案件の求人で補足の項目が変わった（ひな形）。
        let mut changes = if k < 12 {
            vec![edit("2026-11-13")]
        } else {
            vec![]
        };
        if k == 0 {
            // T0 だけは 12/1 に自分で補足の項目を変えた。
            changes.push(edit("2026-12-01"));
        }
        facts_map.insert(
            format!("T{k}-0"),
            Facts {
                changes,
                history_from: Some(d("2026-10-09")),
                ..Default::default()
            },
        );
    }
    let cals = HashMap::new();
    let input = Inputs {
        base: &b,
        facts: &facts_map,
        calendars: &cals,
        windows: Windows::of(d("2026-12-14")),
        apps: &[],
        today: d("2026-12-24"),
        owners: &[],
        touches: &HashMap::new(),
        mtgs: &HashMap::new(),
        stages: &HashMap::new(),
    };
    let l = layout(&b);
    let t = template_days(&input, &l);
    assert_eq!(t, [d("2026-11-13")].into_iter().collect());
    let deal = |id: &str| b.index.deals.iter().find(|x| x.id == id).unwrap();
    let days: Vec<NaiveDate> = actions(&input, &l, deal("T0"), &t)
        .iter()
        .map(|a| a.day)
        .collect();
    assert_eq!(days, vec![d("2026-12-01")]);
    assert!(actions(&input, &l, deal("T1"), &t).is_empty());
}

#[test]
fn option_contracts_are_not_listed_as_past_expiry() {
    // O: オプションの契約で、満了日が過ぎていて、応募が急に減った。Q: オプションで、満了日が過ぎていて、減っていない。
    // R: ふつうの契約で、満了日が過ぎていて、減っていない。
    let mut records = vec![];
    let mut deals = vec![];
    for id in ["O", "Q", "R"] {
        deal_with_jobs(&mut records, &mut deals, id, 1);
    }
    for x in deals.iter_mut() {
        x.assignment.contract_expiration_date = Some("2026-11-30".into());
        if x.id != "R" {
            x.stage = Some("1281526627".into());
        }
    }
    let b = base(records, deals);
    let mut apps = apps_for("O-0", &[2, 1, 2, 1, 2, 1, 2, 1, 0, 1, 0, 0]);
    for id in ["Q", "R"] {
        apps.extend(apps_for(&format!("{id}-0"), &[2; 12]));
    }
    let input = Inputs {
        base: &b,
        facts: &HashMap::new(),
        calendars: &HashMap::new(),
        windows: Windows::of(d("2026-12-14")),
        apps: &apps,
        today: d("2026-12-24"),
        owners: &[],
        touches: &HashMap::new(),
        mtgs: &HashMap::new(),
        stages: &HashMap::new(),
    };
    let (r, _) = assemble(&input);
    let at = sections(&r);
    assert_eq!(at.get("O").copied(), Some("open"));
    assert_eq!(at.get("Q"), None);
    assert_eq!(at.get("R").copied(), Some("expired"));
    let o = &r.open[0].items[0];
    assert!(o.expires.is_none() && o.stage.is_none());
}

#[test]
fn acted_deals_say_where_they_move() {
    // 12 週前の時点で減った（7/6〜8/30 に週 2 件、その後 0 件）案件に、12/9 に手を打った。
    // 3 週を過ぎる頃には 12 週を過ぎるので、畳んだ欄に移る。
    let mut records = vec![];
    let mut deals = vec![];
    deal_with_jobs(&mut records, &mut deals, "L", 1);
    let b = base(records, deals);
    let apps: Vec<(NaiveDate, Vec<String>)> = (0..16)
        .map(|i| {
            (
                d("2026-07-06") + Days::new(7 * (i / 2)),
                vec!["L-0".to_owned()],
            )
        })
        .collect();
    let facts: HashMap<String, Facts> = [(
        "L-0".to_owned(),
        Facts {
            published: vec![d("2026-10-01"), d("2026-12-09")],
            ..Default::default()
        },
    )]
    .into_iter()
    .collect();
    let input = Inputs {
        base: &b,
        facts: &facts,
        calendars: &HashMap::new(),
        windows: Windows::of(d("2026-12-14")),
        apps: &apps,
        today: d("2026-12-24"),
        owners: &[],
        touches: &HashMap::new(),
        mtgs: &HashMap::new(),
        stages: &HashMap::new(),
    };
    let (r, _) = assemble(&input);
    let l = &r.acted[0];
    assert!(
        l.after
            .as_deref()
            .is_some_and(|t| t.ends_with("12/30 を過ぎても減ったままなら「12 週を過ぎても減ったままの案件（畳んだ欄）」に移ります。")),
        "{:?}",
        l.after
    );
    // 日付を進めた計算があれば、その結果から書く（1 週先で外れるなら「外れます」）。
    let ahead: Ahead = [(1u64, BTreeMap::new())].into_iter().collect();
    let (r, _) = assemble_with(&input, Some(&ahead));
    assert!(
        r.acted[0]
            .after
            .as_deref()
            .is_some_and(|t| t.contains("この知らせから外れます")),
        "{:?}",
        r.acted[0].after
    );
}

#[test]
fn earlier_lists_only_the_ended_contract_once() {
    // A: 稼働中で、応募が急に減った案件。E: 終わった契約。B: 別の稼働中の契約。
    let mut records = vec![];
    for k in 0..2 {
        let mut row = job(&format!("A-{k}"), "A", "220000", "公開中");
        // 今の契約は A。2 つの求人とも、終わった契約 E と、稼働中の契約 B が付いている。
        row.current_deal = Some("A".into());
        row.deal_ids = vec!["A".into(), "E".into(), "B".into()];
        records.push(row);
    }
    let mut e = deal("E", "11");
    e.stage = Some(owner_todo::ENDED_STAGES[0].into());
    let b = base(records, vec![deal("A", "11"), deal("B", "11"), e]);
    let apps = apps_for("A-0", &[2, 1, 2, 1, 2, 1, 2, 1, 0, 0, 0, 0]);
    let input = Inputs {
        base: &b,
        facts: &HashMap::new(),
        calendars: &HashMap::new(),
        windows: Windows::of(d("2026-12-14")),
        apps: &apps,
        today: d("2026-12-24"),
        owners: &[],
        touches: &HashMap::new(),
        mtgs: &HashMap::new(),
        stages: &HashMap::new(),
    };
    let (r, _) = assemble_with(&input, None);
    let a = &r.open[0].items[0];
    assert_eq!(a.deal_id, "A");
    // 終わった契約 E だけ。稼働中の B と A 自身は入らず、2 つの求人に付いていても 1 回だけ。
    assert_eq!(a.earlier, vec!["E".to_owned()]);
}

/// D155: 紹介料の取引と、名前だけでオプションと分かる取引は、案件管理と同じく入れない。
/// ステージがオプションの契約は、満了日の扱いが違うので今までどおり入れる (ADR-049)
#[test]
fn referral_and_name_only_option_deals_are_not_candidates() {
    let mut referral = deal("2", "c1");
    referral.name = Some("9月分紹介料＿架空の会社".into());
    let mut named_option = deal("3", "c1");
    named_option.name = Some("求人追加①＿架空の会社".into());
    let mut staged_option = deal("4", "c1");
    staged_option.stage = Some("1049738304".into());
    let b = base(
        vec![],
        vec![deal("1", "c1"), referral, named_option, staged_option],
    );
    let ids: Vec<&str> = candidates(&b).iter().map(|d| d.id.as_str()).collect();
    assert_eq!(ids, vec!["1", "4"]);
}
