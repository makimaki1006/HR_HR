//! 1 人がさばける量にする決まり (D245〜D249) の試験。値はすべて架空。

use super::super::rules::{people_of_role, RecordSource, FIRST_CONTACT};
use super::super::volume::{self, Assignments, Lists, Parts};
use super::*;
use std::collections::BTreeMap;

const NOW_DAY: &str = "2026-12-16";

fn d(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

fn first_contacts(names: &[&str]) -> BTreeMap<String, String> {
    (names.iter())
        .map(|n| {
            let e = format!("{n}@example.com");
            (super::super::rules::role_key(FIRST_CONTACT, &e), e)
        })
        .collect()
}

/// 一次対応がまだの応募 (月日は 2026 年 12 月)
fn applicant(id: usize, day: u32) -> FlowRecord {
    rec(
        &format!("{id:04}"),
        "t_3c8f8179ebedb62c890f1cf2c73ff9c8",
        "1343099551",
        &[
            ("ichijitaiounoumu", "必要"),
            ("hs_createdate", &format!("2026-12-{day:02}T03:00:00Z")),
        ],
    )
}

struct Spread {
    run: Run,
    people: Vec<String>,
    held: Assignments,
}

impl Spread {
    fn rows(&mut self, now: &str, records: &[FlowRecord]) -> (Vec<FlowTask>, Lists) {
        let mut tasks = self.run.at("J21", now, records).tasks;
        let mut lists = Lists::new();
        volume::spread(
            self.run.rule("J21"),
            &mut tasks,
            &self.people,
            "まだ選ばれていない",
            &mut self.held,
            &self.run.owners,
            at(now).date_naive(),
            &mut lists,
        );
        (tasks, lists)
    }
}

fn who(tasks: &[FlowTask]) -> BTreeMap<String, String> {
    (tasks.iter().filter(|t| t.count.is_none()))
        .map(|t| (t.object_id.clone(), t.assignee_email.clone().unwrap()))
        .collect()
}

fn per_person(tasks: &[FlowTask]) -> Vec<usize> {
    let mut n: BTreeMap<String, usize> = BTreeMap::new();
    for e in who(tasks).into_values() {
        *n.entry(e).or_default() += 1;
    }
    n.into_values().collect()
}

#[test]
fn 応募の一次対応は選んだ人に均等に分け_途中で人を変えない() {
    let mut run = Run::new();
    let old = OwnerInfo {
        email: "quit@example.com".into(),
        name: "退職".into(),
        teams: vec![],
        active: false,
    };
    run.owners.insert("999".into(), old);
    let roles = first_contacts(&["fs1", "fs2", "bpo1", "quit"]);
    assert_eq!(people_of_role(&roles, FIRST_CONTACT).len(), 4);
    // 退職した人には分けない
    let people = volume::people(run.rule("J21"), &roles, &run.owners);
    assert_eq!(
        people,
        ["bpo1@example.com", "fs1@example.com", "fs2@example.com"]
    );
    let mut s = Spread {
        run,
        people,
        held: Assignments::default(),
    };
    // 昨日 10 件・今日 5 件 (日ごとにそろえ、合わせても 5 件ずつ)
    let mut records: Vec<FlowRecord> = (0..10).map(|i| applicant(i, 15)).collect();
    records.extend((10..15).map(|i| applicant(i, 16)));
    let (tasks, lists) = s.rows(NOW, &records);
    assert_eq!(per_person(&tasks), [5, 5, 5]);
    // SV には残りの件数の 1 行だけ。「済み」も下書きも無く、開くと応募が並ぶ
    let sv: Vec<&FlowTask> = (tasks.iter())
        .filter(|t| t.assignee_email.as_deref() == Some("sv@example.com"))
        .collect();
    assert_eq!(sv.len(), 1);
    assert_eq!(
        (sv[0].key.as_str(), sv[0].count),
        ("J21:owner:all", Some(15))
    );
    assert!(!sv[0].can_mark_done && !sv[0].has_draft);
    let most = sv[0]
        .action
        .split_once("（一番多く残っている人: ")
        .unwrap()
        .1;
    assert!(most.ends_with(" 5 件）"), "{most}");
    assert_eq!(lists["J21:owner:all"].len(), 15);
    assert!(lists["J21:owner:all"][0].since >= lists["J21:owner:all"][14].since);
    // 分けた人の名前で出す
    assert!((tasks.iter()).any(|t| t.assignee_name.as_deref() == Some("担当fs1")));

    // 済んだ応募が消え、新しい応募が来ても、残りの応募の人は変わらない
    let before = who(&tasks);
    let mut next: Vec<FlowRecord> = records.iter().skip(4).cloned().collect();
    next.extend((15..21).map(|i| applicant(i, 17)));
    let (tasks, _) = s.rows("2026-12-17T10:00:00+09:00", &next);
    let after = who(&tasks);
    for r in &next[..11] {
        assert_eq!(before[&r.id], after[&r.id], "{}", r.id);
    }
    // その日の 6 件も 2 件ずつ
    let mut new: BTreeMap<&str, usize> = BTreeMap::new();
    for r in &next[11..] {
        *new.entry(after[&r.id].as_str()).or_default() += 1;
    }
    assert_eq!(new.into_values().collect::<Vec<_>>(), [2, 2, 2]);

    // 1 人が外れたら、その人の分だけを付け直す
    s.people.retain(|p| p != "fs1@example.com");
    let (tasks, _) = s.rows("2026-12-17T10:15:00+09:00", &next);
    for (id, email) in who(&tasks) {
        if after[&id] != "fs1@example.com" {
            assert_eq!(after[&id], email);
        } else {
            assert_ne!(email, "fs1@example.com");
        }
    }
}

#[test]
fn 一次対応の担当が決まるまではsvに1行だけ出す() {
    let mut s = Spread {
        run: Run::new(),
        people: vec![],
        held: Assignments::default(),
    };
    // 12/11 (金) の応募は期限 12/14 (月) を 2 営業日過ぎている (土日は数えない)
    let (tasks, _) = s.rows(NOW, &[applicant(1, 11), applicant(2, 16)]);
    assert_eq!(tasks.len(), 1, "{tasks:?}");
    let t = &tasks[0];
    assert_eq!(t.assignee_email.as_deref(), Some("sv@example.com"));
    assert_eq!((t.count, t.overdue_days), (Some(2), 2));
    assert!(t.action.contains("うち期限を過ぎた分 1 件"), "{}", t.action);
    assert!(t.action.contains("まだ選ばれていない"), "{}", t.action);
    assert_eq!(
        t.hubspot_url,
        "https://app.hubspot.com/contacts/1234/objects/0-421/views/all/list"
    );
    // 応募が無ければ、行も無い
    assert!(s.rows(NOW, &[]).0.is_empty());
}

/// `id` の決まりの行。`done` は (済みにした行の key, 済みにした日)。周回と同じく、済みの行は出し直しのほかは外す
fn rows_done(
    run: &Run,
    id: &str,
    day: &str,
    r: &FlowRecord,
    done: &[(&str, &str)],
) -> Vec<FlowTask> {
    let time = |d: &str| at(&format!("{d}T10:00:00+09:00"));
    let marked = (done.iter())
        .map(|(k, d)| (k.to_string(), time(d)))
        .collect();
    run.with_ctx(&format!("{day}T10:00:00+09:00"), |ctx| {
        let ctx = DetectCtx {
            marked: &marked,
            ..*ctx
        };
        let mut out = detect(run.rule(id), std::slice::from_ref(r), &ctx);
        let redo: Vec<String> = out.redo.iter().map(|(k, _)| k.clone()).collect();
        (out.tasks).retain(|t| !marked.contains_key(&t.key) || redo.contains(&t.key));
        out.tasks
    })
}

/// 続いている契約の取引。満了 2027-02-10 → 60 日前は 12/12 (土) なので期限は 12/11、J24 が出るのは 12/4。
/// J22 の元の始まりは、ステージに入った 11/02 の 31 日後の 12/03
fn running(run: &Run, id: &str, held: &str) -> FlowRecord {
    let mut r = staged(
        "70",
        NOU,
        "121846961",
        "2026-11-02T01:00:00Z",
        &[
            ("contract_start_date", "2026-06-01"),
            ("contract_expiration_date", "2027-02-10"),
            ("consultant", "201"),
        ],
    );
    let last = (held.parse().ok())
        .map(|d: NaiveDate| ("70".to_string(), d))
        .into_iter()
        .collect();
    super::super::detect::mark_mtg_held(
        run.rule(id),
        std::slice::from_mut(&mut r),
        &last,
        &run.cal,
    );
    r
}

/// D246・D256: 継続 MTG は、行が出た後の MTG で「結果を入れる」に変わる。済みにしてもヨミが前のままなら出し直す
#[test]
fn 継続mtgは行が出た後のmtgだけで結果を入れる行になり_済みの後も5営業日で出し直す() {
    let run = Run::new();
    // 行が出る前の MTG では変わらない
    let t = run.one("J24", &[running(&run, "J24", "2026-12-03")]);
    assert_eq!(t.junction_label, "満了 60 日前の継続 MTG");
    assert!(!t.can_mark_done);
    assert_eq!(t.ends_on.as_deref(), Some("2027-02-10"));
    // 出た日からの MTG で変わる (自動では消えない)
    let held = running(&run, "J24", "2026-12-14");
    let t = run.one("J24", &[held.clone()]);
    assert_eq!(t.junction_label, "満了 60 日前の継続 MTG（結果を入れる）");
    let say = "継続の話が済んでいればヨミを入れる。まだなら継続 MTG を行う";
    assert!(t.action.contains(say), "{}", t.action);
    assert!(t.action.contains("MTG の記録があります"), "{}", t.action);
    assert!(t.can_mark_done);
    assert!(t.key.ends_with(":held:2026-12-14"), "{}", t.key);
    // 済みにすると消え、5 営業日後 (12/16 → 12/23) に出し直す
    let done = [(t.key.as_str(), "2026-12-16")];
    assert!(rows_done(&run, "J24", "2026-12-22", &held, &done).is_empty());
    let again = rows_done(&run, "J24", "2026-12-23", &held, &done);
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].due_on, "2026-12-23");
    assert!(
        again[0].title.contains("まだ動いていない"),
        "{}",
        again[0].title
    );
}

/// D256: 同じ MTG をほかの決まりで済みにしても、継続 MTG・定期 MTG の次の仕事は消さない
#[test]
fn ほかの行でmtgを済みにしても継続mtgと次の定期mtgは消えない() {
    let run = Run::new();
    // 初回 MTG の結果を済みにした → 継続 MTG は、MTG の記録が無いときの形で残る
    let done = [("J19:70:0:held:2026-12-14", "2026-12-15")];
    let got = rows_done(
        &run,
        "J24",
        NOW_DAY,
        &running(&run, "J24", "2026-12-14"),
        &done,
    );
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].junction_label, "満了 60 日前の継続 MTG");
    assert!(!got[0].can_mark_done);
    // 継続 MTG の行で済みにした → 定期 MTG では同じ MTG を聞かず、その MTG の 31 日後 (1/14) に次を出す
    let done = [("J24:70:0:held:2026-12-14", "2026-12-15")];
    let r = running(&run, "J22", "2026-12-14");
    assert!(rows_done(&run, "J22", "2027-01-13", &r, &done).is_empty());
    let next = rows_done(&run, "J22", "2027-01-14", &r, &done);
    assert_eq!(next.len(), 1);
    assert!(!next[0].can_mark_done);
}

/// D256: 定期 MTG の結果を済みにし、ステージを動かさなくても、その MTG から 31 日で次を出す
#[test]
fn 定期mtgは済みにしてステージを動かさなくても次の31日で出る() {
    let run = Run::new();
    // 行が出る前の MTG は「結果を入れる」にせず、次の 31 日を待つ
    run.none("J22", &[running(&run, "J22", "2026-12-02")]);
    let r = running(&run, "J22", "2026-12-14");
    let t = run.one("J22", &[r.clone()]);
    assert!(t.junction_label.ends_with("（結果を入れる）"));
    assert!(t.can_mark_done);
    assert_eq!(
        (t.due_on.as_str(), t.overdue_days),
        ("2026-12-15", 1),
        "期限は MTG の翌営業日"
    );
    let done = [(t.key.as_str(), "2026-12-16")];
    assert!(rows_done(&run, "J22", "2027-01-13", &r, &done).is_empty());
    let next = rows_done(&run, "J22", "2027-01-14", &r, &done);
    assert_eq!(next.len(), 1);
    assert_eq!(&next[0].started_at[..10], "2027-01-14");
    assert!(!next[0].key.contains(":held:"));
    // 済みにしないまま次の 31 日が来たら、両方出す
    assert_eq!(rows_done(&run, "J22", "2027-01-14", &r, &[]).len(), 2);
    // 次の MTG を開いたら、その MTG で聞き直す
    let r = running(&run, "J22", "2027-01-15");
    let again = rows_done(&run, "J22", "2027-01-18", &r, &done);
    assert_eq!(again.len(), 1);
    assert!(again[0].key.ends_with(":held:2027-01-15"));
}

/// 動かし始めた後に開いた定期 MTG の結果は、ステージに入ったのが前でも「前から残っているもの」に畳まない
#[test]
fn 動かし始めた後の定期mtgの結果は畳まない() {
    let mut run = Run::new();
    run.go_live = Some(d("2027-01-04"));
    let row = |held: &str, day: &str| {
        let r = running(&run, "J22", held);
        let mut got = rows_done(&run, "J22", day, &r, &[]);
        got.retain(|t| t.key.contains(":held:"));
        assert_eq!(got.len(), 1, "{held}");
        got.remove(0)
    };
    // (MTG の日, 見る日, 期限, 過ぎた営業日, 畳むか)
    for (held, day, due, late, carried) in [
        ("2027-01-14", "2027-01-15", "2027-01-15", 0, false),
        // 金曜の MTG は月曜まで
        ("2027-01-15", "2027-01-19", "2027-01-18", 1, false),
        // 休みの前の日の MTG は、休み明け (動かし始める日) が期限
        ("2026-12-28", "2027-01-05", "2027-01-04", 1, false),
        // 期限が動かし始める日より前の分だけは畳む
        ("2026-12-24", "2027-01-05", "2026-12-25", 0, true),
    ] {
        let t = row(held, day);
        assert_eq!((t.due_on.as_str(), t.overdue_days), (due, late), "{held}");
        let folded = super::super::worker::is_carried(&t, run.go_live);
        assert_eq!(folded, carried, "{held}");
    }
}

/// D256: 初回 MTG の結果を済みにしても、ステージが前のままなら 5 営業日で出し直す
#[test]
fn 初回mtgは済みにしてもステージが前のままなら出し直す() {
    let run = Run::new();
    let mut r = first_mtg_deal("2026-12-11", "");
    let last = [(r.id.clone(), d("2026-12-15"))].into();
    super::super::detect::mark_mtg_held(
        run.rule("J19"),
        std::slice::from_mut(&mut r),
        &last,
        &run.cal,
    );
    let t = run.one("J19", &[r.clone()]);
    assert!(t.key.ends_with(":held:2026-12-15"), "{}", t.key);
    let done = [(t.key.as_str(), "2026-12-16")];
    assert!(rows_done(&run, "J19", "2026-12-22", &r, &done).is_empty());
    let again = rows_done(&run, "J19", "2026-12-23", &r, &done);
    assert_eq!(again.len(), 1);
    assert!(again[0].title.contains("まだ動いていない"));
}

/// D257: 担当が退職・空でも、商談の日がある行は件数にまとめず 1 件ずつ残す
#[test]
fn 商談の日がある行は担当の付け直しにまとめない() {
    let run = Run::new();
    let mut r = meeting("80", SHO, "52035886", "2026-12-17");
    r.props.remove("hubspot_owner_id");
    (r.props).insert(entered("52035886"), "2026-12-15T01:00:00Z".into());
    let mut tasks = run.at("J07", NOW, &[r]).tasks;
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].assignee_email.as_deref(), Some("head@example.com"));
    let before = tasks.clone();
    let (parts, _) = batch(&run, &mut tasks, NOW);
    assert_eq!(tasks, before);
    assert!(parts.is_empty());
}

/// D248: 半年を過ぎた失注の見直しは、月に 1 回だけ
#[test]
fn 半年を過ぎた失注は毎月8日からの最初の営業日に1行だけ出し_済みは月ごとに覚える() {
    let mut run = Run::new();
    run.go_live = Some(d("2026-12-01"));
    let mut lost = staged("80", "62583420", "155012224", "2026-01-10T01:00:00Z", &[]);
    lost = winback(lost, "show");
    let records = [lost];
    if run
        .at("J11b", "2026-12-08T10:00:00+09:00", &records)
        .tasks
        .is_empty()
    {
        // 見本のステージ・印の書き方は、ほかの J11b の試験と同じにする
        panic!("12/8 (火) に出ない");
    }
    // 12/7 までは出ない。8 日が土日・休みなら次の営業日 (2027-05-08 は土曜)
    for day in ["2026-12-07", "2027-05-08", "2027-05-09"] {
        let now = format!("{day}T10:00:00+09:00");
        assert!(run.at("J11b", &now, &records).tasks.is_empty(), "{day}");
    }
    let t = &run.at("J11b", "2027-05-10T10:00:00+09:00", &records).tasks[0];
    assert_eq!(t.key, "J11b:owner:all:month:2027-05");
    assert_eq!((t.due_on.as_str(), t.overdue_days), ("2027-05-31", 0));
    assert!(t.can_mark_done && !super::super::worker::is_carried(t, run.go_live));
    assert_eq!(
        super::super::members::parse_key(&t.key),
        Some(("J11b", "all", false))
    );
    // 済みにしても、次の月にはまた出る
    run.done.insert(t.key.clone());
    let june = run.at("J11b", "2027-06-08T10:00:00+09:00", &records).tasks;
    assert_eq!(june[0].key, "J11b:owner:all:month:2027-06");
}

fn batch(run: &Run, tasks: &mut Vec<FlowTask>, now: &str) -> (Parts, Lists) {
    let (mut parts, mut lists) = (Parts::new(), Lists::new());
    volume::batch(
        &run.rules,
        tasks,
        run.go_live,
        &run.cal,
        at(now).date_naive(),
        &mut parts,
        &mut lists,
    );
    (parts, lists)
}

/// D265: 失注の後に電話した取引の件数は、同じ担当の「次にかける日を入れる」の行に足し、開くと分かれて並ぶ
#[test]
fn 失注の後に電話した取引は次にかける日を入れるの行に足す() {
    let mut run = Run::new();
    run.go_live = Some(d("2027-01-04"));
    let now = "2027-01-12T10:00:00+09:00";
    let empty = |owner: &str, entered: &str, n: u32| {
        let owner = [("hubspot_owner_id", owner)];
        let mut r = staged(
            &format!("9{n}"),
            "default",
            "qualifiedtobuy",
            entered,
            &owner,
        );
        r.weight = Some(n);
        r
    };
    let called = |id: &str, owner: &str, day: &str| {
        let props = [("hubspot_owner_id", owner), ("risuto_kadennbi", day)];
        let r = staged(id, "62583420", "155012224", "2026-09-10T01:00:00Z", &props);
        winback(r, "show")
    };
    let mut tasks = run
        .at(
            "J04e",
            now,
            &[
                empty("101", "2027-01-08T01:00:00Z", 20),
                empty("101", "2026-12-07T01:00:00Z", 300),
                empty("102", "2026-12-07T01:00:00Z", 7),
            ],
        )
        .tasks;
    tasks.extend(
        run.at(
            "J04k",
            now,
            &[
                called("11", "101", "2027-01-07"),
                // かける前に確かめることのある取引 (D272)
                {
                    let mut r = called("12", "101", "2027-01-08");
                    let why = "架空の理由".to_string();
                    r.props
                        .insert(super::super::detect::WINBACK_NOTES.into(), why);
                    r
                },
                called("13", "101", "2026-12-14"),
                called("14", "102", "2027-01-08"),
            ],
        )
        .tasks,
    );
    let mut parts = Parts::new();
    volume::add_counts(&run.rules, &mut tasks, run.go_live, &mut parts);
    let mut rows: Vec<(&str, u32, &str)> = (tasks.iter())
        .map(|t| (t.key.as_str(), t.count.unwrap(), t.due_on.as_str()))
        .collect();
    rows.sort();
    // 1/11 は祝日。足した行の期限は早い方 (1/7 に電話した分の 1/8)。前からの分は前からの分にだけ足す
    assert_eq!(
        rows,
        [
            ("J04e:owner:101:before:joined", 301, "2026-12-08"),
            ("J04e:owner:101:joined", 22, "2027-01-08"),
            ("J04e:owner:102:before", 7, "2026-12-08"),
            ("J04k:owner:102", 1, "2027-01-12"),
        ]
    );
    let t = (tasks.iter())
        .find(|t| t.key.ends_with("101:joined"))
        .unwrap();
    assert_eq!(t.junction, "J04e");
    assert_eq!(t.carried_count, Some(301));
    let want = "（うち 2 件は、失注の後に電話した取引。「取引を並べる」から開く。その中の 1 件は、かける前に確かめる";
    assert!(t.action.contains(want), "{}", t.action);
    let marks = |c: char| t.action.matches(c).count();
    assert_eq!(marks('（'), marks('）'), "{}", t.action);
    let before = tasks.iter().find(|t| t.key.contains(":before:")).unwrap();
    assert!(before.action.ends_with("から開く）"), "{}", before.action);
    let inside: Vec<(&str, u32)> = (parts[&t.key].iter())
        .map(|p| (p.key.as_str(), p.count))
        .collect();
    assert_eq!(inside, [("J04e:owner:101", 20), ("J04k:owner:101", 2)]);
    assert!(parts[&t.key][1].title.contains("失注の後"));

    // 相手は担当ごとの件数の決まりだけ
    for to in ["J07", "J04k", "J99"] {
        let mut c = FlowConfig::default_rules();
        let r = c.rules.iter_mut().find(|r| r.id == "J04k").unwrap();
        r.add_count_to.as_mut().unwrap().rule = to.into();
        assert!(c.validate().is_err(), "{to}");
    }
}

/// 退職した人の行は、別々の人の分でも事業部長に出る。件数は同じ人の行にだけ足す (D271)
#[test]
fn 退職した別々の人の件数は1行に混ぜない() {
    let mut run = Run::new();
    for id in ["901", "902"] {
        let gone = OwnerInfo {
            email: format!("gone{id}@example.com"),
            name: format!("退職{id}"),
            active: false,
            teams: vec![],
        };
        run.owners.insert(id.into(), gone);
    }
    let lost = |id: &str, owner: &str, props: &[(&str, &str)]| {
        let mut all = vec![("hubspot_owner_id", owner)];
        all.extend(props);
        let r = staged(id, "62583420", "155012224", "2026-01-10T01:00:00Z", &all);
        winback(r, "show")
    };
    let called = [
        ("risuto_kadennbi", "2026-09-10"),
        ("risuto_saikadennbi", "2026-10-01"),
    ];
    // 足す先は後の人の行だけにある
    let mut recent = lost("1", "902", &[]);
    (recent.props).insert(
        super::super::rules::CURRENT_STAGE_ENTERED.into(),
        "2026-09-10T01:00:00Z".into(),
    );
    let mut tasks = run.run("J11", &[recent]).tasks;
    let back = [lost("2", "902", &called), lost("3", "901", &called)];
    tasks.extend(run.run("J11c", &back).tasks);
    let to: Vec<_> = tasks.iter().map(|t| t.assignee_email.as_deref()).collect();
    assert_eq!(to, [Some("head@example.com"); 3]);
    let mut parts = Parts::new();
    volume::add_counts(&run.rules, &mut tasks, run.go_live, &mut parts);
    let mut rows: Vec<(&str, u32)> = (tasks.iter())
        .map(|t| (t.key.as_str(), t.count.unwrap()))
        .collect();
    rows.sort();
    assert_eq!(rows, [("J11:owner:902:joined", 2), ("J11c:owner:901", 1)]);
    let t = tasks.iter().find(|t| t.key.ends_with(":joined")).unwrap();
    assert!(t.action.contains("件数に出るのは次の朝"), "{}", t.action);
    assert!(t.title.contains("退職902"), "{}", t.title);
}

/// D248: 配り直しと担当の付け直しは、それぞれ 1 回の作業として 1 行
#[test]
fn リストの配り直しと担当の付け直しは1行ずつにまとめ_中は開いて見る() {
    let mut run = Run::new();
    run.go_live = Some(d("2027-01-04"));
    let now = "2027-01-06T10:00:00+09:00";
    let weighted = |id: &str, owner: &str, n: u32, kind: &str| {
        let mut r = unworked(id, owner, "2026-12-07T01:00:00Z", "");
        r.weight = Some(n);
        if !kind.is_empty() {
            r.props.remove("hubspot_owner_id");
            r.props
                .insert(super::super::read::ORPHAN_KIND.into(), kind.into());
        }
        r
    };
    let mut tasks = run
        .at(
            "J04",
            now,
            &[
                weighted("1", "301", 1200, ""),
                weighted("2", "102", 3000, ""),
                weighted("3", "101", 10, ""),
                weighted("4", "", 70, "retired"),
            ],
        )
        .tasks;
    run.holding(now, &mut tasks);
    let (parts, _) = batch(&run, &mut tasks, now);
    let keys: Vec<&str> = tasks.iter().map(|t| t.key.as_str()).collect();
    assert_eq!(keys, ["J04:owner:101:before", "J03:batch", "J04:batch"]);
    let j03 = &tasks[1];
    assert_eq!(j03.count, None);
    assert_eq!(j03.title, "配る前のリスト（2 人分）");
    assert!(j03.action.contains("4200 件"), "{}", j03.action);
    // 前からの分でも「前から残っているもの」に畳まず、動かし始める日から数える
    assert!(!super::super::worker::is_carried(j03, run.go_live));
    assert_eq!((j03.due_on.as_str(), j03.overdue_days), ("2027-01-04", 2));
    let inside: Vec<(&str, u32)> = (parts["J03:batch"].iter())
        .map(|p| (p.key.as_str(), p.count))
        .collect();
    assert_eq!(
        inside,
        [
            ("J03:holding:102:before", 3000),
            ("J03:holding:301:before", 1200)
        ]
    );
    let again = &tasks[2];
    assert_eq!(again.junction_label, "担当の付け直し");
    assert_eq!(again.assignee_email.as_deref(), Some("head@example.com"));
    assert!(!again.can_mark_done && !again.has_draft);
    assert_eq!(parts["J04:batch"][0].key, "J04:owner:none");
    assert_eq!(parts["J04:batch"][0].title, "配ったリストに架電する");
}

/// D249: 前から残っている満了の材料集めは、次の定期 MTG の準備にまとめる
#[test]
fn 前から残っている満了の材料集めは次のmtgの準備にまとめる() {
    let mut run = Run::new();
    run.go_live = Some(d("2026-12-14"));
    let deal = |id: &str, end: &str| {
        staged(
            id,
            NOU,
            "121846961",
            "2026-12-01T01:00:00Z",
            &[
                ("contract_start_date", "2026-06-01"),
                ("contract_expiration_date", end),
                ("consultant", "201"),
            ],
        )
    };
    // 1〜4 は満了 90 日前が動かし始める日より前、5 は後
    let old = "2027-02-20";
    let records = [
        deal("1", old),
        deal("2", old),
        deal("3", old),
        deal("4", old),
        deal("5", "2027-03-15"),
    ];
    let mut tasks = run.at("J23", NOW, &records).tasks;
    assert_eq!(tasks.len(), 5);
    let mut ready = tasks[0].clone();
    ready.key = "J22d:1:0".into();
    ready.junction = "J22d".into();
    tasks.push(ready);
    let all = tasks.clone();
    let (waiting, done) = (
        ["1".to_string(), "2".into()].into(),
        ["3".to_string()].into(),
    );
    let mut folded = std::collections::HashMap::new();
    let hidden = volume::fold_carried(
        run.rule("J23"),
        &mut tasks,
        run.go_live,
        &waiting,
        &done,
        &mut folded,
    );
    // 準備の行を開くと、継続の提案の下書きも並ぶ
    assert_eq!(folded.len(), 1);
    assert_eq!(folded["J22d:1:0"][0].rule, "J23");
    // 継続 MTG・続け方を決める行が同じ人に出ていれば、提案はそちらだけに出す
    for (junction, want) in [("J24", 0), ("J24b", 0), ("J20", 1)] {
        let mut tasks = all.clone();
        let mut other = tasks[0].clone();
        other.key = format!("{junction}:1:0");
        other.junction = junction.into();
        tasks.push(other);
        let mut folded = std::collections::HashMap::new();
        volume::fold_carried(
            run.rule("J23"),
            &mut tasks,
            run.go_live,
            &waiting,
            &done,
            &mut folded,
        );
        assert_eq!(folded.len(), want, "{junction}");
        assert!(tasks.iter().all(|t| !t.key.starts_with("J23:1:")));
    }
    assert_eq!(hidden, 1, "準備の行が出るまで待つ分は、件数を知らせる");
    let mut left: Vec<(&str, bool)> = (tasks.iter())
        .map(|t| (t.key.as_str(), t.title.contains("継続の情報を聞く")))
        .map(|(k, n)| (k.rsplit_once(':').map_or(k, |(h, _)| h), n))
        .collect();
    left.sort();
    // 1 は準備の行に添える、2 は準備の行が出るまで待つ、3 は準備を済みにした、4 は MTG の予定が無いので残す、5 は新しい分
    assert_eq!(left, [("J22d:1", true), ("J23:4", false), ("J23:5", false)]);
}

/// D247: 再架電日が来た取引の行は、毎日その日の分として出す
#[test]
fn 再架電の3つの行は今日の分として出し_前から残っているものに畳まない() {
    let mut run = Run::new();
    run.go_live = Some(d("2027-01-04"));
    let now = "2027-01-06T10:00:00+09:00";
    let deal = |id: &str, owner: &str, on: &str| {
        rec(
            id,
            "default",
            "presentationscheduled",
            &[("risuto_saikadennbi", on), ("hubspot_owner_id", owner)],
        )
    };
    let records = [
        deal("1", "101", "2026-12-20"),
        deal("2", "101", "2027-01-05"),
        deal("3", "102", "2026-12-28"),
    ];
    for (id, url, due) in [
        ("J04c", "/app/crm?list=recall&owner=101", "2027-01-06"),
        // 5 営業日後 (1/11 は成人の日)
        (
            "J04f",
            "/app/crm?list=recall&part=called&owner=101",
            "2027-01-14",
        ),
    ] {
        let got = run.at(id, now, &records).tasks;
        assert_eq!(got.len(), 2, "{id}");
        let t = &got[0];
        assert_eq!(t.key, format!("{id}:owner:101"));
        assert_eq!((t.count, t.overdue_days), (Some(2), 0));
        assert_eq!(t.due_on, due, "{id}");
        assert_eq!(t.app_url.as_deref(), Some(url));
        assert!(!super::super::worker::is_carried(t, run.go_live));
    }
    let all = run.at("J04g", now, &records).tasks;
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].count, Some(3));
    assert_eq!(all[0].assignee_email.as_deref(), Some("head@example.com"));
    assert_eq!(
        all[0].app_url.as_deref(),
        Some("/app/crm?list=recall&owner=all&old=1")
    );
}

#[test]
fn 量の決まりの形を検査し_古い表には知らせる() {
    let cfg = FlowConfig::default_rules();
    assert!(cfg.rules_without_volume().is_empty());
    let change = |id: &str, f: &dyn Fn(&mut super::super::rules::Rule)| {
        let mut c = cfg.clone();
        f(c.rules.iter_mut().find(|r| r.id == id).unwrap());
        c
    };
    let bad: [(&str, &dyn Fn(&mut super::super::rules::Rule)); 7] = [
        ("J24", &|r| {
            r.mtg_held.as_mut().unwrap().redo_business_days = Some(0)
        }),
        ("J04c", &|r| r.daily_limit = None),
        ("J04c", &|r| r.daily_limit = Some(500)),
        ("J11b", &|r| r.month_from_day = Some(31)),
        ("J21", &|r| r.spread.as_mut().unwrap().role = "SV".into()),
        ("J23", &|r| {
            r.fold_carried_into.as_mut().unwrap().rules = vec!["J99".into()]
        }),
        // 分ける元が無い
        ("J04c", &|r| {
            r.source = Some(RecordSource::RecallCalled);
            r.daily_limit = None;
        }),
    ];
    for (id, f) in bad {
        assert!(change(id, f).validate().is_err(), "{id}");
    }
    let old = change("J21", &|r| r.spread = None);
    assert!(old.validate().is_ok());
    assert_eq!(old.rules_without_volume(), ["応募の一次対応"]);
}

/// D245: 分けた相手は監査 DB に残し、再起動しても変わらない。変わらない周回では書かない
#[tokio::test]
async fn 応募を分けた相手は再起動しても変わらず_新しい分だけを書く() {
    let (audit, _conn, queries) = crate::audit::fake_turso::start_sqlite_audit_with_queries().await;
    let writes = || {
        (queries.lock().unwrap().iter())
            .filter(|q| q.contains("INSERT INTO flow_applicant_assignees"))
            .count()
    };
    let today = d("2026-12-16");
    let fresh = |people: &[&str]| Spread {
        run: Run::new(),
        people: people.iter().map(|p| format!("{p}@example.com")).collect(),
        held: Assignments::default(),
    };
    let records: Vec<FlowRecord> = (0..7).map(|i| applicant(i, 16)).collect();
    let mut first = fresh(&["fs1", "fs2"]);
    assert!(first.held.load(Some(&audit), today).await);
    let before = who(&first.rows(NOW, &records).0);
    first.held.save(Some(&audit)).await;
    assert_eq!(writes(), 1);
    // 新しい応募が無ければ書かない
    first.rows(NOW, &records);
    first.held.save(Some(&audit)).await;
    assert_eq!(writes(), 1);
    // 再起動して、人が 1 人増えた。前に分けた分は動かさない
    let mut again = fresh(&["bpo1", "fs1", "fs2"]);
    assert!(again.held.load(Some(&audit), today).await);
    assert_eq!(who(&again.rows(NOW, &records).0), before);
    again.held.save(Some(&audit)).await;
    assert_eq!(writes(), 1);
}
