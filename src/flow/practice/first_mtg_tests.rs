//! 初回 MTG の後半の試験。道具は「アポの引き渡し」の試験と同じ (偽の HubSpot・偽の Zoom・SQLite)。値はすべて架空。

use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

use super::config::PracticeEnv;
use super::first_mtg::{advance, choose, resume_all, view};
use super::gate::{action_id, Act, Out, Stopped};
use super::handover::Plan;
use super::handover_tests::{env, kit, kit_with, Kit, BOSS, CUSTOMER, DEAL};
use super::store;
use crate::flow::actions::{self, FlowActionState as S};
use crate::flow::records::{self, Who, FIRST_MTG_AT, FIRST_MTG_DATE};
use crate::flow::zoom_meeting::MeetingError;

const AT: &str = "2099-01-06T14:00";
const LATER: &str = "2099-01-07T10:00";
const CS2: &str = "hanako@f-a-c.co.jp";

fn who() -> Who {
    Who {
        email: BOSS.into(),
        account_id: "a".into(),
        session_id: "s".into(),
    }
}

impl Kit {
    async fn pick(&self, cs: &str, at: &str) -> Result<Plan, Stopped> {
        choose(&self.gate, DEAL, cs, at, &who()).await?;
        advance(&self.gate, DEAL, BOSS).await?;
        view(&self.gate, DEAL).await
    }

    /// 人が「続きを動かす」を押し、見張り役の周回も 2 回来る
    async fn push(&self) -> Plan {
        self.wait();
        advance(&self.gate, DEAL, BOSS).await.unwrap();
        resume_all(&self.gate).await;
        resume_all(&self.gate).await;
        view(&self.gate, DEAL).await.unwrap()
    }

    async fn record(&self, kind: &str) -> String {
        let all = records::of_deal(&self.audit, DEAL).await.unwrap();
        (all.into_iter().find(|r| r.kind == kind)).map_or_else(String::new, |r| r.value)
    }

    async fn settle(&self, drafter: &str, done: bool) {
        let rows = store::log(&self.audit, chrono::Utc::now()).await.unwrap();
        let r = (rows.iter())
            .find(|r| r.can_settle && r.drafter == drafter)
            .unwrap();
        let id = action_id(DEAL, &r.drafter, &r.draft_id);
        let now = chrono::Utc::now();
        let r = actions::settle(&self.audit, &id, done, "見た", &who(), now).await;
        assert!(r.unwrap().is_some());
    }
}

fn states(p: &Plan) -> Vec<Option<S>> {
    p.steps.iter().map(|s| s.state).collect()
}

const ALL: [Option<S>; 4] = [Some(S::Done); 4];

#[tokio::test(flavor = "multi_thread")]
async fn 選ぶと_担当から案内まで1回ずつ動く() {
    let k = kit("602").await;
    // 選ばれるまでは何も読まず、動かない
    let p = k.push().await;
    assert!(p.needs_pick && p.steps.is_empty());
    assert_eq!(k.hs.lock().unwrap().reads, 0);

    let p = k.pick("501", AT).await.unwrap();
    assert_eq!(states(&p), ALL, "{p:?}");
    assert_eq!(
        (p.when.as_str(), p.fs.as_str(), p.message.as_str()),
        ("2099/01/06 14:00", "架空 太郎", "案内まで送りました")
    );
    assert!(p.notes[0].contains("契約種別が空なので"), "{p:?}");
    let asked = k.zoom.asked.lock().unwrap()[0].clone();
    assert_eq!((asked.host_email.as_str(), asked.minutes), (BOSS, 90));
    assert_eq!(asked.topic, "初回お打ち合わせ（架空運輸 様）");
    {
        let sent = k.sent.lock().unwrap();
        let [Act::Event {
            host,
            guests,
            minutes,
            ..
        }, Act::Mail { from, to, body, .. }] = &sent[..]
        else {
            panic!("{sent:?}")
        };
        assert!(host == BOSS && guests.is_empty() && *minutes == 90);
        assert!(from == BOSS && to == &[CUSTOMER.to_string()]);
        for w in ["架空 太郎", "14:00〜15:30", "URL：https://zoom.example/j/1"] {
            assert!(body.contains(w), "{w} が無い: {body}");
        }
    }
    assert_eq!(k.record(FIRST_MTG_AT).await, AT);
    assert_eq!(k.record(FIRST_MTG_DATE).await, "2099-01-06");
    // 担当は枠の中だけ。HubSpot には書かない
    let s = store::load(&k.audit).await.unwrap();
    assert_eq!(s.deals[0].values["consultant"].as_deref(), Some("501"));
    // もう一度選んでも、続きを押しても、増えない
    k.pick("501", AT).await.unwrap();
    k.push().await;
    assert_eq!((k.did(), k.sent()), ((0, 1), (1, 1)));
}

#[tokio::test(flavor = "multi_thread")]
async fn 送れたか分からないときは_どう押しても2通目を送らない() {
    let k = kit("602").await;
    k.hs.lock().unwrap().customer = "stranger@example.com";
    let p = k.pick("501", AT).await.unwrap();
    assert!(p.message.contains("1 人に決まらない"), "{p:?}");
    k.hs.lock().unwrap().customer = CUSTOMER;
    *k.answer.lock().unwrap() = Some(Out::Unknown("返事なし".into()));
    let p = k.push().await;
    assert_eq!(states(&p)[3], Some(S::Unknown));
    *k.answer.lock().unwrap() = None;

    // 続きを押す・周回・同じ組を選び直す・別の日時を選ぶ
    let p = k.push().await;
    assert!(!p.can_run() && p.message.contains("分からない"));
    for at in [AT, LATER] {
        let r = k.pick("501", at).await;
        assert!(matches!(r, Err(Stopped(m)) if m.contains("分からない")));
    }
    k.push().await;
    assert_eq!((k.did(), k.sent()), ((0, 1), (1, 1)));
    assert_eq!(k.record(FIRST_MTG_AT).await, AT, "日時も変わらない");

    // 送れていた、と入れれば、そのまま終わる
    k.settle("practice_mail", true).await;
    let p = k.push().await;
    assert_eq!(states(&p), ALL);
    assert_eq!(k.sent(), (1, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn 送れていないと確かめたときだけ_もう1通送る() {
    let k = kit("602").await;
    k.hs.lock().unwrap().customer = "stranger@example.com";
    k.pick("501", AT).await.unwrap();
    k.hs.lock().unwrap().customer = CUSTOMER;
    *k.answer.lock().unwrap() = Some(Out::Unknown("返事なし".into()));
    k.push().await;
    *k.answer.lock().unwrap() = None;
    k.settle("practice_mail", false).await;
    // 自動では送らず、人が押したときに 1 通だけ
    k.wait();
    resume_all(&k.gate).await;
    assert_eq!(k.sent(), (1, 1));
    let p = k.push().await;
    assert_eq!(states(&p), ALL);
    assert_eq!(k.sent(), (1, 2));
}

/// メールを送っている途中でアプリが落ちた。10 分たっても、自動でも人が押しても送り直さない
#[tokio::test(flavor = "multi_thread")]
async fn メールの途中で落ちても_2通目を送らない() {
    let k = kit("602").await;
    k.hang.store(true, SeqCst);
    let gate = k.gate.clone();
    choose(&gate, DEAL, "501", AT, &who()).await.unwrap();
    let run = tokio::spawn(async move { advance(&gate, DEAL, BOSS).await });
    for _ in 0..500 {
        if k.sent().1 == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    run.abort();
    k.hang.store(false, SeqCst);
    assert_eq!(k.sent(), (1, 1));

    let p = k.push().await;
    assert_eq!(states(&p)[3], Some(S::Reserved));
    assert!(!p.can_run() && p.message.contains("いま動いています"));
    let sql = "UPDATE flow_actions SET reserved_at = '2026-01-01T00:00:00Z', updated_at = '2026-01-01T00:00:00Z' WHERE state = 'reserved'";
    assert_eq!(k.conn.lock().unwrap().execute(sql, []).unwrap(), 1);
    let p = k.push().await;
    assert_eq!(states(&p)[3], Some(S::Unknown));
    assert!(k.pick("501", LATER).await.is_err());
    k.push().await;
    assert_eq!((k.did(), k.sent()), ((0, 1), (1, 1)));
}

#[tokio::test(flavor = "multi_thread")]
async fn 会議が分からないときは案内へ進まず_結果を入れると続く() {
    let k = kit("602").await;
    *k.zoom.answer.lock().unwrap() = Some(MeetingError::Unknown("時間切れ".into()));
    let p = k.pick("501", AT).await.unwrap();
    assert_eq!(states(&p), [Some(S::Done), Some(S::Unknown), None, None]);
    k.push().await;
    assert_eq!((k.did(), k.sent()), ((0, 1), (0, 0)));
    k.settle("practice_meeting", false).await;
    *k.zoom.answer.lock().unwrap() = None;
    let p = k.push().await;
    assert_eq!(states(&p), ALL);
    assert_eq!((k.did(), k.sent()), ((0, 2), (1, 1)));
}

#[tokio::test(flavor = "multi_thread")]
async fn 同時に選んでも1回ずつ() {
    let k = kit("602").await;
    let _ = tokio::join!(k.pick("501", AT), k.pick("501", AT), k.pick("501", AT));
    let p = k.push().await;
    assert_eq!(states(&p), ALL, "{p:?}");
    assert_eq!((k.did(), k.sent()), ((0, 1), (1, 1)));
}

#[tokio::test(flavor = "multi_thread")]
async fn 選び直すと新しい分を出し_前の会議は残して知らせる() {
    let two = PracticeEnv::from_values(
        Some("1"),
        Some(CUSTOMER),
        Some(&format!("{BOSS},{CS2}")),
        Some("501,601"),
        Some(BOSS),
    );
    let k = kit_with(two, "602").await;
    k.pick("501", AT).await.unwrap();
    // 日時が変わった: 会議・予定・案内が 1 つずつ増える
    let p = k.pick("501", LATER).await.unwrap();
    assert_eq!(states(&p), ALL);
    assert_eq!((k.did(), k.sent()), ((0, 2), (2, 2)));
    assert!(p.notes[0].contains("カレンダーの予定") && p.notes[0].contains("2099/01/06 14:00"));
    assert_eq!(k.record(FIRST_MTG_DATE).await, "2099-01-07");
    // 人だけが変わった: 新しい担当の会議で、案内をもう 1 通
    let p = k.pick("601", LATER).await.unwrap();
    assert_eq!((states(&p), p.fs.as_str()), (ALL.to_vec(), "架空 花子"));
    assert_eq!(k.zoom.asked.lock().unwrap()[2].host_email, CS2);
    assert_eq!((k.did(), k.sent()), ((0, 3), (3, 3)));
    // 元の組に戻した: 会議を作る所から通し直す (前の会議が消えていれば作り直される)。同じ組を選び直しても増えない
    for _ in 0..2 {
        let p = k.pick("501", AT).await.unwrap();
        assert_eq!(states(&p), ALL);
        assert_eq!(p.steps[1].url, "https://zoom.example/j/4");
        // 残っていると知らせるのは、ほかの組の会議だけ
        let old = p.notes.iter().filter(|n| n.contains("残っています"));
        assert_eq!(old.count(), 2, "{p:?}");
        k.push().await;
        assert_eq!((k.did(), k.sent()), ((0, 4), (4, 4)));
    }
    let sent = k.sent.lock().unwrap();
    let mails: Vec<_> = (sent.iter())
        .filter_map(|a| match a {
            Act::Mail { subject, body, .. } => Some((subject, body)),
            _ => None,
        })
        .collect();
    for ((subject, body), (title, url)) in mails.iter().zip([
        ("担当のご挨拶", "j/1"),
        ("日時変更", "j/2"),
        ("担当変更", "j/3"),
        ("担当変更", "j/4"),
    ]) {
        assert!(subject.contains(title) && body.contains(url), "{subject}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn 進めてはいけない組は_何も変えずに断る() {
    let k = kit("602").await;
    let cases = [
        ("601", AT, vec![], "選べない担当"),
        ("999", AT, vec![], "見つかりません"),
        ("501", "2026-01-06T14:00", vec![], "過ぎています"),
        ("501", "あした", vec![], "読めません"),
        (
            "501",
            AT,
            vec![("contract_start_date", "2099-01-07")],
            "契約開始日",
        ),
        (
            "501",
            AT,
            vec![("contract_type", "継続契約")],
            "「継続契約」",
        ),
        ("501", AT, vec![("contract_type", "再契約")], "「再契約」"),
        (
            "501",
            AT,
            vec![("contract_type", "FS - 再契約")],
            "定期 MTG だけ",
        ),
        ("501", AT, vec![("contract_type", "知らない")], "分からない"),
    ];
    // 練習の日付が、その日を過ぎている
    k.hs.lock().unwrap().extra = vec![];
    let day = chrono::NaiveDate::from_ymd_opt(2028, 1, 5);
    store::set_clock(&k.audit, day, BOSS).await.unwrap();
    let r = k.pick("501", "2028-01-04T14:00").await;
    assert!(
        matches!(&r, Err(Stopped(m)) if m.contains("過ぎています")),
        "{r:?}"
    );
    store::set_clock(&k.audit, None, BOSS).await.unwrap();
    for (cs, at, extra, why) in cases {
        k.hs.lock().unwrap().extra = extra;
        let r = k.pick(cs, at).await;
        assert!(matches!(&r, Err(Stopped(m)) if m.contains(why)), "{r:?}");
    }
    // 会議の持ち主に許していなければ、担当も決めない
    let no_host = PracticeEnv::from_values(
        Some("1"),
        Some(CUSTOMER),
        Some(CS2),
        Some("501"),
        Some(BOSS),
    );
    let other = kit_with(no_host, "602").await;
    for k in [&k, &other] {
        assert!(k.pick("501", AT).await.is_err());
        let s = store::load(&k.audit).await.unwrap();
        assert!(s.deals[0].values.is_empty());
        assert_eq!(k.record(FIRST_MTG_AT).await, "");
        assert_eq!((k.did(), k.sent()), ((0, 0), (0, 0)));
    }
    // 開始日の当日は進む。スイッチが切なら何も読まない
    k.hs.lock().unwrap().extra = vec![
        ("contract_start_date", "2099-01-06"),
        ("contract_type", "新規契約"),
    ];
    let p = k.pick("501", AT).await.unwrap();
    assert_eq!((states(&p), p.notes.len()), (ALL.to_vec(), 0));
    let off = kit_with(env("0"), "602").await;
    assert!(off.pick("501", AT).await.is_err());
    assert_eq!(off.hs.lock().unwrap().reads, 0);
}

/// 選んだ後に契約種別が入ったら、残りの段も止める
#[tokio::test(flavor = "multi_thread")]
async fn 途中で再契約と分かったら_案内を送らない() {
    let k = kit("602").await;
    k.hs.lock().unwrap().customer = "stranger@example.com";
    k.pick("501", AT).await.unwrap();
    k.hs.lock().unwrap().customer = CUSTOMER;
    k.hs.lock().unwrap().extra = vec![("contract_type", "再契約")];
    let p = k.push().await;
    assert!(!p.can_run() && p.message.contains("「再契約」"), "{p:?}");
    assert_eq!(k.sent(), (1, 0));
}

/// 選んだ後に、担当か日時だけが別の所で変わったら、食い違った組のまま案内を送らない
#[tokio::test(flavor = "multi_thread")]
async fn 担当か日時が別に変わったら_選び直してもらう() {
    for consultant in [true, false] {
        let k = kit("602").await;
        k.hs.lock().unwrap().customer = "stranger@example.com";
        k.pick("501", AT).await.unwrap();
        k.hs.lock().unwrap().customer = CUSTOMER;
        if consultant {
            k.frame("op-1", None, &[("consultant", "601")]).await;
        } else {
            let me = who();
            let save = records::save(&k.audit, DEAL, FIRST_MTG_AT, "", LATER, None, &me);
            save.await.unwrap();
        }
        let p = k.push().await;
        assert!(!p.can_run() && p.message.contains("選び直して"), "{p:?}");
        assert_eq!(k.sent(), (1, 0));
        // 選び直せば続く
        assert_eq!(states(&k.pick("501", AT).await.unwrap()), ALL);
        assert_eq!((k.did(), k.sent()), ((0, 1), (1, 1)));
    }
}
