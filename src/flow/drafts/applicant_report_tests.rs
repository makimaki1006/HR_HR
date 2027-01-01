//! 値はすべて架空。

use chrono::NaiveDate;

use super::*;
use crate::flow::detect::{detect, DetectCtx, OwnerInfo};
use crate::flow::rules::{resolve, FlowConfig};
use crate::flow::tests::{at, pipelines};
use std::collections::BTreeSet;

fn day(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

fn deal(missing: &[(&str, &str)]) -> UnreportedDeal {
    UnreportedDeal {
        deal_id: "11".into(),
        deal_name: "架空の取引".into(),
        pipeline: "21596025".into(),
        stage: "1".into(),
        consultant: "201".into(),
        owner: "101".into(),
        missing: (missing.iter())
            .map(|(i, d)| MissingApp {
                id: i.to_string(),
                day: day(d),
                entered: day(d),
            })
            .collect(),
        sheet_url: Some("https://docs.google.com/spreadsheets/d/x/edit".into()),
        ..Default::default()
    }
}

fn tasks(now: &str, d: &UnreportedDeal) -> Vec<FlowTask> {
    tasks_with(now, d, &BTreeSet::new(), None)
}

/// `marks` は「済み」にした行の番号
fn tasks_with(
    now: &str,
    d: &UnreportedDeal,
    marks: &BTreeSet<String>,
    go_live: Option<&str>,
) -> Vec<FlowTask> {
    let cfg = FlowConfig::default_rules();
    let (rules, _) = resolve(&cfg, &pipelines());
    let rule = rules.iter().find(|r| r.rule.id == "J21b").unwrap();
    let (days, yearly) = cfg.holiday_set();
    let cal = BusinessCalendar::new(days, yearly);
    let owners = [(
        "201".to_string(),
        OwnerInfo {
            email: "cs1@example.com".into(),
            name: "架空 二郎".into(),
            teams: vec![],
            active: true,
        },
    )]
    .into_iter()
    .collect();
    let ctx = DetectCtx {
        now: at(now),
        cal: &cal,
        roles: &cfg.roles,
        role_candidates: &cfg.role_candidates,
        owners: &owners,
        fallback_email: "",
        portal_id: "1234",
        done: &marks.iter().cloned().collect(),
        marked: &Default::default(),
        default_lookback_days: 90,
        go_live: go_live.map(day),
    };
    let today = ctx.now.date_naive();
    // 本番と同じ番号の作り方で、印を引く
    let done = |day: NaiveDate| {
        marks.contains(&format!(
            "{RULE}:{}:{}",
            d.deal_id,
            midnight(day).timestamp()
        ))
    };
    let r = record(d, today, today, &cal, done);
    detect(rule, &Vec::from_iter(r), &ctx).tasks
}

#[test]
fn 応募の日から1営業日でコンサル担当のやることになる() {
    // 金曜の応募は、月曜に出る
    let d = deal(&[("901", "2026-12-18"), ("902", "2026-12-20")]);
    assert!(tasks("2026-12-20T10:00:00+09:00", &d).is_empty());
    let t = tasks("2026-12-21T10:00:00+09:00", &d).remove(0);
    assert_eq!(t.object_id, "11");
    assert_eq!(t.assignee_email.as_deref(), Some("cs1@example.com"));
    assert_eq!(t.due_on, "2026-12-21");
    assert_eq!(t.title, "架空の取引（報告の記録が見つからない応募 2 件）");
    assert_eq!(t.app_url.as_deref(), Some("/app/job-copy?deal=11"));
    assert!(t.has_draft && t.can_mark_done);
}

#[test]
fn 前から残っているものかは一番新しい応募で決める() {
    // 12/29〜1/3 は休み。12/25 の応募は 12/28、12/26 以降の応募は 1/4 に出す
    let (now, g) = ("2026-12-28T10:00:00+09:00", Some("2027-01-04"));
    let one = |d: &UnreportedDeal| tasks_with(now, d, &BTreeSet::new(), g).remove(0);
    let old = one(&deal(&[("1", "2026-12-24"), ("2", "2026-12-25")]));
    let mixed = one(&deal(&[("1", "2026-12-24"), ("2", "2026-12-26")]));
    let carried = |t: &FlowTask| crate::flow::worker::is_carried(t, g.map(day));
    assert!(carried(&old) && !carried(&mixed));
    assert_eq!(
        (mixed.due_on.as_str(), mixed.overdue_days),
        ("2027-01-04", 0)
    );
}

#[test]
fn 済みの後は新しい応募が来たときだけまた出る() {
    let all = [
        ("1", "2026-12-14"),
        ("2", "2026-12-15"),
        ("3", "2026-12-17"),
    ];
    let mut marks = BTreeSet::new();
    let t = tasks_with("2026-12-16T10:00:00+09:00", &deal(&all[..2]), &marks, None).remove(0);
    marks.insert(t.key.clone());
    let show = |now: &str, d: &UnreportedDeal| tasks_with(now, d, &marks, None);
    // 同じ応募・古い応募が外れただけ・新しい方の記録が見つかっただけでは、出ない
    for left in [&all[..2], &all[1..2], &all[..1]] {
        assert!(
            show("2026-12-17T10:00:00+09:00", &deal(left)).is_empty(),
            "{left:?}"
        );
    }
    // 新しい応募は、出す日 (1 営業日後) になったら、その応募だけで出る
    assert!(show("2026-12-17T10:00:00+09:00", &deal(&all)).is_empty());
    let again = show("2026-12-18T10:00:00+09:00", &deal(&all)).remove(0);
    assert_ne!(again.key, t.key);
    assert_eq!(
        again.title,
        "架空の取引（報告の記録が見つからない応募 1 件）"
    );
    assert_eq!(again.due_on, "2026-12-18");
    // 応募の日は前でも、済みの後に HubSpot に入った応募は、入った日の翌日に出る
    let mut late = deal(&[("1", "2026-12-14"), ("4", "2026-12-15")]);
    late.missing[1].entered = day("2026-12-17");
    assert!(show("2026-12-17T18:00:00+09:00", &late).is_empty());
    assert_eq!(show("2026-12-18T10:00:00+09:00", &late).len(), 1);
}

/// 遅れて入った応募の行を済みにしても、同じ日に後から入った応募は消えない
#[test]
fn 済みにした日に入った応募も必ずまた出る() {
    let mut d = deal(&[("1", "2026-12-15"), ("2", "2026-12-14")]);
    d.missing[1].entered = day("2026-12-16"); // 取り込みが遅れた
    let morning = tasks("2026-12-16T09:00:00+09:00", &d).remove(0);
    let marks = BTreeSet::from([morning.key]);
    // 午後に普通の応募が入る。翌日、遅れた応募と一緒に出る
    let late = MissingApp {
        id: "3".into(),
        day: day("2026-12-16"),
        entered: day("2026-12-16"),
    };
    d.missing.push(late);
    assert!(tasks_with("2026-12-16T17:00:00+09:00", &d, &marks, None).is_empty());
    let next = tasks_with("2026-12-17T09:00:00+09:00", &d, &marks, None).remove(0);
    assert!(next.title.contains("2 件"), "{}", next.title);

    // 集計が前の日の分なら、その日の続きが入っていないかもしれないので、その日は番号に使わない
    let cal = BusinessCalendar::default();
    let (a, today) = (deal(&[("1", "2026-12-15")]), day("2026-12-16"));
    let none = |_: NaiveDate| false;
    assert!(pending(&a.missing, day("2026-12-15"), today, &cal, none).is_none());
    assert!(pending(&a.missing, today, today, &cal, none).is_some());
}

#[test]
fn 応募は番号とリンクだけで_送っていないとは言わない() {
    let mut d = deal(&[("901", "2026-12-18"), ("902", "2026-12-20")]);
    d.uncertain = 3;
    let x = draft(Some(&d), "1234");
    let labels: Vec<&str> = x.sources.iter().map(|s| s.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "顧客シートを開く",
            "応募 901（応募日 12/18）",
            "応募 902（応募日 12/20）"
        ]
    );
    assert_eq!(
        x.sources[1].url.as_deref(),
        Some("https://app.hubspot.com/contacts/1234/record/0-421/901/")
    );
    let text = serde_json::to_string(&x).unwrap();
    assert!(!text.contains("送っていません") && !text.contains("未報告"));
    assert!(x.warnings[0].contains("ほかに 3 件"));
    // 担当と管理者だけに見せる。書く・送る動きは無い
    assert_eq!(x.audience, FlowAudience::Owner);
    assert!(x.would_write.is_empty() && x.would_send.is_empty() && x.switch.is_none());
    // 記録が見つかった後
    let x = draft(None, "1234");
    assert!(x.sources.is_empty() && x.body_text.unwrap().contains("ありません"));
}

#[tokio::test]
async fn 記録を読めなければ理由を出して作らない() {
    // 試験では案件管理の読み取りを登録していない
    assert!(read(vec![], Duration::ZERO, &BusinessCalendar::default())
        .await
        .unwrap_err()
        .starts_with("報告の記録が読めません"));
}

/// どの日の応募も、連休をはさんで一度は必ず出る (応募の日から 1 営業日〜5 営業日)
#[test]
fn 休みが続いても応募は一度は必ず出る() {
    let (days, yearly) = FlowConfig::default_rules().holiday_set();
    let cal = BusinessCalendar::new(days, yearly);
    assert_eq!(oldest(day("2026-12-18"), &cal), day("2026-12-11"));
    let start = day("2026-04-01");
    for n in 0..330 {
        let applied = start + chrono::Duration::days(n);
        let shown = (0..30)
            .map(|k| applied + chrono::Duration::days(k))
            .filter(|t| cal.is_business_day(*t))
            .filter(|t| *t >= cal.add(applied, 1) && applied >= oldest(*t, &cal))
            .count();
        assert_eq!(shown, 5, "{applied}");
        // メールの本文を持つ日数に収まる
        let last = cal.add(applied, KEEP_BUSINESS_DAYS);
        assert!((last - applied).num_days() <= 14, "{applied}");
    }
    let r = Unreported {
        old_facts: Some(at("2026-12-18T07:05:00+09:00")),
        ..Default::default()
    };
    assert!(old_note(&r).unwrap().contains("12/18 07:05 の分"));
    assert!(old_note(&Unreported::default()).is_none());
}
