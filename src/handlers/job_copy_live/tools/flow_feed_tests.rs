//! 掲載中 0 件・7 日応募なしの決まりの試験。値はすべて架空。

use super::*;

fn day(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

const TODAY: &str = "2027-06-15";

fn listing(state: State) -> One {
    One {
        state,
        started: Some(day("2027-05-01")),
        ended: (state == State::Ended).then(|| day("2027-06-10")),
        seen: Some(day("2027-06-15")),
    }
}

/// 運用中の案件。応募の集計は `days` の応募だけ
fn work(id: &str, company: &str, listings: Vec<One>, days: &[&str]) -> Work {
    Work {
        deal: FeedDeal {
            id: id.into(),
            ..Default::default()
        },
        operating: true,
        company: Some(company.into()),
        apps: Some(Apps {
            live: listings.iter().filter(|l| l.state == State::Live).count(),
            listings: listings.len(),
            days: days.iter().map(|d| day(d)).collect(),
            undated: 0,
        }),
        listings,
    }
}

fn ids(f: &Found) -> (Vec<(&str, String)>, usize) {
    (
        (f.deals.iter())
            .map(|(d, on)| (d.id.as_str(), on.to_string()))
            .collect(),
        f.unknown,
    )
}

#[test]
fn 掲載中が0件になった案件だけを_最後に終わった日から出す() {
    use State::*;
    let ended = |d: &str| One {
        ended: Some(day(d)),
        ..listing(Ended)
    };
    let zero = |w: Vec<Work>| zero_live(&w, day(TODAY));
    let one = |l: Vec<One>| zero(vec![work("1", "a", l, &[])]);
    let hit = |d: &str| (vec![("1", d.to_string())], 0);

    let f = one(vec![
        ended("2027-06-01"),
        ended("2027-06-10"),
        listing(Before),
    ]);
    assert_eq!(ids(&f), hit("2027-06-10"));
    // 掲載中がある・一度も載せていない・終わって 2 日たっていない
    for l in [
        vec![ended("2027-06-10"), listing(Live)],
        vec![listing(Before)],
        vec![],
        vec![ended("2027-06-14")],
    ] {
        assert_eq!(ids(&one(l.clone())), (vec![], 0), "{l:?}");
    }
    assert_eq!(ids(&one(vec![ended("2027-06-13")])), hit("2027-06-13"));
    // 状態・終わった日が読めない求人があれば、0 件と言わずに数える
    let undated = One {
        ended: None,
        ..listing(Ended)
    };
    for l in [
        vec![ended("2027-06-10"), listing(Unknown)],
        vec![ended("2027-06-10"), undated],
    ] {
        assert_eq!(ids(&one(l.clone())), (vec![], 1), "{l:?}");
    }
    // 索引に無い求人が付いている・集計がまだ無い・会社が分からない
    let base = || work("1", "a", vec![ended("2027-06-10")], &[]);
    let mut hidden = base();
    hidden.apps.as_mut().unwrap().listings = 2;
    let mut unread = base();
    unread.apps = None;
    let mut nobody = base();
    nobody.company = None;
    for w in [hidden, unread, nobody] {
        assert_eq!(ids(&zero(vec![w])), (vec![], 1));
    }
    // 集計のほうが新しく、掲載中に戻っている
    let mut back = base();
    back.apps.as_mut().unwrap().live = 1;
    assert_eq!(ids(&zero(vec![back])), (vec![], 0));
    // 終わった契約は出さない
    let mut over = base();
    over.operating = false;
    assert_eq!(ids(&zero(vec![over])), (vec![], 0));
    // 同じ会社の前の契約に掲載中があれば出さない。別の会社なら関係ない
    let mut old = work("2", "a", vec![listing(Live)], &[]);
    old.operating = false;
    assert_eq!(ids(&zero(vec![base(), old.clone()])), (vec![], 0));
    old.company = Some("b".into());
    assert_eq!(ids(&zero(vec![base(), old])), hit("2027-06-10"));
}

#[test]
fn 掲載中なのに7日応募が無い案件だけを回の日から出す() {
    use State::*;
    // 6/11 は金曜。見るのは 6/5 から今日まで
    let quiet = |w: Vec<Work>| quiet_week(&w, day("2027-06-11"), day(TODAY));
    let live = || vec![listing(Live)];
    let hit = (vec![("1", "2027-06-11".to_string())], 0);
    assert_eq!(
        ids(&quiet(vec![work("1", "a", live(), &["2027-06-04"])])),
        hit
    );
    // 窓の最初の日・回の後の応募があれば出さない
    for d in ["2027-06-05", "2027-06-11", "2027-06-14"] {
        let f = quiet(vec![work("1", "a", live(), &[d])]);
        assert_eq!(ids(&f), (vec![], 0), "{d}");
    }
    // 掲載中が無い・載せて 7 日たっていない
    let young = One {
        started: Some(day("2027-06-06")),
        ..listing(Live)
    };
    for l in [vec![listing(Ended)], vec![young.clone()]] {
        assert_eq!(ids(&quiet(vec![work("1", "a", l, &[])])), (vec![], 0));
    }
    // 始めた日の分からない求人だけなら、件数に入れる。7 日たった求人がほかにあれば出す
    let no_start = One {
        started: None,
        ..listing(Live)
    };
    let one = |l: Vec<One>| {
        let f = quiet(vec![work("1", "a", l, &[])]);
        (f.deals.len(), f.unknown)
    };
    assert_eq!(one(vec![no_start.clone()]), (0, 1));
    assert_eq!(one(vec![no_start.clone(), young.clone()]), (0, 1));
    assert_eq!(one(vec![no_start, listing(Live)]), (1, 0));
    // 確かめられない: 応募日の無い応募・媒体の取り込みが止まっている・状態が読めない
    let mut undated = work("1", "a", live(), &[]);
    undated.apps.as_mut().unwrap().undated = 1;
    let stopped = One {
        seen: Some(day("2027-06-11")),
        ..listing(Live)
    };
    for w in [
        undated,
        work("1", "a", vec![stopped], &[]),
        work("1", "a", vec![listing(Live), listing(Unknown)], &[]),
    ] {
        assert_eq!(ids(&quiet(vec![w])), (vec![], 1));
    }
    // 同じ会社の別の契約に応募があれば出さない。集計の無い契約に掲載中があれば、確かめられない
    let mut old = work("2", "a", live(), &["2027-06-10"]);
    old.operating = false;
    let f = quiet(vec![work("1", "a", live(), &[]), old.clone()]);
    assert_eq!(ids(&f), (vec![], 0));
    old.apps = None;
    let f = quiet(vec![work("1", "a", live(), &[]), old]);
    assert_eq!(ids(&f), (vec![], 1));
}

#[test]
fn 会社の担当は1人に決まるときだけ() {
    let with = |id: &str, company: &str, who: &str| {
        let mut w = work(id, company, vec![], &[]);
        w.deal.consultant = who.into();
        w
    };
    let mut over = with("5", "a", "9");
    over.operating = false;
    let works = Works {
        list: vec![
            with("1", "a", "7"),
            with("2", "a", "7"),
            over,
            with("3", "b", "7"),
            with("4", "b", "8"),
            with("6", "c", ""),
        ],
        facts_at: Utc::now(),
        index_at: None,
    };
    let got = works.consultant_by_company();
    assert_eq!(got, [("a".to_string(), "7".to_string())].into());
}
