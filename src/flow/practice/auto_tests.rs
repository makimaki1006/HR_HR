//! 自動で送る文と、送る時の試験。値はすべて架空。

use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::Request;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, TimeZone};
use serde_json::json;

use super::auto::{resend, tick, Applicant, Facts};
use super::config::PracticeEnv;
use super::gate::{Act, Gate, Out, Pass};
use super::letters::{self, Customer, Me, Slot, Us};
use super::mail::Errand;
use super::store::{self, LogRow};
use crate::audit::fake_turso::start_sqlite_audit;
use crate::flow::actions::FlowActionState::{self, Done, Failed, Unknown};
use crate::flow::detect::jst;
use crate::flow::drafts::cs_assigned::calendar;
use crate::hubspot::{ClientOptions, HubSpotClient};

fn us() -> Us {
    Us {
        company: "架空株式会社".into(),
        division: "架空事業部".into(),
    }
}
fn me(name: &str, email: &str) -> Me {
    Me {
        name: name.into(),
        email: email.into(),
    }
}
fn customer() -> Customer {
    Customer {
        company: "株式会社みほん食品".into(),
        person: "見本 花子".into(),
        email: "boss+kokyaku@example.com".into(),
    }
}
fn t(m: u32, d: u32, h: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2027, m, d)
        .unwrap()
        .and_hms_opt(h, 0, 0)
        .unwrap()
}
fn now(m: u32, d: u32, h: u32) -> DateTime<FixedOffset> {
    jst().from_local_datetime(&t(m, d, h)).unwrap()
}
fn slot(at: NaiveDateTime) -> Slot {
    Slot {
        at,
        minutes: 60,
        url: "https://example.com/zoom/1".into(),
    }
}
fn row(
    kind: &str,
    name: String,
    summary: &str,
    made: &str,
    at: DateTime<FixedOffset>,
    state: FlowActionState,
) -> LogRow {
    LogRow {
        deal_id: "7001".into(),
        drafter: kind.into(),
        draft_id: name,
        to: String::new(),
        summary: summary.into(),
        by: String::new(),
        started_at: at.to_utc().to_rfc3339(),
        made: made.into(),
        state,
        result: String::new(),
        can_settle: false,
    }
}
fn names(f: &Facts, now: DateTime<FixedOffset>) -> Vec<String> {
    let due = f.due(&us(), &calendar(&[]), now);
    due.iter().map(|(e, _)| e.name()).collect()
}

#[test]
fn 五本の文() {
    let (u, fs, c) = (us(), me("見本 太郎", "boss@example.com"), customer());
    let s = slot(t(1, 13, 14));
    let l = letters::invite(
        &u,
        &fs,
        &c,
        &s,
        true,
        false,
        Some("https://example.com/form"),
    );
    assert_eq!(l.subject, "【お打ち合わせのご案内】架空株式会社 見本 太郎");
    assert_eq!(
        l.body,
        "株式会社みほん食品\n見本 花子様\n\nお世話になっております。\n架空株式会社,架空事業部の見本 太郎と申します。\n\n\
         本日はお電話でのご対応ありがとうございました。\n本件につきましては、私見本 太郎が担当させていただくこととなりましたので、ご報告申し上げます。\n\n\
         改めまして、下記にzoomURLを記載致しますので、お時間になりましたらご入室をお願い致します。\n\n\
         【お打ち合わせに関しまして】\n日時：2027年1月13日（水） 14:00〜15:00\n\nURL：https://example.com/zoom/1\n\n\
         見本 花子様の貴重なお時間を頂戴するにあたり、貴社のご状況に即したご提案ができるよう、事前に準備を進めさせていただきたく存じます。\n\n\
         ご多忙の折、誠に恐縮ではございますが、下記の簡単なご質問にご回答いただけますと幸いです。\n\n\
         以下のフォームよりご回答をお願いいたします（所要時間：2〜3分程度）。\n\nhttps://example.com/form\n\n\
         ご不明点やご相談等ございましたら、どうぞお気軽にご連絡くださいませ。\nオンラインでの実施とはなりますが、見本 花子様とお話しできますことを心より楽しみにしております。\n何卒よろしくお願い申し上げます。"
    );
    let nameless = Customer {
        person: String::new(),
        ..c.clone()
    };
    let l = letters::invite(&u, &fs, &nameless, &s, false, true, None);
    assert!(l
        .body
        .starts_with("株式会社みほん食品\nご担当者様\n\nお世話に"));
    assert!(l.body.contains("先日はお電話") && l.body.contains("ご都合が合わなくなった場合"));
    assert!(!l.body.contains("フォーム"));
    let l = letters::day_before(&u, &fs, &c, &s);
    assert!(l
        .body
        .contains("このメールへのご返信でご希望の日時をお知らせください"));
    let l = letters::assigned(&u, &fs, &c, NaiveDate::from_ymd_opt(2027, 2, 1));
    assert!(l
        .body
        .contains("契約開始日は2027年2月1日（月）でございます。"));
    assert!(l.body.contains("日時は、あらためてご案内いたします"));
    let l = letters::first_mtg(&u, &fs, &c, &s);
    assert!(l.body.contains("・職場の写真（あれば）"));
    let l = letters::applied(
        &u,
        &fs,
        "練習 一郎",
        "boss+oubo@example.com",
        "株式会社みほん食品",
        "架空の求人",
    );
    assert!(l
        .body
        .contains("担当者からあらためてお電話またはメールでご連絡いたします。"));
    assert!(!l.body.contains("面接") && !l.body.contains("日程"));
}

/// 1/18 (月) 14 時の商談。案内は 1/13 に送ってある
fn invited(sent: DateTime<FixedOffset>, state: FlowActionState) -> Facts {
    let at = t(1, 18, 14);
    let fs = me("見本 太郎", "boss@example.com");
    let l = letters::invite(&us(), &fs, &customer(), &slot(at), true, false, None);
    Facts {
        customer: Some(customer()),
        sales: Some(fs),
        meeting_at: Some(at),
        log: vec![row(
            "practice_mail",
            Errand::Invite(at).name(),
            &format!("{}\n{}", l.subject, l.body),
            "g",
            sent,
            state,
        )],
        ..Default::default()
    }
}

#[test]
fn 前日の知らせは_前の営業日の9時から() {
    let want = vec!["前日の知らせ@2027-01-18T14:00".to_string()];
    let f = invited(now(1, 13, 10), Done);
    // 月曜の商談なので金曜の 9 時
    for (when, yes) in [
        (now(1, 14, 12), false),
        (now(1, 15, 8), false),
        (now(1, 15, 9), true),
        (now(1, 15, 18), true),
        (now(1, 15, 19), false),
        (now(1, 18, 9), true),
        (now(1, 18, 14), false),
    ] {
        assert_eq!(
            names(&f, when),
            if yes { want.clone() } else { vec![] },
            "{when}"
        );
    }
    let due = f.due(&us(), &calendar(&[]), now(1, 15, 9));
    assert!(due[0].1.body.contains("URL：https://example.com/zoom/1"));
    // 案内を当日・前の営業日に送っていれば、1 通にまとまっている
    assert!(names(&invited(now(1, 15, 8), Done), now(1, 15, 9)).is_empty());
    // 案内が済んでいない・日時が変わった・日時が読めない
    assert!(names(&invited(now(1, 13, 10), Unknown), now(1, 15, 9)).is_empty());
    for at in [Some(t(1, 19, 14)), None] {
        let f = Facts {
            meeting_at: at,
            ..f.clone()
        };
        assert!(names(&f, now(1, 15, 9)).is_empty() && names(&f, now(1, 18, 9)).is_empty());
    }
}

#[test]
fn 一度送った文は送らず_できなかった文だけ3回まで() {
    let mut f = invited(now(1, 13, 10), Done);
    let name = Errand::DayBefore(t(1, 18, 14)).name();
    let add = |f: &mut Facts, h, s| {
        f.log.insert(
            0,
            row("practice_mail", name.clone(), "", "", now(1, 15, h), s),
        )
    };
    add(&mut f, 9, Failed);
    assert!(names(&f, now(1, 15, 9)).is_empty(), "10 分あける");
    assert_eq!(names(&f, now(1, 15, 10)).len(), 1);
    for s in [Done, Unknown, FlowActionState::Reserved] {
        let mut g = f.clone();
        add(&mut g, 10, s);
        assert!(names(&g, now(1, 15, 12)).is_empty(), "{s:?}");
    }
    add(&mut f, 10, Failed);
    add(&mut f, 11, Failed);
    assert!(names(&f, now(1, 15, 13)).is_empty());
}

#[test]
fn 担当決定_初回mtg_応募の受付() {
    let base = Facts {
        customer: Some(customer()),
        cs: Some(me("練習 花子", "boss@example.com")),
        ..Default::default()
    };
    // 金曜に入ったら月曜の 9 時。契約開始日が先ならその日
    let f = Facts {
        handed_at: Some(now(1, 15, 16)),
        contract_start: NaiveDate::from_ymd_opt(2027, 2, 1),
        ..base.clone()
    };
    assert!(names(&f, now(1, 15, 17)).is_empty() && names(&f, now(1, 18, 8)).is_empty());
    assert_eq!(names(&f, now(1, 18, 9)), ["担当決定の知らせ"]);
    let soon = Facts {
        contract_start: NaiveDate::from_ymd_opt(2027, 1, 15),
        ..f.clone()
    };
    assert_eq!(names(&soon, now(1, 15, 17)), ["担当決定の知らせ"]);
    assert!(names(
        &Facts {
            cs: None,
            ..f.clone()
        },
        now(1, 18, 9)
    )
    .is_empty());

    // 初回 MTG: 日時の記録だけでは送らず、同じ日時の会議ができたら送る
    let at = t(1, 27, 14);
    let mut f = Facts {
        first_at: Some(at),
        ..base.clone()
    };
    assert!(names(&f, now(1, 18, 20)).is_empty());
    let zoom = |s: &str, st| {
        row(
            "practice_meeting",
            s.into(),
            "",
            "https://example.com/zoom/2",
            now(1, 18, 19),
            st,
        )
    };
    f.log = vec![
        zoom("初回@2027-01-28T14:00", Done),
        zoom("初回@2027-01-27T14:00", Unknown),
    ];
    assert!(names(&f, now(1, 18, 20)).is_empty());
    f.log.push(zoom("初回x@2027-01-27T14:00", Done));
    assert_eq!(
        names(&f, now(1, 18, 20)),
        ["初回MTGの案内@2027-01-27T14:00"]
    );
    assert!(names(&f, now(1, 27, 15)).is_empty());

    // 応募: 夜でも休みの日でもすぐ
    let f = Facts {
        applicants: vec![Applicant {
            id: "9001".into(),
            name: "練習 一郎".into(),
            email: "boss+oubo@example.com".into(),
            job: "架空の求人".into(),
        }],
        ..base
    };
    assert_eq!(names(&f, now(1, 17, 23)), ["応募の受付 9001"]);
}

async fn fake_hubspot() -> Arc<HubSpotClient> {
    async fn hs(req: Request<Body>) -> Response {
        let path = req.uri().path().to_string();
        let assoc = |from: &str, to: &[&str]| {
            let to: Vec<_> = to
                .iter()
                .map(|i| json!({"toObjectId": i.parse::<u64>().unwrap(), "associationTypes": []}))
                .collect();
            json!({"results": [{"from": {"id": from}, "to": to}]})
        };
        Json(match path.as_str() {
            "/crm/v3/objects/deals/7001" | "/crm/v3/objects/deals/7003" => json!({"id": path.rsplit('/').next(), "properties": {
                "dealname": "【練習】架空", "dealstage": "1", "hs_v2_date_entered_52016153": null, "consultant": "501",
                "hubspot_owner_id": null, "contract_start_date": null, "scheduled_business_meeting_date": null, "bpo_23": null, "jikan": null},
                "associations": {"contacts": {"results": [{"id": "31", "type": "deal_to_contact"}, {"id": "32", "type": "deal_to_contact"}]},
                                 "companies": {"results": [{"id": "41", "type": "deal_to_company"}]}}}),
            "/crm/v3/objects/companies/batch/read" => json!({"results": [{"id": "41", "properties": {"name": "株式会社みほん食品"}}]}),
            "/crm/v3/objects/contacts/batch/read" => json!({"results": [
                {"id": "31", "properties": {"lastname": "見本", "firstname": "花子", "email": "boss+kokyaku@example.com"}},
                {"id": "32", "properties": {"lastname": "別人", "firstname": null, "email": "real@example.jp"}}]}),
            "/crm/v3/owners/501" => json!({"id": "501", "lastName": "練習", "firstName": "花子", "email": "boss@example.com"}),
            p if p.ends_with("/0-420/batch/read") => json!({"results": [
                assoc("7001", &["61"])["results"][0], assoc("7003", &["61"])["results"][0]]}),
            p if p.ends_with("/0-421/batch/read") && p.contains("associations") => assoc("61", &["71", "72", "73"]),
            "/crm/v3/objects/0-421/batch/read" => {
                let a = |id: &str, mail: &str, at: &str| json!({"id": id, "properties": {"ouboshashimei": "練習 一郎",
                    "meeruadoresu": mail, "oubosaki_kyuujin_title": "架空の求人", "hs_createdate": at}});
                json!({"results": [a("71", "boss+oubo@example.com", "2099-01-01T00:00:00Z"),
                    a("72", "real@example.jp", "2099-01-01T00:00:00Z"), a("73", "boss+oubo@example.com", "2020-01-01T00:00:00Z")]})
            }
            p => panic!("{p}"),
        })
        .into_response()
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(hs))
            .await
            .unwrap()
    });
    Arc::new(
        HubSpotClient::new(
            "k".into(),
            &base,
            ClientOptions {
                max_retries: 0,
                ..Default::default()
            },
        )
        .unwrap(),
    )
}

/// 材料を読んで送る所まで。本物の顧客・応募者のアドレスが混ざっていても、許した 2 つにだけ送る
#[tokio::test(flavor = "multi_thread")]
async fn 読んで送るのは_許した相手にだけ() {
    let client = fake_hubspot().await;
    let (audit, _conn) = start_sqlite_audit().await;
    store::add(&audit, "7001", "boss@example.com")
        .await
        .unwrap();
    let sent: Arc<Mutex<Vec<Act>>> = Arc::default();
    let s = sent.clone();
    let env = PracticeEnv::from_values(
        Some("1"),
        Some("boss+kokyaku@example.com,boss+oubo@example.com"),
        Some("boss@example.com"),
        Some("501"),
        None,
    );
    let gate = Gate::for_test(
        env,
        Some(audit.clone()),
        Some(client),
        Arc::new(move |p: Pass| {
            s.lock().unwrap().push(p.act().clone());
            Box::pin(async {
                Out::Done {
                    text: "ok".into(),
                    made: "g".into(),
                }
            })
        }),
    );
    let clock = chrono::Utc::now().with_timezone(&jst());
    store::set_stopped(&audit, true, "b").await.unwrap();
    tick(&gate, &us(), &calendar(&[]), clock).await.unwrap();
    assert!(sent.lock().unwrap().is_empty(), "止めている間は送らない");
    store::set_stopped(&audit, false, "b").await.unwrap();
    for _ in 0..2 {
        tick(&gate, &us(), &calendar(&[]), clock).await.unwrap();
    }
    let sent = sent.lock().unwrap();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let Act::Mail { from, to, body, .. } = &sent[0] else {
        panic!()
    };
    assert_eq!(
        (from.as_str(), to[0].as_str()),
        ("boss@example.com", "boss+oubo@example.com")
    );
    assert!(body.contains("株式会社みほん食品の応募受付を担当しております、架空株式会社と申します"));
}

fn env() -> PracticeEnv {
    PracticeEnv::from_values(
        Some("1"),
        Some("boss+kokyaku@example.com,boss+oubo@example.com"),
        Some("boss@example.com"),
        Some("501"),
        None,
    )
}

/// PR #925 のレビューの 4 点
#[tokio::test(flavor = "multi_thread")]
async fn 二つの取引に付いた応募は1通_できなかった文は押して送り直せる() {
    let (audit, conn) = start_sqlite_audit().await;
    for d in ["7001", "7003"] {
        store::add(&audit, d, "boss@example.com").await.unwrap();
    }
    let sent: Arc<Mutex<Vec<String>>> = Arc::default();
    let ok = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (s, o) = (sent.clone(), ok.clone());
    let gate = Gate::for_test(
        env(),
        Some(audit.clone()),
        Some(fake_hubspot().await),
        Arc::new(move |p: Pass| {
            s.lock().unwrap().push(p.deal_id().to_string());
            let ok = o.load(std::sync::atomic::Ordering::SeqCst);
            Box::pin(async move {
                if ok {
                    Out::Done {
                        text: "ok".into(),
                        made: "g".into(),
                    }
                } else {
                    Out::Failed("署名がありません".into())
                }
            })
        }),
    );
    let (u, cal) = (us(), calendar(&[]));
    let clock = || chrono::Utc::now().with_timezone(&jst());
    let name = Errand::Applied("71".into()).name();
    let count = || sent.lock().unwrap().len();
    tick(&gate, &u, &cal, clock()).await.unwrap();
    assert_eq!(count(), 2, "確かに送っていないので、どちらの取引も試す");
    // 直した後に押すと、その場で 1 通。もう一方の取引からは出ない
    ok.store(true, std::sync::atomic::Ordering::SeqCst);
    let again = |deal: &'static str| {
        let (gate, u, cal, name) = (&gate, &u, &cal, &name);
        async move { resend(gate, u, cal, clock(), deal, name, "boss@example.com").await }
    };
    again("7003").await.unwrap();
    assert_eq!(count(), 3);
    assert!(again("7001").await.unwrap_err().contains("別の文で"));
    assert!(again("7003")
        .await
        .unwrap_err()
        .contains("「できなかった」文では"));
    // ほかの動作の記録が 200 行を超えても、送ったことを忘れない
    {
        let c = conn.lock().unwrap();
        for i in 0..250 {
            c.execute(
                "INSERT INTO flow_practice_log (op_id, deal_id, task_key, drafter, draft_id, to_text, summary, by_email, started_at, result, made) \
                 VALUES (?1, '7001', 'x', 'practice_frame', ?1, '', '', '', '2099-01-01T00:00:00Z', '', '')",
                [format!("f{i}")],
            )
            .unwrap();
        }
    }
    let log = store::mail_log(&audit, "7001", chrono::Utc::now()).await;
    let states: Vec<_> = log.unwrap().iter().map(|r| r.state).collect();
    assert_eq!(
        states,
        [Done, Failed, Failed],
        "応募の受付の行だけ、ほかの取引の分も読む"
    );
    tick(&gate, &u, &cal, clock() + chrono::Duration::minutes(11))
        .await
        .unwrap();
    assert_eq!(count(), 3);
}

#[test]
fn 材料が足りなければ_理由を1回だけ残す() {
    let cal = calendar(&[]);
    let why = |f: &Facts, n| -> Vec<String> {
        let w = f.waits(&us(), &cal, n);
        w.into_iter().map(|(n, w)| format!("{n}: {w}")).collect()
    };
    let (fri, before) = (now(1, 15, 9), now(1, 14, 12));
    let f = invited(now(1, 13, 10), Done);
    assert!(why(&f, fri).is_empty(), "そろっていれば理由は無い");
    for (f, want) in [
        (
            Facts {
                sales: None,
                ..f.clone()
            },
            "取引の担当が空か",
        ),
        (
            Facts {
                customer: None,
                no_customer: "2 人以上".into(),
                ..f.clone()
            },
            "2 人以上",
        ),
        (
            Facts {
                meeting_at: Some(t(1, 18, 15)),
                ..f.clone()
            },
            "この日時の商談の案内を、まだ",
        ),
        (
            Facts {
                meeting_at: None,
                meeting_day: NaiveDate::from_ymd_opt(2027, 1, 18),
                ..f.clone()
            },
            "商談の時刻が空か",
        ),
        (invited(now(1, 13, 10), Unknown), "届いたか分からないまま"),
    ] {
        assert!(why(&f, before).is_empty(), "まだ時が来ていない: {want}");
        let got = why(&f, fri);
        assert!(got.len() == 1 && got[0].contains(want), "{got:?}");
        // 同じ理由は重ねない。理由が変わればもう 1 回
        let (name, text) = got[0].split_once(": ").unwrap();
        let mut g = f.clone();
        let mut note = row(store::WAIT, name.into(), "", "", fri, Failed);
        note.result = format!("動かしていません: {text}");
        g.log.insert(0, note);
        assert!(why(&g, fri).is_empty());
        g.log[0].result = "動かしていません: 別の理由".into();
        assert_eq!(why(&g, fri).len(), 1);
    }
    // 初回 MTG: 日時を入れた直後は待ち、10 分たっても会議が無ければ理由を残す
    let f = Facts {
        customer: Some(customer()),
        first_at: Some(t(1, 27, 14)),
        first_saved: Some(now(1, 18, 9)),
        ..Default::default()
    };
    assert!(why(&f, now(1, 18, 9)).is_empty());
    assert!(why(&f, now(1, 18, 10))[0].contains("会議が、まだありません"));
    // 送った後に担当が空になっても、理由は出さない
    let f = Facts {
        handed_at: Some(now(1, 15, 16)),
        log: vec![row(
            "practice_mail",
            "担当決定の知らせ".into(),
            "",
            "",
            now(1, 18, 9),
            Done,
        )],
        ..Default::default()
    };
    assert!(why(&f, now(1, 18, 10)).is_empty());
}
