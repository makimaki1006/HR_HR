//! 件数だけを出す行で、最後の動きが半年より前の分を数えない線 (D273) の試験。値はすべて架空。

use serde_json::{json, Value};

use super::super::read::{counted_groups, plan, STALE_LEFT_OUT};
use super::super::rules::{Aggregate, Condition, Rule, StaleSpec};
use super::*;

/// 今日。線は 2026-06-16
const DAY: &str = "2026-12-16T10:00:00+09:00";

/// 検索の条件の値の大きさ (日付だけの項目は UTC の 0 時)
fn ms(v: &str) -> i64 {
    if let Ok(n) = v.parse::<i64>() {
        return n;
    }
    match v.parse::<NaiveDate>() {
        Ok(d) => d.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp_millis(),
        Err(_) => at(v).timestamp_millis(),
    }
}

/// HubSpot の検索の条件に、この記録が当てはまるか
fn hit(f: &Value, r: &FlowRecord) -> bool {
    let name = f["propertyName"].as_str().unwrap();
    let have = match name {
        "dealstage" | "hs_pipeline_stage" => Some(r.stage.as_str()),
        "pipeline" | "hs_pipeline" => Some(r.pipeline.as_str()),
        p => r.prop(p),
    };
    let op = f["operator"].as_str().unwrap();
    let Some(have) = have else {
        return op == "NOT_HAS_PROPERTY";
    };
    let value = || ms(f["value"].as_str().unwrap());
    match op {
        "HAS_PROPERTY" => true,
        "NOT_HAS_PROPERTY" => false,
        "EQ" => f["value"] == have,
        "IN" => (f["values"].as_array().unwrap()).contains(&json!(have)),
        "NOT_IN" => !(f["values"].as_array().unwrap()).contains(&json!(have)),
        "GTE" => ms(have) >= value(),
        "LTE" => ms(have) <= value(),
        "LT" => ms(have) < value(),
        "BETWEEN" => ms(have) >= value() && ms(have) <= ms(f["highValue"].as_str().unwrap()),
        op => panic!("{op}"),
    }
}

/// この記録を (全部の件数, 線を引いた後の件数) がいくつと数えるか。検索 1 回の中の重なりは 1 件
fn counted(run: &Run, id: &str, r: &FlowRecord) -> (usize, usize) {
    let mut rule = run.rule(id).clone();
    let today = at(DAY).date_naive();
    let p = plan(&rule, &pipelines(), today, &run.cal, 90, false).unwrap();
    let mut n = |line: bool| {
        if !line {
            rule.rule.stale = None;
        }
        let groups = p
            .searches
            .iter()
            .flat_map(|s| s.groups.iter().map(move |g| (s, g)));
        groups
            .filter(|(s, g)| {
                let found = counted_groups(&rule, today, s, g, p.lo_ms, p.hi_ms);
                assert!(found.len() <= 5);
                let mut sum = 0;
                for g in &found {
                    let f = g["filters"].as_array().unwrap();
                    assert!(f.len() <= 6, "{id}: {f:?}");
                    sum += f.len();
                }
                assert!(sum <= 18, "{id}");
                (found.iter()).any(|g| g["filters"].as_array().unwrap().iter().all(|f| hit(f, r)))
            })
            .count()
    };
    let kept = n(true);
    (n(false), kept)
}

fn deal(stage: (&str, &str), entered: &str, props: &[(&str, &str)]) -> FlowRecord {
    staged("1", stage.0, stage.1, entered, props)
}

const BLOCKED: (&str, &str) = ("753186575", "1095387444");
const UNREACHED: (&str, &str) = ("753186575", "1095387443");
const HQ: (&str, &str) = ("default", "1404735259");

/// 架電日・最終コンタクトの新しい方で見る。境目の日は数え、前の日は数えない。
/// まとめてステージを移しただけの取引は、電話が古ければ数えない
#[test]
fn 最後の動きが半年より前の取引は数えない() {
    let run = Run::new();
    let moved = "2026-12-01T01:00:00Z";
    for (id, stage) in [("J04h", BLOCKED), ("J04j", UNREACHED), ("J04i", HQ)] {
        for (call, contact, entered, want) in [
            ("2026-06-16", "", moved, 1),
            ("2026-06-15", "", moved, 0),
            ("", "2026-06-16T00:00:00+09:00", moved, 1),
            ("", "2026-06-15T23:59:59+09:00", moved, 0),
            // どちらかが新しければ数える。両方新しくても 1 件
            ("2026-06-15", "2026-06-16T00:00:00+09:00", moved, 1),
            ("2026-06-16", "2025-01-10T10:00:00+09:00", moved, 1),
            ("2026-12-01", "2026-12-01T10:00:00+09:00", moved, 1),
            ("2026-06-15", "2026-06-15T10:00:00+09:00", moved, 0),
            // 両方空なら、今のステージに入った日
            ("", "", "2026-06-16T00:00:00+09:00", 1),
            ("", "", "2026-06-15T23:59:59+09:00", 0),
            // 電話が新しければ、ステージに入ったのが古くても数える
            ("2026-12-01", "", "2025-01-10T01:00:00Z", 1),
        ] {
            let r = deal(
                stage,
                entered,
                &[("risuto_kadennbi", call), ("notes_last_contacted", contact)],
            );
            assert_eq!(
                counted(&run, id, &r),
                (1, want),
                "{id} {call} {contact} {entered}"
            );
        }
    }
}

/// 電話した分だけを入れるステージ・日付が過ぎた分も入れるステージでも、条件の数は上限に収まり、二重に数えない
#[test]
fn 分けて数えるステージでも線は同じ() {
    let run = Run::new();
    let agent = ("681393283", "4766234337");
    for (next, call, old_call, contact, want) in [
        ("", "2026-06-16", "", "", (1, 1)),
        ("", "2026-06-15", "", "", (1, 0)),
        (
            "2026-12-01",
            "2026-06-16",
            "2024-01-10",
            "2026-12-01T10:00:00+09:00",
            (1, 1),
        ),
        (
            "2026-12-01",
            "2026-06-15",
            "",
            "2026-06-16T10:00:00+09:00",
            (1, 1),
        ),
        // 使われていない古い項目だけに日がある: 架電日も最終コンタクトも空なので、ステージに入った日
        ("", "", "2024-01-10", "", (1, 1)),
        ("2026-12-01", "", "2024-01-10", "", (1, 1)),
        ("", "", "2024-01-10", "2026-06-15T10:00:00+09:00", (1, 0)),
        // もとから数えない分
        ("2027-01-20", "2026-12-01", "", "", (0, 0)),
        ("", "", "", "2026-12-01T10:00:00+09:00", (0, 0)),
    ] {
        let r = deal(
            agent,
            "2026-12-01T01:00:00Z",
            &[
                ("risuto_saikadennbi", next),
                ("risuto_kadennbi", call),
                ("bpo_20", old_call),
                ("notes_last_contacted", contact),
            ],
        );
        assert_eq!(
            counted(&run, "J04i", &r),
            want,
            "{next} {call} {old_call} {contact}"
        );
    }
}

/// かけ直す日を人が入れ、それが半年以内に過ぎた取引は、電話が古くても数える。
/// かけ直す日が古いことは、外す理由にしない (電話が無い取引は、ステージに入った日で見る)
#[test]
fn かけ直す日が半年以内なら数える() {
    let run = Run::new();
    let agent = ("681393283", "4766234337");
    for (stage, next, call, want) in [
        (HQ, "2026-12-01", "2026-05-20", 1),
        (HQ, "2026-06-16", "2026-05-20", 1),
        (HQ, "2026-06-15", "2026-05-20", 0),
        (HQ, "", "2026-05-20", 0),
        (HQ, "2026-06-15", "", 1),
        (HQ, "2026-12-01", "2026-12-01", 1),
        (agent, "2026-12-01", "2026-05-20", 1),
        (agent, "2026-06-15", "2026-05-20", 0),
    ] {
        let props = [("risuto_saikadennbi", next), ("risuto_kadennbi", call)];
        let r = deal(stage, "2026-12-01T01:00:00Z", &props);
        assert_eq!(counted(&run, "J04i", &r), (1, want), "{next} {call}");
        // BPO の 2 つの行も同じ
        for (id, stage) in [("J04h", BLOCKED), ("J04j", UNREACHED)] {
            let r = deal(stage, "2026-12-01T01:00:00Z", &props);
            assert_eq!(counted(&run, id, &r), (1, want), "{id} {next} {call}");
        }
    }
}

/// 応募は応募日で見る (まとめて取り込んだ応募は、作成日では新しく見える)。応募日が空なら作成日
#[test]
fn 応募は応募日で見る() {
    let run = Run::new();
    for (applied, created, want) in [
        ("2026-06-16", "2026-07-20T01:00:00Z", 1),
        ("2026-06-15", "2026-07-20T01:00:00Z", 0),
        ("", "2026-06-16T00:00:00+09:00", 1),
        ("", "2026-06-15T23:59:59+09:00", 0),
    ] {
        let r = rec(
            "1",
            "t_3c8f8179ebedb62c890f1cf2c73ff9c8",
            "1343099551",
            &[
                ("ichijitaiounoumu", "必要"),
                ("hs_createdate", created),
                ("yingmuri", applied),
            ],
        );
        assert_eq!(
            counted(&run, "J21old", &r),
            (1, want),
            "{applied} {created}"
        );
    }
}

/// 線を引くのは、件数でまとめて出す 4 つの行だけ
#[test]
fn 線を引く行と月数() {
    let run = Run::new();
    let counted: Vec<&str> = (run.rules.iter())
        .filter(|r| r.rule.stale.is_some() && r.rule.aggregate == Some(Aggregate::CountTotal))
        .map(|r| r.rule.id.as_str())
        .collect();
    assert_eq!(counted, ["J04h", "J04j", "J04i", "J21old"]);
    // 1 件ずつの応募の行は、応募日を読まない
    assert!(!run
        .rule("J21")
        .properties()
        .contains(&"yingmuri".to_string()));
    let day = |s: &str| s.parse::<NaiveDate>().unwrap();
    let months = |months| StaleSpec {
        months,
        properties: vec!["risuto_kadennbi".into()],
        keep_if_recent: None,
    };
    // 月末は、その月の最後の日にそろえる
    assert_eq!(months(6).line(day("2026-08-31")), day("2026-02-28"));
    assert_eq!(months(3).line(day("2027-01-04")), day("2026-10-04"));
    assert_eq!(
        [3, 6, 12, 18].map(|m| months(m).span()),
        ["3 か月", "半年", "1 年", "18 か月"]
    );
    let change = |id: &str, f: &dyn Fn(&mut Rule)| {
        let mut c = FlowConfig::default_rules();
        f(c.rules.iter_mut().find(|r| r.id == id).unwrap());
        c
    };
    assert!(change("J04j", &|r| r.stale = Some(months(3)))
        .validate()
        .is_ok());
    let old = change("J04j", &|r| r.stale = None);
    assert!(old.validate().is_ok());
    assert_eq!(old.rules_without_volume().len(), 1);
    for (id, months, prop) in [
        ("J04j", 0, "risuto_kadennbi"),
        ("J04j", 121, "risuto_kadennbi"),
        ("J04j", 6, "record:order_sent"),
        // ほかの行には書けない
        ("J11", 6, "risuto_kadennbi"),
        ("J04", 6, "risuto_kadennbi"),
        ("J15c", 6, "risuto_kadennbi"),
    ] {
        let c = change(id, &|r| {
            r.stale = Some(StaleSpec {
                months,
                properties: vec![prop.into()],
                keep_if_recent: None,
            })
        });
        assert!(c.validate().is_err(), "{id} {months} {prop}");
    }
    // 条件を足して 1 まとまりの上限を超える表は、保存のときに断る
    let over = change("J04i", &|r| {
        for p in ["bpo_13", "date_of_next_action"] {
            r.conditions.push(Condition::Empty { property: p.into() });
        }
    });
    let (rules, _) = resolve(&over, &pipelines());
    let limits = |rules: &[ResolvedRule]| {
        super::super::read::search_limit_problems(
            rules,
            &pipelines(),
            at(DAY).date_naive(),
            &run.cal,
            90,
        )
    };
    assert!(!limits(&rules).is_empty());
    assert!(limits(&run.rules).is_empty());
}

/// 外した件数は行に 1 行で添える。数える分が無ければ行は出さない
#[test]
fn 外した件数を行に書く() {
    let run = Run::new();
    let row = |n: u32, left_out: &str| {
        let mut r = deal(
            UNREACHED,
            "2026-12-01T01:00:00Z",
            &[(STALE_LEFT_OUT, left_out)],
        );
        r.weight = Some(n);
        run.at("J04j", DAY, &[r]).tasks
    };
    let t = &row(40, "1200")[0];
    assert_eq!(t.count, Some(40));
    assert!(t
        .action
        .ends_with("（最後の動きが半年より前の 1200 件は数えていません）"));
    assert!(!row(40, "0")[0].action.contains("数えていません"));
    assert!(row(0, "1200").is_empty());
}
