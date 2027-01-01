//! 掲載中 0 件・7 日応募なしの決まりの試験。値はすべて架空。

use super::*;

fn day(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

const TODAY: &str = "2027-06-15";

fn listing(state: State) -> One {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    One {
        // 呼ぶたびに別の求人
        id: N
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .to_string(),
        media: "airwork",
        state,
        started: Some(day("2027-05-01")),
        ended: (state == State::Ended).then(|| day("2027-06-10")),
        seen: Some(day("2027-06-15")),
        created: None,
        ended_since: None,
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
        ..Default::default()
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
fn 終わった日が空なら_状態が終了に変わった日で見る() {
    use State::*;
    let ended = |end: Option<&str>, created: Option<&str>, since: Option<&str>| One {
        ended: end.map(day),
        created: created.map(day),
        ended_since: since.map(day),
        ..listing(Ended)
    };
    let (old, june) = (Some("2026-07-10"), Some("2027-06-01"));
    for (l, want) in [
        // 変わった日を使う
        (
            vec![ended(None, old, Some("2027-06-08"))],
            Some("2027-06-08"),
        ),
        (
            vec![
                ended(june, None, None),
                ended(None, old, Some("2027-06-08")),
            ],
            Some("2027-06-08"),
        ),
        // 変わった日も無ければ、日時が残り始めた日までに終わっている。それより後に終わった求人があれば決まる
        (
            vec![ended(june, None, None), ended(None, old, None)],
            Some("2027-06-01"),
        ),
        (vec![ended(None, old, None)], None),
        (
            vec![
                ended(Some("2026-11-13"), None, None),
                ended(None, old, None),
            ],
            None,
        ),
        // 入ったときから終了だった求人は、入った日までに終わっている
        (vec![ended(None, june, june)], None),
        (
            vec![
                ended(Some("2027-06-02"), None, None),
                ended(None, june, june),
            ],
            Some("2027-06-02"),
        ),
        (
            vec![
                ended(Some("2027-05-30"), None, None),
                ended(None, june, june),
            ],
            None,
        ),
        // 代わりの日付の無い古い控え
        (vec![ended(june, None, None), ended(None, None, None)], None),
    ] {
        let f = zero_live(&[work("1", "a", l.clone(), &[])], day(TODAY));
        let want = match want {
            Some(d) => (vec![("1", d.to_string())], 0),
            None => (vec![], 1),
        };
        assert_eq!(ids(&f), want, "{l:?}");
    }
}

#[test]
fn 数え終えた求人と_始めた日が空の求人と_リクロジは確かめられる() {
    use State::*;
    let quiet = |w: Vec<Work>| {
        let f = quiet_week(&w, day("2027-06-11"), day(TODAY));
        (f.deals.len(), f.unknown)
    };
    let one = |l: One| quiet(vec![work("1", "a", vec![l], &[])]);
    // 始めた日が空なら、HubSpot に入った日で 7 日を数える
    let no_start = |d: &str| One {
        started: None,
        created: Some(day(d)),
        ..listing(Live)
    };
    assert_eq!(one(no_start("2027-06-05")), (1, 0));
    assert_eq!(one(no_start("2027-06-06")), (0, 0));
    // 取り込みが止まっていれば確かめられない。リクロジは一覧の取り込みが無いので、見た日では決めない
    // (HRハッカーは 7 日、ほかは 3 日を超えたら止まっているとみなす。今日は 6/15)
    for (media, seen, want) in [
        ("reclogi", None, (1, 0)),
        ("airwork", None, (0, 1)),
        ("airwork", Some("2027-06-12"), (1, 0)),
        ("airwork", Some("2027-06-11"), (0, 1)),
        ("hrh", None, (0, 1)),
        ("hrh", Some("2027-06-08"), (1, 0)),
        ("hrh", Some("2027-06-07"), (0, 1)),
    ] {
        let l = One {
            media,
            seen: seen.map(day),
            ..listing(Live)
        };
        assert_eq!(one(l), want, "{media} {seen:?}");
    }
    // 集計の無い契約の掲載中の求人が、全部この案件にも付いていれば、応募は見てある
    let (x, y) = (listing(Live), listing(Live));
    let over = |l: Vec<One>| {
        let mut w = work("2", "a", l, &[]);
        (w.operating, w.apps) = (false, None);
        w
    };
    let mine = || work("1", "a", vec![x.clone(), y.clone()], &[]);
    assert_eq!(quiet(vec![mine(), over(vec![x.clone()])]), (1, 0));
    assert_eq!(
        quiet(vec![mine(), over(vec![x.clone(), listing(Live)])]),
        (0, 1)
    );
    // この案件の集計が無ければ、付いていても見たことにならない
    let mut uncounted = mine();
    uncounted.apps = None;
    assert_eq!(quiet(vec![uncounted, over(vec![x.clone()])]), (0, 1));
    // 別の契約に集計があるのに応募日の無い応募があれば、確かめられない
    let mut half = work("2", "a", vec![x.clone()], &[]);
    half.operating = false;
    half.apps.as_mut().unwrap().undated = 1;
    assert_eq!(quiet(vec![mine(), half]), (0, 1));
}

#[test]
fn 応募があるかもしれない案件は外さずに添える() {
    let on = day("2027-06-11");
    let mut w = work("1", "a", vec![listing(State::Live)], &[]);
    assert!(quiet_week(&[w.clone()], on, day(TODAY)).hints.is_empty());
    // 見る 7 日 (6/5) より前のメールは手がかりにしない
    w.told = ["2027-06-04", "2027-06-08", "2027-06-10"].map(day).into();
    w.short = Some((7, 2));
    let hint = |w: &Work| {
        let f = quiet_week(std::slice::from_ref(w), on, day(TODAY));
        assert_eq!(f.deals.len(), 1);
        f.hints.get("1").cloned().unwrap_or_default()
    };
    // 項目の差は、見る 7 日の間に増えたときだけ題に出す
    assert!(hint(&w).ends_with("応募の知らせのメールが 06/08・06/10"));
    w.item_up = true;
    assert_eq!(
        hint(&w),
        "HubSpot に入っていない応募があるかもしれません: 応募の知らせのメールが 06/08・06/10、応募数の項目が 06/05 から増えて 7 件・HubSpot 2 件"
    );
    (w.told, w.item_up) = (BTreeSet::new(), false);
    assert_eq!(hint(&w), "");

    let from = Some(day("2027-04-01"));
    // 前の契約の応募は数えず、応募日の無い応募は数える
    let days = ["2027-03-31", "2027-04-01"].map(day);
    assert_eq!(short_of("3", from, &days, 1), Some((3, 2)));
    for item in ["2", "0", "", "3名"] {
        assert_eq!(short_of(item, from, &days, 1), None, "{item}");
    }
}

#[test]
fn 応募数の項目は見る7日の前の値より大きいときだけ増えたとみなす() {
    let h = |v: &[(&str, &str)]| {
        json!(v
            .iter()
            .map(|(t, n)| json!({"timestamp": t, "value": n}))
            .collect::<Vec<_>>())
    };
    // 6/5 の 0 時 (日本時間) は、6/4 の 15 時 (UTC)
    for (v, want) in [
        (
            &[("2027-06-08T01:00:00Z", "7"), ("2027-06-01T01:00:00Z", "3")][..],
            true,
        ),
        (
            &[("2027-06-04T15:00:00Z", "7"), ("2027-06-04T14:59:59Z", "3")],
            true,
        ),
        (
            &[("2027-06-04T14:59:59Z", "7"), ("2027-05-01T00:00:00Z", "3")],
            false,
        ),
        (
            &[("2027-06-08T01:00:00Z", "3"), ("2027-06-01T01:00:00Z", "3")],
            false,
        ),
        (&[("2027-06-08T01:00:00Z", "2")], true),
        (
            &[("2027-06-08T01:00:00Z", ""), ("2027-06-01T01:00:00Z", "3")],
            false,
        ),
        (&[], false),
    ] {
        assert_eq!(went_up(&h(v), day("2027-06-05")), want, "{v:?}");
    }
    assert!(!went_up(&Value::Null, day("2027-06-05")));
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
        clue_notes: Vec::new(),
    };
    let got = works.consultant_by_company();
    assert_eq!(got, [("a".to_string(), "7".to_string())].into());
}

/// D229: 契約の期間の中だけを見る
#[test]
fn 契約が始まる前と_見る7日が始まりにかかる案件は出さない() {
    let today = day(TODAY);
    let starts = |w: Work, d: &str| Work {
        starts: Some(day(d)),
        ..w
    };
    // 掲載中 0 件: 始まる前は出さない。始まりより前に終わった求人は、始まりの日から数える
    let zero = || work("1", "a", vec![listing(State::Ended)], &[]);
    let one = |d: &str| (vec![("1", d.to_string())], 0);
    for (start, want) in [
        ("2027-06-16", (vec![], 0)),
        ("2027-06-15", one("2027-06-15")),
        ("2027-06-01", one("2027-06-10")),
    ] {
        let f = zero_live(&[starts(zero(), start)], today);
        assert_eq!(ids(&f), want, "{start}");
    }
    // 7 日応募なし: 見る 7 日 (6/5〜6/11) が全部、契約の中にあるときだけ
    let quiet = || work("1", "a", vec![listing(State::Live)], &[]);
    let on = day("2027-06-11");
    for (start, want) in [
        ("2027-06-06", (vec![], 0)),
        ("2027-06-05", one("2027-06-11")),
    ] {
        let f = quiet_week(&[starts(quiet(), start)], on, today);
        assert_eq!(ids(&f), want, "{start}");
    }
}

#[test]
fn 求人は今の契約か_一番新しい運用中の案件から知らせる() {
    let operating: BTreeMap<String, FeedDeal> = ["9", "10"]
        .map(|id| (id.to_string(), FeedDeal::default()))
        .into();
    let ids = ["8", "9", "10"].map(String::from);
    assert_eq!(owner_deal(&ids, Some("9"), &operating), Some("9"));
    // 今の契約が終わっていれば、運用中で一番新しいもの
    assert_eq!(owner_deal(&ids, Some("8"), &operating), Some("10"));
    assert_eq!(owner_deal(&ids[..1], None, &operating), None);
}

/// 公開中になった日時と、終わった日を入れた求人
fn shown_job(id: &str, deal: &str, since: &str, ended: Option<&str>) -> listings::Listing {
    let mut l = super::super::tests::job(id, &[deal], "250000", 1, 0);
    l.account_id = Some("a".into());
    l.listing_ended_on = ended.map(String::from);
    l.publication_status = Some(
        if ended.is_some() {
            "掲載終了"
        } else {
            "掲載中"
        }
        .into(),
    );
    let mut spare = l.spare_dates.clone().unwrap_or_default();
    spare.live_since = ended.is_none().then(|| since.to_string());
    l.spare_dates = Some(spare);
    l
}

/// D253・D255: 番号だけが変わった載せ替えだけを外し、迷うときは初めての公開とする
#[test]
fn 載せ替えとみなすのは同じ案件か_終わってから7日以内だけ() {
    let new = shown_job("1000", "2", "2027-01-12T01:00:00Z", None);
    let moved = |old: &listings::Listing, new: &listings::Listing| {
        replaced(&[new.clone(), old.clone()]).contains("1000")
    };
    let ended = |deal: &str, day: &str| shown_job("900", deal, "", Some(day));
    // 終わってから 7 日以内
    assert!(moved(&ended("1", "2027-01-05"), &new));
    assert!(moved(&ended("1", "2027-01-12"), &new));
    assert!(!moved(&ended("1", "2027-01-04"), &new));
    // 別の案件で前の求人がまだ掲載中 (同じ市の別の拠点)
    let live = |deal: &str| shown_job("900", deal, "2026-12-01T01:00:00Z", None);
    assert!(!moved(&live("1"), &new));
    // 同じ案件なら、日数によらない
    assert!(moved(&live("2"), &new) && moved(&ended("2", "2026-06-01"), &new));
    // 場所・アカウントの分からない求人どうしは、同じ案件のときだけ
    for clear in [
        |l: &mut listings::Listing| l.prefecture = None,
        |l: &mut listings::Listing| l.account_id = None,
    ] {
        let (mut a, mut b, mut c) = (
            ended("1", "2027-01-11"),
            ended("2", "2027-01-11"),
            new.clone(),
        );
        (clear(&mut a), clear(&mut b), clear(&mut c));
        assert!(!moved(&a, &c) && moved(&b, &c));
    }
    // 場所・アカウントが違う、公開前のままの求人とは比べない
    let mut other = new.clone();
    other.prefecture = Some("大阪府".into());
    assert!(!moved(&ended("2", "2027-01-11"), &other));
    other = new.clone();
    other.account_id = Some("b".into());
    assert!(!moved(&ended("2", "2027-01-11"), &other));
    let mut draft = live("2");
    draft.publication_status = Some("公開前".into());
    assert!(!moved(&draft, &new));
}

/// D253: 掲載の知らせに渡す求人から、載せ替えと出し直しを外す
#[tokio::test]
async fn 掲載の知らせには初めて公開になった求人だけを渡す() {
    let router = Router::new().fallback(|body: axum::body::Bytes| async move {
        let body: Value = serde_json::from_slice(&body).unwrap();
        // 1002 だけ、止めた後の出し直し
        let rows: Vec<Value> = (body["inputs"].as_array().unwrap().iter())
            .map(|i| {
                let mut h = vec![json!({"timestamp": "2027-01-12T01:00:00Z", "value": "公開中"})];
                if i["id"] == "1002" {
                    h.push(json!({"timestamp": "2027-01-08T01:00:00Z", "value": "公開終了"}));
                    h.push(json!({"timestamp": "2026-12-01T01:00:00Z", "value": "公開中"}));
                }
                json!({"id": i["id"], "propertiesWithHistory": {"kyuujin_status": h}})
            })
            .collect();
        Json(json!({"results": rows}))
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = JobReadService::for_test(format!("http://{}", listener.local_addr().unwrap()));
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let live = |id: &str, deal: &str, title: &str| {
        let mut l = shown_job(id, deal, "2027-01-12T01:00:00Z", None);
        l.title = Some(title.into());
        l
    };
    let mut old = shown_job("900", "1", "", Some("2027-01-11"));
    old.title = Some("架空の載せ替え".into());
    let records = vec![
        live("1001", "1", "架空の載せ替え"),
        live("1002", "2", "架空の出し直し"),
        live("1003", "3", "架空の初めて"),
        old,
    ];
    service.listing_index.state.write().await.snapshot = Some(Arc::new(Index {
        records,
        titles: vec![],
        built_at: Utc::now().to_rfc3339(),
        deals: vec![],
    }));
    let operating = (["1", "2", "3"].into_iter())
        .map(|id| {
            (
                id.to_string(),
                FeedDeal {
                    id: id.into(),
                    ..Default::default()
                },
            )
        })
        .collect();
    let got = live_since(&service, &operating, day("2027-01-04"))
        .await
        .unwrap();
    assert_eq!(got.by_deal.keys().collect::<Vec<_>>(), ["3"]);
    assert!(got.notes.is_empty(), "{:?}", got.notes);
}

/// D253: 止めた求人を出し直したものは、初めての公開とみなさない
#[test]
fn 公開中になったのが2回目なら出し直し() {
    let again = |values: &[&str]| {
        // HubSpot は新しい順に返す
        let rows: Vec<Value> = (values.iter().enumerate().rev())
            .map(|(i, v)| json!({"timestamp": format!("2027-01-{:02}T01:00:00Z", i + 1), "value": v}))
            .collect();
        was_live_before(&json!(rows))
    };
    assert!(!again(&["公開中"]));
    assert!(!again(&["公開前", "公開中"]));
    assert!(!again(&["公開前", "公開中", "公開中"]), "同じ値の書き直し");
    assert!(again(&["公開中", "公開終了", "公開中"]));
    assert!(again(&["公開中", "公開前", "公開中"]));
    assert!(!was_live_before(&Value::Null));
}

/// D258: 「継続済」へ移した日を日本時間で読む。ほかのステージ・日時の無いものは空
#[test]
fn 継続済へ移した日を読む() {
    let moved = |stage: &str, at: Option<&str>| {
        let record = crate::handlers::job_copy_live::Record {
            id: "1".into(),
            properties: [
                ("dealstage".to_string(), Some(stage.to_string())),
                (owner_todo::STAGE_ENTERED.into(), at.map(Into::into)),
            ]
            .into(),
        };
        let assignment = owner_todo::Assignment::from_record(&record);
        feed_deal("1", &owner_todo::WorkDeal { record, assignment }).renewed_on
    };
    let at = Some("2027-01-07T15:30:00.000Z");
    assert_eq!(moved(RENEWED, at), Some(day("2027-01-08")));
    assert_eq!(moved("52016154", at), None);
    assert_eq!(moved(RENEWED, None), None);
}
