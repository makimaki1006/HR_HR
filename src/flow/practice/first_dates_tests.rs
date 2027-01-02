//! 初回 MTG の候補日と CS の選定の試験。道具は「アポの引き渡し」の試験と同じ。CS の予定は偽物で、値はすべて架空。

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Duration, NaiveDateTime, TimeZone};

use super::first_dates::{
    save, view, FlowPracticeDates, FlowPracticeDatesStep as Step, Look, Seen,
};
use super::first_mtg::choose;
use super::gate::Stopped;
use super::handover_tests::{kit, Kit, BOSS, DEAL};
use super::store;
use crate::flow::detect::jst;
use crate::flow::drafts::cs_assigned::Busy;
use crate::flow::records::Who;

const A_YOMI: &str = "52035891";

/// n 日後の 10:00
fn day(n: i64) -> String {
    let d = store::now_at(None).date_naive() + Duration::days(n);
    format!("{d}T10:00")
}

fn busy(at: &str, minutes: Option<u32>) -> Busy {
    let t = NaiveDateTime::parse_from_str(at, "%Y-%m-%dT%H:%M").unwrap();
    let start: DateTime<_> = jst().from_local_datetime(&t).unwrap();
    Busy {
        start,
        minutes,
        topic: String::new(),
    }
}

/// 担当者の番号 → 埋まっている時間。無い人は読めなかった
fn look(of: &[(&str, Vec<Busy>)]) -> Look {
    let of: BTreeMap<String, Vec<Busy>> = (of.iter())
        .map(|(id, b)| (id.to_string(), b.clone()))
        .collect();
    Arc::new(move |o, _, _| {
        let got = match of.get(&o.id) {
            Some(b) => Seen {
                busy: b.clone(),
                ..Default::default()
            },
            None => Seen {
                problem: Some("読めない"),
                ..Default::default()
            },
        };
        Box::pin(async move { got })
    })
}

async fn start(extra: &[(&'static str, &'static str)]) -> Kit {
    let k = kit("602").await;
    let mut f = k.hs.lock().unwrap();
    f.extra = vec![("dealstage", A_YOMI)];
    f.extra.extend(extra);
    drop(f);
    k
}

fn loads() -> Option<BTreeMap<String, u32>> {
    Some([("501".to_string(), 5), ("603".to_string(), 2)].into())
}

async fn see(k: &Kit, l: &Look) -> FlowPracticeDates {
    view(&k.gate, DEAL, l, loads()).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn 候補日を入れると_空いているcsが担当件数の少ない順に並ぶ() {
    let k = start(&[]).await;
    let l = look(&[
        ("501", vec![]),
        // 1 つ目の候補日の途中に会議がある
        (
            "603",
            vec![busy(&day(7).replace("10:00", "11:00"), Some(60))],
        ),
    ]);
    let v = see(&k, &l).await;
    assert_eq!((v.step, v.fs.as_str()), (Step::Ask, "架空 次郎"));

    // 並びと重なりはそろえて残す
    save(&k.gate, DEAL, &[day(8), day(7), day(8)], BOSS)
        .await
        .unwrap();
    let v = see(&k, &l).await;
    assert_eq!(v.step, Step::Pick, "{v:?}");
    let dates: Vec<_> = v.dates.iter().map(|d| d.at.clone()).collect();
    assert_eq!(dates, [day(7), day(8)]);
    assert!(v.dates[0].label.contains("10:00〜11:30"));
    let c: Vec<_> = (v.candidates.iter())
        .map(|c| (c.id.as_str(), c.load, c.free.clone(), c.allowed))
        .collect();
    assert_eq!(
        c,
        [
            ("603", Some(2), vec![day(8)], false),
            ("501", Some(5), vec![day(7), day(8)], true),
        ]
    );
    // 読めなかった人は、空いているとは出さない
    assert_eq!(v.unread, ["架空 四郎: 読めない"]);

    // 選ぶと終わる。候補日を入れ直すと、また選べる
    let who = Who {
        email: BOSS.into(),
        account_id: "a".into(),
        session_id: "s".into(),
    };
    choose(&k.gate, DEAL, "501", &day(7), &who).await.unwrap();
    let v = see(&k, &l).await;
    assert_eq!(v.step, Step::Chosen);
    assert!(v.chosen.starts_with("架空 太郎 / ") && v.candidates.is_empty());
    save(&k.gate, DEAL, &[day(9)], BOSS).await.unwrap();
    assert_eq!(see(&k, &l).await.step, Step::Pick);

    // HubSpot には書かず、会議・予定・メールも出ない
    assert_eq!((k.did(), k.sent()), ((0, 0), (0, 0)));
}

#[tokio::test(flavor = "multi_thread")]
async fn 合うcsがいなければ_別の候補日を聞いてもらう() {
    let k = start(&[]).await;
    save(&k.gate, DEAL, &[day(7)], BOSS).await.unwrap();
    let full = || vec![busy(&day(7), Some(30))];
    let l = look(&[("501", full()), ("603", full()), ("604", full())]);
    let v = see(&k, &l).await;
    assert_eq!(v.step, Step::AskAgain);
    assert!(v.message.contains("別の候補日を聞いてください") && v.unread.is_empty());
    // 始まりと終わりがちょうど接する会議は、重ならない
    let l = look(&[(
        "501",
        vec![
            busy(&day(7).replace("10:00", "09:00"), Some(60)),
            busy(&day(7).replace("10:00", "11:30"), Some(60)),
        ],
    )]);
    assert_eq!(see(&k, &l).await.candidates.len(), 1);
    // 長さの分からない会議が前にある日・予定の見えない先の日は、確かめる人に回す
    let l = look(&[("501", vec![busy(&day(7).replace("10:00", "09:00"), None)])]);
    let v = see(&k, &l).await;
    assert!(v.step == Step::AskAgain && v.unread.len() == 3, "{v:?}");
    save(&k.gate, DEAL, &[day(90)], BOSS).await.unwrap();
    let v = see(&k, &look(&[("501", vec![])])).await;
    assert!(v.step == Step::AskAgain && v.unread.len() == 3, "{v:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn 使えない候補日と_出す時でない取引は断る() {
    let refused = |r: Result<(), Stopped>, word: &str| match r {
        Err(Stopped(m)) => assert!(m.contains(word), "{m}"),
        Ok(()) => panic!("{word} で断るはず"),
    };
    let k = start(&[("contract_start_date", "2099-01-10")]).await;
    let all = |d: &[&str]| d.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    for (dates, word) in [
        (all(&[]), "1〜10 個"),
        (all(&["あした"]), "読めません"),
        (all(&["2020-01-06T10:00"]), "過ぎています"),
        // 1 つでも使えなければ、全部保存しない
        (
            all(&["2099-01-20T10:00", "2099-01-09T10:00"]),
            "契約開始日より前",
        ),
    ] {
        refused(save(&k.gate, DEAL, &dates, BOSS).await, word);
    }
    let l = look(&[]);
    assert_eq!(see(&k, &l).await.step, Step::Ask);
    save(&k.gate, DEAL, &all(&["2099-01-10T10:00"]), BOSS)
        .await
        .unwrap();

    for (extra, word) in [
        (("dealstage", "1095387442"), "契約の手続きの間"),
        (("contract_type", "継続契約"), "定期 MTG だけ"),
        (("contract_type", "再契約"), "定期 MTG だけ"),
        (("contract_type", "FS - 再契約"), "定期 MTG だけ"),
        (("contract_type", "その他"), "「その他」が新しい契約か"),
    ] {
        let k = start(&[extra]).await;
        refused(save(&k.gate, DEAL, &[day(7)], BOSS).await, word);
        let v = see(&k, &l).await;
        assert!(v.step == Step::None && v.message.contains(word), "{v:?}");
    }
    // 空は新しい契約とみなし、そう出す
    for (kind, said) in [("", true), ("新規契約", false)] {
        let k = start(&[("contract_type", kind)]).await;
        assert_eq!(see(&k, &l).await.message.contains("空なので"), said);
        save(&k.gate, DEAL, &[day(7)], BOSS).await.unwrap();
        assert_eq!(see(&k, &l).await.message.contains("空なので"), said);
    }
}
