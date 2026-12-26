//! 本物の Slack・Turso・シートにはつながない (偽の送り先と、手元の SQLite)。会社名・担当の名前は架空。
use super::logins::{self, airwork, airwork_outcome, bruru, id, Accounts, Media, Outcome, State};
use super::*;
use crate::audit::fake_turso::{start_sqlite_audit, SharedConn};
use crate::handlers::job_copy_live::listings::tools::{mtg_reminder::*, proactive::*};
use axum::{extract::State as AxState, routing::post, Json, Router};
use serde_json::{json, Value};
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;

const OWNER_MAIL: &str = "owner@example.com";

fn d(s: &str) -> NaiveDate {
    s.parse().unwrap()
}
/// 日本時間。
fn jst(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(&format!("{s}:00+09:00"))
        .unwrap()
        .to_utc()
}
fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |k| {
        pairs
            .iter()
            .find(|(n, _)| *n == k)
            .map(|(_, v)| v.to_string())
    }
}

struct Staff(Vec<(&'static str, &'static str)>);
impl SheetSource for Staff {
    fn table<'a>(
        &'a self,
        _: &'a str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<slack_bot::Table>> + Send + 'a>> {
        let rows = self
            .0
            .iter()
            .map(|(m, i)| vec![m.to_string(), i.to_string()])
            .collect();
        Box::pin(async move { Ok((vec!["メールアドレス".into(), "Slack user ID".into()], rows)) })
    }
}

type Sent = Arc<Mutex<Vec<Value>>>;
/// 決めた応答 (状態の番号, 本文) を順に返す偽の Slack。尽きたら最後のものを繰り返す。
async fn slack(answers: Vec<(u16, Value)>) -> (String, Sent) {
    let sent: Sent = Default::default();
    async fn handle(
        AxState((sent, answers)): AxState<(Sent, Arc<Vec<(u16, Value)>>)>,
        Json(body): Json<Value>,
    ) -> (axum::http::StatusCode, Json<Value>) {
        let mut sent = sent.lock().unwrap();
        let (code, v) = &answers[sent.len().min(answers.len() - 1)];
        sent.push(body);
        (
            axum::http::StatusCode::from_u16(*code).unwrap(),
            Json(v.clone()),
        )
    }
    let app = Router::new()
        .route("/chat.postMessage", post(handle))
        .with_state((sent.clone(), Arc::new(answers)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, sent)
}
fn accepted() -> (u16, Value) {
    (200, json!({"ok": true, "ts": "1.2"}))
}
fn worker(audit: &AuditDb, api: &str, staff: Vec<(&'static str, &'static str)>) -> Worker {
    let cfg = Config {
        owner: OWNER_MAIL.into(),
        time: NaiveTime::from_hms_opt(8, 45, 0).unwrap(),
        token: "xoxb-test".into(),
        api: api.into(),
        app_url: "https://app.example.com".into(),
    };
    let mut w = Worker::new(cfg, audit.clone(), Arc::new(Staff(staff)));
    w.retry_wait = Duration::ZERO;
    w
}
fn me() -> Vec<(&'static str, &'static str)> {
    vec![(OWNER_MAIL, "U0TEST"), ("other@example.com", "U0OTHER")]
}
fn listed(ids: &[&str]) -> Vec<(Kind, Read)> {
    vec![(
        Kind::Drops,
        Read::Listed {
            now: ids
                .iter()
                .map(|i| (i.to_string(), format!("• 案件{i}")))
                .collect(),
            path: "/app/proactive".into(),
        },
    )]
}
fn statuses(conn: &SharedConn) -> Vec<(String, String)> {
    let c = conn.lock().unwrap();
    let mut q = c
        .prepare("SELECT day,status FROM notice_dm_sends ORDER BY day")
        .unwrap();
    let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    rows.map(Result::unwrap).collect()
}
fn words(v: &Value) -> String {
    v["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["text"]["text"].as_str().unwrap())
        .collect::<Vec<_>>()
        .join("\n")
}

// ───────── 設定・時刻 ─────────

#[test]
fn off_unless_every_setting_is_right() {
    let t = ConsultingTesters::from_list(OWNER_MAIL);
    let base = [(OWNER, "Owner@Example.com"), (TOKEN, "xoxb-1")];
    let with = |more: &[(&'static str, &'static str)]| {
        let all: Vec<_> = more.iter().chain(&base).copied().collect();
        Config::from_lookup(env(&all), &t)
    };
    assert!(with(&[]).unwrap().is_none(), "既定は止まっている");
    assert!(with(&[(ENABLED, "true")]).unwrap().is_none());
    let on = with(&[(ENABLED, "1")]).unwrap().unwrap();
    assert_eq!(
        (on.owner.as_str(), on.time.to_string()),
        (OWNER_MAIL, "08:45:00".into())
    );
    assert_eq!(
        with(&[(ENABLED, "1"), (TIME, "9:30")])
            .unwrap()
            .unwrap()
            .time
            .to_string(),
        "09:30:00"
    );
    for bad in ["25:00", "05:00", "朝"] {
        assert!(with(&[(ENABLED, "1"), (TIME, bad)]).is_err());
    }
    // 一覧に無い人・2 人・Bot の鍵でないものでは動かない。
    for bad in ["other@example.com", "owner@example.com,other@example.com"] {
        assert!(with(&[(OWNER, bad), (ENABLED, "1")]).is_err(), "{bad}");
    }
    assert!(with(&[(TOKEN, "xoxp-1"), (ENABLED, "1")]).is_err());
    let nobody = ConsultingTesters::from_list("");
    assert!(Config::from_lookup(env(&[(ENABLED, "1"), base[0], base[1]]), &nobody).is_err());
}

#[test]
fn phases_of_a_weekday() {
    let at = NaiveTime::from_hms_opt(8, 45, 0).unwrap();
    let p = |t: &str| phase(jst(t), at).1;
    assert_eq!(p("2026-12-25T08:14"), Phase::Idle);
    assert_eq!(p("2026-12-25T08:15"), Phase::Warmup);
    assert_eq!(p("2026-12-25T08:44"), Phase::Warmup);
    assert_eq!(p("2026-12-25T08:45"), Phase::Send { last_call: false });
    assert_eq!(p("2026-12-25T09:00"), Phase::Send { last_call: true });
    assert_eq!(p("2026-12-25T10:00"), Phase::Missed);
    assert_eq!(p("2026-12-26T08:45"), Phase::Idle, "土曜");
    assert_eq!(phase(jst("2026-12-25T08:45"), at).0, d("2026-12-25"));
}

// ───────── 二度送らない ─────────

#[tokio::test]
async fn one_dm_a_day_even_after_restart_and_only_new_ones_next() {
    let (audit, conn) = start_sqlite_audit().await;
    let (api, sent) = slack(vec![accepted()]).await;
    let (day, now) = (d("2026-12-24"), jst("2026-12-24T08:45"));
    let mut w = worker(&audit, &api, me());
    assert!(w.open(day, now).await.unwrap());
    assert_eq!(
        w.deliver(day, now, &listed(&["1", "2"])).await.unwrap(),
        store::SENT
    );
    assert_eq!(sent.lock().unwrap()[0]["channel"], "U0TEST");
    assert!(
        words(&sent.lock().unwrap()[0]).contains("いま 2 件"),
        "最初の日は数だけ"
    );

    // 再起動 (別の印) しても、同じ日は送らない。行の取り合いになっても 1 通。
    let mut again = worker(&audit, &api, me());
    assert!(!again.open(day, now).await.unwrap());
    assert_eq!(
        again.deliver(day, now, &listed(&["1", "9"])).await.unwrap(),
        "taken"
    );
    assert_eq!(sent.lock().unwrap().len(), 1);

    // 次の日は、新しく入ったものだけ。変わらない日は送らない。
    let (day, now) = (d("2026-12-25"), jst("2026-12-25T08:45"));
    again
        .deliver(day, now, &listed(&["1", "2", "3"]))
        .await
        .unwrap();
    let text = words(&sent.lock().unwrap()[1]);
    assert!(
        text.contains("案件3")
            && !text.contains("案件1")
            && text.contains("新しく入った 1 件・全部で 3 件")
    );
    let day = d("2026-12-28");
    assert_eq!(
        again.deliver(day, now, &listed(&["2", "3"])).await.unwrap(),
        store::QUIET
    );
    // 一度外れて、すぐ戻ったものは「新しい」としない。
    let day = d("2026-12-29");
    assert_eq!(
        again.deliver(day, now, &listed(&["1", "3"])).await.unwrap(),
        store::QUIET
    );
    assert_eq!(sent.lock().unwrap().len(), 2);
    assert_eq!(
        statuses(&conn)
            .iter()
            .map(|(_, s)| s.as_str())
            .collect::<Vec<_>>(),
        ["sent", "sent", "quiet", "quiet"]
    );
}

#[tokio::test]
async fn unsure_is_recorded_not_resent_and_told_next_time() {
    let (audit, conn) = start_sqlite_audit().await;
    let (api, sent) = slack(vec![accepted(), (500, json!({})), accepted()]).await;
    let mut w = worker(&audit, &api, me());
    let now = jst("2026-12-24T08:45");
    w.deliver(d("2026-12-23"), now, &listed(&["1"]))
        .await
        .unwrap();
    assert_eq!(
        w.deliver(d("2026-12-24"), now, &listed(&["1", "2"]))
            .await
            .unwrap(),
        store::UNKNOWN
    );
    assert_eq!(
        sent.lock().unwrap().len(),
        2,
        "届いたか分からなければ送り直さない"
    );
    assert!(!w.open(d("2026-12-24"), now).await.unwrap());
    w.deliver(d("2026-12-25"), now, &listed(&["1", "2"]))
        .await
        .unwrap();
    let text = words(&sent.lock().unwrap()[2]);
    assert!(
        text.contains("12/24 の知らせは、届いたか確かめられませんでした") && text.contains("案件2"),
        "{text}"
    );

    // 送っている途中で止まった行も、送り直さず「分からない」と残す。
    let day = d("2026-12-28");
    let t = jst("2026-12-28T08:46");
    assert!(store::claim(
        &audit,
        day,
        OWNER_MAIL,
        "old",
        store::SENDING,
        &Default::default(),
        t
    )
    .await
    .unwrap());
    let mut w = worker(&audit, &api, me());
    assert!(!w.open(day, t + Span::minutes(3)).await.unwrap());
    assert_eq!(statuses(&conn).last().unwrap().1, "sending");
    assert!(!w.open(day, t + Span::minutes(STUCK_MIN)).await.unwrap());
    assert_eq!(statuses(&conn).last().unwrap().1, "unknown");
    assert_eq!(sent.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn refused_three_times_then_failed_and_no_send_without_one_person_id() {
    let (audit, conn) = start_sqlite_audit().await;
    let (api, sent) = slack(vec![(
        200,
        json!({"ok": false, "error": "messages_tab_disabled"}),
    )])
    .await;
    let w = worker(&audit, &api, me());
    let now = jst("2026-12-24T08:45");
    assert_eq!(
        w.deliver(d("2026-12-24"), now, &listed(&["1"]))
            .await
            .unwrap(),
        store::FAILED
    );
    assert_eq!(sent.lock().unwrap().len(), 3);
    // 表に無い・チャンネルの ID・2 つある。
    for (day, staff) in [
        ("2026-12-25", vec![("other@example.com", "U0OTHER")]),
        ("2026-12-28", vec![(OWNER_MAIL, "C0CHANNEL")]),
        ("2026-12-29", vec![(OWNER_MAIL, "U0A"), (OWNER_MAIL, "U0B")]),
    ] {
        let w = worker(&audit, &api, staff);
        assert_eq!(
            w.deliver(d(day), now, &listed(&["1"])).await.unwrap(),
            store::FAILED
        );
    }
    assert_eq!(sent.lock().unwrap().len(), 3);
    assert!(statuses(&conn).iter().all(|(_, s)| s == "failed"));
}

// ───────── 文面 ─────────

fn compose(
    role: Role,
    reads: &[(Kind, Read)],
    before: &store::Before,
) -> (Option<String>, store::Seen) {
    let c = message::compose(
        d("2026-12-25"),
        role,
        reads,
        before,
        "https://app.example.com",
    );
    (c.text.map(|t| t.plain()), c.seen)
}

#[test]
fn unread_is_never_written_as_zero() {
    let gone = [(Kind::Drops, Read::Unread("応募が急に減った案件".into()))];
    let seen: store::Seen = [("drops".into(), [("1".into(), "2026-12-24".into())].into())].into();
    let before = store::Before {
        seen: seen.clone(),
        ..Default::default()
    };
    let (text, after) = compose(Role::Owner, &gone, &before);
    let text = text.unwrap();
    assert!(
        text.contains("今日は、応募が急に減った案件は読めませんでした") && !text.contains("0 件"),
        "{text}"
    );
    assert_eq!(after, seen, "比べる相手は変えない");
    let empty = |uncertain| Read::Daily {
        items: vec![],
        about: "0 件".into(),
        gaps: vec!["Zoom の予定".into()],
        uncertain,
        path: "/x".into(),
    };
    assert!(compose(Role::Owner, &[(Kind::Mtg, empty(false))], &before)
        .0
        .is_none());
    let text = compose(Role::Owner, &[(Kind::Mtg, empty(true))], &before)
        .0
        .unwrap();
    assert!(
        text.contains("Zoom の予定は読めませんでした")
            && text.contains("無いとは言い切れません")
            && !text.contains("0 件")
    );
}

#[test]
fn points_drop_people_contacts_and_ids() {
    for ng in [
        "応募の方へ連絡する",
        "（名前）に折り返す",
        "佐藤さんに電話",
        "03-1234-5678 へ電話",
        "０９０ １２３４ ５６７８",
        "ID を送る",
        "パスワードを変える",
        "a@example.com に送る",
        "https://example.com を見る",
        "面接の日程を決める",
    ] {
        assert_eq!(message::point(ng), None, "{ng}");
    }
    assert_eq!(
        message::point("給与を 250,000 円に直す").as_deref(),
        Some("給与を 250,000 円に直す")
    );
    assert_eq!(
        message::point(&"あ".repeat(60)).unwrap().chars().count(),
        41
    );
}

// ───────── 媒体のログイン ─────────

const DAY: &str = "2026-12-25";
fn row(cells: &[&str]) -> Vec<String> {
    cells.iter().map(|c| c.to_string()).collect()
}
fn bruru_row(on: &str, name: &str, job: &str, state: &str, why: &str) -> Vec<String> {
    row(&[
        &format!("{on} 08:10"),
        name,
        job,
        state,
        "",
        "",
        "",
        "",
        "",
        "",
        why,
    ])
}
fn aw(on: &str, login: &str, company: &str, status: &str, error: &str) -> Vec<String> {
    let v = json!({"phase": "all", "login_id": login, "company": company, "status": status, "error": error});
    row(&[
        &format!("{on} 07:00:00"),
        "w",
        "1",
        "s",
        "aw_account_result",
        &v.to_string(),
    ])
}
fn accounts(active: &[&str], closed: &[&str]) -> Accounts {
    (row(active), row(closed))
}
fn before(key: &str, names: &[&str]) -> store::Before {
    let map = names
        .iter()
        .map(|n| (id(n), "2026-12-20".to_string()))
        .collect();
    store::Before {
        seen: [(key.to_string(), map)].into(),
        ..Default::default()
    }
}
fn login(key: &'static str, name: &'static str, state: State) -> Vec<(Kind, Read)> {
    vec![(Kind::Logins, Read::Logins(vec![Media { key, name, state }]))]
}
const STOP: &str = "ログインで止まっている";

#[test]
fn bruru_splits_new_fixed_left_and_keeps_unknown() {
    let rows = [
        bruru_row(DAY, "株式会社新規", "", STOP, "ログインできない。"),
        bruru_row(DAY, "株式会社継続", "", STOP, "ログインできない。"),
        bruru_row(DAY, "株式会社通信", "", "取得できない", "通信に失敗"),
        bruru_row(DAY, "株式会社復旧", "123", "公開中", ""),
    ];
    let list = accounts(
        &[
            "株式会社新規",
            "株式会社継続",
            "株式会社通信",
            "株式会社復旧",
            "株式会社求人なし",
        ],
        &["株式会社終了"],
    );
    let b = before(
        "login_bruru",
        &["(株)継続", "通信", "復旧", "求人なし", "終了", "消えた"],
    );
    let (text, seen) = compose(
        Role::Owner,
        &login("login_bruru", "ブルル", bruru(&rows, Some(&list), d(DAY))),
        &b,
    );
    let text = text.unwrap();
    for want in [
        "新しく止まった　株式会社新規（ID かパスワードが違う・契約は未確認）",
        "直った　株式会社復旧",
        "直った　株式会社求人なし",
        "対象から外れた　株式会社終了（アカウントがクローズ）",
        "消えた会社が 1 社",
    ] {
        assert!(text.contains(want), "{want}\n{text}");
    }
    assert!(!text.contains("継続") && !text.contains("通信"));
    let keep = &seen["login_bruru"];
    assert_eq!(keep.len(), 3);
    assert_eq!(keep[&id("継続")], "2026-12-20");
    assert!(keep.contains_key(&id("通信")) && keep[&id("新規")] == DAY);
    assert!(
        !serde_json::to_string(&seen).unwrap().contains("新規"),
        "会社名は覚えない"
    );

    // 途中で止めた日は、行の無い会社を「直った」としない。
    let cut = [bruru_row(
        DAY,
        "株式会社通信",
        "",
        "取得できない",
        "媒体に弾かれた（応答 403）。ここで取得を止めた",
    )];
    let (text, seen) = compose(
        Role::Owner,
        &login("login_bruru", "ブルル", bruru(&cut, Some(&list), d(DAY))),
        &before("login_bruru", &["復旧"]),
    );
    assert_eq!((text, seen["login_bruru"].len()), (None, 1));
}

#[test]
fn all_down_is_one_line_and_keeps_the_state() {
    let names: Vec<String> = (0..6).map(|i| format!("株式会社架空{i}")).collect();
    let b = before("login_x", &["株式会社架空1"]);
    let down: Vec<_> = names
        .iter()
        .map(|n| {
            bruru_row(
                DAY,
                n,
                "",
                "取得できない",
                "全社でログインできない（原因は未確定）",
            )
        })
        .collect();
    let days: Vec<_> = names
        .iter()
        .map(|n| aw("2026-12-24", n, n, "ok", ""))
        .chain(
            names
                .iter()
                .map(|n| aw(DAY, n, n, "error", "login_failed=true")),
        )
        .collect();
    for state in [bruru(&down, None, d(DAY)), airwork(&days, None, d(DAY))] {
        assert_eq!(
            state,
            State::AllDown {
                companies: 6,
                on: d(DAY)
            }
        );
        let (text, seen) = compose(Role::Owner, &login("login_x", "媒体", state), &b);
        let text = text.unwrap();
        assert!(
            text.contains("全社（6 社）") && text.matches('•').count() == 1,
            "{text}"
        );
        assert_eq!(seen, b.seen);
    }
    // 次の日に 1 社だけ取れても、全社が止まった日の結果は使わない。
    let mut next = days;
    next.push(aw("2026-12-26", &names[0], &names[0], "ok", ""));
    let State::Read(c) = airwork(&next, None, d("2026-12-26")) else {
        panic!()
    };
    assert!(c.stopped.is_empty());
}

#[test]
fn airwork_counts_only_login_stops() {
    for (status, error, want) in [
        ("ok", "", Outcome::Ok),
        (
            "error",
            "パスワードの再設定を求める画面",
            Outcome::Stopped("パスワードの再設定を求められている"),
        ),
        (
            "error",
            "https://x/interaction/1 遷移せず",
            Outcome::Stopped("利用登録の画面で止まる"),
        ),
        (
            "error",
            "管理画面に遷移せず Timeout",
            Outcome::Stopped("管理画面へ入れない"),
        ),
        ("error", "遷移せず 403", Outcome::Unknown),
        ("error", "Timeout 30000ms", Outcome::Unknown),
        (
            "error",
            "ボタン未検出 / 画面の文字: パスワードの再設定を求める画面",
            Outcome::Unknown,
        ),
        ("queued", "", Outcome::Unknown),
    ] {
        assert_eq!(airwork_outcome(status, error), want, "{error}");
    }
    let mut cut = aw(DAY, "secret-login", "株式会社長文", "error", "遷移せず");
    cut[5].pop();
    cut[5].push_str(",\"result\":{\"a\":\"…(省略)");
    let rows = [
        aw("2026-12-24", "a", "株式会社甲", "error", "遷移せず"),
        aw(DAY, "a", "株式会社甲", "error", "Request blocked 403"),
        aw(DAY, "b", "株式会社乙", "error", "遷移せず"),
        aw(DAY, "b", "株式会社乙", "ok", ""),
        cut,
    ];
    let mut state = airwork(&rows, None, d(DAY));
    let State::Read(c) = &mut state else { panic!() };
    c.stopped.get_mut(&id("株式会社長文")).unwrap().contract = Some(false);
    let b = before("login_airwork", &["乙", "丙"]);
    let (text, seen) = compose(Role::Owner, &login("login_airwork", "AirWork", state), &b);
    let text = text.unwrap();
    assert!(
        text.contains(
            "新しく止まった　株式会社甲（管理画面へ入れない・12/24 の記録・契約は未確認）"
        ),
        "{text}"
    );
    assert!(
        text.contains("直った　株式会社乙") && !text.contains("長文"),
        "契約が終わった会社は出さない: {text}"
    );
    assert!(!text.contains("secret-login"));
    assert_eq!(seen["login_airwork"].len(), 2, "甲と、記録の無い丙");
    // 前の営業日より古い記録・取得が全部失敗した日は「読めませんでした」。
    for rows in [
        vec![aw("2026-12-22", "a", "甲", "ok", "")],
        vec![aw(DAY, "a", "甲", "error", "403")],
    ] {
        assert!(matches!(airwork(&rows, None, d(DAY)), State::Unread(_)));
    }
}

#[test]
fn logins_are_only_for_the_owner_and_first_day_is_a_count() {
    let rows = [bruru_row(DAY, "株式会社新規", "", STOP, "")];
    let reads = login("login_bruru", "ブルル", bruru(&rows, None, d(DAY)));
    let (text, seen) = compose(Role::Owner, &reads, &Default::default());
    let text = text.unwrap();
    assert!(text.contains("いま 1 社でログインできません") && !text.contains("新規"));
    assert_eq!(seen["login_bruru"].len(), 1);
    assert_eq!(
        compose(Role::Staff, &reads, &Default::default()),
        (None, Default::default())
    );
}

// ───────── 見本 (架空の会社) ─────────

fn item(text: &str, who: Who, overdue: bool) -> Item {
    Item {
        from: ItemFrom::Minutes,
        said_on: "2026-12-11".into(),
        text: text.into(),
        who,
        who_raw: String::new(),
        due: overdue.then(|| "2026-12-18".into()),
        due_raw: String::new(),
        due_next_mtg: false,
        overdue,
        state: ItemState::Check,
        evidence: None,
        quote: None,
        basis: None,
        link: None,
        link_label: String::new(),
        stale: None,
        limit: None,
        event: false,
        old: false,
    }
}
fn card(company: &str, time: Option<&str>, kind: SourceKind, items: Vec<Item>) -> DealCard {
    DealCard {
        deal_id: "1".into(),
        deal_name: company.into(),
        company: company.into(),
        owner_name: "担当A".into(),
        hubspot_url: String::new(),
        page_url: "/app/job-copy?deal=1".into(),
        upcoming: vec![Upcoming {
            date: DAY.into(),
            time: time.map(Into::into),
            sources: vec![MeetingSource {
                kind,
                detail: String::new(),
                how: String::new(),
            }],
        }],
        last_mtg: None,
        minutes_date: (!items.is_empty()).then(|| "2026-12-11".into()),
        minutes_note: String::new(),
        items,
        mails: vec![],
        applicant_mails: 0,
        unsummarized_calls: vec![],
        unsummarized_count: 0,
    }
}
fn drop_item(id: &str, company: &str) -> ProactiveItem {
    ProactiveItem {
        deal_id: id.into(),
        deal_name: String::new(),
        deal_url: String::new(),
        company: company.into(),
        owner: "担当A".into(),
        row: ProactiveRow {
            counts: "24 → 2".into(),
            period: String::new(),
            since: Some("11/23".into()),
            peer: None,
            last_action: None,
            reason: None,
            next_action: None,
            expires: None,
        },
        counts: String::new(),
        anchor: None,
        since: None,
        weeks: vec![],
        this_week: None,
        small: None,
        peers: vec![],
        listings: vec![],
        listings_more: 0,
        budget: None,
        last_action: String::new(),
        contact: String::new(),
        next_action: None,
        after: None,
        expires: None,
        stage: None,
    }
}
fn drops_answer() -> ProactiveResponse {
    ProactiveResponse {
        status: ProactiveStatus::Ready,
        message: None,
        computed_at: jst("2026-12-25T08:20").to_rfc3339(),
        listings_at: jst("2026-12-25T03:00").to_rfc3339(),
        recent: String::new(),
        base: String::new(),
        checked: 0,
        eligible: 0,
        dropped: 0,
        open: vec![ProactiveOwner {
            name: "担当A".into(),
            items: vec![
                drop_item("11", "架空物流株式会社"),
                drop_item("12", "前からある会社"),
            ],
        }],
        acted: vec![drop_item("13", "見本フーズ株式会社")],
        expiring: vec![],
        long: vec![],
        expired: vec![],
        few: vec![],
        zero: 0,
        overall: None,
        notes: vec![],
        recent_to: Some(d("2026-12-20")),
    }
}

#[test]
fn drops_wait_for_fresh_results_and_say_when_too_old() {
    let now = jst("2026-12-25T08:45");
    let mut r = drops_answer();
    assert!(matches!(read_drops(&r, d(DAY), now), Read::Listed { ref now, .. } if now.len() == 3));
    r.recent_to = Some(d("2026-12-06"));
    assert!(matches!(read_drops(&r, d(DAY), now), Read::Unread(w) if w.contains("12/6")));
    r.recent_to = None;
    assert!(matches!(read_drops(&r, d(DAY), now), Read::Unread(_)));
    let mut r = drops_answer();
    r.listings_at = jst("2026-12-22T08:00").to_rfc3339();
    assert!(matches!(read_drops(&r, d(DAY), now), Read::Unread(_)));
    r.computed_at = jst("2026-12-24T08:00").to_rfc3339();
    assert_eq!(read_drops(&r, d(DAY), now), Read::Wait);
}

/// 1 通の見本。`cargo test notice_dm::tests::sample -- --nocapture` で文を見られる。
#[test]
fn sample() {
    let answer = ReminderAnswer {
        cards: vec![
            card(
                "架空製作所株式会社",
                Some("14:00"),
                SourceKind::Zoom,
                vec![
                    item("応募者（名前）へ連絡する", Who::Ours, true),
                    item("夜勤の求人の給与を直して掲載する", Who::Ours, true),
                    item("写真を 3 枚送る", Who::Customer, false),
                ],
            ),
            card("見本運輸株式会社", None, SourceKind::Mail, vec![]),
        ],
        data_day: Some(d("2026-12-24")),
        ..Default::default()
    };
    let rows = [
        bruru_row(DAY, "株式会社サンプル商事", "", STOP, ""),
        bruru_row(DAY, "見本フーズ株式会社", "5", "公開中", ""),
    ];
    let mut state = bruru(
        &rows,
        Some(&accounts(
            &["株式会社サンプル商事", "見本フーズ株式会社"],
            &[],
        )),
        d(DAY),
    );
    if let State::Read(c) = &mut state {
        c.stopped.values_mut().for_each(|s| s.contract = Some(true));
    }
    let reads = [
        (Kind::Mtg, read_mtg(&answer, d(DAY))),
        (
            Kind::Drops,
            read_drops(&drops_answer(), d(DAY), jst("2026-12-25T08:45")),
        ),
        (
            Kind::Logins,
            Read::Logins(vec![
                Media {
                    key: "login_bruru",
                    name: "ブルル",
                    state,
                },
                Media {
                    key: "login_airwork",
                    name: "AirWork",
                    state: airwork(&[], None, d(DAY)),
                },
            ]),
        ),
    ];
    let mut b = before("login_bruru", &["見本フーズ株式会社"]);
    b.seen
        .insert("drops".into(), [("12".into(), "2026-12-24".into())].into());
    let text = compose(Role::Owner, &reads, &b).0.unwrap();
    println!("{text}");
    for want in [
        "12/25（金）の知らせ",
        "*14:00* <https://app.example.com/app/job-copy?deal=1|架空製作所株式会社>",
        "弊社の作業 2 件（期限を過ぎた 2 件）　例: 夜勤の求人の給与を直して掲載する",
        "お客様の作業 1 件",
        "時刻不明",
        "架空物流株式会社",
        "手を打った後",
        "新しく止まった　株式会社サンプル商事（ID かパスワードが違う）",
        "直った　見本フーズ株式会社",
        "AirWork のログインの記録（新しい記録がありません）は読めませんでした",
    ] {
        assert!(text.contains(want), "{want}\n{text}");
    }
    for ng in ["応募者", "前からある会社", "0 件"] {
        assert!(!text.contains(ng), "{ng}\n{text}");
    }
}
